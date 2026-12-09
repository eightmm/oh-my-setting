//! DL-02 delivery: one pinned exact-head merge for an explicitly authorized
//! (`contract.land`) publication. The intent digest and land request stamp are
//! saved under the outer receipt CAS before the single dispatch; any later
//! result comes only from the read-only DL-01 observation, never a new merge.
use crate::receipt::{self, RECEIPT_LIMIT};
use crate::services::{DeliveryQuery, Invocation, LandIdentity, LandObservation};
use crate::storage::{Context, RECEIPT};
use crate::{Error, Output, Result, require, value};
use serde_json::{Value, json};
use std::time::Duration;

const INTENT_KEYS: &[&str] = &[
    "schema",
    "pr_number",
    "repository",
    "remote",
    "target",
    "head_branch",
    "reviewed_head",
    "reviewed_tree",
    "publication_intent_sha256",
    "gate",
    "request",
    "args",
    "ci",
];
/// Land runs its gate, PR CI wait and sibling wait inside one dispatch.
const DISPATCH_WALL: Duration = Duration::from_secs(4 * 60 * 60);

/// Whether the frozen contract explicitly authorizes the pinned merge.
pub(crate) fn authorized(row: &Value) -> bool {
    row["contract"]["land"] == true
}

/// `contract.land`: opt-in only, and only over gated draft publication.
pub(crate) fn validate_contract(contract: &Value) -> Result<()> {
    if let Some(land) = contract.get("land") {
        require(
            *land == true && contract["draft_pr"] == true && contract["review_mode"] == "gate",
            "--land requires --draft-pr and --review-mode gate",
        )?;
    }
    Ok(())
}

/// Shape and binding of `publication.delivery`; `validate_publication` has
/// already checked the request, intent and PR against the frozen contract.
pub(crate) fn validate(row: &Value) -> Result<()> {
    let publication = &row["publication"];
    let Some(delivery) = publication.get("delivery") else {
        return Ok(());
    };
    require(
        authorized(row) && !publication["pr"].is_null(),
        "delivery requires an authorized merge and a bound PR",
    )?;
    value::keys(delivery, &["intent", "intent_sha256", "result"], &[])?;
    let intent = &delivery["intent"];
    value::keys(intent, INTENT_KEYS, &[])?;
    let request = &publication["request"];
    let head = value::text(request, "head_sha");
    let stamp = value::text(intent, "request");
    let number = publication["pr"]["number"].as_u64().unwrap_or(0);
    require(
        intent["schema"] == 1
            && intent["pr_number"].as_u64() == Some(number)
            && intent["repository"] == request["destination"]["repo_slug"]
            && intent["remote"] == request["remote"]
            && intent["target"] == request["base"]
            && intent["head_branch"] == request["branch"]
            && intent["reviewed_head"] == request["head_sha"]
            && intent["reviewed_tree"] == request["tree_sha"]
            && intent["publication_intent_sha256"] == publication["intent_sha256"]
            && value::hash(value::text(intent, "gate")) == value::text(request, "verify_sha256")
            && stamp.strip_prefix(&format!("{head}-")).is_some_and(|tail| {
                tail.len() == 24
                    && tail
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            }),
        "delivery intent differs from the bound publication",
    )?;
    let args = intent["args"]
        .as_array()
        .filter(|args| args.len() <= 32 && args.iter().all(Value::is_string))
        .ok_or_else(|| Error::new(2, "invalid delivery land arguments"))?;
    let pair =
        |flag: &str, expected: &str| args.windows(2).any(|w| w[0] == flag && w[1] == expected);
    require(
        ["--pr", "--merge", "--no-update"]
            .iter()
            .all(|flag| args.iter().any(|a| a == flag))
            && pair("--existing-pr", &number.to_string())
            && pair("--expected-head", head)
            && pair("--head-branch", value::text(request, "branch"))
            && pair("--remote", value::text(request, "remote"))
            && pair("--target", value::text(request, "base"))
            && pair("--expected-request", stamp)
            && pair(
                "--expected-repository",
                value::text(&request["destination"], "repo_slug"),
            )
            && pair("--expected-base", value::text(request, "base_sha")),
        "delivery land arguments are not the pinned merge-only dispatch",
    )?;
    value::keys(&intent["ci"], &["run_id", "attempt"], &[])?;
    require(
        ["run_id", "attempt"].iter().all(|k| {
            let text = value::text(&intent["ci"], k);
            !text.is_empty() && text.len() <= 20 && text.bytes().all(|b| b.is_ascii_digit())
        }) && delivery["intent_sha256"] == value::hash(value::canonical(intent)?),
        "invalid delivery intent CI evidence or digest",
    )?;
    let result = &delivery["result"];
    require(
        (row["stage"] == "done") != result.is_null(),
        "invalid delivery progress",
    )?;
    if !result.is_null() {
        value::keys(
            result,
            &[
                "request",
                "merge_commit",
                "reviewed_tree",
                "target_tip",
                "run_id",
                "attempt",
            ],
            &[],
        )?;
        require(
            result["request"] == intent["request"]
                && result["reviewed_tree"] == intent["reviewed_tree"]
                && value::commit(value::text(result, "merge_commit"))
                && value::commit(value::text(result, "target_tip"))
                && ["run_id", "attempt"].iter().all(|k| {
                    let text = value::text(result, k);
                    !text.is_empty() && text.len() <= 20
                }),
            "invalid delivery result",
        )?;
    }
    Ok(())
}

/// CAS rules for `save`: the intent is added once, at `publishing` with the PR
/// already bound and before any result; afterwards intent and result are fixed.
pub(crate) fn check_transition(before: &Value, row: &Value) -> Result<()> {
    let (old, new) = (
        before["publication"].get("delivery"),
        row["publication"].get("delivery"),
    );
    match (old, new) {
        (None, None) => Ok(()),
        (None, Some(new)) => require(
            before["stage"] == "publishing"
                && row["stage"] == "publishing"
                && !before["publication"]["pr"].is_null()
                && new["result"].is_null(),
            "delivery intent must be recorded alone, before its dispatch",
        ),
        (Some(old), Some(new)) => require(
            old["intent"] == new["intent"]
                && old["intent_sha256"] == new["intent_sha256"]
                && (old["result"].is_null() || old["result"] == new["result"]),
            "recorded delivery intent or result changed",
        ),
        (Some(_), None) => Err(Error::new(2, "recorded delivery intent disappeared")),
    }
}

fn query<'a>(row: &'a Value, ctx: &'a Context<'_>, request: Option<&'a str>) -> DeliveryQuery<'a> {
    let bound = &row["publication"]["request"];
    DeliveryQuery {
        repo: &ctx.repo,
        repository: value::text(&bound["destination"], "repo_slug"),
        remote: value::text(bound, "remote"),
        target: value::text(bound, "base"),
        head_branch: value::text(bound, "branch"),
        reviewed_head: value::text(bound, "head_sha"),
        pr_number: row["publication"]["pr"]["number"].as_u64().unwrap_or(0),
        publication_intent_sha256: value::text(&row["publication"], "intent_sha256"),
        request,
    }
}

fn observe(ctx: &Context<'_>, row: &Value, request: Option<&str>) -> Result<LandObservation> {
    crate::checkpoint(ctx.interrupted)?;
    let observed = ctx
        .services
        .delivery_observation(&query(row, ctx, request), ctx.interrupted);
    // A cancelled read is 130, never an observation.
    crate::checkpoint(ctx.interrupted)?;
    observed
}

fn hold(
    ctx: &Context<'_>,
    row: &mut Value,
    raw: &[u8],
    kind: &str,
    reason: &str,
    output: Output,
) -> Result<Output> {
    let code: String = format!("delivery-{kind}-{reason}")
        .chars()
        .take(96)
        .collect();
    receipt::park(ctx, row, raw, &code, output)
}

fn pending(reason: &str, mut output: Output) -> Output {
    output.code = 75;
    output.stderr.extend_from_slice(
        format!("autopilot: delivery pending ({reason}); receipt unchanged, rerun to re-observe\n")
            .as_bytes(),
    );
    output
}

/// The read-only observer never fetches: right after a remote merge the
/// merge commit is not local yet. That unknown is resolved by a fetch of
/// the target, so it stays unchanged and rerunnable instead of parking.
fn unknown(
    ctx: &Context<'_>,
    row: &mut Value,
    raw: &[u8],
    reason: &str,
    output: Output,
) -> Result<Output> {
    if reason == "objects-not-local" {
        let mut output = pending(reason, output);
        output.stderr.extend_from_slice(
            b"autopilot: fetch the bound target, then rerun; no merge is resent\n",
        );
        return Ok(output);
    }
    hold(ctx, row, raw, "unknown", reason, output)
}

/// Continue a publication whose PR is bound under `contract.land`.
/// `preflight` re-checks the frozen sources before a new dispatch only.
pub(crate) fn advance(
    ctx: &Context<'_>,
    row: &mut Value,
    raw: &mut Vec<u8>,
    output: Output,
    verify: &str,
    preflight: &dyn Fn(&Value) -> Result<()>,
) -> Result<Output> {
    require(
        authorized(row) && row["stage"] == "publishing" && !row["publication"]["pr"].is_null(),
        "delivery requires an authorized publishing receipt with a bound PR",
    )?;
    if row["publication"].get("delivery").is_none() {
        preflight(row)?;
        match observe(ctx, row, None)? {
            LandObservation::OpenAtReviewedHead { run_id, attempt } => {
                record_intent(ctx, row, raw, verify, &run_id, &attempt)?;
                dispatch(ctx, row, raw)?;
            }
            LandObservation::Pending { reason } => return Ok(pending(&reason, output)),
            LandObservation::MergedVerified { .. } => {
                return hold(ctx, row, raw, "unknown", "merged-without-intent", output);
            }
            LandObservation::Unknown { reason } => {
                return unknown(ctx, row, raw, &reason, output);
            }
            LandObservation::IdentityChanged { reason } => {
                return hold(ctx, row, raw, "identity-changed", &reason, output);
            }
        }
    }
    settle(ctx, row, raw, output)
}

fn record_intent(
    ctx: &Context<'_>,
    row: &mut Value,
    raw: &mut Vec<u8>,
    gate: &str,
    run_id: &str,
    attempt: &str,
) -> Result<()> {
    let bound = row["publication"]["request"].clone();
    let number = row["publication"]["pr"]["number"].as_u64().unwrap_or(0);
    let pinned = ctx.services.pinned_land(
        &LandIdentity {
            repo: &ctx.repo,
            repository: value::text(&bound["destination"], "repo_slug"),
            destination: value::text(&bound["destination"], "push_url"),
            base: value::text(&bound, "base_sha"),
            remote: value::text(&bound, "remote"),
            target: value::text(&bound, "base"),
            gate,
            head_branch: value::text(&bound, "branch"),
            reviewed_head: value::text(&bound, "head_sha"),
            pr_number: number,
        },
        ctx.interrupted,
    )?;
    crate::checkpoint(ctx.interrupted)?;
    let intent = json!({
        "schema": 1,
        "pr_number": number,
        "repository": bound["destination"]["repo_slug"],
        "remote": bound["remote"],
        "target": bound["base"],
        "head_branch": bound["branch"],
        "reviewed_head": bound["head_sha"],
        "reviewed_tree": bound["tree_sha"],
        "publication_intent_sha256": row["publication"]["intent_sha256"],
        "gate": gate,
        "request": pinned.request,
        "args": pinned.args,
        "ci": {"run_id": run_id, "attempt": attempt},
    });
    let digest = value::hash(value::canonical(&intent)?);
    row["publication"]["delivery"] =
        json!({"intent": intent, "intent_sha256": digest, "result": null});
    // One CAS write binds digest, stamp and CI evidence before the dispatch.
    *raw = receipt::save(ctx, row, Some(raw))?;
    Ok(())
}

/// The single dispatch for the recorded intent. Its exit status is never
/// trusted; `settle` observes the result. Cancellation returns 130 at once.
fn dispatch(ctx: &Context<'_>, row: &Value, raw: &[u8]) -> Result<()> {
    crate::checkpoint(ctx.interrupted)?;
    require(
        ctx.store.read(RECEIPT, RECEIPT_LIMIT)? == raw,
        "delivery owner receipt changed before dispatch",
    )?;
    let intent = &row["publication"]["delivery"]["intent"];
    let args = intent["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().into())
        .collect();
    let mut invocation = Invocation::new("land", &ctx.repo, args);
    invocation.wall = DISPATCH_WALL;
    let result = ctx.services.invoke(&invocation, ctx.interrupted);
    crate::checkpoint(ctx.interrupted)?;
    match result {
        Err(e) if e.code == 130 => Err(e),
        Ok((130, _, _)) => Err(Error::new(130, "land dispatch interrupted")),
        _ => Ok(()),
    }
}

/// Classify the recorded dispatch read-only; only a verified merge of the
/// same request and reviewed tree completes the delivery.
fn settle(ctx: &Context<'_>, row: &mut Value, raw: &[u8], output: Output) -> Result<Output> {
    let intent = row["publication"]["delivery"]["intent"].clone();
    let stamp = value::text(&intent, "request");
    match observe(ctx, row, Some(stamp))? {
        LandObservation::MergedVerified {
            request,
            merge_commit,
            reviewed_tree,
            target_tip,
            run_id,
            attempt,
        } => {
            if request != stamp || reviewed_tree != value::text(&intent, "reviewed_tree") {
                return hold(ctx, row, raw, "identity-changed", "merged-request", output);
            }
            row["publication"]["delivery"]["result"] = json!({
                "request": request,
                "merge_commit": merge_commit,
                "reviewed_tree": reviewed_tree,
                "target_tip": target_tip,
                "run_id": run_id,
                "attempt": attempt,
            });
            let mut output = output;
            output.append(Output::text(format!(
                "delivery: merged-verified {merge_commit}; installation not requested"
            )));
            receipt::finish(ctx, row, raw, output)
        }
        LandObservation::Pending { reason } => Ok(pending(&reason, output)),
        // Never a second dispatch: an open PR here means the recorded
        // dispatch is unconfirmed.
        LandObservation::OpenAtReviewedHead { .. } => {
            hold(ctx, row, raw, "unknown", "dispatch-unconfirmed", output)
        }
        LandObservation::Unknown { reason } => unknown(ctx, row, raw, &reason, output),
        LandObservation::IdentityChanged { reason } => {
            hold(ctx, row, raw, "identity-changed", &reason, output)
        }
    }
}
