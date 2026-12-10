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
    pub run_id: Option<String>,
    pub cycle: Option<u64>,
    pub task_id: Option<String>,
    pub lease_id: Option<String>,
    pub reason: &'static str,
    pub request_id: Option<String>,
    pub task_revision: Option<String>,
    pub attempt_id: Option<String>,
    pub consultation_outcome: Value,
    /// Unattributed physical evidence retained when a join is rejected.
    pub calls: Vec<GoalCall>,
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
    pub task_revision: Value,
    pub consultations: Vec<GoalConsultation>,
}

#[derive(Debug)]
pub struct GoalConsultation {
    pub request_id: String,
    pub task_revision: Value,
    pub revision_verified: bool,
    pub classification: &'static str,
    pub outcome: Value,
    pub call_ids: Vec<String>,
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
        run_id: None,
        cycle: None,
        task_id: None,
        lease_id: None,
        reason,
        request_id: None,
        task_revision: None,
        attempt_id: None,
        consultation_outcome: Value::Null,
        calls: Vec::new(),
    });
}

fn is_consultation_reservation(row: &Value) -> bool {
    value::text(row, "kind") != "consult-observation"
        && value::text(row, "tool") != "agent-call"
        && row.get("fingerprint").is_some()
        && row.get("request_id").is_some()
}

/// Extend the projection with durable consultation observations and attempts.
/// Rows without a recorded operation binding remain coverage gaps.
pub fn goal_projection_with_consultations(
    owner: &str,
    progress: &[Value],
    artifacts: &[Value],
    intents: &[physical::Intent],
    usage: &usage::Projection,
    consultations: &[Value],
    interrupted: &AtomicBool,
) -> Result<GoalProjection> {
    let mut projection = goal_projection(owner, progress, artifacts, intents, usage, interrupted)?;
    let mut seen = BTreeSet::new();
    let mut ordered: Vec<_> = consultations.iter().collect();
    ordered.sort_by_key(|row| value::text(row, "tool") == "agent-call");
    for row in ordered {
        crate::checkpoint(interrupted)?;
        let observation = value::text(row, "kind") == "consult-observation";
        let attempt = value::text(row, "tool") == "agent-call"
            && value::text(&row["refs"], "consultation_kind") == "automatic";
        let reservation = is_consultation_reservation(row);
        if !observation && !attempt && !reservation {
            continue;
        }
        let request = if attempt {
            value::text(&row["refs"], "consultation_request_id")
        } else {
            value::text(row, "request_id")
        };
        if attempt
            && consultations.iter().any(|candidate| {
                is_consultation_reservation(candidate)
                    && !request.is_empty()
                    && value::text(candidate, "request_id") == request
                    && !value::text(row, "attempt_id").is_empty()
                    && value::text(&candidate["result"], "attempt_id")
                        == value::text(row, "attempt_id")
            })
        {
            continue;
        }
        let key = if request.is_empty() {
            row.to_string()
        } else {
            request.to_owned()
        };
        if !seen.insert((observation, attempt, key)) {
            continue;
        }
        let task = value::text(row, "task_id");
        let revision = if attempt {
            value::text(&row["refs"], "consultation_task_sha256")
        } else if observation {
            value::text(row, "task_revision")
        } else {
            value::text(row, "task_sha256")
        };
        let attempt_id = if reservation {
            value::text(&row["result"], "attempt_id")
        } else {
            value::text(row, "attempt_id")
        };
        let lease = value::text(row, "lease_id");
        let op = (!attempt)
            .then(|| row["operation_id"].as_str().filter(|id| !id.is_empty()))
            .flatten();
        let matching = op.and_then(|id| {
            projection
                .operations
                .iter()
                .position(|o| o.operation_id == id)
        });
        let reason = if attempt
            && !request.is_empty()
            && consultations.iter().any(|candidate| {
                is_consultation_reservation(candidate)
                    && value::text(candidate, "request_id") == request
            }) {
            Some("consultation attempt not settled into its reservation")
        } else if op.is_none() {
            Some("consultation has no recorded operation identity")
        } else if let Some(index) = matching {
            let operation = &projection.operations[index];
            if operation.task_id != task {
                Some("consultation task does not match operation")
            } else if operation.lease_id != lease {
                Some("consultation lease does not match operation")
            } else if row["lease_epoch"].as_u64().is_some()
                && row["lease_epoch"] != operation.lease_epoch
            {
                Some("consultation task revision does not match operation")
            } else if request.is_empty() {
                Some("consultation has no request identity")
            } else {
                None
            }
        } else {
            Some("consultation operation is not an owner operation")
        };
        if let Some(reason) = reason {
            gap(&mut projection.gaps, op, None, reason);
            let g = projection.gaps.last_mut().unwrap();
            g.request_id = (!request.is_empty()).then(|| request.to_owned());
            g.task_id = (!task.is_empty()).then(|| task.to_owned());
            g.lease_id = (!lease.is_empty()).then(|| lease.to_owned());
            g.task_revision = (!revision.is_empty()).then(|| revision.to_owned());
            g.attempt_id = (!attempt_id.is_empty()).then(|| attempt_id.to_owned());
            g.consultation_outcome = if reservation && !row["result"].is_null() {
                selected(&row["result"], &["attempt_id", "settled_at", "code"])
            } else if attempt {
                row["state"].clone()
            } else {
                Value::Null
            };
            continue;
        }
        let operation = &mut projection.operations[matching.unwrap()];
        let call_ids: Vec<String> = operation
            .calls
            .iter()
            .filter(|c| {
                !attempt_id.is_empty() && c.identity.attempt_id.as_deref() == Some(attempt_id)
            })
            .map(|c| c.identity.call_id.clone())
            .collect();
        operation.consultations.push(GoalConsultation {
            request_id: request.into(),
            task_revision: if revision.is_empty() {
                Value::Null
            } else {
                json!(revision)
            },
            revision_verified: row["lease_epoch"].as_u64().is_some(),
            classification: if observation && row["provider_calls"] == 0 {
                "zero-call observation"
            } else if (attempt || reservation) && !call_ids.is_empty() {
                "physical peer call"
            } else {
                "unknown"
            },
            outcome: if reservation && !row["result"].is_null() {
                selected(&row["result"], &["attempt_id", "settled_at", "code"])
            } else if attempt {
                row["state"].clone()
            } else {
                Value::Null
            },
            call_ids,
        });
    }
    Ok(projection)
}

fn rejected_calls(
    op: &str,
    id: Option<&str>,
    intents: &[physical::Intent],
    usage: &usage::Projection,
) -> Vec<GoalCall> {
    let matches = |identity: &usage::Identity| {
        identity.operation_id == op && id.is_none_or(|id| identity.call_id == id)
    };
    let mut calls: Vec<_> = usage
        .calls
        .iter()
        .filter(|c| matches(&c.receipt.identity))
        .map(|c| GoalCall {
            identity: c.receipt.identity.clone(),
            intent_phase: intents
                .iter()
                .find(|i| i.identity == c.receipt.identity)
                .map(|i| i.phase),
            receipt: Some(c.receipt.clone()),
            tokens: None,
            cost_microusd: None,
            conflict: true,
        })
        .collect();
    for i in intents.iter().filter(|i| matches(&i.identity)) {
        if !calls.iter().any(|c| c.identity == i.identity) {
            calls.push(GoalCall {
                identity: i.identity.clone(),
                intent_phase: Some(i.phase),
                receipt: None,
                tokens: None,
                cost_microusd: None,
                conflict: true,
            });
        }
    }
    calls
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
    let mut cycle_events = Vec::new();
    for row in progress {
        crate::checkpoint(interrupted)?;
        let kind = value::text(row, "kind");
        if value::text(row, "owner_id") != owner
            && !(kind == "autopilot-cycle" && value::text(row, "contract_id") == owner)
        {
            continue;
        }
        if kind == "autopilot-planning"
            && !result
                .gaps
                .iter()
                .any(|g| g.reason == "planner progress has no operation identity")
        {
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
            let fields: &[&str] = if kind == "autopilot-cycle" {
                &["kind", "run_id", "cycle", "task_id", "lease_id"]
            } else if kind.starts_with("autopilot-candidate-consult-") {
                // Decision, peer reservation and settlement join the repair
                // writer's operation by these keys; the settlement names the
                // peer launcher's physical operation id, minted at launch.
                &[
                    "kind",
                    "decision",
                    "reason",
                    "repair_operation_id",
                    "request_id",
                    "peer_operation_id",
                    "grant_id",
                    "advice_sha256",
                    "provider_calls",
                ]
            } else {
                &[
                    "kind",
                    "phase",
                    "stage",
                    "exit",
                    "reason",
                    "outcome",
                    "operation_id",
                ]
            };
            if kind == "autopilot-cycle" {
                cycle_events.push(result.owner_events.len());
            }
            result.owner_events.push(selected(row, fields));
        }
    }
    for (row, event_index) in progress
        .iter()
        .filter(|row| {
            value::text(row, "kind") == "autopilot-cycle"
                && (value::text(row, "owner_id") == owner
                    || value::text(row, "contract_id") == owner)
        })
        .zip(cycle_events)
    {
        crate::checkpoint(interrupted)?;
        let same_task = |other: &Value| {
            ["run_id", "task_id"].iter().all(|key| {
                !value::text(row, key).is_empty()
                    && value::text(row, key) == value::text(other, key)
            })
        };
        let lease = value::text(row, "lease_id");
        let cycle_count = progress
            .iter()
            .filter(|other| {
                value::text(other, "kind") == "autopilot-cycle"
                    && (value::text(other, "owner_id") == owner
                        || value::text(other, "contract_id") == owner)
                    && same_task(other)
                    && (lease.is_empty()
                        || value::text(other, "lease_id").is_empty()
                        || value::text(other, "lease_id") == lease)
            })
            .count();
        let candidates: Vec<_> = grouped
            .iter()
            .filter(|(op, rows)| {
                owners.get(**op).is_some_and(|v| v.len() == 1)
                    && rows.iter().any(|other| {
                        value::text(other, "phase") == "intent"
                            && same_task(other)
                            && (lease.is_empty() || value::text(other, "lease_id") == lease)
                    })
            })
            .map(|(op, _)| *op)
            .collect();
        if cycle_count == 1 && candidates.len() == 1 {
            result.owner_events[event_index]["operation_id"] = json!(candidates[0]);
        } else {
            gap(
                &mut result.gaps,
                None,
                None,
                if cycle_count > 1 || candidates.len() > 1 {
                    "cycle attempt has ambiguous worker operation binding"
                } else {
                    "cycle attempt has no matching worker operation"
                },
            );
            let attempt = result.gaps.last_mut().unwrap();
            attempt.run_id = row["run_id"].as_str().map(str::to_owned);
            attempt.cycle = row["cycle"].as_u64();
            attempt.task_id = row["task_id"].as_str().map(str::to_owned);
            attempt.lease_id = row["lease_id"].as_str().map(str::to_owned);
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
            result.gaps.last_mut().unwrap().calls = rejected_calls(op, None, intents, usage);
            continue;
        }
        let Some(first) = rows.iter().find(|r| value::text(r, "phase") == "intent") else {
            gap(
                &mut result.gaps,
                Some(op),
                None,
                "worker operation lacks owner-bound intent",
            );
            result.gaps.last_mut().unwrap().calls = rejected_calls(op, None, intents, usage);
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
            result.gaps.last_mut().unwrap().calls = rejected_calls(op, None, intents, usage);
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
            task_revision: first["task_sha256"].clone(),
            consultations: Vec::new(),
        };
        for artifact in artifacts {
            if value::text(artifact, "kind") == "delegate"
                && value::text(artifact, "operation_id") == op
                && value::text(artifact, "task_id") == task
                && artifact["plan_binding"]["plan_id"] == first["plan_id"]
                && artifact["plan_binding"]["lease_id"] == first["lease_id"]
                && artifact["plan_binding"]["lease_epoch"] == first["lease_epoch"]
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
                result.gaps.last_mut().unwrap().calls =
                    rejected_calls(op, Some(id), intents, usage);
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
                    "physical call has no goal identity (no campaign binding)",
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
                if c.receipt.cleanup_complete != Some(true) {
                    gap(
                        &mut result.gaps,
                        Some(op),
                        Some(id),
                        "physical call cleanup is unsettled",
                    );
                }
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
                if c.cost_microusd.is_none() && !matches!(c.receipt.cost, usage::Cost::Subscription)
                {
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
    let unsettled: BTreeSet<_> = result
        .gaps
        .iter()
        .flat_map(|g| g.calls.iter())
        .filter_map(|c| {
            c.receipt
                .as_ref()
                .filter(|r| r.cleanup_complete != Some(true))
                .map(|r| (r.identity.operation_id.clone(), r.identity.call_id.clone()))
        })
        .collect();
    for (op, id) in unsettled {
        gap(
            &mut result.gaps,
            Some(&op),
            Some(&id),
            "physical call cleanup is unsettled",
        );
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
    fn stale_observation_epoch_is_a_gap() {
        let observation = json!({"schema":1,"kind":"consult-observation","request_id":"obs",
            "target":"local","reason":"local-evidence","plan_id":"plan","task_id":"task",
            "task_revision":"stored-hash","operation_id":"op","lease_id":"lease","lease_epoch":2,"provider_calls":0});
        let projection = goal_projection_with_consultations(
            "owner",
            &[worker("owner", "op", "intent", 0)],
            &[],
            &[],
            &usage::Projection::default(),
            &[observation],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(projection.operations[0].consultations.len(), 0);
        assert!(
            projection
                .gaps
                .iter()
                .any(|gap| gap.request_id.as_deref() == Some("obs")
                    && gap.reason == "consultation task revision does not match operation")
        );
    }

    #[test]
    fn observation_and_settled_reservation_with_same_request_are_preserved() {
        let observation = json!({"kind":"consult-observation", "request_id":"ask", "task_id":"task",
            "provider_calls":0, "operation_id":"op", "lease_id":"lease", "lease_epoch":1});
        let reservation = json!({"request_id":"ask", "fingerprint":"f", "task_id":"task",
            "operation_id":"op", "lease_id":"lease", "lease_epoch":1,
            "result":{"attempt_id":"att", "settled_at":1, "code":0}});
        let id = usage::Identity {
            call_id: "peer-call".into(),
            operation_id: "op".into(),
            provider: "claude".into(),
            task_id: Some("task".into()),
            attempt_id: Some("att".into()),
            ..Default::default()
        };
        for rows in [
            vec![observation.clone(), reservation.clone()],
            vec![reservation.clone(), observation.clone()],
        ] {
            let projection = goal_projection_with_consultations(
                "owner",
                &[worker("owner", "op", "intent", 0)],
                &[],
                &[intent(id.clone())],
                &usage::Projection::default(),
                &rows,
                &AtomicBool::new(false),
            )
            .unwrap();
            let mut entries: Vec<_> = projection.operations[0]
                .consultations
                .iter()
                .map(|c| (c.classification, c.call_ids.clone()))
                .collect();
            entries.sort();
            assert_eq!(
                entries,
                [
                    ("physical peer call", vec!["peer-call".to_string()]),
                    ("zero-call observation", vec![])
                ]
            );
        }
    }

    #[test]
    fn failed_settlement_explains_unabsorbed_attempt() {
        let reservation = json!({"request_id":"ask", "fingerprint":"f", "task_id":"task",
            "operation_id":"op", "lease_id":"lease", "result":{"attempt_id":"", "code":1}});
        let attempt = json!({"attempt_id":"att", "tool":"agent-call", "task_id":"task", "state":"failed",
            "refs":{"consultation_kind":"automatic", "consultation_request_id":"ask"}});
        let projection = goal_projection_with_consultations(
            "owner",
            &[worker("owner", "op", "intent", 0)],
            &[],
            &[],
            &usage::Projection::default(),
            &[reservation, attempt],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(
            projection
                .gaps
                .iter()
                .any(|gap| gap.attempt_id.as_deref() == Some("att")
                    && gap.reason == "consultation attempt not settled into its reservation")
        );
    }

    #[test]
    fn consultation_writer_shapes_join_and_deduplicate() {
        let stop = AtomicBool::new(false);
        let reservation = json!({"request_id":"ask", "fingerprint":"f", "root_attempt_id":null,
            "target":"claude:model", "task_id":"task", "plan_id":"plan", "task_sha256":"hash",
            "operation_id":"op", "lease_id":"lease", "lease_epoch":1,
            "result":{"attempt_id":"att", "settled_at":1, "code":0}});
        let attempt = json!({"attempt_id":"att", "provider":"claude", "tool":"agent-call",
            "task_id":"task", "state":"completed", "refs":{"consultation_kind":"automatic",
            "consultation_request_id":"ask", "consultation_plan_id":"plan", "consultation_task_sha256":"hash"}});
        let orphan = json!({"attempt_id":"other", "provider":"claude", "tool":"agent-call",
            "task_id":"task", "state":"completed", "refs":{"consultation_kind":"automatic",
            "consultation_request_id":"orphan"}});
        let observation = json!({"kind":"consult-observation", "request_id":"obs", "task_id":"task",
            "target":"codex", "provider_calls":0, "operation_id":"op", "lease_id":"lease"});
        let unbound = json!({"kind":"consult-observation", "request_id":"unbound", "target":"local", "provider_calls":0});
        for rows in [
            vec![attempt.clone(), reservation.clone()],
            vec![reservation.clone(), attempt.clone()],
        ] {
            let projection = goal_projection_with_consultations(
                "owner",
                &[worker("owner", "op", "intent", 0)],
                &[],
                &[],
                &usage::Projection::default(),
                &rows,
                &stop,
            )
            .unwrap();
            assert_eq!(projection.operations[0].consultations.len(), 1);
            assert!(projection.operations[0].consultations[0].revision_verified);
            assert!(!projection.gaps.iter().any(|gap| gap.request_id.is_some()));
        }
        let projection = goal_projection_with_consultations(
            "owner",
            &[worker("owner", "op", "intent", 0)],
            &[],
            &[],
            &usage::Projection::default(),
            &[
                orphan.clone(),
                orphan,
                observation,
                unbound.clone(),
                unbound,
            ],
            &stop,
        )
        .unwrap();
        assert_eq!(
            projection
                .gaps
                .iter()
                .filter(|gap| gap.request_id.is_some())
                .count(),
            2
        );
        let consultation = &projection.operations[0].consultations[0];
        assert!(!consultation.revision_verified);
        assert_eq!(consultation.classification, "zero-call observation");
    }

    #[test]
    fn consultation_rows_without_recorded_operation_remain_gaps() {
        let stop = AtomicBool::new(false);
        let observation = json!({"schema":1,"kind":"consult-observation","request_id":"obs",
            "target":"local","reason":"local-evidence","plan_id":"plan","task_id":"task",
            "task_revision":"hash","provider_calls":0});
        let reservation = json!({"request_id":"ask","fingerprint":"f","root_attempt_id":"root",
            "target":"claude:model","task_id":"task","plan_id":"plan","task_sha256":"hash","result":null});
        let projection = goal_projection_with_consultations(
            "owner",
            &[worker("owner", "op", "intent", 0)],
            &[],
            &[],
            &usage::Projection::default(),
            &[observation, reservation],
            &stop,
        )
        .unwrap();
        assert!(projection.operations[0].consultations.is_empty());
        assert_eq!(
            projection
                .gaps
                .iter()
                .filter(|g| g.reason == "consultation has no recorded operation identity")
                .count(),
            2
        );
    }

    #[test]
    fn consultation_attempts_use_recorded_physical_identity_and_reject_mismatches() {
        let stop = AtomicBool::new(false);
        let dir = std::env::temp_dir().join(crate::value::random("oms_consult_usage_").unwrap());
        std::fs::create_dir(&dir).unwrap();
        let id = usage::Identity {
            call_id: "peer-call".into(),
            operation_id: "op".into(),
            provider: "claude".into(),
            task_id: Some("task".into()),
            attempt_id: Some("att".into()),
            ..Default::default()
        };
        let mut receipt = usage::begin(&dir, id.clone(), None, &stop).unwrap();
        receipt.revision = 1;
        receipt.phase = usage::Phase::Final;
        receipt.usage.total_tokens = Some(17);
        usage::record(&dir, &receipt, &stop).unwrap();
        let usage = usage::load(&dir).unwrap();
        let attempt = json!({"request_id":"ask", "fingerprint":"f", "root_attempt_id":null, "target":"claude:model", "task_id":"task", "plan_id":"plan", "task_sha256":"stored-hash", "operation_id":"op", "lease_id":"lease", "result":{"attempt_id":"att", "settled_at":1, "code":0, "text":"answer"}});
        let mut wrong = attempt.clone();
        wrong["task_id"] = json!("wrong");
        wrong["request_id"] = json!("wrong");
        let mut wrong_lease = attempt.clone();
        wrong_lease["lease_id"] = json!("wrong");
        wrong_lease["request_id"] = json!("wrong-lease");
        let mut stale = attempt.clone();
        stale["task_sha256"] = json!("stale");
        stale["lease_epoch"] = json!(2);
        stale["request_id"] = json!("stale");
        let worker = worker("owner", "op", "intent", 0);
        let review =
            json!({"attempt_id":"review", "task_id":"task", "tool":"peer-review", "refs":{}});
        let projection = goal_projection_with_consultations(
            "owner",
            &[worker],
            &[],
            &[intent(id)],
            &usage,
            &[attempt.clone(), attempt, wrong, wrong_lease, stale, review],
            &stop,
        )
        .unwrap();
        let operation = &projection.operations[0];
        assert_eq!(operation.consultations.len(), 1);
        assert_eq!(
            operation.consultations[0].classification,
            "physical peer call"
        );
        assert_eq!(operation.consultations[0].call_ids, ["peer-call"]);
        assert_eq!(operation.calls[0].tokens, Some(17));
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason == "consultation lease does not match operation")
        );
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason == "consultation task does not match operation")
        );
        assert!(
            projection
                .gaps
                .iter()
                .any(|g| g.reason == "consultation task revision does not match operation")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn consultation_without_usage_retains_physical_call_and_settled_outcome() {
        let stop = AtomicBool::new(false);
        let id = usage::Identity {
            call_id: "missing-usage".into(),
            operation_id: "op".into(),
            provider: "claude".into(),
            task_id: Some("task".into()),
            attempt_id: Some("att".into()),
            ..Default::default()
        };
        let attempt = json!({"request_id":"ask", "fingerprint":"f", "root_attempt_id":null, "target":"claude:model", "task_id":"task", "plan_id":"plan", "task_sha256":"stored-hash", "operation_id":"op", "lease_id":"lease", "result":{"attempt_id":"att", "settled_at":1, "code":0, "text":"answer"}});
        let mut unsettled = attempt.clone();
        unsettled["request_id"] = json!("pending");
        unsettled["result"] = Value::Null;
        let projection = goal_projection_with_consultations(
            "owner",
            &[worker("owner", "op", "intent", 0)],
            &[],
            &[intent(id)],
            &usage::Projection::default(),
            &[attempt, unsettled],
            &stop,
        )
        .unwrap();
        let operation = &projection.operations[0];
        assert_eq!(operation.consultations[0].call_ids, ["missing-usage"]);
        assert_eq!(operation.consultations[0].outcome["code"], 0);
        assert_eq!(operation.calls[0].tokens, None);
        assert!(operation.calls[0].receipt.is_none());
        assert_eq!(operation.consultations[1].classification, "unknown");
        assert!(operation.consultations[1].outcome.is_null());
    }

    #[test]
    fn serial_cycles_require_unique_owner_operation_and_cycle() {
        let cycle = |task: &str, n: u64| {
            json!({"kind":"autopilot-cycle", "contract_id":"owner",
            "run_id":"run", "cycle":n, "task_id":task, "lease_id":""})
        };
        let call = |owner: &str, op: &str, task: &str| {
            let mut row = worker(owner, op, "intent", 0);
            row["task_id"] = json!(task);
            row
        };
        let progress = vec![
            cycle("matched", 1),
            call("owner", "matched-op", "matched"),
            cycle("missing", 2),
            cycle("retry", 3),
            call("owner", "retry-1", "retry"),
            cycle("retry", 4),
            call("owner", "retry-2", "retry"),
            cycle("duplicate", 5),
            cycle("duplicate", 5),
            call("owner", "dup-op", "duplicate"),
            cycle("foreign", 6),
            call("other", "foreign-op", "foreign"),
            cycle("multiple", 7),
            call("owner", "multi-1", "multiple"),
            call("owner", "multi-2", "multiple"),
        ];
        let result = goal_projection(
            "owner",
            &progress,
            &[],
            &[],
            &usage::Projection::default(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(
            result
                .owner_events
                .iter()
                .any(|e| e["task_id"] == "matched" && e["operation_id"] == "matched-op")
        );
        for task in ["missing", "foreign"] {
            assert!(
                result
                    .gaps
                    .iter()
                    .any(|g| g.task_id.as_deref() == Some(task)
                        && g.reason == "cycle attempt has no matching worker operation"
                        && g.lease_id.as_deref() == Some(""))
            );
        }
        for task in ["retry", "duplicate"] {
            assert_eq!(
                result
                    .gaps
                    .iter()
                    .filter(|g| g.task_id.as_deref() == Some(task)
                        && g.reason == "cycle attempt has ambiguous worker operation binding")
                    .count(),
                2
            );
            assert!(
                result
                    .owner_events
                    .iter()
                    .filter(|e| e["task_id"] == task)
                    .all(|e| e.get("operation_id").is_none())
            );
        }
        assert!(
            result
                .gaps
                .iter()
                .any(|g| g.task_id.as_deref() == Some("multiple")
                    && g.reason == "cycle attempt has ambiguous worker operation binding")
        );
    }

    #[test]
    fn cycle_attempts_preserve_owner_and_unmatched_bindings() {
        let stop = AtomicBool::new(false);
        let mut progress: Vec<_> = (0..105)
            .map(|n| {
                json!({"kind":"autopilot-cycle", "contract_id":"owner", "run_id":"run",
                "cycle":n, "task_id":format!("task{n}"), "lease_id":format!("lease{n}")})
            })
            .collect();
        progress.push(
            json!({"kind":"autopilot-cycle", "contract_id":"other", "run_id":"run",
            "cycle":999, "task_id":"foreign", "lease_id":"foreign"}),
        );
        let mut matched = worker("owner", "op", "intent", 0);
        matched["task_id"] = json!("task0");
        matched["lease_id"] = json!("lease0");
        progress.push(matched);
        let result = goal_projection(
            "owner",
            &progress,
            &[],
            &[],
            &usage::Projection::default(),
            &stop,
        )
        .unwrap();
        assert_eq!(result.owner_events.len(), 105);
        assert!(
            result
                .owner_events
                .iter()
                .any(|row| row["task_id"] == "task0" && row["operation_id"] == "op")
        );
        assert!(
            result
                .owner_events
                .iter()
                .any(|row| row["task_id"] == "task104" && row["lease_id"] == "lease104")
        );
        let gaps: Vec<_> = result
            .gaps
            .iter()
            .filter(|g| g.reason == "cycle attempt has no matching worker operation")
            .collect();
        assert_eq!(gaps.len(), 104);
        assert!(gaps.iter().any(|g| g.task_id.as_deref() == Some("task104")
            && g.lease_id.as_deref() == Some("lease104")
            && g.cycle == Some(104)));
    }

    #[test]
    fn legacy_bindings_and_owner_events_are_visible() {
        let stop = AtomicBool::new(false);
        let mut legacy = worker("owner", "old", "intent", 0);
        legacy.as_object_mut().unwrap().remove("operation_id");
        let progress = vec![
            legacy,
            worker("owner", "op", "intent", 0),
            json!({"kind":"autopilot-planning","owner_id":"owner"}),
            json!({"kind":"autopilot-planning","owner_id":"owner"}),
            json!({"kind":"autopilot-hold","owner_id":"owner","reason":"limit"}),
            json!({"kind":"autopilot-candidate-consult-reserved","owner_id":"owner",
                "repair_operation_id":"op","request_id":"mwc_1","peer_operation_id":null,
                "grant_id":"grant","provider_calls":0,"prompt_sha256":"p"}),
            json!({"kind":"autopilot-candidate-consult-settled","owner_id":"owner",
                "repair_operation_id":"op","request_id":"mwc_1","peer_operation_id":"op_peer",
                "decision":"answered","advice_sha256":"a"}),
        ];
        let artifacts = vec![
            json!({"kind":"delegate","operation_id":"op","task_id":"task"}),
            json!({"kind":"delegate","operation_id":"op","task_id":"task","plan_binding":{"plan_id":"plan","lease_id":"lease","lease_epoch":2}}),
        ];
        let result = goal_projection(
            "owner",
            &progress,
            &artifacts,
            &[],
            &usage::Projection::default(),
            &stop,
        )
        .unwrap();
        assert!(result.operations[0].outcomes.is_empty());
        assert!(
            result
                .gaps
                .iter()
                .any(|g| g.reason == "worker progress has no operation identity")
        );
        assert!(result.gaps.iter().any(
            |g| g.reason == "candidate or delegate outcome is unavailable for the exact lease"
        ));
        assert_eq!(
            result
                .gaps
                .iter()
                .filter(|g| g.reason == "planner progress has no operation identity")
                .count(),
            1
        );
        assert!(
            result
                .owner_events
                .iter()
                .any(|e| e["kind"] == "autopilot-hold" && e["reason"] == "limit")
        );
        // The peer reservation and its settlement carry their join keys to
        // the repair writer's operation.
        let consult: Vec<_> = result
            .owner_events
            .iter()
            .filter(|e| e["repair_operation_id"] == "op")
            .collect();
        assert_eq!(consult.len(), 2);
        assert!(consult[0]["peer_operation_id"].is_null());
        assert_eq!(consult[1]["peer_operation_id"], "op_peer");
        assert_eq!(consult[1]["decision"], "answered");
        assert_eq!(result.owner_events.len(), 5);
    }

    #[test]
    fn call_cleanup_fallback_and_reconciliation_are_per_call() {
        let stop = AtomicBool::new(false);
        let dir = std::env::temp_dir().join(crate::value::random("oms_goal_usage_").unwrap());
        std::fs::create_dir(&dir).unwrap();
        let mut intents = Vec::new();
        for (n, cleanup) in [(0, None), (1, Some(false)), (2, Some(true))] {
            let id = usage::Identity {
                call_id: format!("call{n}"),
                operation_id: "op".into(),
                provider: "codex".into(),
                task_id: Some("task".into()),
                ..Default::default()
            };
            let mut receipt = usage::begin(&dir, id.clone(), None, &stop).unwrap();
            receipt.revision = 1;
            receipt.phase = usage::Phase::Final;
            receipt.cleanup_complete = cleanup;
            receipt.usage.total_tokens = Some(10);
            receipt.cost = usage::Cost::Subscription;
            usage::record(&dir, &receipt, &stop).unwrap();
            let mut i = intent(id);
            i.usage_ordinal = Some(receipt.ordinal);
            if n == 1 {
                i.phase = physical::Phase::Reserved;
            }
            if n == 2 {
                i.usage_ordinal = Some(receipt.ordinal + 1);
            }
            intents.push(i);
        }
        let mut usage = usage::load(&dir).unwrap();
        usage.calls[2].conflict = true;
        let result = goal_projection(
            "owner",
            &[worker("owner", "op", "intent", 0)],
            &[],
            &intents,
            &usage,
            &stop,
        )
        .unwrap();
        assert_eq!(result.operations[0].calls.len(), 3);
        for id in ["call0", "call1"] {
            assert!(result.gaps.iter().any(|g| g.call_id.as_deref() == Some(id)
                && g.reason == "physical call cleanup is unsettled"));
        }
        assert!(
            !result
                .gaps
                .iter()
                .any(|g| g.call_id.as_deref() == Some("call2")
                    && g.reason == "physical call cleanup is unsettled")
        );
        for id in ["call1", "call2"] {
            assert!(
                result.gaps.iter().any(
                    |g| g.call_id.as_deref() == Some(id) && g.reason.contains("not reconciled")
                )
            );
        }
        assert!(result.operations[0].calls[2].conflict);
        assert_eq!(result.operations[0].calls[2].tokens, None);
        assert!(
            !result
                .gaps
                .iter()
                .any(|g| g.reason == "per-call monetary cost unknown or not priced")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn conflicting_call_ids_and_receipt_identity_stay_visible() {
        let stop = AtomicBool::new(false);
        let dir = std::env::temp_dir().join(crate::value::random("oms_goal_usage_").unwrap());
        std::fs::create_dir(&dir).unwrap();
        let id = usage::Identity {
            call_id: "shared".into(),
            operation_id: "op1".into(),
            provider: "codex".into(),
            task_id: Some("wrong".into()),
            ..Default::default()
        };
        let receipt = usage::begin(&dir, id.clone(), None, &stop).unwrap();
        let usage = usage::load(&dir).unwrap();
        let mut other = id;
        other.operation_id = "op2".into();
        other.task_id = Some("task".into());
        let result = goal_projection(
            "owner",
            &[
                worker("owner", "op1", "intent", 0),
                worker("owner", "op2", "intent", 0),
            ],
            &[],
            &[intent(other)],
            &usage,
            &stop,
        )
        .unwrap();
        for op in ["op1", "op2"] {
            let gap = result
                .gaps
                .iter()
                .find(|g| {
                    g.operation_id.as_deref() == Some(op)
                        && g.reason == "conflicting physical call identity"
                })
                .unwrap();
            assert!(!gap.calls.is_empty());
        }
        assert_eq!(receipt.identity.task_id.as_deref(), Some("wrong"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cumulative_parent_and_child_use_projected_deltas_once() {
        let stop = AtomicBool::new(false);
        let dir = std::env::temp_dir().join(crate::value::random("oms_goal_usage_").unwrap());
        std::fs::create_dir(&dir).unwrap();
        let cumulative = usage::Cumulative {
            session_id: "session".into(),
            baseline_unknown: false,
        };
        let mut intents = Vec::new();
        for (name, total) in [("parent", 10), ("child", 17)] {
            let id = usage::Identity {
                call_id: name.into(),
                operation_id: "op".into(),
                provider: "codex".into(),
                task_id: Some("task".into()),
                ..Default::default()
            };
            let mut receipt =
                usage::begin(&dir, id.clone(), Some(cumulative.clone()), &stop).unwrap();
            receipt.revision = 1;
            receipt.phase = usage::Phase::Final;
            receipt.usage.total_tokens = Some(total);
            receipt.cleanup_complete = Some(true);
            usage::record(&dir, &receipt, &stop).unwrap();
            let mut i = intent(id);
            i.usage_ordinal = Some(receipt.ordinal);
            i.cumulative = Some(cumulative.clone());
            intents.push(i);
        }
        let usage = usage::load(&dir).unwrap();
        let result = goal_projection(
            "owner",
            &[worker("owner", "op", "intent", 0)],
            &[],
            &intents,
            &usage,
            &stop,
        )
        .unwrap();
        let calls = &result.operations[0].calls;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls.iter().map(|c| c.tokens.unwrap()).sum::<u64>(), 17);
        assert_eq!(
            calls
                .iter()
                .find(|c| c.identity.call_id == "child")
                .unwrap()
                .tokens,
            Some(7)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejected_operations_keep_call_evidence() {
        let stop = AtomicBool::new(false);
        let dir = std::env::temp_dir().join(crate::value::random("oms_goal_usage_").unwrap());
        std::fs::create_dir(&dir).unwrap();
        let id = usage::Identity {
            call_id: "hidden".into(),
            operation_id: "op".into(),
            provider: "codex".into(),
            task_id: Some("task".into()),
            ..Default::default()
        };
        let mut receipt = usage::begin(&dir, id, None, &stop).unwrap();
        receipt.revision = 1;
        receipt.phase = usage::Phase::Final;
        receipt.cost = usage::Cost::Unpriced;
        usage::record(&dir, &receipt, &stop).unwrap();
        let mut unknown_id = receipt.identity.clone();
        unknown_id.call_id = "unknown".into();
        let mut unknown = usage::begin(&dir, unknown_id, None, &stop).unwrap();
        unknown.revision = 1;
        unknown.phase = usage::Phase::Final;
        unknown.cost = usage::Cost::Unknown;
        usage::record(&dir, &unknown, &stop).unwrap();
        let usage = usage::load(&dir).unwrap();
        for progress in [
            vec![worker("owner", "op", "returned", 1)],
            vec![
                worker("owner", "op", "intent", 1),
                worker("other", "op", "intent", 1),
            ],
            vec![worker("owner", "op", "intent", 1), {
                let mut row = worker("owner", "op", "returned", 1);
                row["run_id"] = json!("other");
                row
            }],
        ] {
            let projection = goal_projection("owner", &progress, &[], &[], &usage, &stop).unwrap();
            let gap = projection
                .gaps
                .iter()
                .find(|g| g.operation_id.as_deref() == Some("op") && !g.calls.is_empty())
                .unwrap();
            assert_eq!(gap.calls[0].identity.call_id, "hidden");
            assert_eq!(
                gap.calls[0].receipt.as_ref().unwrap().cost,
                usage::Cost::Unpriced
            );
            assert_eq!(gap.calls[1].identity.call_id, "unknown");
            assert_eq!(
                gap.calls[1].receipt.as_ref().unwrap().cost,
                usage::Cost::Unknown
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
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
            "plan_binding":{"plan_id":"plan","lease_id":"lease","lease_epoch":1}});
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
