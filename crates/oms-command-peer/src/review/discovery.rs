//! Bounded, read-only reviews section for autonomous work discovery. Findings
//! come from the review findings producer and stay advisory history; only a
//! Plan-checked candidate acceptance is exact gate proof. Nothing here grants
//! authority, and fields the producer cannot bind stay unknown.
use super::load_findings;
use crate::{Error, Result, V, now, safety, storage, text};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const INDEX: &str = ".oms/artifacts/index.jsonl";
const DEFAULT_DIRECTORY: &str = ".oms/artifacts/review";
const MAX_DIRECTORIES: usize = 64;
const MAX_SOURCE: usize = 4 << 20;
const STATUSES: [&str; 5] = ["open", "fixed", "verified", "dismissed", "out-of-scope"];
const DISPOSITIONS: [&str; 4] = ["pass", "blocking-fail", "inconclusive", "cancelled"];
const ANCHORS: [&str; 5] = [
    "in-diff",
    "context",
    "outside-scope",
    "unclassified",
    "anchor-not-found",
];
const ANCHOR_STATUSES: [&str; 9] = [
    "verified",
    "relocated",
    "no-quote",
    "not-found",
    "ambiguous",
    "incomplete-quote",
    "untracked-source",
    "unavailable-source",
    "source-changed",
];

fn checkpoint(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(Error::new(130, "interrupted"))
    } else {
        Ok(())
    }
}

fn size(value: &Value) -> Result<usize> {
    oms_command_autonomy::value::canonical(value)
        .map(|raw| raw.len())
        .map_err(|e| Error::new(2, e.message))
}

/// The exact bytes the planner prompt embeds must pass the outbound scanner.
fn clean(value: &Value) -> bool {
    oms_command_autonomy::value::canonical(value).is_ok_and(|raw| safety::outbound(&raw).is_ok())
}

fn label(raw: &str, limit: usize) -> Option<&str> {
    (!raw.is_empty()
        && raw.len() <= limit
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/+-".contains(&b)))
    .then_some(raw)
}

fn hex64(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn finding_id(raw: &str) -> bool {
    raw.strip_prefix("f-")
        .is_some_and(|tail| tail.len() == 12 && tail.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn source_path(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 512
        && !raw.chars().any(char::is_control)
        && storage::relative(Path::new(raw)).is_ok()
}

fn reference(prefix: &str, parts: &[&str]) -> String {
    format!(
        "{prefix}:{}",
        &storage::hash(parts.join("\0").as_bytes())[..16]
    )
}

struct Root<'a> {
    name: &'static str,
    path: &'a Path,
}

#[derive(Default)]
struct Findings {
    scanned: usize,
    invalid: usize,
    unsafe_rows: usize,
    scope_unbound: usize,
    basis: BTreeMap<&'static str, usize>,
}

/// Current means the cited bytes equal the execution checkout now; a finding
/// without a stored source digest cannot be judged and stays unknown.
fn basis(
    execution: &Path,
    row: &V,
    digests: &mut BTreeMap<String, Option<std::result::Result<String, ()>>>,
    stop: &AtomicBool,
) -> Result<(&'static str, &'static str)> {
    let file = text(row, "file");
    if row.has("withheld") || file.is_empty() {
        return Ok(("unknown", "location_withheld"));
    }
    let bound = text(row, "source_sha256");
    if !hex64(bound) {
        return Ok(("unknown", "no_bound_source_digest"));
    }
    checkpoint(stop)?;
    let current = digests.entry(file.to_owned()).or_insert_with(|| {
        let root = storage::root(execution).ok()?;
        match root.read_no_follow(
            Path::new(file),
            oms_safe_fs::ByteReadOptions {
                missing_ok: false,
                max_bytes: MAX_SOURCE,
            },
        ) {
            Ok(bytes) => Some(Ok(storage::hash(&bytes))),
            Err(oms_safe_fs::ByteError::Missing) => None,
            Err(_) => Some(Err(())),
        }
    });
    Ok(match current {
        Some(Ok(digest)) if digest == bound => ("current", "cited_source_unchanged"),
        Some(Ok(_)) => ("stale", "cited_source_changed"),
        None => ("stale", "cited_source_missing"),
        Some(Err(())) => ("unknown", "cited_source_unreadable"),
    })
}

/// Whether the finding's diff digest matches the review scope it names.
fn scope_bound(
    root: &Path,
    directory: &Path,
    row: &V,
    scopes: &mut BTreeMap<String, Option<V>>,
) -> bool {
    let run = text(row, "run");
    let name = format!("_scope-{run}.json");
    if text(row, "scope") != name {
        return false;
    }
    let scope = scopes.entry(name.clone()).or_insert_with(|| {
        storage::read(root, &directory.join(&name), false)
            .ok()
            .and_then(|bytes| V::parse(&bytes).ok())
    });
    scope.as_ref().is_some_and(|scope| {
        hex64(text(row, "diff_sha256")) && scope.get("diff_sha256") == row.get("diff_sha256")
    })
}

fn finding_item(
    root: &Root<'_>,
    directory: &Path,
    row: &V,
    current: (&'static str, &'static str),
    bound: bool,
) -> Value {
    let withheld = row.has("withheld");
    let line = crate::number(row.get("line"))
        .filter(|n| *n >= 1.0 && n.fract() == 0.0 && *n <= u32::MAX as f64)
        .map(|n| n as u64);
    let pick = |key: &str, allowed: &[&str]| {
        let raw = text(row, key);
        allowed.contains(&raw).then_some(raw)
    };
    let directory = directory.to_string_lossy();
    let id = text(row, "id");
    let run = text(row, "run");
    json!({
        "kind": "historical-review-finding",
        "authority": "advisory-history",
        "ref": reference("review", &[root.name, &directory, id, run]),
        "finding_id": id,
        "file": (!withheld).then(|| text(row, "file")).filter(|f| !f.is_empty()),
        "line": line,
        "severity": text(row, "severity"),
        "status": pick("status", &STATUSES).unwrap_or("unknown"),
        "unresolved_blocking": row.get("unresolved_blocking").truth(),
        "summary": (!withheld && !row.get("redacted").truth())
            .then(|| oms_contract_markdown::bounded_line(text(row, "summary"), 240)),
        "withheld": withheld || row.get("redacted").truth(),
        "anchor": pick("anchor", &ANCHORS),
        "line_anchor_status": pick("line_anchor_status", &ANCHOR_STATUSES),
        "basis": current.0,
        "basis_reason": current.1,
        "scope_bound": bound,
        "provenance": {
            "root": root.name,
            "directory": directory,
            "run": run,
            "seat": label(text(row, "seat"), 64),
            "recorded_at": label(text(row, "ts"), 40),
            "runs": row.get("runs").array().len(),
        },
    })
}

/// Review directories the findings producer itself consults: the default plus
/// every directory named by an indexed seat answer.
fn directories(root: &Path, source: &mut Value, stop: &AtomicBool) -> Result<Vec<PathBuf>> {
    let mut found = BTreeSet::from([PathBuf::from(DEFAULT_DIRECTORY)]);
    let rows = storage::read_jsonl(root, Path::new(INDEX), true).and_then(|raw| {
        source["index_sha256"] = (!raw.is_empty()).then(|| storage::hash(&raw)).into();
        storage::rows(&raw)
    });
    checkpoint(stop)?;
    let mut invalid = 0;
    let mut outcomes = 0;
    match rows {
        Ok(rows) => {
            for row in rows {
                // Candidate outcomes are checked only through the Plan; a
                // pending or failed one is counted, never cited as proof.
                if text(&row, "kind") == "review-outcome" && !text(&row, "task_id").is_empty() {
                    outcomes += 1;
                }
                // Seat answers without a run hold no findings ledger; the
                // findings producer skips them too.
                if text(&row, "kind") != "review" || !row.has("run") {
                    continue;
                }
                let artifact = text(&row, "artifact");
                match Path::new(artifact).parent() {
                    Some(parent)
                        if storage::identifier(text(&row, "run"))
                            && source_path(artifact)
                            && storage::relative(parent).is_ok() =>
                    {
                        found.insert(parent.to_path_buf());
                    }
                    _ => invalid += 1,
                }
            }
        }
        Err(_) => source["index_gap"] = "unreadable_index".into(),
    }
    source["candidate_outcomes_unchecked"] = outcomes.into();
    source["invalid_index_rows"] = invalid.into();
    source["directories_dropped"] = found.len().saturating_sub(MAX_DIRECTORIES).into();
    Ok(found.into_iter().take(MAX_DIRECTORIES).collect())
}

fn plan_gates(
    execution: &Path,
    state: &Path,
    services: &dyn oms_command_plan::Services,
    stop: &AtomicBool,
    coverage: &mut Value,
) -> Result<Vec<Value>> {
    use oms_command_plan::json;
    let opened = crate::plan_delegate::open_plan_before(
        execution,
        state,
        execution,
        services,
        stop,
        Instant::now() + Duration::from_secs(30),
    );
    checkpoint(stop)?;
    let snapshot =
        match opened.and_then(|plan| plan.load().map_err(|e| Error::new(e.code, e.message))) {
            Ok(snapshot) => snapshot,
            Err(_) => {
                coverage["plan"] = "unavailable".into();
                return Ok(Vec::new());
            }
        };
    checkpoint(stop)?;
    coverage["plan"] = "available".into();
    let mut items = Vec::new();
    let mut invalid = 0;
    let mut awaiting = 0;
    let tasks = snapshot
        .plan
        .get("tasks")
        .object()
        .map_err(|e| Error::new(2, e.message))?;
    for (_, task) in tasks {
        checkpoint(stop)?;
        let projected = oms_command_plan::candidate_review::gate_projection(&snapshot, task)
            .and_then(|row| row.map(|row| json::canonical(&row)).transpose());
        let row = match projected {
            Ok(Some(raw)) => match oms_command_autonomy::value::parse(&raw) {
                Ok(row) => row,
                Err(_) => {
                    invalid += 1;
                    continue;
                }
            },
            Ok(None) => continue,
            Err(_) => {
                invalid += 1;
                continue;
            }
        };
        let field = |key: &str| row[key].as_str().unwrap_or_default();
        if field("basis") == "no-recorded-acceptance" {
            awaiting += 1;
            continue;
        }
        let proof_sha = field("proof_sha256");
        let event = field("outcome_event_id");
        let exact = field("basis") == "exact-gate-proof";
        let proof_path = format!(
            "{}/{proof_sha}.json",
            oms_command_plan::candidate_review::PROOF_DIRECTORY
        );
        if !storage::identifier(field("task_id"))
            || label(field("state"), 32).is_none()
            || !DISPOSITIONS.contains(&field("disposition"))
            || !hex64(proof_sha)
            || field("proof_path") != proof_path
            || label(event, 160).is_none()
        {
            invalid += 1;
            continue;
        }
        let mut item = json!({
            "kind": "candidate-review-gate",
            "authority": if exact { "exact-gate-proof" } else { "unverified-gate-record" },
            "ref": reference("review-gate", &[field("task_id"), event, proof_sha]),
        });
        for key in [
            "task_id",
            "state",
            "basis",
            "disposition",
            "outcome_event_id",
            "proof_path",
            "proof_sha256",
        ] {
            item[key] = row[key].clone();
        }
        items.push(item);
    }
    coverage["invalid"] = invalid.into();
    coverage["awaiting_acceptance"] = awaiting.into();
    coverage["projected"] = items.len().into();
    Ok(items)
}

/// Retained review evidence for the planner, bounded to `cap` canonical
/// bytes. `services` are the host's Plan services, so gate proof is read
/// exactly as the canonical Plan reads it. Unreadable sources become coverage
/// gaps; only cancellation is an error.
pub fn section(
    execution: &Path,
    state: &Path,
    services: &dyn oms_command_plan::Services,
    cap: usize,
    stop: &AtomicBool,
) -> Result<Value> {
    checkpoint(stop)?;
    let mut coverage = json!({
        "scope": "review-artifacts",
        "execution_root_sha256": storage::hash(execution.as_os_str().as_encoded_bytes()),
        "state_root_sha256": storage::hash(state.as_os_str().as_encoded_bytes()),
        "observed_at": now(),
        "complete": false,
        "selected": 0,
        "sources": [],
        "findings": {},
        "gates": {"plan": null},
    });
    let unavailable = |coverage: Value, reason: &str| -> Result<Value> {
        let section =
            json!({"status": "unavailable", "reason": reason, "coverage": coverage, "items": []});
        if size(&section)? > cap {
            return Err(Error::new(2, "reviews section exceeds its byte budget"));
        }
        Ok(section)
    };
    let physical = |path: &Path| storage::root(path).is_ok_and(|root| root.physical_root() == path);
    if !physical(execution) || !physical(state) {
        return unavailable(coverage, "review repository roots unavailable or changed");
    }
    let mut roots = vec![Root {
        name: "execution",
        path: execution,
    }];
    if state != execution {
        roots.push(Root {
            name: "state",
            path: state,
        });
    }
    let mut findings = Findings::default();
    let mut present = false;
    let mut complete = true;
    let mut rows = Vec::new();
    let mut digests = BTreeMap::new();
    for root in &roots {
        let mut source = json!({"root": root.name, "index_sha256": null, "index_gap": null});
        let dirs = directories(root.path, &mut source, stop)?;
        let mut existing = 0;
        let mut unreadable = 0;
        for directory in &dirs {
            checkpoint(stop)?;
            if !std::fs::symlink_metadata(root.path.join(directory)).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            existing += 1;
            let Ok(entries) = load_findings(root.path, directory) else {
                unreadable += 1;
                continue;
            };
            checkpoint(stop)?;
            let mut scopes = BTreeMap::new();
            for row in entries {
                checkpoint(stop)?;
                findings.scanned += 1;
                let withheld = row.has("withheld");
                let valid = finding_id(text(&row, "id"))
                    && storage::identifier(text(&row, "run"))
                    && ["blocking", "advisory"].contains(&text(&row, "severity"))
                    && (withheld && text(&row, "file").is_empty()
                        || source_path(text(&row, "file")));
                if !valid {
                    findings.invalid += 1;
                    continue;
                }
                let bound = scope_bound(root.path, directory, &row, &mut scopes);
                findings.scope_unbound += usize::from(!bound);
                let current = if bound {
                    basis(execution, &row, &mut digests, stop)?
                } else {
                    ("unknown", "review_scope_unbound")
                };
                let item = finding_item(root, directory, &row, current, bound);
                if !clean(&item) {
                    findings.unsafe_rows += 1;
                    continue;
                }
                *findings.basis.entry(current.0).or_default() += 1;
                rows.push(item);
            }
        }
        present |= existing > 0;
        complete &= source["index_gap"].is_null()
            && source["invalid_index_rows"] == 0
            && source["directories_dropped"] == 0
            && unreadable == 0;
        source["directories_present"] = existing.into();
        source["unreadable_directories"] = unreadable.into();
        coverage["sources"].as_array_mut().unwrap().push(source);
    }
    complete &= findings.invalid == 0 && findings.unsafe_rows == 0;
    // Unresolved blockers first, then newest history; gate items precede all.
    rows.sort_by(|a, b| {
        b["unresolved_blocking"]
            .as_bool()
            .cmp(&a["unresolved_blocking"].as_bool())
            .then_with(|| {
                b["provenance"]["recorded_at"]
                    .as_str()
                    .cmp(&a["provenance"]["recorded_at"].as_str())
            })
            .then_with(|| a["ref"].as_str().cmp(&b["ref"].as_str()))
    });
    let mut gates = plan_gates(execution, state, services, stop, &mut coverage["gates"])?;
    let mut unsafe_gates = 0;
    gates.retain(|item| {
        let keep = clean(item);
        unsafe_gates += usize::from(!keep);
        keep
    });
    gates.sort_by(|a, b| {
        (b["authority"] == "exact-gate-proof")
            .cmp(&(a["authority"] == "exact-gate-proof"))
            .then_with(|| a["ref"].as_str().cmp(&b["ref"].as_str()))
    });
    coverage["gates"]["unsafe"] = unsafe_gates.into();
    complete &= coverage["gates"]["plan"] == "available"
        && coverage["gates"]["invalid"] == 0
        && unsafe_gates == 0;
    present |= !gates.is_empty();
    let finding_count = rows.len();
    coverage["findings"] = json!({
        "scanned": findings.scanned,
        "invalid": findings.invalid,
        "unsafe": findings.unsafe_rows,
        "scope_unbound": findings.scope_unbound,
        "basis": findings.basis,
        "dropped_output_cap": 0,
    });
    if !present {
        coverage["complete"] = complete.into();
        return unavailable(coverage, "no recorded review artifacts");
    }
    let items = gates.into_iter().chain(rows).collect::<Vec<_>>();
    let total = items.len();
    // Trim by per-item size first, then re-measure the whole section.
    let mut used = size(
        &json!({"status": "available", "reason": null, "coverage": coverage.clone(), "items": []}),
    )?;
    let mut kept = Vec::new();
    for item in items {
        checkpoint(stop)?;
        used += size(&item)? + 1;
        if used > cap {
            break;
        }
        kept.push(item);
    }
    loop {
        let findings_kept = kept
            .iter()
            .filter(|item| item["kind"] == "historical-review-finding")
            .count();
        coverage["findings"]["dropped_output_cap"] = (finding_count - findings_kept).into();
        coverage["gates"]["selected"] = (kept.len() - findings_kept).into();
        coverage["selected"] = kept.len().into();
        coverage["complete"] = (complete && kept.len() == total).into();
        let section = json!({"status": "available", "reason": null, "coverage": coverage.clone(), "items": kept});
        if size(&section)? <= cap {
            if !clean(&section) {
                return unavailable(coverage, "review projection failed the outbound scan");
            }
            return Ok(section);
        }
        kept = section["items"].as_array().cloned().unwrap_or_default();
        if kept.pop().is_none() {
            return Err(Error::new(2, "reviews section exceeds its byte budget"));
        }
    }
}
