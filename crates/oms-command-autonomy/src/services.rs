//! Host integration for native producers and bounded external commands.
use crate::{CommandResult, Error, Result, checkpoint, value};
use oms_command_plan::services::{
    Execution, LifecycleGuard, ProjectedLifecycle, ProjectedRoom, SupervisedCommand,
};
use oms_supervisor::capture::{CaptureOptions, LimitAction};
use oms_supervisor::process::{Progress, Reactor, Request, Scope, StopReason, Streams};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// Schema-versioned advisory projection shared with the bounded handoff host.
/// Consumers retain the 16 KiB limit and never treat it as execution authority.
pub type ExperienceContext = serde_json::Value;

#[derive(Clone, Debug)]
pub struct Invocation {
    /// Public native OMS verb, never a shell command or script path.
    pub tool: String,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub wall: Duration,
    pub output_limit: usize,
    pub environment: Vec<(OsString, OsString)>,
    /// Bytes written to the child's stdin pipe, then closed; secrets the child
    /// needs go here, never into its environment or argv.
    pub input: Vec<u8>,
}
#[derive(Clone, Debug)]
pub struct ModelRoute {
    pub provider: String,
    pub model_class: String,
    pub primary: String,
    pub fallback: String,
    pub effort: String,
    pub fallback_effort: String,
}
impl ModelRoute {
    pub fn contract(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}",
            self.model_class, self.primary, self.fallback, self.effort, self.fallback_effort
        )
    }
}
/// The legacy route a strict shadow route is resolved against.
#[derive(Clone, Copy, Debug)]
pub struct StrictRouteRequest<'a> {
    pub role: &'a str,
    pub route: &'a ModelRoute,
    /// Only an explicitly pinned account; `None` leaves the route unresolved.
    pub account: Option<&'a str>,
    /// Verified or frozen writer route whose family is being judged.
    pub judged_writer: Option<(&'a str, &'a str)>,
    /// Family a frozen mixed reviewer pins for its exact selector, taken as
    /// that selector's verified family; `None` leaves it unverified.
    pub pinned_family: Option<&'a str>,
}
/// Host-supplied strict route kept beside, never inside, the legacy route.
/// `Resolved` holds the canonical serialized strict route. Shadow evidence
/// only: it never selects, launches, widens access or gates a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StrictRouteShadow {
    Resolved(serde_json::Value),
    Unresolved(String),
}
/// One frozen mixed writer tuple, resolved only by its approved policy entry
/// and account. Labels only; never a credential.
#[derive(Clone, Copy, Debug)]
pub struct MixedRouteRequest<'a> {
    pub entry_id: &'a str,
    pub provider: &'a str,
    pub selector: &'a str,
    pub effort: &'a str,
    pub account: &'a str,
    pub role: &'a str,
    pub access: &'a str,
    /// Authorized data destinations for the task content.
    pub destinations: &'a [String],
    /// An independent (reviewer) tuple is judged against each of these
    /// verified writer routes under its own pinned family; empty for writers.
    pub judged_writers: &'a [(String, String)],
    pub pinned_family: Option<&'a str>,
}
/// One bound whole-goal final review of a mixed owner: the reserved reviewer
/// tuple, the fresh per-dispatch operation id (recorded with the charge) the
/// producer passes as the call's operation identity, and the gate operands of
/// the existing review producer.
#[derive(Clone, Copy, Debug)]
pub struct BoundReviewRequest<'a> {
    pub repo: &'a Path,
    pub operation_id: &'a str,
    pub provider: &'a str,
    pub selector: &'a str,
    pub effort: &'a str,
    pub account: &'a str,
    pub base: &'a str,
    pub verify: &'a str,
    pub artifact_dir: &'a str,
    pub covers: &'a [String],
    pub wall: std::time::Duration,
    /// Controller identity and pinned timeout, as every provider call carries.
    pub environment: &'a [(OsString, OsString)],
}
/// What the bound review producer did with one charged request.
#[derive(Debug)]
pub enum BoundReviewRun {
    /// Refused by the controller before any provider process started.
    NotStarted(String),
    /// The producer process ran; its exit still needs retained evidence.
    Exited(CommandResult),
}
/// Values the runner is about to pass to the physical launcher.
#[derive(Clone, Copy, Debug)]
pub struct PlannedLaunch<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub reasoning_effort: &'a str,
    pub role: &'a str,
    /// `None`: the launcher binds an account after this preflight.
    pub account: Option<&'a str>,
    pub access: &'static str,
}
pub struct JournalEvent<'a> {
    pub repo: &'a Path,
    pub source_kind: &'static str,
    pub source_path: &'a Path,
    pub source_id: &'a str,
    pub outcome: &'a str,
    pub verification: &'static str,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftAction {
    Observe,
    Prepare,
    Publish,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DraftObservation {
    NotStarted,
    Prepared {
        intent_sha256: String,
    },
    Published {
        intent_sha256: String,
        number: u64,
        url: String,
    },
}

pub struct DraftPublication<'a> {
    pub repo: &'a Path,
    pub state: &'a Path,
    pub request: &'a serde_json::Value,
    pub verify: &'a str,
    pub intent_sha256: Option<&'a str>,
    pub action: DraftAction,
    /// Recheck outer authority after any verifier, before publication writes.
    pub fence: &'a dyn Fn() -> Result<()>,
}
/// Frozen identity of one pinned exact-head land dispatch (DL-02).
#[derive(Clone, Copy, Debug)]
pub struct LandIdentity<'a> {
    pub repo: &'a Path,
    /// GitHub `owner/name`, exact push URL and authorized base frozen with
    /// the publication; land refuses before any GitHub call if they differ.
    pub repository: &'a str,
    pub destination: &'a str,
    pub base: &'a str,
    pub remote: &'a str,
    pub target: &'a str,
    /// Frozen gate text; land hashes it into the request stamp.
    pub gate: &'a str,
    pub head_branch: &'a str,
    pub reviewed_head: &'a str,
    pub pr_number: u64,
}

/// The land request stamp and argv derived by the landing producer before
/// dispatch; the stamp is what that exact argv will record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedLand {
    pub request: String,
    pub args: Vec<String>,
}

/// Read-only DL-01 delivery query; `request` is `None` before any dispatch.
#[derive(Clone, Copy, Debug)]
pub struct DeliveryQuery<'a> {
    pub repo: &'a Path,
    /// GitHub `owner/name` frozen with the publication destination.
    pub repository: &'a str,
    pub remote: &'a str,
    pub target: &'a str,
    pub head_branch: &'a str,
    pub reviewed_head: &'a str,
    pub pr_number: u64,
    pub publication_intent_sha256: &'a str,
    pub request: Option<&'a str>,
}

/// Typed DL-01 observation. Only `MergedVerified` proves a merge and only
/// `OpenAtReviewedHead` (full PR CI at the frozen head) permits a dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LandObservation {
    OpenAtReviewedHead {
        run_id: String,
        attempt: String,
    },
    MergedVerified {
        request: String,
        merge_commit: String,
        reviewed_tree: String,
        target_tip: String,
        run_id: String,
        attempt: String,
    },
    Pending {
        reason: String,
    },
    Unknown {
        reason: String,
    },
    IdentityChanged {
        reason: String,
    },
}

impl Invocation {
    pub fn new(tool: &str, cwd: &Path, args: Vec<OsString>) -> Self {
        Self {
            tool: tool.into(),
            args,
            cwd: cwd.into(),
            wall: Duration::from_secs(1800),
            output_limit: 8 * 1024 * 1024,
            environment: vec![],
            input: vec![],
        }
    }
}

/// Extend the plan producer's service contract instead of creating alternate
/// approval, lifecycle, room or acceptance authorities. Host callbacks must
/// dispatch native implementations and preserve their exact exit/output.
/// `Sync` lets `plan-run --parallel` share one host across worker threads.
pub trait Services: oms_command_plan::Services + Sync {
    /// Canonical failure metadata; the classification never grants a retry.
    fn classify_autonomy_failure(&self, _text: &str, _exit: i32) -> Result<serde_json::Value> {
        Ok(
            serde_json::json!({"code":"unknown_failure", "recovery":"preserve_and_escalate",
            "retryable":false,"fallback_allowed":false,"context_escalation_allowed":false}),
        )
    }
    /// Resolve the native registry/model-routing contract without calling a
    /// provider. The returned exact route is used for both failure identity
    /// and delegation, preventing defaults from moving between those steps.
    fn resolve_route(
        &self,
        _repo: &Path,
        _assignment: &serde_json::Value,
        _role: &str,
        _interrupted: &AtomicBool,
    ) -> Result<ModelRoute> {
        Err(Error::new(2, "native model-routing service unavailable"))
    }
    /// Opt-in strict shadow route for an already resolved legacy route.
    /// `None` means no strict policy applies; the launch is then unchanged
    /// and no strict evidence is recorded.
    fn resolve_strict_route(
        &self,
        _repo: &Path,
        _request: &StrictRouteRequest<'_>,
        _interrupted: &AtomicBool,
    ) -> Result<Option<StrictRouteShadow>> {
        Ok(None)
    }
    /// Resolve the exact eligible entry and account of a frozen mixed writer
    /// tuple and return the canonical serialized strict route, without
    /// reselection, fallback or a provider call. Separate from the shadow
    /// path: this result gates a launch, so every refusal is an error.
    fn resolve_mixed_route(
        &self,
        _repo: &Path,
        _request: &MixedRouteRequest<'_>,
        _interrupted: &AtomicBool,
    ) -> Result<serde_json::Value> {
        Err(Error::new(2, "native mixed route resolver unavailable"))
    }
    /// The served-model capability one writer route declares. A mixed
    /// writer whose route is not [`crate::mixed::ServedReport::Reported`] is
    /// refused before freeze and reservation and held before spawn; the
    /// authorship check still needs per-call served evidence regardless.
    fn served_report(&self, provider: &str, selector: &str) -> crate::mixed::ServedReport {
        crate::mixed::served_report(provider, selector)
    }
    /// Deterministic, spawn-free check that [`Services::bound_review`] can
    /// bind this exact request at spawn. Run before the allowance is
    /// consumed: `Ok(Err(reason))` is a confirmed refusal that holds the
    /// review without spending it. `Ok(Ok(home))` is the RT-01 account-home
    /// digest it checked (`None` for an unpinned reviewer).
    fn bound_review_preflight(
        &self,
        _request: &BoundReviewRequest<'_>,
        _interrupted: &AtomicBool,
    ) -> Result<std::result::Result<Option<String>, String>> {
        Ok(Err("bound final review producer unavailable".into()))
    }
    /// Run one bound read-only final review through the native review
    /// producer, which compares the exact tuple with the physical call before
    /// spawn. `account_home` is the preflight digest: a registry that now
    /// resolves the account elsewhere is [`BoundReviewRun::NotStarted`].
    /// Only that variant proves nothing was sent; any error once called is
    /// an unknown outcome the caller never resends.
    fn bound_review(
        &self,
        _request: &BoundReviewRequest<'_>,
        _account_home: Option<&str>,
        _interrupted: &AtomicBool,
    ) -> Result<BoundReviewRun> {
        Ok(BoundReviewRun::NotStarted(
            "bound final review producer unavailable".into(),
        ))
    }
    /// Compare a strict shadow route with the planned physical launch and
    /// return match/mismatch/unknown evidence. Never invokes a provider.
    fn strict_route_preflight(
        &self,
        _strict: &StrictRouteShadow,
        _launch: &PlannedLaunch<'_>,
        _interrupted: &AtomicBool,
    ) -> Result<serde_json::Value> {
        Err(Error::new(2, "native strict route preflight unavailable"))
    }
    /// Private per-user OMS state root for best-effort strict shadow evidence,
    /// outside both checkouts. `None`, the default, records no evidence.
    fn strict_shadow_root(&self, _repo: &Path, _state: &Path) -> Option<PathBuf> {
        None
    }
    /// Adapter to the canonical native Work Journal source observer. Errors
    /// remain advisory after the source producer durably completed its work.
    fn observe_journal(&self, _event: JournalEvent<'_>, _interrupted: &AtomicBool) -> Result<()> {
        Err(Error::new(2, "native journal source observer unavailable"))
    }
    /// Read-only native producer section for bounded work discovery. Missing
    /// evidence is reported as unavailable, never as an empty successful scan.
    fn discovery_section(
        &self,
        _repo: &Path,
        _section: &str,
        _interrupted: &AtomicBool,
    ) -> Result<serde_json::Value> {
        Err(Error::new(
            2,
            "native discovery projection service unavailable",
        ))
    }
    /// Observe one exact external operation through its canonical producer.
    /// Refresh may reconcile or query, but must never submit/retry the operation.
    /// The autopilot receipt, not this projection, owns consumption of a result.
    fn external_observation(
        &self,
        _repo: &Path,
        _state: &Path,
        _binding: &serde_json::Value,
        _refresh: bool,
        _interrupted: &AtomicBool,
    ) -> Result<serde_json::Value> {
        Err(Error::new(
            2,
            "native external observation service unavailable",
        ))
    }
    /// Bounded source-checked experience for planning and handoff. Entries are
    /// advisory observations, never acceptance, permission or an execution plan.
    fn experience_context(
        &self,
        _repo: &Path,
        _query: &str,
        _interrupted: &AtomicBool,
    ) -> Result<ExperienceContext> {
        Err(Error::new(2, "native experience context unavailable"))
    }
    fn provider_names(&self) -> Result<Vec<String>> {
        Ok(["codex", "claude", "antigravity"]
            .iter()
            .map(|s| s.to_string())
            .collect())
    }
    fn read_issue(&self, _endpoint: &str, _interrupted: &AtomicBool) -> Result<Vec<u8>> {
        Err(Error::new(
            2,
            "native bounded GitHub GET service unavailable",
        ))
    }
    /// One-shot read-only GitHub GET listing open issues carrying one explicit
    /// label. Never mutates remote state, polls, or follows pagination links.
    fn list_issues(
        &self,
        _owner: &str,
        _repo: &str,
        _label: &str,
        _limit: u64,
        _interrupted: &AtomicBool,
    ) -> Result<Vec<u8>> {
        Err(Error::new(
            2,
            "native bounded GitHub GET service unavailable",
        ))
    }
    /// Resolve an explicitly reviewed feedback identity through the native
    /// landing observer and fresh exact-head GitHub GETs. This is evidence,
    /// never a grant to dispatch or change a task's scope.
    fn repair_feedback(
        &self,
        _repo: &Path,
        _state: &Path,
        _event_id: &str,
        _head: &str,
        _interrupted: &AtomicBool,
    ) -> Result<serde_json::Value> {
        Err(Error::new(2, "native feedback repair evidence unavailable"))
    }
    /// Repeat the remote head/revision/diagnosis check immediately before
    /// dispatch. An unavailable response is unknown and must refuse a send.
    fn revalidate_repair_feedback(
        &self,
        _repo: &Path,
        _evidence: &serde_json::Value,
        _interrupted: &AtomicBool,
    ) -> Result<()> {
        Err(Error::new(
            2,
            "native feedback repair revalidation unavailable",
        ))
    }
    /// Resolve the producer's exact fetch/push destination and viewer.
    fn draft_destination(
        &self,
        _repo: &Path,
        _remote: &str,
        _interrupted: &AtomicBool,
    ) -> Result<serde_json::Value> {
        Err(Error::new(2, "native draft destination unavailable"))
    }
    /// Operate only on the supplied frozen request. Unknown observations
    /// must refuse rather than return NotStarted.
    fn draft_publication(
        &self,
        _publication: DraftPublication<'_>,
        _interrupted: &AtomicBool,
    ) -> Result<DraftObservation> {
        Err(Error::new(2, "native draft publication unavailable"))
    }
    /// Derive the pinned land request stamp and argv without any effect.
    fn pinned_land(
        &self,
        _identity: &LandIdentity<'_>,
        _interrupted: &AtomicBool,
    ) -> Result<PinnedLand> {
        Err(Error::new(2, "native pinned land request unavailable"))
    }
    /// DL-01 read-only delivery observation; never writes, merges or installs.
    /// Cancellation is an error with code 130, never an observation.
    fn delivery_observation(
        &self,
        _query: &DeliveryQuery<'_>,
        _interrupted: &AtomicBool,
    ) -> Result<LandObservation> {
        Err(Error::new(2, "native delivery observation unavailable"))
    }
    fn work_repository(&self, path: &Path, _interrupted: &AtomicBool) -> Result<PathBuf> {
        let physical = std::fs::canonicalize(path)
            .map_err(|_| Error::new(2, "cannot resolve physical repository"))?;
        let git = oms_command_plan::repository::Git {
            group_snapshot: None,
            deadline: None,
            repo: &physical,
            interrupted: _interrupted,
            group_resolver: self.group_membership_resolver(),
        };
        if let Ok(root) = git.text(&["rev-parse", "--show-toplevel"]) {
            std::fs::canonicalize(root)
                .map_err(|_| Error::new(2, "cannot resolve physical worktree"))
        } else {
            Ok(physical)
        }
    }
    fn state_repository(&self, work: &Path, _interrupted: &AtomicBool) -> Result<PathBuf> {
        let state = std::env::var_os("OMS_STATE_REPO")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| work.into());
        std::fs::canonicalize(state)
            .map_err(|_| Error::new(2, "cannot resolve canonical state repository"))
    }
    fn invoke(&self, _command: &Invocation, _interrupted: &AtomicBool) -> Result<CommandResult> {
        Err(Error::new(
            2,
            "native OMS command service unavailable; parent CLI injection is required",
        ))
    }
    /// Variant used by multi-threaded controllers (`plan-run --parallel`) where
    /// process-wide single-thread subreaper ownership is unavailable; children
    /// themselves remain single-threaded and retain their own containment.
    fn invoke_concurrent(
        &self,
        command: &Invocation,
        interrupted: &AtomicBool,
    ) -> Result<CommandResult> {
        self.invoke(command, interrupted)
    }
    /// Native context-pack validator; an orientation pack never changes scope.
    fn validate_context_pack(
        &self,
        _repo: &Path,
        _path: &Path,
        _interrupted: &AtomicBool,
    ) -> Result<serde_json::Value> {
        Err(Error::new(
            2,
            "native context-pack validator service unavailable",
        ))
    }
    /// Producer returns the executing native controller's immutable identity.
    fn controller_digest(&self) -> Result<String> {
        Err(Error::new(
            2,
            "native executing controller identity unavailable",
        ))
    }
}

/// Read-only local projections and native process supervision. Provider and
/// publication invocations require `run_with_services`; the library does not
/// guess whether its embedding executable supports child OMS routing.
pub struct LocalServices<'a> {
    interrupted: &'a AtomicBool,
}
impl<'a> LocalServices<'a> {
    pub fn new(interrupted: &'a AtomicBool) -> Self {
        Self { interrupted }
    }
}
struct EventsGuard {
    _lock: oms_command_operations::lock::FileLock,
}
impl LifecycleGuard for EventsGuard {
    fn check(&self) -> oms_command_plan::Result<()> {
        self._lock.check().map_err(plan_error)
    }
}
impl oms_command_plan::Services for LocalServices<'_> {
    fn lifecycle_writer_before(
        &self,
        repo: &Path,
        deadline: Instant,
    ) -> oms_command_plan::Result<Box<dyn LifecycleGuard + '_>> {
        oms_command_operations::lock::FileLock::acquire_before(
            &oms_command_operations::event_path(repo),
            self.interrupted,
            deadline,
        )
        .map(|lock| Box::new(EventsGuard { _lock: lock }) as Box<dyn LifecycleGuard>)
        .map_err(plan_error)
    }
    fn lifecycle_writer(
        &self,
        repo: &Path,
    ) -> oms_command_plan::Result<Box<dyn LifecycleGuard + '_>> {
        oms_command_operations::lock::FileLock::acquire(
            &oms_command_operations::event_path(repo),
            self.interrupted,
        )
        .map(|lock| Box::new(EventsGuard { _lock: lock }) as Box<dyn LifecycleGuard>)
        .map_err(plan_error)
    }
    fn project_lifecycle(&self, raw: &[u8]) -> oms_command_plan::Result<ProjectedLifecycle> {
        let rows = raw
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(oms_command_operations::value::V::parse)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(plan_error)?;
        let projection = oms_command_operations::project_attempts(&rows).map_err(plan_error)?;
        let mut attempts = oms_command_plan::json::empty();
        for item in projection {
            let id = item
                .get("attempt_id")
                .text()
                .ok_or_else(|| plan_error("missing attempt identity"))?;
            attempts.set(
                id,
                oms_command_plan::json::parse(&item.json(false).map_err(plan_error)?)?,
            )?;
        }
        Ok(ProjectedLifecycle {
            source_sha256: value::hash(raw),
            attempts,
        })
    }
    fn project_room(&self, _room: &str, raw: &[u8]) -> oms_command_plan::Result<ProjectedRoom> {
        let rows = raw
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| oms_command_room::value::parse(line, 1024 * 1024))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|e| plan_error(e.to_string()))?;
        let projected = oms_command_room::project(&rows).map_err(|e| plan_error(e.to_string()))?;
        let encoded = oms_command_room::value::encode(&projected, false, true)
            .map_err(|e| plan_error(e.to_string()))?;
        Ok(ProjectedRoom {
            source_sha256: value::hash(raw),
            state: oms_command_plan::json::parse(&encoded)?,
        })
    }
    fn supervise(&self, command: &SupervisedCommand) -> oms_command_plan::Result<Execution> {
        let mut request = Request::new(command.argv.clone());
        request.cwd = Some(command.cwd.clone());
        request.environment = command.environment.clone();
        request.remove_environment = command
            .remove_environment
            .iter()
            .map(OsString::from)
            .collect();
        let execution = supervise(
            request,
            command.wall,
            command.output_limit,
            self.interrupted,
        )
        .map_err(|e| plan_error(e.message))?;
        let exit = execution.0.clamp(0, 255) as u8;
        Ok(Execution {
            exit,
            runner_exit: exit,
            timed_out: execution.0 == 124,
            output_limited: execution.0 == 125,
            launch_error: false,
            supervision_error: false,
            output: execution.1,
            duration_s: execution.3,
        })
    }
}
/// Validate and percent-encode the read-only GitHub GET endpoint for listing
/// open issues carrying one explicit label.
pub fn issues_list_endpoint(owner: &str, repo: &str, label: &str, limit: u64) -> Result<String> {
    crate::require(
        regex::Regex::new(r"^[A-Za-z0-9](?:[A-Za-z0-9-]{0,37}[A-Za-z0-9])?$")
            .unwrap()
            .is_match(owner)
            && regex::Regex::new(r"^[A-Za-z0-9_.-]{1,100}$")
                .unwrap()
                .is_match(repo)
            && ![".", ".."].contains(&repo),
        "--github must be OWNER/REPO",
    )?;
    crate::require(
        !label.is_empty()
            && label.len() <= 50
            && label.trim() == label
            && value::clean_text(label)
            && regex::Regex::new(r"^[A-Za-z0-9](?:[A-Za-z0-9._:/ -]{0,48}[A-Za-z0-9])?$")
                .unwrap()
                .is_match(label),
        "--label must be 1-50 safe characters (letters, digits, '.', '_', '-', ':', '/', space)",
    )?;
    crate::require((1..=20).contains(&limit), "--limit must be 1..20")?;
    let mut encoded = String::with_capacity(label.len());
    for byte in label.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            encoded.push(*byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    Ok(format!(
        "repos/{owner}/{repo}/issues?state=open&labels={encoded}&per_page={limit}"
    ))
}

impl Services for LocalServices<'_> {
    fn read_issue(&self, endpoint: &str, interrupted: &AtomicBool) -> Result<Vec<u8>> {
        crate::require(
            regex::Regex::new(r"^repos/[A-Za-z0-9-]+/[A-Za-z0-9_.-]+/issues/[1-9][0-9]*$")
                .unwrap()
                .is_match(endpoint),
            "invalid issue GET endpoint",
        )?;
        let mut request = Request::new(vec![
            "gh".into(),
            "api".into(),
            "--hostname".into(),
            "github.com".into(),
            "--method".into(),
            "GET".into(),
            endpoint.into(),
        ]);
        request.environment = vec![
            ("GH_PROMPT_DISABLED".into(), "1".into()),
            ("GH_PAGER".into(), "cat".into()),
        ];
        let (code, raw, _, _) =
            supervise(request, Duration::from_secs(20), 512 * 1024, interrupted)?;
        crate::require(
            code == 0,
            "GitHub source unavailable or exceeded its bounded GET",
        )?;
        Ok(raw)
    }
    fn list_issues(
        &self,
        owner: &str,
        repo: &str,
        label: &str,
        limit: u64,
        interrupted: &AtomicBool,
    ) -> Result<Vec<u8>> {
        let endpoint = issues_list_endpoint(owner, repo, label, limit)?;
        let mut request = Request::new(vec![
            "gh".into(),
            "api".into(),
            "--hostname".into(),
            "github.com".into(),
            "--method".into(),
            "GET".into(),
            endpoint.into(),
        ]);
        request.environment = vec![
            ("GH_PROMPT_DISABLED".into(), "1".into()),
            ("GH_PAGER".into(), "cat".into()),
        ];
        let (code, raw, _, _) =
            supervise(request, Duration::from_secs(20), 512 * 1024, interrupted)?;
        if code == 130 {
            return Err(Error::new(130, "interrupted"));
        }
        crate::require(
            code == 0,
            "GitHub source unavailable or exceeded its bounded GET",
        )?;
        Ok(raw)
    }
}
fn plan_error(message: impl Into<String>) -> oms_command_plan::Error {
    oms_command_plan::Error {
        code: 2,
        message: message.into(),
    }
}

/// Native whole-tree execution used by the host's `invoke` adapter. A host
/// that shares a supervisor reactor should inject that reactor instead of
/// opening a second exclusive reaper. Unsupported containment refuses.
pub fn supervise(
    mut request: Request,
    wall: Duration,
    limit: usize,
    interrupted: &AtomicBool,
) -> Result<(i32, Vec<u8>, Vec<u8>, u64)> {
    checkpoint(interrupted)?;
    crate::require(
        !wall.is_zero() && limit > 0,
        "execution requires positive wall and output bounds",
    )?;
    request.scope = Scope::WholeTree;
    request.deadline = Instant::now().checked_add(wall);
    crate::require(request.deadline.is_some(), "execution deadline overflow")?;
    request.capture = CaptureOptions {
        max_bytes: limit,
        on_limit: LimitAction::Terminate,
        lines: None,
    };
    request.stderr_capture = Some(request.capture.clone());
    let mut reactor = Reactor::dedicated().map_err(|e| Error::new(2, e))?;
    let id = reactor
        .start(request)
        .map_err(|e| Error::new(2, e.to_string()))?;
    let mut cancelled = false;
    loop {
        if interrupted.load(std::sync::atomic::Ordering::Acquire) && !cancelled {
            reactor
                .stop(id, StopReason::Cancelled)
                .map_err(|e| Error::new(2, e))?;
            cancelled = true;
        }
        match reactor
            .poll(id, Duration::from_millis(50))
            .map_err(|e| Error::new(2, e))?
        {
            Progress::Pending(_) => {}
            Progress::Complete(done) => {
                crate::require(
                    done.cleanup_complete() && done.output_complete(),
                    "native supervision incomplete; reconcile before retry",
                )?;
                let code = match done.stop {
                    Some(StopReason::Deadline) => 124,
                    Some(StopReason::OutputLimit) => 125,
                    Some(StopReason::Cancelled) => 130,
                    Some(_) => 125,
                    None => done.exit.map_or(125, |e| e.shell_code()),
                };
                return Ok((
                    code,
                    done.stdout.bytes,
                    done.stderr.map_or_else(Vec::new, |s| s.bytes),
                    done.duration.as_secs(),
                ));
            }
        }
    }
}

/// Optional clean child adapter. The host supplies the native binary prefix
/// (usually `current_exe`); argv is never interpreted by a shell.
pub fn invoke_binary(
    prefix: &[OsString],
    command: &Invocation,
    interrupted: &AtomicBool,
) -> Result<CommandResult> {
    crate::require(
        !prefix.is_empty() && crate::value::id(&command.tool, 64),
        "invalid native command prefix or verb",
    )?;
    let mut argv = prefix.to_vec();
    argv.push(command.tool.clone().into());
    argv.extend(command.args.clone());
    let mut request = Request::new(argv);
    request.streams = Streams::Separate;
    request.cwd = Some(command.cwd.clone());
    request.environment = command.environment.clone();
    let (code, out, err, _) = supervise(request, command.wall, command.output_limit, interrupted)?;
    Ok((code, out, err))
}
