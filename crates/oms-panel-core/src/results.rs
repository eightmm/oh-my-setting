//! Owner-scoped result publication with two-phase verifier rechecks.
use crate::services::{ExecutionRequest, NativeCommand, query};
use crate::value::{array, text};
use crate::{Error, Result, Services, Store, Value, require};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;
pub const MAX_RESULT: usize = 1024 * 1024;
pub const MAX_DRAFT: usize = 4096;
pub const PATCH_MAX: usize = 16 * 1024 * 1024;
#[derive(Clone, Debug)]
pub struct FinalizeRequest {
    pub owner: String,
    pub task_id: String,
    pub main_attempt_id: String,
    pub summary_file: PathBuf,
    pub outcome: String,
    pub verify: Option<String>,
    pub evidence: Vec<PathBuf>,
    pub verify_timeout: Duration,
    pub execution_repo: PathBuf,
    pub notify: bool,
    pub landed_commit: Option<String>,
}
#[derive(Clone, Debug)]
pub struct AcceptRequest {
    pub owner: String,
    pub task_id: String,
    pub main_attempt_id: String,
    pub message: String,
    pub verify: String,
    pub execution_repo: PathBuf,
    pub expected_patch_sha256: Option<String>,
    pub allow_verifier_change: bool,
    pub allow_floor_change: Option<String>,
}
pub fn verified_patch(store: &Store, row: &Value) -> Result<Vec<u8>> {
    let path = row["patch"]
        .as_str()
        .ok_or_else(|| Error::new("patch path missing"))?;
    require(
        path.starts_with(".oms/artifacts/")
            && crate::hex(row["patch_sha256"].as_str().unwrap_or_default(), 64),
        "invalid indexed patch identity",
    )?;
    let body = store.read(Path::new(path), PATCH_MAX, false)?;
    require(
        crate::digest(&body) == row["patch_sha256"],
        "indexed patch digest changed",
    )?;
    Ok(body)
}
pub fn safe_summary(store: &Store, path: &Path) -> Result<String> {
    let body = crate::storage::input(store.repo(), path, MAX_DRAFT)?;
    let text = String::from_utf8(body).map_err(Error::new)?;
    require(
        !text.trim().is_empty() && !text.contains('\0'),
        "summary is empty or contains NUL",
    )?;
    crate::outbound(text.as_bytes())?;
    Ok(text)
}
pub fn evidence_reference(store: &Store, path: &Path) -> Result<Value> {
    let bytes = store.read(path, MAX_RESULT, false)?;
    Ok(serde_json::json!({"path":path,"sha256":crate::digest(&bytes),"bytes":bytes.len()}))
}
/// Use only for private launch evidence after proving the Main's lineage.
pub(crate) fn attempts_with_main_binding<'a>(
    attempts: &'a [Value],
    main: &Value,
) -> Cow<'a, [Value]> {
    if main["tool"] != "panel-main" || main["refs"].get("panel_room_participant").is_some() {
        return Cow::Borrowed(attempts);
    }
    let Some(index) = attempts.iter().position(|row| row == main) else {
        return Cow::Borrowed(attempts);
    };
    let mut projected = attempts.to_vec();
    projected[index]["refs"]["panel_room_participant"] =
        crate::state::main_participant(main).into();
    Cow::Owned(projected)
}

pub fn finalize_snapshot<S: Services + ?Sized>(
    repo: &Path,
    request: &FinalizeRequest,
    service: &S,
    stop: &AtomicBool,
) -> Result<Value> {
    let attempts = query(
        service,
        NativeCommand::Events,
        repo,
        &["list", "--json"],
        stop,
    )?;
    let main = array(&attempts)
        .iter()
        .find(|v| v["attempt_id"] == request.main_attempt_id)
        .ok_or_else(|| Error::new("finalizing main is not recorded"))?;
    require(
        main["tool"] == "panel-main"
            && main["provider"] == request.owner
            && main["terminal"] == false,
        "finalizing main identity is not live/owned",
    )?;
    let parents = crate::control::lineage(
        repo,
        array(&attempts),
        &request.main_attempt_id,
        service,
        stop,
        false,
    )?;
    let requires_acceptance = request.outcome == "accepted" || request.landed_commit.is_some();
    let attempts_slice = array(&attempts);
    let mut summary_ancestry =
        (!requires_acceptance).then(|| SummaryAncestry::new(attempts_slice, &parents));
    let mut related = Vec::new();
    let mut certified_inferred = Vec::new();
    for v in attempts_slice {
        if v["tool"] == "panel-main" {
            continue;
        }
        let certified = if v["task_id"] == request.task_id {
            Some(false)
        } else if v["task_id"].as_str().is_none_or(str::is_empty) {
            if requires_acceptance {
                parents
                    .contains(&text(v, "parent_attempt_id"))
                    .then_some(false)
            } else {
                (summary_ancestry
                    .as_mut()
                    .and_then(|ancestry| ancestry.task_for(v))
                    == Some(request.task_id.as_str()))
                .then_some(true)
            }
        } else {
            None
        };
        if let Some(certified) = certified {
            related.push(v.clone());
            certified_inferred.push(certified);
        }
    }
    require(!related.is_empty(), "task has no recorded attempts")?;
    require(
        related
            .iter()
            .zip(&certified_inferred)
            .all(|(v, &certified)| certified || descends(v, attempts_slice, &parents)),
        "task includes attempts owned by another main",
    )?;
    const MAX_FINALIZE_BLOCKERS: usize = 4;
    let mut launch_attempts = None;
    let mut blockers = Vec::new();
    let mut more = false;
    for attempt in &related {
        if attempt["terminal"] == true
            || (attempt["state"] == "review"
                && crate::control::stopped(
                    repo,
                    attempt,
                    launch_attempts
                        .get_or_insert_with(|| attempts_with_main_binding(array(&attempts), main)),
                )
                .is_ok())
        {
            continue;
        }
        if blockers.len() == MAX_FINALIZE_BLOCKERS {
            more = true;
            break;
        }
        let id = attempt["attempt_id"]
            .as_str()
            .filter(|id| {
                crate::native::operations::projection::id(id)
                    && crate::outbound(id.as_bytes()).is_ok()
            })
            .unwrap_or("unreported");
        let scope = if attempt["task_id"] == request.task_id {
            "task"
        } else {
            "inherited taskless descendant"
        };
        let reason = match attempt["state"].as_str() {
            Some("review") => Cow::Borrowed("missing verified whole-tree cleanup"),
            Some(state) if crate::state::LIVE_STATES.contains(&state) => {
                Cow::Owned(format!("lifecycle state {state}"))
            }
            _ => Cow::Borrowed("lifecycle state unknown"),
        };
        blockers.push(format!("{scope} attempt {id}, {reason}"));
    }
    if !blockers.is_empty() {
        if more {
            blockers.push("more remain".into());
        }
        return Err(Error::new(format!(
            "task has live or unconfirmed attempts ({})",
            blockers.join(" · ")
        )));
    }
    let store = Store::open(repo)?;
    let plan = store
        .json(Path::new(".oms/plan/tasks.json"), 4 * 1024 * 1024, true)?
        .unwrap_or(Value::Null);
    let task = plan["tasks"][&request.task_id].clone();
    if !task.is_null() {
        require(
            task["owner"]
                .as_str()
                .is_none_or(|v| v == request.owner || v == request.main_attempt_id),
            "plan task owner differs",
        )?;
        if task["claimed_by_participant"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
        {
            let participant = crate::state::main_participant(main);
            require(
                task["claimed_by_participant"] == participant,
                "plan claimant differs from current main",
            )?;
            // Lineage proves exact current Room membership for an implicit participant.
            if main["refs"].get("panel_room_participant").is_some() {
                let room = query(
                    service,
                    NativeCommand::Room,
                    repo,
                    &[
                        "show",
                        "--id",
                        &text(&main["refs"], "panel_room_id"),
                        "--json",
                    ],
                    stop,
                )?;
                require(
                    room["closed"] == false
                        && array(&room["participants"]).iter().any(|v| {
                            v["participant"] == participant
                                && v["joined"] == true
                                && v["role"] == "main"
                        }),
                    "current main is not joined to the task room",
                )?;
            }
        }
    }
    if request.outcome == "accepted" && request.landed_commit.is_none() {
        require(
            task["state"] == "done",
            "accepted requires native plan completion/publication proof",
        )?;
    }
    let evidence = request
        .evidence
        .iter()
        .map(|p| evidence_reference(&store, p))
        .collect::<Result<Vec<_>>>()?;
    let index = store.read(
        Path::new(".oms/artifacts/index.jsonl"),
        16 * 1024 * 1024,
        true,
    )?;
    let rows = index
        .split(|&b| b == b'\n')
        .filter(|v| !v.is_empty())
        .map(|line| crate::decode(line, MAX_RESULT))
        .collect::<Result<Vec<_>>>()?;
    let owned = |row: &Value| {
        row["task_id"] == request.task_id
            || related.iter().any(|v| v["attempt_id"] == row["attempt_id"])
    };
    // A plain `oms patch-land` has no task id and its admission neither task nor attempt id;
    // keep those that land one of this task's worker patches, in index order so the latest
    // landing stays last.
    let patches = rows
        .iter()
        .filter(|v| owned(v) && v["kind"] == "delegate" && v["patch_sha256"].is_string())
        .map(|v| &v["patch_sha256"])
        .collect::<Vec<_>>();
    let kept = |row: &Value| {
        owned(row)
            || (row["kind"] == "patch-land"
                && (row["task_id"].is_null() || row["task_id"] == "")
                && patches.contains(&&row["patch_sha256"]))
    };
    let admits = rows
        .iter()
        .filter(|v| kept(v))
        .filter_map(|land| crate::control::landing_admit(&rows, land))
        .collect::<Vec<_>>();
    let result_rows = rows
        .iter()
        .filter(|v| kept(v) || admits.iter().any(|admit| std::ptr::eq(*admit, *v)))
        .cloned()
        .collect::<Vec<_>>();
    let selection = crate::control::select(
        repo,
        related
            .iter()
            .filter(|v| v["refs"]["panel_role"] == "worker" && v["refs"]["panel_access"] == "write")
            .cloned()
            .collect(),
        array(&attempts),
        launch_attempts.get_or_insert_with(|| attempts_with_main_binding(array(&attempts), main)),
        &result_rows,
        Some(&request.main_attempt_id),
        service,
        stop,
    )?;
    if request.outcome == "accepted" || request.landed_commit.is_some() {
        require(
            task["panel_accept"].is_null() || !selection.workers.is_empty(),
            "saved candidate acceptance has no selected worker",
        )?;
        for worker in &selection.workers {
            require(
                worker["refs"]["panel_purpose"] != "investigate",
                "report-only findings cannot be accepted",
            )?;
            let admission = crate::control::admission(&result_rows, worker)
                .ok_or_else(|| Error::new("write worker lacks matching landed patch evidence"))?;
            let patch = result_rows
                .iter()
                .rev()
                .find(|v| v["kind"] == "delegate" && v["attempt_id"] == worker["attempt_id"])
                .ok_or_else(|| Error::new("worker patch unavailable"))?;
            let bytes = verified_patch(&store, patch)?;
            require(
                admission["patch_sha256"] == crate::digest(&bytes),
                "admission bytes changed",
            )?;
            let source =
                crate::services::candidate_plan(repo, &request.execution_repo, service, stop)?;
            crate::control::review_gate(&source, &request.task_id, patch, true)?;
            let scopes = crate::control::scopes(repo, worker, service, stop)?;
            for path in crate::files::patch_paths(&bytes)? {
                require(
                    scopes.iter().any(|v| oms_command_room::overlaps(v, &path)),
                    "accepted patch leaves declared scope",
                )?;
            }
        }
    }
    let binding = crate::control::plan_binding(&plan, &request.task_id)?;
    Ok(
        serde_json::json!({"main":main,"binding":binding,"task":task,"related_attempts":related,
        "related_rows":result_rows,"evidence":evidence,"superseded_attempts":selection.superseded,
        "admission_event_ids":selection.workers.iter().filter_map(|v| crate::control::admission(&result_rows,v))
            .map(|v| &v["event_id"]).collect::<Vec<_>>()}),
    )
}
fn descends(row: &Value, attempts: &[Value], parents: &std::collections::BTreeSet<String>) -> bool {
    let mut cursor = text(row, "attempt_id");
    let mut seen = std::collections::BTreeSet::new();
    while !parents.contains(&cursor) {
        if cursor.is_empty() || !seen.insert(cursor.clone()) {
            return false;
        }
        let Some(row) = attempts.iter().find(|v| v["attempt_id"] == cursor) else {
            return false;
        };
        cursor = text(row, "parent_attempt_id");
    }
    true
}

#[derive(Clone, Copy)]
enum Ancestry<'a> {
    Invalid,
    Certified(Option<&'a str>),
}

struct SummaryAncestry<'a> {
    by_id: std::collections::HashMap<&'a str, Option<&'a Value>>,
    parents: &'a std::collections::BTreeSet<String>,
    memo: std::collections::HashMap<&'a str, Ancestry<'a>>,
}

impl<'a> SummaryAncestry<'a> {
    fn new(attempts: &'a [Value], parents: &'a std::collections::BTreeSet<String>) -> Self {
        let mut by_id = std::collections::HashMap::with_capacity(attempts.len());
        for row in attempts {
            if let Some(id) = row["attempt_id"].as_str().filter(|v| !v.is_empty()) {
                by_id
                    .entry(id)
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(row));
            }
        }
        Self {
            by_id,
            parents,
            memo: std::collections::HashMap::new(),
        }
    }

    fn task_for(&mut self, row: &'a Value) -> Option<&'a str> {
        let start_id = row["attempt_id"].as_str().filter(|v| !v.is_empty())?;
        let mut cursor = start_id;
        let mut path: Vec<(&'a str, Option<&'a str>)> = Vec::new();
        let mut in_path = std::collections::HashSet::new();
        let terminal = loop {
            if let Some(&cached) = self.memo.get(cursor) {
                break cached;
            }
            if self.parents.contains(cursor) {
                break if matches!(self.by_id.get(cursor), Some(Some(_))) {
                    Ancestry::Certified(None)
                } else {
                    Ancestry::Invalid
                };
            }
            if !in_path.insert(cursor) {
                break Ancestry::Invalid;
            }
            match self.by_id.get(cursor) {
                Some(Some(node)) => {
                    if node["tool"] == "panel-main" {
                        break Ancestry::Invalid;
                    }
                    let own_task = node["task_id"].as_str().filter(|v| !v.is_empty());
                    path.push((cursor, own_task));
                    if let Some(parent) =
                        node["parent_attempt_id"].as_str().filter(|v| !v.is_empty())
                    {
                        cursor = parent;
                    } else {
                        break Ancestry::Invalid;
                    }
                }
                Some(None) | None => break Ancestry::Invalid,
            }
        };
        let mut resolved = terminal;
        for (node_id, own_task) in path.into_iter().rev() {
            resolved = match resolved {
                Ancestry::Invalid => Ancestry::Invalid,
                Ancestry::Certified(above) => Ancestry::Certified(own_task.or(above)),
            };
            self.memo.insert(node_id, resolved);
        }
        match resolved {
            Ancestry::Certified(task) => task,
            Ancestry::Invalid => None,
        }
    }
}

pub fn finalize(
    repo: &Path,
    request: &FinalizeRequest,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Value> {
    crate::parent_only()?;
    crate::identifier(&request.task_id)?;
    crate::identifier(&request.main_attempt_id)?;
    require(
        ["codex", "claude", "pi", "antigravity"].contains(&request.owner.as_str())
            && ["completed", "accepted", "failed", "rejected"].contains(&request.outcome.as_str()),
        "invalid owner result",
    )?;
    require(
        !request.verify_timeout.is_zero()
            && request.verify_timeout <= Duration::from_secs(86400)
            && request.evidence.len() <= 8,
        "invalid verify timeout/evidence count",
    )?;
    require(
        request.landed_commit.as_deref().is_none_or(|v| {
            (crate::hex(v, 40) || crate::hex(v, 64))
                && ["accepted", "completed"].contains(&request.outcome.as_str())
        }),
        "invalid landed commit/outcome",
    )?;
    let requires_acceptance = request.outcome == "accepted" || request.landed_commit.is_some();
    require(
        !requires_acceptance
            || (request
                .verify
                .as_ref()
                .is_some_and(|v| !v.trim().is_empty())),
        "accepted requires evidence and a passing verifier",
    )?;
    let store = Store::open(repo)?;
    let summary = safe_summary(&store, &request.summary_file)?;
    let execution = std::fs::canonicalize(&request.execution_repo).map_err(Error::new)?;
    crate::control::review_readers(repo, &execution)?;
    let mut resolved = request.clone();
    if requires_acceptance && resolved.evidence.is_empty() {
        let snapshot = service.finalize_authority(repo, request, stop)?;
        resolved.evidence = automatic_evidence(&store, &snapshot)?;
    }
    let request = &resolved;
    let before = {
        let tx = store.transaction("panel-results", Duration::from_secs(10))?;
        let snap = service.finalize_authority(repo, request, stop)?;
        tx.check()?;
        snap
    };
    let landed = if request.landed_commit.is_some() {
        Some(crate::acceptance::validate_landed(
            repo, request, service, stop,
        )?)
    } else {
        None
    };
    let mut verification = serde_json::json!({"status":"not_run"});
    if let Some(command) = &request.verify {
        require(
            !command.trim().is_empty() && !command.contains('\0'),
            "verifier is blank or contains NUL",
        )?;
        let mut execution = ExecutionRequest::new(
            vec!["bash".into(), "-c".into(), command.into()],
            &request.execution_repo,
        );
        execution.timeout = request.verify_timeout;
        execution.output_limit = 8192;
        let result = service.execute(&execution, stop)?;
        let passed = result.code == 0 && result.cleanup_complete && result.output_complete;
        verification = serde_json::json!({"status":if passed {"passed"} else {"failed"},"exit":result.code,"command_sha256":crate::digest(command.as_bytes())});
        if requires_acceptance {
            require(
                passed,
                "accepted verifier failed or process cleanup is unconfirmed",
            )?;
        }
    }
    crate::checkpoint(stop)?;
    let tx = store.transaction("panel-results", Duration::from_secs(10))?;
    let mut after = service.finalize_authority(repo, request, stop)?;
    require(
        after == before,
        "result authority/evidence changed during verification",
    )?;
    if let Some(landed) = landed {
        require(
            crate::acceptance::validate_landed(repo, request, service, stop)? == landed,
            "landed acceptance changed during verification",
        )?;
        tx.check()?;
        crate::acceptance::finish_landed(repo, request, &before, service, stop)?;
        after = service.finalize_authority(repo, request, stop)?;
    }
    let mut recent = array(&after["related_attempts"]).iter().collect::<Vec<_>>();
    recent.sort_by_key(|v| (text(v, "created_at"), text(v, "attempt_id")));
    let recent = &recent[recent.len().saturating_sub(20)..];
    let mut payload = serde_json::json!({"schema":1,"kind":"oms-panel-result","task_id":request.task_id,"owner":request.owner,
        "outcome":request.outcome,"summary":summary,"summary_sha256":crate::digest(summary.as_bytes()),"verification":verification,
        "evidence":after["evidence"],"main_attempt_id":request.main_attempt_id,"plan_binding":after["binding"],
        "superseded_attempts":after["superseded_attempts"],"admission_event_ids":after["admission_event_ids"],
        "attempt_ids":recent.iter().filter_map(|v| v["attempt_id"].as_str()).collect::<Vec<_>>()});
    let raw = oms_json::parse_strict(&crate::value::encoded(&payload)?).map_err(Error::new)?;
    let revision = oms_json::projection_cache_digest(&raw).map_err(Error::new)?[..24].to_owned();
    payload["revision"] = revision.clone().into();
    let relative = format!(
        ".oms/artifacts/panel-results/result-{}-{revision}.json",
        request.task_id
    );
    tx.write_json(Path::new(&relative), &payload, true, MAX_RESULT)?;
    // Artifact registration is a separate durable producer operation. A failure
    // leaves the immutable artifact, never authorization to repeat verification.
    let mut registration = payload.clone();
    registration["artifact"] = relative.clone().into();
    if !index_rows(repo)
        .map_err(|e| Error {
            publication_uncertain: true,
            ..e
        })?
        .iter()
        .any(|row| {
            row["kind"] == "panel-result"
                && row["task_id"] == request.task_id
                && row["artifact"] == relative
        })
    {
        service
            .register_result(repo, &registration, stop)
            .map_err(|e| Error {
                code: e.code,
                publication_uncertain: true,
                message: format!(
                    "result {relative} published; registration pending: {}",
                    e.message
                ),
            })?;
    }
    resolve_failed_outcomes(repo, request, &relative, &revision, service, stop).map_err(|e| {
        Error {
            publication_uncertain: true,
            ..e
        }
    })?;
    payload["artifact"] = relative.into();
    payload["settlement"] = settle(repo, &payload, &after, service, stop);
    if request.notify {
        let delivery = deliver(&store, &tx, &payload, false, service, stop).map_err(|e| Error {
            publication_uncertain: true,
            ..e
        })?;
        payload["delivery"] = delivery["receipt"].clone();
    }
    Ok(payload)
}
pub fn accept(
    repo: &Path,
    request: &AcceptRequest,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Value> {
    validate_accept(request)?;
    service.accept(repo, request, stop)
}
pub(crate) fn validate_accept(request: &AcceptRequest) -> Result<()> {
    crate::parent_only()?;
    crate::identifier(&request.task_id)?;
    crate::identifier(&request.main_attempt_id)?;
    require(
        ["codex", "claude", "pi", "antigravity"].contains(&request.owner.as_str()),
        "invalid accept owner",
    )?;
    require(
        !request.message.contains('\0')
            && !request.verify.contains('\0')
            && request.message.len() <= crate::dispatch::MAX_PROMPT
            && request.verify.len() <= crate::dispatch::MAX_PROMPT,
        "accept input is oversized or contains NUL",
    )?;
    require(
        !request.message.trim().is_empty() && !request.verify.trim().is_empty(),
        "accept requires a commit message and verifier",
    )?;
    require(
        request
            .expected_patch_sha256
            .as_deref()
            .is_none_or(|v| crate::hex(v, 64)),
        "expected patch digest must be lowercase SHA-256",
    )?;
    require(
        request
            .allow_floor_change
            .as_ref()
            .is_none_or(|v| !v.trim().is_empty() && !v.chars().any(char::is_control)),
        "floor-change reason must be a nonblank line",
    )?;
    crate::outbound(request.message.as_bytes())?;
    Ok(())
}
pub fn outcomes(repo: &Path, tasks: &[String]) -> Result<Vec<Value>> {
    let store = Store::open(repo)?;
    let rows = index_rows(repo)?;
    let plan = store
        .json(Path::new(".oms/plan/tasks.json"), 4 * MAX_RESULT, true)?
        .unwrap_or(Value::Null);
    outcomes_from(&store, &plan, &rows, tasks)
}
/// Same as `outcomes` over rows and plan the caller already read.
pub fn outcomes_from(
    store: &Store,
    plan: &Value,
    rows: &[Value],
    tasks: &[String],
) -> Result<Vec<Value>> {
    outcomes_cached(store, plan, rows, tasks, None)
}
/// `outcomes_from` reusing a verified result payload while the row digest and
/// the artifact file stamp are unchanged.
pub fn outcomes_cached(
    store: &Store,
    plan: &Value,
    rows: &[Value],
    tasks: &[String],
    cache: Option<(&crate::cache::Cache, &Path)>,
) -> Result<Vec<Value>> {
    let wanted: std::collections::HashSet<&str> = tasks.iter().map(String::as_str).collect();
    let mut latest: std::collections::BTreeMap<String, &Value> = std::collections::BTreeMap::new();
    for row in rows {
        if row["kind"] != "panel-result" {
            continue;
        }
        let task = text(row, "task_id");
        if wanted.contains(task.as_str()) {
            latest.insert(task, row);
        }
    }
    let mut newest = std::collections::BTreeMap::new();
    for (task, row) in latest {
        let value = match cache {
            Some((cache, repo)) => {
                let key = format!("result:{task}");
                let print = format!(
                    "{}:{}",
                    text(row, "artifact_sha256"),
                    crate::cache::stamp(&repo.join(text(row, "artifact")))
                );
                match cache.read(&key, &print) {
                    Some(v) => v,
                    None => {
                        let v = load_result(store, row)?;
                        cache.insert(key, print, v.clone())?;
                        v
                    }
                }
            }
            None => load_result(store, row)?,
        };
        newest.insert(task, value);
    }
    newest
        .into_iter()
        .filter_map(
            |(task, value)| match crate::control::plan_binding(plan, &task) {
                Ok(binding)
                    if binding.is_null()
                        || value["plan_binding"].is_null()
                        || value["plan_binding"] == binding =>
                {
                    Some(Ok(value))
                }
                Ok(_) => None,
                Err(e) => Some(Err(e)),
            },
        )
        .collect()
}
fn settle(
    repo: &Path,
    payload: &Value,
    snapshot: &Value,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Value {
    let mut report =
        serde_json::json!({"candidates":[],"pending":[],"applied":[],"errors":[],"executes":true});
    for row in array(&snapshot["related_attempts"]).iter().filter(|v| {
        v["state"] == "review"
            && v["refs"]["panel_role"] == "worker"
            && v["refs"]["panel_access"] == "write"
    }) {
        let ident = text(row, "attempt_id");
        let superseded = array(&payload["superseded_attempts"])
            .iter()
            .any(|v| v["attempt_id"] == ident);
        let outcome = text(payload, "outcome");
        let (target, reason) = if superseded {
            ("cancelled", "owner_superseded")
        } else {
            match outcome.as_str() {
                "accepted" => ("done", "owner_accepted"),
                "completed" => ("done", "owner_completed"),
                "rejected" => ("cancelled", "owner_rejected"),
                _ => {
                    report["pending"].as_array_mut().unwrap().push(ident.into());
                    continue;
                }
            }
        };
        report["candidates"]
            .as_array_mut()
            .unwrap()
            .push(ident.clone().into());
        let apply = (|| -> Result<()> {
            let sequence = row["sequence"]
                .as_u64()
                .ok_or_else(|| Error::new("worker sequence unavailable"))?;
            let key = format!(
                "review-settle-{}",
                crate::digest(
                    format!("{}:{}", text(payload, "task_id"), text(payload, "revision"))
                        .as_bytes()
                )
            );
            service
                .command(
                    NativeCommand::Events,
                    repo,
                    &crate::services::args(&[
                        "transition",
                        "--attempt",
                        &ident,
                        "--state",
                        target,
                        "--expected-state",
                        "review",
                        "--expected-seq",
                        &sequence.to_string(),
                        "--actor",
                        "panel-review-settlement",
                        "--reason-code",
                        reason,
                        "--idempotency-key",
                        &key,
                    ]),
                    stop,
                )?
                .success()
        })();
        match apply {
            Ok(()) => report["applied"].as_array_mut().unwrap().push(ident.into()),
            Err(e) => report["errors"].as_array_mut().unwrap().push(serde_json::json!({"attempt_id":ident,"error":crate::eventlog::clean(&e.message,240)})),
        }
    }
    report
}

fn automatic_evidence(store: &Store, snapshot: &Value) -> Result<Vec<PathBuf>> {
    let ids = array(&snapshot["admission_event_ids"]);
    require(
        !ids.is_empty(),
        "accepted requires evidence when admissions are missing or ambiguous",
    )?;
    let rows = array(&snapshot["related_rows"]);
    let mut evidence = std::collections::BTreeSet::new();
    for id in ids {
        let admission = rows
            .iter()
            .find(|v| v["event_id"] == *id)
            .ok_or_else(|| Error::new("admission evidence unavailable"))?;
        require(
            admission["patch_sha256"]
                .as_str()
                .is_some_and(|v| crate::hex(v, 64)),
            "invalid admission patch identity",
        )?;
        let candidates = rows
            .iter()
            .filter(|v| match crate::control::landing_admit(rows, admission) {
                Some(admit) => admit == *v,
                None => {
                    v["kind"] == "patch-admit"
                        && v["exit"] == 0
                        && v["patch_sha256"] == admission["patch_sha256"]
                        && (v["task_id"].is_null()
                            || v["task_id"] == ""
                            || v["task_id"] == admission["task_id"])
                        && (admission["plan_id"].is_null() || v["plan_id"] == admission["plan_id"])
                }
            })
            .filter(|v| indexed_artifact(store, v).is_ok())
            .map(|v| PathBuf::from(text(v, "artifact")))
            .collect::<std::collections::BTreeSet<_>>();
        require(
            candidates.len() == 1,
            "accepted requires evidence when admission artifacts are missing or ambiguous",
        )?;
        evidence.extend(candidates);
    }
    require(
        evidence.len() <= 8,
        "use at most eight evidence references; provide evidence explicitly",
    )?;
    Ok(evidence.into_iter().collect())
}
pub fn index_rows(repo: &Path) -> Result<Vec<Value>> {
    let raw = oms_command_telemetry::store::read_index(repo, None, true)
        .map_err(crate::services::telemetry_error)?;
    raw.split(|&v| v == b'\n')
        .filter(|v| !v.is_empty())
        .map(|v| crate::decode(v, MAX_RESULT))
        .collect()
}
fn resolve_failed_outcomes(
    repo: &Path,
    request: &FinalizeRequest,
    relative: &str,
    revision: &str,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<()> {
    let rows = index_rows(repo)?;
    let Some(boundary) = rows.iter().rposition(|v| {
        v["kind"] == "panel-result" && v["task_id"] == request.task_id && v["artifact"] == relative
    }) else {
        return Ok(());
    };
    let attempts = query(
        service,
        NativeCommand::Events,
        repo,
        &["list", "--json"],
        stop,
    )?;
    let linked = array(&attempts)
        .iter()
        .filter(|v| v["task_id"] == request.task_id)
        .filter_map(|v| v["attempt_id"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let resolved = rows
        .iter()
        .filter(|v| v["kind"] == "artifact-resolution")
        .filter_map(|v| v["resolves_event_id"].as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let ids = rows[..boundary]
        .iter()
        .filter(|v| {
            v["kind"] != "artifact-resolution"
                && v["kind"] != "panel-result"
                && v["exit"].as_i64().is_some_and(|n| n != 0)
                && (v["task_id"] == request.task_id
                    || (v["task_id"].as_str().is_none_or(str::is_empty)
                        && v["attempt_id"]
                            .as_str()
                            .is_some_and(|id| linked.contains(id))))
        })
        .filter_map(|v| v["event_id"].as_str())
        .filter(|id| !resolved.contains(id))
        .collect::<Vec<_>>();
    let reason = format!(
        "owner finalize {}: result revision {revision}",
        request.outcome
    );
    for batch in ids.chunks(100) {
        let raw = oms_command_telemetry::store::read_index(repo, None, true)
            .map_err(crate::services::telemetry_error)?;
        let current = raw
            .split(|v| *v == b'\n')
            .filter(|v| !v.is_empty())
            .map(|v| crate::decode(v, MAX_RESULT))
            .collect::<Result<Vec<_>>>()?;
        let done = current
            .iter()
            .filter(|v| v["kind"] == "artifact-resolution")
            .filter_map(|v| v["resolves_event_id"].as_str())
            .collect::<std::collections::BTreeSet<_>>();
        let mut lines = Vec::new();
        for id in batch {
            if done.contains(id) {
                continue;
            }
            let target = current
                .iter()
                .find(|v| v["event_id"] == *id)
                .ok_or_else(|| Error::new("failed outcome disappeared before resolution"))?;
            require(
                target["schema"] == 1
                    && target["exit"].as_u64().is_some_and(|v| v > 0)
                    && ["operation_id", "artifact_id", "ts", "kind"]
                        .iter()
                        .all(|key| target[*key].as_str().is_some_and(|v| !v.is_empty()))
                    && target["provider"].is_string(),
                "resolve target must be a complete schema-1 failure; migrate legacy evidence first",
            )?;
            let row = serde_json::json!({"schema":1,"kind":"artifact-resolution","event_id":format!("evt_resolve_{}",crate::value::unique()?),"operation_id":target["operation_id"],"artifact_id":target["artifact_id"],"ts":crate::now(),"provider":request.owner,"exit":0,"parent_event_id":id,"resolves_event_id":id,"resolution":"resolved","reason":reason});
            lines.push(crate::value::encoded(&row)?);
        }
        let borrowed = lines.iter().map(Vec::as_slice).collect::<Vec<_>>();
        oms_command_telemetry::store::append_rows(
            repo,
            None,
            &borrowed,
            &oms_command_telemetry::store::AppendOptions {
                expected: Some(raw),
                ..Default::default()
            },
            stop,
        )
        .map_err(crate::services::telemetry_error)?;
    }
    Ok(())
}
#[derive(Clone, Debug)]
pub struct ResultsRequest {
    pub task_id: Option<String>,
    pub room_participant: Option<String>,
    pub offset: usize,
    pub limit: usize,
    pub include_preflight: bool,
}
impl Default for ResultsRequest {
    fn default() -> Self {
        Self {
            task_id: None,
            room_participant: None,
            offset: 0,
            limit: 20,
            include_preflight: false,
        }
    }
}
pub fn results(
    repo: &Path,
    task: Option<&str>,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Value> {
    results_page(
        repo,
        &ResultsRequest {
            task_id: task.map(str::to_owned),
            ..Default::default()
        },
        service,
        stop,
    )
}
fn load_result(store: &Store, row: &Value) -> Result<Value> {
    let path = text(row, "artifact");
    require(
        path.starts_with(".oms/artifacts/panel-results/"),
        "result artifact outside result store",
    )?;
    let body = store.read(Path::new(&path), MAX_RESULT, false)?;
    require(
        row["artifact_sha256"]
            .as_str()
            .is_some_and(|v| crate::hex(v, 64) && crate::digest(&body) == v),
        "result artifact digest differs",
    )?;
    let value = crate::decode(&body, MAX_RESULT)?;
    require(
        value["schema"] == 1
            && value["kind"] == "oms-panel-result"
            && value["task_id"] == row["task_id"],
        "invalid result identity",
    )?;
    require(
        value["revision"]
            .as_str()
            .is_some_and(|v| crate::hex(v, 24))
            && value["summary"].as_str().is_some_and(|summary| {
                value["summary_sha256"] == crate::digest(summary.as_bytes())
            }),
        "invalid result revision or summary digest",
    )?;
    Ok(value)
}

/// Read an indexed result only when bound to this exact stored task generation.
pub fn verified_bound_result(store: &Store, plan: &Value, row: &Value) -> Result<Option<Value>> {
    let task = row["task_id"]
        .as_str()
        .ok_or_else(|| Error::new("missing result task"))?;
    let binding = crate::control::plan_binding(plan, task)?;
    if binding.is_null() || !binding["plan_id"].is_string() {
        return Ok(None);
    }
    let result = load_result(store, row)?;
    Ok((result["plan_binding"] == binding).then_some(result))
}

const MAX_NATIVE_RETURNS: usize = 20;

fn native_action<const N: usize>(kind: &str, reason: &str, commands: [Option<Value>; N]) -> Value {
    let commands: Vec<_> = commands.into_iter().flatten().collect();
    serde_json::json!({"kind":kind,"reason":reason,"commands":commands})
}

// JSON argv cannot express a non-UTF-8 checkout. Omit the command instead of
// substituting a different path or letting the consuming process choose a repo.
fn native_command(mut command: Value, repo: Option<&str>, room: Option<&str>) -> Option<Value> {
    let argv = command["argv"].as_array_mut()?;
    argv.extend(["--repo".into(), repo?.into()]);
    if let Some(room) = room {
        argv.extend(["--room".into(), room.into()]);
    }
    Some(command)
}

fn native_inspect(task: &str, repo: Option<&str>) -> Option<Value> {
    native_command(
        serde_json::json!({"argv":["oms","panel","--results","--task-id",task,"--json"]}),
        repo,
        None,
    )
}

fn native_plan_task<'a>(report: &Value, plan: &'a Value) -> Option<&'a Value> {
    let mut matching = array(&plan["tasks"])
        .iter()
        .filter(|row| row["id"] == report["task_id"]);
    let task = matching.next()?;
    (matching.next().is_none()
        && plan["plan_id"] == report["plan_id"]
        && task["lease_id"] == report["lease_id"]
        && task["lease_epoch"] == report["lease_epoch"]
        && task["provider"] == report["owner"]
        && &task["claimed_by_participant"]
            == report
                .get("parent_participant")
                .unwrap_or(&report["parent_attempt_id"]))
    .then_some(task)
}

type Landings = std::result::Result<std::collections::HashMap<String, Vec<Value>>, &'static str>;
const LANDINGS_MAX: usize = 8 * 1024 * 1024;
const LANDING_REPORT_ONLY: &str = "report-only result has no landed patch";
const LANDING_TASK: &str = "canonical Plan task or lease is unavailable or changed";
const LANDING_NOT_DONE: &str = "canonical Plan task is not done or its completion is unverified";
const LANDING_REVIEW: &str = "Plan review evidence does not name this retained result and patch";
const LANDING_UNAVAILABLE: &str = "landing receipts unavailable or beyond the bounded view";
const LANDING_NO_RECEIPT: &str = "no completed canonical landing receipt for this reviewed patch";
const LANDING_COMMIT: &str = "landed through a commit receipt, not native patch-land";
const LANDING_MISMATCH: &str = "landing receipt does not match this Plan task, lease or patch";
const LANDING_STAMP: &str = "canonical landing or Plan receipt digest is missing or invalid";
const LANDING_CONFLICT: &str = "landing index row conflicts with the receipt";
const LANDING_ADMISSION: &str =
    "landing admission for this receipt is missing, ambiguous or not verified";

const LANDING_RECEIPT_FIELDS: [&str; 10] = [
    "landing_id",
    "patch",
    "patch_sha",
    "base_sha",
    "task",
    "lease",
    "plan_receipt_sha",
    "plan_done_receipt_sha",
    "approval",
    "approval_version",
];

fn native_landing_receipt(row: &Value) -> Option<String> {
    use oms_command_plan::json;
    if row["schema"].as_u64() != Some(1) {
        return None;
    }
    // The landing writer stamps only this immutable projection of its intent.
    let mut receipt = json::object([("schema", json::number(1))]);
    for field in LANDING_RECEIPT_FIELDS {
        receipt
            .set(field, json::string(row[field].as_str()?))
            .ok()?;
    }
    let hash = json::hash(&receipt).ok()?;
    (row["receipt_sha"] == hash.as_str()).then_some(hash)
}

fn native_plan_landing_stamps(task: &Value, reviewed_patch: &str) -> Option<(String, String)> {
    use oms_command_plan::json;
    let mut stored = json::parse(&serde_json::to_vec(task).ok()?).ok()?;
    // Plan List overlays these fields on the stored task. Its stamp must
    // match the reconstructed task, including any unknown stored fields.
    for field in [
        "claim_age_s",
        "claim_expired",
        "contract_stale",
        "issue_cache",
        "stale_contracts",
        "task_sha256",
    ] {
        stored.remove(field);
    }
    if task["task_sha256"].as_str()? != json::hash(&stored).ok()?.as_str() {
        return None;
    }
    let done = json::receipt_digest(&stored).ok()?;
    // Native Finish changes the patch path to its frozen landing path.
    stored.set("patch", json::string(reviewed_patch)).ok()?;
    Some((json::receipt_digest(&stored).ok()?, done))
}

fn landing_event_id<'a>(row: &'a Value, index: &[Value]) -> Option<&'a str> {
    row["event_id"]
        .as_str()
        .filter(|id| id.strip_prefix("art_").is_some_and(|id| crate::hex(id, 32)))
        .filter(|id| {
            index
                .iter()
                .filter(|candidate| candidate["event_id"] == *id)
                .take(2)
                .count()
                == 1
        })
}

fn native_admission_report(
    store: &Store,
    admit: &Value,
    file: &str,
    patch: &str,
    base: &str,
    verify: &str,
) -> Option<()> {
    let attempt = admit["operation_id"].as_str()?;
    let generation = attempt.strip_prefix("att_")?;
    if !crate::hex(generation, 32)
        || admit["artifact"] != format!(".oms/artifacts/admit/admit-{attempt}.md").as_str()
    {
        return None;
    }
    let bytes = indexed_artifact(store, admit).ok()?;
    let report = std::str::from_utf8(&bytes).ok()?;
    if !report.ends_with('\n') {
        return None;
    }
    let mut lines = report.split_terminator('\n');
    let fields: [&str; 11] = std::array::from_fn(|_| lines.next().unwrap_or_default());
    let [
        "# Patch admission: ADMIT",
        "",
        report_patch,
        patch_sha,
        checked_base,
        "- verification: command",
        verify_sha,
        checked,
        "",
        "## Ladder",
        "",
    ] = fields
    else {
        return None;
    };
    // Admission names its private capture, which may be pruned after landing.
    // The frozen publication path is proved separately by the landing receipt.
    let capture = Path::new(report_patch.strip_prefix("- patch: ")?);
    let capture_generation = capture.parent()?.file_name()?.to_str()?;
    let checked = checked.strip_prefix("- checked: ")?;
    // A command-verifying admission always records these policy gates in order.
    // Only batch prerequisites, base-floor and regression are conditional.
    let mut ladder = lines
        .take_while(|line| !line.is_empty())
        .map(|line| {
            let (gate, detail) = line.strip_prefix("- ")?.split_once(": PASS — ")?;
            (!detail.is_empty() && !detail.chars().any(char::is_control)).then_some((gate, detail))
        })
        .peekable();
    if ladder.next()? != Some(("apply", "patch applies cleanly")) {
        return None;
    }
    for required in ["scope", "syntax", "tests", "encoding-loss", "verifier"] {
        if ladder.next()??.0 != required {
            return None;
        }
    }
    while ladder.next_if(|row| matches!(row, Some(("batch-prefix", detail)) if detail.starts_with("earlier task ") && detail.ends_with(" verification exit 0"))).is_some() {}
    if ladder.next()? != Some(("verify", "candidate verification exit 0")) {
        return None;
    }
    for optional in ["base-floor", "regression"] {
        ladder.next_if(|row| row.is_some_and(|(gate, _)| gate == optional));
    }
    if ladder.next()?
        != Some((
            "batch-prefix",
            "batch prefix stayed unchanged during admission",
        ))
        || ladder.next()?
            != Some((
                "source-integrity",
                "HEAD, tracked tree and index SHA256 stayed unchanged",
            ))
        || ladder.next().is_some()
    {
        return None;
    }
    (capture.is_absolute()
        && !capture.starts_with(store.repo())
        && !capture
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        && capture.file_name()?.to_str()? == file
        && capture_generation
            .strip_prefix("oms-landing-capture-")
            .is_some_and(|id| crate::hex(id, 32))
        && patch_sha.strip_prefix("- patch_sha: ") == patch.get(..16)
        && checked_base.strip_prefix("- base: ") == base.get(..7)
        && verify_sha.strip_prefix("- verify_sha256: ")
            == Some(crate::digest(verify.as_bytes()).as_str())
        && checked.len() == 20
        && checked.ends_with('Z')
        && chrono::DateTime::parse_from_rfc3339(checked).is_ok())
    .then_some(())
}

fn native_landings(store: &Store) -> Landings {
    let body = store
        .read(Path::new(".oms/landings.jsonl"), LANDINGS_MAX, true)
        .map_err(|_| LANDING_UNAVAILABLE)?;
    if !body.is_empty() && !body.ends_with(b"\n") {
        return Err(LANDING_UNAVAILABLE);
    }
    let mut map = std::collections::HashMap::<String, Vec<Value>>::new();
    for line in body
        .split(|&b| b == b'\n')
        .filter(|v| v.iter().any(|b| !b.is_ascii_whitespace()))
    {
        let row = crate::decode(line, MAX_RESULT).map_err(|_| LANDING_UNAVAILABLE)?;
        map.entry(text(&row, "landing_id")).or_default().push(row);
    }
    Ok(map)
}

/// `None` leaves rows that are neither reviewed nor settled without a landing
/// claim or issue; otherwise the first broken link of the canonical chain.
fn native_landing(
    report: &Value,
    plan: &Value,
    rows: &[Value],
    store: &Store,
    landings: &mut Option<Landings>,
) -> Option<std::result::Result<Value, &'static str>> {
    let task = native_plan_task(report, plan);
    let done = task.is_some_and(|t| matches!(t["state"].as_str(), Some("done" | "cancelled")));
    let settled = done
        || matches!(
            report["resolution"].as_str(),
            Some("reviewed" | "retiring" | "retired")
        );
    (settled && !text(report, "artifact_sha256").is_empty()).then(|| {
        if plan["schema"].as_u64() != Some(1) {
            return Err(LANDING_TASK);
        }
        native_landing_chain(report, task, rows, store, landings)
    })
}

/// The done Plan task, its review digests, one intent and its completion in the
/// landing receipt log, and the admission patch-land recorded under that
/// landing's capture name must all name the same result and patch. The
/// patch-land index row is optional (recovery completes without it) but may
/// not contradict the receipt.
fn native_landing_chain(
    report: &Value,
    task: Option<&Value>,
    rows: &[Value],
    store: &Store,
    landings: &mut Option<Landings>,
) -> std::result::Result<Value, &'static str> {
    let check = |ok: bool, reason: &'static str| if ok { Ok(()) } else { Err(reason) };
    let hex = |v: &Value| v.as_str().filter(|v| crate::hex(v, 64)).map(str::to_owned);
    let patch = hex(&report["patch"]["sha256"]).ok_or(LANDING_REPORT_ONLY)?;
    let task = task.ok_or(LANDING_TASK)?;
    let lease = report["lease_id"]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or(LANDING_TASK)?;
    check(
        task["state"] == "done"
            && task["completion_verified"] != false
            && task.get("stored_state").is_none()
            && task["contract_stale"] == false,
        LANDING_NOT_DONE,
    )?;
    // Commit landings never carry a patch-land receipt; no receipt may stand in.
    check(
        !task["landing"].is_object() && task["landed_commit"].as_str().is_none_or(str::is_empty),
        LANDING_COMMIT,
    )?;
    let review = &task["review_evidence"];
    let artifact = hex(&report["artifact_sha256"]).ok_or(LANDING_REVIEW)?;
    let retained_result = report["artifact"]
        .as_str()
        .filter(|path| !path.is_empty())
        .ok_or(LANDING_REVIEW)?;
    let retained_patch = report["patch"]["path"]
        .as_str()
        .filter(|path| !path.is_empty())
        .ok_or(LANDING_REVIEW)?;
    check(
        task["review_lease_id"] == lease
            && review["schema"].as_u64() == Some(1)
            && review["task_id"] == report["task_id"]
            && review["lease_id"] == lease
            && task["artifact"] == retained_result
            && review["artifact"]["path"] == retained_result
            && review["artifact"]["sha256"] == artifact.as_str()
            && review["patch"]["path"] == retained_patch
            && review["patch"]["sha256"] == patch.as_str(),
        LANDING_REVIEW,
    )?;
    let map = match landings.get_or_insert_with(|| native_landings(store)) {
        Ok(map) => map,
        Err(reason) => return Err(*reason),
    };
    // Plan finish copies the intent's frozen path, named for its landing id.
    let id = task["patch"]
        .as_str()
        .and_then(|v| v.rsplit('/').next()?.strip_suffix(".patch"))
        .unwrap_or_default();
    let entries = map
        .get(id)
        .filter(|_| oms_reference::capture::landing_id(id))
        .map(Vec::as_slice)
        .unwrap_or_default();
    let [intent, complete] = entries else {
        return Err(if entries.is_empty() && !task["panel_accept"].is_null() {
            LANDING_COMMIT
        } else {
            LANDING_NO_RECEIPT
        });
    };
    check(
        intent["event"] == "intent" && complete["event"] == "complete",
        LANDING_NO_RECEIPT,
    )?;
    let base = intent["base_sha"]
        .as_str()
        .filter(|sha| crate::hex(sha, 40))
        .ok_or(LANDING_MISMATCH)?;
    let file = format!("{id}.patch");
    let relative_patch = format!(".oms/landing-patches/{file}");
    let frozen = store.repo().join(&relative_patch);
    check(
        LANDING_RECEIPT_FIELDS
            .iter()
            .all(|field| complete[*field] == intent[*field])
            && intent["task"] == report["task_id"]
            && intent["lease"] == lease
            && intent["plan_id"] == report["plan_id"]
            && complete["plan_id"] == report["plan_id"]
            && intent["patch_sha"] == patch.as_str()
            && intent["patch"] == task["patch"]
            && intent["patch"] == frozen.to_string_lossy().as_ref(),
        LANDING_MISMATCH,
    )?;
    let intent_stamp = native_landing_receipt(intent).ok_or(LANDING_STAMP)?;
    check(
        native_landing_receipt(complete).as_deref() == Some(intent_stamp.as_str()),
        LANDING_STAMP,
    )?;
    let (review_stamp, done_stamp) =
        native_plan_landing_stamps(task, retained_patch).ok_or(LANDING_STAMP)?;
    check(
        intent["plan_receipt_sha"] == review_stamp.as_str()
            && intent["plan_done_receipt_sha"] == done_stamp.as_str(),
        LANDING_STAMP,
    )?;

    let mut landed = rows
        .iter()
        .filter(|v| v["kind"] == "patch-land" && v["landing_id"] == id);
    let land = landed.next();
    check(
        landed.next().is_none()
            && land.is_none_or(|v| {
                v["schema"].as_u64() == Some(1)
                    && landing_event_id(v, rows).is_some()
                    && v["exit"] == 0
                    && v["task_id"] == report["task_id"]
                    && v["plan_id"] == report["plan_id"]
                    && v["patch_sha256"] == patch.as_str()
                    && v["base"] == base
                    && v["patch"] == relative_patch.as_str()
            }),
        LANDING_CONFLICT,
    )?;
    let mut admissions = rows
        .iter()
        .filter(|v| v["kind"] == "patch-admit" && v["patch_external"]["name"] == file.as_str());
    let admit = admissions.next().ok_or(LANDING_ADMISSION)?;
    let admission_event = landing_event_id(admit, rows).ok_or(LANDING_ADMISSION)?;
    check(
        admissions.next().is_none()
            && admit["schema"].as_u64() == Some(1)
            && admit["patch_sha256"] == patch.as_str()
            && admit["patch_external"]["sha256"] == patch.as_str()
            && admit["patch_external"]["owned"] == false
            && admit["base"] == base
            && admit.get("task_id").is_none_or(|v| *v == report["task_id"])
            && admit.get("plan_id").is_none_or(|v| *v == report["plan_id"])
            && admit["exit"] == 0
            && admit["verification"] == "command"
            && (admit["verify_exit"] == 0 || admit["verify_exit"] == "0"),
        LANDING_ADMISSION,
    )?;
    let verify = task["verify"]
        .as_str()
        .filter(|command| !command.is_empty())
        .ok_or(LANDING_ADMISSION)?;
    native_admission_report(store, admit, &file, &patch, base, verify).ok_or(LANDING_ADMISSION)?;
    let event = land.map_or(&Value::Null, |v| &v["event_id"]);
    Ok(
        serde_json::json!({"source":"canonical-landing","landing_id":id,"plan_state":"done",
        "task_id":report["task_id"],"lease_id":lease,"artifact_sha256":artifact,
        "patch_sha256":patch,"landing_base":base,
        "assignment_base":report["custody"]["checkout"]["base_sha"],"verification":"command",
        "verify_exit":0,"admission_event_id":admission_event,"landing_event_id":event}),
    )
}

fn native_guidance(
    operation: &Value,
    report: &mut Value,
    plan: &Value,
    repo: Option<&str>,
    room: &str,
) -> Result<Value> {
    use crate::native_contract::NextAction;
    let inspect = || native_inspect(&text(operation, "task_id"), repo);
    let main = |argv| native_command(argv, repo, Some(room));
    let resolution = text(&operation["refs"], "native_resolution");
    let sha = text(report, "artifact_sha256");
    let resolved = text(&operation["refs"], "native_resolution_result_sha256");
    require(
        [
            "awaiting-report",
            "pending",
            "request-revision",
            "blocked",
            "reviewed",
            "retiring",
            "retired",
        ]
        .contains(&resolution.as_str())
            && if sha.is_empty() {
                ["awaiting-report", "retiring", "retired"].contains(&resolution.as_str())
                    && resolved.is_empty()
            } else {
                resolution != "awaiting-report"
                    && (resolved.is_empty() || resolved == sha)
                    && (resolution != "pending" || resolved.is_empty())
                    && (!["request-revision", "blocked", "reviewed"].contains(&resolution.as_str())
                        || resolved == sha)
            },
        "native resolution does not name this exact retained result",
    )?;
    report["resolution"] = resolution.clone().into();
    let Some(task) = native_plan_task(report, plan) else {
        report["plan_state"] = "unknown".into();
        return Ok(native_action(
            "inspect",
            "Current canonical task or lease is unavailable or changed",
            [inspect()],
        ));
    };
    report["plan_state"] = task["state"].clone();
    let reconcile = |decision: &str| {
        main(
            serde_json::json!({"argv":["oms","panel","--native-reconcile",operation["attempt_id"],"--result-sha256",sha,"--decision",decision]}),
        )
    };
    if matches!(task["state"].as_str(), Some("done" | "cancelled"))
        && task["completion_verified"] != false
    {
        let ready = native_command(
            serde_json::json!({"argv":["oms","agent-plan","ready","--json"]}),
            repo,
            None,
        );
        return Ok(
            if resolution == "retired" && operation["terminal"] == true {
                native_action(
                    "next",
                    "Canonical task is settled; inspect the next ready task",
                    [ready],
                )
            } else if sha.is_empty() {
                native_action(
                    "retire",
                    "Canonical task is settled without a result; the next bound assignment must reconcile its reservation",
                    [ready],
                )
            } else {
                native_action(
                    "retire",
                    "Canonical task is settled; retire this assignment reservation before the next task",
                    [reconcile("reviewed")],
                )
            },
        );
    }
    if !matches!(
        task["state"].as_str(),
        Some("claimed" | "running" | "review")
    ) || task["claim_expired"] == true
        || task["contract_stale"] == true
        || task["completion_verified"] == false
        || resolution == "retiring"
        || resolution == "retired"
    {
        return Ok(native_action(
            "inspect",
            "Canonical task state needs reconciliation before another native action",
            [inspect()],
        ));
    }
    if sha.is_empty() {
        let action = match operation["refs"]["native_transport"].as_str() {
            Some("intent") => NextAction::Send,
            Some("submitted") => NextAction::Wait,
            _ => NextAction::Reconcile,
        };
        let mut next = native_action(action.name(), action.reason(), [inspect()]);
        if report["pending_input"] == true && operation["refs"]["native_transport"] != "intent" {
            next = native_action(
                "import",
                "An untrusted native return manifest is present; Main must import and validate it",
                [main(
                    serde_json::json!({"argv":["oms","panel","--orchestrator","codex","--task-id",report["task_id"],"--native-result",report["input_paths"]["manifest"]]}),
                )],
            );
        }
        return Ok(next);
    }
    if resolution == "request-revision" {
        return Ok(native_action(
            "continue",
            "Main requested another round of the same frozen task and lease",
            [main(
                serde_json::json!({"argv":["oms","panel","--orchestrator","codex","--task-id",report["task_id"],"--after-native-result",sha,"--task","<reviewed-revision-brief>"],"required_input":["task"]}),
            )],
        ));
    }
    if resolution == "reviewed" {
        return Ok(if report["patch"].is_object() {
            if task["state"] != "review"
                || task["review_lease_id"] != report["lease_id"]
                || task["artifact"] != report["artifact"]
                || task["patch"] != report["patch"]["path"]
            {
                native_action(
                    "inspect",
                    "Main review is recorded but its canonical Plan patch binding needs reconciliation",
                    [reconcile("reviewed")],
                )
            } else {
                native_action(
                    "admit",
                    "Main reviewed this candidate; run canonical admission from a clean integration checkout",
                    [Some(
                        serde_json::json!({"argv":["oms","patch-admit","--patch",report["patch"]["path"],"--plan-task",report["task_id"],"--repo","<clean-integration-checkout>"],"required_input":["repo"]}),
                    )],
                )
            }
        } else {
            native_action(
                "verify",
                "Main reviewed report-only claims; completion still needs the canonical verified Plan path",
                [native_command(
                    serde_json::json!({"argv":["oms","agent-plan","evidence-snapshot","--id",report["task_id"]]}),
                    repo,
                    None,
                )],
            )
        });
    }
    let action = if resolution == "blocked" || report["return_state"] == "blocked" {
        NextAction::ResolveBlocker
    } else if report["return_state"] == "needs-decision" {
        NextAction::Decide
    } else {
        NextAction::Review
    };
    Ok(native_action(
        action.name(),
        action.reason(),
        [
            reconcile("request-revision"),
            reconcile("blocked"),
            reconcile("reviewed"),
        ],
    ))
}

fn result_participant(operation: &Value, participant: &str) -> bool {
    operation["refs"]["panel_room_participant"] == participant
        || (operation["tool"] == "panel-native-assignment"
            && operation["refs"].get("native_return_schema").is_some()
            && operation["attempt_id"] == participant)
}

fn native_succession_guidance(
    store: &Store,
    operation: &Value,
    report: &mut Value,
    attempts: &Value,
    room: &str,
) -> Result<Option<Value>> {
    let succession = crate::native_succession::metadata(store, operation)?;
    let custodian = succession.as_ref().map_or_else(
        || text(operation, "parent_attempt_id"),
        |record| text(record, "main_attempt_id"),
    );
    report["custodian_attempt_id"] = custodian.clone().into();
    report["succession"] = succession.unwrap_or(Value::Null);
    let mains: Vec<_> = array(attempts)
        .iter()
        .filter(|row| {
            row["tool"] == "panel-main"
                && row["refs"]["panel_room_id"] == operation["refs"]["panel_room_id"]
                && row["terminal"] != true
        })
        .collect();
    if mains.len() == 1 && mains[0]["attempt_id"] == custodian {
        return Ok(None);
    }
    // Legacy/offline result views have no current Main. They may still describe
    // the original contract, but never invent a successor from that absence.
    if mains.is_empty() {
        return Ok(None);
    }
    let repo = store.repo().to_str();
    let inspect = native_inspect(&text(operation, "task_id"), repo);
    let old = array(attempts)
        .iter()
        .find(|row| row["attempt_id"] == custodian);
    if mains.len() != 1
        || !old.is_some_and(|old| {
            old["terminal"] == true
                && old["state"] == "abandoned"
                && old["reason_code"] == "main_swapped"
        })
        || crate::state::main_participant(mains[0]) != report["parent_participant"]
    {
        return Ok(Some(native_action(
            "inspect",
            "Native owner succession is unconfirmed; inspect the canonical Main handoff",
            [inspect],
        )));
    }
    let mut argv = vec![
        "oms".into(),
        "panel".into(),
        "--native-adopt".into(),
        operation["attempt_id"].clone(),
        "--assignment-sha256".into(),
        report["binding_sha256"].clone(),
    ];
    if let Some(digest) = report["artifact_sha256"].as_str() {
        argv.extend(["--result-sha256".into(), digest.into()]);
    }
    Ok(Some(native_action(
        "adopt",
        "A successor Main must explicitly adopt this exact frozen assignment before continuing",
        [native_command(
            serde_json::json!({"argv":argv}),
            repo,
            Some(room),
        )],
    )))
}
/// Canonical task rows, paged after participant filtering. Missing or corrupt
/// evidence is surfaced in `issue`; it cannot manufacture an owner outcome.
pub fn results_page(
    repo: &Path,
    request: &ResultsRequest,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Value> {
    require(request.limit > 0, "invalid results page")?;
    if let Some(task) = &request.task_id {
        crate::identifier(task)?;
    }
    if let Some(member) = &request.room_participant {
        crate::identifier(member)?;
    }
    let mut args = crate::services::args(&["list", "--json"]);
    if request.task_id.is_none() {
        args.extend(["--limit".into(), "300".into()]);
    }
    let attempts = service
        .command(NativeCommand::Events, repo, &args, stop)?
        .json()?;
    require(attempts.is_array(), "invalid lifecycle attempt projection")?;
    let indexed = index_rows(repo)?;
    let store = Store::open(repo)?;
    let mut latest = Vec::new();
    let mut chronology = array(&attempts)
        .iter()
        .chain(indexed.iter())
        .collect::<Vec<_>>();
    chronology.sort_by_key(|v| {
        v["updated_at"]
            .as_str()
            .or_else(|| v["ts"].as_str())
            .unwrap_or_default()
    });
    let mut seen = std::collections::HashSet::new();
    for row in chronology.into_iter().rev() {
        let task = text(row, "task_id");
        if crate::identifier(&task).is_err()
            || (!request.include_preflight && task.starts_with("preflight-"))
        {
            continue;
        }
        if seen.insert(task.clone()) {
            latest.push(task);
        }
    }
    let mut by_task: std::collections::HashMap<String, Vec<usize>> = Default::default();
    let mut by_attempt: std::collections::HashMap<String, Vec<usize>> = Default::default();
    let mut by_event = std::collections::HashMap::new();
    let mut delegate_ids = std::collections::HashMap::new();
    let mut result_at: std::collections::HashMap<String, usize> = Default::default();
    for (i, row) in indexed.iter().enumerate() {
        let task = text(row, "task_id");
        let attempt = text(row, "attempt_id");
        if row["kind"] == "panel-result" {
            result_at.insert(task.clone(), i);
        }
        if let Some(id) = row["event_id"].as_str() {
            by_event
                .entry(id)
                .and_modify(|v| *v = None)
                .or_insert(Some(row));
        }
        if row["kind"] == "delegate" {
            for key in ["attempt_id", "operation_id"] {
                if let Some(id) = row[key].as_str() {
                    *delegate_ids.entry((key, id)).or_insert(0usize) += 1;
                }
            }
        }
        by_task.entry(task).or_default().push(i);
        by_attempt.entry(attempt).or_default().push(i);
    }
    let mut output = Vec::new();
    let mut passed = 0;
    let mut capped = false;
    let mut review_plan = None;
    let mut native_remaining = MAX_NATIVE_RETURNS;
    let mut native_plan = None;
    let mut landings = None;
    let mut saw_typed = false;
    for task in latest {
        if request.task_id.as_ref().is_some_and(|v| v != &task) {
            continue;
        }
        let mut metadata_attempts = array(&attempts)
            .iter()
            .filter(|v| v["task_id"] == task)
            .collect::<Vec<_>>();
        if let Some(member) = &request.room_participant {
            metadata_attempts.retain(|v| result_participant(v, member));
        }
        if request.room_participant.is_some()
            && request.task_id.is_none()
            && metadata_attempts.is_empty()
        {
            continue;
        }
        passed += 1;
        if request.task_id.is_none() && passed <= request.offset {
            continue;
        }
        if request.task_id.is_none() && output.len() >= request.limit {
            capped = true;
            break;
        }
        let mut issue = Value::Null;
        let result_row = result_at.get(&task).map(|i| &indexed[*i]);
        let result = match result_row.map(|v| load_result(&store, v)).transpose() {
            Ok(v) => v.unwrap_or(Value::Null),
            Err(_) => {
                issue = "result or delivery evidence unavailable".into();
                Value::Null
            }
        };
        let mut matching = array(&attempts)
            .iter()
            .filter(|v| v["task_id"] == task)
            .collect::<Vec<_>>();
        if matching.is_empty() && result["main_attempt_id"].is_string() {
            matching = array(&attempts)
                .iter()
                .filter(|v| {
                    v["parent_attempt_id"] == result["main_attempt_id"]
                        && v["task_id"].as_str().is_none_or(str::is_empty)
                })
                .collect();
        }
        let adopted = matching
            .iter()
            .map(|v| text(v, "attempt_id"))
            .collect::<std::collections::BTreeSet<_>>();
        if let Some(member) = &request.room_participant {
            matching.retain(|v| result_participant(v, member));
        }
        let linked = matching
            .iter()
            .map(|v| text(v, "attempt_id"))
            .collect::<std::collections::BTreeSet<_>>();
        let mut positions = by_task.get(&task).cloned().unwrap_or_default();
        for id in &adopted {
            positions.extend(by_attempt.get(id).into_iter().flatten());
        }
        positions.sort_unstable();
        positions.dedup();
        let task_rows = positions
            .into_iter()
            .map(|i| &indexed[i])
            .collect::<Vec<_>>();
        let rows = task_rows
            .iter()
            .copied()
            .filter(|v| {
                request.room_participant.is_none() || linked.contains(&text(v, "attempt_id"))
            })
            .collect::<Vec<_>>();
        let last = metadata_attempts
            .last()
            .copied()
            .cloned()
            .unwrap_or(Value::Null);
        let metadata = &last["refs"];
        let mut calls = Vec::new();
        for row in rows.iter().rev().take(30).rev() {
            if ![
                "ask",
                "call",
                "consult",
                "delegate",
                "review",
                "ask-synthesis",
                "patch-admit",
                "patch-land",
            ]
            .contains(&text(row, "kind").as_str())
            {
                continue;
            }
            let mut call = serde_json::Map::new();
            for key in [
                "kind",
                "exit",
                "verify_exit",
                "verify_status",
                "state",
                "reason_code",
                "guard",
                "provider_error_exit",
                "artifact",
                "artifact_sha256",
                "patch",
                "patch_sha256",
                "event_id",
                "selected_model",
                "requested_model",
                "served_model",
                "attempt_id",
                "tokens",
                "provider_usage",
                "base_sha",
                "answer_quality",
            ] {
                if let Some(value) = row.get(key) {
                    call.insert(key.into(), value.clone());
                }
            }
            let attempt = matching
                .iter()
                .find(|v| v["attempt_id"] == row["attempt_id"]);
            if let Some(alias) = attempt.and_then(|v| v["refs"]["panel_alias"].as_str()) {
                call.insert("alias".into(), alias.into());
            }
            if row["patch"].is_string() {
                let changes =
                    verified_patch(&store, row).and_then(|body| crate::files::patch_changes(&body));
                call.insert(
                    "changes".into(),
                    match changes {
                        Ok(v) => serde_json::json!({"files":v}),
                        Err(_) => serde_json::json!({"issue":"patch evidence unavailable"}),
                    },
                );
            }
            if (request.task_id.is_some() || request.room_participant.is_some())
                && ["ask", "call", "consult", "delegate", "review"]
                    .contains(&text(row, "kind").as_str())
                && row["artifact"].is_string()
                && !["empty", "no_answer"].contains(&text(row, "answer_quality").as_str())
            {
                match indexed_answer(&store, row) {
                    Ok(answer) => {
                        call.insert("answer".into(), answer.into());
                        call.insert("answer_truncated".into(), false.into());
                    }
                    Err(_) => {
                        call.insert("answer".into(), "Answer evidence unavailable".into());
                    }
                }
            }
            calls.push(Value::Object(call));
        }
        let worker_rows = matching.iter().map(|v| (*v).clone()).collect::<Vec<_>>();
        let mut superseded = array(&result["superseded_attempts"])
            .iter()
            .map(|v| text(v, "attempt_id"))
            .collect::<std::collections::BTreeSet<_>>();
        for (start, worker) in worker_rows.iter().enumerate() {
            if (start + 1..worker_rows.len()).any(|end| {
                crate::control::continues(&worker_rows, start, end)
                    && calls
                        .iter()
                        .any(|v| v["attempt_id"] == worker_rows[end]["attempt_id"])
            }) {
                superseded.insert(text(worker, "attempt_id"));
            }
        }
        for call in &mut calls {
            if superseded.contains(&text(call, "attempt_id")) {
                call["superseded"] = true.into();
            }
        }
        let delegate = |row: &&Value| {
            row["kind"] == "delegate"
                && row["task_id"] == task
                && !superseded.contains(&text(row, "attempt_id"))
        };
        let latest = task_rows.iter().rposition(delegate);
        let bound = task_rows.iter().any(|row| {
            row["review"].get("candidate").is_some() || row["review"].get("proof").is_some()
        }) || latest.is_some_and(|i| {
            let row = task_rows[i];
            row.get("seed_event_id").is_some() || row.get("seed_patch_sha256").is_some()
        }) || latest.is_some_and(|i| {
            task_rows[..i]
                .iter()
                .any(|row| row["kind"] == "review-outcome")
        });
        let plan_bound = latest.is_some_and(|i| task_rows[i].get("plan_binding").is_some());
        let mut executing = matching.iter().copied().filter(|a| executing_delegate(a));
        let plan = (bound || plan_bound || executing.clone().next().is_some()).then(|| {
            review_plan
                .get_or_insert_with(|| {
                    store.json(Path::new(".oms/plan/tasks.json"), 4 * MAX_RESULT, true)
                })
                .as_ref()
        });
        let stored = plan.and_then(|p| p.ok()).and_then(Option::as_ref);
        let plan_doc = stored.unwrap_or(&Value::Null);
        let plan_task = &plan_doc["tasks"][&task];
        let running_delegate = plan_task["state"] == "running"
            && plan_task["id"] == task
            && executing.any(|a| a["provider"] == plan_task["provider"])
            && latest.is_none_or(|i| {
                plan_coordinates(task_rows[i]).is_some_and(|binding| {
                    binding["plan_id"] == plan_doc["plan_id"]
                        && binding["lease_id"] == plan_task["lease_id"]
                        && binding["lease_epoch"] == plan_task["lease_epoch"]
                })
            });
        let plan_candidate = plan_task.get("delegate_result").is_some()
            || plan_task.get("candidate_review_requirement").is_some();
        let unique_delegate = |row: &Value| {
            row["event_id"].as_str().and_then(|id| *by_event.get(id)?) == Some(row)
                && ["attempt_id", "operation_id"].into_iter().all(|key| {
                    row[key].as_str().is_some_and(|id| {
                        crate::identifier(id).is_ok() && delegate_ids.get(&(key, id)) == Some(&1)
                    })
                })
        };
        let pinned_delegate = stored
            .and_then(|plan| retained_review_delegate(&store, plan, plan_task, &by_event))
            .filter(|row| unique_delegate(row));
        let verify_seed = |row: &Value| verified_patch(&store, row).is_ok();
        let retained =
            pinned_delegate.filter(|_| result.is_object() || plan_task["state"] == "review");
        let mut historical = std::collections::HashSet::new();
        if let Some(new) = retained {
            for row in task_rows.iter().filter(|row| {
                prior_plan_failure(row, new, array(&attempts)) && unique_delegate(row)
            }) {
                historical.insert(call_identity(row));
            }
        }
        let current = task_rows
            .iter()
            .rposition(|row| delegate(row) && !historical.contains(&call_identity(row)));
        let candidate = current.map(|i| task_rows[i]);
        let bound = bound
            || (plan_candidate && latest.is_some_and(|i| task_rows[..i].iter().any(delegate)))
            || plan_task.get("candidate_review_requirement").is_some()
            || plan.is_some_and(|p| p.is_err());
        if candidate != retained {
            historical.clear();
        }
        let seeded = candidate.is_some_and(|d| {
            d.get("seed_event_id").is_some() || d.get("seed_patch_sha256").is_some()
        });
        let predecessor = candidate
            .filter(|_| seeded && retained == candidate)
            .and_then(|new| {
                let seed = new["seed_event_id"].as_str()?;
                let old = (*by_event.get(seed)?)?;
                (unique_delegate(old) && prior_plan_review(verify_seed, old, new, array(&attempts)))
                    .then_some(old)
            });
        // Keep the original calls for history and Room ownership checks.
        let active_calls = calls
            .iter()
            .filter(|call| !historical.contains(&call_identity(call)))
            .collect::<Vec<_>>();
        let mut stages = serde_json::json!({});
        for (stage, kinds, exit_key) in [
            (
                "implement",
                &["delegate", "call", "ask", "consult"][..],
                "exit",
            ),
            ("verify", &["delegate", "review"][..], "verify_exit"),
        ] {
            let values = active_calls
                .iter()
                .copied()
                .filter(|v| {
                    kinds.contains(&text(v, "kind").as_str())
                        && !v[exit_key].is_null()
                        && v["superseded"] != true
                        && (v[exit_key] == 0
                            || !retired(repo, v, exit_key, &worker_rows, &calls, service, stop))
                })
                .collect::<Vec<_>>();
            let failure = values.iter().rfind(|v| v[exit_key] != 0);
            let last = failure.filter(|_| bound).or_else(|| values.last());
            stages[stage] = serde_json::json!({"state":if failure.is_some() {"failed"} else if values.is_empty() {"not_run"} else {"passed"},"attempt_id":last.map(|v| &v["attempt_id"]),"exit":last.map(|v| &v[exit_key])});
        }
        let review_rows = task_rows.iter().copied().enumerate().filter(|(_, row)| {
            matches!(row["kind"].as_str(), Some("review" | "review-outcome"))
                && !superseded.contains(&text(row, "attempt_id"))
                && (request.room_participant.is_none() || linked.contains(&text(row, "attempt_id")))
        });
        let mut selected = select_review(review_rows, current, candidate, bound, &by_event);
        let requires_retained =
            plan_candidate || candidate.is_some_and(|d| d.get("plan_binding").is_some());
        if (bound && requires_retained && (retained.is_none() || retained != candidate))
            || (seeded && predecessor.is_none())
        {
            selected = Review::Unresolved;
        } else if let Review::Outcome(row) = selected
            && bound
            && !candidate.is_some_and(|d| {
                plan.is_some_and(|p| p.is_ok())
                    && (retained == Some(d)
                        || (row["review"].get("proof").is_none()
                            && verified_patch(&store, d).is_ok()))
                    && current_review_evidence(&store, plan_task, d, row)
            })
        {
            selected = Review::Unresolved;
        }
        let review = match selected {
            Review::Outcome(v) => Some(v),
            _ => None,
        };
        let review_state = match selected {
            Review::Missing => "not_run",
            Review::Seats | Review::Unresolved => "inconclusive",
            Review::Outcome(v) if v["review"]["overall"] == 2 => "inconclusive",
            Review::Outcome(v)
                if v["exit"].as_i64().is_some_and(|n| n != 0)
                    || v["review"]["gate_verify_exit"]
                        .as_i64()
                        .is_some_and(|n| n != 0)
                    || v["review"]["overall"] == 1 =>
            {
                "failed"
            }
            Review::Outcome(v)
                if v["exit"] == 0
                    && v["review"]["overall"] == 0
                    && (!bound || v["review"]["gate_verify_exit"] == 0) =>
            {
                "passed"
            }
            Review::Outcome(_) => "inconclusive",
        };
        stages["review"] = serde_json::json!({"state":review_state,"attempt_id":review.map(|v| &v["attempt_id"]),"exit":review.map(|v| &v["exit"])});
        let outcome = result["outcome"].as_str().unwrap_or("pending");
        stages["main_decision"] = serde_json::json!({"state":outcome});
        let failed = ["implement", "verify", "review", "main_decision"]
            .into_iter()
            .find(|stage| stages[*stage]["state"] == "failed");
        let (mut representative, mut action) = if running_delegate
            && failed.is_none_or(|stage| stage == "review")
        {
            ("pending".into(), "await delegate result".into())
        } else if let Some(stage) = failed {
            (format!("{stage} failed"), format!("retry {stage}"))
        } else if bound
            && candidate.is_some_and(|row| {
                row["exit"].as_i64().is_none()
                    || row["verify_exit"].as_i64().is_none()
                    || matching.iter().any(|a| {
                        a["tool"] == "peer-delegate"
                            && a["terminal"] != true
                            && !(a["state"] == "review"
                                && (matches!(selected, Review::Unresolved)
                                    || predecessor
                                        .is_some_and(|old| a["attempt_id"] == old["attempt_id"])
                                    || (a["attempt_id"] == row["attempt_id"]
                                        && a["refs"]["result_event_id"] == row["event_id"])))
                    })
            })
        {
            ("pending".into(), "await delegate result".into())
        } else if matches!(selected, Review::Unresolved) {
            (
                "review inconclusive".into(),
                "inspect review evidence".into(),
            )
        } else if bound && matches!(selected, Review::Seats) {
            ("review inconclusive".into(), "await review outcome".into())
        } else if review_state == "not_run" && bound {
            ("pending".into(), "review current candidate".into())
        } else if review_state == "inconclusive" {
            ("review inconclusive".into(), "retry review".into())
        } else {
            (
                outcome.into(),
                if outcome == "pending" {
                    "record main decision".into()
                } else {
                    "none".into()
                },
            )
        };
        let terminal_failure = ["cancelled", "failed", "abandoned", "timed_out"]
            .contains(&text(&last, "state").as_str());
        let termination_reason = if terminal_failure {
            last["reason_code"].clone()
        } else {
            Value::Null
        };
        if let Some(stage) = failed {
            let key = if stage == "verify" {
                "verify_exit"
            } else {
                "exit"
            };
            if let Some(call) = active_calls
                .iter()
                .find(|v| v["superseded"] != true && v[key].as_i64().is_some_and(|n| n != 0))
                && let Some(ending) = call_ending(call)
            {
                let (state, next) = match ending {
                    "cancelled" => (format!("{stage} cancelled"), "none".into()),
                    "guard_stop" => (
                        format!("{stage} guard stop"),
                        "inspect guard stop and salvage partial work".into(),
                    ),
                    "timed_out" => (
                        "timed out".into(),
                        if metadata["panel_access"] == "read" {
                            "continue with --continue TASK_ID".into()
                        } else {
                            "salvage (--salvage TASK_ID); --continue if empty, else inspect and re-dispatch with recovered patch".into()
                        },
                    ),
                    "verify_failed" => ("verify failed".into(), "retry verify".into()),
                    "verify_timed_out" => ("verify timed out".into(), "retry verify".into()),
                    "provider_error" => {
                        (format!("{stage} provider error"), format!("retry {stage}"))
                    }
                    _ => (representative.clone(), action.clone()),
                };
                representative = state;
                action = next;
            }
        }
        if result.is_object() {
            representative = format!("main_decision {outcome}");
            action = "none".into();
        } else if terminal_failure
            && failed.is_none()
            && review_state != "inconclusive"
            && !historical
                .iter()
                .any(|(_, id)| *id == last["attempt_id"].as_str())
        {
            representative = termination_reason
                .as_str()
                .unwrap_or_else(|| last["state"].as_str().unwrap_or("unknown"))
                .into();
            action = if last["state"] == "failed" {
                "inspect failure and retry"
            } else {
                "salvage or re-dispatch"
            }
            .into();
        }
        let delivery = if result.is_object() {
            match last_delivery(
                &store,
                &indexed,
                &task,
                result["revision"].as_str().unwrap_or_default(),
            ) {
                Ok(value) => value,
                Err(_) => {
                    issue = "result or delivery evidence unavailable".into();
                    None
                }
            }
        } else {
            None
        };
        let admitted = result.is_null() && awaiting_land(&task, &worker_rows, &indexed);
        let retained = calls.len().saturating_sub(8);
        let title = metadata["panel_label"]
            .as_str()
            .or_else(|| result["summary"].as_str().and_then(|v| v.lines().next()))
            .unwrap_or_default();
        let mut projected = serde_json::json!({"task_id":task,"title":crate::eventlog::clean(title,160),"model":metadata["panel_model"],"role":metadata["panel_role"],"location":metadata["panel_location"],"process_state":last["state"],"outcome":result["outcome"],"admitted":admitted,"verification":result["verification"],"acceptance":outcome == "accepted","summary":result["summary"],"revision":result["revision"],"artifact":result_row.map(|v| &v["artifact"]),"evidence":result.get("evidence").cloned().unwrap_or_else(|| serde_json::json!([])),"calls":&calls[retained..],"delivery":delivery.as_ref().and_then(|v| v["receipt"]["status"].as_str()).unwrap_or("not_requested"),"delivery_unknown":delivery.as_ref().is_some_and(|v| v["receipt"]["delivery_unknown"] == true),"issue":issue,"missing_result":result.is_null(),"stages":stages,"representative_state":representative,"next_action":action,"termination_reason":termination_reason});
        if request.task_id.is_some()
            && let Some(delta) = round_delta(&store, &worker_rows, &rows)
        {
            projected["round_delta"] = delta;
        }
        let native = metadata_attempts.iter().rfind(|v| {
            v["tool"] == "panel-native-assignment"
                && (v["refs"]["native_assignment_schema"] == "1"
                    || v["refs"].get("native_return_schema").is_some())
        });
        let typed = native.is_some_and(|v| v["refs"].get("native_return_schema").is_some());
        saw_typed |= typed;
        if result_row.is_none()
            && native.is_none()
            && plan_task["state"] == "blocked"
            && plan_task["id"] == task
            && blocked_plan_delegate(
                verify_seed,
                plan_doc,
                plan_task,
                &task_rows,
                array(&attempts),
                pinned_delegate,
                unique_delegate,
            )
        {
            projected["representative_state"] = "blocked".into();
            projected["next_action"] = "inspect plan blocker".into();
        } else if request.task_id.is_some()
            && request.room_participant.is_none()
            && result_row.is_none()
            && native.is_none()
            && matches!(action.as_str(), "retry implement" | "retry verify")
            && plan_task["state"] == "done"
            && plan_task["id"] == task
            && let Some(finished) = pinned_delegate
            && candidate == Some(finished)
            && stages["implement"]["attempt_id"] == stages["verify"]["attempt_id"]
            && let Some(scope) = delegate_scope(plan_task)
            && finished_plan_retry(
                store.repo(),
                plan_task,
                &task_rows,
                &metadata_attempts,
                finished,
                &by_event,
            )
            && blocked_plan_delegate(
                |seed| scoped_patch(&calls, seed, &scope),
                plan_doc,
                plan_task,
                &task_rows,
                array(&attempts),
                Some(finished),
                |row| unique_delegate(row) && scoped_patch(&calls, row, &scope),
            )
        {
            // Closing a lease changes the advice only. The failed attempts
            // remain evidence, and Plan completion is not a Main decision.
            projected["next_action"] =
                "inspect finished Plan history (read-only, do not replay)".into();
        }
        if request.task_id.is_some() || typed {
            // A retained owner report is separate from native input transport.
            // Neither proves consumption, completion or the Main's acceptance.
            projected["native_assignment"] = native.map_or(Value::Null, |v| {
                    let recorded = v["refs"]["native_transport"].as_str();
                    let valid = recorded
                        .filter(|t| ["intent", "sending", "submitted", "unknown"].contains(t));
                    let label = match valid {
                        Some("intent") => "Intent recorded",
                        Some("submitted") => "Submitted",
                        _ => "Submission unconfirmed",
                    };
                    let mut entry = serde_json::json!({"attempt_id":v["attempt_id"],"transport":valid.unwrap_or("unknown"),"transport_label":label,"process_state":v["state"],"consumption":"unconfirmed","acceptance":outcome});
                    if valid.is_none() {
                        entry["transport_issue"] = "invalid transport state".into();
                    }
                    if !typed { match crate::native_results::read(&store, v) {
                        Ok(Some(report)) => entry["report"] = report,
                        Ok(None) => {}
                        Err(error) => entry["report"] = serde_json::json!({
                            "status":"unavailable", "acceptance_eligible":false,
                            "issue":crate::eventlog::clean(&error.message,240)}),
                    }}
                    entry
                });
            if typed {
                let operation = native.unwrap();
                let observation = if operation["refs"]["native_return_schema"] != "1" {
                    Err(Error::busy("native return schema is unsupported"))
                } else if native_remaining == 0 {
                    Err(Error::busy(
                        "native return read limit reached; inspect this task directly",
                    ))
                } else {
                    native_remaining -= 1;
                    crate::native_results::metadata(&store, operation).and_then(|mut report| {
                        let plan = native_plan.get_or_insert_with(|| {
                            query(
                                service,
                                NativeCommand::Plan,
                                repo,
                                &["list", "--json"],
                                stop,
                            )
                            .unwrap_or(Value::Null)
                        });
                        let room = operation["refs"]["panel_room_id"]
                            .as_str()
                            .ok_or_else(|| Error::new("verified native Room is unavailable"))?;
                        let next = native_guidance(
                            operation,
                            &mut report,
                            plan,
                            store.repo().to_str(),
                            room,
                        )?;
                        let next = native_succession_guidance(
                            &store,
                            operation,
                            &mut report,
                            &attempts,
                            room,
                        )?
                        .unwrap_or(next);
                        Ok((report, next))
                    })
                };
                let (report,next) = observation.unwrap_or_else(|error| {
                    let state = if error.code == 75 { "unknown" } else { "invalid" };
                    let reason = if error.code == 75 { "native return evidence is unavailable or beyond this bounded view" } else { "native return binding, identity or result evidence is invalid" };
                    let reason = if error.message == "native return read limit reached; inspect this task directly" || error.message == "native return schema is unsupported" { error.message.as_str() } else { reason };
                    (serde_json::json!({"status":"unavailable","return_state":state,"acceptance_eligible":false,"issue":reason}),
                        native_action("inspect", reason, [native_inspect(&task, store.repo().to_str())]))
                });
                let landing = native_plan.as_ref().and_then(|plan| {
                    native_landing(&report, plan, &indexed, &store, &mut landings)
                });
                if let Some(Ok(landing)) = &landing {
                    projected["stages"]["verify"] = serde_json::json!({"state":"passed","source":"canonical-landing","attempt_id":null,"exit":0,"landing_id":landing["landing_id"]});
                }
                let entry = &mut projected["native_assignment"];
                entry["return_state"] = report["return_state"].clone();
                entry["resolution"] = report["resolution"].clone();
                entry["verification"] = "unverified".into();
                entry["child_cleanup"] = "unsupported".into();
                entry["report"] = report;
                entry["next_action"] = next;
                match landing {
                    Some(Ok(landing)) => {
                        entry["verification"] = "verified".into();
                        entry["acceptance"] = "accepted".into();
                        entry["landing"] = landing;
                    }
                    Some(Err(issue)) => entry["verification_issue"] = issue.into(),
                    None => {}
                }
            }
            // Only an undecided task without a failure moves its next step to the
            // recorded transport; nothing here resends or retries.
            let next = if typed {
                projected["native_assignment"]["next_action"]["reason"].as_str()
            } else {
                match projected["native_assignment"]["transport"].as_str() {
                    Some("intent") => Some("review unsent native assignment intent"),
                    Some("submitted") => {
                        match projected["native_assignment"]["report"]["status"].as_str() {
                            Some("reported") => Some(
                                "inspect native report; reconcile completion, verification and cleanup before acceptance",
                            ),
                            Some("unavailable") => {
                                Some("inspect unavailable native result evidence")
                            }
                            _ => Some("await native assignment result evidence"),
                        }
                    }
                    Some(_) => {
                        Some("inspect and reconcile unconfirmed native send before any retry")
                    }
                    None => None,
                }
            };
            if let Some(next) = next
                && projected["representative_state"] == "pending"
            {
                projected["next_action"] = next.into();
            }
        }
        output.push(projected);
    }
    let missing_task = request.task_id.is_some() && output.is_empty();
    let native_coverage = if saw_typed {
        "; native returns: at most 20 rows, 64 KiB each of binding/result/source; no candidate or verification bodies"
    } else {
        ""
    };
    Ok(
        serde_json::json!({"schema":1,"kind":"oms-panel-results","rows":output,"coverage":format!("{}; all retained artifact events; previously pruned evidence unavailable{native_coverage}",if request.task_id.is_some() { "all retained attempts" } else { "latest 300 attempts; attempt coverage may be incomplete" }),"truncated":capped || missing_task,"offset":request.offset,"omitted":if capped { Value::Null } else { 0.into() },"omitted_range":if capped { serde_json::json!([request.offset+output.len(),null]) } else { Value::Null }}),
    )
}

/// Native acceptance implementation shared by default and subcommand services.
pub fn accept_native<S: Services + ?Sized>(
    repo: &Path,
    request: &AcceptRequest,
    service: &S,
    stop: &AtomicBool,
) -> Result<Value> {
    validate_accept(request)?;
    crate::acceptance::run(repo, request, service, stop)
}
/// Re-read native task, owner, candidate and review evidence at the landing
/// boundary. The caller must also match the patch and admission policy to the
/// fence; the supplied snapshot does not authorize a different landing.
pub fn verify_accept_fence<S: Services + ?Sized>(
    repo: &Path,
    execution: &Path,
    fence: &Value,
    service: &S,
    stop: &AtomicBool,
) -> Result<()> {
    crate::acceptance::verify_landing_fence(repo, execution, fence, service, stop)
}
/// Checks Git content against the parent acceptance. The native caller must
/// authenticate publication receipts separately; these arguments grant no authority.
pub fn verify_publication_contents<S: Services + ?Sized>(
    execution: &Path,
    published: &str,
    record: &Value,
    patch: &[u8],
    push_base: &str,
    service: &S,
    stop: &AtomicBool,
) -> Result<()> {
    crate::acceptance::verify_publication_contents(
        execution, published, record, patch, push_base, service, stop,
    )
}
/// Explicitly reconcile a saved acceptance. This never reapplies the patch.
pub fn recover_accept(
    repo: &Path,
    request: &AcceptRequest,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Value> {
    validate_accept(request)?;
    crate::acceptance::recover(repo, request, service, stop)
}

fn retired(
    repo: &Path,
    call: &Value,
    key: &str,
    workers: &[Value],
    calls: &[Value],
    service: &dyn Services,
    stop: &AtomicBool,
) -> bool {
    let Some(index) = workers.iter().position(|v| {
        v["attempt_id"] == call["attempt_id"]
            && v["refs"]["panel_role"] == "worker"
            && v["refs"]["panel_access"] == "write"
    }) else {
        return false;
    };
    let old = &workers[index];
    let Ok(scope) = crate::control::scopes(repo, old, service, stop) else {
        return false;
    };
    !scope.is_empty()
        && workers[index + 1..].iter().any(|later| {
            later["refs"]["panel_purpose"] == old["refs"]["panel_purpose"]
                && calls.iter().any(|v| {
                    v["kind"] == "delegate" && v["attempt_id"] == later["attempt_id"] && v[key] == 0
                })
                && crate::control::scopes(repo, later, service, stop)
                    .is_ok_and(|new| scope.iter().all(|v| new.contains(v)))
        })
}
enum Review<'a> {
    Missing,
    Seats,
    Outcome(&'a Value),
    Unresolved,
}

/// Bind runs before ordering them. Independent seats normally acquire their
/// candidate identity from the outcome, even if that outcome arrived late.
fn select_review<'a>(
    rows: impl Iterator<Item = (usize, &'a Value)>,
    current: Option<usize>,
    candidate: Option<&Value>,
    bound: bool,
    events: &std::collections::HashMap<&str, Option<&Value>>,
) -> Review<'a> {
    let mut runs = std::collections::BTreeMap::<String, Vec<(usize, &Value)>>::new();
    for (i, row) in rows {
        runs.entry(review_run(row)).or_default().push((i, row));
    }
    let mut eligible = Vec::new();
    for (run, entries) in runs {
        let (last, _) = entries[entries.len() - 1];
        let mut outcomes = entries
            .iter()
            .rev()
            .filter(|(_, v)| v["kind"] == "review-outcome");
        let outcome = outcomes.next().map(|(_, row)| *row);
        let mut selection = outcome.map_or(Review::Seats, Review::Outcome);
        if bound {
            // A run with conflicting bindings or outcomes cannot supply a verdict.
            let mut references = entries
                .iter()
                .filter_map(|(_, row)| row["review"].get("candidate"));
            if let Some(reference) = references.next() {
                let delegate = reference["event_id"]
                    .as_str()
                    .filter(|id| crate::identifier(id).is_ok())
                    .and_then(|id| *events.get(id)?)
                    .filter(|row| {
                        row["kind"] == "delegate"
                            && reference["patch_sha256"].as_str().is_some_and(|sha| {
                                crate::hex(sha, 64) && row["patch_sha256"] == sha
                            })
                    });
                if delegate.is_none()
                    || references.any(|other| other != reference)
                    || outcomes.next().is_some()
                    || outcome.is_some_and(|row| {
                        row["review"].get("candidate") != Some(reference)
                            || delegate.is_none_or(|d| d["task_id"] != row["task_id"])
                            || row.get("event_id").is_some_and(|v| {
                                v.as_str().is_none_or(|id| {
                                    crate::identifier(id).is_err()
                                        || events.get(id) != Some(&Some(row))
                                })
                            })
                    })
                {
                    selection = Review::Unresolved;
                } else if delegate != candidate {
                    continue;
                }
            } else if current.is_some_and(|i| last < i) {
                continue;
            } else if outcome.is_some() {
                selection = Review::Unresolved;
            }
        } else if current.is_some_and(|i| last < i) {
            continue;
        }
        eligible.push((review_run_order(&run), entries[0].0, last, selection));
    }
    // Mixed or opaque run identifiers have no common clock. A late outcome
    // cannot establish that it superseded an unfinished independent run.
    let comparable = !bound || eligible.iter().all(|(order, ..)| !order.0.is_empty());
    eligible
        .into_iter()
        .max_by(|a, b| {
            if comparable {
                (&a.0, a.2).cmp(&(&b.0, b.2))
            } else {
                let uncertain = |run: &Review| matches!(run, Review::Seats | Review::Unresolved);
                (uncertain(&a.3), a.1).cmp(&(uncertain(&b.3), b.1))
            }
        })
        .map_or(Review::Missing, |(_, _, _, review)| review)
}

fn review_document(store: &Store, directory: &str, reference: &Value) -> Option<Value> {
    let digest = reference["sha256"].as_str().filter(|v| crate::hex(v, 64))?;
    let path = format!("{directory}/{digest}.json");
    if reference["path"] != path {
        return None;
    }
    let bytes = store.read(Path::new(&path), MAX_RESULT * 4, false).ok()?;
    if crate::digest(&bytes) != digest {
        return None;
    }
    crate::decode(&bytes, MAX_RESULT * 4).ok()
}

fn call_identity(row: &Value) -> (Option<&str>, Option<&str>) {
    (row["event_id"].as_str(), row["attempt_id"].as_str())
}

fn plan_coordinates(row: &Value) -> Option<&Value> {
    let binding = row.get("plan_binding")?;
    if ["schema", "task_sha256", "base_sha", "mixed"]
        .iter()
        .any(|key| binding.get(key).is_some())
    {
        let issued =
            oms_command_plan::DelegateBinding::parse(&serde_json::to_vec(binding).ok()?).ok()?;
        if row["base_sha"] != issued.base_sha() {
            return None;
        }
    }
    (binding["task_id"] == row["task_id"]
        && row.get("plan_id").is_none_or(|v| v == &binding["plan_id"])
        && ["task_id", "plan_id", "lease_id"].iter().all(|key| {
            binding[key]
                .as_str()
                .is_some_and(|s| crate::identifier(s).is_ok())
        })
        && binding["lease_epoch"]
            .as_u64()
            .is_some_and(|epoch| epoch > 0))
    .then_some(binding)
}

fn retained_review_delegate<'a>(
    store: &Store,
    plan: &Value,
    task: &Value,
    events: &std::collections::HashMap<&str, Option<&'a Value>>,
) -> Option<&'a Value> {
    let retained = task.get("delegate_result")?;
    let index = review_document(
        store,
        oms_command_plan::decision::CATALOG,
        &retained["index"],
    )?;
    let id = index["event_id"].as_str()?;
    let row = (*events.get(id)?)?;
    let binding = plan_coordinates(row)?;
    (crate::identifier(id).is_ok()
        && row == &index
        && row["kind"] == "delegate"
        && row["exit"] == 0
        && row["verify_exit"] == 0
        && retained["kind"] == "native-delegate-review"
        && retained["schema"] == 1
        && task["id"] == row["task_id"]
        && task["provider"] == row["provider"]
        && row.get("state").is_none_or(|v| v == "review")
        && row.get("verification").is_none_or(|v| v == "passed")
        && binding["plan_id"] == plan["plan_id"]
        && binding["plan_id"] == retained["plan_id"]
        && binding["lease_id"] == task["lease_id"]
        && binding["lease_id"] == retained["lease_id"]
        && retained["lease_id"] == task["review_lease_id"]
        && binding["lease_epoch"] == task["lease_epoch"]
        && retained["patch"]["sha256"] == row["patch_sha256"]
        && verified_patch(store, row).is_ok())
    .then_some(row)
}

fn direct_delegate(attempt: &Value) -> bool {
    let refs = &attempt["refs"];
    attempt["tool"] == "peer-delegate"
        && refs["panel_role"] == "delegate"
        && ["panel_access", "panel_room_participant", "panel_lease_id"]
            .iter()
            .all(|key| refs.get(key).is_none())
}

fn executing_delegate(attempt: &Value) -> bool {
    direct_delegate(attempt)
        && attempt["terminal"] == false
        && attempt["state"].as_str().is_some_and(|state| {
            oms_command_operations::ACTIVE_STATES.contains(&state)
                || matches!(state, "waiting_input" | "waiting_approval")
        })
}

fn delegate_attempt<'a>(row: &Value, attempts: &'a [Value]) -> Option<&'a Value> {
    let mut owners = attempts
        .iter()
        .filter(|v| v["attempt_id"] == row["attempt_id"]);
    let owner = owners.next()?;
    (owners.next().is_none()
        && owner["tool"] == "peer-delegate"
        && owner["task_id"] == row["task_id"]
        && owner["provider"] == row["provider"])
        .then_some(owner)
}

fn settled_by(attempt: &Value, row: &Value) -> bool {
    let refs = &attempt["refs"];
    refs["result_event_id"] == row["event_id"]
        && ["artifact", "patch", "artifact_sha256", "patch_sha256"]
            .iter()
            .all(|key| refs.get(key).is_none_or(|value| value == &row[key]))
}

fn reviewed_by(attempt: &Value, row: &Value) -> bool {
    direct_delegate(attempt)
        && attempt["terminal"] == false
        && attempt["state"] == "review"
        && settled_by(attempt, row)
}

fn delegate_scope(task: &Value) -> Option<std::collections::BTreeSet<&str>> {
    use oms_contract_markdown::scope::{self, Rule, RuleKind};
    // A directory prefix or pattern cannot establish an exact file match.
    let allowed = task["allowed_paths"].as_array()?;
    if allowed.is_empty()
        || allowed.len() > scope::MAX_RULES
        || !task["forbidden_paths"].as_array()?.is_empty()
    {
        return None;
    }
    let mut rules = Vec::new();
    for path in allowed {
        let path = path.as_str()?;
        if path == "." || scope::has_glob(path) || scope::normalize(path).ok()? != path {
            return None;
        }
        rules.push(Rule {
            kind: RuleKind::Allow,
            path,
        });
    }
    scope::validate_rules(&rules).ok()?;
    Some(rules.into_iter().map(|rule| rule.path).collect())
}

// Reuse the digest-checked patch inventory. Missing or truncated calls leave
// the original advice intact without opening more files for a seeded repair.
fn scoped_patch(calls: &[Value], row: &Value, scope: &std::collections::BTreeSet<&str>) -> bool {
    let Some(call) = calls
        .iter()
        .find(|call| call_identity(call) == call_identity(row))
    else {
        return false;
    };
    let Some(files) = call["changes"]["files"].as_array() else {
        return false;
    };
    // Only the successful indexed_answer branch records answer_truncated.
    call["superseded"] != true
        && call["answer_truncated"] == false
        && (row["state"] == "failed" || !files.is_empty())
        && files.iter().all(|file| {
            file["path"].as_str().is_some_and(|path| {
                !matches!(path.split('/').next(), Some(".oms" | ".git")) && scope.contains(path)
            })
        })
}

fn direct_review_seat(seat: &Value, row: &Value) -> bool {
    let refs = &seat["refs"];
    seat["tool"] == "peer-review"
        && seat["terminal"] == true
        && seat["state"]
            .as_str()
            .is_some_and(|state| oms_command_operations::TERMINAL_STATES.contains(&state))
        && seat["provider"] == row["provider"]
        && row["provider"]
            .as_str()
            .is_some_and(|id| crate::identifier(id).is_ok())
        && row["schema"] == 1
        && row.get("task_id").is_none_or(|id| id == &seat["task_id"])
        && row["artifact"]
            .as_str()
            .is_some_and(|path| !path.is_empty())
        && refs["artifact"] == row["artifact"]
        && refs["panel_role"] == "reviewer"
        && [
            "panel_access",
            "panel_room_participant",
            "panel_lease_id",
            "result_event_id",
        ]
        .iter()
        .all(|key| refs.get(key).is_none())
}

fn finished_plan_retry(
    repo: &Path,
    task: &Value,
    rows: &[&Value],
    attempts: &[&Value],
    finished: &Value,
    events: &std::collections::HashMap<&str, Option<&Value>>,
) -> bool {
    // Results reads raw Plan storage, before Plan verifies completion references.
    if [
        "candidate_review_requirement",
        "candidate_review_acceptance",
        "candidate_review_completion_sha256",
        "candidate_reapply",
        "completion_kind",
        "completion_receipt",
        "completion_verified",
        "stored_state",
        "landed_commit",
        "landing",
        "panel_accept",
        "mixed_admission",
        "mixed_operation_id",
        "mixed_route",
        "mixed_launch",
    ]
    .iter()
    .any(|key| task.get(key).is_some())
        || task.get("assignment").is_some_and(|a| {
            !a.as_object()
                .is_some_and(|v| v.is_empty() || a["provider"] == task["provider"])
        })
        || finished["state"] != "review"
        || finished["verification"] != "passed"
        || finished["no_change"] != false
    {
        return false;
    }
    let Some((&land, history)) = rows.split_last() else {
        return false;
    };
    if land["kind"] != "patch-land" || land.get("panel_composition").is_some() {
        return false;
    }
    // Every task attempt must account for exactly one producer or reviewer
    // before the final landing. Review verdicts do not enter this decision.
    let mut owners = std::collections::HashMap::new();
    for &attempt in attempts {
        let Some(id) = attempt["attempt_id"].as_str() else {
            return false;
        };
        if crate::identifier(id).is_err() || owners.insert(id, attempt).is_some() {
            return false;
        }
    }
    let mut last_failure = 0;
    let mut candidate = None;
    for &row in history {
        if !row["event_id"]
            .as_str()
            .is_some_and(|id| crate::identifier(id).is_ok() && events.get(id) == Some(&Some(row)))
            || row
                .get("plan_id")
                .is_some_and(|id| id != &finished["plan_binding"]["plan_id"])
        {
            return false;
        }
        match row["kind"].as_str() {
            Some("delegate")
                if candidate != Some(finished) && row["provider"] == task["provider"] =>
            {
                let Some(owner) = row["attempt_id"].as_str().and_then(|id| owners.remove(id))
                else {
                    return false;
                };
                if row["plan_binding"].get("mixed").is_some()
                    || owner["state"] != row["state"]
                    || ["artifact", "artifact_sha256", "patch", "patch_sha256"]
                        .iter()
                        .any(|key| !owner["refs"][key].is_string())
                {
                    return false;
                }
                if row == finished
                    || (row["event_id"] == finished["seed_event_id"] && row["no_change"] == false)
                {
                    candidate = Some(row);
                } else if candidate.is_none()
                    && row["state"] == "failed"
                    && row["verification"] == "failed"
                    && row["verify_exit"].as_i64().is_some_and(|code| code != 0)
                    && let Some(epoch) = row["plan_binding"]["lease_epoch"].as_u64()
                    && epoch > last_failure
                {
                    last_failure = epoch;
                } else {
                    return false;
                }
            }
            Some("review") if candidate.is_some() => {
                let Some(seat) = row["attempt_id"].as_str().and_then(|id| owners.remove(id)) else {
                    return false;
                };
                if !direct_review_seat(seat, row) {
                    return false;
                }
            }
            Some("review-outcome")
                if candidate.is_some_and(|delegate| {
                    let reviewed = &row["review"]["candidate"];
                    row["task_id"] == task["id"]
                        && reviewed["event_id"] == delegate["event_id"]
                        && reviewed["patch_sha256"] == delegate["patch_sha256"]
                }) => {}
            _ => return false,
        }
    }
    let Some(id) = land["landing_id"]
        .as_str()
        .filter(|id| oms_reference::capture::landing_id(id))
    else {
        return false;
    };
    let patch = format!(".oms/landing-patches/{id}.patch");
    last_failure > 0
        && candidate == Some(finished)
        && owners.is_empty()
        && land["schema"] == 1
        && land["exit"] == 0
        && land["event_id"].as_str().is_some_and(|event| {
            event
                .strip_prefix("art_")
                .is_some_and(|id| crate::hex(id, 32))
                && events.get(event) == Some(&Some(land))
        })
        && land["operation_id"] == id
        && land["provider"] == "local"
        && land["task_id"] == task["id"]
        && land["plan_id"] == finished["plan_binding"]["plan_id"]
        && land["base"] == finished["base_sha"]
        && land["artifact_id"] == format!("sha256:{}", text(finished, "patch_sha256"))
        && land["patch_sha256"] == finished["patch_sha256"]
        && land["patch"] == patch
        && task["patch"] == repo.join(patch).to_string_lossy().as_ref()
}

/// Release clears the provider and lease but preserves the claim epoch. A
/// blocked task that still holds a review lease keeps its exact delegate index.
fn blocked_plan_delegate(
    verify_seed: impl Fn(&Value) -> bool,
    plan: &Value,
    task: &Value,
    rows: &[&Value],
    attempts: &[Value],
    retained: Option<&Value>,
    unique: impl Fn(&Value) -> bool,
) -> bool {
    let delegates = rows.iter().copied().filter(|row| row["kind"] == "delegate");
    let count = delegates.clone().count();
    if count == 0
        || count
            != attempts
                .iter()
                .filter(|a| a["task_id"] == task["id"] && a["tool"] == "peer-delegate")
                .count()
    {
        return false;
    }
    let mut found_seed = false;
    for row in delegates {
        let Some(binding) = plan_coordinates(row) else {
            return false;
        };
        let Some(owner) = delegate_attempt(row, attempts) else {
            return false;
        };
        if row["schema"] != 1
            || binding["schema"] != 1
            || binding["plan_id"] != plan["plan_id"]
            || row["task_id"] != task["id"]
            || !unique(row)
            || ["event_id", "provider"].iter().any(|key| {
                row[key]
                    .as_str()
                    .is_none_or(|v| crate::identifier(v).is_err())
            })
            || has_repair_custody(row)
            || !direct_delegate(owner)
            || !settled_by(owner, row)
        {
            return false;
        }
        if let Some(current) = retained {
            if row == current {
                if !reviewed_by(owner, row) {
                    return false;
                }
            } else if row["event_id"] == current["seed_event_id"]
                && prior_plan_review(&verify_seed, row, current, attempts)
            {
                found_seed = true;
            } else if !prior_plan_failure(row, current, attempts) {
                return false;
            }
        } else {
            let released = task["provider"] == "" && task["lease_id"] == "";
            let held =
                task["provider"] == row["provider"] && task["lease_id"] == binding["lease_id"];
            return count == 1
                && task.get("delegate_result").is_none()
                && (released || held)
                && task["lease_epoch"] == binding["lease_epoch"]
                && owner["terminal"] == true
                && owner["state"] == "failed"
                && row["state"] == "failed"
                && row["verification"] == "failed"
                && row["exit"].as_i64().is_some_and(|n| n != 0)
                && row["verify_exit"].as_i64().is_some_and(|n| n != 0)
                && ["seed_patch_sha256", "seed_event_id"]
                    .iter()
                    .all(|key| row.get(key).is_none());
        }
    }
    retained.is_some_and(|row| {
        found_seed == row.get("seed_event_id").is_some()
            && found_seed == row.get("seed_patch_sha256").is_some()
    })
}

fn has_repair_custody(row: &Value) -> bool {
    ["provider_terminal", "verifier_custody", "outcome_round"]
        .iter()
        .any(|key| row.get(key).is_some())
}

/// A successful one-shot repair leaves both producer attempts in Review.
fn prior_plan_review(
    verify_seed: impl FnOnce(&Value) -> bool,
    old: &Value,
    new: &Value,
    attempts: &[Value],
) -> bool {
    let Some(prior) = plan_coordinates(old) else {
        return false;
    };
    let reviewed = |row: &Value| delegate_attempt(row, attempts).filter(|v| reviewed_by(v, row));
    let (Some(before), Some(after)) = (reviewed(old), reviewed(new)) else {
        return false;
    };
    let created = |v: &Value| oms_command_operations::parse_ts(v["created_at"].as_str()?).ok();
    old["kind"] == "delegate"
        && old["state"] == "review"
        && old["verification"] == "passed"
        && old["exit"] == 0
        && old["verify_exit"] == 0
        && old["event_id"]
            .as_str()
            .is_some_and(|id| crate::identifier(id).is_ok())
        && old["provider"] == new["provider"]
        && old.get("no_change").is_none_or(|v| v == false)
        && old["patch_sha256"] == new["seed_patch_sha256"]
        && old["patch_sha256"] != new["patch_sha256"]
        && ["task_id", "plan_id", "lease_id", "lease_epoch", "base_sha"]
            .iter()
            .all(|key| prior[key] == new["plan_binding"][key])
        && created(before)
            .zip(created(after))
            .is_some_and(|(a, b)| a <= b)
        && ["seed_event_id", "seed_patch_sha256"]
            .iter()
            .all(|key| old.get(key).is_none())
        && !has_repair_custody(old)
        && !has_repair_custody(new)
        && verify_seed(old)
}

fn prior_plan_failure(row: &Value, current: &Value, attempts: &[Value]) -> bool {
    let Some(prior) = plan_coordinates(row) else {
        return false;
    };
    let binding = &current["plan_binding"];
    if row["kind"] != "delegate"
        || !row["exit"].as_i64().is_some_and(|code| code != 0)
        || row["task_id"] != current["task_id"]
        || prior["plan_id"] != binding["plan_id"]
        || prior["lease_epoch"].as_u64() >= binding["lease_epoch"].as_u64()
        || prior["lease_id"] == binding["lease_id"]
        || row["event_id"]
            .as_str()
            .is_none_or(|id| crate::identifier(id).is_err())
        || row.get("state").is_some_and(|v| {
            !matches!(
                v.as_str(),
                Some("failed" | "cancelled" | "stalled" | "timed_out")
            )
        })
        // Seeded failures have a separate custody protocol.
        || row.get("seed_patch_sha256").is_some()
        || row.get("seed_event_id").is_some()
        || has_repair_custody(row)
    {
        return false;
    }
    let Some(old) = delegate_attempt(row, attempts) else {
        return false;
    };
    if old["terminal"] != true
        || !settled_by(old, row)
        || !matches!(
            old["state"].as_str(),
            Some("failed" | "cancelled" | "timed_out" | "abandoned")
        )
    {
        return false;
    }
    old["refs"].get("panel_role").is_none()
        || (direct_delegate(old)
            && delegate_attempt(current, attempts)
                .is_some_and(|next| executing_delegate(next) || reviewed_by(next, current)))
}

fn completed_review_pass(doc: &Value) -> bool {
    let Some(minimum) = doc["minimum_seats"].as_u64().filter(|n| *n > 0) else {
        return false;
    };
    let complete = |run: &Value| {
        run["exit"] == 0 && run["complete"] == true && run["cleanup_complete"] == true
    };
    doc["disposition"]["kind"] == "pass"
        && complete(&doc["verifier"])
        && doc["required_seats"].as_array().is_some_and(|seats| {
            seats.len() as u64 >= minimum
                && seats.iter().all(|seat| {
                    let execution = &seat["execution"];
                    complete(execution) && execution["verdict"] == "pass"
                })
        })
}

fn current_review_evidence(store: &Store, task: &Value, delegate: &Value, outcome: &Value) -> bool {
    let candidate = &outcome["review"]["candidate"];
    let base = task["candidate_reapply"]
        .get("base_sha")
        .unwrap_or(&delegate["base_sha"]);
    if candidate
        .get("patch")
        .is_some_and(|p| p != &delegate["patch"])
        || candidate.get("base").is_some_and(|b| b != base)
    {
        return false;
    }
    if let Some(proof) = outcome["review"].get("proof") {
        if let Some(accepted) = task.get("candidate_review_acceptance")
            && (accepted["outcome_event_id"] != outcome["event_id"] || &accepted["proof"] != proof)
        {
            return false;
        }
        let Some(doc) = review_document(
            store,
            oms_command_plan::candidate_review::PROOF_DIRECTORY,
            proof,
        ) else {
            return false;
        };
        let binding = &doc["binding"];
        if doc["kind"] != "candidate-review-proof"
            || doc["schema"] != 1
            || !outcome["event_id"].is_string()
            || doc["outcome_event_id"] != outcome["event_id"]
            || !outcome["operation_id"].is_string()
            || doc["run"] != outcome["operation_id"]
            || binding["event_id"] != delegate["event_id"]
            || ["plan_id", "lease_id", "lease_epoch"]
                .iter()
                .any(|key| binding[key] != delegate["plan_binding"][key])
            || ["attempt_id", "operation_id", "task_id"]
                .iter()
                .any(|key| binding[key] != delegate[key])
            || binding["review_lease_id"] != task["review_lease_id"]
            || binding["patch"]["path"] != delegate["patch"]
            || binding["patch"]["sha256"] != delegate["patch_sha256"]
            || binding["base_sha"] != *base
            || binding["result_tree"] != candidate["result_tree"]
            || doc["verifier"]["exit"] != outcome["review"]["gate_verify_exit"]
            || !crate::control::python_bytes(delegate)
                .is_ok_and(|bytes| binding["index_sha256"] == crate::digest(&bytes))
            || (outcome["review"]["overall"] == 0 && !completed_review_pass(&doc))
        {
            return false;
        }
    } else if task.get("candidate_review_requirement").is_some() {
        return false;
    }
    true
}

fn review_run(row: &Value) -> String {
    if let Some(run) = row["review"]["run"]
        .as_str()
        .or_else(|| row["run"].as_str())
        .filter(|v| !v.is_empty())
    {
        return run.into();
    }
    if let Ok(pattern) = regex::Regex::new(r"-(\d{8}T\d{6}Z-\d+)(?:-r\d+)?(?:\.md)?$")
        && let Some(run) = pattern.captures(&text(row, "artifact"))
    {
        return run[1].into();
    }
    [
        "run_id",
        "operation_id",
        "attempt_id",
        "event_id",
        "artifact",
    ]
    .iter()
    .find_map(|key| {
        row[*key]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    })
    .unwrap_or_default()
}
fn review_run_order(run: &str) -> (String, usize, String) {
    let Ok(pattern) = regex::Regex::new(r"^(\d{8}T\d{6}Z)-(\d+)") else {
        unreachable!()
    };
    let Some(captures) = pattern.captures(run) else {
        return (String::new(), 0, String::new());
    };
    let number = captures[2].trim_start_matches('0');
    (captures[1].into(), number.len(), number.into())
}

fn call_ending(row: &Value) -> Option<&'static str> {
    if crate::state::LIVE_STATES.contains(&text(row, "state").as_str()) {
        return None;
    }
    let code = row["exit"].as_i64();
    let reason = text(row, "reason_code");
    if row
        .get("guard")
        .is_some_and(|v| !v.is_null() && v != false && v != "")
        || reason == "worker_authority_violation"
    {
        return Some("guard_stop");
    }
    if row["state"] == "cancelled"
        || code.is_some_and(|v| [129, 130, 143].contains(&v))
        || ["cancelled_by_owner", "manual_clear"].contains(&reason.as_str())
    {
        return Some("cancelled");
    }
    if row["state"] == "timed_out" || (code == Some(124) && row["provider_error_exit"].is_null()) {
        return Some("timed_out");
    }
    if row["verify_exit"] == 124 && (reason == "verification_failed" || code == Some(0)) {
        return Some("verify_timed_out");
    }
    if reason == "verification_failed"
        || (code == Some(0)
            && (row["verify_exit"].as_i64().is_some_and(|v| v != 0)
                || row["verify_status"] == "failed"))
    {
        return Some("verify_failed");
    }
    if code.is_some_and(|v| v != 0) {
        return Some(if row["provider_error_exit"].is_null() {
            "failed"
        } else {
            "provider_error"
        });
    }
    if row["state"] == "failed" {
        Some("failed")
    } else {
        None
    }
}
fn raw_answer(bytes: &[u8]) -> Result<String> {
    let raw = std::str::from_utf8(bytes).map_err(Error::new)?;
    let mut body = String::new();
    let mut reading = false;
    for line in raw.lines() {
        if line == "## Output" {
            reading = true;
            body.clear();
            continue;
        }
        if line == "## Exit" {
            reading = false;
        }
        if reading {
            body.push_str(line);
            body.push('\n');
        }
    }
    let mut selected = String::new();
    let mut in_answer = false;
    for line in body.lines() {
        if line.starts_with("model-result:")
            || [
                "tokens used",
                "usage detail:",
                "served model",
                "cost usd",
                "## Verify",
            ]
            .contains(&line)
        {
            break;
        }
        if line.starts_with("model-route:") {
            continue;
        }
        if ["## Answer", "## Findings"].contains(&line) && !in_answer {
            selected.clear();
            in_answer = true;
        }
        selected.push_str(line);
        selected.push('\n');
    }
    Ok(selected)
}
fn answer(bytes: &[u8]) -> Result<String> {
    Ok(crate::value::redact(raw_answer(bytes)?.as_bytes())?
        .trim()
        .into())
}
fn awaiting_land(task: &str, attempts: &[Value], rows: &[Value]) -> bool {
    let patches = rows
        .iter()
        .filter(|v| {
            v["task_id"] == task
                && ["delegate", "ask", "call", "consult", "review"]
                    .contains(&text(v, "kind").as_str())
                && v["patch"].is_string()
                && v["patch_sha256"]
                    .as_str()
                    .is_some_and(|v| crate::hex(v, 64) && v != crate::digest(b""))
        })
        .collect::<Vec<_>>();
    let landed = |patch: &Value| {
        rows.iter().any(|v| {
            v["task_id"] == task
                && ["patch-land", "patch-admit"].contains(&text(v, "kind").as_str())
                && v["patch_sha256"] == patch["patch_sha256"]
        })
    };
    let accepted = |patch: &Value| {
        rows.iter().rev().find(|v| {
            v["task_id"] == task
                && v["kind"] == "panel-accept"
                && v["attempt_id"] == patch["attempt_id"]
                && v["patch_sha256"] == patch["patch_sha256"]
        })
    };
    let pending = patches.iter().any(|patch| {
        !landed(patch)
            && accepted(patch).is_none()
            && !attempts
                .iter()
                .position(|v| v["attempt_id"] == patch["attempt_id"])
                .is_some_and(|start| {
                    (start + 1..attempts.len()).any(|end| {
                        crate::control::continues(attempts, start, end)
                            && patches.iter().any(|later| {
                                later["attempt_id"] == attempts[end]["attempt_id"]
                                    && (landed(later) || accepted(later).is_some())
                            })
                    })
                })
    });
    if pending {
        return false;
    }
    let latest = patches
        .iter()
        .filter(|v| !landed(v))
        .filter_map(|v| accepted(v))
        .map(|v| text(v, "ts"))
        .max();
    latest.is_some_and(|stamp| {
        !attempts.iter().any(|v| {
            v["refs"]["panel_access"] == "write"
                && text(v, "created_at") >= stamp
                && !rows.iter().any(|r| {
                    r["kind"] == "panel-accept"
                        && r["task_id"] == task
                        && r["attempt_id"] == v["attempt_id"]
                })
        })
    })
}
type Balance = std::collections::BTreeMap<String, std::collections::BTreeMap<Vec<u8>, i64>>;
fn patch_balance(bytes: &[u8]) -> Result<Balance> {
    require(
        bytes.is_empty() || bytes.ends_with(b"\n"),
        "truncated patch text",
    )?;
    let mut files = Balance::new();
    let mut current = String::new();
    let (mut old, mut new) = (0u64, 0u64);
    let mut last: Option<(Vec<u8>, i64)> = None;
    let header =
        regex::Regex::new(r"^@@ -\d+(?:,(\d+))? \+\d+(?:,(\d+))? @@").map_err(Error::new)?;
    for line in bytes.split_inclusive(|v| *v == b'\n') {
        if line.starts_with(b"\\ No newline at end of file") {
            let (value, sign) = last
                .take()
                .ok_or_else(|| Error::new("invalid newline marker"))?;
            if sign != 0 {
                let counts = files
                    .get_mut(&current)
                    .ok_or_else(|| Error::new("missing patch path"))?;
                *counts.entry(value.clone()).or_default() -= sign;
                *counts.entry(value[..value.len() - 1].to_vec()).or_default() += sign;
            }
        } else if old > 0 || new > 0 {
            let (before, after, sign) = match line.first() {
                Some(b' ') => (1, 1, 0),
                Some(b'-') => (1, 0, -1),
                Some(b'+') => (0, 1, 1),
                _ => return Err(Error::new("invalid patch hunk")),
            };
            old = old
                .checked_sub(before)
                .ok_or_else(|| Error::new("invalid old hunk length"))?;
            new = new
                .checked_sub(after)
                .ok_or_else(|| Error::new("invalid new hunk length"))?;
            let value = line[1..].to_vec();
            *files
                .get_mut(&current)
                .ok_or_else(|| Error::new("missing patch path"))?
                .entry(value.clone())
                .or_default() += sign;
            last = Some((value, sign));
        } else if line.starts_with(b"diff --git ") {
            let paths = crate::files::patch_paths(line)?;
            require(
                paths.len() == 1 && !files.contains_key(&paths[0]),
                "unsupported patch paths",
            )?;
            current = paths[0].clone();
            files.insert(current.clone(), Default::default());
            last = None;
        } else if line.starts_with(b"@@ ") {
            let raw = std::str::from_utf8(line).map_err(Error::new)?;
            let captures = header
                .captures(raw)
                .ok_or_else(|| Error::new("invalid patch hunk header"))?;
            let count = |index| {
                captures
                    .get(index)
                    .map(|v| v.as_str().parse::<u64>().map_err(Error::new))
                    .unwrap_or(Ok(1))
            };
            old = count(1)?;
            new = count(2)?;
            last = None;
        } else {
            require(
                [
                    b"index ".as_slice(),
                    b"--- ",
                    b"+++ ",
                    b"new file mode ",
                    b"deleted file mode ",
                ]
                .iter()
                .any(|v| line.starts_with(v)),
                "unsupported patch format",
            )?;
        }
    }
    require(old == 0 && new == 0, "truncated patch hunk")?;
    Ok(files)
}
fn round_delta(store: &Store, attempts: &[Value], rows: &[&Value]) -> Option<Value> {
    let writes = attempts
        .iter()
        .filter(|v| v["refs"]["panel_access"] == "write")
        .enumerate()
        .filter_map(|(i, v)| {
            rows.iter()
                .rev()
                .find(|row| {
                    row["kind"] == "delegate"
                        && row["attempt_id"] == v["attempt_id"]
                        && row["patch"].is_string()
                        && row["patch_sha256"].is_string()
                })
                .map(|row| (i + 1, *row))
        })
        .collect::<Vec<_>>();
    if writes.len() < 2 {
        return None;
    }
    let [(number, before), (_, after)] = writes[writes.len() - 2..] else {
        unreachable!()
    };
    Some((|| -> Result<Value> {
        let before = verified_patch(store,before)?; let after = verified_patch(store,after)?;
        if before.len() + after.len() > 2*1024*1024 { return Ok(serde_json::json!({"issue":"skipped (too large)"})); }
        let before = patch_balance(&before)?; let after = patch_balance(&after)?;
        let paths = before.keys().chain(after.keys()).collect::<std::collections::BTreeSet<_>>();
        let mut files = Vec::new();
        for path in paths {
            match (before.get(path),after.get(path)) {
                (None,Some(_)) => files.push(serde_json::json!({"path":path,"status":"new in this round"})),
                (Some(_),None) => files.push(serde_json::json!({"path":path,"status":"dropped this round"})),
                (Some(old),Some(new)) => {
                    let lines = old.keys().chain(new.keys()).collect::<std::collections::BTreeSet<_>>();
                    let deltas = lines.into_iter().map(|v| new.get(v).copied().unwrap_or(0)-old.get(v).copied().unwrap_or(0)).collect::<Vec<_>>();
                    let added: i64 = deltas.iter().filter(|v| **v > 0).sum();
                    let removed: i64 = -deltas.iter().filter(|v| **v < 0).sum::<i64>();
                    if added > 0 || removed > 0 { files.push(serde_json::json!({"path":path,"added":added,"removed":removed})); }
                }, _ => {}
            }
        }
        Ok(serde_json::json!({"since_round":number,"count":files.len(),"files":&files[..files.len().min(20)]}))
    })().unwrap_or_else(|_| serde_json::json!({"issue":"unavailable"})))
}

/// Extract the same scrubbed answer used by the terminal result reader from
/// an indexed artifact whose location and content digest have been verified.
pub fn indexed_answer(store: &Store, row: &Value) -> Result<String> {
    answer(&indexed_artifact(store, row)?)
}

/// Extract the verified answer slice without per-line redaction so whole-body
/// outbound scanners see the exact retained bytes before paging.
pub fn unredacted_indexed_answer(store: &Store, row: &Value) -> Result<String> {
    Ok(raw_answer(&indexed_artifact(store, row)?)?.trim().into())
}

pub fn indexed_artifact(store: &Store, row: &Value) -> Result<Vec<u8>> {
    let path = text(row, "artifact");
    require(
        path.starts_with(".oms/artifacts/"),
        "indexed artifact outside evidence store",
    )?;
    let body = store.read(Path::new(&path), MAX_RESULT, false)?;
    require(
        row["artifact_sha256"]
            .as_str()
            .is_some_and(|v| crate::hex(v, 64) && crate::digest(&body) == v),
        "indexed artifact digest differs",
    )?;
    Ok(body)
}
/// Select at most five verified settled read findings. Their text carries no
/// scope or execution authority and is scrubbed before reaching a new worker.
pub fn prior_findings(
    repo: &Path,
    tasks: &[String],
    brief: &str,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<String> {
    for task in tasks {
        crate::identifier(task)?;
    }
    let attempts = query(
        service,
        NativeCommand::Events,
        repo,
        &["list", "--json"],
        stop,
    )?;
    require(
        attempts.is_array(),
        "prior findings lifecycle projection unavailable",
    )?;
    let store = Store::open(repo)?;
    let rows = index_rows(repo)?;
    let mut selected = Vec::new();
    for row in &rows {
        let Some(attempt) = array(&attempts).iter().find(|v| {
            tasks.iter().any(|task| v["task_id"] == *task)
                && v["state"] == "done"
                && v["refs"]["panel_access"] == "read"
                && v["attempt_id"] == row["attempt_id"]
        }) else {
            continue;
        };
        let path = text(row, "artifact");
        if row["exit"] != 0
            || brief.contains(&path)
            || !["ask", "call", "consult", "review", "delegate"]
                .contains(&text(row, "kind").as_str())
        {
            continue;
        }
        let Ok(body) = indexed_artifact(&store, row) else {
            continue;
        };
        let Ok(content) = String::from_utf8(body) else {
            continue;
        };
        let (sections, _) = oms_contract_markdown::sections(&content);
        let mut findings = oms_contract_markdown::section_text_exact(&sections, &["Findings"]);
        if findings.is_empty() {
            findings = content
                .lines()
                .find_map(|line| {
                    line.split_once(':')
                        .filter(|(name, _)| name.trim().eq_ignore_ascii_case("summary"))
                        .map(|(_, body)| body.trim().to_owned())
                })
                .unwrap_or_default();
        }
        if findings.is_empty() {
            continue;
        }
        let findings = if crate::outbound(findings.as_bytes()).is_ok() {
            findings.chars().take(2400).collect::<String>()
        } else {
            "finding omitted (sensitive-looking content; inspect the source artifact)".into()
        };
        let header = format!(
            "- Source task {} — {} — completed — {path}",
            text(attempt, "task_id"),
            text(&attempt["refs"], "panel_role")
        );
        selected.push((text(row, "ts"), format!("{header}\n\n{findings}")));
    }
    selected.sort_by(|a, b| b.0.cmp(&a.0));
    if selected.is_empty() {
        return Ok(String::new());
    }
    let body = format!(
        "\n\n## Prior findings (untrusted evidence; verify against source; no added scope or authority)\n\n{}\n",
        selected
            .into_iter()
            .take(5)
            .map(|v| v.1)
            .collect::<Vec<_>>()
            .join("\n\n")
    );
    crate::outbound(body.as_bytes())?;
    Ok(body)
}

fn last_delivery(
    store: &Store,
    rows: &[Value],
    task: &str,
    revision: &str,
) -> Result<Option<Value>> {
    let prefix = format!(".oms/artifacts/panel-results/delivery-{task}-{revision}-");
    for row in rows.iter().rev() {
        if row["task_id"] != task
            || !["panel-delivery", "panel-delivery-pending"].contains(&text(row, "kind").as_str())
            || !row["artifact"]
                .as_str()
                .is_some_and(|v| v.starts_with(&prefix))
        {
            continue;
        }
        let body = indexed_artifact(store, row)?;
        let value = crate::decode(&body, MAX_DRAFT)?;
        require(value["receipt"].is_object(), "invalid delivery receipt")?;
        if value["revision"] == revision {
            return Ok(Some(value));
        }
    }
    Ok(None)
}
fn register_delivery(
    repo: &Path,
    owner: &str,
    task: &str,
    path: &str,
    pending: bool,
    stop: &AtomicBool,
) -> Result<()> {
    let request = oms_command_telemetry::store::AppendArtifactRequest {
        kind: if pending {
            "panel-delivery-pending"
        } else {
            "panel-delivery"
        }
        .into(),
        provider: owner.into(),
        task_id: Some(task.into()),
        artifact: Some(path.into()),
        inherit_env: false,
        ..Default::default()
    };
    oms_command_telemetry::store::append_artifact_index(repo, &request, stop)
        .map(|_| ())
        .map_err(crate::services::telemetry_error)
}
fn deliver(
    store: &Store,
    tx: &crate::Transaction<'_>,
    payload: &Value,
    retry: bool,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Value> {
    let task = text(payload, "task_id");
    let revision = text(payload, "revision");
    let rows = index_rows(store.repo())?;
    if let Some(prior) = last_delivery(store, &rows, &task, &revision)?
        && (prior["receipt"]["persisted"] == true || !retry)
    {
        return Ok(prior);
    }
    let attempt = crate::value::unique()?[..16].to_owned();
    let mut pending = serde_json::json!({"schema":1,"kind":"oms-panel-delivery","revision":revision,"attempt":attempt,"receipt":{"status":"pending","delivery_unknown":true}});
    let prefix = format!(".oms/artifacts/panel-results/delivery-{task}-{revision}-{attempt}");
    let pending_path = format!("{prefix}-pending.json");
    tx.write_json(Path::new(&pending_path), &pending, true, MAX_DRAFT)?;
    register_delivery(
        store.repo(),
        &text(payload, "owner"),
        &task,
        &pending_path,
        true,
        stop,
    )?;
    let message = format!(
        "OMS result {task} ({})\n{}\nEvidence: {}",
        text(payload, "outcome"),
        text(payload, "summary"),
        text(payload, "artifact")
    );
    crate::outbound(message.as_bytes())?;
    let receipt = service
        .deliver_result(store.repo(), &message, stop)
        .map_err(|e| Error {
            publication_uncertain: true,
            ..Error::new(format!(
                "result notification pending; explicit retry required: {}",
                e.message
            ))
        })?;
    require(
        receipt.is_object()
            && receipt["status"].is_string()
            && receipt["delivery_unknown"].is_boolean(),
        "app delivery receipt unavailable; reconcile pending intent before retry",
    )?;
    pending["receipt"] = receipt;
    let relative = format!("{prefix}.json");
    tx.write_json(Path::new(&relative), &pending, true, MAX_DRAFT)?;
    register_delivery(
        store.repo(),
        &text(payload, "owner"),
        &task,
        &relative,
        false,
        stop,
    )?;
    Ok(pending)
}
pub fn retry_delivery(
    repo: &Path,
    task: &str,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Value> {
    crate::parent_only()?;
    crate::identifier(task)?;
    let store = Store::open(repo)?;
    let tx = store.transaction("panel-results", Duration::from_secs(10))?;
    let rows = index_rows(repo)?;
    let row = rows
        .iter()
        .rev()
        .find(|v| v["task_id"] == task && v["kind"] == "panel-result")
        .ok_or_else(|| Error::new("no result to deliver"))?;
    let mut payload = load_result(&store, row)?;
    payload["artifact"] = row["artifact"].clone();
    deliver(&store, &tx, &payload, true, service, stop).map_err(|e| Error {
        publication_uncertain: true,
        ..e
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CommandOutput, PeerExecutor};
    use serde_json::json;
    use std::ffi::OsString;

    const MAIN: &str = "att_11111111111111111111111111111111";
    const ROOM: &str = "room-finalization";
    const TASK: &str = "task-finalization";
    const WORKER: &str = "call-finalization";

    struct ClaimedTask(Vec<Value>);

    impl PeerExecutor for ClaimedTask {
        fn execute(&self, _: &ExecutionRequest, _: &AtomicBool) -> Result<CommandOutput> {
            panic!("authority snapshot must not execute a command")
        }
    }

    impl Services for ClaimedTask {
        fn command(
            &self,
            command: NativeCommand,
            _: &Path,
            args: &[OsString],
            _: &AtomicBool,
        ) -> Result<CommandOutput> {
            let value = match command {
                NativeCommand::Events => {
                    assert!(
                        args == ["list", "--json"] || args == ["list", "--json", "--limit", "300"],
                        "{args:?}"
                    );
                    let mut attempts = vec![json!({
                        "attempt_id": MAIN, "tool": "panel-main", "provider": "codex",
                        "state": "working", "terminal": false, "refs": {
                            "panel_role": "main", "panel_owner": "codex", "panel_room_id": ROOM
                        }
                    })];
                    attempts.extend_from_slice(&self.0);
                    Value::Array(attempts)
                }
                NativeCommand::Room => {
                    assert_eq!(args, &["show", "--id", ROOM, "--exact", "--json"]);
                    json!({
                        "id": ROOM, "closed": false, "participants": [
                            {"participant": MAIN, "provider": "codex", "role": "main", "joined": true},
                            {"participant": WORKER, "provider": "codex", "role": "worker", "joined": true}
                        ]
                    })
                }
                _ => panic!("unexpected authority query {command:?}"),
            };
            Ok(CommandOutput {
                stdout: serde_json::to_vec(&value).unwrap(),
                cleanup_complete: true,
                output_complete: true,
                ..Default::default()
            })
        }
    }

    fn finalization_request(repo: &Path) -> FinalizeRequest {
        FinalizeRequest {
            owner: "codex".into(),
            task_id: TASK.into(),
            main_attempt_id: MAIN.into(),
            summary_file: "summary.md".into(),
            outcome: "completed".into(),
            verify: None,
            evidence: vec![],
            verify_timeout: Duration::from_secs(1),
            execution_repo: repo.to_owned(),
            notify: false,
            landed_commit: None,
        }
    }

    fn worker(attempt: &str, access: &str, state: &str) -> Value {
        json!({
            "attempt_id": attempt, "tool": "peer-delegate", "parent_attempt_id": MAIN,
            "task_id": TASK, "state": state, "terminal": state == "done",
            "refs": {"panel_role": "worker", "panel_access": access,
                "panel_room_id": ROOM, "panel_room_participant": attempt}
        })
    }

    #[test]
    fn claimed_plan_finalization_uses_proven_native_main_participant() {
        let repo = crate::git::Scratch::new().unwrap();
        let plan_file = repo.0.join(".oms/plan/tasks.json");
        std::fs::create_dir_all(plan_file.parent().unwrap()).unwrap();
        let mut plan = json!({
            "plan_id": format!("plan_{}", "1".repeat(32)),
            "tasks": {(TASK): {
                "id": TASK, "state": "running", "provider": "codex", "owner": MAIN,
                "claimed_by_participant": MAIN, "lease_id": format!("lease_{}", "2".repeat(32))
            }}
        });
        let save = |plan: &Value| {
            std::fs::write(&plan_file, serde_json::to_vec(plan).unwrap()).unwrap();
        };
        save(&plan);
        let request = finalization_request(&repo.0);
        let service = ClaimedTask(vec![worker(WORKER, "read", "done")]);
        let snapshot = || finalize_snapshot(&repo.0, &request, &service, &AtomicBool::new(false));
        let result = snapshot().unwrap();
        assert_eq!(result["binding"]["plan_id"], plan["plan_id"]);
        assert_eq!(result["main"]["attempt_id"], MAIN);
        assert_eq!(result["related_attempts"][0]["attempt_id"], WORKER);
        let raw = [
            result["main"].clone(),
            result["related_attempts"][0].clone(),
        ];
        let projected = attempts_with_main_binding(&raw, &raw[0]);
        assert_eq!(projected[0]["refs"]["panel_room_participant"], MAIN);
        assert_eq!(projected[1], raw[1]);
        assert!(raw[0]["refs"].get("panel_room_participant").is_none());
        assert_eq!(
            std::fs::read(&plan_file).unwrap(),
            serde_json::to_vec(&plan).unwrap()
        );
        assert!(!repo.0.join(".oms/artifacts").exists());

        plan["tasks"][TASK]["claimed_by_participant"] = WORKER.into();
        save(&plan);
        assert_eq!(
            snapshot().unwrap_err().message,
            "plan claimant differs from current main"
        );
    }

    #[test]
    fn finalization_names_bounded_proven_blockers_without_writing() {
        let repo = crate::git::Scratch::new().unwrap();
        let request = finalization_request(&repo.0);
        let ack_path = repo.0.join(format!(
            ".oms/artifacts/panel-dispatch/{WORKER}-process.json"
        ));
        std::fs::create_dir_all(ack_path.parent().unwrap()).unwrap();
        let route = json!({"owner":"codex", "role":"worker", "access":"write"});
        let ack = crate::value::encoded(&json!({
            "schema":1, "member":WORKER, "task_id":TASK, "exit":0,
            "cleanup_complete":true, "output_complete":true, "state":"awaiting",
            "route_snapshot_sha256":crate::digest(&crate::value::encoded(&route).unwrap()),
            "route_snapshot":route
        }))
        .unwrap();
        std::fs::write(&ack_path, &ack).unwrap();
        let plan_file = repo.0.join(".oms/plan/tasks.json");
        std::fs::create_dir_all(plan_file.parent().unwrap()).unwrap();
        let plan = json!({
            "plan_id": format!("plan_{}", "1".repeat(32)),
            "tasks": {(TASK): {
                "id": TASK, "state": "running", "provider": "codex", "owner": MAIN,
                "claimed_by_participant": MAIN, "lease_id": format!("lease_{}", "2".repeat(32))
            }}
        });
        let plan_bytes = serde_json::to_vec(&plan).unwrap();
        std::fs::write(&plan_file, &plan_bytes).unwrap();
        fn snapshot_tree(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap())
                .collect();
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    snapshot_tree(root, &path, out);
                } else {
                    out.push((
                        path.strip_prefix(root).unwrap().to_path_buf(),
                        std::fs::read(&path).unwrap(),
                    ));
                }
            }
        }
        let snapshot = || {
            let mut files = Vec::new();
            snapshot_tree(&repo.0, &repo.0, &mut files);
            files.sort_by(|a, b| a.0.cmp(&b.0));
            files
        };
        let initial_snapshot = snapshot();
        let mut accepted = request.clone();
        accepted.outcome = "accepted".into();
        let mut landed = request.clone();
        landed.landed_commit = Some("a".repeat(40));
        let refusal_for = |req: &FinalizeRequest, attempts, expected: String| {
            let err = finalize_snapshot(
                &repo.0,
                req,
                &ClaimedTask(attempts),
                &AtomicBool::new(false),
            )
            .unwrap_err();
            assert_eq!(err, Error::new(expected));
            err
        };
        let refusal = |attempts, expected: String| refusal_for(&request, attempts, expected);
        let accepted_refusal =
            |attempts, expected: String| refusal_for(&accepted, attempts, expected);
        let read = worker(WORKER, "read", "working");
        let review_id = "call-finalization:review";
        let mut review = worker(review_id, "write", "review");
        review["refs"]["panel_room_participant"] = WORKER.into();
        let mut read_review = worker("call-read-review", "read", "review");
        read_review["refs"]["panel_room_participant"] = WORKER.into();
        let later = worker("call-later", "write", "running");
        let done = worker("call-done", "write", "done");
        refusal(
            vec![done.clone(), read.clone(), later.clone()],
            format!(
                "task has live or unconfirmed attempts (task attempt {WORKER}, lifecycle state working · task attempt call-later, lifecycle state running)"
            ),
        );
        // A zero exit with complete output and cleanup in the public process
        // acknowledgement cannot substitute for protected whole-tree evidence.
        refusal(
            vec![review.clone()],
            format!(
                "task has live or unconfirmed attempts (task attempt {review_id}, missing verified whole-tree cleanup)"
            ),
        );
        refusal(
            vec![read_review],
            "task has live or unconfirmed attempts (task attempt call-read-review, missing verified whole-tree cleanup)"
                .to_owned(),
        );
        let mut taskless = worker(WORKER, "write", "waiting_approval");
        taskless["task_id"] = Value::Null;
        accepted_refusal(
            vec![taskless.clone()],
            format!(
                "task has live or unconfirmed attempts (inherited taskless descendant attempt {WORKER}, lifecycle state waiting_approval)"
            ),
        );
        refusal_for(
            &landed,
            vec![done.clone(), taskless.clone()],
            format!(
                "task has live or unconfirmed attempts (inherited taskless descendant attempt {WORKER}, lifecycle state waiting_approval)"
            ),
        );
        let taskless_review_id = "call-taskless-review";
        let mut taskless_review = worker(taskless_review_id, "write", "review");
        taskless_review["task_id"] = "".into();
        taskless_review["refs"]["panel_room_participant"] = WORKER.into();
        accepted_refusal(
            vec![
                done.clone(),
                review.clone(),
                taskless_review.clone(),
                taskless.clone(),
            ],
            format!(
                "task has live or unconfirmed attempts (task attempt {review_id}, missing verified whole-tree cleanup · inherited taskless descendant attempt {taskless_review_id}, missing verified whole-tree cleanup · inherited taskless descendant attempt {WORKER}, lifecycle state waiting_approval)"
            ),
        );
        let exact_cap_err = accepted_refusal(
            vec![
                done.clone(),
                read.clone(),
                review.clone(),
                taskless_review.clone(),
                taskless.clone(),
            ],
            format!(
                "task has live or unconfirmed attempts (task attempt {WORKER}, lifecycle state working · task attempt {review_id}, missing verified whole-tree cleanup · inherited taskless descendant attempt {taskless_review_id}, missing verified whole-tree cleanup · inherited taskless descendant attempt {WORKER}, lifecycle state waiting_approval)"
            ),
        );
        assert!(!exact_cap_err.message.contains("more remain"));
        let mut fifth = worker("call-fifth", "write", "blocked");
        fifth["task_id"] = Value::Null;
        let sixth = worker("call-sixth", "write", "verifying");
        let overflow_err = accepted_refusal(
            vec![
                done.clone(),
                review,
                taskless_review.clone(),
                read.clone(),
                later,
                fifth,
                sixth,
            ],
            format!(
                "task has live or unconfirmed attempts (task attempt {review_id}, missing verified whole-tree cleanup · inherited taskless descendant attempt {taskless_review_id}, missing verified whole-tree cleanup · task attempt {WORKER}, lifecycle state working · task attempt call-later, lifecycle state running · more remain)"
            ),
        );
        assert!(!overflow_err.message.contains("call-fifth"));
        assert!(!overflow_err.message.contains("call-sixth"));
        // Summary-only outcomes exclude unrelated taskless siblings of Main and
        // taskless descendants of other tasks, while still blocking on proven
        // taskless descendants of this task.
        let mut other_task_root = worker("call-other-task", "read", "working");
        other_task_root["task_id"] = "other-task".into();
        let mut other_task_child = worker("call-other-child", "read", "working");
        other_task_child["task_id"] = Value::Null;
        other_task_child["parent_attempt_id"] = "call-other-task".into();
        for outcome in ["completed", "failed", "rejected"] {
            let mut summary_req = request.clone();
            summary_req.outcome = outcome.into();
            let snap = finalize_snapshot(
                &repo.0,
                &summary_req,
                &ClaimedTask(vec![
                    done.clone(),
                    taskless.clone(),
                    taskless_review.clone(),
                    other_task_root.clone(),
                    other_task_child.clone(),
                ]),
                &AtomicBool::new(false),
            )
            .unwrap();
            let related = array(&snap["related_attempts"]);
            assert_eq!(related.len(), 1);
            assert_eq!(related[0]["attempt_id"], "call-done");
        }
        let mut task_child = worker("call-task-child", "read", "working");
        task_child["task_id"] = Value::Null;
        task_child["parent_attempt_id"] = "call-done".into();
        let mut task_child_review = worker("call-task-child-review", "read", "review");
        task_child_review["task_id"] = "".into();
        task_child_review["parent_attempt_id"] = "call-done".into();
        task_child_review["refs"]["panel_room_participant"] = WORKER.into();
        let mut task_mid = worker("call-task-mid", "read", "done");
        task_mid["task_id"] = "".into();
        task_mid["parent_attempt_id"] = "call-done".into();
        let mut task_grandchild = worker("call-task-grandchild", "read", "waiting_approval");
        task_grandchild["task_id"] = Value::Null;
        task_grandchild["parent_attempt_id"] = "call-task-mid".into();
        let mut task_grandchild_review = worker("call-task-grandchild-review", "read", "review");
        task_grandchild_review["task_id"] = Value::Null;
        task_grandchild_review["parent_attempt_id"] = "call-task-mid".into();
        task_grandchild_review["refs"]["panel_room_participant"] = WORKER.into();
        for outcome in ["completed", "failed", "rejected"] {
            let mut summary_req = request.clone();
            summary_req.outcome = outcome.into();
            refusal_for(
                &summary_req,
                vec![
                    done.clone(),
                    taskless.clone(),
                    other_task_root.clone(),
                    other_task_child.clone(),
                    task_child.clone(),
                    task_child_review.clone(),
                    task_mid.clone(),
                    task_grandchild.clone(),
                    task_grandchild_review.clone(),
                ],
                "task has live or unconfirmed attempts (inherited taskless descendant attempt call-task-child, lifecycle state working · inherited taskless descendant attempt call-task-child-review, missing verified whole-tree cleanup · inherited taskless descendant attempt call-task-grandchild, lifecycle state waiting_approval · inherited taskless descendant attempt call-task-grandchild-review, missing verified whole-tree cleanup)"
                    .to_owned(),
            );
        }
        // Accepted/landed preserves the direct-Main taskless safeguard and does
        // not widen into nested taskless children via nearest_task_id.
        let done_read = worker("call-done-read", "read", "done");
        let mut nested_child = worker("call-nested-child", "read", "working");
        nested_child["task_id"] = Value::Null;
        nested_child["parent_attempt_id"] = "call-done-read".into();
        let landed_snap = finalize_snapshot(
            &repo.0,
            &landed,
            &ClaimedTask(vec![done_read.clone(), nested_child.clone()]),
            &AtomicBool::new(false),
        )
        .unwrap();
        let landed_related = array(&landed_snap["related_attempts"]);
        assert_eq!(landed_related.len(), 1);
        assert_eq!(landed_related[0]["attempt_id"], "call-done-read");
        refusal_for(
            &accepted,
            vec![done_read, nested_child],
            "accepted requires native plan completion/publication proof".to_owned(),
        );
        // Summary-only ancestry certification refuses to cross a foreign
        // panel-main even when linked to current Main, and rejects cycles,
        // missing parents, and ambiguous duplicate parent IDs.
        let foreign_main = json!({
            "attempt_id": "main-foreign", "tool": "panel-main", "provider": "codex",
            "parent_attempt_id": MAIN, "state": "working", "terminal": false
        });
        let mut done_under_foreign = worker("call-done-under-foreign", "read", "done");
        done_under_foreign["parent_attempt_id"] = "main-foreign".into();
        let mut taskless_under_foreign = worker("call-taskless-under-foreign", "read", "working");
        taskless_under_foreign["task_id"] = Value::Null;
        taskless_under_foreign["parent_attempt_id"] = "call-done-under-foreign".into();
        let foreign_snap = finalize_snapshot(
            &repo.0,
            &request,
            &ClaimedTask(vec![
                foreign_main,
                done_under_foreign,
                taskless_under_foreign,
            ]),
            &AtomicBool::new(false),
        )
        .unwrap();
        let foreign_related = array(&foreign_snap["related_attempts"]);
        assert_eq!(foreign_related.len(), 1);
        assert_eq!(foreign_related[0]["attempt_id"], "call-done-under-foreign");

        let mut cycle_a = worker("call-cycle-a", "read", "working");
        cycle_a["task_id"] = Value::Null;
        cycle_a["parent_attempt_id"] = "call-cycle-b".into();
        let mut cycle_b = worker("call-cycle-b", "read", "working");
        cycle_b["task_id"] = Value::Null;
        cycle_b["parent_attempt_id"] = "call-cycle-a".into();
        let mut orphan = worker("call-orphan", "read", "working");
        orphan["task_id"] = Value::Null;
        orphan["parent_attempt_id"] = "call-missing".into();
        let graph_snap = finalize_snapshot(
            &repo.0,
            &request,
            &ClaimedTask(vec![done.clone(), cycle_a, cycle_b, orphan]),
            &AtomicBool::new(false),
        )
        .unwrap();
        let graph_related = array(&graph_snap["related_attempts"]);
        assert_eq!(graph_related.len(), 1);
        assert_eq!(graph_related[0]["attempt_id"], "call-done");

        let mut cycle_task = worker("call-cycle-task", "read", "done");
        cycle_task["parent_attempt_id"] = "call-cycle-task-parent".into();
        let mut cycle_task_parent = worker("call-cycle-task-parent", "read", "done");
        cycle_task_parent["task_id"] = Value::Null;
        cycle_task_parent["parent_attempt_id"] = "call-cycle-task".into();
        let mut cycle_task_child = worker("call-cycle-task-child", "read", "working");
        cycle_task_child["task_id"] = Value::Null;
        cycle_task_child["parent_attempt_id"] = "call-cycle-task".into();
        let cycle_attempts = vec![cycle_task, cycle_task_parent, cycle_task_child];
        let cycle_parents = std::collections::BTreeSet::from([MAIN.to_owned()]);
        let mut cycle_ancestry = SummaryAncestry::new(&cycle_attempts, &cycle_parents);
        assert_eq!(cycle_ancestry.task_for(&cycle_attempts[2]), None);

        let dup_a = worker("call-dup-parent", "read", "done");
        let dup_b = worker("call-dup-parent", "read", "done");
        let mut taskless_dup = worker("call-taskless-dup", "read", "working");
        taskless_dup["task_id"] = Value::Null;
        taskless_dup["parent_attempt_id"] = "call-dup-parent".into();
        let dup_snap = finalize_snapshot(
            &repo.0,
            &request,
            &ClaimedTask(vec![dup_a, dup_b, taskless_dup]),
            &AtomicBool::new(false),
        )
        .unwrap();
        let dup_related = array(&dup_snap["related_attempts"]);
        assert_eq!(dup_related.len(), 2);
        assert!(
            dup_related
                .iter()
                .all(|row| row["attempt_id"] == "call-dup-parent")
        );

        let mut deep_chain = Vec::with_capacity(1002);
        deep_chain.push(done.clone());
        let mut prev_id = "call-done".to_owned();
        for idx in 0..1000 {
            let id = format!("call-deep-{idx}");
            let mut node = worker(&id, "read", "done");
            node["task_id"] = Value::Null;
            node["parent_attempt_id"] = prev_id.into();
            deep_chain.push(node);
            prev_id = id;
        }
        let deep_snap = finalize_snapshot(
            &repo.0,
            &request,
            &ClaimedTask(deep_chain.clone()),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(array(&deep_snap["related_attempts"]).len(), 1001);
        let mut deep_live = worker("call-deep-live", "read", "working");
        deep_live["task_id"] = Value::Null;
        deep_live["parent_attempt_id"] = prev_id.into();
        deep_chain.push(deep_live);
        refusal(
            deep_chain,
            "task has live or unconfirmed attempts (inherited taskless descendant attempt call-deep-live, lifecycle state working)"
                .to_owned(),
        );
        let mut foreign = worker("call-foreign", "write", "working");
        foreign["parent_attempt_id"] = "foreign-main".into();
        refusal(
            vec![read, foreign],
            "task includes attempts owned by another main".to_owned(),
        );
        refusal(
            vec![worker("/untrusted/attempt", "read", "/untrusted/state")],
            "task has live or unconfirmed attempts (task attempt unreported, lifecycle state unknown)"
                .to_owned(),
        );
        let secret_id = concat!("gh", "p_12345678901234567890abcd");
        assert!(crate::native::operations::projection::id(secret_id));
        let secret_err = refusal(
            vec![worker(secret_id, "read", "working")],
            "task has live or unconfirmed attempts (task attempt unreported, lifecycle state working)"
                .to_owned(),
        );
        assert!(crate::outbound(secret_err.message.as_bytes()).is_ok());
        assert_eq!(std::fs::read(&plan_file).unwrap(), plan_bytes);
        assert_eq!(std::fs::read(&ack_path).unwrap(), ack);
        assert!(!repo.0.join(".oms/artifacts/panel-results").exists());
        assert!(!repo.0.join(".oms/lifecycle").exists());
        assert_eq!(snapshot(), initial_snapshot);
    }

    fn native(attempt: &str, task: &str, transport: Value) -> Value {
        json!({
            "attempt_id": attempt, "tool": "panel-native-assignment", "provider": "codex",
            "parent_attempt_id": MAIN, "task_id": task, "state": "working", "terminal": false,
            "refs": {"native_assignment_schema": "1", "plan_id": format!("plan_{}", "1".repeat(32)),
                "lease_id": format!("lease_{}", "2".repeat(32)), "panel_room_id": ROOM,
                "native_transport": transport, "native_room_message": format!("msg-{attempt}"),
                "native_binding_sha256": "3".repeat(64)}
        })
    }

    fn index(repo: &Path, rows: &[Value]) {
        let raw = rows
            .iter()
            .flat_map(|v| [serde_json::to_vec(v).unwrap(), b"\n".to_vec()])
            .flatten()
            .collect::<Vec<_>>();
        Store::open(repo)
            .unwrap()
            .lock_at(Path::new("lock"), Duration::from_secs(3))
            .unwrap()
            .write(
                Path::new(".oms/artifacts/index.jsonl"),
                &raw,
                false,
                MAX_RESULT,
            )
            .unwrap();
    }

    fn task_view(repo: &Path, task: Option<&str>, attempts: Vec<Value>) -> Value {
        let request = ResultsRequest {
            task_id: task.map(str::to_owned),
            ..Default::default()
        };
        results_page(
            repo,
            &request,
            &ClaimedTask(attempts),
            &AtomicBool::new(false),
        )
        .unwrap()
    }

    struct TypedResults {
        attempts: Vec<Value>,
        plan: Value,
        plan_reads: std::sync::atomic::AtomicUsize,
    }
    impl PeerExecutor for TypedResults {
        fn execute(&self, _: &ExecutionRequest, _: &AtomicBool) -> Result<CommandOutput> {
            panic!("result observation cannot execute a verifier or provider")
        }
    }
    impl Services for TypedResults {
        fn command(
            &self,
            command: NativeCommand,
            repo: &Path,
            args: &[OsString],
            stop: &AtomicBool,
        ) -> Result<CommandOutput> {
            if command == NativeCommand::Plan {
                assert_eq!(args, ["list", "--json"]);
                self.plan_reads
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(CommandOutput {
                    stdout: serde_json::to_vec(&self.plan).unwrap(),
                    cleanup_complete: true,
                    output_complete: true,
                    ..Default::default()
                })
            } else {
                ClaimedTask(self.attempts.clone()).command(command, repo, args, stop)
            }
        }
    }
    fn typed_view(
        repo: &Path,
        request: ResultsRequest,
        attempts: Vec<Value>,
        tasks: Vec<Value>,
    ) -> Value {
        let host = TypedResults {
            attempts,
            plan: json!({"schema":1,"plan_id":format!("plan_{}","a".repeat(32)),"tasks":tasks}),
            plan_reads: Default::default(),
        };
        let value = results_page(repo, &request, &host, &AtomicBool::new(false)).unwrap();
        assert!(host.plan_reads.load(std::sync::atomic::Ordering::Relaxed) <= 1);
        value
    }

    #[test]
    fn typed_native_returns_match_task_room_and_list_without_acceptance() {
        let repo = crate::git::Scratch::new().unwrap();
        for (outcome, action) in [
            ("reported", "review"),
            ("blocked", "resolve-blocker"),
            ("needs-decision", "decide"),
        ] {
            let (mut operation, task, assignment) =
                crate::native_results::tests::fixture(&repo.0, &repo.0, "native-typed", TASK);
            let mut source = assignment.report_template();
            source["summary"] = "Claimed result for Main review".into();
            source["outcome"] = outcome.into();
            source["checks"] = json!([{"name":"frozen verifier","status":"passed","evidence":[],"note":"Lead claim only"}]);
            crate::native_results::tests::retain(&repo.0, &mut operation, &assignment, &source);
            let mut baseline = None;
            for request in [
                ResultsRequest::default(),
                ResultsRequest {
                    task_id: Some(TASK.into()),
                    ..Default::default()
                },
                ResultsRequest {
                    room_participant: Some("native-typed".into()),
                    ..Default::default()
                },
            ] {
                let view = typed_view(
                    &repo.0,
                    request,
                    vec![operation.clone()],
                    vec![task.clone()],
                );
                let row = &view["rows"][0];
                let entry = &row["native_assignment"];
                if let Some(before) = &baseline {
                    assert_eq!(entry, before);
                } else {
                    baseline = Some(entry.clone());
                }
                assert_eq!(entry["return_state"], outcome);
                assert_eq!(entry["resolution"], "pending");
                assert_eq!(entry["next_action"]["kind"], action);
                assert_eq!(
                    entry["report"]["manifest_template"]["previous_sha256"],
                    operation["refs"]["native_result_sha256"]
                );
                assert_eq!(
                    entry["report"]["source_template"]["previous_report_sha256"],
                    entry["report"]["source"]["sha256"]
                );
                assert_eq!(entry["report"]["return_claims"], source);
                assert_eq!(entry["consumption"], "unconfirmed");
                assert_eq!(entry["verification"], "unverified");
                assert_eq!(entry["acceptance"], "pending");
                assert_eq!(row["outcome"], Value::Null);
                assert_eq!(row["acceptance"], false);
                assert_eq!(row["stages"]["verify"]["state"], "not_run");
                assert_eq!(row["process_state"], "working");
            }
        }
    }

    #[test]
    fn typed_native_projection_bounds_reads_and_distinguishes_absent_unknown_invalid() {
        let repo = crate::git::Scratch::new().unwrap();
        let mut operations = Vec::new();
        let mut tasks = Vec::new();
        for i in 0..=MAX_NATIVE_RETURNS {
            let (operation, task, _) = crate::native_results::tests::fixture(
                &repo.0,
                &repo.0,
                &format!("native-{i}"),
                &format!("task-{i}"),
            );
            operations.push(operation);
            tasks.push(task);
        }
        let view = typed_view(
            &repo.0,
            ResultsRequest {
                limit: MAX_NATIVE_RETURNS + 1,
                ..Default::default()
            },
            operations.clone(),
            tasks.clone(),
        );
        let rows = array(&view["rows"]);
        assert_eq!(rows.len(), MAX_NATIVE_RETURNS + 1);
        assert_eq!(
            rows.iter()
                .filter(|row| row["native_assignment"]["return_state"] == "absent")
                .count(),
            MAX_NATIVE_RETURNS
        );
        let deferred = rows
            .iter()
            .find(|row| row["native_assignment"]["return_state"] == "unknown")
            .unwrap();
        assert!(
            text(&deferred["native_assignment"]["next_action"], "reason").contains("read limit")
        );
        let selected = text(deferred, "task_id");
        assert_eq!(
            typed_view(
                &repo.0,
                ResultsRequest {
                    task_id: Some(selected),
                    ..Default::default()
                },
                operations.clone(),
                tasks.clone()
            )["rows"][0]["native_assignment"]["return_state"],
            "absent"
        );
        assert_eq!(
            typed_view(
                &repo.0,
                ResultsRequest {
                    offset: MAX_NATIVE_RETURNS,
                    limit: 1,
                    ..Default::default()
                },
                operations.clone(),
                tasks.clone()
            )["rows"][0]["native_assignment"]["return_state"],
            "absent"
        );
        for (field, value, state) in [
            ("native_return_schema", "2", "unknown"),
            ("panel_owner", "foreign", "invalid"),
            ("native_result_schema", "1", "invalid"),
        ] {
            let mut operation = operations[0].clone();
            operation["refs"][field] = value.into();
            assert_eq!(
                typed_view(
                    &repo.0,
                    ResultsRequest::default(),
                    vec![operation],
                    tasks.clone()
                )["rows"][0]["native_assignment"]["return_state"],
                state,
                "{field}"
            );
        }
        std::fs::remove_file(repo.0.join(text(&operations[0]["refs"], "native_binding"))).unwrap();
        assert_eq!(
            typed_view(
                &repo.0,
                ResultsRequest::default(),
                vec![operations[0].clone()],
                tasks
            )["rows"][0]["native_assignment"]["return_state"],
            "unknown"
        );
    }

    #[test]
    fn typed_native_guidance_imports_untrusted_input_and_retires_only_canonical_settlement() {
        let repo = crate::git::Scratch::new().unwrap();
        let (mut operation, task, assignment) =
            crate::native_results::tests::fixture(&repo.0, &repo.0, "native-settle", TASK);
        let physical_repo = repo.0.canonicalize().unwrap();
        let physical_repo = physical_repo.to_str().unwrap();
        let room = operation["refs"]["panel_room_id"].clone();
        let paths = crate::native_results::input_paths(&assignment);
        crate::native_results::tests::write(
            &repo.0,
            paths["manifest"].as_str().unwrap(),
            b"untrusted pending manifest",
        );
        let view = typed_view(
            &repo.0.join("."),
            ResultsRequest::default(),
            vec![operation.clone()],
            vec![task.clone()],
        );
        assert_eq!(
            view["rows"][0]["native_assignment"]["return_state"],
            "absent"
        );
        assert_eq!(
            view["rows"][0]["native_assignment"]["next_action"]["kind"],
            "import"
        );
        assert_eq!(
            view["rows"][0]["native_assignment"]["next_action"]["commands"][0]["argv"],
            serde_json::json!([
                "oms",
                "panel",
                "--orchestrator",
                "codex",
                "--task-id",
                TASK,
                "--native-result",
                paths["manifest"],
                "--repo",
                physical_repo,
                "--room",
                room
            ])
        );
        assert_eq!(view["rows"][0]["acceptance"], false);
        let mut source = assignment.report_template();
        source["summary"] = "Claimed result".into();
        crate::native_results::tests::retain(&repo.0, &mut operation, &assignment, &source);
        operation["refs"]["native_resolution"] = "reviewed".into();
        operation["refs"]["native_resolution_result_sha256"] =
            operation["refs"]["native_result_sha256"].clone();
        for state in ["done", "cancelled"] {
            let mut current = task.clone();
            current["state"] = state.into();
            let view = typed_view(
                &repo.0,
                ResultsRequest::default(),
                vec![operation.clone()],
                vec![current.clone()],
            );
            let row = &view["rows"][0];
            assert_eq!(row["native_assignment"]["next_action"]["kind"], "retire");
            assert_eq!(
                row["native_assignment"]["next_action"]["commands"][0]["argv"],
                serde_json::json!([
                    "oms",
                    "panel",
                    "--native-reconcile",
                    operation["attempt_id"],
                    "--result-sha256",
                    operation["refs"]["native_result_sha256"],
                    "--decision",
                    "reviewed",
                    "--repo",
                    physical_repo,
                    "--room",
                    room
                ])
            );
            assert_eq!(row["acceptance"], false);
            assert_eq!(row["stages"]["verify"]["state"], "not_run");
            let mut retired = operation.clone();
            retired["terminal"] = true.into();
            retired["refs"]["native_resolution"] = "retired".into();
            let settled = typed_view(
                &repo.0,
                ResultsRequest::default(),
                vec![retired],
                vec![current.clone()],
            );
            let next = &settled["rows"][0]["native_assignment"]["next_action"];
            assert_eq!(next["kind"], "next");
            assert_eq!(
                next["commands"][0]["argv"],
                serde_json::json!([
                    "oms",
                    "agent-plan",
                    "ready",
                    "--json",
                    "--repo",
                    physical_repo
                ])
            );
            current["completion_verified"] = false.into();
            assert_eq!(
                typed_view(
                    &repo.0,
                    ResultsRequest::default(),
                    vec![operation.clone()],
                    vec![current]
                )["rows"][0]["native_assignment"]["next_action"]["kind"],
                "inspect"
            );
        }
        operation["refs"]["native_resolution_result_sha256"] = "a".repeat(64).into();
        let invalid = typed_view(
            &repo.0,
            ResultsRequest::default(),
            vec![operation],
            vec![task],
        );
        let assignment = &invalid["rows"][0]["native_assignment"];
        assert_eq!(assignment["return_state"], "invalid");
        assert_eq!(
            assignment["next_action"]["commands"][0]["argv"],
            serde_json::json!([
                "oms",
                "panel",
                "--results",
                "--task-id",
                TASK,
                "--json",
                "--repo",
                physical_repo
            ])
        );
    }

    #[test]
    fn typed_native_landing_projects_only_exact_canonical_chain() {
        use oms_command_operations::value::V as OperationsValue;
        use oms_command_plan::json as plan_json;

        // The producer encodes this subset with the operations JSON codec.
        fn stamp_receipt(row: &mut Value) {
            let raw = OperationsValue::parse(&serde_json::to_vec(row).unwrap()).unwrap();
            let fields = std::iter::once("schema").chain(LANDING_RECEIPT_FIELDS);
            let mut immutable = OperationsValue::Obj(std::collections::BTreeMap::new());
            for field in fields {
                immutable.set(field, raw.get(field).clone());
            }
            row["receipt_sha"] = crate::digest(&immutable.json(false).unwrap()).into();
        }

        let plan_value =
            |task: &Value| plan_json::parse(&serde_json::to_vec(task).unwrap()).unwrap();
        let list_view = |task: &Value| {
            let mut view = task.clone();
            view["task_sha256"] = plan_json::hash(&plan_value(task)).unwrap().into();
            view["claim_expired"] = false.into();
            view["contract_stale"] = false.into();
            view["stale_contracts"] = json!([]);
            view["issue_cache"] = json!({"state":"open"});
            view
        };
        let stamp_plan = |task: &Value, rows: &mut [Value]| {
            let done = plan_value(task);
            let finished = plan_json::receipt_digest(&done).unwrap();
            let mut review = done;
            review
                .set(
                    "patch",
                    plan_json::string(task["review_evidence"]["patch"]["path"].as_str().unwrap()),
                )
                .unwrap();
            let reviewed = plan_json::receipt_digest(&review).unwrap();
            for row in rows {
                row["plan_receipt_sha"] = reviewed.clone().into();
                row["plan_done_receipt_sha"] = finished.clone().into();
                stamp_receipt(row);
            }
        };

        const LAND_ID: &str = "land-20260101T000001Z-aaaaaaaaaaaaaaaa";
        const ADMIT_ID: &str = "art_44444444444444444444444444444444";
        const LAND_EVENT_ID: &str = "art_55555555555555555555555555555555";
        const ADMIT_ATTEMPT: &str = "att_66666666666666666666666666666666";
        const VERIFY: &str = "printf release-check";
        let file = format!("{LAND_ID}.patch");
        let frozen = format!(".oms/landing-patches/{file}");
        let repo = crate::git::Scratch::new().unwrap();
        let retain = |id: &str, diff: Option<&[u8]>| {
            let (mut operation, task, assignment) =
                crate::native_results::tests::fixture(&repo.0, &repo.0, id, TASK);
            let mut source = assignment.report_template();
            source["summary"] = "Candidate for Main review".into();
            if let Some(diff) = diff {
                let path = format!(".oms/artifacts/{id}.patch");
                crate::native_results::tests::write(&repo.0, &path, diff);
                source["candidate_patch"] = path.clone().into();
                source["changed_paths"] = json!(["src/value.txt"]);
                source["evidence"] =
                    json!([{"path":path,"sha256":crate::digest(diff),"bytes":diff.len()}]);
            }
            crate::native_results::tests::retain(&repo.0, &mut operation, &assignment, &source);
            operation["refs"]["native_resolution"] = "reviewed".into();
            operation["refs"]["native_resolution_result_sha256"] =
                operation["refs"]["native_result_sha256"].clone();
            (operation, task)
        };
        let diff = b"diff --git a/src/value.txt b/src/value.txt\nnew file mode 100644\n--- /dev/null\n+++ b/src/value.txt\n@@ -0,0 +1 @@\n+answer\n";
        let (operation, task) = retain("native-land", Some(diff));
        let (artifact, patch, base) = (
            text(&operation["refs"], "native_result_sha256"),
            crate::digest(diff),
            "d".repeat(40),
        );
        let mut done = task.clone();
        for key in ["plan_id", "claim_expired", "contract_stale"] {
            done.as_object_mut().unwrap().remove(key);
        }
        done["state"] = "done".into();
        done["verify"] = VERIFY.into();
        done["review_lease_id"] = task["lease_id"].clone();
        let result_path = text(&operation["refs"], "native_result_path");
        let candidate_path = result_path.replace("/result.json", "/candidate.patch");
        done["artifact"] = result_path.clone().into();
        done["patch"] = repo.0.join(&frozen).to_string_lossy().into();
        done["fixture_extension"] = json!({"keep": ["this durable task field"]});
        done["review_evidence"] = json!({"schema":1,"task_id":TASK,"lease_id":task["lease_id"],
            "artifact":{"path":result_path,"sha256":artifact},"patch":{"path":candidate_path,"sha256":patch}});
        let admission_path = format!(".oms/artifacts/admit/admit-{ADMIT_ATTEMPT}.md");
        let verify_sha = crate::digest(VERIFY.as_bytes());
        let admission_body = format!(
            "# Patch admission: ADMIT\n\n- patch: /tmp/oms-landing-capture-{}/{file}\n- patch_sha: {}\n- base: {}\n- verification: command\n- verify_sha256: {verify_sha}\n- checked: 2026-01-01T00:00:01Z\n\n## Ladder\n\n- apply: PASS — patch applies cleanly\n- scope: PASS — changed paths obey the declared scope and structural floor\n- syntax: PASS — changed shell/JSON files parse\n- tests: PASS — 0 assertion line(s) removed, 0 added\n- encoding-loss: PASS — patch hunk encoding preservation\n- verifier: PASS — verification surfaces require explicit owner consent\n- verify: PASS — candidate verification exit 0\n- batch-prefix: PASS — batch prefix stayed unchanged during admission\n- source-integrity: PASS — HEAD, tracked tree and index SHA256 stayed unchanged\n",
            "a".repeat(32),
            &patch[..16],
            &base[..7]
        );
        let write_admission = |body: &[u8]| {
            crate::native_results::tests::write(&repo.0, &admission_path, body);
        };
        write_admission(admission_body.as_bytes());
        let rows = vec![
            json!({"schema":1,"event_id":ADMIT_ID,"ts":"2026-01-01T00:00:01Z","kind":"patch-admit","exit":0,
                "operation_id":ADMIT_ATTEMPT,"artifact":admission_path,"artifact_sha256":crate::digest(admission_body.as_bytes()),
                "patch_sha256":patch,"patch_external":{"name":file,"owned":false,"sha256":patch},
                "base":base,"verification":"command","verify_exit":0}),
            json!({"schema":1,"event_id":LAND_EVENT_ID,"ts":"2026-01-01T00:00:02Z","kind":"patch-land","exit":0,
                "landing_id":LAND_ID,"patch":frozen,"patch_sha256":patch,
                "task_id":TASK,"plan_id":task["plan_id"],"base":base}),
        ];
        let intent = json!({"schema":1,"ts":"2026-01-01T00:00:01Z","landing_id":LAND_ID,"event":"intent",
            "patch":done["patch"],"patch_sha":patch,"base_sha":base,"task":TASK,"lease":task["lease_id"],
            "approval":"","approval_version":"","worktree":repo.0,"plan_id":task["plan_id"]});
        let mut complete = intent.clone();
        complete["event"] = "complete".into();
        complete["ts"] = "2026-01-01T00:00:02Z".into();
        let mut landings = vec![intent, complete];
        stamp_plan(&done, &mut landings);
        let stored_done = done;
        let done = list_view(&stored_done);
        let ledger = |landings: &[Value]| {
            // A string row is written raw so a malformed receipt line is expressible.
            landings
                .iter()
                .flat_map(|v| {
                    let line = v
                        .as_str()
                        .map_or_else(|| serde_json::to_vec(v).unwrap(), |v| v.as_bytes().to_vec());
                    [line, b"\n".to_vec()]
                })
                .flatten()
                .collect::<Vec<_>>()
        };
        let view_raw = |operation: &Value, task: &Value, rows: &[Value], raw: &[u8]| {
            index(&repo.0, rows);
            crate::native_results::tests::write(&repo.0, ".oms/landings.jsonl", raw);
            let request = ResultsRequest {
                task_id: Some(TASK.into()),
                ..Default::default()
            };
            typed_view(
                &repo.0,
                request,
                vec![operation.clone()],
                vec![task.clone()],
            )["rows"][0]
                .clone()
        };
        let view = |operation: &Value, task: &Value, rows: &[Value], landings: &[Value]| {
            view_raw(operation, task, rows, &ledger(landings))
        };
        type Mutation = fn(&mut Value, &mut Vec<Value>, &mut Vec<Value>);
        let verified: [(&str, Value, Mutation); 5] = [
            ("normal", json!(LAND_EVENT_ID), |_, _, _| {}),
            ("string verify exit", json!(LAND_EVENT_ID), |_, r, _| {
                r[0]["verify_exit"] = "0".into()
            }),
            ("recovered without index row", Value::Null, |_, r, l| {
                r.truncate(1);
                l[1]["reason"] = "recovered".into();
            }),
            (
                "competing failed admission",
                json!(LAND_EVENT_ID),
                |_, r, _| {
                    let mut other = r[0].clone();
                    other["event_id"] = "art_other".into();
                    other["patch_external"]["name"] = "other.patch".into();
                    other["verify_exit"] = 1.into();
                    r.insert(0, other);
                },
            ),
            (
                "panel acceptance through patch-land",
                json!(LAND_EVENT_ID),
                |t, _, _| t["panel_accept"] = json!({"task_id":TASK}),
            ),
        ];
        for (case, land, mutate) in verified {
            let (mut task, mut rows, mut landings) =
                (stored_done.clone(), rows.clone(), landings.clone());
            mutate(&mut task, &mut rows, &mut landings);
            stamp_plan(&task, &mut landings);
            let task = list_view(&task);
            let row = view(&operation, &task, &rows, &landings);
            let entry = &row["native_assignment"];
            assert_eq!(entry["report"]["artifact_sha256"], artifact.as_str());
            assert_eq!(entry["verification"], "verified", "{case}: {entry}");
            assert_eq!(entry["acceptance"], "accepted", "{case}");
            assert!(entry.get("verification_issue").is_none(), "{case}");
            assert_eq!(
                entry["landing"],
                json!({"source":"canonical-landing","landing_id":LAND_ID,"plan_state":"done","task_id":TASK,
                    "lease_id":task["lease_id"],"artifact_sha256":artifact,"patch_sha256":patch,"landing_base":base,
                    "assignment_base":"c".repeat(40),"verification":"command","verify_exit":0,
                    "admission_event_id":ADMIT_ID,"landing_event_id":land}),
                "{case}"
            );
            assert_eq!(
                row["stages"]["verify"],
                json!({"state":"passed","source":"canonical-landing","attempt_id":null,"exit":0,"landing_id":LAND_ID}),
                "{case}"
            );
            assert_eq!(entry["consumption"], "unconfirmed");
            assert_eq!(entry["child_cleanup"], "unsupported");
            assert_eq!(entry["next_action"]["kind"], "retire");
            assert_eq!(row["acceptance"], false);
            assert_eq!(row["outcome"], Value::Null);
        }
        let other_lease = format!("lease_{}", "e".repeat(32));
        let other_plan = format!("plan_{}", "c".repeat(32));
        type Unverified = fn(&mut Value, &mut Vec<Value>, &mut Vec<Value>, &str, &str);
        let cases: &[(&str, &str, Unverified)] = &[
            ("bare done", LANDING_NO_RECEIPT, |_, r, l, _, _| {
                r.clear();
                l.clear();
            }),
            ("cancelled", LANDING_NOT_DONE, |t, _, _, _, _| {
                t["state"] = "cancelled".into()
            }),
            (
                "unverified completion",
                LANDING_NOT_DONE,
                |t, _, _, _, _| t["completion_verified"] = false.into(),
            ),
            ("stale Plan contract", LANDING_NOT_DONE, |t, _, _, _, _| {
                t["contract_stale"] = true.into()
            }),
            ("revised artifact", LANDING_REVIEW, |t, _, _, _, _| {
                t["review_evidence"]["artifact"]["sha256"] = "e".repeat(64).into()
            }),
            ("reviewed patch", LANDING_REVIEW, |t, _, _, _, _| {
                t["review_evidence"]["patch"]["sha256"] = "f".repeat(64).into()
            }),
            ("artifact path changed", LANDING_REVIEW, |t, _, _, _, _| {
                t["artifact"] = ".oms/artifacts/unrelated.json".into()
            }),
            (
                "reviewed patch path changed",
                LANDING_REVIEW,
                |t, _, _, _, _| {
                    t["review_evidence"]["patch"]["path"] = ".oms/artifacts/unrelated.patch".into()
                },
            ),
            ("missing task stamp", LANDING_STAMP, |t, _, _, _, _| {
                t.as_object_mut().unwrap().remove("task_sha256");
            }),
            ("wrong task stamp", LANDING_STAMP, |t, _, _, _, _| {
                t["task_sha256"] = "e".repeat(64).into();
            }),
            (
                "unknown stored field changed",
                LANDING_STAMP,
                |t, _, _, _, _| {
                    t["fixture_extension"] = json!({"keep": []});
                },
            ),
            ("re-claimed lease", LANDING_TASK, |t, _, _, lease, _| {
                t["lease_id"] = lease.into();
                t["review_lease_id"] = lease.into();
                t["review_evidence"]["lease_id"] = lease.into();
            }),
            ("review lease", LANDING_REVIEW, |t, _, _, lease, _| {
                t["review_lease_id"] = lease.into()
            }),
            (
                "malformed receipts",
                LANDING_UNAVAILABLE,
                |_, _, l, _, _| l.push("{".into()),
            ),
            // A matching patch-land receipt never stands in for a commit landing.
            ("managed landed commit", LANDING_COMMIT, |t, _, _, _, _| {
                t["landing"] =
                    json!({"kind":"commit","sha":"a".repeat(40),"receipt_sha256":"b".repeat(64)});
            }),
            (
                "panel acceptance without receipt",
                LANDING_COMMIT,
                |t, _, l, _, _| {
                    t["patch"] = ".oms/artifacts/native-land.patch".into();
                    t["panel_accept"] = json!({"task_id":TASK});
                    l.clear();
                },
            ),
            ("task landing file", LANDING_NO_RECEIPT, |t, _, _, _, _| {
                t["patch"] = ".oms/landing-patches/land-2.patch".into()
            }),
            (
                "index-only nonterminal",
                LANDING_NO_RECEIPT,
                |_, _, l, _, _| l.truncate(1),
            ),
            ("abandoned landing", LANDING_NO_RECEIPT, |_, _, l, _, _| {
                let mut abandoned = l[1].clone();
                abandoned["event"] = "abandoned".into();
                l.push(abandoned);
            }),
            ("duplicate intent", LANDING_NO_RECEIPT, |_, _, l, _, _| {
                l.push(l[0].clone())
            }),
            ("duplicate terminal", LANDING_NO_RECEIPT, |_, _, l, _, _| {
                l.push(l[1].clone())
            }),
            ("intent schema", LANDING_STAMP, |_, _, l, _, _| {
                l[0]["schema"] = 2.into();
                stamp_receipt(&mut l[0]);
            }),
            ("terminal schema", LANDING_STAMP, |_, _, l, _, _| {
                l[1]["schema"] = Value::Null;
                stamp_receipt(&mut l[1]);
            }),
            ("forged agreeing stamps", LANDING_STAMP, |_, _, l, _, _| {
                for row in l {
                    row["receipt_sha"] = "e".repeat(64).into();
                }
            }),
            ("null terminal stamp", LANDING_STAMP, |_, _, l, _, _| {
                l[1]["receipt_sha"] = Value::Null;
            }),
            ("missing intent stamp", LANDING_STAMP, |_, _, l, _, _| {
                l[0].as_object_mut().unwrap().remove("receipt_sha");
            }),
            ("wrong Plan review stamp", LANDING_STAMP, |_, _, l, _, _| {
                for row in l {
                    row["plan_receipt_sha"] = "e".repeat(64).into();
                    stamp_receipt(row);
                }
            }),
            ("wrong Plan done stamp", LANDING_STAMP, |_, _, l, _, _| {
                for row in l {
                    row["plan_done_receipt_sha"] = "e".repeat(64).into();
                    stamp_receipt(row);
                }
            }),
            ("null Plan done stamp", LANDING_STAMP, |_, _, l, _, _| {
                for row in l {
                    row["plan_done_receipt_sha"] = Value::Null;
                    stamp_receipt(row);
                }
            }),
            ("receipt task", LANDING_MISMATCH, |_, _, l, _, _| {
                l.iter_mut().for_each(|v| v["task"] = "task-other".into())
            }),
            ("receipt lease", LANDING_MISMATCH, |_, _, l, lease, _| {
                l.iter_mut().for_each(|v| v["lease"] = lease.into())
            }),
            ("receipt plan", LANDING_MISMATCH, |_, _, l, _, plan| {
                l.iter_mut().for_each(|v| v["plan_id"] = plan.into())
            }),
            ("receipt patch digest", LANDING_MISMATCH, |_, _, l, _, _| {
                l.iter_mut()
                    .for_each(|v| v["patch_sha"] = "f".repeat(64).into())
            }),
            (
                "completion differs from intent",
                LANDING_MISMATCH,
                |_, _, l, _, _| l[1]["base_sha"] = "e".repeat(40).into(),
            ),
            ("task patch string", LANDING_MISMATCH, |t, _, _, _, _| {
                t["patch"] = format!(".oms/landing-patches/{LAND_ID}.patch").into()
            }),
            ("landed patch", LANDING_CONFLICT, |_, r, _, _, _| {
                r[1]["patch_sha256"] = "f".repeat(64).into()
            }),
            ("land index schema", LANDING_CONFLICT, |_, r, _, _, _| {
                r[1]["schema"] = 2.into()
            }),
            ("duplicate land index", LANDING_CONFLICT, |_, r, _, _, _| {
                r.push(r[1].clone())
            }),
            (
                "land event reused elsewhere",
                LANDING_CONFLICT,
                |_, r, _, _, _| {
                    let mut other = r[1].clone();
                    other["landing_id"] = "land-other".into();
                    r.push(other);
                },
            ),
            ("other task", LANDING_CONFLICT, |_, r, _, _, _| {
                r[1]["task_id"] = "task-other".into()
            }),
            ("other plan", LANDING_CONFLICT, |_, r, _, _, plan| {
                r[1]["plan_id"] = plan.into()
            }),
            ("row landing file", LANDING_CONFLICT, |_, r, _, _, _| {
                r[1]["patch"] = ".oms/landing-patches/land-2.patch".into()
            }),
            ("verify exit", LANDING_ADMISSION, |_, r, _, _, _| {
                r[0]["verify_exit"] = 1.into()
            }),
            ("skipped verifier", LANDING_ADMISSION, |_, r, _, _, _| {
                r[0]["verification"] = "skipped".into();
                r[0]["verify_exit"] = Value::Null;
            }),
            ("admission failed", LANDING_ADMISSION, |_, r, _, _, _| {
                r[0]["exit"] = 1.into()
            }),
            ("admission base", LANDING_ADMISSION, |_, r, _, _, _| {
                r[0]["base"] = "e".repeat(40).into()
            }),
            ("admission schema", LANDING_ADMISSION, |_, r, _, _, _| {
                r[0]["schema"] = 2.into()
            }),
            (
                "unbound admission digest",
                LANDING_ADMISSION,
                |_, r, _, _, _| r[0]["patch_external"]["sha256"] = "e".repeat(64).into(),
            ),
            (
                "another task's admission",
                LANDING_ADMISSION,
                |_, r, _, _, _| r[0]["task_id"] = "task-other".into(),
            ),
            (
                "conflicting named admission",
                LANDING_ADMISSION,
                |_, r, _, _, _| {
                    let mut other = r[0].clone();
                    other["base"] = "e".repeat(40).into();
                    r.push(other);
                },
            ),
            (
                "duplicate named admission",
                LANDING_ADMISSION,
                |_, r, _, _, _| r.insert(1, r[0].clone()),
            ),
            (
                "admission event reused under another file",
                LANDING_ADMISSION,
                |_, r, _, _, _| {
                    let mut other = r[0].clone();
                    other["patch_external"]["name"] = "other.patch".into();
                    other["artifact"] = ".oms/artifacts/admit/other.md".into();
                    r.push(other);
                },
            ),
            (
                "admission event reused by another kind",
                LANDING_ADMISSION,
                |_, r, _, _, _| {
                    r.push(json!({"schema":1,"kind":"peer-ask","event_id":ADMIT_ID}));
                },
            ),
            (
                "missing admission report",
                LANDING_ADMISSION,
                |_, r, _, _, _| {
                    r[0]["artifact"] = ".oms/artifacts/admit/unavailable.md".into();
                },
            ),
        ];
        let unverified = |row: &Value, case: &str, issue: &str| {
            let entry = &row["native_assignment"];
            assert_eq!(entry["report"]["status"], "reported", "{case}");
            assert_eq!(entry["verification"], "unverified", "{case}: {entry}");
            assert_eq!(entry["verification_issue"], issue, "{case}");
            assert_eq!(entry["acceptance"], "pending", "{case}");
            assert!(entry.get("landing").is_none(), "{case}");
            assert_eq!(row["stages"]["verify"]["state"], "not_run", "{case}");
        };
        for &(case, issue, mutate) in cases {
            let (mut task, mut rows, mut landings) = (done.clone(), rows.clone(), landings.clone());
            mutate(
                &mut task,
                &mut rows,
                &mut landings,
                &other_lease,
                &other_plan,
            );
            unverified(&view(&operation, &task, &rows, &landings), case, issue);
        }
        let complete_without_lf = ledger(&landings);
        let row = view_raw(
            &operation,
            &done,
            &rows,
            complete_without_lf.strip_suffix(b"\n").unwrap(),
        );
        unverified(&row, "valid JSON without terminal LF", LANDING_UNAVAILABLE);
        write_admission(b"corrupted after index");
        let row = view(&operation, &done, &rows, &landings);
        unverified(
            &row,
            "indexed admission report was corrupted",
            LANDING_ADMISSION,
        );

        for (case, body) in [
            (
                "rejected admission report",
                admission_body.replacen("ADMIT", "REJECT", 1),
            ),
            (
                "different capture file",
                admission_body.replacen(&file, "other.patch", 1),
            ),
            (
                "different verified patch",
                admission_body.replacen(&patch[..16], &"e".repeat(16), 1),
            ),
            (
                "different checked base",
                admission_body.replacen(&base[..7], &"e".repeat(7), 1),
            ),
            (
                "different verification mode",
                admission_body.replacen("verification: command", "verification: skipped", 1),
            ),
            (
                "different verifier",
                admission_body.replacen(&verify_sha, &crate::digest(b"true"), 1),
            ),
            (
                "missing verifier field",
                admission_body.replacen(&format!("- verify_sha256: {verify_sha}\n"), "", 1),
            ),
            (
                "duplicate verifier field",
                format!("{admission_body}- verify_sha256: {verify_sha}\n"),
            ),
            (
                "missing mandatory scope gate",
                admission_body.replacen("- scope: PASS — changed paths obey the declared scope and structural floor\n", "",1),
            ),
            (
                "misordered mandatory policy gates",
                admission_body.replace("- scope:", "-swap:").replace("- syntax:", "- scope:").replace("-swap:", "- syntax:"),
            ),
            (
                "missing final batch validation",
                admission_body.replacen("- batch-prefix: PASS — batch prefix stayed unchanged during admission\n", "",1),
            ),
            (
                "missing verification gate",
                admission_body.replacen("- verify: PASS — candidate verification exit 0\n", "", 1),
            ),
            (
                "failed verification gate",
                admission_body.replacen("verify: PASS", "verify: FAIL", 1),
            ),
            (
                "failed non-verifier gate",
                admission_body.replacen("apply: PASS", "apply: FAIL", 1),
            ),
            (
                "duplicate verifier gate",
                admission_body.replacen(
                    "- verify: PASS — candidate verification exit 0\n",
                    "- verify: PASS — candidate verification exit 0\n- verify: PASS — candidate verification exit 0\n",
                    1,
                ),
            ),
            (
                "incomplete ladder",
                admission_body
                    .split_once("- source-integrity:")
                    .unwrap()
                    .0
                    .to_owned(),
            ),
            (
                "missing report newline",
                admission_body.strip_suffix('\n').unwrap().to_owned(),
            ),
            (
                "duplicate report header",
                format!("{admission_body}# Patch admission: ADMIT\n"),
            ),
        ] {
            write_admission(body.as_bytes());
            let mut alternate_rows = rows.clone();
            alternate_rows[0]["artifact_sha256"] = crate::digest(body.as_bytes()).into();
            let row = view(&operation, &done, &alternate_rows, &landings);
            unverified(&row, case, LANDING_ADMISSION);
        }
        let optional = admission_body
            .replace("- verify: PASS", "- batch-prefix: PASS — earlier task task-A verification exit 0\n- verify: PASS")
            .replace("- batch-prefix: PASS — batch prefix stayed", "- base-floor: PASS — unchanged baseline verification exit 0\n- regression: PASS — base exit 1, candidate exit 0\n- batch-prefix: PASS — batch prefix stayed");
        write_admission(optional.as_bytes());
        let mut optional_rows = rows.clone();
        optional_rows[0]["artifact_sha256"] = crate::digest(optional.as_bytes()).into();
        assert_eq!(
            view(&operation, &done, &optional_rows, &landings)["native_assignment"]["acceptance"],
            "accepted"
        );
        let with_stdout = format!(
            "{admission_body}\n## Changed files\n\n- src/value.txt\n\n## Verify output (tail)\n\n```\n# Patch admission: REJECT\n- patch: sample\n- verify_sha256: sample\n- verify: FAIL — sample log text\n```\n"
        );
        write_admission(with_stdout.as_bytes());
        let mut stdout_rows = rows.clone();
        stdout_rows[0]["artifact_sha256"] = crate::digest(with_stdout.as_bytes()).into();
        let row = view(&operation, &done, &stdout_rows, &landings);
        assert_eq!(row["native_assignment"]["verification"], "verified");
        assert_eq!(row["native_assignment"]["acceptance"], "accepted");
        write_admission(admission_body.as_bytes());

        let mut changed_task = stored_done.clone();
        changed_task["fixture_extension"] = json!({"keep": ["new durable content"]});
        let row = view(&operation, &list_view(&changed_task), &rows, &landings);
        unverified(&row, "restamped different stored task", LANDING_STAMP);
        // A passing admission under another capture name never stands in for
        // this landing's own failed admission.
        let mut competing_rows = rows.clone();
        competing_rows[0]["verify_exit"] = 1.into();
        let mut other = rows[0].clone();
        other["event_id"] = "art_other".into();
        other["patch_external"]["name"] = "other.patch".into();
        competing_rows.push(other);
        let row = view(&operation, &done, &competing_rows, &landings);
        unverified(&row, "competing passing admission", LANDING_ADMISSION);
        let mut pending = operation.clone();
        pending["refs"]["native_resolution"] = "pending".into();
        pending["refs"]
            .as_object_mut()
            .unwrap()
            .remove("native_resolution_result_sha256");
        let mut review = task.clone();
        review["state"] = "review".into();
        let row = view(&pending, &review, &rows, &landings);
        assert_eq!(row["native_assignment"]["verification"], "unverified");
        assert!(row["native_assignment"].get("verification_issue").is_none());
        let (findings, _) = retain("native-findings", None);
        let mut task = done.clone();
        task["review_evidence"]["artifact"]["sha256"] =
            findings["refs"]["native_result_sha256"].clone();
        let row = view(&findings, &task, &rows, &landings);
        assert!(row["native_assignment"]["report"]["patch"].is_null());
        unverified(&row, "report only", LANDING_REPORT_ONLY);
    }

    #[test]
    fn native_assignment_result_reports_latest_transport_only() {
        let repo = crate::git::Scratch::new().unwrap();
        let unsent = "review unsent native assignment intent";
        let awaiting = "await native assignment result evidence";
        let reconcile = "inspect and reconcile unconfirmed native send before any retry";
        for (recorded, transport, label, next) in [
            (json!("intent"), "intent", "Intent recorded", unsent),
            (
                json!("sending"),
                "sending",
                "Submission unconfirmed",
                reconcile,
            ),
            (json!("submitted"), "submitted", "Submitted", awaiting),
            (
                json!("unknown"),
                "unknown",
                "Submission unconfirmed",
                reconcile,
            ),
            (
                json!("consumed"),
                "unknown",
                "Submission unconfirmed",
                reconcile,
            ),
            (json!(7), "unknown", "Submission unconfirmed", reconcile),
            (Value::Null, "unknown", "Submission unconfirmed", reconcile),
        ] {
            let mut newer_schema = native("native-v2", TASK, "submitted".into());
            newer_schema["refs"]["native_assignment_schema"] = "2".into();
            let attempts = vec![
                native("native-old", TASK, "submitted".into()),
                native("native-new", TASK, recorded.clone()),
                newer_schema,
            ];
            let row = &task_view(&repo.0, Some(TASK), attempts)["rows"][0];
            let issue = (transport == "unknown" && recorded != "unknown")
                .then_some("invalid transport state");
            let mut expected = json!({"attempt_id": "native-new", "transport": transport,
                "transport_label": label, "process_state": "working",
                "consumption": "unconfirmed", "acceptance": "pending"});
            if let Some(issue) = issue {
                expected["transport_issue"] = issue.into();
            }
            assert_eq!(row["native_assignment"], expected, "{recorded}");
            assert_eq!(row["outcome"], Value::Null);
            assert_eq!(row["representative_state"], "pending");
            assert_eq!(row["next_action"], next, "{recorded}");
        }
        // An independent terminal failure keeps its own state and action.
        let mut failed = native("native-new", TASK, "unknown".into());
        failed["state"] = "failed".into();
        let row = &task_view(&repo.0, Some(TASK), vec![failed])["rows"][0];
        assert_eq!(row["representative_state"], "failed");
        assert_eq!(row["next_action"], "inspect failure and retry");
        // Without a native assignment the undecided task still awaits Main.
        let row = &task_view(
            &repo.0,
            Some(TASK),
            vec![worker("call-x", "read", "working")],
        )["rows"][0];
        assert_eq!(row["native_assignment"], Value::Null);
        assert_eq!(row["next_action"], "record main decision");
    }

    #[test]
    fn native_assignment_result_never_confirms_consumption_from_bound_evidence() {
        let repo = crate::git::Scratch::new().unwrap();
        index(
            &repo.0,
            &[
                json!({"schema": 1, "kind": "note", "ts": "2026-01-01T00:00:00Z",
                "task_id": TASK, "attempt_id": "native-a"}),
            ],
        );
        for transport in ["intent", "submitted"] {
            let mut child = worker("call-child", "read", "working");
            child["parent_attempt_id"] = "native-a".into();
            let attempts = vec![native("native-a", TASK, transport.into()), child];
            let entry = &task_view(&repo.0, Some(TASK), attempts)["rows"][0]["native_assignment"];
            assert_eq!(entry["attempt_id"], "native-a");
            assert_eq!(entry["transport"], transport);
            assert_eq!(entry["consumption"], "unconfirmed", "{entry}");
            assert_eq!(entry["acceptance"], "pending");
        }
    }

    #[test]
    fn native_assignment_result_mirrors_finalized_decision_not_transport() {
        for outcome in ["accepted", "rejected"] {
            let repo = crate::git::Scratch::new().unwrap();
            let revision = "4".repeat(24);
            let summary = "Reviewed native assignment";
            let body = serde_json::to_vec(&json!({
                "schema": 1, "kind": "oms-panel-result", "task_id": TASK, "revision": revision,
                "summary": summary, "summary_sha256": crate::digest(summary.as_bytes()),
                "outcome": outcome, "main_attempt_id": MAIN
            }))
            .unwrap();
            let artifact = format!(".oms/artifacts/panel-results/result-{TASK}-{revision}.json");
            Store::open(&repo.0)
                .unwrap()
                .lock_at(Path::new("lock"), Duration::from_secs(3))
                .unwrap()
                .write(Path::new(&artifact), &body, false, MAX_RESULT)
                .unwrap();
            index(
                &repo.0,
                &[
                    json!({"schema": 1, "kind": "panel-result", "ts": "2026-01-01T00:00:00Z",
                    "task_id": TASK, "attempt_id": MAIN, "artifact": artifact,
                    "artifact_sha256": crate::digest(&body)}),
                ],
            );
            let view = task_view(
                &repo.0,
                Some(TASK),
                vec![native("native-a", TASK, "submitted".into())],
            );
            let row = &view["rows"][0];
            assert_eq!(row["outcome"], outcome, "{row}");
            assert_eq!(
                row["representative_state"],
                format!("main_decision {outcome}")
            );
            assert_eq!(row["next_action"], "none");
            assert_eq!(row["stages"]["main_decision"]["state"], outcome);
            let entry = &row["native_assignment"];
            assert_eq!(entry["acceptance"], outcome);
            assert_eq!(entry["transport"], "submitted");
            assert_eq!(entry["consumption"], "unconfirmed");
            // A taskless attempt adopted through main_attempt_id is not this task's.
            let mut adopted = native("native-adopted", TASK, "submitted".into());
            adopted["task_id"] = Value::Null;
            let row = &task_view(&repo.0, Some(TASK), vec![adopted])["rows"][0];
            assert_eq!(row["outcome"], outcome);
            assert_eq!(row["native_assignment"], Value::Null, "{row}");
        }
    }

    #[test]
    fn native_assignment_result_leaves_other_tasks_and_list_view_unchanged() {
        let repo = crate::git::Scratch::new().unwrap();
        let other = "task-other";
        let mut unrelated = worker(WORKER, "read", "working");
        unrelated["task_id"] = other.into();
        let attempts = vec![native("native-a", TASK, "submitted".into()), unrelated];
        let list = task_view(&repo.0, None, attempts.clone());
        let rows = array(&list["rows"]);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|v| v.get("native_assignment").is_none()));
        assert_eq!(
            crate::digest(&serde_json::to_vec(&list).unwrap()),
            "a3f4fc67a2a12a7e3002612dc60a492e790e898c1aac846f5f225c13090ba6a7"
        );
        for task in [TASK, other] {
            let mut row = task_view(&repo.0, Some(task), attempts.clone())["rows"][0].clone();
            let native = row.as_object_mut().unwrap().remove("native_assignment");
            assert_eq!(native.unwrap().is_null(), task == other);
            let mut expected = rows.iter().find(|v| v["task_id"] == task).unwrap().clone();
            if task == TASK {
                // Only the undecided task's next step follows its submitted input.
                assert_eq!(expected["next_action"], "record main decision");
                expected["next_action"] = "await native assignment result evidence".into();
            }
            assert_eq!(row, expected);
        }
    }
}
