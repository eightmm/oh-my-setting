//! Bounded observations of the existing project autopilot status producer.
//! A recorded stage is not process liveness, and its owner is not a Room Main.
use super::{BINDING, PanelResult};
use crate::{Server, value::Value};
use std::path::Path;

const STAGES: &[&str] = &[
    "proposing",
    "proposal-review",
    "approved",
    "driving",
    "reviewing",
    "publishing",
    "parked",
    "done",
];
const ACTIONS: &[&str] = &[
    "inspect",
    "stop",
    "review-proposal",
    "continue",
    "resume",
    "propose-revision",
];
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

fn unavailable(availability: &str) -> Value {
    json!({"schema":1,"kind":"oms-panel-run-status","scope":"repository","readOnly":true,
        "availability":availability,"record":null,"next":null,"limits":null,"evidence":null})
}

fn text(value: &Value, max: usize) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty() && s.chars().count() <= max && !s.chars().any(char::is_control))
}

fn hex<'a>(value: &'a Value, lengths: &[usize]) -> Option<&'a str> {
    value.as_str().filter(|s| {
        lengths.contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn identifier<'a>(value: &'a Value, prefix: &str) -> Option<&'a str> {
    value.as_str().filter(|s| {
        s.strip_prefix(prefix).is_some_and(|id| {
            id.len() == 32
                && id
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    })
}

fn project(status: &Value, repo: &Path) -> Option<Value> {
    // Only the complete native status envelope establishes absence. A failed
    // decision still has a receipt and must never appear as an absent owner.
    let fields = status.as_object()?;
    if fields.keys().count() != 4
        || !["receipt", "plan", "terminal", "next_action"]
            .iter()
            .all(|key| fields.contains_key(key))
        || !status["plan"].is_object()
    {
        return None;
    }
    let receipt = &status["receipt"];
    let decision = &status["next_action"];
    if receipt.is_null() && decision.is_null() {
        return Some(unavailable("absent"));
    }
    if receipt["schema"] != 1
        || receipt["kind"] != "autopilot-run"
        || receipt["repo"].as_str().map(Path::new) != Some(repo)
        || decision["schema"] != 1
        || decision["kind"] != "autopilot-next-action"
        || decision.get("status").is_some()
        || decision.get("plan_id").is_none()
    {
        return None;
    }
    let owner = identifier(&decision["owner_id"], "owner_")?;
    let stage = text(&decision["stage"], 32).filter(|s| STAGES.contains(s))?;
    let action = text(&decision["action"], 32).filter(|s| ACTIONS.contains(s))?;
    let spec = hex(&decision["spec_sha256"], &[64])?;
    let head = hex(&decision["head"], &[40, 64])?;
    hex(&decision["tree"], &[40, 64])?;
    hex(&decision["receipt_sha256"], &[64])?;
    hex(&decision["plan_sha256"], &[64])?;
    let digest = hex(&decision["decision_sha256"], &[64])?;
    let plan_id = &decision["plan_id"];
    if receipt["owner_id"] != owner
        || receipt["stage"] != stage
        || receipt["spec_sha256"] != spec
        || *plan_id != status["plan"]["plan_id"]
        || !(plan_id.is_null() || identifier(plan_id, "plan_").is_some())
        || !receipt["proposal"].is_object()
        || decision["proposal"] != receipt["proposal"]
    {
        return None;
    }
    // The trusted CLI already checks the receipt, Plan, spec and Git sources
    // before returning its decision. Their raw-byte digests are references;
    // reserializing parsed JSON would not prove the original byte identity.
    // In particular, do not reconstruct the decision's self-referential argv.
    let updated = text(&receipt["updated"], 64)?;
    chrono::DateTime::parse_from_rfc3339(updated).ok()?;
    let reason_code = text(&decision["reason_code"], 96).filter(|s| {
        s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    })?;
    let recorded_reason = receipt["diagnostic"]["reason_code"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(stage);
    if reason_code != recorded_reason {
        return None;
    }
    let reason = text(&decision["reason"], 1200)?;
    let max_cycles = receipt["contract"]["max_cycles"]
        .as_u64()
        .filter(|n| (1..=10).contains(n))?;
    let max_writers = match receipt["contract"].get("max_writers") {
        None => None,
        Some(value) => Some(value.as_u64().filter(|n| (1..=16).contains(n))?),
    };
    let budget = &decision["budget"];
    let used = budget["cycles_spent"]
        .as_u64()
        .filter(|n| *n <= MAX_SAFE_INTEGER)?;
    let remaining = budget["cycles_remaining"].as_u64()?;
    let replans_spent = budget["replans_spent"].as_u64().filter(|n| *n <= 1)?;
    let replans_remaining = budget["replans_remaining"].as_u64()?;
    if remaining != max_cycles.saturating_sub(used) || replans_remaining != 1 - replans_spent {
        return None;
    }
    Some(
        json!({"schema":1,"kind":"oms-panel-run-status","scope":"repository","readOnly":true,
        "availability":"available","record":{"stage":stage,"updated":updated,"reasonCode":reason_code},
        "next":{"action":action,"reason":reason},
        "limits":{"unit":"task-cycles","used":used,"remaining":remaining,"maxCycles":max_cycles,
            "maxConcurrentWriters":max_writers,"replansRemaining":replans_remaining},
        "evidence":{"ownerId":owner,"planId":plan_id,"head":head,"decisionSha256":digest}}),
    )
}

impl Server<'_> {
    pub(super) fn panel_run_status(&self, repo: &Path, args: &Value) -> PanelResult<Value> {
        // Status already emits JSON. No flags can dispatch, reconcile, claim,
        // renew, publish or refresh an external provider from this front door.
        let observed = self.panel_exec(
            repo,
            vec![
                "autopilot".into(),
                "status".into(),
                "--repo".into(),
                repo.as_os_str().into(),
            ],
            false,
        );
        if self.panel_repo(args)? != repo {
            return Err(BINDING.into());
        }
        Ok(observed
            .ok()
            .and_then(|(status, _)| project(&status, repo))
            .unwrap_or_else(|| unavailable("unavailable")))
    }
}
