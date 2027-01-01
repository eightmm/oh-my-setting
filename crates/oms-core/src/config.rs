use crate::{
    provider::Kind,
    types::{Failure, Profile, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// XDG roots. Upgrades keep using the original store: persisted patches,
/// worktrees and the timer identity depend on its absolute path.
#[derive(Clone, Debug)]
pub struct Paths {
    pub config: PathBuf,
    pub state: PathBuf,
    /// Where the installer puts the Pi extension.
    pub data: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let base = |var: &str, fallback: &str| -> Result<PathBuf> {
            // XDG requires absolute paths; a relative value is ignored.
            let root = std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| home.as_ref().map(|h| h.join(fallback)))
                .ok_or_else(|| Failure::invalid(format!("set HOME or {var}")))?;
            Ok(root.join("oms"))
        };
        Ok(Self {
            config: base("XDG_CONFIG_HOME", ".config")?,
            state: base("XDG_STATE_HOME", ".local/state")?,
            data: base("XDG_DATA_HOME", ".local/share")?,
        })
    }
    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnExhausted {
    SwitchOrStop,
    Stop,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Billing {
    pub subscription_only: bool,
    pub allow_metered_api: bool,
    pub allow_paid_fallback: bool,
    /// Nothing that may be paid per use runs without the user's yes to that run.
    pub require_paid_confirmation: bool,
    /// How long a yes to every run on an account holds in Pi; 0 is until the session ends.
    pub paid_approval_minutes: u64,
    pub allow_credit_overage: bool,
    /// Run only where the provider shows that nothing beyond the plan can be spent.
    pub strict_no_overage: bool,
    /// Pi providers the main model may use although no plan covers them.
    pub allow_main_providers: Vec<String>,
    pub on_quota_exhausted: OnExhausted,
    /// Stop this many percent early when a provider would spend credits next.
    pub overage_margin_percent: f64,
    /// How often a run looks at limits its provider does not announce.
    pub recheck_secs: u64,
    /// Set by [`Config::never_paying`], never by a file: nothing may be paid, whatever
    /// an account says.
    #[serde(skip)]
    pub never_pay: bool,
}

impl Default for Billing {
    fn default() -> Self {
        Self {
            subscription_only: true,
            allow_metered_api: false,
            allow_paid_fallback: false,
            require_paid_confirmation: true,
            paid_approval_minutes: 0,
            allow_credit_overage: false,
            strict_no_overage: false,
            allow_main_providers: Vec::new(),
            on_quota_exhausted: OnExhausted::SwitchOrStop,
            overage_margin_percent: 2.0,
            recheck_secs: 60,
            never_pay: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_parallel_workers: usize,
    /// Over all sessions of this user.
    pub max_global_workers: usize,
    /// Over all sessions, for one provider.
    pub max_provider_workers: usize,
    pub max_nested_depth: u32,
    pub max_fallbacks: usize,
    /// Optional cumulative admission limits for one Pi request.
    pub request: RequestLimits,
    pub timeout_secs: u64,
    pub keep_runs: usize,
    /// Per command, plus up to 1 MiB of rotating tail after this prefix fills.
    pub job_head_mib: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RequestLimits {
    pub workers: Option<u64>,
    pub retries: Option<u64>,
    pub tokens: Option<u64>,
    pub seconds: Option<u64>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_parallel_workers: 3,
            max_global_workers: 6,
            max_provider_workers: 3,
            max_nested_depth: 1,
            max_fallbacks: 2,
            request: RequestLimits::default(),
            timeout_secs: 1800,
            keep_runs: 200,
            job_head_mib: 16,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Provider {
    pub enabled: Option<bool>,
    pub program: Option<PathBuf>,
    /// The CLI's own configuration directory, to use another login of yours.
    pub home: Option<PathBuf>,
    /// Model name fragments, best first, matched against the live catalog.
    pub fast: Option<Vec<String>>,
    pub scoped: Option<Vec<String>>,
    pub balanced: Option<Vec<String>>,
    pub deep: Option<Vec<String>>,
    /// Fragments that automatic routing never picks; explicit requests still may.
    pub exclude: Option<Vec<String>>,
    /// For Pi: host names of computers of yours that serve models to it, as custom
    /// providers. Nobody bills those, like those on this computer.
    pub own_hosts: Option<Vec<String>>,
}

impl Provider {
    pub fn fragments(&self, profile: Profile) -> &[String] {
        match profile {
            Profile::Fast => &self.fast,
            Profile::Scoped => &self.scoped,
            Profile::Balanced => &self.balanced,
            Profile::Deep => &self.deep,
        }
        .as_deref()
        .unwrap_or_default()
    }
}

/// Another login of a provider: a second subscription, or an API key.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Account {
    pub provider: String,
    /// Where the CLI keeps this login; one that OMS makes when left out.
    pub home: Option<PathBuf>,
    /// The variable that holds the key, never the key itself.
    pub key_env: Option<String>,
    /// The name Pi knows the key by, when `key_env` is another one.
    pub key_as: Option<String>,
    /// The one provider inside Pi that this account stands for.
    pub pi_provider: Option<String>,
    /// Allows paid use of this account, and only when it is named. Each run still
    /// needs the user's yes; see `require_paid_confirmation`.
    pub metered: bool,
}

/// One login OMS can start a worker with. Its id is what requests name; for the
/// login a CLI has by itself that is the provider's own id.
#[derive(Clone, Debug)]
pub struct Login {
    pub id: String,
    pub kind: Kind,
    pub account: Account,
}

impl Login {
    /// Whether it comes from `[accounts]`.
    pub fn own(&self) -> bool {
        self.id != self.kind.id()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Workstation,
    #[default]
    Development,
    /// Where jobs are handed to a scheduler, not where they compute.
    SlurmLogin,
    Compute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scheduler {
    Slurm,
}

/// What jobs submitted by OMS may use on one cluster, counted over all that wait or run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submit {
    pub max_gpus: u64,
    /// The time limit of one job.
    pub max_hours: u64,
    #[serde(default = "few")]
    pub max_jobs: u64,
    /// Any when empty.
    #[serde(default)]
    pub partitions: Vec<String>,
    /// What every job is charged to.
    pub account: Option<String>,
}

fn few() -> u64 {
    4
}

const MOST_DATASETS: usize = 100;

/// Which Tailscale of this computer is asked. With either set, no other one ever is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tailscale {
    pub binary: Option<PathBuf>,
    /// Its daemon's, for a daemon that is not the system's.
    pub socket: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    pub tailscale: Tailscale,
}

/// What must hold before something new is sent to a machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    /// Tailscale knows the machine's device, and `ssh` goes to that one.
    TailscaleRequired,
}

/// A computer the user may run work on. How to reach it and as whom is in the
/// user's own `ssh` configuration; nothing secret belongs here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Machine {
    /// The name `ssh` knows it by; the machine's own name when left out.
    pub host: Option<String>,
    pub role: Role,
    pub scheduler: Option<Scheduler>,
    /// OMS keeps its copies of projects in `.oms` below this directory.
    pub root: String,
    /// Named to commands as `$OMS_DATA` and `$OMS_SCRATCH`.
    pub data: Option<String>,
    pub scratch: Option<String>,
    /// `SET@VERSION` and where it is there: from `/`, from `~/`, or in `data`.
    pub datasets: BTreeMap<String, String>,
    /// Lets OMS submit jobs there, within these limits. Without it, it submits none.
    pub submit: Option<Submit>,
    /// Shell lines that prepare the environment of every command.
    pub setup: Option<String>,
    /// Its name or address in Tailscale, to know whether it is online.
    pub tailscale: Option<String>,
    pub network_policy: Option<NetworkPolicy>,
    /// Whom to ask about it. Set from `[network]`, never by the machine's own table.
    #[serde(skip)]
    pub daemon: Tailscale,
    /// What the main agent should know about it.
    pub notes: Option<String>,
    pub enabled: bool,
    /// The last day it may be used, as `2026-12-31`.
    pub until: Option<String>,
}

impl Default for Machine {
    fn default() -> Self {
        Self {
            host: None,
            role: Role::default(),
            scheduler: None,
            root: "~".into(),
            data: None,
            scratch: None,
            datasets: BTreeMap::new(),
            submit: None,
            setup: None,
            tailscale: None,
            network_policy: None,
            daemon: Tailscale::default(),
            notes: None,
            enabled: true,
            until: None,
        }
    }
}

impl Machine {
    pub fn host<'a>(&'a self, name: &'a str) -> &'a str {
        self.host.as_deref().unwrap_or(name)
    }
    /// Where a registered dataset is there.
    pub fn dataset(&self, name: &str) -> Option<String> {
        let path = self.datasets.get(name)?;
        Some(match (&self.data, path.starts_with(['/', '~'])) {
            (Some(data), false) => format!("{}/{path}", data.trim_end_matches('/')),
            _ => path.clone(),
        })
    }
    /// Over once the last day has ended everywhere on earth.
    pub fn expired(&self, now: i64) -> bool {
        let until = self.until.as_deref().and_then(last_day);
        until.is_some_and(|end| now > end + 12 * 3600)
    }
}

/// When a day ends in UTC.
fn last_day(text: &str) -> Option<i64> {
    let midnight = crate::quota::epoch(&format!("{text}T00:00:00Z"))?;
    Some(midnight + 24 * 3600)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hud {
    Auto,
    Compact,
    Minimal,
    Sidebar,
    Off,
}

/// The height of the pane above Pi: its content's, or as many rows as given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Height {
    Rows(u16),
    Word(Follow),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Follow {
    Auto,
}

/// `hud = "auto"` names only the mode; a `[hud]` table can say more.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HudSettings {
    pub mode: Hud,
    pub height: Height,
    /// Mouse mode in OMS's own tmux server, so that the pane's border can be dragged;
    /// `false` leaves tmux's setting alone.
    pub mouse: bool,
}

impl Default for HudSettings {
    fn default() -> Self {
        Self {
            mode: Hud::Auto,
            height: Height::Word(Follow::Auto),
            mouse: true,
        }
    }
}

fn hud_settings<'de, D: serde::Deserializer<'de>>(
    from: D,
) -> std::result::Result<HudSettings, D::Error> {
    use serde::de::{IntoDeserializer, MapAccess, Visitor, value::MapAccessDeserializer};
    struct Either;
    impl<'de> Visitor<'de> for Either {
        type Value = HudSettings;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a mode such as \"auto\", or a table with mode, height and mouse")
        }
        fn visit_str<E: serde::de::Error>(self, mode: &str) -> std::result::Result<Self::Value, E> {
            let mode = Hud::deserialize(mode.into_deserializer())?;
            Ok(HudSettings {
                mode,
                ..HudSettings::default()
            })
        }
        fn visit_map<M: MapAccess<'de>>(
            self,
            map: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            HudSettings::deserialize(MapAccessDeserializer::new(map))
        }
    }
    from.deserialize_any(Either)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GoalSettings {
    /// Run a goal's check in the OMS sandbox where it can be made: no network, an
    /// empty home. The user approves the command either way.
    pub check_sandbox: bool,
}

impl Default for GoalSettings {
    fn default() -> Self {
        Self {
            check_sandbox: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LocalSettings {
    /// Let OMS pick a model on a computer of the user's for light work, once a run
    /// on it has succeeded and while its server answers.
    pub auto: bool,
    /// Runs one server of the user's takes at once, named or not.
    pub workers: usize,
    /// Servers that share one GPU, each group a list of `host:port`. A group
    /// takes `workers` runs at once in all, besides that many on each server.
    pub groups: Vec<Vec<String>>,
}

impl LocalSettings {
    /// The group of a server, named as `provider::pi::server` names it.
    pub(crate) fn group_slot(&self, server: &str) -> Option<String> {
        let group = self.groups.iter().find(|g| g.iter().any(|m| m == server))?;
        let members: Vec<_> = group.iter().map(String::as_str).collect();
        Some(crate::cache::name("group", &members))
    }

    /// Put each member as `provider::pi::server` names it, so aliases are one.
    /// No message repeats a member: a key may have been pasted into it.
    fn settle_groups(&mut self) -> std::result::Result<(), String> {
        if self.groups.len() > 16 {
            return Err("local.groups: at most 16 groups".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for (at, group) in self.groups.iter_mut().enumerate() {
            let wrong = |e: &str| format!("local.groups[{at}]: {e}");
            if !(2..=16).contains(&group.len()) {
                return Err(wrong("list 2 to 16 servers"));
            }
            for member in group.iter_mut() {
                let port = member
                    .rsplit_once(':')
                    .and_then(|(_, p)| p.parse::<u16>().ok());
                let url = format!("http://{member}");
                let server = crate::provider::pi::server(&url);
                if member.contains(['/', '@', '?', '#'])
                    || port.is_none_or(|p| p == 0)
                    || server == url
                {
                    return Err(wrong("each server is `host:port`, nothing else"));
                }
                *member = server;
            }
            group.sort();
            group.dedup();
            if group.len() < 2 {
                return Err(wrong("list at least two distinct servers"));
            }
            if !group.iter().all(|m| seen.insert(m.clone())) {
                return Err(wrong("a server is in another group already"));
            }
        }
        Ok(())
    }
}

impl Default for LocalSettings {
    fn default() -> Self {
        Self {
            auto: true,
            workers: 4,
            groups: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Routing {
    pub preference: crate::types::Preference,
    pub history: bool,
}

impl Default for Routing {
    fn default() -> Self {
        Self {
            preference: Default::default(),
            history: true,
        }
    }
}

/// What a project does on which machine or, as `results`, what comes back by itself.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    untagged,
    expecting = "expected a machine's name or, for `results`, a table with files and max_mb"
)]
pub enum Use {
    On(String),
    Results(Results),
}

/// What is fetched once a run has ended. Without it, nothing is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Results {
    /// Patterns from the directory the command ran in, which may name `$OMS_RUN`. One
    /// that starts with `!` leaves files out, and the last that matches counts.
    #[serde(default)]
    pub files: Vec<String>,
    /// Exact result paths, relative to the command, which must come back verified.
    #[serde(default)]
    pub required: Vec<String>,
    /// For all of them and the log of one run; a file beyond that stays there.
    #[serde(default = "twenty")]
    pub max_mb: u64,
}

fn twenty() -> u64 {
    20
}

impl Results {
    fn check(&self) -> std::result::Result<(), String> {
        if !(1..=1024).contains(&self.max_mb) {
            return Err("max_mb: 1 to 1024".into());
        }
        if !(1..=50).contains(&(self.files.len() + self.required.len())) {
            return Err("files: 1 to 50 patterns and required files together".into());
        }
        for path in &self.required {
            if path.len() > 500
                || path.contains(char::is_control)
                || path.contains(['*', '?', '[', ']'])
                || path.starts_with('!')
                || path.split('/').any(|s| matches!(s, "" | "." | ".."))
                || !path.contains("$OMS_RUN")
            {
                return Err("required: use exact relative paths containing $OMS_RUN".into());
            }
        }
        let odd = |p: &&String| {
            let empty = p.strip_prefix('!').unwrap_or(p).is_empty();
            empty || p.len() > 500 || p.contains(char::is_control)
        };
        if let Some(odd) = self.files.iter().find(odd) {
            return Err(format!("files: `{}` is no pattern", odd.escape_debug()));
        }
        match self.required.is_empty() && self.files.iter().all(|p| p.starts_with('!')) {
            true => Err("files: every pattern leaves files out".into()),
            false => Ok(()),
        }
    }
}

/// Opt-in bounds on what work may use. Only the user's config has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resources {
    /// The total CPU budget.
    pub cpus: u16,
    /// Optional ceiling for one project, across all its sessions.
    pub project_cpus: Option<u16>,
    /// Parallelism hint for each launch.
    pub threads: Option<u16>,
    /// The memory and task bounds apply per project.
    pub memory_high_mib: Option<u64>,
    pub memory_max_mib: Option<u64>,
    /// 0 disables swap. Unset sends no swap setting.
    pub memory_swap_max_mib: Option<u64>,
    pub tasks_max: Option<u32>,
}

impl Resources {
    pub(crate) fn ceiling(&self) -> u16 {
        self.project_cpus.unwrap_or(self.cpus)
    }

    fn check(&self) -> std::result::Result<(), String> {
        if self.cpus == 0 {
            return Err("resources.cpus: at least 1".into());
        }
        if !(1..=self.cpus).contains(&self.ceiling()) {
            return Err("resources.project_cpus: 1 to resources.cpus".into());
        }
        if self
            .threads
            .is_some_and(|n| !(1..=self.ceiling()).contains(&n))
        {
            return Err("resources.threads: 1 to the project CPU budget".into());
        }
        for (key, mib) in [
            ("memory_high_mib", self.memory_high_mib),
            ("memory_max_mib", self.memory_max_mib),
        ] {
            if mib.is_some_and(|n| n == 0 || n.checked_mul(1 << 20).is_none()) {
                return Err(format!(
                    "resources.{key}: at least 1, and its bytes must fit in 64 bits"
                ));
            }
        }
        if let (Some(high), Some(max)) = (self.memory_high_mib, self.memory_max_mib)
            && high > max
        {
            return Err("resources.memory_high_mib: at most memory_max_mib".into());
        }
        if self
            .memory_swap_max_mib
            .is_some_and(|n| n.checked_mul(1 << 20).is_none())
        {
            return Err("resources.memory_swap_max_mib: its bytes must fit in 64 bits".into());
        }
        if self.tasks_max == Some(0) {
            return Err("resources.tasks_max: at least 1".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub routing: Routing,
    pub billing: Billing,
    pub limits: Limits,
    /// Automatic routing order. A provider left out is used only when named.
    pub order: Vec<String>,
    /// Extra environment variables workers may see, with an optional `*` suffix.
    pub pass_env: Vec<String>,
    /// Folders a worker without a sandbox of its own (Pi) may read besides its
    /// own, the system and the usual toolchains, such as a Python environment.
    /// Absolute, or under `~/`.
    pub sandbox_read: Vec<String>,
    /// Open Pi inside tmux, so that it outlives its terminal.
    pub tmux: bool,
    /// How Pi shows the workspace when it starts.
    #[serde(deserialize_with = "hud_settings")]
    pub hud: HudSettings,
    /// Let Pi's `bash` run commands in the background.
    pub bash: bool,
    pub goal: GoalSettings,
    pub local: LocalSettings,
    pub resources: Option<Resources>,
    pub providers: BTreeMap<String, Provider>,
    pub accounts: BTreeMap<String, Account>,
    pub network: Network,
    pub machines: BTreeMap<String, Machine>,
    /// For a repository's directory name, what is done on which machine, such as
    /// `benchmark = "lab"`. The word `local` stands for this computer.
    pub projects: BTreeMap<String, BTreeMap<String, Use>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            routing: Routing::default(),
            billing: Billing::default(),
            limits: Limits::default(),
            order: ["codex", "claude", "agy"].map(String::from).to_vec(),
            pass_env: Vec::new(),
            sandbox_read: Vec::new(),
            tmux: true,
            hud: HudSettings::default(),
            bash: true,
            goal: GoalSettings::default(),
            local: LocalSettings::default(),
            resources: None,
            providers: BTreeMap::new(),
            accounts: BTreeMap::new(),
            network: Network::default(),
            machines: BTreeMap::new(),
            projects: BTreeMap::new(),
        }
    }
}

impl Config {
    /// Explain the boundary of the routing preference, including on a local main.
    pub fn worker_scope(&self) -> String {
        let preference = serde_json::json!(self.routing.preference);
        format!(
            "Default worker routing is {}. Even local-only covers workers only. Pi's main model, MCP, web and extension tools have separate destinations. Remote jobs and file transfers use the selected machine.",
            preference.as_str().unwrap_or("unknown")
        )
    }

    pub fn load(paths: &Paths) -> Result<Self> {
        Self::read(paths, |cfg| cfg.checked(&paths.state))
    }

    /// Only for machine queries. Do not initialize worker accounts on a read.
    pub fn for_machines(paths: &Paths) -> Result<Self> {
        Self::read(paths, Self::checked_machines)
    }

    fn read(
        paths: &Paths,
        prepare: impl FnOnce(Self) -> std::result::Result<Self, String>,
    ) -> Result<Self> {
        let file = paths.config_file();
        match std::fs::read_to_string(&file) {
            Ok(text) => Self::parse(&text)
                .and_then(prepare)
                // The message quotes the file, where a key may have been pasted.
                .map_err(|e| {
                    let text = format!("{}: {e}", file.display());
                    Failure::invalid(crate::scrub::redact(&text))
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Failure::invalid(format!("{}: {e}", file.display()))),
        }
    }

    /// Show a key-only diff. A source excerpt could echo the entire value,
    /// especially for inline tables. Advice never changes what we accept.
    fn parse(text: &str) -> std::result::Result<Self, String> {
        toml::from_str::<Self>(text).map_err(|e| {
            let mut why = toml_error(text, &e);
            let Some((key, expected)) = e.message().strip_prefix("unknown field `")
                .and_then(|s| s.rsplit_once("`, expected ")) else { return why };
            if key == "notify" && text.parse::<toml::Table>().is_ok_and(|t| t.contains_key(key)) {
                why.push_str("\nOMS no longer has desktop notices: delete the `[notify]` table and its entries (no replacement).\n- [notify]");
            } else if key.len() <= 80 && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
                // Use serde's choices for this table. If the diagnostic changes
                // or more than one key fits, output the error without a guess.
                let mut close = expected.split('`').skip(1).step_by(2).filter(|name| {
                    let a = key.as_bytes();
                    let b = name.as_bytes();
                    let n = a.iter().zip(b).take_while(|(x, y)| x == y).count();
                    let (a, b) = (&a[n..], &b[n..]);
                    match (a, b) {
                        ([_], []) | ([], [_]) => true,
                        ([x, xs @ ..], [y, ys @ ..]) => xs == ys || xs == b || ys == a ||
                            (xs.first() == Some(y) && ys.first() == Some(x) && xs[1..] == ys[1..]),
                        _ => false,
                    }
                });
                if let (Some(name), None) = (close.next(), close.next()) {
                    why.push_str(&format!("\nDid you mean this key? Check its value before editing.\n- {key}\n+ {name}"));
                }
            }
            why
        })
    }

    pub(crate) fn hide_account_keys(&self) {
        let names = self.accounts.values().filter_map(|a| a.key_env.as_ref());
        crate::scrub::hide(names.filter_map(|name| std::env::var(name).ok()));
    }

    fn checked(mut self, state: &Path) -> std::result::Result<Self, String> {
        if self.billing.strict_no_overage && self.billing.allow_credit_overage {
            return Err("strict_no_overage and allow_credit_overage exclude each other".into());
        }
        if !(3..=1024).contains(&self.limits.job_head_mib) {
            return Err("limits.job_head_mib: expected 3 to 1024 MiB".into());
        }
        if !(1..=64).contains(&self.local.workers) {
            return Err("local.workers: 1 to 64 runs per server".into());
        }
        self.local.settle_groups()?;
        if let Some(resources) = &self.resources {
            resources.check()?;
        }
        if let Height::Rows(rows) = self.hud.height
            && !(2..=60).contains(&rows)
        {
            return Err("hud.height: \"auto\" or 2 to 60 rows".into());
        }
        for (id, provider) in &mut self.providers {
            if Kind::parse(id).is_none() {
                return Err(format!("providers.{id}: unknown provider"));
            }
            if let Some(home) = &mut provider.home {
                settle(home).map_err(|e| format!("providers.{id}.home: {e}"))?;
            }
        }
        for (id, account) in &mut self.accounts {
            let wrong = |e: &str| Err(format!("accounts.{id}: {e}"));
            // It names files, and a provider's own id must keep its meaning.
            let taken = Kind::parse(id).is_some() || id == "all";
            if taken || !is_word(id, |c| c.is_ascii_lowercase() || c == '-') {
                return wrong(
                    "use lower-case letters, digits and `-`, and no provider's name or `all`",
                );
            }
            let Some(kind) = Kind::parse(&account.provider) else {
                return wrong("set `provider` to codex, claude, agy, kiro or pi");
            };
            for name in [&account.key_env, &account.key_as].into_iter().flatten() {
                // Not repeated: it may be the key itself.
                if !is_word(name, |c| c.is_ascii_uppercase() || c == '_') {
                    return wrong("key_env and key_as take the name of a variable, not a key");
                }
            }
            match (kind, &account.key_env) {
                (Kind::Agy, Some(_)) => {
                    return wrong(
                        "agy has no key login; use provider = \"pi\" with pi_provider = \"google\"",
                    );
                }
                (Kind::Pi, Some(_)) if account.pi_provider.is_none() => {
                    return wrong("set pi_provider to the provider in Pi that the key is for");
                }
                (Kind::Pi, _) => {}
                _ if account.pi_provider.is_some() || account.key_as.is_some() => {
                    return wrong("pi_provider and key_as belong to provider = \"pi\"");
                }
                _ => {}
            }
            match &mut account.home {
                Some(home) => settle(home).map_err(|e| format!("accounts.{id}.home: {e}"))?,
                None => {
                    let home = state.join("accounts").join(id);
                    crate::store::private_dir(&home).map_err(|e| format!("accounts.{id}: {e}"))?;
                    account.home = Some(home);
                }
            }
        }
        self.checked_machines()
    }

    fn checked_machines(mut self) -> std::result::Result<Self, String> {
        let tailscale = &mut self.network.tailscale;
        for (what, path) in [
            ("binary", &mut tailscale.binary),
            ("socket", &mut tailscale.socket),
        ] {
            let Some(path) = path else { continue };
            expand(path);
            // Whether it is there is said where Tailscale is asked: nothing else needs it.
            if !path.is_absolute() {
                return Err(format!(
                    "network.tailscale.{what} takes a path that starts with `/` or `~/`"
                ));
            }
        }
        for (id, machine) in &mut self.machines {
            machine_of(id, machine).map_err(|e| format!("machines.{id}: {e}"))?;
            machine.daemon = tailscale.clone();
        }
        for (project, uses) in &self.projects {
            for (what, it) in uses {
                match it {
                    Use::On(m) if m == "local" || self.machines.contains_key(m) => {}
                    Use::On(m) => return Err(format!("projects.{project}: no machine `{m}`")),
                    Use::Results(all) if what == "results" => all
                        .check()
                        .map_err(|e| format!("projects.{project}.results: {e}"))?,
                    Use::Results(_) => {
                        return Err(format!(
                            "projects.{project}.{what}: only `results` takes a table"
                        ));
                    }
                }
            }
        }
        Ok(self)
    }

    /// What a project does, and on which machine.
    pub fn uses(&self, project: &str) -> impl Iterator<Item = (&String, &String)> {
        let all = self.projects.get(project).into_iter().flatten();
        all.filter_map(|(what, it)| match it {
            Use::On(machine) => Some((what, machine)),
            Use::Results(_) => None,
        })
    }

    /// What of a project's runs is fetched by itself.
    pub fn results(&self, project: &str) -> Option<&Results> {
        match self.projects.get(project)?.get("results")? {
            Use::Results(all) => Some(all),
            Use::On(_) => None,
        }
    }

    /// Every login, the CLIs' own ones first.
    pub fn logins(&self) -> Vec<Login> {
        let own = Kind::ALL.into_iter().map(|kind| Login {
            id: kind.id().into(),
            kind,
            account: Account {
                provider: kind.id().into(),
                home: self.provider(kind.id()).home,
                ..Account::default()
            },
        });
        let more = self.accounts.iter().filter_map(|(id, account)| {
            Some(Login {
                id: id.clone(),
                kind: Kind::parse(&account.provider)?,
                account: account.clone(),
            })
        });
        own.chain(more).collect()
    }

    pub fn login(&self, id: &str) -> Result<Login> {
        let mut all = self.logins();
        match all.iter().position(|l| l.id == id) {
            Some(at) => Ok(all.swap_remove(at)),
            None => {
                let known: Vec<_> = all.iter().map(|l| l.id.as_str()).collect();
                Err(Failure::invalid(format!(
                    "unknown provider `{id}`; use one of {}. A login inside Pi is provider `pi` \
                     with a model like `{id}/MODEL`",
                    known.join(", ")
                )))
            }
        }
    }

    /// Whether runs of this login may be paid per use.
    pub fn may_pay(&self, id: &str) -> bool {
        !self.billing.never_pay
            && (self.metered_allowed() || self.accounts.get(id).is_some_and(|a| a.metered))
    }

    /// User settings over the built-in preference table.
    pub fn provider(&self, id: &str) -> Provider {
        let words = |list: &[&str]| Some(list.iter().map(|s| s.to_string()).collect());
        let (fast, scoped, balanced, deep, exclude) = match id {
            "codex" => (
                words(&["luna"]),
                words(&["terra"]),
                words(&["sol", "terra"]),
                words(&["astra"]),
                None,
            ),
            "claude" | "kiro" => (
                words(&["haiku"]),
                words(&["sonnet"]),
                words(&["sonnet"]),
                words(&["opus"]),
                None,
            ),
            "agy" => (
                words(&["hydrogen"]),
                words(&["helium"]),
                words(&["neon"]),
                words(&["neon"]),
                words(&["argon", "orchestrator"]),
            ),
            _ => (None, None, None, None, None),
        };
        let user = self.providers.get(id).cloned().unwrap_or_default();
        Provider {
            enabled: user.enabled.or(Some(true)),
            program: user.program,
            home: user.home,
            fast: user.fast.or(fast),
            scoped: user.scoped.or_else(|| user.balanced.clone()).or(scoped),
            balanced: user.balanced.or(balanced),
            deep: user.deep.or(deep),
            exclude: user.exclude.or(exclude),
            own_hosts: user.own_hosts,
        }
    }

    pub fn metered_allowed(&self) -> bool {
        !self.billing.subscription_only && self.billing.allow_metered_api
    }

    /// For work that starts while nobody watches, such as a schedule's: subscriptions
    /// only, whatever this config would otherwise allow to be paid.
    pub fn never_paying(&mut self) {
        let b = &mut self.billing;
        b.subscription_only = true;
        b.allow_metered_api = false;
        b.allow_paid_fallback = false;
        b.require_paid_confirmation = true;
        b.allow_credit_overage = false;
        b.never_pay = true;
    }
}

/// The two sides of `SET@VERSION`.
pub fn dataset(name: &str) -> std::result::Result<(&str, &str), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let sides = name.split_once('@');
    let sides = sides.filter(|(set, version)| is_word(set, plain) && is_word(version, plain));
    sides.ok_or_else(|| {
        format!("`{name}`: a dataset is SET@VERSION, of letters, digits, `.`, `_` and `-`")
    })
}

pub(crate) fn machine_name(id: &str) -> bool {
    let name = |c: char| c.is_ascii_lowercase() || c == '-' || c == '_';
    id != "local" && !id.starts_with('-') && is_word(id, name)
}

fn machine_of(id: &str, machine: &Machine) -> std::result::Result<(), String> {
    if !machine_name(id) {
        return Err("use lower-case letters, digits, `-` and `_`, and not `local`".into());
    }
    // `ssh` would read a leading `-` as an option.
    let host = machine.host(id);
    let plain = |c: char| c.is_ascii_alphanumeric() || "._@-".contains(c);
    if host.starts_with('-') || !is_word(host, plain) {
        return Err("host takes a name from your ssh configuration".into());
    }
    for (what, path) in [
        ("root", Some(&machine.root)),
        ("data", machine.data.as_ref()),
        ("scratch", machine.scratch.as_ref()),
    ] {
        let Some(path) = path else { continue };
        let from = path == "~" || path.starts_with("~/") || path.starts_with('/');
        if !from || path.contains(char::is_control) {
            return Err(format!("{what} takes a path that starts with `/` or `~/`"));
        }
    }
    if machine.datasets.len() > MOST_DATASETS {
        return Err(format!("datasets takes at most {MOST_DATASETS}"));
    }
    for (name, path) in &machine.datasets {
        dataset(name)?;
        let from = path.starts_with('/') || path.starts_with("~/");
        let inside = machine.data.is_some() && !path.is_empty() && !path.starts_with('~');
        if !(from || inside) || path.contains(char::is_control) {
            return Err(format!(
                "datasets: {name} takes a path that starts with `/` or `~/`, or is in `data`"
            ));
        }
    }
    if machine.submit.is_some() && machine.scheduler.is_none() {
        return Err("submit needs scheduler = \"slurm\"".into());
    }
    if machine.tailscale.as_deref() == Some("") {
        return Err("tailscale takes a name or an address".into());
    }
    if machine.network_policy.is_some() && machine.tailscale.is_none() {
        return Err("network_policy = \"tailscale_required\" needs `tailscale`".into());
    }
    if machine
        .until
        .as_deref()
        .is_some_and(|d| last_day(d).is_none())
    {
        return Err("until takes a day such as 2026-12-31".into());
    }
    Ok(())
}

fn is_word(text: &str, also: impl Fn(char) -> bool) -> bool {
    !text.is_empty() && text.len() <= 64 && text.chars().all(|c| c.is_ascii_digit() || also(c))
}

/// Resolves `~`.
fn expand(path: &mut PathBuf) {
    if let (Ok(rest), Some(user)) = (path.strip_prefix("~"), std::env::var_os("HOME")) {
        *path = Path::new(&user).join(rest);
    }
}

/// A missing directory would be created by the CLI and look like a fresh, empty login.
fn settle(home: &mut PathBuf) -> std::result::Result<(), String> {
    expand(home);
    if home.is_absolute() && home.is_dir() {
        Ok(())
    } else {
        Err(format!("no directory at {}", home.display()))
    }
}

// TOML's Display repeats the source line, including unrelated values.
fn toml_error(text: &str, e: &toml::de::Error) -> String {
    // Even without a source excerpt, serde quotes the rejected value. Its
    // own expectation comes last; the value itself can contain ", expected ".
    let message = e.message();
    let why = match ["invalid type", "invalid value", "unknown variant"]
        .into_iter()
        .find(|kind| message.starts_with(kind))
    {
        Some(kind) => match message.rsplit_once(", expected ") {
            Some((_, expected)) => format!("{kind}, expected {expected}"),
            None => kind.to_owned(),
        },
        None => message.to_owned(),
    };
    let Some(before) = e.span().and_then(|span| text.get(..span.start)) else {
        return why;
    };
    let line = before.bytes().filter(|c| *c == b'\n').count() + 1;
    let col = before
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count()
        + 1;
    format!("TOML parse error at line {line}, column {col}\n{why}")
}

/// `.oms.toml` in a repository. It comes with the code, so it may only narrow
/// what the user allowed, for example to keep a sensitive project off a provider.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    pub deny_providers: Vec<String>,
    /// Machines this code may not be sent to; `*` for all of them.
    pub deny_machines: Vec<String>,
}

impl Project {
    // A policy comes from the checkout. Never block on a pipe or follow a
    // link into a different directory, even when the target doesn't exist.
    fn read(path: &Path) -> std::io::Result<String> {
        use rustix::fs::{Mode, OFlags};
        use std::io::{Error, Read};
        const LIMIT: u64 = 64 << 10;
        let flags =
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
        let file = std::fs::File::from(rustix::fs::open(path, flags, Mode::empty())?);
        if !file.metadata()?.is_file() {
            return Err(Error::other("expected a regular project policy file"));
        }
        let mut text = String::new();
        if file.take(LIMIT + 1).read_to_string(&mut text)? as u64 > LIMIT {
            return Err(Error::other("project policy exceeds 64 KiB"));
        }
        Ok(text)
    }

    /// Every file up to the repository root counts, so a nested one cannot lift
    /// what an outer one denies. One that cannot be used is an error: a typo must
    /// not open the project.
    pub fn load(cwd: &Path) -> Result<Self> {
        let mut all = Self::default();
        for dir in cwd.ancestors() {
            let file = dir.join(".oms.toml");
            let wrong = |e: String| Failure::invalid(format!("{}: {e}", file.display()));
            match Self::read(&file) {
                Ok(text) => {
                    let found: Self =
                        toml::from_str(&text).map_err(|e| wrong(toml_error(&text, &e)))?;
                    for name in &found.deny_providers {
                        let pi = name.strip_prefix("pi/").is_some_and(|p| !p.is_empty());
                        if !pi && Kind::parse(name).is_none() {
                            let known = Kind::ALL.map(Kind::id).join(", ");
                            return Err(wrong(format!(
                                "unknown provider `{name}`; use one of {known} or `pi/<provider>`"
                            )));
                        }
                    }
                    all.deny_providers.extend(found.deny_providers);
                    all.deny_machines.extend(found.deny_machines);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(wrong(e.to_string())),
            }
            if dir.join(".git").exists() {
                break;
            }
        }
        Ok(all)
    }

    /// Whether the code may not go to this machine.
    pub fn bars(&self, machine: &str) -> bool {
        self.deny_machines.iter().any(|m| m == "*" || m == machine)
    }

    /// A plan-capable service, not proof of a particular login or shared pool.
    pub(crate) fn pi_plan_service(model: &str) -> Option<&'static str> {
        let inner = model.split('/').next()?;
        crate::provider::pi::PLANS
            .iter()
            .find(|(id, _)| *id == inner)?;
        Self::pi_service(inner)
    }

    /// Denials also apply to non-plan access through Pi.
    fn pi_service(inner: &str) -> Option<&'static str> {
        match inner {
            "openai-codex" | "openai" => Some("codex"),
            "anthropic" => Some("claude"),
            "google-ai-ultra" | "google" | "google-vertex" => Some("agy"),
            _ => None,
        }
    }

    /// Whether the code may not go to this model, whatever the account. Pi reaches some vendors whose
    /// own CLI may be denied; that counts as well.
    pub fn denies(&self, provider: &str, model: &str) -> bool {
        let inner = model.split('/').next().unwrap_or_default();
        self.deny_providers.iter().any(|name| {
            name == provider
                || provider == "pi"
                    && (name.strip_prefix("pi/") == Some(inner)
                        || Self::pi_service(inner) == Some(name.as_str()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_subscription_only_and_user_values_override_one_field() {
        let cfg: Config = toml::from_str("[providers.agy]\nfast = [\"carbon\"]").unwrap();
        assert!(cfg.billing.subscription_only && !cfg.metered_allowed());
        let agy = cfg.provider("agy");
        assert_eq!(agy.fragments(Profile::Fast), ["carbon"]);
        assert_eq!(agy.fragments(Profile::Scoped), ["helium"]);
        assert_eq!(
            cfg.provider("claude").fragments(Profile::Scoped),
            ["sonnet"]
        );
        let custom: Config =
            toml::from_str("[providers.agy]\nbalanced = ['carbon']\nscoped = []").unwrap();
        assert!(custom.provider("agy").fragments(Profile::Scoped).is_empty());
        assert_eq!(agy.fragments(Profile::Deep), ["neon"]);
        assert_eq!(agy.exclude.unwrap(), ["argon", "orchestrator"]);
        for workers in [0, 65] {
            let cfg: Config = toml::from_str(&format!("[local]\nworkers = {workers}")).unwrap();
            assert!(
                cfg.checked(Path::new("."))
                    .unwrap_err()
                    .contains("local.workers")
            );
        }
    }

    #[test]
    fn the_documented_defaults_are_the_real_ones() {
        let docs = include_str!("../../../docs/providers.md");
        let block = |after: &str| -> Config {
            let rest = docs.split(after).nth(1).unwrap();
            let block = rest.split("```toml\n").nth(1).unwrap();
            toml::from_str(block.split("```").next().unwrap()).unwrap()
        };
        assert_eq!(block("### Several accounts\n").accounts.len(), 3);
        let shown = block("## Settings\n");
        let mut real = Config::default();
        let agy = Provider {
            enabled: None,
            ..real.provider("agy")
        };
        real.providers.insert("agy".into(), agy);
        let json = |c: &Config| serde_json::to_value(c).unwrap();
        assert_eq!(json(&shown), json(&real));
    }

    #[test]
    fn a_daemon_of_tailscale_is_set_for_all_machines_and_required_only_with_a_device() {
        let load = |text: &str| Config::parse(text).and_then(|c| c.checked(Path::new(".")));
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let cfg = load(
            "[network.tailscale]\nbinary = \"/opt/tailscale\"\nsocket = \"~/none/t.sock\"\n[machines.lab]",
        )
        .unwrap();
        let set = &cfg.network.tailscale;
        assert_eq!(set.socket, Some(home.join("none/t.sock")));
        assert_eq!(set.binary, Some("/opt/tailscale".into()));
        assert_eq!(cfg.machines["lab"].daemon, *set);
        for (text, said) in [
            (
                "[network.tailscale]\nsocket = \"t.sock\"",
                "network.tailscale.socket",
            ),
            (
                "[network.tailscale]\nbinary = \"\"",
                "network.tailscale.binary",
            ),
            ("[machines.lab]\ndaemon = {}", "unknown field `daemon`"),
            (
                "[machines.lab]\nnetwork_policy = \"tailscale_required\"",
                "machines.lab: network_policy = \"tailscale_required\" needs `tailscale`",
            ),
            (
                "[machines.lab]\ntailscale = \"lab\"\nnetwork_policy = \"ssh_only\"",
                "expected `tailscale_required`",
            ),
        ] {
            let e = load(text).unwrap_err();
            assert!(e.contains(said), "{text}: {e}");
        }
    }

    #[test]
    fn an_account_that_cannot_work_is_refused_without_repeating_a_key() {
        let state = std::env::temp_dir().join(format!("oms-accounts-{}", std::process::id()));
        let load = |text: &str| toml::from_str::<Config>(text).unwrap().checked(&state);
        for n in [0, 2, 3, 1024, 1025] {
            assert_eq!(
                load(&format!("[limits]\njob_head_mib={n}")).is_ok(),
                (3..=1024).contains(&n)
            );
        }
        for (text, said) in [
            (
                "[accounts.codex]\nprovider = \"codex\"",
                "no provider's name",
            ),
            ("[accounts.all]\nprovider = \"codex\"", "or `all`"),
            ("[accounts.\"../x\"]\nprovider = \"codex\"", "lower-case"),
            ("[accounts.a]\nhome = \"/\"", "set `provider`"),
            (
                "[accounts.a]\nprovider = \"codex\"\nhome = \"/none\"",
                "no directory",
            ),
            (
                "[accounts.a]\nprovider = \"claude\"\nkey_env = \"sk-12\"",
                "not a key",
            ),
            (
                "[accounts.a]\nprovider = \"agy\"\nkey_env = \"K\"",
                "pi_provider",
            ),
            (
                "[accounts.a]\nprovider = \"pi\"\nkey_env = \"K\"",
                "set pi_provider",
            ),
            (
                "[accounts.a]\nprovider = \"kiro\"\npi_provider = \"x\"",
                "belong to",
            ),
        ] {
            let error = load(text).unwrap_err();
            assert!(error.contains(said) && !error.contains("sk-12"), "{error}");
        }
        // Left out, the directory is made, for this user only.
        use std::os::unix::fs::PermissionsExt;
        let cfg = load("[accounts.work]\nprovider = \"codex\"").unwrap();
        let home = cfg.login("work").unwrap().account.home.unwrap();
        assert_eq!(home, state.join("accounts/work"));
        let mode = home.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_dir_all(state).unwrap();
    }

    #[test]
    fn a_dataset_has_a_version_and_a_place() {
        let load = |text: &str| {
            let text = format!("[machines.lab]\n{text}");
            let cfg = toml::from_str::<Config>(&text).unwrap();
            cfg.checked(&std::env::temp_dir())
        };
        for (text, said) in [
            ("datasets = { a = \"/a\" }", "SET@VERSION"),
            ("datasets = { \"a@1@2\" = \"/a\" }", "SET@VERSION"),
            ("datasets = { \"a@1\" = \"in/data\" }", "or is in `data`"),
            (
                "data = \"/d\"\ndatasets = { \"a@1\" = \"~other/a\" }",
                "starts with",
            ),
        ] {
            let error = load(text).unwrap_err();
            assert!(error.contains(said), "{text}: {error}");
        }
        let sets = "data = \"~/d/\"\ndatasets = { \"a@1\" = \"in\", \"a@2\" = \"/a\" }";
        let cfg = load(sets).unwrap();
        let at = |name| cfg.machines["lab"].dataset(name);
        assert_eq!(at("a@1").as_deref(), Some("~/d/in"));
        assert_eq!((at("a@2").as_deref(), at("a@3")), (Some("/a"), None));
        assert!(toml::from_str::<Project>("[machines.lab.datasets]").is_err());
    }

    #[test]
    fn resources_are_off_unless_the_user_sets_usable_bounds() {
        assert!(Config::default().resources.is_none());
        let load = |text: &str| {
            let cfg = Config::parse(&format!("[resources]\n{text}"));
            cfg.and_then(|c| c.checked(Path::new(".")))
        };
        assert!(load("cpus = 4\nthreads = 4\nmemory_max_mib = 17592186044415").is_ok());
        let set = load("cpus = 2\nmemory_high_mib = 8\nmemory_max_mib = 8\ntasks_max = 1");
        let set = set.unwrap().resources.unwrap();
        assert_eq!((set.cpus, set.threads, set.tasks_max), (2, None, Some(1)));
        assert_eq!(set.memory_swap_max_mib, None);
        for mib in [0, 17592186044415_u64] {
            let set = load(&format!("cpus = 2\nmemory_swap_max_mib = {mib}")).unwrap();
            assert_eq!(set.resources.unwrap().memory_swap_max_mib, Some(mib));
        }
        for (text, said) in [
            ("", "cpus"),
            (
                "cpus = 2\nmemory_swap_max_mib = 17592186044416",
                "resources.memory_swap_max_mib",
            ),
            ("cpus = 0", "resources.cpus"),
            ("cpus = 2\nproject_cpus = 0", "resources.project_cpus"),
            ("cpus = 2\nproject_cpus = 3", "resources.project_cpus"),
            (
                "cpus = 2\nproject_cpus = 1\nthreads = 2",
                "resources.threads",
            ),
            ("cpus = 2\nthreads = 0", "resources.threads"),
            ("cpus = 2\nthreads = 3", "resources.threads"),
            ("cpus = 2\nmemory_high_mib = 0", "memory_high_mib"),
            ("cpus = 2\nmemory_max_mib = 0", "memory_max_mib"),
            ("cpus = 2\nmemory_max_mib = 17592186044416", "64 bits"),
            (
                "cpus = 2\nmemory_high_mib = 2\nmemory_max_mib = 1",
                "at most memory_max_mib",
            ),
            ("cpus = 2\ntasks_max = 0", "resources.tasks_max"),
            ("cpus = 2\ncpu = 1", "unknown field"),
        ] {
            let error = load(text).unwrap_err();
            assert!(error.contains(said), "{text}: {error}");
        }
        assert!(toml::from_str::<Project>("[resources]\ncpus = 1").is_err());
    }

    #[test]
    fn metered_use_needs_both_switches() {
        let cfg: Config = toml::from_str("[billing]\nallow_metered_api = true").unwrap();
        assert!(!cfg.metered_allowed());
        let cfg: Config =
            toml::from_str("[billing]\nallow_metered_api = true\nsubscription_only = false")
                .unwrap();
        assert!(cfg.metered_allowed());
    }

    #[test]
    fn a_misspelled_key_is_an_error_not_a_silent_default() {
        for bad in [
            "subscripton_only",
            "subscription_onl",
            "subscription_onlyy",
            "subscraption_only",
            "subscriptoin_only",
        ] {
            let why = Config::parse(&format!("[billing]\n{bad} = false")).unwrap_err();
            assert!(why.contains("+ subscription_only"), "{why}");
        }
        assert!(Config::parse("[hud]\nheigth = 9").is_err());
    }

    #[test]
    fn results_name_a_machine_or_what_comes_back() {
        let state = std::env::temp_dir();
        let load = |text: &str| {
            let text = format!("[machines.lab]\n[projects.p]\n{text}");
            let cfg = toml::from_str::<Config>(&text).map_err(|e| e.to_string());
            cfg.and_then(|c| c.checked(&state))
        };
        let cfg = load("results = \"lab\"").unwrap();
        assert!(cfg.results("p").is_none());
        assert_eq!(cfg.uses("p").next().unwrap().1, "lab");
        let cfg = load("train = \"lab\"\n[projects.p.results]\nfiles = [\"out/*\"]").unwrap();
        assert_eq!(cfg.results("p").unwrap().max_mb, 20);
        assert_eq!(cfg.uses("p").count(), 1);
        for (name, text, said) in [
            ("results", "files = [\"a\"]\nmax = 1", "a table with"),
            ("results", "files = []", "1 to 50"),
            ("results", "files = [\"!a\"]", "leaves files out"),
            ("results", "files = [\"a\", \"!\"]", "no pattern"),
            ("results", "files = [\"a\\nb\"]", "no pattern"),
            ("results", "files = [\"a\"]\nmax_mb = 0", "max_mb"),
            ("train", "files = [\"a\"]", "only `results`"),
        ] {
            let error = load(&format!("[projects.p.{name}]\n{text}")).unwrap_err();
            assert!(error.contains(said), "{error}");
        }
        assert!(load("train = \"lba\"").unwrap_err().contains("no machine"));
    }

    #[test]
    fn the_removed_notices_are_refused_with_what_to_delete() {
        let error = Config::parse("[notify]\ndesktop = false\n").unwrap_err();
        assert!(error.contains("delete the `[notify]` table"), "{error}");
        let error = Config::parse("[hud]\nnotify = 1\n").unwrap_err();
        assert!(!error.contains("delete"), "{error}");
    }

    #[test]
    fn the_hud_is_a_mode_or_a_table() {
        let hud = |text: &str| toml::from_str::<Config>(text).map(|c| c.hud);
        let given = HudSettings {
            mode: Hud::Sidebar,
            ..HudSettings::default()
        };
        assert_eq!(hud("hud = \"sidebar\"").unwrap(), given);
        assert_eq!(hud("[hud]\nmode = \"sidebar\"").unwrap(), given);
        let table = hud("[hud]\nheight = 12\nmouse = false").unwrap();
        assert_eq!(
            (table.mode, table.height, table.mouse),
            (Hud::Auto, Height::Rows(12), false)
        );
        assert_eq!(
            hud("[hud]\nheight = \"auto\"").unwrap().height,
            Height::Word(Follow::Auto)
        );
        assert!(hud("hud = \"tall\"").is_err() && hud("[hud]\nheight = \"tall\"").is_err());
        let state = std::env::temp_dir();
        let checked = |text: &str| toml::from_str::<Config>(text).unwrap().checked(&state);
        assert!(
            checked("[hud]\nheight = 1")
                .unwrap_err()
                .contains("2 to 60")
        );
        assert!(checked("[hud]\nheight = 60").is_ok());
    }
}
