//! Soft campaign admission, using lifetime physical-call receipts.
use crate::{Error, Result, value};
use oms_command_telemetry::store::{budget, campaign, physical, usage};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// A read-only observation, not an admission decision or a billing total.
#[derive(Debug)]
pub struct GoalProjection {
    pub owner_id: String,
    pub operations: Vec<GoalOperation>,
    pub owner_events: Vec<Value>,
    pub gaps: Vec<CoverageGap>,
}

#[derive(Debug)]
pub struct CoverageGap {
    pub operation_id: Option<String>,
    pub call_id: Option<String>,
    pub reason: &'static str,
}

#[derive(Debug)]
pub struct GoalOperation {
    pub operation_id: String,
    pub plan_id: String,
    pub task_id: String,
    pub lease_id: String,
    pub lease_epoch: Value,
    pub route: Value,
    pub events: Vec<Value>,
    pub outcomes: Vec<Value>,
    pub calls: Vec<GoalCall>,
}

#[derive(Debug)]
pub struct GoalCall {
    pub identity: usage::Identity,
    pub intent_phase: Option<physical::Phase>,
    pub receipt: Option<usage::Receipt>,
    /// Attributed per-call values from the telemetry projection; unknown stays None.
    pub tokens: Option<u64>,
    pub cost_microusd: Option<u64>,
    pub conflict: bool,
}

fn gap(
    gaps: &mut Vec<CoverageGap>,
    operation: Option<&str>,
    call: Option<&str>,
    reason: &'static str,
) {
    gaps.push(CoverageGap {
        operation_id: operation.map(str::to_owned),
        call_id: call.map(str::to_owned),
        reason,
    });
}

fn selected(row: &Value, fields: &[&str]) -> Value {
    let mut out = serde_json::Map::new();
    for field in fields {
        if let Some(v) = row.get(*field) {
            out.insert((*field).into(), v.clone());
        }
    }
    Value::Object(out)
}

/// Join snapshots using owner-bound worker intents and exact operation identities.
/// Inputs must be complete snapshots from the existing stores, not paginated views.
/// No ownership is inferred from task, provider, model, goal or attempt names.
pub fn goal_projection(
    owner: &str,
    progress: &[Value],
    artifacts: &[Value],
    intents: &[physical::Intent],
    usage: &usage::Projection,
    interrupted: &AtomicBool,
) -> Result<GoalProjection> {
    crate::checkpoint(interrupted)?;
    if owner.is_empty() {
        return Err(Error::new(2, "goal owner is required"));
    }
    let mut result = GoalProjection {
        owner_id: owner.into(),
        operations: Vec::new(),
        owner_events: Vec::new(),
        gaps: Vec::new(),
    };
    gap(
        &mut result.gaps,
        None,
        None,
        "interactive Main and native child calls are not exhaustively observable",
    );
    gap(
        &mut result.gaps,
        None,
        None,
        "actual served model and effort are not recorded by these receipts",
    );
    gap(
        &mut result.gaps,
        None,
        None,
        "review and final outcome coverage is not exhaustive in these snapshots",
    );
    let mut owners = BTreeMap::<&str, BTreeSet<&str>>::new();
    for row in progress {
        crate::checkpoint(interrupted)?;
        if value::text(row, "kind") == "autopilot-worker-call" {
            let op = value::text(row, "operation_id");
            let row_owner = value::text(row, "owner_id");
            if !op.is_empty() && !row_owner.is_empty() {
                owners.entry(op).or_default().insert(row_owner);
            }
        }
    }
    let mut grouped = BTreeMap::<&str, Vec<&Value>>::new();
    for row in progress {
        crate::checkpoint(interrupted)?;
        if value::text(row, "owner_id") != owner {
            continue;
        }
        let kind = value::text(row, "kind");
        if kind == "autopilot-planning" {
            gap(
                &mut result.gaps,
                None,
                None,
                "planner progress has no operation identity",
            );
        }
        if kind == "autopilot-worker-call" {
            let op = value::text(row, "operation_id");
            if op.is_empty() {
                gap(
                    &mut result.gaps,
                    None,
                    None,
                    "worker progress has no operation identity",
                );
            } else {
                grouped.entry(op).or_default().push(row);
            }
        } else {
            result.owner_events.push(selected(
                row,
                &[
                    "kind",
                    "phase",
                    "stage",
                    "exit",
                    "reason",
                    "outcome",
                    "operation_id",
                ],
            ));
        }
    }
    for (op, rows) in grouped {
        crate::checkpoint(interrupted)?;
        if owners.get(op).is_some_and(|v| v.len() != 1) {
            gap(
                &mut result.gaps,
                Some(op),
                None,
                "operation identity is claimed by multiple owners",
            );
            continue;
        }
        let Some(first) = rows.iter().find(|r| value::text(r, "phase") == "intent") else {
            gap(
                &mut result.gaps,
                Some(op),
                None,
                "worker operation lacks owner-bound intent",
            );
            continue;
        };
        let keys = [
            "plan_id",
            "task_id",
            "lease_id",
            "lease_epoch",
            "run_id",
            "task_sha256",
            "route",
        ];
        if ["plan_id", "task_id", "lease_id"]
            .iter()
            .any(|key| value::text(first, key).is_empty())
            || first["lease_epoch"].as_u64().is_none()
            || rows
                .iter()
                .any(|r| keys.iter().any(|k| r.get(*k) != first.get(*k)))
        {
            gap(
                &mut result.gaps,
                Some(op),
                None,
                "worker operation has missing or conflicting plan, lease, or route binding",
            );
            continue;
        }
        let task = value::text(first, "task_id");
        let mut operation = GoalOperation {
            operation_id: op.into(),
            plan_id: value::text(first, "plan_id").into(),
            task_id: task.into(),
            lease_id: value::text(first, "lease_id").into(),
            lease_epoch: first["lease_epoch"].clone(),
            route: first["route"].clone(),
            events: rows
                .iter()
                .map(|r| selected(r, &["phase", "exit", "failure", "ts"]))
                .collect(),
            outcomes: Vec::new(),
            calls: Vec::new(),
        };
        for artifact in artifacts {
            if value::text(artifact, "kind") == "delegate"
                && value::text(artifact, "operation_id") == op
                && value::text(artifact, "task_id") == task
                && artifact["plan_binding"]["plan_id"] == first["plan_id"]
                && artifact["plan_binding"]["lease_id"] == first["lease_id"]
            {
                operation.outcomes.push(selected(
                    artifact,
                    &[
                        "kind",
                        "attempt_id",
                        "exit",
                        "verify_exit",
                        "verification",
                        "state",
                        "no_change",
                        "artifact_sha256",
                        "patch_sha256",
                    ],
                ));
            }
        }
        if operation.outcomes.is_empty() {
            gap(
                &mut result.gaps,
                Some(op),
                None,
                "candidate or delegate outcome is unavailable for the exact lease",
            );
        }
        let mut call_ids = BTreeSet::new();
        for i in intents {
            if i.identity.operation_id == op {
                call_ids.insert(i.identity.call_id.as_str());
            }
        }
        for c in &usage.calls {
            if c.receipt.identity.operation_id == op {
                call_ids.insert(c.receipt.identity.call_id.as_str());
            }
        }
        if call_ids.is_empty() {
            gap(
                &mut result.gaps,
                Some(op),
                None,
                "no physical call evidence for operation",
            );
        }
        for id in call_ids {
            crate::checkpoint(interrupted)?;
            let matching_intents: Vec<_> = intents
                .iter()
                .filter(|i| i.identity.call_id == id)
                .collect();
            let matching_usage: Vec<_> = usage
                .calls
                .iter()
                .filter(|c| c.receipt.identity.call_id == id)
                .collect();
            let identities: Vec<_> = matching_intents
                .iter()
                .map(|i| &i.identity)
                .chain(matching_usage.iter().map(|c| &c.receipt.identity))
                .collect();
            let identity = identities[0];
            let intent_conflict = matching_intents.windows(2).any(|pair| {
                pair[0].phase != pair[1].phase
                    || pair[0].usage_ordinal != pair[1].usage_ordinal
                    || pair[0].cumulative != pair[1].cumulative
                    || pair[0].write != pair[1].write
                    || pair[0].campaign_manifest_sha256 != pair[1].campaign_manifest_sha256
                    || pair[0].resource_binding != pair[1].resource_binding
            });
            let receipt_conflict = matching_usage.windows(2).any(|pair| {
                pair[0].receipt != pair[1].receipt
                    || pair[0].tokens != pair[1].tokens
                    || pair[0].cost_microusd != pair[1].cost_microusd
                    || pair[0].conflict != pair[1].conflict
            });
            if identities.iter().any(|i| *i != identity)
                || intent_conflict
                || receipt_conflict
                || identity.operation_id != op
                || identity.task_id.as_deref().is_some_and(|v| v != task)
            {
                gap(
                    &mut result.gaps,
                    Some(op),
                    Some(id),
                    "conflicting physical call identity",
                );
                continue;
            }
            if identity.task_id.is_none() {
                gap(
                    &mut result.gaps,
                    Some(op),
                    Some(id),
                    "physical call has no task identity",
                );
            }
            if identity.goal_id.is_none() {
                gap(
                    &mut result.gaps,
                    Some(op),
                    Some(id),
                    "legacy physical call has no goal identity",
                );
            }
            if identity.attempt_id.is_none() {
                gap(
                    &mut result.gaps,
                    Some(op),
                    Some(id),
                    "physical call has no attempt identity",
                );
            }
            let intent = matching_intents.first().copied();
            let call = matching_usage.first().copied();
            if intent.is_none() {
                gap(
                    &mut result.gaps,
                    Some(op),
                    Some(id),
                    "physical intent missing",
                );
            }
            if call.is_none() {
                gap(
                    &mut result.gaps,
                    Some(op),
                    Some(id),
                    "usage receipt missing",
                );
            }
            if let Some(c) = call {
                if c.conflict {
                    gap(
                        &mut result.gaps,
                        Some(op),
                        Some(id),
                        "usage attribution conflicts",
                    );
                }
                if c.receipt.phase != usage::Phase::Final {
                    gap(&mut result.gaps, Some(op), Some(id), "usage is not final");
                }
                if c.tokens.is_none() {
                    gap(
                        &mut result.gaps,
                        Some(op),
                        Some(id),
                        "per-call token usage unknown",
                    );
                }
                if c.cost_microusd.is_none() {
                    gap(
                        &mut result.gaps,
                        Some(op),
                        Some(id),
                        "per-call monetary cost unknown or not priced",
                    );
                }
                if let Some(i) = intent
                    && (i.phase != physical::Phase::Ready
                        || i.usage_ordinal != Some(c.receipt.ordinal))
                {
                    gap(
                        &mut result.gaps,
                        Some(op),
                        Some(id),
                        "physical intent and usage ordinal are not reconciled",
                    );
                }
            }
            operation.calls.push(GoalCall {
                identity: identity.clone(),
                intent_phase: intent.map(|i| i.phase),
                receipt: call.map(|c| c.receipt.clone()),
                tokens: call
                    .filter(|c| c.receipt.phase == usage::Phase::Final && !c.conflict)
                    .and_then(|c| c.tokens),
                cost_microusd: call
                    .filter(|c| c.receipt.phase == usage::Phase::Final && !c.conflict)
                    .and_then(|c| c.cost_microusd),
                conflict: call.is_some_and(|c| c.conflict),
            });
        }
        result.operations.push(operation);
    }
    Ok(result)
}

#[derive(Clone, Debug)]
pub(crate) struct Policy {
    pub(crate) inner: budget::Policy,
}
pub(crate) fn policy(budget: &Value) -> Result<Option<Policy>> {
    let raw = value::canonical(budget)?;
    let shared =
        oms_json::parse_strict(&raw).map_err(|_| Error::new(2, "invalid campaign budget JSON"))?;
    campaign::usage_policy(&shared)
        .map(|policy| policy.map(|inner| Policy { inner }))
        .map_err(|error| Error::new(error.exit_code(), error.to_string()))
}
fn error(error: budget::Error) -> Error {
    let message = match &error {
        budget::Error::Conflict => "campaign has conflicting provider usage receipts".into(),
        _ => format!("campaign {error}"),
    };
    Error::new(error.exit_code(), message)
}
impl Policy {
    pub fn reservation(&self) -> Value {
        json!({"tokens":self.inner.tokens.map(|limit| limit.per_call),
            "cost_microusd":self.inner.cost_microusd.map(|limit| limit.per_call)})
    }
    pub fn admit(&self, totals: &Value) -> Result<()> {
        let used = |key: &str, enabled: bool| -> Result<u64> {
            if !enabled {
                return Ok(0);
            }
            totals[key]["committed"]
                .as_u64()
                .ok_or_else(|| Error::new(2, "invalid usage commitment"))
        };
        self.inner
            .admit_next_logical(budget::Commitment {
                tokens: used("tokens", self.inner.tokens.is_some())?,
                cost_microusd: used("cost_microusd", self.inner.cost_microusd.is_some())?,
                conflicts: totals["conflicts"].as_u64().unwrap_or(0),
            })
            .map_err(error)
    }
}
fn dimension(value: &budget::Dimension) -> Value {
    json!({"measured":(value.reports > 0).then_some(value.measured),"reports":value.reports,
        "settled":value.settled,"active_reserved":value.active_reserved,
        "unresolved_reserved":value.unresolved_reserved,"committed":value.committed,
        "unknown_operations":value.unknown_operations})
}
pub(crate) fn summary(
    repo: &Path,
    policy: &Policy,
    view: &campaign::View,
    interrupted: &AtomicBool,
) -> Result<Value> {
    let intents = physical::load(repo, interrupted)
        .map_err(|error| Error::new(error.exit_code(), error.to_string()))?;
    let projection = usage::load(repo).map_err(|e| Error::new(e.exit_code(), e.to_string()))?;
    let operations = view.operations();
    let claims = intents
        .iter()
        .filter(|intent| {
            view.reservations
                .contains_key(&intent.identity.operation_id)
        })
        .map(|intent| budget::PhysicalClaim {
            call_id: &intent.identity.call_id,
            operation_id: &intent.identity.operation_id,
        })
        .collect::<Vec<_>>();
    let spent = budget::project(&policy.inner, &projection, &operations, &claims).map_err(error)?;
    Ok(
        json!({"basis":"reported usage and explicit reservations; soft admission, not a provider spending cap",
        "physical_calls":spent.physical_calls,"intent_only_calls":spent.intent_only_calls,"conflicts":spent.conflicts,
        "provider_estimate_calls":spent.provider_estimate_calls,
        "tokens":dimension(&spent.tokens),"cost_microusd":dimension(&spent.cost_microusd)}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn worker(owner: &str, op: &str, phase: &str, exit: i32) -> Value {
        json!({"kind":"autopilot-worker-call", "owner_id":owner, "operation_id":op,
            "phase":phase, "exit":exit, "run_id":"run", "plan_id":"plan", "task_id":"task",
            "task_sha256":"hash", "lease_id":"lease", "lease_epoch":1,
            "route":{"provider":"codex", "model":"selected", "fallback_model":"fallback", "reasoning_effort":"high"}})
    }

    fn intent(identity: usage::Identity) -> physical::Intent {
        physical::Intent {
            identity,
            cumulative: None,
            write: false,
            phase: physical::Phase::Ready,
            usage_ordinal: Some(1),
            campaign_manifest_sha256: None,
            resource_binding: None,
        }
    }

    #[test]
    fn goal_join_preserves_failed_attempts_legacy_and_coverage() {
        let stop = AtomicBool::new(false);
        let dir = std::env::temp_dir().join(crate::value::random("oms_goal_usage_").unwrap());
        std::fs::create_dir(&dir).unwrap();
        let identity = usage::Identity {
            call_id: "call".into(),
            operation_id: "op0".into(),
            provider: "codex".into(),
            task_id: Some("task".into()),
            account: Some("account".into()),
            ..Default::default()
        };
        let mut receipt = usage::begin(&dir, identity.clone(), None, &stop).unwrap();
        receipt.revision = 1;
        receipt.phase = usage::Phase::Final;
        receipt.usage.total_tokens = Some(17);
        receipt.cost = usage::Cost::Subscription;
        usage::record(&dir, &receipt, &stop).unwrap();
        for (n, cost) in [
            (1, usage::Cost::ProviderEstimate(3)),
            (2, usage::Cost::Reported(4)),
            (3, usage::Cost::Unpriced),
            (4, usage::Cost::Unknown),
        ] {
            let id = usage::Identity {
                call_id: format!("call{n}"),
                operation_id: format!("op{n}"),
                provider: "codex".into(),
                task_id: Some("task".into()),
                attempt_id: Some(format!("attempt{n}")),
                ..Default::default()
            };
            let mut observation = usage::begin(&dir, id, None, &stop).unwrap();
            observation.revision = 1;
            observation.phase = if n == 4 {
                usage::Phase::Partial
            } else {
                usage::Phase::Final
            };
            observation.usage.total_tokens = Some(8);
            observation.cost = cost;
            usage::record(&dir, &observation, &stop).unwrap();
        }
        let usage = usage::load(&dir).unwrap();
        let mut progress =
            vec![json!({"kind":"autopilot-planning", "owner_id":"owner", "phase":"completed"})];
        for n in 0..105 {
            let op = format!("op{n}");
            progress.push(worker("owner", &op, "intent", 1));
            progress.push(worker(
                "owner",
                &op,
                "returned",
                if n == 1 { 130 } else { 1 },
            ));
        }
        progress.push(worker("other", "other-op", "intent", 1));
        let artifact = json!({"kind":"delegate", "operation_id":"op0", "task_id":"task", "exit":1,
            "plan_binding":{"plan_id":"plan","lease_id":"lease"}});
        let first = intent(identity.clone());
        let projection = goal_projection(
            "owner",
            &progress,
            &[artifact],
            &[first.clone(), first],
            &usage,
            &stop,
        )
        .unwrap();
        assert_eq!(projection.operations.len(), 105);
        let op = projection
            .operations
            .iter()
            .find(|op| op.operation_id == "op0")
            .unwrap();
        assert_eq!(op.calls.len(), 1);
        assert_eq!(op.calls[0].tokens, Some(17));
        assert_eq!(
            op.calls[0].receipt.as_ref().unwrap().cost,
            usage::Cost::Subscription
        );
        assert_eq!(op.outcomes[0]["exit"], 1);
        for (op_id, expected) in [
            ("op1", usage::Cost::ProviderEstimate(3)),
            ("op2", usage::Cost::Reported(4)),
            ("op3", usage::Cost::Unpriced),
            ("op4", usage::Cost::Unknown),
        ] {
            let call = &projection
                .operations
                .iter()
                .find(|op| op.operation_id == op_id)
                .unwrap()
                .calls[0];
            assert_eq!(call.receipt.as_ref().unwrap().cost, expected);
            if op_id == "op4" {
                assert_eq!(call.tokens, None);
            }
        }
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason == "usage is not final")
        );
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason == "physical intent missing")
        );
        let missing = usage::Identity {
            call_id: "missing".into(),
            operation_id: "op5".into(),
            provider: "codex".into(),
            task_id: Some("task".into()),
            ..Default::default()
        };
        let with_missing =
            goal_projection("owner", &progress, &[], &[intent(missing)], &usage, &stop).unwrap();
        assert!(
            with_missing
                .gaps
                .iter()
                .any(|g| g.reason == "usage receipt missing")
        );
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason.contains("planner progress"))
        );
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason.contains("no goal identity"))
        );
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason.contains("no attempt identity"))
        );
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason.contains("native child"))
        );
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason.contains("no physical call"))
        );
        assert!(
            projection
                .operations
                .iter()
                .any(|op| op.events.iter().any(|e| e["exit"] == 130))
        );
        let mut conflicting = identity;
        conflicting.account = Some("other".into());
        let conflict = goal_projection(
            "owner",
            &progress,
            &[],
            &[intent(conflicting)],
            &usage,
            &stop,
        )
        .unwrap();
        assert!(
            conflict
                .gaps
                .iter()
                .any(|g| g.reason == "conflicting physical call identity")
        );
        assert!(
            conflict
                .operations
                .iter()
                .find(|op| op.operation_id == "op0")
                .unwrap()
                .calls
                .is_empty()
        );
        progress.push(worker("other", "op0", "intent", 1));
        let wrong_owner = goal_projection("owner", &progress, &[], &[], &usage, &stop).unwrap();
        assert!(
            !wrong_owner
                .operations
                .iter()
                .any(|op| op.operation_id == "op0")
        );
        assert!(
            wrong_owner
                .gaps
                .iter()
                .any(|g| g.reason.contains("multiple owners"))
        );
        stop.store(true, Ordering::Release);
        assert_eq!(
            goal_projection("owner", &progress, &[], &[], &usage, &stop)
                .unwrap_err()
                .code,
            130
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
