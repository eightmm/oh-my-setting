//! Shared selection and authority fences. Repository projections grant no scope.
use crate::value::{array, text};
use crate::{Error, Result, Services, Store, Value, require};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

#[cfg(not(test))]
use crate::salvage::verified_empty;
#[cfg(test)]
use tests::verified_empty;

pub(crate) fn scopes<S: Services + ?Sized>(
    repo: &Path,
    worker: &Value,
    service: &S,
    stop: &AtomicBool,
) -> Result<Vec<String>> {
    let ident = text(&worker["refs"], "panel_room_id");
    let member = text(&worker["refs"], "panel_room_participant");
    crate::identifier(&ident)?;
    crate::identifier(&member)?;
    let room = crate::services::query(
        service,
        crate::NativeCommand::Room,
        repo,
        &["show", "--id", &ident, "--json"],
        stop,
    )?;
    let declaration = array(&room["participants"])
        .iter()
        .find(|v| v["participant"] == member)
        .ok_or_else(|| Error::new("worker scope declaration unavailable"))?;
    let values = array(&declaration["owns"])
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::new("malformed worker scope"))
        })
        .collect::<Result<Vec<_>>>()?;
    oms_command_room::declared_scopes("worker", &values).map_err(Error::new)?;
    Ok(values)
}

pub(crate) fn lineage<S: Services + ?Sized>(
    repo: &Path,
    attempts: &[Value],
    main_id: &str,
    service: &S,
    stop: &AtomicBool,
    dead: bool,
) -> Result<BTreeSet<String>> {
    let main = attempts
        .iter()
        .find(|v| v["attempt_id"] == main_id)
        .ok_or_else(|| Error::new("owning main absent"))?;
    let refs = &main["refs"];
    if refs.get("panel_room_participant").is_none() {
        // Native Main startup records the room on the attempt and joins as
        // the attempt ID. Only current Room membership proves that binding.
        let room_id = text(refs, "panel_room_id");
        let provider = text(main, "provider");
        crate::identifier(main_id)?;
        crate::identifier(&room_id)?;
        crate::identifier(&provider)?;
        require(
            !dead
                && main["tool"] == "panel-main"
                && main["terminal"] == false
                && crate::state::LIVE_STATES.contains(&text(main, "state").as_str())
                && refs["panel_role"] == "main"
                && refs
                    .get("panel_owner")
                    .is_none_or(|owner| owner == &provider)
                && attempts
                    .iter()
                    .filter(|v| {
                        v["attempt_id"] == main_id
                            || ((v["tool"] == "panel-main" || v["refs"]["panel_role"] == "main")
                                && v["terminal"] != true
                                && v["refs"]["panel_room_participant"] == main_id)
                    })
                    .count()
                    == 1,
            "native main lineage is unconfirmed",
        )?;
        let room = crate::services::query(
            service,
            crate::NativeCommand::Room,
            repo,
            &["show", "--id", &room_id, "--exact", "--json"],
            stop,
        )?;
        let mut mains = array(&room["participants"]).iter().filter(|v| {
            v["participant"] == main_id || (v["joined"] == true && v["role"] == "main")
        });
        require(
            room["id"] == room_id
                && room["closed"] == false
                && room["successor"].is_null()
                && mains.next().is_some_and(|v| {
                    v["participant"] == main_id
                        && v["joined"] == true
                        && v["role"] == "main"
                        && v["provider"] == provider
                        && (v["parent"].is_null() || v["parent"] == "")
                })
                && mains.next().is_none(),
            "native main Room membership is unconfirmed",
        )?;
        return Ok(BTreeSet::from([main_id.to_owned()]));
    }
    let member = text(refs, "panel_room_participant");
    crate::identifier(&member)?;
    let history = attempts
        .iter()
        .filter(|v| {
            (v["tool"] == "panel-main" || v["refs"]["panel_role"] == "main")
                && v["refs"]["panel_room_participant"] == member
        })
        .collect::<Vec<_>>();
    let mut ids = BTreeSet::new();
    require(
        main["tool"] == "panel-main"
            && main["terminal"].as_bool() == Some(dead)
            && history.iter().filter(|v| v["terminal"] == false).count() <= usize::from(!dead),
        "main lineage is unconfirmed",
    )?;
    let mut anchors = BTreeMap::new();
    if history.iter().any(|v| v["provider"] != main["provider"]) {
        let mut provider = Value::Null;
        let rows = service.room_history(repo, &text(&main["refs"], "panel_room_id"), stop)?;
        for row in rows {
            let event = &row["room_event"];
            if event["participant"] != member {
                continue;
            }
            if matches!(event["kind"].as_str(), Some("join" | "main-resume"))
                && event["role"] == "main"
            {
                provider = event["provider"].clone();
            } else if event["kind"] == "main-swap" {
                require(provider.is_string(), "main swap lacks its join anchor")?;
                anchors.insert(text(event, "attempt"), provider);
                provider = event["provider"].clone();
            }
        }
        require(
            provider == main["provider"],
            "current main does not match room swap head",
        )?;
    }
    for row in history {
        let ident = text(row, "attempt_id");
        crate::identifier(&ident)?;
        let terminal = crate::state::TERMINAL_STATES.contains(&text(row, "state").as_str());
        require(
            ids.insert(ident.clone())
                && row["tool"] == "panel-main"
                && row["refs"]["panel_role"] == "main"
                && row["refs"]["panel_owner"]
                    .as_str()
                    .unwrap_or_else(|| row["provider"].as_str().unwrap_or_default())
                    == text(row, "provider")
                && row["terminal"].as_bool() == Some(terminal)
                && (terminal || crate::state::LIVE_STATES.contains(&text(row, "state").as_str())),
            "malformed main lineage",
        )?;
        if row["provider"] != main["provider"] {
            require(
                anchors.get(&ident) == Some(&row["provider"])
                    && terminal
                    && row["state"] == "abandoned"
                    && row["reason_code"] == "main_swapped",
                "foreign main lacks an authenticated room swap",
            )?;
        }
        if terminal {
            require(
                service.host_absent(repo, row)?,
                "previous main host absence is unproven",
            )?;
            crate::release::prove_native_absent(row)?;
        }
    }
    Ok(ids)
}

pub(crate) fn continues(workers: &[Value], start: usize, end: usize) -> bool {
    if start >= end
        || end >= workers.len()
        || workers[start]["task_id"].as_str().is_none_or(str::is_empty)
        || workers[start]["task_id"] != workers[end]["task_id"]
    {
        return false;
    }
    let mut cursor = end;
    while cursor > start {
        let previous = text(&workers[cursor]["refs"], "panel_continues");
        let Some(index) = (start..cursor).rev().find(|i| {
            workers[*i]["attempt_id"] == previous
                && workers[*i]["task_id"] == workers[start]["task_id"]
        }) else {
            return false;
        };
        cursor = index;
    }
    cursor == start
}

pub(crate) fn swap_parents<S: Services + ?Sized>(
    repo: &Path,
    attempts: &[Value],
    main_id: &str,
    service: &S,
    stop: &AtomicBool,
) -> Result<BTreeSet<String>> {
    let eligible = lineage(repo, attempts, main_id, service, stop, false)?;
    if eligible.len() == 1 {
        return Ok(eligible);
    }
    let main = attempts
        .iter()
        .find(|v| v["attempt_id"] == main_id)
        .unwrap();
    let rows = service.room_history(repo, &text(&main["refs"], "panel_room_id"), stop)?;
    let member = text(&main["refs"], "panel_room_participant");
    let mut provider = Value::Null;
    let mut anchors = BTreeMap::new();
    for row in &rows {
        let event = &row["room_event"];
        if event["participant"] != member {
            continue;
        }
        if matches!(event["kind"].as_str(), Some("join" | "main-resume")) && event["role"] == "main"
        {
            provider = event["provider"].clone();
        }
        if event["kind"] == "main-swap" {
            require(
                provider.is_string(),
                "main swap lacks its original provider",
            )?;
            anchors.insert(text(event, "attempt"), provider);
            provider = event["provider"].clone();
        }
    }
    require(
        provider == main["provider"],
        "main provider differs from canonical room swap head",
    )?;
    let mut parents = BTreeSet::from([main_id.to_owned()]);
    for row in attempts
        .iter()
        .filter(|v| eligible.contains(&text(v, "attempt_id")) && v["attempt_id"] != main_id)
    {
        if anchors.get(&text(row, "attempt_id")) == Some(&row["provider"])
            && row["state"] == "abandoned"
            && row["reason_code"] == "main_swapped"
            && (row["refs"]["panel_room_id"] == main["refs"]["panel_room_id"]
                || rows
                    .iter()
                    .any(|r| r["thread"] == row["refs"]["panel_room_id"]))
        {
            parents.insert(text(row, "attempt_id"));
        }
    }
    Ok(parents)
}

pub(crate) struct Selection {
    pub workers: Vec<Value>,
    pub superseded: Vec<Value>,
}
/// `lineage_attempts` are the raw rows supersession ownership is proven from;
/// `launch_attempts` may carry the proven native Main's projected participant
/// binding, which only the stopped-launch proof may see.
#[allow(clippy::too_many_arguments)]
pub(crate) fn select<S: Services + ?Sized>(
    repo: &Path,
    mut workers: Vec<Value>,
    lineage_attempts: &[Value],
    launch_attempts: &[Value],
    rows: &[Value],
    main: Option<&str>,
    service: &S,
    stop: &AtomicBool,
) -> Result<Selection> {
    workers.sort_by_key(|v| (text(v, "created_at"), text(v, "attempt_id")));
    let clean = rows
        .iter()
        .filter(|v| {
            v["kind"] == "delegate"
                && v["exit"] == 0
                && v["patch"].is_string()
                && v["patch_sha256"]
                    .as_str()
                    .is_some_and(|v| crate::hex(v, 64))
        })
        .map(|v| text(v, "attempt_id"))
        .collect::<BTreeSet<_>>();
    let mut selected = Vec::new();
    let mut superseded = Vec::new();
    for (index, worker) in workers.iter().enumerate() {
        let landed = admission(rows, worker).is_some();
        let mut replacement = None;
        if !landed {
            replacement = (index + 1..workers.len())
                .find(|end| continues(&workers, index, *end))
                .map(|end| (end, "continued".to_owned()));
        }
        if replacement.is_none()
            && !landed
            && worker["terminal"] == true
            && ["failed", "timed_out", "cancelled", "abandoned"]
                .contains(&text(worker, "state").as_str())
        {
            for end in index + 1..workers.len() {
                let later = &workers[end];
                let reached = (end..workers.len()).any(|last| {
                    clean.contains(&text(&workers[last], "attempt_id"))
                        && (end == last || continues(&workers, end, last))
                });
                if !(admission(rows, later).is_some() || reached)
                    || later["task_id"] != worker["task_id"]
                    || worker["task_id"].as_str().is_none_or(str::is_empty)
                    || later["refs"]["panel_purpose"] != worker["refs"]["panel_purpose"]
                    || text(later, "created_at") <= text(worker, "created_at")
                {
                    continue;
                }
                let parent = text(later, "parent_attempt_id");
                let old_parent = text(worker, "parent_attempt_id");
                if parent.is_empty() || old_parent.is_empty() {
                    continue;
                }
                if parent != old_parent || main.is_some_and(|v| v != parent) {
                    let Ok(parents) = lineage(
                        repo,
                        lineage_attempts,
                        main.unwrap_or(&parent),
                        service,
                        stop,
                        false,
                    ) else {
                        continue;
                    };
                    if !parents.contains(&parent) || !parents.contains(&old_parent) {
                        continue;
                    }
                }
                let old = scopes(repo, worker, service, stop);
                let new = scopes(repo, later, service, stop);
                if let (Ok(old), Ok(new)) = (old, new)
                    && !old.is_empty()
                    && old.iter().all(|v| new.contains(v))
                {
                    replacement = Some((end, text(worker, "reason_code")));
                    break;
                }
            }
        }
        if let Some((end, reason)) = replacement {
            superseded.push(serde_json::json!({"attempt_id":worker["attempt_id"],
                "superseded_by":workers[end]["attempt_id"],"reason":if reason.is_empty() { text(worker,"state") } else { reason }}));
        } else if !verified_empty(repo, worker, launch_attempts, service, stop).unwrap_or(false) {
            selected.push(worker.clone());
        }
    }
    Ok(Selection {
        workers: selected,
        superseded,
    })
}

/// The verified `patch-admit` row `oms patch-land` recorded for this landing: it names the
/// landing's frozen patch file and shares its base and patch hash. The landing row itself
/// carries no verify exit.
pub(crate) fn landing_admit<'a>(rows: &'a [Value], land: &Value) -> Option<&'a Value> {
    let landing = land["landing_id"].as_str().filter(|v| !v.is_empty())?;
    let name = format!("{landing}.patch");
    rows.iter().find(|v| {
        land["kind"] == "patch-land"
            && v["kind"] == "patch-admit"
            && v["exit"] == 0
            && v["verification"] == "command"
            && (v["verify_exit"] == 0 || v["verify_exit"] == "0")
            && v["patch_external"]["name"] == name.as_str()
            && v["patch_sha256"] == land["patch_sha256"]
            && v["base"].is_string()
            && v["base"] == land["base"]
    })
}

pub(crate) fn admission<'a>(rows: &'a [Value], worker: &Value) -> Option<&'a Value> {
    let patch = rows.iter().rev().find(|v| {
        v["kind"] == "delegate"
            && v["task_id"] == worker["task_id"]
            && v["attempt_id"] == worker["attempt_id"]
            && v["patch_sha256"].is_string()
    })?;
    if patch["exit"] != 0 {
        return None;
    }
    rows.iter().rev().find(|v| {
        ["patch-land", "panel-accept"].contains(&text(v, "kind").as_str())
            && v["exit"] == 0
            && (v["kind"] == "panel-accept"
                || v["verify_exit"] == 0
                || landing_admit(rows, v).is_some())
            && (v["task_id"].is_null() || v["task_id"] == "" || v["task_id"] == worker["task_id"])
            && v["patch_sha256"] == patch["patch_sha256"]
            && (delegate_plan_id(patch).is_null() || v["plan_id"] == *delegate_plan_id(patch))
    })
}

pub(crate) fn delegate_plan_id(row: &Value) -> &Value {
    row["plan_binding"]
        .get("plan_id")
        .unwrap_or(&row["plan_id"])
}

pub(crate) fn review_gate(
    plan: &oms_command_plan::Plan<'_>,
    rows: &[Value],
    task: &str,
    candidate: &Value,
    replay: bool,
) -> Result<Value> {
    use crate::services::candidate_plan_error;
    use oms_command_plan::json;
    let candidate =
        json::parse(&crate::value::encoded(candidate)?).map_err(candidate_plan_error)?;
    let gate = if replay {
        plan.replay_panel_candidate_gate(task, &candidate)
    } else {
        let rows = rows
            .iter()
            .filter(|row| row["kind"] == "review-outcome")
            .map(|row| json::parse(&crate::value::encoded(row)?).map_err(candidate_plan_error))
            .collect::<Result<Vec<_>>>()?;
        oms_command_plan::candidate_review::review_gate(plan, task, &candidate, &rows)
    }
    .map_err(candidate_plan_error)?;
    crate::decode(
        &json::encoded(&gate).map_err(candidate_plan_error)?,
        crate::results::MAX_RESULT,
    )
}

pub(crate) fn plan_binding(plan: &Value, task: &str) -> Result<Value> {
    let row = &plan["tasks"][task];
    if !row.is_object() {
        return Ok(Value::Null);
    }
    let raw = oms_json::parse_strict(&crate::value::encoded(row)?).map_err(Error::new)?;
    Ok(serde_json::json!({"plan_id":plan["plan_id"],
        "task_sha256":oms_json::projection_cache_digest(&raw).map_err(Error::new)?}))
}

pub(crate) fn python_bytes(value: &Value) -> Result<Vec<u8>> {
    let raw = oms_json::parse_strict(&crate::value::encoded(value)?).map_err(Error::new)?;
    oms_json::canonical_json(&raw).map_err(Error::new)
}

fn exact_keys(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|v| v.len() == keys.len() && keys.iter().all(|key| v.contains_key(*key)))
}
fn process_shape(value: &Value) -> bool {
    exact_keys(value, &["pid", "identity"])
        && value["pid"]
            .as_u64()
            .is_some_and(|v| v > 0 && v <= i32::MAX as u64)
        && value["identity"].as_str().is_some_and(|v| !v.is_empty())
}
fn valid_boot(value: &Value) -> bool {
    value.as_str().is_some_and(|v| {
        v == "unknown"
            || (v.len() == 36
                && v.split('-').map(str::len).eq([8, 4, 4, 4, 12])
                && v.split('-').all(|v| crate::hex(v, v.len())))
    })
}
pub(crate) fn private_record(repo: &Path, member: &str, suffix: &str) -> Result<Value> {
    crate::identifier(member)?;
    require(
        member.starts_with("call-") && ["launch", "process", "supervisor"].contains(&suffix),
        "invalid private dispatch identity",
    )?;
    let control = crate::terminals::controller_store(repo, false)?;
    let path = control.repo().join(member);
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::symlink_metadata(&path).map_err(Error::new)?;
    require(
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && metadata.mode() & 0o077 == 0
            && metadata.uid() == rustix::process::getuid().as_raw(),
        "unsafe private dispatch directory",
    )?;
    let private = Store::open(&path)?;
    let read = |name: &str| -> Result<Value> {
        let metadata = std::fs::symlink_metadata(path.join(name)).map_err(Error::new)?;
        require(
            metadata.is_file()
                && metadata.nlink() == 1
                && metadata.mode() & 0o077 == 0
                && metadata.uid() == rustix::process::getuid().as_raw(),
            "unsafe private dispatch file",
        )?;
        private
            .json(Path::new(name), 65536, false)?
            .ok_or_else(|| Error::new("dispatch record unavailable"))
    };
    let identity = read("identity.json")?;
    require(
        exact_keys(
            &identity,
            &[
                "schema",
                "repo",
                "room",
                "participant",
                "parent",
                "task_id",
                "nonce",
                "boot_id",
                "controller",
                "root",
            ],
        ) && identity["schema"].as_u64() == Some(1)
            && identity["repo"]
                == std::fs::canonicalize(repo)
                    .map_err(Error::new)?
                    .to_string_lossy()
                    .as_ref()
            && identity["participant"] == member
            && identity["root"] == path.to_string_lossy().as_ref()
            && valid_boot(&identity["boot_id"])
            && process_shape(&identity["controller"])
            && ["room", "parent", "task_id", "nonce"]
                .iter()
                .all(|key| identity[*key].is_null() || identity[*key].is_string()),
        "invalid dispatch launch identity",
    )?;
    let envelope = read(&format!("{member}-{suffix}.json"))?;
    require(
        exact_keys(
            &envelope,
            &[
                "schema",
                "repo",
                "participant",
                "launch",
                "boot_id",
                "writer",
                "supervisor",
                "record",
            ],
        ) && envelope["schema"].as_u64() == Some(1)
            && envelope["repo"] == identity["repo"]
            && envelope["participant"] == member
            && envelope["launch"] == identity
            && valid_boot(&envelope["boot_id"])
            && process_shape(&envelope["writer"])
            && (envelope["supervisor"].is_null() || process_shape(&envelope["supervisor"])),
        "invalid dispatch controller envelope",
    )?;
    #[cfg(target_os = "linux")]
    {
        let boot =
            std::fs::read_to_string("/proc/sys/kernel/random/boot_id").map_err(Error::new)?;
        require(
            envelope["boot_id"] == boot.trim() && identity["boot_id"] == boot.trim(),
            "dispatch evidence is from another boot",
        )?;
    }
    if suffix == "launch" {
        let call = &envelope["record"]["call"];
        require(
            ["room", "participant", "parent", "task_id", "nonce"]
                .iter()
                .all(|key| call[*key] == identity[*key]),
            "private call differs from launch identity",
        )?;
    }
    Ok(envelope["record"].clone())
}

pub(crate) fn launch(repo: &Path, worker: &Value, parent: &str) -> Result<Value> {
    use std::os::unix::fs::MetadataExt;
    let member = text(&worker["refs"], "panel_room_participant");
    let anchor = private_record(repo, &member, "launch")?;
    let call = &anchor["call"];
    require(
        anchor.as_object().is_some_and(|v| {
            v.keys().all(|key| {
                [
                    "call",
                    "generation",
                    "verify",
                    "execution_repo",
                    "rework",
                    "route",
                ]
                .contains(&key.as_str())
            })
        }) && call.as_object().is_some_and(|v| {
            v.keys().all(|key| {
                [
                    "schema",
                    "kind",
                    "room",
                    "participant",
                    "parent",
                    "nonce",
                    "backend",
                    "task_id",
                    "control_root",
                ]
                .contains(&key.as_str())
            })
        }) && call["schema"].as_u64() == Some(2)
            && call["kind"] == "oms-panel-call"
            && call["participant"] == member
            && call["parent"] == parent
            && call["room"] == worker["refs"]["panel_room_id"]
            && call["task_id"] == worker["task_id"]
            && call["nonce"].as_str().is_some_and(|v| crate::hex(v, 32))
            && ["subreaper", "unsupported"].contains(&text(call, "backend").as_str()),
        "dispatch launch binding changed",
    )?;
    let relative = format!(".oms/artifacts/panel-{member}.json");
    let store = Store::open(repo)?;
    let metadata = std::fs::symlink_metadata(store.repo().join(&relative)).map_err(Error::new)?;
    let generation = serde_json::json!([
        metadata.dev(),
        metadata.ino(),
        metadata.size(),
        metadata.mtime() as i128 * 1_000_000_000 + metadata.mtime_nsec() as i128,
        metadata.ctime() as i128 * 1_000_000_000 + metadata.ctime_nsec() as i128
    ]);
    require(
        metadata.is_file()
            && metadata.nlink() == 1
            && metadata.uid() == rustix::process::getuid().as_raw()
            && metadata.mode() & 0o077 == 0
            && anchor["generation"] == generation
            && store.read(Path::new(&relative), 65536, false)? == python_bytes(call)?,
        "public dispatch anchor changed",
    )?;
    Ok(anchor)
}

pub(crate) fn effective_paths(
    repo: &Path,
    task: &Value,
    attempts: &[Value],
) -> Result<Vec<String>> {
    let mut allowed = array(&task["allowed_paths"])
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::new("invalid allowed path"))
        })
        .collect::<Result<Vec<_>>>()?;
    for worker in attempts.iter().filter(|v| {
        v["task_id"] == task["id"]
            && v["refs"]["panel_lease_id"] == task["lease_id"]
            && v["refs"]["panel_role"] == "worker"
            && v["refs"]["panel_access"] == "write"
    }) {
        let Some(parent) = attempts
            .iter()
            .find(|v| v["attempt_id"] == worker["parent_attempt_id"] && v["tool"] == "panel-main")
        else {
            continue;
        };
        let Ok(anchor) = launch(
            repo,
            worker,
            &text(&parent["refs"], "panel_room_participant"),
        ) else {
            continue;
        };
        let context = &anchor["rework"];
        if context.is_null() {
            continue;
        }
        require(
            exact_keys(
                context,
                &["role", "scope", "workload", "brief", "brief_sha256"],
            ) && crate::routing::WRITERS.contains(&text(context, "role").as_str())
                && crate::routing::TIERS.contains(&text(context, "workload").as_str())
                && context["scope"].is_array(),
            "invalid private scope grant",
        )?;
        let brief = format!(
            ".oms/artifacts/panel-{}-brief.md",
            text(&worker["refs"], "panel_room_participant")
        );
        require(
            context["brief"] == brief
                && context["brief_sha256"]
                    == crate::digest(&Store::open(repo)?.read(Path::new(&brief), 65536, false)?),
            "private scope grant brief changed",
        )?;
        for scope in array(&context["scope"]) {
            let scope = scope
                .as_str()
                .ok_or_else(|| Error::new("invalid granted scope"))?;
            require(
                oms_contract_markdown::scope::normalize(scope).map_err(Error::new)? == scope,
                "scope grant is not normalized",
            )?;
            allowed.push(scope.into());
        }
    }
    allowed.sort();
    allowed.dedup();
    Ok(allowed)
}

pub(crate) fn stopped(repo: &Path, worker: &Value, attempts: &[Value]) -> Result<Value> {
    let parent = attempts
        .iter()
        .find(|v| v["attempt_id"] == worker["parent_attempt_id"])
        .ok_or_else(|| Error::new("dispatch parent unavailable"))?;
    let anchor = launch(
        repo,
        worker,
        &text(&parent["refs"], "panel_room_participant"),
    )?;
    let call = &anchor["call"];
    require(
        call["backend"] == "subreaper",
        "dispatch whole-tree supervision unavailable",
    )?;
    let member = text(&worker["refs"], "panel_room_participant");
    let receipt = private_record(repo, &member, "supervisor")?;
    let binding = private_record(repo, &member, "process")?;
    require(
        exact_keys(&receipt, &["launch_sha256", "pid", "all_reaped", "exit"])
            && receipt["pid"]
                .as_u64()
                .is_some_and(|v| v > 0 && v <= i32::MAX as u64)
            && receipt["all_reaped"] == true
            && receipt["exit"].as_i64().is_some()
            && receipt["launch_sha256"] == crate::digest(&python_bytes(call)?)
            && (exact_keys(&binding, &["pid"])
                || (exact_keys(&binding, &["pid", "identity", "group"])
                    && binding["identity"].as_str().is_some_and(|v| !v.is_empty())
                    && binding["group"] == binding["pid"]))
            && binding["pid"] == receipt["pid"],
        "supervisor cleanup or process binding is unproven",
    )?;
    Ok(receipt)
}

/// Uncertain registry entries remain live. A dead PID alone is sufficient only
/// for absence; a reused live PID needs the recorded native generation.
pub(crate) fn review_readers(repo: &Path, execution: &Path) -> Result<()> {
    let relative = Path::new(".oms/locks/canonical-sync.d");
    let store = Store::open(repo)?;
    let path = store.repo().join(relative);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::new(e)),
    };
    require(
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && std::fs::canonicalize(&path).map_err(Error::new)? == path,
        "unsafe review reader registry",
    )?;
    let entries = std::fs::read_dir(&path).map_err(Error::new)?;
    for entry in entries {
        let entry = entry.map_err(Error::new)?;
        let path = relative.join(entry.file_name());
        let pid = store
            .read(&path.join("pid"), 128, false)
            .ok()
            .and_then(|v| String::from_utf8(v).ok())
            .and_then(|v| v.trim().parse::<u32>().ok());
        if let Some(pid) = pid {
            use oms_reference::process::{IdentitySource, NativeIdentity, OwnerError};
            if matches!(NativeIdentity.owner_identity(pid), Err(OwnerError::Exited)) {
                continue;
            }
        }
        if let Ok(source) = store.read(&path.join("source"), 4096, false)
            && let Ok(source) = std::str::from_utf8(&source)
            && let Ok(source) = std::fs::canonicalize(source.trim())
            && source != execution
        {
            continue;
        }
        return Err(Error::busy(
            "review read pass is live or unconfirmed; retry after it finishes",
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::results::{FinalizeRequest, finalize_snapshot};
    use crate::services::ExecutionRequest;
    use crate::{CommandOutput, NativeCommand, PeerExecutor};
    use serde_json::json;
    use std::cell::RefCell;
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const MAIN: &str = "att_11111111111111111111111111111111";
    const ROOM: &str = "room-native-main";
    const TASK: &str = "task-native-main";

    thread_local! {
        static LAUNCH_BINDINGS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    }

    /// Records the parent binding the stopped-launch proof would bind, then
    /// runs the real check.
    pub(super) fn verified_empty<S: Services + ?Sized>(
        repo: &Path,
        worker: &Value,
        attempts: &[Value],
        service: &S,
        stop: &AtomicBool,
    ) -> Result<bool> {
        let parent = attempts
            .iter()
            .find(|v| v["attempt_id"] == worker["parent_attempt_id"]);
        LAUNCH_BINDINGS.with_borrow_mut(|v| {
            v.push(parent.map_or(Value::Null, |v| v["refs"]["panel_room_participant"].clone()))
        });
        crate::salvage::verified_empty(repo, worker, attempts, service, stop)
    }

    pub(crate) fn launch_bindings() -> Vec<Value> {
        LAUNCH_BINDINGS.take()
    }

    struct TempRepo(PathBuf);
    impl TempRepo {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("oms-{name}-{}", std::process::id()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempRepo {
        fn drop(&mut self) {
            std::fs::remove_dir(&self.0).unwrap();
        }
    }

    struct NativeMain {
        attempts: Vec<Value>,
        room: Value,
        room_calls: AtomicUsize,
    }

    impl NativeMain {
        fn new() -> Self {
            Self {
                attempts: vec![
                    json!({
                        "attempt_id": MAIN, "tool": "panel-main", "provider": "codex",
                        "state": "working", "terminal": false,
                        "refs": {"panel_role": "main", "panel_owner": "codex", "panel_room_id": ROOM}
                    }),
                    json!({
                        "attempt_id": "worker", "tool": "peer-delegate",
                        "parent_attempt_id": MAIN, "task_id": TASK, "state": "done", "terminal": true,
                        "refs": {"panel_role": "worker", "panel_access": "write"}
                    }),
                ],
                room: json!({
                    "id": ROOM, "closed": false,
                    "participants": [{"participant": MAIN, "provider": "codex", "role": "main", "joined": true}]
                }),
                room_calls: AtomicUsize::new(0),
            }
        }
    }

    impl PeerExecutor for NativeMain {
        fn execute(&self, _: &ExecutionRequest, _: &AtomicBool) -> Result<CommandOutput> {
            panic!("authority snapshot must not execute a command")
        }
    }

    impl Services for NativeMain {
        fn command(
            &self,
            command: NativeCommand,
            _: &Path,
            args: &[OsString],
            _: &AtomicBool,
        ) -> Result<CommandOutput> {
            let stdout = match command {
                NativeCommand::Events => {
                    assert_eq!(args, &["list", "--json"]);
                    serde_json::to_vec(&self.attempts).unwrap()
                }
                NativeCommand::Room => {
                    assert_eq!(args, &["show", "--id", ROOM, "--exact", "--json"]);
                    self.room_calls.fetch_add(1, Ordering::Relaxed);
                    serde_json::to_vec(&self.room).unwrap()
                }
                _ => panic!("unexpected authority service {command:?}"),
            };
            Ok(CommandOutput {
                stdout,
                cleanup_complete: true,
                output_complete: true,
                ..CommandOutput::default()
            })
        }
    }

    #[test]
    fn finalization_resolves_live_native_main_without_participant_ref() {
        let repo = TempRepo::new("native-finalize");
        let service = NativeMain::new();
        launch_bindings();
        let request = FinalizeRequest {
            owner: "codex".to_owned(),
            task_id: TASK.to_owned(),
            main_attempt_id: MAIN.to_owned(),
            summary_file: "summary.md".into(),
            outcome: "completed".to_owned(),
            verify: None,
            evidence: vec![],
            verify_timeout: Duration::from_secs(1),
            execution_repo: repo.0.clone(),
            notify: false,
            landed_commit: None,
        };
        let snapshot =
            finalize_snapshot(&repo.0, &request, &service, &AtomicBool::new(false)).unwrap();
        assert_eq!(snapshot["main"]["attempt_id"], MAIN);
        assert_eq!(snapshot["related_attempts"], json!([service.attempts[1]]));
        assert_eq!(launch_bindings(), [json!(MAIN)]);
        assert_eq!(snapshot["admission_event_ids"], json!([]));

        // A plain `oms patch-land`: the admission carries neither task nor attempt id and the
        // landing neither a task id nor a verify exit, yet together they prove the worker's patch landed.
        let (sha, base) = ("a".repeat(64), "b".repeat(40));
        let rows = [
            json!({"kind": "delegate", "task_id": TASK, "attempt_id": "worker", "exit": 0,
                   "patch": "worker.patch", "patch_sha256": sha}),
            json!({"kind": "patch-admit", "event_id": "ev-admit", "exit": 0, "patch_sha256": sha,
                   "patch_external": {"name": "land-1.patch", "owned": false, "sha256": sha},
                   "base": base, "verification": "command", "verify_exit": 0}),
            json!({"kind": "patch-land", "event_id": "ev-land", "exit": 0, "landing_id": "land-1",
                   "patch": ".oms/landing-patches/land-1.patch", "patch_sha256": sha,
                   "task_id": "", "plan_id": "", "base": base}),
        ];
        let snapshot_of = |rows: &[Value]| {
            let index = repo.0.join(".oms/artifacts/index.jsonl");
            std::fs::create_dir_all(index.parent().unwrap()).unwrap();
            let lines = rows.iter().map(|v| format!("{v}\n")).collect::<String>();
            std::fs::write(&index, lines).unwrap();
            let snapshot = finalize_snapshot(&repo.0, &request, &service, &AtomicBool::new(false));
            std::fs::remove_dir_all(repo.0.join(".oms")).unwrap();
            snapshot.unwrap()
        };
        let snapshot = snapshot_of(&rows);
        assert_eq!(snapshot["admission_event_ids"], json!(["ev-land"]));
        assert!(array(&snapshot["related_rows"]).contains(&rows[1]));
        // A later task-bound landing of the same patch stays the latest proof.
        let mut later = rows.to_vec();
        later.push(json!({"kind": "patch-admit", "event_id": "ev-admit-2", "exit": 0,
            "patch_sha256": sha, "patch_external": {"name": "land-2.patch", "owned": false, "sha256": sha},
            "base": base, "verification": "command", "verify_exit": 0}));
        later.push(
            json!({"kind": "patch-land", "event_id": "ev-land-2", "exit": 0,
            "landing_id": "land-2", "patch": ".oms/landing-patches/land-2.patch",
            "patch_sha256": sha, "task_id": TASK, "plan_id": "", "base": base}),
        );
        assert_eq!(
            snapshot_of(&later)["admission_event_ids"],
            json!(["ev-land-2"])
        );
    }

    #[test]
    fn selection_proves_lineage_raw_and_launch_with_projected_main() {
        let repo = TempRepo::new("native-select");
        let service = NativeMain::new();
        let raw = &service.attempts;
        let scoped = crate::results::attempts_with_main_binding(raw, &raw[0]);
        let worker = |id: &str, parent: &str, state: &str, created: &str| {
            json!({"attempt_id": id, "parent_attempt_id": parent, "task_id": TASK,
                   "state": state, "terminal": true, "created_at": created,
                   "refs": {"panel_role": "worker", "panel_access": "write"}})
        };
        let rows = [
            json!({"kind": "delegate", "task_id": TASK, "attempt_id": "att_later",
                           "exit": 0, "patch": "later.patch", "patch_sha256": "a".repeat(64)}),
        ];
        launch_bindings();
        let selection = select(
            &repo.0,
            vec![
                worker("att_failed", "att_previous", "failed", "1"),
                worker("att_later", MAIN, "done", "2"),
            ],
            raw,
            &scoped,
            &rows,
            Some(MAIN),
            &service,
            &AtomicBool::new(false),
        )
        .unwrap();
        // Supersession across parents ran the native (exact Room) lineage branch.
        assert_eq!(service.room_calls.load(Ordering::Relaxed), 1);
        assert!(selection.superseded.is_empty());
        assert_eq!(selection.workers.len(), 2);
        assert_eq!(launch_bindings(), [Value::Null, json!(MAIN)]);
    }

    #[test]
    fn implicit_native_main_ref_requires_confined_unique_live_membership() {
        let mut service = NativeMain::new();
        let open = service.room.clone();
        let participant = open["participants"][0].clone();
        let stop = AtomicBool::new(false);
        let check = |service: &NativeMain, dead| {
            lineage(
                Path::new("."),
                &service.attempts,
                MAIN,
                service,
                &stop,
                dead,
            )
        };
        for (field, value) in [
            ("participant", json!("foreign-main")),
            ("provider", json!("claude")),
            ("joined", json!(false)),
            ("role", json!("worker")),
            ("parent", json!("another-main")),
        ] {
            service.room = open.clone();
            service.room["participants"][0][field] = value;
            assert!(check(&service, false).is_err(), "accepted foreign {field}");
        }
        for (field, value) in [
            ("id", json!("room-foreign")),
            ("closed", json!(true)),
            ("successor", json!("room-new")),
            ("participants", json!([])),
            ("participants", json!([participant, participant])),
        ] {
            service.room = open.clone();
            service.room[field] = value;
            assert!(check(&service, false).is_err(), "accepted invalid {field}");
        }

        service.room = open;
        service.attempts.push(service.attempts[0].clone());
        assert!(check(&service, false).is_err());
        service.attempts.pop();

        service.attempts[0]["terminal"] = json!(true);
        service.attempts[0]["state"] = json!("done");
        assert!(check(&service, true).is_err());
        service.attempts[0]["terminal"] = json!(false);
        service.attempts[0]["state"] = json!("working");
        for value in [json!(""), Value::Null] {
            service.attempts[0]["refs"]["panel_room_participant"] = value;
            assert!(check(&service, false).is_err());
        }
    }
}
