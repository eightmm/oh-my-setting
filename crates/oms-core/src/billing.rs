//! Keeps worker runs on the subscription the user already pays for.
use crate::{
    config::Config,
    provider::{Billing as Source, ModelInfo, Status},
    types::{Failure, FailureKind, Result},
};

/// Variables that switch an official CLI from the subscription login to metered
/// or third-party billing. Claude Code, for example, prefers its key variable
/// over a stored claude.ai login.
pub const METERED_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_VERTEX",
    "CODEX_API_KEY",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "AGY_ADC_AUTH",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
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
    "CODEX_HOME",
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "PI_CODING_AGENT_DIR",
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

pub fn worker_env(
    cfg: &Config,
    vars: impl Iterator<Item = (String, String)>,
) -> Vec<(String, String)> {
    vars.filter(|(name, _)| {
        let wanted = BASE_ENV.iter().any(|p| matches(p, name))
            || cfg.pass_env.iter().any(|p| matches(p, name));
        wanted && (cfg.metered_allowed() || !METERED_ENV.contains(&name.as_str()))
    })
    .collect()
}

/// Names only; a value is never read into a message.
pub fn ignored_metered_env(vars: impl Iterator<Item = String>) -> Vec<String> {
    let mut found: Vec<_> = vars
        .filter(|name| METERED_ENV.contains(&name.as_str()))
        .collect();
    found.sort();
    found
}

/// Refuses a run that is not known to be covered by a subscription, or whose
/// next tokens would be paid from credits. `fallback` is true when the provider
/// was not the first choice.
pub fn admit(cfg: &Config, status: &Status, model: &ModelInfo, fallback: bool) -> Result<()> {
    let blocked = |text: String| Err(Failure::new(FailureKind::BillingBlocked, text));
    match status.billing {
        Source::Subscription => {}
        Source::Metered if !cfg.metered_allowed() => {
            return blocked(format!("{} would use a metered API account", status.id));
        }
        Source::Metered => {}
        Source::Unknown if cfg.billing.subscription_only => {
            return blocked(format!(
                "{}: the billing source could not be confirmed as a subscription",
                status.id
            ));
        }
        Source::Unknown => {}
    }
    if fallback && status.billing != Source::Subscription && !cfg.billing.allow_paid_fallback {
        return blocked(format!("{}: paid fallback is off", status.id));
    }
    let Some(quota) = &status.quota else {
        return Ok(());
    };
    let now = crate::now();
    if let Some(window) = quota.fullest(model.quota_group.as_deref(), now) {
        // Credits take over silently at 100%, so stop a little before that.
        let guard = quota.credits_possible && !cfg.billing.allow_credit_overage;
        let limit = match (guard, quota.credits_possible) {
            (true, _) => 100.0 - cfg.billing.overage_margin_percent,
            (false, true) => f64::INFINITY,
            (false, false) => 100.0,
        };
        if window.used_percent >= limit {
            let detail = if guard && window.used_percent < 100.0 {
                "; stopping early because further use would spend credits"
            } else {
                ""
            };
            return Err(Failure::new(
                FailureKind::QuotaExhausted,
                format!(
                    "{} {} window is {:.1}% used{detail}",
                    status.id, window.id, window.used_percent
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quota::{Quota, Window};

    fn status(billing: Source, used: f64, credits: bool) -> Status {
        Status {
            billing,
            quota: Some(Quota {
                windows: vec![Window {
                    id: "weekly".into(),
                    group: None,
                    used_percent: used,
                    resets_at: Some(crate::now() + 60),
                }],
                credits_possible: credits,
                observed_at: crate::now(),
                source: "test".into(),
            }),
            ..Status::new("codex", "openai")
        }
    }

    #[test]
    fn metered_unknown_and_exhausted_paths_are_refused() {
        let (mut cfg, model) = (Config::default(), ModelInfo::named("m"));
        let kind = |cfg: &Config, s: &Status, fb| admit(cfg, s, &model, fb).err().map(|e| e.kind);
        let blocked = Some(FailureKind::BillingBlocked);
        let exhausted = Some(FailureKind::QuotaExhausted);
        assert_eq!(
            kind(&cfg, &status(Source::Subscription, 99.0, false), false),
            None
        );
        assert_eq!(
            kind(&cfg, &status(Source::Metered, 0.0, false), false),
            blocked
        );
        assert_eq!(
            kind(&cfg, &status(Source::Unknown, 0.0, false), false),
            blocked
        );
        assert_eq!(
            kind(&cfg, &status(Source::Subscription, 100.0, false), false),
            exhausted
        );
        // Credits would be drawn next: stop inside the margin.
        assert_eq!(
            kind(&cfg, &status(Source::Subscription, 98.5, true), false),
            exhausted
        );
        assert_eq!(
            kind(&cfg, &status(Source::Subscription, 97.0, true), false),
            None
        );
        cfg.billing.allow_credit_overage = true;
        assert_eq!(
            kind(&cfg, &status(Source::Subscription, 100.0, true), false),
            None
        );
        cfg.billing.subscription_only = false;
        cfg.billing.allow_metered_api = true;
        assert_eq!(
            kind(&cfg, &status(Source::Metered, 0.0, false), false),
            None
        );
        assert_eq!(
            kind(&cfg, &status(Source::Metered, 0.0, false), true),
            blocked
        );
    }

    #[test]
    fn workers_never_inherit_keys_or_agent_markers() {
        let mut cfg = Config {
            pass_env: vec!["CUDA_*".into(), "OPENAI_API_KEY".into()],
            ..Config::default()
        };
        let names = [
            "PATH",
            "CUDA_HOME",
            "OPENAI_API_KEY",
            "CLAUDECODE",
            "AWS_PROFILE",
        ];
        let env = |cfg: &Config| -> Vec<String> {
            worker_env(cfg, names.iter().map(|n| (n.to_string(), "x".into())))
                .into_iter()
                .map(|(n, _)| n)
                .collect()
        };
        assert_eq!(env(&cfg), ["PATH", "CUDA_HOME"]);
        cfg.billing.subscription_only = false;
        cfg.billing.allow_metered_api = true;
        assert_eq!(env(&cfg), ["PATH", "CUDA_HOME", "OPENAI_API_KEY"]);
    }
}
