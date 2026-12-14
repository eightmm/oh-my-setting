//! W3C Trace Context (<https://www.w3.org/TR/trace-context/>) for OMS ledgers.
//! Rows persist only the derived [`PERSISTED_FIELDS`], never [`RAW_FIELDS`].

/// Raw propagation headers that must never be persisted.
pub const RAW_FIELDS: [&str; 3] = ["traceparent", "tracestate", "baggage"];
/// When any of these is present, the row must satisfy [`persisted_valid`].
pub const PERSISTED_FIELDS: [&str; 4] = ["trace_id", "span_id", "parent_span_id", "trace_flags"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceParent<'a> {
    pub trace_id: &'a str,
    pub parent_id: &'a str,
    pub trace_flags: &'a str,
}

fn lower_hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn trace_id(value: &str) -> bool {
    lower_hex(value, 32) && value.bytes().any(|b| b != b'0')
}

fn span_id(value: &str) -> bool {
    lower_hex(value, 16) && value.bytes().any(|b| b != b'0')
}

fn trace_flags(value: &str) -> bool {
    lower_hex(value, 2)
}

/// `None` means the header is ignored and callers persist no trace fields.
pub fn parse_traceparent(raw: &str) -> Option<TraceParent<'_>> {
    let mut fields = raw.split('-');
    let version = fields.next()?;
    let parsed = TraceParent {
        trace_id: fields.next()?,
        parent_id: fields.next()?,
        trace_flags: fields.next()?,
    };
    // Trace Context section 3.2.4: versions 01-fe may append unparsed fields; 00 may not.
    let extended = fields.next().is_some();
    (lower_hex(version, 2)
        && version != "ff"
        && !(extended && version == "00")
        && trace_id(parsed.trace_id)
        && span_id(parsed.parent_id)
        && trace_flags(parsed.trace_flags))
    .then_some(parsed)
}

/// `parent: None` marks a root span. Each ledger maps absent, null and non-text
/// stored values onto these arguments according to its own read policy.
pub fn persisted_valid(
    trace: Option<&str>,
    span: Option<&str>,
    parent: Option<&str>,
    flags: Option<&str>,
) -> bool {
    trace.is_some_and(trace_id)
        && span.is_some_and(span_id)
        && parent.is_none_or(span_id)
        && flags.is_some_and(trace_flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    const PARENT: &str = "00f067aa0ba902b7";

    #[test]
    fn traceparent_spec_vectors() {
        // Section 3.2.3 examples.
        for flags in ["01", "00"] {
            let raw = format!("00-{TRACE}-{PARENT}-{flags}");
            let parsed = parse_traceparent(&raw).unwrap();
            assert_eq!(
                parsed,
                TraceParent {
                    trace_id: TRACE,
                    parent_id: PARENT,
                    trace_flags: flags,
                }
            );
            assert!(persisted_valid(
                Some(parsed.trace_id),
                Some("1".repeat(16).as_str()),
                Some(parsed.parent_id),
                Some(parsed.trace_flags),
            ));
        }
        let zero_trace = "0".repeat(32);
        let zero_parent = "0".repeat(16);
        let upper_trace = TRACE.to_ascii_uppercase();
        for raw in [
            String::new(),
            format!("ff-{TRACE}-{PARENT}-01"),
            format!("0A-{TRACE}-{PARENT}-01"),
            format!("0-{TRACE}-{PARENT}-01"),
            format!("00-{zero_trace}-{PARENT}-01"),
            format!("00-{TRACE}-{zero_parent}-01"),
            format!("00-{upper_trace}-{PARENT}-01"),
            format!("00-{TRACE}-{PARENT}-0F"),
            format!("00-{}-{PARENT}-01", &TRACE[1..]),
            format!("00-{TRACE}-{}-01", &PARENT[1..]),
            format!("00-{TRACE}-{PARENT}-1"),
            format!("00-{TRACE}-{PARENT}"),
            format!("00-{TRACE}-{PARENT}-01-"),
            format!("00-{TRACE}-{PARENT}-01-extra"),
            format!("cc-{TRACE}-{PARENT}-01extra"),
            format!("00-{}é-{PARENT}-01", &TRACE[2..]),
        ] {
            assert_eq!(parse_traceparent(&raw), None, "accepted {raw:?}");
        }
        // Section 3.2.4: a higher version keeps the version 00 prefix.
        for tail in ["", "-", "-what-the-future-will-be-like"] {
            let raw = format!("cc-{TRACE}-{PARENT}-01{tail}");
            assert_eq!(
                parse_traceparent(&raw).map(|p| (p.trace_id, p.parent_id, p.trace_flags)),
                Some((TRACE, PARENT, "01")),
                "rejected {raw:?}"
            );
        }
    }

    #[test]
    fn persisted_fields_follow_identifier_rules() {
        let span = Some(PARENT);
        assert!(persisted_valid(Some(TRACE), span, None, Some("00")));
        for (trace, span, parent, flags) in [
            (None, span, None, Some("00")),
            (Some(TRACE), None, None, Some("00")),
            (Some(TRACE), span, None, None),
            (Some(TRACE), span, Some(""), Some("00")),
            (Some("0".repeat(32).as_str()), span, None, Some("00")),
            (Some(TRACE), Some("0".repeat(16).as_str()), None, Some("00")),
            (Some(TRACE), span, Some("0".repeat(16).as_str()), Some("00")),
            (Some(TRACE), span, None, Some("0F")),
        ] {
            assert!(!persisted_valid(trace, span, parent, flags));
        }
    }
}
