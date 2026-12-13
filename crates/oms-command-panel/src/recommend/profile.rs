//! Versioned task advice over the existing recommendation rules and diff evidence.
use super::{
    AGENT_DOC_NAMES, DELETION_PATTERN, DOC_DIR, DOC_SUFFIXES, FRONTIER_PATTERNS, KINDS,
    LIFECYCLE_PATTERN, MAX_PATCH, MAX_TABLE, ON_OPEN_PATTERNS, RISKS, ROUTINE_DOC_FILES,
    RangeMetrics, SECRET_PATTERNS, SIZES, category_entry, lint, match_rule, patch_metrics,
    range_metrics, table_bytes,
};
use crate::{Error, Output, Result, Services, cli, cli::Options, json};
use oms_panel_core::{Value, decode, digest, native::context, routing, services::ExecutionRequest};
use serde_json::{Map, json};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const SCHEMA: u8 = 1;
/// Bump when code-only profile rules change: level precedence, risk combination,
/// conflict detection, the path classifiers' matching logic, or diff endpoint
/// resolution and patch normalization.
const POLICY_REVISION: u8 = 4;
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
/// Declared kinds with no sizes resolve before size checks; `*` is the fallback.
const LEVELS: &[(&str, &[&str], &str, &str)] = &[
    ("deterministic", &[], "L0", "declared_deterministic"),
    ("unresolved", &[], "L6", "declared_unresolved"),
    ("explore", SIZES, "L1", "extraction"),
    ("summarize", SIZES, "L1", "extraction"),
    ("design", SIZES, "L5", "architecture"),
    (
        "mechanical-edit",
        &["small", "medium"],
        "L2",
        "mechanical_edit",
    ),
    (
        "implement",
        &["small", "medium"],
        "L3",
        "bounded_implementation_or_review",
    ),
    (
        "debug",
        &["small"],
        "L3",
        "bounded_implementation_or_review",
    ),
    (
        "review",
        &["small"],
        "L3",
        "bounded_implementation_or_review",
    ),
    ("*", SIZES, "L4", "difficult_implementation_or_review"),
];
/// Global options for every probe command. Replacement refs, global, system
/// and per-user Git configuration, global and system attribute files and
/// repository redirection are excluded; command-line pins override repository
/// config. Repository attributes cannot make a file binary or select a driver
/// (`--text`, `--no-textconv`, `--no-ext-diff`), and the hunk-header function
/// context they may select is stripped before measuring.
const DIFF_CONFIG: &[&str] = &[
    "--no-replace-objects",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.quotePath=true",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "diff.relative=false",
    "-c",
    "diff.suppressBlankEmpty=false",
];
const DIFF_OPTIONS: &[&str] = &[
    "--text",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-renames",
    "--diff-algorithm=myers",
    "-U3",
    "--inter-hunk-context=0",
    "--indent-heuristic",
    "--full-index",
    "-O/dev/null",
    "--ignore-submodules=none",
    "--submodule=short",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--output-indicator-new=+",
    "--output-indicator-old=-",
    "--output-indicator-context= ",
];
const DIFF_REMOVED_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_PARAMETERS",
    "GIT_DIFF_OPTS",
    "GIT_EXTERNAL_DIFF",
    "GIT_REPLACE_REF_BASE",
    "GIT_ATTR_SOURCE",
];
/// `GIT_CONFIG_GLOBAL` needs Git 2.32; on older Git a `HOME` and
/// `XDG_CONFIG_HOME` below a non-directory hide `~/.gitconfig` and
/// `$XDG_CONFIG_HOME/git/config`, because Git treats ENOTDIR as absent.
const DIFF_ENV: &[(&str, &str)] = &[
    ("HOME", "/dev/null"),
    ("XDG_CONFIG_HOME", "/dev/null"),
    ("GIT_NO_REPLACE_OBJECTS", "1"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ("GIT_ATTR_NOSYSTEM", "1"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_NO_LAZY_FETCH", "1"),
    ("GIT_ALLOW_PROTOCOL", ""),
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
    // The policy digest binds the exact rule table read for this call, every
    // classifier and mapping constant, the diff probe, and POLICY_REVISION for
    // rules that live only in code.
    let table_bytes = table_bytes(source);
    let table_sha256 = table_bytes.as_ref().ok().map(|bytes| digest(bytes));
    let policy_sha256 = hash_json(&json!({
        "schema": SCHEMA,
        "revision": POLICY_REVISION,
        "task_rules_sha256": table_sha256,
        "protected_paths": PROTECTED,
        "frontier_paths": FRONTIER_PATTERNS,
        "on_open_paths": ON_OPEN_PATTERNS,
        "secret_paths": SECRET_PATTERNS,
        "deletion_pattern": DELETION_PATTERN,
        "lifecycle_pattern": LIFECYCLE_PATTERN,
        "doc_suffixes": DOC_SUFFIXES,
        "doc_dir": DOC_DIR,
        "routine_doc_files": ROUTINE_DOC_FILES,
        "agent_doc_names": AGENT_DOC_NAMES,
        "levels": LEVELS,
        "kinds": KINDS,
        "risks": RISKS,
        "sizes": SIZES,
        "roles": routing::ROLES,
        "independent_roles": routing::INDEPENDENT,
        "tiers": routing::TIERS,
        "reasoning_efforts": cli::REASONING_EFFORTS,
        "input_limit": INPUT_LIMIT,
        "max_patch": MAX_PATCH,
        "diff": [DIFF_CONFIG, DIFF_OPTIONS],
        "diff_removed_env": DIFF_REMOVED_ENV,
        "diff_env": DIFF_ENV,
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
                reasons.push(if metrics.files == 0 {
                    "diff_empty"
                } else if metrics.risk == "high" {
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
    // An empty patch measures nothing about the task's size.
    let measured_size = measured.filter(|m| m.files > 0).map(|m| m.size);
    let size = measured_size.or(manual_size).or(category_size);
    if let (Some(reported), Some(measured)) = (manual_size, measured_size)
        && reported != measured
    {
        invalid.push("conflicting_size");
    }
    let (level, basis) = level_for(task_kind, size);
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
    // L0 promises no model call; any routing pin or non-low risk contradicts it.
    if task_kind == "deterministic"
        && (options.has("role")
            || !explicit.is_empty()
            || options.has("assignment-json")
            || manual_risk.is_some_and(|risk| risk != "low")
            || measured.is_some_and(|m| m.risk != "low"))
    {
        invalid.push("conflicting_profile");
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

fn level_for(kind: &str, size: Option<&str>) -> (&'static str, &'static str) {
    let row = |sized: bool| {
        LEVELS.iter().find(|(name, sizes, ..)| {
            (*name == kind || (sized && *name == "*"))
                && sizes.is_empty() != sized
                && size.is_none_or(|size| !sized || sizes.contains(&size))
        })
    };
    if let Some((.., level, basis)) = row(false) {
        return (level, basis);
    }
    if !KINDS.contains(&kind) {
        return ("L6", "unknown_kind");
    }
    if size.is_none() {
        return ("L6", "missing_size");
    }
    let (.., level, basis) = row(true).expect("the fallback row matches every size");
    (level, basis)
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

/// Runs one isolated Git probe; any failure leaves the range unmeasured.
fn git_probe(
    execution: &Path,
    args: &[&str],
    limit: usize,
    services: &dyn Services,
    stop: &AtomicBool,
) -> std::result::Result<Vec<u8>, &'static str> {
    let mut argv = vec!["git"];
    argv.extend_from_slice(DIFF_CONFIG);
    argv.push("--no-pager");
    argv.extend_from_slice(args);
    let mut request = ExecutionRequest::new(argv.into_iter().map(Into::into).collect(), execution);
    request.remove_environment = DIFF_REMOVED_ENV.iter().map(Into::into).collect();
    request.environment = DIFF_ENV
        .iter()
        .map(|(key, value)| ((*key).into(), (*value).into()))
        .collect();
    request.output_limit = limit;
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
    Ok(result.stdout)
}

/// Resolves an endpoint to a tree object id. `REV:path^{tree}` can name a blob
/// whose path literally ends in `^{tree}`, so the object's type is checked
/// separately. The caller refuses a leading `-`, so no option terminator is
/// needed.
fn tree_oid(
    execution: &Path,
    rev: &str,
    services: &dyn Services,
    stop: &AtomicBool,
) -> std::result::Result<String, &'static str> {
    let peeled = format!("{rev}^{{tree}}");
    let resolved = git_probe(
        execution,
        &["rev-parse", "--verify", "--quiet", &peeled],
        256,
        services,
        stop,
    )?;
    let oid = std::str::from_utf8(&resolved)
        .ok()
        .and_then(|line| line.strip_suffix('\n'))
        .filter(|oid| {
            matches!(oid.len(), 40 | 64)
                && oid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or("diff_unavailable")?;
    if git_probe(execution, &["cat-file", "-t", oid], 64, services, stop)? != b"tree\n" {
        return Err("diff_unavailable");
    }
    Ok(oid.to_owned())
}

/// Drops the function context after `@@ ... @@`: attributes and built-in or
/// configured drivers choose it, and it is not part of the change.
fn strip_hunk_context(patch: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(patch.len());
    for line in patch.split_inclusive(|b| *b == b'\n') {
        let end = line
            .starts_with(b"@@ -")
            .then(|| line[3..].windows(3).position(|w| w == b" @@"))
            .flatten();
        match end {
            Some(end) => {
                out.extend_from_slice(&line[..end + 6]);
                if line.ends_with(b"\n") {
                    out.push(b'\n');
                }
            }
            None => out.extend_from_slice(line),
        }
    }
    out
}

/// With renames disabled, Git puts the creation, deletion or unchanged mode
/// immediately after each file header. A mode transition starts with `old mode`.
fn only_regular_files(patch: &[u8]) -> bool {
    let mut lines = patch.split(|&byte| byte == b'\n');
    while lines.any(|line| line.starts_with(b"diff --git ")) {
        match lines.next() {
            Some(b"new file mode 100644" | b"deleted file mode 100644") => (),
            Some(index) if index.starts_with(b"index ") && index.ends_with(b" 100644") => (),
            _ => return false,
        }
    }
    true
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
    let base = tree_oid(execution, base, services, stop)?;
    let tip = tree_oid(execution, tip, services, stop)?;
    let mut args = vec!["diff"];
    args.extend_from_slice(DIFF_OPTIONS);
    args.extend([base.as_str(), tip.as_str(), "--"]);
    let raw = git_probe(execution, &args, MAX_PATCH, services, stop)?;
    // `--text` keeps attributes from declaring files binary; binary content
    // still leaves the change unmeasured.
    if raw.len() > MAX_PATCH || raw.contains(&0) {
        return Err("diff_opaque");
    }
    let patch = &strip_hunk_context(&raw);
    let (paths, lines) = patch_metrics(patch).map_err(|_| "diff_opaque")?;
    if !patch.is_empty() && (!patch.starts_with(b"diff --git ") || paths.is_empty()) {
        return Err("diff_opaque");
    }
    let mut metrics = range_metrics(table, lines, &paths, patch, PROTECTED);
    // A low-risk profile needs a measured change to regular, non-executable files.
    if metrics.risk == "low" && (paths.is_empty() || !only_regular_files(patch)) {
        metrics.risk = "medium";
    }
    Ok((metrics, digest(patch)))
}
