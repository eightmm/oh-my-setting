use crate::{
    provider::Kind,
    types::{Failure, Profile, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// Every V2 path lives under its own `oms-v2` namespace; V1 state is never read.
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
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| home.as_ref().map(|h| h.join(fallback)))
                .map(|p| p.join("oms-v2"))
                .ok_or_else(|| Failure::invalid(format!("set HOME or {var}")))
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
}

impl Default for Billing {
    fn default() -> Self {
        Self {
            subscription_only: true,
            allow_metered_api: false,
            allow_paid_fallback: false,
            allow_credit_overage: false,
            strict_no_overage: false,
            allow_main_providers: Vec::new(),
            on_quota_exhausted: OnExhausted::SwitchOrStop,
            overage_margin_percent: 2.0,
            recheck_secs: 60,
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
    pub timeout_secs: u64,
    pub keep_runs: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_parallel_workers: 3,
            max_global_workers: 6,
            max_provider_workers: 3,
            max_nested_depth: 1,
            max_fallbacks: 2,
            timeout_secs: 1800,
            keep_runs: 200,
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
    pub balanced: Option<Vec<String>>,
    pub deep: Option<Vec<String>>,
    /// Fragments that automatic routing never picks; explicit requests still may.
    pub exclude: Option<Vec<String>>,
}

impl Provider {
    pub fn fragments(&self, profile: Profile) -> &[String] {
        match profile {
            Profile::Fast => &self.fast,
            Profile::Balanced => &self.balanced,
            Profile::Deep => &self.deep,
        }
        .as_deref()
        .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub billing: Billing,
    pub limits: Limits,
    /// Automatic routing order. A provider left out is used only when named.
    pub order: Vec<String>,
    /// Extra environment variables workers may see, with an optional `*` suffix.
    pub pass_env: Vec<String>,
    pub providers: BTreeMap<String, Provider>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            billing: Billing::default(),
            limits: Limits::default(),
            order: ["codex", "claude", "agy"].map(String::from).to_vec(),
            pass_env: Vec::new(),
            providers: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn load(paths: &Paths) -> Result<Self> {
        let file = paths.config_file();
        match std::fs::read_to_string(&file) {
            Ok(text) => toml::from_str::<Self>(&text)
                .map_err(|e| e.to_string())
                .and_then(Self::checked)
                .map_err(|e| Failure::invalid(format!("{}: {e}", file.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Failure::invalid(format!("{}: {e}", file.display()))),
        }
    }

    fn checked(mut self) -> std::result::Result<Self, String> {
        if self.billing.strict_no_overage && self.billing.allow_credit_overage {
            return Err("strict_no_overage and allow_credit_overage exclude each other".into());
        }
        for (id, provider) in &mut self.providers {
            if Kind::parse(id).is_none() {
                return Err(format!("providers.{id}: unknown provider"));
            }
            let Some(home) = &mut provider.home else {
                continue;
            };
            if Kind::parse(id).and_then(Kind::home_env).is_none() {
                return Err(format!(
                    "providers.{id}: this CLI has no setting for `home`"
                ));
            }
            if let (Ok(rest), Some(user)) = (home.strip_prefix("~"), std::env::var_os("HOME")) {
                *home = Path::new(&user).join(rest);
            }
            // A missing one would be created and look like a fresh, empty login.
            if !home.is_absolute() || !home.is_dir() {
                let at = home.display();
                return Err(format!("providers.{id}.home: no directory at {at}"));
            }
        }
        Ok(self)
    }

    /// User settings over the built-in preference table.
    pub fn provider(&self, id: &str) -> Provider {
        let words = |list: &[&str]| Some(list.iter().map(|s| s.to_string()).collect());
        let (fast, balanced, deep, exclude) = match id {
            "codex" => (
                words(&["luna"]),
                words(&["sol", "terra"]),
                words(&["astra"]),
                None,
            ),
            "claude" | "kiro" => (
                words(&["haiku"]),
                words(&["sonnet"]),
                words(&["opus"]),
                None,
            ),
            "agy" => (
                words(&["hydrogen"]),
                words(&["neon"]),
                words(&["neon"]),
                words(&["argon", "orchestrator"]),
            ),
            _ => (None, None, None, None),
        };
        let user = self.providers.get(id).cloned().unwrap_or_default();
        Provider {
            enabled: user.enabled.or(Some(true)),
            program: user.program,
            home: user.home,
            fast: user.fast.or(fast),
            balanced: user.balanced.or(balanced),
            deep: user.deep.or(deep),
            exclude: user.exclude.or(exclude),
        }
    }

    pub fn metered_allowed(&self) -> bool {
        !self.billing.subscription_only && self.billing.allow_metered_api
    }
}

/// `.oms-v2.toml` in a repository. It comes with the code, so it may only narrow
/// what the user allowed, for example to keep a sensitive project off a provider.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Project {
    pub deny_providers: Vec<String>,
}

impl Project {
    /// Every file up to the repository root counts, so a nested one cannot lift
    /// what an outer one denies. One that cannot be used is an error: a typo must
    /// not open the project.
    pub fn load(cwd: &Path) -> Result<Self> {
        let mut all = Self::default();
        for dir in cwd.ancestors() {
            let file = dir.join(".oms-v2.toml");
            let wrong = |e: String| Failure::invalid(format!("{}: {e}", file.display()));
            match std::fs::read_to_string(&file) {
                Ok(text) => {
                    let found: Self = toml::from_str(&text).map_err(|e| wrong(e.to_string()))?;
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

    /// Whether the code may not go to this model. Pi reaches some vendors whose
    /// own CLI may be denied; that counts as well.
    pub fn denies(&self, provider: &str, model: &str) -> bool {
        let inner = model.split('/').next().unwrap_or_default();
        self.deny_providers.iter().any(|name| {
            name == provider
                || provider == "pi"
                    && (name.strip_prefix("pi/") == Some(inner)
                        || matches!(
                            (name.as_str(), inner),
                            ("codex", "openai-codex") | ("agy", "google-ai-ultra")
                        ))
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
        assert_eq!(agy.fragments(Profile::Deep), ["neon"]);
        assert_eq!(agy.exclude.unwrap(), ["argon", "orchestrator"]);
    }

    #[test]
    fn the_documented_defaults_are_the_real_ones() {
        let docs = include_str!("../../../docs/providers.md");
        let block = docs.split("```toml\n").nth(1).unwrap();
        let shown: Config = toml::from_str(block.split("```").next().unwrap()).unwrap();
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
        assert!(toml::from_str::<Config>("[billing]\nsubscripton_only = false").is_err());
    }
}
