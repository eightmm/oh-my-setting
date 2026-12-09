//! Versioned task advice over the existing recommendation rules and diff evidence.
use super::{
    KINDS, MAX_PATCH, MAX_TABLE, RISKS, RangeMetrics, SIZES, category_entry, lint, match_rule,
    patch_metrics, range_metrics, table_bytes,
};
use crate::{Error, Output, Result, Services, cli, cli::Options, json};
use oms_panel_core::{Value, decode, digest, native::context, routing, services::ExecutionRequest};
use serde_json::{Map, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const SCHEMA: u8 = 1;
const INPUT_LIMIT: usize = 4096;
const PROTECTED: &[&str] = &[
    "Cargo.lock",
    "Cargo.toml",
    "*/Cargo.toml",
    "*lock.json",
    "*lock.yaml",
    "verify",
    "scripts/check.sh",
    "scripts/lib/critical-paths.sh",
    "tests/*",
    "*/tests/*",
    "crates/oms-lock/*",
    "crates/oms-safe-fs/*",
    "*/src/storage.rs",
];

fn hash_json(value: &Value) -> Result<String> {
    Ok(digest(&serde_json::to_vec(value).map_err(Error::new)?))
}

pub(crate) fn run(
    execution: &Path,
    source: &Path,
    options: &Options,
    services: &dyn Services,
    stop: &AtomicBool,
) -> Result<Output> {
    // Schema 1 binds the profile projection and the exact rule table read for this call.
    let table_bytes = table_bytes(source);
    let table_sha256 = table_bytes.as_ref().ok().map(|bytes| digest(bytes));
    let policy_sha256 = hash_json(&json!({
        "schema": SCHEMA,
        "task_rules_sha256": table_sha256,
        "protected_paths": PROTECTED,
    }))?;
    let table = table_bytes
        .ok()
        .and_then(|bytes| decode(&bytes, MAX_TABLE).ok())
        .filter(|table| lint(table).is_empty());

    let mut input = Map::new();
    let mut invalid = Vec::new();
    for (field, opt) in [
        ("task_kind", "recommend-profile"),
        ("risk", "risk"),
        ("size", "size"),
        ("diff", "diff"),
        ("role", "role"),
        ("model", "model"),
        ("account", "account"),
        ("reasoning_effort", "reasoning-effort"),
        ("workload", "workload"),
        ("assignment_json", "assignment-json"),
    ] {
        if let Some(value) = options.get(opt) {
            let hashed = value.len() > INPUT_LIMIT || opt == "assignment-json";
            input.insert(
                field.into(),
                if hashed {
                    json!({"sha256": digest(value.as_bytes())})
                } else {
                    json!(value)
                },
            );
            if value.len() > INPUT_LIMIT && invalid.is_empty() {
                invalid.push("input_too_large");
            }
        }
    }
    let input_sha256 = hash_json(&json!({"schema": SCHEMA, "inputs": input}))?;
    let bounded = |key: &str| options.get(key).filter(|v| v.len() <= INPUT_LIMIT);

    let requested = bounded("recommend-profile").unwrap_or("");
    let category = table
        .as_ref()
        .filter(|_| {
            !KINDS.contains(&requested) && !matches!(requested, "deterministic" | "unresolved")
        })
        .and_then(|table| category_entry(table, requested));
    let task_kind = category
        .and_then(|c| c["kind"].as_str())
        .unwrap_or(requested);
    let category_risk = category.and_then(|c| c["risk"].as_str());
    let category_size = category.and_then(|c| c["size"].as_str());
    let role = bounded("role").filter(|role| routing::ROLES.contains(role));
    if role.is_none() && options.has("role") {
        invalid.push("unknown_role");
    }
    if table.is_none() {
        invalid.push("invalid_policy");
    }
    let manual_risk = bounded("risk").filter(|risk| RISKS.contains(risk));
    if manual_risk.is_none() && options.has("risk") {
        invalid.push("invalid_risk");
    }
    let manual_size = bounded("size").filter(|size| SIZES.contains(size));
    if manual_size.is_none() && options.has("size") {
        invalid.push("invalid_size");
    }

    let mut reasons = Vec::new();
    let diff = match (bounded("diff"), table.as_ref()) {
        (Some(range), Some(table)) => match measure_diff(execution, range, table, services, stop) {
            Ok((metrics, sha256)) => {
                reasons.push(if metrics.risk == "high" {
                    "protected_change"
                } else {
                    "measured_diff"
                });
                Some((metrics, sha256))
            }
            Err(reason) => {
                invalid.push(reason);
                None
            }
        },
        _ => None,
    };
    if stop.load(Ordering::Acquire) {
        return Err(Error {
            code: 130,
            ..Error::new("interrupted")
        });
    }
    let measured = diff.as_ref().map(|(metrics, _)| metrics);
    let size = measured.map(|m| m.size).or(manual_size).or(category_size);
    if let (Some(reported), Some(measured)) = (manual_size, measured)
        && reported != measured.size
    {
        invalid.push("conflicting_size");
    }
    let (level, basis) = match (task_kind, size) {
        ("deterministic", _) => ("L0", "declared_deterministic"),
        ("unresolved", _) => ("L6", "declared_unresolved"),
        (kind, _) if !KINDS.contains(&kind) => ("L6", "unknown_kind"),
        (_, None) => ("L6", "missing_size"),
        ("explore" | "summarize", _) => ("L1", "extraction"),
        ("design", _) => ("L5", "architecture"),
        ("mechanical-edit", Some("small" | "medium")) => ("L2", "mechanical_edit"),
        ("implement", Some("small" | "medium")) | ("debug" | "review", Some("small")) => {
            ("L3", "bounded_implementation_or_review")
        }
        _ => ("L4", "difficult_implementation_or_review"),
    };
    if basis == "unknown_kind" || basis == "missing_size" {
        invalid.push(basis);
    } else {
        reasons.push(basis);
    }

    let explicit = explicit_pins(&bounded, &mut invalid);
    let assignment = bounded("assignment-json").and_then(valid_assignment);
    if assignment.is_none() && options.has("assignment-json") {
        invalid.push("invalid_assignment");
    }
    if let Some(assignment) = &assignment
        && ["model", "reasoning_effort"].iter().any(|key| {
            explicit
                .get(*key)
                .zip(
                    assignment
                        .get(*key)
                        .filter(|value| value.as_str() != Some("")),
                )
                .is_some_and(|(pin, assigned)| pin != assigned)
        })
    {
        invalid.push("conflicting_pins");
    }
    if !explicit.is_empty()
        || assignment
            .as_ref()
            .and_then(Value::as_object)
            .is_some_and(|v| !v.is_empty())
    {
        reasons.push("explicit_pins_preserved");
    }

    // Manual and category risk can raise a measured floor. An unmeasured
    // declaration supplies no proof that the change avoids protected paths.
    let mut risk_floor = measured.map_or("medium", |m| m.risk);
    if level == "L6" && risk_floor == "low" {
        risk_floor = "medium";
    }
    if measured.is_none() && !options.has("diff") {
        reasons.push("diff_unverified");
    }
    if role == Some("security-auditor") {
        risk_floor = "high";
        reasons.push("security_role");
    }
    let (level, risk) = if invalid.is_empty() {
        let risk = RISKS
            .iter()
            .rev()
            .copied()
            .find(|risk| {
                *risk == risk_floor || Some(*risk) == manual_risk || Some(*risk) == category_risk
            })
            .expect("risk floor is a routing risk");
        (level, risk)
    } else {
        ("L6", "high")
    };
    let complete = invalid.is_empty();
    reasons.extend(invalid);
    if level != "L0" {
        reasons.push("capability_unknown");
    }

    let rule_advice = match (table.as_ref(), size, complete) {
        (Some(table), Some(size), true) if KINDS.contains(&task_kind) => {
            let (rule, row) = match_rule(table, task_kind, risk, size)?;
            json!({"rule": rule, "tier": row["tier"], "effort": row["effort"]})
        }
        _ => Value::Null,
    };
    let diff = diff.map(|(m, sha256)| {
        json!({
            "lines": m.lines, "files": m.files, "risk": m.risk, "patch_sha256": sha256,
        })
    });
    let independent_review = role.is_some_and(|role| routing::INDEPENDENT.contains(&role));
    let evidence_sha256 = hash_json(&json!({
        "schema": SCHEMA,
        "diff": diff,
        "rule": rule_advice["rule"],
        "reason_codes": reasons,
    }))?;
    let out = json!({
        "schema": SCHEMA,
        "kind": "oms-task-profile",
        "task_kind": (KINDS.contains(&task_kind) || matches!(task_kind, "deterministic" | "unresolved")).then_some(task_kind),
        "level": level,
        "risk": risk,
        "size": size,
        "role": role,
        "independent_review_role": independent_review,
        "model_call": if level == "L0" { "none" } else { "hold" },
        "rule_advice": rule_advice,
        "explicit": explicit,
        "assignment": assignment,
        "diff": diff,
        "reason_codes": reasons,
        "input_sha256": input_sha256,
        "policy_sha256": policy_sha256,
        "evidence_sha256": evidence_sha256,
        "executes": false,
    });
    Ok((0, json(&out)?, vec![]))
}

fn explicit_pins<'a>(
    bounded: &impl Fn(&str) -> Option<&'a str>,
    invalid: &mut Vec<&'static str>,
) -> Map<String, Value> {
    let mut pins = Map::new();
    for (field, opt, valid) in [
        ("model", "model", cli::valid_model_id as fn(&str) -> bool),
        ("account", "account", cli::valid_account_id),
        ("reasoning_effort", "reasoning-effort", |v| {
            cli::REASONING_EFFORTS.contains(&v)
        }),
        ("workload", "workload", |v| routing::TIERS.contains(&v)),
    ] {
        if let Some(value) = bounded(opt) {
            if !valid(value) && !invalid.contains(&"invalid_pin") {
                invalid.push("invalid_pin");
            }
            pins.insert(field.into(), json!(value));
        }
    }
    pins
}

fn valid_assignment(raw: &str) -> Option<Value> {
    let parsed = context::parse_json_bounded(raw.as_bytes(), INPUT_LIMIT).ok()?;
    let validated = oms_command_task::assignment::validate(&parsed).ok()?;
    decode(&oms_command_task::json::encode(&validated), INPUT_LIMIT * 2).ok()
}

fn measure_diff(
    execution: &Path,
    range: &str,
    table: &Value,
    services: &dyn Services,
    stop: &AtomicBool,
) -> std::result::Result<(RangeMetrics, String), &'static str> {
    // Two tree endpoints and disabled external diff drivers keep this probe
    // independent of worktree content filters and repository-supplied helpers.
    let Some((base, tip)) = range.split_once("..") else {
        return Err("diff_range_requires_two_trees");
    };
    if base.is_empty()
        || tip.is_empty()
        || base.starts_with('-')
        || tip.starts_with(['-', '.'])
        || tip.contains("..")
    {
        return Err("diff_range_requires_two_trees");
    }
    let base = format!("{base}^{{tree}}");
    let tip = format!("{tip}^{{tree}}");
    let argv = [
        "git",
        "--no-pager",
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-renames",
        "--ignore-submodules=none",
        "--submodule=short",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--output-indicator-new=+",
        "--output-indicator-old=-",
        "--output-indicator-context= ",
        &base,
        &tip,
        "--",
    ];
    let mut request = ExecutionRequest::new(argv.into_iter().map(Into::into).collect(), execution);
    request
        .environment
        .push(("GIT_NO_LAZY_FETCH".into(), "1".into()));
    request
        .environment
        .push(("GIT_ALLOW_PROTOCOL".into(), "".into()));
    request.output_limit = MAX_PATCH;
    request.timeout = Duration::from_secs(30);
    let result = services
        .execute(&request, stop)
        .map_err(|_| "diff_unavailable")?;
    if result.limited || !result.output_complete || !result.cleanup_complete {
        return Err("diff_opaque");
    }
    if result.code != 0 {
        return Err("diff_unavailable");
    }
    let patch = &result.stdout;
    if patch.len() > MAX_PATCH || patch.windows(13).any(|w| w == b"\nBinary files") {
        return Err("diff_opaque");
    }
    let (paths, lines) = patch_metrics(patch).map_err(|_| "diff_opaque")?;
    if !patch.is_empty() && (!patch.starts_with(b"diff --git ") || paths.is_empty()) {
        return Err("diff_opaque");
    }
    Ok((
        range_metrics(table, lines, &paths, patch, PROTECTED),
        digest(patch),
    ))
}
