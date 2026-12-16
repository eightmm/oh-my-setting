//! One print turn, including a resumed conversation. Only the final response
//! contributes an answer or usage. Tool output and checkpoint totals are private.
//! https://antigravity.google/docs/cli/headless/#streaming-json
use super::{native_stopped_early, native_text};
use oms_json::Value;

pub(crate) const MAX_FRAME: usize = 1024 * 1024;
const INVALID: &str = "malformed AGY stream";
const MISMATCH: &str = "AGY stream conversation mismatch";

pub(crate) fn format() -> Option<&'static str> {
    match std::env::var_os("OMS_AGY_OUTPUT_FORMAT").as_deref() {
        None => Some("json"),
        Some(s) if s == "json" || s.is_empty() => Some("json"),
        Some(s) if s == "stream-json" => Some("stream-json"),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct Frames {
    id: Option<String>,
    done: bool,
}

pub(crate) enum Event {
    Tool,
    Other,
    Result(Vec<u8>),
}

impl Frames {
    pub(crate) fn read(&mut self, line: &[u8]) -> Result<Event, &'static str> {
        if self.done || line.len() > MAX_FRAME {
            return Err(INVALID);
        }
        let row = oms_json::parse_strict(line).map_err(|_| INVALID)?;
        let kind = native_text(&row, "event").ok_or(INVALID)?;
        if kind.is_empty() || native_stopped_early(&row) {
            return Err(INVALID);
        }
        if kind == "init" {
            let id = native_text(&row, "conversation_id").ok_or(INVALID)?;
            if self.id.is_some()
                || id.is_empty()
                || id.len() > 256
                || id.chars().any(|c| c.is_whitespace() || c.is_control())
                || !matches!(row.get("init"), Some(Value::Object(_)))
            {
                return Err(INVALID);
            }
            self.id = Some(id);
            return Ok(Event::Other);
        }
        let id = self.id.as_deref().ok_or(INVALID)?;
        match kind.as_str() {
            "error" => return Err("AGY stream error"),
            "result" | "step_update" => {}
            _ => return Ok(Event::Other),
        }
        let payload = row.get(&kind).ok_or(INVALID)?;
        if native_text(payload, "conversation_id").as_deref() != Some(id)
            || row.get("conversation_id").is_some()
                && native_text(&row, "conversation_id").as_deref() != Some(id)
        {
            return Err(MISMATCH);
        }
        if kind == "step_update" {
            return Ok(
                if native_text(payload, "step_type").as_deref() == Some("tool")
                    && native_text(payload, "state").as_deref() == Some("DONE")
                {
                    Event::Tool
                } else {
                    Event::Other
                },
            );
        }
        self.done = true;
        match native_text(payload, "status").as_deref() {
            Some("SUCCESS") => {}
            Some("RUNNING" | "WAITING") => return Err("unfinished AGY stream"),
            Some("CANCELED" | "INTERRUPTED") => return Err("AGY stream cancelled"),
            Some("ERROR") => return Err("AGY stream failed"),
            _ => return Err(INVALID),
        }
        if native_stopped_early(payload)
            || payload
                .get("error")
                .is_some_and(|v| !matches!(v, Value::Null))
            || native_text(payload, "response").is_none()
        {
            return Err(INVALID);
        }
        Ok(Event::Result(
            oms_json::canonical_json(payload).map_err(|_| INVALID)?,
        ))
    }
}

// Recheck the complete capture independently of the optional display tap.
// Timeouts, output caps and cancellation can leave a valid-looking prefix.
pub(super) fn envelope(
    raw: &[u8],
    resume: Option<&std::ffi::OsStr>,
) -> Result<Vec<u8>, &'static str> {
    let mut frames = Frames::default();
    let mut result = None;
    for line in raw
        .strip_suffix(b"\n")
        .unwrap_or(raw)
        .split(|b| *b == b'\n')
    {
        if let Event::Result(bytes) = frames.read(line)? {
            result = Some(bytes);
        }
    }
    if resume
        .is_some_and(|expected| frames.id.as_deref().map(std::ffi::OsStr::new) != Some(expected))
    {
        return Err(MISMATCH);
    }
    result.ok_or("missing AGY terminal result")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_one_matching_success_ends_the_stream() {
        let start = r#"{"event":"init","conversation_id":"s","init":{"model":"configured"}}"#;
        let end = r#"{"event":"result","result":{"conversation_id":"s","response":"answer","status":"SUCCESS"}}"#;
        let raw = format!("{start}\n{end}");
        assert!(envelope(raw.as_bytes(), Some("s".as_ref())).is_ok());
        assert_eq!(
            envelope(raw.as_bytes(), Some("other".as_ref())),
            Err(MISMATCH)
        );
        assert_eq!(
            envelope(start.as_bytes(), None),
            Err("missing AGY terminal result")
        );
        for invalid in [
            end.to_owned(),
            format!("{start}\n{start}\n{end}"),
            format!("{start}\n{{\n{end}"),
            format!(
                "{start}\n{{\"event\":\"future\",\"text\":\"{}\"}}\n{end}",
                "x".repeat(MAX_FRAME)
            ),
            format!("{raw}\n{end}"),
            format!("{raw}\n{{"),
            raw.replace("SUCCESS", "CANCELED"),
            raw.replace("SUCCESS", "INTERRUPTED"),
            raw.replace("SUCCESS", "RUNNING"),
            raw.replace("SUCCESS", "WAITING"),
            raw.replace("SUCCESS", "ERROR"),
            raw.replace("\"response\"", "\"missing\""),
            raw.replace("\"response\"", "\"response\":null,\"response\""),
            raw.replacen("\"s\"", "\"other\"", 1),
        ] {
            assert!(envelope(invalid.as_bytes(), None).is_err());
        }
    }
}
