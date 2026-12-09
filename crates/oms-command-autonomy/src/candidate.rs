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

pub(crate) struct Hold {
    pub reason: &'static str,
    pub error: Error,
}
impl From<Error> for Hold {
    fn from(error: Error) -> Self {
        Self {
            reason: "candidate-review-held",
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
    if crate::goal::spent_attempts(ctx)?.saturating_add(units)
        > receipt["contract"]["max_cycles"].as_u64().unwrap_or(0)
    {
        return Err(Hold {
            reason: "candidate-budget-exhausted",
            error: Error::new(3, "candidate review or repair lifetime budget exhausted"),
        });
    }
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

fn guard(ctx: &Context<'_>, base: &str, reference: &str) -> Result<()> {
    checkpoint(ctx.interrupted)?;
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
        let route =
            ctx.services
                .resolve_route(&ctx.repo, &requested, "reviewer", ctx.interrupted)?;
        let family = proof::model_family(&route.provider, &route.primary);
        require(
            route.provider == provider && family.is_some_and(|family| families.insert(family)),
            "candidate review route is unknown or shares an already reserved model family",
        )?;
        crate::verify::model(&route.primary)?;
        crate::verify::effort(&route.effort)?;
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
    let id = candidate.evidence().text("task_id");
    let (checked, document) = proof::checked_operation(&ctx.plan()?, candidate, op, phase)?;
    if !matches!(
        checked.disposition,
        Disposition::Pass | Disposition::BlockingFail
    ) {
        return Ok(checked);
    }
    let manifest = document.get("required_seats").array()?;
    let seats = intent["seats"]
        .as_array()
        .ok_or_else(|| Error::new(3, "missing required review routes"))?;
    let index = ctx.rows(INDEX)?;
    let calls = runner::operation_calls(ctx, id, op)?.ok_or_else(|| Error::new(3, UNKNOWN))?;
    require(
        manifest.len() == seats.len()
            && seats.len() == candidate.minimum_seats()
            && intent["budget_units"] == seats.len()
            && calls.len() == seats.len(),
        "candidate outcome does not join its reserved physical seat count",
    )?;
    let mut attempts = BTreeSet::new();
    for (seat, reserved) in manifest.iter().zip(seats) {
        let artifact = seat.get("execution").get("artifact");
        let indexed = index
            .iter()
            .find(|row| row["kind"] == "review" && row["artifact"] == artifact.text("path"))
            .ok_or_else(|| Error::new(3, UNKNOWN))?;
        let attempt = value::text(indexed, "attempt_id");
        require(
            value::id(attempt, 160)
                && attempts.insert(attempt)
                && indexed["operation_id"] == op
                && reserved["provider"] == seat.text("provider")
                && reserved["model"] == seat.text("model")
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
    Ok(checked)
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
    proof::check_repair_finding(&ctx.plan()?, &original, &feedback)?;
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
    check_repair_review(ctx, intent, &rows)?;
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
        let task = runner::show(ctx, id)?;
        match value::text(&task, "state") {
            "claimed" => {
                receipt(ctx)?;
                let mut repairs = reservation(&rows, ctx, REPAIR, id);
                let intent = repairs.next().ok_or_else(|| Error::new(3, UNKNOWN))?;
                require(
                    repairs.next().is_none() && task["lease_id"] == intent["binding"]["lease_id"],
                    "ambiguous or stale candidate repair reservation",
                )?;
                resume_repair(ctx, intent, &task, reference, output)?;
            }
            "review" | "done" => {}
            _ => return Err(Error::new(3, UNKNOWN)),
        }
    }
    Ok(())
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
        let history: Vec<_> = reservation(&rows, ctx, REVIEW, id).collect();
        let repairs: Vec<_> = reservation(&rows, ctx, REPAIR, id).collect();
        require(
            history.len() <= 2 && repairs.len() <= 1,
            "ambiguous candidate review or repair reservation",
        )?;
        let seeded = candidate.frozen_task().get("repair_count").is_int(1);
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
            proof::require_unreviewed(&plan, &candidate)?;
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
                    "kind":REVIEW,"head_ref":reference,"budget_units":minimum,"seats":seats,"timeout_seconds":timeout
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
                let finding = proof::seal_repair_finding(
                    &plan,
                    &candidate,
                    value::text(&intent, "operation_id"),
                );
                if seeded {
                    return Err(Hold {
                        reason: "candidate-second-blocking-fail",
                        error: Error::new(
                            3,
                            "second blocking candidate review exhausted one-shot repair",
                        ),
                    });
                }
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
