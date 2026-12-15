//! Read-only collaboration evidence shared by the terminal and desktop panel.
use crate::{
    Value,
    state::{LIVE_STATES, TERMINAL_STATES},
};
use oms_command_plan::json::hex;
use oms_context::provider::provider_id as provider;
use serde_json::json;
use std::collections::BTreeMap;

fn identifier(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id.len() <= 160
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub fn automatic(attempt: &Value) -> bool {
    attempt["tool"] == "agent-call"
        && attempt["refs"]["consultation_kind"] == "automatic"
        && attempt["refs"]["consultation_request_id"]
            .as_str()
            .is_some_and(identifier)
}

pub fn requester(attempt: &Value) -> Option<&str> {
    attempt["refs"]["consultation_requester"]
        .as_str()
        .filter(|id| provider(id))
}

fn edges(attempts: &Value, calls: &Value) -> Value {
    let mut seen = std::collections::BTreeSet::new();
    let mut rows = Vec::new();
    for row in ["active", "recent"]
        .into_iter()
        .flat_map(|k| crate::value::array(&attempts[k]))
    {
        let refs = &row["refs"];
        let (Some(id), Some(state), Some(target)) = (
            row["attempt_id"].as_str().filter(|v| identifier(v)),
            row["state"]
                .as_str()
                .filter(|v| oms_command_operations::known_attempt(v)),
            row["provider"].as_str().filter(|v| provider(v)),
        ) else {
            continue;
        };
        let (caller, tool) = if automatic(row) {
            if crate::value::array(calls)
                .iter()
                .any(|c| c["request_id"] == refs["consultation_request_id"])
            {
                continue;
            }
            (requester(row), "consult")
        } else if let Some(
            tool @ ("peer-ask" | "peer-review" | "peer-delegate" | "consult" | "advise"
            | "agent-call"),
        ) = row["tool"].as_str()
        {
            (
                refs["caller_provider"].as_str().filter(|v| provider(v)),
                tool,
            )
        } else {
            continue;
        };
        if let Some(caller) = caller
            && seen.insert(id)
        {
            rows.push(json!({"caller":caller,"provider":target,"tool":tool,"state":state}));
            if rows.len() == 8 {
                break;
            }
        }
    }
    Value::Array(rows)
}

// A tail read can begin or end inside a record. Neither fragment is evidence.
fn opportunities(bytes: &[u8], truncated: bool) -> Value {
    let mut rows = Vec::new();
    let bytes = if truncated {
        bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(&[][..], |i| &bytes[i + 1..])
    } else {
        bytes
    };
    for part in bytes.split_inclusive(|b| *b == b'\n').rev() {
        if part.len() > 4096
            || !part.ends_with(b"\n")
            || !part
                .windows(b"collaboration_opportunity".len())
                .any(|s| s == b"collaboration_opportunity")
        {
            continue;
        }
        let Ok(row) = crate::decode(part, 4096) else {
            continue;
        };
        if row["schema"] == 1
            && row["action"] == "collaboration_opportunity"
            && matches!(
                row["kind"].as_str(),
                Some(
                    "repeated_failure"
                        | "verification"
                        | "verification_failed"
                        | "task_blocked"
                        | "task_review"
                        | "task_discovered"
                        | "scope_expanded"
                        | "peer_result"
                        | "peer_pending"
                )
            )
            && matches!(row["status"].as_str(), Some("pending" | "delivered"))
            && let Some(ts) = row["ts"]
                .as_str()
                .filter(|ts| ts.len() <= 40 && chrono::DateTime::parse_from_rfc3339(ts).is_ok())
        {
            rows.push(json!({"ts":ts,"kind":row["kind"],"status":row["status"]}));
            if rows.len() == 3 {
                break;
            }
        }
    }
    Value::Array(rows)
}

/// Repository-level view. No session cursors, response text or authority tokens.
pub fn snapshot(repo: &std::path::Path, attempts: &Value) -> Value {
    let summary = oms_command_peer::collaboration(repo, "");
    let events = oms_safe_fs::Root::open(repo).and_then(|r| {
        r.read_head_and_tail_os(
            std::ffi::OsStr::new(".oms/hooks/events.jsonl"),
            0,
            16 * 1024,
            oms_safe_fs::Policy {
                single_link: true,
                owner: Some(rustix::process::getuid().as_raw()),
                max_components: Some(3),
            },
        )
    });
    let events = events
        .map(|v| opportunities(&v.tail, v.truncated))
        .unwrap_or(Value::Null);
    display(&summary, attempts, events)
}

// Keep request labels, native session IDs, account names and prompts local.
fn link(id: &Value) -> Option<String> {
    id.as_str()
        .filter(|s| !s.is_empty())
        .map(|s| crate::digest(s.as_bytes())[..16].to_string())
}

fn sessions(attempts: &Value) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    // The compact dashboard has a separate session window so busy task
    // traffic cannot displace the current session from the graph.
    let active = attempts
        .get("active_mains")
        .filter(|v| v.is_array())
        .unwrap_or(&attempts["active"]);
    crate::value::array(active)
        .iter()
        .filter_map(|row| {
            let refs = &row["refs"];
            let harness = refs["panel_harness"].as_str()?;
            let owner = match harness {
                "codex" | "pi" => "codex",
                "claude" => "claude",
                "agy" | "antigravity" => "antigravity",
                _ => return None,
            };
            let id = row["attempt_id"].as_str().filter(|v| identifier(v))?;
            if row["tool"] != "panel-main"
                || row["terminal"] != false
                || !LIVE_STATES.contains(&row["state"].as_str()?)
                || refs["panel_role"] != "main"
                || refs["panel_owner"] != owner
                || row["provider"] != owner
                || !seen.insert(id)
            {
                return None;
            }
            // This is launch intent. A CLI may change models after launch.
            let model = refs["panel_model"].as_str().filter(|v| {
                !v.is_empty()
                    && v.len() <= 160
                    && v.as_bytes()[0].is_ascii_alphanumeric()
                    && !v.contains("..")
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
                    && crate::redact(v.as_bytes()).is_ok_and(|shown| shown == *v)
            });
            Some(json!({
                "id": link(&row["attempt_id"]), "provider":owner, "harness":harness,
                "model":model, "modelSource":model.map(|_|"launch"), "state":row["state"]
            }))
        })
        .take(8)
        .collect()
}

fn display(summary: &Value, attempts: &Value, events: Value) -> Value {
    let raw = crate::value::array(&summary["calls"]);
    let mut latest = raw.iter().rev().collect::<Vec<_>>();
    latest.sort_by_key(|v| {
        v["status"]
            .as_str()
            .is_some_and(|s| TERMINAL_STATES.contains(&s))
    });
    let calls = latest
        .into_iter()
        .take(8)
        .map(|v| {
            let target = v["target"]
                .as_str()
                .and_then(|t| t.split(':').next())
                .filter(|v| provider(v));
            let caller = v["caller"].as_str().filter(|v| provider(v));
            json!({
                "request_id":link(&v["request_id"]), "parent":link(&v["parent"]),
                "caller":caller, "target":target, "status":v["status"],
                "delivery":v["delivery"].as_str().filter(|s|matches!(*s,"received"|"unread"|"dismissed")) ,
                "acknowledged":if v["background"]==true && v["dismissed"]!=true {v["acknowledged"].as_bool()}else{None}
            })
        })
        .collect::<Vec<_>>();
    let mut info = Vec::new();
    if let Some(n) = summary["remaining"].as_u64() {
        info.push(format!("{n} left"));
    }
    if let Some(n) = summary["heldReturns"].as_u64().filter(|n| *n > 0) {
        info.push(format!("{n} held for returns"));
    }
    if let Some((used, max)) = summary["charged"]
        .as_u64()
        .zip(summary["maxCalls"].as_u64())
        .filter(|(_, max)| *max > 0)
    {
        info.push(format!("{used}/{max} charged"));
    }
    if let Some((free, max)) = summary["freeSlots"]
        .as_u64()
        .zip(summary["maxConcurrent"].as_u64())
        .filter(|_| summary["enabled"] == true)
    {
        info.push(format!("{free}/{max} slots free"));
    }
    if let Some(n) = summary["unread"].as_u64().filter(|n| *n > 0) {
        info.push(format!("{n} unread"));
    }
    for code in crate::value::array(&summary["reasons"])
        .iter()
        .filter_map(Value::as_str)
        .take(16)
    {
        if code.len() <= 64 && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
            info.push(code.replace('_', " "));
        }
    }
    let status = (!info.is_empty()).then(|| format!("Peer · {}", info.join(" · ")));
    json!({
        "enabled":summary["enabled"], "available":summary["available"], "pending":summary["pending"],
        "reasons":summary["reasons"], "remaining":summary["remaining"], "unread":summary["unread"], "statusLine":status,
        "maxCalls":summary["maxCalls"], "charged":summary["charged"], "heldReturns":summary["heldReturns"],
        "freeSlots":summary["freeSlots"], "maxConcurrent":summary["maxConcurrent"],
        "advisoryCapacity":summary["advisoryCapacity"], "sessionSoftLimit":summary["sessionSoftLimit"],
        "cooldownSeconds":summary["cooldownSeconds"], "sessions":sessions(attempts),
        "calls":calls, "callsOmitted":raw.len().saturating_sub(calls.len()),
        "edges":edges(attempts,&summary["calls"]), "opportunities":events
    })
}

const RECENT_PER_TASK: usize = 3;
type TaskRevision<'a> = (&'a str, &'a str, &'a str);

#[derive(Default)]
pub struct History<'a> {
    rows: BTreeMap<TaskRevision<'a>, Vec<&'a Value>>,
}

impl<'a> History<'a> {
    pub fn from_attempts(attempts: impl Iterator<Item = &'a Value>) -> Self {
        let mut history = Self::default();
        for attempt in attempts.filter(|a| automatic(a)) {
            let refs = &attempt["refs"];
            let (Some(plan), Some(task), Some(hash)) = (
                refs["consultation_plan_id"].as_str(),
                attempt["task_id"].as_str().filter(|id| identifier(id)),
                refs["consultation_task_sha256"].as_str(),
            ) else {
                continue;
            };
            if !plan.strip_prefix("plan_").is_some_and(|s| hex(s, 32))
                || !hex(hash, 64)
                || !attempt["attempt_id"].as_str().is_some_and(identifier)
                || !attempt["provider"].as_str().is_some_and(provider)
                || !attempt["state"]
                    .as_str()
                    .is_some_and(oms_command_operations::known_attempt)
            {
                continue;
            }
            let rows = history.rows.entry((plan, task, hash)).or_default();
            if rows
                .iter()
                .any(|old| old["attempt_id"] == attempt["attempt_id"])
            {
                continue;
            }
            rows.push(attempt);
            rows.sort_unstable_by_key(|a| {
                std::cmp::Reverse((
                    a["updated_at"].as_str().unwrap_or_default(),
                    a["attempt_id"].as_str().unwrap_or_default(),
                ))
            });
            rows.truncate(RECENT_PER_TASK);
        }
        history
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn recent(&self, plan: &str, task: &str, hash: &str) -> Vec<Value> {
        self.rows
            .get(&(plan, task, hash))
            .into_iter()
            .flatten()
            .map(|a| json!({"requester":requester(a),"provider":a["provider"],"state":a["state"]}))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn active_sessions_show_only_known_harness_and_model_evidence() {
        let session = json!({"attempt_id":"private-owner","provider":"codex","tool":"panel-main","terminal":false,
            "state":"working", "refs":{"panel_role":"main","panel_owner":"codex","panel_harness":"pi",
            "panel_model":"selected-model","native_session":"private","panel_label":"private"}});
        let mut bad = session.clone();
        bad["attempt_id"] = "second".into();
        bad["refs"]["panel_owner"] = "claude".into();
        let mut ended = session.clone();
        ended["attempt_id"] = "third".into();
        ended["terminal"] = true.into();
        let mut unknown = session.clone();
        unknown["attempt_id"] = "fourth".into();
        unknown["refs"]["panel_harness"] = "codex".into();
        unknown["refs"]["panel_model"] = "/private/credentials".into();
        let view = display(
            &Value::Null,
            &json!({"active":[session,session,bad,ended,unknown]}),
            json!([]),
        );
        let rows = view["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["provider"], "codex");
        assert_eq!(rows[0]["harness"], "pi");
        assert_eq!(rows[0]["model"], "selected-model");
        assert!(rows[1]["model"].is_null());
        assert!(!view.to_string().contains("private"));
    }

    #[test]
    fn repository_graph_requires_observed_endpoints_and_hides_private_data() {
        let direct = json!({"attempt_id":"ask1","tool":"peer-review","state":"working","provider":"codex",
            "refs":{"caller_provider":"claude","question":"private","panel_owner":"another"}});
        let auto = json!({"attempt_id":"ask2","tool":"agent-call","state":"done","provider":"antigravity",
            "refs":{"consultation_kind":"automatic","consultation_requester":"codex","consultation_request_id":"id","answer":"private"}});
        let mut no_caller = direct.clone();
        no_caller["attempt_id"] = json!("ask3");
        no_caller["refs"]["caller_provider"] = Value::Null;
        let attempts = json!({"active":[direct],"recent":[direct,no_caller,auto]});
        assert_eq!(
            edges(&attempts, &json!([])),
            json!([
                {"caller":"claude","provider":"codex","tool":"peer-review","state":"working"},
                {"caller":"codex","provider":"antigravity","tool":"consult","state":"done"}
            ])
        );
        assert_eq!(
            edges(&attempts, &json!([{"request_id":"id"}]))
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let grant = json!({"enabled":true,"remaining":0,"heldReturns":1,"maxCalls":4,"charged":3,
            "freeSlots":1,"maxConcurrent":2,"unread":1,"reasons":["budget_reserved_for_returns"],"calls":[
            {"request_id":"private-3","target":"claude","status":"done","background":true,"acknowledged":false,"dismissed":true,"delivery":"dismissed"},
            {"request_id":"private-1","target":"claude:account=private","status":"done","answer":"private","acknowledged":false},
            {"request_id":"private-2","parent":"private-1","caller":"codex","target":"claude","status":"done","background":true,"acknowledged":false}
        ]});
        let view = display(&grant, &attempts, json!([]));
        assert!(!view.to_string().contains("private"));
        assert_eq!(
            view["statusLine"],
            "Peer · 0 left · 1 held for returns · 3/4 charged · 1/2 slots free · 1 unread · budget reserved for returns"
        );
        assert_eq!(view["calls"][0]["parent"], view["calls"][1]["request_id"]);
        assert_eq!(view["calls"][1]["target"], "claude");
        assert_eq!(view["calls"][0]["acknowledged"], false);
        assert!(view["calls"][1]["acknowledged"].is_null());
        assert!(view["calls"][2]["acknowledged"].is_null());
        assert_eq!(view["calls"][2]["delivery"], "dismissed");
        let event = br#"{"schema":1,"action":"collaboration_opportunity","ts":"2026-12-14T01:02:03Z","kind":"verification","status":"delivered","raw":"private"}"#;
        let mut log = event.to_vec();
        log.push(b'\n');
        log.extend_from_slice(event);
        assert_eq!(
            opportunities(&log, false),
            json!([{"ts":"2026-12-14T01:02:03Z","kind":"verification","status":"delivered"}])
        );
        assert_eq!(opportunities(&log, true), json!([]));
    }

    #[test]
    fn history_caps_observed_calls_deduplicates_aliases_and_separates_task_revisions() {
        let plan = format!("plan_{}", "a".repeat(32));
        let hash = "b".repeat(64);
        let mut events: Vec<_> = (1..=4).map(|n| json!({
            "attempt_id":format!("att{n}"), "task_id":"work", "provider":format!("peer{n}"),
            "tool":"agent-call", "state":"done", "updated_at":format!("2026-11-01T00:00:0{n}Z"),
            "refs":{
                "consultation_kind":"automatic", "consultation_request_id":format!("q{n}"),
                "consultation_plan_id":plan, "consultation_task_sha256":hash
            }
        })).collect();
        events.push(events[3].clone());
        let history = History::from_attempts(events.iter());
        let recent = history.recent(&plan, "work", &hash);
        assert_eq!(
            recent
                .iter()
                .map(|r| r["provider"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["peer4", "peer3", "peer2"]
        );
        assert!(recent[0]["requester"].is_null());
        assert!(history.recent(&plan, "other", &hash).is_empty());
        assert!(history.recent(&plan, "work", &"d".repeat(64)).is_empty());
    }
}
