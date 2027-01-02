//! Minimal Model Context Protocol (MCP) stdio server exposing OMS core tools
//! to any MCP-compatible AI client. Zero policy lives here: billing guards,
//! routing, sandboxing, redaction, memory rules and schedule rules stay in `oms-core`.
use crate::ai;
use oms_core::{
    board, catalog, cluster, history, projects, rpc,
    runs::{Manager, Task},
    schedule, scrub,
    types::{
        Action, Failure, JobRequest, Mode, Preference, Requirements, Result, RunRequest, Verdict,
    },
    usage,
};
use serde_json::{Map, Value, json};
use std::{collections::BTreeSet, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::{Mutex, Semaphore, mpsc},
};

const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const OUTBOX: usize = 256;
const CONCURRENT: usize = 64;
const RECOVERY: Duration = Duration::from_secs(2);
const TEXT_LIMIT: usize = 24_000;

/// Serve MCP JSON-RPC 2.0 on `input`/`output` until EOF, outbox close, or `stop`.
pub async fn serve(
    input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin + Send + 'static,
    stop: impl Future<Output = ()>,
) -> Result<()> {
    let (out, mut outbox) = mpsc::channel::<Value>(OUTBOX);
    let writer = tokio::spawn(async move {
        while let Some(row) = outbox.recv().await {
            let mut line = row.to_string();
            line.push('\n');
            if output.write_all(line.as_bytes()).await.is_err() || output.flush().await.is_err() {
                break;
            }
        }
    });
    let server = Arc::new(Server {
        manager: Manager::open(None),
        out,
        slots: Arc::new(Semaphore::new(CONCURRENT)),
        session: format!("mcp-{}", std::process::id()),
        client: Mutex::new(ClientIdentity::default()),
        claimed_cwds: Mutex::new(BTreeSet::new()),
    });
    let mut input = rpc::Messages::new(input);
    let mut ready = false;
    let read = async {
        while let Some(message) = input.next().await {
            let mut row = match message {
                Ok(row) => row,
                Err(reason) => {
                    server.reply(Value::Null, rpc_error(-32700, reason)).await;
                    continue;
                }
            };
            // Notifications omit `id` and MUST NOT receive a response.
            let Some(id) = row.get_mut("id").map(Value::take) else {
                continue;
            };
            let params = row
                .get_mut("params")
                .map(Value::take)
                .unwrap_or_else(|| json!({}));
            let body = match row.get("method").and_then(Value::as_str) {
                _ if row.get("jsonrpc") != Some(&json!("2.0")) => {
                    rpc_error(-32600, "expected jsonrpc 2.0")
                }
                None => rpc_error(-32600, "missing method"),
                Some("initialize") => {
                    let out = server.initialize(&params).await;
                    ready |= out.is_ok();
                    envelope(out)
                }
                Some("ping") => envelope(Ok(json!({}))),
                Some("tools/list") if !ready => rpc_error(-32600, "call initialize first"),
                Some("tools/list") => envelope(Ok(json!({"tools": tools_schema()}))),
                Some("tools/call") if !ready => rpc_error(-32600, "call initialize first"),
                Some("tools/call") => {
                    let cancel = params.get("name").and_then(Value::as_str) == Some("oms_agents")
                        && params.pointer("/arguments/action").and_then(Value::as_str)
                            == Some("cancel");
                    if cancel {
                        let server = server.clone();
                        tokio::spawn(async move {
                            server
                                .reply(id, envelope(server.call_tool(params).await))
                                .await;
                        });
                        continue;
                    }
                    let Ok(permit) = server.slots.clone().try_acquire_owned() else {
                        server
                            .reply(
                                id,
                                rpc_error(
                                    -32000,
                                    &format!("{CONCURRENT} requests are already open"),
                                ),
                            )
                            .await;
                        continue;
                    };
                    let server = server.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        server
                            .reply(id, envelope(server.call_tool(params).await))
                            .await;
                    });
                    continue;
                }
                Some(other) => rpc_error(-32601, &format!("unknown method `{other}`")),
            };
            server.reply(id, body).await;
        }
    };
    tokio::select! {
        () = read => {}
        () = stop => {}
        () = server.out.closed() => {}
    }
    if let Ok(manager) = &server.manager {
        let cwds: Vec<String> = server.claimed_cwds.lock().await.iter().cloned().collect();
        for cwd in cwds {
            let _ = board::release(&manager.store, Path::new(&cwd), &server.session, None).await;
        }
        manager.shutdown().await;
    }
    drop(server);
    let _ = tokio::time::timeout(Duration::from_millis(500), writer).await;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClientIdentity {
    program: String,
    label: Option<String>,
}

impl Default for ClientIdentity {
    fn default() -> Self {
        Self {
            program: "cli".into(),
            label: None,
        }
    }
}

fn infer_client(params: &Value) -> ClientIdentity {
    let Some(raw) = params.pointer("/clientInfo/name").and_then(Value::as_str) else {
        return ClientIdentity::default();
    };
    let lower = raw.to_ascii_lowercase();
    let program = if lower.contains("claude") {
        "claude"
    } else if lower.contains("codex") {
        "codex"
    } else if lower.contains("antigravity") || lower.contains("agy") {
        "agy"
    } else if lower == "pi" || lower.starts_with("pi-") || lower.starts_with("pi ") {
        "pi"
    } else {
        "cli"
    };
    let trimmed = raw.trim();
    let label = (!trimmed.is_empty()
        && trimmed.len() <= board::MAX_LABEL_BYTES
        && !trimmed.chars().any(char::is_control)
        && scrub::redact(trimmed) == trimmed)
        .then(|| trimmed.to_owned());
    ClientIdentity {
        program: program.into(),
        label,
    }
}

struct Server {
    manager: Result<Arc<Manager>>,
    out: mpsc::Sender<Value>,
    slots: Arc<Semaphore>,
    session: String,
    client: Mutex<ClientIdentity>,
    claimed_cwds: Mutex<BTreeSet<String>>,
}

impl Server {
    async fn reply(&self, id: Value, body: Value) {
        let mut row = json!({"jsonrpc": "2.0", "id": id});
        if let (Some(row), Value::Object(body)) = (row.as_object_mut(), body) {
            row.extend(body);
        }
        let _ = self.out.send(row).await;
    }

    async fn initialize(&self, params: &Value) -> std::result::Result<Value, (i32, String)> {
        let manager = self.manager.as_ref().map_err(|e| (-32000, e.to_string()))?;
        let (_, settled) = manager.recover().map_err(|e| (-32000, e.to_string()))?;
        if let Ok(done) = tokio::time::timeout(RECOVERY, settled).await {
            done.map_err(std::io::Error::from)
                .map_err(|e| (-32000, e.to_string()))?
                .map_err(|e| (-32000, e.to_string()))?;
        }
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        let version = requested
            .filter(|v| SUPPORTED_VERSIONS.contains(v))
            .unwrap_or("2025-03-26");
        *self.client.lock().await = infer_client(params);
        Ok(json!({
            "protocolVersion": version,
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "oms", "version": oms_core::VERSION},
        }))
    }

    async fn call_tool(&self, params: Value) -> std::result::Result<Value, (i32, String)> {
        let Some(obj) = params.as_object() else {
            return Err((-32602, "params must be an object".into()));
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            return Err((-32602, "missing tool name".into()));
        };
        let args = match obj.get("arguments") {
            None => Value::Object(Map::new()),
            Some(v @ Value::Object(_)) => v.clone(),
            Some(_) => return Err((-32602, "arguments must be an object".into())),
        };
        if !matches!(
            name,
            "oms_agents"
                | "oms_team"
                | "oms_status"
                | "oms_memory"
                | "oms_changes"
                | "oms_schedule"
                | "oms_board"
        ) {
            return Err((-32602, format!("unknown tool `{name}`")));
        }
        let manager = match &self.manager {
            Ok(m) => m,
            Err(e) => return Ok(tool_error(&e.to_string())),
        };
        if let Err(e) = checked(name, &args) {
            return Ok(tool_error(&e.to_string()));
        }
        let outcome = match name {
            "oms_agents" => self.tool_agents(manager, &args).await,
            "oms_team" => self.tool_team(manager, &args).await,
            "oms_status" => self.tool_status(manager, &args).await,
            "oms_memory" => self.tool_memory(manager, &args).await,
            "oms_changes" => self.tool_changes(manager, &args).await,
            "oms_schedule" => self.tool_schedule(manager, &args).await,
            "oms_board" => self.tool_board(manager, &args).await,
            _ => unreachable!(),
        };
        Ok(match outcome {
            Ok(val) => tool_ok(&val),
            Err(e) => tool_error(&e.to_string()),
        })
    }

    async fn tool_agents(&self, manager: &Arc<Manager>, args: &Value) -> Result<Value> {
        let action = need_str(args, "action")?;
        match action {
            "ask" | "delegate" | "review" | "verify" => {
                let task = need_str(args, "task")?.to_string();
                let cwd = default_cwd(args)?;
                let write = opt_bool(args, "write").unwrap_or(false);
                let wait = opt_bool(args, "wait").unwrap_or(true);
                let req = RunRequest {
                    action: parse_enum(json!(action))?,
                    task,
                    cwd,
                    mode: write.then_some(Mode::Write),
                    provider: opt_str(args, "provider"),
                    model: opt_str(args, "model"),
                    effort: opt_str(args, "effort"),
                    profile: opt_parse(args, "profile")?,
                    timeout_secs: opt_u64(args, "timeout_secs"),
                    continue_run: opt_str(args, "continue_run"),
                    base: opt_str(args, "base"),
                    verify: opt_str(args, "verify"),
                    of: opt_str(args, "of"),
                    requirements: Requirements {
                        preference: opt_parse::<Preference>(args, "preference")?,
                        task_kind: opt_str(args, "task_kind"),
                        route_id: opt_str(args, "route_id"),
                    },
                    // Never auto-consent to paid/metered billing from MCP.
                    paid: None,
                    standing: None,
                    session: Some(self.session.clone()),
                    ..Default::default()
                };
                let started = manager.start(req).await?;
                if !wait {
                    return Ok(json!({
                        "run": rpc::view(&started.run),
                        "duplicate": started.duplicate,
                    }));
                }
                let run = manager.wait(&started.run.id).await?;
                let raw = manager.store.result(&run.id)?;
                let (text, cut) = cap_text(&raw, 0, TEXT_LIMIT);
                Ok(json!({
                    "run": rpc::view(&run),
                    "text": text,
                    "truncated_bytes": cut,
                    "duplicate": started.duplicate,
                    "patch_summary": {
                        "changed_files": run.changed_files,
                        "verified": run.verified,
                    },
                }))
            }
            "job" => {
                let command = need_str(args, "command")?.to_string();
                let cwd = default_cwd(args)?;
                let wait = opt_bool(args, "wait").unwrap_or(true);
                let req = JobRequest {
                    command,
                    cwd,
                    env: std::env::vars().collect(),
                    name: opt_str(args, "name"),
                    timeout_secs: opt_u64(args, "timeout_secs"),
                    session: Some(self.session.clone()),
                    shell: opt_str(args, "shell"),
                    sandbox: opt_bool(args, "sandbox").unwrap_or(false),
                    record_workspace: true,
                    goal_check: None,
                    request_root: None,
                    receipt: None,
                };
                let started = manager.start_job(req)?;
                if !wait {
                    return Ok(json!({"run": rpc::view(&started)}));
                }
                let run = manager.wait(&started.id).await?;
                // The end of it: there a command says why it failed.
                let (text, next) = manager.store.transcript(&run.id, None, TEXT_LIMIT as u64)?;
                Ok(json!({
                    "run": rpc::view(&run),
                    "text": text,
                    "truncated_bytes": next.saturating_sub(text.len() as u64),
                }))
            }
            "result" => {
                let id = need_str(args, "id")?.to_string();
                let run = if opt_bool(args, "wait").unwrap_or(false) {
                    manager.wait(&id).await?
                } else {
                    manager.get(&id)?
                };
                if let Some(verdict) = opt_parse::<Verdict>(args, "verdict")? {
                    let judged = manager.judge(&id, verdict)?;
                    if args.get("offset").is_none()
                        && args.get("files").is_none()
                        && args.get("transcript").is_none()
                        && args.get("patch").is_none()
                    {
                        return Ok(json!({"run": rpc::view(&judged), "verdict_recorded": verdict}));
                    }
                }
                if let Some(page) = opt_u64(args, "files") {
                    let page = usize::try_from(page)
                        .map_err(|_| Failure::invalid("files page out of range"))?;
                    let (text, next) = manager.store.review_files(&id, page)?;
                    return Ok(json!({"run": rpc::view(&run), "text": text, "next_page": next}));
                }
                if opt_bool(args, "transcript").unwrap_or(false) {
                    let offset = opt_u64(args, "offset");
                    let (text, next) = manager.store.transcript(&id, offset, TEXT_LIMIT as u64)?;
                    return Ok(json!({
                        "run": rpc::view(&run),
                        "text": text,
                        "next_offset": next,
                    }));
                }
                if opt_bool(args, "patch").unwrap_or(false) {
                    let patch = manager.patch(&id).await?;
                    let (text, cut) = cap_text(&patch.text, 0, TEXT_LIMIT);
                    return Ok(json!({
                        "run": rpc::view(&run),
                        "files": patch.files,
                        "text": text,
                        "truncated_bytes": cut + patch.cut as usize,
                        "tree": patch.tree,
                    }));
                }
                let raw = manager.store.result(&id)?;
                let offset = opt_u64(args, "offset").unwrap_or(0) as usize;
                let (text, left) = cap_text(&raw, offset, TEXT_LIMIT);
                let checked_by: Vec<Value> = run
                    .checked_by
                    .iter()
                    .filter_map(|cid| manager.get(cid).ok())
                    .map(|r| {
                        let said = |n: &&String| {
                            n.starts_with("independen") || n.starts_with("not independent")
                        };
                        json!({
                            "id": r.id,
                            "provider": r.provider,
                            "model": r.served_model.or(r.model),
                            "status": r.status,
                            "independence": r.route.iter().find(said),
                        })
                    })
                    .collect();
                let mut out = json!({
                    "run": rpc::view(&run),
                    "text": text,
                    "remaining_bytes": left,
                });
                if !checked_by.is_empty() {
                    out["checked_by"] = Value::Array(checked_by);
                }
                Ok(out)
            }
            "steer" => {
                let id = need_str(args, "id")?;
                let text = need_str(args, "text")?;
                let key = opt_str(args, "key");
                let steered = manager
                    .steer(id, text, key.as_deref(), Some(&self.session))
                    .await?;
                Ok(json!({
                    "run": rpc::view(&steered.run),
                    "delivery": steered.delivery,
                    "why": steered.why,
                    "duplicate": steered.duplicate,
                }))
            }
            "cancel" => {
                let id = need_str(args, "id")?.to_string();
                let manager = Arc::clone(manager);
                let run = ai::blocking(move || manager.cancel(&id)).await?;
                Ok(json!({"run": rpc::view(&run)}))
            }
            "list" => {
                let cwd = opt_str(args, "cwd");
                let limit = opt_u64(args, "limit").unwrap_or(20).clamp(1, 100) as usize;
                let all_sessions = opt_bool(args, "all_sessions").unwrap_or(false);
                let session = (!all_sessions).then_some(self.session.as_str());
                let runs = manager.list_in(session, cwd.as_deref(), limit)?;
                let views: Vec<Value> = runs.iter().map(rpc::view).collect();
                Ok(json!({"runs": views}))
            }
            other => Err(Failure::invalid(format!(
                "unknown oms_agents action `{other}`"
            ))),
        }
    }

    async fn tool_team(&self, manager: &Arc<Manager>, args: &Value) -> Result<Value> {
        let action = need_str(args, "action")?;
        match action {
            "independent" => {
                let task = need_str(args, "task")?.to_string();
                let cwd = default_cwd(args)?;
                let review = opt_bool(args, "review").unwrap_or(false);
                let wait = opt_bool(args, "wait").unwrap_or(true);
                let accounts: Vec<String> = match args.get("accounts") {
                    None => Vec::new(),
                    Some(v) => serde_json::from_value(v.clone())
                        .map_err(|e| Failure::invalid(format!("accounts must be strings: {e}")))?,
                };
                let req = RunRequest {
                    action: if review { Action::Review } else { Action::Ask },
                    task,
                    cwd,
                    base: opt_str(args, "base"),
                    profile: opt_parse(args, "profile")?,
                    timeout_secs: opt_u64(args, "timeout_secs"),
                    session: Some(self.session.clone()),
                    ..Default::default()
                };
                let report = manager.independent(req, accounts).await?;
                let report = if wait {
                    manager.wait_group(&report.group.id).await?
                } else {
                    report
                };
                Ok(ai::group_view(&report))
            }
            "batch" => {
                let parts_val = args
                    .get("parts")
                    .ok_or_else(|| Failure::invalid("missing `parts`"))?;
                let parts: Vec<Task> = serde_json::from_value(parts_val.clone())
                    .map_err(|e| Failure::invalid(format!("invalid `parts`: {e}")))?;
                let cwd = default_cwd(args)?;
                let wait = opt_bool(args, "wait").unwrap_or(true);
                let req = RunRequest {
                    action: Action::Delegate,
                    mode: Some(Mode::Write),
                    task: opt_str(args, "task").unwrap_or_else(|| "batch".into()),
                    cwd,
                    verify: opt_str(args, "verify"),
                    profile: opt_parse(args, "profile")?,
                    timeout_secs: opt_u64(args, "timeout_secs"),
                    session: Some(self.session.clone()),
                    ..Default::default()
                };
                let retry_of = opt_str(args, "retry_of");
                let report = manager.start_batch(req, parts, retry_of).await?;
                let report = if wait {
                    manager.wait_group(&report.group.id).await?
                } else {
                    report
                };
                Ok(ai::group_view(&report))
            }
            "result" => {
                let id = need_str(args, "id")?;
                let wait = opt_bool(args, "wait").unwrap_or(false);
                let report = if wait {
                    manager.wait_group(id).await?
                } else {
                    manager.group(id).await?
                };
                Ok(ai::group_view(&report))
            }
            "cancel" => {
                let id = need_str(args, "id")?;
                Ok(ai::group_view(&manager.cancel_group(id).await?))
            }
            other => Err(Failure::invalid(format!(
                "unknown oms_team action `{other}`"
            ))),
        }
    }

    async fn tool_status(&self, manager: &Arc<Manager>, args: &Value) -> Result<Value> {
        let about = need_str(args, "about")?;
        match about {
            "providers" => {
                let refresh = opt_bool(args, "refresh").unwrap_or(false);
                let providers = manager.statuses(&manager.ids(), refresh).await;
                Ok(json!({
                    "providers": providers,
                    "scope": manager.cfg.worker_scope(),
                }))
            }
            "models" => {
                let refresh = opt_bool(args, "refresh").unwrap_or(false);
                let all = opt_bool(args, "all").unwrap_or(false);
                let wanted: Vec<String> = match opt_str(args, "provider") {
                    Some(id) => {
                        manager.cfg.login(&id)?;
                        vec![id]
                    }
                    None => manager.ids().into_iter().map(str::to_owned).collect(),
                };
                let refs: Vec<&str> = wanted.iter().map(String::as_str).collect();
                let providers = manager.statuses(&refs, refresh).await;
                let shelves = catalog::shelves(&providers, &manager.cfg, oms_core::now());
                let models: Vec<Value> = providers
                    .iter()
                    .map(|p| {
                        let shelf = shelves.iter().find(|s| s.id == p.id);
                        let lines = shelf.map(|s| if all { &s.all } else { &s.lines });
                        json!({"provider": p.id, "source": p.models_source, "lines": lines, "models": p.models})
                    })
                    .collect();
                Ok(json!({"models": models, "scope": manager.cfg.worker_scope()}))
            }
            "routes" => {
                let cwd = default_cwd(args)?;
                let write = opt_bool(args, "write").unwrap_or(false);
                let req = RunRequest {
                    action: opt_parse::<Action>(args, "action")?.unwrap_or(Action::Ask),
                    task: opt_str(args, "task").unwrap_or_else(|| "route preview".into()),
                    cwd,
                    mode: write.then_some(Mode::Write),
                    provider: opt_str(args, "provider"),
                    model: opt_str(args, "model"),
                    effort: opt_str(args, "effort"),
                    profile: opt_parse(args, "profile")?,
                    of: opt_str(args, "of"),
                    requirements: Requirements {
                        preference: opt_parse::<Preference>(args, "preference")?,
                        task_kind: opt_str(args, "task_kind"),
                        route_id: None,
                    },
                    session: Some(self.session.clone()),
                    ..Default::default()
                };
                if opt_bool(args, "candidates").unwrap_or(false) {
                    manager.routes(&req).await
                } else {
                    Ok(manager.route(&req).await?.0.json())
                }
            }
            "usage" => {
                if let Some(root) = opt_str(args, "request") {
                    let store = manager.store.clone();
                    let summary = ai::blocking(move || usage::request::read(&store, &root)).await?;
                    let text = summary.text();
                    return Ok(json!({"summary": summary, "text": text}));
                }
                let days = opt_u64(args, "days").unwrap_or(7).clamp(1, 90) as i64;
                let by: usage::By = opt_parse(args, "by")?.unwrap_or(usage::By::Provider);
                let store = manager.store.clone();
                let (summary, text) = ai::blocking(move || {
                    let s = usage::summary(&store, days * 86_400, by);
                    let t = usage::text(&s);
                    Ok((s, t))
                })
                .await?;
                Ok(json!({"summary": summary, "text": text}))
            }
            "projects" => {
                let cwd = default_cwd(args)?;
                let store = manager.store.clone();
                let list = ai::blocking(move || {
                    Ok(projects::overview(&store, &cwd, vec![], oms_core::now()))
                })
                .await?;
                Ok(json!({"projects": list}))
            }
            "machines" => {
                let cwd = default_cwd(args)?;
                let machine = opt_str(args, "machine");
                let refresh = opt_bool(args, "refresh").unwrap_or(false);
                ai::machines_status(manager, &cwd, machine.as_deref(), refresh).await
            }
            "jobs" => {
                let machine = opt_str(args, "machine");
                let log = opt_str(args, "log");
                let failed = opt_bool(args, "failed").unwrap_or(false);
                let since_secs = opt_u64(args, "since_secs").map(|n| n as i64);
                let refresh = opt_bool(args, "refresh").unwrap_or(false);
                ai::machines_jobs(
                    manager,
                    machine.as_deref(),
                    log.as_deref(),
                    failed,
                    since_secs,
                    refresh,
                )
                .await
            }
            "fit" => {
                let cwd = default_cwd(args)?;
                let machine = opt_str(args, "machine");
                let refresh = opt_bool(args, "refresh").unwrap_or(false);
                let want = cluster::Want {
                    gpus: opt_u64(args, "gpus").unwrap_or(0),
                    gpu_type: opt_str(args, "gpu_type"),
                    vram_gb: opt_u64(args, "vram_gb"),
                    cpus: opt_u64(args, "cpus"),
                    memory_gb: opt_u64(args, "memory_gb"),
                    hours: opt_u64(args, "hours"),
                    data: opt_str(args, "data"),
                    build_cache: opt_str(args, "build_cache"),
                    command: opt_str(args, "command"),
                };
                ai::machines_fit(manager, &cwd, machine.as_deref(), want, refresh).await
            }
            other => Err(Failure::invalid(format!(
                "unknown oms_status about `{other}`"
            ))),
        }
    }

    async fn tool_memory(&self, manager: &Arc<Manager>, args: &Value) -> Result<Value> {
        let action = need_str(args, "action")?;
        let cwd = default_cwd(args)?;
        match action {
            "recall" => {
                let query = opt_str(args, "query");
                let prefer = opt_str(args, "prefer");
                let obsolete = opt_bool(args, "obsolete").unwrap_or(false);
                let limit = opt_u64(args, "limit").unwrap_or(50) as usize;
                ai::memory_recall(manager, &cwd, query, prefer, obsolete, limit).await
            }
            "save" => {
                let note: oms_core::memory::Save = serde_json::from_value(json!({
                    "content": need_str(args, "content")?,
                    "scope": opt_str(args, "scope").unwrap_or_else(|| "project".into()),
                    "kind": opt_str(args, "kind").unwrap_or_else(|| "fact".into()),
                    "source": "inferred",
                    "key": opt_str(args, "key"),
                    "replace": opt_str(args, "replace"),
                }))
                .map_err(|e| Failure::invalid(e.to_string()))?;
                let related_run = opt_str(args, "related_run");
                let session = related_run.as_ref().map(|_| self.session.clone());
                ai::memory_save(manager, &cwd, note, related_run, session).await
            }
            "forget" => {
                let id = need_str(args, "id")?;
                ai::memory_forget(manager, &cwd, id).await
            }
            other => Err(Failure::invalid(format!(
                "unknown oms_memory action `{other}`"
            ))),
        }
    }

    async fn tool_changes(&self, manager: &Arc<Manager>, args: &Value) -> Result<Value> {
        let action = need_str(args, "action")?;
        let cwd = default_cwd(args)?;
        match action {
            "list" => {
                let list = manager.history_list(&cwd).await?;
                serde_json::to_value(list).map_err(|e| Failure::invalid(e.to_string()))
            }
            "show" => {
                let id = need_str(args, "id")?.to_string();
                let files: Vec<String> = match args.get("files") {
                    None => Vec::new(),
                    Some(v) => serde_json::from_value(v.clone())
                        .map_err(|e| Failure::invalid(format!("files must be strings: {e}")))?,
                };
                let shown = manager
                    .show_change(&history::Request {
                        cwd,
                        id,
                        files,
                        ..Default::default()
                    })
                    .await?;
                let (text, cut) = cap_text(&shown.text, 0, TEXT_LIMIT);
                Ok(json!({
                    "files": shown.files,
                    "total": shown.total,
                    "left_out": shown.left_out,
                    "text": text,
                    "truncated_bytes": cut,
                }))
            }
            "recheck" => {
                let id = need_str(args, "id")?.to_string();
                let command = need_str(args, "command")?;
                let base = opt_str(args, "base");
                let mut ids: Vec<String> = match args.get("after") {
                    None => Vec::new(),
                    Some(v) => serde_json::from_value(v.clone())
                        .map_err(|e| Failure::invalid(format!("after must be strings: {e}")))?,
                };
                ids.push(id);
                let (_keep, stop) = tokio::sync::watch::channel(false);
                let checked = manager
                    .recheck(Path::new(&cwd), ids, base.as_deref(), command, stop)
                    .await?;
                serde_json::to_value(checked).map_err(|e| Failure::invalid(e.to_string()))
            }
            other => Err(Failure::invalid(format!(
                "unknown oms_changes action `{other}`"
            ))),
        }
    }

    async fn tool_schedule(&self, manager: &Arc<Manager>, args: &Value) -> Result<Value> {
        let action = need_str(args, "action")?;
        match action {
            "list" => {
                if let Some(id) = opt_str(args, "id") {
                    let store = manager.store.clone();
                    return ai::blocking(move || ai::schedule_show(&store, &id)).await;
                }
                let all_flag = opt_bool(args, "all").unwrap_or(false);
                let store = manager.store.clone();
                ai::blocking(move || {
                    let mut all = schedule::load(&store)?;
                    all.retain(|s| {
                        all_flag
                            || matches!(s.state, schedule::State::Active | schedule::State::Paused)
                            || s.history.iter().any(|f| {
                                matches!(
                                    f.outcome,
                                    schedule::Outcome::Starting | schedule::Outcome::Started
                                )
                            })
                            || !s.pending.is_empty()
                    });
                    for s in &mut all {
                        let over = s.history.len().saturating_sub(5);
                        s.history.drain(..over);
                    }
                    Ok(json!({"schedules": all, "timer": schedule::timer(&store)}))
                })
                .await
            }
            "add" => {
                let cwd = default_cwd(args)?;
                let mut map = Map::new();
                map.insert("session".into(), Value::String(self.session.clone()));
                map.insert("cwd".into(), Value::String(cwd));
                for key in [
                    "task",
                    "action",
                    "at",
                    "after_run",
                    "after_condition",
                    "watch",
                    "ci",
                    "until",
                    "provider",
                    "model",
                ] {
                    let src = if key == "action" { "agent_action" } else { key };
                    if let Some(v) = args.get(src) {
                        map.insert(key.into(), v.clone());
                    }
                }
                for key in ["in_minutes", "every_minutes"] {
                    if let Some(v) = args.get(key) {
                        map.insert(key.into(), v.clone());
                    }
                }
                let add: schedule::Add = serde_json::from_value(Value::Object(map))
                    .map_err(|e| Failure::invalid(format!("invalid schedule arguments: {e}")))?;
                ai::schedule_add(manager, add).await
            }
            "cancel" => {
                let id = need_str(args, "id")?.to_string();
                let store = manager.store.clone();
                let s = ai::blocking(move || {
                    let ch = schedule::Change {
                        id,
                        op: schedule::Op::Cancel,
                        due: None,
                        approved: false,
                    };
                    let s =
                        schedule::update(&store, &ch, oms_core::now(), &schedule::local_offset)?;
                    schedule::settled(&store);
                    Ok(s)
                })
                .await?;
                Ok(json!({"schedule": s}))
            }
            other => Err(Failure::invalid(format!(
                "unknown oms_schedule action `{other}`"
            ))),
        }
    }

    async fn tool_board(&self, manager: &Arc<Manager>, args: &Value) -> Result<Value> {
        let action = need_str(args, "action")?;
        let cwd = default_cwd(args)?;
        let dir = Path::new(&cwd);
        let proc_id = oms_core::process::identify(std::process::id() as i32);
        match action {
            "read" => {
                let snapshot = board::read(&manager.store, dir).await?;
                let canon_cwd = std::fs::canonicalize(dir)
                    .ok()
                    .map(|p| p.display().to_string());
                let pi_sessions = ai::blocking(move || {
                    let all = crate::session::sessions();
                    let matching: Vec<_> = all
                        .into_iter()
                        .filter(|s| {
                            let s_canon = std::fs::canonicalize(&s.directory)
                                .ok()
                                .map(|p| p.display().to_string());
                            canon_cwd.is_some() && s_canon == canon_cwd
                        })
                        .take(32)
                        .collect();
                    Ok(matching)
                })
                .await
                .unwrap_or_default();
                let mut out = json!(snapshot);
                out["pi_sessions"] = json!(pi_sessions);
                let serialized = serde_json::to_string_pretty(&out).unwrap_or_default();
                if serialized.len() > TEXT_LIMIT {
                    let (text, cut) = cap_text(&serialized, 0, TEXT_LIMIT);
                    return Ok(json!({
                        "project": snapshot.project,
                        "truncated_bytes": cut,
                        "text": text,
                    }));
                }
                Ok(out)
            }
            "post" => {
                let text = need_str(args, "text")?.to_string();
                let target = opt_str(args, "target").unwrap_or_else(|| "all".into());
                let client = self.client.lock().await.clone();
                let program = opt_str(args, "program").unwrap_or(client.program);
                let label = opt_str(args, "label").or(client.label);
                let id = opt_str(args, "id");
                let saved = board::post(
                    &manager.store,
                    dir,
                    board::PostInput {
                        id,
                        author: self.session.clone(),
                        program,
                        target,
                        text,
                        label,
                        process: proc_id,
                        max_bytes: 16 * 1024,
                    },
                )
                .await?;
                Ok(json!({
                    "id": saved.id,
                    "duplicate": saved.duplicate,
                    "project": saved.board.project,
                    "posts_count": saved.board.posts.len(),
                }))
            }
            "claim" => {
                let files: Vec<String> = match args.get("files").and_then(Value::as_array) {
                    Some(list) => list
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                    None => Vec::new(),
                };
                if files.is_empty() {
                    return Err(Failure::invalid("missing `files` array for claim"));
                }
                let client = self.client.lock().await.clone();
                let program = opt_str(args, "program").unwrap_or(client.program);
                let label = opt_str(args, "label").or(client.label);
                let claimed = board::claim(
                    &manager.store,
                    dir,
                    board::ClaimInput {
                        owner: self.session.clone(),
                        program,
                        files,
                        label,
                        process: proc_id,
                    },
                )
                .await?;
                self.claimed_cwds.lock().await.insert(cwd);
                Ok(json!({
                    "claims": claimed.claims,
                    "conflicts": claimed.conflicts,
                }))
            }
            "release" => {
                let files: Option<Vec<String>> = match args.get("files") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(list)) => {
                        let parsed: Vec<String> = list
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        if parsed.is_empty() {
                            return Err(Failure::invalid("`files` must be non-empty when given"));
                        }
                        Some(parsed)
                    }
                    Some(_) => return Err(Failure::invalid("`files` must be an array")),
                };
                let release_all = files.is_none();
                let snapshot = board::release(&manager.store, dir, &self.session, files).await?;
                if release_all {
                    self.claimed_cwds.lock().await.remove(&cwd);
                }
                Ok(json!({
                    "claims": snapshot.claims,
                    "conflicts": snapshot.conflicts,
                }))
            }
            other => Err(Failure::invalid(format!(
                "unknown oms_board action `{other}`"
            ))),
        }
    }
}

fn tools_schema() -> Value {
    let agents = json!({
        "name": "oms_agents",
        "description": "Run or inspect supervised coding agents (Codex, Claude, AGY, Kiro, Pi) and tracked shell commands using the user's own logins. Subscription/local only; write runs edit isolated worktrees and never touch the checkout.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["ask", "delegate", "review", "verify", "job", "result", "steer", "cancel", "list"]},
                "task": {"type": "string"},
                "command": {"type": "string"},
                "id": {"type": "string"},
                "of": {"type": "string", "description": "Ended run ID to verify independently."},
                "continue_run": {"type": "string"},
                "write": {"type": "boolean"},
                "verify": {"type": "string", "description": "Sandbox check command for a write run."},
                "base": {"type": "string", "description": "Git ref or range for review."},
                "provider": {"type": "string"},
                "model": {"type": "string"},
                "effort": {"type": "string"},
                "profile": {"type": "string", "enum": ["fast", "scoped", "balanced", "deep"]},
                "preference": {"type": "string", "enum": ["balanced", "prefer-local", "local-only", "subscription-only", "quality-first"]},
                "task_kind": {"type": "string"},
                "route_id": {"type": "string"},
                "cwd": {"type": "string"},
                "name": {"type": "string"},
                "shell": {"type": "string"},
                "sandbox": {"type": "boolean"},
                "timeout_secs": {"type": "integer", "minimum": 1},
                "wait": {"type": "boolean"},
                "text": {"type": "string", "description": "Steering instruction for a live worker."},
                "key": {"type": "string"},
                "offset": {"type": "integer", "minimum": 0},
                "files": {"type": "integer", "minimum": 1},
                "transcript": {"type": "boolean"},
                "patch": {"type": "boolean"},
                "verdict": {"type": "string", "enum": ["accepted", "partially-accepted", "rejected", "superseded"]},
                "limit": {"type": "integer", "minimum": 1, "maximum": 100},
                "all_sessions": {"type": "boolean"}
            },
            "required": ["action"]
        }
    });
    let team = json!({
        "name": "oms_team",
        "description": "Run independent multi-account comparisons or parallel scoped write batches with optional sandboxed integration checks.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["independent", "batch", "result", "cancel"]},
                "id": {"type": "string"},
                "task": {"type": "string"},
                "cwd": {"type": "string"},
                "review": {"type": "boolean"},
                "base": {"type": "string"},
                "accounts": {"type": "array", "items": {"type": "string"}},
                "parts": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "task": {"type": "string"},
                            "scope": {"type": "array", "items": {"type": "string"}},
                            "after": {"type": "array", "items": {"type": "integer"}}
                        },
                        "required": ["task"]
                    }
                },
                "verify": {"type": "string"},
                "retry_of": {"type": "string"},
                "profile": {"type": "string", "enum": ["fast", "scoped", "balanced", "deep"]},
                "timeout_secs": {"type": "integer", "minimum": 1},
                "wait": {"type": "boolean"}
            },
            "required": ["action"]
        }
    });
    let status = json!({
        "name": "oms_status",
        "description": "Inspect providers, models, dry-run routes, usage, projects, registered machines, Slurm jobs, or compute fit.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "about": {"type": "string", "enum": ["providers", "models", "routes", "usage", "projects", "machines", "jobs", "fit"]},
                "cwd": {"type": "string"},
                "refresh": {"type": "boolean"},
                "provider": {"type": "string"},
                "model": {"type": "string"},
                "effort": {"type": "string"},
                "action": {"type": "string", "enum": ["ask", "delegate", "review", "verify"]},
                "task": {"type": "string"},
                "write": {"type": "boolean"},
                "of": {"type": "string"},
                "profile": {"type": "string", "enum": ["fast", "scoped", "balanced", "deep"]},
                "preference": {"type": "string", "enum": ["balanced", "prefer-local", "local-only", "subscription-only", "quality-first"]},
                "task_kind": {"type": "string"},
                "candidates": {"type": "boolean"},
                "all": {"type": "boolean"},
                "days": {"type": "integer", "minimum": 1, "maximum": 90},
                "by": {"type": "string", "enum": ["provider", "login", "model", "route", "action"]},
                "request": {"type": "string"},
                "machine": {"type": "string"},
                "log": {"type": "string"},
                "failed": {"type": "boolean"},
                "since_secs": {"type": "integer", "minimum": 1},
                "gpus": {"type": "integer", "minimum": 0},
                "gpu_type": {"type": "string"},
                "vram_gb": {"type": "integer", "minimum": 0},
                "cpus": {"type": "integer", "minimum": 0},
                "memory_gb": {"type": "integer", "minimum": 0},
                "hours": {"type": "integer", "minimum": 0},
                "data": {"type": "string"},
                "build_cache": {"type": "string"},
                "command": {"type": "string"}
            },
            "required": ["about"]
        }
    });
    let memory = json!({
        "name": "oms_memory",
        "description": "Recall, save (inferred only), or retire cross-session project notes. Secrets and user/machine scopes are refused by the core.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["recall", "save", "forget"]},
                "cwd": {"type": "string"},
                "query": {"type": "string"},
                "prefer": {"type": "string"},
                "obsolete": {"type": "boolean"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 200},
                "content": {"type": "string"},
                "scope": {"type": "string", "enum": ["project", "task", "experiment"]},
                "kind": {"type": "string", "enum": ["fact", "environment", "successful_procedure", "failure"]},
                "key": {"type": "string"},
                "replace": {"type": "string"},
                "related_run": {"type": "string"},
                "id": {"type": "string"}
            },
            "required": ["action"]
        }
    });
    let changes = json!({
        "name": "oms_changes",
        "description": "Inspect recorded workspace checkpoints/patches or run an isolated offline recheck. Never applies files to the checkout.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "show", "recheck"]},
                "cwd": {"type": "string"},
                "id": {"type": "string"},
                "files": {"type": "array", "items": {"type": "string"}},
                "command": {"type": "string"},
                "base": {"type": "string"},
                "after": {"type": "array", "items": {"type": "string"}}
            },
            "required": ["action"]
        }
    });
    let schedule = json!({
        "name": "oms_schedule",
        "description": "List, cancel, or schedule one-shot read-only agent runs (recurring schedules require interactive approval in Pi).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["list", "add", "cancel"]},
                "id": {"type": "string"},
                "all": {"type": "boolean"},
                "cwd": {"type": "string"},
                "task": {"type": "string"},
                "agent_action": {"type": "string", "enum": ["ask", "review", "verify", "delegate"]},
                "at": {"type": "string"},
                "in_minutes": {"type": "integer", "minimum": 0},
                "every_minutes": {"type": "integer", "minimum": 5},
                "after_run": {"type": "string"},
                "after_condition": {"type": "string", "enum": ["completed", "succeeded", "failed", "cancelled", "artifacts_verified"]},
                "watch": {"type": "string"},
                "ci": {"type": "string", "enum": ["done", "failed"]},
                "until": {"type": "string"},
                "provider": {"type": "string"},
                "model": {"type": "string"}
            },
            "required": ["action"]
        }
    });
    let board = json!({
        "name": "oms_board",
        "description": "Shared project workspace board across Pi, Claude Code, Codex, Antigravity, CLI and oms web. Read active shells/runs, untrusted notes, and advisory file claims; post notes/handoffs; claim or release project-relative files to avoid edit collisions.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["read", "post", "claim", "release"]},
                "cwd": {"type": "string"},
                "text": {"type": "string", "description": "Public note or handoff text (untrusted data, no secrets)."},
                "target": {"type": "string", "enum": ["all", "pi", "claude", "codex", "agy"]},
                "program": {"type": "string", "enum": ["claude", "codex", "agy", "pi", "shell", "cli"], "description": "Defaults to the connected MCP client (claude, codex, agy, pi, or cli)."},
                "label": {"type": "string", "description": "Optional short label for this session or task."},
                "id": {"type": "string", "description": "Optional 32-hex idempotency key for post."},
                "files": {"type": "array", "items": {"type": "string"}, "description": "1–32 project-relative paths for claim/release (omit on release to clear all own claims)."}
            },
            "required": ["action"]
        }
    });
    Value::Array(vec![agents, team, status, memory, changes, schedule, board])
}

/// What a client asks for is met or refused: an argument that nobody reads is neither.
fn checked(name: &str, args: &Value) -> Result<()> {
    let tools = tools_schema();
    let mut tools = tools.as_array().into_iter().flatten();
    let known = tools
        .find(|t| t["name"] == name)
        .map(|t| &t["inputSchema"]["properties"]);
    for (key, value) in args.as_object().into_iter().flatten() {
        let Some(want) = known.and_then(|k| k.get(key)) else {
            return Err(Failure::invalid(format!("unknown argument `{key}`")));
        };
        let kind = want["type"].as_str().unwrap_or_default();
        let fits = match kind {
            "string" => value.is_string(),
            "boolean" => value.is_boolean(),
            "integer" => value.is_u64(),
            _ => value.is_array(),
        };
        if !fits && !value.is_null() {
            return Err(Failure::invalid(format!("`{key}` must be of type {kind}")));
        }
    }
    Ok(())
}

fn cap_text(text: &str, offset: usize, limit: usize) -> (&str, usize) {
    let start = text.floor_char_boundary(offset.min(text.len()));
    let rest = &text[start..];
    let end = rest.floor_char_boundary(limit.min(rest.len()));
    (&rest[..end], rest.len() - end)
}

fn need_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Failure::invalid(format!("missing `{key}`")))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn opt_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn opt_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64)
}

fn opt_parse<T: serde::de::DeserializeOwned>(args: &Value, key: &str) -> Result<Option<T>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => parse_enum(v.clone()).map(Some),
    }
}

fn parse_enum<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    let normalized = match value {
        Value::String(s) => Value::String(s.replace('-', "_")),
        other => other,
    };
    serde_json::from_value(normalized).map_err(|e| Failure::invalid(e.to_string()))
}

fn default_cwd(args: &Value) -> Result<String> {
    match opt_str(args, "cwd") {
        Some(dir) if !dir.is_empty() => Ok(dir),
        _ => Ok(std::env::current_dir()?.display().to_string()),
    }
}

fn tool_ok(value: &Value) -> Value {
    let text = serde_json::to_string_pretty(value).unwrap_or_default();
    json!({
        "content": [{"type": "text", "text": scrub::redact(&text)}],
        "isError": false,
    })
}

fn tool_error(message: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": scrub::redact(message)}],
        "isError": true,
    })
}

fn envelope(result: std::result::Result<Value, (i32, String)>) -> Value {
    match result {
        Ok(val) => json!({"result": val}),
        Err((code, message)) => rpc_error(code, &message),
    }
}

fn rpc_error(code: i32, message: &str) -> Value {
    json!({"error": {"code": code, "message": scrub::redact(message)}})
}
