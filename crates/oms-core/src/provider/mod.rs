//! One file per official agent CLI: how to probe it, how to start a worker and
//! how to read its event stream. Adding a provider touches only this directory.
use crate::{
    billing,
    config::{Config, Login, Paths},
    process::{self, Spec},
    quota::Quota,
    types::{Failure, FailureKind, Mode, Result, Usage},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

mod agy;
mod caps;
mod claude;
mod codex;
mod kiro;
pub mod pi;

pub use caps::{Capabilities, Capability, Support};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Codex,
    Claude,
    Agy,
    Kiro,
    Pi,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    Subscription,
    Metered,
    #[default]
    Unknown,
    /// An endpoint on this computer or on one the user named: nobody bills it.
    Local,
}

/// Where a model computes.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    /// The vendor's or a service's servers.
    Cloud,
    /// This computer.
    Local,
    /// Another computer the user named in `own_hosts`.
    Remote,
}

/// Where a provider stands before a run. Whether more than the plan can be spent
/// is a separate question; see [`crate::quota::Overage`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// A plan login with a current reading below its limit.
    Available,
    /// A plan login; the last reading is too old to say what is left.
    QuotaStale,
    /// A plan login that shows no limits.
    QuotaUnknown,
    Exhausted,
    Metered,
    /// No login, or one that cannot be tied to a plan.
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Auth {
    Ok,
    Required,
    #[default]
    Unknown,
}

/// Observations from successful runs, never inferred from a catalog listing.
/// Rebuilt from run records for this exact route; not part of cached catalogs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub(crate) struct Observed {
    pub ran: i64,
    /// The last run whose result was not turned down.
    pub kept: Option<i64>,
    pub tools: Option<i64>,
    pub wrote: Option<i64>,
    pub checked_patch: Option<i64>,
    pub reviewed: Option<i64>,
    pub verified: Option<i64>,
}

impl Observed {
    pub(crate) fn record(&mut self, run: &crate::types::RunRecord, end: i64) {
        use crate::types::{Action, Verdict};
        // A result that was turned down shows no skill, only that it can call tools.
        let good = run.verdict != Some(Verdict::Rejected);
        let at = |shown: bool| shown.then_some(end);
        let (tools, write) = (run.tools > 0, run.patch.is_some());
        *self = self.latest(Self {
            ran: end,
            kept: at(good),
            tools: at(tools),
            wrote: at(write),
            checked_patch: at(good && write && run.verified.as_ref().is_some_and(|v| v.passed)),
            reviewed: at(good && tools && run.action == Action::Review),
            verified: at(good && tools && run.action == Action::Verify),
        });
    }

    /// The later time of each.
    pub(crate) fn latest(self, other: Self) -> Self {
        Self {
            ran: self.ran.max(other.ran),
            kept: self.kept.max(other.kept),
            tools: self.tools.max(other.tools),
            wrote: self.wrote.max(other.wrote),
            checked_patch: self.checked_patch.max(other.checked_patch),
            reviewed: self.reviewed.max(other.reviewed),
            verified: self.verified.max(other.verified),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    #[serde(skip)]
    pub(crate) observed: Observed,
    /// A newer release on the maker's own route. Never persist this comparison.
    #[serde(skip)]
    pub(crate) behind_origin: bool,
    pub id: String,
    /// Version advertised for a floating selector, not proof of what a run served.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_version: Option<String>,
    /// Empty when the provider does not say.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    pub quota_group: Option<String>,
    /// Tokens, where the catalog says so.
    pub context_window: Option<u64>,
    /// Who made the model, the same through every route to it; unknown stays empty.
    #[serde(default)]
    pub vendor: Option<String>,
    /// Who pays for it, where an account reaches models that are paid for in more than
    /// one way, as Pi does. Empty for the account's own billing.
    #[serde(default)]
    pub billing: Option<Billing>,
    #[serde(default)]
    pub execution_location: Option<Location>,
    /// When a run of this account on this model last succeeded, from the run records.
    #[serde(default)]
    pub last_verified_at: Option<i64>,
    /// For a model on a computer of the user's: the address its server answers at,
    /// without a user name or password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// For a model on a computer of the user's: whether its server listed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<Health>,
}

/// What `GET {endpoint}/models` said about a model; no model is called.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub up: bool,
    /// Why it is down, such as `connection refused`, or what it listed instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub checked_at: i64,
}

impl ModelInfo {
    /// Ownership is not locality: `own_hosts` may be across a network.
    pub fn on_this_host(&self) -> bool {
        self.billing == Some(Billing::Local)
            && self.execution_location == Some(Location::Local)
            && self.endpoint.is_some()
    }

    /// Only observable configuration. This cannot detect a server silently
    /// replacing the weights behind an otherwise identical catalog entry. An update of the
    /// CLI is no other model: what the model did before stays its evidence.
    pub(crate) fn local_config(&self) -> Option<String> {
        let endpoint = self.endpoint.as_deref()?;
        let context = self
            .context_window
            .map(|n| n.to_string())
            .unwrap_or_default();
        Some(crate::cache::name(
            "local-config",
            &[
                endpoint,
                &self.id,
                &context,
                &self.efforts.join(","),
                self.default_effort.as_deref().unwrap_or_default(),
            ],
        ))
    }

    pub fn named(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            vendor: vendor(&id).map(Into::into),
            id,
            ..Self::default()
        }
    }
}

/// The vendor behind a harness, provider or model id, to tell opinions apart and to
/// group the routes to one model.
pub fn vendor(id: &str) -> Option<&'static str> {
    let id = id.to_ascii_lowercase();
    let named = |words: &[&str]| words.iter().any(|w| id.contains(w));
    match () {
        () if named(&["openai", "codex", "gpt"]) => Some("openai"),
        () if named(&["anthropic", "claude"]) => Some("anthropic"),
        () if named(&["google", "agy", "gemini"]) => Some("google"),
        () => None,
    }
}

/// A login label is not evidence of which vendor served a model. Only the
/// built-in single-vendor CLIs can stand in for a missing model name.
pub fn vendor_of(run: &crate::types::RunRecord) -> Option<&'static str> {
    let model = run.served_model.as_deref().or(run.model.as_deref());
    model.and_then(vendor).or(match run.provider.as_deref() {
        Some("codex") => Some("openai"),
        Some("claude") => Some("anthropic"),
        _ => None,
    })
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Status {
    /// The account, which for a CLI's own login is the provider.
    pub id: String,
    /// The CLI behind it.
    pub provider: String,
    pub vendor: String,
    pub transport: String,
    pub program: Option<PathBuf>,
    pub version: Option<String>,
    pub auth: Auth,
    pub auth_method: Option<String>,
    pub plan: Option<String>,
    /// Tells two accounts apart without naming either.
    pub account: Option<String>,
    pub billing: Billing,
    /// What the login and the limits allow now, for the model with most left.
    pub state: State,
    pub models: Vec<ModelInfo>,
    pub models_source: String,
    pub quota: Option<Quota>,
    pub capabilities: Capabilities,
    /// The bwrap that the probe found to confine write runs, for a CLI that has
    /// no sandbox of its own.
    #[serde(default)]
    pub sandbox: Option<PathBuf>,
    pub notes: Vec<String>,
    pub checked_at: i64,
    /// When this process read it, to the instant; `checked_at` counts whole seconds.
    #[serde(skip)]
    pub read: Option<std::time::Instant>,
    /// Why the limits could not be read, where asking for them failed; not where the
    /// provider has none to report.
    #[serde(skip)]
    pub unread: Option<String>,
}

impl Status {
    pub fn new(id: &str, vendor: &str) -> Self {
        Self {
            id: id.into(),
            provider: id.into(),
            vendor: vendor.into(),
            transport: "official_cli".into(),
            models_source: "unknown".into(),
            checked_at: crate::now(),
            ..Self::default()
        }
    }
    pub fn installed(&self) -> bool {
        self.program.is_some()
    }
    /// A reading kept after one that failed.
    pub fn standing_in(&self) -> bool {
        self.quota.as_ref().is_some_and(|q| q.kept)
    }
    /// The note for limits that could not be read, kept to tell a failure from none.
    pub fn unread(&mut self, why: String) {
        self.notes.push(why.clone());
        self.unread = Some(why);
    }
}

/// A run after routing: everything an adapter needs to build its command.
pub struct Job<'a> {
    pub prompt: &'a str,
    pub model: &'a ModelInfo,
    pub effort: Option<&'a str>,
    pub mode: Mode,
    pub resume: Option<&'a str>,
    pub cfg: &'a Config,
    pub paths: &'a Paths,
    /// Where the worker starts: the repository, or in a write run its copy.
    pub cwd: &'a Path,
    /// The disposable copy of a write run.
    pub copy: Option<&'a Path>,
    /// The bwrap that confines a write run, from the probe.
    pub sandbox: Option<&'a Path>,
}

pub struct Command {
    pub args: Vec<OsString>,
    pub stdin: Vec<u8>,
    /// Added to the worker's environment.
    pub env: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Session(String),
    Served(String),
    /// Assistant text so far; the last one stands in when a run is cut short.
    Text(String),
    ContextInput(u64),
    ContextWindow(String, u64),
    /// Phase only. Never include a provider's reasoning payload.
    Thinking,
    /// A streamed fragment of the current text.
    Delta(String),
    Tool {
        name: String,
        detail: String,
        failed: bool,
    },
    /// Transient correlation only: never persist a provider's tool-use ID.
    AgentTool {
        key: String,
        launch: bool,
        name: String,
        detail: String,
    },
    /// A terminal model step in a CLI whose final counters span the conversation.
    StepUsage(Option<u64>, Usage),
    Usage(Usage),
    /// The account is now paying beyond its plan.
    Overage,
    /// The worker received the instruction with this id.
    Received(String),
    /// The worker could not queue this instruction. Other work may still finish.
    Declined(String),
    /// The account's usage limit refused a request; it resets at these Unix seconds.
    Resets(i64),
    /// The provider's own end marker, with the final text when it carries one.
    Done(Option<String>),
    Error(Failure),
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Codex, Kind::Claude, Kind::Agy, Kind::Kiro, Kind::Pi];

    pub fn id(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Agy => "agy",
            Self::Kiro => "kiro",
            Self::Pi => "pi",
        }
    }
    /// The longest one reading may take, all its questions together. Kiro's `/usage`
    /// opens a chat, which takes longer while the computer is busy.
    pub fn probe_limit(self) -> std::time::Duration {
        // For tests that wait for CLIs that never answer.
        let set = std::env::var("OMS_PROBE_SECS")
            .ok()
            .and_then(|s| s.parse::<u64>().ok());
        std::time::Duration::from_secs(
            set.map(|s| s.clamp(1, 60))
                .unwrap_or(if self == Self::Kiro { 25 } else { 15 }),
        )
    }
    /// Whether its limits say if credits pay beyond the plan; agy and Kiro never do.
    pub fn reports_overage(self) -> bool {
        matches!(self, Self::Codex | Self::Claude)
    }
    /// The longest a reading may take: two tries.
    pub fn read_limit(self) -> std::time::Duration {
        2 * self.probe_limit() + std::time::Duration::from_millis(500)
    }
    fn program(self) -> &'static str {
        match self {
            Self::Kiro => "kiro-cli",
            other => other.id(),
        }
    }
    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == id)
    }
    /// Kiro and Pi serve many vendors; there the model id tells which.
    pub fn vendor(self) -> &'static str {
        match self {
            Self::Codex => "openai",
            Self::Claude => "anthropic",
            Self::Agy => "google",
            Self::Kiro | Self::Pi => "multiple",
        }
    }

    pub fn command(self, job: &Job<'_>) -> Command {
        match self {
            Self::Codex => codex::command(job),
            Self::Claude => claude::command(job, false),
            Self::Agy => agy::command(job),
            Self::Kiro => kiro::command(job),
            Self::Pi => pi::command(job),
        }
    }

    pub(crate) fn chat_command(self, job: &Job<'_>) -> Command {
        match self {
            Self::Claude => claude::command(job, true),
            _ => self.command(job),
        }
    }

    pub(crate) fn project_chat_command(self, job: &Job<'_>) -> Option<Command> {
        match self {
            Self::Claude => Some(claude::project_chat(job)),
            Self::Codex => Some(codex::project_chat(job)),
            Self::Agy => Some(agy::project_chat(job)),
            _ => None,
        }
    }

    /// Another instruction for a working process, in the form it reads from
    /// stdin, carrying `id` where the CLI reports receipt. None for a CLI that
    /// reads one task, or a message only after it has ended the turn before; that
    /// is no more than a follow-up.
    pub fn message(self, text: &str, id: &str) -> Option<Vec<u8>> {
        match self {
            Self::Claude => Some(claude::message(text, Some(id))),
            Self::Pi => Some(pi::message("steer", text, id)),
            _ => None,
        }
    }

    /// Events of one stdout line. Unknown shapes yield nothing, so a newer CLI
    /// that adds event types keeps working.
    pub fn events(self, row: &Value) -> Vec<Event> {
        match self {
            Self::Codex => codex::events(row),
            Self::Claude => claude::events(row),
            Self::Agy => agy::events(row),
            Self::Kiro => kiro::events(row),
            Self::Pi => pi::events(row),
        }
    }

    /// Decides where this CLI keeps its login. agy and Kiro have no variable of
    /// their own for that; `docs/providers.md` says what else moves with it.
    pub fn home_env(self) -> &'static str {
        match self {
            Self::Codex => "CODEX_HOME",
            Self::Claude => "CLAUDE_CONFIG_DIR",
            Self::Pi => "PI_CODING_AGENT_DIR",
            Self::Agy => "HOME",
            Self::Kiro => "XDG_DATA_HOME",
        }
    }
    /// The variable this CLI takes a key from. Pi has one for each provider.
    pub fn key_env(self) -> Option<&'static str> {
        match self {
            Self::Codex => Some("CODEX_API_KEY"),
            Self::Claude => Some("ANTHROPIC_API_KEY"),
            Self::Kiro => Some("KIRO_API_KEY"),
            Self::Agy | Self::Pi => None,
        }
    }
    fn login_words(self) -> &'static str {
        match self {
            Self::Claude => "auth login",
            Self::Pi => "auth login PROVIDER",
            _ => "login",
        }
    }
    pub fn find(self, cfg: &Config) -> Option<PathBuf> {
        find_program(cfg.provider(self.id()).program, self.program())
    }

    /// Only the limits, for a look during a run. None when they cannot be read
    /// or this provider tells a run about them itself.
    pub async fn limits(
        login: &Login,
        cfg: &Config,
        paths: &Paths,
        program: &Path,
    ) -> Option<Quota> {
        let probe = Probe {
            login,
            cfg,
            paths,
            program: program.into(),
        };
        match login.kind {
            Self::Codex => codex::limits(&probe).await,
            _ => None,
        }
    }

    /// Reads installation, login, catalog and quota. Never calls a model.
    pub async fn probe(login: &Login, cfg: &Config, paths: &Paths) -> Status {
        let kind = login.kind;
        let mut status = Status {
            provider: kind.id().into(),
            capabilities: Capabilities::of(kind),
            ..Status::new(&login.id, kind.vendor())
        };
        // The user's word counts even where the CLI cannot be asked.
        let marked = login.account.metered;
        if marked {
            status.billing = Billing::Metered;
        }
        let Some(program) = kind.find(cfg) else {
            status.notes.push("not installed".into());
            status.capabilities.unavailable();
            return status;
        };
        status.program = Some(program.clone());
        if let Some(name) = &login.account.key_env
            && std::env::var_os(name).is_none_or(|key| key.is_empty())
        {
            status.auth = Auth::Required;
            status.notes.push(format!("{name} is not set"));
            status.capabilities.unavailable();
            return status;
        }
        let probe = Probe {
            login,
            cfg,
            paths,
            program,
        };
        status.version = probe
            .text(&["--version"])
            .await
            .ok()
            .and_then(|t| t.lines().next().map(|l| l.trim().to_string()));
        match kind {
            Self::Codex => codex::probe(&probe, &mut status).await,
            Self::Claude => claude::probe(&probe, &mut status).await,
            Self::Agy => agy::probe(&probe, &mut status).await,
            Self::Kiro => kiro::probe(&probe, &mut status).await,
            Self::Pi => pi::probe(&probe, &mut status).await,
        }
        // A CLI of one vendor runs that vendor's models on its servers, unless the id says otherwise.
        for model in &mut status.models {
            // AGY is a Google login, not proof an unrecognised model is Google's.
            if model.vendor.is_none() && matches!(kind, Self::Codex | Self::Claude) {
                model.vendor = Some(kind.vendor().into());
            }
            if kind != Self::Pi {
                model.execution_location = Some(Location::Cloud);
            }
        }
        // `pass_env` can hand a CLI's own login a key as well. Codex answers for
        // the login then, but runs on the key.
        let key = kind.key_env().is_some_and(|key| {
            let env = probe.spec(&[]).env;
            env.iter().any(|(name, v)| name == key && !v.is_empty())
        });
        // Whatever the CLI says: only a login can count as a subscription. A key
        // account stays paid when its probe failed; the key is what is used.
        let keyed = login.account.key_env.is_some() && status.auth != Auth::Required;
        if marked || keyed || key && status.auth == Auth::Ok {
            status.billing = Billing::Metered;
        }
        if status.auth == Auth::Required {
            status.capabilities.unavailable();
        }
        if login.own() && login.account.key_env.is_none() && status.auth == Auth::Required {
            let (id, how) = (&login.id, kind.login_words());
            status.notes.push(format!("to log in: oms cli {id} {how}"));
        }
        status.checked_at = crate::now();
        status
    }
}

pub fn find_program(configured: Option<PathBuf>, name: &str) -> Option<PathBuf> {
    if let Some(path) = configured {
        return is_executable(&path).then_some(path);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub struct Probe<'a> {
    pub login: &'a Login,
    pub cfg: &'a Config,
    pub paths: &'a Paths,
    pub program: PathBuf,
}

impl Probe<'_> {
    pub fn spec(&self, args: &[&str]) -> Spec {
        Spec {
            program: self.program.clone(),
            args: args.iter().map(OsString::from).collect(),
            env: billing::worker_env(self.cfg, self.login, process::own_env().into_iter()),
            merged: false,
            // A neutral directory, so no project settings apply.
            cwd: self.paths.state.clone(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: Duration::from_secs(25),
        }
    }
    pub async fn text(&self, args: &[&str]) -> Result<String> {
        let (code, out, err) = process::capture(self.spec(args)).await?;
        if code == 0 {
            Ok(out)
        } else {
            let why = if err.trim().is_empty() { &out } else { &err };
            Err(classify(why, code))
        }
    }
    pub async fn json(&self, args: &[&str]) -> Result<Value> {
        let text = self.text(args).await?;
        serde_json::from_str(&text)
            .map_err(|e| Failure::new(FailureKind::MalformedOutput, e.to_string()))
    }
    /// Sends `input` to a CLI that keeps talking and collects `N` replies.
    /// `pick` turns an output row into the reply's position and body.
    pub async fn ask<const N: usize>(
        &self,
        args: &[&str],
        input: &str,
        pick: impl Fn(&Value) -> Option<(usize, Value)>,
    ) -> Result<[Value; N]> {
        let mut spec = self.spec(args);
        (spec.hold_stdin, spec.stdin) = (true, input.into());
        let (_keep, cancel) = tokio::sync::watch::channel(false);
        let mut replies = [const { None::<Value> }; N];
        let mut helper = None;
        let exit = process::run(
            spec,
            cancel,
            |id| helper = Some(process::Helper::new(&id)),
            |line| {
                if let Ok(row) = serde_json::from_str::<Value>(line)
                    && let Some((at, body)) = pick(&row)
                    && let Some(slot) = replies.get_mut(at)
                {
                    *slot = Some(body);
                }
                replies.iter().any(Option::is_none)
            },
        )
        .await?;
        drop(helper);
        if replies.iter().any(Option::is_none) {
            return Err(classify(&exit.stderr, 1));
        }
        Ok(replies.map(Option::unwrap_or_default))
    }
}

/// A short stand-in for an account id, which itself is never kept.
pub fn fingerprint(id: &str) -> Option<String> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    id.hash(&mut hasher);
    (!id.is_empty()).then(|| format!("{:08x}", hasher.finish() as u32))
}

/// Sorts a provider's diagnostic text. The text itself is always kept, so a
/// wrong or missing class still leaves the reader the real message.
pub fn classify(text: &str, code: i32) -> Failure {
    use FailureKind::*;
    const RULES: &[(FailureKind, &[&str])] = &[
        // The provider declined the content; asking another one is not our call.
        (PermissionDenied, &["flagged for", "usage polic"]),
        (
            UnsupportedModel,
            &[
                "invalid model",
                "unknown model",
                "model_not_found",
                "not recognized as a known model",
                "model is not supported",
                "issue with the selected model",
            ],
        ),
        (
            QuotaExhausted,
            &[
                "usage limit",
                "quota",
                "resource_exhausted",
                "limit reached",
                "hit your limit",
                "credits_required",
                "out of credits",
            ],
        ),
        (
            RateLimited,
            &[
                "rate limit",
                "rate_limit",
                "too many requests",
                "status 429",
                "overloaded",
            ],
        ),
        (
            AuthRequired,
            &[
                "not logged in",
                "please run /login",
                "log in",
                "sign in",
                "signing in",
                "refresh token",
                "unauthorized",
                "authentication",
                "invalid api key",
                "api key not valid",
                "token expired",
                "status 401",
            ],
        ),
        (
            PermissionDenied,
            &[
                "permission denied",
                "not permitted",
                "forbidden",
                "status 403",
            ],
        ),
        (
            TransportError,
            &[
                "stream disconnected",
                "connection",
                "network",
                "econnre",
                "enotfound",
                "etimedout",
                "bad gateway",
                "service unavailable",
                "internal server error",
            ],
        ),
    ];
    let lower = text.to_lowercase();
    let kind = RULES
        .iter()
        .find(|(_, words)| words.iter().any(|w| lower.contains(w)))
        .map_or(
            if code == 0 { Unknown } else { ProviderCrashed },
            |(k, _)| *k,
        );
    // Cut last: half a key is no longer recognised as one.
    let text = crate::scrub::redact(text.trim());
    let message = if text.is_empty() {
        format!("exit code {code} without a message")
    } else {
        crate::scrub::tail(&text, 1200).into()
    };
    Failure::new(kind, message)
}

/// The list at a JSON pointer; none where there is no list.
pub(crate) fn rows<'a>(row: &'a Value, path: &str) -> impl Iterator<Item = &'a Value> {
    let found = row.pointer(path).and_then(Value::as_array);
    found.into_iter().flatten()
}

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Pi, Claude and AGY report prompt cache tokens outside their input field.
/// Keep a lower bound for admission even if the full sum is not representable.
fn separate_cache(
    input: Option<u64>,
    output: Option<u64>,
    read: Option<&Value>,
    write: Option<&Value>,
) -> Usage {
    // Older providers omit optional cache fields. An explicitly invalid
    // counter, however, cannot be folded into the input as zero.
    let malformed = [read, write].into_iter().flatten().any(|v| !v.is_u64());
    let read = read.and_then(Value::as_u64);
    let write = write.and_then(Value::as_u64);
    let total = u128::from(input.unwrap_or_default())
        + u128::from(read.unwrap_or_default())
        + u128::from(write.unwrap_or_default());
    Usage {
        input_tokens: u64::try_from(total).unwrap_or(u64::MAX),
        output_tokens: output.unwrap_or_default(),
        input_incomplete: malformed || input.is_none() || total > u128::from(u64::MAX),
        output_incomplete: output.is_none(),
        cached_tokens: read.unwrap_or_default(),
        cached_tokens_known: read.map(|_| true),
        cache_write_tokens: write,
        ..Usage::default()
    }
}

fn maybe_count(row: &Value, key: &str) -> Option<u64> {
    row.get(key).and_then(Value::as_u64)
}

/// The most telling argument of a tool call, for one-line activity display.
fn brief(input: &Value) -> String {
    const KEYS: &[&str] = &[
        "command",
        "CommandLine",
        "file_path",
        "path",
        "Path",
        "pattern",
        "query",
        "url",
    ];
    let value = KEYS
        .iter()
        .find_map(|k| input.get(k).and_then(Value::as_str))
        .unwrap_or_default();
    let line = value.lines().next().unwrap_or_default();
    // Cut last: half a key is no longer recognised as one.
    crate::scrub::head(&crate::scrub::redact(line), 160).to_string()
}

/// Read-only MCP client registration status for `oms doctor`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpClientCheck {
    pub id: &'static str,
    pub installed: bool,
    pub configured: bool,
}

fn read_config_capped(path: &Path) -> Option<String> {
    use std::io::Read;
    const LIMIT: u64 = 2 * 1024 * 1024;
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > LIMIT {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn is_oms_mcp_command(command: &str, args: &[&str]) -> bool {
    Path::new(command).file_name().and_then(|s| s.to_str()) == Some("oms")
        && args.first().copied() == Some("mcp")
}

fn json_has_oms_mcp(path: &Path) -> bool {
    let Some(text) = read_config_capped(path) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    let Some(servers) = val.get("mcpServers").and_then(Value::as_object) else {
        return false;
    };
    servers.values().any(|entry| {
        let Some(command) = entry.get("command").and_then(Value::as_str) else {
            return false;
        };
        let args: Vec<&str> = entry
            .get("args")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        is_oms_mcp_command(command, &args)
    })
}

fn toml_has_oms_mcp(path: &Path) -> bool {
    let Some(text) = read_config_capped(path) else {
        return false;
    };
    let Ok(val) = toml::from_str::<toml::Value>(&text) else {
        return false;
    };
    let Some(servers) = val.get("mcp_servers").and_then(toml::Value::as_table) else {
        return false;
    };
    servers.values().any(|entry| {
        let Some(command) = entry.get("command").and_then(toml::Value::as_str) else {
            return false;
        };
        let args: Vec<&str> = entry
            .get("args")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .collect();
        is_oms_mcp_command(command, &args)
    })
}

/// Checks whether Claude Code, Codex, and AGY have `oms mcp` registered.
/// Strictly inspects `command` and `args` only; never returns secrets or env values.
pub fn mcp_clients(home: &Path) -> Vec<McpClientCheck> {
    let mut claude_paths = Vec::new();
    if let Some(dir) = std::env::var_os(Kind::Claude.home_env())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        claude_paths.push(dir.join(".claude.json"));
        claude_paths.push(dir.join("settings.json"));
    }
    claude_paths.push(home.join(".claude.json"));
    claude_paths.push(home.join(".claude/settings.json"));

    let codex_path = std::env::var_os(Kind::Codex.home_env())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"))
        .join("config.toml");

    let agy_paths = [
        home.join(".gemini/antigravity/mcp_config.json"),
        home.join(".gemini/antigravity-cli/mcp_config.json"),
    ];

    vec![
        McpClientCheck {
            id: "claude",
            installed: find_program(None, "claude").is_some(),
            configured: claude_paths.iter().any(|p| json_has_oms_mcp(p)),
        },
        McpClientCheck {
            id: "codex",
            installed: find_program(None, "codex").is_some(),
            configured: toml_has_oms_mcp(&codex_path),
        },
        McpClientCheck {
            id: "agy",
            installed: find_program(None, "agy").is_some(),
            configured: agy_paths.iter().any(|p| json_has_oms_mcp(p)),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn malformed_usage_reports_preserve_valid_counts() {
        for (kind, row, cached, known, write) in [
            (
                Kind::Claude,
                serde_json::json!({"type":"result","subtype":"success","usage":{
                "input_tokens":u64::MAX,"cache_creation_input_tokens":1,"cache_read_input_tokens":2,"output_tokens":7}}),
                2,
                Some(true),
                Some(1),
            ),
            (
                Kind::Agy,
                serde_json::json!({"event":"result","result":{"status":"SUCCESS","usage":{
                "input_tokens":u64::MAX,"cache_read_tokens":2,"output_tokens":7}}}),
                2,
                Some(true),
                None,
            ),
            (
                Kind::Pi,
                serde_json::json!({"type":"message_end","message":{"role":"assistant","usage":{
                "input":u64::MAX,"cacheWrite":1,"cacheRead":2,"output":7}}}),
                2,
                Some(true),
                Some(1),
            ),
            (
                Kind::Codex,
                serde_json::json!({"type":"turn.completed","usage":{
                "input_tokens":-1,"cached_input_tokens":2,"output_tokens":7}}),
                0,
                None,
                None,
            ),
        ] {
            let events = kind.events(&row);
            let usage = events
                .iter()
                .find_map(|event| match event {
                    Event::Usage(usage) => Some(usage),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{kind:?} usage missing"));
            assert_eq!(
                usage.input_tokens,
                if kind == Kind::Codex { 0 } else { u64::MAX }
            );
            assert_eq!(usage.cached_tokens, cached);
            assert_eq!(usage.cached_tokens_known, known);
            assert_eq!(usage.cache_write_tokens, write);
            assert_eq!(usage.output_tokens, 7);
            assert!(usage.input_incomplete && !usage.output_incomplete);
        }
    }

    #[test]
    fn provider_cache_telemetry_handles_missing_zero_positive_and_invalid() {
        let fields = |kind: Kind, row: Value| {
            let usages: Vec<_> = kind
                .events(&row)
                .into_iter()
                .filter_map(|e| match e {
                    Event::Usage(u) => Some(u),
                    _ => None,
                })
                .collect();
            assert_eq!(usages.len(), 1, "{kind:?} must emit one usage event");
            let u = &usages[0];
            (
                u.input_tokens,
                u.cached_tokens,
                u.cached_tokens_known,
                u.cache_write_tokens,
            )
        };

        // Claude: input_tokens is uncached; total input = input + cache_creation + cache_read.
        for (u, seen) in [
            (
                json!({"input_tokens":10,"output_tokens":3}),
                (10, 0, None, None),
            ),
            (
                json!({"input_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":3}),
                (10, 0, Some(true), Some(0)),
            ),
            (
                json!({"input_tokens":10,"cache_read_input_tokens":4,"cache_creation_input_tokens":6,"output_tokens":3}),
                (20, 4, Some(true), Some(6)),
            ),
            (
                json!({"input_tokens":10,"cache_read_input_tokens":-1,"cache_creation_input_tokens":"bad","output_tokens":3}),
                (10, 0, None, None),
            ),
        ] {
            assert_eq!(
                fields(
                    Kind::Claude,
                    json!({"type":"result","subtype":"success","usage":u})
                ),
                seen
            );
        }
        // Pi: input is uncached; total input = input + cacheWrite + cacheRead.
        for (u, seen) in [
            (json!({"input":10,"output":3}), (10, 0, None, None)),
            (
                json!({"input":10,"cacheRead":0,"cacheWrite":0,"output":3}),
                (10, 0, Some(true), Some(0)),
            ),
            (
                json!({"input":10,"cacheRead":4,"cacheWrite":6,"output":3}),
                (20, 4, Some(true), Some(6)),
            ),
            (
                json!({"input":10,"cacheRead":null,"cacheWrite":-2,"output":3}),
                (10, 0, None, None),
            ),
        ] {
            assert_eq!(
                fields(
                    Kind::Pi,
                    json!({"type":"message_end","message":{"role":"assistant","usage":u}})
                ),
                seen
            );
        }
        // Agy: input_tokens is uncached; no write field is inferred.
        for (u, seen) in [
            (
                json!({"input_tokens":10,"output_tokens":3}),
                (10, 0, None, None),
            ),
            (
                json!({"input_tokens":10,"cache_read_tokens":0,"output_tokens":3}),
                (10, 0, Some(true), None),
            ),
            (
                json!({"input_tokens":10,"cache_read_tokens":4,"output_tokens":3}),
                (14, 4, Some(true), None),
            ),
            (
                json!({"input_tokens":10,"cache_read_tokens":-1,"output_tokens":3}),
                (10, 0, None, None),
            ),
        ] {
            assert_eq!(
                fields(
                    Kind::Agy,
                    json!({"event":"result","result":{"status":"SUCCESS","usage":u}})
                ),
                seen
            );
        }
        // Codex input includes reads and writes. Reject impossible combined counts.
        for (u, seen) in [
            (
                json!({"input_tokens":10,"output_tokens":3}),
                (10, 0, None, None),
            ),
            (
                json!({"input_tokens":10,"cached_input_tokens":0,"output_tokens":3}),
                (10, 0, Some(true), None),
            ),
            (
                json!({"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}),
                (10, 4, Some(true), None),
            ),
            (
                json!({"input_tokens":10,"cached_input_tokens":4,"cache_write_input_tokens":7}),
                (10, 4, Some(true), None),
            ),
            (
                json!({"input_tokens":10,"cached_input_tokens":11,"cache_write_input_tokens":12,"output_tokens":3}),
                (10, 0, None, None),
            ),
            (
                json!({"input_tokens":10,"cached_input_tokens":"bad","cache_write_input_tokens":-1,"output_tokens":3}),
                (10, 0, None, None),
            ),
            (
                json!({"input_tokens":-1,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":3}),
                (0, 0, None, None),
            ),
        ] {
            assert_eq!(
                fields(Kind::Codex, json!({"type":"turn.completed","usage":u})),
                seen
            );
        }
    }

    #[test]
    fn malformed_credit_reports_preserve_finite_nonnegative_values() {
        let row = |values| serde_json::json!({"type":"metadata","data":{"meteringUsage":values}});
        let invalid = serde_json::json!([
            {"unit":"credit","value":-1.0},
            {"unit":"credit","value":"bad"}
        ]);
        assert!(Kind::Kiro.events(&row(invalid)).is_empty());
        let values = serde_json::json!([
            {"unit":"credit","value":f64::MAX},
            {"unit":"credit","value":f64::MAX},
            {"unit":"credit","value":-1.0}
        ]);
        assert!(matches!(
            Kind::Kiro.events(&row(values)).as_slice(),
            [Event::Usage(usage)] if usage.credits == Some(f64::MAX)
        ));
    }

    #[test]
    fn diagnostics_are_classified_and_kept() {
        for (text, kind) in [
            (
                "model no-such-model is not recognized as a known model",
                FailureKind::UnsupportedModel,
            ),
            ("You've hit your usage limit.", FailureKind::QuotaExhausted),
            (
                "HTTP status 429 Too Many Requests",
                FailureKind::RateLimited,
            ),
            (
                "Not logged in · Please run /login",
                FailureKind::AuthRequired,
            ),
            (
                "stream disconnected before completion",
                FailureKind::TransportError,
            ),
            (
                "OAuth refresh failed (401): Could not validate your refresh token.",
                FailureKind::AuthRequired,
            ),
            (
                "This content was flagged for possible risk.",
                FailureKind::PermissionDenied,
            ),
            ("segfault", FailureKind::ProviderCrashed),
        ] {
            let failure = classify(text, 1);
            assert_eq!((failure.kind, failure.message.as_str()), (kind, text));
        }
    }

    /// Every captured live stream must decode to a session, text and an end.
    #[test]
    fn captured_streams_decode() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/streams");
        for kind in Kind::ALL {
            let file = dir.join(format!("{}.jsonl", kind.id()));
            let raw = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{file:?}: {e}"));
            let events: Vec<_> = raw
                .lines()
                .flat_map(|l| kind.events(&serde_json::from_str(l).unwrap()))
                .collect();
            let has = |f: fn(&Event) -> bool| events.iter().any(f);
            assert!(has(|e| matches!(e, Event::Session(_))), "{kind:?} session");
            assert!(has(|e| matches!(e, Event::Tool { .. })), "{kind:?} tool");
            if kind == Kind::Claude {
                assert!(has(|e| matches!(e, Event::ContextInput(7176))));
                assert!(has(|e| matches!(e, Event::ContextWindow(_, 1_000_000))));
            }
            let usages: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    Event::Usage(u) => Some(u),
                    _ => None,
                })
                .collect();
            assert_eq!(usages.len(), 1, "{kind:?} single usage event");
            assert!(
                usages[0].output_tokens > 0 || usages[0].credits.is_some(),
                "{kind:?} usage"
            );
            match kind {
                Kind::Claude => assert_eq!(
                    (
                        usages[0].input_tokens,
                        usages[0].cached_tokens,
                        usages[0].cached_tokens_known,
                        usages[0].cache_write_tokens
                    ),
                    (20_925, 17_055, Some(true), Some(3_864))
                ),
                Kind::Codex => assert_eq!(
                    (
                        usages[0].input_tokens,
                        usages[0].cached_tokens,
                        usages[0].cached_tokens_known,
                        usages[0].cache_write_tokens
                    ),
                    (50_867, 41_750, Some(true), Some(0))
                ),
                Kind::Agy => assert_eq!(
                    (
                        usages[0].input_tokens,
                        usages[0].cached_tokens,
                        usages[0].cached_tokens_known,
                        usages[0].cache_write_tokens
                    ),
                    (59_736, 48_384, Some(true), None)
                ),
                Kind::Pi => assert_eq!(
                    (
                        usages[0].input_tokens,
                        usages[0].cached_tokens,
                        usages[0].cached_tokens_known,
                        usages[0].cache_write_tokens
                    ),
                    (140, 40, Some(true), Some(0))
                ),
                Kind::Kiro => assert_eq!(
                    (usages[0].cached_tokens_known, usages[0].cache_write_tokens),
                    (None, None)
                ),
            }
            assert!(
                !has(|e| matches!(e, Event::Error(_) | Event::Overage)),
                "{kind:?} error"
            );
            assert!(
                matches!(events.last(), Some(Event::Done(_))),
                "{kind:?} end"
            );
            let last = events.iter().rev().find_map(|e| match e {
                Event::Done(Some(t)) | Event::Text(t) => Some(t),
                _ => None,
            });
            assert!(last.unwrap().contains("a.txt: hello"), "{kind:?} text");
        }
    }

    #[test]
    fn project_chat_commands_keep_provider_guards() {
        let cfg = Config::default();
        let paths = crate::config::Paths {
            config: PathBuf::from("/tmp/oms-cfg"),
            state: PathBuf::from("/tmp/oms-state"),
            data: PathBuf::from("/tmp/oms-data"),
        };
        let model = ModelInfo::named("test-model");
        let job = Job {
            prompt: "check files",
            model: &model,
            effort: None,
            mode: Mode::Write,
            resume: Some("sess-1"),
            cfg: &cfg,
            paths: &paths,
            cwd: Path::new("/tmp/project"),
            copy: None,
            sandbox: None,
        };
        let args = |cmd: Command| -> Vec<String> {
            cmd.args
                .into_iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };

        let claude = args(Kind::Claude.project_chat_command(&job).unwrap());
        assert!(claude.contains(&"-p".into()));
        assert!(claude.contains(&"--strict-mcp-config".into()));
        assert!(
            claude
                .windows(2)
                .any(|w| w == ["--permission-mode", "acceptEdits"])
        );
        assert!(claude.windows(2).any(|w| w == ["--allowedTools", "Bash"]));
        assert!(!claude.contains(&"--settings".into()));
        assert!(claude.windows(2).any(|w| w == ["--resume", "sess-1"]));

        let codex = args(Kind::Codex.project_chat_command(&job).unwrap());
        assert_eq!(codex.first().map(String::as_str), Some("exec"));
        assert!(codex.contains(&"--ignore-user-config".into()));
        assert!(codex.contains(&"--ignore-rules".into()));
        assert!(
            codex
                .windows(2)
                .any(|w| w == ["--sandbox", "danger-full-access"])
        );
        assert!(
            codex
                .windows(2)
                .any(|w| w == ["-c", "approval_policy=\"never\""])
        );
        assert!(codex.windows(2).any(|w| w == ["-c", "features.apps=false"]));
        assert!(codex.windows(2).any(|w| w == ["--cd", "/tmp/project"]));
        assert!(codex.windows(2).any(|w| w == ["resume", "sess-1"]));

        let agy = args(Kind::Agy.project_chat_command(&job).unwrap());
        assert!(agy.windows(2).any(|w| w == ["--mode", "auto"]));
        assert!(!agy.contains(&"--sandbox".into()));
        let settings_idx = agy.iter().position(|a| a == "--settings").unwrap();
        let settings: Value = serde_json::from_str(&agy[settings_idx + 1]).unwrap();
        assert_eq!(settings["useG1Credits"], json!(false));
        assert_eq!(settings["permissions"]["deny"], json!(["mcp(*)"]));
        assert!(agy.windows(2).any(|w| w == ["--conversation", "sess-1"]));

        assert!(Kind::Kiro.project_chat_command(&job).is_none());
        assert!(Kind::Pi.project_chat_command(&job).is_none());
    }
}
