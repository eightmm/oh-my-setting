//! Shared core helpers and thin AI-callable CLI subcommands (`team`, `memory`,
//! `job`, `changes`, `schedule add|show`). All policy lives in `oms-core`.
use crate::{one_of, stop_signal};
use clap::{Args, Subcommand};
use oms_core::{
    cluster,
    config::{Config, Paths},
    history, machines, memory, remote, rpc,
    runs::{Manager, Report, Task},
    schedule, scrub,
    store::{PAGE, Store},
    types::{Action, Failure, JobRequest, Mode, Profile, Result, RunRecord, RunRequest, RunStatus},
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet, io::Read, path::Path, process::ExitCode, sync::Arc, time::Duration,
};

pub(crate) use oms_core::{blocking, rpc::report as group_view};
/// Maximum JSON batch specification size read from a file or stdin.
const MAX_BATCH_SPEC: u64 = 256 * 1024;
/// Wait bound for Slurm cluster reads.
const CLUSTER_WAIT: Duration = Duration::from_secs(15);

/// Build a shell line from command arguments (single arg is passed verbatim).
pub fn run_command_line(command: &[String]) -> String {
    if command.len() == 1 {
        command[0].clone()
    } else {
        remote::line(command)
    }
}

/// Recall notes visible from `cwd`, ranked and freshly rechecked by `oms-core`.
pub async fn memory_recall(
    manager: &Manager,
    cwd: &str,
    query: Option<String>,
    prefer: Option<String>,
    obsolete: bool,
    limit: usize,
) -> Result<Value> {
    rpc::recall(manager, cwd, query, prefer, obsolete, limit.clamp(1, 200)).await
}

/// Save a memory note from a non-interactive AI caller.
/// Always forces `Source::Inferred` so core policy refuses user-backed claims.
pub async fn memory_save(
    manager: &Manager,
    cwd: &str,
    mut note: memory::Save,
    related_run: Option<String>,
    session: Option<String>,
) -> Result<Value> {
    if let Some(source) = note.source
        && source != memory::Source::Inferred
    {
        return Err(Failure::invalid(
            "non-interactive callers may only save inferred notes",
        ));
    }
    note.source = Some(memory::Source::Inferred);
    let citation = match (related_run, session) {
        (Some(id), Some(session)) => Some((id, session)),
        (None, None) => None,
        _ => {
            return Err(Failure::invalid(
                "a run reference needs both related_run and session",
            ));
        }
    };
    rpc::save_note(manager, cwd, note, citation).await
}

/// Retire (never hard-delete) an inferred note visible from `cwd`.
pub async fn memory_forget(manager: &Manager, cwd: &str, id: &str) -> Result<Value> {
    rpc::forget_note(manager, cwd, id.to_string(), false).await
}

/// Schedule one-shot read-only agent work from a non-interactive caller.
/// Recurring schedules and reminders are rejected without interactive approval.
pub async fn schedule_add(manager: &Arc<Manager>, mut add: schedule::Add) -> Result<Value> {
    if add.task.as_deref().is_none_or(|t| t.trim().is_empty()) {
        return Err(Failure::invalid(
            "non-interactive schedules require `task` (agent action)",
        ));
    }
    if add.remind.is_some() {
        return Err(Failure::invalid(
            "non-interactive callers may only schedule agent tasks, not reminders",
        ));
    }
    add.approved = false;
    add.dry_run = false;
    schedule::create(manager, add, None).await
}

/// Read-only status of registered machines and saved remote runs for `cwd`.
pub async fn machines_status(
    manager: &Manager,
    cwd: &str,
    machine: Option<&str>,
    _refresh: bool,
) -> Result<Value> {
    let cfg = Config::for_machines(&Paths::from_env()?)?;
    if cfg.machines.is_empty() && manager.cfg.machines.is_empty() && machine.is_none() {
        return Ok(json!({"machines": [], "work": [], "text": "", "again_secs": null}));
    }
    let cwd_path = Path::new(cwd);
    let (project, place) = workspace::project_place(cwd_path).await;
    let detail = match machine {
        Some(name) => machines::detail(&manager.store, &cfg, name, cwd_path).await?,
        None => Vec::new(),
    };
    let day_ago = oms_core::now().saturating_sub(86_400);
    let work: Vec<remote::Record> = remote::records(&manager.store)
        .into_iter()
        .filter(|r| {
            r.place == place
                && machine.is_none_or(|name| name == r.machine)
                && (r.live() || r.seen_at >= day_ago)
        })
        .collect();
    let started: BTreeSet<String> = work.iter().map(|r| r.machine.clone()).collect();
    let mut all = machines::list(&manager.store, &cfg, Some(&project), &started, cwd_path).await;
    if let Some(name) = machine {
        all.retain(|m| m.name == name);
    }
    let rows: Vec<machines::Row<'_>> = work
        .iter()
        .map(|r| machines::row(&manager.store, r, &all))
        .collect();
    let here = machines::here(&cfg, &project).filter(|_| machine.is_none());
    let text = machines::text(&all, &detail, &rows, here);
    Ok(json!({"machines": all, "work": rows, "text": text, "again_secs": null}))
}

mod workspace {
    use oms_core::{remote, workspace};
    use std::path::Path;

    pub(super) async fn project_place(cwd: &Path) -> (String, String) {
        workspace::project(cwd)
            .await
            .map(|(name, common)| {
                let place = remote::place(&name, &common);
                (name, place)
            })
            .unwrap_or_default()
    }
}

/// Read-only view of Slurm jobs or a single job's log across registered clusters.
pub async fn machines_jobs(
    manager: &Manager,
    machine: Option<&str>,
    log: Option<&str>,
    failed: bool,
    since_secs: Option<i64>,
    refresh: bool,
) -> Result<Value> {
    let cfg = Config::for_machines(&Paths::from_env()?)?;
    let ask = cluster::Ask {
        machine,
        since: since_secs.unwrap_or(cluster::DAY),
        refresh,
        wait: CLUSTER_WAIT,
        now: false,
    };
    if let Some(job) = log {
        let name = ask
            .machine
            .filter(|_| !failed && since_secs.is_none())
            .ok_or_else(|| Failure::invalid("log needs a machine and no job filters"))?;
        let text = cluster::logs(&manager.store, &cfg, name, job, CLUSTER_WAIT).await?;
        Ok(json!({"clusters": [], "jobs": [], "text": text}))
    } else {
        let all = cluster::jobs(&manager.store, &cfg, &ask).await?;
        let text = all.lines(failed, 25).join("\n");
        Ok(json!({"clusters": all.clusters, "jobs": all.jobs, "text": text}))
    }
}

/// Evaluate which registered machines fit the requested compute requirements.
pub async fn machines_fit(
    manager: &Manager,
    cwd: &str,
    machine: Option<&str>,
    want: cluster::Want,
    refresh: bool,
) -> Result<Value> {
    let cfg = Config::for_machines(&Paths::from_env()?)?;
    let ask = cluster::Ask {
        machine,
        since: cluster::DAY,
        refresh,
        wait: CLUSTER_WAIT,
        now: false,
    };
    let all = cluster::fit(&manager.store, &cfg, Path::new(cwd), &want, &ask).await?;
    let text = cluster::verdicts(&want, &all).join("\n");
    Ok(json!({"machines": all, "text": text}))
}

/// Return one schedule and all of its fires.
pub fn schedule_show(store: &Store, id: &str) -> Result<Value> {
    let mut all = schedule::load(store)?;
    all.retain(|s| s.id == id);
    let Some(found) = all.pop() else {
        return Err(Failure::invalid(format!("no schedule `{id}`")));
    };
    Ok(json!({"schedule": found, "timer": schedule::timer(store)}))
}

#[derive(Subcommand)]
pub enum Team {
    /// Ask multiple accounts independently and compare their structured findings.
    Independent {
        /// The task, or `-` to read it from stdin.
        task: String,
        /// Run as a review instead of an ask.
        #[arg(long)]
        review: bool,
        /// For a review: compare against this commit, branch or range.
        #[arg(long, value_name = "REF")]
        base: Option<String>,
        /// Repeat 2 to 5 times to name exact accounts. Omit for two automatic CLIs.
        #[arg(long = "account")]
        accounts: Vec<String>,
        #[arg(long, value_parser = one_of::<Profile>(&["fast", "scoped", "balanced", "deep"]))]
        profile: Option<Profile>,
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
    },
    /// Run 2 to 12 scoped write parts in parallel from a JSON spec file (or `-` for stdin).
    Batch {
        /// Path to JSON array of `{task, scope?, after?}` parts, or `-` for stdin.
        #[arg(long, value_name = "FILE")]
        spec: String,
        /// Check each part and the combined stack in the OMS sandbox.
        #[arg(long, value_name = "COMMAND")]
        verify: Option<String>,
        /// Retry failed/changed parts of an earlier batch, reusing unaffected successes.
        #[arg(long, value_name = "GROUP")]
        retry_of: Option<String>,
        #[arg(long, value_parser = one_of::<Profile>(&["fast", "scoped", "balanced", "deep"]))]
        profile: Option<Profile>,
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Optional overall label/task for the batch.
        #[arg(long)]
        task: Option<String>,
    },
    /// Show a group's status, member runs and comparison or combined patch info.
    Show { id: String },
}

#[derive(Subcommand)]
pub enum Memory {
    /// Recall notes visible from the current directory.
    Recall {
        query: Option<String>,
        /// Prefer notes matching these words, filling remaining slots with others.
        #[arg(long)]
        prefer: Option<String>,
        /// Include obsolete notes.
        #[arg(long)]
        obsolete: bool,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Save an inferred note (user/machine scopes and secrets are refused by core).
    Save {
        content: String,
        #[arg(long, default_value = "project")]
        scope: String,
        #[arg(long, default_value = "fact")]
        kind: String,
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        replace: Option<String>,
    },
    /// Retire an inferred note by ID (marks obsolete, never hard-deletes).
    Forget { id: String },
}

#[derive(Args)]
pub struct Job {
    /// Display name for the command in run lists.
    #[arg(long)]
    name: Option<String>,
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u64>,
    /// Run inside the OMS offline sandbox where available.
    #[arg(long)]
    sandbox: bool,
    /// One argument is a shell line; several are escaped as a command.
    #[arg(last = true, required = true)]
    command: Vec<String>,
}

#[derive(Args)]
pub struct Changes {
    #[command(subcommand)]
    what: Option<ChangesVerb>,
}

#[derive(Subcommand)]
pub enum ChangesVerb {
    /// List recorded workspace changes and applied/undone entries.
    List,
    /// Show a change entry or worker run diff (read-only).
    Show {
        id: String,
        /// Optional relative file paths to narrow the diff.
        #[arg(long = "file")]
        files: Vec<String>,
    },
}

#[derive(Args)]
pub struct ScheduleAdd {
    /// The agent task to run when scheduled.
    #[arg(long)]
    task: String,
    #[arg(long, default_value = "ask", value_parser = one_of::<Action>(&["ask", "review", "verify", "delegate"]))]
    action: Action,
    #[arg(long)]
    at: Option<String>,
    #[arg(long)]
    in_minutes: Option<u64>,
    #[arg(long)]
    after_run: Option<String>,
    #[arg(long)]
    after_condition: Option<String>,
    #[arg(long)]
    watch: Option<String>,
    #[arg(long)]
    ci: Option<String>,
    #[arg(long)]
    until: Option<String>,
    #[arg(long)]
    provider: Option<String>,
    #[arg(long)]
    model: Option<String>,
}

fn read_stdin_bounded(limit: u64) -> Result<String> {
    let mut bytes = Vec::new();
    std::io::stdin().take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Failure::invalid(format!("input exceeds {limit} bytes")));
    }
    String::from_utf8(bytes).map_err(|e| Failure::invalid(format!("input is not UTF-8: {e}")))
}

fn read_batch_tasks(spec: &str) -> Result<Vec<Task>> {
    let text = if spec == "-" {
        read_stdin_bounded(MAX_BATCH_SPEC)?
    } else {
        let mut bytes = Vec::new();
        std::fs::File::open(spec)?
            .take(MAX_BATCH_SPEC + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BATCH_SPEC {
            return Err(Failure::invalid(format!(
                "batch spec exceeds {MAX_BATCH_SPEC} bytes"
            )));
        }
        String::from_utf8(bytes)
            .map_err(|e| Failure::invalid(format!("batch spec is not UTF-8: {e}")))?
    };
    serde_json::from_str(&text)
        .map_err(|e| Failure::invalid(format!("expected JSON array of batch parts: {e}")))
}

fn print_group_summary(report: &Report) {
    let g = &report.group;
    let status = serde_json::to_value(g.status).unwrap_or_default();
    say!("{} {}", g.id, status.as_str().unwrap_or("?"));
    for part in &g.parts {
        let state = serde_json::to_value(part.state).unwrap_or_default();
        let run = part.runs.last().map(String::as_str).unwrap_or("-");
        let err = part
            .error
            .as_ref()
            .map(|e| format!("  {e}"))
            .unwrap_or_default();
        say!(
            "  {} {} {run}{err}",
            part.label,
            state.as_str().unwrap_or("?")
        );
    }
    if let Some(cmp) = &report.comparison {
        for note in &cmp.notes {
            say!("note: {note}");
        }
        for diff in &cmp.differences {
            say!("diff: {diff}");
        }
    }
    if let Some(c) = &g.combined {
        if let Some(patch) = &c.patch {
            say!("patch: {patch}");
        }
        for note in &c.notes {
            say!("note: {note}");
        }
        for conflict in &c.conflicts {
            say!("conflict: {conflict}");
        }
    }
}

pub async fn run_team(manager: &Arc<Manager>, verb: Team, json: bool) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?.display().to_string();
    let report = match verb {
        Team::Show { id } => {
            let report = manager.group(&id).await?;
            if json {
                say!("{:#}", group_view(&report));
            } else {
                print_group_summary(&report);
            }
            return Ok(ExitCode::SUCCESS);
        }
        Team::Independent {
            task,
            review,
            base,
            accounts,
            profile,
            timeout,
        } => {
            let task = if task == "-" {
                read_stdin_bounded(256 * 1024)?
            } else {
                task
            };
            let req = RunRequest {
                action: if review { Action::Review } else { Action::Ask },
                task,
                cwd,
                base,
                profile,
                timeout_secs: timeout,
                session: Some("cli".into()),
                ..Default::default()
            };
            let started = manager.independent(req, accounts).await?;
            eprintln!("group {}", started.group.id);
            let id = started.group.id.clone();
            tokio::select! {
                done = manager.wait_group(&id) => done?,
                () = stop_signal() => {
                    let _ = manager.cancel_group(&id).await;
                    manager.shutdown().await;
                    return Ok(ExitCode::from(130));
                }
            }
        }
        Team::Batch {
            spec,
            verify,
            retry_of,
            profile,
            timeout,
            task,
        } => {
            let tasks = read_batch_tasks(&spec)?;
            let req = RunRequest {
                action: Action::Delegate,
                mode: Some(Mode::Write),
                task: task.unwrap_or_else(|| "batch".into()),
                cwd,
                verify,
                profile,
                timeout_secs: timeout,
                session: Some("cli".into()),
                ..Default::default()
            };
            let started = manager.start_batch(req, tasks, retry_of).await?;
            eprintln!("group {}", started.group.id);
            let id = started.group.id.clone();
            tokio::select! {
                done = manager.wait_group(&id) => done?,
                () = stop_signal() => {
                    let _ = manager.cancel_group(&id).await;
                    manager.shutdown().await;
                    return Ok(ExitCode::from(130));
                }
            }
        }
    };
    if json {
        say!("{:#}", group_view(&report));
    } else {
        print_group_summary(&report);
    }
    let code = match serde_json::to_value(report.group.status)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .as_deref()
    {
        Some("done") => ExitCode::SUCCESS,
        Some("cancelled") => ExitCode::from(130),
        _ => ExitCode::FAILURE,
    };
    Ok(code)
}

pub async fn run_memory(manager: &Manager, verb: Memory, json: bool) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?.display().to_string();
    let out = match verb {
        Memory::Recall {
            query,
            prefer,
            obsolete,
            limit,
        } => memory_recall(manager, &cwd, query, prefer, obsolete, limit).await?,
        Memory::Save {
            content,
            scope,
            kind,
            key,
            replace,
        } => {
            let note: memory::Save = serde_json::from_value(json!({
                "content": content,
                "scope": scope,
                "kind": kind,
                "source": "inferred",
                "key": key,
                "replace": replace,
            }))
            .map_err(|e| Failure::invalid(e.to_string()))?;
            memory_save(manager, &cwd, note, None, None).await?
        }
        Memory::Forget { id } => memory_forget(manager, &cwd, &id).await?,
    };
    if json {
        say!("{out:#}");
    } else if let Some(text) = out["text"].as_str() {
        say!("{text}");
    } else if let Some(entry) = out.get("entry") {
        let id = entry["id"].as_str().unwrap_or("?");
        let status = entry["status"].as_str().unwrap_or("?");
        let content = entry["content"].as_str().unwrap_or("");
        say!("{id} ({status}): {content}");
    }
    Ok(ExitCode::SUCCESS)
}

pub async fn run_job(manager: &Arc<Manager>, args: Job, json: bool) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?.display().to_string();
    let req = JobRequest {
        command: run_command_line(&args.command),
        cwd,
        env: std::env::vars().collect(),
        name: args.name,
        timeout_secs: args.timeout,
        session: Some("cli".into()),
        shell: None,
        sandbox: args.sandbox,
        record_workspace: true,
        goal_check: None,
        request_root: None,
        receipt: None,
    };
    let started = manager.start_job(req)?;
    let id = started.id.clone();
    eprintln!("run {id}");
    let run: RunRecord = tokio::select! {
        done = manager.wait(&id) => done?,
        () = stop_signal() => {
            let _ = manager.cancel(&id);
            manager.shutdown().await;
            manager.get(&id)?
        }
    };
    let (text, _) = manager.store.transcript(&id, None, PAGE)?;
    if json {
        say!("{:#}", json!({"run": rpc::view(&run), "text": text}));
    } else {
        let status = serde_json::to_value(run.status).unwrap_or_default();
        let exit = run.exit_code.map_or("?".into(), |c| format!("exit {c}"));
        say!("{} {} ({exit})", run.id, status.as_str().unwrap_or("?"));
        if let Some(cause) = &run.failure_cause {
            say!("cause: {}", json!(cause));
        }
        for line in &run.evidence {
            say!("evidence: {}", scrub::visible(line, false));
        }
        if !text.is_empty() {
            say!("{text}");
        }
    }
    Ok(match run.status {
        RunStatus::Succeeded => ExitCode::SUCCESS,
        RunStatus::Cancelled => ExitCode::from(130),
        _ => ExitCode::FAILURE,
    })
}

pub async fn run_changes(manager: &Manager, args: Changes, json: bool) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?.display().to_string();
    match args.what.unwrap_or(ChangesVerb::List) {
        ChangesVerb::List => {
            let list = manager.history_list(&cwd).await?;
            if json {
                say!("{:#}", json!(list));
            } else if list.entries.is_empty() {
                say!("no recorded changes");
            } else {
                for entry in &list.entries {
                    let kind = serde_json::to_value(entry.kind).unwrap_or_default();
                    let gone = if entry.gone { " (gone)" } else { "" };
                    say!(
                        "{} {:<6} {} file(s){}  {}",
                        entry.id,
                        kind.as_str().unwrap_or("?"),
                        entry.total,
                        gone,
                        scrub::visible(&entry.label, false)
                    );
                }
            }
        }
        ChangesVerb::Show { id, files } => {
            let shown = manager
                .show_change(&history::Request {
                    cwd,
                    id,
                    files,
                    ..Default::default()
                })
                .await?;
            if json {
                say!("{:#}", json!(shown));
            } else {
                say!("{}", shown.text);
                if !shown.left_out.is_empty() {
                    say!("left out: {}", shown.left_out.join(", "));
                }
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub async fn run_schedule_add(args: ScheduleAdd) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?.display().to_string();
    let mut map = Map::new();
    map.insert("session".into(), Value::String("cli".into()));
    map.insert("cwd".into(), Value::String(cwd));
    map.insert("task".into(), Value::String(args.task));
    map.insert(
        "action".into(),
        serde_json::to_value(args.action).unwrap_or_default(),
    );
    if let Some(v) = args.at {
        map.insert("at".into(), Value::String(v));
    }
    if let Some(v) = args.in_minutes {
        map.insert("in_minutes".into(), json!(v));
    }
    if let Some(v) = args.after_run {
        map.insert("after_run".into(), Value::String(v));
    }
    if let Some(v) = args.after_condition {
        map.insert("after_condition".into(), Value::String(v));
    }
    if let Some(v) = args.watch {
        map.insert("watch".into(), Value::String(v));
    }
    if let Some(v) = args.ci {
        map.insert("ci".into(), Value::String(v));
    }
    if let Some(v) = args.until {
        map.insert("until".into(), Value::String(v));
    }
    if let Some(v) = args.provider {
        map.insert("provider".into(), Value::String(v));
    }
    if let Some(v) = args.model {
        map.insert("model".into(), Value::String(v));
    }
    let add: schedule::Add = serde_json::from_value(Value::Object(map))
        .map_err(|e| Failure::invalid(format!("invalid schedule arguments: {e}")))?;
    let manager = Manager::unpaid(None)?;
    let out = schedule_add(&manager, add).await?;
    say!("{out:#}");
    Ok(ExitCode::SUCCESS)
}

#[derive(Args)]
pub struct Board {
    #[command(subcommand)]
    pub action: Option<BoardAction>,
}

#[derive(Subcommand)]
pub enum BoardAction {
    /// Show live runs, active shells, advisory file claims, conflicts and recent notes.
    Show,
    /// Post a short untrusted note or handoff to the shared project board.
    Post {
        /// Note text, or `-` to read from stdin.
        text: String,
        #[arg(long, default_value = "all")]
        to: String,
        #[arg(long = "as", default_value = "cli")]
        program: String,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        id: Option<String>,
    },
    /// Claim 1–32 project-relative files (advisory; reports overlaps with other shells).
    Claim {
        #[arg(long = "as", default_value = "cli")]
        program: String,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(required = true)]
        files: Vec<String>,
    },
    /// Release claimed files (or all own claims with --all).
    Release {
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        all: bool,
        files: Vec<String>,
    },
}

fn cli_owner(explicit: Option<String>) -> (String, Option<oms_core::types::ProcessId>) {
    if let Some(owner) = explicit {
        return (owner, None);
    }
    let ppid = rustix::process::getppid().map_or(0, |p| p.as_raw_pid());
    if ppid > 0 {
        let proc_id = oms_core::process::identify(ppid);
        (format!("cli:{ppid}"), proc_id)
    } else {
        (format!("cli:{}", std::process::id()), None)
    }
}

pub async fn run_board(store: &Store, verb: Board, json: bool) -> Result<ExitCode> {
    let cwd = std::env::current_dir()?;
    match verb.action.unwrap_or(BoardAction::Show) {
        BoardAction::Show => {
            let snap = oms_core::board::read(store, &cwd).await?;
            if json {
                say!("{:#}", json!(snap));
            } else {
                say!("project: {}", snap.project);
                if !snap.participants.is_empty() {
                    say!("participants ({}):", snap.participants.len());
                    for p in &snap.participants {
                        let label = p
                            .label
                            .as_deref()
                            .map(|l| format!(" ({l})"))
                            .unwrap_or_default();
                        say!("  [{}] {}{}", p.program, p.owner, label);
                    }
                }
                if !snap.live_runs.is_empty() {
                    say!("live runs ({}):", snap.live_runs.len());
                    for r in &snap.live_runs {
                        let model = r.model.as_deref().unwrap_or("?");
                        let status = serde_json::to_value(r.status).unwrap_or_default();
                        say!(
                            "  {} {} {model}  {}",
                            r.id,
                            status.as_str().unwrap_or("?"),
                            r.task
                        );
                    }
                }
                if !snap.claims.is_empty() {
                    say!("claims ({}):", snap.claims.len());
                    for c in &snap.claims {
                        say!("  {}  [{} {}]", c.path, c.program, c.owner);
                    }
                }
                if !snap.conflicts.is_empty() {
                    say!("conflicts ({}):", snap.conflicts.len());
                    for c in &snap.conflicts {
                        say!("  ! {}  [{} {}]", c.path, c.program, c.owner);
                    }
                }
                if snap.posts.is_empty() {
                    say!("notes: (none)");
                } else {
                    say!("notes ({}):", snap.posts.len());
                    for n in snap.posts.iter().rev() {
                        say!("  [{} → {}] {}", n.program, n.target, n.text);
                    }
                }
            }
        }
        BoardAction::Post {
            text,
            to,
            program,
            label,
            id,
        } => {
            let text = if text == "-" {
                read_stdin_bounded(256 * 1024)?
            } else {
                text
            };
            let (author, process) = cli_owner(None);
            let saved = oms_core::board::post(
                store,
                &cwd,
                oms_core::board::PostInput {
                    id,
                    author,
                    program,
                    target: to,
                    text,
                    label,
                    process,
                    max_bytes: oms_core::board::MAX_POST_BYTES,
                },
            )
            .await?;
            if json {
                say!(
                    "{:#}",
                    json!({
                        "id": saved.id,
                        "duplicate": saved.duplicate,
                        "project": saved.board.project,
                        "posts_count": saved.board.posts.len(),
                    })
                );
            } else {
                say!(
                    "{}{}",
                    saved.id,
                    if saved.duplicate { " (duplicate)" } else { "" }
                );
            }
        }
        BoardAction::Claim {
            program,
            label,
            owner,
            files,
        } => {
            let (owner, process) = cli_owner(owner);
            let claimed = oms_core::board::claim(
                store,
                &cwd,
                oms_core::board::ClaimInput {
                    owner,
                    program,
                    files,
                    label,
                    process,
                },
            )
            .await?;
            if json {
                say!(
                    "{:#}",
                    json!({
                        "claims": claimed.claims,
                        "conflicts": claimed.conflicts,
                    })
                );
            } else {
                say!("claimed {} file(s)", claimed.claims.len());
                for c in &claimed.conflicts {
                    say!("conflict: {} held by {} ({})", c.path, c.owner, c.program);
                }
            }
        }
        BoardAction::Release { owner, all, files } => {
            let (owner, _) = cli_owner(owner);
            let files = if all {
                None
            } else if files.is_empty() {
                return Err(Failure::invalid("pass files to release or use --all"));
            } else {
                Some(files)
            };
            let snap = oms_core::board::release(store, &cwd, &owner, files).await?;
            if json {
                say!(
                    "{:#}",
                    json!({
                        "claims": snap.claims,
                        "conflicts": snap.conflicts,
                    })
                );
            } else {
                say!("remaining claims: {}", snap.claims.len());
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
