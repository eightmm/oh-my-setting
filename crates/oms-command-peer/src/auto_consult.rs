//! A finite, user-provisioned grant for read-only peer calls in one checkout.
//! Reserve before launch. An interrupted or ambiguous call stays charged.
use crate::{
    Context, Error, Output, Result, cli::Args, fail, out, peer, providers::Target, safety, storage,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    io::IsTerminal,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const ACTIONS: &[&str] = &["auto", "auto-status", "allow-auto", "disable-auto"];
const QUESTION_BYTES: usize = 4 * 1024;
pub(crate) const ANSWER_BYTES: usize = 16 * 1024;
/// The owner's question plus its bounded, scrubbed candidate evidence.
const MANAGED_PROMPT_BYTES: usize = 16 * 1024;
/// Provenance and request-id namespace of the owner's managed calls; ordinary
/// requests may not use the prefix, so neither domain can replay the other.
const MANAGED_KIND: &str = "managed-write-consult";
const MANAGED_PREFIX: &str = "mwc_";

/// Supplied by a native owner after it verifies the originating worker result.
#[derive(Clone, Copy)]
pub(crate) struct WorkerConsultOrigin<'a> {
    pub provider: &'a str,
    pub plan_id: &'a str,
    pub task_sha256: &'a str,
    pub attempt_id: &'a str,
    pub root_attempt_id: &'a str,
    pub grant_id: &'a str,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Grant {
    id: String,
    enabled: bool,
    targets: Vec<String>,
    max_calls: usize,
    calls: Vec<Call>,
}

#[derive(Serialize, Deserialize)]
struct Call {
    request_id: String,
    fingerprint: String,
    root_attempt_id: Option<String>,
    target: String,
    task_id: String,
    plan_id: String,
    task_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lease_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lease_epoch: Option<u64>,
    /// `managed-write-consult` for an autopilot owner's call; absent for an
    /// ordinary consultation, whose answer can never settle a managed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<String>,
    /// The checked base commit a managed call's read seat was pinned to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    result: Option<Settlement>,
}

#[derive(Serialize, Deserialize)]
struct Settlement {
    attempt_id: String,
    settled_at: u64,
    code: i32,
    text: String,
}

pub(crate) struct ConsultOriginReceipt {
    pub answer: String,
    pub grant_id: String,
    pub provider: String,
    pub model: String,
    pub plan_id: String,
    pub task_sha256: String,
    pub attempt_id: String,
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |t| t.as_secs())
}

impl Settlement {
    // Replaying a recorded answer does not depend on its age.
    fn succeeded(&self) -> bool {
        self.code == 0 && !self.attempt_id.is_empty() && self.settled_at != 0
    }

    // Only a fresh answer can admit a new helper or worker-return call.
    fn usable_origin(&self) -> bool {
        self.succeeded()
            && unix_seconds()
                .checked_sub(self.settled_at)
                .is_some_and(|age| age <= 3600)
    }
}

const GRANT_BYTES: oms_safe_fs::ByteReadOptions = oms_safe_fs::ByteReadOptions {
    missing_ok: true,
    max_bytes: 2 * 1024 * 1024,
};

struct State {
    root: oms_safe_fs::Root,
    home: PathBuf,
    path: PathBuf,
}

impl State {
    fn for_repo(repo: &Path) -> Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| Error::new(2, "user state root unavailable"))?;
        Self::in_home(&home, repo)
    }

    fn in_home(home: &Path, repo: &Path) -> Result<Self> {
        let home = home.canonicalize()?;
        let meta = home.metadata()?;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o022 != 0 {
            return fail("automatic consultation requires a user-owned private state root");
        }
        let git = std::fs::symlink_metadata(repo.join(".git"))?;
        if !git.is_dir() && !git.is_file() {
            return fail("automatic consultation requires a Git checkout");
        }
        let mut identity = repo.as_os_str().as_bytes().to_vec();
        identity.extend_from_slice(&git.dev().to_be_bytes());
        identity.extend_from_slice(&git.ino().to_be_bytes());
        let path = Path::new(".local/state/oh-my-setting/auto-consult")
            .join(format!("{}.json", storage::hash(&identity)));
        if home.join(&path).starts_with(repo) {
            return fail("project cannot contain its consultation authority");
        }
        let root = oms_safe_fs::Root::open_private_workspace(&home, |_| false)
            .map_err(|_| Error::new(2, "private consultation state root unavailable"))?;
        Ok(Self { home, path, root })
    }

    /// Identity of the grant file this checkout resolves, bound into an owner
    /// reservation so a second store with the same grant id is not authority.
    fn store(&self) -> String {
        storage::hash(self.home.join(&self.path).as_os_str().as_bytes())
    }

    fn read(&self) -> Result<Grant> {
        let raw = self
            .root
            .read_no_follow_retrying(&self.path, GRANT_BYTES)
            .map_err(|_| Error::new(2, "unsafe or unavailable consultation grant"))?;
        Self::decode(&raw)
    }

    fn decode(raw: &[u8]) -> Result<Grant> {
        if raw.is_empty() {
            return Ok(Grant::default());
        }
        serde_json::from_slice(raw)
            .map_err(|_| Error::new(2, "invalid automatic consultation grant"))
    }

    fn update<T>(&self, stop: &AtomicBool, f: impl FnOnce(&mut Grant) -> Result<T>) -> Result<T> {
        let guard = self.lock("state-lock", stop)?;
        let mut result = None;
        self.root
            .atomic_mutate_checked(
                &self.path,
                oms_safe_fs::MutationOptions {
                    read: GRANT_BYTES,
                    create_parent: true,
                    max_output: GRANT_BYTES.max_bytes,
                    ..Default::default()
                },
                |old| {
                    let mut grant = Self::decode(old)?;
                    result = Some(f(&mut grant)?);
                    serde_json::to_vec(&grant).map_err(|_| Error::new(2, "could not encode grant"))
                },
                || {
                    crate::check(stop)?;
                    guard
                        .check()
                        .map_err(|_| Error::new(2, "consultation lock changed"))
                },
            )
            .map_err(|e| match e {
                oms_safe_fs::MutationError::Transform(e) => e,
                _ => Error::new(
                    2,
                    "could not durably publish consultation state; inspect before retrying",
                ),
            })?;
        result.ok_or_else(|| Error::new(2, "consultation state unavailable"))
    }

    /// Bridge (see `BridgeLocks`): the legacy `<grant>.<kind>` lock under the
    /// user state root, then the store lock with the same key in the grant's
    /// store directory. Both waits share one 2s deadline.
    fn lock(&self, kind: &str, stop: &AtomicBool) -> Result<crate::delegate::BridgeLocks> {
        crate::check(stop)?;
        let locate = || Error::new(2, "cannot locate consultation lock");
        let relative = self.path.with_extension(kind);
        let (Some(dir), Some(key)) = (relative.parent(), relative.file_name()) else {
            return Err(locate());
        };
        let store = self.home.join(dir);
        let key = key.to_str().ok_or_else(locate)?;
        let current =
            oms_lock::Lock::for_store(&store, key, oms_lock::Mode::Flock).map_err(|_| locate())?;
        // `home` is canonical: a linked component would divert the store lock.
        if current.path() != store.join(".oms-locks").join(key) {
            return Err(locate());
        }
        // The authority and its lock must have the same identity across all sessions,
        // independent of TMPDIR, PATH, and project-controlled lock settings.
        let mut settings =
            oms_lock::Settings::from_env().map_err(|_| Error::new(2, "invalid lock settings"))?;
        settings.mode = oms_lock::Mode::Flock;
        settings.timeout = Duration::from_secs(2);
        let until = std::time::Instant::now() + settings.timeout;
        let legacy = oms_lock::Lock::in_root(self.home.clone(), &relative, settings)
            .map_err(|_| locate())?;
        let acquire = |lock: &oms_lock::Lock| {
            lock.acquire_with_cancel(|| {
                stop.load(Ordering::Acquire) || std::time::Instant::now() >= until
            })
            .map_err(|e| {
                let e = match e {
                    oms_lock::Error::Cancelled if !stop.load(Ordering::Acquire) => {
                        oms_lock::Error::Busy
                    }
                    e => e,
                };
                Error::new(
                    e.exit_code(),
                    "consultation busy or lock unavailable; retry with the same request id",
                )
            })
        };
        let legacy = acquire(&legacy)?;
        Ok(crate::delegate::BridgeLocks::new(
            legacy,
            acquire(&current)?,
        ))
    }

    fn dispatch_lock(&self, stop: &AtomicBool) -> Result<crate::delegate::BridgeLocks> {
        self.lock("dispatch-lock", stop)
    }
}

impl Grant {
    // An accepted helper question reserves its return to the originating worker.
    // Both entries share the root attempt. A failed or expired helper releases
    // the extra slot; the actual attempted call stays charged.
    fn held_returns(&self) -> BTreeSet<&str> {
        self.calls
            .iter()
            .filter(|root| root.root_attempt_id.is_none())
            .filter_map(|root| root.result.as_ref().filter(|r| r.usable_origin()))
            .filter_map(|root| {
                let mut children = self
                    .calls
                    .iter()
                    .filter(|c| c.root_attempt_id.as_deref() == Some(root.attempt_id.as_str()));
                let helper = children.next()?;
                (children.next().is_none()
                    && helper.result.as_ref().is_none_or(Settlement::usable_origin))
                .then_some(root.attempt_id.as_str())
            })
            .collect()
    }

    fn admit(&self, origin: Option<WorkerConsultOrigin<'_>>) -> Result<()> {
        let held = self.held_returns();
        let available = self.max_calls.saturating_sub(self.calls.len() + held.len());
        match origin {
            Some(o) if o.root_attempt_id != o.attempt_id => {
                if !held.contains(o.root_attempt_id) {
                    return fail("the worker return reservation is unavailable");
                }
            }
            Some(o) => {
                if self
                    .calls
                    .iter()
                    .any(|call| call.root_attempt_id.as_deref() == Some(o.root_attempt_id))
                {
                    return fail("the worker already requested a peer");
                }
                if available < 2 {
                    return fail(
                        "automatic consultation budget requires two available calls for the peer and worker return",
                    );
                }
            }
            None if available == 0 => return fail("automatic consultation budget exhausted"),
            None => {}
        }
        Ok(())
    }
}

fn status(grant: &Grant, store: &str) -> Output {
    let held = grant.held_returns().len();
    let pending = grant.calls.iter().filter(|c| c.result.is_none()).count();
    // `store` names the grant file this checkout resolves; `requests` lets an
    // owner prove a request id was never charged before it declines a replay.
    let requests: Vec<&str> = grant.calls.iter().map(|c| c.request_id.as_str()).collect();
    out(format!(
        "{}\n",
        serde_json::json!({
            "grant":grant.id, "store":store, "enabled":grant.enabled, "targets":grant.targets, "maxCalls":grant.max_calls,
            "charged":grant.calls.len(), "pending":pending, "heldReturns":held, "requests":requests,
            "available":grant.max_calls.saturating_sub(grant.calls.len() + held)
        })
    ))
}

fn grant_targets(args: &Args) -> Result<Vec<String>> {
    let mut providers = BTreeSet::new();
    let mut targets = Vec::new();
    for raw in args.all("to") {
        let t = Target::parse(&raw)?;
        if raw.split(':').next() != Some(t.provider.as_str())
            || !matches!(t.provider.as_str(), "codex" | "claude" | "antigravity")
            || t.optional
            || t.model.is_empty()
            || t.model == "provider-default"
            || !providers.insert(t.provider.clone())
            || (t.provider == "antigravity" && !t.account.is_empty())
        {
            return fail("grant one exact native model per provider");
        }
        // No account overflow or implicit switching on a bounded dispatch.
        targets.push(if t.account.is_empty() && t.provider != "antigravity" {
            format!("{raw}:account=default")
        } else {
            raw
        });
    }
    if targets.is_empty() {
        return fail("at least one --to PROVIDER:model=MODEL is required");
    }
    Ok(targets)
}

pub(crate) fn plan_binding(repo: &Path, task_id: &str) -> Result<(String, String)> {
    let (plan, revision, _) = plan_binding_with_epoch(repo, task_id)?;
    Ok((plan, revision))
}

pub(crate) fn plan_binding_with_epoch(
    repo: &Path,
    task_id: &str,
) -> Result<(String, String, Option<u64>)> {
    plan_snapshot(repo, task_id).map(|(plan, revision, epoch, _)| (plan, revision, epoch))
}

/// One read of the Plan: its id, the task's revision and dispatch epoch, and
/// the task record those were derived from.
fn plan_snapshot(
    repo: &Path,
    task_id: &str,
) -> Result<(String, String, Option<u64>, serde_json::Value)> {
    if task_id.is_empty() {
        return Ok((String::new(), String::new(), None, serde_json::Value::Null));
    }
    if !storage::identifier(task_id) {
        return fail("invalid consultation task id");
    }
    let raw = storage::read(repo, Path::new(".oms/plan/tasks.json"), false)?;
    if raw.len() > 4 * 1024 * 1024 {
        return fail("Plan snapshot too large for consultation");
    }
    let plan: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| Error::new(2, "invalid Plan snapshot"))?;
    let plan_id = plan["plan_id"]
        .as_str()
        .filter(|s| {
            s.strip_prefix("plan_")
                .is_some_and(|id| oms_command_plan::json::hex(id, 32))
        })
        .ok_or_else(|| Error::new(2, "consultation requires a current Plan identity"))?;
    let task = &plan["tasks"][task_id];
    if !matches!(
        task["state"].as_str(),
        Some("claimed" | "ready" | "running" | "review" | "blocked" | "landing")
    ) {
        return fail("consultation requires an active Plan task");
    }
    if task["id"] != task_id {
        return fail("consultation task is absent from current Plan");
    }
    let bytes = serde_json::to_vec(task).map_err(|_| Error::new(2, "cannot encode Plan task"))?;
    let hash = oms_command_plan::stored_task_revision(&bytes)
        .map_err(|e| Error::new(e.code, e.message))?;
    let epoch =
        crate::dispatch_context::DispatchContext::consultation_binding().and_then(|(_, lease)| {
            (task["lease_id"].as_str() == Some(lease.as_str()))
                .then(|| task["lease_epoch"].as_u64())
                .flatten()
        });
    Ok((plan_id.to_owned(), hash, epoch, task.clone()))
}

pub(crate) fn requested(argv: &[OsString]) -> bool {
    argv.iter()
        .filter_map(|v| v.to_str())
        .any(|v| v.strip_prefix("--").is_some_and(|v| ACTIONS.contains(&v)))
}

pub(crate) fn run(
    argv: &[OsString],
    context: &Context<'_>,
    origin: Option<WorkerConsultOrigin<'_>>,
    required_peer: Option<&str>,
) -> Result<Output> {
    crate::check(context.interrupted)?;
    safety::parent()?;
    let args = Args::parse(
        argv,
        &[
            "repo",
            "to",
            "request-id",
            "task-id",
            "prompt",
            "max-calls",
            "expect-grant",
            "exclude-provider",
        ],
        &[ACTIONS, &["share-project"]].concat(),
    )?;
    args.exact_operands(0)?;
    if args.has("help") {
        return Ok(out(include_str!("help/consult.txt")));
    }
    if ACTIONS.iter().filter(|a| args.has(a)).count() != 1
        || (origin.is_some() || required_peer.is_some()) && !args.has("auto")
    {
        return fail("select exactly one consultation action");
    }
    for key in [
        "repo",
        "to",
        "request-id",
        "task-id",
        "prompt",
        "max-calls",
        "share-project",
        "expect-grant",
        "exclude-provider",
    ] {
        let allowed = key == "repo"
            || args.has("auto")
                && matches!(
                    key,
                    "to" | "request-id"
                        | "task-id"
                        | "prompt"
                        | "expect-grant"
                        | "exclude-provider"
                )
            || args.has("allow-auto") && matches!(key, "to" | "max-calls" | "share-project");
        if args.has(key) && !allowed
            || args.all(key).len() > 1 && !(key == "to" && args.has("allow-auto"))
        {
            return fail(format!("invalid or repeated option --{key}"));
        }
    }
    let repo = storage::checkout(context, &args.path("repo", context.cwd))?;
    let state = State::for_repo(&repo)?;
    let store = state.store();
    if args.has("auto-status") {
        return Ok(status(&state.read()?, &store));
    }
    if args.has("disable-auto") {
        return state.update(context.interrupted, |grant| {
            grant.enabled = false;
            Ok(status(grant, &store))
        });
    }
    if args.has("allow-auto") {
        if !args.has("share-project")
            || !std::io::stdin().is_terminal()
            || peer::detect_caller()?.is_some()
        {
            return fail(
                "enable from your own terminal with --share-project to authorize reading this checkout",
            );
        }
        let targets = grant_targets(&args)?;
        args.required("max-calls")?;
        let max_calls = args.limit("max-calls", 1, 1, 16)?;
        let _idle = state.dispatch_lock(context.interrupted)?;
        return state.update(context.interrupted, |grant| {
            if !grant.enabled {
                *grant = Grant {
                    id: crate::id("grant_")?,
                    enabled: true,
                    targets,
                    max_calls,
                    calls: Vec::new(),
                };
            } else if targets != grant.targets || max_calls != grant.max_calls {
                return fail("disable the active grant before replacing it");
            }
            Ok(status(grant, &store))
        });
    }
    if args.has("expect-grant") || args.has("exclude-provider") {
        return managed(&args, &state, &repo, context, origin, required_peer);
    }
    automatic(&args, &state, &repo, context, origin, required_peer, None)
}

/// Bound on the owner's capability nonce, which reaches the service only on
/// its stdin pipe (never its environment or argv) and is read once.
const NONCE_BYTES: usize = 256;

/// Read the owner's single-use capability nonce from stdin, once, before the
/// service touches any record. A terminal, a closed or empty stdin, or one that
/// does not reach end of input within ten seconds presents no nonce.
fn owner_nonce() -> String {
    use std::os::fd::AsFd as _;
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return String::new();
    }
    read_nonce(stdin.as_fd(), Duration::from_secs(10))
}

/// Every wait, including one resumed after a signal, polls with what remains
/// of `bound`; a read happens only after poll reports the descriptor ready.
fn read_nonce(fd: std::os::fd::BorrowedFd<'_>, bound: Duration) -> String {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::Errno;
    let deadline = std::time::Instant::now() + bound;
    let (mut raw, mut buf) = (Vec::new(), [0u8; 128]);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return String::new();
        }
        let wait = Timespec {
            tv_sec: left.as_secs() as _,
            tv_nsec: left.subsec_nanos() as _,
        };
        match poll(&mut [PollFd::new(&fd, PollFlags::IN)], Some(&wait)) {
            Ok(0) => return String::new(),
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(_) => return String::new(),
        }
        match rustix::io::read(fd, &mut buf) {
            Ok(0) => break,
            Ok(n) if raw.len() + n <= NONCE_BYTES => raw.extend_from_slice(&buf[..n]),
            Err(Errno::INTR | Errno::AGAIN) => {}
            _ => return String::new(),
        }
    }
    String::from_utf8(raw)
        .map(|nonce| nonce.trim_end_matches('\n').to_owned())
        .unwrap_or_default()
}

// Test-only interleaving points; inert outside unit tests.
#[cfg(test)]
type Seam = (&'static str, Box<dyn FnOnce()>);
#[cfg(test)]
thread_local! {
    static SEAMS: std::cell::RefCell<Vec<Seam>> = std::cell::RefCell::default();
}

fn seam(_point: &'static str) {
    #[cfg(test)]
    if let Some(hook) = SEAMS.with(|seams| {
        let mut seams = seams.borrow_mut();
        let at = seams.iter().position(|(point, _)| *point == _point)?;
        Some(seams.remove(at).1)
    }) {
        hook();
    }
}

/// The autopilot owner's one peer call for a settled managed writer. The owner
/// pins the grant it recorded before dispatch and names the original writer,
/// which can never be the peer; the peer tuple comes only from that
/// reservation, so `--to` is refused. Every outcome is typed on stdout:
/// `declined` only when the last read of the pinned grant held no call for
/// this request id and none was reserved after it, so none was spent; `held`
/// when, under the dispatch lock or rechecked under the Plan writer and grant
/// locks just before the charge, the task's revision, lease or epoch no longer
/// matches what the capability authorized; `unknown` for a reserved call
/// without a usable settlement, an unreadable or replaced grant, a changed
/// payload under the same id, or any failure after reservation.
fn managed(
    args: &Args,
    state: &State,
    repo: &Path,
    context: &Context<'_>,
    origin: Option<WorkerConsultOrigin<'_>>,
    required_peer: Option<&str>,
) -> Result<Output> {
    if origin.is_some()
        || required_peer.is_some()
        || !args.has("auto")
        || !args.has("expect-grant")
        || !args.has("exclude-provider")
        || !args.has("task-id")
        || args.has("to")
        || !args.required("request-id")?.starts_with(MANAGED_PREFIX)
    {
        return fail("managed consultation is an autopilot owner service");
    }
    let nonce = owner_nonce();
    let authorized = owner_reservation(args, repo, &state.store(), &nonce)?;
    let pin = Managed {
        authorized,
        grant: args.required("expect-grant")?.to_owned(),
        writer: args.required("exclude-provider")?.to_owned(),
        unspent: std::cell::Cell::new(false),
        reserved: std::cell::Cell::new(false),
        drifted: std::cell::Cell::new(false),
        operation: std::cell::RefCell::new(None),
    };
    // Read the grant before any validation, so a deterministic refusal of
    // this payload is a decline only when this request was never charged.
    let id = args.required("request-id")?;
    let result = pin
        .observe(id, state.read())
        .and_then(|_| automatic(args, state, repo, context, None, None, Some(&pin)));
    let typed = |status: &str, text: &str| {
        out(format!(
            "{}\n",
            serde_json::json!({"schema":1,"kind":"managed-consult-outcome","status":status,
                "grant":pin.grant,"operation_id":*pin.operation.borrow(),"text":text})
        ))
    };
    match result {
        Ok((0, answer, _)) => Ok(typed("answered", &String::from_utf8_lossy(&answer))),
        Ok(_) => Ok(typed("failed", "")),
        Err(error) if pin.unspent.get() && !pin.reserved.get() && pin.drifted.get() => {
            Ok(typed("held", &error.message))
        }
        Err(error) if pin.unspent.get() && !pin.reserved.get() => {
            Ok(typed("declined", &error.message))
        }
        Err(error) => Ok(typed("unknown", &error.message)),
    }
}

/// Authority comes from the owner's records in this checkout, never from the
/// caller's environment: the live driving receipt for this checkout, its held
/// controller lock, the owner's eligible decision and its unsettled reservation
/// naming exactly this request, grant store, grant, writer, current Plan,
/// lease, epoch, task and prompt, plus the owner's single-use capability for
/// this invocation. The capability's nonce reaches only the owner's own
/// consult child, on its stdin; its record, named by the nonce's digest,
/// binds the current task revision and is consumed before the grant is read,
/// so a process replaying the arguments cannot start the call. Returns what
/// the capability authorized, rechecked before any charge under the dispatch
/// lock and again under the Plan writer lock.
fn owner_reservation(args: &Args, repo: &Path, store: &str, nonce: &str) -> Result<Authorized> {
    let refused = || Error::new(2, "managed consultation has no matching owner reservation");
    let receipt: serde_json::Value = serde_json::from_slice(
        &storage::read(repo, Path::new(".oms/plan/autopilot-run.json"), false)
            .map_err(|_| refused())?,
    )
    .map_err(|_| refused())?;
    let owner = receipt["owner_id"].as_str().unwrap_or_default();
    let same_repo = receipt["repo"]
        .as_str()
        .and_then(|path| Path::new(path).canonicalize().ok())
        .is_some_and(|path| path == repo);
    if receipt["stage"] != "driving" || !owner.starts_with("owner_") || !same_repo {
        return Err(refused());
    }
    let settings = oms_lock::Settings::from_env().map_err(|_| refused())?;
    let controller =
        oms_lock::Lock::for_file(&repo.join(".oms/plan/autopilot-controller"), settings)
            .map_err(|_| refused())?;
    if controller.probe() != oms_lock::Status::Held {
        return Err(refused());
    }
    let rows = jsonl(repo, ".oms/plan/progress.jsonl").map_err(|_| refused())?;
    let id = args.required("request-id")?;
    let mine = |row: &&serde_json::Value| row["owner_id"] == owner && row["request_id"] == id;
    let reserved = rows
        .iter()
        .filter(|row| row["kind"] == "autopilot-candidate-consult-reserved")
        .filter(mine)
        .collect::<Vec<_>>();
    let [reserved] = reserved.as_slice() else {
        return Err(refused());
    };
    let decision = rows.iter().rfind(|row| {
        row["kind"] == "autopilot-candidate-consult-request"
            && row["owner_id"] == owner
            && row["repair_operation_id"] == reserved["repair_operation_id"]
    });
    let settled = rows
        .iter()
        .filter(|row| row["kind"] == "autopilot-candidate-consult-settled")
        .any(|row| mine(&row));
    let task_id = args.required("task-id")?;
    let (plan_id, revision) = plan_binding(repo, task_id).map_err(|_| refused())?;
    let plan: serde_json::Value = serde_json::from_slice(
        &storage::read(repo, Path::new(".oms/plan/tasks.json"), false).map_err(|_| refused())?,
    )
    .map_err(|_| refused())?;
    let task = &plan["tasks"][task_id];
    let lease = reserved["lease_id"].as_str().unwrap_or_default();
    let base = reserved["base_sha"].as_str().unwrap_or_default();
    let same_lease = base.len() == 40
        && base.bytes().all(|b| b.is_ascii_hexdigit())
        && !lease.is_empty()
        && (task["lease_id"] == lease || task["review_lease_id"] == lease)
        && reserved["lease_epoch"].is_u64()
        && task["lease_epoch"] == reserved["lease_epoch"];
    if settled
        || decision.is_none_or(|row| row["decision"] != "eligible")
        || !same_lease
        || reserved["grant_store"] != store
        || reserved["plan_id"] != plan_id.as_str()
        || reserved["grant_id"] != args.required("expect-grant")?
        || reserved["writer_provider"] != args.required("exclude-provider")?
        || reserved["task_id"] != task_id
        || reserved["prompt_sha256"] != storage::hash(args.required("prompt")?.as_bytes())
    {
        return Err(refused());
    }
    consume_capability(repo, owner, id, &revision, reserved, nonce).map_err(|_| refused())?;
    Ok(Authorized {
        base: base.to_owned(),
        revision,
        lease: lease.to_owned(),
        epoch: reserved["lease_epoch"].as_u64().ok_or_else(refused)?,
    })
}

/// The binding one consumed capability authorized.
struct Authorized {
    /// The candidate's checked base commit the read seat is pinned to.
    base: String,
    revision: String,
    lease: String,
    epoch: u64,
}

impl Authorized {
    /// The Plan task read under the dispatch lock still carries the revision,
    /// lease and epoch this capability authorized.
    fn current(&self, revision: &str, task: &serde_json::Value) -> bool {
        revision == self.revision
            && (task["lease_id"] == self.lease.as_str()
                || task["review_lease_id"] == self.lease.as_str())
            && task["lease_epoch"].as_u64() == Some(self.epoch)
    }
}

fn jsonl(repo: &Path, path: &str) -> Result<Vec<serde_json::Value>> {
    let raw = storage::read_jsonl(repo, Path::new(path), false)?;
    raw.split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(serde_json::from_slice::<serde_json::Value>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| Error::new(2, "invalid owner records"))
}

/// Check and consume the owner's capability for this invocation. Records are
/// content-addressed: the owner creates each one exclusively under
/// `cap-<sha256(nonce)>` and never rewrites it, so a presented nonce names
/// exactly one record and can touch no other. That record is opened once,
/// without following links, inside the owner-private directory; owner, mode
/// and type come from the opened descriptor and the record is read from it.
/// Unlinking that same name is the single spend: a second presenter finds no
/// record. This happens before the binding is compared and before any grant
/// access, so one capability opens at most one service entry.
fn consume_capability(
    repo: &Path,
    owner: &str,
    id: &str,
    revision: &str,
    reserved: &serde_json::Value,
    presented: &str,
) -> Result<()> {
    use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat};
    use std::io::Read as _;
    const RECORD_BYTES: u64 = 4096;
    let refused = || Error::new(2, "managed consultation capability refused");
    if !storage::identifier(id) || presented.len() < 32 {
        return Err(refused());
    }
    let euid = rustix::process::geteuid().as_raw();
    let private = |stat: &Stat, kind: FileType| {
        FileType::from_raw_mode(stat.st_mode) == kind
            && stat.st_uid == euid
            && stat.st_mode & 0o077 == 0
    };
    let mut dir = rustix::fs::open(
        repo,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| refused())?;
    for part in [".oms", "plan", "consult-capability"] {
        dir = rustix::fs::openat(
            &dir,
            part,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|_| refused())?;
    }
    if !private(
        &rustix::fs::fstat(&dir).map_err(|_| refused())?,
        FileType::Directory,
    ) {
        return Err(refused());
    }
    let digest = storage::hash(presented.as_bytes());
    let name = format!("cap-{digest}");
    let file = rustix::fs::openat(
        &dir,
        name.as_str(),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| refused())?;
    let held = rustix::fs::fstat(&file).map_err(|_| refused())?;
    if !private(&held, FileType::RegularFile) || held.st_size as u64 > RECORD_BYTES {
        return Err(refused());
    }
    let mut raw = Vec::new();
    std::fs::File::from(file)
        .take(RECORD_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|_| refused())?;
    if raw.len() as u64 > RECORD_BYTES {
        return Err(refused());
    }
    let record: serde_json::Value = serde_json::from_slice(&raw).map_err(|_| refused())?;
    if record["token_sha256"] != digest.as_str() {
        return Err(refused());
    }
    // The nonce holder spends the capability even when its binding is stale.
    rustix::fs::unlinkat(&dir, name.as_str(), AtFlags::empty()).map_err(|_| refused())?;
    if record["owner_id"] != owner
        || record["request_id"] != id
        || record["task_revision"] != revision
        || ["lease_id", "lease_epoch", "grant_store"]
            .iter()
            .any(|key| record[key] != reserved[key])
    {
        return Err(refused());
    }
    Ok(())
}

struct Managed {
    authorized: Authorized,
    grant: String,
    writer: String,
    /// Set when the grant was read and held no call for this request id under
    /// the pinned grant; any unreadable grant leaves the outcome unknown.
    unspent: std::cell::Cell<bool>,
    /// Set once the grant holds, or may hold, a reservation for this id.
    reserved: std::cell::Cell<bool>,
    /// Set when the task moved off the authorized binding before any charge.
    drifted: std::cell::Cell<bool>,
    /// The physical launcher's operation id for this request's call.
    operation: std::cell::RefCell<Option<String>>,
}

impl Managed {
    fn observe(&self, id: &str, grant: Result<Grant>) -> Result<Grant> {
        self.unspent.set(false);
        let grant = grant?;
        let charged = grant.calls.iter().find(|c| c.request_id == id);
        if let Some(call) = charged {
            *self.operation.borrow_mut() = call.operation_id.clone();
        }
        // A replaced or revoked grant may hold this owner's spent call, so the
        // outcome is unknown, never a decline.
        if self.grant != grant.id || charged.is_some() {
            self.reserved.set(true);
        } else {
            self.unspent.set(true);
        }
        Ok(grant)
    }
}

pub(crate) fn completed_origin(
    repo: &Path,
    request_id: &str,
    task_id: &str,
    _context: &Context<'_>,
) -> Result<ConsultOriginReceipt> {
    let grant = State::for_repo(repo)?.read()?;
    let receipt = grant
        .calls
        .iter()
        .find(|c| c.request_id == request_id && c.task_id == task_id);
    let Some((call, result)) = receipt
        .and_then(|c| c.result.as_ref().map(|r| (c, r)))
        .filter(|(_, r)| grant.enabled && r.succeeded())
    else {
        return fail("no completed consultation in the active grant");
    };
    let (plan_id, task_sha) = plan_binding(repo, task_id)?;
    if task_id.is_empty() || call.plan_id != plan_id || call.task_sha256 != task_sha {
        return fail("completed consultation no longer matches the current Plan revision");
    }
    let target = Target::parse(&call.target)?;
    Ok(ConsultOriginReceipt {
        answer: result.text.clone(),
        grant_id: grant.id,
        provider: target.provider,
        model: target.model,
        plan_id: call.plan_id.clone(),
        task_sha256: call.task_sha256.clone(),
        attempt_id: result.attempt_id.clone(),
    })
}

fn render(result: &Settlement) -> Output {
    if result.code == 0 {
        out(result.text.as_bytes())
    } else {
        (result.code, Vec::new(), result.text.as_bytes().to_vec())
    }
}

fn automatic(
    args: &Args,
    state: &State,
    repo: &Path,
    context: &Context<'_>,
    origin: Option<WorkerConsultOrigin<'_>>,
    required_peer: Option<&str>,
    managed: Option<&Managed>,
) -> Result<Output> {
    let id = args.required("request-id")?;
    let question = args.required("prompt")?;
    let limit = if origin.is_some() {
        64 * 1024
    } else if managed.is_some() {
        MANAGED_PROMPT_BYTES
    } else {
        QUESTION_BYTES
    };
    if !storage::identifier(id) || question.trim().is_empty() || question.len() > limit {
        return fail(format!(
            "supply a stable request id and a question of up to {limit} bytes"
        ));
    }
    if managed.is_none() && id.starts_with(MANAGED_PREFIX) {
        return fail("request ids prefixed mwc_ belong to the autopilot owner's managed calls");
    }
    if std::env::var_os("OMS_RESUME_SESSION").is_some_and(|v| !v.is_empty()) {
        return fail("automatic consultation requires a fresh peer session");
    }
    safety::outbound_prompt(question.as_bytes())?;
    let caller = match (origin, managed) {
        (Some(o), _) => o.provider.to_owned(),
        (None, Some(m)) => m.writer.clone(),
        (None, None) => peer::detect_caller()?.unwrap_or_default(),
    };
    let observed = match managed {
        Some(m) => m.observe(id, state.read())?,
        None => state.read()?,
    };
    if !observed.enabled {
        return fail("automatic consultation is disabled for this checkout");
    }
    let task_id = if args.has("task-id") {
        args.required("task-id")?
    } else {
        ""
    };
    let requested_target = if args.has("to") {
        Some(args.required("to")?)
    } else {
        None
    };
    // A second request waits for the active dispatch. Revocation/status use a separate lock.
    let _dispatch = state.dispatch_lock(context.interrupted)?;
    // A managed call types a moved task as held only after the grant read
    // below shows this request uncharged, so its error waits for that read.
    let snapshot = match (plan_snapshot(repo, task_id), managed) {
        (Err(error), None) => return Err(error),
        (snapshot, _) => snapshot,
    };
    let grant = match managed {
        Some(m) => m.observe(id, state.read())?,
        None => state.read()?,
    };
    let (plan_id, task_sha, lease_epoch, _) = match (snapshot, managed) {
        (Ok(s), Some(m)) if !m.authorized.current(&s.1, &s.3) => None,
        (snapshot, _) => snapshot.ok(),
    }
    .ok_or_else(|| {
        if let Some(m) = managed {
            m.drifted.set(true);
        }
        Error::new(
            2,
            "the task's revision, lease or epoch changed before the call",
        )
    })?;
    if let Some(o) = origin
        && (task_id.is_empty() || o.plan_id != plan_id || o.task_sha256 != task_sha)
    {
        return fail("originating consultation no longer matches this Plan revision");
    }
    if !grant.enabled
        || origin.is_some_and(|o| o.grant_id != grant.id)
        || managed.is_some_and(|m| m.grant != grant.id)
    {
        return fail("automatic consultation is disabled or its grant has changed");
    }
    if required_peer.is_some_and(|peer| {
        !grant
            .targets
            .iter()
            .any(|t| t.split(':').next() == Some(peer))
    }) {
        return fail("optional helper is outside the project grant");
    }
    let target = grant
        .targets
        .iter()
        .find(|raw| {
            let provider = raw.split(':').next().unwrap_or("");
            provider != caller && requested_target.is_none_or(|requested| requested == provider)
        })
        .cloned()
        .ok_or_else(|| Error::new(2, "no eligible independent peer in the project grant"))?;
    // A managed call's fingerprint is its own domain, bound to the pinned base.
    let provenance = managed.map(|m| (MANAGED_KIND, m.authorized.base.as_str()));
    let fingerprint = storage::hash(
        &match provenance {
            Some((kind, base)) => serde_json::to_vec(&(
                kind, base, question, &target, &caller, task_id, &plan_id, &task_sha,
            )),
            None => serde_json::to_vec(&(
                question,
                &target,
                &caller,
                task_id,
                &plan_id,
                &task_sha,
                origin.map(|o| (o.attempt_id, o.root_attempt_id)),
            )),
        }
        .map_err(|_| Error::new(2, "cannot identify consultation"))?,
    );
    if let Some(call) = grant.calls.iter().find(|c| c.request_id == id) {
        // A recorded answer replays only into its own provenance and base.
        if call.fingerprint != fingerprint
            || (call.kind.as_deref(), call.base.as_deref()) != provenance.unzip()
        {
            return fail("request id already names a different consultation");
        }
        return call
            .result
            .as_ref()
            .map(render)
            .ok_or_else(|| Error::new(2, "consultation already reserved; the outcome is unknown"));
    }
    if grant.calls.iter().any(|c| c.fingerprint == fingerprint) {
        return fail("this consultation already has a request id");
    }
    // A recorded request replays above; a new helper or return call needs fresh origins.
    if let Some(o) = origin {
        let same_task = |call: &Call| {
            call.task_id == task_id && call.plan_id == plan_id && call.task_sha256 == task_sha
        };
        let fresh_attempt = |id: &str| {
            grant.calls.iter().filter(|c| same_task(c)).find(|call| {
                call.result
                    .as_ref()
                    .is_some_and(|r| r.usable_origin() && r.attempt_id == id)
            })
        };
        let parent = fresh_attempt(o.attempt_id);
        let root = fresh_attempt(o.root_attempt_id);
        let same_workflow = parent.is_some_and(|p| {
            p.target.split(':').next() == Some(o.provider)
                && p.root_attempt_id.as_deref().unwrap_or(o.attempt_id) == o.root_attempt_id
        }) && root.is_some_and(|r| r.root_attempt_id.is_none());
        if !same_workflow {
            return fail("no current originating worker and peer attempt in the active grant");
        }
    }
    let binding = crate::dispatch_context::DispatchContext::consultation_binding();
    // A managed call's physical operation id is minted here, recorded with the
    // reservation and passed to the launcher, so usage joins the owner rows.
    let physical = managed.map(|_| crate::id("op_")).transpose()?;
    seam("before-charge");
    // Lock order, everywhere this path takes more than one: the grant's
    // dispatch lock, then the Plan writer lock, then the grant state lock.
    // The Plan writer lock (the one every Plan mutation, `release` included,
    // takes) spans the managed call's last binding comparison and its charge,
    // and is dropped before the provider runs.
    let plan_writer = managed
        .map(|_| plan_writer_lock(repo, context.interrupted))
        .transpose()?;
    state.update(context.interrupted, |current| {
        if !current.enabled || current.id != grant.id {
            return fail("consultation grant revoked");
        }
        if current.calls.iter().any(|c| c.request_id == id) {
            // A concurrent reservation won; its outcome is not this call's.
            if let Some(m) = managed {
                m.reserved.set(true);
            }
            return fail("consultation already reserved; the outcome is unknown");
        }
        // Under the Plan writer and grant locks, immediately before the
        // charge, the task must still carry the binding being recorded and
        // the one authorized; no Plan writer can move it until the charge is
        // written.
        if let Some(m) = managed
            && !plan_snapshot(repo, task_id).is_ok_and(|(plan, revision, _, task)| {
                plan == plan_id && revision == task_sha && m.authorized.current(&revision, &task)
            })
        {
            m.drifted.set(true);
            return fail("the task's revision, lease or epoch changed before the call");
        }
        seam("charge-locked");
        current.admit(origin)?;
        if current.calls.iter().any(|c| c.result.is_none()) {
            return fail("an earlier consultation requires reconciliation");
        }
        current.calls.push(Call {
            request_id: id.into(),
            root_attempt_id: origin.map(|o| o.root_attempt_id.to_owned()),
            fingerprint,
            target: target.clone(),
            task_id: task_id.into(),
            plan_id: plan_id.clone(),
            task_sha256: task_sha.clone(),
            operation_id: physical
                .clone()
                .or_else(|| binding.as_ref().map(|(operation, _)| operation.clone())),
            lease_id: binding.as_ref().map(|(_, lease)| lease.clone()),
            lease_epoch,
            kind: provenance.map(|(kind, _)| kind.to_owned()),
            base: provenance.map(|(_, base)| base.to_owned()),
            result: None,
        });
        // From here a failed publication may still be durable.
        if let Some(m) = managed {
            m.reserved.set(true);
            *m.operation.borrow_mut() = physical.clone();
        }
        Ok(())
    })?;
    drop(plan_writer);
    let mut dispatch = Args::default();
    dispatch.set_value("_consult-request-id", id);
    if let Some(operation) = &physical {
        dispatch.set_value("_consult-operation-id", operation);
    }
    if let Some(m) = managed {
        dispatch.set_value("_consult-base", &m.authorized.base);
    }
    if !caller.is_empty() {
        dispatch.set_value("_consult-requester", &caller);
    }
    if !task_id.is_empty() {
        dispatch.set_value("task-id", task_id);
        dispatch.set_value("_consult-plan", &plan_id);
        dispatch.set_value("_consult-task-sha", &task_sha);
    }
    if let Some(o) = origin {
        dispatch.set_value("_consult-parent", o.attempt_id);
    }
    dispatch.set_flag("output-json"); // Require native terminal evidence for a usable answer.
    dispatch.set_value("print-timeout", "90s");
    let result = match invoke(&dispatch, repo, &target, question, context) {
        Ok(settled) => settled,
        Err(error) => Settlement {
            attempt_id: String::new(),
            settled_at: unix_seconds(),
            code: error.code,
            text: format!("{}\n", safety::truncate(&error.message, 1024)),
        },
    };
    let output = render(&result);
    let settle = AtomicBool::new(false);
    seam("before-settle");
    state.update(&settle, |current| {
        if current.id != grant.id {
            return fail("consultation grant changed before settlement");
        }
        let call = current
            .calls
            .iter_mut()
            .find(|c| c.request_id == id && c.result.is_none())
            .ok_or_else(|| Error::new(2, "consultation reservation lost"))?;
        call.result = Some(result);
        Ok(())
    })?;
    Ok(output)
}

/// The Plan writer locks on the Plan file this service compares, the legacy
/// and the Plan store lock exactly as every Plan writer takes them, so it
/// excludes Plan writers under any `OMS_LOCK_DIR`. The wait stays well inside
/// the owner's wall for the whole service.
fn plan_writer_lock(
    repo: &Path,
    stop: &AtomicBool,
) -> Result<oms_command_plan::storage::PlanLocks> {
    crate::check(stop)?;
    let busy = || Error::new(2, "Plan writer busy; retry with the same request id");
    let mut settings = oms_lock::Settings::from_env().map_err(|_| busy())?;
    settings.timeout = settings.timeout.min(Duration::from_secs(60));
    let mut locks = oms_command_plan::storage::PlanLocks::default();
    locks
        .pair_waiting(repo, &repo.join(".oms/plan/tasks.json"), &settings, || {
            stop.load(Ordering::Acquire)
        })
        .map_err(|_| busy())?;
    Ok(locks)
}

fn invoke(
    args: &Args,
    repo: &Path,
    target: &str,
    question: &str,
    context: &Context<'_>,
) -> Result<Settlement> {
    let target = Target::parse(target)?;
    let dir = peer::directory(args, repo, "consult")?;
    let prompt = peer::prompt("agent-call", args, repo, question, None, context)?;
    let run = peer::run_id()?;
    let seat = peer::call(
        "agent-call",
        args,
        repo,
        &dir,
        &run,
        &target,
        &prompt,
        0,
        &mut Vec::new(),
        context,
    )?;
    if !seat.complete
        || seat.code != 0
        || seat.quality != "ok"
        || seat.answer_withheld
        || seat.redacted_lines != 0
        || seat.shown_answer.len() > ANSWER_BYTES
    {
        return Err(Error::new(
            if seat.code == 0 { 1 } else { seat.code },
            "peer returned no usable answer",
        ));
    }
    Ok(Settlement {
        attempt_id: seat
            .attempt_id
            .ok_or_else(|| Error::new(2, "consultation has no recorded attempt"))?,
        settled_at: unix_seconds(),
        code: 0,
        text: seat.shown_answer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_call_round_trips_without_binding_fields() {
        let raw = br#"{"request_id":"r","fingerprint":"f","root_attempt_id":null,"target":"claude","task_id":"t","plan_id":"p","task_sha256":"s","result":null}"#;
        let call: Call = serde_json::from_slice(raw).unwrap();
        assert!(call.operation_id.is_none() && call.lease_id.is_none());
        assert_eq!(serde_json::to_vec(&call).unwrap(), raw);
    }

    #[test]
    fn a_pending_peer_holds_its_workers_return_slot() {
        fn call(attempt: &str, root: Option<&str>) -> Call {
            Call {
                request_id: attempt.into(),
                fingerprint: attempt.into(),
                target: "claude:model=fixture".into(),
                root_attempt_id: root.map(str::to_owned),
                task_id: "t".into(),
                plan_id: "p".into(),
                task_sha256: "s".into(),
                operation_id: None,
                lease_id: None,
                lease_epoch: None,
                kind: None,
                base: None,
                result: Some(Settlement {
                    attempt_id: attempt.into(),
                    settled_at: unix_seconds(),
                    code: 0,
                    text: "ok".into(),
                }),
            }
        }
        let root = WorkerConsultOrigin {
            provider: "claude",
            plan_id: "p",
            task_sha256: "s",
            attempt_id: "worker",
            root_attempt_id: "worker",
            grant_id: "g",
        };
        let returning = WorkerConsultOrigin {
            attempt_id: "peer",
            ..root
        };
        let mut grant = Grant {
            max_calls: 2,
            calls: vec![call("worker", None)],
            ..Grant::default()
        };
        assert!(grant.admit(Some(root)).is_err());
        assert!(grant.admit(None).is_ok()); // a different one-call request still fits
        grant.max_calls = 3;
        assert!(grant.admit(Some(root)).is_ok());
        grant.calls.push(call("peer", Some("worker")));
        let settlement = grant.calls[1].result.take();
        assert!(grant.admit(None).is_err());
        grant.calls[1].result = settlement;
        assert!(grant.admit(None).is_err());
        assert!(grant.admit(Some(root)).is_err()); // duplicate helper
        assert!(grant.admit(Some(returning)).is_ok());
        grant.calls[1].result.as_mut().unwrap().code = 1;
        assert!(grant.admit(None).is_ok()); // failed helper releases the return slot
        assert!(grant.admit(Some(returning)).is_err());
        grant.calls[1].result.as_mut().unwrap().code = 0;
        grant.calls[0].result.as_mut().unwrap().settled_at -= 3601;
        assert!(grant.admit(None).is_ok()); // a lost continuation cannot hold the last slot forever
        grant.calls[0].result.as_mut().unwrap().settled_at = unix_seconds();
        grant.calls.push(call("return", Some("worker")));
        assert!(grant.admit(Some(returning)).is_err());
        assert!(grant.admit(None).is_err());
        assert!(grant.held_returns().is_empty());
    }

    fn scratch() -> PathBuf {
        use std::os::unix::fs::DirBuilderExt as _;
        let root = std::env::temp_dir().join(crate::id("oms-consult-").unwrap());
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        root.canonicalize().unwrap()
    }

    fn private_record(path: &Path, value: &serde_json::Value) {
        use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
        let _ = std::fs::remove_file(path);
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .unwrap()
            .write_all(&serde_json::to_vec(value).unwrap())
            .unwrap();
    }

    fn at_seam(point: &'static str, hook: impl FnOnce() + 'static) {
        SEAMS.with(|seams| seams.borrow_mut().push((point, Box::new(hook))));
    }

    /// Records are content-addressed: a nonce reaches only the record named by
    /// its digest, so an old nonce never touches a newer mint for the same
    /// request, a record whose content names another digest is refused and
    /// kept, and each record is spent once.
    #[test]
    fn an_old_nonce_touches_only_its_own_record() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = scratch();
        let dir = root.join(".oms/plan/consult-capability");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let reserved =
            serde_json::json!({"lease_id":"lease","lease_epoch":3,"grant_store":"store"});
        let record = |presented: &str| {
            serde_json::json!({"owner_id":"owner_x","request_id":"mwc_x",
                "token_sha256":storage::hash(presented.as_bytes()),"task_revision":"rev",
                "lease_id":"lease","lease_epoch":3,"grant_store":"store"})
        };
        let path =
            |presented: &str| dir.join(format!("cap-{}", storage::hash(presented.as_bytes())));
        let mint = |presented: &str| private_record(&path(presented), &record(presented));
        let consume = |presented: &str| {
            consume_capability(&root, "owner_x", "mwc_x", "rev", &reserved, presented)
        };
        let (old, new, foreign) = ("o".repeat(32), "n".repeat(32), "f".repeat(32));
        mint(&old);
        mint(&new);
        let newer = std::fs::read(path(&new)).unwrap();
        assert!(consume(&old).is_ok());
        assert!(!path(&old).exists());
        assert!(consume(&old).is_err());
        assert_eq!(std::fs::read(path(&new)).unwrap(), newer);
        private_record(&path(&foreign), &record(&new));
        assert!(consume(&foreign).is_err());
        assert!(path(&foreign).exists());
        assert!(consume(&new).is_ok());
        assert!(consume(&new).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A finite pipe whose writer stays open and sends nothing presents no
    /// nonce once the bound passes, rather than blocking on a read.
    #[test]
    fn an_idle_stdin_writer_times_out_within_the_bound() {
        use std::os::fd::AsFd as _;
        let (reader, _writer) = std::io::pipe().unwrap();
        let bound = Duration::from_millis(200);
        let started = std::time::Instant::now();
        assert_eq!(read_nonce(reader.as_fd(), bound), "");
        let took = started.elapsed();
        let slack = Duration::from_secs(
            std::env::var("OMS_TEST_CALL_TIMEOUT")
                .ok()
                .and_then(|n| n.parse().ok())
                .unwrap_or(30),
        );
        // A read that ignored the deadline would block while the writer lives.
        assert!(took >= bound && took < bound + slack, "{took:?}");
        let (reader, mut writer) = std::io::pipe().unwrap();
        std::io::Write::write_all(&mut writer, b"nonce\n").unwrap();
        drop(writer);
        assert_eq!(read_nonce(reader.as_fd(), bound), "nonce");
    }

    struct NoLaunch;
    impl crate::process::Executor for NoLaunch {
        fn execute(
            &self,
            _: crate::process::Invocation,
            _: &AtomicBool,
        ) -> Result<crate::process::Completed> {
            fail("unit tests launch no provider")
        }
    }

    /// A lease release racing the managed charge lands either before the
    /// Plan writer lock (the call holds and no slot is spent) or after the
    /// charge (which records the authorized revision); never in between.
    #[test]
    fn a_release_racing_the_charge_lands_before_or_after_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = scratch();
        let (home, repo) = (root.join("home"), root.join("repo"));
        for dir in [&home, &repo.join(".git"), &repo.join(".oms/plan")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let plan = repo.join(".oms/plan/tasks.json");
        let tasks = |lease: &str| {
            serde_json::to_vec(
                &serde_json::json!({"plan_id":format!("plan_{}", "a".repeat(32)),
                "tasks":{"task":{"id":"task","state":"review","lease_id":lease,"lease_epoch":3}}}),
            )
            .unwrap()
        };
        std::fs::write(&plan, tasks("lease")).unwrap();
        let state = State::in_home(&home, &repo).unwrap();
        let stop = AtomicBool::new(false);
        state
            .update(&stop, |grant| {
                *grant = Grant {
                    id: "grant_x".into(),
                    enabled: true,
                    targets: vec!["claude:model=fixture".into()],
                    max_calls: 2,
                    calls: Vec::new(),
                };
                Ok(())
            })
            .unwrap();
        let (_, revision, _, _) = plan_snapshot(&repo, "task").unwrap();
        let pin = || Managed {
            authorized: Authorized {
                base: "a".repeat(40),
                revision: revision.clone(),
                lease: "lease".into(),
                epoch: 3,
            },
            grant: "grant_x".into(),
            writer: "codex".into(),
            unspent: std::cell::Cell::new(false),
            reserved: std::cell::Cell::new(false),
            drifted: std::cell::Cell::new(false),
            operation: std::cell::RefCell::new(None),
        };
        let mut args = Args::default();
        for (key, value) in [
            ("request-id", "mwc_x"),
            ("task-id", "task"),
            ("prompt", "Which lock?"),
        ] {
            args.set_value(key, value);
        }
        let context = Context {
            cwd: &repo,
            source: &repo,
            interrupted: &stop,
            executor: &NoLaunch,
            heartbeat: None,
        };
        let writer = || oms_lock::Lock::for_file(&plan, oms_lock::Settings::from_env().unwrap());
        let release = |plan: PathBuf| {
            let released = tasks("other");
            move || {
                let lock = oms_lock::Lock::for_file(&plan, oms_lock::Settings::from_env().unwrap());
                let _guard = lock.unwrap().acquire(None).unwrap();
                std::fs::write(plan, released).unwrap();
            }
        };
        // Before: the release takes the Plan writer lock first.
        let before = pin();
        let early = release(plan.clone());
        at_seam("before-charge", early);
        assert!(automatic(&args, &state, &repo, &context, None, None, Some(&before)).is_err());
        assert!(before.drifted.get() && before.unspent.get() && !before.reserved.get());
        assert!(state.read().unwrap().calls.is_empty());
        // After: between the locked snapshot and the grant write, the release
        // cannot take the Plan writer lock; it proceeds once the charge exists.
        // The release runs under another OMS_LOCK_DIR, so only the Plan store
        // lock excludes it.
        std::fs::write(&plan, tasks("lease")).unwrap();
        let after = pin();
        let racer = std::rc::Rc::new(std::cell::RefCell::new(None));
        let mut elsewhere = oms_lock::Settings::from_env().unwrap();
        elsewhere.lock_dir = Some(root.join("other-locks"));
        let late = {
            let (repo, plan, elsewhere) = (repo.clone(), plan.clone(), elsewhere.clone());
            let released = tasks("other");
            move || {
                let mut held = oms_command_plan::storage::PlanLocks::default();
                held.pair_waiting(&repo, &plan, &elsewhere, || false)
                    .unwrap();
                std::fs::write(plan, released).unwrap();
            }
        };
        let handle = racer.clone();
        let excluded = writer().unwrap();
        let unrelated = oms_lock::Lock::for_file(&plan, elsewhere).unwrap();
        let store = oms_command_plan::storage::plan_store_lock(&repo, &plan)
            .unwrap()
            .unwrap();
        let store_lock = |kind: &str| {
            let lock = state.path.with_extension(kind);
            oms_lock::Lock::for_store(
                &state.home.join(lock.parent().unwrap()),
                lock.file_name().unwrap().to_str().unwrap(),
                oms_lock::Mode::Flock,
            )
            .unwrap()
        };
        let (grant, settling) = (store_lock("state-lock"), store_lock("state-lock"));
        let dispatch = store_lock("dispatch-lock");
        at_seam("charge-locked", move || {
            assert!(matches!(excluded.try_acquire(), Err(oms_lock::Error::Busy)));
            assert!(unrelated.try_acquire().is_ok(), "lock dirs must differ");
            assert!(matches!(store.try_acquire(), Err(oms_lock::Error::Busy)));
            assert!(matches!(grant.try_acquire(), Err(oms_lock::Error::Busy)));
            *handle.borrow_mut() = Some(std::thread::spawn(late));
        });
        // Settlement: the dispatch store lock is still held, and a holder of
        // only the grant's store lock keeps settlement out. Neither consult
        // lock half derives from OMS_LOCK_DIR (the legacy one is anchored in
        // HOME), so a store-only holder, as after the legacy drain, is the
        // contender that proves the store half.
        let holder = std::rc::Rc::new(std::cell::RefCell::new(None));
        let held = holder.clone();
        at_seam("before-settle", move || {
            assert!(matches!(dispatch.try_acquire(), Err(oms_lock::Error::Busy)));
            *held.borrow_mut() = Some(settling.try_acquire().unwrap());
        });
        let settled = automatic(&args, &state, &repo, &context, None, None, Some(&after));
        assert!(
            holder.borrow_mut().take().is_some(),
            "settlement not reached"
        );
        assert!(
            settled.is_err_and(|e| e.message.starts_with("consultation busy")),
            "settlement entered past a store-lock holder"
        );
        racer.borrow_mut().take().unwrap().join().unwrap();
        assert!(after.reserved.get() && !after.drifted.get());
        let calls = state.read().unwrap().calls;
        let [call] = calls.as_slice() else {
            panic!("one charged call expected");
        };
        assert!(call.result.is_none(), "settlement wrote under a held lock");
        assert_eq!(
            (call.request_id.as_str(), call.task_sha256.as_str()),
            ("mwc_x", revision.as_str())
        );
        assert_eq!(std::fs::read(&plan).unwrap(), tasks("other"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
