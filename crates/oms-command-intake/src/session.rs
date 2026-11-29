//! `oms intake session`: replace an external session's progress plan, set its summary and add
//! links, after the outbound scan, recording a content-free Room `status` receipt.
//!
//! A plan update replaces the whole plan, so retrying identical inputs is safe and there is no
//! query-before-create step. Which plan entries belong to a session is the caller's choice; this
//! module derives nothing from OMS Plan state.

use crate::crypto::{SecretStore, hex_lower};
use crate::model::{DeliveryState, safe_message_id, validate_external_id, validate_source_name};
use crate::reply::{check_outbound_reply, open_target_room, read_text_file_bounded, scan_refusal};
use crate::source::{Source, TransportError};
use oms_command_room::{Send as RoomSend, Services as RoomServices};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

pub const MAX_UPDATE_FILE_BYTES: usize = 256 * 1024;
pub const MAX_PLAN_ENTRIES: usize = 100;
pub const MAX_PLAN_CONTENT_CHARS: usize = 10_000;
pub const MAX_SUMMARY_CHARS: usize = 255;
pub const MAX_LINKS: usize = 20;
pub const MAX_LINK_URL_BYTES: usize = 2048;
pub const MAX_LINK_LABEL_CHARS: usize = 255;
pub const PLAN_STATUSES: &[&str] = &["pending", "inProgress", "completed", "canceled"];
const SESSION_HTTP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanEntry {
    pub content: String,
    pub status: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionLink {
    pub label: String,
    pub url: String,
}

/// A validated session update: `plan` replaces the whole plan when present, `links` are added
/// (never replacing links set elsewhere).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionUpdate {
    pub plan: Option<Vec<PlanEntry>>,
    pub summary: Option<String>,
    pub links: Vec<SessionLink>,
}

fn text_ok(raw: &str, max_chars: usize, allow_newlines: bool) -> bool {
    let count = raw.chars().count();
    count >= 1
        && count <= max_chars
        && raw.chars().any(|c| !c.is_whitespace())
        && raw
            .chars()
            .all(|c| !c.is_control() || (allow_newlines && matches!(c, '\n' | '\t')))
}

// The unknown key is withheld: it is unscanned caller text and could be anything.
fn exact_keys(obj: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    if obj.keys().all(|k| allowed.contains(&k.as_str())) {
        Ok(())
    } else {
        Err(format!(
            "{what} has an unknown field (expected only {})",
            allowed.join(", ")
        ))
    }
}

fn string_field<'a>(obj: &'a Map<String, Value>, key: &str, what: &str) -> Result<&'a str, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{what} needs a string '{key}'"))
}

fn valid_link_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    url.len() <= MAX_LINK_URL_BYTES
        && !authority.is_empty()
        && !authority.contains('@')
        && url.chars().all(|c| c.is_ascii_graphic())
}

impl SessionUpdate {
    /// Parses and validates an update file: a JSON object with any of `plan`, `summary`, `links`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(raw)
            .map_err(|_| "update file must be a JSON object".to_owned())?;
        let obj = value
            .as_object()
            .ok_or_else(|| "update file must be a JSON object".to_owned())?;
        exact_keys(obj, &["plan", "summary", "links"], "update file")?;
        let mut update = Self::default();
        if let Some(plan) = obj.get("plan") {
            let entries = plan
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= MAX_PLAN_ENTRIES)
                .ok_or_else(|| {
                    format!("plan must be an array of 1 to {MAX_PLAN_ENTRIES} entries")
                })?;
            let mut out = Vec::with_capacity(entries.len());
            for (i, entry) in entries.iter().enumerate() {
                let what = format!("plan entry {}", i + 1);
                let e = entry
                    .as_object()
                    .ok_or_else(|| format!("{what} must be an object"))?;
                exact_keys(e, &["content", "status"], &what)?;
                let content = string_field(e, "content", &what)?;
                if !text_ok(content, MAX_PLAN_CONTENT_CHARS, true) {
                    return Err(format!(
                        "{what} content must be 1 to {MAX_PLAN_CONTENT_CHARS} characters with visible text and no control characters other than newline or tab"
                    ));
                }
                let status = string_field(e, "status", &what)?;
                if !PLAN_STATUSES.contains(&status) {
                    return Err(format!(
                        "{what} status must be one of {}",
                        PLAN_STATUSES.join(", ")
                    ));
                }
                out.push(PlanEntry {
                    content: content.to_owned(),
                    status: status.to_owned(),
                });
            }
            update.plan = Some(out);
        }
        if let Some(summary) = obj.get("summary") {
            let s = summary
                .as_str()
                .filter(|s| text_ok(s, MAX_SUMMARY_CHARS, false))
                .ok_or_else(|| {
                    format!(
                        "summary must be 1 to {MAX_SUMMARY_CHARS} characters with visible text on one line"
                    )
                })?;
            update.summary = Some(s.to_owned());
        }
        if let Some(links) = obj.get("links") {
            let items = links
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= MAX_LINKS)
                .ok_or_else(|| format!("links must be an array of 1 to {MAX_LINKS} entries"))?;
            for (i, item) in items.iter().enumerate() {
                let what = format!("link {}", i + 1);
                let l = item
                    .as_object()
                    .ok_or_else(|| format!("{what} must be an object"))?;
                exact_keys(l, &["label", "url"], &what)?;
                let label = string_field(l, "label", &what)?;
                if !text_ok(label, MAX_LINK_LABEL_CHARS, false) {
                    return Err(format!(
                        "{what} label must be 1 to {MAX_LINK_LABEL_CHARS} characters with visible text on one line"
                    ));
                }
                let url = string_field(l, "url", &what)?;
                if !valid_link_url(url) {
                    return Err(format!(
                        "{what} url must be an https URL of at most {MAX_LINK_URL_BYTES} bytes with a host, no user part and no spaces"
                    ));
                }
                if update.links.iter().any(|seen| seen.url == url) {
                    return Err(format!("{what} url repeats an earlier link"));
                }
                update.links.push(SessionLink {
                    label: label.to_owned(),
                    url: url.to_owned(),
                });
            }
        }
        if update.plan.is_none() && update.summary.is_none() && update.links.is_empty() {
            return Err("update file must set at least one of plan, summary, links".into());
        }
        Ok(update)
    }

    /// Every outbound string, decoded, one per line, so JSON escapes cannot hide text from the scan.
    fn outbound_text(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        for e in self.plan.iter().flatten() {
            parts.push(&e.content);
        }
        if let Some(s) = &self.summary {
            parts.push(s);
        }
        for l in &self.links {
            parts.push(&l.label);
            parts.push(&l.url);
        }
        parts.join("\n")
    }

    /// Field counts for receipts and output, never content: `plan:3,summary,links:1`.
    pub fn fields(&self) -> String {
        let mut out = Vec::new();
        if let Some(plan) = &self.plan {
            out.push(format!("plan:{}", plan.len()));
        }
        if self.summary.is_some() {
            out.push("summary".to_owned());
        }
        if !self.links.is_empty() {
            out.push(format!("links:{}", self.links.len()));
        }
        out.join(",")
    }

    fn canonical(&self) -> Value {
        json!({
            "plan": self.plan.as_ref().map(|p| p.iter().map(|e| json!([e.content, e.status])).collect::<Vec<_>>()),
            "summary": self.summary,
            "links": self.links.iter().map(|l| json!([l.label, l.url])).collect::<Vec<_>>(),
        })
    }
}

/// Stable id of one update to one session through one Room: 32 hex characters.
pub fn session_update_id(
    source: &str,
    session_ref: &str,
    room_id: &str,
    update: &SessionUpdate,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"oms-intake-session-update-v1\0");
    let canonical = update.canonical().to_string();
    for part in [source, session_ref, room_id, canonical.as_str()] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    hex_lower(&hasher.finalize())[..32].to_owned()
}

#[derive(Clone)]
pub struct SessionConfig {
    pub source: Arc<dyn Source>,
    pub repo: PathBuf,
    pub room: String,
    pub participant: String,
    pub session: String,
    pub update_file: PathBuf,
    pub json: bool,
    pub secrets: SecretStore,
}

fn error(code: i32, msg: &str) -> (i32, Vec<u8>, Vec<u8>) {
    (code, vec![], format!("error: intake: {msg}\n").into_bytes())
}

fn render(
    cfg: &SessionConfig,
    fields: &str,
    update_id: &str,
    receipt_id: &str,
    state: DeliveryState,
) -> Vec<u8> {
    let source = cfg.source.name();
    if cfg.json {
        let mut out = serde_json::to_vec(&json!({
            "source": source,
            "room": cfg.room,
            "participant": cfg.participant,
            "session": cfg.session,
            "fields": fields,
            "update_id": update_id,
            "receipt_message_id": receipt_id,
            "state": state.as_str(),
        }))
        .unwrap_or_default();
        out.push(b'\n');
        out
    } else {
        format!(
            "intake session: source={source} session={} fields={fields} update={update_id} receipt={receipt_id} state={}\n",
            cfg.session,
            state.as_str()
        )
        .into_bytes()
    }
}

pub fn execute_session(
    cfg: &SessionConfig,
    room_services: &dyn RoomServices,
    interrupted: &AtomicBool,
) -> (i32, Vec<u8>, Vec<u8>) {
    let source_name = cfg.source.name();
    if let Err(msg) = validate_source_name(source_name) {
        return error(2, &msg);
    }
    for (value, label) in [(&cfg.room, "room"), (&cfg.participant, "participant")] {
        if let Err(e) = oms_command_room::identifier(value, label) {
            return error(2, &e.message);
        }
    }
    if let Err(msg) = validate_external_id(&cfg.session, "session") {
        return error(2, &msg);
    }
    if !cfg.source.supports_session_update() {
        return error(
            2,
            &format!("source '{source_name}' does not support session updates"),
        );
    }
    for spec in cfg.source.reply_env() {
        if spec.sensitive && spec.required && cfg.secrets.get(spec.name).is_none() {
            return error(
                2,
                &format!("missing required environment variable {}", spec.name),
            );
        }
    }
    if let Err(msg) = cfg.source.validate_endpoint() {
        return error(2, &msg);
    }
    let raw = match read_text_file_bounded(
        &cfg.update_file,
        "session --update-file",
        MAX_UPDATE_FILE_BYTES,
    ) {
        Ok(t) => t,
        Err(msg) => return error(2, &msg),
    };
    let update = match SessionUpdate::parse(&raw) {
        Ok(u) => u,
        Err(msg) => return error(2, &msg),
    };
    if let Err(scan_err) = check_outbound_reply(update.outbound_text().as_bytes(), &cfg.secrets) {
        return (3, vec![], scan_refusal(scan_err, "session update"));
    }
    let room = match open_target_room(
        &cfg.repo,
        &cfg.room,
        &cfg.participant,
        room_services,
        interrupted,
    ) {
        Ok(r) => r,
        Err(msg) => return error(2, &msg),
    };

    let fields = update.fields();
    let update_id = session_update_id(source_name, &cfg.session, &cfg.room, &update);
    let sent = cfg.source.update_session(
        &cfg.secrets,
        &cfg.session,
        &update,
        SESSION_HTTP_TIMEOUT,
        interrupted,
    );
    let state = match &sent {
        Ok(()) => DeliveryState::Confirmed,
        Err(TransportError::OutcomeUnknown(_)) => DeliveryState::OutcomeUnknown,
        Err(TransportError::Rejected(reason)) => return error(1, reason),
    };
    let receipt_id = match state {
        DeliveryState::OutcomeUnknown => {
            safe_message_id(source_name, "session", &format!("{update_id}-unknown"))
        }
        _ => safe_message_id(source_name, "session", &update_id),
    };
    let text = format!(
        "intake session update receipt: source={source_name} session={} fields={fields} update={update_id} state={}",
        cfg.session,
        state.as_str()
    );
    let recorded = room.send(
        &cfg.room,
        RoomSend {
            sender: &cfg.participant,
            recipient: "all",
            text: &text,
            kind: "status",
            reply_to: None,
            message_id: Some(&receipt_id),
            linked: false,
            quiet: false,
        },
    );
    let out = render(cfg, &fields, &update_id, &receipt_id, state);
    match (sent, recorded) {
        (Ok(()), Ok(_)) => (0, out, vec![]),
        (Ok(()), Err(e)) => error(
            1,
            &format!(
                "session updated but recording the Room receipt failed: {}",
                e.message
            ),
        ),
        (Err(e), _) => (
            75,
            out,
            format!(
                "error: intake: session update outcome unknown ({}); safe to retry with identical inputs\n",
                e.message()
            )
            .into_bytes(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(v: Value) -> Result<SessionUpdate, String> {
        SessionUpdate::parse(&v.to_string())
    }

    #[test]
    fn parse_enforces_the_linear_plan_summary_and_link_bounds() {
        let entry = |content: &str, status: &str| json!({ "content": content, "status": status });
        let ok =
            parse(json!({ "plan": [entry("a", "pending"), entry("b\nc", "canceled")] })).unwrap();
        assert_eq!(ok.fields(), "plan:2");
        let full: Vec<Value> = (0..MAX_PLAN_ENTRIES)
            .map(|i| entry(&i.to_string(), "completed"))
            .collect();
        assert!(parse(json!({ "plan": full.clone() })).is_ok());
        let mut over = full;
        over.push(entry("x", "pending"));
        let long = "x".repeat(MAX_PLAN_CONTENT_CHARS + 1);
        let refused = [
            json!({}),
            json!([]),
            json!({ "plan": [] }),
            json!({ "plan": over }),
            json!({ "plan": [entry("a", "blocked")] }),
            json!({ "plan": [entry("  ", "pending")] }),
            json!({ "plan": [entry(&long, "pending")] }),
            json!({ "plan": [entry("a\u{0}", "pending")] }),
            json!({ "plan": [{ "content": "a", "status": "pending", "id": 1 }] }),
            json!({ "summary": "two\nlines" }),
            json!({ "summary": "x".repeat(MAX_SUMMARY_CHARS + 1) }),
            json!({ "links": [{ "label": "PR", "url": "http://example.com/pr" }] }),
            json!({ "links": [{ "label": "PR", "url": "https://user@example.com/" }] }),
            json!({ "links": [{ "label": "PR", "url": "https:///no-host" }] }),
            json!({ "links": [{ "label": "PR", "url": "https://example.com/a b" }] }),
            json!({ "links": [
                { "label": "A", "url": "https://example.com/" },
                { "label": "B", "url": "https://example.com/" }
            ] }),
            json!({ "panel": "https://example.com/" }),
        ];
        for value in refused {
            assert!(parse(value.clone()).is_err(), "accepted {value}");
        }
        let unknown = parse(json!({ "summary": "s", "unscanned-marker-key": 1 })).unwrap_err();
        assert!(!unknown.contains("unscanned-marker-key"), "{unknown}");
        let both = parse(json!({
            "summary": "Title",
            "links": [{ "label": "PR", "url": "https://example.com/pr/1?x=1#y" }],
        }))
        .unwrap();
        assert_eq!(both.fields(), "summary,links:1");
    }

    #[test]
    fn update_id_depends_on_session_room_and_content_only() {
        let a = parse(json!({ "summary": "One" })).unwrap();
        let b = parse(json!({ "summary": "Two" })).unwrap();
        let id = session_update_id("linear", "s1", "r1", &a);
        assert_eq!(id.len(), 32);
        assert_eq!(id, session_update_id("linear", "s1", "r1", &a.clone()));
        for other in [
            session_update_id("linear", "s1", "r1", &b),
            session_update_id("linear", "s2", "r1", &a),
            session_update_id("linear", "s1", "r2", &a),
        ] {
            assert_ne!(id, other);
        }
    }
}
