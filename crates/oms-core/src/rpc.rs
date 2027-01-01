//! JSON-RPC 2.0, one message per line. `docs/architecture.md` lists the
//! methods; `tests/fixtures/protocol.json` is the contract both sides test.
use crate::{
    PROTOCOL_VERSION, VERSION, blocking, cluster, github, goal, machines, memory,
    process::Lines,
    projects, remote,
    runs::{Manager, Notice, Report, Task},
    schedule,
    store::{PAGE, PART},
    types::{Failure, FailureKind, JobRequest, Result, RunRecord, RunRequest, Verdict},
    workspace,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::{path::Path, sync::Arc};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Semaphore, mpsc},
};

pub const METHODS: &[&str] = &[
    "initialize",
    "providers.list",
    "route.resolve",
    "agent.run",
    "delivery.pending",
    "delivery.ack",
    "agent.wait",
    "agent.list",
    "agent.get",
    "agent.result",
    "agent.output",
    "agent.events",
    "agent.patch",
    "agent.steer",
    "agent.cancel",
    "agent.withdraw",
    "agent.verdict",
    "agent.independent",
    "agent.batch",
    "agent.group",
    "projects.overview",
    "usage.turn",
    "usage.budget",
    "usage.summary",
    "job.start",
    "workspace.changes",
    "workspace.status",
    "github.status",
    "machines.status",
    "machines.jobs",
    "machines.fit",
    "history.list",
    "history.keep",
    "history.record",
    "history.show",
    "history.undo",
    "session.mail",
    "goal.sandbox",
    "goal.get",
    "goal.update",
    "memory.recall",
    "memory.save",
    "memory.forget",
    "schedule.set",
    "schedule.list",
    "shutdown",
];

/// Messages waiting for a slow reader. Progress is dropped beyond this;
/// replies and results wait.
const OUTBOX: usize = 256;
/// Requests answered at once. More are refused, so that input is always read
/// and a cancel always gets through.
const CONCURRENT: usize = 64;
/// How long an agent waits for each cluster.
const WAIT: std::time::Duration = std::time::Duration::from_secs(15);
/// How long the first answer waits for the work of a lost core.
const RECOVERY: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Initialize {
    protocol_version: u32,
    #[serde(default)]
    defer_goal_probe: bool,
    #[allow(dead_code)] // Accepted so that a client can name itself in captures.
    client: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mine {
    machine: Option<String>,
    log: Option<String>,
    #[serde(default)]
    failed: bool,
    since_secs: Option<i64>,
    #[serde(default)]
    refresh: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Providers {
    refresh: bool,
    local_health: bool,
    accounts_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Since {
    cwd: String,
    since: Option<String>,
    /// A look for a background command, which starts no turn.
    #[serde(default)]
    job: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    cwd: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Retain {
    cwd: String,
    id: String,
    release: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hosted {
    cwd: String,
    /// For a question of the user: not older than now.
    #[serde(default)]
    refresh: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Looked {
    cwd: String,
    #[serde(default)]
    refresh: bool,
    /// Only this one, with all that a look at it finds.
    machine: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct List {
    session: Option<String>,
    ids: Option<Vec<String>>,
    /// Only runs of the project that holds this directory.
    cwd: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Overview {
    cwd: String,
    #[serde(default)]
    sessions: Vec<projects::Session>,
    #[serde(default)]
    with: Vec<std::path::PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UsageAsk {
    request_root: Option<String>,
    #[serde(default = "week")]
    since_secs: i64,
    #[serde(default)]
    by: crate::usage::By,
}

fn week() -> i64 {
    crate::usage::WEEK
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Id {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wait {
    id: String,
    timeout_secs: Option<u64>,
    until: Option<Until>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Until {
    Change,
    End,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Independent {
    request: RunRequest,
    #[serde(default)]
    accounts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    request: RunRequest,
    tasks: Vec<Task>,
    retry_of: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupAsk {
    id: String,
    #[serde(default)]
    wait: bool,
    #[serde(default)]
    cancel: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Withdraw {
    session: String,
    account: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultRequest {
    id: String,
    files: Option<usize>,
    #[serde(default)]
    check_workspace: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    id: String,
    offset: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Events {
    id: String,
    /// Entries after this `seq`; all of them without it.
    after: Option<u64>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GoalGet {
    session: String,
    /// Where the session works, to hear of an active goal another session has there.
    cwd: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Steer {
    id: String,
    text: String,
    /// The same key is delivered once.
    key: Option<String>,
    /// The caller's session; a run of another session is not told.
    session: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Judge {
    id: String,
    verdict: Verdict,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recall {
    cwd: String,
    query: Option<String>,
    #[serde(default)]
    obsolete: bool,
    /// Words whose notes come first, all others after them: an older core ignores it
    /// and offers the closest, as before.
    prefer: Option<String>,
    limit: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Schedules {
    session: Option<String>,
    cwd: Option<String>,
    /// Ended ones too.
    all: bool,
    /// This one alone, with all its fires.
    id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Forget {
    cwd: String,
    id: String,
    #[serde(default)]
    delete: bool,
}

/// UTF-8 bytes for note lines in one answer.
const NOTES: usize = 4000;

type RpcResult<T = Value> = std::result::Result<T, Fault>;

enum Fault {
    Params(String),
    Failed(Failure),
}

impl From<Failure> for Fault {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

/// A group as clients see it, its runs as `view` shows them.
fn report(report: &Report) -> Value {
    let mut group = serde_json::to_value(&report.group).unwrap_or_default();
    if let Some(map) = group.as_object_mut() {
        map.remove("owner");
        map.remove("retry_key");
        if let Some(combined) = map.get_mut("combined").and_then(Value::as_object_mut) {
            combined.remove("result_tree");
        }
    }
    json!({
        "group": group,
        "runs": views(&report.runs),
        "comparison": report.comparison,
    })
}

fn views(runs: &[RunRecord]) -> Vec<Value> {
    runs.iter().map(view).collect()
}

/// Process identities and stored integrity evidence stay inside the core.
pub fn view(run: &RunRecord) -> Value {
    let mut row = serde_json::to_value(run).unwrap_or_default();
    if let Some(map) = row.as_object_mut() {
        map.remove("owner");
        if let Some(question) = map
            .get_mut("notes")
            .and_then(|n| n["question"].as_object_mut())
        {
            question.remove("answer_key");
        }
        map.remove("child");
        map.remove("patch_identity");
        if let Some(items) = map.get_mut("instructions").and_then(Value::as_array_mut) {
            for i in items {
                if let Some(o) = i.as_object_mut() {
                    o.remove("replayable");
                }
                if let Some(text) = i["text"].as_str().filter(|s| s.len() > 200) {
                    i["text"] = json!(crate::scrub::head(text, 200));
                }
            }
        }
        map.remove("local_config");
        map.remove("pending_verify");
        map.insert("verify_pending".into(), run.pending_verify.is_some().into());
        if let Some(handoff) = run.handoff() {
            map.insert("submission".into(), handoff.into());
        }
        if let Some(note) = run.checkpoint() {
            map.insert("handoff".into(), note.into());
        }
        if let Some((text, folded)) = run.focused_report() {
            map.insert("focus".into(), json!({"text":text,"folded":folded}));
        }
        map.insert("task".into(), crate::scrub::head(&run.task, 400).into());
    }
    row
}

fn notification(notice: Notice) -> Value {
    let (method, params) = match notice {
        Notice::Started { run } => ("agent.started", json!({"run": view(&run)})),
        Notice::Progress {
            id,
            activity,
            status,
            resume_at,
            seq,
        } => (
            "agent.progress",
            json!({"id": id, "activity": activity, "status": status, "resume_at": resume_at, "seq": seq}),
        ),
        Notice::Finished { run } => ("agent.finished", json!({"run": view(&run)})),
        Notice::GroupFinished { report: done } => ("agent.group_finished", report(&done)),
        Notice::Fired { schedule, fire } => (
            "schedule.fired",
            json!({"schedule": schedule, "fire": fire}),
        ),
    };
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

/// Serves one client until it disconnects, asks for shutdown or `stop` fires,
/// then cancels what is still running.
pub async fn serve(
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin + Send + 'static,
    stop: impl Future<Output = ()>,
) -> Result<()> {
    let (out, mut outbox) = mpsc::channel::<Value>(OUTBOX);
    let (notify, mut notices) = mpsc::channel::<Notice>(OUTBOX);
    let writer = tokio::spawn(async move {
        loop {
            let row = tokio::select! {
                row = outbox.recv() => match row {
                    Some(row) => row,
                    None => break,
                },
                Some(notice) = notices.recv() => notification(notice),
            };
            let mut line = row.to_string();
            line.push('\n');
            if output.write_all(line.as_bytes()).await.is_err() || output.flush().await.is_err() {
                break;
            }
        }
    });
    let server = Arc::new(Server {
        // A broken config is reported to the client by `initialize`.
        manager: Manager::open(Some(notify.clone())),
        out,
        slots: Arc::new(Semaphore::new(CONCURRENT)),
        client: Default::default(),
        notify,
        watching: std::sync::Mutex::default(),
        mail: std::sync::Mutex::default(),
    });
    let mut lines = Lines::default();
    let mut chunk = vec![0u8; 32 * 1024];
    let mut ready = false;
    let read = async {
        loop {
            let n = input.read(&mut chunk).await.unwrap_or(0);
            if n == 0 {
                return;
            }
            let mut rows = Vec::new();
            let dropped = lines.dropped;
            lines.push(&chunk[..n], &mut |line| {
                rows.push(line.to_string());
                true
            });
            if lines.dropped > dropped {
                server
                    .reply(Value::Null, error(-32700, "message too large", None))
                    .await;
            }
            for row in rows.iter().filter(|r| !r.trim().is_empty()) {
                let Ok(row) = serde_json::from_str::<Value>(row) else {
                    server
                        .reply(Value::Null, error(-32700, "parse error", None))
                        .await;
                    continue;
                };
                let id = row.get("id").cloned().unwrap_or_default();
                let method = row.get("method").and_then(Value::as_str).map(String::from);
                let params = row.get("params").cloned().unwrap_or_else(|| json!({}));
                let body = match method.as_deref() {
                    _ if row.get("jsonrpc") != Some(&json!("2.0")) => {
                        error(-32600, "expected jsonrpc 2.0", None)
                    }
                    None => error(-32600, "missing method", None),
                    Some("initialize") => {
                        let out = server.initialize(params).await;
                        ready |= out.is_ok();
                        response(out)
                    }
                    Some(name) if !METHODS.contains(&name) => {
                        error(-32601, &format!("unknown method `{name}`"), None)
                    }
                    Some("shutdown") => {
                        server.reply(id, json!({"result": {}})).await;
                        return;
                    }
                    Some(_) if !ready => error(-32600, "call initialize first", None),
                    // Quick, and the way out when every slot waits for a run.
                    Some(name @ "agent.cancel") => response(server.call(name, params).await),
                    Some(name) => {
                        let Ok(permit) = server.slots.clone().try_acquire_owned() else {
                            let text = format!("{CONCURRENT} requests are already open");
                            let busy = Failure::new(FailureKind::LimitReached, text);
                            server.reply(id, Fault::Failed(busy).body()).await;
                            continue;
                        };
                        let (server, name) = (server.clone(), name.to_string());
                        tokio::spawn(async move {
                            let _permit = permit;
                            server
                                .reply(id, response(server.call(&name, params).await))
                                .await;
                        });
                        continue;
                    }
                };
                server.reply(id, body).await;
            }
        }
    };
    // Raced as a whole: not even a reply to a stuck client may delay a stop.
    tokio::select! {
        () = read => {}
        () = stop => {}
        () = server.out.closed() => {}
    }
    if let Some(watch) = server.watching.lock().ok().and_then(|mut w| w.take()) {
        watch.abort();
    }
    if let Ok(manager) = &server.manager {
        manager.shutdown().await;
    }
    drop(server);
    // Pending replies get a moment; a client that stopped reading gets none.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(500), writer).await;
    Ok(())
}

mod mail;
pub use mail::address as peer_address;

struct Server {
    mail: std::sync::Mutex<mail::Mail>,
    manager: Result<Arc<Manager>>,
    out: mpsc::Sender<Value>,
    slots: Arc<Semaphore>,
    /// Where the client works, for the schedules' look.
    client: Arc<schedule::Client>,
    notify: mpsc::Sender<Notice>,
    watching: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Server {
    async fn reply(&self, id: Value, body: Value) {
        let mut row = json!({"jsonrpc": "2.0", "id": id});
        if let (Some(row), Value::Object(body)) = (row.as_object_mut(), body) {
            row.extend(body);
        }
        let _ = self.out.send(row).await;
    }

    async fn initialize(&self, params: Value) -> RpcResult {
        let asked: Initialize = parse(params)?;
        if asked.protocol_version != PROTOCOL_VERSION {
            let what = if asked.protocol_version < PROTOCOL_VERSION {
                "OMS was updated: run /reload in Pi"
            } else {
                "the oms command is older than its Pi extension: install OMS again"
            };
            return Err(Fault::Failed(Failure::invalid(format!(
                "{what} (protocol {} is not supported, this core speaks {PROTOCOL_VERSION})",
                asked.protocol_version
            ))));
        }
        let manager = self.manager.as_ref().map_err(Clone::clone)?;
        let (recovered, settled) = manager.recover()?;
        // A large copy of a lost worker must not keep Pi waiting.
        if let Ok(done) = tokio::time::timeout(RECOVERY, settled).await {
            done.map_err(std::io::Error::from)
                .map_err(Failure::from)??;
        }
        if let Ok(mut watching) = self.watching.lock()
            && watching.is_none()
        {
            let (manager, client) = (manager.clone(), self.client.clone());
            *watching = Some(tokio::spawn(schedule::watch(
                manager.clone(),
                client,
                self.notify.clone(),
            )));
            // After a reboot the timer is gone; agent work that is due fires late, once.
            tokio::task::spawn_blocking(move || schedule::rearm(&manager.store));
        }
        Ok(json!({
            "protocol_version": PROTOCOL_VERSION,
            "version": VERSION,
            "revision": crate::build().1,
            "methods": METHODS,
            "providers": manager.ids(),
            "limits": manager.cfg.limits,
            // Only Pi knows its own model and login, so it applies this itself.
            "main_policy": {
                "subscription_only": manager.cfg.billing.subscription_only,
                "metered_allowed": manager.cfg.metered_allowed(),
                "allow_main_providers": manager.cfg.billing.allow_main_providers,
            },
            "recovered": recovered,
            "hud": manager.cfg.hud.mode,
            "hud_height": manager.cfg.hud.height,
            "hud_mouse": manager.cfg.hud.mouse,
            "bash": manager.cfg.bash,
            "machines": !manager.cfg.machines.is_empty(),
            "goal_check_sandbox": if asked.defer_goal_probe { None } else { Some(manager.check_sandbox().await) },
            // An extension not yet reloaded refuses a checked batch without it; goes with protocol 7.
            "batch_verify": true,
            // Older protocol 6 cores reject extra fields on usage.turn.
            "turn_origin": true,
            "turn_position": true,
            "list_ids": true,
            "meter_before_workers": manager.cfg.limits.request.tokens.is_some() || manager.cfg.limits.request.seconds.is_some(),
            "accounts_only": true,
            "route_pages": true,
            "paid_approval_minutes": manager.cfg.billing.paid_approval_minutes,
        }))
    }

    async fn call(&self, method: &str, mut params: Value) -> RpcResult {
        let manager = self.manager.as_ref().map_err(Clone::clone)?;
        let claimed = match method {
            "agent.run" | "agent.independent" | "agent.batch" | "job.start" => {
                take_opt::<crate::delivery::Ticket>(&mut params, "receipt")?
                    .map(|ticket| ticket.claim(&manager.store, method, &params))
                    .transpose()?
            }
            _ => None,
        };
        let (_guard, receipt) = claimed.unzip();
        if let Some(id) = receipt.as_ref().and_then(|r| r.previous()) {
            return Ok(match method {
                "agent.batch" | "agent.independent" => report(&manager.group(id).await?),
                "job.start" => json!({"run":view(&manager.get(id)?)}),
                _ => json!({"run":view(&manager.get(id)?),"duplicate":true}),
            });
        }
        Ok(match method {
            "delivery.pending" | "delivery.ack" => {
                let branch = parse::<crate::delivery::Branch>(params)?;
                let ack = method == "delivery.ack";
                let ids = branch.events(&manager.store, ack)?;
                if ack {
                    json!({"acknowledged":ids})
                } else {
                    json!({"events":ids})
                }
            }
            "providers.list" => {
                let p: Providers = parse(params)?;
                if p.refresh {
                    manager.refresh_observations();
                }
                let mut providers = manager.statuses(&manager.ids(), p.refresh).await;
                if p.local_health {
                    crate::provider::pi::panel_health(&mut providers).await;
                }
                let scope = manager.cfg.worker_scope();
                if p.accounts_only {
                    // The side pane also shows Pi endpoints and their health.
                    // Never trim the shared probe cache or a full Hub reply.
                    for account in &mut providers {
                        if !p.local_health || account.provider != "pi" {
                            account.models.clear();
                        }
                    }
                    json!({"providers": providers, "scope": scope})
                } else {
                    let models = crate::catalog::shelves(&providers, &manager.cfg, crate::now());
                    json!({"providers": providers, "models": models, "scope": scope})
                }
            }
            "route.resolve" => {
                if take_opt(&mut params, "details")?.unwrap_or(false) {
                    let offset = take_opt(&mut params, "offset")?;
                    manager.route_details(&parse(params)?, offset).await?
                } else {
                    manager.route(&parse(params)?).await?.0.json()
                }
            }
            "agent.run" => {
                let mut req: RunRequest = parse(params)?;
                req.receipt = receipt.clone();
                let started = manager.start(req).await?;
                if started.duplicate
                    && let Some(mut alias) = receipt
                {
                    alias.silent();
                    alias.bind(&manager.store, &started.run.id)?;
                }
                json!({"run": view(&started.run), "duplicate": started.duplicate})
            }
            "agent.wait" => {
                let p: Wait = parse(params)?;
                if p.timeout_secs.is_some() || p.until.is_some() {
                    let outcome = remote::wait(
                        manager,
                        p.id.clone(),
                        matches!(p.until, Some(Until::End)),
                        p.timeout_secs.unwrap_or(60),
                    )
                    .await?;
                    json!({"run":view(&manager.get(&p.id)?),"wait":outcome})
                } else {
                    json!({"run": view(&manager.wait(&p.id).await?)})
                }
            }
            "agent.list" => {
                let p: List = parse(params)?;
                let manager = manager.clone();
                blocking(move || {
                    let runs = manager.list_selected(
                        p.session.as_deref(),
                        p.cwd.as_deref(),
                        p.limit.unwrap_or(50),
                        p.ids,
                    )?;
                    Ok(object("runs", Value::Array(views(&runs))))
                })
                .await?
            }
            "agent.get" => json!({"run": view(&manager.get(&parse::<Id>(params)?.id)?)}),
            "agent.result" => {
                let p: ResultRequest = parse(params)?;
                let run = manager.get(&p.id)?;
                let (text, next) = match p.files {
                    Some(page) => with_store(manager, move |s| s.review_files(&p.id, page)).await?,
                    None => (manager.store.result(&p.id)?, None),
                };
                let mut result = json!({"run": view(&run), "text": text});
                if let Some(page) = next {
                    result["next_page"] = json!(page);
                }
                // What the verifies that checked it found out of their records.
                let checks: Vec<Value> = run
                    .checked_by
                    .iter()
                    .filter_map(|id| manager.get(id).ok())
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
                if !checks.is_empty() {
                    result["checked_by"] = json!(checks);
                }
                if p.check_workspace {
                    result["workspace_comparison"] =
                        json!(manager.compare_job_workspace(&run).await);
                }
                result
            }
            "agent.output" => {
                let p: Output = parse(params)?;
                // Whoever reads on shows all of it, or `next` would be wrong.
                let limit = if p.offset.is_some() { PART } else { PAGE };
                let (text, next) = manager.store.transcript(&p.id, p.offset, limit)?;
                json!({"text": text, "next": next})
            }
            "agent.events" => {
                let p: Events = parse(params)?;
                let limit = p.limit.unwrap_or(200).clamp(1, 1000);
                let (events, seq) = manager.events(&p.id, p.after.unwrap_or(0), limit)?;
                json!({"events": events, "seq": seq})
            }
            "agent.patch" => json!(manager.patch(&parse::<Id>(params)?.id).await?),
            "agent.steer" => {
                let p: Steer = parse(params)?;
                let (key, session) = (p.key.as_deref(), p.session.as_deref());
                let steered = manager.steer(&p.id, &p.text, key, session).await?;
                json!({"run": view(&steered.run), "delivery": steered.delivery,
                    "why": steered.why, "duplicate": steered.duplicate})
            }
            "agent.cancel" => {
                // It waits while a worker of another process cleans up.
                let (manager, id) = (manager.clone(), parse::<Id>(params)?.id);
                let run = crate::blocking(move || manager.cancel(&id)).await?;
                json!({"run": view(&run)})
            }
            "agent.withdraw" => {
                let p: Withdraw = parse(params)?;
                let runs = manager.withdraw(&p.session, p.account.as_deref());
                json!({"runs": views(&runs)})
            }
            "agent.verdict" => {
                let p: Judge = parse(params)?;
                json!({"run": view(&manager.judge(&p.id, p.verdict)?)})
            }
            "agent.independent" => {
                let mut p: Independent = parse(params)?;
                p.request.receipt = receipt;
                report(&manager.independent(p.request, p.accounts).await?)
            }
            "agent.batch" => {
                let mut p: Batch = parse(params)?;
                p.request.receipt = receipt;
                report(&manager.start_batch(p.request, p.tasks, p.retry_of).await?)
            }
            "agent.group" => {
                let p: GroupAsk = parse(params)?;
                report(&match (p.cancel, p.wait) {
                    (true, _) => manager.cancel_group(&p.id).await?,
                    (_, true) => manager.wait_group(&p.id).await?,
                    _ => manager.group(&p.id).await?,
                })
            }
            "projects.overview" => {
                let p: Overview = parse(params)?;
                let projects = if p.with.is_empty() {
                    with_store(manager, move |s| {
                        Ok(projects::overview(s, &p.cwd, p.sessions, crate::now()))
                    })
                    .await?
                } else {
                    projects::linked(&manager.store, &p.cwd, p.sessions, &p.with).await?
                };
                json!({"projects": projects})
            }
            "usage.turn" => {
                let (p, limits) = (parse(params)?, manager.cfg.limits.request);
                with_store(manager, move |s| crate::usage::request::turn(s, p, limits)).await?
            }
            "usage.budget" => {
                let (p, limits) = (parse::<Id>(params)?, manager.cfg.limits.request);
                let budget = with_store(manager, move |s| {
                    crate::usage::request::budget(s, &p.id, limits)
                })
                .await?;
                json!({"budget": budget})
            }
            "usage.summary" => {
                let p: UsageAsk = parse(params)?;
                with_store(manager, move |s| {
                    let summary = match p.request_root {
                        Some(id) => crate::usage::with_request(s, p.since_secs, p.by, &id)?,
                        None => crate::usage::summary(s, p.since_secs, p.by),
                    };
                    Ok(json!({"summary": summary, "text": crate::usage::text(&summary)}))
                })
                .await?
            }
            "job.start" => {
                let mut p: JobRequest = parse(params)?;
                p.receipt = receipt;
                json!({"run": view(&manager.start_job(p)?)})
            }
            "workspace.changes" => {
                let p: Since = parse(params)?;
                json!(manager.changes(&p.cwd, p.since.as_deref(), !p.job).await?)
            }
            "workspace.status" => {
                json!(workspace::overview(Path::new(&parse::<Place>(params)?.cwd)).await?)
            }
            "github.status" => {
                let p: Hosted = parse(params)?;
                let Some(here) = github::here(Path::new(&p.cwd)).await? else {
                    return Ok(json!({"reading": null, "again_secs": null}));
                };
                let mut r = github::status(&manager.store, &here, p.refresh).await?;
                if let Some(pull) = r.value.as_mut().and_then(|seen| seen.pull.as_mut()) {
                    pull.open_threads.clear();
                    pull.stamp.clear();
                    pull.base_commit.clear();
                }
                let again = r.retry_secs();
                let again = again.or_else(|| r.value.as_ref()?.again(crate::now()));
                json!({
                    "reading": {"observed_at": r.observed_at, "value": r.value, "error": r.error},
                    "again_secs": again
                })
            }
            "machines.status" => {
                let p: Looked = parse(params)?;
                let (store, cfg, cwd) = (
                    &manager.store,
                    &manager.machine_config()?,
                    Path::new(&p.cwd),
                );
                if cfg.machines.is_empty() && manager.cfg.machines.is_empty() && p.machine.is_none()
                {
                    return Ok(json!({"machines": [], "work": [], "text": "", "again_secs": null}));
                }
                let project = workspace::project(cwd).await;
                let project = project.map(|(name, common)| {
                    let place = remote::place(&name, &common);
                    (name, place)
                });
                let (project, place) = project.unwrap_or_default();
                let one = p.machine.as_deref();
                let detail = match one {
                    Some(name) => machines::detail(store, cfg, name, cwd).await?,
                    None => Vec::new(),
                };
                let same_results = cfg.results(&project) == manager.cfg.results(&project);
                let recovery = |r: &remote::Record| {
                    same_results
                        && cfg.machines.get(&r.machine).is_some_and(|machine| {
                            manager.cfg.machines.get(&r.machine) == Some(machine)
                                && remote::Link::new(store, &r.machine, machine).holds(r)
                        })
                };
                let (work, again) =
                    remote::work(store, cfg, recovery, cwd, &place, one, p.refresh).await;
                let started = work.iter().map(|r| r.machine.clone()).collect();
                let mut all = machines::list(store, cfg, Some(&project), &started, cwd).await;
                if let Some(name) = one {
                    all.retain(|m| m.name == name);
                }
                let rows: Vec<_> = work
                    .iter()
                    .map(|r| machines::Row {
                        saved_only: !recovery(r),
                        ..machines::row(store, r, &all)
                    })
                    .collect();
                let here = machines::here(cfg, &project).filter(|_| one.is_none());
                let mut text = machines::text(&all, &detail, &rows, here);
                if rows.iter().any(|r| r.saved_only) {
                    text.push_str("\nAffected runs show saved state only. Check machine identity, limits and result rules before reloading OMS.");
                }
                json!({"machines": all, "work": rows, "text": text, "again_secs": again})
            }
            "machines.jobs" => {
                let p: Mine = parse(params)?;
                let ask = cluster::Ask {
                    machine: p.machine.as_deref(),
                    since: p.since_secs.unwrap_or(cluster::DAY),
                    refresh: p.refresh,
                    wait: WAIT,
                    now: false,
                };
                let cfg = manager.machine_config()?;
                if let Some(job) = p.log {
                    let machine = ask
                        .machine
                        .filter(|_| !p.failed && p.since_secs.is_none())
                        .ok_or_else(|| {
                            Failure::invalid("log needs a machine and no job filters")
                        })?;
                    let text = cluster::logs(&manager.store, &cfg, machine, &job, WAIT).await?;
                    json!({"clusters": [], "jobs": [], "text": text})
                } else {
                    let all = cluster::jobs(&manager.store, &cfg, &ask).await?;
                    let text = all.lines(p.failed, 25).join("\n");
                    json!({"clusters": all.clusters, "jobs": all.jobs, "text": text})
                }
            }
            "machines.fit" => {
                let cwd: String = parse(take(&mut params, "cwd").unwrap_or_default())?;
                let machine: Option<String> =
                    parse(take(&mut params, "machine").unwrap_or_default())?;
                let refresh = take_opt(&mut params, "refresh")?;
                let want: cluster::Want = parse(params)?;
                let (store, cfg) = (&manager.store, &manager.machine_config()?);
                let ask = cluster::Ask {
                    machine: machine.as_deref(),
                    since: cluster::DAY,
                    refresh: refresh.unwrap_or(false),
                    wait: WAIT,
                    now: false,
                };
                let all = cluster::fit(store, cfg, Path::new(&cwd), &want, &ask).await?;
                let text = cluster::verdicts(&want, &all).join("\n");
                json!({"machines": all, "text": text})
            }
            "history.list" => json!(manager.history_list(&parse::<Place>(params)?.cwd).await?),
            "history.keep" => {
                let p: Retain = parse(params)?;
                let until = manager
                    .history(&p.cwd)
                    .await?
                    .keep(&p.id, p.release)
                    .await?;
                json!({"kept_until":until})
            }
            "history.record" => {
                let turn: crate::history::Turn = parse(params)?;
                let done = manager.record_turn(&turn).await?;
                moved(manager, turn.cwd, done.entry.as_ref());
                json!(done)
            }
            "history.show" => json!(manager.show_change(&parse(params)?).await?),
            "history.undo" => {
                let ask: crate::history::Request = parse(params)?;
                let done = manager.revert(&ask).await?;
                moved(manager, ask.cwd, done.entry.as_ref());
                json!(done)
            }
            "session.mail" => self
                .mail
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .call(parse(params)?)?,
            "goal.sandbox" => {
                if params != json!({}) {
                    return Err(Fault::Params("goal.sandbox takes no arguments".into()));
                }
                json!({"sandbox": manager.check_sandbox().await})
            }
            "goal.get" => {
                let p: GoalGet = parse(params)?;
                let core = Arc::clone(manager);
                let (mut goal, elsewhere) = blocking(move || {
                    let goal = goal::get(&core, &p.session)?;
                    let elsewhere = p
                        .cwd
                        .is_some_and(|cwd| goal::elsewhere(&core, &p.session, &cwd));
                    Ok((goal, elsewhere))
                })
                .await?;
                if let Some(g) = &mut goal {
                    goal::refresh(manager, g).await;
                }
                json!({"goal": goal, "elsewhere": elsewhere})
            }
            "goal.update" => {
                let (goal, next) = goal::update(manager, parse(params)?).await?;
                json!({"goal": goal, "next": next})
            }
            "memory.recall" | "memory.save" | "memory.forget" => {
                memory_call(manager, method, params).await?
            }
            "schedule.set" | "schedule.list" => self.schedule(manager, method, params).await?,
            other => return Err(Fault::Params(format!("`{other}` is not callable here"))),
        })
    }
}

async fn memory_call(manager: &Manager, method: &str, mut params: Value) -> RpcResult {
    Ok(match method {
        "memory.recall" => {
            let p: Recall = parse(params)?;
            let fill = p.prefer.is_some();
            let query = p.prefer.or(p.query);
            let mut notes = in_memory(manager, &p.cwd, move |store, place| {
                memory::ranked(store, place, query.as_deref(), p.obsolete, fill)
            })
            .await?;
            memory::recheck(Path::new(&p.cwd), &mut notes, fill && !p.obsolete).await;
            let (scores, mut found): (Vec<_>, Vec<_>) = notes.into_iter().unzip();
            let most = p.limit.unwrap_or(200);
            let now = crate::now();
            let text = memory::lines_at(&found, most, NOTES, now);
            found.truncate(most);
            let assessments = found
                .iter()
                .zip(scores)
                .map(|(n, r)| {
                    (
                        n.id.clone(),
                        json!({"confidence": n.confidence(now), "relevance": r}),
                    )
                })
                .collect::<serde_json::Map<_, _>>();
            json!({"entries": found, "text": text, "assessments": assessments})
        }
        "memory.save" => {
            // Keep Save's strict unknown-field check: the caller cannot supply a commit.
            let cwd: String = parse(take(&mut params, "cwd").unwrap_or_default())?;
            let citation = match (
                take(&mut params, "related_run"),
                take(&mut params, "session"),
            ) {
                (Some(id), Some(session)) => {
                    Some((parse::<String>(id)?, parse::<String>(session)?))
                }
                (None, None) => None,
                _ => {
                    return Err(Fault::Params(
                        "a run reference needs both related_run and session".into(),
                    ));
                }
            };
            let note: memory::Save = parse(params)?;
            let path = std::path::PathBuf::from(&cwd);
            let (entry, known, similar) = in_memory(manager, &cwd, move |store, place| {
                let run = citation
                    .map(|(id, session)| memory::citation(store, &path, &session, &id))
                    .transpose()?;
                let (entry, known) = memory::save_with_run(store, place, note, run.as_ref())?;
                // Only a hint: a note that was kept is never reported as failed.
                let similar = if known {
                    vec![]
                } else {
                    memory::similar(store, place, &entry).unwrap_or_default()
                };
                Ok((entry, known, similar))
            })
            .await?;
            json!({"entry": entry, "known": known, "similar": similar})
        }
        "memory.forget" => {
            let p: Forget = parse(params)?;
            let entry = in_memory(manager, &p.cwd, move |store, place| {
                memory::forget(store, place, &p.id, p.delete)
            })
            .await?;
            json!({"entry": entry})
        }
        _ => unreachable!(),
    })
}

impl Server {
    /// Lists schedules or creates/updates one. A schedule that starts agents or
    /// repeats is stored only with `approved`, the user's yes to exactly what
    /// `dry_run` returned.
    async fn schedule(&self, manager: &Arc<Manager>, method: &str, params: Value) -> RpcResult {
        if method == "schedule.list" {
            let p: Schedules = parse(params)?;
            // The only place a core learns which session it serves.
            if let (Some(session), Some(cwd)) = (&p.session, &p.cwd) {
                self.client.arrive(session, cwd);
            }
            let mut all = schedule::load(&manager.store)?;
            if let Some(id) = &p.id {
                all.retain(|s| &s.id == id);
                if all.is_empty() {
                    return Err(Failure::invalid(format!("no schedule `{id}`")).into());
                }
            } else {
                all.retain(|s| {
                    p.all
                        || matches!(s.state, schedule::State::Active | schedule::State::Paused)
                        || s.open()
                        || !s.pending.is_empty()
                });
                for s in &mut all {
                    let over = s.history.len().saturating_sub(5);
                    s.history.drain(..over);
                }
            }
            let timer = with_store(manager, |s| Ok(schedule::timer(s))).await?;
            return Ok(json!({"schedules": all, "timer": timer}));
        }
        let now = crate::now();
        if params.get("id").is_some() {
            let ch: schedule::Change = parse(params)?;
            self.client.check_receipt(&ch)?;
            let s = with_store(manager, move |s| {
                schedule::update(s, &ch, now, &schedule::local_offset)
            })
            .await?;
            if s.state == schedule::State::Active {
                with_store(manager, |s| {
                    schedule::rearm(s);
                    Ok(())
                })
                .await?;
            }
            return Ok(json!({"schedule": s, "needs_approval": false, "digest": null}));
        }
        let add: schedule::Add = parse(params)?;
        let immediate = add.in_minutes == Some(0);
        let request = serde_json::to_value(&add).map_err(|e| Failure::invalid(e.to_string()))?;
        let mut facts = schedule::Facts::default();
        if let Some(run) = &add.after_run {
            let source = manager
                .store
                .load(run)
                .map_err(|_| Failure::invalid(format!("no run `{run}` to wait for")))?;
            if add.after_condition == Some(schedule::RunOn::ArtifactsVerified)
                && source.remote.is_none_or(|r| r.required.is_empty())
            {
                return Err(Failure::invalid(
                    "artifacts_verified needs a remote run with required results",
                )
                .into());
            }
        }
        if let Some(event) = &add.watch {
            schedule::validate_watch(manager, Path::new(&add.cwd), event)?;
        }
        if add.ci.is_some() {
            let here = github::here(Path::new(&add.cwd)).await?;
            let here = here
                .ok_or_else(|| Failure::invalid("no commit here that Git would push to GitHub"))?;
            facts.commit = Some(here.commit);
        }
        let (approved, dry_run, given) = (add.approved, add.dry_run, add.digest.clone());
        let planned =
            blocking(move || schedule::plan(add, facts, now, &schedule::local_offset)).await?;
        let needs = planned.needs_approval();
        let digest = schedule::digest(&request, &planned);
        if dry_run {
            let digest = if needs {
                self.client.preview(&planned.id, &digest)?
            } else {
                digest
            };
            return Ok(json!({"schedule": planned, "needs_approval": needs, "digest": digest}));
        }
        let (s, receipt) = if needs && approved {
            let given = given.ok_or_else(|| Failure::invalid("missing schedule confirmation"))?;
            let client = self.client.clone();
            with_store(manager, move |s| {
                Ok((client.confirm(s, planned, &given, &digest)?, given))
            })
            .await?
        } else {
            (
                with_store(manager, move |s| schedule::add(s, planned, false)).await?,
                digest,
            )
        };
        let mut result = json!({"schedule": s, "needs_approval": needs, "digest": receipt});
        if immediate {
            // The book is the receipt. Do not depend on a later schedule.list or
            // an open stdio client to start the one-shot tick. Its lock and the
            // per-fire claim also cover a concurrent timer or a lost reply.
            if s.state == schedule::State::Active
                && let Err(e) = schedule::hand_over()
            {
                result["note"] = json!(format!(
                    "Saved, but could not launch the tick: {e}. Check this schedule, do not submit again."
                ));
            }
        } else if s.state == schedule::State::Active
            && matches!(s.action, schedule::Do::Agent { .. })
        {
            with_store(manager, |s| Ok(schedule::arm(s))).await?;
        }
        Ok(result)
    }
}

impl Fault {
    fn body(self) -> Value {
        match self {
            Self::Params(message) => error(-32602, &message, None),
            Self::Failed(f) => {
                let mut data = json!({"kind": f.kind});
                if let Some(paid) = &f.paid {
                    data["paid"] = json!(paid);
                }
                error(-32000, &f.message, Some(data))
            }
        }
    }
}

/// The reply does not wait for it, since one that takes long ends the recording of
/// turns; the end of the core does.
fn moved(manager: &Arc<Manager>, cwd: String, entry: Option<&crate::history::Entry>) {
    if let Some(entry) = entry {
        let (manager, entry) = (manager.clone(), entry.clone());
        let noting = manager.noting.clone().try_read_owned();
        tokio::spawn(async move {
            manager.note_moved(&cwd, &entry).await;
            drop(noting);
        });
    }
}

fn response(outcome: RpcResult) -> Value {
    match outcome {
        Ok(value) => object("result", value),
        Err(fault) => fault.body(),
    }
}

fn object(key: &str, value: Value) -> Value {
    Value::Object(Map::from_iter([(key.into(), value)]))
}

async fn with_store<T: Send + 'static>(
    manager: &Manager,
    f: impl FnOnce(&crate::store::Store) -> Result<T> + Send + 'static,
) -> Result<T> {
    let store = manager.store.clone();
    blocking(move || f(&store)).await
}

async fn in_memory<T: Send + 'static>(
    manager: &Manager,
    cwd: &str,
    f: impl FnOnce(&crate::store::Store, &memory::Place) -> Result<T> + Send + 'static,
) -> Result<T> {
    let place = memory::Place::of(Path::new(cwd)).await;
    with_store(manager, move |store| f(store, &place)).await
}

fn take(params: &mut Value, key: &str) -> Option<Value> {
    params.as_object_mut().and_then(|map| map.remove(key))
}

fn take_opt<T: DeserializeOwned>(params: &mut Value, key: &str) -> RpcResult<Option<T>> {
    take(params, key).map(parse).transpose()
}

fn parse<T: DeserializeOwned>(params: Value) -> RpcResult<T> {
    serde_json::from_value(params).map_err(|e| Fault::Params(e.to_string()))
}

fn error(code: i32, message: &str, data: Option<Value>) -> Value {
    let mut body = json!({"code": code, "message": message});
    if let Some(data) = data {
        body["data"] = data;
    }
    json!({"error": body})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_and_list_object_move_owned_values_without_copying() {
        let payload = "x".repeat(256);
        let payload_ptr = payload.as_ptr();
        let runs = vec![object("task", Value::String(payload))];
        let runs_ptr = runs.as_ptr();

        let body = object("runs", Value::Array(runs));
        let wrapped = response(Ok(body));

        assert_eq!(
            wrapped,
            json!({"result": {"runs": [{"task": "x".repeat(256)}]}})
        );
        let out_runs = wrapped["result"]["runs"].as_array().unwrap();
        assert_eq!(out_runs.as_ptr(), runs_ptr);
        assert_eq!(out_runs[0]["task"].as_str().unwrap().as_ptr(), payload_ptr);
    }

    #[test]
    fn response_preserves_error_envelopes() {
        assert_eq!(
            response(Err(Fault::Params("bad params".into()))),
            json!({"error": {"code": -32602, "message": "bad params"}})
        );
        assert_eq!(
            response(Err(Fault::Failed(Failure::invalid("nope")))),
            json!({"error": {"code": -32000, "message": "nope", "data": {"kind": "invalid_request"}}})
        );
    }
}
