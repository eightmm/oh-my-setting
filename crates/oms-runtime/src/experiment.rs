//! Experiment contracts reuse native normalization; runtime owns linkage and budgets.
use crate::parser::Request;
use crate::services::LedgerRequest;
use crate::storage::{Runtime, random_id};
use crate::value::*;
use crate::{Result, error, require};
use oms_command_runs::statistics::{mean, stdev};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
mod collaboration;
mod continuation;
mod remote;
pub(crate) use continuation::valid_measurement;
pub use continuation::{checkpoint, next};
const RUNS: &str = ".oms/experiments/runs.jsonl";
const RESERVATIONS: &str = ".oms/experiments/budget-reservations.jsonl";
fn require_legacy_contract(contract: &Value) -> Result<()> {
    require(
        contract.get("matched_fixture") == &Value::Null,
        "matched fixture contracts require experiment evaluate",
    )
}
fn require_writable_contract(contract: &Value) -> Result<()> {
    require(
        contract.get("matched_fixture").opt("arm_axis").is_none(),
        "explicit matched policy contracts require offline experiment evaluate",
    )
}
pub fn validate(raw: &Value) -> Result<Value> {
    if raw
        .object()
        .is_ok_and(|fields| fields.iter().any(|(key, _)| key == b"matched_fixture"))
    {
        validate_matched(raw)?;
    }
    let native = to_native(raw);
    let report = oms_experiment::validate(&native).map_err(error)?;
    Ok(from_native(&report.normalized))
}
fn id(value: &str) -> Result<()> {
    require(
        !value.is_empty()
            && value.len() <= 160
            && value.as_bytes()[0].is_ascii_alphanumeric()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "invalid experiment id",
    )
}
pub fn load(rt: &Runtime<'_>, name: &str) -> Result<Value> {
    id(name)?;
    let raw = rt.json(
        format!(".oms/experiments/contracts/{name}.json"),
        Value::Null,
    )?;
    require(
        raw.object().is_ok(),
        format!("experiment contract not found: {name}"),
    )?;
    validate(&raw)
}
pub fn register(rt: &Runtime<'_>, raw: &Value, name: &str) -> Result<Value> {
    let mut contract = validate(raw)?;
    require_writable_contract(&contract)?;
    let default = format!("experiment-{}", &contract.text("contract_digest")[..16]);
    let name = if name.is_empty() { &default } else { name };
    id(name)?;
    let path = format!(".oms/experiments/contracts/{name}.json");
    let _guard = rt.lock(Path::new(&path))?;
    rt.invalidate(Path::new(&path));
    let old = rt.json(&path, Value::Null)?;
    require(
        old.object().is_err() || old.get("contract_digest") == contract.get("contract_digest"),
        "experiment id already names a different contract",
    )?;
    contract.set("experiment_id", string(name))?;
    contract.set("registered_at", string(&rt.now))?;
    let mut body = sorted_pretty(&contract)?;
    body.push(b'\n');
    rt.write_locked(Path::new(&path), &body, body.len(), &_guard)?;
    Ok(object([
        ("schema", number(1)),
        ("experiment_id", string(name)),
        ("contract_digest", contract.get("contract_digest").clone()),
        ("path", string(path)),
    ]))
}
fn numeric(n: Option<f64>) -> Value {
    n.map(number).unwrap_or(Value::Null)
}
fn integer_zero(value: &Value) -> Option<bool> {
    let Value::Number(raw) = value else {
        return None;
    };
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.bytes().all(|b| b == b'0'))
}
fn result_values(results: &Value, arm: &str, metric: &str, primary: &str) -> Vec<f64> {
    let arm = results.get(arm);
    let v = if metric == primary && arm.array().is_ok() {
        arm
    } else {
        arm.get(metric)
    };
    rows(v).iter().filter_map(finite).collect()
}
fn noise(contract: &Value, baseline: &[f64]) -> (Option<Value>, Option<f64>) {
    let band = contract.get("success").get("noise_band");
    if !band.truth() {
        return (None, Some(0.0));
    }
    let delta = if band.text("mode") == "fixed" {
        finite(band.get("delta"))
    } else if baseline.len() >= 2 {
        stdev(baseline).map(|s| {
            finite(band.get("z")).unwrap_or(0.0) * s * (2.0 / baseline.len() as f64).sqrt()
        })
    } else {
        None
    };
    let mut report = band.clone();
    let _ = report.set("delta", numeric(delta));
    (Some(report), delta)
}
pub fn evaluate(raw: &Value, results: &Value) -> Result<Value> {
    let contract = validate(raw)?;
    require(
        results.object().is_ok(),
        "experiment results must be a JSON object",
    )?;
    if contract.get("matched_fixture") != &Value::Null {
        return evaluate_matched(&contract, results);
    }
    let primary = contract.text("primary_metric");
    let baseline = result_values(results, "baseline", primary, primary);
    let treatment = result_values(results, "treatment", primary, primary);
    require(
        !baseline.is_empty() && !treatment.is_empty(),
        "results must contain finite numeric baseline and treatment values",
    )?;
    let bm = mean(&baseline).unwrap();
    let tm = mean(&treatment).unwrap();
    let delta = tm - bm;
    let improvement = if contract.get("metrics").get("primary").text("direction") == "minimize" {
        -delta
    } else {
        delta
    };
    let expected = rows(contract.get("seeds")).len();
    let mut complete = baseline.len() == expected && treatment.len() == expected;
    let mut passed = true;
    let mut checks = empty();
    for (k, rule) in contract.get("success").get("no_regression").object()? {
        let name = std::str::from_utf8(k).map_err(error)?;
        let l = result_values(results, "baseline", name, primary);
        let r = result_values(results, "treatment", name, primary);
        let ready = l.len() == expected && r.len() == expected;
        let regression = if ready {
            mean(&l).zip(mean(&r)).map(|(l, r)| {
                if rule.text("direction") == "minimize" {
                    r - l
                } else {
                    l - r
                }
            })
        } else {
            None
        };
        let ok = regression.map(|v| v <= finite(rule.get("max_regression")).unwrap_or(0.0));
        complete &= ready;
        passed &= ok == Some(true);
        checks.set(
            name,
            object([
                ("regression", numeric(regression)),
                ("max_regression", rule.get("max_regression").clone()),
                ("direction", rule.get("direction").clone()),
                ("passed", ok.map(b).unwrap_or(Value::Null)),
            ]),
        )?;
    }
    let mut required = vec![];
    let mut invariant_status = empty();
    let mut invariant_complete = true;
    let mut invariant_pass = true;
    for item in rows(contract.get("invariant_pack"))
        .iter()
        .filter(|v| v.get("required") != &b(false))
    {
        let name = item.text("name");
        required.push(name.to_owned());
        let raw = results.get("invariants").get(name);
        let ok = match raw {
            Value::Bool(v) => Some(*v),
            _ => match raw.get("passed") {
                Value::Bool(v) => Some(*v),
                _ => match raw.get("exit") {
                    Value::Bool(v) => Some(!*v),
                    v => integer_zero(v),
                },
            },
        };
        invariant_complete &= ok.is_some();
        invariant_pass &= ok == Some(true);
        invariant_status.set(name, ok.map(b).unwrap_or(Value::Null))?;
    }
    let (noise, band_delta) = noise(&contract, &baseline);
    let threshold = finite(contract.get("success").get("min_improvement")).unwrap_or(0.0);
    let verdict = match band_delta {
        Some(band) if complete && invariant_complete => {
            if improvement >= threshold.max(band) && passed && invariant_pass {
                "supported"
            } else {
                "not_supported"
            }
        }
        _ => "inconclusive",
    };
    let mut out = object([
        ("schema", number(1)),
        ("metric", string(primary)),
        ("baseline_mean", number(bm)),
        ("treatment_mean", number(tm)),
        ("delta", number(delta)),
        ("improvement", number(improvement)),
        ("expected_n", number(expected)),
        ("baseline_n", number(baseline.len())),
        ("treatment_n", number(treatment.len())),
        ("no_regression", checks),
        (
            "invariants",
            object([
                ("required", list(required.iter().map(String::as_str))),
                ("status", invariant_status),
                ("complete", b(invariant_complete)),
                ("passed", b(invariant_pass)),
            ]),
        ),
        ("verdict", string(verdict)),
    ]);
    if let Some(noise) = noise {
        out.set("noise_band", noise)?;
    }
    Ok(out)
}
// Matched receipts are data only: this path never invokes a runtime service or provider.
fn arm_axis(fixture: &Value) -> Result<&str> {
    fixture
        .opt("arm_axis")
        .map(Value::str)
        .unwrap_or(Ok("max_writers"))
}

fn positive_integer(value: &Value) -> bool {
    matches!(value, Value::Number(v) if !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()) && v.bytes().any(|c| c != b'0'))
}

const POLICY_ROLES: [&str; 3] = ["planner", "worker", "reviewer"];

fn pinned_model(value: &Value) -> bool {
    value.str().is_ok_and(|name| {
        !name.is_empty()
            && name == name.trim()
            && name.len() <= 160
            && !matches!(name, "auto" | "provider-default")
            && !name.chars().any(char::is_control)
    })
}

fn fixed_fallback(value: &Value) -> bool {
    value.str() == Ok("") || pinned_model(value)
}

fn pinned_effort(value: &Value) -> bool {
    matches!(
        text(value),
        "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
    )
}

pub(crate) fn validate_matched(raw: &Value) -> Result<()> {
    let fixture = raw.get("matched_fixture");
    let axis = arm_axis(fixture)?;
    if axis == collaboration::AXIS {
        return collaboration::validate_fixture(raw);
    }
    require(
        matches!(
            axis,
            "max_writers"
                | "model"
                | "reasoning_effort"
                | "collaboration"
                | "council_rounds"
                | "consultation"
        ),
        "unsupported matched fixture arm_axis",
    )?;
    let controls = fixture.get("controls");
    require(
        fixture.object().is_ok() && controls.object().is_ok(),
        "matched fixture controls required",
    )?;
    for field in [
        "task_digest",
        "scope_digest",
        "starting_revision",
        "starting_tree",
        "acceptance_criteria",
        "independent_review_floor",
        "effort",
        "stop",
    ] {
        if field == "effort" && axis == "reasoning_effort" {
            continue;
        }
        require(
            !controls.text(field).is_empty(),
            format!("matched fixture {field} required"),
        )?;
    }
    for field in ["task_digest", "scope_digest"] {
        require(
            is_sha256(controls.text(field)),
            format!("matched fixture {field} must be SHA-256"),
        )?;
    }
    let explicit = fixture.opt("arm_axis").is_some();
    if explicit {
        require(
            controls.opt(axis).is_none(),
            "matched arm axis is also a fixed control",
        )?;
    }
    if axis == "reasoning_effort" {
        require(
            controls.opt("effort").is_none(),
            "matched reasoning effort is also a fixed control",
        )?;
    } else if axis != "max_writers" {
        require(
            pinned_effort(controls.get("effort"))
                && controls
                    .opt("reasoning_effort")
                    .is_none_or(|v| v == controls.get("effort")),
            "invalid fixed worker effort",
        )?;
    }
    if axis == "max_writers" {
        require(
            controls.text("consultation") == "off",
            "matched fixture consultation must be off",
        )?;
    } else {
        if let Some(mode) = controls.opt("collaboration") {
            require(
                matches!(text(mode), "off" | "auto"),
                "invalid fixed collaboration",
            )?;
        }
        if axis == "council_rounds" {
            require(
                controls.text("collaboration") == "auto",
                "council rounds require auto collaboration",
            )?;
        }
        require(
            positive_integer(controls.get("max_writers")),
            "fixed max_writers required",
        )?;
        require(
            is_sha256(controls.text("policy_sha256")),
            "fixed autopilot policy digest required",
        )?;
    }
    if explicit {
        if let Some(model) = controls.opt("model") {
            require(pinned_model(model), "invalid fixed worker model")?;
        }
        for role in POLICY_ROLES {
            let route = controls.get("routes").get(role);
            let provider = route.str().unwrap_or_else(|_| route.text("provider"));
            require(
                axis == "max_writers" || matches!(provider, "codex" | "claude" | "antigravity"),
                "frozen autopilot provider required",
            )?;
            if route.object().is_ok() {
                keys(route, &["provider", "routing"], &[])?;
                require(
                    route.get("routing").object().is_ok(),
                    "frozen autopilot route required",
                )?;
                let routing = route.get("routing");
                require(
                    role != "worker"
                        || !matches!(axis, "model" | "reasoning_effort")
                        || routing.opt(axis).is_none(),
                    "matched arm axis is pinned in the fixed worker route",
                )?;
                if role != "worker" || axis != "model" {
                    let model = routing.get("model");
                    require(
                        pinned_model(model)
                            && (role != "worker"
                                || controls.opt("model").is_none_or(|m| m == model)),
                        "invalid fixed route model",
                    )?;
                }
                if let Some(model) = routing.opt("fallback_model") {
                    require(fixed_fallback(model), "invalid fixed fallback model")?;
                }
                if let Some(effort) = routing.opt("reasoning_effort") {
                    require(
                        pinned_effort(effort)
                            && (role != "worker" || effort == controls.get("effort")),
                        "invalid fixed route effort",
                    )?;
                }
            }
        }
    }
    for field in ["routes", "budgets"] {
        require(
            controls.get(field).object().is_ok_and(|v| !v.is_empty()),
            format!("matched fixture {field} required"),
        )?;
    }
    require(
        rows(fixture.get("arm_order")) == [string("baseline"), string("treatment")],
        "matched fixture arm order must be baseline, treatment",
    )?;
    let arms = fixture.get("arms");
    if explicit {
        keys(arms, &["baseline", "treatment"], &[])?;
    }
    for arm in ["baseline", "treatment"] {
        let entry = arms.get(arm);
        if !explicit {
            require(
                entry.object().is_ok_and(|v| v.len() == 1),
                "matched fixture arms may only specify max_writers",
            )?;
            require(
                positive_integer(entry.get(axis)),
                "max_writers must be a positive integer",
            )?;
            continue;
        }
        keys(entry, &[axis], &[])?;
        let value = entry.get(axis);
        let valid = match axis {
            "max_writers" => positive_integer(value),
            "model" => pinned_model(value),
            "reasoning_effort" => pinned_effort(value),
            "collaboration" | "consultation" => matches!(text(value), "off" | "auto"),
            "council_rounds" => value.int().is_ok_and(|n| (0..=3).contains(&n)),
            _ => false,
        };
        require(valid, format!("invalid matched arm {axis}"))?;
    }
    require(
        arms.get("baseline") != arms.get("treatment"),
        if explicit {
            "matched arm settings must differ"
        } else {
            "writer limits must differ"
        },
    )?;
    Ok(())
}

fn is_sha256(value: &str) -> bool {
    hex(value, 64)
}

fn matched_seed(value: &Value) -> Result<String> {
    require(
        matches!(value, Value::Number(n) if { let digits = n.strip_prefix('-').unwrap_or(n); !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) }),
        "matched fixture seed must be an integer",
    )?;
    let key = String::from_utf8(canonical(value)?).map_err(error)?;
    Ok(if key == "-0" { "0".into() } else { key })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Acceptance {
    Pass,
    Fail,
    Error,
}

// Plan records the command, output, plan bytes, repository snapshot and verifier
// manifest separately. Only the short/full forms of the same digest must agree.
fn acceptance_result(row: &Value, terminal: &Value) -> Option<Acceptance> {
    let exit = i32::try_from(row.get("exit").int().ok()?).ok()?;
    let Value::Bool(timed_out) = row.get("timed_out") else {
        return None;
    };
    let Value::Bool(output_limited) = row.get("output_limited") else {
        return None;
    };
    let reason = row.get("reason").str().ok()?;
    if !row.get("schema").is_int(1)
        || row.text("kind") != "acceptance"
        || chrono::DateTime::parse_from_rfc3339(row.text("ts")).is_err()
        || u64::try_from(row.get("duration_s").int().ok()?).is_err()
        || !(hex(row.text("base_sha"), 40) || hex(row.text("base_sha"), 64))
        || row.text("git_ref").strip_prefix("refs/heads/") != Some(terminal.text("branch"))
        || !["plan_sha256", "repo_snapshot_sha256"]
            .iter()
            .all(|k| is_sha256(row.text(k)))
        || !(row.text("manifest_sha256") == "legacy" || is_sha256(row.text("manifest_sha256")))
        || !row
            .get("reuse_context_sha256")
            .str()
            .is_ok_and(|s| s.is_empty() || is_sha256(s))
        || ![
            ("accept_sha256", "accept_sha256_full"),
            ("output_sha256", "output_sha256_full"),
        ]
        .iter()
        .all(|(short, full)| {
            let digest = row.text(full);
            is_sha256(digest) && row.text(short) == &digest[..16]
        })
    {
        return None;
    }
    match (row.text("status"), reason) {
        ("pass", "") if exit == 0 && !timed_out && !output_limited => Some(Acceptance::Pass),
        ("fail", "") if exit != 0 && !timed_out && !output_limited => Some(Acceptance::Fail),
        ("error", "acceptance-timeout") if *timed_out => Some(Acceptance::Error),
        // Plan also emits this reason when the returned buffer exceeds its cap.
        ("error", "acceptance-output-limit") if !timed_out => Some(Acceptance::Error),
        _ => None,
    }
}

// Local final acceptance need not carry a goal-drive run or cycle. Publication
// retains an exact reference to its fresh check. The outer owner is a different
// identity from either run.
fn outcome_bindings(receipt: &Value, terminal: &Value, acceptance: &Value) -> Result<bool> {
    let checked = receipt.get("checked_outcome");
    for field in [
        "owner_id",
        "run_id",
        "cycle",
        "task_id",
        "task_digest",
        "scope_digest",
        "task_sha256",
        "plan_sha256",
        "spec_sha256",
    ] {
        let control = matches!(field, "task_digest" | "scope_digest")
            .then(|| receipt.get("controls").get(field));
        let mut values = [receipt, checked, terminal, acceptance]
            .into_iter()
            .filter_map(|row| row.opt(field))
            .chain(control);
        if let Some(first) = values.next() {
            let valid = match field {
                "cycle" => first.int().is_ok_and(|n| n > 0),
                "task_digest" | "scope_digest" | "task_sha256" | "plan_sha256" | "spec_sha256" => {
                    is_sha256(text(first))
                }
                _ => id(text(first)).is_ok(),
            };
            if !valid
                || values.any(|v| match field {
                    "cycle" => v.int() != first.int(),
                    _ => v.str() != first.str(),
                })
            {
                return Ok(false);
            }
        }
    }

    let contract = terminal.get("contract");
    if contract.opt("land").is_some() {
        // The draft PR reference cannot attest to a completed delivery.
        return Ok(false);
    }
    if terminal.opt("publication").is_none() {
        return Ok(matches!(contract.get("draft_pr"), Value::Bool(draft)
            if !draft || terminal.text("stage") != "done"));
    }
    // All supported failure diagnostics precede the publication intent.
    if terminal.text("stage") != "done" || !matches!(contract.get("draft_pr"), Value::Bool(true)) {
        return Ok(false);
    }
    draft_publication_matches(terminal, acceptance)
}

fn draft_publication_matches(terminal: &Value, acceptance: &Value) -> Result<bool> {
    let contract = terminal.get("contract");
    let publication = terminal.get("publication");
    let request = publication.get("request");
    let reference = request.get("acceptance");
    let pr = publication.get("pr");
    let destination = request.get("destination");
    let review = request.get("review");
    let Some(number) = pr
        .get("number")
        .int()
        .ok()
        .and_then(|n| u64::try_from(n).ok())
    else {
        return Ok(false);
    };
    // Same frozen fields as autonomy's immutable_view, including the owner.
    let immutable = without(
        terminal,
        &[
            "stage",
            "updated",
            "proposal",
            "branch",
            "diagnostic",
            "issue",
            "issue_source_sha256",
            "blocked",
            "adaptive",
            "publication",
        ],
    );
    let review_matches = match contract.text("review_mode") {
        "off" => matches!(request.opt("review"), Some(Value::Null)),
        "gate" | "shadow" => {
            let digest = review.text("sha256");
            keys(review, &["path", "sha256"], &[]).is_ok()
                && is_sha256(digest)
                && review.text("path") == format!(".oms/plan/adaptive/{digest}.json")
                && review == terminal.get("adaptive").get("review")
        }
        _ => false,
    };
    Ok(
        keys(publication, &["request", "intent_sha256", "pr"], &[]).is_ok()
            && number > 0
            && ["repo_slug", "fetch_url", "push_url", "viewer_login"]
                .iter()
                .all(|k| {
                    let s = destination.text(k);
                    !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control)
                })
            && pr.text("url").eq_ignore_ascii_case(&format!(
                "https://github.com/{}/pull/{number}",
                destination.text("repo_slug")
            ))
            && is_sha256(publication.text("intent_sha256"))
            && request.get("schema").is_int(1)
            && Path::new(request.text("state")).is_absolute()
            && (hex(request.text("tree_sha"), 40) || hex(request.text("tree_sha"), 64))
            && request.text("contract_sha256") == sha(canonical(&immutable)?)
            && ["repo", "owner_id", "spec_sha256", "branch"]
                .iter()
                .all(|k| request.get(k) == terminal.get(k))
            && ["base", "base_sha", "remote"]
                .iter()
                .all(|k| !contract.text(k).is_empty() && request.get(k) == contract.get(k))
            && request.get("proposal_sha256") == terminal.get("proposal").get("sha256")
            && request.get("head_sha") == acceptance.get("base_sha")
            && request.get("plan_sha256") == acceptance.get("plan_sha256")
            && request.get("verify_sha256") == acceptance.get("accept_sha256_full")
            && reference.text("run_id").starts_with("publication-accept-")
            && reference.get("run_id") == acceptance.get("run_id")
            && reference.text("sha256") == sha(canonical(acceptance)?)
            && review_matches,
    )
}

// peer::json appends a file terminator to OMS pretty JSON (already newline
// terminated). Autonomy hashes those original files separately from its packet.
fn peer_review_digest_matches(source: &Value, digest: &str) -> bool {
    sorted_pretty(source).is_ok_and(|mut bytes| {
        bytes.extend_from_slice(b"\n\n");
        sha(bytes) == digest
    })
}

fn goal_cycle_acceptance(row: &Value) -> bool {
    row.text("run_id")
        .strip_prefix("goal-")
        .is_some_and(|id| hex(id, 32))
        && row
            .get("cycle")
            .int()
            .is_ok_and(|n| (1..=i128::from(u64::MAX)).contains(&n))
}

// The owner retains a byte-addressed reference. Carry the original packet as
// UTF-8 in the observation so sorting the outer JSON cannot change its digest.
fn blocking_goal_review(checked: &Value) -> bool {
    let terminal = checked.get("terminal");
    let acceptance = checked.get("acceptance");
    let adaptive = terminal.get("adaptive");
    let reference = adaptive.get("review");
    let raw = checked.text("review_evidence");
    let digest = reference.text("sha256");
    if !adaptive.get("schema").is_int(1)
        || raw.len() > 64 * 1024
        || keys(reference, &["path", "sha256"], &[]).is_err()
        || reference.text("path") != format!(".oms/plan/adaptive/{digest}.json")
        || sha(raw) != digest
    {
        return false;
    }
    let Ok(packet) = oms_command_plan::json::parse(raw.as_bytes()) else {
        return false;
    };
    let run = packet.text("run");
    let directory = packet.text("directory");
    let verifier = packet.get("verification");
    let scope = packet.get("scope");
    let verdict = packet.get("verdict");
    let head = acceptance.text("base_sha");
    let base = terminal.get("contract").text("base_sha");
    let command = acceptance.text("accept_sha256_full");
    let reviewer = terminal.get("providers").text("reviewer");
    let criterion = format!("criterion-plan-acceptance-{}", &command[..10]);
    if !packet.get("schema").is_int(1)
        || packet.text("kind") != "autopilot-review-evidence"
        || packet.text("purpose") != "goal"
        || packet.text("owner_id") != terminal.text("owner_id")
        || packet.text("spec_sha256") != terminal.text("spec_sha256")
        || packet.text("head") != head
        || !hex(packet.text("tree"), head.len())
        || packet.text("plan_sha256") != acceptance.text("plan_sha256")
        || packet.text("verify_sha256") != command
        || id(run).is_err()
        || !directory
            .strip_prefix(".oms/artifacts/autopilot-review-")
            .is_some_and(|s| hex(s, 32))
        || !["findings_sha256", "outcome_sha256"]
            .iter()
            .all(|k| is_sha256(packet.text(k)))
        || !peer_review_digest_matches(scope, packet.text("scope_sha256"))
        || !peer_review_digest_matches(verdict, packet.text("verdict_sha256"))
    {
        return false;
    }
    let time = chrono::DateTime::parse_from_rfc3339;
    let (Ok(accepted), Ok(started), Ok(verified), Ok(parked)) = (
        time(acceptance.text("ts")),
        time(scope.text("ts")),
        time(verifier.text("ts")),
        time(terminal.text("updated")),
    ) else {
        return false;
    };
    if accepted > parked || started > verified || verified > parked {
        return false;
    }
    // On replay, capture can fail while the owner still references a prior
    // packet. A retained capture failure on this snapshot supersedes that vote.
    let cause = checked.get("cause");
    if cause.text("phase") == "semantic-review"
        && (cause.text("kind") != "autopilot-failure"
            || cause.text("owner_id") != terminal.text("owner_id")
            || cause.text("head") == head && !time(cause.text("ts")).is_ok_and(|t| t < verified))
    {
        return false;
    }
    // review_once pins one provider and requests no debate rounds.
    let [seat] = rows(verdict.get("seats")) else {
        return false;
    };
    if verdict.text("head") != head
        || verdict.text("base") != base
        || verdict.text("run") != run
        || !verdict.get("overall").is_int(1)
        || reviewer == terminal.get("providers").text("worker")
        || seat.text("provider") != reviewer
        || seat.text("verdict") != "fail"
        || !seat.get("round").is_int(0)
        || seat.opt("detail").is_some()
        || !seat.text("artifact").starts_with(&format!("{reviewer}-"))
        || !seat.text("artifact").ends_with(&format!("-{run}.md"))
        || seat.text("artifact").contains('/')
    {
        return false;
    }

    let context = scope.get("criterion_context");
    let dependencies = context.get("dependency_digests");
    let Ok(mut covers) = scope.get("covers").strings() else {
        return false;
    };
    if !covers.contains(&criterion.as_str()) {
        covers.push(&criterion);
    }
    if !scope.get("schema").is_int(1)
        || scope.text("kind") != "review-scope"
        || scope.text("head") != head
        || scope.text("base") != base
        || !matches!(scope.get("tracked_clean"), Value::Bool(true))
        || !matches!(scope.get("incremental"), Value::Bool(false))
        || !matches!(scope.get("diff_included"), Value::Bool(true))
        || !is_sha256(scope.text("diff_sha256"))
        || context.object().is_err()
        || hash(context).as_deref() != Ok(scope.text("criteria_sha256"))
        || dependencies
            .opt("PROJECT.md")
            .is_some_and(|d| text(d) != packet.text("spec_sha256"))
        || dependencies
            .opt(".oms/plan/tasks.json")
            .is_some_and(|d| text(d) != packet.text("plan_sha256"))
        || !verifier.get("schema").is_int(1)
        || verifier.text("kind") != "review-verify"
        || verifier.text("provider") != "local"
        || verifier.text("operation_id") != run
        || verifier.text("verified_head") != head
        || !verifier.get("exit").is_int(0)
        || verifier.get("covers").strings() != Ok(covers)
        || ["plan_id", "active_task_id", "dependency_digests"]
            .iter()
            .any(|key| verifier.opt(key).is_none() || verifier.get(key) != context.get(key))
        || verifier.text("source") != format!("{directory}/_verify-scope-{run}.json")
        || verifier.text("artifact") != format!("{directory}/_verify-{run}.md")
        || !is_sha256(verifier.text("source_sha256"))
    {
        return false;
    }
    // A finished blocking vote and mechanical pass establish the gate result.
    // The producer separately marks a verified blocking finding as corrective.
    let Ok(findings) = packet.get("findings").array() else {
        return false;
    };
    let Ok(allowed) =
        oms_contract_markdown::scope::normalize_list(terminal.get("contract").text("allowed"))
    else {
        return false;
    };
    matches!(packet.get("corrective"), Value::Bool(v) if *v == !findings.is_empty())
        && findings.len() <= 32
        && findings.iter().all(|f| {
            let file = f.text("file");
            f.get("schema").is_int(1)
                && f.text("kind") == "review-finding"
                && oms_command_plan::decision::relative(file).is_ok()
                && !file.starts_with(".oms/")
                && !file.starts_with(".git/")
                && allowed
                    .iter()
                    .any(|p| p == "." || Path::new(file).starts_with(p))
                && f.text("scope") == format!("_scope-{run}.json")
                && f.text("run") == run
                && f.text("seat") == reviewer
                && f.text("severity") == "blocking"
                && matches!(f.get("quote_found"), Value::Bool(true))
                && matches!(f.text("line_anchor_status"), "verified" | "relocated")
                && f.text("diff_sha256") == scope.text("diff_sha256")
                && is_sha256(f.text("source_sha256"))
        })
}

fn supported_outcome(receipt: &Value) -> Result<bool> {
    let checked = receipt.get("checked_outcome");
    let terminal = checked.get("terminal");
    let acceptance = checked.get("acceptance");
    let proposal = terminal.get("proposal");
    let spec = terminal.text("spec_sha256");
    if !terminal.get("schema").is_int(1)
        || terminal.text("kind") != "autopilot-run"
        || !is_sha256(spec)
        || !Path::new(terminal.text("repo")).is_absolute()
        || chrono::DateTime::parse_from_rfc3339(terminal.text("updated")).is_err()
        || !Path::new(proposal.text("path")).is_absolute()
        || !is_sha256(proposal.text("sha256"))
        || !terminal
            .text("owner_id")
            .strip_prefix("owner_")
            .is_some_and(|s| hex(s, 32))
        || !terminal
            .text("branch")
            .strip_prefix("oms/autopilot-")
            .and_then(|s| s.strip_prefix(&spec[..12]))
            .is_some_and(|suffix| {
                suffix.is_empty()
                    || suffix.strip_prefix("-r").is_some_and(|n| {
                        !n.is_empty()
                            && !n.starts_with('0')
                            && n.bytes().all(|c| c.is_ascii_digit())
                    })
            })
        || !outcome_bindings(receipt, terminal, acceptance)?
    {
        return Ok(false);
    }
    let result = acceptance_result(acceptance, terminal);
    if terminal.text("stage") == "done" {
        return Ok(receipt.text("outcome") == "verified"
            && terminal.opt("diagnostic").is_none()
            && result == Some(Acceptance::Pass));
    }
    let diagnostic = terminal.get("diagnostic");
    let reason = diagnostic.text("reason_code");
    if terminal.text("stage") != "parked"
        || diagnostic.text("phase") != "autopilot"
        || reason.is_empty()
        || diagnostic.text("reason") != reason
        || diagnostic.text("semantic_verdict") != "unknown"
        || diagnostic.get("evidence_path").str() != Ok("")
        || (!matches!(acceptance, Value::Null) && result.is_none())
    {
        return Ok(false);
    }
    // Goal-drive checks at cycle entry, before dispatch, candidate review and
    // landing. AE-08 captures that last Plan row even if work then parks.
    let cycle_result = result.filter(|_| goal_cycle_acceptance(acceptance));
    let pre_landing = matches!(acceptance, Value::Null) || cycle_result == Some(Acceptance::Fail);
    let contract = terminal.get("contract");
    Ok(receipt.text("outcome") == "failed"
        && match reason {
            "final-acceptance-failed" | "post-review-acceptance-failed" => {
                matches!(result, Some(Acceptance::Fail | Acceptance::Error))
            }
            "acceptance-command-error" => cycle_result == Some(Acceptance::Error),
            "tasks-exhausted" | "replan-budget-used" | "stuck" | "cycles-exhausted" => {
                cycle_result == Some(Acceptance::Fail)
            }
            "semantic-review-failed" => {
                contract.text("review_mode") == "gate"
                    // Earlier milestones use their own task checks and review.
                    && contract.opt("milestones").is_none_or(|items| {
                        items.array().is_ok_and(|items| !items.is_empty()
                            && terminal.get("adaptive").get("milestone_index").is_int(items.len() as i128 - 1))
                    })
                    && result == Some(Acceptance::Pass)
                    && ((acceptance.opt("run_id").is_none() && acceptance.opt("cycle").is_none())
                        || goal_cycle_acceptance(acceptance))
                    && blocking_goal_review(checked)
            }
            "task-failed" => pre_landing,
            "candidate-second-blocking-fail" | "candidate-reapplied-blocking-fail" => {
                pre_landing
                    && contract.text("review_mode") == "gate"
                    && contract
                        .get("candidate_review_version")
                        .is_int(oms_command_plan::candidate_review::VERSION.into())
                    && (reason != "candidate-reapplied-blocking-fail"
                        || matches!(contract.get("reapply_on_drift"), Value::Bool(true)))
            }
            _ => false,
        })
}

// The existing AE-08 producer retains the autopilot receipt under checked_outcome.
// This compares frozen policy choices. Its route cannot attest to served model,
// applied compute, or the project's optional peer consultation policy.
fn policy_hold(
    axis: &str,
    expected: &Value,
    controls: &Value,
    receipt: &Value,
) -> Result<Option<&'static str>> {
    let checked = receipt.get("checked_outcome");
    let terminal = checked.get("terminal");
    if !supported_outcome(receipt)? {
        return Ok(Some("unproven_outcome"));
    }
    let contract = terminal.get("contract");
    if contract.opt("mixed_execution").is_some() {
        return Ok(Some("mixed_execution_route"));
    }
    if axis == "max_writers" {
        if canonical(contract.get(axis))? != canonical(expected)? {
            return Ok(Some("arm_setting_mismatch"));
        }
        if contract.get("base_sha") != controls.get("starting_revision") {
            return Ok(Some("policy_controls_mismatch"));
        }
        // The legacy-shaped controls always declare consultation off. No
        // retained writer receipt proves that project consultation setting.
        return Ok(Some("unproven_consultation_policy"));
    }
    if axis == "consultation"
        || controls.opt("consultation").is_some()
        || receipt.opt("consultation").is_some()
    {
        return Ok(Some("unproven_consultation_policy"));
    }
    let routing = terminal.get("routing");
    let worker = routing.get("worker");
    if !matches!(contract.text("collaboration"), "off" | "auto")
        || !contract
            .get("max_writers")
            .int()
            .is_ok_and(|n| (1..=16).contains(&n))
        || !(hex(contract.text("base_sha"), 40) || hex(contract.text("base_sha"), 64))
        || contract.text("base").is_empty()
        || contract.text("remote").is_empty()
        || !contract
            .get("initial_tasks")
            .int()
            .is_ok_and(|n| (1..=12).contains(&n))
        || !contract
            .get("replan_tasks")
            .int()
            .is_ok_and(|n| (1..=2).contains(&n))
        || !matches!(contract.text("review_mode"), "shadow" | "gate" | "off")
        || contract.text("allowed").is_empty()
        || !["allow_verifier_change", "auto_repair", "retry_known"]
            .iter()
            .all(|k| matches!(contract.get(k), Value::Bool(_)))
        || contract.get("allow_floor_change").str().is_err()
        || !contract
            .get("max_cycles")
            .int()
            .is_ok_and(|n| (1..=10).contains(&n))
        || routing.get("provider_timeout").str().is_err()
        || !POLICY_ROLES.iter().all(|role| {
            let route = routing.get(role);
            pinned_model(route.get("model"))
                && pinned_effort(route.get("reasoning_effort"))
                && fixed_fallback(route.get("fallback_model"))
                && route.get("timeout").str().is_ok()
        })
    {
        return Ok(Some("missing_policy_observation"));
    }
    if contract.get("base_sha") != controls.get("starting_revision")
        || (axis != "reasoning_effort" && worker.get("reasoning_effort") != controls.get("effort"))
        || receipt
            .opt("effort")
            .is_some_and(|e| e != worker.get("reasoning_effort"))
    {
        return Ok(Some("policy_controls_mismatch"));
    }
    // Digest the producer's entire contract and all role routes, masking only
    // the declared setting. An off arm has no active council. Normalize it to
    // the default for comparison with an explicitly recorded auto-arm council.
    let Ok(council) = oms_command_plan::discussion::CouncilComposition::retained(contract) else {
        return Ok(Some("invalid_council_observation"));
    };
    if (contract.text("collaboration") == "auto") != contract.opt("council").is_some() {
        return Ok(Some("unproven_council_selection"));
    }
    let council = council.value();
    for (field, actual) in [
        ("max_writers", contract.get("max_writers")),
        ("collaboration", contract.get("collaboration")),
        ("council_rounds", council.get("rounds")),
        ("model", worker.get("model")),
        ("reasoning_effort", worker.get("reasoning_effort")),
    ] {
        if field != axis {
            for declared in [controls.opt(field), receipt.opt(field)]
                .into_iter()
                .flatten()
            {
                if canonical(declared)? != canonical(actual)? {
                    return Ok(Some("policy_controls_mismatch"));
                }
            }
        }
    }
    let mut fixed_contract = contract.clone();
    fixed_contract.set("council", council.clone())?;
    let mut fixed_routing = routing.clone();
    let observed = match axis {
        "model" | "reasoning_effort" => {
            fixed_routing.set("worker", without(worker, &[axis]))?;
            worker.get(axis)
        }
        "collaboration" => {
            fixed_contract = without(&fixed_contract, &["collaboration"]);
            contract.get("collaboration")
        }
        "council_rounds" => {
            fixed_contract.set("council", without(&council, &["rounds"]))?;
            council.get("rounds")
        }
        _ => return Err(error("unsupported matched policy axis")),
    };
    if canonical(observed)? != canonical(expected)?
        || canonical(receipt.get(axis))? != canonical(expected)?
    {
        return Ok(Some("arm_setting_mismatch"));
    }
    let providers = terminal.get("providers");
    if keys(providers, &POLICY_ROLES, &[]).is_err()
        || !POLICY_ROLES.iter().all(|role| {
            let declared = controls.get("routes").get(role);
            if declared.object().is_ok() {
                declared.get("provider") == providers.get(role)
                    && declared.get("routing") == fixed_routing.get(role)
            } else {
                declared == providers.get(role)
            }
        })
    {
        return Ok(Some("policy_controls_mismatch"));
    }
    let mut fixed_policy = pick(terminal, &["spec_sha256", "providers"]);
    fixed_policy.set("contract", fixed_contract)?;
    fixed_policy.set("routing", fixed_routing)?;
    Ok(
        (sha(canonical(&fixed_policy)?) != controls.text("policy_sha256"))
            .then_some("policy_controls_mismatch"),
    )
}

fn evaluate_matched(contract: &Value, results: &Value) -> Result<Value> {
    let fixture = contract.get("matched_fixture");
    let axis = arm_axis(fixture)?;
    if axis == collaboration::AXIS {
        return collaboration::evaluate_fixture(contract, results);
    }
    let explicit = fixture.opt("arm_axis").is_some();
    // Implicit writer fixtures retain the original JSON numeric equality.
    let measured_true = |value: &Value| {
        if explicit {
            matches!(value, Value::Bool(true))
        } else {
            value == &b(true)
        }
    };
    let controls = fixture.get("controls");
    let seeds = rows(contract.get("seeds"));
    let registered = seeds
        .iter()
        .map(matched_seed)
        .collect::<Result<BTreeSet<_>>>()?;
    let observations = results
        .get("observations")
        .array()
        .map_err(|_| error("matched observations must be an array"))?;
    let mut cells: [BTreeMap<String, Value>; 2] = [BTreeMap::new(), BTreeMap::new()];
    let controls_bytes = canonical(controls)?;
    let mut holds: [BTreeMap<String, &str>; 2] = Default::default();
    let mut seen_owners = BTreeSet::new();
    let mut repeated_owners = BTreeSet::new();
    for observation in observations {
        let receipt = observation.get("receipt");
        require(receipt.object().is_ok(), "matched receipt required")?;
        require(
            observation.text("receipt_sha256") == sha(canonical(receipt)?),
            "matched receipt digest mismatch",
        )?;
        require(
            receipt.get("contract_digest") == contract.get("contract_digest"),
            "matched contract digest mismatch",
        )?;
        let arm = match receipt.text("arm") {
            "baseline" => 0,
            "treatment" => 1,
            _ => return Err(error("unknown matched arm")),
        };
        let seed = matched_seed(receipt.get("seed"))?;
        require(registered.contains(&seed), "foreign matched seed")?;
        let expected = fixture.get("arms").get(receipt.text("arm")).get(axis);
        let same_controls = if explicit {
            canonical(receipt.get("controls"))? == controls_bytes
        } else {
            receipt.get("controls") == controls
        };
        if axis == "max_writers" {
            require(same_controls, "matched controls mismatch")?;
            require(
                if explicit {
                    canonical(receipt.get(axis))? == canonical(expected)?
                } else {
                    receipt.get(axis) == expected
                },
                "matched writer limit mismatch",
            )?;
        }
        let evidence = receipt.get("producer_evidence");
        require(
            !evidence.text("source").is_empty()
                && evidence.get("record").object().is_ok()
                && is_sha256(evidence.text("sha256")),
            "matched producer evidence required",
        )?;
        require(
            evidence.text("sha256") == sha(canonical(evidence.get("record"))?),
            "matched producer evidence digest mismatch",
        )?;
        require(
            canonical(evidence.get("record"))?
                == canonical(&without(receipt, &["producer_evidence"]))?,
            "matched producer evidence binding mismatch",
        )?;
        require(
            matches!(receipt.text("outcome"), "verified" | "failed" | "held"),
            "invalid matched outcome",
        )?;
        let same_stop = receipt.get("stop") == controls.get("stop");
        if axis == "max_writers" {
            require(same_stop, "matched stop mismatch")?;
        }
        if explicit {
            let owner = receipt
                .get("checked_outcome")
                .get("terminal")
                .text("owner_id");
            if !owner.is_empty() && !seen_owners.insert(owner) {
                repeated_owners.insert(owner);
            }
            let reason = if !measured_true(receipt.get("measurement_valid")) {
                Some("invalid_measurement")
            } else if same_controls && same_stop {
                policy_hold(axis, expected, controls, receipt)?
            } else {
                Some("matched_controls_mismatch")
            };
            if let Some(reason) = reason {
                holds[arm].insert(seed.clone(), reason);
            }
        }
        require(
            cells[arm].insert(seed, receipt.clone()).is_none(),
            "duplicate matched cell",
        )?;
    }
    for (arm, rows) in cells.iter().enumerate() {
        for (key, row) in rows {
            if repeated_owners.contains(row.get("checked_outcome").get("terminal").text("owner_id"))
            {
                holds[arm].entry(key.clone()).or_insert("duplicate_owner");
            }
        }
    }
    let metrics = [
        "verified_completion",
        "human_intervention",
        "human_relays",
        "elapsed_seconds",
        "logical_operations",
        "physical_entries",
        "all_role_tokens",
        "rework",
    ];
    let mut paired_cells: [BTreeMap<String, Value>; 2] = [BTreeMap::new(), BTreeMap::new()];
    let mut arm_reports = empty();
    for (arm, name) in ["baseline", "treatment"].iter().enumerate() {
        let mut counts = [0usize; 4];
        let mut cell_reports = Vec::new();
        for seed in seeds {
            let key = matched_seed(seed)?;
            let row = cells[arm].get(&key);
            let hold = holds[arm].get(&key);
            let state = match row.filter(|r| measured_true(r.get("measurement_valid"))) {
                Some(_) if hold.is_some() => "held",
                Some(r) => r.text("outcome"),
                None => "missing",
            };
            counts[match state {
                "verified" => 0,
                "failed" => 1,
                "held" => 2,
                _ => 3,
            }] += 1;
            let mut values = empty();
            if let Some(r) = row.filter(|_| {
                hold.is_none()
                    && (matches!(state, "verified" | "failed") || (!explicit && state == "held"))
            }) {
                values.set(
                    "verified_completion",
                    number(if state == "verified" { 1 } else { 0 }),
                )?;
                for metric in metrics.iter().skip(1).filter(|m| **m != "all_role_tokens") {
                    let value = r.get("metrics").get(metric);
                    if finite(value).is_some_and(|n| n >= 0.0) {
                        values.set(metric, value.clone())?;
                    }
                }
                let usage = r.get("usage");
                let role_values = usage.get("roles");
                let routes = controls.get("routes").object()?;
                let role_rows = role_values.object().unwrap_or(&[]);
                if !usage.text("basis").is_empty()
                    && measured_true(usage.get("coverage_complete"))
                    && integer_zero(usage.get("unattributed_calls")) == Some(true)
                    && usage
                        .get("missing_roles")
                        .array()
                        .is_ok_and(|r| r.is_empty())
                    && routes.len() == role_rows.len()
                    && routes.iter().all(|(k, _)| {
                        role_rows
                            .iter()
                            .any(|(rk, v)| rk == k && finite(v).is_some_and(|n| n >= 0.0))
                    })
                {
                    let total: f64 = role_rows.iter().filter_map(|(_, v)| finite(v)).sum();
                    if total.is_finite() {
                        values.set("all_role_tokens", number(total))?;
                    }
                }
                paired_cells[arm].insert(key, object([("exit", number(0)), ("metrics", values)]));
            }
            let mut cell = object([("seed", seed.clone()), ("outcome", string(state))]);
            if explicit && let Some(r) = row {
                cell.set("observed_outcome", r.get("outcome").clone())?;
            }
            if let Some(reason) = hold {
                cell.set("pair_hold", string(reason))?;
            }
            cell_reports.push(cell);
        }
        arm_reports.set(
            name,
            object([
                ("verified", number(counts[0])),
                ("failed", number(counts[1])),
                ("held", number(counts[2])),
                ("missing", number(counts[3])),
                ("cells", a(cell_reports)),
            ]),
        )?;
    }
    // Token deltas require the same measurement basis on both receipts.
    for seed in seeds {
        let key = matched_seed(seed)?;
        let bases = cells[0]
            .get(&key)
            .zip(cells[1].get(&key))
            .map(|(l, r)| (l.get("usage").text("basis"), r.get("usage").text("basis")));
        if !matches!(bases, Some((l, r)) if !l.is_empty() && l == r) {
            for arm in &mut paired_cells {
                if let Some(row) = arm.get_mut(&key) {
                    let m = without(row.get("metrics"), &["all_role_tokens"]);
                    row.set("metrics", m)?;
                }
            }
        }
    }
    let normalized_seeds = seeds
        .iter()
        .map(|seed| {
            if matched_seed(seed).as_deref() == Ok("0") {
                number(0)
            } else {
                seed.clone()
            }
        })
        .collect::<Vec<_>>();
    let mut reports = empty();
    for metric in metrics {
        let mut report = paired_summary(paired_cells.each_ref(), &normalized_seeds, metric)?;
        let mut reasons = Vec::new();
        for missing in rows(report.get("missing")) {
            let seed = missing.get("seed");
            let key = matched_seed(seed)?;
            let reason = |arm: usize| {
                if !cells[arm].contains_key(&key) {
                    "missing_cell"
                } else if cells[arm]
                    .get(&key)
                    .is_some_and(|r| !measured_true(r.get("measurement_valid")))
                {
                    "invalid_measurement"
                } else if let Some(reason) = holds[arm].get(&key) {
                    reason
                } else if metric == "all_role_tokens" {
                    "incomplete_or_incompatible_usage"
                } else {
                    "measurement_unavailable"
                }
            };
            reasons.push(object([
                ("seed", seed.clone()),
                (
                    "baseline",
                    if missing.get("baseline_missing").truth() {
                        string(reason(0))
                    } else {
                        Value::Null
                    },
                ),
                (
                    "treatment",
                    if missing.get("treatment_missing").truth() {
                        string(reason(1))
                    } else {
                        Value::Null
                    },
                ),
            ]));
        }
        let deltas = rows(report.get("pairs"))
            .iter()
            .map(|pair| pair.get("treatment_minus_baseline").clone())
            .collect::<Vec<_>>();
        report.set(
            "raw_deltas",
            if deltas.is_empty() {
                Value::Null
            } else {
                a(deltas)
            },
        )?;
        report.set("missing_reasons", a(reasons))?;
        reports.set(metric, report)?;
    }
    let mut report = object([
        ("schema", number(1)),
        ("contract_digest", contract.get("contract_digest").clone()),
        ("live_results", string("unknown")),
        ("planned_pairs", number(seeds.len())),
        ("arms", arm_reports),
        ("metrics", reports),
    ]);
    if explicit {
        report.set("arm_axis", string(axis))?;
        report.set("arm_settings", fixture.get("arms").clone())?;
        if axis != "max_writers" {
            report.set("policy_basis", string("autopilot-run frozen policy"))?;
        }
    }
    Ok(report)
}

pub fn budget_status(rt: &Runtime<'_>, contract: &Value, experiment_id: &str) -> Result<Value> {
    let budget = contract.get("budget");
    if budget.object().is_err() {
        return Ok(Value::Null);
    }
    let mut out = empty();
    if let Some(limit) = budget.opt("runs") {
        let digest = contract.get("contract_digest");
        let mut used = BTreeSet::new();
        for (index, row) in rt.rows(RUNS)?.into_iter().enumerate() {
            if row.get("contract_digest") == digest {
                used.insert(if row.text("run_id").is_empty() {
                    format!("row-{index}")
                } else {
                    row.text("run_id").into()
                });
            }
        }
        let mut held = BTreeMap::new();
        let mut settled = BTreeMap::new();
        for row in rt.rows(RESERVATIONS)? {
            if row.get("contract_digest") != digest || row.text("run_id").is_empty() {
                continue;
            }
            if row.text("kind") == "reserved" {
                held.insert(row.text("run_id").to_owned(), row);
            } else if row.text("kind") == "settled" {
                settled.insert(
                    row.text("run_id").to_owned(),
                    row.text("outcome").to_owned(),
                );
            }
        }
        for (run_id, outcome) in &settled {
            if outcome == "used" {
                used.insert(run_id.clone());
            }
        }
        let mut live = vec![];
        let mut stale = vec![];
        for (run_id, row) in held {
            if used.contains(&run_id) || settled.contains_key(&run_id) {
                continue;
            }
            let age = chrono::DateTime::parse_from_rfc3339(row.text("created_at"))
                .ok()
                .and_then(|created| {
                    chrono::DateTime::parse_from_rfc3339(&rt.now)
                        .ok()
                        .map(|now| (now.timestamp() - created.timestamp()).max(0))
                });
            let mut item = object([
                ("run_id", string(&run_id)),
                ("pid", row.get("pid").clone()),
                ("host", row.get("host").clone()),
                ("age_seconds", age.map(number).unwrap_or(Value::Null)),
            ]);
            let gone = if age.is_some_and(|v| v > 3600) {
                if let Ok(pid) = row.get("pid").int() {
                    if let Ok(pid) = u32::try_from(pid) {
                        pid > 0
                            && rt
                                .services
                                .reservation_process_gone(row.text("host"), pid)?
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if gone {
                item.set("message",string(format!("stale reservation: run {run_id} (pid {} on {} gone, {}s old) is not counted against the budget; its row stays in .oms/experiments/budget-reservations.jsonl",row.get("pid").int().unwrap_or(0),row.text("host"),age.unwrap_or(0))))?;
                stale.push(item)
            } else {
                live.push(item)
            }
        }
        let used = used.len();
        let count = live.len();
        let mut runs = object([
            ("limit", limit.clone()),
            ("used", number(used)),
            ("reserved", number(count)),
            ("remaining", subtract_count(limit, used + count)?),
            (
                "exceeded",
                b(subtract_count(limit, used + count)?.is_int(0)),
            ),
            ("stale", a(stale)),
        ]);
        if count > 0 {
            runs.set("reserved_runs", a(live))?;
        }
        out.set("runs", runs)?;
    }
    if let Some(limit) = budget.opt("gpu_hours") {
        let mut usage = rt.services.experiment_gpu_usage(&rt.repo, experiment_id)?;
        usage.set("limit", limit.clone())?;
        usage.set(
            "exceeded",
            finite(usage.get("used"))
                .zip(finite(limit))
                .map(|(a, c)| b(a >= c))
                .unwrap_or(Value::Null),
        )?;
        out.set("gpu_hours", usage)?;
    }
    if let Some(limit) = budget.opt("final_evals") {
        out.set("final_evals",object([("limit",limit.clone()),("used",Value::Null),("note",string("not counted: this branch records no evaluation on a final split; the run-ledger test-split-count change (branch oms/run-ledger-test-split-count) counts them"))]))?;
    }
    Ok(out)
}
fn budget_refusal(runs: &Value) -> Result<String> {
    let held = runs.get("reserved").int()?;
    let count = runs.get("used").int()? + held;
    let limit = runs.get("limit").int()?;
    let detail = if held == 0 {
        "recorded for this contract".to_owned()
    } else {
        format!("recorded or reserved for this contract ({held} reserved by a run in progress)")
    };
    Ok(format!(
        "run budget spent: {count} of {limit} run(s) {detail}; pass --reason to run past it"
    ))
}
fn reserve(
    rt: &Runtime<'_>,
    contract: &Value,
    experiment_id: &str,
    run_id: &str,
    reason: &str,
    source: &str,
) -> Result<(bool, String)> {
    if contract.get("budget").opt("runs").is_none() {
        return Ok((false, String::new()));
    }
    let _guard = rt.lock(Path::new(RESERVATIONS))?;
    rt.invalidate(Path::new(RESERVATIONS));
    rt.invalidate(Path::new(RUNS));
    let budget = budget_status(rt, contract, experiment_id)?;
    let runs = budget.get("runs");
    let mut override_reason = String::new();
    if runs.get("exceeded").truth() {
        require(!reason.trim().is_empty(), budget_refusal(runs)?)?;
        override_reason = bounded(reason, 300);
    }
    let mut row = object([
        ("schema", number(1)),
        ("kind", string("reserved")),
        ("run_id", string(run_id)),
        ("experiment_id", string(experiment_id)),
        ("contract_digest", contract.get("contract_digest").clone()),
        ("source", string(source)),
        ("created_at", string(&rt.now)),
        ("pid", number(std::process::id())),
        ("host", string(rt.services.host_name()?)),
    ]);
    if !override_reason.is_empty() {
        row.set("budget_override_reason", string(&override_reason))?;
    }
    rt.append_locked(Path::new(RESERVATIONS), &row, &_guard)?;
    Ok((true, override_reason))
}
fn settle(
    rt: &Runtime<'_>,
    contract: &Value,
    run_id: &str,
    outcome: &str,
    reason: &str,
) -> Result<()> {
    let mut row = object([
        ("schema", number(1)),
        ("kind", string("settled")),
        ("run_id", string(run_id)),
        ("contract_digest", contract.get("contract_digest").clone()),
        ("outcome", string(outcome)),
        ("created_at", string(&rt.now)),
    ]);
    if !reason.is_empty() {
        row.set("reason", string(bounded(reason, 300)))?;
    }
    rt.append(Path::new(RESERVATIONS), &row)
}
pub fn record_run(rt: &Runtime<'_>, r: &Request) -> Result<(Value, i32)> {
    if r.text("profile", "trusted-local")? == "remote" {
        require_legacy_contract(&load(rt, r.text("id", "")?)?)?;
        return remote::run(rt, r);
    }
    require(
        !r.has("target") && !r.has("snapshot") && !r.has("run-id"),
        "--target, --snapshot and --run-id require --profile remote",
    )?;
    let name = r.text("id", "")?;
    let contract = load(rt, name)?;
    require_legacy_contract(&contract)?;
    let arm = r.text("arm", "")?;
    let seed_value = r.integer_value("seed", 0)?;
    let seed = String::from_utf8(canonical(&seed_value)?).map_err(error)?;
    require(
        ["baseline", "treatment"].contains(&arm),
        "experiment arm must be baseline or treatment",
    )?;
    require(
        rows(contract.get("seeds"))
            .iter()
            .map(canonical)
            .collect::<Result<Vec<_>>>()?
            .iter()
            .any(|v| v.as_slice() == seed.as_bytes()),
        format!("seed {seed} was not pre-registered"),
    )?;
    let metrics = rt.user_path(
        r.os("metrics")
            .ok_or_else(|| error("metrics path is required"))?,
    )?;
    let before = rt.read_optional_user(metrics.as_os_str(), crate::storage::MAX_STATE)?;
    require(
        before.is_none() || r.has("allow-existing-metrics"),
        "metrics file already exists; refuse stale reuse unless --allow-existing-metrics is explicit",
    )?;
    let run_id = random_id("experiment-run-")?;
    let profile = r.text("profile", "trusted-local")?;
    let backend = crate::backend::request(rt, r, profile, 86400)?;
    let (reserved, override_reason) =
        reserve(rt, &contract, name, &run_id, r.text("reason", "")?, "run")?;
    let execution = (|| {
        if profile == "trusted-local" {
            let result = rt.services.run_ledger(
                &rt.repo,
                &LedgerRequest {
                    operation_id: run_id.clone(),
                    argv: r.tail.clone(),
                    metrics: before.as_ref().map(|_| metrics.clone()),
                    file: Some("docs/EXPERIMENTS.jsonl".into()),
                    note: format!("experiment={name} arm={arm} seed={seed} contract-run"),
                    research: empty(),
                    no_gate: false,
                    reason: String::new(),
                    wall: backend.wall,
                },
            )?;
            require(
                !result.ledger_id.is_empty(),
                "the run ledger did not record this run; refusing an unrecorded experiment result",
            )?;
            Ok((
                object([("receipt", Value::Null), ("operation_id", string(&run_id))]),
                result.output.exit,
                result.ledger_id,
            ))
        } else {
            let mut backend = backend.clone();
            backend.log = Some(format!(".oms/experiments/logs/{run_id}.log").into());
            let result = crate::backend::execute(rt, &backend)?;
            Ok((result.receipt, result.exit, String::new()))
        }
    })();
    let (receipt, rc, ledger_id) = match execution {
        Ok(v) => v,
        Err(e) => {
            if reserved {
                settle(
                    rt,
                    &contract,
                    &run_id,
                    "released",
                    &format!("run ended without a record: {e}"),
                )?;
            }
            return Err(e);
        }
    };
    let after = rt.read_optional_user(metrics.as_os_str(), crate::storage::MAX_STATE)?;
    let stale = before
        .as_ref()
        .zip(after.as_ref())
        .is_some_and(|(l, r)| l.len() == r.len() && sha(l) == sha(r));
    let data = if stale {
        Value::Null
    } else {
        after
            .as_ref()
            .map(|v| parse(v))
            .transpose()?
            .unwrap_or(Value::Null)
    };
    let mut numeric_metrics = empty();
    for (k, _) in contract.get("metric_specs").object()? {
        let name = std::str::from_utf8(k).map_err(error)?;
        if let Some(value) = finite(data.get(name)) {
            numeric_metrics.set(name, number(value))?;
        }
    }
    let primary = contract.text("primary_metric");
    let metric_value = finite(data.get(primary));
    let mut required = BTreeSet::from([primary.to_owned()]);
    required.extend(
        contract
            .get("success")
            .get("no_regression")
            .object()?
            .iter()
            .map(|(k, _)| String::from_utf8_lossy(k).into_owned()),
    );
    let missing = required
        .into_iter()
        .filter(|name| numeric_metrics.opt(name).is_none())
        .collect::<Vec<_>>();
    let metric_error = if stale {
        "metrics file content was not changed by this run".into()
    } else if data.object().is_err() {
        "metrics file is missing or invalid".into()
    } else if metric_value.is_none() {
        format!("metrics file must contain finite numeric {primary}")
    } else if !missing.is_empty() {
        format!(
            "required metrics are missing or non-finite: {}",
            missing.join(", ")
        )
    } else {
        String::new()
    };
    let valid = rc == 0 && !stale && metric_value.is_some() && missing.is_empty();
    let effective = if rc != 0 {
        rc
    } else if valid {
        0
    } else {
        3
    };
    let mut row = object([
        ("schema", number(1)),
        ("run_id", string(&run_id)),
        ("created_at", string(&rt.now)),
        ("experiment_id", string(name)),
        ("contract_digest", contract.get("contract_digest").clone()),
        ("arm", string(arm)),
        ("seed", seed_value.clone()),
        ("execution_receipt", receipt.get("receipt").clone()),
        (
            "execution_operation_id",
            receipt.get("operation_id").clone(),
        ),
        ("ledger_id", optional(&ledger_id)),
        ("exit", number(effective)),
        ("command_exit", number(rc)),
        ("metric", string(primary)),
        ("metric_value", numeric(metric_value)),
        ("metrics", numeric_metrics),
        (
            "metrics_digest",
            if !stale {
                after.map(|v| string(sha(v))).unwrap_or(Value::Null)
            } else {
                Value::Null
            },
        ),
        ("metric_error", string(metric_error)),
        (
            "missing_required_metrics",
            list(missing.iter().map(String::as_str)),
        ),
        ("metrics_valid", b(valid)),
        ("stale_metrics", b(stale)),
    ]);
    if !override_reason.is_empty() {
        row.set("budget_override_reason", string(override_reason))?;
    }
    if let Err(e) = rt.append(Path::new(RUNS), &row) {
        if reserved {
            settle(
                rt,
                &contract,
                &run_id,
                "released",
                &format!("run row not written: {e}"),
            )?;
        }
        return Err(e);
    }
    if reserved {
        settle(rt, &contract, &run_id, "used", "")?;
    }
    Ok((row, effective))
}
pub fn reconcile(rt: &Runtime<'_>, r: &Request) -> Result<(Value, i32)> {
    remote::reconcile(rt, r)
}
fn run_metric(row: Option<&Value>, metric: &str) -> Result<Option<f64>> {
    let candidate = row
        .filter(|r| r.get("exit") == &b(false) || finite(r.get("exit")) == Some(0.0))
        .map(|r| r.get("metrics").get(metric));
    let found = candidate.and_then(finite);
    require(
        found.is_some() || !matches!(candidate, Some(Value::Number(_))),
        "experiment metric cannot be represented as a finite float",
    )?;
    Ok(found)
}

// Keep missing pairs visible even when the two arms have the same sample count.
fn paired_summary(
    latest: [&BTreeMap<String, Value>; 2],
    seeds: &[Value],
    metric: &str,
) -> Result<Value> {
    let mut paired = Vec::new();
    let mut missing = Vec::new();
    let mut differences = Vec::new();
    for seed in seeds {
        let key = String::from_utf8(canonical(seed)?).map_err(error)?;
        let baseline = run_metric(latest[0].get(&key), metric)?;
        let treatment = run_metric(latest[1].get(&key), metric)?;
        if let Some((left, right)) = baseline.zip(treatment) {
            let difference = right - left;
            require(
                difference.is_finite(),
                "paired experiment delta exceeds the finite range",
            )?;
            paired.push(object([
                ("seed", seed.clone()),
                ("baseline", number(left)),
                ("treatment", number(right)),
                ("treatment_minus_baseline", number(difference)),
            ]));
            differences.push(difference);
        } else {
            missing.push(object([
                ("seed", seed.clone()),
                ("baseline_missing", b(baseline.is_none())),
                ("treatment_missing", b(treatment.is_none())),
            ]));
        }
    }
    Ok(object([
        ("n", number(paired.len())),
        ("pairs", a(paired)),
        ("missing", a(missing)),
        ("mean_treatment_minus_baseline", numeric(mean(&differences))),
    ]))
}

fn arm_summary(
    latest: &BTreeMap<String, Value>,
    seeds: &[Value],
    metric: &str,
    digest: &str,
) -> Result<Value> {
    let mut values = vec![];
    let mut missing = vec![];
    for seed in seeds {
        let key = String::from_utf8(canonical(seed)?).map_err(error)?;
        let found = run_metric(latest.get(&key), metric)?;
        if let Some(v) = found {
            values.push(v)
        } else {
            missing.push(seed.clone())
        }
    }
    let ci = oms_command_runs::metrics::bootstrap(&values, &format!("{digest}{metric}"));
    Ok(object([
        ("values", a(values.iter().copied().map(number))),
        ("n", number(values.len())),
        ("mean", numeric(mean(&values))),
        ("stdev", numeric(stdev(&values))),
        (
            "bootstrap_ci95",
            ci.map(|v| a(v.map(number))).unwrap_or(Value::Null),
        ),
        ("missing_seeds", a(missing)),
    ]))
}
pub fn summarize(rt: &Runtime<'_>, name: &str) -> Result<Value> {
    let c = load(rt, name)?;
    require_legacy_contract(&c)?;
    let digest = c.text("contract_digest");
    let mut latest = [BTreeMap::new(), BTreeMap::new()];
    for row in rt
        .rows(RUNS)?
        .into_iter()
        .filter(|r| r.text("experiment_id") == name && r.text("contract_digest") == digest)
    {
        let index = match row.text("arm") {
            "baseline" => 0,
            "treatment" => 1,
            _ => continue,
        };
        let key = match row.get("seed") {
            Value::Bool(v) => Some(u8::from(*v).to_string()),
            Value::Number(s) if !s.contains(['.', 'e', 'E']) => {
                Some(String::from_utf8(canonical(row.get("seed"))?).map_err(error)?)
            }
            _ => None,
        };
        if let Some(key) = key {
            latest[index].insert(key, row);
        }
    }
    let seeds = rows(c.get("seeds"));
    let primary = c.text("primary_metric");
    let baseline = arm_summary(&latest[0], seeds, primary, &format!("{digest}baseline"))?;
    let treatment = arm_summary(&latest[1], seeds, primary, &format!("{digest}treatment"))?;
    let data_complete =
        !baseline.get("missing_seeds").truth() && !treatment.get("missing_seeds").truth();
    let direction = c.get("metrics").get("primary").text("direction");
    let improvement = finite(baseline.get("mean"))
        .zip(finite(treatment.get("mean")))
        .map(|(b, t)| {
            if direction == "minimize" {
                b - t
            } else {
                t - b
            }
        });
    let values = rows(baseline.get("values"))
        .iter()
        .filter_map(finite)
        .collect::<Vec<_>>();
    let (noise, band) = noise(&c, &values);
    let threshold = finite(c.get("success").get("min_improvement")).unwrap_or(0.0);
    let primary_pass = if data_complete {
        improvement.zip(band).map(|(v, b)| v >= threshold.max(b))
    } else {
        None
    };
    let mut no_regression = empty();
    let mut regression_complete = true;
    let mut regression_pass = true;
    for (k, rule) in c.get("success").get("no_regression").object()? {
        let metric = std::str::from_utf8(k).map_err(error)?;
        let l = arm_summary(&latest[0], seeds, metric, &format!("{digest}baseline"))?;
        let r = arm_summary(&latest[1], seeds, metric, &format!("{digest}treatment"))?;
        let ready = !l.get("missing_seeds").truth() && !r.get("missing_seeds").truth();
        let delta = if ready {
            finite(l.get("mean"))
                .zip(finite(r.get("mean")))
                .map(|(b, t)| {
                    if rule.text("direction") == "minimize" {
                        t - b
                    } else {
                        b - t
                    }
                })
        } else {
            None
        };
        let pass = delta.map(|d| d <= finite(rule.get("max_regression")).unwrap_or(0.0));
        regression_complete &= ready;
        regression_pass &= pass == Some(true);
        no_regression.set(
            metric,
            object([
                ("direction", rule.get("direction").clone()),
                ("max_regression", rule.get("max_regression").clone()),
                ("baseline", l),
                ("treatment", r),
                ("regression", numeric(delta)),
                ("passed", pass.map(b).unwrap_or(Value::Null)),
            ]),
        )?;
    }
    let invariant_result = rt
        .rows(".oms/experiments/invariants.jsonl")?
        .into_iter()
        .rfind(|r| r.text("contract_digest") == digest);
    let invariant_required = c.get("invariant_pack").truth();
    let invariant_complete = !invariant_required || invariant_result.is_some();
    let invariant_pass = !invariant_required
        || invariant_result
            .as_ref()
            .is_some_and(|r| r.get("passed").truth());
    let complete = data_complete && regression_complete && invariant_complete;
    let verdict = if !complete || primary_pass.is_none() {
        "inconclusive"
    } else if primary_pass == Some(true) && regression_pass && invariant_pass {
        "supported"
    } else {
        "not_supported"
    };
    let mut paired_metrics = empty();
    for metric in std::iter::once(c.get("metrics").get("primary"))
        .chain(rows(c.get("metrics").get("secondary")))
    {
        let name = metric.text("name");
        paired_metrics.set(name, paired_summary(latest.each_ref(), seeds, name)?)?;
    }
    let mut out = object([
        ("schema", number(1)),
        ("experiment_id", string(name)),
        ("contract_digest", string(digest)),
        ("metric", string(primary)),
        ("paired_metrics", paired_metrics),
        ("direction", string(direction)),
        (
            "arms",
            object([("baseline", baseline), ("treatment", treatment)]),
        ),
        ("complete", b(complete)),
        ("data_complete", b(data_complete)),
        ("improvement", numeric(improvement)),
        ("min_improvement", number(threshold)),
        ("primary_pass", primary_pass.map(b).unwrap_or(Value::Null)),
        ("no_regression", no_regression),
        (
            "invariants",
            object([
                ("required", b(invariant_required)),
                ("complete", b(invariant_complete)),
                ("passed", b(invariant_pass)),
                ("result", invariant_result.unwrap_or(Value::Null)),
            ]),
        ),
        ("verdict", string(verdict)),
    ]);
    if c.get("success").opt("noise_band").is_some() {
        out.set("noise_band", noise.unwrap_or(Value::Null))?;
    }
    let budget = budget_status(rt, &c, name)?;
    if !matches!(budget, Value::Null) {
        out.set("budget", budget)?;
    }
    Ok(out)
}
pub fn invariants(rt: &Runtime<'_>, r: &Request, raw: &Value) -> Result<Value> {
    let c = validate(raw)?;
    require_writable_contract(&c)?;
    let operation = random_id("invariant-run-")?;
    let mut results = vec![];
    for item in rows(c.get("invariant_pack")) {
        let mut run = r.clone();
        run.tail = item
            .get("command")
            .strings()?
            .iter()
            .map(std::ffi::OsString::from)
            .collect();
        let mut req = crate::backend::request(rt, &run, r.text("profile", "trusted-local")?, 1200)?;
        req.log = Some(
            format!(
                ".oms/experiments/invariants/{operation}/{}.log",
                item.text("name")
            )
            .into(),
        );
        let result = crate::backend::execute(rt, &req)?;
        results.push(object([
            ("name", item.get("name").clone()),
            ("required", item.get("required").clone()),
            ("exit", number(result.exit)),
            ("passed", b(result.exit == 0)),
            ("receipt", result.receipt.get("receipt").clone()),
            ("operation_id", result.receipt.get("operation_id").clone()),
        ]));
    }
    let passed = results
        .iter()
        .filter(|r| r.get("required").truth())
        .all(|r| r.get("passed").truth());
    let row = object([
        ("schema", number(1)),
        ("invariant_run_id", string(operation)),
        ("created_at", string(&rt.now)),
        ("contract_digest", c.get("contract_digest").clone()),
        ("passed", b(passed)),
        ("results", a(results)),
    ]);
    rt.append(Path::new(".oms/experiments/invariants.jsonl"), &row)?;
    Ok(row)
}
fn scalar(v: &Value, label: &str) -> Result<()> {
    require(
        match v {
            Value::Null | Value::Bool(_) => true,
            Value::String(s) => std::str::from_utf8(s)
                .is_ok_and(|s| s.chars().count() <= 200 && !s.contains(['\r', '\n', '\t'])),
            Value::Number(s) => !s.contains(['.', 'e', 'E']) || finite(v).is_some(),
            _ => false,
        },
        format!("{label} must be a string, number, boolean or null on one line"),
    )
}
fn scalar_text(v: &Value) -> Result<String> {
    match v {
        Value::String(_) => Ok(v.str()?.into()),
        _ => String::from_utf8(canonical(v)?).map_err(error),
    }
}
pub fn sweep(raw: &Value) -> Result<Value> {
    keys(raw, &["grid"], &["seeds", "fixed"])?;
    let mut grid = raw.get("grid").object()?.to_vec();
    grid.sort_by(|(a, _), (b, _)| a.cmp(b));
    require(
        !grid.is_empty() && grid.len() <= 16,
        "sweep grid must have 1..16 parameters",
    )?;
    let fixed = raw.opt("fixed").cloned().unwrap_or_else(empty);
    fixed.object()?;
    let name_re = regex::Regex::new(r"^[A-Za-z_][A-Za-z0-9_.-]{0,79}$").unwrap();
    for (k, _) in grid.iter().chain(fixed.object()?.iter()) {
        let name = std::str::from_utf8(k).map_err(error)?;
        require(
            name != "seed" && name_re.is_match(name),
            "sweep parameter name is not usable",
        )?;
    }
    for (k, v) in fixed.object()? {
        require(
            !grid.iter().any(|(name, _)| name == k),
            "parameter is both swept and fixed",
        )?;
        scalar(v, "fixed value")?;
    }
    let seeds = raw.opt("seeds").cloned().unwrap_or_else(|| a([number(0)]));
    let seeds = seeds.array()?;
    require(
        !seeds.is_empty(),
        "sweep seeds must be a nonempty list of integers",
    )?;
    let mut seen = BTreeSet::new();
    for seed in seeds {
        require(
            matches!(seed,Value::Number(s)if !s.contains(['.','e','E'])),
            "sweep seeds must contain integers",
        )?;
        require(seen.insert(canonical(seed)?), "sweep seeds must be unique")?;
    }
    let mut repeated = empty();
    let mut axes = vec![];
    let mut values = vec![];
    let mut count = 1usize;
    for (k, listed) in &grid {
        let name = std::str::from_utf8(k).map_err(error)?;
        let listed = listed.array()?;
        require(
            !listed.is_empty() && listed.len() <= 200,
            format!("sweep grid.{name} must be a list of 1-200 values"),
        )?;
        let mut kept = vec![];
        let mut repeats = vec![];
        let mut seen = BTreeSet::new();
        for v in listed {
            scalar(v, name)?;
            if seen.insert(canonical(v)?) {
                kept.push(v.clone())
            } else {
                repeats.push(v.clone())
            }
        }
        if !repeats.is_empty() {
            repeated.set(name, a(repeats))?;
        }
        count = count
            .checked_mul(kept.len())
            .ok_or_else(|| error("sweep cell count overflow"))?;
        require(count <= 5000, "sweep has more than 5000 cells; split it")?;
        axes.push(name.to_owned());
        values.push(kept);
    }
    require(
        count.checked_mul(seeds.len()).is_some_and(|n| n <= 20000),
        "sweep has more than 20000 runs; split it",
    )?;
    let mut params = vec![fixed.clone()];
    for (name, values) in axes.iter().zip(values) {
        let mut next = vec![];
        for p in params {
            for value in &values {
                let mut row = p.clone();
                row.set(name, value.clone())?;
                next.push(row)
            }
        }
        params = next;
    }
    let cells = params
        .into_iter()
        .map(|p| {
            Ok(object([
                ("cell_id", string(format!("cell-{}", &hash(&p)?[..12]))),
                ("params", p),
            ]))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut notes = vec![];
    if repeated.truth() {
        let mut labels = vec![];
        for (k, v) in repeated.object()? {
            labels.push(format!(
                "{}={}",
                std::str::from_utf8(k).map_err(error)?,
                rows(v)
                    .iter()
                    .map(scalar_text)
                    .collect::<Result<Vec<_>>>()?
                    .join(",")
            ));
        }
        notes.push(format!(
            "repeated grid values were listed once: {}",
            labels.join("; ")
        ));
    }
    if cells.len() > 1 {
        notes.push(format!("{} configurations are compared: the best of {} is expected to look better than it is; confirm the chosen cell on data the selection did not use",cells.len(),cells.len()))
    }
    if seeds.len() < 3 {
        notes.push(format!(
            "{} seed(s) per cell: a difference between cells may be seed noise",
            seeds.len()
        ))
    }
    Ok(object([
        ("schema", number(1)),
        ("kind", string("oms-experiment-sweep-plan")),
        ("parameters", list(axes.iter().map(String::as_str))),
        ("fixed", fixed),
        ("seeds", a(seeds.iter().cloned())),
        ("cell_count", number(cells.len())),
        ("run_count", number(cells.len() * seeds.len())),
        ("cells", a(cells)),
        ("repeated_values", repeated),
        ("notes", list(notes.iter().map(String::as_str))),
    ]))
}
pub fn emit_sweep(value: &Value, format: &str) -> Result<String> {
    require(
        ["tsv", "hydra-overrides", "sbatch-array"].contains(&format),
        "--emit must be one of: tsv, hydra-overrides, sbatch-array",
    )?;
    let mut names = rows(value.get("parameters"))
        .iter()
        .map(|v| text(v).to_owned())
        .collect::<BTreeSet<_>>();
    names.extend(
        value
            .get("fixed")
            .object()?
            .iter()
            .map(|(k, _)| String::from_utf8_lossy(k).into_owned()),
    );
    let mut lines = vec![];
    if format == "tsv" {
        lines.push(format!(
            "index\tcell_id\tseed\t{}",
            names.iter().cloned().collect::<Vec<_>>().join("\t")
        ));
    } else if format == "sbatch-array" {
        lines.push(format!(
            "# {} run(s): {} cell(s) x {} seed(s). Printed only; nothing was submitted.",
            value.get("run_count").int()?,
            value.get("cell_count").int()?,
            rows(value.get("seeds")).len()
        ));
        lines.push(format!(
            "#SBATCH --array=0-{}",
            value.get("run_count").int()? - 1
        ));
        lines.push(
            "# One line per array index: INDEX<TAB>CELL_ID<TAB>OVERRIDES. In the job script:"
                .into(),
        );
        lines.push(
            "#   line=\"$(awk -F'\\t' -v i=\"$SLURM_ARRAY_TASK_ID\" '$1 == i' sweep.tsv)\"".into(),
        );
    }
    let safe = regex::Regex::new(r"^[A-Za-z0-9_.+:/@%-]+$").unwrap();
    let mut index = 0;
    for cell in rows(value.get("cells")) {
        for seed in rows(value.get("seeds")) {
            let seed = scalar_text(seed)?;
            if format == "tsv" {
                let values = names
                    .iter()
                    .map(|n| scalar_text(cell.get("params").get(n)))
                    .collect::<Result<Vec<_>>>()?;
                lines.push(format!(
                    "{index}\t{}\t{seed}\t{}",
                    cell.text("cell_id"),
                    values.join("\t")
                ));
            } else {
                let mut parts = vec![];
                for name in &names {
                    let s = scalar_text(cell.get("params").get(name))?;
                    require(
                        safe.is_match(&s),
                        format!("value of {name} cannot be written as a bare override"),
                    )?;
                    parts.push(format!("{name}={s}"));
                }
                parts.push(format!("seed={seed}"));
                let overrides = parts.join(" ");
                lines.push(if format == "hydra-overrides" {
                    overrides
                } else {
                    format!("{index}\t{}\t{overrides}", cell.text("cell_id"))
                });
            }
            index += 1;
        }
    }
    Ok(lines.join("\n"))
}
pub fn launch(rt: &Runtime<'_>, r: &Request) -> Result<crate::router::Response> {
    let names = [
        "question",
        "hypothesis",
        "prediction",
        "baseline",
        "metric",
        "success",
        "change",
    ];
    let mut fields = empty();
    for name in names {
        fields.set(name, string(r.text(name, "")?))?;
    }
    let contract = if let Some(raw) = r.os("contract") {
        let raw = parse(&rt.read_user(raw, crate::storage::MAX_STATE)?)?;
        let c = validate(&raw)?;
        require_legacy_contract(&c)?;
        let success = c.get("success");
        let mut threshold = format!(
            "min_improvement={}",
            scalar_text(success.get("min_improvement"))?
        );
        let regressions = success
            .get("no_regression")
            .object()?
            .iter()
            .map(|(k, _)| String::from_utf8_lossy(k).into_owned())
            .collect::<BTreeSet<_>>();
        if !regressions.is_empty() {
            threshold.push_str(&format!(
                "; no_regression={}",
                regressions.into_iter().collect::<Vec<_>>().join(",")
            ));
        }
        let baseline = String::from_utf8(default_bytes(c.get("baseline"), true)?)
            .map_err(error)?
            .chars()
            .take(300)
            .collect::<String>();
        let derived = [
            c.text("question").to_owned(),
            c.text("hypothesis").to_owned(),
            c.text("prediction").to_owned(),
            baseline,
            format!(
                "{} ({})",
                c.text("primary_metric"),
                c.get("metrics").get("primary").text("direction")
            ),
            threshold,
            c.get("treatment").text("independent_change").into(),
        ];
        for (name, value) in names.iter().zip(derived) {
            let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
            require(
                fields.text(name).is_empty() || fields.text(name) == value,
                format!("--{name} conflicts with --contract"),
            )?;
            fields.set(name, string(value))?;
        }
        fields.set("contract_digest", c.get("contract_digest").clone())?;
        Some(c)
    } else {
        None
    };
    for name in names {
        require(
            !fields.text(name).trim().is_empty(),
            format!("--{name} is required"),
        )?;
    }
    require(!r.tail.is_empty(), "command after -- is required")?;
    require(
        !r.has("no-gate") || !r.text("reason", "")?.trim().is_empty(),
        "--reason (required with --no-gate) is required",
    )?;
    let note = names
        .iter()
        .zip(["Q", "H", "P", "B", "M", "S", "C"])
        .map(|(name, label)| format!("{label}: {}", fields.text(name)))
        .collect::<Vec<_>>()
        .join(" | ");
    require(
        note.len() <= 1600,
        "pre-registration note exceeds 1600 bytes; shorten the fields",
    )?;
    require(
        !crate::capsule::sensitive(&note),
        "pre-registration contains sensitive-looking content or scan failed",
    )?;
    let operation = random_id("experiment-run-")?;
    let request = LedgerRequest {
        operation_id: operation.clone(),
        argv: r.tail.clone(),
        metrics: r.os("metrics").map(|p| rt.user_path(p)).transpose()?,
        file: r.os("file").map(|p| rt.user_path(p)).transpose()?,
        note: note.clone(),
        research: fields,
        no_gate: r.has("no-gate"),
        reason: r.text("reason", "")?.into(),
        wall: std::time::Duration::from_secs(86400),
    };
    let mut warning = String::new();
    if let Some(c) = &contract {
        let state = budget_status(rt, c, "")?;
        if state.get("runs").get("exceeded").truth() {
            require(
                !r.text("reason", "")?.trim().is_empty(),
                budget_refusal(state.get("runs"))?,
            )?;
            warning = format!(
                "experiment launch: past the contract run budget ({})\n",
                bounded(r.text("reason", "")?, 300)
            );
        }
    }
    if r.has("dry-run") {
        let mut argv = vec![
            std::ffi::OsString::from("oms"),
            "run".into(),
            "ledger".into(),
            "--note".into(),
            note.clone().into(),
        ];
        for key in ["file", "metrics"] {
            if let Some(v) = r.os(key).filter(|v| !v.is_empty()) {
                argv.extend([format!("--{key}").into(), v.to_owned()]);
            }
        }
        if r.has("no-gate") {
            argv.extend([
                "--no-gate".into(),
                "--reason".into(),
                r.text("reason", "")?.into(),
            ]);
        }
        argv.push("--".into());
        argv.extend(r.tail.iter().cloned());
        let safe = regex::Regex::new(r"^[A-Za-z0-9_@%+=:,./-]+$").unwrap();
        let printed = argv
            .iter()
            .map(|v| {
                let s = v
                    .to_str()
                    .ok_or_else(|| error("launch command cannot be encoded as UTF-8"))?;
                Ok(if safe.is_match(s) {
                    s.to_owned()
                } else {
                    format!("'{}'", s.replace('\'', "'\"'\"'"))
                })
            })
            .collect::<Result<Vec<_>>>()?
            .join(" ");
        let mut response = crate::router::Response::text(format!(
            "experiment launch: dry-run\nnote: {note}\ncommand: {printed}"
        ));
        response.stderr = warning.into_bytes();
        return Ok(response);
    }
    rt.parent_write()?;
    let (reserved, _) = if let Some(c) = &contract {
        reserve(rt, c, "", &operation, r.text("reason", "")?, "launch")?
    } else {
        (false, String::new())
    };
    let result = rt.services.run_ledger(&rt.repo, &request);
    match result {
        Ok(result) => {
            if reserved {
                settle(
                    rt,
                    contract.as_ref().unwrap(),
                    &operation,
                    if result.ledger_id.is_empty() {
                        "released"
                    } else {
                        "used"
                    },
                    if result.ledger_id.is_empty() {
                        "the run ledger did not record this run"
                    } else {
                        ""
                    },
                )?;
            }
            let mut stderr = warning.into_bytes();
            stderr.extend(b"experiment launch: launching registered experiment\n");
            stderr.extend(result.output.stderr);
            Ok(crate::router::Response {
                code: result.output.exit,
                stdout: result.output.stdout,
                stderr,
            })
        }
        Err(e) => {
            if reserved {
                settle(
                    rt,
                    contract.as_ref().unwrap(),
                    &operation,
                    "released",
                    &format!("launch ended without a record: {e}"),
                )?;
            }
            Err(e)
        }
    }
}
