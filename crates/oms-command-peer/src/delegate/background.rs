//! Explicit standalone writes use the staged launcher and the existing operation
//! directory. No persisted record is an executable job or a source of authority.
use super::{
    Args, Context, Error, OsString, Output, Path, Result, Target, fail, now, out, peer, process,
    safety, settle, storage,
};
use crate::auto_consult::background::session;
use oms_command_operations::peer_operations as operations;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

const FORWARD: &[&str] = &[
    "to",
    "account",
    "model",
    "reasoning-effort",
    "scope",
    "verify",
    "print-timeout",
];
pub(super) const CONTROLS: &[&str] = &["async", "result", "cancel"];
pub(super) const REQUEST_ID: &str = "request-id";
const BRIEF_LIMIT: usize = 1024 * 1024;

pub(crate) fn requested(argv: &[OsString]) -> bool {
    argv.iter().any(|arg| {
        matches!(
            arg.to_str(),
            Some("--async" | "--result" | "--cancel" | "--resume-delegate")
        )
    })
}

pub(crate) fn operation(id: &str) -> String {
    // Visible to peer projections, outside the single-word MCP operation
    // namespace. Cancellation and receipt must go through session checks.
    format!("delegate-write-0-{}", storage::hash(id.as_bytes()))
}

fn lock(repo: &Path, key: &str) -> Result<oms_lock::Guard> {
    settle::operation_store_lock(repo, key)?
        .try_acquire()
        .map_err(|e| {
            Error::new(
                e.exit_code(),
                "another delegation owns this request or write scope",
            )
        })
}

// Prefix collisions and descendant globs share a lock. Distinct top-level
// directories can proceed independently without a second reservation database.
fn roots(args: &Args) -> Result<std::collections::BTreeSet<String>> {
    let scopes = super::scopes(args)?;
    if !(1..=16).contains(&scopes.len()) {
        return fail("background delegation requires 1..16 explicit --scope paths");
    }
    scopes
        .iter()
        .map(|path| {
            let root = path.split('/').next().unwrap_or_default();
            if matches!(root, "" | "." | ".git" | ".oms")
                || oms_contract_markdown::scope::has_glob(root)
            {
                return fail("background --scope requires a literal, unprotected top-level path");
            }
            Ok(root.to_lowercase())
        })
        .collect()
}

fn read(dir: &Path, name: &str) -> Result<Value> {
    let bytes =
        operations::read_run(dir, name, operations::META_LIMIT).map_err(|e| Error::new(2, e))?;
    serde_json::from_slice(&bytes).map_err(|_| Error::new(2, "invalid delegation receipt"))
}

fn cancellation(dir: &Path, op: &str) -> bool {
    read(dir, "cancel-request.json").is_ok_and(|v| {
        v["schema"] == 1 && v["kind"] == "mcp-task-cancel-request" && v["task_id"] == op
    })
}

fn inspect(repo: &Path, op: &str, id: &str, args: &Args, ctx: &Context<'_>) -> Result<Output> {
    let relative = Path::new(operations::RUN_ROOT).join(op);
    let dir = repo.join(&relative);
    let meta = read(&dir, "meta.json")?;
    if meta["operation"] != op || meta["kind"] != "delegate" {
        return fail("not a background delegation");
    }
    if meta["session"] != session(args)? {
        return fail("use the originating delegation session");
    }
    let (state, exit) = operations::status(&dir);
    if args.has("cancel") && state != "done" && !cancellation(&dir, op) {
        let receipt =
            json!({"schema":1,"kind":"mcp-task-cancel-request","task_id":op,"requested_at":now()});
        storage::write(
            repo,
            &relative.join("cancel-request.json"),
            receipt.to_string().into_bytes(),
            false,
            ctx.interrupted,
        )?;
    }
    let status = match (state, exit) {
        ("done", Some(code)) => crate::peer_exit(code),
        ("running", _) if operations::read_run(&dir, "pid", operations::STATUS_LIMIT).is_err() => {
            "unknown"
        }
        ("running", _) if cancellation(&dir, op) => "cancelling",
        ("running", _) => "running",
        _ => "unknown",
    };
    let mut response = json!({"request_id":id,"operation":op,"status":status,"exit":exit});
    if state != "running" {
        if let Some(row) = settle::matching(
            &storage::read(repo, Path::new(".oms/artifacts/index.jsonl"), true)?,
            op,
        )? {
            let answers = relative.join("answers");
            for key in ["artifact", "patch"] {
                let path = Path::new(row.get(key).text().unwrap_or_default());
                if path.parent() != Some(answers.as_path()) {
                    return fail("delegate result is outside the operation");
                }
            }
            settle::check_replay(
                repo,
                &row,
                meta["targets"][0].as_str().unwrap_or_default(),
                row.get("task_id").text().unwrap_or_default(),
                None,
                None,
            )?;
            for field in [
                "artifact",
                "patch",
                "verification",
                "state",
                "attempt_id",
                "base_sha",
                "admit",
            ] {
                response[field] = json!(row.get(field).text());
            }
            response["no_change"] = json!(row.get("no_change").truth());
        } else if status == "done" {
            return fail("completed delegation has no indexed evidence");
        }
        if let Ok(bytes) = operations::read_run(&dir, "run.log", 8192) {
            response["diagnostic"] = json!(String::from_utf8_lossy(&bytes));
        }
    }
    if state == "done" {
        let mut delivery = operations::delegate_delivery(&dir);
        if args.has("result") || args.has("cancel") {
            // Replays never demote a retrieved result to a dismissed notice.
            if delivery.is_none() || (args.has("result") && delivery != Some("received")) {
                delivery = Some(storage::transaction(
                    repo,
                    &relative.join("delivery"),
                    ctx.interrupted,
                    |old| {
                        if !matches!(old, b"" | b"received" | b"dismissed") {
                            return fail("invalid delegation delivery receipt");
                        }
                        let label = crate::delivery_state(
                            old == b"received" || args.has("result"),
                            args.has("cancel"),
                        );
                        Ok((label.as_bytes().to_vec(), label))
                    },
                )?);
            }
            crate::auto_consult::background::delegate_notice(repo, id, false, ctx);
        }
        response["delivery"] = json!(delivery);
    }
    Ok(out(format!("{response}\n")))
}

pub(crate) fn run(argv: &[OsString], ctx: &Context<'_>) -> Result<Output> {
    safety::parent()?;
    let keys = [
        FORWARD,
        &[
            "repo",
            REQUEST_ID,
            "prompt",
            "brief-file",
            "resume-delegate",
        ],
    ]
    .concat();
    let mut args = Args::parse(argv, &keys, CONTROLS)?;
    if args.has("help") {
        return Ok(out(peer::help("peer-delegate").to_vec()));
    }
    args.exact_operands(0)?;
    let resume = args.has("resume-delegate");
    if CONTROLS.iter().filter(|k| args.has(k)).count() + usize::from(resume) != 1
        || keys.iter().any(|k| *k != "scope" && args.all(k).len() > 1)
    {
        return fail("choose one background action and one value per option except --scope");
    }
    let id = args.required("request-id")?.to_owned();
    if !storage::identifier(&id) || id.starts_with('-') {
        return fail("invalid delegation request ID");
    }
    let op = operation(&id);
    let repo = storage::checkout(ctx, &args.path("repo", ctx.cwd))?;
    if args.has("result") || args.has("cancel") {
        if keys
            .iter()
            .any(|k| !matches!(*k, "repo" | "request-id") && args.has(k))
        {
            return fail("result and cancellation take only --request-id and --repo");
        }
        return inspect(&repo, &op, &id, &args, ctx);
    }
    crate::auto_consult::fresh_session()?;
    let owner = session(&args)?;
    if peer::dry(&args, "peer-delegate")
        || [
            "OMS_PLAN_LEASE_ID",
            "OMS_DELEGATE_PLAN_BINDING",
            "OMS_PANEL_DISPATCH",
        ]
        .iter()
        .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
        || if resume {
            std::env::var("OMS_OPERATION_ID").as_deref() != Ok(&op)
        } else {
            std::env::var_os("OMS_OPERATION_ID").is_some()
        }
    {
        return fail("background delegation requires a standalone live write operation");
    }
    let relative = Path::new(operations::RUN_ROOT).join(&op);
    let dir = repo.join(&relative);
    if resume {
        if args.has("repo") || args.has("prompt") || args.has("brief-file") {
            return fail("detached operation cannot replace its original brief or repository");
        }
        if read(&dir, "meta.json")?["session"] != owner {
            return fail("use the originating delegation session");
        }
        claim(&repo, &op, ctx)?;
        let result = (|| {
            let bytes = operations::read_run(&dir, "prompt.txt", BRIEF_LIMIT)
                .map_err(|e| Error::new(2, e))?;
            let brief =
                String::from_utf8(bytes).map_err(|_| Error::new(2, "invalid background brief"))?;
            let base = revision(&repo, ctx)?;
            let pin = digest(&op, &base, &forward(&args), &brief);
            if args.get("resume-delegate") != pin || read(&dir, "meta.json")?["digest"] != pin {
                return fail("background delegation changed before launch");
            }
            args.set_value("prompt", brief);
            args.set_value("artifact-dir", relative.join("answers"));
            execute(&repo, &op, &base, &args, &roots(&args)?, ctx)
        })();
        return finish(&repo, &op, &id, result, ctx);
    }
    roots(&args)?;
    let mut target = Target::parse(args.required("to")?)?;
    peer::apply_account(&args, std::slice::from_mut(&mut target))?;
    super::verification(&args, &repo, false)?;
    let base = revision(&repo, ctx)?;
    if args.has("prompt") == args.has("brief-file") {
        return fail("supply one --prompt or --brief-file");
    }
    let brief = peer::question(&args, ctx)?;
    if brief.trim().is_empty() || brief.len() > BRIEF_LIMIT {
        return fail("expected a nonempty background brief up to 1 MiB");
    }
    safety::outbound_prompt(brief.as_bytes())?;
    let forwarded = forward(&args);
    let pin = digest(&op, &base, &forwarded, &brief);
    let _submission = lock(&repo, &format!("submission:{op}"))?;
    if dir.try_exists()? {
        if read(&dir, "meta.json")?["digest"] != pin {
            return fail("delegation ID already bound to a different request or revision");
        }
        return inspect(&repo, &op, &id, &args, ctx);
    }
    if crate::providers::acp_selected(&target.provider)? {
        return fail("ACP transport is read-only");
    }
    // Keep legacy unbound receipts readable, but never create a shared
    // anonymous inbox for a new background write.
    if owner == storage::hash(b"") {
        return fail(
            "set OMS_SESSION_ID before submitting a background delegation without a native session ID",
        );
    }
    let meta = json!({"schema":1,"operation":op,"kind":"delegate","targets":[target.provider],
        "started_at":now(),"session":owner,"digest":pin,"answer_storage":"operation","cancellation_supported":true});
    let submitter = format!("{}\n", std::process::id()).into_bytes();
    storage::write(
        &repo,
        &relative.join("pid"),
        submitter,
        false,
        ctx.interrupted,
    )?;
    storage::write(
        &repo,
        &relative.join("meta.json"),
        meta.to_string().into_bytes(),
        false,
        ctx.interrupted,
    )?;
    let mut launch = vec![
        "--resume-delegate".into(),
        pin.into(),
        "--request-id".into(),
        id.clone().into(),
    ];
    launch.extend(forwarded.into_iter().map(OsString::from));
    if let Err(e) = storage::write(
        &repo,
        &relative.join("prompt.txt"),
        brief.into_bytes(),
        false,
        ctx.interrupted,
    )
    .and_then(|()| ctx.executor.detach_delegation(&repo, &op, &launch))
    {
        // A helper may have lost its acknowledgement after spawning. Only
        // close a failed launch if the submitter wins the same one-shot claim.
        if claim(&repo, &op, ctx).is_ok() {
            finish(&repo, &op, &id, Err(Error::new(e.code, &e.message)), ctx)?;
        }
        return Err(e);
    }
    Ok(out(format!(
        "{}\n",
        json!({"request_id":id,"operation":op,"status":"queued"})
    )))
}

fn revision(repo: &Path, ctx: &Context<'_>) -> Result<String> {
    Ok(
        String::from_utf8_lossy(&process::git(ctx, repo, &["rev-parse", "HEAD"])?)
            .trim()
            .to_owned(),
    )
}

fn forward(args: &Args) -> Vec<String> {
    FORWARD
        .iter()
        .flat_map(|k| args.all(k).into_iter().map(move |v| format!("--{k}={v}")))
        .collect()
}

// Only the brief is recovered from disk. The launcher carries the pin and
// explicit arguments, including the scope, provider and verifier command.
fn digest(op: &str, base: &str, forwarded: &[String], brief: &str) -> String {
    storage::hash(
        json!([op, base, forwarded, storage::hash(brief.as_bytes())])
            .to_string()
            .as_bytes(),
    )
}

fn claim(repo: &Path, op: &str, ctx: &Context<'_>) -> Result<()> {
    let relative = Path::new(operations::RUN_ROOT).join(op);
    let _guard = lock(repo, &format!("claim:{op}"))?;
    let pid = format!("{}\n", std::process::id()).into_bytes();
    storage::write(
        repo,
        &relative.join("claimed"),
        pid.clone(),
        false,
        ctx.interrupted,
    )?;
    storage::write(repo, &relative.join("pid"), pid, true, ctx.interrupted)
}

pub(super) struct Binding<'a> {
    pub base: &'a str,
    pub stop: AtomicBool,
    dir: &'a Path,
    operation: &'a str,
}
impl Binding<'_> {
    pub fn cancelled(&self) -> bool {
        if cancellation(self.dir, self.operation) {
            self.stop.store(true, Ordering::Release);
        }
        self.stop.load(Ordering::Acquire)
    }
}

fn execute(
    repo: &Path,
    op: &str,
    base: &str,
    args: &Args,
    roots: &std::collections::BTreeSet<String>,
    ctx: &Context<'_>,
) -> Result<Output> {
    let dir = repo.join(operations::RUN_ROOT).join(op);
    let binding = Binding {
        base,
        stop: AtomicBool::new(false),
        dir: &dir,
        operation: op,
    };
    std::thread::scope(|scope| {
        let _guards = roots
            .iter()
            .map(|root| lock(repo, &format!("scope:{root}")))
            .collect::<Result<Vec<_>>>()?;
        if cancellation(&dir, op) {
            return Err(Error::new(130, "cancelled before provider launch"));
        }
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let signal = &binding;
        scope.spawn(move || {
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                wait.recv_timeout(std::time::Duration::from_secs(1))
            {
                if ctx.interrupted.load(Ordering::Acquire) || signal.cancelled() {
                    signal.stop.store(true, Ordering::Release);
                    break;
                }
            }
        });
        let result = super::run_bound(args, ctx, Some(&binding));
        drop(done);
        result
    })
}

fn finish(
    repo: &Path,
    op: &str,
    id: &str,
    result: Result<Output>,
    ctx: &Context<'_>,
) -> Result<Output> {
    let relative = Path::new(operations::RUN_ROOT).join(op);
    let dir = repo.join(&relative);
    let publish = |name: &str, body: Vec<u8>| {
        storage::write(repo, &relative.join(name), body, false, ctx.interrupted)
    };
    let (code, output, note) = result.unwrap_or_else(crate::output_error);
    let mut log = output
        .split_inclusive(|b| *b == b'\n')
        .next()
        .unwrap_or_default()
        .to_vec();
    if !note.is_empty() {
        log.extend(safety::redact(&note).unwrap_or_default());
    }
    log.truncate(8192);
    let diagnostic = publish("run.log", log);
    if code == 130 && cancellation(&dir, op) {
        publish(
            "cancel-observed.json",
            json!({"schema":1,"kind":"mcp-task-cancel-observed","task_id":op})
                .to_string()
                .into_bytes(),
        )?;
    }
    crate::auto_consult::background::delegate_notice(repo, id, true, ctx);
    publish("status", format!("{code}\n").into_bytes())?;
    diagnostic?;
    Ok((code, Vec::new(), Vec::new()))
}
