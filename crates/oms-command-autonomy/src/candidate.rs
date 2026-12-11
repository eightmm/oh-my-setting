//! Durable pre-land review and the single seeded semantic repair.
use crate::cli::Args;
use crate::planning::{ProviderWall, invoke_provider};
use crate::storage::{Context, PROGRESS, RECEIPT};
use crate::{Error, Output, Result, checkpoint, require, runner, value};
use oms_command_plan::{
    Action, Request,
    candidate_review::{self as proof, CandidateBinding, Disposition, Phase},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::ffi::OsString;

const INDEX: &str = ".oms/artifacts/index.jsonl";
const REVIEW: &str = "autopilot-candidate-review-reserved";
const REPAIR: &str = "autopilot-candidate-repair-reserved";
const UNKNOWN: &str =
    "candidate dispatch outcome unknown; preserve custody and reconcile the reserved operation";
const CONSULT: &str = "autopilot-candidate-consult-request";
const CONSULT_KIND: &str = "managed-write-consult";
const CONSULT_RESERVED: &str = "autopilot-candidate-consult-reserved";
const CONSULT_SETTLED: &str = "autopilot-candidate-consult-settled";

pub(crate) struct Hold {
    pub reason: &'static str,
    pub error: Error,
}
impl From<Error> for Hold {
    fn from(error: Error) -> Self {
        Self {
            reason: if error.code == 130 {
                "parent-stopped"
            } else {
                "candidate-review-held"
            },
            error,
        }
    }
}
impl From<oms_command_plan::Error> for Hold {
    fn from(error: oms_command_plan::Error) -> Self {
        Error::from(error).into()
    }
}

pub(crate) fn spent(rows: &[Value], owner: &Value) -> u64 {
    rows.iter()
        .filter(|row| {
            row["owner_id"] == *owner && matches!(value::text(row, "kind"), REVIEW | REPAIR)
        })
        .map(|row| {
            row["budget_units"]
                .as_u64()
                .filter(|units| (1..=2).contains(units))
                .unwrap_or(10)
        })
        .sum()
}

fn receipt(ctx: &Context<'_>) -> Result<Value> {
    let row = value::parse(&ctx.store.read(RECEIPT, 64 * 1024)?)?;
    crate::receipt::live(ctx, &row)?;
    require(
        row["owner_id"] == ctx.owner_id
            && row["stage"] == "driving"
            && row["contract"]["candidate_review_version"] == proof::VERSION
            && row["contract"]["review_mode"] == "gate",
        "candidate review requires its live unattended owner",
    )?;
    Ok(row)
}

/// Reservations belong to one candidate identity: its lease plus the Plan
/// re-admission generation (absent for the original candidate).
fn same_candidate(intent: &Value, binding: &Value) -> bool {
    intent["binding"]["lease_id"] == binding["lease_id"]
        && intent["binding"]["candidate_generation"] == binding["candidate_generation"]
}

fn reservation<'a>(
    rows: &'a [Value],
    ctx: &Context<'_>,
    kind: &str,
    id: &str,
) -> impl Iterator<Item = &'a Value> {
    let owner = ctx.owner_id.clone();
    let kind = kind.to_owned();
    let id = id.to_owned();
    rows.iter().filter(move |row| {
        row["kind"] == kind && row["owner_id"] == owner && row["binding"]["task_id"] == id
    })
}

fn reserve(
    ctx: &Context<'_>,
    receipt: &Value,
    binding: &Value,
    mut row: Value,
) -> std::result::Result<Value, Hold> {
    let _lock = ctx.lock(PROGRESS)?;
    let units = row["budget_units"].as_u64().unwrap();
    require_budget(ctx, receipt, units)?;
    row["schema"] = 1.into();
    row["owner_id"] = ctx.owner_id.clone().into();
    row["run_id"] = ctx.run_id.clone().into();
    row["cycle"] = ctx.cycle.into();
    row["operation_id"] = value::random("op_")?.into();
    row["binding"] = binding.clone();
    row["ts"] = value::now().into();
    ctx.append(PROGRESS, &row)?;
    Ok(row)
}

fn require_budget(ctx: &Context<'_>, receipt: &Value, units: u64) -> std::result::Result<(), Hold> {
    if crate::goal::spent_attempts(ctx)?.saturating_add(units)
        > receipt["contract"]["max_cycles"].as_u64().unwrap_or(0)
    {
        return Err(Hold {
            reason: "candidate-budget-exhausted",
            error: Error::new(3, "candidate review or repair lifetime budget exhausted"),
        });
    }
    Ok(())
}

fn guard(ctx: &Context<'_>, base: &str, reference: &str) -> Result<()> {
    checkpoint(ctx.interrupted)?;
    let row = value::parse(&ctx.store.read(RECEIPT, 64 * 1024)?)?;
    if crate::goal::candidate_cancelled(
        &ctx.plan_value()?,
        Some(&crate::receipt::contract_digest(&row)),
    ) {
        return Err(Error::new(
            130,
            "candidate task was cancelled; preserve its reservations",
        ));
    }
    ctx.clean()?;
    require(
        ctx.git(&["rev-parse", "HEAD"])? == base
            && ctx.git(&["symbolic-ref", "--quiet", "HEAD"])? == reference,
        "candidate review base or work ref moved",
    )
}

fn reviewer_routes(
    ctx: &Context<'_>,
    row: &Value,
    binding: &Value,
    minimum: usize,
) -> Result<Vec<Value>> {
    let preferred = value::text(&row["providers"], "reviewer");
    let writer = proof::model_family(
        value::text(binding, "writer_provider"),
        value::text(binding, "writer_model"),
    )
    .ok_or_else(|| Error::new(3, "candidate writer family is unknown"))?;
    let mut families = BTreeSet::from([writer]);
    let mut seats = Vec::new();
    for provider in std::iter::once(preferred).chain(
        ["codex", "claude", "antigravity"]
            .into_iter()
            .filter(|p| *p != preferred && *p != value::text(binding, "writer_provider")),
    ) {
        let mut requested = if provider == preferred {
            row["routing"]["reviewer"].clone()
        } else {
            json!({"reasoning_effort":"auto"})
        };
        requested["provider"] = provider.into();
        checkpoint(ctx.interrupted)?;
        let route =
            match ctx
                .services
                .resolve_route(&ctx.repo, &requested, "reviewer", ctx.interrupted)
            {
                Ok(route) => route,
                Err(error) if error.code == 130 => return Err(error),
                Err(_) => {
                    checkpoint(ctx.interrupted)?;
                    continue;
                }
            };
        if route.provider != provider
            || crate::verify::model(&route.primary).is_err()
            || crate::verify::effort(&route.effort).is_err()
            || !proof::model_family(&route.provider, &route.primary)
                .is_some_and(|family| families.insert(family))
        {
            continue;
        }
        seats.push(json!({"provider":provider,"model":route.primary,"effort":route.effort}));
        if seats.len() == minimum {
            return Ok(seats);
        }
    }
    Err(Error::new(
        3,
        "candidate lacks the required independent reviewer routes",
    ))
}

fn dispatch_review(
    ctx: &Context<'_>,
    candidate: &CandidateBinding,
    intent: &Value,
) -> Result<Output> {
    let seats = intent["seats"].as_array().unwrap();
    let providers = seats
        .iter()
        .map(|seat| {
            format!(
                "{}:effort={}:model={}",
                value::text(seat, "provider"),
                value::text(seat, "effort"),
                value::text(seat, "model")
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let binding = candidate.evidence();
    let args: Vec<OsString> = [
        "--repo", ctx.state.to_str().ok_or_else(|| Error::new(2, "candidate state path must be UTF-8"))?,
        "--gate", "--verify", candidate.verifier(),
        "--candidate-patch", binding.get("patch").text("path"),
        "--candidate-sha256", binding.get("patch").text("sha256"),
        "--candidate-base", binding.text("base_sha"),
        "--task-id", binding.text("task_id"),
        "--providers", &providers,
        "--prompt", "Review the frozen Plan task and candidate diff for blocking defects. For GATE: fail, include a fenced findings block (opened by three backticks and findings) with one JSON object per line. Each blocking finding must name file (repository-relative), line (positive integer), severity (blocking), summary, and quote (the exact full source line from the candidate). End with exactly GATE: pass or GATE: fail.",
    ].into_iter().map(OsString::from).collect();
    let wall = match intent["timeout_seconds"].as_u64() {
        Some(seconds) => ProviderWall::Pinned(std::time::Duration::from_secs(seconds)),
        None => ProviderWall::Unpinned,
    };
    invoke_provider(
        ctx,
        "peer-review",
        args,
        wall,
        vec![
            (
                "OMS_OPERATION_ID".into(),
                value::text(intent, "operation_id").into(),
            ),
            ("OMS_RUN_ID".into(), value::text(intent, "run_id").into()),
            (
                "OMS_CANDIDATE_BINDING_SHA256".into(),
                oms_command_plan::json::hash(binding)?.into(),
            ),
            (
                "OMS_CANDIDATE_EXPECTED_REF".into(),
                value::text(intent, "head_ref").into(),
            ),
        ],
    )
}

fn checked_review(
    ctx: &Context<'_>,
    candidate: &CandidateBinding,
    intent: &Value,
    phase: Phase,
) -> Result<proof::CheckedCandidateReview> {
    let op = value::text(intent, "operation_id");
    let (checked, document) = proof::checked_operation(&ctx.plan()?, candidate, op, phase)?;
    if matches!(
        checked.disposition,
        Disposition::Pass | Disposition::BlockingFail
    ) {
        check_settled_seats(ctx, candidate, intent, &document, true)?;
    }
    Ok(checked)
}

fn check_settled_seats(
    ctx: &Context<'_>,
    candidate: &CandidateBinding,
    intent: &Value,
    document: &oms_command_plan::json::Value,
    complete: bool,
) -> Result<()> {
    let op = value::text(intent, "operation_id");
    let id = candidate.evidence().text("task_id");
    let manifest = document.get("required_seats").array()?;
    let seats = intent["seats"]
        .as_array()
        .ok_or_else(|| Error::new(3, "missing required review routes"))?;
    let index = ctx.rows(INDEX)?;
    let calls = runner::operation_calls(ctx, id, op)?.ok_or_else(|| Error::new(3, UNKNOWN))?;
    let executions = manifest
        .iter()
        .filter(|seat| seat.get("execution").object().is_ok())
        .count();
    require(
        manifest.len() <= seats.len()
            && seats.len() == candidate.minimum_seats()
            && intent["budget_units"] == seats.len()
            && calls.len() == executions
            && (!complete || executions == seats.len()),
        "candidate outcome does not join its reserved physical seat count",
    )?;
    let mut attempts = BTreeSet::new();
    for (seat, reserved) in manifest.iter().zip(seats) {
        require(
            reserved["provider"] == seat.text("provider")
                && reserved["model"] == seat.text("model"),
            "candidate outcome does not match its reserved review route",
        )?;
        let execution = seat.get("execution");
        if execution == &oms_command_plan::json::Value::Null {
            continue;
        }
        require(
            execution.get("cleanup_complete").truth(),
            "candidate seat cleanup is unconfirmed",
        )?;
        let artifact = execution.get("artifact");
        let indexed = index
            .iter()
            .find(|row| row["kind"] == "review" && row["artifact"] == artifact.text("path"))
            .ok_or_else(|| Error::new(3, UNKNOWN))?;
        let attempt = value::text(indexed, "attempt_id");
        require(
            value::id(attempt, 160)
                && attempts.insert(attempt)
                && indexed["operation_id"] == op
                && calls
                    .iter()
                    .filter(|call| {
                        call.attempt_id.as_deref() == Some(attempt)
                            && call.provider == seat.text("provider")
                            && call.selected_model.as_deref() == Some(seat.text("model"))
                            && call.account.as_deref().unwrap_or("default")
                                == if seat.text("account").is_empty() {
                                    "default"
                                } else {
                                    seat.text("account")
                                }
                            && call.run_id.as_deref() == intent["run_id"].as_str()
                    })
                    .count()
                    == 1,
            "candidate reviewer source does not join its reserved physical route",
        )?;
    }
    Ok(())
}

fn require_settled_review(
    ctx: &Context<'_>,
    candidate: &CandidateBinding,
    intent: &Value,
) -> Result<()> {
    let (checked, document) = proof::checked_operation(
        &ctx.plan()?,
        candidate,
        value::text(intent, "operation_id"),
        Phase::AcceptedReplay,
    )?;
    require(
        checked.disposition != Disposition::Cancelled
            && document.get("verifier").get("cleanup_complete").truth(),
        "candidate review reservation has no settled custody evidence",
    )?;
    check_settled_seats(
        ctx,
        candidate,
        intent,
        &document,
        checked.disposition != Disposition::Inconclusive,
    )
}

fn closed_review(ctx: &Context<'_>, task: &Value, intent: &Value, rows: &[Value]) -> Result<()> {
    let binding = &intent["binding"];
    let id = value::text(binding, "task_id");
    require(
        task["plan_id"] == binding["plan_id"] && binding["owner_id"] == ctx.owner_id,
        format!("{UNKNOWN}: candidate reservation Plan or owner changed"),
    )?;
    let plan = ctx.plan()?;
    let snapshot = plan.load()?;
    let current = snapshot.task(id)?;
    let history = current.get("history").array().unwrap_or_default();
    let mut terminal = Some(intent);
    let mut unreconciled_repair = None;
    let mut repairs = reservation(rows, ctx, REPAIR, id)
        .filter(|repair| repair["review_operation_id"] == intent["operation_id"]);
    if let Some(repair) = repairs.next() {
        require(
            repairs.next().is_none(),
            "candidate has ambiguous repair reservations",
        )?;
        let original = check_repair_review(ctx, repair, rows)?;
        require_settled_review(ctx, &original, intent)?;
        let archived = history.iter().find_map(|entry| {
            (entry.text("kind") == "candidate-repair-blocked")
                .then(|| value::from_plan(entry).ok())
                .flatten()
                .filter(|entry| {
                    entry["owner_id"] == binding["owner_id"]
                        && entry["lease_id"] == binding["lease_id"]
                        && entry["lease_epoch"] == binding["lease_epoch"]
                        && entry["repair_feedback_sha256"] == repair["finding"]["sha256"]
                })
        });
        let current_blocked = task["state"] == "blocked"
            && task["lease_id"] == binding["lease_id"]
            && task["autopilot_owner_id"] == binding["owner_id"]
            && task["repair_feedback_sha256"] == repair["finding"]["sha256"];
        if archived
            .as_ref()
            .or(current_blocked.then_some(task))
            .is_some_and(|failure| {
                runner::concluded_seed_failure(
                    ctx,
                    failure,
                    value::text(binding, "lease_id"),
                    value::text(repair, "operation_id"),
                )
            })
        {
            return Ok(());
        }
        terminal = reservation(rows, ctx, REVIEW, id)
            .find(|review| review["binding"]["operation_id"] == repair["operation_id"]);
        if terminal.is_none() {
            unreconciled_repair = Some(repair);
        }
    }
    let binding = terminal.map_or(binding, |review| &review["binding"]);
    if task["state"] == "landing" && task["lease_id"] == binding["lease_id"] {
        return Err(Error::new(
            3,
            "candidate landing still holds custody; reconcile its exact landing intent",
        ));
    }
    let mut closures = history.iter().filter(|entry| {
        entry.text("kind") == "candidate-review-closed"
            && ["task_sha256", "owner_id", "lease_id", "lease_epoch"]
                .iter()
                .all(|key| {
                    (unreconciled_repair.is_some() && *key == "task_sha256")
                        || value::from_plan(entry.get(key)).is_ok_and(|v| v == binding[key])
                })
    });
    let closure = closures
        .next()
        .ok_or_else(|| Error::new(3, "candidate reservation lacks an exact Plan closure"))?;
    let snapshot = closure.get("snapshot");
    let digest = snapshot.text("sha256");
    require(
        closures.next().is_none()
            && closure.text("task_sha256") == digest
            && (unreconciled_repair.is_some() || binding["task_sha256"] == digest)
            && snapshot.text("path")
                == format!("{}/{digest}.json", oms_command_plan::decision::CATALOG),
        "candidate Plan closure snapshot is ambiguous or substituted",
    )?;
    let frozen = ctx
        .store
        .read(snapshot.text("path"), oms_command_plan::storage::MAX_JSON)?;
    require(
        value::hash(&frozen) == digest,
        "candidate Plan closure snapshot bytes changed",
    )?;
    let candidate = proof::expected_frozen_candidate(
        &plan,
        value::text(binding, "plan_id"),
        &oms_command_plan::json::parse(&frozen)?,
        &value::plan(&binding["room"])?,
    )?;
    if let Some(repair) = unreconciled_repair {
        require(
            candidate.evidence().text("task_sha256") == digest,
            "closed candidate snapshot changed",
        )?;
        repaired_candidate(ctx, &candidate, repair, rows)?;
        Ok(proof::require_no_frozen_review_outcome(&plan, &candidate)?)
    } else {
        require(
            value::from_plan(candidate.evidence())? == *binding,
            "closed candidate reservation binding changed",
        )?;
        require_settled_review(ctx, &candidate, terminal.expect("settled review exists"))
    }
}

fn check_repair_review(
    ctx: &Context<'_>,
    repair: &Value,
    rows: &[Value],
) -> Result<CandidateBinding> {
    let old = &repair["binding"];
    let mut reviews = reservation(rows, ctx, REVIEW, value::text(old, "task_id"))
        .filter(|r| r["operation_id"] == repair["review_operation_id"]);
    let review = reviews
        .next()
        .ok_or_else(|| Error::new(3, "repair lacks its reserved blocking review"))?;
    require(
        reviews.next().is_none()
            && review["binding"] == *old
            && review["head_ref"] == repair["head_ref"],
        "repair review reservation differs from the approved candidate",
    )?;
    let plan = ctx.plan()?;
    let original = proof::expected_frozen_candidate(
        &plan,
        value::text(old, "plan_id"),
        &value::plan(&repair["frozen_task"])?,
        &value::plan(&old["room"])?,
    )?;
    require(
        value::from_plan(original.evidence())? == *old
            && checked_review(ctx, &original, review, Phase::AcceptedReplay)?.disposition
                == Disposition::BlockingFail,
        "repair no longer has the exact blocking review or physical seats",
    )?;
    Ok(original)
}

fn repaired_candidate(
    ctx: &Context<'_>,
    candidate: &CandidateBinding,
    repair: &Value,
    rows: &[Value],
) -> Result<()> {
    let original = check_repair_review(ctx, repair, rows)?;
    let digest = value::text(&repair["finding"], "sha256");
    require(
        value::digest(digest),
        "candidate repair feedback digest is invalid",
    )?;
    let feedback = ctx.store.read(
        format!("{}/{digest}", oms_command_plan::decision::CATALOG),
        64 * 1024,
    )?;
    require(
        value::hash(&feedback) == digest,
        "sealed candidate repair feedback changed",
    )?;
    proof::check_frozen_repair_finding(&ctx.plan()?, &original, &feedback)?;
    let binding = candidate.evidence();
    let old = &repair["binding"];
    let operation = value::text(repair, "operation_id");
    let calls = runner::operation_calls(ctx, binding.text("task_id"), operation)?
        .ok_or_else(|| Error::new(3, UNKNOWN))?;
    require(
        [
            "owner_id",
            "plan_id",
            "task_id",
            "lease_id",
            "lease_epoch",
            "base_sha",
            "scope_verifier_sha256",
        ]
        .iter()
        .all(|key| value::from_plan(binding.get(key)).is_ok_and(|field| field == old[key]))
            && binding.text("event_id") != value::text(old, "event_id")
            && binding.text("result_tree") != value::text(old, "result_tree")
            && binding.text("operation_id") == operation
            && candidate.frozen_task().get("repair_count").is_int(1)
            && calls.len() == 1
            && calls[0].attempt_id.as_deref() == Some(binding.text("attempt_id"))
            && calls[0].run_id.as_deref() == repair["run_id"].as_str()
            && calls[0].provider == value::text(&repair["route"], "provider")
            && calls[0].selected_model.as_deref() == repair["route"]["model"].as_str(),
        "seeded repair result does not join the exact reserved call, lease and new candidate",
    )
}

fn resume_repair(
    ctx: &Context<'_>,
    intent: &Value,
    selected: &Value,
    reference: &str,
    output: &mut Output,
) -> Result<()> {
    let binding = &intent["binding"];
    let id = value::text(binding, "task_id");
    let base = value::text(binding, "base_sha");
    let operation = value::text(intent, "operation_id");
    guard(ctx, base, reference)?;
    let rows = ctx.rows(PROGRESS)?;
    require(
        intent["head_ref"] == reference
            && value::id(operation, 160)
            && !rows
                .iter()
                .any(|r| r["kind"] == "autopilot-worker-call" && r["operation_id"] == operation)
            && !ctx
                .rows(INDEX)?
                .iter()
                .any(|r| r["operation_id"] == operation)
            && runner::operation_calls(ctx, id, operation)?.is_some_and(|calls| calls.is_empty()),
        UNKNOWN,
    )?;
    let original = check_repair_review(ctx, intent, &rows)?;
    if consult_eligibility(ctx, intent, &original, selected, &rows)? {
        // The eligible decision row was appended after `rows` was read. Advice
        // reaches the repair only through the answered settlement row the
        // sealed repair loader joins to this reserved operation.
        managed_consult(ctx, intent, &original, &ctx.rows(PROGRESS)?)?;
    }
    let feedback = &intent["finding"];
    let digest = value::text(feedback, "sha256");
    if selected["state"] == "review" {
        require(
            selected["task_sha256"] == binding["task_sha256"],
            "candidate repair reservation is stale",
        )?;
        let repaired = ctx.action(
            &Request::new(Action::Repair)
                .with("id", id)
                .with("lease-id", value::text(binding, "lease_id"))
                .with("expected-task-sha256", value::text(binding, "task_sha256"))
                .with("artifact", value::text(feedback, "path"))
                .with("expected-repair-feedback-sha256", digest),
        )?;
        require(repaired.code == 0, "Plan did not approve candidate repair")?;
        output.append(repaired);
    }
    let approved = ctx.plan()?.check_candidate_repair_claim(
        &value::plan(binding)?,
        &value::plan(&intent["frozen_task"])?,
        digest,
    )?;
    guard(ctx, base, reference)?;
    let mut repair_context = Context::new(
        ctx.repo.clone(),
        ctx.state.clone(),
        ctx.services,
        ctx.interrupted,
    )?;
    repair_context.owner_id = ctx.owner_id.clone();
    repair_context.run_id = value::text(intent, "run_id").to_owned();
    repair_context.cycle = intent["cycle"].as_u64();
    repair_context.peer_wall = Some(match intent["timeout_seconds"].as_u64() {
        Some(seconds) => ProviderWall::Pinned(std::time::Duration::from_secs(seconds)),
        None => ProviderWall::Unpinned,
    });
    let mut args = Args::default();
    args.flags.insert("resume-repair".into());
    args.set("id", id);
    args.set("to", value::text(&intent["route"], "provider"));
    args.set("expected-task-sha256", approved);
    let repaired = runner::resume_repair_with_reservation(&repair_context, &args, Some(intent))?;
    let ok = repaired.code == 0;
    output.append(repaired);
    require(ok, "seeded candidate repair did not produce a fresh Review")
}

/// Facts the owner joins for a settled writer's one consultation request.
/// Each is proven from owner records, never from the request itself.
#[derive(Default)]
struct ConsultFacts {
    request_bound: bool,
    request_intact: bool,
    owner: bool,
    task: bool,
    lease: bool,
    revision: bool,
    operation: bool,
    writer: bool,
    calls: Option<usize>,
    attempt: bool,
    released: bool,
    authorized: bool,
    finding: bool,
}

/// The first unproven fact holds the request; `None` means eligible.
fn consult_hold(f: &ConsultFacts) -> Option<&'static str> {
    [
        (!f.request_bound, "request-unbound"),
        (!f.request_intact, "request-tampered"),
        (!f.owner, "wrong-owner"),
        (!f.task, "wrong-task"),
        (!f.lease, "wrong-lease"),
        (!f.revision, "stale-revision"),
        (!f.operation, "wrong-operation"),
        (!f.writer, "writer-route-unproven"),
        (f.calls.is_none(), "cleanup-unproven"),
        (f.calls == Some(0), "cleanup-missing"),
        (!f.attempt, "wrong-attempt"),
        (!f.released, "writer-custody-live"),
        (!f.authorized, "repair-unauthorized"),
        (!f.finding, "finding-unverified"),
    ]
    .into_iter()
    .find_map(|(held, reason)| held.then_some(reason))
}

/// The exact canonical request bytes the producer binds, or `None`.
fn consult_question(raw: &[u8]) -> Option<String> {
    let parsed: Value = serde_json::from_slice(raw).ok()?;
    let object = parsed.as_object()?;
    let question = object.get("question")?.as_str()?;
    let canonical = format!(
        "{{\"schema\":1,\"kind\":\"{CONSULT_KIND}\",\"question\":{}}}",
        serde_json::to_string(question).ok()?
    );
    (object.len() == 3
        && canonical.as_bytes() == raw
        && !question.trim().is_empty()
        && question.len() <= 2048
        && !question
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t'))
    .then(|| question.to_owned())
}

/// Package 1 of a managed write consultation: before the writer's return, the
/// owner records one typed decision for the settled original writer's request,
/// with zero provider calls. No request, or an `ignored` one from an owner that
/// is not a fixed serial writer, leaves the ordinary repair untouched; a held
/// request keeps the candidate and repair reservation. Replay recomputes every
/// join: a prior `eligible` row is reused only when the fresh decision is
/// eligible over the same bound request, binding, writer and repair, and a
/// prior `held` row stays held.
fn consult_eligibility(
    ctx: &Context<'_>,
    intent: &Value,
    original: &CandidateBinding,
    selected: &Value,
    rows: &[Value],
) -> Result<bool> {
    let binding = &intent["binding"];
    let repair_op = value::text(intent, "operation_id");
    let index = ctx.rows(INDEX)?;
    let mut matching = index
        .iter()
        .filter(|row| row["kind"] == "delegate" && row["event_id"] == binding["event_id"]);
    let row = matching.next();
    let ambiguous = matching.next().is_some();
    let Some((row, reference)) =
        row.and_then(|row| Some((row, &row["consult_request"])).filter(|(_, r)| !r.is_null()))
    else {
        return Ok(false);
    };
    let prior = rows.iter().rfind(|r| {
        r["kind"] == CONSULT
            && r["owner_id"] == ctx.owner_id.as_str()
            && r["repair_operation_id"] == repair_op
    });
    let held = |row: &Value| -> Result<bool> {
        if row["decision"] == "held" {
            Err(Error::new(
                3,
                format!(
                    "managed write consultation held: {}",
                    value::text(row, "reason")
                ),
            ))
        } else {
            Ok(row["decision"] == "eligible")
        }
    };
    if let Some(prior) = prior.filter(|prior| prior["decision"] == "held") {
        return held(prior);
    }
    let id = value::text(binding, "task_id");
    let lease = value::text(binding, "lease_id");
    let origin_op = value::text(binding, "operation_id");
    let origin_attempt = value::text(binding, "attempt_id");
    let path = value::text(reference, "path");
    let sha256 = value::text(reference, "sha256");
    let finding = &intent["finding"];
    let finding_sha256 = value::text(finding, "sha256");
    let receipt = receipt(ctx)?;
    // Mixed owners, parallel writers and automatic collaboration are not fixed
    // serial writers; Plan also books no same-lease repair for a mixed task.
    let serial_fixed = crate::mixed::frozen(&receipt)?.is_none()
        && receipt["contract"]["max_writers"].as_u64().unwrap_or(1) == 1
        && receipt["contract"]["collaboration"] != "auto";
    let mut facts = ConsultFacts::default();
    let reason = if serial_fixed {
        facts.request_bound = !ambiguous
            && value::plan(row)
                .and_then(|plan| Ok(oms_command_plan::json::hash(&plan)?))
                .is_ok_and(|digest| binding["index_sha256"] == digest.as_str())
            && row["attempt_id"] == binding["attempt_id"]
            && row["operation_id"] == binding["operation_id"];
        facts.request_intact = path.starts_with(".oms/artifacts/")
            && !path.split('/').any(|part| matches!(part, "" | "." | ".."))
            && value::digest(sha256)
            && ctx
                .store
                .read(path, 4096)
                .is_ok_and(|raw| value::hash(&raw) == sha256 && consult_question(&raw).is_some());
        facts.owner = binding["owner_id"] == ctx.owner_id.as_str()
            && intent["owner_id"] == ctx.owner_id.as_str();
        facts.task = selected["id"] == binding["task_id"] && row["task_id"] == binding["task_id"];
        facts.lease = selected["lease_id"] == binding["lease_id"]
            && selected["lease_epoch"] == binding["lease_epoch"]
            && row["plan_binding"]["lease_id"] == binding["lease_id"]
            && row["plan_binding"]["lease_epoch"] == binding["lease_epoch"];
        // Before Plan Repair the reviewed revision is current; after it, only
        // Plan's own claim on this exact sealed finding follows an earlier
        // eligible decision.
        facts.revision = value::from_plan(original.evidence()).is_ok_and(|c| c == *binding)
            && match value::text(selected, "state") {
                "review" => selected["task_sha256"] == binding["task_sha256"],
                "claimed" => {
                    prior.is_some_and(|prior| prior["decision"] == "eligible")
                        && selected["repair_count"] == 1
                        && selected["repair_feedback_sha256"] == finding_sha256
                }
                _ => false,
            };
        let writers: Vec<_> = rows
            .iter()
            .filter(|r| {
                r["kind"] == "autopilot-worker-call"
                    && r["phase"] == "intent"
                    && r["owner_id"] == ctx.owner_id.as_str()
                    && r["operation_id"] == binding["operation_id"]
            })
            .collect();
        facts.operation = value::id(origin_op, 160) && writers.len() == 1;
        facts.writer = writers.len() == 1
            && writers[0]["task_id"] == binding["task_id"]
            && writers[0]["lease_id"] == binding["lease_id"]
            && writers[0]["lease_epoch"] == binding["lease_epoch"]
            && writers[0]["route"]["provider"] == binding["writer_provider"]
            && writers[0]["route"]["model"] == binding["writer_model"]
            && intent["route"] == writers[0]["route"]
            && !original.patch().is_empty();
        let calls = runner::operation_calls(ctx, id, origin_op).ok().flatten();
        facts.calls = calls.as_ref().map(Vec::len);
        facts.attempt = calls.as_ref().is_some_and(|calls| {
            calls
                .iter()
                .all(|call| call.attempt_id.as_deref() == Some(origin_attempt))
        });
        facts.released = runner::writer_custody_released(ctx, id, lease);
        facts.authorized = value::digest(finding_sha256)
            && value::id(value::text(intent, "review_operation_id"), 160)
            && !original.frozen_task().get("repair_count").is_int(1);
        // The same sealed bytes Plan Repair will verify, checked first.
        facts.finding = value::digest(finding_sha256)
            && ctx
                .store
                .read(value::text(finding, "path"), 64 * 1024)
                .is_ok_and(|raw| {
                    value::hash(&raw) == finding_sha256
                        && ctx.plan().is_ok_and(|plan| {
                            proof::check_frozen_repair_finding(&plan, original, &raw).is_ok()
                        })
                });
        consult_hold(&facts)
    } else {
        None
    };
    let mut decision = json!({
        "schema":1,"kind":CONSULT,"owner_id":ctx.owner_id,"run_id":ctx.run_id,"cycle":ctx.cycle,
        "repair_operation_id":repair_op,
        "decision":if !serial_fixed { "ignored" } else if reason.is_some() { "held" } else { "eligible" },
        "reason":if serial_fixed { reason } else { Some("not-fixed-serial-writer") },
        "provider_calls":0,
        "request":{"path":path,"sha256":sha256},
        "binding":{
            "repository_sha256":binding["repository_sha256"],"owner_id":binding["owner_id"],
            "plan_id":binding["plan_id"],"task_id":binding["task_id"],
            "task_sha256":binding["task_sha256"],"lease_id":binding["lease_id"],
            "lease_epoch":binding["lease_epoch"],"origin_operation_id":origin_op,
            "origin_attempt_id":origin_attempt,"event_id":binding["event_id"],
            "index_sha256":binding["index_sha256"],"patch_sha256":binding["patch"]["sha256"],
            "result_tree":binding["result_tree"],
        },
        "writer":{"access":"write","provider":binding["writer_provider"],"model":binding["writer_model"]},
        "cleanup":{"calls":facts.calls,"terminal":facts.calls.is_some_and(|n| n > 0)},
        "repair":{
            "review_operation_id":intent["review_operation_id"],
            "finding_sha256":finding["sha256"],
        },
        "ts":value::now(),
    });
    let same = |prior: &Value| {
        [
            "decision", "reason", "request", "binding", "writer", "repair",
        ]
        .iter()
        .all(|key| prior[*key] == decision[*key])
    };
    if prior.is_some_and(|prior| prior["decision"] == "eligible" && !same(prior)) {
        // A changed join after an eligible decision never inherits it.
        let mut rebound = decision.clone();
        rebound["decision"] = "held".into();
        rebound["reason"] = reason.unwrap_or("decision-rebound").into();
        let _lock = ctx.lock(PROGRESS)?;
        ctx.append(PROGRESS, &rebound)?;
        return held(&rebound);
    }
    if prior.is_some_and(same) {
        return held(&decision);
    }
    if decision["decision"] == "eligible" {
        // The facts above read an earlier task snapshot. A new eligible row is
        // durable only while Plan's lock proves the reviewed candidate (task,
        // lease, epoch, Review state and expiry, digests) is still current.
        // Plan checks the deadline before the progress lock wait, so the
        // append checks it again on the task Plan just proved current.
        let published = proof::with_current_candidate(&ctx.plan()?, original, || {
            let _lock = ctx.lock(PROGRESS)?;
            if !review_live(original.frozen_task().text("updated")) {
                return Ok(false);
            }
            ctx.append(PROGRESS, &decision).map(|()| true)
        });
        match published {
            Ok(Ok(true)) => return held(&decision),
            Ok(Ok(false)) => {
                decision["decision"] = "held".into();
                decision["reason"] = "review-expired".into();
            }
            Ok(Err(error)) => return Err(error),
            // Only Plan's own stale-candidate refusal holds; lock contention
            // and interruption record nothing.
            Err(error) if error.code != 2 => return Err(error.into()),
            Err(_) => {
                checkpoint(ctx.interrupted)?;
                decision["decision"] = "held".into();
                decision["reason"] = "candidate-changed".into();
            }
        }
    }
    let _lock = ctx.lock(PROGRESS)?;
    ctx.append(PROGRESS, &decision)?;
    held(&decision)
}

/// Evidence the owner selects for the peer from the checked candidate: the
/// sealed finding's located summaries and the candidate patch's file stat and
/// leading excerpt, each bounded. The bytes derive only from sealed, digest-
/// checked records, so a replayed reservation rebuilds the identical prompt.
const EVIDENCE_BYTES: usize = 8 * 1024;

fn consult_evidence(ctx: &Context<'_>, intent: &Value, original: &CandidateBinding) -> String {
    let mut evidence = String::from("Sealed reviewer finding:\n");
    let finding = ctx
        .store
        .read(value::text(&intent["finding"], "path"), 64 * 1024)
        .ok()
        .and_then(|raw| value::parse(&raw).ok())
        .unwrap_or(Value::Null);
    for item in finding["findings"].as_array().into_iter().flatten().take(8) {
        let summary: String = value::text(item, "summary").chars().take(400).collect();
        evidence.push_str(&format!(
            "- {}:{} [{}] {}\n",
            value::text(item, "file"),
            item["line"],
            value::text(item, "severity"),
            summary
        ));
    }
    let patch = String::from_utf8_lossy(original.patch());
    evidence.push_str("\nCandidate diff stat:\n");
    let mut stat: Vec<(String, usize, usize)> = Vec::new();
    for line in patch.lines() {
        if let Some(path) = line.strip_prefix("+++ b/") {
            stat.push((path.to_owned(), 0, 0));
        } else if let Some(last) = stat.last_mut() {
            if line.starts_with('+') && !line.starts_with("+++") {
                last.1 += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                last.2 += 1;
            }
        }
    }
    for (path, added, removed) in stat.iter().take(32) {
        evidence.push_str(&format!("{path} +{added} -{removed}\n"));
    }
    evidence.push_str("\nCandidate diff excerpt:\n");
    let room = EVIDENCE_BYTES.saturating_sub(evidence.len());
    let mut cut = patch.len().min(room);
    while !patch.is_char_boundary(cut) {
        cut -= 1;
    }
    evidence.push_str(&patch[..cut]);
    if cut < patch.len() {
        evidence.push_str("\n[excerpt truncated]\n");
    }
    let mut end = evidence.len().min(EVIDENCE_BYTES + 64);
    while !evidence.is_char_boundary(end) {
        end -= 1;
    }
    evidence.truncate(end);
    evidence
}

/// Checks that decide, before any peer call is spent, whether the advice can
/// still reach its repair: the owner records live in this checkout, the repair
/// unit is reserved, the fresh Review fits the budget and has independent
/// routes, the original writer route resolves unchanged, and the outbound
/// prompt passes the scrubber. `Some(reason)` is a decline to ordinary repair.
/// Review capacity is checked, not reserved: the receipt's budget is spent
/// only by this owner, which holds the controller lock and runs the consult,
/// the already-reserved repair unit and its fresh Review serially, so nothing
/// can spend it between this check and that Review. Replay re-runs the check.
fn consult_preflight(
    ctx: &Context<'_>,
    intent: &Value,
    original: &CandidateBinding,
    rows: &[Value],
    prompt: &str,
) -> Result<Option<&'static str>> {
    let binding = &intent["binding"];
    if ctx.state.canonicalize().ok() != ctx.repo.canonicalize().ok() {
        return Ok(Some("owner-records-outside-checkout"));
    }
    let repair_op = value::text(intent, "operation_id");
    let reserved_repair = rows.iter().any(|r| {
        r["kind"] == REPAIR
            && r["owner_id"] == ctx.owner_id.as_str()
            && r["operation_id"] == repair_op
            && r["budget_units"] == 1
    });
    if !reserved_repair || intent["kind"] != REPAIR {
        return Ok(Some("repair-unreserved"));
    }
    let row = receipt(ctx)?;
    let minimum = original.minimum_seats();
    if require_budget(ctx, &row, minimum as u64).is_err() {
        return Ok(Some("review-budget-exhausted"));
    }
    match reviewer_routes(ctx, &row, binding, minimum) {
        Ok(_) => {}
        Err(error) if error.code == 130 => return Err(error),
        Err(_) => return Ok(Some("review-routes-unavailable")),
    }
    let task = runner::show(ctx, value::text(binding, "task_id"))?;
    match runner::reserved_route_current(ctx, &task, &intent["route"]) {
        Ok(true) => {}
        Ok(false) => return Ok(Some("writer-route-drift")),
        Err(error) if error.code == 130 => return Err(error),
        Err(_) => return Ok(Some("writer-route-unresolved")),
    }
    if oms_scrub::check_outbound(prompt.as_bytes()).is_err() {
        return Ok(Some("evidence-withheld"));
    }
    Ok(None)
}

/// Package 2: an eligible request gets at most one peer call, keyed by the
/// owner's repair operation and spent only through a capability this owner
/// mints for each service entry. A first decline settles before the owner's
/// reservation row. A replayed reservation re-runs the full preflight before
/// any call: a failure declines only when the recorded grant store shows the
/// request uncharged and settles as spent when it is charged. A lost outcome
/// whose charge the same store proves settles as spent and the repair goes on
/// unadvised; an unreadable, replaced or other store holds custody. Advice
/// reaches the repair only through the `answered` settlement row.
fn managed_consult(
    ctx: &Context<'_>,
    intent: &Value,
    original: &CandidateBinding,
    rows: &[Value],
) -> Result<Option<String>> {
    let binding = &intent["binding"];
    let repair_op = value::text(intent, "operation_id");
    let mine = |kind: &str| {
        rows.iter().rfind(|r| {
            r["kind"] == kind
                && r["owner_id"] == ctx.owner_id.as_str()
                && r["repair_operation_id"] == repair_op
        })
    };
    if let Some(settled) = mine(CONSULT_SETTLED) {
        return Ok(settled["advice_sha256"].as_str().map(str::to_owned));
    }
    let seed_sha256 = value::hash(original.patch());
    let settle = |decision: &str,
                  reason: Option<&str>,
                  advice: Option<&str>,
                  reserved: &Value,
                  peer_operation: &Value| {
        // The sealed repair loader admits advice only from an `answered` row
        // bound to this operation, task, lease, epoch and seed patch.
        let row = json!({
            "schema":1,"kind":CONSULT_SETTLED,"owner_id":ctx.owner_id,"run_id":ctx.run_id,
            "cycle":ctx.cycle,"repair_operation_id":repair_op,"decision":decision,"reason":reason,
            "advice_sha256":advice,"request_id":reserved["request_id"],
            "peer_operation_id":peer_operation,"grant_id":reserved["grant_id"],
            "grant_store":reserved["grant_store"],"task_id":binding["task_id"],
            "lease_id":binding["lease_id"],"lease_epoch":binding["lease_epoch"],
            "seed_sha256":seed_sha256,"ts":value::now(),
        });
        let _lock = ctx.lock(PROGRESS)?;
        ctx.append(PROGRESS, &row)
    };
    let unknown = || {
        Error::new(
            3,
            "managed write consultation outcome unknown; reconcile the reserved peer operation",
        )
    };
    let task = value::text(binding, "task_id");
    let request = ctx.store.read(
        value::text(
            &rows
                .iter()
                .rfind(|r| r["kind"] == CONSULT && r["repair_operation_id"] == repair_op)
                .map_or(Value::Null, |r| r["request"].clone()),
            "path",
        ),
        4096,
    )?;
    let question = consult_question(&request).ok_or_else(unknown)?;
    let prompt = format!(
        "A managed writer's candidate failed review and will be repaired once. Answer its question briefly; the reviewer finding and admission stay authoritative. You have read-only access to the checked base.\n\nWriter question:\n{question}\n\n{}",
        consult_evidence(ctx, intent, original)
    );
    let prompt_sha256 = value::hash(prompt.as_bytes());
    let grant_status = || -> Result<Value> {
        let status = crate::planning::invoke(
            ctx,
            "consult",
            vec!["--auto-status".into()],
            std::time::Duration::from_secs(30),
        )?;
        Ok(if status.code == 0 {
            value::parse(&status.stdout).unwrap_or(Value::Null)
        } else {
            Value::Null
        })
    };
    // Whether the recorded grant store shows this request charged; `None`
    // when the grant cannot be read, was replaced or is another store.
    let charged = |reserved: &Value| -> Result<Option<bool>> {
        let status = grant_status()?;
        if status["grant"] != reserved["grant_id"] || status["store"] != reserved["grant_store"] {
            return Ok(None);
        }
        Ok(status["requests"]
            .as_array()
            .map(|ids| ids.iter().any(|id| *id == reserved["request_id"])))
    };
    let reserved = if let Some(row) = mine(CONSULT_RESERVED) {
        // Replay: the call may not have started, so every pre-call check runs
        // again. A decline settles only when the recorded grant store proves
        // this request was never charged; a charged call whose advice can no
        // longer reach the repair settles as spent; otherwise it is unknown.
        if let Some(reason) = consult_preflight(ctx, intent, original, rows, &prompt)? {
            let decision = match charged(row)? {
                Some(false) => "declined",
                Some(true) => "spent",
                None => return Err(unknown()),
            };
            settle(decision, Some(reason), None, row, &Value::Null)?;
            return Ok(None);
        }
        row.clone()
    } else {
        let status = grant_status()?;
        let grant = value::text(&status, "grant");
        let request_id = format!(
            "mwc_{}",
            &value::hash(format!("{repair_op}\n{}", binding["event_id"]).as_bytes())[..32]
        );
        let row = json!({
            "schema":1,"kind":CONSULT_RESERVED,"owner_id":ctx.owner_id,"run_id":ctx.run_id,
            "cycle":ctx.cycle,"repair_operation_id":repair_op,
            // The physical operation id is minted by the service at launch
            // and recorded with the settlement.
            "request_id":request_id,"peer_operation_id":null,
            "grant_id":grant,"grant_store":status["store"],"base_sha":binding["base_sha"],
            "writer_provider":binding["writer_provider"],
            "prompt_sha256":prompt_sha256,"prompt_bytes":prompt.len(),"plan_id":binding["plan_id"],
            "task_id":task,"lease_id":binding["lease_id"],"lease_epoch":binding["lease_epoch"],
            "task_sha256":binding["task_sha256"],"provider_calls":0,"ts":value::now(),
        });
        let reason = if status.is_null() {
            Some("grant-status-unavailable")
        } else if status["enabled"] != true
            || grant.is_empty()
            || !value::digest(value::text(&status, "store"))
        {
            Some("grant-disabled")
        } else if status["available"].as_u64().unwrap_or(0) == 0 {
            Some("grant-exhausted")
        } else {
            consult_preflight(ctx, intent, original, rows, &prompt)?
        };
        if let Some(reason) = reason {
            settle("declined", Some(reason), None, &row, &Value::Null)?;
            return Ok(None);
        }
        let _lock = ctx.lock(PROGRESS)?;
        ctx.append(PROGRESS, &row)?;
        row
    };
    // A changed payload under the same owner reservation never opens a call.
    if reserved["prompt_sha256"] != prompt_sha256.as_str()
        || reserved["writer_provider"] != binding["writer_provider"]
    {
        return Err(unknown());
    }
    let mut call: Vec<std::ffi::OsString> = vec!["--auto".into()];
    for (key, val) in [
        ("--request-id", value::text(&reserved, "request_id")),
        ("--task-id", task),
        ("--prompt", prompt.as_str()),
        ("--expect-grant", value::text(&reserved, "grant_id")),
        (
            "--exclude-provider",
            value::text(&reserved, "writer_provider"),
        ),
    ] {
        call.push(key.into());
        call.push(val.into());
    }
    let outcome = launch_consult(ctx, task, &reserved, call);
    if let Err(error) = &outcome
        && error.code == 130
    {
        return Err(Error::new(130, error.message.clone()));
    }
    // A lost or abnormal service exit is checked against the grant below.
    let typed = outcome
        .ok()
        .filter(|outcome| outcome.code == 0)
        .and_then(|outcome| value::parse(&outcome.stdout).ok())
        .filter(|typed| typed["kind"] == "managed-consult-outcome")
        .unwrap_or(Value::Null);
    let peer_operation = &typed["operation_id"];
    if typed["status"] == "held" {
        // The task moved under the service's dispatch lock before any charge;
        // the reservation stays open for the owner's next pass.
        return Err(Error::new(
            3,
            "managed write consultation held: the task changed before the call; nothing was spent",
        ));
    }
    if !matches!(
        value::text(&typed, "status"),
        "answered" | "failed" | "declined"
    ) {
        // The same grant store proves the call charged: its advice is lost, the
        // spend stays recorded there and the repair continues unadvised. An
        // unreadable, replaced or other store holds custody instead.
        return match charged(&reserved)? {
            Some(true) => {
                settle(
                    "spent",
                    Some("peer-outcome-unknown"),
                    None,
                    &reserved,
                    peer_operation,
                )?;
                Ok(None)
            }
            _ => Err(unknown()),
        };
    }
    match value::text(&typed, "status") {
        "answered" => {
            let raw = value::text(&typed, "text").as_bytes();
            if raw.is_empty() || raw.len() > 16 * 1024 {
                return Err(unknown());
            }
            let digest = value::hash(raw);
            ctx.store.publish_once(
                format!(".oms/artifacts/managed-consult/{digest}.txt"),
                raw,
                16 * 1024,
            )?;
            settle("answered", None, Some(&digest), &reserved, peer_operation)?;
            Ok(Some(digest))
        }
        status @ ("failed" | "declined") => {
            settle(
                status,
                Some("peer-service"),
                None,
                &reserved,
                peer_operation,
            )?;
            Ok(None)
        }
        _ => Err(unknown()),
    }
}

/// Start the consult service with a freshly minted capability whose nonce
/// reaches the child only on its stdin pipe, never its environment or argv.
fn launch_consult(
    ctx: &Context<'_>,
    task: &str,
    reserved: &Value,
    call: Vec<std::ffi::OsString>,
) -> Result<crate::Output> {
    let (capability, record) = consult_capability(ctx, task, reserved)?;
    let outcome = crate::planning::invoke_provider_input(
        ctx,
        "consult",
        call,
        ProviderWall::Pinned(std::time::Duration::from_secs(300)),
        format!("{capability}\n").into_bytes(),
    );
    // Settled either way: an unspent record of this mint is stale now. One
    // left behind opens nothing without its nonce and the next mint sweeps it.
    let _ = std::fs::remove_file(record);
    outcome
}

/// Mint the single-use capability for one service entry: a fresh nonce that
/// only this owner's consult child receives, whose digest the owner records
/// with the reservation's lease, epoch and grant store and the task revision
/// current now. The record is content-addressed: created exclusively, without
/// following links, as `cap-<sha256(nonce)>` (mode 0600 in a 0700 directory)
/// and never rewritten, so a later mint is a new name and an earlier nonce can
/// reach only its own record. The service names, verifies and unlinks exactly
/// that record before it reads the grant. Returns the nonce and record path.
fn consult_capability(
    ctx: &Context<'_>,
    task: &str,
    reserved: &Value,
) -> Result<(String, std::path::PathBuf)> {
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
    let request = value::text(reserved, "request_id");
    require(value::id(request, 160), "invalid consultation request id")?;
    let plan: Value = value::parse(&ctx.store.read(".oms/plan/tasks.json", 4 * 1024 * 1024)?)?;
    let bytes = serde_json::to_vec(&plan["tasks"][task])
        .map_err(|_| Error::new(2, "cannot encode Plan task"))?;
    let revision = oms_command_plan::stored_task_revision(&bytes)?;
    let nonce = format!("{}{}", value::random("")?, value::random("")?);
    let record = json!({
        "schema":1,"owner_id":ctx.owner_id,"request_id":request,
        "token_sha256":value::hash(nonce.as_bytes()),"task_revision":revision,
        "lease_id":reserved["lease_id"],"lease_epoch":reserved["lease_epoch"],
        "grant_store":reserved["grant_store"],
    });
    let encoded = serde_json::to_vec(&record).map_err(|_| Error::new(2, "cannot encode"))?;
    let dir = ctx.state.join(".oms/plan/consult-capability");
    let path = dir.join(format!("cap-{}", value::hash(nonce.as_bytes())));
    (|| -> std::io::Result<()> {
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        // The service refuses a record outside an owner-private directory.
        if !std::fs::symlink_metadata(&dir)?.is_dir() {
            return Err(std::io::Error::other(
                "capability directory is not a directory",
            ));
        }
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        // The one driving owner launches one service at a time, so every
        // earlier record is a stale, unspent mint.
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("cap-"))
                .is_some_and(value::digest)
            {
                match std::fs::remove_file(entry.path()) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error);
                    }
                    _ => {}
                }
            }
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .mode(0o600)
            .open(&path)?;
        file.write_all(&encoded)?;
        file.sync_all()
    })()
    .map_err(|_| Error::new(2, "cannot record the consultation capability"))?;
    Ok((nonce, path))
}

/// Plan's Review deadline in `candidate_review::current_candidate`: the same
/// wall clock, strict UTC stamp and `REVIEW_TTL` (engine.rs); keep in step.
fn review_live(text: &str) -> bool {
    const REVIEW_TTL: i128 = 86_400;
    let updated = (text.len() == 20)
        .then(|| chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%SZ").ok())
        .flatten()
        .filter(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string() == text)
        .map(|t| i128::from(t.and_utc().timestamp()));
    let Ok(now) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return false;
    };
    // Debug builds let native tests model a progress lock wait that outlasts
    // the Review; it can only move the clock forward.
    let wait = cfg!(debug_assertions)
        .then(|| std::env::var("OMS_TEST_CANDIDATE_PUBLISH_WAIT").ok())
        .flatten()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(0);
    review_age_live(updated, i128::from(now.as_secs()), wait, REVIEW_TTL)
}

fn review_age_live(updated: Option<i128>, now: i128, wait: u32, ttl: i128) -> bool {
    updated.is_some_and(|updated| {
        let age = now - updated;
        age >= 0 && age + i128::from(wait) < ttl
    })
}

/// The owner checks custody before generic dead-owner recovery. Live dispatches
/// and markerless sealed claims both remain owned by the strict continuation.
pub(crate) fn defers_owner_recovery(ctx: &Context<'_>, row: &Value) -> Result<bool> {
    if row["contract"]["candidate_review_version"] != proof::VERSION
        || row["contract"]["review_mode"] != "gate"
    {
        return Ok(false);
    }
    let rows = ctx.rows(PROGRESS)?;
    if !rows.iter().any(|r| {
        matches!(value::text(r, "kind"), REVIEW | REPAIR) && r["owner_id"] == row["owner_id"]
    }) {
        return Ok(false);
    }
    let plan = ctx.plan_value()?;
    Ok(rows.iter().any(|r| {
        matches!(value::text(r, "kind"), REVIEW | REPAIR)
            && r["owner_id"] == row["owner_id"]
            && !matches!(
                value::text(
                    &plan["tasks"][value::text(&r["binding"], "task_id")],
                    "state"
                ),
                "done" | "landing"
            )
    }))
}

/// Reconcile an approved claim before selection can consider any other task.
pub(crate) fn reconcile(ctx: &Context<'_>, reference: &str, output: &mut Output) -> Result<()> {
    if ctx.owner_id.is_empty() {
        return Ok(());
    }
    let rows = ctx.rows(PROGRESS)?;
    let ids: BTreeSet<_> = rows
        .iter()
        .filter(|r| {
            matches!(value::text(r, "kind"), REVIEW | REPAIR) && r["owner_id"] == ctx.owner_id
        })
        .map(|r| value::text(&r["binding"], "task_id"))
        .collect();
    for id in ids {
        let mut task = runner::show(ctx, id)?;
        if task["state"] == "cancelled" {
            return Err(Error::new(
                130,
                "candidate task was cancelled; preserve its reservations",
            ));
        }
        if task["state"] == "running" {
            let mut repairs = reservation(&rows, ctx, REPAIR, id)
                .filter(|intent| task["lease_id"] == intent["binding"]["lease_id"]);
            if let Some(intent) = repairs.next() {
                let op = value::text(intent, "operation_id");
                let lease = value::text(&task, "lease_id");
                require(
                    repairs.next().is_none()
                        && runner::concluded_seed_failure(ctx, &task, lease, op),
                    UNKNOWN,
                )?;
                check_repair_review(ctx, intent, &rows)?;
                require(
                    runner::terminalize_repair(ctx, id, lease, Some(op))?,
                    UNKNOWN,
                )?;
                task = runner::show(ctx, id)?;
            }
        }
        for intent in reservation(&rows, ctx, REVIEW, id) {
            if !matches!(value::text(&task, "state"), "claimed" | "review" | "done")
                || task["lease_id"] != intent["binding"]["lease_id"]
            {
                closed_review(ctx, &task, intent, &rows)?;
            }
        }
        if value::text(&task, "state") == "claimed" {
            receipt(ctx)?;
            let mut repairs = reservation(&rows, ctx, REPAIR, id)
                .filter(|intent| task["lease_id"] == intent["binding"]["lease_id"]);
            if !reservation(&rows, ctx, REVIEW, id)
                .any(|intent| task["lease_id"] == intent["binding"]["lease_id"])
            {
                continue;
            }
            let intent = repairs.next().ok_or_else(|| Error::new(3, UNKNOWN))?;
            require(
                repairs.next().is_none() && task["lease_id"] == intent["binding"]["lease_id"],
                "ambiguous or stale candidate repair reservation",
            )?;
            resume_repair(ctx, intent, &task, reference, output)?;
        }
    }
    Ok(())
}

/// Retire a stale Review and return the exact ready task for a fresh writer.
pub(crate) fn refresh_base(
    ctx: &Context<'_>,
    id: &str,
    base: &str,
    reference: &str,
) -> std::result::Result<Option<Value>, Hold> {
    let plan = ctx.plan()?;
    let candidate = proof::expected_candidate(&plan, id)?;
    let binding = value::from_plan(candidate.evidence())?;
    if binding["base_sha"] == base {
        return Ok(None);
    }
    let row = receipt(ctx)?;
    let rows = ctx.rows(PROGRESS)?;
    let current_lease = |intent: &&Value| same_candidate(intent, &binding);
    let mut repairs = reservation(&rows, ctx, REPAIR, id).filter(current_lease);
    let repair = repairs.next();
    require(
        repairs.next().is_none(),
        "base refresh found ambiguous repair reservations",
    )?;
    if let Some(repair) = repair {
        repaired_candidate(ctx, &candidate, repair, &rows)?;
    }
    let mut reviews = reservation(&rows, ctx, REVIEW, id)
        .filter(current_lease)
        .filter(|intent| {
            repair.is_none_or(|repair| repair["review_operation_id"] != intent["operation_id"])
        });
    if let Some(intent) = reviews.next() {
        require(
            reviews.next().is_none()
                && intent["binding"] == binding
                && intent["head_ref"] == reference,
            "base refresh found a substituted candidate review reservation",
        )?;
        require_settled_review(ctx, &candidate, intent)?;
    } else {
        proof::require_no_review_outcome(&plan, &candidate)?;
    }
    let writer = value::text(&binding, "operation_id");
    require(
        runner::operation_calls(ctx, id, writer)?.is_some_and(|calls| {
            calls
                .iter()
                .any(|call| call.attempt_id.as_deref() == binding["attempt_id"].as_str())
        }),
        "base refresh requires terminal writer custody",
    )?;
    guard(ctx, base, reference)?;
    let requeued = refresh_branch(
        row["contract"]["reapply_on_drift"] == true,
        candidate.minimum_seats() as u64,
        &mut |units| require_budget(ctx, &row, units),
        &mut || Ok(plan.readmit_candidate_on_base(candidate.evidence(), base, reference)?),
        &mut |refusal| {
            Ok(plan.requeue_candidate_on_base(candidate.evidence(), base, reference, refusal)?)
        },
    )?;
    Ok(if requeued {
        Some(runner::show(ctx, id)?)
    } else {
        None
    })
}

/// Base-refresh branch order. PX-01 opt-in first: a provable exact reapply
/// stays in Review under a fresh candidate identity and needs only the fresh
/// review seats gate reserves next. A refused or non-opted refresh requeues
/// for a fresh writer, which also needs the writer unit. `true` = requeued.
fn refresh_branch(
    reapply: bool,
    seats: u64,
    budget: &mut dyn FnMut(u64) -> std::result::Result<(), Hold>,
    readmit: &mut dyn FnMut() -> Result<std::result::Result<(), &'static str>>,
    requeue: &mut dyn FnMut(Option<&str>) -> Result<()>,
) -> std::result::Result<bool, Hold> {
    let refusal = if reapply {
        budget(seats)?;
        match readmit()? {
            Ok(()) => return Ok(false),
            Err(reason) => Some(reason),
        }
    } else {
        None
    };
    budget(1 + seats)?;
    requeue(refusal)?;
    Ok(true)
}

/// The hold a blocking verdict takes before any repair reservation, budget
/// check or Plan Repair, keeping writer custody: mixed v1 books no repair
/// bound at all; other owners get one repair.
fn blocking_hold(mixed: bool, repaired: bool, reapplied: bool) -> Option<Hold> {
    let (reason, message) = if reapplied {
        (
            "candidate-reapplied-blocking-fail",
            "re-admitted candidate review blocked; it books no repair",
        )
    } else if mixed {
        (
            crate::mixed::REPAIR_UNBOOKED,
            "mixed execution v1 books no repair bound; blocking candidate held",
        )
    } else if repaired {
        (
            "candidate-second-blocking-fail",
            "second blocking candidate review exhausted one-shot repair",
        )
    } else {
        return None;
    };
    Some(Hold {
        reason,
        error: Error::new(3, message),
    })
}

/// Return the exact passing binding for the subsequent landing intent.
pub(crate) fn gate(
    ctx: &Context<'_>,
    id: &str,
    base: &str,
    reference: &str,
    output: &mut Output,
) -> std::result::Result<Value, Hold> {
    let row = receipt(ctx)?;
    loop {
        guard(ctx, base, reference)?;
        let plan = ctx.plan()?;
        let candidate = proof::expected_candidate(&plan, id)?;
        let binding = value::from_plan(candidate.evidence())?;
        require(
            binding["base_sha"] == base,
            "candidate review requires a fresh candidate on the current base",
        )?;
        let rows = ctx.rows(PROGRESS)?;
        let current_lease = |intent: &&Value| same_candidate(intent, &binding);
        let history: Vec<_> = reservation(&rows, ctx, REVIEW, id)
            .filter(current_lease)
            .collect();
        let repairs: Vec<_> = reservation(&rows, ctx, REPAIR, id)
            .filter(current_lease)
            .collect();
        require(
            history.len() <= 2 && repairs.len() <= 1,
            "ambiguous candidate review or repair reservation",
        )?;
        let seeded = repairs
            .first()
            .is_some_and(|repair| repair["operation_id"] == binding["operation_id"]);
        if seeded {
            let repair = repairs
                .first()
                .ok_or_else(|| Error::new(3, "repaired candidate has no owner reservation"))?;
            repaired_candidate(ctx, &candidate, repair, &rows)?;
        }
        let previous = history.get(usize::from(seeded));
        let intent = if let Some(previous) = previous {
            require(
                previous["binding"] == binding && previous["head_ref"] == reference,
                "reserved candidate review binding is stale",
            )?;
            (*previous).clone()
        } else {
            require(
                history.len() == usize::from(seeded) && (seeded || repairs.is_empty()),
                "candidate review reservation is stale",
            )?;
            proof::require_no_review_outcome(&plan, &candidate)?;
            let minimum = candidate.minimum_seats();
            let seats = reviewer_routes(ctx, &row, &binding, minimum)?;
            let timeout = value::text(&row["routing"]["reviewer"], "timeout");
            let timeout = if timeout.is_empty() {
                None
            } else {
                Some(crate::verify::duration(timeout)?.as_secs())
            };
            let intent = reserve(
                ctx,
                &row,
                &binding,
                json!({
                    "kind":REVIEW,"head_ref":reference,"budget_units":minimum,"seats":seats,"timeout_seconds":timeout,
                }),
            )?;
            guard(ctx, base, reference)?;
            // Cancellation is checked again before reading an outcome, even if
            // Peer completed its receipts while the parent was interrupted.
            let reviewed = dispatch_review(ctx, &candidate, &intent)?;
            output.stdout.extend(reviewed.stdout);
            output.stderr.extend(reviewed.stderr);
            checkpoint(ctx.interrupted)?;
            if reviewed.code == 130 {
                return Err(Hold {
                    reason: "parent-stopped",
                    error: Error::new(130, "candidate review cancelled"),
                });
            }
            intent
        };
        let checked = checked_review(ctx, &candidate, &intent, Phase::BeforeAcceptance)?;
        match checked.disposition {
            Disposition::Pass => {
                guard(ctx, base, reference)?;
                let current = runner::show(ctx, id)?;
                require(
                    current["task_sha256"] == binding["task_sha256"],
                    "passing candidate revision changed before landing",
                )?;
                // Reuse CR-02's canonical attachment and exact landing fence.
                ctx.plan()?
                    .landing_review_fence(&value::plan(&current)?, base)?;
                return Ok(binding);
            }
            Disposition::Inconclusive | Disposition::Cancelled => {
                return Err(Hold {
                    reason: if checked.disposition == Disposition::Cancelled {
                        "parent-stopped"
                    } else {
                        checked.reason
                    },
                    error: Error::new(3, format!("candidate review held: {}", checked.reason)),
                });
            }
            Disposition::BlockingFail => {
                if let Some(hold) = blocking_hold(
                    crate::mixed::frozen(&row)?.is_some(),
                    candidate.frozen_task().get("repair_count").is_int(1),
                    binding.get("candidate_generation").is_some(),
                ) {
                    return Err(hold);
                }
                if repairs.is_empty() {
                    require_budget(ctx, &row, 1)?;
                }
                let finding = proof::seal_repair_finding(
                    &plan,
                    &candidate,
                    value::text(&intent, "operation_id"),
                );
                let finding = value::from_plan(&finding.map_err(|error| Hold {
                    reason: "candidate-finding-unverified",
                    error: error.into(),
                })?)?;
                let repair = if let Some(repair) = repairs.first() {
                    require(
                        repair["binding"] == binding && repair["finding"] == finding,
                        "reserved candidate repair feedback changed",
                    )?;
                    (*repair).clone()
                } else {
                    let writer = rows
                        .iter()
                        .filter(|r| {
                            r["kind"] == "autopilot-worker-call"
                                && r["phase"] == "intent"
                                && r["owner_id"] == ctx.owner_id
                                && r["operation_id"] == binding["operation_id"]
                        })
                        .collect::<Vec<_>>();
                    require(
                        writer.len() == 1
                            && writer[0]["task_id"] == id
                            && writer[0]["plan_id"] == binding["plan_id"]
                            && writer[0]["lease_id"] == binding["lease_id"]
                            && writer[0]["lease_epoch"] == binding["lease_epoch"]
                            && writer[0]["head"] == base
                            && writer[0]["route"]["provider"] == binding["writer_provider"]
                            && writer[0]["route"]["model"] == binding["writer_model"],
                        "original writer route changed or is missing",
                    )?;
                    let timeout = match ctx.peer_wall {
                        Some(ProviderWall::Pinned(wall) | ProviderWall::Deadline(wall)) => {
                            Some(wall.as_secs())
                        }
                        _ => None,
                    };
                    reserve(
                        ctx,
                        &row,
                        &binding,
                        json!({
                            "kind":REPAIR,"head_ref":reference,"budget_units":1,
                            "frozen_task":value::from_plan(candidate.frozen_task())?,
                            "finding":finding,"route":writer[0]["route"],
                            "review_operation_id":intent["operation_id"],
                            "timeout_seconds":timeout,
                        }),
                    )?
                };
                resume_repair(ctx, &repair, &runner::show(ctx, id)?, reference, output)?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_clock_rollback_cannot_be_masked_by_wait() {
        assert!(!review_age_live(Some(101), 100, 1, 86_400));
        assert!(!review_age_live(None, 100, 1, 86_400));
        assert!(review_age_live(Some(100), 100, 1, 86_400));
        assert!(!review_age_live(Some(100), 100, 86_400, 86_400));
    }

    /// A mixed blocking verdict holds before the repair branch, whether or
    /// not a repair was already spent; only non-mixed owners get one repair.
    #[test]
    fn mixed_blocking_verdict_holds_before_any_repair() {
        for repaired in [false, true] {
            let hold = blocking_hold(true, repaired, false).unwrap();
            assert_eq!(hold.reason, crate::mixed::REPAIR_UNBOOKED);
            assert_eq!(hold.error.code, 3);
            // A re-admitted candidate never books a repair seeded on its old base.
            let hold = blocking_hold(false, repaired, true).unwrap();
            assert_eq!(hold.reason, "candidate-reapplied-blocking-fail");
            assert_eq!(hold.error.code, 3);
        }
        assert_eq!(
            blocking_hold(false, true, false).unwrap().reason,
            "candidate-second-blocking-fail"
        );
        assert!(blocking_hold(false, false, false).is_none());
    }

    /// PX-01: the opt-in is checked before the writer unit, so a one-seat
    /// reapply with one lifetime unit left proceeds, while a requeue (refused
    /// reapply or no opt-in) still needs the writer unit plus the seats.
    #[test]
    fn base_refresh_reapply_needs_only_review_seats() {
        type Readmit = std::result::Result<(), &'static str>;
        let run = |reapply: bool, remaining: u64, readmitted: Readmit| {
            let calls = std::cell::RefCell::new(Vec::<String>::new());
            let held = refresh_branch(
                reapply,
                1,
                &mut |units| {
                    if units > remaining {
                        return Err(Hold {
                            reason: "candidate-budget-exhausted",
                            error: Error::new(3, "exhausted"),
                        });
                    }
                    Ok(())
                },
                &mut || {
                    calls.borrow_mut().push("readmit".into());
                    Ok(readmitted)
                },
                &mut |refusal| {
                    let call = format!("requeue:{}", refusal.unwrap_or("-"));
                    calls.borrow_mut().push(call);
                    Ok(())
                },
            );
            (held.map_err(|hold| hold.reason), calls.into_inner())
        };
        assert_eq!(run(true, 1, Ok(())), (Ok(false), vec!["readmit".into()]));
        let exhausted = Err("candidate-budget-exhausted");
        assert_eq!(run(false, 1, Ok(())), (exhausted, vec![]));
        assert_eq!(run(true, 0, Ok(())), (exhausted, vec![]));
        assert_eq!(
            run(true, 1, Err("verifier-drift")),
            (exhausted, vec!["readmit".into()])
        );
        assert_eq!(
            run(true, 2, Err("verifier-drift")),
            (
                Ok(true),
                vec!["readmit".into(), "requeue:verifier-drift".into()]
            )
        );
        assert_eq!(run(false, 2, Ok(())), (Ok(true), vec!["requeue:-".into()]));
        // A re-admission proof cut by cancellation propagates the stop: no
        // requeue and no further budget check after it.
        let calls = std::cell::RefCell::new(Vec::<u64>::new());
        let held = refresh_branch(
            true,
            1,
            &mut |units| {
                calls.borrow_mut().push(units);
                Ok(())
            },
            &mut || Err(Error::new(130, "candidate reapply proof interrupted")),
            &mut |_| panic!("cancelled reapply must not requeue"),
        );
        let held = held.err().unwrap();
        assert_eq!((held.reason, held.error.code), ("parent-stopped", 130));
        assert_eq!(calls.into_inner(), vec![1]);
    }

    /// PX-01: a re-admitted candidate on the original lease needs its own
    /// review reservation; the original candidate's reservation never serves it.
    #[test]
    fn review_reservations_are_keyed_by_candidate_generation() {
        let original = serde_json::json!({"lease_id": "lease-1"});
        let fresh = serde_json::json!({"lease_id": "lease-1", "candidate_generation": 1});
        let intent = |binding: &Value| serde_json::json!({"binding": binding});
        assert!(same_candidate(&intent(&original), &original));
        assert!(same_candidate(&intent(&fresh), &fresh));
        assert!(!same_candidate(&intent(&original), &fresh));
        assert!(!same_candidate(&intent(&fresh), &original));
        let other = serde_json::json!({"lease_id": "lease-2"});
        assert!(!same_candidate(&intent(&other), &original));
    }

    /// Every unproven join holds the request before any peer call or writer
    /// return; only the complete settled-writer join is eligible.
    #[test]
    fn managed_consult_holds_every_unproven_join() {
        let proven = || ConsultFacts {
            request_bound: true,
            request_intact: true,
            owner: true,
            task: true,
            lease: true,
            revision: true,
            operation: true,
            writer: true,
            calls: Some(1),
            attempt: true,
            released: true,
            authorized: true,
            finding: true,
        };
        assert_eq!(consult_hold(&proven()), None);
        type Mutation = fn(&mut ConsultFacts);
        let cases: [(Mutation, &str); 14] = [
            (|f| f.request_bound = false, "request-unbound"),
            (|f| f.request_intact = false, "request-tampered"),
            (|f| f.owner = false, "wrong-owner"),
            (|f| f.task = false, "wrong-task"),
            (|f| f.lease = false, "wrong-lease"),
            (|f| f.revision = false, "stale-revision"),
            (|f| f.operation = false, "wrong-operation"),
            (|f| f.writer = false, "writer-route-unproven"),
            (|f| f.calls = None, "cleanup-unproven"),
            (|f| f.calls = Some(0), "cleanup-missing"),
            (|f| f.attempt = false, "wrong-attempt"),
            (|f| f.released = false, "writer-custody-live"),
            (|f| f.authorized = false, "repair-unauthorized"),
            (|f| f.finding = false, "finding-unverified"),
        ];
        for (mutate, reason) in cases {
            let mut facts = proven();
            mutate(&mut facts);
            assert_eq!(consult_hold(&facts), Some(reason));
        }
    }

    /// The owner's consult child receives its capability nonce only on its
    /// stdin pipe: neither its environment nor its argv carries it, and the
    /// owner records the digest of exactly what the pipe carries.
    #[test]
    fn consult_capability_reaches_the_child_only_on_stdin() {
        use std::os::unix::fs::DirBuilderExt as _;
        use std::sync::{Mutex, atomic::AtomicBool};
        /// Each launch with the capability record its nonce names, as the
        /// service would find it while running.
        struct Recorder(
            Mutex<Vec<(crate::services::Invocation, Vec<u8>)>>,
            std::path::PathBuf,
        );
        impl oms_command_plan::Services for Recorder {}
        impl crate::services::Services for Recorder {
            fn invoke(
                &self,
                call: &crate::services::Invocation,
                _: &AtomicBool,
            ) -> Result<crate::CommandResult> {
                let nonce = std::str::from_utf8(&call.input).unwrap().trim_end();
                let name = format!("cap-{}", value::hash(nonce.as_bytes()));
                let record = std::fs::read(self.1.join(name)).unwrap_or_default();
                self.0.lock().unwrap().push((call.clone(), record));
                Ok((0, Vec::new(), Vec::new()))
            }
        }
        let dir = std::env::temp_dir().join(value::random("oms-consult-launch-").unwrap());
        std::fs::create_dir_all(dir.join(".oms/plan")).unwrap();
        let path = std::fs::canonicalize(&dir).unwrap();
        std::fs::write(
            path.join(".oms/plan/tasks.json"),
            br#"{"tasks":{"t1":{"id":"t1","state":"review"}}}"#,
        )
        .unwrap();
        // An unspent earlier mint is swept; other names are not the owner's.
        let records = path.join(".oms/plan/consult-capability");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&records)
            .unwrap();
        let stale = records.join(format!("cap-{}", "0".repeat(64)));
        std::fs::write(&stale, b"{}").unwrap();
        std::fs::write(records.join("other"), b"{}").unwrap();
        let stop = AtomicBool::new(false);
        let host = Recorder(Mutex::default(), records.clone());
        let ctx = Context::new(path.clone(), path.clone(), &host, &stop).unwrap();
        let reserved =
            json!({"request_id":"mwc_x","lease_id":"lease","lease_epoch":3,"grant_store":"s"});
        launch_consult(&ctx, "t1", &reserved, vec!["--auto".into()]).unwrap();
        let recorded = host.0.lock().unwrap();
        let [(call, record)] = recorded.as_slice() else {
            panic!("one consult launch expected");
        };
        assert_eq!(call.tool, "consult");
        let nonce = std::str::from_utf8(&call.input).unwrap().trim_end();
        assert!(nonce.len() >= 32);
        let record = value::parse(record).unwrap();
        assert_eq!(record["token_sha256"], value::hash(nonce.as_bytes()));
        // The settled owner retires its own unspent record.
        let left = std::fs::read_dir(&records)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        assert_eq!(left, ["other"]);
        assert!(!call.environment.iter().any(|(key, val)| {
            key == "OMS_CONSULT_CAPABILITY" || val.to_string_lossy().contains(nonce)
        }));
        assert!(
            !call
                .args
                .iter()
                .any(|arg| arg.to_string_lossy().contains(nonce))
        );
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn managed_consult_record_must_be_the_exact_canonical_request() {
        let exact = br#"{"schema":1,"kind":"managed-write-consult","question":"Which lock?"}"#;
        assert_eq!(consult_question(exact).as_deref(), Some("Which lock?"));
        for tampered in [
            &br#"{"kind":"managed-write-consult","question":"Which lock?","schema":1}"#[..],
            br#"{"schema":1,"kind":"managed-write-consult","question":"Which lock?","to":"x"}"#,
            br#"{"schema":1,"kind":"managed-write-consult","question":"a","question":"Which lock?"}"#,
            br#"{"schema":1,"kind":"managed-write-consult","question":"Which lock?"} "#,
            br#"{"schema":2,"kind":"managed-write-consult","question":"Which lock?"}"#,
            br#"{"schema":1,"kind":"managed-write-consult","question":" "}"#,
        ] {
            assert!(consult_question(tampered).is_none());
        }
    }
}
