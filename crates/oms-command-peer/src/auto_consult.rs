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
    time::Duration,
};

mod a2a;
pub(crate) mod background;
use background::{Delivery, Limits};
pub use background::{advisory_peer, collaboration, consultation_revision};
use oms_command_operations::peer_operations::is_background_request_id;

/// Keep the grant receipt structured until a transport chooses its encoding.
#[derive(Debug)]
enum Reply {
    Direct(Output),
    Receipt(serde_json::Value),
}
impl Reply {
    fn cli(self) -> Output {
        match self {
            Self::Direct(output) => output,
            Self::Receipt(value) => out(format!("{value}\n")),
        }
    }
}

const ACTIONS: &[&str] = &[
    "a2a",
    "auto",
    "auto-status",
    "allow-auto",
    "disable-auto",
    "result",
    "cancel",
    "resume-request",
    "set-defaults",
];
const QUESTION_BYTES: usize = 4 * 1024;
pub(crate) const ANSWER_BYTES: usize = 16 * 1024;
/// The owner's question plus its bounded, scrubbed candidate evidence.
const MANAGED_PROMPT_BYTES: usize = 16 * 1024;
/// Provenance and request-id namespace of the owner's managed calls; ordinary
/// requests may not use the prefix, so neither domain can replay the other.
const MANAGED_KIND: &str = "managed-write-consult";
const MANAGED_PREFIX: &str = "mwc_";
const REFUSED_LAUNCH: &str = "consultation refused before provider launch";
const STALE_LAUNCH: &str = "Plan changed before provider launch";
const FAILED_EXIT: &str = "provider exited unsuccessfully";
const UNUSABLE_ANSWER: &str = "provider completed without a shareable answer";

/// Supplied by a native owner after it verifies the originating worker result.
#[derive(Clone, Copy)]
pub(crate) struct WorkerConsultOrigin<'a> {
    pub provider: &'a str,
    pub plan_id: &'a str,
    pub task_sha256: &'a str,
    pub attempt_id: &'a str,
    pub root_attempt_id: &'a str,
    pub return_to: Option<&'a str>,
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
    #[serde(default)]
    limits: Limits,
}

#[derive(Serialize, Deserialize)]
struct Call {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery: Option<Delivery>,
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
    /// New managed charges require publication evidence even after settlement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    charge_sha256: Option<String>,
    /// A checked native answer published before the Plan-locked settlement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    published: Option<Published>,
    /// The published charge-and-answer digest, retained after managed settlement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    result_sha256: Option<String>,
    result: Option<Settlement>,
}

#[derive(Serialize, Deserialize)]
struct Published {
    sha256: String,
    answer: Settlement,
}

fn digest(value: &impl Serialize) -> Result<String> {
    serde_json::to_vec(value)
        .map(|bytes| storage::hash(&bytes))
        .map_err(|_| Error::new(2, "cannot identify consultation evidence"))
}

impl Call {
    fn checked_commit(&self) -> Option<&str> {
        self.delivery
            .as_ref()?
            .commit
            .as_deref()
            .filter(|sha| oms_command_plan::json::hex(sha, 40))
    }

    fn origin_result(&self) -> Option<&Settlement> {
        self.delivery
            .as_ref()
            .and_then(|d| d.initial.as_ref())
            .or(self.result.as_ref())
    }

    /// Bind the private result to the immutable fields of its charged call.
    fn charge_digest(&self, store: &str, grant: &str) -> Result<String> {
        digest(&(
            store,
            grant,
            &self.request_id,
            &self.fingerprint,
            &self.target,
            &self.root_attempt_id,
            &self.task_id,
            &self.plan_id,
            &self.task_sha256,
            &self.operation_id,
            &self.lease_id,
            self.lease_epoch,
            &self.kind,
            &self.base,
        ))
    }

    fn matches_lease(&self, lease: &str, epoch: u64, task: &serde_json::Value) -> bool {
        let legacy =
            self.result.is_some() && self.charge_sha256.is_none() && self.result_sha256.is_none();
        match (self.lease_id.as_deref(), self.lease_epoch) {
            (Some(id), Some(n)) => id == lease && n == epoch,
            // Older settled calls can lack the dispatch binding. A review-only
            // lease ID could also be stored without an epoch. In both cases
            // the caller has already checked the full task revision.
            (None, None) => legacy,
            (Some(id), None) => {
                legacy
                    && id == lease
                    && task["lease_id"] != lease
                    && task["review_lease_id"] == lease
            }
            (None, Some(_)) => false,
        }
    }

    fn settle_or_replay(&mut self, store: &str, grant: &str) -> Result<Output> {
        self.settle(store, grant).map(render)
    }

    fn settle(&mut self, store: &str, grant: &str) -> Result<&Settlement> {
        let charge = self.charge_digest(store, grant)?;
        if self
            .charge_sha256
            .as_ref()
            .is_some_and(|saved| *saved != charge)
        {
            return fail("consultation charge does not match its recorded identity");
        }
        let (answer, proof) = match (&self.published, &self.result, &self.result_sha256) {
            (Some(published), None, None) => (&published.answer, Some(&published.sha256)),
            (None, Some(result), proof) if self.charge_sha256.is_some() == proof.is_some() => {
                (result, proof.as_ref())
            }
            (None, None, None) => return fail("consultation held pending a proven result"),
            _ => return fail("consultation contains conflicting results"),
        };
        if let Some(proof) = proof
            && *proof != digest(&(&charge, answer))?
        {
            return fail("published consultation result does not match its charge");
        }
        if (answer.refused_operation.is_some() || answer.text == REFUSED_LAUNCH && answer.code != 0)
            && (self.charge_sha256.is_none()
                || self.result_sha256.is_none()
                || self.kind.as_deref() != Some(MANAGED_KIND))
        {
            return fail("prelaunch refusal lacks its managed charge and result proof");
        }
        // Older grants recorded terminal errors with different diagnostics.
        if proof.is_some() || answer.code == 0 {
            answer.validate_managed(self.operation_id.as_deref())?;
        }
        if let Some(published) = self.published.take() {
            self.charge_sha256 = Some(charge);
            self.result = Some(published.answer);
            self.result_sha256 = Some(published.sha256);
        }
        self.result
            .as_ref()
            .ok_or_else(|| Error::new(2, "missing consultation settlement"))
    }
}

#[derive(Serialize, Deserialize)]
struct Settlement {
    /// Before enrollment there is no attempt ID. The reservation still names
    /// the exact operation whose synchronous setup returned the refusal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused_operation: Option<String>,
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

impl Settlement {
    // Replaying a recorded answer does not depend on its age.
    fn succeeded(&self) -> bool {
        self.code == 0 && !self.attempt_id.is_empty() && self.settled_at != 0
    }

    fn validate_answer(&self) -> Result<()> {
        if !self.succeeded() || self.text.len() > ANSWER_BYTES || self.text.trim().is_empty() {
            return fail("consultation has no usable answer");
        }
        safety::outbound(self.text.as_bytes())
    }

    fn validate_managed(&self, operation: Option<&str>) -> Result<()> {
        if let Some(refused) = &self.refused_operation {
            if operation != Some(refused.as_str())
                || !refused
                    .strip_prefix("op_")
                    .is_some_and(|id| oms_command_plan::json::hex(id, 32))
                || (!self.attempt_id.is_empty()
                    && !self
                        .attempt_id
                        .strip_prefix("att_")
                        .is_some_and(|id| oms_command_plan::json::hex(id, 32)))
                || self.code != 2
                || self.settled_at == 0
                || self.text != REFUSED_LAUNCH
            {
                return fail("invalid managed prelaunch refusal");
            }
            return Ok(());
        }
        if self.code == 0 {
            return self.validate_answer();
        }
        if self.settled_at == 0
            || self.attempt_id.is_empty()
            || !matches!(
                self.text.as_str(),
                STALE_LAUNCH | FAILED_EXIT | UNUSABLE_ANSWER
            )
        {
            return fail("invalid managed consultation failure evidence");
        }
        Ok(())
    }

    // Only a fresh answer can admit a new helper or worker-return call.
    fn usable_origin(&self) -> bool {
        self.succeeded()
            && crate::seconds()
                .checked_sub(self.settled_at)
                .is_some_and(|age| age <= 3600)
    }
}

const MAX_CALLS: usize = 64;
const GRANT_DIR: &str = ".local/state/oh-my-setting/auto-consult";
const GRANT_BYTES: oms_safe_fs::ByteReadOptions = oms_safe_fs::ByteReadOptions {
    missing_ok: true,
    // Allow a retained initial answer plus a final one, including JSON escaping.
    max_bytes: MAX_CALLS * 256 * 1024,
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
        let path = Path::new(GRANT_DIR).join(format!("{}.json", storage::hash(&identity)));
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

    // Operator replacement is the only path that can retire charged receipts.
    // History is private evidence, never consulted for admission or replay.
    fn retain_charges(&self, grant: &Grant) -> Result<()> {
        if grant.calls.is_empty() {
            return Ok(());
        }
        let bytes =
            serde_json::to_vec(grant).map_err(|_| Error::new(2, "cannot encode history"))?;
        let path = Path::new(GRANT_DIR)
            .join("history")
            .join(format!("{}.json", storage::hash(&bytes)));
        if self
            .root
            .read_no_follow_retrying(&path, GRANT_BYTES)
            .is_ok_and(|old| old == bytes)
        {
            return Ok(());
        }
        self.root
            .create_private(&path, &bytes, GRANT_BYTES.max_bytes)
            .map_err(|_| Error::new(2, "cannot preserve prior consultation charges"))
    }

    fn decode(raw: &[u8]) -> Result<Grant> {
        if raw.is_empty() {
            return Ok(Grant::default());
        }
        let grant: Grant = serde_json::from_slice(raw)
            .map_err(|_| Error::new(2, "invalid automatic consultation grant"))?;
        if grant.max_calls > MAX_CALLS || grant.calls.len() > MAX_CALLS {
            return fail("consultation grant exceeds the supported charge limit");
        }
        Ok(grant)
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
    fn managed_call(&mut self, request: &str, operation: &str) -> Result<&mut Call> {
        let mut matching = self
            .calls
            .iter_mut()
            .filter(|c| c.request_id == request || c.operation_id.as_deref() == Some(operation));
        if operation
            .strip_prefix("op_")
            .is_some_and(|id| oms_command_plan::json::hex(id, 32))
            && let Some(call) = matching.next()
            && matching.next().is_none()
            && call.request_id == request
            && call.operation_id.as_deref() == Some(operation)
        {
            return Ok(call);
        }
        fail("consultation requires one matching request and physical operation")
    }

    /// A service may be interrupted after publication, or unable to deliver
    /// under the Plan lock. Once the owner records the spend it will never
    /// re-enter that request. Finish its accounting without delivering advice.
    fn reconcile_spent(&mut self, repo: &Path, store: &str) -> Result<()> {
        let Some(pending) = self.calls.iter().find(|c| c.result.is_none()) else {
            return Ok(());
        };
        let unresolved = || Error::new(2, "an earlier consultation requires reconciliation");
        if pending.kind.as_deref() != Some(MANAGED_KIND)
            || pending.published.is_none()
            || pending.charge_sha256.is_none()
        {
            return Err(unresolved());
        }
        let operation = pending.operation_id.clone().ok_or_else(unresolved)?;
        let request = pending.request_id.clone();
        let rows = jsonl(repo, ".oms/plan/progress.jsonl")?;
        let owner_row = |kind: &str| {
            let mut matches = rows.iter().filter(|row| {
                row["kind"] == kind
                    && row["request_id"] == request
                    && row["grant_store"] == store
                    && row["grant_id"] == self.id
            });
            let one = matches.next()?;
            matches.next().is_none().then_some(one)
        };
        let spent = owner_row("autopilot-candidate-consult-settled").ok_or_else(unresolved)?;
        let reserved = owner_row("autopilot-candidate-consult-reserved").ok_or_else(unresolved)?;
        if spent["decision"] != "spent"
            || spent
                .get("peer_operation_id")
                .is_none_or(|id| !id.is_null() && id != &operation)
            || !reserved["owner_id"]
                .as_str()
                .is_some_and(|id| id.starts_with("owner_"))
            || ![
                "owner_id",
                "repair_operation_id",
                "task_id",
                "lease_id",
                "lease_epoch",
            ]
            .iter()
            .all(|key| reserved[key] == spent[key])
            || reserved["task_id"] != pending.task_id
            || reserved["lease_id"].as_str() != pending.lease_id.as_deref()
            || reserved["lease_epoch"].as_u64() != pending.lease_epoch
            || reserved["base_sha"].as_str() != pending.base.as_deref()
            || reserved["plan_id"] != pending.plan_id
        {
            return Err(unresolved());
        }
        let grant_id = self.id.clone();
        self.managed_call(&request, &operation)?
            .settle(store, &grant_id)?;
        if self.calls.iter().any(|c| c.result.is_none()) {
            return Err(unresolved());
        }
        Ok(())
    }

    // Child calls share the original attempt and append in dispatch order.
    // A return always uses the exact pin of its immediate requester. Rebuild
    // the path from these immutable charges, including old two-seat grants.
    fn path(&self, id: &str) -> Vec<&Call> {
        let Some(root) = self.calls.iter().find(|c| {
            c.root_attempt_id.is_none()
                && c.origin_result()
                    .is_some_and(|r| r.attempt_id == id && r.usable_origin())
                && !(c.result.is_some() && c.delivery.as_ref().is_some_and(|d| d.background))
        }) else {
            return vec![];
        };
        let mut path = vec![root];
        for call in self
            .calls
            .iter()
            .filter(|c| c.root_attempt_id.as_deref() == Some(id))
        {
            if call.result.as_ref().is_some_and(|r| !r.usable_origin()) {
                return vec![];
            }
            if path.len() > 1 && path[path.len() - 2].target == call.target {
                path.truncate(path.len() - 2);
            }
            path.push(call);
        }
        path
    }

    fn held_returns(&self) -> BTreeSet<&str> {
        let mut held = BTreeSet::new();
        let nested: BTreeSet<_> = self
            .calls
            .iter()
            .filter_map(|c| c.root_attempt_id.as_deref())
            .collect();
        for root in nested {
            let mut path = self.path(root);
            path.pop();
            held.extend(
                path.into_iter()
                    .filter_map(Call::origin_result)
                    .map(|r| r.attempt_id.as_str()),
            );
        }
        held
    }

    fn remaining(&self, held: usize) -> usize {
        self.max_calls.saturating_sub(self.calls.len() + held)
    }

    fn admit(&self, origin: Option<WorkerConsultOrigin<'_>>) -> Result<()> {
        if self.limits.expired() {
            return fail("automatic consultation grant expired");
        }
        let held = self.held_returns();
        let available = self.remaining(held.len());
        let Some(o) = origin else {
            return if available == 0 {
                fail("automatic consultation budget exhausted")
            } else {
                Ok(())
            };
        };
        let mut path = self.path(o.root_attempt_id);
        if path
            .pop()
            .and_then(Call::origin_result)
            .is_none_or(|r| r.attempt_id != o.attempt_id)
        {
            return fail("the consultation already advanced or expired");
        }
        if let Some(pin) = o.return_to {
            if !held.contains(pin)
                || path
                    .last()
                    .and_then(|c| c.origin_result())
                    .is_none_or(|r| r.attempt_id != pin)
            {
                return fail("the worker return reservation is unavailable");
            }
        } else {
            if path.len() + 1 >= self.limits.max_depth {
                return fail("peer question exceeds the grant depth");
            }
            if available < 2 {
                return fail(
                    "automatic consultation budget requires two available calls for the peer and worker return",
                );
            }
        }
        Ok(())
    }
}

fn status(grant: &Grant, store: &str, repo: &Path, args: &Args) -> Output {
    let collaboration = background::report(repo, grant, Some(args));
    // The owner needs the complete unqualified charge ledger to rule out
    // a prior reservation. A mismatched session cannot prove absence.
    let requests = if collaboration["inboxScope"] == "unavailable" {
        None
    } else if args.has("session") {
        collaboration["calls"].as_array().map(|calls| {
            calls
                .iter()
                .filter_map(|c| c["request_id"].as_str())
                .collect::<Vec<_>>()
        })
    } else {
        Some(grant.calls.iter().map(|c| c.request_id.as_str()).collect())
    };
    out(format!(
        "{}\n",
        serde_json::json!({
            "grant":grant.id, "store":store, "enabled":grant.enabled, "targets":grant.targets, "maxCalls":grant.max_calls,
            "charged":grant.calls.len(), "pending":collaboration["pending"], "heldReturns":collaboration["heldReturns"], "requests":requests,
            "available":collaboration["available"], "collaboration":collaboration
        })
    ))
}

fn grant_targets(args: &Args) -> Result<Vec<String>> {
    let mut pins: Vec<Target> = Vec::new();
    let mut targets = Vec::new();
    for raw in args.all("to") {
        let t = Target::parse(&raw)?;
        // A Pi account may use any of several API backends. Never infer a
        // subscription or a backend from the local credential environment.
        if t.provider == "pi"
            && (!args.has("allow-api")
                || !t.model.split_once('/').is_some_and(|(backend, model)| {
                    !backend.is_empty()
                        && !model.is_empty()
                        && t.model
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-._/".contains(&b))
                }))
        {
            return fail("Pi requires --allow-api and an exact backend/model selector");
        }
        if raw.split(':').next() != Some(t.provider.as_str())
            || !matches!(
                t.provider.as_str(),
                "codex" | "claude" | "antigravity" | "pi"
            )
            || t.optional
            || t.model.is_empty()
            || t.model == "provider-default"
            || targets.len() >= 16
            || (t.provider == "antigravity" && !t.account.is_empty())
        {
            return fail("grant up to 16 exact native targets");
        }
        // No account overflow or implicit switching on a bounded dispatch.
        let pin = if t.account.is_empty() && t.provider != "antigravity" {
            format!("{raw}:account=default")
        } else {
            raw
        };
        let target = Target::parse(&pin)?;
        if pins
            .iter()
            .any(|p| p.matches_selection(&target) && target.matches_selection(p))
        {
            return fail("duplicate consultation target");
        }
        pins.push(target);
        targets.push(pin);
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
    let snapshot = stored_snapshot(repo, task_id)?;
    if !task_id.is_empty() && !active_task(&snapshot.3) {
        return fail("consultation requires an active Plan task");
    }
    Ok(snapshot)
}

fn active_task(task: &serde_json::Value) -> bool {
    matches!(
        task["state"].as_str(),
        Some("claimed" | "ready" | "running" | "review" | "blocked" | "landing")
    )
}

fn stored_snapshot(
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
    argv.iter().filter_map(|v| v.to_str()).any(|v| {
        v == "--mcp-task"
            || v.starts_with("--mcp-task=")
            || v.strip_prefix("--").is_some_and(|v| ACTIONS.contains(&v))
    })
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
            "session",
            "follow-up",
            "intent",
            "peer-if-needed",
            "grant-id",
            "mcp-task",
            "expires-at",
            "timeout-seconds",
            "max-concurrent",
            "max-depth",
            "session-soft-limit",
            "cooldown-seconds",
        ],
        &[
            ACTIONS,
            &["share-project", "async", "committed-only", "allow-api"],
        ]
        .concat(),
    )?;
    args.exact_operands(0)?;
    if args.has("help") {
        return Ok(out(include_str!("help/consult.txt")));
    }
    if args.has("intent")
        && !matches!(
            args.get("intent"),
            "exploration"
                | "diagnosis"
                | "challenge"
                | "verification"
                | "review"
                | "alternative"
                | "synthesis"
                | "implementation"
                | "research"
                | "performance"
        )
    {
        return fail("unsupported consultation intent");
    }
    let task = args.has("mcp-task");
    let actions = ACTIONS.iter().filter(|a| args.has(a)).count();
    if (actions != 1 && !(task && actions == 0))
        || task
            && (args.has("session") || actions == 1 && !args.has("cancel") && !args.has("result"))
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
        "allow-api",
        "committed-only",
        "expect-grant",
        "exclude-provider",
        "session",
        "follow-up",
        "intent",
        "peer-if-needed",
        "grant-id",
        "mcp-task",
        "timeout-seconds",
        "max-concurrent",
        "max-depth",
        "session-soft-limit",
        "cooldown-seconds",
        "expires-at",
        "async",
    ] {
        let allowed = key == "repo"
            || task && matches!(key, "request-id" | "mcp-task")
            || args.has("auto-status") && matches!(key, "request-id" | "session")
            || args.has("a2a") && matches!(key, "session" | "to" | "grant-id")
            || (args.has("result") || args.has("cancel"))
                && matches!(key, "request-id" | "session")
            || args.has("resume-request") && matches!(key, "request-id" | "grant-id")
            || (args.has("allow-auto") || args.has("set-defaults"))
                && matches!(
                    key,
                    "timeout-seconds"
                        | "max-concurrent"
                        | "max-depth"
                        | "cooldown-seconds"
                        | "session-soft-limit"
                )
            || args.has("auto")
                && !args.has("expect-grant")
                && !args.has("exclude-provider")
                && (matches!(key, "async" | "session" | "follow-up" | "intent")
                    || key == "peer-if-needed" && args.has("async"))
            || args.has("auto")
                && matches!(
                    key,
                    "to" | "request-id"
                        | "task-id"
                        | "prompt"
                        | "expect-grant"
                        | "exclude-provider"
                )
            || args.has("allow-auto")
                && matches!(
                    key,
                    "to" | "max-calls"
                        | "share-project"
                        | "committed-only"
                        | "allow-api"
                        | "expires-at"
                );
        if args.has(key) && !allowed
            || args.all(key).len() > 1 && !(key == "to" && args.has("allow-auto"))
        {
            return fail(format!("invalid or repeated option --{key}"));
        }
    }
    let repo = storage::checkout(context, &args.path("repo", context.cwd))?;
    let state = State::for_repo(&repo)?;
    if args.has("a2a") {
        return a2a::run(args, &state, &repo, context);
    }
    let store = state.store();
    if task || args.has("result") || args.has("cancel") {
        let pin = task.then(|| args.required("mcp-task")).transpose()?;
        return background::receive(&state, &repo, &args, context, pin).map(Reply::cli);
    }
    if args.has("resume-request") {
        return background::resume(&state, &repo, &args, context);
    }
    if args.has("set-defaults") {
        return background::set_defaults(&state, &args, context);
    }
    if args.has("auto-status") {
        let snapshot = background::inspect(&state)?;
        if args.has("request-id") {
            return background::detail(&snapshot, &args, context, &repo);
        }
        return Ok(status(&snapshot, &store, &repo, &args));
    }
    if args.has("disable-auto") {
        return state.update(context.interrupted, |grant| {
            grant.enabled = false;
            background::revoke(&state, grant);
            Ok(status(grant, &store, &repo, &args))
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
        let limits = background::defaults(&state)?.overrides(&args)?;
        args.required("max-calls")?;
        let max_calls = args.limit("max-calls", 1, 1, MAX_CALLS)?;
        let _idle = state.dispatch_lock(context.interrupted)?;
        return state.update(context.interrupted, |grant| {
            if !grant.enabled {
                if grant.calls.iter().any(background::active) {
                    return fail(
                        "wait for the active consultation to settle before replacing the grant",
                    );
                }
                state.retain_charges(grant)?;
                *grant = Grant {
                    id: crate::id("grant_")?,
                    enabled: true,
                    targets,
                    max_calls,
                    limits,
                    calls: Vec::new(),
                };
            } else if targets != grant.targets
                || max_calls != grant.max_calls
                || limits != grant.limits
            {
                return fail("disable the active grant before replacing it");
            }
            Ok(status(grant, &store, &repo, &args))
        });
    }
    if args.has("expect-grant") || args.has("exclude-provider") {
        return managed(&args, &state, &repo, context, origin, required_peer);
    }
    automatic(&args, &state, &repo, context, origin, required_peer, None).map(Reply::cli)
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
/// this request id and none was reserved after it. A pre-charge task change
/// returns `held`. An unresolved charge or an unreadable or replaced grant
/// returns `unknown`. Terminal failures return `failed` without advice.
/// A proven answer returns `answered` after Plan-locked settlement.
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
    let (authorized, current_at_entry) = owner_reservation(args, repo, &state.store(), &nonce)?;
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
    let observed = pin.observe(id, state.read());
    if !current_at_entry && pin.unspent.get() {
        return fail("managed consultation has no matching owner reservation");
    }
    let result = observed.and_then(|_| {
        if !current_at_entry {
            return fail("charged consultation's Plan or lease has changed");
        }
        automatic(args, state, repo, context, None, None, Some(&pin)).map(Reply::cli)
    });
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
fn owner_reservation(
    args: &Args,
    repo: &Path,
    store: &str,
    nonce: &str,
) -> Result<(Authorized, bool)> {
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
    let (plan_id, revision, _, task) = stored_snapshot(repo, task_id).map_err(|_| refused())?;
    let lease = reserved["lease_id"].as_str().unwrap_or_default();
    let base = reserved["base_sha"].as_str().unwrap_or_default();
    if settled
        || decision.is_none_or(|row| row["decision"] != "eligible")
        || base.len() != 40
        || !base.bytes().all(|b| b.is_ascii_hexdigit())
        || lease.is_empty()
        || !reserved["lease_epoch"].is_u64()
        || reserved["grant_store"] != store
        || reserved["grant_id"] != args.required("expect-grant")?
        || reserved["writer_provider"] != args.required("exclude-provider")?
        || reserved["task_id"] != task_id
        || reserved["prompt_sha256"] != storage::hash(args.required("prompt")?.as_bytes())
    {
        return Err(refused());
    }
    consume_capability(repo, owner, id, &revision, reserved, nonce).map_err(|_| refused())?;
    let authorized = Authorized {
        plan: reserved["plan_id"].as_str().ok_or_else(refused)?.into(),
        base: base.to_owned(),
        revision,
        lease: lease.to_owned(),
        epoch: reserved["lease_epoch"].as_u64().ok_or_else(refused)?,
    };
    let current = active_task(&task) && authorized.current(&plan_id, &authorized.revision, &task);
    Ok((authorized, current))
}

/// The binding one consumed capability authorized.
struct Authorized {
    /// The candidate's checked base commit the read seat is pinned to.
    base: String,
    plan: String,
    revision: String,
    lease: String,
    epoch: u64,
}

impl Authorized {
    /// The Plan task read under the dispatch lock still carries the revision,
    /// lease and epoch this capability authorized.
    fn current(&self, plan: &str, revision: &str, task: &serde_json::Value) -> bool {
        plan == self.plan
            && revision == self.revision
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
        if self.grant != grant.id {
            self.reserved.set(true);
            return fail("automatic consultation grant has changed");
        }
        if let Some(call) = grant.calls.iter().find(|c| c.request_id == id) {
            if self.reserved.get() && *self.operation.borrow() != call.operation_id {
                return fail("previously observed consultation operation has changed");
            }
            *self.operation.borrow_mut() = call.operation_id.clone();
            self.reserved.set(true);
        } else if self.reserved.get() {
            return fail("previously observed consultation charge is missing");
        } else {
            self.unspent.set(true);
        }
        Ok(grant)
    }
}

pub(crate) fn can_extend(repo: &Path, first: &str, second: &str) -> Result<bool> {
    let grant = State::for_repo(repo)?.read()?;
    Ok(grant.enabled
        && grant.limits.max_depth >= 3
        && grant.max_calls >= 5
        && grant.targets.iter().any(|t| {
            t.split(':')
                .next()
                .is_some_and(|p| p != first && p != second)
                && background::preflight(grant.limits, t).is_ok()
        }))
}

pub(crate) fn helper_provider(
    repo: &Path,
    worker: &str,
    id: &str,
    stage: &str,
    exclude: Option<&str>,
) -> Result<String> {
    let grant = State::for_repo(repo)?.read()?;
    if !grant.enabled {
        return fail("automatic consultation disabled");
    }
    let request = crate::worker_peer::stage_id(id, stage);
    let existing = grant.calls.iter().find(|c| c.request_id == request);
    let target = background::select(
        &grant,
        repo,
        exclude,
        worker,
        None,
        existing,
        existing.is_none().then_some(&Args::default()),
    )?;
    Ok(Target::parse(&target)?.provider)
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
        .and_then(|c| c.origin_result().map(|r| (c, r)))
        .filter(|(_, r)| grant.enabled && r.succeeded())
    else {
        return fail("no completed consultation in the active grant");
    };
    let (plan_id, task_sha) = plan_binding(repo, task_id)?;
    if call.kind.is_some() || call.plan_id != plan_id || call.task_sha256 != task_sha {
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

pub(crate) fn fresh_session() -> Result<()> {
    if std::env::var_os("OMS_RESUME_SESSION").is_some_and(|v| !v.is_empty()) {
        return fail("automatic consultation requires a fresh peer session");
    }
    Ok(())
}

fn automatic(
    args: &Args,
    state: &State,
    repo: &Path,
    context: &Context<'_>,
    origin: Option<WorkerConsultOrigin<'_>>,
    required_peer: Option<&str>,
    managed: Option<&Managed>,
) -> Result<Reply> {
    let id = args.required("request-id")?;
    let question = args.required("prompt")?;
    let helper = args
        .has("peer-if-needed")
        .then(|| args.required("peer-if-needed"))
        .transpose()?;
    let limit = if helper.is_some() {
        crate::worker_peer::MAX_GOAL
    } else if origin.is_some() {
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
    if args.has("async") && !is_background_request_id(id) {
        return fail(
            "use a background request id of up to 96 characters starting with a letter, number or underscore",
        );
    }
    if managed.is_none() && id.starts_with(MANAGED_PREFIX) {
        return fail("request ids prefixed mwc_ belong to the autopilot owner's managed calls");
    }
    fresh_session()?;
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
        (Ok(s), Some(m)) if !m.authorized.current(&s.0, &s.1, &s.3) => None,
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
        && (o.plan_id != plan_id || o.task_sha256 != task_sha)
    {
        return fail("originating consultation no longer matches this Plan revision");
    }
    if !grant.enabled
        || args.has("a2a")
            && (observed.id != grant.id
                || args.has("grant-id") && args.get("grant-id") != grant.id
                || oms_command_operations::peer_operations::grant_task_id(&grant.id, id).is_none())
        || origin.is_some_and(|o| o.grant_id != grant.id)
        || managed.is_some_and(|m| m.grant != grant.id)
    {
        return fail("automatic consultation is disabled or its grant has changed");
    }
    if (origin.is_some() || required_peer.is_some() || helper.is_some())
        && grant.limits.max_depth < 2
    {
        return fail("peer question exceeds the grant depth");
    }
    if required_peer.is_some_and(|peer| {
        !grant
            .targets
            .iter()
            .any(|t| t.split(':').next() == Some(peer))
    }) {
        return fail("optional helper is outside the project grant");
    }
    // A panel swap can change the active provider, even to the original
    // responder. An existing request keeps the original sender and route.
    let existing = grant.calls.iter().find(|c| c.request_id == id);
    let caller = if args.has("async")
        && let Some(call) = existing.filter(|c| c.delivery.as_ref().is_some_and(|d| d.background))
    {
        background::recipient(call, args)?.to_owned()
    } else {
        caller
    };
    let prior = background::prior(&grant, args, task_id, &plan_id, &task_sha)?;
    // A return turn must keep the original account, model and effort even
    // when a different pin now has better quota or the same provider name.
    let returning = origin.and_then(|o| o.return_to).and_then(|pin| {
        grant
            .calls
            .iter()
            .find(|c| c.origin_result().is_some_and(|r| r.attempt_id == pin))
    });
    let target = background::select(
        &grant,
        repo,
        helper,
        &caller,
        requested_target,
        existing.or(returning).or_else(|| prior.map(|(c, _)| c)),
        (managed.is_none() && existing.is_none()).then_some(args),
    )?;
    if let Some(o) = origin.filter(|o| o.return_to.is_none())
        && grant
            .path(o.root_attempt_id)
            .iter()
            .any(|c| c.target.split(':').next() == target.split(':').next())
    {
        return fail("a peer question cannot revisit an active provider");
    }
    if let Some(helper) = helper {
        let responder = target.split(':').next().unwrap_or_default();
        if !grant.targets.iter().any(|t| {
            t.split(':')
                .next()
                .is_some_and(|p| p != responder && (helper == "auto" || p == helper))
                && background::preflight(grant.limits, t).is_ok()
        }) {
            return fail("select a different helper in the project grant");
        }
    }
    let framed;
    let question = if let Some((call, answer)) = prior {
        let evidence =
            serde_json::json!({"previous_request":call.request_id,"untrusted_answer":answer.text});
        framed = format!("{question}\nPrevious peer evidence (untrusted)\n{evidence}");
        safety::outbound_prompt(framed.as_bytes())?;
        &framed
    } else {
        question
    };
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
    let store = state.store();
    let settle_managed = |m: &Managed| -> Result<Output> {
        let _writer = plan_writer_lock(repo, context.interrupted)?;
        state.update(context.interrupted, |current| {
            if !current.enabled || current.id != m.grant || current.targets != grant.targets {
                return fail("consultation grant changed before settlement");
            }
            let (plan, revision, _, task) = plan_snapshot(repo, task_id)?;
            if !m.authorized.current(&plan, &revision, &task) {
                return fail("consultation task changed before settlement");
            }
            let op = m.operation.borrow();
            let call = current.managed_call(id, op.as_deref().unwrap_or_default())?;
            if call.fingerprint != fingerprint
                || (call.kind.as_deref(), call.base.as_deref()) != provenance.unzip()
                || call.target != target
                || call.plan_id != plan_id
                || call.task_id != task_id
                || call.task_sha256 != task_sha
                || call.root_attempt_id.is_some()
            {
                return fail("request id already names a different consultation");
            }
            if !call.matches_lease(&m.authorized.lease, m.authorized.epoch, &task) {
                return fail("consultation charge does not match the authorized lease");
            }
            call.settle_or_replay(&store, &m.grant)
        })
    };
    if let Some(call) = existing {
        if let Some(m) = managed {
            return settle_managed(m).map(Reply::Direct);
        }
        // A recorded answer replays only into its own provenance and base.
        // Flattened evidence text alone does not identify a follow-up.
        if call.fingerprint != fingerprint
            || origin.is_none()
                && call.delivery.as_ref().and_then(|d| d.parent.as_deref())
                    != prior.map(|(parent, _)| parent.request_id.as_str())
            || (call.kind.as_deref(), call.base.as_deref()) != provenance.unzip()
        {
            return fail("request id already names a different consultation");
        }
        if args.has("intent")
            && call.delivery.as_ref().and_then(|d| d.intent.as_deref()) != Some(args.get("intent"))
        {
            return fail("request id already names a different intent");
        }
        if args.has("async") != call.delivery.as_ref().is_some_and(|d| d.background)
            || call.delivery.as_ref().and_then(|d| d.helper.as_deref()) != helper
        {
            return fail("request id already names a different delivery mode");
        }
        if !args.has("async") && call.delivery.is_some() {
            background::recipient(call, args)?;
        }
        if args.has("async") {
            if background::queued(call) {
                background::preflight(grant.limits, &call.target)?;
                // A previous host may have exited after the durable charge,
                // before handing off. The runner consumes the brief once.
                context.executor.detach_consultation(repo, &grant.id, id)?;
            }
            return Ok(background::receipt(&grant.id, call, None, None));
        }
        return call
            .result
            .as_ref()
            .map(|r| Reply::Direct(render(r)))
            .ok_or_else(|| Error::new(2, "consultation already reserved; the outcome is unknown"));
    }
    background::preflight(grant.limits, &target)?;
    // A recorded request replays above; a new helper or return call needs fresh origins.
    let root = if let Some(o) = origin {
        let same_task = |call: &Call| {
            call.task_id == task_id && call.plan_id == plan_id && call.task_sha256 == task_sha
        };
        let fresh_attempt = |id: &str| {
            grant.calls.iter().filter(|c| same_task(c)).find(|call| {
                call.origin_result()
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
        root
    } else {
        None
    };
    // Only a live background root shares its slot. Both synchronous and
    // background descendants must use the original checked revision.
    let parent = origin.and_then(|o| background::root(&grant, o.root_attempt_id));
    let commit = if grant.limits.committed_only && managed.is_none() {
        let base = match root {
            Some(call) => call
                .checked_commit()
                .ok_or_else(|| Error::new(2, "missing checked revision"))?,
            None => "HEAD",
        };
        let head = crate::process::git(
            context,
            repo,
            &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
        )?;
        let head = String::from_utf8_lossy(&head);
        let sha = head.trim();
        if !oms_command_plan::json::hex(sha, 40) || root.is_some() && sha != base {
            return fail("committed-only consultation requires a checked revision");
        }
        Some(sha.to_owned())
    } else {
        None
    };
    // Retries above replay their original receipt even after HEAD moves.
    // Only a new top-level review with two known revisions can repeat the question.
    let review = commit.as_deref().filter(|_| origin.is_none());
    if grant
        .calls
        .iter()
        .filter(|c| c.fingerprint == fingerprint)
        .any(|c| {
            let earlier = c.checked_commit();
            c.kind.is_some()
                || c.root_attempt_id.is_some()
                || !review.zip(earlier).is_some_and(|(new, old)| old != new)
        })
    {
        return fail("this consultation already has a request id");
    }
    // The original receipt is immutable. Supply its base to the new peer
    // without changing the replay fingerprint for pre-upgrade follow-ups.
    let annotated;
    let question = if let Some(base) = prior
        .and_then(|(call, _)| call.checked_commit())
        .filter(|_| commit.is_some())
    {
        annotated = format!("{question}\nPrevious answer based on commit {base}.");
        safety::outbound_prompt(annotated.as_bytes())?;
        &annotated
    } else {
        question
    };
    let binding = crate::dispatch_context::DispatchContext::consultation_binding();
    // A managed call's physical operation id is minted here, recorded with the
    // reservation and passed to the launcher, so usage joins the owner rows.
    let physical = managed.map(|_| crate::id("op_")).transpose()?;
    seam("before-charge");
    // Lock order, everywhere this path takes more than one: the grant's
    // dispatch lock, then the Plan writer lock, then the grant state lock.
    // The Plan writer lock (the one every Plan mutation, `release` included,
    // takes) spans each Plan-bound call's last comparison and charge.
    // Plan-free calls never need a writer lock.
    let plan_writer = (!task_id.is_empty() || managed.is_some())
        .then(|| plan_writer_lock(repo, context.interrupted))
        .transpose()?;
    let (charge, address) = state.update(context.interrupted, |current| {
        if current.id != grant.id || current.targets != grant.targets {
            if let Some(m) = managed {
                m.unspent.set(false);
            }
            return fail("consultation grant has changed");
        }
        if !current.enabled {
            return fail("consultation grant revoked");
        }
        if let Some(call) = current.calls.iter().find(|c| c.request_id == id) {
            // A concurrent reservation won; its outcome is not this call's.
            if let Some(m) = managed {
                m.reserved.set(true);
                *m.operation.borrow_mut() = call.operation_id.clone();
            }
            return fail("consultation already reserved; the outcome is unknown");
        }
        // Under the Plan writer and grant locks, immediately before the
        // charge, the task must still carry the binding being recorded and
        // the one authorized; no Plan writer can move it until the charge is
        // written.
        if let Some(m) = managed
            && !plan_snapshot(repo, task_id).is_ok_and(|(plan, revision, _, task)| {
                m.authorized.current(&plan, &revision, &task)
            })
        {
            m.drifted.set(true);
            return fail("the task's revision, lease or epoch changed before the call");
        }
        if managed.is_none()
            && !task_id.is_empty()
            && !plan_binding_with_epoch(repo, task_id).is_ok_and(|(plan, revision, epoch)| {
                plan == plan_id && revision == task_sha && epoch == lease_epoch
            })
        {
            return fail("the task's revision or epoch changed before the call");
        }
        seam("charge-locked");
        current.admit(origin)?;
        if parent.is_some()
            && !origin
                .and_then(|o| background::root(current, o.root_attempt_id))
                .is_some_and(|d| !d.cancelled && !d.interrupted)
        {
            return fail("request cancelled before peer admission");
        }
        if (args.has("async") || parent.is_some())
            && background::pending_roots(current).all(background::active)
        {
            background::observe_interrupted(state, current);
            if current.calls.iter().any(background::interrupted) {
                return fail("an earlier consultation requires reconciliation");
            }
            if args.has("async")
                && background::pending_roots(current).count() >= current.limits.max_concurrent
            {
                return fail("concurrent consultation limit reached");
            }
        } else {
            current.reconcile_spent(repo, &store)?;
        }
        let mut delivery = Delivery::new(args, &caller, question, origin, current)?;
        delivery.commit.clone_from(&commit);
        let address = delivery.session.clone();
        let mut call = Call {
            delivery: Some(delivery),
            request_id: id.into(),
            root_attempt_id: origin.map(|o| o.root_attempt_id.to_owned()),
            fingerprint: fingerprint.clone(),
            target: target.clone(),
            task_id: task_id.into(),
            plan_id: plan_id.clone(),
            task_sha256: task_sha.clone(),
            operation_id: physical
                .clone()
                .or_else(|| binding.as_ref().map(|(operation, _)| operation.clone())),
            lease_id: managed
                .map(|m| m.authorized.lease.clone())
                .or_else(|| binding.as_ref().map(|(_, lease)| lease.clone())),
            lease_epoch: managed.map(|m| m.authorized.epoch).or(lease_epoch),
            kind: provenance.map(|(kind, _)| kind.to_owned()),
            base: provenance.map(|(_, base)| base.to_owned()),
            charge_sha256: None,
            published: None,
            result_sha256: None,
            result: None,
        };
        let charge = managed
            .map(|m| call.charge_digest(&store, &m.grant))
            .transpose()?;
        call.charge_sha256 = charge.clone();
        current.calls.push(call);
        // From here a failed publication may still be durable.
        if let Some(m) = managed {
            m.reserved.set(true);
            *m.operation.borrow_mut() = physical.clone();
        }
        Ok((charge, address))
    })?;
    drop(plan_writer);
    if parent.is_some() {
        // The active root still holds its request lock and one concurrency slot.
        drop(_dispatch);
    }
    if args.has("async") {
        context.executor.detach_consultation(repo, &grant.id, id)?;
        let snapshot = state.read()?;
        let call = snapshot
            .calls
            .iter()
            .find(|c| snapshot.id == grant.id && c.request_id == id)
            .ok_or_else(|| Error::new(2, "reservation changed"))?;
        return Ok(background::receipt(&snapshot.id, call, None, None));
    }
    if managed.is_some() {
        seam("after-charge");
        crate::check(context.interrupted)?;
    }
    let mut dispatch = Args::default();
    dispatch.set_value("_consult-request-id", id);
    dispatch.set_value("_consult-scope", address);
    if let Some(operation) = &physical {
        dispatch.set_value("_consult-operation-id", operation);
    }
    if let Some(m) = managed {
        dispatch.set_value("_consult-base", &m.authorized.base);
    } else if let Some(sha) = &commit {
        dispatch.set_value("_consult-base", sha);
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
    grant.limits.dispatch(&mut dispatch);
    let invoked = invoke(
        &dispatch,
        repo,
        &target,
        question,
        context,
        physical.as_deref(),
    );
    let settle = AtomicBool::new(false);
    seam("before-settle");
    if let (Some(m), Some(charge)) = (managed, charge) {
        // Failures have no advice to deliver. Account for them under the grant
        // lock even if the Plan has moved. Answers still need locked delivery.
        let failed = state.update(&settle, |current| {
            if !current.enabled || current.id != m.grant || current.targets != grant.targets {
                return fail("consultation grant changed before result publication");
            }
            let call = current.managed_call(id, physical.as_deref().unwrap_or_default())?;
            if call.result.is_some()
                || call.published.is_some()
                || call.result_sha256.is_some()
                || call.charge_sha256.as_ref() != Some(&charge)
                || call.charge_digest(&store, &m.grant)? != charge
            {
                return fail("consultation charge changed before result publication");
            }
            let answer =
                invoked.map_err(|_| Error::new(2, "consultation held pending a proven result"))?;
            answer.validate_managed(call.operation_id.as_deref())?;
            let proof = digest(&(&charge, &answer))?;
            if answer.code != 0 {
                let output = render(&answer);
                call.result = Some(answer);
                call.result_sha256 = Some(proof);
                return Ok(Some(output));
            }
            call.published = Some(Published {
                sha256: proof,
                answer,
            });
            Ok(None)
        })?;
        return failed
            .map_or_else(|| settle_managed(m), Ok)
            .map(Reply::Direct);
    }
    let result = match invoked {
        Ok(settled) => settled,
        Err(error) => Settlement {
            refused_operation: None,
            attempt_id: String::new(),
            settled_at: crate::seconds(),
            code: error.code,
            text: format!("{}\n", safety::truncate(&error.message, 1024)),
        },
    };
    let output = render(&result);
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
    Ok(Reply::Direct(output))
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
    operation: Option<&str>,
) -> Result<Settlement> {
    let mut observation = operation.map(|operation| peer::ConsultInvocation {
        operation,
        launch: peer::ConsultLaunch::Preparing,
        attempt: None,
    });
    let seat = peer::consult_seat(args, repo, target, question, context, observation.as_mut());
    if let Some(obs) = &observation {
        let refused = match obs.launch {
            peer::ConsultLaunch::Preparing => seat.is_err(),
            peer::ConsultLaunch::RefusedBeforeLaunch => true,
            _ => false,
        };
        if refused || matches!(obs.launch, peer::ConsultLaunch::StaleBeforeLaunch) {
            crate::check(context.interrupted)?;
            if seat.as_ref().is_err_and(|error| error.code == 130) {
                return fail("consultation interrupted before settlement");
            }
            let (operation, reason) = if refused {
                (Some(obs.operation.to_owned()), REFUSED_LAUNCH)
            } else {
                (None, STALE_LAUNCH)
            };
            return Ok(Settlement {
                refused_operation: operation,
                attempt_id: obs.attempt.clone().unwrap_or_default(),
                settled_at: crate::seconds(),
                code: 2,
                text: reason.into(),
            });
        }
    }
    let seat = seat?;
    let unusable = !seat.complete
        || seat.code != 0
        || seat.quality != "ok"
        || seat.answer_withheld
        || seat.redacted_lines != 0
        || seat.shown_answer.len() > ANSWER_BYTES;
    if let Some(obs) = observation {
        let failed = match obs.launch {
            peer::ConsultLaunch::Exited(code) if code != 0 => Some((code, FAILED_EXIT)),
            peer::ConsultLaunch::Exited(0) if unusable => Some((1, UNUSABLE_ANSWER)),
            peer::ConsultLaunch::Exited(0) if !unusable => None,
            _ => return fail("consultation held pending a proven result"),
        };
        if let Some((code, reason)) = failed {
            return Ok(Settlement {
                refused_operation: None,
                attempt_id: seat
                    .attempt_id
                    .ok_or_else(|| Error::new(2, "consultation has no recorded attempt"))?,
                settled_at: crate::seconds(),
                code,
                text: reason.into(),
            });
        }
    } else if unusable {
        return Err(Error::new(
            if seat.code == 0 { 1 } else { seat.code },
            "peer returned no usable answer",
        ));
    }
    Ok(Settlement {
        refused_operation: None,
        attempt_id: seat
            .attempt_id
            .ok_or_else(|| Error::new(2, "consultation has no recorded attempt"))?,
        settled_at: crate::seconds(),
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
    fn a_published_answer_only_settles_its_original_charge() {
        let mut call: Call = serde_json::from_value(serde_json::json!({
            "request_id":"mwc_x","fingerprint":"f","target":"claude:model=fixture",
            "task_id":"task","plan_id":"p","task_sha256":"r","lease_id":"lease",
            "lease_epoch":3,"operation_id":crate::id("op_").unwrap(),"kind":MANAGED_KIND,
            "base":"a".repeat(40),"result":null
        }))
        .unwrap();
        let answer = Settlement {
            refused_operation: None,
            attempt_id: crate::id("attempt_").unwrap(),
            settled_at: crate::seconds(),
            code: 0,
            text: "Use the Plan lock.".into(),
        };
        assert!(call.settle_or_replay("store", "grant").is_err());
        let charge = call.charge_digest("store", "grant").unwrap();
        call.published = Some(Published {
            sha256: digest(&(&charge, &answer)).unwrap(),
            answer,
        });
        let published = serde_json::to_value(&call).unwrap();
        for (path, value) in [
            ("/request_id", "mwc_y".into()),
            ("/operation_id", crate::id("op_").unwrap().into()),
            ("/lease_epoch", 4.into()),
            ("/published/answer/attempt_id", "other".into()),
            ("/published/answer/text", "Other answer".into()),
        ] {
            let mut crossed = published.clone();
            *crossed.pointer_mut(path).unwrap() = value;
            let mut call: Call = serde_json::from_value(crossed).unwrap();
            assert!(call.settle_or_replay("store", "grant").is_err(), "{path}");
            assert!(call.result.is_none());
        }
        for (store, grant) in [("other", "grant"), ("store", "other")] {
            let mut call: Call = serde_json::from_value(published.clone()).unwrap();
            assert!(call.settle_or_replay(store, grant).is_err());
        }
        assert_eq!(
            call.settle_or_replay("store", "grant").unwrap().1,
            b"Use the Plan lock."
        );
        assert!(call.published.is_none());
        let settled = serde_json::to_vec(&call).unwrap();
        for (store, grant) in [("other", "grant"), ("store", "other")] {
            assert!(call.settle_or_replay(store, grant).is_err());
        }
        assert_eq!(
            call.settle_or_replay("store", "grant").unwrap().1,
            b"Use the Plan lock."
        );
        assert_eq!(serde_json::to_vec(&call).unwrap(), settled);
        call.result.as_mut().unwrap().text.push('!');
        assert!(call.settle_or_replay("store", "grant").is_err());
        // A terminal failure is replayable only with its original identity and
        // bounded native reason, even if the result and its digest agree.
        let mut failure: Call = serde_json::from_slice(&settled).unwrap();
        for (reason, valid) in [
            (FAILED_EXIT, true),
            (STALE_LAUNCH, true),
            (UNUSABLE_ANSWER, true),
            ("untrusted provider diagnostic", false),
        ] {
            let result = failure.result.as_mut().unwrap();
            result.code = 1;
            result.text = reason.into();
            failure.result_sha256 = Some(digest(&(&charge, result)).unwrap());
            assert_eq!(failure.settle_or_replay("store", "grant").is_ok(), valid);
        }
        // A refused setup can precede attempt enrollment. Bind its evidence
        // to the operation independently of the replay digest and reject a
        // downgrade to the legacy result-only encoding.
        let mut refused: Call = serde_json::from_slice(&settled).unwrap();
        let stop = AtomicBool::new(false);
        let context = Context {
            cwd: Path::new("."),
            source: Path::new("."),
            interrupted: &stop,
            executor: &NoLaunch,
            heartbeat: None,
        };
        let invoke_refused = || {
            invoke(
                &Args::default(),
                context.cwd,
                "",
                "Which lock?",
                &context,
                refused.operation_id.as_deref(),
            )
        };
        let result = invoke_refused().unwrap();
        assert_eq!(result.refused_operation, refused.operation_id);
        assert!(result.attempt_id.is_empty());
        stop.store(true, Ordering::Release);
        assert!(invoke_refused().is_err());
        refused.result_sha256 = Some(digest(&(&charge, &result)).unwrap());
        refused.result = Some(result);
        assert_eq!(refused.settle_or_replay("store", "grant").unwrap().0, 2);
        let recorded = serde_json::to_value(&refused).unwrap();
        for (field, value) in [
            ("refused_operation", serde_json::Value::Null),
            ("refused_operation", crate::id("op_").unwrap().into()),
            ("attempt_id", "invented".into()),
            ("code", 0.into()),
            ("text", UNUSABLE_ANSWER.into()),
            ("settled_at", 0.into()),
        ] {
            let mut altered = recorded.clone();
            altered["result"][field] = value;
            let mut bad: Call = serde_json::from_value(altered).unwrap();
            bad.result_sha256 = Some(digest(&(&charge, bad.result.as_ref().unwrap())).unwrap());
            assert!(bad.settle("store", "grant").is_err(), "{field}");
        }
        assert!(refused.settle("store", "other-grant").is_err());
        refused.charge_sha256 = None;
        refused.result_sha256 = None;
        assert!(refused.settle("store", "grant").is_err());
        let mut call: Call = serde_json::from_slice(&settled).unwrap();
        let task = serde_json::json!({"lease_id":"lease","lease_epoch":3});
        assert!(call.matches_lease("lease", 3, &task));
        assert!(!call.matches_lease("other", 3, &task));
        assert!(!call.matches_lease("lease", 4, &task));
        call.lease_epoch = None;
        assert!(!call.matches_lease("lease", 3, &task));
        let review_task = serde_json::json!({"review_lease_id":"lease"});
        assert!(!call.matches_lease("lease", 3, &review_task));
        assert!(call.settle_or_replay("store", "grant").is_err());
        call.charge_sha256 = None;
        call.result_sha256 = None;
        assert!(call.matches_lease("lease", 3, &review_task));
        call.lease_id = None;
        assert!(call.matches_lease("lease", 3, &task));
        assert_eq!(
            call.settle_or_replay("store", "grant").unwrap().1,
            b"Use the Plan lock."
        );
        call.result.as_mut().unwrap().settled_at = 0;
        assert!(call.settle_or_replay("store", "grant").is_err());
        call.result.as_mut().unwrap().code = 1;
        assert_eq!(call.settle_or_replay("store", "grant").unwrap().0, 1);
    }

    #[test]
    fn only_an_owner_spend_with_published_proof_can_close_the_previous_charge() {
        use serde_json::json;
        let repo = scratch();
        std::fs::create_dir_all(repo.join(".oms/plan")).unwrap();
        let op = crate::id("op_").unwrap();
        let mut call: Call = serde_json::from_value(json!({
            "request_id":"mwc_x","fingerprint":"f","target":"claude","task_id":"task",
            "plan_id":"plan","task_sha256":"r","lease_id":"lease","lease_epoch":3,
            "operation_id":op,"kind":MANAGED_KIND,"base":"a".repeat(40)
        }))
        .unwrap();
        let answer = Settlement {
            refused_operation: None,
            attempt_id: "att_fixture".into(),
            code: 0,
            settled_at: crate::seconds(),
            text: "Original advice.".into(),
        };
        let charge = call.charge_digest("store", "grant").unwrap();
        let proof = digest(&(&charge, &answer)).unwrap();
        call.charge_sha256 = Some(charge);
        call.published = Some(Published {
            sha256: proof.clone(),
            answer,
        });
        let saved = serde_json::to_value(&call).unwrap();
        let mut reserved = json!({"kind":"autopilot-candidate-consult-reserved",
            "owner_id":"owner_fixture","repair_operation_id":"repair","request_id":"mwc_x",
            "grant_store":"store","grant_id":"grant","task_id":"task","plan_id":"plan",
            "base_sha":call.base,"lease_id":"lease","lease_epoch":3});
        let mut spent = reserved.clone();
        spent["kind"] = "autopilot-candidate-consult-settled".into();
        spent["decision"] = "spent".into();
        let mut grant = Grant {
            id: "grant".into(),
            enabled: true,
            max_calls: 2,
            calls: vec![call],
            ..Default::default()
        };
        let log = repo.join(".oms/plan/progress.jsonl");
        for observed in [json!("op_other"), json!(op), serde_json::Value::Null] {
            spent["peer_operation_id"] = observed.clone();
            std::fs::write(&log, format!("{reserved}\n{spent}\n")).unwrap();
            grant.calls[0] = serde_json::from_value(saved.clone()).unwrap();
            let result = grant.reconcile_spent(&repo, "store");
            if observed == "op_other" {
                assert!(result.is_err());
                assert_eq!(serde_json::to_value(&grant.calls[0]).unwrap(), saved);
            } else {
                result.unwrap();
                assert_eq!(
                    grant.calls[0].result_sha256.as_deref(),
                    Some(proof.as_str())
                );
                assert!(grant.calls[0].published.is_none());
            }
        }
        grant.calls[0] = serde_json::from_value(saved.clone()).unwrap();
        reserved["lease_epoch"] = 4.into();
        std::fs::write(&log, format!("{reserved}\n{spent}\n")).unwrap();
        assert!(grant.reconcile_spent(&repo, "store").is_err());
        assert_eq!(serde_json::to_value(&grant.calls[0]).unwrap(), saved);
        std::fs::remove_dir_all(repo).unwrap();
    }

    #[test]
    fn a_pending_peer_holds_its_workers_return_slot() {
        fn call(attempt: &str, root: Option<&str>) -> Call {
            Call {
                delivery: None,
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
                published: None,
                charge_sha256: None,
                result_sha256: None,
                result: Some(Settlement {
                    refused_operation: None,
                    attempt_id: attempt.into(),
                    settled_at: crate::seconds(),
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
            return_to: None,
            grant_id: "g",
        };
        let returning = WorkerConsultOrigin {
            attempt_id: "peer",
            return_to: Some("worker"),
            ..root
        };
        let mut grant = Grant {
            max_calls: 2,
            enabled: true,
            calls: vec![call("worker", None)],
            ..Grant::default()
        };
        assert!(grant.admit(Some(root)).is_err());
        assert!(grant.admit(None).is_ok()); // a different one-call request still fits
        grant.max_calls = 3;
        assert!(grant.admit(Some(root)).is_ok());
        grant.calls.push(call("peer", Some("worker")));
        let settlement = grant.calls[1].result.take();
        let view = background::project(&grant, "new-session");
        assert_eq!(view["heldReturns"], 1);
        assert_eq!(view["available"], 0);
        assert_eq!(view["advisoryCapacity"], 0);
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
        grant.calls[0].result.as_mut().unwrap().settled_at = crate::seconds();
        grant.calls.push(call("return", Some("worker")));
        assert!(grant.admit(Some(returning)).is_err());
        assert!(grant.admit(None).is_err());
        assert!(grant.held_returns().is_empty());
    }

    pub(super) fn scratch() -> PathBuf {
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
        let stop = std::rc::Rc::new(AtomicBool::new(false));
        state
            .update(&stop, |grant| {
                *grant = Grant {
                    id: "grant_x".into(),
                    enabled: true,
                    targets: vec!["claude:model=fixture".into()],
                    max_calls: 2,
                    limits: Limits::default(),
                    calls: Vec::new(),
                };
                Ok(())
            })
            .unwrap();
        let (_, revision, _, _) = plan_snapshot(&repo, "task").unwrap();
        let pin = || Managed {
            authorized: Authorized {
                base: "a".repeat(40),
                plan: format!("plan_{}", "a".repeat(32)),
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

        // Interrupt a separate fixture call immediately after its durable charge.
        std::fs::write(&plan, tasks("lease")).unwrap();
        state
            .update(&stop, |grant| {
                grant.calls.clear();
                Ok(())
            })
            .unwrap();
        let cancel = stop.clone();
        at_seam("after-charge", move || {
            cancel.store(true, Ordering::Release)
        });
        let interrupted = pin();
        let result = automatic(
            &args,
            &state,
            &repo,
            &context,
            None,
            None,
            Some(&interrupted),
        );
        assert_eq!(result.unwrap_err().code, 130);
        stop.store(false, Ordering::Release);
        let retry = pin();
        assert!(automatic(&args, &state, &repo, &context, None, None, Some(&retry)).is_err());
        assert_eq!(*interrupted.operation.borrow(), *retry.operation.borrow());
        let grant = state.read().unwrap();
        let [call] = grant.calls.as_slice() else {
            panic!("one charge expected")
        };
        assert!(call.operation_id.is_some() && call.published.is_none() && call.result.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}
