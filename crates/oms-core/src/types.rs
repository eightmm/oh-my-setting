use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    NotInstalled,
    AuthRequired,
    QuotaExhausted,
    RateLimited,
    UnsupportedModel,
    UnsupportedEffort,
    PermissionDenied,
    BillingBlocked,
    Timeout,
    Cancelled,
    Interrupted,
    ProviderCrashed,
    MalformedOutput,
    TransportError,
    InvalidRequest,
    LimitReached,
    /// A background command ended with another exit code than 0.
    CommandFailed,
    /// The provider served a model of another vendor than the one the caller named.
    ModelSubstituted,
    Unknown,
}

impl FailureKind {
    /// Failures that say nothing about the task itself, so another provider may
    /// be tried. Everything else is returned to the caller.
    pub fn allows_fallback(self) -> bool {
        matches!(
            self,
            Self::NotInstalled
                | Self::AuthRequired
                | Self::QuotaExhausted
                | Self::RateLimited
                | Self::UnsupportedModel
                | Self::TransportError
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
    /// Set when the user's consent is all that is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid: Option<Box<Paid>>,
    /// When the usage limit that refused the run resets, in Unix seconds, if the
    /// provider said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
}

/// What the user would pay for. Callers ask with it, as a request need not name
/// the account: a follow-up names a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paid {
    pub account: String,
    pub provider: String,
    pub model: String,
    /// `paid per use`, or how sure that is.
    pub cost: String,
}

impl Failure {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            paid: None,
            resets_at: None,
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(FailureKind::InvalidRequest, message)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = serde_json::to_value(self.kind).unwrap_or_default();
        write!(
            f,
            "{}: {}",
            kind.as_str().unwrap_or("unknown"),
            self.message
        )
    }
}

impl std::error::Error for Failure {}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Self::new(FailureKind::Unknown, error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Failure>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    #[default]
    Ask,
    Delegate,
    Review,
    Verify,
    /// A shell command in the background; `job.start` makes these, not `agent.run`.
    Job,
    /// A command or Slurm job on another computer, which `oms on` started. Its
    /// facts there are in `remote`; no process here owns it.
    Remote,
}

impl Action {
    /// Verification has to build and run things, so it gets a disposable copy.
    /// A job has no copy: it works in place, as the same command would in Pi.
    pub fn default_mode(self) -> Mode {
        match self {
            Self::Verify | Self::Job | Self::Remote => Mode::Write,
            _ => Mode::ReadOnly,
        }
    }
    pub fn default_profile(self) -> Profile {
        match self {
            Self::Delegate | Self::Review => Profile::Scoped,
            _ => Profile::Balanced,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    ReadOnly,
    Write,
}

/// A hint for picking a model and effort; never a standing agent identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Fast,
    Scoped,
    Balanced,
    Deep,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// Waiting for a place among the workers.
    #[default]
    Queued,
    /// Waiting for something else: the run it follows up, or a place for its login.
    Waiting,
    /// Its worker is being set up and has not said anything yet.
    Starting,
    Running,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    /// Its owner ended before it did; what it had done is kept.
    Interrupted,
    /// Its owner is gone and no core has settled it yet; its worker may still run.
    Orphaned,
}

impl RunStatus {
    pub(crate) fn outcome(failure: Option<&Failure>) -> Self {
        match failure.map(|f| f.kind) {
            None => Self::Succeeded,
            Some(FailureKind::Cancelled) => Self::Cancelled,
            Some(FailureKind::Timeout) => Self::TimedOut,
            Some(_) => Self::Failed,
        }
    }

    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Waiting | Self::Starting | Self::Running | Self::Orphaned
        )
    }
    /// The one place that says which state may follow which. An ended run stays
    /// ended; an orphaned one can only be settled.
    pub fn allows(self, next: Self) -> bool {
        use RunStatus::*;
        match (self, next) {
            (a, b) if a == b => true,
            (Orphaned, b) => !b.is_live(),
            (a, _) if !a.is_live() => false,
            (_, Orphaned) => true,
            (_, b) if !b.is_live() => true,
            // A job has no set-up of its own; a fallback sets up another worker.
            (Queued, Running) | (Running, Starting) => true,
            (Queued | Starting | Running, Waiting) => true,
            (Waiting, Queued) => true,
            (Queued | Waiting, Starting) => true,
            (Starting, Running) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preference {
    #[default]
    Balanced,
    #[serde(alias = "conserve-subscription")]
    PreferLocal,
    LocalOnly,
    SubscriptionOnly,
    QualityFirst,
}

/// Optional constraints travel with the request, including retries and group parts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Requirements {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preference: Option<Preference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub route_id: Option<String>,
}

impl Requirements {
    /// What this request prefers, or else the config.
    pub(crate) fn preferred(&self, cfg: &crate::config::Config) -> Preference {
        self.preference.unwrap_or(cfg.routing.preference)
    }

    pub(crate) fn inherit_locality(&mut self, run: &RunRecord) -> Result<()> {
        if run.local_only {
            if self.preference.is_some_and(|p| p != Preference::LocalOnly) {
                return Err(Failure::invalid("the original run requires local-only"));
            }
            self.preference = Some(Preference::LocalOnly);
        }
        Ok(())
    }

    fn empty(&self) -> bool {
        self == &Self::default()
    }

    pub(crate) fn validate(&self, named: bool, default: Preference) -> Result<()> {
        if self
            .task_kind
            .as_deref()
            .is_some_and(|s| !crate::usage::category(s))
        {
            return Err(Failure::invalid(
                "task_kind: start with a letter, use up to 32 ASCII letters, digits, _ or -; no task text",
            ));
        }
        if self
            .route_id
            .as_deref()
            .is_some_and(|s| !named || s.is_empty() || s.len() > 128)
        {
            return Err(Failure::invalid(
                "route_id needs the exact provider and model from the preview",
            ));
        }
        if matches!(
            default,
            Preference::LocalOnly | Preference::SubscriptionOnly
        ) && self.preference.is_some_and(|p| p != default)
        {
            return Err(Failure::invalid(
                "request conflicts with routing.preference in the config",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
    /// Opaque identity shared by the main turns and workers of one user request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_root: Option<String>,
    #[serde(skip)]
    pub receipt: Option<crate::delivery::Receipt>,
    /// Web chat sends the user's turn, not the delegation prompt. Never an RPC option.
    #[serde(skip)]
    pub cli_chat: bool,
    /// Terminal-authorised native conversation. Not a worker or an RPC option.
    #[serde(skip)]
    pub project_chat: Option<(u64, u64)>,
    #[serde(default, skip_serializing_if = "Requirements::empty")]
    pub requirements: Requirements,
    pub action: Action,
    pub task: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<Profile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Only admission can supply a local endpoint identity and a prior report.
    #[serde(skip)]
    pub local_brief: Option<(String, String)>,
    /// Continue an earlier run with a follow-up task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_run: Option<String>,
    /// Sent while the predecessor was live, even if it ended before admission.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after_success: bool,
    /// Optional explicit reply to one question on that run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Set by the UI after the user has confirmed the exact proposed answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub answer_confirmed: bool,
    /// For a review: the commit or branch to compare with, two states as `A..B`, or
    /// `A...B` for B since it parted from A, instead of only the uncommitted changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// For a write run: a command run in its copy once the worker has finished,
    /// whose outcome marks the patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<String>,
    /// Acceptance criteria for one complete development task, retained across corrections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance: Option<String>,
    /// Accounts the user switched to: each takes the place of its provider's own
    /// login, also where the request names the provider.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<String>,
    /// The account the user agreed to pay for in this run. Callers set it from
    /// the user's answer only, never from what a model asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid: Option<String>,
    /// Set when `paid` rests on the user's yes to every run on that account, not
    /// to this one: a run that has not started when that yes ends never starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing: Option<Standing>,
    /// Provider id of the calling model, so a second opinion can differ from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_provider: Option<String>,
    /// For a verify: the ended worker run whose result it checks. Routing keeps that
    /// run's model out and its vendor last, and the copy holds that run's files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    /// Opaque caller label that links a run to the session that asked for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Standing {
    /// When the yes ends, in seconds since the epoch; without it, it holds until
    /// it is withdrawn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<i64>,
    /// When the user gave it, in milliseconds since the epoch: a withdrawal after
    /// that stops the run, even one that came before the run itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub given_ms: Option<i64>,
}

impl RunRequest {
    /// The account the user agreed to pay for. It counts only for a login that was named.
    pub fn consent(&self) -> Option<&str> {
        self.paid.as_deref().filter(|_| self.provider.is_some())
    }
    pub fn mode(&self) -> Mode {
        self.mode.unwrap_or_else(|| self.action.default_mode())
    }
    pub fn profile(&self) -> Profile {
        self.profile
            .unwrap_or_else(|| self.action.default_profile())
    }
}

/// A shell command that runs beside the caller, in its own directory. It cannot
/// be printed: the environment holds the user's secrets.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobRequest {
    /// Opaque identity shared by the main turns and workers of one user request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_root: Option<String>,
    #[serde(skip)]
    pub receipt: Option<crate::delivery::Receipt>,
    pub command: String,
    /// Only the automatic, once-per-turn check. Ordinary jobs remain repeatable.
    pub goal_check: Option<crate::goal::CheckTurn>,
    /// Opt in to Git observations before and after the command.
    #[serde(default)]
    pub record_workspace: bool,
    pub cwd: String,
    /// All of it, as the same command would have in the foreground.
    pub env: BTreeMap<String, String>,
    /// What lists call it, in place of the command.
    pub name: Option<String>,
    /// No limit but the hard one of seven days when absent.
    pub timeout_secs: Option<u64>,
    pub session: Option<String>,
    /// The shell that gets the command after `-c`.
    pub shell: Option<String>,
    /// In the OMS sandbox where it can be made: its repository writable, the
    /// rest read-only or absent, no network, an empty home, few variables.
    #[serde(default)]
    pub sandbox: bool,
}

/// Git snapshots at the endpoints, not a guarantee about every input read, and
/// where the command ran: what a verification result names.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceObservation {
    /// Only a check selected when this goal was active can prove it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    /// An automatic check is evidence only for its reserved turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_turn: Option<u32>,
    /// Required goal workers known to have succeeded before the check began.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ready_workers: Vec<String>,
    pub before: Option<WorkspacePoint>,
    pub after: Option<WorkspacePoint>,
    /// The host name: a state directory may be shared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// The system and the versions of the known programs the command names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environment: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspacePoint {
    pub tree: String,
    pub omitted: usize,
    /// Identity of the staging area, absent on old or incomplete observations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<String>,
    /// Fingerprint of the symbolic ref or detached HEAD, absent outside Git and on old records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The commit checked out; the tree holds the files as they were, changes included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// Nothing but ignored files differs from `head`: a result of the commit itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clean: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// The numeric fields retain observed subtotals for admission. A missing
    /// side or arithmetic overflow is not an exact count (even when zero).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input_incomplete: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output_incomplete: bool,
    pub cached_tokens: u64,
    /// Whether `cached_tokens` is a complete observed read count (including
    /// explicit `0`). Absent in older records, where positive counts within
    /// `input_tokens` remain implicitly known and `0` stays unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens_known: Option<bool>,
    /// Input tokens written to prompt cache, when the provider reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// Plan credits, for providers that report those instead of tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<f64>,
}

impl Usage {
    /// A zero-in, zero-out block (including credits only) is not a token report.
    pub fn has_tokens(&self) -> bool {
        self.input_tokens != 0 || self.output_tokens != 0
    }

    /// Observed cache-read tokens when every contributing report had a valid
    /// reading. Positive counts in older records without `cached_tokens_known`
    /// stay known when within `input_tokens`; `0` without `Some(true)` stays
    /// unknown.
    pub fn cached_read_tokens(&self) -> Option<u64> {
        if self.cached_tokens > self.input_tokens {
            return None;
        }
        match self.cached_tokens_known {
            Some(true) => Some(self.cached_tokens),
            Some(false) => None,
            None => (self.cached_tokens > 0).then_some(self.cached_tokens),
        }
    }

    /// None means no event yet. An empty first event is still a missing report.
    pub(crate) fn record(total: &mut Option<Self>, mut event: Self) {
        if let Some(previous) = total {
            previous.add(&event);
        } else {
            event.normalize();
            *total = Some(event);
        }
    }

    pub(crate) fn valid_write(&self) -> Option<u64> {
        let room = self.input_tokens.checked_sub(self.cached_tokens)?;
        self.cache_write_tokens.filter(|&w| w <= room)
    }

    fn normalize(&mut self) {
        // Validate the pair before discarding impossible reads, as in add().
        self.cache_write_tokens = self.valid_write();
        if self.cached_tokens > self.input_tokens {
            self.cached_tokens = 0;
            self.cached_tokens_known = None;
        } else if self.cached_tokens == 0 && self.cached_tokens_known == Some(false) {
            self.cached_tokens_known = None;
        }
        if let Some(credits) = self.credits {
            self.credits = Self::add_credits(None, credits);
        }
    }

    pub fn add(&mut self, more: &Usage) {
        let self_read_known = self.cached_read_tokens().is_some();
        let more_read_known = more.cached_read_tokens().is_some()
            && self.cached_tokens.checked_add(more.cached_tokens).is_some();
        let self_write = self.valid_write();
        let more_write = more.valid_write();

        // Reject impossible reads before combining reports: another call's
        // input must not make a bad cache count look plausible.
        if self.cached_tokens > self.input_tokens {
            self.cached_tokens = 0;
        }
        if more.cached_tokens <= more.input_tokens {
            self.cached_tokens = self.cached_tokens.saturating_add(more.cached_tokens);
        }
        // Missing attempts have their own count. They don't turn a later
        // provider's reported subtotal into an unknown amount.
        self.input_incomplete = self.has_tokens() && self.input_incomplete
            || more.has_tokens() && more.input_incomplete
            || self.input_tokens.checked_add(more.input_tokens).is_none();
        self.output_incomplete = self.has_tokens() && self.output_incomplete
            || more.has_tokens() && more.output_incomplete
            || self.output_tokens.checked_add(more.output_tokens).is_none();
        self.input_tokens = self.input_tokens.saturating_add(more.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(more.output_tokens);
        self.cached_tokens_known = match (self_read_known, more_read_known) {
            (true, true) => Some(true),
            _ if self.cached_tokens > 0 => Some(false),
            _ => None,
        };
        self.cache_write_tokens = match (self_write, more_write) {
            (Some(a), Some(b)) => a.checked_add(b),
            _ => None,
        };
        if let Some(credits) = more.credits {
            self.credits = Self::add_credits(self.credits, credits);
        }
    }

    /// Same bounds for one provider event, all attempts and the ledger.
    pub(crate) fn add_credits(total: Option<f64>, sample: f64) -> Option<f64> {
        if sample.is_finite() && sample >= 0.0 {
            Some((total.unwrap_or_default() + sample).min(f64::MAX))
        } else {
            total
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub severity: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    pub provider: String,
    pub model: Option<String>,
    pub error: Failure,
}

/// Identity of a process: a bare PID can be reused, PID plus start time cannot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessId {
    pub pid: i32,
    pub started: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Accepted,
    PartiallyAccepted,
    Rejected,
    Superseded,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Verified {
    pub command: String,
    pub passed: bool,
    pub exit_code: Option<i32>,
    /// The end of what it printed.
    pub tail: String,
    /// Folders of the repository that it could not see, and how to show them, if it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Untrusted annotations from a worker's report. Never verification or
/// permission evidence. Raw output remains available separately.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct WorkerNotes {
    #[serde(default)]
    pub reported_checks: Vec<String>,
    #[serde(default)]
    pub unresolved: Vec<String>,
    #[serde(default)]
    pub limitations: Vec<String>,
    #[serde(default)]
    pub suggested_next_steps: Vec<String>,
    pub question: Option<WorkerQuestion>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct WorkerQuestion {
    pub id: String,
    pub text: String,
    pub needs_user: bool,
    pub answered_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) answer_key: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunRecord {
    /// Opaque identity shared by the main turns and workers of one user request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_root: Option<String>,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_kind: Option<String>,
    /// Follow-ups and checks may carry the original task and result.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_only: bool,
    pub action: Action,
    pub mode: Mode,
    pub task: String,
    pub cwd: String,
    pub session: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// For a model on a computer of the user's: the address it was run at. A success
    /// verifies the model only at that address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Fingerprint of the local catalog and harness at dispatch, not a credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_config: Option<String>,
    /// Catalog release of the selected alias, not a replacement for the selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_version: Option<String>,
    /// Last main-model request, including cache hits and writes. Not cumulative usage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_input: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// What the provider says it served; it can differ from the request.
    pub served_model: Option<String>,
    /// The served model is of another vendor than the one asked for.
    #[serde(default)]
    pub served_mismatch: bool,
    /// Why served and requested differ, when they do.
    #[serde(default)]
    pub served_note: Option<String>,
    pub effort: Option<String>,
    pub status: RunStatus,
    pub created_at: i64,
    pub started_at: Option<i64>,
    /// First admission refused by the request budget. Never inferred from
    /// an absent timestamp or a provider's limit error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub budget_denied_before_start: bool,
    pub finished_at: Option<i64>,
    pub activity: Option<String>,
    pub summary: String,
    pub findings: Vec<Finding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<WorkerNotes>,
    pub evidence: Vec<String>,
    /// Tool calls seen. A report made without any rests on the prompt alone.
    #[serde(default)]
    pub tools: usize,
    pub changed_files: Vec<String>,
    /// Path of the patch a write run produced; nothing is applied for the caller.
    pub patch: Option<String>,
    /// The complete tree collected before running any verification command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_identity: Option<crate::workspace::PatchIdentity>,
    /// The repository the patch applies to.
    #[serde(default)]
    pub root: Option<String>,
    /// Paths a write worker made that the patch cannot carry, and the copy that
    /// still holds them.
    #[serde(default)]
    pub left_out: Vec<String>,
    #[serde(default)]
    pub kept: Option<String>,
    pub error: Option<Failure>,
    pub usage: Option<Usage>,
    pub route: Vec<String>,
    /// Every login routing looked at, and why it ran, waited or did not.
    #[serde(default)]
    pub candidates: Vec<crate::routing::Candidate>,
    pub attempts: Vec<Attempt>,
    pub provider_session: Option<String>,
    /// Device and inode of a native project conversation; never resume it as a worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_chat: Option<(u64, u64)>,
    /// The earlier run whose work this one goes on with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continues: Option<String>,
    pub verdict: Option<Verdict>,
    /// When its patch was put in through OMS and not taken out since: a fact, not a
    /// verdict on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_at: Option<i64>,
    /// A selection was put in, or only part of the patch remains after undo.
    /// The original verification is evidence for the whole patch only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partially_applied: bool,
    /// For a job: its name, its exit code and, once it ended, the file with its
    /// output.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_observation: Option<WorkspaceObservation>,
    /// Why a job that failed or timed out did so, as far as its record tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_cause: Option<crate::verify::FailureCause>,
    #[serde(default)]
    pub log: Option<String>,
    /// A queued run that waits for its plan to reset, until this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_at: Option<i64>,
    /// How the `verify` command of a write run ended in its copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<Verified>,
    /// A requested check until it has a result. Only its presence goes on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_verify: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptance: Option<String>,
    /// A requested revision merely resubmitted an already reviewable tree.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unchanged_submission: bool,
    pub owner: Option<ProcessId>,
    pub child: Option<ProcessId>,
    /// What the caller added while the run was queued or at work, and how far
    /// each instruction got.
    #[serde(default)]
    pub instructions: Vec<Instruction>,
    /// The group of runs it belongs to: answers to compare, or parts of a batch.
    #[serde(default)]
    pub group: Option<String>,
    /// The run whose result this verify checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<String>,
    /// The verifies that named this run with `of`, in the order they started.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checked_by: Vec<String>,
    /// The `seq` of the last entry in its event log: it grows with each, so a
    /// reader asks for the events only when it changed.
    #[serde(default)]
    pub seq: u64,
    /// Of a remote job: what was last learned of it there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<Box<crate::remote::Record>>,
}

impl RunRecord {
    /// The goal that its session worked on when it began.
    pub fn goal(&self) -> Option<&str> {
        self.workspace_observation.as_ref()?.goal_id.as_deref()
    }
    /// Derived from the retained record, including when the worker could
    /// not take instructions or left no final report.
    pub(crate) fn checkpoint(&self) -> Option<String> {
        if self.status != RunStatus::TimedOut || self.mode != Mode::Write {
            return None;
        }
        let files = self
            .changed_files
            .iter()
            .take(6)
            .map(|name| crate::scrub::head(name, 120).replace(['\n', '\r'], " "))
            .collect::<Vec<_>>();
        let change = if self.patch.is_some() {
            format!(
                "patch kept for {} paths ({})",
                self.changed_files.len(),
                files.join(", ")
            )
        } else {
            "no patch recorded".into()
        };
        let check = match &self.verified {
            Some(v) if v.passed => "the recorded check passed",
            Some(_) => "the recorded check failed",
            None if self.pending_verify.is_some() => "the requested check is still due",
            None => "no check recorded",
        };
        Some(format!(
            "Time limit on {} after {} tool calls. {change}, {check}. Review partial work and verify remaining changes before applying.",
            self.id, self.tools
        ))
    }

    /// A record that has only begun: queued, with nothing learned yet.
    pub fn new(id: String, action: Action, mode: Mode, task: String, cwd: String) -> Self {
        Self {
            id,
            action,
            mode,
            task,
            cwd,
            created_at: crate::now(),
            ..Self::default()
        }
    }

    /// Someone decided on what it wrote: by a verdict, or by putting its patch in.
    pub fn decided(&self) -> bool {
        self.verdict.is_some() || self.applied_at.is_some()
    }

    /// It wrote something that nobody decided on. What a check left behind is no patch
    /// for anybody.
    pub fn undecided(&self) -> bool {
        self.patch.is_some() && self.of.is_none() && !self.status.is_live() && !self.decided()
    }

    /// Checked before retiring earlier patches, while the worker is still live.
    /// A report can flag a blocker, never certify a patch.
    fn submission_issue(&self) -> Option<&'static str> {
        self.acceptance.as_ref()?;
        if !self.status.is_live() && self.status != RunStatus::Succeeded {
            Some("worker_failed")
        } else if self
            .notes
            .as_ref()
            .is_some_and(|n| n.question.is_some() || !n.unresolved.is_empty())
        {
            Some("blocked")
        } else if self.kept.is_some() || !self.left_out.is_empty() {
            Some("incomplete_patch")
        } else if self.patch.is_none() || self.patch_identity.is_none() {
            Some("no_patch")
        } else if self.pending_verify.is_some() || self.verified.is_none() {
            Some("not_checked")
        } else if self.verified.as_ref().is_some_and(|v| !v.passed) {
            Some("check_failed")
        } else if self.unchanged_submission {
            Some("unchanged")
        } else {
            None
        }
    }

    /// The check that a correction under the same criteria runs again, if it was kept whole.
    pub fn kept_check(&self) -> Option<&String> {
        let ran = self.verified.as_ref().map(|v| &v.command);
        let check = self.pending_verify.as_ref().or(ran);
        check.filter(|c| !c.contains(crate::scrub::MARK))
    }

    /// About the submitted patch, not approval or the state of the user's tree.
    pub fn handoff(&self) -> Option<&'static str> {
        self.acceptance.as_ref()?;
        (!self.status.is_live()).then(|| self.submission_issue().unwrap_or("reviewable"))
    }

    pub fn check_satisfied(&self) -> bool {
        self.pending_verify.is_none()
            && self.verified.as_ref().is_none_or(|v| v.passed)
            && self.submission_issue().is_none()
    }

    /// Moves to `next` if [`RunStatus::allows`] it, and says whether it did.
    pub fn enter(&mut self, next: RunStatus) -> bool {
        let allowed = self.status.allows(next);
        if allowed {
            self.status = next;
        } else {
            eprintln!(
                "oms: run {} cannot go from {:?} to {next:?}",
                self.id, self.status
            );
        }
        allowed
    }

    /// Sets a remote job's status to what its computer says now, past the table:
    /// its end is only what was last read there, and a later reading can take it
    /// back, as when Slurm requeues a job. Only for action `remote`.
    pub fn revise(&mut self, next: RunStatus) {
        debug_assert_eq!(self.action, Action::Remote);
        self.status = next;
    }
}

/// How far an instruction got. Nothing claims more than the provider showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Kept for the run's prompt, which has not been sent yet.
    Queued,
    /// Written into the run's prompt when its worker started.
    InPrompt,
    /// Written to the worker's input; it has not shown that it read it.
    Sent,
    /// The worker said it took it in for a turn; not that the turn used it.
    Acknowledged,
    /// This run cannot take it now; `why` says what to do instead.
    Rejected,
    /// The provider takes no instruction during a run.
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instruction {
    /// The caller's key, or OMS's own: the same key is delivered once.
    pub key: String,
    /// Bounded display text. A complete queued instruction can resume after a reset.
    pub text: String,
    /// Tells the whole text apart from another under the same key.
    #[serde(default)]
    pub digest: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replayable: bool,
    pub delivery: Delivery,
    pub at: i64,
}

impl Instruction {
    /// FNV-1a, which stays the same across builds, unlike the standard hasher.
    pub fn digest(text: &str) -> String {
        let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        format!("{hash:016x}")
    }
}

/// One entry of a run's event log, `runs/<id>/events.jsonl`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskEvent {
    pub seq: u64,
    pub at: i64,
    #[serde(flatten)]
    pub what: Happened,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Happened {
    /// `from` is absent for the first. An ended run carries how it ended, so
    /// that recovery can finish a record whose last save was lost.
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<RunStatus>,
        to: RunStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<Failure>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
    /// What it was doing; at most one every few seconds.
    Activity {
        text: String,
    },
    Instruction {
        key: String,
        delivery: Delivery,
    },
    /// What a core that took over found, and what it concluded from it.
    Recovered {
        facts: Vec<String>,
    },
    /// Later activity and instructions were left out: the log reached its size.
    Truncated,
}

#[cfg(test)]
mod tests {
    use super::RunStatus::{self, *};

    #[test]
    fn an_empty_attempt_does_not_poison_the_reported_subtotal() {
        let empty = super::Usage {
            input_incomplete: true,
            output_incomplete: true,
            ..Default::default()
        };
        let known = super::Usage {
            input_tokens: 10,
            output_tokens: 5,
            ..Default::default()
        };
        for (mut first, next) in [(empty.clone(), known.clone()), (known.clone(), empty)] {
            first.add(&next);
            assert_eq!(first, known);
        }
    }

    #[test]
    fn usage_add_bounds_untrusted_counts() {
        let mut usage = super::Usage {
            input_tokens: u64::MAX,
            output_tokens: u64::MAX,
            cached_tokens: 4,
            credits: Some(f64::MAX),
            ..Default::default()
        };
        usage.add(&super::Usage {
            input_tokens: 2,
            output_tokens: 3,
            cached_tokens: 5,
            credits: Some(f64::MAX),
            ..Default::default()
        });
        assert_eq!(usage.input_tokens, u64::MAX);
        assert_eq!(usage.output_tokens, u64::MAX);
        assert!(usage.input_incomplete && usage.output_incomplete);
        assert_eq!(usage.cached_tokens, 4);
        assert_eq!(usage.cached_tokens_known, Some(false));
        assert_eq!(usage.cached_read_tokens(), None);
        assert_eq!(usage.credits, Some(f64::MAX));
        usage.credits = Some(2.0);
        usage.add(&super::Usage {
            input_tokens: 1,
            cached_tokens: 1,
            credits: Some(-1.0),
            ..Default::default()
        });
        assert_eq!(usage.cached_tokens, 5);
        assert_eq!(usage.cached_tokens_known, Some(false));
        assert_eq!(usage.cached_read_tokens(), None);
        assert_eq!(usage.credits, Some(2.0));

        // An impossible read must not make room for a write when it
        // happens to be the first event folded into an attempt subtotal.
        let good = super::Usage {
            input_tokens: 10,
            cached_tokens: 4,
            cache_write_tokens: Some(2),
            ..Default::default()
        };
        for write in [0, 1] {
            let bad = super::Usage {
                cached_tokens: 11,
                cache_write_tokens: Some(write),
                ..good.clone()
            };
            for events in [[bad.clone(), good.clone()], [good.clone(), bad]] {
                let mut total = None;
                for event in events {
                    super::Usage::record(&mut total, event);
                }
                let total = total.unwrap();
                assert_eq!(total.input_tokens, 20);
                assert_eq!(total.cached_read_tokens(), None);
                assert_eq!(total.cache_write_tokens, None);
            }
        }

        for reads in [false, true] {
            let mut huge = super::Usage {
                input_tokens: u64::MAX,
                cached_tokens: if reads { u64::MAX } else { 0 },
                cache_write_tokens: (!reads).then_some(u64::MAX),
                ..Default::default()
            };
            huge.add(&huge.clone());
            assert!(huge.input_incomplete);
            assert_eq!(huge.cached_read_tokens(), None);
            assert_eq!(huge.cache_write_tokens, None);
        }
    }

    #[test]
    fn usage_cache_telemetry_distinguishes_missing_explicit_zero_and_partial() {
        // Historical JSON without optional cache indicators keeps positive reads known and 0 unknown.
        let legacy_pos: super::Usage =
            serde_json::from_str(r#"{"input_tokens":10,"output_tokens":5,"cached_tokens":4}"#)
                .unwrap();
        assert_eq!(legacy_pos.cached_tokens_known, None);
        assert_eq!(legacy_pos.cache_write_tokens, None);
        assert_eq!(legacy_pos.cached_read_tokens(), Some(4));

        let legacy_zero: super::Usage =
            serde_json::from_str(r#"{"input_tokens":10,"output_tokens":5,"cached_tokens":0}"#)
                .unwrap();
        assert_eq!(legacy_zero.cached_tokens_known, None);
        assert_eq!(legacy_zero.cached_read_tokens(), None);
        assert_eq!(
            serde_json::to_value(&legacy_zero).unwrap(),
            serde_json::json!({"input_tokens": 10, "output_tokens": 5, "cached_tokens": 0})
        );

        // Explicit zero roundtrips and stays distinct from missing.
        let explicit_zero = super::Usage {
            input_tokens: 10,
            output_tokens: 5,
            cached_tokens: 0,
            cached_tokens_known: Some(true),
            cache_write_tokens: Some(0),
            ..Default::default()
        };
        let encoded = serde_json::to_value(&explicit_zero).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({
                "input_tokens": 10,
                "output_tokens": 5,
                "cached_tokens": 0,
                "cached_tokens_known": true,
                "cache_write_tokens": 0,
            })
        );
        let decoded: super::Usage = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, explicit_zero);
        assert_eq!(decoded.cached_read_tokens(), Some(0));

        let mut first = None;
        super::Usage::record(&mut first, explicit_zero.clone());
        let mut from_default = first.unwrap();
        assert_eq!(from_default, explicit_zero);

        // Combining two known events sums both read and write counts.
        let known_pos = super::Usage {
            input_tokens: 20,
            output_tokens: 3,
            cached_tokens: 6,
            cached_tokens_known: Some(true),
            cache_write_tokens: Some(4),
            ..Default::default()
        };
        from_default.add(&known_pos);
        assert_eq!(from_default.input_tokens, 30);
        assert_eq!(from_default.cached_tokens, 6);
        assert_eq!(from_default.cached_tokens_known, Some(true));
        assert_eq!(from_default.cached_read_tokens(), Some(6));
        assert_eq!(from_default.cache_write_tokens, Some(4));

        // Combining known with missing must not produce a false known total.
        let missing = super::Usage {
            input_tokens: 8,
            output_tokens: 2,
            ..Default::default()
        };
        let mut zero_then_missing = explicit_zero.clone();
        zero_then_missing.add(&missing);
        assert_eq!(zero_then_missing.cached_tokens, 0);
        assert_eq!(zero_then_missing.cached_tokens_known, None);
        assert_eq!(zero_then_missing.cached_read_tokens(), None);
        assert_eq!(zero_then_missing.cache_write_tokens, None);

        let mut missing_then_zero = missing.clone();
        missing_then_zero.add(&explicit_zero);
        assert_eq!(missing_then_zero.cached_tokens, 0);
        assert_eq!(missing_then_zero.cached_tokens_known, None);
        assert_eq!(missing_then_zero.cached_read_tokens(), None);
        assert_eq!(missing_then_zero.cache_write_tokens, None);

        let mut pos_then_missing = known_pos.clone();
        pos_then_missing.add(&missing);
        assert_eq!(pos_then_missing.cached_tokens, 6);
        assert_eq!(pos_then_missing.cached_tokens_known, Some(false));
        assert_eq!(pos_then_missing.cached_read_tokens(), None);
        assert_eq!(pos_then_missing.cache_write_tokens, None);

        for reports in [
            [super::Usage::default(), known_pos.clone()],
            [known_pos.clone(), super::Usage::default()],
        ] {
            let mut total = None;
            for event in reports {
                super::Usage::record(&mut total, event);
            }
            let total = total.unwrap();
            assert_eq!(
                (total.cached_read_tokens(), total.cache_write_tokens),
                (None, None)
            );
        }
        let mut missing_then_pos = missing;
        missing_then_pos.add(&known_pos);
        assert_eq!(missing_then_pos.cached_tokens, 6);
        assert_eq!(missing_then_pos.cached_tokens_known, Some(false));
        assert_eq!(missing_then_pos.cached_read_tokens(), None);
        assert_eq!(missing_then_pos.cache_write_tokens, None);
    }

    #[test]
    fn a_record_written_before_candidates_existed_still_loads() {
        // Nor does the name of a removed backend stand in the way.
        let old = r#"{"id":"r1","backend":"pi-subagents","action":"ask","mode":"read_only","task":"t","cwd":"/w",
            "status":"succeeded","created_at":1,"summary":"","findings":[],"evidence":[],
            "changed_files":[],"route":["chosen"],"attempts":[]}"#;
        let run: super::RunRecord = serde_json::from_str(old).unwrap();
        assert!(run.candidates.is_empty());
        assert_eq!(run.route, ["chosen"]);
        assert!(!serde_json::to_string(&run).unwrap().contains("backend"));
    }

    #[test]
    fn every_transition_is_decided_in_one_table() {
        const ALL: [RunStatus; 10] = [
            Queued,
            Waiting,
            Starting,
            Running,
            Succeeded,
            Failed,
            TimedOut,
            Cancelled,
            Interrupted,
            Orphaned,
        ];
        // The live moves besides ending, staying and being orphaned.
        let moves = [
            (Queued, Waiting),
            (Queued, Starting),
            (Queued, Running),
            (Waiting, Queued),
            (Waiting, Starting),
            (Starting, Running),
            (Starting, Waiting),
            (Running, Starting),
            (Running, Waiting),
        ];
        for from in ALL {
            for to in ALL {
                let want = from == to
                    || match (from.is_live(), to.is_live()) {
                        (false, _) => false,
                        (true, false) => true,
                        _ if from == Orphaned => false,
                        _ => to == Orphaned || moves.contains(&(from, to)),
                    };
                assert_eq!(from.allows(to), want, "{from:?} -> {to:?}");
            }
        }
    }
}
