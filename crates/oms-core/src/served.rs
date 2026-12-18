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
    parts.join("-")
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
        assert_eq!(check("grok-4", "xai/grok-4-fast"), Served::Same);
        assert!(note("a", "b", Served::OtherVendor).contains("not a result of a"));
    }
}
