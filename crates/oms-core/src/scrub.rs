//! Secret redaction for everything that is persisted, shown or sent to a worker.
use regex::{Captures, Regex};
use std::{borrow::Cow, sync::LazyLock};

const MARK: &str = "[redacted]";

static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|\z)",
        r"|\b(?:sk|rk|pk)[-_](?:live_|test_|ant-|proj-)?[A-Za-z0-9_-]{16,}",
        r"|\bgh[pousr]_[A-Za-z0-9_]{20,}|\bgithub_pat_[A-Za-z0-9_]{20,}",
        r"|\bglpat-[A-Za-z0-9_-]{20,}|\bnpm_[A-Za-z0-9]{36,}|\bhf_[A-Za-z0-9]{30,}",
        r"|\bxox[abprs]-[A-Za-z0-9-]{10,}|\bA[KS]IA[0-9A-Z]{16}\b|\bAIza[0-9A-Za-z_-]{35}",
        r"|\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{16,}\.[A-Za-z0-9_-]{16,}",
        r"|\bya29\.[A-Za-z0-9_-]{20,}",
    ))
    .expect("static pattern")
});

// Keeps the name so a reader still sees which setting was present. The value
// must look like a literal, so code such as `token = next()` stays intact.
static ASSIGNED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?i)((?:api[-_]?key|secret(?:[-_]?key)?|access[-_]?token|auth[-_]?token"#,
        r#"|password|passwd)["']?\s*[:=]\s*["']?)([A-Za-z0-9+/_.~-]{16,}=*)"#,
        r#"|(authorization:\s*(?:bearer|basic)\s+)(\S+)|(://[^\s/:@]+:)([^\s/@]+)(?:@)"#,
    ))
    .expect("static pattern")
});

pub fn redact(text: &str) -> Cow<'_, str> {
    let first = TOKENS.replace_all(text, MARK);
    let second = ASSIGNED.replace_all(&first, |c: &Captures<'_>| {
        if let Some(name) = c.get(1) {
            // A value needs a digit; plain identifiers are not credentials.
            let value = &c[2];
            if !value.bytes().any(|b| b.is_ascii_digit()) {
                return c[0].to_string();
            }
            format!("{}{MARK}", name.as_str())
        } else if let Some(head) = c.get(3) {
            format!("{}{MARK}", head.as_str())
        } else {
            format!("{}{MARK}@", &c[5])
        }
    });
    match second {
        Cow::Borrowed(_) => first,
        Cow::Owned(s) => Cow::Owned(s),
    }
}

/// Cuts on a character boundary.
pub fn head(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credentials_and_keeps_ordinary_code() {
        let key = format!("sk-{}", "a1".repeat(12));
        assert_eq!(redact(&format!("use {key} now")), format!("use {MARK} now"));
        let gh = format!("ghp_{}", "Z9".repeat(14));
        assert!(!redact(&gh).contains("Z9Z9"));
        let out = redact("API_KEY=\"abcd1234abcd1234abcd\" next").into_owned();
        assert_eq!(out, format!("API_KEY=\"{MARK}\" next"));
        let url = format!("postgres://me:{}@db/x", "hunter2");
        assert_eq!(redact(&url), format!("postgres://me:{MARK}@db/x"));
        for code in [
            "let token = parser.next_significant_token();",
            "password: PasswordFieldDefinition,",
            "https://example.com:8080/path",
        ] {
            assert_eq!(redact(code), code);
        }
    }

    #[test]
    fn an_unterminated_private_key_is_removed_to_the_end() {
        let text = format!("a\n-----BEGIN RSA {} KEY-----\nMIIabc\nrest", "PRIVATE");
        assert_eq!(redact(&text), format!("a\n{MARK}"));
    }

    #[test]
    fn cuts_never_split_a_character() {
        assert_eq!(head("가나다", 4), "가");
        assert_eq!(tail("가나다", 4), "다");
    }
}
