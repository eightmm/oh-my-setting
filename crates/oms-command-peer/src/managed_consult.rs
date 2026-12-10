//! A managed Plan writer's one optional consultation request. Only the
//! provider's own terminal answer field can carry one, and only as a JSON object
//! whose top-level `kind` is exactly the request kind; narration, transcripts,
//! tool output and other JSON are ordinary answers. The worker supplies only the
//! question: the owner selects any route, grant and continuation.
use crate::{Error, Result, safety};

pub const KIND: &str = "managed-write-consult";
pub const MAX_QUESTION: usize = 2048;
/// The whole answer bound; larger answers are ordinary prose or patches.
pub const MAX_ANSWER: usize = 4096;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema: u8,
    kind: String,
    question: String,
}

/// `Ok(None)` for an ordinary answer, the canonical request bytes for a valid
/// request, and an error for an attempted request that fails the strict form
/// (derived fields also reject duplicate keys). Both the decoded question and
/// its escaped canonical form pass the outbound scan before anything keeps them.
pub fn request(answer: &[u8]) -> Result<Option<Vec<u8>>> {
    let text = answer.trim_ascii();
    if text.len() > MAX_ANSWER
        || !serde_json::from_slice::<serde_json::Value>(text)
            .is_ok_and(|v| v.get("kind").and_then(|k| k.as_str()) == Some(KIND))
    {
        return Ok(None);
    }
    let invalid = || Error::new(2, "invalid managed write consultation request");
    let parsed: Request = serde_json::from_slice(text).map_err(|_| invalid())?;
    if parsed.schema != 1
        || parsed.question.trim().is_empty()
        || parsed.question.len() > MAX_QUESTION
        || parsed
            .question
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(invalid());
    }
    safety::outbound_prompt(parsed.question.as_bytes())?;
    let canonical = serde_json::to_vec(&parsed).map_err(|_| invalid())?;
    safety::outbound_prompt(&canonical)?;
    Ok(Some(canonical))
}

/// The rendered output keeps only the digest of an attempted request: its
/// escaped form could otherwise slip past redaction of the decoded value.
pub fn withhold(rendered: &[u8], answer: &str) -> Vec<u8> {
    let marker = format!(
        "[managed-write-consult request withheld; sha256 {}]",
        crate::storage::hash(answer.as_bytes())
    );
    String::from_utf8_lossy(rendered)
        .replace(answer, &marker)
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_whole_answer_is_a_request() {
        let ok = br#" {"schema":1,"kind":"managed-write-consult","question":"Which lock?"}
"#;
        assert_eq!(
            request(ok).unwrap().unwrap(),
            br#"{"schema":1,"kind":"managed-write-consult","question":"Which lock?"}"#
        );
        // Reordered keys still canonicalize to the same bytes.
        assert_eq!(
            request(br#"{"question":"Which lock?","kind":"managed-write-consult","schema":1}"#)
                .unwrap(),
            request(ok).unwrap()
        );
        for ordinary in [
            &b"wrote the task result"[..],
            br#"Done. {"schema":1,"kind":"managed-write-consult","question":"q"}"#,
            br#"{"schema":1,"kind":"managed-write-consult","question":"q"} trailing"#,
            br#"{"schema":1,"kind":"other","question":"q"}"#,
            br#"{"kind":"status","message":"managed-write-consult is disabled"}"#,
            br#"{"kind":"managed-write-consult-status","question":"q"}"#,
            br#"{"status":{"kind":"managed-write-consult"},"question":"q"}"#,
            br#"[{"schema":1,"kind":"managed-write-consult","question":"q"}]"#,
            br#"{"schema":1,"kind":"managed-write-consult","question":"q"}{"x":1}"#,
        ] {
            assert!(request(ordinary).unwrap().is_none());
        }
        let long = format!(
            r#"{{"schema":1,"kind":"managed-write-consult","question":"{}"}}"#,
            "q".repeat(MAX_QUESTION + 1)
        );
        for invalid in [
            br#"{"schema":1,"kind":"managed-write-consult","question":"q","to":"codex"}"#.to_vec(),
            br#"{"schema":1,"kind":"managed-write-consult","question":"a","question":"b"}"#
                .to_vec(),
            br#"{"schema":2,"kind":"managed-write-consult","question":"q"}"#.to_vec(),
            br#"{"schema":1,"kind":"managed-write-consult","question":" "}"#.to_vec(),
            br#"{"schema":1,"kind":"managed-write-consult","question":"a\u0007b"}"#.to_vec(),
            br#"{"schema":1,"kind":"managed-write-consult"}"#.to_vec(),
            long.into_bytes(),
        ] {
            assert!(
                request(&invalid).is_err(),
                "{}",
                String::from_utf8_lossy(&invalid)
            );
        }
    }
}
