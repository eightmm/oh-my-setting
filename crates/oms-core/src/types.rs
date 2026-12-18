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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Ask,
    Delegate,
    Review,
    Verify,
    /// A shell command in the background; `job.start` makes these, not `agent.run`.
    Job,
}

impl Action {
    /// Verification has to build and run things, so it gets a disposable copy.
    /// A job has no copy: it works in place, as the same command would in Pi.
    pub fn default_mode(self) -> Mode {
        match self {
            Self::Verify | Self::Job => Mode::Write,
            _ => Mode::ReadOnly,
        }
    }
    pub fn default_profile(self) -> Profile {
        match self {
            Self::Review => Profile::Deep,
            _ => Profile::Balanced,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    ReadOnly,
    Write,
}

/// A hint for picking a model and effort; never a standing agent identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Profile {
    Fast,
    Balanced,
    Deep,
}

impl Profile {
    pub fn effort(self) -> &'static str {
        match self {
            Self::Fast => "low",
            Self::Balanced => "medium",
            Self::Deep => "high",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    Interrupted,
}

impl RunStatus {
    pub fn is_live(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunRequest {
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
    /// Continue the provider session of an earlier run with a follow-up task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continue_run: Option<String>,
    /// For a review: the commit or branch to compare with, or two states as
    /// `A..B`, instead of only the uncommitted changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// For a write run: a command run in its copy once the worker has finished,
    /// whose outcome marks the patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<String>,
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
    pub command: String,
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
}

/// Git snapshots at the endpoints, not a guarantee about every input read.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WorkspaceObservation {
    pub before: Option<WorkspacePoint>,
    pub after: Option<WorkspacePoint>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspacePoint {
    pub tree: String,
    pub omitted: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    /// Plan credits, for providers that report those instead of tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits: Option<f64>,
}

impl Usage {
    pub fn add(&mut self, more: &Usage) {
        self.input_tokens += more.input_tokens;
        self.output_tokens += more.output_tokens;
        self.cached_tokens += more.cached_tokens;
        if let Some(credits) = more.credits {
            *self.credits.get_or_insert(0.0) += credits;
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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub action: Action,
    pub mode: Mode,
    pub task: String,
    pub cwd: String,
    pub session: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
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
    pub finished_at: Option<i64>,
    pub activity: Option<String>,
    pub summary: String,
    pub findings: Vec<Finding>,
    pub evidence: Vec<String>,
    /// Tool calls seen. A report made without any rests on the prompt alone.
    #[serde(default)]
    pub tools: usize,
    pub changed_files: Vec<String>,
    /// Path of the patch a write run produced; nothing is applied for the caller.
    pub patch: Option<String>,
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
    pub attempts: Vec<Attempt>,
    pub provider_session: Option<String>,
    pub verdict: Option<Verdict>,
    /// For a job: its name, its exit code and, once it ended, the file with its
    /// output.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_observation: Option<WorkspaceObservation>,
    #[serde(default)]
    pub log: Option<String>,
    /// A queued run that waits for its plan to reset, until this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_at: Option<i64>,
    /// How the `verify` command of a write run ended in its copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<Verified>,
    pub owner: Option<ProcessId>,
    pub child: Option<ProcessId>,
}
