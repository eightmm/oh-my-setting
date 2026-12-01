//! Presentation-only read markers. Opening never acknowledges a room message.
use crate::{Error, Result, rows, text};
use oms_panel_core::{Store, Value};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

pub const LIMIT: usize = 12;
pub const CLASSES: &[&str] = &[
    "needs",
    "failed",
    "guard_stop",
    "timed_out",
    "verify_failed",
    "verify_timed_out",
    "provider_error",
    "decide",
    "stale",
    "mail",
    "info",
];
const READ_PATH: &str = ".oms/artifacts/panel-attention-read.json";
#[derive(Clone, Debug, serde::Serialize)]
pub struct Item {
    pub row_id: (String, String),
    pub cls: String,
    pub stamp: String,
    pub who: String,
    pub what: String,
    pub task: Option<String>,
    pub unread: bool,
    #[serde(skip)]
    marker_scope: Option<String>,
}
/// Ordering follows the existing Attention severity order, not lifecycle state.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum AttentionClass {
    Needs,
    Failed,
    GuardStop,
    TimedOut,
    VerifyFailed,
    VerifyTimedOut,
    ProviderError,
    Decide,
    Stale,
    Mail,
    Info,
}

impl AttentionClass {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Needs => "needs",
            Self::Failed => "failed",
            Self::GuardStop => "guard_stop",
            Self::TimedOut => "timed_out",
            Self::VerifyFailed => "verify_failed",
            Self::VerifyTimedOut => "verify_timed_out",
            Self::ProviderError => "provider_error",
            Self::Decide => "decide",
            Self::Stale => "stale",
            Self::Mail => "mail",
            Self::Info => "info",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        Some(match value {
            "needs" => Self::Needs,
            "failed" => Self::Failed,
            "guard_stop" => Self::GuardStop,
            "timed_out" => Self::TimedOut,
            "verify_failed" => Self::VerifyFailed,
            "verify_timed_out" => Self::VerifyTimedOut,
            "provider_error" => Self::ProviderError,
            "decide" => Self::Decide,
            "stale" => Self::Stale,
            "mail" => Self::Mail,
            "info" => Self::Info,
            _ => return None,
        })
    }

    pub(crate) fn is_failure(self) -> bool {
        matches!(
            self,
            Self::Failed
                | Self::GuardStop
                | Self::TimedOut
                | Self::VerifyFailed
                | Self::VerifyTimedOut
                | Self::ProviderError
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Classification {
    Attention(AttentionClass),
    Suppressed,
}

/// Immutable classification of the same projected rows used by every Board view.
pub(crate) struct Snapshot {
    classifications: BTreeMap<(String, String), Classification>,
    items: Vec<Item>,
}

impl Snapshot {
    pub(crate) fn build(
        report: &Value,
        calls: &[Value],
        workers: &[Value],
        read: &BTreeMap<String, String>,
    ) -> Self {
        let admission = AdmissionIndex::build(report, workers);
        let mut classifications = BTreeMap::new();
        for call in calls {
            classifications
                .entry(call_row_id(call))
                .or_insert_with(|| classify_call(report, call, &admission));
        }
        let items = build_items(report, calls, workers, &classifications, &admission, read);
        for item in &items {
            if item.row_id.0 != "call"
                && let Some(class) = AttentionClass::from_str(&item.cls)
            {
                classifications.insert(item.row_id.clone(), Classification::Attention(class));
            }
        }
        Self {
            classifications,
            items,
        }
    }

    pub(crate) fn class_for(&self, call: &Value) -> Option<AttentionClass> {
        let id = match text(call, "attention_kind") {
            "message" | "task" if !call["board_attention_id"].is_string() => (
                text(call, "attention_kind").to_owned(),
                text(call, "attention_id").to_owned(),
            ),
            _ => call_row_id(call),
        };
        match self.classifications.get(&id) {
            Some(Classification::Attention(class)) => Some(*class),
            _ => None,
        }
    }

    pub(crate) fn contains(&self, call: &Value) -> bool {
        self.class_for(call).is_some()
    }

    pub(crate) fn items(&self) -> &[Item] {
        &self.items
    }

    pub(crate) fn into_items(self) -> Vec<Item> {
        self.items
    }
}

fn valid_identity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 512
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
}

/// Generated display identity never changes a row's actionable attempt/participant.
pub(crate) fn prepare_calls(report: &Value, calls: &mut Vec<Value>) {
    let mut seen = BTreeSet::new();
    let members = rows(&report["room"]["participants"]);
    let mut native_counts = BTreeMap::new();
    for call in calls.iter().filter(|call| call["native_child"] == true) {
        *native_counts
            .entry((
                text(call, "provider").to_owned(),
                text(call, "participant").to_owned(),
            ))
            .or_insert(0usize) += 1;
    }
    for (index, call) in calls.iter_mut().enumerate() {
        let attempt = text(call, "attempt");
        let source_attempt = text(call, "board_source_attempt");
        let participant = text(call, "participant");
        let activity = call["board_activity_only"] == true;
        let identity = if call["native_child"] == true {
            if valid_identity(participant)
                && native_counts.get(&(text(call, "provider").into(), participant.into()))
                    == Some(&1)
            {
                json!([
                    "native",
                    text(call, "provider"),
                    text(call, "parent"),
                    participant
                ])
            } else {
                json!(["local", index])
            }
        } else if valid_identity(attempt) {
            json!(["attempt", attempt])
        } else if activity && valid_identity(source_attempt) {
            json!(["attempt", source_attempt])
        } else if activity && valid_identity(text(call, "board_source_id")) {
            json!([
                "activity",
                text(call, "board_source"),
                text(call, "board_source_id")
            ])
        } else {
            let mut matching = members.iter().filter(|member| {
                valid_identity(participant)
                    && member["participant"] == participant
                    && text(member, "attempt").is_empty()
            });
            let generation = matching.next().and_then(|member| {
                if matching.next().is_some() {
                    return None;
                }
                match (member["initial_seq"].as_u64(), member["seq"].as_u64()) {
                    (Some(initial), Some(seq)) if initial <= seq => Some(json!(["seq", seq])),
                    _ => oms_panel_core::metrics::stamp(&member["joined_at"])
                        .filter(|stamp| stamp.is_finite() && *stamp > 0.0)
                        .map(|stamp| json!(["joined", stamp])),
                }
            });
            generation
                .map(|generation| json!(["member", participant, generation]))
                .unwrap_or_else(|| json!(["local", index]))
        };
        call["board_attention_persistent"] = (identity[0] != "local").into();
        call["board_attention_id"] = identity.to_string().into();
    }
    // Events, Room and activity may expose the same attempt. Folding must not
    // count those copies as distinct attempts before Attention is even applied.
    calls.retain(|call| seen.insert(call_row_id(call)));
}

pub(crate) fn call_row_id(call: &Value) -> (String, String) {
    let key = call["board_attention_id"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let attempt = text(call, "attempt");
            if valid_identity(attempt) {
                json!(["attempt", attempt]).to_string()
            } else {
                json!(["unprojected", text(call, "participant")]).to_string()
            }
        });
    ("call".into(), key)
}

/// The compatibility task matcher is deliberately broader than decision binding.
/// Missing or contradictory Plan/Room evidence cannot settle an Attention row,
/// except that a planless board settles planless attempts: their decisions are
/// kept unbound by `outcomes_cached`, and nothing else could ever clear them.
pub(crate) fn finalized_for<'a>(report: &'a Value, call: &Value) -> Option<&'a str> {
    let plan = text(&report["plan"], "plan_id");
    let task = text(call, "task_id");
    let refs = &call["refs"];
    let unset = |value: &Value| value.is_null() || value == "";
    let planless = plan.is_empty()
        && unset(&refs["plan_id"])
        && unset(&call["plan_id"])
        && unset(&report["room"]["plan_id"]);
    if !(planless || valid_identity(plan) && refs["plan_id"] == plan)
        || !valid_identity(task)
        || call["attention_kind"].is_string()
        || call["board_activity_only"] == true
        || call["native_child"] == true
    {
        return None;
    }
    for value in [&call["plan_id"], &report["room"]["plan_id"]] {
        if !value.is_null() && value != "" && value != plan {
            return None;
        }
    }
    let room = text(&report["room"], "id");
    match crate::render::attempt_room(call) {
        oms_command_room::AttemptRoom::Invalid => return None,
        oms_command_room::AttemptRoom::Named(name) if !room.is_empty() && name != room => {
            return None;
        }
        _ => {}
    }
    report["finalized"][task].as_str()
}

struct AdmissionIndex(BTreeSet<(String, String)>);

impl AdmissionIndex {
    fn build(report: &Value, calls: &[Value]) -> Self {
        let mut admitted = BTreeSet::new();
        for value in rows(&report["awaiting_admission"]) {
            let Some(participant) = value.as_str().filter(|value| !value.is_empty()) else {
                continue;
            };
            let candidates: BTreeSet<_> = calls
                .iter()
                .filter(|call| call["participant"] == participant && call["native_child"] != true)
                .map(|call| text(call, "attempt"))
                .collect();
            let mut members = rows(&report["room"]["participants"])
                .iter()
                .filter(|member| member["participant"] == participant);
            let member = members.next();
            if members.next().is_some() {
                continue;
            }
            let current = member.map(|member| text(member, "attempt")).unwrap_or("");
            let result = text(&report["room"]["call_results"][participant], "attempt_id");
            if !current.is_empty() && !result.is_empty() && current != result {
                continue;
            }
            let selected = if !current.is_empty() { current } else { result };
            let attempt = if !selected.is_empty() && candidates.contains(selected) {
                Some(selected)
            } else if selected.is_empty()
                && candidates.len() == 1
                && (!candidates.contains("")
                    || calls
                        .iter()
                        .filter(|call| {
                            call["participant"] == participant && call["native_child"] != true
                        })
                        .count()
                        == 1)
            {
                candidates.first().copied()
            } else {
                None
            };
            if let Some(attempt) = attempt {
                admitted.insert((participant.to_owned(), attempt.to_owned()));
            }
        }
        Self(admitted)
    }

    fn contains(&self, call: &Value) -> bool {
        call["board_activity_only"] != true
            && call["native_child"] != true
            && self.0.contains(&(
                text(call, "participant").into(),
                text(call, "attempt").into(),
            ))
    }
}

fn classify_call(report: &Value, call: &Value, admission: &AdmissionIndex) -> Classification {
    use AttentionClass::*;
    let state = text(call, "state");
    if state == "cancelled"
        || call["returned_at"].is_string()
        || call["room_only_history"] == true
        || call["room_only_stale"] == true
    {
        return Classification::Suppressed;
    }
    let class = match text(call, "ending") {
        "guard_stop" => Some(GuardStop),
        "timed_out" => Some(TimedOut),
        "verify_failed" => Some(VerifyFailed),
        "verify_timed_out" => Some(VerifyTimedOut),
        "provider_error" => Some(ProviderError),
        _ => match state {
            "failed" | "timed_out" | "abandoned" | "orphaned" => Some(Failed),
            "guard_stop" => Some(GuardStop),
            "waiting_input" | "waiting_approval" | "blocked" => Some(Needs),
            "review" => Some(Decide),
            "done" if admission.contains(call) => Some(Decide),
            _ if call["lifecycle_stale"] == true => Some(Stale),
            _ => None,
        },
    };
    let Some(class) = class else {
        return Classification::Suppressed;
    };
    match finalized_for(report, call) {
        Some("accepted" | "completed") => Classification::Suppressed,
        Some("failed" | "rejected") if class.is_failure() => Classification::Suppressed,
        _ => Classification::Attention(class),
    }
}

/// Versioned and scoped independently of display IDs. Legacy participant markers
/// cannot acknowledge a new attempt, and a Plan switch cannot inherit task reads.
pub fn read_key(report: &Value, item: &Item) -> Option<String> {
    let scope = item.marker_scope.as_ref()?;
    Some(row_key(&(
        "attention-v2".into(),
        json!([text(&report["room"], "id"), scope, item.row_id]).to_string(),
    )))
}

pub fn row_key(row: &(String, String)) -> String {
    fn quoted(value: &str) -> String {
        let quote = if value.contains('\'') && !value.contains('"') {
            '"'
        } else {
            '\''
        };
        let mut out = String::from(quote);
        for c in value.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if c == quote => {
                    out.push('\\');
                    out.push(c);
                }
                _ => out.push(c),
            }
        }
        out.push(quote);
        out
    }
    oms_panel_core::digest(format!("({}, {})", quoted(&row.0), quoted(&row.1)).as_bytes())[..16]
        .into()
}
fn room_key(room: &str) -> &str {
    if !room.is_empty()
        && room.len() <= 64
        && (room.as_bytes()[0].is_ascii_lowercase() || room.as_bytes()[0].is_ascii_digit())
        && room
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
    {
        room
    } else {
        "default"
    }
}
fn parse(value: &Value) -> BTreeMap<String, BTreeMap<String, (String, i64)>> {
    let mut rooms = BTreeMap::new();
    if let Some(raw) = value["rooms"].as_object() {
        for (name, rows) in raw {
            let mut saved = BTreeMap::new();
            if let Some(rows) = rows.as_object() {
                for (key, entry) in rows {
                    if key.len() == 16
                        && key
                            .bytes()
                            .all(|v| v.is_ascii_digit() || (b'a'..=b'f').contains(&v))
                        && entry.as_array().is_some_and(|v| v.len() == 2)
                        && let (Some(class), Some(at)) = (entry[0].as_str(), entry[1].as_i64())
                        && !class.is_empty()
                        && class.len() <= 24
                        && class.bytes().all(|v| v.is_ascii_lowercase() || v == b'_')
                    {
                        saved.insert(key.clone(), (class.into(), at));
                    }
                }
            }
            rooms.insert(name.clone(), saved);
        }
    }
    rooms
}
pub fn load(repo: &Path, room: &str) -> BTreeMap<String, String> {
    let value = Store::open(repo)
        .and_then(|s| s.json(Path::new(READ_PATH), 65536, true))
        .ok()
        .flatten()
        .unwrap_or(Value::Null);
    parse(&value)
        .remove(room_key(room))
        .unwrap_or_default()
        .into_iter()
        .map(|(k, (v, _))| (k, v))
        .collect()
}
pub(crate) fn plan_task_id<'a>(key: &'a str, task: &'a Value) -> &'a str {
    [text(task, "id"), text(task, "task_id"), key]
        .into_iter()
        .find(|v| !v.is_empty())
        .unwrap_or("")
}

pub(crate) fn claim_expired(report: &Value, id: &str, task: &Value) -> Option<bool> {
    if report["plan_attention"].is_object() {
        report["plan_attention"][id]["claim_expired"].as_bool()
    } else {
        task["claim_expired"].as_bool()
    }
}

pub fn items(report: &Value, read: &BTreeMap<String, String>) -> Vec<Item> {
    crate::board_snapshot::BoardSnapshot::build(report, read)
        .attention
        .into_items()
}

fn build_items(
    report: &Value,
    calls: &[Value],
    workers: &[Value],
    classifications: &BTreeMap<(String, String), Classification>,
    admission: &AdmissionIndex,
    read: &BTreeMap<String, String>,
) -> Vec<Item> {
    let mut items = Vec::new();
    let plan_id = text(&report["plan"], "plan_id");
    let mut failing = BTreeSet::new();
    for call in calls {
        let Some(Classification::Attention(class)) = classifications.get(&call_row_id(call)) else {
            continue;
        };
        let state = text(call, "state");
        let task = text(call, "task_id");
        if class.is_failure() && crate::render::call_matches_plan_task(call, task, plan_id) {
            failing.insert(task.to_owned());
        }
        let class = class.as_str();
        let what = match class {
            "needs" if state == "waiting_approval" => "waiting for approval",
            "needs" if state == "waiting_input" => "waiting for input",
            "decide" => "awaiting decision",
            "stale" => "no recent lifecycle events",
            "needs" => "blocked",
            other => other,
        };
        let model = text(call, "model");
        let role = text(call, "role");
        let alias = text(call, "alias");
        let who = match (model.is_empty(), role.is_empty()) {
            (false, false) => format!("{model} {role}"),
            (true, false) => {
                if alias.is_empty() {
                    role.into()
                } else {
                    format!("{alias} {role}")
                }
            }
            (false, true) => model.into(),
            (true, true) => [
                alias,
                text(call, "tool"),
                text(call, "provider"),
                text(call, "participant"),
                text(call, "attempt"),
            ]
            .into_iter()
            .find(|v| !v.is_empty())
            .unwrap_or("call")
            .into(),
        };
        let base_what = what.replace('_', " ");
        let detail = [
            text(call, "title"),
            text(call, "task_id"),
            text(call, "ending"),
        ]
        .into_iter()
        .find(|v| !v.is_empty())
        .unwrap_or("");
        let summary = if detail.is_empty() || detail == base_what {
            base_what
        } else {
            format!("{base_what}: {detail}")
        };
        items.push(Item {
            row_id: call_row_id(call),
            cls: class.into(),
            stamp: text(call, "updated_at").into(),
            who,
            what: summary,
            task: (!task.is_empty()).then(|| task.into()),
            unread: true,
            marker_scope: (call["board_attention_persistent"] == true).then(|| {
                json!([
                    text(&report["room"], "id"),
                    text(&call["refs"], "plan_id"),
                    task
                ])
                .to_string()
            }),
        });
    }
    for message in rows(&report["room"]["messages"]) {
        if message["answered"] == true || rows(&message["pending_for"]).is_empty() {
            continue;
        }
        let id = text(message, "id");
        if id.is_empty() {
            continue;
        }
        items.push(Item {
            row_id: ("message".into(), id.into()),
            cls: if message["message_kind"] == "question" {
                "needs"
            } else {
                "mail"
            }
            .into(),
            stamp: text(message, "ts").into(),
            who: text(message, "sender").into(),
            what: crate::desktop_board::redact_and_clean(text(message, "text"), 80)
                .unwrap_or_default(),
            task: None,
            unread: true,
            marker_scope: (!text(&report["room"], "id").is_empty())
                .then(|| json!([text(&report["room"], "id"), "message"]).to_string()),
        });
    }
    let tasks: Vec<(&str, &Value)> = if let Some(v) = report["plan"]["tasks"].as_object() {
        v.iter().map(|(k, v)| (k.as_str(), v)).collect()
    } else {
        rows(&report["plan"]["tasks"])
            .iter()
            .map(|v| ("", v))
            .collect()
    };
    for (key, task) in tasks {
        let id = plan_task_id(key, task);
        let state = [text(task, "state"), text(task, "status")]
            .into_iter()
            .find(|v| !v.is_empty())
            .unwrap_or("");
        if id.is_empty() {
            continue;
        }
        let projection = &report["plan_attention"];
        let candidate = &projection[id]["pr_review_candidate"];
        let expired = claim_expired(report, id, task);
        let claimed = matches!(state, "claimed" | "running");
        let lease_unavailable = claimed && projection.is_object() && expired.is_none();
        let (class, what) = if state == "review" && candidate.is_object() {
            (
                "decide",
                format!(
                    "PR {} {} ({}) · {} candidate",
                    text(candidate, "reference"),
                    text(candidate, "state"),
                    text(candidate, "freshness"),
                    text(candidate, "disposition")
                ),
            )
        } else if matches!(state, "claimed" | "running" | "stale") && expired == Some(true) {
            ("stale", "Plan lease expired".into())
        } else if claimed || state == "held" {
            let lease = text(task, "lease_id");
            let mut workers = workers
                .iter()
                .filter(|call| {
                    let call_lease = call["refs"]["panel_lease_id"]
                        .as_str()
                        .filter(|lease| !lease.is_empty())
                        .unwrap_or_else(|| text(&call["refs"], "lease_id"));
                    crate::render::call_matches_plan_task(call, id, plan_id)
                        && (call_lease.is_empty() || call_lease == lease)
                })
                .peekable();
            let workers_ended = !failing.contains(id)
                && workers.peek().is_some()
                && workers.all(|v| {
                    oms_panel_core::state::TERMINAL_STATES.contains(&text(v, "state"))
                        && !admission.contains(v)
                });
            match (workers_ended, lease_unavailable) {
                (true, true) => (
                    "stale",
                    "workers ended, still held · Plan lease status unavailable".into(),
                ),
                (true, false) => ("stale", "workers ended, still held".into()),
                (false, true) => ("info", "Plan lease status unavailable".into()),
                (false, false) => continue,
            }
        } else if state == "review"
            && (task["pr"].is_string() || task["issue"].is_string())
            && projection.is_object()
            && projection.get(id).is_none()
        {
            ("info", "Plan review status unavailable".into())
        } else {
            continue;
        };
        let stamp = [text(task, "claimed_at"), text(task, "updated")]
            .into_iter()
            .find(|v| !v.is_empty())
            .unwrap_or("");
        items.push(Item {
            row_id: ("task".into(), id.into()),
            cls: class.into(),
            stamp: stamp.into(),
            who: format!("Task {id}"),
            what,
            task: Some(id.into()),
            unread: true,
            marker_scope: valid_identity(plan_id)
                .then(|| json!([text(&report["room"], "id"), "plan", plan_id]).to_string()),
        });
    }
    items.sort_by(|a, b| {
        let rank = |s: &str| {
            CLASSES
                .iter()
                .position(|v| *v == s)
                .unwrap_or(CLASSES.len())
        };
        rank(&a.cls).cmp(&rank(&b.cls)).then_with(|| {
            if a.cls == "decide" {
                a.stamp.cmp(&b.stamp)
            } else {
                b.stamp.cmp(&a.stamp)
            }
        })
    });
    let mut seen = BTreeSet::new();
    items.retain(|v| seen.insert(v.row_id.clone()));
    for item in &mut items {
        item.unread = read_key(report, item).is_none_or(|key| read.get(&key) != Some(&item.cls));
    }
    items
}
pub fn mark(repo: &Path, room: &str, report: &Value, entries: &[Item]) -> Result<()> {
    if report["collection"]["ok"] != true
        || report["collection"]["pending"] == true
        || report["capacity_stale"] == true
        || room != text(&report["room"], "id")
        || report["room"].get("error").is_some_and(|v| !v.is_null())
    {
        return Ok(());
    }
    let current: BTreeMap<_, _> = items(report, &BTreeMap::new())
        .into_iter()
        .filter_map(|v| read_key(report, &v).map(|key| (key, v.cls)))
        .collect();
    let store = Store::open(repo)?;
    let tx = store.transaction("panel-attention-read", Duration::from_millis(100))?;
    let raw = tx
        .json(Path::new(READ_PATH), 65536, true)?
        .unwrap_or(Value::Null);
    let mut rooms = parse(&raw);
    let name = room_key(room).to_owned();
    let mut saved = rooms.remove(&name).unwrap_or_default();
    saved.retain(|key, (class, _)| current.get(key) == Some(class));
    let at = oms_panel_core::timestamp() as i64;
    for entry in entries {
        let Some(key) = read_key(report, entry) else {
            continue;
        };
        if current.get(&key) == Some(&entry.cls) {
            saved.insert(key, (entry.cls.clone(), at));
        }
    }
    let mut ordered: Vec<_> = saved.into_iter().collect();
    ordered.sort_by(|a, b| b.1.1.cmp(&a.1.1).then(a.0.cmp(&b.0)));
    let saved: BTreeMap<_, _> = ordered.into_iter().take(100).collect();
    if !saved.is_empty() {
        rooms.insert(name, saved);
    }
    let mut rooms: Vec<_> = rooms.into_iter().collect();
    rooms.sort_by_key(|(_, rows)| std::cmp::Reverse(rows.values().map(|v| v.1).max().unwrap_or(0)));
    let rooms: BTreeMap<_, _> = rooms.into_iter().take(8).collect();
    tx.write_json(
        Path::new(READ_PATH),
        &json!({"schema":1,"rooms":rooms}),
        false,
        65536,
    )
    .map_err(|e| Error {
        publication_uncertain: e.publication_uncertain,
        ..e
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn projected_snapshot(report: &Value, calls: &mut Vec<Value>) -> Snapshot {
        let workers = calls.clone();
        prepare_calls(report, calls);
        Snapshot::build(report, calls, &workers, &BTreeMap::new())
    }

    fn attempt(id: &str, state: &str) -> Value {
        json!({"participant":"shared", "attempt":id, "state":state,
            "task_id":"task-1", "refs":{"plan_id":"plan-1"}})
    }

    #[test]
    fn finalized_decisions_are_plan_scoped_and_keep_rework_attention() {
        let cases = [
            ("failed", "", AttentionClass::Failed),
            ("guard_stop", "guard_stop", AttentionClass::GuardStop),
            ("timed_out", "timed_out", AttentionClass::TimedOut),
            ("failed", "verify_failed", AttentionClass::VerifyFailed),
            ("failed", "verify_timed_out", AttentionClass::VerifyTimedOut),
            ("failed", "provider_error", AttentionClass::ProviderError),
            ("blocked", "", AttentionClass::Needs),
            ("review", "", AttentionClass::Decide),
            ("working", "", AttentionClass::Stale),
        ];
        for decision in ["accepted", "completed", "failed", "rejected", ""] {
            let report = json!({"room":{"id":"room-1"},
                "plan":{"plan_id":"plan-1"}, "finalized":{"task-1":decision}});
            for (state, ending, class) in cases {
                let mut call = attempt("att-1", state);
                call["ending"] = ending.into();
                call["lifecycle_stale"] = (class == AttentionClass::Stale).into();
                let mut calls = vec![call];
                let snapshot = projected_snapshot(&report, &mut calls);
                let suppressed = matches!(decision, "accepted" | "completed")
                    || (matches!(decision, "failed" | "rejected") && class.is_failure());
                assert_eq!(
                    snapshot.class_for(&calls[0]),
                    (!suppressed).then_some(class),
                    "{decision} {state} {ending}"
                );
                assert_eq!(snapshot.items().len(), usize::from(!suppressed));
            }
        }
        let report = json!({"room":{"id":"room-1"},
            "plan":{"plan_id":"plan-1"}, "finalized":{"task-1":"accepted"}});
        for refs in [
            json!({}),
            json!({"plan_id":"foreign"}),
            json!({"plan_id":null}),
            json!({"plan_id":"plan-1", "panel_room_id":"room-1", "panel_room":"foreign"}),
        ] {
            let mut call = attempt("att-1", "review");
            call["refs"] = refs;
            let mut calls = vec![call];
            let snapshot = projected_snapshot(&report, &mut calls);
            assert_eq!(snapshot.class_for(&calls[0]), Some(AttentionClass::Decide));
        }
        // A planless board settles planless attempts, never Plan-bound ones.
        let planless = json!({"room":{"id":"room-1"}, "finalized":{"task-1":"accepted"}});
        for (refs, settled) in [
            (json!({}), true),
            (json!({"plan_id":null}), true),
            (json!({"plan_id":"plan-1"}), false),
        ] {
            let mut call = attempt("att-1", "review");
            call["refs"] = refs;
            let mut calls = vec![call];
            let snapshot = projected_snapshot(&planless, &mut calls);
            let expected = (!settled).then_some(AttentionClass::Decide);
            assert_eq!(snapshot.class_for(&calls[0]), expected);
        }
        for conflict in ["call", "room"] {
            let mut report = report.clone();
            let mut call = attempt("att-1", "review");
            if conflict == "call" {
                call["plan_id"] = "foreign".into();
            } else {
                report["room"]["plan_id"] = "foreign".into();
            }
            let mut calls = vec![call];
            let snapshot = projected_snapshot(&report, &mut calls);
            assert_eq!(snapshot.class_for(&calls[0]), Some(AttentionClass::Decide));
        }
    }

    #[test]
    fn attempt_identity_deduplicates_copies_without_merging_participants_or_native_children() {
        let report = json!({"room":{"id":"room-1"}});
        let mut calls = vec![
            attempt("att-1", "failed"),
            attempt("att-2", "failed"),
            attempt("att-1", "failed"),
            json!({"participant":"native-1", "provider":"codex",
                "native_child":true, "attempt":"att-1", "state":"failed"}),
            json!({"participant":"native-duplicate", "provider":"codex", "native_child":true, "state":"failed"}),
            json!({"participant":"native-duplicate", "provider":"codex", "native_child":true, "state":"failed"}),
        ];
        let snapshot = projected_snapshot(&report, &mut calls);
        assert_eq!(calls.len(), 5);
        assert_eq!(snapshot.items().len(), 5);
        assert_eq!(
            snapshot
                .items()
                .iter()
                .map(|item| &item.row_id)
                .collect::<BTreeSet<_>>()
                .len(),
            5
        );
        assert_eq!(
            snapshot
                .items()
                .iter()
                .filter(|item| read_key(&report, item).is_some())
                .count(),
            3
        );
        assert!(calls.iter().all(|call| snapshot.contains(call)));

        // The reducer preserves initial_seq across rejoin; seq identifies the
        // current membership and stays unchanged by describe/bind events.
        let mut report = json!({"room":{"id":"room-1","participants":[{
            "participant":"legacy", "initial_seq":1, "seq":1}]}});
        let legacy = json!({"participant":"legacy", "state":"failed"});
        let mut calls = vec![legacy.clone()];
        let snapshot = projected_snapshot(&report, &mut calls);
        let item = &snapshot.items()[0];
        let read = BTreeMap::from([(read_key(&report, item).unwrap(), item.cls.clone())]);
        for (seq, unread) in [(1, false), (9, true)] {
            report["room"]["participants"][0]["seq"] = seq.into();
            report["room"]["participants"][0]["label_override"] = "new label".into();
            report["room"]["participants"][0]["consumer"] = "new-consumer".into();
            let workers = vec![legacy.clone()];
            let mut calls = workers.clone();
            prepare_calls(&report, &mut calls);
            let snapshot = Snapshot::build(&report, &calls, &workers, &read);
            assert_eq!(snapshot.items()[0].unread, unread, "membership seq {seq}");
        }
    }

    #[test]
    fn admission_is_bound_to_the_current_attempt_and_ambiguity_is_not_a_decision() {
        let mut report = json!({"awaiting_admission":["shared"],
            "room":{"id":"room-1","participants":[{"participant":"shared","attempt":"att-2"}]}});
        let original = vec![attempt("att-1", "done"), attempt("att-2", "done")];
        let mut calls = original.clone();
        let snapshot = projected_snapshot(&report, &mut calls);
        assert_eq!(snapshot.class_for(&calls[0]), None);
        assert_eq!(snapshot.class_for(&calls[1]), Some(AttentionClass::Decide));
        let mut alias = attempt("att-2", "done");
        alias["native_child"] = true.into();
        let mut with_native = original.clone();
        with_native.push(alias);
        let snapshot = projected_snapshot(&report, &mut with_native);
        assert_eq!(snapshot.items().len(), 1);
        assert_eq!(snapshot.class_for(&with_native[2]), None);
        report["room"]["participants"][0]["attempt"] = Value::Null;
        let mut calls = original;
        assert!(projected_snapshot(&report, &mut calls).items().is_empty());
        // A single legacy row remains readable without pretending its identity
        // is durable enough to inherit a participant-wide read receipt.
        let mut calls = vec![json!({"participant":"shared","state":"done"})];
        let snapshot = projected_snapshot(&report, &mut calls);
        assert_eq!(snapshot.class_for(&calls[0]), Some(AttentionClass::Decide));
        assert!(read_key(&report, &snapshot.items()[0]).is_none());
    }

    #[test]
    fn projected_membership_ignores_forged_class_fields_and_preserves_worker_inventory() {
        let report = json!({"room":{"id":"room-1","messages":[{
            "id":"message-1","pending_for":["user"],"message_kind":"question"}]},
            "plan":{"plan_id":"plan-1","tasks":{"task-1":{"state":"held"}}}});
        let workers = vec![attempt("att-hidden", "working")];
        let mut calls = vec![json!({"participant":"native-1", "native_child":true,
            "state":"failed", "attention_kind":"message", "attention_id":"message-1",
            "attention_class":"needs"})];
        prepare_calls(&report, &mut calls);
        let snapshot = Snapshot::build(&report, &calls, &workers, &BTreeMap::new());
        assert_eq!(snapshot.class_for(&calls[0]), Some(AttentionClass::Failed));
        assert!(!snapshot.items().iter().any(|item| item.row_id.0 == "task"));
        assert_eq!(
            snapshot.class_for(
                &json!({"attention_kind":"message", "attention_id":"message-1",
            "attention_class":"failed"})
            ),
            Some(AttentionClass::Needs)
        );
        assert_eq!(
            snapshot.class_for(&json!({"attention_kind":"task", "attention_id":"absent",
            "attention_class":"needs"})),
            None
        );
    }

    #[test]
    fn stale_entries_cannot_mark_reused_identifiers_in_another_room() {
        struct TempRepo(std::path::PathBuf);
        impl Drop for TempRepo {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let repo = TempRepo(std::env::temp_dir().join(format!(
            "oms-attention-room-read-{}-{nonce}",
            std::process::id()
        )));
        std::fs::create_dir_all(repo.0.join(".oms")).unwrap();
        let report_a = json!({
            "collection":{"ok":true},
            "room":{"id":"room-a","messages":[{
                "id":"message-1","message_kind":"question","pending_for":["user"]}]},
            "attempts":{"recent":[{"attempt_id":"att-1", "state":"failed",
                "task_id":"worker-task", "refs":{"plan_id":"plan-1"}}]},
            "plan":{"plan_id":"plan-1", "tasks":{"task-1":{
                "state":"running", "claim_expired":true}}}
        });
        let old_entries = items(&report_a, &BTreeMap::new());
        assert_eq!(old_entries.len(), 3);
        let mut report_b = report_a.clone();
        report_b["room"]["id"] = "room-b".into();
        mark(&repo.0, "room-b", &report_b, &old_entries).unwrap();
        let read_b = load(&repo.0, "room-b");
        assert!(read_b.is_empty());
        let current = items(&report_b, &read_b);
        assert_eq!(current.len(), 3);
        assert!(current.iter().all(|item| item.unread));
        mark(&repo.0, "room-b", &report_b, &current).unwrap();
        assert!(
            items(&report_b, &load(&repo.0, "room-b"))
                .iter()
                .all(|item| !item.unread)
        );
        assert!(
            items(&report_a, &load(&repo.0, "room-a"))
                .iter()
                .all(|item| item.unread)
        );
    }

    #[test]
    fn message_redacts_secret_and_scrubs_path_before_truncation() {
        let sample = concat!("ghp_", "1234567890abcdef1234567890abcdef1234");
        let home_path = concat!("/ho", "me/alice/project/src/sample.rs");
        let report = json!({
            "collection": {"ok": true},
            "room": {
                "id": "room-1",
                "messages": [
                    {
                        "id": "msg-redacted",
                        "sender": "lead",
                        "message_kind": "question",
                        "pending_for": ["main"],
                        "text": format!("{} {}", "a".repeat(69), sample),
                        "ts": "2026-11-24T12:03:00Z"
                    },
                    {
                        "id": "msg-path",
                        "sender": "lead",
                        "message_kind": "question",
                        "pending_for": ["main"],
                        "text": format!("{} `{home_path}`", "b".repeat(73)),
                        "ts": "2026-11-24T12:02:00Z"
                    },
                    {
                        "id": "msg-plain",
                        "sender": "lead",
                        "message_kind": "update",
                        "pending_for": ["main"],
                        "text": "please review schema",
                        "ts": "2026-11-24T12:01:00Z"
                    }
                ]
            }
        });
        let found = items(&report, &BTreeMap::new());
        let redacted_item = found.iter().find(|i| i.row_id.1 == "msg-redacted").unwrap();
        assert!(
            redacted_item.what.contains("[oms-redacted:"),
            "expected redacted placeholder, got: {:?}",
            redacted_item.what
        );
        assert!(!redacted_item.what.contains("ghp_"));
        assert!(!redacted_item.what.contains("123456"));

        let path_item = found.iter().find(|i| i.row_id.1 == "msg-path").unwrap();
        assert!(!path_item.what.contains(concat!("/ho", "me/")));
        assert!(!path_item.what.contains("alice"));

        let plain_item = found.iter().find(|i| i.row_id.1 == "msg-plain").unwrap();
        assert_eq!(plain_item.what, "please review schema");
    }
}
