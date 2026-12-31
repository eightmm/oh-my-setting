//! Keeps worker runs on the subscription the user already pays for.
use crate::{
    config::{Config, Login},
    provider::{Billing as Source, Kind, ModelInfo, State, Status},
    quota::Overage,
    types::{Failure, FailureKind, Paid, Result},
};

/// Variables that switch an official CLI from the subscription login to metered
/// or third-party billing, or to another endpoint. Claude Code, for example,
/// prefers its key variable over a stored claude.ai login.
pub const METERED_ENV: &[&str] = &[
    "ANTHROPIC_*",
    "CLAUDE_CODE_USE_*",
    "AWS_BEARER_TOKEN_BEDROCK",
    "CODEX_API_KEY",
    "CODEX_ACCESS_TOKEN",
    "OPENAI_*",
    "AGY_ADC_AUTH",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_CLOUD_*",
    "GOOGLE_GEMINI_BASE_URL",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "KIRO_API_KEY",
];

/// What a worker inherits. Everything else, including unrelated credentials of
/// the calling shell and its agent session markers, stays behind.
const BASE_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "COLORTERM",
    "LANG",
    "LANGUAGE",
    "LC_*",
    "TZ",
    "TMPDIR",
    "XDG_*",
    "DBUS_SESSION_BUS_ADDRESS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "NVM_DIR",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
];

fn matches(pattern: &str, name: &str) -> bool {
    pattern
        .strip_suffix('*')
        .map_or(pattern == name, |prefix| name.starts_with(prefix))
}

fn base(name: &str) -> bool {
    BASE_ENV.iter().any(|p| matches(p, name))
}

/// What a process that OMS leaves to the system gets, such as a schedule's timer:
/// the base every worker has, no `pass_env`, no login and nothing a shell would run.
pub fn unit_env(vars: impl Iterator<Item = (String, String)>) -> Vec<(String, String)> {
    let kept =
        vars.filter(|(name, _)| base(name) && !crate::sandbox::starts_code(name) && !metered(name));
    kept.map(crate::process::absolute_path).collect()
}

fn metered(name: &str) -> bool {
    METERED_ENV.iter().any(|p| matches(p, name))
}

/// The environment of one provider's CLI. Login variables go only to the CLI
/// they belong to.
pub fn worker_env(
    cfg: &Config,
    login: &Login,
    vars: impl Iterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    let vars: Vec<_> = vars.collect();
    let chosen = login_env(login, |name| {
        let found = vars.iter().find(|(n, _)| n == name);
        found.map(|(_, value)| value.clone())
    });
    let own = |name: &str| {
        name == login.kind.home_env()
            // It would win over the login in another directory.
            || login.kind == Kind::Claude && name == CLAUDE_TOKEN && login.account.home.is_none()
    };
    let mut env: Vec<_> = vars
        .into_iter()
        .filter(|(name, value)| {
            let wanted = own(name)
                || base(name)
                || crate::resources::hint(name, value)
                || cfg.pass_env.iter().any(|p| matches(p, name));
            wanted
                && (own(name) || name != CLAUDE_TOKEN)
                && !is_account_key(cfg, name)
                // Even `pass_env = ["*"]` must not supply a missing worker boundary.
                && !matches!(name.strip_prefix("OMS_"),
                    Some("READ" | "HIDE" | "RG" | "COPY" | "SANDBOX" | "PART_OF" | "RUN" | "DEPTH"))
                // A worker's shell would run what they name, outside any boundary.
                && !crate::sandbox::starts_code(name)
                && (!metered(name) || cfg.metered_allowed() && !login.own())
                && chosen.iter().all(|(n, _)| n != name)
        })
        .collect();
    env.extend(chosen);
    env
}

/// What tells one shell, terminal or project from another, and nothing about the login;
/// left out of a probe's key even where `pass_env` gives it to workers. A probe asks
/// about the login and the plan, never about a project, so the directory is left out
/// too: otherwise sessions of two projects, or `doctor` in a terminal and a Pi in tmux,
/// would never share a reading.
const SESSION_ENV: &[&str] = &[
    "PATH",
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
    "TERM",
    "TERM_*",
    "COLORTERM",
    "COLUMNS",
    "LINES",
    "LS_COLORS",
    "WINDOWID",
    "TMUX",
    "TMUX_*",
    "SSH_*",
    "LANG",
    "LANGUAGE",
    "LC_*",
    "TZ",
    "TMPDIR",
    "DBUS_SESSION_BUS_ADDRESS",
    // Of the login to the desktop or over ssh, not of the CLI's account. The XDG
    // directories of data, settings, state and cache stay: CLIs keep logins there.
    "XDG_SESSION_*",
    "XDG_CURRENT_DESKTOP",
    "XDG_SEAT*",
    "XDG_VTNR",
    "XDG_RUNTIME_DIR",
    "XDG_MENU_PREFIX",
    "XDG_DATA_DIRS",
    "XDG_CONFIG_DIRS",
    "XDG_GREETER_DATA_DIR",
    // Tools of the project the session works on.
    "VIRTUAL_ENV",
    "CONDA_*",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "NVM_DIR",
    "OMS_DEPTH",
    "OMS_RUN",
    "OMS_PART_OF",
];

/// What a probe's answer depends on, to key a reading kept for every session of this
/// user: the login, the program and its build, the CLI's directories and the
/// settings that shape the answer. None where a credential is in play, or no
/// program is: such a probe is never kept or shared.
pub fn probe_key(cfg: &Config, login: &Login) -> Option<String> {
    let program = login.kind.find(cfg)?;
    let built = std::fs::metadata(&program).ok()?;
    let mut parts = vec![
        env!("CARGO_PKG_VERSION").into(),
        format!(
            "{} {:?} {} {:?}",
            login.id,
            program,
            built.len(),
            built.modified()
        ),
        serde_json::to_string(&(
            &cfg.billing,
            &cfg.pass_env,
            &cfg.sandbox_read,
            &login.account,
        ))
        .ok()?,
        serde_json::to_string(&cfg.provider(login.kind.id())).ok()?,
    ];
    let mut env = worker_env(cfg, login, crate::process::own_env().into_iter());
    // Each shell hands on its variables in an order of its own.
    env.sort();
    let unrelated = |name: &str| SESSION_ENV.iter().any(|p| matches(p, name));
    for (name, value) in env.iter().filter(|(n, _)| !unrelated(n)) {
        let upper = name.to_uppercase();
        let secret = ["KEY", "TOKEN", "SECRET", "PASS", "AUTH", "CRED"];
        if metered(name) || name == CLAUDE_TOKEN || secret.iter().any(|w| upper.contains(w)) {
            return None;
        }
        parts.push(format!("{name}={value}"));
    }
    (login.account.key_env.is_none()).then(|| parts.join("\0"))
}

const CLAUDE_TOKEN: &str = "CLAUDE_CODE_OAUTH_TOKEN";

fn is_account_key(cfg: &Config, name: &str) -> bool {
    let mut keys = cfg.accounts.values().filter_map(|a| a.key_env.as_deref());
    keys.any(|key| key == name)
}

/// What makes a CLI use this login. The only place that reads a key.
pub fn login_env(login: &Login, get: impl Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let account = &login.account;
    let home = account.home.as_ref();
    let mut env: Vec<_> = home
        .map(|dir| (login.kind.home_env().into(), dir.display().to_string()))
        .into_iter()
        .collect();
    if let Some(from) = &account.key_env {
        let to = login.kind.key_env().or(account.key_as.as_deref());
        if let Some(key) = get(from).filter(|k| !k.is_empty()) {
            env.push((to.unwrap_or(from).into(), key));
        }
    }
    env
}

/// Whether a variable would log an account's CLI in as someone else.
pub fn overrides_login(cfg: &Config, login: &Login, name: &str) -> bool {
    login.own()
        && (metered(name)
            || is_account_key(cfg, name)
            || name == CLAUDE_TOKEN
            // For agy that is HOME, which is replaced but never missing.
            || name == login.kind.home_env())
}

/// Names only; a value is never read into a message.
pub fn ignored_metered_env(vars: impl Iterator<Item = String>) -> Vec<String> {
    let mut found: Vec<_> = vars.filter(|name| metered(name)).collect();
    found.sort();
    found
}

/// What is left of a window, never rounded up: 99.7% used is not "0%", nor is
/// 0.4% used "100%".
pub fn left(used: f64) -> String {
    let left = (100.0 - used).clamp(0.0, 100.0);
    if left > 0.0 && left < 1.0 {
        "<1%".into()
    } else {
        format!("{}%", left.floor())
    }
}

/// A time left, as `40m`, `5h` or `3d`.
pub fn span(seconds: i64) -> String {
    let minutes = (seconds.max(0) + 30) / 60;
    match minutes {
        ..60 => format!("{minutes}m"),
        60..2880 => format!("{}h", (minutes + 30) / 60),
        _ => format!("{}d", (minutes + 720) / 1440),
    }
}

/// Usage only rises until a reset, so an old reading can prove a full plan but
/// not one with something left.
pub(crate) const FRESH: i64 = 1800;

/// Percent at which a run no longer starts.
fn limit(cfg: &Config, overage: Overage) -> f64 {
    match (overage, cfg.billing.allow_credit_overage) {
        (Overage::Disabled, _) => 100.0,
        (_, true) => f64::INFINITY,
        // Credits take over silently at 100%, so stop a little before that.
        (_, false) => 100.0 - cfg.billing.overage_margin_percent,
    }
}

/// The most a reading that stands in may show used, for a provider that never says
/// whether credits pay beyond its plan: room for 15 minutes of use.
const KEPT_USED: f64 = 80.0;

/// Who pays for a model through this account.
pub fn source(status: &Status, model: &ModelInfo) -> Source {
    model.billing.unwrap_or(status.billing)
}

fn state_for(cfg: &Config, status: &Status, model: &ModelInfo, now: i64) -> State {
    match source(status, model) {
        Source::Subscription => {}
        Source::Metered => return State::Metered,
        Source::Unknown => return State::Unknown,
        // Nothing limits it; whether it answers is its health, not a quota.
        Source::Local => return State::QuotaUnknown,
    }
    let Some(quota) = &status.quota else {
        return State::QuotaUnknown;
    };
    match quota.fullest(model.quota_group.as_deref(), now) {
        None => State::QuotaUnknown,
        Some(w) if w.used_percent >= limit(cfg, quota.overage) => State::Exhausted,
        Some(_) if !(0..=FRESH).contains(&now.saturating_sub(quota.observed_at)) => {
            State::QuotaStale
        }
        Some(_) => State::Available,
    }
}

/// The state of the model with most left; one spent group leaves the rest usable. Models
/// that the account reaches but pays for otherwise do not count.
pub fn state(cfg: &Config, status: &Status) -> State {
    let now = crate::now();
    let own = status
        .models
        .iter()
        .filter(|m| source(status, m) == status.billing);
    let models = own.map(|m| state_for(cfg, status, m, now));
    let any = || state_for(cfg, status, &ModelInfo::named(""), now);
    models.min().unwrap_or_else(any)
}

/// What a caller should know about an admitted run, if anything.
pub fn caveat(cfg: &Config, status: &Status, model: &ModelInfo) -> Option<&'static str> {
    if source(status, model) == Source::Local {
        return Some(match &model.health {
            Some(h) if h.up => "uses your server compute, no plan",
            _ => "uses your server compute, no plan; availability unconfirmed",
        });
    }
    match state_for(cfg, status, model, crate::now()) {
        State::QuotaUnknown => Some("quota unknown, so use beyond the plan cannot be ruled out"),
        State::QuotaStale => Some("the last quota reading is old or dated in the future"),
        _ => None,
    }
}

/// When a plan that is used up for `model` has room again: the latest reset of
/// the windows that bind. None while it has room, or when any binding window's
/// reset time is unknown.
pub fn resets(cfg: &Config, status: &Status, model: &ModelInfo) -> Option<i64> {
    let now = crate::now();
    if state_for(cfg, status, model, now) != State::Exhausted {
        return None;
    }
    let quota = status.quota.as_ref()?;
    let limit = limit(cfg, quota.overage);
    let mut latest = None;
    for w in quota
        .active(model.quota_group.as_deref(), now)
        .filter(|w| w.used_percent >= limit)
    {
        let at = w.resets_at?;
        latest = Some(latest.map_or(at, |best: i64| best.max(at)));
    }
    latest
}

/// How a run that no known plan covers is paid for.
pub fn cost(status: &Status, model: &ModelInfo) -> Option<&'static str> {
    match source(status, model) {
        Source::Subscription | Source::Local => None,
        Source::Metered => Some("paid per use"),
        Source::Unknown => Some("possibly paid per use"),
    }
}

/// Refuses a run that is not known to be covered by a subscription, or whose
/// next tokens would be paid from credits. `fallback` is true when the provider
/// was not the first choice; `paid` is the account the user agreed to pay for.
pub fn admit(
    cfg: &Config,
    status: &Status,
    model: &ModelInfo,
    fallback: bool,
    paid: Option<&str>,
) -> Result<()> {
    admit_at(cfg, status, model, fallback, paid, crate::now())
}

fn admit_at(
    cfg: &Config,
    status: &Status,
    model: &ModelInfo,
    fallback: bool,
    paid: Option<&str>,
    now: i64,
) -> Result<()> {
    let id = &status.id;
    let blocked = |text: String| Err(Failure::new(FailureKind::BillingBlocked, text));
    let state = state_for(cfg, status, model, now);
    match state {
        State::Metered if !cfg.may_pay(id) => {
            let how = if cfg.billing.never_pay {
                ", and nothing may be paid here"
            } else if cfg.accounts.contains_key(id) {
                "; to allow that, set `metered = true` for it"
            } else {
                ""
            };
            return blocked(format!("{id} would use a metered API account{how}"));
        }
        State::Unknown if cfg.billing.subscription_only => {
            return blocked(format!(
                "{id}: the billing source could not be confirmed as a subscription"
            ));
        }
        _ => {}
    }
    // Nobody bills it, and it has no plan to use up.
    if source(status, model) == Source::Local {
        return Ok(());
    }
    if fallback && source(status, model) != Source::Subscription && !cfg.billing.allow_paid_fallback
    {
        return blocked(format!("{id}: paid fallback is off"));
    }
    let overage = status
        .quota
        .as_ref()
        .map_or(Overage::Unknown, |q| q.overage);
    if state == State::Exhausted {
        let quota = status.quota.as_ref().expect("exhausted comes from a quota");
        let window = quota
            .fullest(model.quota_group.as_deref(), now)
            .expect("exhausted comes from a window");
        if let Some(cause) = window.cause() {
            return Err(Failure::new(
                FailureKind::QuotaExhausted,
                format!("{id}: {cause}"),
            ));
        }
        let detail = if window.used_percent < 100.0 {
            "; stopping early because further use could spend credits"
        } else {
            ""
        };
        return Err(Failure::new(
            FailureKind::QuotaExhausted,
            format!(
                "{id} {} window is {:.1}% used{}{detail}",
                window.id,
                window.used_percent,
                window.resets_at.map_or(String::new(), |t| {
                    format!(" and resets in {}", span(t - now))
                })
            ),
        ));
    }
    // A reading that stands in for a failed one may be 15 minutes old. Runs start on it
    // only where use since then cannot have moved silently to credits.
    if status.standing_in() && !cfg.billing.allow_credit_overage {
        let used = status
            .quota
            .as_ref()
            .and_then(|q| q.fullest(model.quota_group.as_deref(), now))
            .map_or(0.0, |w| w.used_percent);
        let says = Kind::parse(&status.provider).is_some_and(Kind::reports_overage);
        let why = match overage {
            Overage::Disabled => None,
            Overage::Enabled => Some("credits on the account would pay beyond the plan"),
            Overage::Unknown if says => {
                Some("whether credits would pay beyond the plan is unknown")
            }
            Overage::Unknown if used > KEPT_USED => Some("it was over 80% used then"),
            Overage::Unknown => None,
        };
        if let Some(why) = why {
            return blocked(format!(
                "{id}: its limits could not be read just now, and the older reading is no \
                 proof that the plan covers a run: {why}"
            ));
        }
    }
    if cfg.billing.strict_no_overage && (state, overage) != (State::Available, Overage::Disabled) {
        return blocked(format!(
            "{id}: strict_no_overage needs a current quota and credits that are known to be off \
             (quota {}, credits {})",
            if state == State::Available {
                "read"
            } else {
                "not known"
            },
            match overage {
                Overage::Disabled => "off",
                Overage::Enabled => "on",
                Overage::Unknown => "not known",
            }
        ));
    }
    // Last, so that the user is asked only about a run that can then start.
    if let Some(cost) = cost(status, model)
        && cfg.billing.require_paid_confirmation
        && paid != Some(id)
    {
        // A model reads this: it names who decides, not how to get around it.
        let text = format!(
            "{id} is {cost}, so it runs only when a request names it and the user agrees to pay. \
             This run was not started. Tell the user and leave it to them"
        );
        return Err(Failure {
            paid: Some(Box::new(Paid {
                account: id.clone(),
                provider: status.provider.clone(),
                model: model.id.clone(),
                cost: cost.into(),
            })),
            ..Failure::new(FailureKind::BillingBlocked, text)
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::{Quota, Window};

    fn status(billing: Source, used: f64, overage: Overage, age: i64) -> Status {
        let now = crate::now();
        Status {
            billing,
            quota: Some(Quota {
                windows: vec![Window {
                    id: "weekly".into(),
                    group: None,
                    used_percent: used,
                    resets_at: Some(now + 60),
                }],
                overage,
                observed_at: now - age,
                source: "test".into(),
                kept: false,
            }),
            ..Status::new("codex", "openai")
        }
    }

    #[test]
    fn each_state_is_told_apart_and_admitted_by_one_rule() {
        use Overage::{Disabled, Enabled, Unknown};
        use Source::Subscription as Plan;
        let blocked = Some(FailureKind::BillingBlocked);
        let spent = Some(FailureKind::QuotaExhausted);
        let bare = |billing| Status {
            billing,
            ..Status::new("codex", "openai")
        };
        // Status, its state, and the answer in normal, strict and credit mode.
        let table = [
            (
                status(Plan, 50.0, Disabled, 0),
                State::Available,
                [None, None, None],
            ),
            (
                status(Plan, 50.0, Enabled, 0),
                State::Available,
                [None, blocked, None],
            ),
            (
                status(Plan, 50.0, Unknown, 0),
                State::Available,
                [None, blocked, None],
            ),
            (
                status(Plan, 50.0, Disabled, 3600),
                State::QuotaStale,
                [None, blocked, None],
            ),
            (
                status(Plan, 10.0, Disabled, -3600),
                State::QuotaStale,
                [None, blocked, None],
            ),
            (bare(Plan), State::QuotaUnknown, [None, blocked, None]),
            (
                status(Plan, 99.0, Disabled, 0),
                State::Available,
                [None, None, None],
            ),
            // Credits could be drawn next: stop inside the margin.
            (
                status(Plan, 98.5, Enabled, 0),
                State::Exhausted,
                [spent, spent, None],
            ),
            (
                status(Plan, 98.5, Unknown, 0),
                State::Exhausted,
                [spent, spent, None],
            ),
            (
                status(Plan, 97.0, Enabled, 0),
                State::Available,
                [None, blocked, None],
            ),
            // An old reading still proves a full plan.
            (
                status(Plan, 100.0, Disabled, 3600),
                State::Exhausted,
                [spent; 3],
            ),
            (bare(Source::Metered), State::Metered, [blocked; 3]),
            (bare(Source::Unknown), State::Unknown, [blocked; 3]),
        ];
        let mut strict = Config::default();
        strict.billing.strict_no_overage = true;
        let mut credit = Config::default();
        credit.billing.allow_credit_overage = true;
        for (s, expected, answers) in table {
            let normal = Config::default();
            assert_eq!(state(&normal, &s), expected, "{s:?}");
            for (cfg, answer) in [&normal, &strict, &credit].into_iter().zip(answers) {
                let got = admit(cfg, &s, &ModelInfo::named("m"), false, None);
                assert_eq!(got.err().map(|e| e.kind), answer, "{s:?}");
            }
        }
    }

    #[test]
    fn admission_uses_one_snapshot_at_reset() {
        let reset = 1_800_000_000;
        let mut s = status(Source::Subscription, 100.0, Overage::Disabled, 0);
        let quota = s.quota.as_mut().unwrap();
        quota.observed_at = reset - 60;
        quota.windows[0].resets_at = Some(reset);
        let model = ModelInfo::named("");
        let mut cfg = Config::default();
        assert_eq!(
            admit_at(&cfg, &s, &model, false, None, reset - 1)
                .unwrap_err()
                .kind,
            FailureKind::QuotaExhausted
        );
        assert_eq!(state_for(&cfg, &s, &model, reset), State::QuotaUnknown);
        assert!(admit_at(&cfg, &s, &model, false, None, reset).is_ok());
        cfg.billing.strict_no_overage = true;
        assert_eq!(
            admit_at(&cfg, &s, &model, false, None, reset)
                .unwrap_err()
                .kind,
            FailureKind::BillingBlocked
        );

        // When several windows block a run, the plan has room only after the last resets.
        let now = crate::now();
        let mut multi = status(Source::Subscription, 100.0, Overage::Enabled, 0);
        let quota = multi.quota.as_mut().unwrap();
        quota.windows = vec![
            Window {
                id: "5h".into(),
                group: None,
                used_percent: 100.0,
                resets_at: Some(now + 600),
            },
            Window {
                id: "weekly".into(),
                group: None,
                used_percent: 99.0,
                resets_at: Some(now + 20_000),
            },
        ];
        assert_eq!(
            resets(&Config::default(), &multi, &model),
            Some(now + 20_000)
        );
        multi.quota.as_mut().unwrap().windows[1].resets_at = None;
        assert_eq!(resets(&Config::default(), &multi, &model), None);
    }

    /// The table in `docs/providers.md`, row by row.
    #[test]
    fn paid_use_needs_a_setting_and_then_the_users_yes() {
        use Source::{Metered, Subscription, Unknown};
        const ACCOUNT: &str = "[accounts.api]\nprovider = \"codex\"\nkey_env = \"K\"\n";
        const BOTH: &str = "subscription_only = false\nallow_metered_api = true\n";
        // Account, billing, settings, then: allowed at all, as a fallback.
        let table = [
            ("codex", Subscription, "", "", true, true),
            ("api", Metered, "", "", false, false),
            ("api", Metered, "", "metered = true", true, false),
            ("api", Metered, BOTH, "", true, false),
            ("codex", Metered, "", "", false, false),
            (
                "codex",
                Metered,
                "allow_metered_api = true\n",
                "",
                false,
                false,
            ),
            (
                "codex",
                Metered,
                "subscription_only = false\n",
                "",
                false,
                false,
            ),
            ("codex", Metered, BOTH, "", true, false),
            ("codex", Unknown, "", "", false, false),
            (
                "codex",
                Unknown,
                "subscription_only = false\n",
                "",
                true,
                false,
            ),
        ];
        for (id, billing, settings, account, allowed, fallback) in table {
            let row = format!("{id} {billing:?} {settings} {account}");
            let s = Status {
                id: id.into(),
                ..status(billing, 50.0, Overage::Disabled, 0)
            };
            let model = ModelInfo::named("m");
            let go = |more: &str, at: bool, paid: Option<&str>| {
                let text = format!("[billing]\n{settings}{more}\n{ACCOUNT}{account}\n");
                let cfg: Config = toml::from_str(&text).unwrap();
                admit(&cfg, &s, &model, at, paid)
            };
            let free = billing == Subscription;
            let off = "require_paid_confirmation = false";
            assert_eq!(go(off, false, None).is_ok(), allowed, "{row}");
            assert_eq!(go(off, true, None).is_ok(), fallback, "{row}");
            assert_eq!(go("", false, Some(id)).is_ok(), allowed, "{row}");
            // Consent lifts no other rule, and is for one account.
            assert_eq!(go("", true, Some(id)).is_ok(), fallback, "{row}");
            let strict = "strict_no_overage = true";
            assert_eq!(go(strict, false, Some(id)).is_ok(), free, "{row}");
            for paid in [None, Some("other")] {
                let got = go("", false, paid);
                assert_eq!(got.is_ok(), free, "{row}");
                let asks = got.err().and_then(|e| e.paid).map(|p| p.account);
                assert_eq!(asks.as_deref(), (allowed && !free).then_some(id), "{row}");
            }
            let more = "allow_paid_fallback = true";
            assert_eq!(go(more, true, Some(id)).is_ok(), allowed, "{row}");
            assert_eq!(go(more, true, None).is_ok(), free, "{row}");
            let both = format!("{more}\n{off}");
            assert_eq!(go(&both, true, None).is_ok(), allowed, "{row}");
        }
    }

    #[test]
    fn no_worker_inherits_a_key_an_endpoint_or_another_login() {
        let keys = [
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "CODEX_API_KEY",
            "CODEX_ACCESS_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "CLAUDE_CODE_USE_BEDROCK",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "GOOGLE_GEMINI_BASE_URL",
            "GOOGLE_CLOUD_PROJECT",
            "KIRO_API_KEY",
        ];
        let logins = [
            ("CODEX_HOME", Some(Kind::Codex)),
            ("CLAUDE_CONFIG_DIR", Some(Kind::Claude)),
            ("CLAUDE_CODE_OAUTH_TOKEN", Some(Kind::Claude)),
            ("PI_CODING_AGENT_DIR", Some(Kind::Pi)),
            ("CLAUDECODE", None),
            ("AWS_PROFILE", None),
        ];
        let names = |cfg: &Config, kind: Kind| -> Vec<String> {
            let all = keys.iter().chain(logins.iter().map(|(name, _)| name));
            let vars = all.chain(&["PATH", "CUDA_HOME", "OMS_SANDBOX", "OMS_COPY"]);
            let login = cfg.login(kind.id()).unwrap();
            let env = worker_env(cfg, &login, vars.map(|n| (n.to_string(), "x".into())));
            env.into_iter().map(|(name, _)| name).collect()
        };
        // Passing everything on is the widest a user can ask for.
        let wide = Config {
            pass_env: vec!["*".into()],
            ..Config::default()
        };
        for kind in Kind::ALL {
            let own = logins.iter().filter(|(_, k)| *k == Some(kind));
            let mut expected: Vec<_> = own.map(|(name, _)| *name).collect();
            expected.push("PATH");
            assert_eq!(names(&Config::default(), kind), expected);
            assert!(names(&wide, kind).iter().all(|n| !keys.contains(&&**n)));
            assert!(names(&wide, kind).contains(&"CUDA_HOME".to_string()));
            assert!(names(&wide, kind).iter().all(|n| !n.starts_with("OMS_")));
        }
        let mut paid = wide;
        paid.billing.subscription_only = false;
        paid.billing.allow_metered_api = true;
        assert!(names(&paid, Kind::Codex).contains(&"OPENAI_API_KEY".to_string()));
        let found = ignored_metered_env(keys.iter().map(ToString::to_string));
        assert_eq!(found.len(), keys.len());
    }

    #[test]
    fn a_configured_home_replaces_the_inherited_one() {
        let cfg: Config = toml::from_str("[providers.codex]\nhome = \"/second\"").unwrap();
        let vars = [("CODEX_HOME".to_string(), "/first".to_string())];
        let env = worker_env(&cfg, &cfg.login("codex").unwrap(), vars.into_iter());
        assert_eq!(env, [("CODEX_HOME".to_string(), "/second".to_string())]);
    }

    #[test]
    fn a_key_reaches_only_the_account_it_belongs_to() {
        // Everything is passed on and paid use is allowed: the widest setting.
        let cfg: Config = toml::from_str(
            "pass_env = [\"*\"]\n[billing]\nsubscription_only = false\nallow_metered_api = true\n\
             [accounts.paid]\nprovider = \"claude\"\nhome = \"/paid\"\nkey_env = \"MY_KEY\"\n\
             [accounts.plan]\nprovider = \"claude\"\nhome = \"/plan\"\n\
             [accounts.router]\nprovider = \"pi\"\nhome = \"/pi\"\npi_provider = \"openrouter\"\n\
             key_env = \"ROUTER_WORK\"\nkey_as = \"OPENROUTER_API_KEY\"\n",
        )
        .unwrap();
        let vars = [
            ("MY_KEY", "mine"),
            ("ROUTER_WORK", "work"),
            ("ANTHROPIC_API_KEY", "stray"),
            ("CLAUDE_CODE_OAUTH_TOKEN", "first"),
            ("CLAUDE_CONFIG_DIR", "/first"),
        ];
        let env = |id: &str| {
            let vars = vars.map(|(n, v)| (n.to_string(), v.to_string()));
            let mut env = worker_env(&cfg, &cfg.login(id).unwrap(), vars.into_iter());
            env.sort();
            env.into_iter()
                .map(|(n, v)| format!("{n}={v}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            env("paid"),
            ["ANTHROPIC_API_KEY=mine", "CLAUDE_CONFIG_DIR=/paid"]
        );
        assert_eq!(env("plan"), ["CLAUDE_CONFIG_DIR=/plan"]);
        for id in ["claude", "codex", "agy", "kiro", "pi", "router"] {
            let env = env(id).join(" ");
            assert!(!env.contains("=mine"), "{id}: {env}");
            assert_eq!(env.contains("=work"), id == "router", "{id}: {env}");
        }
        assert!(env("router").contains(&"OPENROUTER_API_KEY=work".to_string()));
        // The user's own terminal keeps the rest of its environment.
        let plan = cfg.login("plan").unwrap();
        let dropped = |n: &str| overrides_login(&cfg, &plan, n);
        assert!(vars.iter().all(|(n, _)| dropped(n)));
        assert!(!dropped("PATH") && !dropped("EDITOR"));
    }
}
