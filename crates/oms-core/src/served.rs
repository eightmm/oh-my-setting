//! Whether the model a provider says it served is the one that was asked for.

use crate::provider::vendor;

const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Served {
    Same,
    /// Another model of the same vendor.
    Instead,
    /// A model of another vendor: no result of the one asked for.
    OtherVendor,
}

/// `provider/` prefix, effort suffix (agy reports `slug-low`), `[1m]`-style tag
/// and date stamp are no part of a model's identity.
pub(crate) fn normalize(id: &str) -> String {
    let id = id.to_ascii_lowercase();
    let id = id.rsplit('/').next().unwrap_or(&id);
    let id = id.split('[').next().unwrap_or(id).trim();
    let mut parts: Vec<&str> = id.split('-').collect();
    if parts.len() > 1 && EFFORTS.contains(&parts[parts.len() - 1]) {
        parts.pop();
    }
    if parts.len() > 1
        && parts
            .last()
            .is_some_and(|p| p.len() == 8 && p.bytes().all(|b| b.is_ascii_digit()))
    {
        parts.pop();
    }
    let name = parts.join("-");
    // Kiro uses a dotted Claude version where agy uses a dash. Do not
    // collapse unrelated catalogs, custom model names or arbitrary suffixes.
    if name.contains('.') && claude_series(&name).is_some() {
        name.replace('.', "-")
    } else {
        name
    }
}

fn claude_series(id: &str) -> Option<&str> {
    let (series, version) = id.strip_prefix("claude-")?.split_once('-')?;
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let plain = version.split_once(['.', '-']).map_or_else(
        || numeric(version),
        |(major, minor)| numeric(major) && numeric(minor),
    );
    (plain && !series.is_empty() && series.bytes().all(|b| b.is_ascii_alphabetic()))
        .then_some(series)
}

/// Match served slugs to catalog choices without pooling different Pi
/// namespaces, family aliases, custom suffixes or distinct numeric versions.
pub(crate) fn outcome_key(id: &str) -> String {
    if !id.contains(['/', '[']) {
        if id.starts_with("claude-") {
            let name = normalize(id);
            if claude_series(&name).is_some() {
                return name;
            }
        } else if id.starts_with("gemini-")
            && let Some((name, effort)) = id.rsplit_once('-')
            && EFFORTS.contains(&effort)
        {
            return name.to_owned();
        }
    }
    id.to_owned()
}

/// A selector like `auto` is not an underlying model reported by a CLI.
pub(crate) fn identity(run: &crate::types::RunRecord) -> Option<String> {
    specific(run.served_model.as_deref().or(run.model.as_deref())?)
}

pub(crate) fn specific(id: &str) -> Option<String> {
    let name = normalize(id);
    (!matches!(name.as_str(), "" | "auto" | "default" | "unknown")).then_some(name)
}

pub(crate) fn same_family(a: &str, b: &str) -> bool {
    claude_series(a).is_some_and(|s| claude_series(b) == Some(s))
}

pub fn check(requested: &str, served: &str) -> Served {
    let (want, got) = (normalize(requested), normalize(served));
    // A one-word alias such as `opus` names a family the served id belongs to.
    let alias = |a: &str, b: &str| !a.contains('-') && b.split('-').any(|t| t == a);
    if want == got || alias(&want, &got) || alias(&got, &want) {
        return Served::Same;
    }
    match (vendor(requested), vendor(served)) {
        (Some(a), Some(b)) if a != b => Served::OtherVendor,
        (Some(_), Some(_)) => Served::Instead,
        // Where no vendor shows, a difference proves nothing.
        _ => Served::Same,
    }
}

pub fn note(requested: &str, served: &str, verdict: Served) -> String {
    match verdict {
        Served::Same => String::new(),
        Served::Instead => format!("served {served} instead of {requested}"),
        Served::OtherVendor => format!(
            "asked for {requested} but the provider served {served}, a model of another vendor; \
             this is not a result of {requested}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_suffix_prefix_and_date_do_not_make_another_model() {
        for (asked, got) in [
            ("claude-sonnet-5-5", "claude-sonnet-5-5-low"),
            ("claude-sonnet-5.5", "claude-sonnet-5-5-medium"),
            (
                "anthropic/claude-sonnet-5.5-20261101",
                "claude-sonnet-5-5-high",
            ),
            ("gemini-4-neon", "gemini-4-neon-xhigh"),
            ("opus", "claude-opus-5-5-20261101"),
            ("gpt-9-sol", "openai/gpt-9-sol"),
            ("claude-opus-5-5", "claude-opus-5-5[1m]"),
        ] {
            assert_eq!(check(asked, got), Served::Same, "{asked} {got}");
        }
    }

    #[test]
    fn another_model_is_told_apart_by_vendor() {
        assert_eq!(
            check("gemini-4-neon", "gemini-4-carbon-high"),
            Served::Instead
        );
        assert_eq!(
            check("gemini-4-neon", "claude-sonnet-5-5-low"),
            Served::OtherVendor
        );
        assert_eq!(check("gpt-9-sol", "openai/gpt-9-luna"), Served::Instead);
        assert_eq!(
            check("claude-sonnet-5", "claude-sonnet-5.5"),
            Served::Instead
        );
        assert_eq!(
            check("claude-sonnet-5.5", "claude-sonnet-5.4"),
            Served::Instead
        );
        assert_ne!(normalize("custom-1.2"), normalize("custom-1-2"));
        assert_eq!(outcome_key("gemini-9-neon-medium"), "gemini-9-neon");
        for id in [
            "custom-high",
            "vllm/claude-sonnet-5.5",
            "claude-sonnet-5.5-custom",
            "claude-sonnet-5.5[1m]",
        ] {
            assert_eq!(outcome_key(id), id);
        }
        assert_ne!(
            normalize("claude-sonnet-1.2-test"),
            normalize("claude-sonnet-1-2-test")
        );
        assert_eq!(check("grok-4", "xai/grok-4-fast"), Served::Same);
        assert!(note("a", "b", Served::OtherVendor).contains("not a result of a"));
    }
}
