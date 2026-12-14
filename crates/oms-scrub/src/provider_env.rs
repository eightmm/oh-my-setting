//! Names only. Account selection, override refusal and spending consent are
//! separate decisions. A billing switch does not prove a served model or cost.
use std::process::Command;

const CODEX_API: &str = concat!("CODEX_API_", "KEY");
const OPENAI_API: &str = concat!("OPENAI_API_", "KEY");
const OPENAI_URL: &str = "OPENAI_BASE_URL";
const CLAUDE_API: &str = concat!("ANTHROPIC_API_", "KEY");
pub const CLAUDE_AUTH: &str = concat!("ANTHROPIC_AUTH_", "TOKEN");
const CLAUDE_OAUTH: &str = concat!("CLAUDE_CODE_OAUTH_", "TOKEN");
pub const CLAUDE_URL: &str = "ANTHROPIC_BASE_URL";
const BEDROCK: &str = "CLAUDE_CODE_USE_BEDROCK";
const VERTEX: &str = "CLAUDE_CODE_USE_VERTEX";
const FOUNDRY: &str = "CLAUDE_CODE_USE_FOUNDRY";
const AWS: &str = "CLAUDE_CODE_USE_ANTHROPIC_AWS";

pub const CODEX: &[&str] = &[
    CODEX_API,
    concat!("CODEX_ACCESS_", "TOKEN"),
    OPENAI_API,
    OPENAI_URL,
];
pub const CLAUDE_CREDENTIALS: &[&str] = &[CLAUDE_API, CLAUDE_AUTH, CLAUDE_OAUTH];
pub const CLAUDE: &[&str] = &[
    CLAUDE_API,
    CLAUDE_AUTH,
    CLAUDE_OAUTH,
    CLAUDE_URL,
    "ANTHROPIC_CUSTOM_HEADERS",
    BEDROCK,
    VERTEX,
    FOUNDRY,
    AWS,
];
const GOOGLE: &[&str] = &[concat!("GEMINI_API_", "KEY"), concat!("GOOGLE_API_", "KEY")];

pub fn billing_overrides(provider: &str) -> &'static [&'static str] {
    match provider {
        "codex" => &[CODEX_API, OPENAI_API],
        "claude" => &[CLAUDE_API, BEDROCK, VERTEX, FOUNDRY, AWS],
        "antigravity" | "gemini" => GOOGLE,
        _ => &[],
    }
}

/// Native children may inherit their own provider's settings. For login or
/// an isolated account with no ambient authority pass an empty provider.
pub fn foreign(provider: &str) -> impl Iterator<Item = &'static str> {
    let provider = match provider {
        "agy" | "gemini" => "antigravity",
        name => name,
    };
    [
        ("codex", CODEX),
        ("claude", CLAUDE),
        ("antigravity", GOOGLE),
    ]
    .into_iter()
    .filter(move |(owner, _)| *owner != provider)
    .flat_map(|(_, vars)| vars.iter().copied())
}

/// Subscription probes preserve the configured Codex endpoint.
pub fn subscription_env(command: &mut Command) {
    for key in foreign("").filter(|key| *key != OPENAI_URL) {
        command.env_remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_billing_and_subscription_have_distinct_boundaries() {
        let mut command = Command::new("codex");
        for key in foreign("") {
            command.env(key, "fixture");
        }
        subscription_env(&mut command);
        assert_eq!(command.get_envs().count(), 15);
        for (key, value) in command.get_envs() {
            assert_eq!(value.is_some(), key == OPENAI_URL);
        }
        for (provider, own, paid) in [
            ("codex", CODEX, 2),
            ("claude", CLAUDE, 5),
            ("antigravity", GOOGLE, 2),
        ] {
            let billing = billing_overrides(provider);
            assert_eq!(billing.len(), paid);
            assert!(billing.iter().all(|key| own.contains(key)));
            assert!(foreign(provider).all(|key| !own.contains(&key)));
            assert_eq!(foreign(provider).count() + own.len(), 15);
        }
        assert!(CLAUDE_CREDENTIALS.iter().all(|key| CLAUDE.contains(key)));
        assert!(!billing_overrides("claude").contains(&CLAUDE_OAUTH));
    }
}
