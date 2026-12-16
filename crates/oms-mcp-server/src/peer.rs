use crate::storage::{self, Directory};
use crate::value::Value;
use crate::{
    MAX_ANSWER, OUTPUT_LIMIT, PAGE_BYTES, RUN_ROOT, Server, ToolResult, delegated, integer,
    matches, operation, prefix_chars, pretty, text, thread_id,
};
use oms_command_operations::peer_operations::{grant_task_id as grant_id, is_session_operation};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

fn normalize(raw: &str, cwd: &Path) -> Option<String> {
    use oms_context::provider::{builtin_binary, canonical_provider};
    let name = canonical_provider(raw);
    if builtin_binary(name).is_none() {
        if !oms_context::provider::provider_id(name) {
            return None;
        }
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/nonexistent".into()))
                    .join(".config")
            });
        let dir = std::env::var_os("OMS_PROVIDER_ADAPTER_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| config.join("oh-my-setting/provider-adapters"));
        let binary = format!("oms-agent-adapter-{name}");
        let search_path = std::env::var_os("PATH").unwrap_or_default();
        let candidates = std::iter::once(cwd.join(dir).join(&binary))
            .chain(std::env::split_paths(&search_path).map(|p| cwd.join(p).join(&binary)));
        if !candidates
            .into_iter()
            .any(|p| p.is_file() && rustix::fs::access(p, rustix::fs::Access::EXEC_OK).is_ok())
        {
            return None;
        }
    }
    Some(name.into())
}
fn targets(raw: &str, cwd: &Path) -> Result<Vec<String>, String> {
    let mut values = Vec::new();
    for entry in raw
        .split(',')
        .map(|s| s.trim_matches(crate::whitespace))
        .filter(|e| !e.is_empty())
    {
        let (provider, spec) = entry
            .split_once(':')
            .map_or((entry, None), |(a, b)| (a, Some(b)));
        let normalized = normalize(provider, cwd);
        if normalized.is_none()
            || spec.is_some_and(|s| {
                !s.strip_prefix("model=")
                    .is_some_and(|m| matches("[^\\x00-\\x1f\\x7f,]{1,160}", m))
            })
        {
            return Err(format!(
                "error: target must be PROVIDER or PROVIDER:model=NAME with a registered provider: {}",
                storage::repr(&json!(entry))
            ));
        }
        values.push(format!(
            "{}{}",
            normalized.unwrap(),
            spec.map_or_else(String::new, |s| format!(":{s}"))
        ));
    }
    Ok(values)
}
/// Validate explicit selections for a single managed Lead before reservation and
/// again when reconstructing the owner's argv. Catalog entitlement is checked by the panel.
fn lead_session(id: &str) -> bool {
    matches(
        "[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}",
        id,
    )
}

pub(crate) fn valid_lead_route(provider: &str, model: &str, effort: Option<&str>) -> bool {
    use oms_command_operations::native_model;
    let native = match provider {
        "codex" | "claude" => provider,
        "agy" | "antigravity" => "antigravity",
        _ => return false,
    };
    matches("[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,159}", model)
        && !model.contains("..")
        && !matches!(model, "auto" | "provider-default")
        && effort.is_none_or(|e| {
            native_model::EFFORTS.contains(&e)
                && native_model::validate_effort(native, model, e).is_ok()
                && (native != "antigravity"
                    || !native_model::is_agy_suffixed_selector(model)
                    || model
                        .rsplit_once('-')
                        .is_some_and(|(_, suffix)| suffix == e))
        })
}

fn stored_lead_route<'a>(route: &'a Value, provider: &str) -> Option<(&'a str, Option<&'a str>)> {
    let model = route.get("model")?.as_str()?;
    let effort = match route.get("effort")? {
        Value::Null => None,
        v => Some(v.as_str()?),
    };
    (route.as_object()?.iter().count() == 2 && valid_lead_route(provider, model, effort))
        .then_some((model, effort))
}

// Lead starts and follow-ups have deterministic private addresses. A generic ask
// may reuse an OMS thread, but cannot establish a Lead opener.
fn assignment_op(op: &str, binding: &str) -> bool {
    matches("ask-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{64}", op)
        && matches("[0-9a-f]{64}", binding)
        && op.ends_with(&storage::hash(format!("assignment-operation/{binding}")))
}

fn private_json(dir: &Directory, name: &str) -> Result<Value, String> {
    let bytes = storage::read_run(&dir.path, name, 256 * 1024)?;
    oms_context::parse_json_bounded(&bytes, 256 * 1024)
        .map_err(|_| "invalid private operation record")?;
    crate::value::from_slice(&bytes).map_err(|_| "invalid private operation record".into())
}

fn verify_lead_thread(
    repo: &Path,
    thread: &str,
    operation: &str,
    binding: &str,
    provider: &str,
    turn: (&str, Option<&Value>, bool),
) -> Result<(), String> {
    let (prompt, route, write) = turn;
    const INVALID: &str = "invalid Lead conversation binding";
    if !matches!(provider, "codex" | "claude" | "antigravity")
        || !assignment_op(operation, binding)
        || !matches("ask-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{64}", thread)
        || thread.rsplit_once('-').map(|s| s.0) != operation.rsplit_once('-').map(|s| s.0)
        || thread == operation
    {
        return Err(INVALID.into());
    }
    let dir = Directory::run(repo, thread, true)?;
    let stat = rustix::fs::fstat(&dir.fd).map_err(|_| INVALID)?;
    if stat.st_mode & 0o077 != 0 || storage::read_run(&dir.path, "status", 32)? != b"0\n" {
        return Err(INVALID.into());
    }
    let meta = private_json(&dir, "meta.json")?;
    let launch = private_json(&dir, "launch.json")?;
    let targets = json!([provider]);
    let context = json!({"include_memory":false,"include_task":false});
    if meta["operation"] != thread
        || meta["thread"] != thread
        || meta["kind"] != "ask"
        || meta["targets"] != targets
        || meta["context_options"] != context
        || meta["answer_storage"] != "operation"
        || !meta["panel_assignment"]
            .as_str()
            .is_some_and(|b| assignment_op(thread, b))
        || launch
            != json!({"kind":"ask","targets":targets,"thread":thread,"new_thread":false,
            "debate_rounds":0,"context_options":context,"preserve_current":true})
    {
        return Err(INVALID.into());
    }
    // The turn reservation lives in the original Lead's directory. Two matching
    // child files alone cannot prove that the owner is running the user's selection.
    let head = private_json(&dir, "lead-turn-head.json")?;
    let id = head["id"]
        .as_str()
        .filter(|s| {
            matches(
                "[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}",
                s,
            )
        })
        .ok_or(INVALID)?;
    let note = private_json(&dir, &format!("lead-turn-{id}.json"))?;
    let default_route = json!({"model": Value::Null, "effort": Value::Null});
    if head["scope"] != meta["panel_assignment"]
        || note["scope"] != head["scope"]
        || note["id"] != id
        || note["binding"] != binding
        || note["text"] != prompt
        || note["digest"] != storage::hash(prompt)
        || note.get("route").unwrap_or(&default_route) != route.unwrap_or(&default_route)
        || note.get("write").and_then(Value::as_bool).unwrap_or(false) != write
    {
        return Err(INVALID.into());
    }
    let current = Directory::run(repo, thread, true)?;
    let named = rustix::fs::fstat(&current.fd).map_err(|_| INVALID)?;
    if (stat.st_dev, stat.st_ino, stat.st_mode) != (named.st_dev, named.st_ino, named.st_mode) {
        return Err(INVALID.into());
    }
    Ok(())
}

pub(super) use oms_command_operations::peer_operations::{age, status, updated_stamp};

fn quiet_seconds(dir: &Path, elapsed: Option<i64>) -> Option<i64> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, open, statat};
    let uid = rustix::process::geteuid().as_raw();
    let flags =
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let dir_fd: std::fs::File = open(dir, flags, Mode::empty()).ok()?.into();
    let dir_stat = fstat(&dir_fd).ok()?;
    if FileType::from_raw_mode(dir_stat.st_mode) != FileType::Directory || dir_stat.st_uid != uid {
        return None;
    }
    let modified_at = |name: &str, require_nonempty: bool| -> Option<SystemTime> {
        let stat = statat(&dir_fd, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || stat.st_uid != uid
            || (require_nonempty && stat.st_size <= 0)
        {
            return None;
        }
        let secs = u64::try_from(stat.st_mtime).ok()?;
        let nsecs = u32::try_from(stat.st_mtime_nsec)
            .unwrap_or(0)
            .min(999_999_999);
        SystemTime::UNIX_EPOCH.checked_add(Duration::new(secs, nsecs))
    };
    let last_output = [
        modified_at("last-output", false),
        modified_at("run.log", true),
    ]
    .into_iter()
    .flatten()
    .max();
    match last_output {
        Some(t) => Some(
            SystemTime::now()
                .duration_since(t)
                .map_or(0, |d| d.as_secs() as i64),
        ),
        None => elapsed.map(|n| n.max(0)),
    }
}

fn tail(dir: &Path) -> String {
    let result = (|| -> io::Result<String> {
        let root = dir
            .ancestors()
            .nth(4)
            .ok_or_else(|| io::Error::other("operation root"))?;
        let rel = dir.strip_prefix(root).map_err(io::Error::other)?;
        let opened = Directory::open(root, rel.to_str().unwrap_or(""), false, false)
            .map_err(io::Error::other)?;
        let fd = rustix::fs::openat(
            &opened.fd,
            "run.log",
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::NONBLOCK
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?;
        let stat = rustix::fs::fstat(&fd)?;
        if rustix::fs::FileType::from_raw_mode(stat.st_mode) != rustix::fs::FileType::RegularFile {
            return Err(io::Error::other("unsafe log"));
        }
        let mut file = File::from(fd);
        let end = file.seek(SeekFrom::End(0))?;
        let start = end.saturating_sub(64 * 1024);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(64 * 1024).read_to_end(&mut bytes)?;
        let text = String::from_utf8_lossy(&bytes);
        let normalized = storage::normalize_lines(&text);
        let lines: Vec<_> = normalized.lines().collect();
        let last = lines[lines.len().saturating_sub(20)..].join("\n");
        let chars = last.chars().count();
        if chars > 4000 || (start > 0 && lines.len() <= 20) {
            Ok(format!(
                "[truncated]\n{}",
                last.chars()
                    .skip(chars.saturating_sub(4000))
                    .collect::<String>()
            ))
        } else {
            Ok(last)
        }
    })();
    result.unwrap_or_default()
}
struct LogScan {
    artifacts: Vec<String>,
    thread: String,
    aborted: bool,
}
#[cfg(test)]
std::thread_local! {
    static LOG_SCAN_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
fn references(
    dir: &Path,
    caller_cwd: &Path,
    owned_answers: Option<&Path>,
) -> (Vec<String>, String) {
    let scan = scan_log(dir, caller_cwd, owned_answers);
    (scan.artifacts, scan.thread)
}
fn scan_log(dir: &Path, caller_cwd: &Path, owned_answers: Option<&Path>) -> LogScan {
    #[cfg(test)]
    LOG_SCAN_COUNT.with(|n| n.set(n.get() + 1));
    // Scan the entire log but bound each retained line; history is not tail-capped.
    let result = (|| -> io::Result<LogScan> {
        let repo = dir
            .ancestors()
            .nth(4)
            .ok_or_else(|| io::Error::other("operation root"))?;
        let opened = Directory::run(repo, dir.file_name().unwrap().to_str().unwrap(), false)
            .map_err(io::Error::other)?;
        let fd = match rustix::fs::openat(
            &opened.fd,
            "run.log",
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::NOFOLLOW
                | rustix::fs::OFlags::NONBLOCK
                | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => {
                return Ok(LogScan {
                    artifacts: Vec::new(),
                    thread: String::new(),
                    aborted: false,
                });
            }
            Err(e) => return Err(e.into()),
        };
        let info = rustix::fs::fstat(&fd)?;
        if rustix::fs::FileType::from_raw_mode(info.st_mode) != rustix::fs::FileType::RegularFile {
            return Err(io::Error::other("unsafe log"));
        }
        let mut reader = BufReader::new(File::from(fd).take(info.st_size.max(0) as u64));
        let mut paths = Vec::new();
        let mut thread = String::new();
        let mut aborted = false;
        let mut line = Vec::new();
        let mut over = false;
        let mut inspect = |raw: &[u8]| {
            let text = String::from_utf8_lossy(raw);
            if text.contains("error: native peer owner:")
                || text.contains("cancellation handled but ")
            {
                aborted = true;
            }
            reference_line(raw, &mut paths, &mut thread, caller_cwd, owned_answers);
        };
        loop {
            let buf = reader.fill_buf()?;
            if buf.is_empty() {
                if !line.is_empty() && !over {
                    inspect(&line);
                }
                break;
            }
            let n = buf
                .iter()
                .position(|b| *b == b'\n')
                .map_or(buf.len(), |n| n + 1);
            let ended = buf[n - 1] == b'\n';
            if !over && line.len() + n <= 16384 {
                line.extend_from_slice(&buf[..n]);
            } else {
                over = true;
                line.clear();
            }
            reader.consume(n);
            if ended {
                if !over {
                    inspect(&line);
                }
                line.clear();
                over = false;
            }
        }
        Ok(LogScan {
            artifacts: paths,
            thread,
            aborted,
        })
    })();
    result.unwrap_or_else(|_| LogScan {
        artifacts: Vec::new(),
        thread: String::new(),
        aborted: true,
    })
}
fn reference_line(
    line: &[u8],
    paths: &mut Vec<String>,
    thread: &mut String,
    caller_cwd: &Path,
    owned_answers: Option<&Path>,
) {
    let s = String::from_utf8_lossy(line);
    let s = s.trim_end_matches(['\r', '\n']);
    let p = if let Some(p) = s.strip_prefix("artifact: ") {
        Some(p)
    } else if [
        "ok: ",
        "failed: ",
        "skipped: ",
        "blocked: ",
        "dry-run: ",
        "exported: ",
    ]
    .iter()
    .any(|prefix| s.starts_with(prefix))
    {
        s.split_once(" -> ").map(|(_, p)| p)
    } else {
        // Native peer-ask prints a bare path beside untrusted provider prose.
        // Only the exact direct child spelling is a hint. owned_answer opens it
        // again through the scoped no-follow, single-link reader before use.
        owned_answers.and_then(|dir| {
            use std::os::unix::fs::MetadataExt;
            let name = s.strip_prefix(dir.to_str()?)?.strip_prefix('/')?;
            (crate::answer_name(name)
                && Path::new(s)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.nlink() == 1))
            .then_some(s)
        })
    };
    if let Some(p) = p.filter(|p| !p.is_empty() && !p.starts_with(char::is_whitespace)) {
        let p = p.trim_matches(crate::whitespace);
        if !paths.iter().any(|v| v == p) && caller_cwd.join(p).is_file() {
            paths.push(p.into());
        }
    }
    if let Some(t) = s
        .strip_prefix("thread: ")
        .filter(|t| !t.is_empty() && !t.contains(char::is_whitespace))
    {
        *thread = t.into();
    }
}
fn result_response(mut payload: Value, after: &str) -> ToolResult {
    let mut stable = payload.clone();
    let stable_obj = stable.as_object_mut().unwrap();
    stable_obj.remove("elapsed_seconds");
    stable_obj.remove("quiet_seconds");
    let bytes = crate::value::encode(&stable, false, false, true, true);
    let bytes = bytes.as_str().ok_or(crate::ToolError::InvalidField)?;
    let cursor = format!("result:{}", storage::hash(bytes));
    if after == cursor {
        for key in ["answer", "log_tail", "next"] {
            payload.as_object_mut().unwrap().remove(key);
        }
        payload["next"] = json!(
            "Visible result unchanged. Do not immediately recheck; omit after to retrieve the body again."
        );
    }
    payload["unchanged"] = json!(after == cursor);
    payload["cursor"] = json!(cursor);
    Ok(pretty(&payload))
}
// Fixed operations only. MCP never provisions a grant, chooses a binary,
// or reconstructs argv from the continuation payload.
fn grant_args(kind: &str, args: &Value) -> Result<Vec<String>, String> {
    let mut argv = vec!["consult".into()];
    let mut fields = vec!["repo", "kind"];
    let action = match kind {
        "auto" => "--auto",
        "auto_result" => "--result",
        "auto_cancel" => "--cancel",
        "auto_status" => "--auto-status",
        _ => return Err("error: unknown grant operation".into()),
    };
    argv.push(action.into());
    if kind != "auto_status" {
        fields.extend(["request_id", "session"]);
        let id = text(args, "request_id", 96)?;
        if !thread_id(id) {
            return Err("error: a valid request_id is required".into());
        }
        argv.push(format!("--request-id={id}"));
        if args.get("session").is_some() {
            argv.push(format!("--session={}", text(args, "session", 512)?));
        }
    }
    if kind == "auto" {
        fields.extend([
            "prompt",
            "providers",
            "follow_up",
            "peer_if_needed",
            "intent",
        ]);
        let prompt = text(args, "prompt", 4096)?;
        if prompt.trim().is_empty() {
            return Err("error: prompt is required".into());
        }
        argv.extend(["--async".into(), format!("--prompt={prompt}")]);
        for (key, flag) in [
            ("providers", "to"),
            ("follow_up", "follow-up"),
            ("peer_if_needed", "peer-if-needed"),
            ("intent", "intent"),
        ] {
            if args.get(key).is_some() {
                argv.push(format!(
                    "--{flag}={}",
                    text(args, key, if key == "providers" { 512 } else { 96 })?
                ));
            }
        }
    }
    if args.as_object().is_none_or(|obj| {
        obj.keys()
            .any(|k| !fields.contains(&k.as_str().unwrap_or_default()))
    }) {
        return Err("error: unsupported argument for this grant operation".into());
    }
    Ok(argv)
}

// A delivery address within a local operator's checkout. Never derive it
// from RPC parameters or clientInfo. Grant tasks use native consult custody.
fn task_session() -> Result<Option<String>, &'static str> {
    let (key, id) = oms_command_operations::peer_operations::host_session()?;
    Ok((!id.is_empty()).then(|| storage::hash(format!("{key}\0{id}"))))
}

// Default live threads are addressed by operation ID. Apply the same custody
// before reading or continuing one, even through a non-Tasks client.
fn check_thread(repo: &Path, thread: &str) -> Result<bool, crate::ToolError> {
    if !is_session_operation(thread) {
        return Ok(false);
    }
    let dir = Directory::run(repo, thread, false).map_err(|_| "error: unknown operation")?;
    let meta = storage::meta(&dir.path);
    if !operation_access(thread, &meta, false) {
        return Err("error: unknown operation".into());
    }
    Ok(meta["task_session"].is_string())
}

// Old IDs had an eight-digit nonce and only checkout custody. A missing
// binding on a new record must not downgrade it to a legacy task.
fn operation_access(id: &str, meta: &Value, task: bool) -> bool {
    let Some((_, nonce)) = id.rsplit_once('-') else {
        return false;
    };
    if nonce.len() != 32 {
        return !task || (nonce.len() == 8 && !delegated());
    }
    if meta["operation"] != id {
        return false;
    }
    match meta.get("task_session") {
        Some(Value::Null) => !task,
        Some(hash) => {
            !delegated() && matches!(task_session(), Ok(Some(address)) if hash == address.as_str())
        }
        None => false,
    }
}

// A bound follow-up uses the admission receipt, never provider log text.
fn result_thread(meta: &Value, logged: impl FnOnce() -> String) -> Option<crate::value::Text> {
    if !meta["task_session"].is_string() {
        let thread = logged();
        if !thread.is_empty() {
            return Some(thread.into());
        }
    }
    meta["thread"].as_text().filter(|s| !s.is_empty()).cloned()
}

pub(crate) fn grant_submission(args: &Value, raw: &[u8]) -> Option<Value> {
    let receipt = crate::value::parse_wire(raw, crate::MAX_REQUEST_BYTES).ok()?;
    let id = grant_id(receipt["grant_id"].as_str()?, args["request_id"].as_str()?)?;
    consultation_task(&receipt, &id, false)
}

fn task_envelope(
    id: &str,
    created: impl crate::value::ToValue,
    updated: impl crate::value::ToValue,
    deliver: bool,
) -> Value {
    json!({"taskId":id, "createdAt":created, "lastUpdatedAt":updated,
        "ttlMs":null, "pollIntervalMs":5000,
        "resultType":if deliver {"complete"} else {"task"}})
}

fn task_result(text: impl crate::value::ToValue, bad: bool) -> Value {
    json!({"resultType":"complete","content":[{"type":"text","text":text}],"isError":bad})
}

fn consultation_task(receipt: &Value, id: &str, deliver: bool) -> Option<Value> {
    if receipt["task_eligible"] != true
        || grant_id(
            receipt["grant_id"].as_str()?,
            receipt["request_id"].as_str()?,
        )? != id
    {
        return None;
    }
    let created = receipt["created_at"].as_str()?;
    let updated = receipt["updated_at"].as_str().unwrap_or(created);
    let state = receipt["status"].as_str()?;
    let mut task = task_envelope(id, created, updated, deliver);
    task["statusMessage"] = json!(state);
    match state {
        "queued" | "running" | "cancelling" => task["status"] = json!("working"),
        "cancelled" => task["status"] = json!("cancelled"),
        // A provider failure is a tool result. The extension reserves failed
        // for JSON-RPC errors, including loss of the execution receipt.
        "done" | "failed" | "timed_out" => {
            task["status"] = json!("completed");
            if deliver {
                let text = if state == "done" {
                    receipt["text"].as_str()?
                } else {
                    state
                };
                task["result"] = task_result(text, state != "done");
            }
        }
        "unknown" | "unsettled" => {
            task["status"] = json!("failed");
            task["error"] = json!({"code":-32603,"message":"Consultation has no verified execution outcome. No automatic retry."});
        }
        _ => return None,
    }
    Some(task)
}

/// One result read retains its first deadline across worker turns. Only a
/// validated, still-running peer may defer the reply.
#[derive(Default)]
pub(super) struct PeerWait {
    pub next: Option<Instant>,
    pub deadline: Option<Instant>,
    checkout: Option<PathBuf>,
}

impl PeerWait {
    fn repo(&self, server: &Server<'_>, args: &Value) -> Result<PathBuf, crate::ToolError> {
        let path = server.repo(args)?;
        if self
            .checkout
            .as_ref()
            .is_some_and(|initial| initial != &path)
        {
            return Err("error: repository changed while waiting for peer results".into());
        }
        Ok(path)
    }

    fn defer_at(&mut self, now: Instant, seconds: i64) -> bool {
        let end = *self
            .deadline
            .get_or_insert_with(|| now + Duration::from_secs(seconds as u64));
        self.next = (now < end).then(|| end.min(now + Duration::from_millis(100)));
        self.next.is_some()
    }
}

type ReadStep = Result<Option<crate::Text>, crate::ToolError>;

impl Server<'_> {
    fn peer_repo(&self, args: &Value) -> Result<(PathBuf, OsString), crate::ToolError> {
        let raw = text(args, "repo", 4096)?;
        // Match Path(raw)'s spelling at the canonical thread/room boundary:
        // collapse separators and dots, but preserve symlinks and parent steps.
        let spelling = if raw.is_empty() {
            String::new()
        } else {
            let root = if raw.starts_with("//") && !raw.starts_with("///") {
                "//"
            } else if raw.starts_with('/') {
                "/"
            } else {
                ""
            };
            let parts = raw
                .split('/')
                .filter(|part| !part.is_empty() && *part != ".")
                .collect::<Vec<_>>()
                .join("/");
            let path = format!("{root}{parts}");
            if path.is_empty() {
                ".".to_owned()
            } else {
                path
            }
        };
        let resolved = self.repo(&json!({"repo":spelling}))?;
        let repo: OsString = if raw.is_empty() {
            resolved.as_os_str().to_owned()
        } else {
            spelling.into()
        };
        Ok((resolved, repo))
    }
    pub(crate) fn thread_exchange(&self, args: &Value, action: &str) -> ToolResult {
        let (root, repo) = self.peer_repo(args)?;
        let thread = text(args, "thread", 128)?;
        if !thread_id(thread) {
            return Err("error: an explicit valid thread id is required".into());
        }
        let private_thread = check_thread(&root, thread)?;
        let after = text(args, "after", 1024)?;
        let new = args
            .get("new_thread")
            .unwrap_or(&Value::Bool(false))
            .as_bool()
            .ok_or("error: new_thread is a boolean for message only")?;
        if new && private_thread {
            return Err("error: cannot replace a session-bound operation thread".into());
        }
        if new && action != "message" {
            return Err("error: new_thread is a boolean for message only".into());
        }
        if truthy(&args["providers"]) {
            return Err("error: live messages do not invoke or select providers".into());
        }
        let member = text(args, "participant", 160)?;
        let mut argv: Vec<OsString> = vec![
            if member.is_empty() {
                "thread".into()
            } else {
                "room".into()
            },
            "--repo".into(),
            repo,
            "--id".into(),
            thread.into(),
        ];
        let mut command = Vec::<String>::new();
        let mut prompt = "";
        if !member.is_empty() {
            if !thread_id(member) || new {
                return Err("error: use an existing room and a valid joined participant".into());
            }
            argv.extend(["--participant".into(), member.into()]);
            match action {
                "updates" => command.extend(["updates".into(), "--after".into(), after.into()]),
                "ack" => {
                    let ids = args["message_ids"]
                        .as_array()
                        .filter(|a| {
                            !a.is_empty()
                                && a.len() <= 200
                                && a.iter().all(|s| s.as_str().is_some_and(thread_id))
                        })
                        .ok_or("error: room ack needs exact bounded message_ids")?;
                    command.push("ack".into());
                    for id in ids {
                        command.extend(["--message".into(), id.as_str().unwrap().into()]);
                    }
                }
                _ => {
                    prompt = text(args, "prompt", 4000)?;
                    if prompt.trim_matches(crate::whitespace).is_empty() {
                        return Err("error: room message requires a nonempty prompt".into());
                    }
                    command.extend(["send".into(), "--text".into(), prompt.into()]);
                    for (key, flag, default) in [
                        (
                            "to_participant",
                            "--to",
                            if delegated() { "" } else { "all" },
                        ),
                        ("message_kind", "--kind", "note"),
                        ("reply_to", "--reply-to", ""),
                        ("message_id", "--message-id", ""),
                    ] {
                        let raw = text(args, key, 160)?;
                        let value = if raw.is_empty() { default } else { raw };
                        if !value.is_empty() {
                            command.extend([flag.into(), value.into()]);
                        }
                    }
                }
            }
        } else {
            match action {
                "updates" => command.extend(
                    ["updates", "--after", after, "--max-bytes", "8192", "--json"]
                        .map(String::from),
                ),
                "ack" => command.extend(
                    [
                        "ack",
                        "--after",
                        after,
                        "--consumer",
                        text(args, "consumer", 160)?,
                    ]
                    .map(String::from),
                ),
                _ => {
                    prompt = text(args, "prompt", 4000)?;
                    if prompt.trim_matches(crate::whitespace).is_empty() {
                        return Err("error: message requires a nonempty prompt".into());
                    }
                    command
                        .extend(["append", "--role", "note", "--text", prompt].map(String::from));
                }
            }
        }
        if new {
            command = ["new", "--live", "--topic", prompt]
                .map(String::from)
                .to_vec();
        }
        argv.extend(command.into_iter().map(OsString::from));
        // The canonical thread front door receives no cwd override.
        let p = self.command(&argv, &self.caller_cwd, Duration::from_secs(5))?;
        if p.code != 0 {
            return Err(prefix_chars(
                if p.stderr.is_empty() {
                    p.stdout.trim_matches(crate::whitespace)
                } else {
                    p.stderr.trim_matches(crate::whitespace)
                },
                OUTPUT_LIMIT,
            )
            .into());
        }
        if p.stdout_chars > OUTPUT_LIMIT {
            return Err("error: thread JSON output exceeds 60000-character limit".into());
        }
        if action == "updates" || !member.is_empty() {
            Ok(p.stdout.trim_matches(crate::whitespace).into())
        } else {
            Ok(json!({"thread":thread,"status":"recorded","kind":action})
                .to_string()
                .into())
        }
    }
    pub(crate) fn start_peer(&self, args: &Value) -> ToolResult {
        let kind = text(args, "kind", 64)?;
        if matches!(kind, "auto" | "auto_status" | "auto_result" | "auto_cancel") {
            if delegated() {
                return Err("error: a delegated worker cannot use checkout grants".into());
            }
            let repo = self.repo(args)?;
            let argv = grant_args(kind, args)?;
            return self.run_argv(&json!({}), &argv, &repo);
        }
        if [
            "request_id",
            "session",
            "follow_up",
            "peer_if_needed",
            "intent",
        ]
        .iter()
        .any(|key| args.get(key).is_some())
        {
            return Err("error: grant options require an auto action".into());
        }
        self.start_bound_peer(args, None, false)
    }

    /// The caller resolves the active Room owner, its Lead slot and per-message
    /// reservation. No tool argument grants this private launch mode.
    #[expect(
        clippy::too_many_arguments,
        reason = "launch requires both Room and operation witnesses"
    )]
    pub(crate) fn start_lead_followup(
        &self,
        repo: &Path,
        provider: &str,
        prompt: &str,
        operation: &str,
        thread: &str,
        binding: &str,
        settings: Option<(&str, Option<&str>)>,
        resume: Option<&str>,
        write: bool,
    ) -> ToolResult {
        let target = match provider {
            "agy" | "antigravity" => "antigravity",
            "codex" | "claude" => provider,
            _ => return Err("error: invalid Lead provider".into()),
        };
        let args = json!({"repo":repo,"kind":"ask","providers":target,"prompt":prompt,
            "thread":thread,"include_memory":false,"include_task":false});
        if self.repo(&args)? != repo {
            return Err("error: Lead repository changed".into());
        }
        if settings.is_some_and(|(model, effort)| !valid_lead_route(target, model, effort)) {
            return Err("error: invalid Lead route".into());
        }
        // Codex, Claude and AGY all publish verified native sessions for Lead resume.
        if resume.is_some_and(|id| !lead_session(id)) {
            return Err("error: invalid Lead session".into());
        }
        self.start_routed_peer(
            &args,
            Some((operation, binding)),
            true,
            settings,
            resume,
            write,
        )
    }

    pub(crate) fn start_bound_peer(
        &self,
        args: &Value,
        assignment: Option<(&str, &str)>,
        preserve_current: bool,
    ) -> ToolResult {
        self.start_routed_peer(args, assignment, preserve_current, None, None, false)
    }

    fn start_routed_peer(
        &self,
        args: &Value,
        assignment: Option<(&str, &str)>,
        preserve_current: bool,
        settings: Option<(&str, Option<&str>)>,
        resume: Option<&str>,
        write: bool,
    ) -> ToolResult {
        if delegated()
            && !(matches!(args["kind"].as_str(), Some("message" | "ack"))
                && truthy(&args["participant"]))
        {
            return Err("error: a delegated worker cannot start peer consultations; recursive delegation is the owner's decision — report the need in your answer instead".into());
        }
        let (repo, _) = self.peer_repo(args)?;
        let kind = text(args, "kind", 64)?;
        let rounds = integer(args, "debate_rounds", 0, 0, 3).map_err(
            |_| "error: debate_rounds must be an integer 0-3; positive values require kind='ask'",
        )?;
        if rounds > 0 && kind != "ask" {
            return Err(
                "error: debate_rounds must be an integer 0-3; positive values require kind='ask'"
                    .into(),
            );
        }
        let mut context = json!({});
        for key in ["include_memory", "include_task"] {
            if let Some(v) = args.get(key) {
                if !v.is_boolean() {
                    return Err(format!("error: {key} must be a boolean").into());
                }
                if !["consult", "advise", "ask"].contains(&kind) {
                    return Err(
                        format!("error: {key} applies only to consult, advise, or ask").into(),
                    );
                }
                context[key] = v.clone();
            }
        }
        if matches!(kind, "message" | "ack") {
            return self.thread_exchange(args, kind);
        }
        if !["consult", "advise", "ask"].contains(&kind) {
            return Err("error: kind must be one of: advise, ask, consult".into());
        }
        let raw_prompt = args["prompt"]
            .as_text()
            .ok_or("error: prompt must be a string")?;
        let followup = assignment.is_some() && preserve_current && args.get("thread").is_some();
        let prompt = raw_prompt
            .as_str()
            .ok_or("error: prompt must be valid UTF-8 text")?;
        if prompt.len() > 64 * 1024 {
            return Err("error: prompt exceeds 65536-byte limit".into());
        }
        // NUL is harmless in the file form but cannot enter ask's inline argv.
        if kind == "ask" && prompt.contains('\0') {
            return Err("error: prompt contains a NUL byte".into());
        }
        if prompt.trim_matches(crate::whitespace).is_empty() {
            return Err("error: prompt is required: a consultation needs a question".into());
        }
        let prompt = if followup {
            prompt
        } else {
            prompt.trim_matches(crate::whitespace)
        };
        let targets = targets(text(args, "providers", 16384)?, &self.caller_cwd)?;
        if kind == "advise" && targets.len() > 1 {
            return Err("error: advise asks one advisor; name a single provider".into());
        }
        let mut thread = text(args, "thread", 128)?.to_owned();
        if !thread.is_empty() && !thread_id(&thread) {
            return Err(format!(
                "error: thread must be an id a previous run reported (letters, digits, dot, underscore, dash): {}",
                storage::repr(&json!(thread))
            ).into());
        }
        let new = match args.get("new_thread") {
            None | Some(Value::Null) => false,
            Some(v) => v.as_bool().ok_or("error: new_thread must be a boolean")?,
        };
        if new && kind != "consult" {
            return Err("error: new_thread applies to kind='consult'; ask creates its own thread when no thread is given".into());
        }
        if new && !thread.is_empty() {
            return Err("error: thread and new_thread are exclusive: continue that thread or start a fresh one".into());
        }
        let private_thread = check_thread(&repo, &thread)?;
        if !self.config.peer_owner.is_absolute() || !self.config.peer_owner.is_file() {
            return Err("error: native MCP peer owner is not configured; the embedding executable must bundle the private owner entry".into());
        }
        // Fail closed before any `.oms/` state exists when no native oms resolves.
        let oms_bin = crate::command::resolve_oms(
            self.config.oms_program.as_deref(),
            &self.config.peer_owner,
        )?;
        let op = if let Some((operation, _)) = assignment {
            operation.to_owned()
        } else {
            let mut random = [0u8; 16];
            File::open("/dev/urandom")
                .and_then(|mut f| f.read_exact(&mut random))
                .map_err(|e| format!("error: {e}"))?;
            let stamp =
                chrono::DateTime::<chrono::Utc>::from(SystemTime::now()).format("%Y%m%dT%H%M%SZ");
            format!(
                "{kind}-{stamp}-{}",
                random
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            )
        };
        let session = if assignment.is_none()
            && (private_thread || self.config.tasks_extension && repo == self.caller_cwd)
        {
            task_session()?
        } else {
            None
        };
        // Bound consults must neither consume nor change the checkout's CURRENT.
        let isolated = private_thread
            || session.is_some() && thread.is_empty() && matches!(kind, "ask" | "consult");
        if (kind == "ask" || isolated) && thread.is_empty() {
            thread = op.clone();
        }
        let dir_path = repo.join(RUN_ROOT).join(&op);
        let started = storage::now();
        let mut meta = json!({"operation":op,"kind":kind,"targets":targets,"started_at":started,"answer_storage":"operation","cancellation_supported":true,"title":prefix_chars(&prompt.split(crate::whitespace).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" "),160)});
        if assignment.is_none() {
            meta["task_session"] = json!(session);
        }
        if followup {
            meta["title"] = json!("Lead conversation");
            meta["lead_followup"] = json!(true);
            meta["prompt_sha256"] = json!(storage::hash(prompt));
        }
        if let Some((_, binding)) = assignment {
            meta["panel_assignment"] = json!(binding);
        }
        if !thread.is_empty() {
            meta["thread"] = json!(thread);
        }
        if context.as_object().is_some_and(|m| !m.is_empty()) {
            meta["context_options"] = context.clone();
        }
        // Owner reconstruction uses only validated typed fields, not stored argv.
        let mut launch = json!({"kind":kind,"targets":targets,"thread":thread,"new_thread":new && !isolated,"debate_rounds":rounds,"context_options":context});
        if let Some((model, effort)) = settings {
            if !followup {
                return Err("error: selected route requires a bound Lead follow-up".into());
            }
            let route = json!({"model":model,"effort":effort});
            launch["lead_route"] = route.clone();
            meta["lead_route"] = route;
        }
        if let Some(id) = resume {
            if !followup {
                return Err("error: a native session requires a bound Lead follow-up".into());
            }
            launch["lead_resume"] = json!(id);
            meta["lead_resume"] = json!(id);
        }
        if write {
            if !followup {
                return Err("error: write mode requires a bound Lead follow-up".into());
            }
            launch["lead_write"] = json!(true);
            meta["lead_write"] = json!(true);
        }
        if preserve_current {
            if followup {
                let (operation, binding) = assignment.ok_or("error: missing Lead binding")?;
                if kind != "ask"
                    || targets.len() != 1
                    || rounds != 0
                    || new
                    || context != json!({"include_memory":false,"include_task":false})
                {
                    return Err("error: invalid Lead follow-up".into());
                }
                verify_lead_thread(
                    &repo,
                    &thread,
                    operation,
                    binding,
                    &targets[0],
                    (prompt, launch.get("lead_route"), write),
                )?;
                launch["lead_followup"] = json!(binding);
            } else if assignment.is_none() || kind != "ask" || thread != op {
                return Err("error: invalid non-selecting assignment".into());
            }
        }
        if preserve_current || isolated {
            launch["preserve_current"] = json!(true);
        }
        if kind == "ask" || isolated {
            let mut argv: Vec<OsString> = vec![
                "thread".into(),
                "--repo".into(),
                repo.as_os_str().to_owned(),
                "--id".into(),
                thread.clone().into(),
            ];
            if followup {
                argv.extend(
                    [
                        "context",
                        "--require-open",
                        "--notes-only",
                        "--turns",
                        "1",
                        "--max-bytes",
                        "256",
                    ]
                    .map(OsString::from),
                );
            } else if private_thread
                || repo
                    .join(".oms/threads")
                    .join(format!("{thread}.jsonl"))
                    .exists()
            {
                if assignment.is_some() || isolated && thread == op {
                    return Err("error: assignment thread already exists".into());
                }
                argv.extend(["context", "--require-open"].map(OsString::from));
            } else {
                argv.extend(["new", "--live", "--topic", "Council"].map(OsString::from));
                if preserve_current || isolated {
                    argv.push("--no-current".into());
                }
            }
            let witness = self.command(&argv, &self.caller_cwd, Duration::from_secs(5))?;
            if witness.code != 0 || (followup && witness.stdout.is_empty()) {
                return Err("error: council thread could not be opened".into());
            }
        }
        // Re-read worker context at the mutation boundary; a caller-owned repo
        // or requested participant cannot authorize a model launch.
        if delegated() {
            return Err("error: a delegated worker cannot start peer consultations".into());
        }
        let oms = Directory::open(&repo, ".oms", true, true)?;
        oms.publish_new(".gitignore", b"*\n")?;
        let parent = Directory::open(&repo, RUN_ROOT, true, true)?;
        rustix::fs::mkdirat(
            &parent.fd,
            op.as_str(),
            rustix::fs::Mode::from_raw_mode(0o700),
        )
        .map_err(|e| format!("error: {e}"))?;
        rustix::fs::fsync(&parent.fd).map_err(|e| format!("error: {e}"))?;
        let dir = Directory::run(&repo, &op, true)?;
        dir.atomic("prompt.txt", format!("{prompt}\n").as_bytes())?;
        dir.atomic("meta.json", format!("{meta}\n").as_bytes())?;
        dir.atomic("launch.json", format!("{launch}\n").as_bytes())?;
        let log = dir.exclusive("run.log")?;
        let mut command = Command::new(&self.config.peer_owner);
        if session.is_some() {
            command.env_remove("OMS_RESUME_SESSION");
        }
        let mut owner = command
            .args([
                self.source_root.as_os_str(),
                repo.as_os_str(),
                std::ffi::OsStr::new(&op),
                oms_bin.as_os_str(),
            ])
            .current_dir(&repo)
            .env(
                "OMS_AGENT_MEMORY_MODE",
                std::env::var_os("OMS_AGENT_MEMORY_MODE").unwrap_or_else(|| "relevant".into()),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::from(
                log.try_clone().map_err(|e| format!("error: {e}"))?,
            ))
            .stderr(Stdio::from(log))
            .spawn()
            .map_err(|e| format!("error: {e}"))?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while storage::read_run(&dir_path, "pid", 4096).is_err() {
            if let Some(s) = owner.try_wait().map_err(|e| format!("error: {e}"))? {
                return Err(
                    format!("error: native peer owner exited before readiness: {s}").into(),
                );
            }
            if self.interrupted.load(Ordering::Relaxed) || Instant::now() >= deadline {
                let _ = owner.kill();
                let _ = owner.wait();
                return Err("error: native peer owner did not become ready".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Reap eventually while permitting the native owner to outlive stdio.
        std::thread::spawn(move || {
            let _ = owner.wait();
        });
        let mut out = json!({"operation":op,"kind":kind,"started":true,"started_at":started,"targets":targets,"artifact_dir":dir_path.join("answers"),"run_dir":dir_path,"log":dir_path.join("run.log"),"result_arguments":{"repo":repo,"operation":op,"wait_seconds":if kind == "ask" {0} else {50}},"next": if kind == "ask" {"Council replies are published as completed turns. Read oms_peer_result with thread_arguments and reuse its cursor at useful task boundaries, not in a tight poll loop. Immediate reads let you check individual turns before the whole council finishes. Post a note via kind=message for the next configured round; all seats receive the same round-start snapshot. Notes never start a round, interrupt a call, or grant new authority. Reads never start more model calls."} else {"The peer is running detached. Do authorized independent work or call oms_peer_result with result_arguments. Reduce wait_seconds if needed to stay below the host timeout. Avoid repeated immediate reads; expiry never restarts the peer."}});
        if context.as_object().is_some_and(|m| !m.is_empty()) {
            out["context_options"] = context;
        }
        if kind == "ask" {
            out["thread"] = json!(thread);
            out["debate_rounds"] = json!(rounds);
            out["thread_arguments"] = json!({"repo":repo,"thread":thread});
        }
        Ok(pretty(&out))
    }
    pub(crate) fn peer_operations(&self, args: &Value) -> ToolResult {
        let repo = self.repo(args)?;
        let mut entries = Vec::<String>::new();
        let mut incomplete = false;
        if Directory::open(&repo, RUN_ROOT, false, false).is_ok() {
            for (i, e) in std::fs::read_dir(repo.join(RUN_ROOT))
                .map_err(|e| format!("error: {e}"))?
                .enumerate()
            {
                if i == MAX_SCAN_ENTRIES {
                    incomplete = true;
                    break;
                }
                let e = e.map_err(|e| format!("error: {e}"))?;
                let name = e.file_name().to_string_lossy().into_owned();
                if operation(&name) && Directory::run(&repo, &name, false).is_ok() {
                    entries.push(name);
                }
            }
        }
        use oms_command_operations::peer_operations::{
            MAX_OPERATIONS, MAX_SCAN_ENTRIES, sort_operation_names,
        };
        sort_operation_names(&mut entries);
        let mut rows = Vec::new();
        let mut total = 0;
        for (index, name) in entries.iter().enumerate() {
            let dir = repo.join(RUN_ROOT).join(name);
            let meta = storage::meta(&dir);
            if !operation_access(name, &meta, false) {
                continue;
            }
            total += 1;
            if rows.len() == MAX_OPERATIONS {
                // Count one more visible entry without disclosing other sessions.
                incomplete |= index + 1 < entries.len();
                break;
            }
            let (kind, started) = storage::started(name);
            let (status, code) = status(&dir);
            let mut row = json!({"operation":name,"kind":if truthy(&meta["kind"]) {meta["kind"].clone()} else {json!(kind)},"status":status,"started_at":if truthy(&meta["started_at"]) {meta["started_at"].clone()} else {json!(started)}});
            listing_cancellation(&dir, status, &mut row);
            if let Some(n) = age(&dir) {
                row["age_seconds"] = json!(n);
            }
            if let Some(n) = code {
                row["exit"] = json!(n);
            }
            if let Some(a) = meta["targets"].as_array().filter(|a| !a.is_empty()) {
                row["targets"] = json!(
                    a.iter()
                        .filter(|s| s.is_string())
                        .take(8)
                        .collect::<Vec<_>>()
                );
            }
            let mut context = json!({});
            for key in ["include_memory", "include_task"] {
                if meta["context_options"][key].is_boolean() {
                    context[key] = meta["context_options"][key].clone();
                }
            }
            if context.as_object().is_some_and(|o| !o.is_empty()) {
                row["context_options"] = context;
            }
            if let Some(title) = meta["title"].as_text().filter(|s| !s.is_empty()) {
                row["title"] = json!(title.prefix(160));
            }
            if let Some(thread) =
                result_thread(&meta, || references(&dir, &self.caller_cwd, None).1)
            {
                row["thread"] = json!(thread);
            }
            rows.push(row);
        }
        let mut payload = json!({"shown":rows.len(),"operations":rows,"total":total,"next":"Read one with oms_peer_result operation=ID. status='stalled' means the run's process is gone with no exit recorded: inspect its evidence before deciding whether to retry."});
        if incomplete {
            payload["scanIncomplete"] = json!(true);
        }
        if incomplete || total > rows.len() {
            payload["truncated"] = json!(true);
        }
        Ok(pretty(&payload))
    }
    pub(crate) fn peer_result(&self, args: &Value) -> ToolResult {
        self.peer_result_snapshot(args, None)
    }

    fn peer_result_snapshot(
        &self,
        args: &Value,
        mut captured: Option<CapturedSnapshot<'_>>,
    ) -> ToolResult {
        let mut wait = PeerWait::default();
        loop {
            if let Some(reply) = self.read_peer_result(args, captured.take(), &mut wait)? {
                return Ok(reply);
            }
            std::thread::sleep(
                wait.next
                    .take()
                    .expect("deferred read")
                    .saturating_duration_since(Instant::now()),
            );
        }
    }

    pub(super) fn poll_peer_result(&self, args: &Value, wait: &mut PeerWait) -> Option<ToolResult> {
        self.read_peer_result(args, None, wait).transpose()
    }

    fn peer_result_many(&self, args: &Value, timer: &mut PeerWait) -> ReadStep {
        if [
            "operation",
            "id",
            "thread",
            "participant",
            "after",
            "answer_ref",
            "answer_offset",
            "answer_limit",
            "answer_query",
        ]
        .iter()
        .any(|key| args.get(key).is_some())
        {
            return Err(
                "error: ids cannot be combined with an operation, thread, cursor, or answer paging"
                    .into(),
            );
        }
        let wait = integer(args, "wait_seconds", 0, 0, 50)
            .map_err(|_| "error: wait_seconds must be an integer from 0 to 50")?;
        let ids = args["ids"]
            .as_array()
            .filter(|ids| (1..=16).contains(&ids.len()))
            .ok_or("error: ids must contain 1 to 16 operation ids")?;
        let repo = timer.repo(self, args)?;
        let mut runs = Vec::with_capacity(ids.len());
        for id in ids {
            let op = id
                .as_str()
                .filter(|op| op.len() <= 128 && operation(op))
                .ok_or("error: operation must be an id returned by oms_peer_start")?;
            if runs.iter().any(|(seen, _)| *seen == op) {
                continue;
            }
            let dir = Directory::run(&repo, op, false)
                .map_err(|_| format!("error: unknown operation: {op}"))?
                .path;
            if !operation_access(op, &storage::meta(&dir), false) {
                return Err(format!("error: unknown operation: {op}").into());
            }
            runs.push((op, dir));
        }
        let mut remaining_ids: Vec<_> = runs.iter().map(|(id, _)| *id).collect();
        let states: Vec<_> = runs.iter().map(|(_, dir)| status(dir).0).collect();
        if let Some(index) = states.iter().position(|state| *state != "running") {
            let mut one = json!({"operation":runs[index].0});
            if let Some(repo) = args.get("repo") {
                one["repo"] = repo.clone();
            }
            // Resolve the selected body under the same checkout that passed
            // the all-IDs authorization pass, even on the first (ready) read.
            timer.checkout = Some(repo);
            let (body, failed) = match self.read_peer_result(&one, None, timer) {
                Ok(Some(body)) => (body, false),
                Ok(None) => return Ok(None),
                Err(crate::ToolError::Text(body)) => (body, true),
                Err(error) => return Err(error),
            };
            let result = crate::value::from_slice(body.as_bytes())
                .map_err(|_| crate::ToolError::Text(body.clone()))?;
            let pending: Vec<_> = runs
                .iter()
                .zip(&states)
                .filter_map(|((id, _), state)| (*state == "running").then_some(*id))
                .collect();
            remaining_ids.remove(index);
            let response = pretty(&json!({
                "id":runs[index].0, "result":result,
                "pending_ids":pending, "remaining_ids":remaining_ids
            }));
            return if failed {
                Err(response.into())
            } else {
                Ok(Some(response))
            };
        }
        if self.interrupted.load(Ordering::Relaxed) {
            return Err("error: interrupted".into());
        }
        if wait > 0 && timer.defer_at(Instant::now(), wait) {
            timer.checkout = Some(repo);
            return Ok(None);
        }
        Ok(Some(pretty(&json!({
            "pending_ids":remaining_ids,"remaining_ids":remaining_ids,"result":null
        }))))
    }
    fn read_peer_result(
        &self,
        args: &Value,
        captured: Option<CapturedSnapshot<'_>>,
        timer: &mut PeerWait,
    ) -> ReadStep {
        if args.get("ids").is_some() {
            return self.peer_result_many(args, timer);
        }
        let wait = integer(args, "wait_seconds", 0, 0, 50)
            .map_err(|_| "error: wait_seconds must be an integer from 0 to 50")?;
        let page = args.get("answer_ref").is_some();
        if page {
            let reference = args["answer_ref"].as_str().unwrap_or("");
            let (name, digest) = reference.rsplit_once(':').unwrap_or(("", ""));
            if !crate::answer_name(name) || !matches("[0-9a-f]{64}", digest) {
                return Err("error: answer_ref must be a returned answer reference".into());
            }
            if args.get("thread").is_some() || args.get("after").is_some() || wait > 0 {
                return Err(
                    "error: answer_ref cannot be combined with thread, after, or a completion wait"
                        .into(),
                );
            }
        } else if ["answer_offset", "answer_limit", "answer_query"]
            .iter()
            .any(|k| args.get(k).is_some())
        {
            return Err("error: answer_offset and answer_limit require answer_ref".into());
        }
        if args
            .get("answer_query")
            .is_some_and(|q| q.is_string() && q.as_str().is_none())
        {
            return Err(crate::ToolError::InvalidField);
        }
        if let Some(query) = args.get("answer_query")
            && (!query.as_str().is_some_and(|s| (1..=256).contains(&s.len()))
                || args.get("answer_limit").is_some())
        {
            return Err(
                "error: answer_query requires 1-256 UTF-8 bytes and cannot accompany answer_limit"
                    .into(),
            );
        }
        integer(args, "answer_offset", 0, 0, MAX_ANSWER as i64)?;
        integer(
            args,
            "answer_limit",
            PAGE_BYTES as i64,
            4,
            PAGE_BYTES as i64,
        )?;
        if args.get("thread").is_some() {
            if truthy(&args["operation"]) {
                return Err("error: choose thread or operation, not both".into());
            }
            if wait > 0 {
                return Err("error: wait_seconds requires an operation, not a thread".into());
            }
            return self.thread_exchange(args, "updates").map(Some);
        }
        let after = args
            .get("after")
            .map_or(Some(""), Value::as_str)
            .ok_or("error: after must be a cursor from an operation result")?;
        if !after.is_empty() && !matches("result:[0-9a-f]{64}", after) {
            return Err("error: after must be a cursor from an operation result".into());
        }
        let repo = timer.repo(self, args)?;
        let op = text(args, "operation", 128)?;
        if !operation(op) {
            return Err("error: operation must be an id returned by oms_peer_start".into());
        }
        let dir = Directory::run(&repo, op, false)
            .map_err(|_| format!("error: unknown operation: {op}"))?
            .path;
        let mut payload = json!({"operation":op,"log":dir.join("run.log")});
        let (state, code) = captured
            .as_ref()
            .map_or_else(|| status(&dir), |c| (c.state, c.code));
        let meta = captured
            .as_ref()
            .map_or_else(|| storage::meta(&dir), |c| c.meta.clone());
        if !operation_access(op, &meta, false) {
            return Err(format!("error: unknown operation: {op}").into());
        }
        let owned = meta["answer_storage"] == "operation";
        if page {
            if state != "done" || !owned {
                return Err("error: answer ranges require a completed operation with operation-owned artifacts".into());
            }
            return answer_page(&repo, op, args, code.unwrap_or(1)).map(Some);
        }
        if state == "running" && wait > 0 {
            if self.interrupted.load(Ordering::Relaxed) {
                return Err("error: interrupted".into());
            }
            if timer.defer_at(Instant::now(), wait) {
                timer.checkout = Some(repo);
                return Ok(None);
            }
        }
        let answers = owned.then(|| dir.join("answers"));
        let mut uncaptured_scan = None;
        if let Some(cap) = &captured {
            apply_cancellation(cap.cancel, state, &mut payload);
        } else {
            let observed = storage::valid_receipt(&dir, "cancel-observed");
            if state == "done" {
                uncaptured_scan = Some(scan_log(&dir, &self.caller_cwd, answers.as_deref()));
            }
            let view =
                self.cancellation_view_with(&dir, &meta, state, observed, uncaptured_scan.as_ref());
            apply_cancellation(&view, state, &mut payload);
        }
        let has_prompt = std::fs::symlink_metadata(dir.join("prompt.txt"))
            .is_ok_and(|m| m.file_type().is_file());
        let elapsed = age(&dir).filter(|_| has_prompt);
        if let Some(n) = elapsed {
            payload["elapsed_seconds"] = json!(n);
        }
        if state == "running"
            && has_prompt
            && let Some(q) = quiet_seconds(&dir, elapsed)
        {
            payload["quiet_seconds"] = json!(q);
        }
        payload["status"] = json!(state);
        if state != "done" {
            payload["log_tail"] = json!(tail(&dir));
            payload["next"] = json!(if state == "running" {
                "Still running; inspect elapsed_seconds and quiet_seconds to tell active progress from silence. This read did not cancel or restart the peer. Do authorized independent work, or reuse this operation with wait_seconds=50 (below your host timeout). Avoid status-only loops."
            } else {
                "The run's process is gone and it recorded no exit, so no answer is coming. The log tail says how far it got; start a new consultation if the question still needs one."
            });
            let out = result_response(payload, after)?;
            return if state == "running" {
                Ok(Some(out))
            } else {
                Err(out.into())
            };
        }
        let LogScan {
            artifacts, thread, ..
        } = match captured {
            Some(cap) => cap.scan,
            None => uncaptured_scan
                .unwrap_or_else(|| scan_log(&dir, &self.caller_cwd, answers.as_deref())),
        };
        let per = OUTPUT_LIMIT.saturating_sub(2 * artifacts.len().saturating_sub(1))
            / artifacts.len().max(1);
        let mut sections = Vec::<String>::new();
        let mut details = Vec::new();
        let mut errors = Vec::<String>::new();
        for path in &artifacts {
            let name = Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let extracted = if owned {
                if Path::new(path).parent() != Some(dir.join("answers").as_path()) {
                    Err("error: artifact is outside this operation".into())
                } else {
                    storage::owned_answer(&repo, op, name)
                }
            } else {
                // Historical logs carry explicit legacy paths. Acquire through a
                // physical parent, keeping the same completed-section parser.
                self.caller_cwd
                    .join(path)
                    .parent()
                    .ok_or_else(|| "error: invalid artifact path".into())
                    .and_then(|p| storage::read(p, name, MAX_ANSWER))
                    .map(|b| storage::sections(&b))
            };
            let (answer, artifact_exit) = match extracted {
                Ok(a) => a,
                Err(_) => {
                    errors.push(
                        "An artifact is missing, unsafe, changed, or exceeds the 8 MiB read limit."
                            .into(),
                    );
                    continue;
                }
            };
            if answer.is_empty() {
                continue;
            }
            let header =
                if artifacts.len() > 1 || (!artifact_exit.is_empty() && artifact_exit != "0") {
                    format!(
                        "--- {name} (exit {}) ---\n",
                        if artifact_exit.is_empty() {
                            "?"
                        } else {
                            &artifact_exit
                        }
                    )
                } else {
                    String::new()
                };
            let preview = storage::bounded(&answer, per.saturating_sub(header.len()));
            let mut detail = json!({"artifact":path,"exit":artifact_exit,"answer_bytes":answer.len(),"preview_bytes":preview.len(),"answer_sha256":storage::hash(&answer),"truncated":preview != answer});
            if owned && !artifact_exit.is_empty() {
                detail["read_arguments"] = json!({"repo":repo,"operation":op,"answer_ref":storage::reference(op,name,&answer)});
            }
            if header.len() > per {
                detail["inline_omitted"] = json!(true);
            } else if !header.is_empty() || !preview.is_empty() {
                sections.push(format!("{header}{preview}"));
            }
            details.push(detail);
        }
        let answer = sections.join("\n\n");
        if owned && !details.is_empty() {
            payload["answer_details"] = json!(details);
        }
        if details.iter().any(|d| d["truncated"] == true) {
            payload["answer_truncated"] = json!(true);
            payload["answer_details"] = json!(details);
            payload["next"] = json!(
                "Answer previews omit evidence. Use read_arguments when present to retrieve ranges; otherwise read the original artifacts before deciding. answer_sha256 identifies the extracted, normalized UTF-8 answer, not the artifact file or its authority. preview_bytes includes truncation markers. inline_omitted means the seat label could not fit; its exit remains in answer_details."
            );
        }
        payload["exit"] = json!(code);
        payload["artifacts"] = json!(artifacts);
        payload["answer"] = json!(answer);
        if let Some(thread) = result_thread(&meta, || thread) {
            payload["thread"] = json!(thread);
        }
        if code != Some(0) || answer.is_empty() {
            payload["log_tail"] = json!(tail(&dir));
        }
        if answer.is_empty() && code == Some(0) && details.is_empty() {
            payload["note"] = json!(
                "the run exited 0 but no answer text could be extracted from its artifacts; judge by the log tail, not by the clean exit"
            );
        }
        let bad = code != Some(0) || !errors.is_empty();
        if !errors.is_empty() {
            payload["answer_errors"] = json!(errors);
        }
        let out = result_response(payload, after)?;
        if bad { Err(out.into()) } else { Ok(Some(out)) }
    }
    fn grant_task(&self, method: &str, id: &str) -> Result<Value, (i32, String)> {
        let denied = || {
            (
                -32602,
                "unknown consultation task for this session".to_owned(),
            )
        };
        let (grant, request) = id.split_once(':').ok_or_else(denied)?;
        if delegated() || grant_id(grant, request).is_none() {
            return Err(denied());
        }
        let mut argv = vec![
            "consult".to_owned(),
            format!("--mcp-task={grant}"),
            format!("--request-id={request}"),
        ];
        match method {
            "tasks/get" => argv.push("--result".into()),
            "tasks/cancel" => argv.push("--cancel".into()),
            _ => (),
        }
        let output = self
            .command(&argv, &self.caller_cwd, Duration::from_secs(30))
            .map_err(|_| denied())?;
        if output.code != 0 {
            return Err(denied());
        }
        let invalid = || (-32603, "invalid consultation receipt".to_owned());
        let receipt = crate::value::parse_wire(output.stdout.as_bytes(), crate::MAX_REQUEST_BYTES)
            .map_err(|_| invalid())?;
        let task = consultation_task(&receipt, id, method == "tasks/get").ok_or_else(invalid)?;
        Ok(if method == "tasks/get" {
            task
        } else {
            json!({"resultType":"complete"})
        })
    }

    pub(crate) fn task_record(
        &self,
        id: &Value,
        cancel: bool,
    ) -> Result<(Directory, Value), String> {
        let id = id
            .as_str()
            .filter(|s| {
                is_session_operation(s)
                    || matches("(ask|consult|advise)-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{8}", s)
            })
            .ok_or("taskId must be an operation id returned by oms_peer_start")?;
        let unknown = || format!("unknown or unsafe taskId: {id}");
        let dir = Directory::run(&self.caller_cwd, id, cancel).map_err(|_| unknown())?;
        let meta = storage::meta(&dir.path);
        if !operation_access(id, &meta, true) {
            return Err(unknown());
        }
        Ok((dir, meta))
    }
    pub(crate) fn task_snapshot(
        &self,
        (record, meta): (Directory, Value),
        deliver: bool,
    ) -> Result<Value, String> {
        let dir = &record.path;
        let id = dir
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("invalid taskId")?;
        let (_, inferred) = storage::started(id);
        let created = meta["started_at"]
            .as_text()
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if inferred.is_empty() {
                    "1970-01-01T00:00:00Z".into()
                } else {
                    inferred.into()
                }
            });
        let updated = crate::value::Text::from(updated_stamp(dir, created.as_str().unwrap_or("")));
        let mut value = task_envelope(id, created, updated, deliver);
        let (state, code) = status(dir);
        let observed = storage::valid_receipt(dir, "cancel-observed");
        let answers = (meta["answer_storage"] == "operation").then(|| dir.join("answers"));
        let scan = (state == "done" && !observed)
            .then(|| scan_log(dir, &self.caller_cwd, answers.as_deref()));
        let cancel = self.cancellation_view_with(dir, &meta, state, observed, scan.as_ref());
        value["cancellation"] = cancel.to_json();
        if state == "done" && cancel.observed {
            value["status"] = json!("cancelled");
            value["statusMessage"] = json!(
                "Provider cancellation was observed and the operation exited. Partial artifacts are retained."
            );
        } else if state == "running" {
            value["status"] = json!("working");
            value["cancellation_requested"] = json!(cancel.requested);
            value["statusMessage"] = json!(match cancel.state {
                "confirmed" => {
                    "Provider cancellation was observed; awaiting final operation exit."
                }
                "requested" => "Cancellation requested; awaiting provider cleanup.",
                _ => "Peer consultation is running.",
            });
        } else if state == "stalled" {
            value["status"] = json!("failed");
            value["statusMessage"] = json!(match cancel.state {
                "confirmed" => {
                    "Provider cancellation was observed before the peer ended without a durable exit status."
                }
                "unknown" => {
                    "Cancellation was requested, but the peer ended without a durable exit or observation."
                }
                _ => "Peer process ended without a durable exit status.",
            });
            value["error"] = json!({"code":-32603,"message":"peer operation stalled"});
        } else {
            let result = self.peer_result_snapshot(
                &json!({"operation":id}),
                Some(CapturedSnapshot {
                    meta: &meta,
                    state,
                    code,
                    cancel: &cancel,
                    scan: scan.unwrap(),
                }),
            );
            let (text, bad) = match result {
                Ok(s) => (s, false),
                Err(crate::ToolError::Text(s)) => (s, true),
                Err(crate::ToolError::InvalidField) => return Err(crate::FIELD_ERROR.into()),
            };
            value["status"] = json!("completed");
            value["statusMessage"] = json!(match cancel.state {
                "completed_first" => format!(
                    "Peer consultation completed with exit {} before cancellation took effect.",
                    code.unwrap_or(1)
                ),
                "unknown" => match cancel.durable_exit {
                    Some(exit) => format!(
                        "Cancellation was requested, but the peer ended with exit {exit} without a cancellation observation."
                    ),
                    None => {
                        "Cancellation was requested, but the peer ended without a durable exit or observation."
                            .into()
                    }
                },
                _ => format!(
                    "Peer consultation completed with exit {}.",
                    code.unwrap_or(1)
                ),
            });
            value["result"] = task_result(text, bad);
        }
        Ok(value)
    }
    pub(crate) fn task_method(&self, method: &str, params: &Value) -> Result<Value, (i32, String)> {
        // No peer execution issues inputRequests. Unknown response keys
        // are ignored after checking the object and the task's ownership.
        if method == "tasks/update" && !params["inputResponses"].is_object() {
            return Err((-32602, "inputResponses must be an object".into()));
        }
        if let Some(id) = params["taskId"]
            .as_str()
            .filter(|s| s.starts_with("grant_"))
        {
            return self.grant_task(method, id);
        }
        let record = self
            .task_record(&params["taskId"], method == "tasks/cancel")
            .map_err(|e| (-32602, e))?;
        if method == "tasks/get" {
            return self.task_snapshot(record, true).map_err(|e| (-32602, e));
        }
        let (target, meta) = record;
        let ack = json!({"resultType":"complete"});
        if method == "tasks/update" {
            return Ok(ack);
        }
        // Cancellation is cooperative: a terminal or unsupervised task is
        // acknowledged without a receipt that would promise unperformed cleanup.
        if status(&target.path).0 != "running" || meta["cancellation_supported"] != true {
            return Ok(ack);
        }
        let id = params["taskId"].as_str().unwrap();
        let row = json!({"schema":1,"kind":"mcp-task-cancel-request","task_id":id,"requested_at":storage::now()});
        target
            .record_cancel_request(format!("{row}\n").as_bytes())
            .map_err(|e| (-32603, format!("could not record cancellation: {e}")))?;
        Ok(ack)
    }
    fn completed_own_work(&self, dir: &Path, meta: &Value, exit: i64, scan: &LogScan) -> bool {
        if !(0..124).contains(&exit) || scan.aborted {
            return false;
        }
        if scan.artifacts.is_empty() {
            return exit == 0;
        }
        let owned = meta["answer_storage"] == "operation";
        let repo = dir.ancestors().nth(4);
        let op = dir.file_name().and_then(|s| s.to_str());
        scan.artifacts.iter().all(|path| {
            let name = Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let bytes = if owned {
                if Path::new(path).parent() != Some(dir.join("answers").as_path())
                    || !crate::answer_name(name)
                {
                    return false;
                }
                let (Some(repo), Some(op)) = (repo, op) else {
                    return false;
                };
                storage::read(repo, &format!("{RUN_ROOT}/{op}/answers/{name}"), MAX_ANSWER).ok()
            } else {
                self.caller_cwd
                    .join(path)
                    .parent()
                    .and_then(|p| storage::read(p, name, MAX_ANSWER).ok())
            };
            bytes
                .as_deref()
                .and_then(completed_artifact_exit)
                .is_some_and(|code| (0..124).contains(&code))
        })
    }
    fn cancellation_view_with(
        &self,
        dir: &Path,
        meta: &Value,
        state: &str,
        observed: bool,
        scan: Option<&LogScan>,
    ) -> CancellationView {
        let request = storage::cancel_request(dir);
        let requested = request.is_some();
        let requested_at = request.flatten();
        let durable_exit = (!observed && requested && state == "done")
            .then(|| durable_status_exit(dir))
            .flatten();
        let cancel_state = if observed {
            "confirmed"
        } else if !requested {
            "none"
        } else if state == "running" {
            "requested"
        } else if state == "done"
            && let Some(exit) = durable_exit
            && let Some(scan) = scan
            && self.completed_own_work(dir, meta, exit, scan)
        {
            "completed_first"
        } else {
            "unknown"
        };
        CancellationView {
            requested,
            observed,
            requested_at,
            durable_exit,
            state: cancel_state,
        }
    }
}
struct CapturedSnapshot<'a> {
    meta: &'a Value,
    state: &'static str,
    code: Option<i64>,
    cancel: &'a CancellationView,
    scan: LogScan,
}
struct CancellationView {
    requested: bool,
    observed: bool,
    requested_at: Option<String>,
    durable_exit: Option<i64>,
    state: &'static str,
}
impl CancellationView {
    fn to_json(&self) -> Value {
        json!({
            "requested_at": self.requested_at.as_deref().map_or(Value::Null, |s| json!(s)),
            "state": self.state,
        })
    }
}
fn listing_cancellation(dir: &Path, state: &str, payload: &mut Value) {
    let request = storage::cancel_request(dir);
    let requested = request.is_some();
    let requested_at = request.flatten();
    let observed = storage::valid_receipt(dir, "cancel-observed");
    let cancel_state = if observed {
        "confirmed"
    } else if !requested {
        "none"
    } else if state == "running"
        || (state == "done"
            && durable_status_exit(dir).is_some_and(|exit| (0..124).contains(&exit)))
    {
        "requested"
    } else {
        "unknown"
    };
    let view = CancellationView {
        requested,
        observed,
        requested_at,
        durable_exit: None,
        state: cancel_state,
    };
    apply_cancellation(&view, state, payload);
}
fn durable_status_exit(dir: &Path) -> Option<i64> {
    storage::read_run(dir, "status", 4096)
        .ok()
        .and_then(|bytes| {
            std::str::from_utf8(&bytes)
                .ok()?
                .trim_matches(crate::whitespace)
                .parse::<i64>()
                .ok()
        })
}
fn completed_artifact_exit(data: &[u8]) -> Option<i64> {
    let mut output_open = false;
    let mut completed = false;
    let mut exit_seen = false;
    let mut code = String::new();
    for raw in data.split_inclusive(|b| *b == b'\n') {
        let end = raw
            .iter()
            .rposition(|b| !matches!(*b, b'\r' | b'\n'))
            .map_or(0, |i| i + 1);
        let line = &raw[..end];
        if line == b"## Output" {
            output_open = true;
            completed = false;
            exit_seen = false;
            code.clear();
        } else if line == b"## Exit" {
            completed = output_open;
            exit_seen = output_open;
            code.clear();
        } else if exit_seen && code.is_empty() {
            let trimmed = String::from_utf8_lossy(line)
                .trim_matches(crate::whitespace)
                .to_owned();
            if !trimmed.is_empty() {
                code = trimmed;
            }
        }
    }
    completed.then(|| code.parse::<i64>().ok()).flatten()
}
fn apply_cancellation(view: &CancellationView, state: &str, payload: &mut Value) {
    if view.requested {
        payload["cancellation_requested"] = json!(true);
    }
    if state == "done" && view.observed {
        payload["termination_reason"] = json!("cancelled");
    }
    payload["cancellation"] = view.to_json();
}
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.),
    }
}
fn answer_page(repo: &Path, op: &str, args: &Value, code: i64) -> ToolResult {
    let reference = args["answer_ref"].as_str().unwrap();
    let name = reference.rsplit_once(':').unwrap().0;
    let (answer, artifact_exit) = storage::owned_answer(repo, op, name)?;
    if reference != storage::reference(op, name, &answer) {
        return Err("error: answer reference changed or belongs to another operation; refresh the operation result".into());
    }
    if artifact_exit.is_empty() {
        return Err("error: answer has no completed exit section".into());
    }
    let offset = integer(args, "answer_offset", 0, 0, MAX_ANSWER as i64)? as usize;
    if offset > answer.len() || !answer.is_char_boundary(offset) {
        return Err("error: answer_offset must be a UTF-8 boundary within the answer".into());
    }
    let bad = code != 0 || artifact_exit != "0";
    let mut out = json!({"operation":op,"status":"done","exit":code,"artifact_exit":artifact_exit,"answer_ref":reference,"answer_bytes":answer.len()});
    if let Some(query) = args["answer_query"].as_str() {
        let mut rows = Vec::new();
        let mut pos = offset;
        while rows.len() < 8 {
            let Some(i) = answer[pos..].find(query) else {
                break;
            };
            let i = pos + i;
            let mut start = i.saturating_sub(128);
            while !answer.is_char_boundary(start) {
                start += 1;
            }
            let end = (i + query.len() + 128).min(answer.len());
            let snippet = storage::byte_prefix(&answer[start..], end - start);
            rows.push(json!({"answer_offset":i,"context":snippet,"read_arguments":{"repo":repo,"operation":op,"answer_ref":reference,"answer_offset":start}}));
            pos = i + query.len();
        }
        let more = answer[pos..].contains(query);
        out["matches"] = json!(rows);
        out["has_more"] = json!(more);
        if more {
            out["next_search_arguments"] = json!({"repo":repo,"operation":op,"answer_ref":reference,"answer_query":query,"answer_offset":pos});
        }
    } else {
        let limit = integer(
            args,
            "answer_limit",
            PAGE_BYTES as i64,
            4,
            PAGE_BYTES as i64,
        )? as usize;
        let page = storage::byte_prefix(&answer[offset..], limit);
        let end = offset + page.len();
        out["answer"] = json!(page);
        out["answer_offset"] = json!(offset);
        out["answer_end"] = json!(end);
        out["answer_sha256"] = json!(storage::hash(&answer));
        out["has_more"] = json!(end < answer.len());
        if end < answer.len() {
            out["next_read_arguments"] = json!({"repo":repo,"operation":op,"answer_ref":reference,"answer_offset":end,"answer_limit":limit});
        }
    }
    if bad {
        Err(pretty(&out).into())
    } else {
        Ok(pretty(&out))
    }
}

pub(crate) fn owner(arguments: &[OsString]) -> io::Result<()> {
    if !(3..=4).contains(&arguments.len()) {
        return Err(io::Error::other(
            "private owner requires source, repository, operation and optional oms program",
        ));
    }
    if delegated() {
        return Err(io::Error::other(
            "delegated worker cannot own a peer launch",
        ));
    }
    let source = PathBuf::from(&arguments[0]).canonicalize()?;
    let repo = PathBuf::from(&arguments[1]).canonicalize()?;
    let op = arguments[2]
        .to_str()
        .ok_or_else(|| io::Error::other("invalid operation"))?;
    let dir = Directory::run(&repo, op, true).map_err(io::Error::other)?;
    let _owner_lock = dir.lock().map_err(io::Error::other)?;
    if dir.path.join("status").symlink_metadata().is_ok() {
        return Err(io::Error::other("operation is already terminal"));
    }
    if storage::read_run(&dir.path, "pid", 4096).is_ok() {
        return Err(io::Error::other("operation already has an owner"));
    }
    rustix::process::setsid()?;
    let pin = arguments.get(3).map(PathBuf::from);
    let result = owner_run(pin.as_deref(), &source, &repo, op, &dir);
    if let Err(e) = &result {
        eprintln!("error: native peer owner: {e}");
        let _ = dir.atomic("status", b"1\n");
    }
    result
}
fn owner_run(
    pin: Option<&Path>,
    source: &Path,
    repo: &Path,
    op: &str,
    dir: &Directory,
) -> io::Result<()> {
    fn fail(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
        io::Error::other(e)
    }
    // Resolve before any running-state file: `pid` means the launch is viable.
    let program = crate::command::resolve_oms(pin, &std::env::current_exe().unwrap_or_default())
        .map_err(fail)?;
    let launch: Value = crate::value::from_slice(
        &storage::read_run(&dir.path, "launch.json", 128 * 1024).map_err(fail)?,
    )
    .map_err(fail)?;
    let kind = launch["kind"]
        .as_str()
        .ok_or_else(|| fail("missing launch kind"))?;
    if !["consult", "advise", "ask"].contains(&kind) || !op.starts_with(&format!("{kind}-")) {
        return Err(fail("invalid launch kind"));
    }
    let prompt_bytes = storage::read_run(&dir.path, "prompt.txt", 64 * 1024 + 1).map_err(fail)?;
    let followup = launch.get("lead_followup");
    let protected = matches("ask-[0-9]{8}T[0-9]{6}Z-[0-9a-f]{64}", op);
    let meta = protected
        .then(|| private_json(dir, "meta.json"))
        .transpose()
        .map_err(fail)?;
    let route = launch.get("lead_route");
    if route != meta.as_ref().and_then(|m| m.get("lead_route"))
        || (route.is_some() && followup.is_none())
    {
        return Err(fail("selected route requires its original Lead receipt"));
    }
    let resume = launch.get("lead_resume");
    if resume != meta.as_ref().and_then(|m| m.get("lead_resume"))
        || resume.is_some_and(|id| followup.is_none() || !id.as_str().is_some_and(lead_session))
    {
        return Err(fail("a native session requires its original Lead receipt"));
    }
    let write_flag = launch.get("lead_write");
    if write_flag != meta.as_ref().and_then(|m| m.get("lead_write"))
        || write_flag.is_some_and(|v| followup.is_none() || !v.is_boolean())
    {
        return Err(fail("Lead write mode requires its original Lead receipt"));
    }
    let write_mode = write_flag.and_then(Value::as_bool).unwrap_or(false);
    if meta
        .as_ref()
        .is_some_and(|m| m.get("lead_followup").is_some())
        != followup.is_some()
    {
        return Err(fail("Lead follow-up launch disagrees with its receipt"));
    }
    let text = std::str::from_utf8(&prompt_bytes).map_err(fail)?;
    let prompt = if followup.is_some() {
        text.strip_suffix('\n')
            .ok_or_else(|| fail("invalid stored Lead prompt"))?
    } else {
        text.trim_matches(crate::whitespace)
    };
    if prompt.is_empty() || prompt.len() > 64 * 1024 || (kind == "ask" && prompt.contains('\0')) {
        return Err(fail("invalid stored prompt"));
    }
    let list = launch["targets"]
        .as_array()
        .ok_or_else(|| fail("invalid stored targets"))?;
    let mut selected = Vec::new();
    for value in list {
        let target = value
            .as_str()
            .ok_or_else(|| fail("invalid stored target"))?;
        let canonical = targets(target, repo).map_err(fail)?;
        if canonical.len() != 1 || canonical[0] != target {
            return Err(fail("stored target no longer registered"));
        }
        selected.push(target.to_owned());
    }
    if kind == "advise" && selected.len() > 1 {
        return Err(fail("advise requires one target"));
    }
    let thread = launch["thread"]
        .as_str()
        .ok_or_else(|| fail("invalid stored thread"))?;
    if !thread.is_empty() && !thread_id(thread) {
        return Err(fail("invalid stored thread"));
    }
    let new = launch["new_thread"]
        .as_bool()
        .ok_or_else(|| fail("invalid stored new_thread"))?;
    if new && (kind != "consult" || !thread.is_empty()) {
        return Err(fail("invalid stored thread mode"));
    }
    let rounds = integer(&launch, "debate_rounds", 0, 0, 3).map_err(fail)?;
    if rounds > 0 && kind != "ask" {
        return Err(fail("invalid stored debate rounds"));
    }
    let mut argv: Vec<OsString> = vec![
        if kind == "ask" {
            "peer-ask".into()
        } else {
            kind.into()
        },
        "--repo".into(),
        repo.as_os_str().to_owned(),
        "--artifact-dir".into(),
        dir.path.join("answers").into_os_string(),
    ];
    let context = launch["context_options"]
        .as_object()
        .ok_or_else(|| fail("invalid stored context"))?;
    for key in ["include_memory", "include_task"] {
        if let Some(value) = context.get(key) {
            let enabled = value
                .as_bool()
                .ok_or_else(|| fail("invalid stored context option"))?;
            if key == "include_task" && enabled && kind == "consult" {
                continue;
            }
            argv.push(
                format!(
                    "--{}{}",
                    if enabled { "" } else { "no-" },
                    key.strip_prefix("include_").unwrap()
                )
                .into(),
            );
        }
    }
    if context.keys().any(|k| {
        !k.as_str()
            .is_some_and(|k| ["include_memory", "include_task"].contains(&k))
    }) {
        return Err(fail("unknown stored context option"));
    }
    if !thread.is_empty() {
        argv.extend(["--thread".into(), thread.into()]);
    }
    if let Some(binding) = followup {
        let binding = binding
            .as_str()
            .ok_or_else(|| fail("missing Lead binding"))?;
        if launch["preserve_current"] != true
            || selected.len() != 1
            || kind != "ask"
            || new
            || rounds != 0
            || launch["context_options"] != json!({"include_memory":false,"include_task":false})
        {
            return Err(fail("invalid stored Lead follow-up"));
        }
        let meta = meta
            .as_ref()
            .ok_or_else(|| fail("missing Lead follow-up receipt"))?;
        if meta["lead_followup"] != true
            || meta["operation"] != op
            || meta["thread"] != thread
            || meta["kind"] != kind
            || meta["panel_assignment"] != binding
            || meta["answer_storage"] != "operation"
            || meta["targets"] != launch["targets"]
            || meta["context_options"] != launch["context_options"]
            || meta["prompt_sha256"] != storage::hash(prompt)
        {
            return Err(fail("Lead follow-up receipt changed"));
        }
        verify_lead_thread(
            repo,
            thread,
            op,
            binding,
            &selected[0],
            (prompt, route, write_mode),
        )
        .map_err(fail)?;
        if let Some(route) = route {
            let (model, effort) = stored_lead_route(route, &selected[0])
                .ok_or_else(|| fail("invalid stored Lead route"))?;
            argv.extend(["--model".into(), model.into()]);
            if let Some(effort) = effort {
                argv.extend(["--reasoning-effort".into(), effort.into()]);
            }
        }
    } else if protected && thread != op {
        return Err(fail("missing protected Lead follow-up"));
    }
    // Only the detached owner of a single fixed Lead seat may request a
    // result observation. Other consultations can have the same provider.
    let observe_lead = protected
        && launch["preserve_current"] == true
        && matches!(
            selected.as_slice(),
            [p] if matches!(p.as_str(), "codex" | "claude" | "antigravity")
        )
        && (followup.is_some()
            || (prompt == crate::panel::LEAD_PROMPT
                && thread == op
                && kind == "ask"
                && !new
                && rounds == 0
                && launch["context_options"]
                    == json!({"include_memory":false,"include_task":false})
                && meta.as_ref().is_some_and(|m| {
                    m["operation"] == op
                        && m["thread"] == op
                        && m["kind"] == kind
                        && m["targets"] == launch["targets"]
                        && m["answer_storage"] == "operation"
                        && m["context_options"] == launch["context_options"]
                        && m["panel_assignment"]
                            .as_str()
                            .is_some_and(|b| assignment_op(op, b))
                })));
    if let Some(field) = launch.get("preserve_current") {
        let preserve = field
            .as_bool()
            .ok_or_else(|| fail("invalid stored preserve_current"))?;
        if preserve {
            if is_session_operation(op) {
                if !check_thread(repo, thread).unwrap_or(false) {
                    return Err(fail("invalid stored session thread"));
                }
            } else if kind != "ask" || (thread != op && followup.is_none()) {
                return Err(fail("invalid stored non-selecting thread"));
            }
            argv.push("--no-current".into());
        }
    }
    if new {
        argv.push("--new-thread".into());
    }
    if kind == "ask" {
        if followup.is_some() {
            argv.push(format!("--prompt={prompt}").into());
        } else {
            argv.extend(["--prompt".into(), prompt.into()]);
        }
        if rounds > 0 {
            argv.extend(["--debate".into(), rounds.to_string().into()]);
        }
        if !selected.is_empty() {
            argv.extend(["--providers".into(), selected.join(",").into()]);
        }
    } else {
        argv.extend([
            "--prompt-file".into(),
            dir.path.join("prompt.txt").into_os_string(),
        ]);
        for target in selected {
            argv.extend(["--to".into(), target.into()]);
        }
    }
    if delegated() {
        return Err(fail("delegation authority changed before launch"));
    }
    // Cooperative cancellation and per-seat deadlines remain the fixed OMS
    // verb's existing contract. The owner never signals a pid read from disk.
    // A pre-start request prevents the downstream command entirely.
    if storage::valid_receipt(&dir.path, "cancel-request") {
        dir.atomic(
            "cancel-observed.json",
            format!(
                "{}\n",
                json!({"schema":1,"task_id":op,"kind":"mcp-task-cancel-observed"})
            )
            .as_bytes(),
        )
        .map_err(fail)?;
        dir.atomic("pid", format!("{}\n", std::process::id()).as_bytes())
            .map_err(fail)?;
        dir.atomic("status", b"125\n").map_err(fail)?;
        return Ok(());
    }
    dir.atomic("pid", format!("{}\n", std::process::id()).as_bytes())
        .map_err(fail)?;
    let mut cmd = Command::new(&program);
    cmd.env_remove("OMS_PEER_LEAD_OBSERVATION");
    cmd.env_remove("OMS_PEER_LEAD_WRITE");
    if observe_lead {
        cmd.env("OMS_PEER_LEAD_OBSERVATION", op);
    }
    if protected && write_mode {
        cmd.env("OMS_PEER_LEAD_WRITE", "1");
    }
    if protected && launch["preserve_current"] == true {
        // This dialog continues the original OMS thread. A supervisor's ambient
        // native session selector could otherwise send its text to another chat.
        cmd.env_remove("OMS_RESUME_SESSION");
        // The previous turn's own verified provider session, never an ambient one.
        if let Some(id) = resume.and_then(|id| id.as_str()) {
            cmd.env("OMS_RESUME_SESSION", id);
        }
    }
    // The staged native CLI validates its manifest, revision and its own executable
    // before entering provider verbs. Preserve this proof in the detached owner.
    if let Some(revision) = program.parent().and_then(Path::file_name)
        && source.join("target/oms-native").join(revision).join("oms") == program
    {
        cmd.arg("--oms-dispatch")
            .arg(source)
            .arg(revision)
            .arg("--");
    }
    let mut child = cmd
        .args(argv)
        .current_dir(repo)
        .env("OMS_PEER_CANCEL_DIR", &dir.path)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .spawn()?;
    let exit = match child.wait() {
        Ok(s) => {
            use std::os::unix::process::ExitStatusExt;
            s.code()
                .map(i64::from)
                .unwrap_or_else(|| -i64::from(s.signal().unwrap_or(1)))
        }
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    dir.atomic("status", format!("{exit}\n").as_bytes())
        .map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oms_command_operations::peer_operations::status_with;
    use rustix::process::Pid;

    #[test]
    fn result_read_keeps_its_first_deadline_across_worker_turns() {
        let start = Instant::now();
        let mut wait = PeerWait::default();
        let end = start + Duration::from_secs(50);
        for second in 0..50 {
            let now = start + Duration::from_secs(second);
            assert!(wait.defer_at(now, 50));
            assert_eq!(wait.next, Some(now + Duration::from_millis(100)));
            assert_eq!(wait.deadline, Some(end));
        }
        assert!(wait.defer_at(end - Duration::from_millis(1), 50));
        assert_eq!(wait.next, Some(end));
        assert!(!wait.defer_at(end, 50));
        assert!(wait.next.is_none());
    }

    #[test]
    fn checkout_grant_operations_are_fixed_and_keep_arguments_as_data() {
        let request = json!({"request_id":"case-7","session":"session","prompt":"--allow-auto","follow_up":"first","providers":"claude","peer_if_needed":"auto"});
        assert_eq!(
            grant_args("auto", &request).unwrap(),
            [
                "consult",
                "--auto",
                "--request-id=case-7",
                "--session=session",
                "--async",
                "--prompt=--allow-auto",
                "--to=claude",
                "--follow-up=first",
                "--peer-if-needed=auto"
            ]
        );
        for (action, flag) in [("auto_result", "--result"), ("auto_cancel", "--cancel")] {
            assert_eq!(
                grant_args(action, &json!({"request_id":"r"})).unwrap(),
                ["consult", flag, "--request-id=r"]
            );
            assert!(grant_args(action, &request).is_err());
        }
        assert_eq!(
            grant_args("auto_status", &json!({})).unwrap(),
            ["consult", "--auto-status"]
        );
        assert!(
            grant_args(
                "auto",
                &json!({"request_id":"r","prompt":"hello","allow_api":true})
            )
            .is_err()
        );
    }

    #[test]
    fn grant_task_classifies_delivery_without_inventing_a_provider_result() {
        let grant = "grant_0123456789abcdef0123456789abcdef";
        let id = grant_id(grant, "first").unwrap();
        let mut receipt = json!({"grant_id":grant,"request_id":"first","task_eligible":true,
            "created_at":"2026-01-01T00:00:00Z"});
        for (state, status) in [
            ("queued", "working"),
            ("running", "working"),
            ("cancelling", "working"),
            ("cancelled", "cancelled"),
            ("unknown", "failed"),
            ("unsettled", "failed"),
            ("failed", "completed"),
            ("timed_out", "completed"),
        ] {
            receipt["status"] = json!(state);
            let task = consultation_task(&receipt, &id, true).unwrap();
            assert_eq!(task["status"], status);
            assert_eq!(task.get("error").is_some(), status == "failed");
            assert_eq!(task.get("result").is_some(), status == "completed");
            if status == "completed" {
                assert_eq!(task["result"]["isError"], true);
            }
        }
        receipt["status"] = json!("done");
        let submitted = consultation_task(&receipt, &id, false).unwrap();
        assert_eq!(submitted["resultType"], "task");
        assert_eq!(submitted["ttlMs"], Value::Null);
        assert!(submitted.get("result").is_none());
        assert!(consultation_task(&receipt, &id, true).is_none());
        receipt["text"] = json!("answer");
        let completed = consultation_task(&receipt, &id, true).unwrap();
        assert_eq!(completed["taskId"], submitted["taskId"]);
        assert_eq!(completed["result"], task_result("answer", false));
        receipt["task_eligible"] = json!(false);
        assert!(consultation_task(&receipt, &id, false).is_none());
    }

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn temp(name: &str) -> Temp {
        use std::os::unix::fs::DirBuilderExt;
        let path = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("oms-peer-{name}-{}", std::process::id()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        Temp(path)
    }

    #[test]
    fn lead_followup_runs_only_a_bound_read_only_ask_on_the_existing_thread() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::AtomicBool;
        let repo = temp("lead-followup");
        let path = &repo.0;
        let script = |name: &str, body: &[u8]| {
            let out = path.join(name);
            std::fs::write(&out, body).unwrap();
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o700)).unwrap();
            out
        };
        // Record child argv without executing a provider. The native peer contract
        // separately exercises --no-current against real opened and closed logs.
        let program = script(
            "oms",
            br#"#!/bin/sh
if [ "$1" = thread ]; then
    test "$6" = context && test "$7" = --require-open && cat .oms/threads/"$5".jsonl
else
    printf '%s' "${OMS_RESUME_SESSION-unset}" > resumed
    printf '%s' "${OMS_PEER_LEAD_WRITE-unset}" > write_env
    printf '%s\0' "$@" > received
fi
"#,
        );
        let owner = script(
            "owner",
            br#"#!/bin/sh
echo "$$" > "$2/.oms/artifacts/mcp/$3/pid"
"#,
        );
        let flag = AtomicBool::new(false);
        let server = Server::new(
            path,
            path,
            &flag,
            crate::Config {
                profile: crate::ToolProfile::ChatGptPanel,
                tasks_extension: false,
                peer_owner: owner,
                oms_program: Some(program.clone()),
            },
        )
        .unwrap();
        let op = |binding: &str| {
            format!(
                "ask-20261126T010000Z-{}",
                storage::hash(format!("assignment-operation/{binding}"))
            )
        };
        let root_binding = storage::hash("root");
        let child_binding = storage::hash("turn");
        let thread = op(&root_binding);
        let child = op(&child_binding);
        let root = Directory::open(path, &format!("{RUN_ROOT}/{thread}"), true, true).unwrap();
        let context = json!({"include_memory":false,"include_task":false});
        let targets = json!(["antigravity"]);
        let start = json!({"kind":"ask","targets":targets,"thread":thread,"new_thread":false,
            "debate_rounds":0,"context_options":context,"preserve_current":true});
        let meta = json!({"operation":thread,"kind":"ask","targets":targets,"thread":thread,
            "context_options":context,"answer_storage":"operation","panel_assignment":root_binding});
        root.atomic("meta.json", meta.to_string().as_bytes())
            .unwrap();
        root.atomic("launch.json", start.to_string().as_bytes())
            .unwrap();
        root.atomic("status", b"0\n").unwrap();
        let threads = Directory::open(path, ".oms/threads", true, true).unwrap();
        threads.atomic("CURRENT", b"foreground\n").unwrap();
        let prompt = "--no-current\n같은 대화의 질문  ";
        let turn = "32145678-1234-4123-a123-123456789abc";
        let route = json!({"model":"gemini-4-carbon","effort":"high"});
        let note_name = format!("lead-turn-{turn}.json");
        let note = json!({"id":turn,"binding":child_binding,"scope":root_binding,
                          "text":prompt,"digest":storage::hash(prompt),"route":route});
        root.atomic(
            "lead-turn-head.json",
            json!({"id":turn,"scope":root_binding})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        root.atomic(&note_name, note.to_string().as_bytes())
            .unwrap();
        let send = |provider| {
            server.start_lead_followup(
                path,
                provider,
                prompt,
                &child,
                &thread,
                &child_binding,
                Some(("gemini-4-carbon", Some("high"))),
                None,
                false,
            )
        };
        let no_effect = || {
            assert!(!path.join(RUN_ROOT).join(&child).exists());
            assert!(!path.join("received").exists());
            assert_eq!(
                std::fs::read(threads.path.join("CURRENT")).unwrap(),
                b"foreground\n"
            );
        };
        // Missing original log cannot be implicitly recreated.
        assert!(send("agy").is_err());
        no_effect();
        threads
            .atomic(&format!("{thread}.jsonl"), b"existing conversation\n")
            .unwrap();
        assert!(send("codex").is_err());
        assert!(send("agy,codex").is_err());
        assert!(
            server
                .start_lead_followup(
                    path,
                    "agy",
                    prompt,
                    &child,
                    &thread,
                    &root_binding,
                    None,
                    None,
                    false
                )
                .is_err()
        );
        no_effect();
        let started = send("agy").unwrap();
        let handle: Value = crate::value::from_str(started.as_str().unwrap()).unwrap();
        assert_eq!(handle["operation"], child);
        assert_eq!(handle["thread"], thread);
        let dir = Directory::run(path, &child, true).unwrap();
        assert_eq!(
            private_json(&dir, "meta.json").unwrap()["title"],
            "Lead conversation"
        );
        let original_prompt = storage::read_run(&dir.path, "prompt.txt", 8192).unwrap();
        dir.atomic("prompt.txt", b"modified\n").unwrap();
        let run = || owner_run(Some(&program), path, path, &child, &dir);
        assert!(run().is_err());
        assert!(!path.join("received").exists());
        dir.atomic("prompt.txt", &original_prompt).unwrap();
        let mut altered = start.clone();
        altered["preserve_current"] = json!(false);
        root.atomic("launch.json", altered.to_string().as_bytes())
            .unwrap();
        assert!(run().is_err());
        assert!(!path.join("received").exists());
        root.atomic("launch.json", start.to_string().as_bytes())
            .unwrap();
        let child_launch = private_json(&dir, "launch.json").unwrap();
        let mut swapped = child_launch.clone();
        swapped["lead_route"]["effort"] = json!("low");
        dir.atomic("launch.json", swapped.to_string().as_bytes())
            .unwrap();
        assert!(run().is_err());
        assert!(!path.join("received").exists());
        let original_meta = private_json(&dir, "meta.json").unwrap();
        let mut swapped_meta = original_meta.clone();
        swapped_meta["lead_route"] = swapped["lead_route"].clone();
        dir.atomic("meta.json", swapped_meta.to_string().as_bytes())
            .unwrap();
        assert!(run().is_err());
        assert!(!path.join("received").exists());
        dir.atomic("meta.json", original_meta.to_string().as_bytes())
            .unwrap();
        let mut downgraded = start.clone();
        downgraded["thread"] = json!(child);
        dir.atomic("launch.json", downgraded.to_string().as_bytes())
            .unwrap();
        assert!(run().is_err());
        assert!(!path.join("received").exists());
        dir.atomic("launch.json", child_launch.to_string().as_bytes())
            .unwrap();
        run().unwrap();
        let received = std::fs::read_to_string(path.join("received")).unwrap();
        let argv: Vec<_> = received.split_terminator('\0').collect();
        assert_eq!(argv[0], "peer-ask");
        assert!(argv.windows(2).any(|a| a == ["--model", "gemini-4-carbon"]));
        assert!(argv.windows(2).any(|a| a == ["--reasoning-effort", "high"]));
        for (provider, model, effort) in [
            ("other", "example", None),
            ("claude", "opus", Some("ultra")),
            ("agy", "gemini-4-carbon-low", Some("high")),
            ("agy", "gemini-pro-orchestrator", Some("low")),
            ("codex", "-m", None),
        ] {
            assert!(!valid_lead_route(provider, model, effort));
        }

        assert!(argv.windows(2).any(|a| a == ["--thread", thread.as_str()]));
        assert!(argv.windows(2).any(|a| a == ["--providers", "antigravity"]));
        for required in [
            "--no-current",
            "--no-memory",
            "--no-task",
            &format!("--prompt={prompt}"),
        ] {
            assert!(argv.contains(&required));
        }
        assert!(send("agy").is_err());
        // Old reservations have no route field and keep provider defaults.
        let old_binding = storage::hash("older turn");
        let old_op = op(&old_binding);
        let mut legacy = note.clone();
        legacy.as_object_mut().unwrap().remove("route");
        legacy["binding"] = json!(old_binding);
        root.atomic(&note_name, legacy.to_string().as_bytes())
            .unwrap();
        assert!(
            server
                .start_lead_followup(
                    path,
                    "agy",
                    prompt,
                    &old_op,
                    &thread,
                    &old_binding,
                    None,
                    None,
                    false
                )
                .is_ok()
        );
        let old_dir = Directory::run(path, &old_op, true).unwrap();
        assert!(
            private_json(&old_dir, "meta.json")
                .unwrap()
                .get("lead_route")
                .is_none()
        );
        owner_run(Some(&program), path, path, &old_op, &old_dir).unwrap();
        // An ambient selector never reaches a Lead turn without its own session.
        assert_eq!(std::fs::read(path.join("resumed")).unwrap(), b"unset");
        let default_argv = std::fs::read_to_string(path.join("received")).unwrap();
        assert!(
            !default_argv
                .split_terminator('\0')
                .any(|a| matches!(a, "--model" | "--reasoning-effort"))
        );
        assert_eq!(
            std::fs::read(threads.path.join("CURRENT")).unwrap(),
            b"foreground\n"
        );
        assert_eq!(
            std::fs::read(threads.path.join(format!("{thread}.jsonl"))).unwrap(),
            b"existing conversation\n"
        );
        // A follow-up continues only the previous turn's verified native session.
        let session = "12345678-1234-4234-8234-123456789abc";
        let next_binding = storage::hash("resumed turn");
        let next_op = op(&next_binding);
        legacy["binding"] = json!(next_binding);
        root.atomic(&note_name, legacy.to_string().as_bytes())
            .unwrap();
        let resume = |provider, id| {
            server.start_lead_followup(
                path,
                provider,
                prompt,
                &next_op,
                &thread,
                &next_binding,
                None,
                Some(id),
                false,
            )
        };
        assert!(resume("unknown", session).is_err());
        assert!(resume("agy", "12345678-1234-4234-8234-123456789ABC").is_err());
        assert!(resume("agy", "not-a-session").is_err());
        assert!(!path.join(RUN_ROOT).join(&next_op).exists());
        let mut codex_meta = meta.clone();
        codex_meta["targets"] = json!(["codex"]);
        let mut codex_launch = start.clone();
        codex_launch["targets"] = json!(["codex"]);
        root.atomic("meta.json", codex_meta.to_string().as_bytes())
            .unwrap();
        root.atomic("launch.json", codex_launch.to_string().as_bytes())
            .unwrap();
        let codex_binding = storage::hash("codex resumed turn");
        let codex_op = op(&codex_binding);
        legacy["binding"] = json!(codex_binding);
        root.atomic(&note_name, legacy.to_string().as_bytes())
            .unwrap();
        server
            .start_lead_followup(
                path,
                "codex",
                prompt,
                &codex_op,
                &thread,
                &codex_binding,
                None,
                Some(session),
                false,
            )
            .unwrap();
        let codex_dir = Directory::run(path, &codex_op, true).unwrap();
        assert_eq!(
            private_json(&codex_dir, "launch.json").unwrap()["lead_resume"],
            session
        );
        root.atomic("meta.json", meta.to_string().as_bytes())
            .unwrap();
        root.atomic("launch.json", start.to_string().as_bytes())
            .unwrap();
        legacy["binding"] = json!(next_binding);
        root.atomic(&note_name, legacy.to_string().as_bytes())
            .unwrap();
        resume("agy", session).unwrap();
        let next_dir = Directory::run(path, &next_op, true).unwrap();
        let next_launch = private_json(&next_dir, "launch.json").unwrap();
        assert_eq!(next_launch["lead_resume"], session);
        assert_eq!(
            private_json(&next_dir, "meta.json").unwrap()["lead_resume"],
            session
        );
        let mut forged = next_launch.clone();
        forged["lead_resume"] = json!("22345678-1234-4234-8234-123456789abc");
        next_dir
            .atomic("launch.json", forged.to_string().as_bytes())
            .unwrap();
        std::fs::remove_file(path.join("resumed")).unwrap();
        assert!(owner_run(Some(&program), path, path, &next_op, &next_dir).is_err());
        assert!(!path.join("resumed").exists());
        next_dir
            .atomic("launch.json", next_launch.to_string().as_bytes())
            .unwrap();
        owner_run(Some(&program), path, path, &next_op, &next_dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(path.join("resumed")).unwrap(),
            session
        );
        assert_eq!(
            std::fs::read_to_string(path.join("write_env")).unwrap(),
            "unset"
        );
        // Write-mode follow-up binds lead_write=true in note, meta and launch receipts, and exports OMS_PEER_LEAD_WRITE=1.
        let write_binding = storage::hash("write turn");
        let write_op = op(&write_binding);
        legacy["binding"] = json!(write_binding);
        legacy["write"] = json!(true);
        root.atomic(&note_name, legacy.to_string().as_bytes())
            .unwrap();
        server
            .start_lead_followup(
                path,
                "agy",
                prompt,
                &write_op,
                &thread,
                &write_binding,
                None,
                Some(session),
                true,
            )
            .unwrap();
        let write_dir = Directory::run(path, &write_op, true).unwrap();
        let write_launch = private_json(&write_dir, "launch.json").unwrap();
        assert_eq!(write_launch["lead_write"], true);
        assert_eq!(
            private_json(&write_dir, "meta.json").unwrap()["lead_write"],
            true
        );
        let mut forged_write = write_launch.clone();
        forged_write["lead_write"] = json!(false);
        write_dir
            .atomic("launch.json", forged_write.to_string().as_bytes())
            .unwrap();
        std::fs::remove_file(path.join("write_env")).unwrap();
        assert!(owner_run(Some(&program), path, path, &write_op, &write_dir).is_err());
        assert!(!path.join("write_env").exists());
        write_dir
            .atomic("launch.json", write_launch.to_string().as_bytes())
            .unwrap();
        owner_run(Some(&program), path, path, &write_op, &write_dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(path.join("write_env")).unwrap(),
            "1"
        );
    }

    #[test]
    fn peer_status_observes_atomic_publication_before_reporting_failure_or_stall() {
        use std::cell::Cell;
        use std::os::unix::fs::symlink;

        let repo = temp("terminal-status");
        let dir = Directory::open(
            &repo.0,
            &format!("{RUN_ROOT}/advise-20261123T215445Z-aabbccdd"),
            true,
            true,
        )
        .unwrap();
        let read = || storage::read_run(&dir.path, "status", 4096);
        let status_path = dir.path.join("status");

        let first = Cell::new(true);
        assert_eq!(
            status_with(
                &dir.path,
                || {
                    let result = read();
                    if first.replace(false) {
                        assert!(result.is_err());
                        assert!(!status_path.exists());
                        dir.atomic("status", b"0\n").unwrap();
                    }
                    result
                },
                |_| panic!("published terminal status should precede the owner check"),
            ),
            ("done", Some(0))
        );

        std::fs::remove_file(&status_path).unwrap();
        assert_eq!(status(&dir.path), ("running", None));
        dir.atomic("pid", b"123\n").unwrap();
        assert_eq!(status_with(&dir.path, read, |_| true), ("stalled", None));
        assert_eq!(
            status_with(&dir.path, read, |pid| {
                assert_eq!(Some(pid), Pid::from_raw(123));
                dir.atomic("status", b"7\n").unwrap();
                true
            }),
            ("done", Some(7))
        );

        dir.atomic("status", b"malformed\n").unwrap();
        assert_eq!(status(&dir.path), ("done", Some(1)));
        std::fs::remove_file(&status_path).unwrap();
        dir.atomic("other", b"0\n").unwrap();
        symlink(dir.path.join("other"), &status_path).unwrap();
        assert!(read().is_err());
        assert_eq!(status(&dir.path), ("done", Some(1)));
    }

    #[test]
    fn canonical_provider_aliases_and_cursor_bytes() {
        let aliases: Value =
            crate::value::from_str(include_str!("../tests/provider-aliases.json")).unwrap();
        for row in aliases.as_array().unwrap() {
            assert_eq!(
                json!(targets(row["input"].as_str().unwrap(), Path::new(".")).unwrap()),
                row["expected"]
            );
        }
        for bad in [
            "--help",
            "codex:effort=high",
            "codex:model=",
            "codex:model=x\ny",
            "claude:model=x\0y",
        ] {
            assert!(targets(bad, Path::new(".")).is_err());
        }
        let cursors: Value =
            crate::value::from_str(include_str!("../tests/result-cursors.json")).unwrap();
        for row in cursors.as_array().unwrap() {
            let result: Value = crate::value::from_slice(
                result_response(row["payload"].clone(), row["after"].as_str().unwrap())
                    .unwrap()
                    .as_bytes(),
            )
            .unwrap();
            assert_eq!(result, row["expected"]);
        }
    }

    #[test]
    fn task_get_and_peer_result_scan_completed_log_once() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::AtomicBool;

        let repo = temp("single-log-scan");
        let path = &repo.0;
        let bin = path.join("oms");
        std::fs::write(&bin, b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let flag = AtomicBool::new(false);
        let mut server = Server::new(
            path,
            path,
            &flag,
            crate::Config {
                profile: crate::ToolProfile::Core,
                tasks_extension: true,
                peer_owner: bin.clone(),
                oms_program: Some(bin),
            },
        )
        .unwrap();

        let op = "consult-20261126T020000Z-aabbccdd";
        let dir = Directory::open(path, &format!("{RUN_ROOT}/{op}"), true, true).unwrap();
        let answers =
            Directory::open(path, &format!("{RUN_ROOT}/{op}/answers"), true, true).unwrap();
        dir.atomic(
            "meta.json",
            b"{\"answer_storage\":\"operation\",\"cancellation_supported\":true}\n",
        )
        .unwrap();
        dir.atomic("prompt.txt", b"question\n").unwrap();
        dir.atomic("status", b"0\n").unwrap();
        dir.atomic(
            "cancel-request.json",
            format!(
                "{{\"schema\":1,\"kind\":\"mcp-task-cancel-request\",\"task_id\":\"{op}\",\"requested_at\":\"2020-01-01T00:00:05Z\"}}\n"
            )
            .as_bytes(),
        )
        .unwrap();
        answers
            .atomic("claude.md", b"## Output\nanswer\n## Exit\n0\n")
            .unwrap();
        dir.atomic(
            "run.log",
            format!("artifact: {}\n", answers.path.join("claude.md").display()).as_bytes(),
        )
        .unwrap();

        LOG_SCAN_COUNT.with(|n| n.set(0));
        let task = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tasks/get",
                "params": {
                    "taskId": op,
                    "_meta": {
                        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                        "io.modelcontextprotocol/clientCapabilities": {
                            "extensions": {"io.modelcontextprotocol/tasks": {}}
                        }
                    }
                }
            }))
            .unwrap();
        assert_eq!(task["result"]["cancellation"]["state"], "completed_first");
        assert_eq!(LOG_SCAN_COUNT.with(|n| n.get()), 1);

        LOG_SCAN_COUNT.with(|n| n.set(0));
        let direct = server
            .handle(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "oms_peer_result", "arguments": {"operation": op}}
            }))
            .unwrap();
        assert_eq!(direct["result"]["isError"], false);
        assert_eq!(LOG_SCAN_COUNT.with(|n| n.get()), 1);
    }
}
