/// Native harness discovery order shared by model probes, doctor and peer execution.
/// Custom adapter discovery and executable checks remain local to the caller.
pub const BUILTINS: &[(&str, &str)] = &[
    ("codex", "codex"),
    ("claude", "claude"),
    ("antigravity", "agy"),
    ("cursor", "cursor-agent"),
    ("grok", "grok"),
    ("gemini", "gemini"),
    ("qwen", "qwen"),
    ("opencode", "opencode"),
    ("deepseek", "dsh"),
    ("vibe", "vibe"),
    ("pi", "pi"),
    ("copilot", "copilot"),
    ("droid", "droid"),
    ("aider", "aider"),
    ("muse", "muse"),
    ("kimi", "kimi"),
    ("kiro", "kiro-cli"),
    ("continue", "cn"),
    ("goose", "goose"),
    ("cline", "cline"),
    ("kilo", "kilo"),
    ("openhands", "openhands"),
    ("auggie", "auggie"),
];

pub fn builtin_binary(provider: &str) -> Option<&'static str> {
    BUILTINS
        .iter()
        .find_map(|&(name, bin)| (name == provider).then_some(bin))
}

pub fn canonical_provider(raw: &str) -> &str {
    match raw {
        "grok-build" => "grok",
        "gemini-cli" => "gemini",
        "qwen-code" => "qwen",
        "opencode2" => "opencode",
        "deepseek-harness" => "deepseek",
        "mistral-vibe" => "vibe",
        "github-copilot" => "copilot",
        "factory-droid" => "droid",
        _ => BUILTINS
            .iter()
            .find_map(|&(name, bin)| (bin == raw).then_some(name))
            .unwrap_or(raw),
    }
}

pub fn provider_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.contains("..")
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

/// Persisted assignments require the canonical spelling, including for adapters.
pub fn canonical_id(name: &str) -> bool {
    provider_id(name) && canonical_provider(name) == name
}
