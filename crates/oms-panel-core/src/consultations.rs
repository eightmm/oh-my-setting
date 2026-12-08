//! Read-only links from automatic peer calls to the exact Plan task revision.
use crate::{
    Value,
    state::{LIVE_STATES, TERMINAL_STATES},
};
use oms_command_plan::json::hex;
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

fn provider(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

pub fn requester(attempt: &Value) -> Option<&str> {
    attempt["refs"]["consultation_requester"]
        .as_str()
        .filter(|id| provider(id))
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
                    .is_some_and(|s| LIVE_STATES.contains(&s) || TERMINAL_STATES.contains(&s))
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
