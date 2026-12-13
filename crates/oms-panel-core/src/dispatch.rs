//! Admission-safe dispatch previews, WIP accounting and durable call reservations.
use crate::routing::{Route, WRITERS};
use crate::services::{DispatchLaunch, DispatchProof, ExecutionRequest, NativeCommand, query};
use crate::storage::reservation_error;
use crate::value::{array, text};
use crate::{Error, Result, Services, Store, Value, require};
use oms_command_telemetry::store::dispatch::MAX_REGISTRY;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
pub const WIP_LIMIT: usize = 10;
pub const MAX_WIP_LIMIT: usize = 24;
pub const MAX_PROMPT: usize = 65536;
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct CarriedPatch {
    pub patch: String,
    pub sha256: String,
    pub base: String,
    pub attempt: String,
    /// Store root holding `patch`: the predecessor's execution checkout.
    #[serde(skip)]
    pub root: PathBuf,
}
#[derive(Clone, Debug)]
pub struct DispatchRequest {
    pub route: Route,
    pub task_id: String,
    pub prompt: Option<String>,
    pub brief: Option<PathBuf>,
    pub verify: Option<String>,
    pub scopes: Vec<String>,
    pub room: Option<String>,
    pub main: Option<String>,
    pub main_attempt: Option<String>,
    pub continue_task: Option<String>,
    /// The predecessor whose recorded route, scope and verifier this request
    /// carries; continuation refuses unless it selects this exact record.
    pub predecessor: Option<Predecessor>,
    pub base: Option<String>,
    pub carried_patch: Option<CarriedPatch>,
    pub allow_stale_base: bool,
    pub from_task: Vec<String>,
    pub resume_session: Option<String>,
    pub candidate: Option<crate::review::Candidate>,
    pub dry_run: bool,
    pub execution_repo: PathBuf,
    pub label: Option<String>,
    pub alias: Option<String>,
    pub no_web: bool,
}
#[derive(Clone, Debug, serde::Serialize)]
pub struct Overlap {
    pub participant: String,
    pub role: String,
    pub task_id: String,
    pub scope: String,
}
pub fn scope_overlaps(state: &Value, caller: &str, scopes: &[String]) -> Result<Vec<Overlap>> {
    require(
        state["participants"].is_array(),
        "room participants unavailable",
    )?;
    let members = array(&state["participants"]);
    let joined: std::collections::BTreeSet<_> = members
        .iter()
        .filter(|v| v["joined"] == true)
        .filter_map(|v| v["participant"].as_str())
        .collect();
    let mut found = vec![];
    for other in members {
        let ident = text(other, "participant");
        let parent = text(other, "parent");
        if !joined.contains(ident.as_str()) || ident == caller {
            continue;
        }
        if !parent.is_empty() {
            let result = &state["call_results"][&ident];
            if !joined.contains(parent.as_str())
                || result["kind"] == "call-result"
                || result["read"] == true
            {
                continue;
            }
        }
        for theirs in array(&other["owns"]) {
            let theirs = theirs
                .as_str()
                .ok_or_else(|| Error::new("malformed scope declaration"))?;
            if scopes
                .iter()
                .any(|mine| oms_command_room::overlaps(mine, theirs))
            {
                found.push(Overlap {
                    participant: ident.clone(),
                    role: text(other, "role"),
                    task_id: other["task_id"].as_str().unwrap_or(&ident).into(),
                    scope: theirs.into(),
                });
            }
        }
    }
    Ok(found)
}
fn parse_wip_limit(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&v| (1..=MAX_WIP_LIMIT).contains(&v))
        .unwrap_or(WIP_LIMIT)
}
pub fn effective_wip_limit() -> usize {
    parse_wip_limit(std::env::var("OMS_PANEL_WIP_LIMIT").ok().as_deref())
}
pub fn check_wip(running: usize, awaiting: usize, continuing: bool) -> Result<()> {
    check_wip_with_limit(running, awaiting, continuing, effective_wip_limit())
}
pub fn check_wip_with_limit(
    running: usize,
    awaiting: usize,
    continuing: bool,
    limit: usize,
) -> Result<()> {
    require(
        continuing || running.saturating_add(awaiting) < limit,
        &format!(
            "WIP limit {limit} reached: {running} running, {awaiting} awaiting decision; review first"
        ),
    )
}
fn wip_counts(
    request: &DispatchRequest,
    attempts: &[Value],
    calls: &mut serde_json::Map<String, Value>,
) -> (usize, usize) {
    let mut by_member: std::collections::BTreeMap<String, &Value> =
        std::collections::BTreeMap::new();
    for att in attempts {
        let member = text(&att["refs"], "panel_room_participant");
        if !member.is_empty() {
            by_member.insert(member, att);
        }
    }
    for (call_member, entry) in calls.iter_mut() {
        let state = text(entry, "state");
        // Only a completed native acknowledgement enters awaiting. Reserved
        // and running calls may have lost their execution/cleanup response.
        if state != "awaiting" {
            continue;
        }
        let att = by_member.get(call_member.as_str()).copied();
        let terminal =
            att.is_some_and(|a| crate::state::TERMINAL_STATES.contains(&text(a, "state").as_str()));
        let awaiting_non_review_write = state == "awaiting"
            && !att.is_some_and(|a| a["refs"]["panel_access"] == "write" && a["state"] == "review");
        if terminal || awaiting_non_review_write {
            entry["state"] = "settled".into();
        }
    }
    let owner_matches_attempt = |v: &Value| -> bool {
        if let Some(ma) = &request.main_attempt {
            v["parent_attempt_id"] == *ma
        } else if let Some(m) = &request.main {
            v["refs"]["panel_main_participant"] == *m
                || v["refs"]["panel_owner"] == request.route.owner
        } else {
            v["refs"]["panel_owner"] == request.route.owner
        }
    };
    let owner_matches_reservation = |entry: &Value| -> bool {
        if let Some(ma) = &request.main_attempt {
            entry["main_attempt"] == *ma
        } else if let Some(m) = &request.main {
            entry["main"] == *m || entry["route"]["owner"] == request.route.owner
        } else {
            entry["route"]["owner"] == request.route.owner
        }
    };
    let slots = occupied_write_slots(
        attempts,
        calls,
        owner_matches_attempt,
        owner_matches_reservation,
    );
    (slots.active + slots.unconfirmed, slots.awaiting)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteSlots {
    pub active: usize,
    pub awaiting: usize,
    pub unconfirmed: usize,
}

pub(crate) fn write_slots_for_main(
    attempts: &[Value],
    calls: &serde_json::Map<String, Value>,
    main: &str,
) -> WriteSlots {
    occupied_write_slots(
        attempts,
        calls,
        |row| row["parent_attempt_id"] == main,
        |entry| entry["main_attempt"] == main,
    )
}

fn occupied_write_slots(
    attempts: &[Value],
    calls: &serde_json::Map<String, Value>,
    owner_matches_attempt: impl Fn(&Value) -> bool,
    owner_matches_reservation: impl Fn(&Value) -> bool,
) -> WriteSlots {
    let mut slots = WriteSlots::default();
    let mut seen_members = std::collections::HashSet::new();
    for att in attempts {
        if att["refs"]["panel_access"] != "write" || !owner_matches_attempt(att) {
            continue;
        }
        let state = text(att, "state");
        if state == "review" {
            slots.awaiting += 1;
        } else if crate::state::LIVE_STATES.contains(&state.as_str()) {
            slots.active += 1;
        } else {
            continue;
        }
        let member = text(&att["refs"], "panel_room_participant");
        if !member.is_empty() {
            seen_members.insert(member);
        }
    }
    for (call_member, entry) in calls.iter() {
        if entry["route"]["access"] != "write"
            || !owner_matches_reservation(entry)
            || seen_members.contains(call_member.as_str())
        {
            continue;
        }
        // Unknown spawn/cleanup keeps its slot until native process evidence
        // reconciles it; a task terminal event alone does not prove cleanup.
        if matches!(
            entry["state"].as_str(),
            Some("reserved" | "running" | "unknown")
        ) {
            slots.unconfirmed += 1;
        }
    }
    slots
}
pub fn command(request: &DispatchRequest, store: &Store) -> Result<(NativeCommand, Vec<OsString>)> {
    let route = &request.route;
    crate::routing::valid_route(&route.candidate)?;
    require(
        request.prompt.as_ref().is_some_and(|v| !v.is_empty()) != request.brief.is_some(),
        "provide exactly one prompt or scoped brief file",
    )?;
    let brief = request
        .brief
        .as_ref()
        .map(|p| {
            let body = crate::storage::input_named(store.repo(), p, MAX_PROMPT, "brief")?;
            String::from_utf8(body).map_err(Error::new)
        })
        .transpose()?;
    if let Some(prompt) = &request.prompt {
        require(
            prompt.len() <= MAX_PROMPT && !prompt.contains('\0'),
            "prompt exceeds panel input contract",
        )?;
        crate::value::outbound_named(prompt.as_bytes(), "prompt")?;
    }
    let verify = request.verify.as_deref().filter(|v| !v.trim().is_empty());
    require(
        route.access != "write"
            || (request.brief.is_some()
                && verify.is_some()
                && WRITERS.contains(&route.role.as_str())),
        "write roles need a scoped brief and verifier",
    )?;
    require(
        request.resume_session.is_none() || WRITERS.contains(&route.role.as_str()),
        "only write-capable roles continue sessions",
    )?;
    if route.role == "researcher" {
        require(
            route.access == "read"
                && route.purpose == "research"
                && route.candidate.effort == "low"
                && crate::routing::route_family(&route.candidate.provider, &route.candidate.model)
                    .is_some_and(|v| ["luna", "haiku"].contains(&v.0.as_str()))
                && verify.is_none()
                && request.resume_session.is_none(),
            "researchers are pinned cheap read-only lookups without gates/continuation",
        )?;
    }
    let mut argv;
    let native;
    if route.role == "reviewer" {
        require(verify.is_some(), "reviewers need a verifier")?;
        native = NativeCommand::Review;
        let target = format!(
            "{}:model={}",
            route.candidate.provider, route.candidate.model
        );
        argv = crate::services::args(&[
            "--providers",
            &target,
            "--gate",
            "--verify",
            verify.unwrap(),
            "--prompt",
            brief
                .as_deref()
                .or(request.prompt.as_deref())
                .unwrap_or_default(),
        ]);
    } else if route.role == "advisor" {
        require(verify.is_none(), "advisors run no verifier")?;
        native = NativeCommand::Advise;
        argv = crate::services::args(&[
            "--to",
            &route.candidate.provider,
            "--strategy",
            "advisor",
            "--no-failures",
            "--no-task",
            "--no-memory",
        ]);
        if let Some(p) = &request.brief {
            argv.extend([
                "--prompt-file".into(),
                store.repo().join(p).into_os_string(),
            ]);
        } else {
            argv.extend([
                "--prompt".into(),
                request.prompt.as_deref().unwrap_or_default().into(),
            ]);
        }
    } else {
        require(
            verify.is_none() || route.access == "write",
            "only reviewers run verify among read roles",
        )?;
        native = NativeCommand::Delegate;
        let profile = if route.role == "worker" {
            if route.purpose == "implement" {
                "implementation-worker"
            } else {
                "analysis-worker"
            }
        } else {
            &route.role
        };
        argv = crate::services::args(&[
            "--to",
            &route.candidate.provider,
            "--role",
            profile,
            "--no-memory",
            "--no-task",
            "--graph-context",
        ]);
        if let Some(p) = &request.brief {
            argv.extend(["--brief-file".into(), store.repo().join(p).into_os_string()]);
        } else {
            argv.extend([
                "--prompt".into(),
                request.prompt.as_deref().unwrap_or_default().into(),
            ]);
        }
        if route.access == "read" {
            argv.push("--read-only".into());
        }
        if route.access == "write" && route.purpose == "investigate" {
            argv.push("--allow-no-change".into());
        }
        if let Some(v) = verify {
            argv.extend(["--verify".into(), v.into()]);
        }
        argv.extend(["--task-id".into(), request.task_id.clone().into()]);
        if let Some(v) = &request.resume_session {
            argv.extend(["--resume-session".into(), v.into()]);
        }
    }
    if route.role != "reviewer" && route.candidate.model != "provider-default" {
        argv.extend(["--model".into(), route.candidate.model.clone().into()]);
    }
    if route.account_pinned
        && let Some(account) = &route.account
    {
        argv.extend(["--account".into(), account.clone().into()]);
    }
    if route.candidate.provider != "opencode" {
        argv.extend([
            "--reasoning-effort".into(),
            route.candidate.effort.clone().into(),
        ]);
    }
    if let Some(candidate) = &request.candidate {
        candidate.validate()?;
        require(
            route.role == "reviewer" && route.access == "read" && verify.is_some(),
            "candidate requires a read reviewer and verifier",
        )?;
        argv.extend(crate::services::args(&[
            "--candidate-patch",
            &candidate.patch,
            "--candidate-sha256",
            &candidate.sha256,
            "--candidate-base",
            &candidate.base,
        ]));
    }
    if native == NativeCommand::Delegate {
        if let Some(base) = &request.base {
            require(
                (7..=64).contains(&base.len()) && crate::hex(base, base.len()),
                "base must be a lowercase Git object identity",
            )?;
            argv.extend(["--base".into(), base.into()]);
        }
        if let Some(carried) = &request.carried_patch {
            require(
                request.route.access == "write",
                "carried patches require write access",
            )?;
            crate::identifier(&carried.attempt)?;
            crate::review::Candidate {
                patch: carried.patch.clone(),
                sha256: carried.sha256.clone(),
                base: carried.base.clone(),
            }
            .validate()?;
            argv.extend(crate::services::args(&[
                "--carried-patch",
                &carried.patch,
                "--carried-patch-sha256",
                &carried.sha256,
                "--carried-patch-base",
                &carried.base,
                "--carried-patch-attempt",
                &carried.attempt,
            ]));
        }
    }
    Ok((native, argv))
}
const PROOF_RECORD: usize = 65536;

fn file_generation(meta: &std::fs::Metadata) -> [i128; 5] {
    use std::os::unix::fs::MetadataExt;
    [
        meta.dev().into(),
        meta.ino().into(),
        meta.size().into(),
        i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec()),
        i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()),
    ]
}

fn bound_artifact(store: &Store, name: &Path, expected: &[u8]) -> Result<[i128; 5]> {
    use rustix::fs::{Mode, OFlags, open, openat};
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    crate::storage::path(name)?;
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let read = || -> Result<std::fs::File> {
        let mut dir = open(store.repo(), dir_flags, Mode::empty()).map_err(Error::new)?;
        for component in name.parent().into_iter().flat_map(Path::components) {
            dir = openat(&dir, component.as_os_str(), dir_flags, Mode::empty())
                .map_err(Error::new)?;
        }
        openat(
            &dir,
            name.file_name()
                .ok_or_else(|| Error::new("missing dispatch anchor name"))?,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map(std::fs::File::from)
        .map_err(Error::new)
    };
    let valid = |m: &std::fs::Metadata| {
        m.is_file()
            && m.uid() == rustix::process::getuid().as_raw()
            && m.nlink() == 1
            && m.mode() & 0o077 == 0
            && m.len() == expected.len() as u64
    };
    let file = read()?;
    let before = file.metadata().map_err(Error::new)?;
    require(valid(&before), "unsafe dispatch anchor")?;
    let mut bytes = Vec::new();
    (&file)
        .take(PROOF_RECORD as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(Error::new)?;
    let after = file.metadata().map_err(Error::new)?;
    let named = read()?.metadata().map_err(Error::new)?;
    let identity = file_generation(&before);
    require(
        bytes == expected
            && valid(&after)
            && valid(&named)
            && file_generation(&after) == identity
            && file_generation(&named) == identity,
        "dispatch anchor changed",
    )?;
    Ok(identity)
}

fn membership(
    launch: &DispatchLaunch,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<String> {
    let room = query(
        service,
        NativeCommand::Room,
        &launch.repo,
        &["show", "--id", &launch.room, "--exact", "--json"],
        stop,
    )?;
    require(
        room["id"] == launch.room && room["closed"] == false && room["successor"].is_null(),
        "dispatch Room changed",
    )?;
    let joined = array(&room["participants"]);
    let mut mains = joined
        .iter()
        .filter(|v| v["joined"] == true && v["role"] == "main");
    let main = mains
        .next()
        .ok_or_else(|| Error::new("dispatch Main unavailable"))?;
    let mut members = joined.iter().filter(|v| v["participant"] == launch.member);
    let member = members
        .next()
        .ok_or_else(|| Error::new("dispatch member unavailable"))?;
    require(
        mains.next().is_none()
            && main["participant"] == launch.main
            && main["provider"] == launch.main_provider
            && (main["parent"].is_null() || main["parent"] == "")
            && members.next().is_none()
            && member["joined"] == true
            && member["provider"] == launch.provider
            && member["role"] == "worker"
            && member["parent"] == launch.main
            // Native joins can omit the task on their roster row. The
            // immutable reservation and exact worker Events row bind it.
            && (member["task_id"].is_null() || member["task_id"] == launch.task),
        "dispatch membership changed",
    )?;
    Ok(crate::digest(&crate::value::encoded(&serde_json::json!(
        [main, member]
    ))?))
}

fn main_row_matches(row: &Value, launch: &DispatchLaunch) -> bool {
    row["tool"] == "panel-main"
        && row["provider"] == launch.main_provider
        && row["attempt_id"] == launch.main_attempt
        && row["created_at"] == launch.main_created
        && row["terminal"] == false
        && crate::state::LIVE_STATES.contains(&text(row, "state").as_str())
        && row["refs"]["panel_room_id"] == launch.room
        && row["refs"]["panel_role"] == "main"
        && crate::state::main_participant(row) == launch.main
}

fn create_proof_file(root: &oms_safe_fs::Root, name: &Path, body: Vec<u8>) -> Result<()> {
    root.atomic_mutate(
        name,
        oms_safe_fs::MutationOptions {
            read: oms_safe_fs::ByteReadOptions {
                missing_ok: true,
                max_bytes: PROOF_RECORD,
            },
            expected_exists: Some(false),
            max_output: PROOF_RECORD,
            ..Default::default()
        },
        |_| Ok::<_, Error>(body),
    )
    .map_err(|_| Error::new("private dispatch proof write unavailable"))?;
    Ok(())
}

fn check_proof_membership(
    launch: &DispatchLaunch,
    proof: &DispatchProof,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<()> {
    let attempts = query(
        service,
        NativeCommand::Events,
        &launch.repo,
        &["list", "--json"],
        stop,
    )?;
    let mut mains = array(&attempts)
        .iter()
        .filter(|v| v["attempt_id"] == launch.main_attempt);
    let mut workers = array(&attempts)
        .iter()
        .filter(|v| v["refs"]["panel_room_participant"] == launch.member);
    require(
        mains
            .next()
            .is_some_and(|row| main_row_matches(row, launch))
            && mains.next().is_none()
            && workers.next().is_some_and(|row| {
                row["attempt_id"] == proof.attempt
                    && row["parent_attempt_id"] == launch.main_attempt
                    && row["task_id"] == launch.task
                    && row["provider"] == launch.provider
                    && row["tool"] == "peer-delegate"
                    && row["refs"]["panel_room_id"] == launch.room
                    && row["refs"]["panel_role"] == "worker"
                    && row["refs"]["panel_access"] == "write"
                    && row["terminal"] == false
                    && row["state"] == "review"
            })
            && workers.next().is_none()
            && membership(launch, service, stop)? == launch.membership_sha256,
        "dispatch ownership changed",
    )
}

/// All historical files are optional compatibility evidence. The supervisor
/// record commits the proof last so partial publication cannot admit cleanup.
fn publish_stop_proof(
    store: &Store,
    launch: &DispatchLaunch,
    proof: &DispatchProof,
    reservation: &[u8],
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<()> {
    use rustix::fs::{Mode, OFlags, fsync, mkdirat, open};
    require(
        cfg!(target_os = "linux")
            && proof.launch == *launch
            && proof.provider.pid > 0
            && proof.provider.pid != proof.stage.pid
            && !proof.provider.birth.is_empty()
            && !proof.stage.birth.is_empty()
            && oms_supervisor::process::PhysicalCall::new(&proof.call).is_ok(),
        "dispatch custody unavailable",
    )?;
    crate::checkpoint(stop)?;
    let owner = crate::terminals::process(std::process::id())?;
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").map_err(Error::new)?;
    let boot = boot.trim();
    require(
        [&owner.birth, &proof.stage.birth, &proof.provider.birth]
            .into_iter()
            .all(|birth| birth.strip_prefix(boot).is_some_and(|b| b.starts_with(':')))
            && owner.pid != proof.stage.pid
            && owner.pid != proof.provider.pid,
        "dispatch process generation changed",
    )?;
    check_proof_membership(launch, proof, service, stop)?;

    let modern = format!(
        ".oms/artifacts/panel-dispatch/{}-launch.json",
        launch.member
    );
    let recheck = || -> Result<()> {
        require(
            bound_artifact(store, Path::new(&modern), reservation)?
                == launch.reservation_generation
                && launch.reservation_sha256 == crate::digest(reservation),
            "dispatch reservation generation changed",
        )?;
        crate::checkpoint(stop)
    };
    recheck()?;
    let private_store = crate::terminals::controller_store(store.repo(), true)?;
    let directory = private_store.repo().join(&launch.member);
    let private = oms_safe_fs::Root::open(private_store.repo())
        .map_err(|_| Error::new("private dispatch root unavailable"))?;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let parent = open(private_store.repo(), flags, Mode::empty()).map_err(Error::new)?;
    let parent_before = rustix::fs::fstat(&parent).map_err(Error::new)?;
    mkdirat(&parent, launch.member.as_str(), Mode::from_raw_mode(0o700)).map_err(Error::new)?;
    fsync(&parent).map_err(Error::new)?;
    let member_stat = |fd: &rustix::fd::OwnedFd| {
        rustix::fs::statat(
            fd,
            launch.member.as_str(),
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(Error::new)
    };
    let private_dir = |info: &rustix::fs::Stat| {
        rustix::fs::FileType::from_raw_mode(info.st_mode) == rustix::fs::FileType::Directory
            && info.st_uid == rustix::process::getuid().as_raw()
            && info.st_mode & 0o077 == 0
    };
    let member_before = member_stat(&parent)?;
    require(
        private_dir(&member_before),
        "unsafe private dispatch member",
    )?;

    let controller = serde_json::json!({"pid":owner.pid, "identity":owner.birth});
    let stage = serde_json::json!({"pid":proof.stage.pid, "identity":proof.stage.birth});
    let identity = serde_json::json!({
        "schema":1, "repo":launch.repo, "room":launch.room, "participant":launch.member,
        "parent":launch.main, "task_id":launch.task, "nonce":launch.nonce,
        "boot_id":boot, "controller":controller, "root":directory
    });
    let make_envelope = |record| {
        serde_json::json!({
            "schema":1, "repo": launch.repo, "participant": launch.member, "launch": identity,
            "boot_id":boot, "writer": controller, "supervisor": stage, "record":record
        })
    };
    let call = serde_json::json!({
        "schema":2, "kind":"oms-panel-call", "room":launch.room, "participant":launch.member,
        "parent":launch.main, "task_id":launch.task, "nonce":launch.nonce, "backend":"subreaper"
    });
    let body = crate::control::python_bytes(&call)?;
    let public = format!(".oms/artifacts/panel-{}.json", launch.member);
    let repo_root = oms_safe_fs::Root::open(store.repo())
        .map_err(|_| Error::new("dispatch repository unavailable"))?;
    create_proof_file(&repo_root, Path::new(&public), body.clone())?;
    let generation = bound_artifact(store, Path::new(&public), &body)?;
    let file = |suffix| Path::new(&launch.member).join(format!("{}-{suffix}.json", launch.member));
    create_proof_file(
        &private,
        &Path::new(&launch.member).join("identity.json"),
        crate::value::encoded(&identity)?,
    )?;
    create_proof_file(
        &private,
        &file("launch"),
        crate::value::encoded(&make_envelope(serde_json::json!({
            "call":call,"generation":generation
        })))?,
    )?;
    create_proof_file(
        &private,
        &file("process"),
        crate::value::encoded(&make_envelope(serde_json::json!({
            "pid":proof.provider.pid, "identity":proof.provider.birth, "group":proof.provider.pid
        })))?,
    )?;
    check_proof_membership(launch, proof, service, stop)?;
    recheck()?;
    let named = open(private_store.repo(), flags, Mode::empty()).map_err(Error::new)?;
    let parent_after = rustix::fs::fstat(&named).map_err(Error::new)?;
    let member_after = member_stat(&named)?;
    require(
        bound_artifact(store, Path::new(&public), &body)? == generation
            && (parent_before.st_dev, parent_before.st_ino)
                == (parent_after.st_dev, parent_after.st_ino)
            && (member_before.st_dev, member_before.st_ino)
                == (member_after.st_dev, member_after.st_ino)
            && private_dir(&member_after),
        "dispatch anchor changed before supervisor publication",
    )?;
    crate::checkpoint(stop)?;
    create_proof_file(
        &private,
        &file("supervisor"),
        crate::value::encoded(&make_envelope(serde_json::json!({
            "launch_sha256":crate::digest(&body), "pid":proof.provider.pid,
            "all_reaped":true,"exit":proof.exit
        })))?,
    )
}

// Room validates labels against its 120-character plain-text projection.
fn room_label(label: &str) -> bool {
    use unicode_general_category::{GeneralCategory as G, get_general_category};
    label.chars().count() <= 120
        && !label.starts_with(' ')
        && !label.ends_with(' ')
        && !label.contains("  ")
        && label.chars().all(|c| {
            !matches!(c, '\u{fe0e}' | '\u{fe0f}' | '\u{200d}')
                && (!c.is_whitespace() || c == ' ')
                && !matches!(
                    get_general_category(c),
                    G::LineSeparator
                        | G::ParagraphSeparator
                        | G::Control
                        | G::Format
                        | G::PrivateUse
                        | G::Surrogate
                        | G::Unassigned
                )
                && (get_general_category(c) != G::SpaceSeparator || c == ' ')
        })
}

/// The strict-binding capacity note the delegate recorded for this call. Its
/// row is joined by the unique artifact path the delegate printed on stdout; a
/// missing or unreadable index leaves the receipt without the field.
fn reported_bound_capacity(repo: &Path, stdout: &[u8]) -> Option<String> {
    let printed = String::from_utf8_lossy(stdout);
    crate::results::index_rows(repo)
        .ok()?
        .iter()
        .rev()
        .find(|row| {
            row["kind"] == "delegate"
                && row["artifact"].as_str().is_some_and(|artifact| {
                    !artifact.is_empty()
                        && printed
                            .lines()
                            .any(|line| Path::new(line).ends_with(artifact))
                })
        })?["bound_capacity"]
        .as_str()
        .map(str::to_owned)
}

#[allow(clippy::too_many_arguments)]
fn publish_call_result(
    repo: &Path,
    execution_repo: &Path,
    room: &str,
    member: &str,
    task: &str,
    role: &str,
    access: &str,
    exit: i32,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<()> {
    let store = Store::open(repo)?;
    let event_path = format!(".oms/artifacts/panel-dispatch/{member}-room-result.json");
    let tx = store.transaction("panel-room-result", std::time::Duration::from_secs(10))?;
    if let Some(event) = tx.json(Path::new(&event_path), 65536, true)? {
        drop(tx);
        return service.room_call_result(repo, room, &event, stop);
    }
    let attempts = query(
        service,
        NativeCommand::Events,
        execution_repo,
        &["list", "--json"],
        stop,
    )
    .ok();
    let mut matches = attempts.as_ref().into_iter().flat_map(array).filter(|row| {
        row["refs"]["panel_room_participant"] == member
            && row["refs"]["panel_room_id"] == room
            && row["task_id"] == task
    });
    let attempt_id = matches
        .next()
        .map(|v| text(v, "attempt_id"))
        .filter(|id| crate::identifier(id).is_ok());
    let attempt_id = if matches.next().is_none() {
        attempt_id
    } else {
        None
    };
    let index = crate::results::index_rows(execution_repo).unwrap_or_default();
    let row = attempt_id.as_ref().and_then(|id| {
        index
            .iter()
            .rev()
            .find(|row| row["kind"] == "delegate" && row["attempt_id"] == *id)
    });
    let status = row
        .and_then(|v| v["verification"].as_str())
        .filter(|v| ["passed", "failed", "not_run"].contains(v))
        .unwrap_or("not_run");
    let mut event = serde_json::json!({"kind":"call-result", "event_id":format!("result-{}", crate::digest(member.as_bytes())), "task_id":task, "call_id":member, "role":role, "access":access, "exit":exit, "verify_status":status, "verify_exit":row.and_then(|v| v["verify_exit"].as_i64()), "needs_review":access == "write"});
    if let Some(id) = attempt_id {
        event["attempt_id"] = id.into();
    }
    // Main's completion notice names the retained artifact, relative to the execution repo.
    if let Some(artifact) = row
        .and_then(|v| v["artifact"].as_str())
        .filter(|v| v.len() <= 512 && oms_command_room::safe_room_path(v))
    {
        event["artifact"] = artifact.into();
    }
    tx.write_json(Path::new(&event_path), &event, true, 65536)?;
    drop(tx);
    service.room_call_result(repo, room, &event, stop)
}

fn clear_room_result_pending(store: &Store, member: &str, stop: &AtomicBool) -> Result<()> {
    let tx = store.dispatch_transaction(stop)?;
    let snapshot = tx
        .snapshot()
        .map_err(reservation_error)?
        .ok_or_else(|| Error::new("dispatch reservation disappeared"))?;
    let mut registry = crate::decode(&snapshot, MAX_REGISTRY)?;
    let entry = registry["calls"]
        .get_mut(member)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| Error::new("dispatch reservation disappeared"))?;
    entry.remove("room_result_pending");
    tx.replace(Some(&snapshot), &crate::value::encoded(&registry)?)
        .map_err(reservation_error)?;
    Ok(())
}

/// Republish every sealed Room call result still marked pending, without a
/// new dispatch. Each replays its sealed event file, so the structured result
/// and Main's completion notice are appended at most once; a pending mark is
/// cleared only after publication, or once its Room or participant is gone.
pub fn retry_room_results(repo: &Path, service: &dyn Services, stop: &AtomicBool) -> Result<()> {
    let store = Store::open(repo)?;
    let snapshot = {
        let tx = store.dispatch_transaction(stop)?;
        tx.snapshot().map_err(reservation_error)?
    };
    if let Some(snapshot) = snapshot {
        let registry = crate::decode(&snapshot, MAX_REGISTRY)?;
        if let Some(calls) = registry["calls"].as_object() {
            for (member, entry) in calls {
                if entry["room_result_pending"] != true {
                    continue;
                }
                let Some(exit) = entry["exit"].as_i64().and_then(|v| i32::try_from(v).ok()) else {
                    continue;
                };
                let Some(room) = entry["room"].as_str() else {
                    continue;
                };
                let execution_repo = entry["execution_repo"]
                    .as_str()
                    .map(Path::new)
                    .unwrap_or(repo);
                let published = publish_call_result(
                    repo,
                    execution_repo,
                    room,
                    member,
                    &text(entry, "task_id"),
                    &text(&entry["route"], "kind"),
                    &text(&entry["route"], "access"),
                    exit,
                    service,
                    stop,
                );
                let permanent = if published.is_ok() {
                    true
                } else {
                    let state = query(
                        service,
                        NativeCommand::Room,
                        repo,
                        &["show", "--id", room, "--json"],
                        stop,
                    );
                    match state {
                        Ok(state) if state["participants"].is_array() => {
                            state["closed"] == true
                                || !array(&state["participants"])
                                    .iter()
                                    .any(|p| p["participant"] == *member && p["joined"] == true)
                        }
                        _ => query(
                            service,
                            NativeCommand::Room,
                            repo,
                            &["list", "--json"],
                            stop,
                        )
                        .ok()
                        .is_some_and(|v| {
                            v["incomplete"] == false
                                && v["rooms"].is_array()
                                && !array(&v["rooms"]).iter().any(|r| r["id"] == room)
                        }),
                    }
                };
                let clear_failed =
                    permanent && clear_room_result_pending(&store, member, stop).is_err();
                if published.is_err() || clear_failed {
                    eprintln!("warning: could not publish or clear pending Room call result");
                }
            }
        }
    }
    Ok(())
}

pub fn dispatch(
    repo: &Path,
    request: &DispatchRequest,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Value> {
    dispatch_resolving(repo, request, service, stop, &mut None)
}

/// [`dispatch`] that also reports the predecessor its own continuation check
/// accepted, so a caller describes the same worker record the result reflects.
pub fn dispatch_resolving(
    repo: &Path,
    request: &DispatchRequest,
    service: &dyn Services,
    stop: &AtomicBool,
    predecessor: &mut Option<Predecessor>,
) -> Result<Value> {
    crate::checkpoint(stop)?;
    if !request.dry_run {
        crate::parent_only()?;
    }
    crate::identifier(&request.task_id)?;
    if let Some(label) = &request.label {
        require(
            !label.trim().is_empty() && label.len() <= 480 && !label.chars().any(char::is_control),
            "label must be a bounded nonblank line",
        )?;
        crate::outbound(label.as_bytes())?;
    }
    for ident in [&request.room, &request.main, &request.main_attempt]
        .into_iter()
        .flatten()
    {
        crate::identifier(ident)?;
    }
    if let Some(alias) = &request.alias {
        require(
            !alias.is_empty()
                && alias.len() <= 8
                && alias
                    .bytes()
                    .all(|v| v.is_ascii_alphanumeric() || v == b'-'),
            "alias must be 1-8 letters, digits or hyphens",
        )?;
    }
    let store = Store::open(repo)?;
    let execution = Store::open(&request.execution_repo)?;
    let mut scopes = request
        .scopes
        .iter()
        .map(|v| oms_contract_markdown::scope::normalize(v).map_err(Error::new))
        .collect::<Result<Vec<_>>>()?;
    require(
        scopes.is_empty() || request.route.access == "write",
        "scope requires a write role",
    )?;
    scopes.sort();
    scopes.dedup();
    if request.route.access == "write" && scopes.is_empty() {
        scopes.push(".".into());
    }
    if request.continue_task.is_some() {
        require(
            WRITERS.contains(&request.route.role.as_str())
                && request.brief.is_some()
                && request.prompt.is_none(),
            "continue takes a write-capable role and brief file",
        )?;
        require(
            request.continue_task.as_deref() == Some(&request.task_id),
            "continue must retain task ID",
        )?;
    }
    for task in &request.from_task {
        crate::identifier(task)?;
    }
    require(
        request.from_task.is_empty() || request.brief.is_some(),
        "from-task requires a brief file",
    )?;
    let attempts = query(
        service,
        NativeCommand::Events,
        repo,
        &["list", "--json"],
        stop,
    )?;
    require(attempts.is_array(), "lifecycle projection unavailable")?;
    let mut resolved = request.clone();
    let continuation_note = if request.continue_task.is_some() {
        let (note, accepted) = continuation(repo, &mut resolved, &attempts, service, stop)?;
        *predecessor = Some(accepted);
        note
    } else {
        require(
            request.carried_patch.is_none(),
            "carried patches require a recorded continuation",
        )?;
        String::new()
    };
    resolved.route.freeze_snapshot()?;
    let route_snapshot_sha256 = resolved.route.snapshot_sha256()?;
    let request = &resolved;
    let (native, mut argv) = command(request, &execution)?;
    // peer-delegate enforces scope from `--scope`; Room membership alone does not.
    if native == NativeCommand::Delegate && request.route.access == "write" {
        for scope in scopes.iter().filter(|v| *v != ".") {
            argv.extend(["--scope".into(), scope.into()]);
        }
    }
    let scratch = if request.dry_run {
        None
    } else {
        Some(crate::git::Scratch::new()?)
    };
    if let Some(brief) = &request.brief {
        let mut body = crate::storage::input_named(execution.repo(), brief, MAX_PROMPT, "brief")?;
        if !request.from_task.is_empty() {
            let brief_text = std::str::from_utf8(&body).map_err(Error::new)?;
            let findings = crate::results::prior_findings(
                repo,
                &request.from_task,
                brief_text,
                service,
                stop,
            )?;
            body.extend(findings.as_bytes());
        }
        require(
            body.len() <= MAX_PROMPT,
            "brief plus prior findings exceeds panel input contract",
        )?;
        if let Some(scratch) = &scratch {
            let captured = scratch.0.join("brief.md");
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&captured)
                .map_err(Error::new)?;
            file.write_all(&body).map_err(Error::new)?;
            if let Some(position) = argv
                .iter()
                .position(|v| v == "--brief-file" || v == "--prompt-file")
            {
                argv[position + 1] = captured.into_os_string();
            } else if let Some(position) = argv.iter().position(|v| v == "--prompt") {
                argv[position + 1] = String::from_utf8(body).map_err(Error::new)?.into();
            }
        }
    }
    if let Some(carried) = &request.carried_patch
        && let Some(position) = argv.iter().position(|v| v == "--carried-patch")
    {
        let root = if carried.root.as_os_str().is_empty() {
            store.repo()
        } else {
            &carried.root
        };
        argv[position + 1] = root.join(&carried.patch).into_os_string();
    }
    if crate::routing::INDEPENDENT.contains(&request.route.role.as_str()) {
        for task in request
            .from_task
            .iter()
            .chain(std::iter::once(&request.task_id))
        {
            for writer in array(&attempts)
                .iter()
                .filter(|v| v["task_id"] == *task && v["refs"]["panel_access"] == "write")
            {
                let provider = writer["refs"]["panel_provider"]
                    .as_str()
                    .or_else(|| writer["provider"].as_str())
                    .unwrap_or_default();
                let family = service.model_family(
                    provider,
                    writer["refs"]["panel_model"].as_str().unwrap_or_default(),
                )?;
                let judge = service.model_family(
                    &request.route.candidate.provider,
                    &request.route.candidate.model,
                )?;
                require(
                    family != judge
                        || request.route.judge_note.as_deref()
                            == Some("same-family judge (owner-pinned)"),
                    "from-task requires independent model-family judgment",
                )?;
            }
        }
    }
    // Retry pending receipts before checking scopes.
    // The dispatch lock is released before reading lifecycle state or calling Room.
    if !request.dry_run {
        if let (Some(room), Some(main), Some(main_attempt)) =
            (&request.room, &request.main, &request.main_attempt)
        {
            require(
                crate::state::active_mains(array(&attempts), room, &request.route.owner)
                    .iter()
                    .any(|v| {
                        v["attempt_id"] == *main_attempt
                            && (v["refs"]["panel_room_participant"] == *main
                                || (v["refs"].get("panel_room_participant").is_none()
                                    && crate::state::main_participant(v) == *main))
                    }),
                "room caller is not the selected owner main",
            )?;
        }
        retry_room_results(repo, service, stop)?;
    }
    let room = if let Some(room) = &request.room {
        crate::identifier(room)?;
        query(
            service,
            NativeCommand::Room,
            repo,
            &["show", "--id", room, "--json"],
            stop,
        )?
    } else {
        serde_json::json!({})
    };
    let overlaps = if request.room.is_some() && request.route.access == "write" {
        scope_overlaps(&room, request.main.as_deref().unwrap_or_default(), &scopes)?
    } else {
        vec![]
    };
    require(
        overlaps.is_empty(),
        "Scope overlap: write dispatch refused; wait for delivery/read or release declarations",
    )?;
    let preview = serde_json::json!({"schema":1,"kind":"oms-panel-route","route":request.route,"route_snapshot_sha256":route_snapshot_sha256,"task_id":request.task_id,"command":native.verb(),"argv":argv.iter().map(|v| v.to_string_lossy()).collect::<Vec<_>>(),"overlaps":overlaps,"continuation_note":continuation_note,"carried_patch":request.carried_patch,"executes":false});
    if request.dry_run {
        return Ok(preview);
    }
    let room_caller = if let Some(room) = &request.room {
        let caller = request
            .main
            .as_deref()
            .ok_or_else(|| Error::new("room dispatch needs an active main"))?;
        let mains = crate::state::active_mains(array(&attempts), room, &request.route.owner);
        let selected = mains
            .iter()
            .find(|v| {
                (v["refs"]["panel_room_participant"] == caller
                    || (v["refs"].get("panel_room_participant").is_none()
                        && crate::state::main_participant(v) == caller))
                    && request
                        .main_attempt
                        .as_ref()
                        .is_some_and(|a| v["attempt_id"] == *a)
            })
            .ok_or_else(|| Error::new("room caller is not the selected owner main"))?;
        if selected["refs"].get("panel_room_participant").is_none() {
            crate::control::lineage(repo, array(&attempts), caller, service, stop, false)?;
        }
        Some((room, caller))
    } else {
        None
    };
    let member = format!("call-{}", crate::value::unique()?);
    let mut launch = serde_json::json!({"schema":2,"member":member,"task_id":request.task_id,"main":request.main,"main_attempt":request.main_attempt,
        "room":request.room,"route":request.route,"route_snapshot_sha256":route_snapshot_sha256,"scopes":scopes,"verify":request.verify,"state":"reserved","execution_repo":execution.repo(),"created_at":crate::now()});
    // The continued predecessor is claimed in the reservation transaction, so
    // a delayed retry that resolved the same attempt cannot launch twice.
    let continues = predecessor
        .as_ref()
        .filter(|_| request.continue_task.is_some())
        .map(|p| p.attempt_id.clone());
    if let Some(attempt) = &continues {
        launch["continues"] = attempt.clone().into();
    }
    let reservation = crate::value::encoded(&launch)?;
    let reservation_generation = {
        let tx = store.dispatch_transaction(stop)?;
        let snapshot = tx.snapshot().map_err(reservation_error)?;
        let mut registry = snapshot
            .as_deref()
            .map(|raw| crate::decode(raw, MAX_REGISTRY))
            .transpose()?
            .unwrap_or_else(|| serde_json::json!({"schema":1,"calls":{}}));
        require(
            registry["schema"] == 1 && registry["calls"].is_object(),
            "invalid dispatch reservations",
        )?;
        let calls = registry["calls"].as_object_mut().unwrap();
        if let Some(attempt) = &continues {
            require(
                !calls
                    .values()
                    .any(|call| call["continues"] == attempt.as_str()),
                "predecessor was already continued by another dispatch; continue from its result instead",
            )?;
        }
        let (running, awaiting) = wip_counts(request, array(&attempts), calls);
        if request.route.access == "write" {
            check_wip(running, awaiting, request.continue_task.is_some())?;
        }
        tx.artifact(&member, "launch", &reservation)
            .map_err(reservation_error)?;
        registry["calls"][&member] = launch.clone();
        tx.replace(snapshot.as_deref(), &crate::value::encoded(&registry)?)
            .map_err(reservation_error)?;
        (cfg!(target_os = "linux")
            && native == NativeCommand::Delegate
            && request.route.access == "write"
            && matches!(
                request.route.candidate.provider.as_str(),
                "codex" | "claude" | "antigravity"
            ))
        .then(|| {
            let name = format!(".oms/artifacts/panel-dispatch/{member}-launch.json");
            bound_artifact(&store, Path::new(&name), &reservation).ok()
        })
        .flatten()
    };
    if let Some((room, caller)) = room_caller {
        let mut join = crate::services::args(&[
            "join",
            "--id",
            room,
            "--participant",
            &member,
            "--provider",
            &request.route.candidate.provider,
            "--role",
            &request.route.kind,
            "--parent",
            caller,
            "--task-id",
            &request.task_id,
        ]);
        if let Some(label) = request.label.as_deref().filter(|label| room_label(label)) {
            join.push(format!("--label={label}").into());
        }
        for scope in &scopes {
            join.extend(["--owns".into(), scope.into()]);
        }
        // Room join rechecks scopes atomically under the canonical room writer lock.
        service
            .command(NativeCommand::Room, repo, &join, stop)?
            .success()?;
    }
    let mut execution_request = ExecutionRequest::new(argv, execution.repo());
    execution_request.environment = oms_command_peer::dispatch_context::DispatchContext {
        task_id: request.task_id.clone(),
        parent_attempt_id: request.main_attempt.clone(),
        room_id: request.room.clone(),
        panel: Some(oms_command_peer::dispatch_context::PanelDispatch {
            role: Some(request.route.kind.clone()),
            strategy: Some(request.route.role.clone()),
            owner: Some(request.route.owner.clone()),
            purpose: Some(request.route.purpose.clone()),
            workload: Some(request.route.workload.clone()),
            access: Some(request.route.access.clone()),
            label: request.label.clone(),
            alias: request.alias.clone(),
            participant: request.room.as_ref().map(|_| member.clone()),
            continues: request
                .carried_patch
                .as_ref()
                .map(|patch| patch.attempt.clone()),
            ..Default::default()
        }),
    }
    .environment();
    execution_request.environment.extend([
        ("OMS_PANEL_REPO".into(), store.repo().into()),
        ("OMS_ROOM_REPO".into(), store.repo().into()),
        (
            "OMS_PANEL_EXPLICIT_TARGET".into(),
            if request.route.explicit_target {
                "1"
            } else {
                "0"
            }
            .into(),
        ),
    ]);
    // A Main's issued operation is its own; peer mints one per dispatched call.
    execution_request.remove_environment = crate::services::args(&[
        "OMS_ATTEMPT_ID",
        "OMS_OPERATION_ID",
        "OMS_PANEL_NO_WEB",
        "OMS_RESUME_USAGE_BASELINE",
        "OMS_PANEL_CONTINUES",
        "OMS_PANEL_LABEL",
        "OMS_PANEL_ALIAS",
        "OMS_PANEL_MAIN_PARTICIPANT",
    ]);
    // A routing-profile binding hands peer the exact tuple digest it must
    // launch verbatim, and the registered account home it bound; any other
    // route clears inherited markers.
    let strict = request
        .route
        .snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.strict_binding.as_ref());
    for (key, value) in [
        (
            oms_command_peer::providers::BOUND_TUPLE_ENV,
            strict.map(|_| request.route.tuple_sha256()).transpose()?,
        ),
        (
            oms_command_peer::providers::BOUND_ACCOUNT_ENV,
            strict.and_then(|s| {
                s["selected"]["account_home_sha256"]
                    .as_str()
                    .map(str::to_owned)
            }),
        ),
    ] {
        match value {
            Some(value) => execution_request
                .environment
                .push((key.into(), value.into())),
            None => execution_request.remove_environment.push(key.into()),
        }
    }
    if request.room.is_some() {
        execution_request.environment.push((
            "OMS_ROOM_ADMITTED_PARTICIPANT".into(),
            member.clone().into(),
        ));
    }
    if let Some(main) = &request.main {
        execution_request
            .environment
            .push(("OMS_PANEL_MAIN_PARTICIPANT".into(), main.into()));
    }
    execution_request.environment.push((
        "OMS_PANEL_GRAPH_SCOPES".into(),
        serde_json::to_string(&scopes).map_err(Error::new)?.into(),
    ));
    execution_request
        .remove_environment
        .push("OMS_PANEL_CONTINUATION".into());
    if let Some(carried) = &request.carried_patch {
        let context =
            serde_json::json!({"patch":carried.patch,"sha256":carried.sha256,"base":carried.base});
        execution_request.environment.push((
            "OMS_PANEL_CONTINUATION".into(),
            serde_json::to_string(&context).map_err(Error::new)?.into(),
        ));
    }
    if let Some(previous) = predecessor
        .as_ref()
        .filter(|_| request.continue_task.is_some())
    {
        execution_request
            .environment
            .retain(|(name, _)| name != "OMS_PANEL_CONTINUES");
        execution_request.environment.push((
            "OMS_PANEL_CONTINUES".into(),
            previous.attempt_id.clone().into(),
        ));
    }
    if request.no_web && request.route.role == "researcher" {
        execution_request
            .environment
            .push(("OMS_PANEL_NO_WEB".into(), "1".into()));
    }
    let protected = reservation_generation.and_then(|generation| {
        let (room, main) = room_caller?;
        let main_attempt = request.main_attempt.as_ref()?;
        let mut mains = array(&attempts)
            .iter()
            .filter(|row| row["attempt_id"] == *main_attempt);
        let row = mains.next()?;
        let mut binding = DispatchLaunch {
            nonce: crate::value::unique().ok()?,
            repo: store.repo().to_owned(),
            execution: execution.repo().to_owned(),
            room: room.to_owned(),
            main: main.to_owned(),
            main_attempt: main_attempt.to_owned(),
            main_created: row["created_at"].as_str()?.to_owned(),
            main_provider: request.route.owner.clone(),
            member: member.clone(),
            task: request.task_id.clone(),
            provider: request.route.candidate.provider.clone(),
            membership_sha256: String::new(),
            reservation_sha256: crate::digest(&reservation),
            reservation_generation: generation,
        };
        if mains.next().is_some() || !main_row_matches(row, &binding) {
            return None;
        }
        binding.membership_sha256 = membership(&binding, service, stop).ok()?;
        let path = format!(".oms/artifacts/panel-dispatch/{member}-launch.json");
        (bound_artifact(&store, Path::new(&path), &reservation).ok()? == generation)
            .then_some(binding)
    });
    let (output, proof) = service.dispatch_context(native, &execution_request, protected.as_ref(), stop).map_err(|e| Error {
        publication_uncertain:true,
        code:e.code,
        ..Error::new(format!("dispatch {member} execution unconfirmed; preserve reservation and inspect before retry: {}",e.message))
    })?;
    // Execution has returned; persist its acknowledgement even after cancellation.
    let settlement_stop = AtomicBool::new(false);
    let settlement = || -> Result<Value> {
        let tx = store.dispatch_transaction(&settlement_stop)?;
        let snapshot = tx
            .snapshot()
            .map_err(reservation_error)?
            .ok_or_else(|| Error::new("dispatch reservation disappeared"))?;
        let mut registry = crate::decode(&snapshot, MAX_REGISTRY)?;
        let entry = registry
            .get("calls")
            .and_then(Value::as_object)
            .and_then(|calls| calls.get(&member));
        require(
            registry["schema"] == 1
                && entry.is_some_and(|entry| {
                    entry.is_object()
                        && matches!(
                            entry["state"].as_str(),
                            Some("reserved" | "running" | "unknown")
                        )
                        && launch
                            .as_object()
                            .unwrap()
                            .iter()
                            .all(|(key, value)| key == "state" || entry.get(key) == Some(value))
                }),
            "dispatch settlement lost its admitted identity; preserve state and reconcile before retry",
        )?;
        let state = if output.cleanup_complete && output.output_complete && !output.limited {
            "awaiting"
        } else {
            "unknown"
        };
        registry["calls"][&member]["state"] = state.into();
        registry["calls"][&member]["exit"] = output.code.into();
        if state == "awaiting" && request.room.is_some() {
            registry["calls"][&member]["room_result_pending"] = true.into();
        }
        tx.replace(Some(&snapshot), &crate::value::encoded(&registry)?)
            .map_err(reservation_error)?;
        // Only a protected dispatch proof establishes whole-tree containment;
        // `cleanup_complete` alone may cover just the process group.
        let supervision = if proof.is_some() {
            WHOLE_TREE
        } else {
            "unproven"
        };
        let mut receipt = serde_json::json!({"schema":1,"member":member,"task_id":request.task_id,"exit":output.code,"cleanup_complete":output.cleanup_complete,"output_complete":output.output_complete,"supervision":supervision,"state":state,"route_snapshot":request.route.snapshot,"route_snapshot_sha256":route_snapshot_sha256});
        if let Some(note) = strict
            .is_some()
            .then(|| reported_bound_capacity(execution.repo(), &output.stdout))
            .flatten()
        {
            receipt["bound_capacity"] = note.into();
        }
        tx.artifact(&member, "process", &crate::value::encoded(&receipt)?)
            .map_err(reservation_error)?;
        drop(tx);
        if state == "awaiting"
            && output.code == 0
            && let Some((launch, proof)) = protected.as_ref().zip(proof.as_ref())
        {
            let _ = publish_stop_proof(&store, launch, proof, &reservation, service, stop);
        }
        if state == "awaiting"
            && let Some(room) = &request.room
        {
            if publish_call_result(
                repo,
                execution.repo(),
                room,
                &member,
                &request.task_id,
                &request.route.kind,
                &request.route.access,
                output.code,
                service,
                &settlement_stop,
            )
            .is_err()
            {
                eprintln!("warning: could not publish Room call result; retry is pending");
            } else if clear_room_result_pending(&store, &member, &settlement_stop).is_err() {
                eprintln!("warning: could not clear pending Room call result");
            }
        }
        Ok(receipt)
    };
    settlement().map_err(|error| Error {
        publication_uncertain: true,
        ..error
    })
}

const DISPATCH_RECORDS: &str = ".oms/artifacts/panel-dispatch";

/// Receipt `supervision` value for a whole-tree contained exit.
const WHOLE_TREE: &str = "whole_tree";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
    Settled,
    /// Cleanup completed only for a scope narrower than the whole process
    /// tree, such as a process group: a descendant may still be live.
    Partial,
    Unsettled,
}

/// The dispatch's own settlement receipt for `member`: its supervised process
/// returned with complete cleanup and output under whole-tree supervision. A
/// missing, `unknown` or incomplete receipt is not a settled exit.
fn settled_exit(store: &Store, member: &str, task: &str) -> Exit {
    if crate::identifier(member).is_err() {
        return Exit::Unsettled;
    }
    match store
        .json_owned(
            Path::new(&format!("{DISPATCH_RECORDS}/{member}-process.json")),
            MAX_REGISTRY,
        )
        .ok()
        .flatten()
    {
        Some(v)
            if v["member"] == member
                && v["task_id"] == task
                && v["state"] == "awaiting"
                && v["cleanup_complete"] == true
                && v["output_complete"] == true
                && v["exit"].as_i64().is_some() =>
        {
            if v["supervision"] == WHOLE_TREE {
                Exit::Settled
            } else {
                Exit::Partial
            }
        }
        _ => Exit::Unsettled,
    }
}

/// Worker rows a dispatch into another checkout recorded in that checkout's
/// lifecycle store, each with the store root holding its index and patch. The
/// worker can write its checkout, so a row counts only when this state
/// repository's registry recorded the same member, task and main attempt for
/// that canonical execution repository, for the dispatch's own Room and owner.
/// The process receipt names only member and task, so a member matching more
/// than one checkout row is ambiguous and refused.
fn execution_workers(
    repo: &Path,
    task: &str,
    room: Option<&str>,
    owner: &str,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Vec<(Value, PathBuf)>> {
    let state = std::fs::canonicalize(repo).map_err(Error::new)?;
    let registry = Store::open(repo)?
        .json(
            Path::new(&format!("{DISPATCH_RECORDS}/reservations.json")),
            MAX_REGISTRY,
            true,
        )?
        .unwrap_or_default();
    let mut members = std::collections::BTreeMap::<PathBuf, Vec<(&str, &Value)>>::new();
    for (member, entry) in registry["calls"].as_object().into_iter().flatten() {
        if entry["task_id"] != task
            || entry["member"] != member.as_str()
            || entry["room"].as_str() != room
            || entry["route"]["owner"] != owner
        {
            continue;
        }
        let Some(execution) = entry["execution_repo"]
            .as_str()
            .and_then(|v| std::fs::canonicalize(v).ok())
            .filter(|v| *v != state)
        else {
            continue;
        };
        members
            .entry(execution)
            .or_default()
            .push((member, &entry["main_attempt"]));
    }
    let mut rows = Vec::new();
    for (execution, members) in members {
        let attempts = query(
            service,
            NativeCommand::Events,
            &execution,
            &["list", "--json"],
            stop,
        )?;
        for (member, main) in members {
            let mut matched = array(&attempts).iter().filter(|row| {
                row["task_id"] == task
                    && row["refs"]["panel_room_participant"] == member
                    && row["parent_attempt_id"] == *main
                    && worker_bound(row, room, owner)
            });
            if let Some(row) = matched.next() {
                require(
                    matched.next().is_none(),
                    "prior worker is ambiguous: one dispatch matches several checkout attempts; salvage it",
                )?;
                rows.push((row.clone(), execution.clone()));
            }
        }
    }
    Ok(rows)
}

/// The worker row itself records this dispatch's Room and owner. Parent
/// lineage alone does not bind it: another owner's or Room's dispatch can share
/// the parent, and a reservation match binds only the registry entry.
fn worker_bound(row: &Value, room: Option<&str>, owner: &str) -> bool {
    row["refs"]["panel_owner"] == owner && row["refs"]["panel_room_id"].as_str() == room
}

/// A dispatched write-capable attempt: the one candidate set both predecessor
/// selection and its recorded route defaults draw from.
fn continued_row(v: &Value) -> bool {
    let role = text(&v["refs"], "panel_role");
    v["refs"]["panel_access"] == "write" || (!role.is_empty() && WRITERS.contains(&role.as_str()))
}

/// State-store attempts plus bound worker rows from execution checkouts.
fn with_execution_workers(attempts: &[Value], foreign: &[(Value, PathBuf)]) -> Vec<Value> {
    let mut all = attempts.to_vec();
    for (row, _) in foreign {
        if !all.iter().any(|v| v["attempt_id"] == row["attempt_id"]) {
            all.push(row.clone());
        }
    }
    all
}

#[allow(clippy::too_many_arguments)]
fn continuation_lineage<'a>(
    repo: &Path,
    attempts: &'a [Value],
    owner: &str,
    main: Option<&str>,
    main_attempt: &str,
    room: Option<&str>,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<(&'a Value, std::collections::BTreeSet<String>)> {
    let parents = crate::control::lineage(repo, attempts, main_attempt, service, stop, false)?;
    let selected = attempts
        .iter()
        .find(|v| v["attempt_id"] == main_attempt)
        .ok_or_else(|| Error::new("owning main absent"))?;
    require(
        selected["provider"] == owner
            && room.is_none_or(|r| selected["refs"]["panel_room_id"] == r)
            && main.is_none_or(|m| crate::state::main_participant(selected) == m),
        "continuation main does not match the dispatch owner, room or participant",
    )?;
    Ok((selected, parents))
}

/// Resolve only the newest terminal worker owned by this main. Unpaired salvage
/// or an unverified outcome refuses rather than silently discarding prior work.
/// Returns the continuation note and the accepted predecessor.
pub fn continuation(
    repo: &Path,
    request: &mut DispatchRequest,
    attempts: &Value,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<(String, Predecessor)> {
    let main = request
        .main_attempt
        .as_deref()
        .ok_or_else(|| Error::new("continue requires the owning main attempt"))?;
    let (selected_main, parents) = continuation_lineage(
        repo,
        array(attempts),
        &request.route.owner,
        request.main.as_deref(),
        main,
        request.room.as_deref(),
        service,
        stop,
    )?;
    let proof_attempts = crate::results::attempts_with_main_binding(array(attempts), selected_main);
    let foreign = execution_workers(
        repo,
        &request.task_id,
        request.room.as_deref(),
        &request.route.owner,
        service,
        stop,
    )?;
    let all = with_execution_workers(array(attempts), &foreign);
    let state_store = Store::open(repo)?;
    let registry = state_store
        .json(
            Path::new(&format!("{DISPATCH_RECORDS}/reservations.json")),
            MAX_REGISTRY,
            true,
        )?
        .unwrap_or_default();
    let workers = all
        .iter()
        .filter(|v| v["task_id"] == request.task_id && continued_row(v));
    let mut earlier = workers
        .clone()
        .filter(|v| {
            parents.contains(&text(v, "parent_attempt_id"))
                && worker_bound(v, request.room.as_deref(), &request.route.owner)
        })
        .collect::<Vec<_>>();
    if earlier.is_empty() && workers.clone().next().is_some() {
        return Err(Error::new(
            "prior worker belongs to another owner, Main or Room; continuation refused",
        ));
    }
    require(
        !earlier.is_empty(),
        "prior worker absent for this owner, Room and task",
    )?;
    earlier.sort_by_key(|v| (text(v, "created_at"), text(v, "attempt_id")));
    // A process receipt names only member and task: it may vouch for one row.
    let mut members = std::collections::BTreeSet::new();
    require(
        earlier.iter().all(|v| {
            let member = text(&v["refs"], "panel_room_participant");
            member.is_empty() || members.insert(member)
        }),
        "prior worker is ambiguous: one dispatch matches several attempts; salvage it",
    )?;
    let mut partial = false;
    let confirmed = earlier.iter().all(|v| {
        let exit = settled_exit(
            &state_store,
            &text(&v["refs"], "panel_room_participant"),
            &request.task_id,
        );
        let settled = || exit == Exit::Settled;
        let confirmed = (|| {
            // A checkout row's own terminal state is worker-writable evidence.
            if foreign
                .iter()
                .any(|(row, _)| row["attempt_id"] == v["attempt_id"])
            {
                return (v["terminal"] == true || v["state"] == "review") && settled();
            }
            // A dispatch this repository recorded must also have settled.
            let dispatched = registry["calls"]
                .get(text(&v["refs"], "panel_room_participant"))
                .is_some();
            (v["terminal"] == true && (!dispatched || settled()))
                || (v["state"] == "review"
                    && (crate::control::stopped(repo, v, &proof_attempts).is_ok() || settled()))
        })();
        partial |= !confirmed && exit == Exit::Partial;
        confirmed
    });
    require(
        !partial,
        "prior worker's exit has no whole-tree containment proof (process-group cleanup is ambiguous), so a descendant may still be live; salvage it",
    )?;
    require(
        confirmed,
        "prior worker is live or its termination is unconfirmed; wait for its settled exit or salvage it",
    )?;
    let last = earlier[earlier.len() - 1];
    let attempt = text(last, "attempt_id");
    crate::identifier(&attempt)?;
    let record_sha256 = route_record_digest(last);
    require(
        request.predecessor.as_ref().is_none_or(|bound| {
            bound.attempt_id == attempt && bound.record_sha256 == record_sha256
        }),
        "continued predecessor changed since its route was bound; continuation refused",
    )?;
    let root = foreign
        .iter()
        .find(|(row, _)| row["attempt_id"] == attempt.as_str())
        .map_or_else(|| repo.to_owned(), |(_, root)| root.clone());
    let rows = crate::results::index_rows(&root)?;
    let latest = rows.iter().rev().find(|v| {
        v["task_id"] == request.task_id && v["attempt_id"] == attempt && v["kind"] == "delegate"
    });
    let eligible = latest.is_some_and(|v| {
        v.get("guard")
            .is_none_or(|g| g.is_null() || g == false || g == "")
            && v["reason_code"] != "worker_authority_violation"
            && (v["exit"] == 0
                || (last["reason_code"] == "verification_failed"
                    && v["verify_exit"]
                        .as_i64()
                        .is_some_and(|n| (1..124).contains(&n))))
    });
    let store = Store::open(&root)?;
    let selected = if last["state"] != "done" && !eligible {
        if let Some(meta) = crate::salvage::continuation_patch(&store, &request.task_id, &attempt)?
        {
            Some(meta)
        } else {
            require(
                crate::salvage::verified_empty(repo, last, &proof_attempts, service, stop)?,
                "stopped write work is not transferred by --continue; salvage and inspect the stopped attempt first",
            )?;
            None
        }
    } else {
        require(
            eligible,
            "previous delegate outcome cannot be verified; continuation refused",
        )?;
        latest.cloned()
    };
    let mut note = String::new();
    let mut carried = None;
    if let Some(row) = selected {
        let body = crate::results::verified_patch(&store, &row)?;
        if !body.is_empty() {
            crate::outbound(&body)?;
            let base = text(&row, "base_sha");
            require(
                (7..=64).contains(&base.len()) && crate::hex(&base, base.len()),
                "previous patch has no recorded base; continuation refused",
            )?;
            if crate::git::applies(service, &request.execution_repo, &body, true, stop)? {
                note = "previous patch is already part of HEAD; continue from it".into();
            } else {
                let head = crate::git::text(
                    service,
                    &request.execution_repo,
                    &["rev-parse", "--verify", "HEAD^{commit}"],
                    stop,
                )?;
                let resolved = crate::git::run(
                    service,
                    &request.execution_repo,
                    &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
                    None,
                    None,
                    stop,
                )?;
                require(
                    resolved.cleanup_complete && resolved.output_complete && !resolved.limited,
                    "continuation base resolution incomplete",
                )?;
                if resolved.code == 0 {
                    let base_full = String::from_utf8(resolved.stdout).map_err(Error::new)?;
                    if base_full.trim() != head {
                        let clean = crate::git::applies(
                            service,
                            &request.execution_repo,
                            &body,
                            false,
                            stop,
                        )?;
                        require(
                            request.allow_stale_base || clean,
                            "continued patch base differs from HEAD and does not apply cleanly; start a fresh dispatch with --from-task or explicitly use --allow-stale-base",
                        )?;
                        note = format!(
                            "continued patch base {base} differs from HEAD {head}; {}",
                            if request.allow_stale_base {
                                "--allow-stale-base was given"
                            } else {
                                "carried patch applies cleanly"
                            }
                        );
                    }
                } else {
                    note = format!(
                        "recorded continuation base {base} is not in this checkout; drift was not checked"
                    );
                }
                carried = Some(CarriedPatch {
                    patch: text(&row, "patch"),
                    sha256: text(&row, "patch_sha256"),
                    base,
                    attempt: attempt.clone(),
                    root: root.clone(),
                });
            }
        }
    }
    require(
        request
            .carried_patch
            .as_ref()
            .is_none_or(|v| Some(v) == carried.as_ref()),
        "explicit carried patch differs from recorded continuation",
    )?;
    request.carried_patch = carried;
    // Native session storage and account provenance are independent authority;
    // without an injected proof, a fresh worker receives the verified patch.
    require(
        request.resume_session.is_none(),
        "native resume requires independently verified session/account provenance",
    )?;
    Ok((
        note,
        Predecessor {
            attempt_id: attempt,
            record_sha256,
        },
    ))
}

/// The predecessor a continuation check accepted, with the digest of its
/// attempt record as that check read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Predecessor {
    pub attempt_id: String,
    pub record_sha256: String,
}

/// Digest of the attempt-record content continuation defaults draw from: the
/// attempt id, row provider and every recorded ref (account, provider, model,
/// effort and the rest), key-sorted, so a ref rewritten on the same attempt
/// is a different record.
fn route_record_digest(row: &Value) -> String {
    let refs = row["refs"]
        .as_object()
        .into_iter()
        .flatten()
        .collect::<std::collections::BTreeMap<_, _>>();
    let record = serde_json::json!([row["attempt_id"], row["provider"], refs]);
    crate::digest(record.to_string().as_bytes())
}

#[derive(Debug, Clone, Default)]
pub struct ContinuationDefaults {
    pub attempt_id: String,
    pub member: String,
    pub role: String,
    pub scopes: Vec<String>,
    pub workload: Option<String>,
    pub verify: Option<String>,
    pub purpose: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub account: Option<String>,
    /// A recorded account binding named a provider other than the recorded
    /// one; the binding is dropped from `account` but stays unresolved evidence.
    pub account_conflict: bool,
    /// [`Predecessor::record_sha256`] of the record these defaults were read from.
    pub record_sha256: String,
}

/// Provider, model, effort and bound account of a route; the account is the
/// recorded binding, never served-account evidence.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct RouteTuple {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub account: Option<String>,
}
impl RouteTuple {
    pub fn of(route: &Route) -> Self {
        Self {
            provider: route.candidate.provider.clone(),
            model: route.candidate.model.clone(),
            effort: route.candidate.effort.clone(),
            account: route.account.clone(),
        }
    }
}

/// Report-only comparison with reusing the exact predecessor accepted by the
/// final [`dispatch_resolving`] check; defaults read from another attempt, or
/// from the same attempt whose record has since changed, are not its evidence. `reusable` means only that current
/// policy, preferring the predecessor's provider and account, resolves the same
/// tuple; it grants no launch authority and establishes no session resume,
/// served account or cache hit. The report carries no recorded route string or
/// attempt id: a closed `status` and `reason` code and SHA-256 digests of the
/// accepted attempt id and of the recorded tuple's JSON. The shadow runs only
/// when the tuple and its account evidence are resolved and no operator
/// override applies. `accounts_configured` answers from the caller's existing
/// allocation evidence and is `None` when that evidence is unresolved. A panic
/// anywhere in the comparison is `unknown`/`shadow_error`, never a failure.
pub fn route_affinity(
    accepted: &Predecessor,
    defaults: Option<&ContinuationDefaults>,
    overridden: bool,
    accounts_configured: impl Fn(&str) -> Option<bool>,
    shadow: impl FnOnce(&RouteTuple) -> Result<Route>,
) -> Value {
    let report = |status: &str, reason: &str, tuple: Option<&RouteTuple>| {
        serde_json::json!({
            "schema": 1,
            "kind": "oms-panel-route-affinity",
            "status": status,
            "reason": reason,
            "predecessor_attempt_sha256": crate::digest(accepted.attempt_id.as_bytes()),
            "predecessor_tuple_sha256": tuple
                .and_then(|t| serde_json::to_vec(t).ok())
                .map(|bytes| crate::digest(&bytes)),
        })
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let same_attempt = defaults.filter(|d| d.attempt_id == accepted.attempt_id);
        let recorded = same_attempt.filter(|d| d.record_sha256 == accepted.record_sha256);
        let tuple = recorded.and_then(|d| {
            Some(RouteTuple {
                provider: d.provider.clone()?,
                model: d.model.clone()?,
                effort: d.effort.clone()?,
                account: d.account.clone(),
            })
        });
        let (status, reason) = match (recorded, &tuple) {
            _ if overridden => ("overridden", "operator_route_override"),
            _ if defaults.is_none() => ("unknown", "predecessor_dispatch_unrecorded"),
            (None, _) if same_attempt.is_none() => ("unknown", "predecessor_not_newest_dispatch"),
            (None, _) => ("unknown", "predecessor_record_changed"),
            (Some(d), _) if d.account_conflict => ("unknown", "account_binding_conflict"),
            (_, None) => ("unknown", "predecessor_route_unrecorded"),
            (_, Some(tuple)) => match accounts_configured(&tuple.provider) {
                None => ("unknown", "account_registry_unresolved"),
                Some(true) if tuple.account.is_none() => ("unknown", "account_binding_unrecorded"),
                Some(_) => match shadow(tuple) {
                    Ok(route) if RouteTuple::of(&route) == *tuple => {
                        ("reusable", "policy_resolves_predecessor")
                    }
                    Ok(_) => ("ineligible", "policy_re_resolves_predecessor"),
                    Err(_) => ("ineligible", "policy_excludes_predecessor"),
                },
            },
        };
        report(status, reason, tuple.as_ref())
    }))
    .unwrap_or_else(|_| report("unknown", "shadow_error", None))
}

/// Current-policy allocation for an affinity shadow. The full candidate set is
/// kept so exclusions that depend on alternatives (the weekly cap) still apply;
/// the predecessor provider is only preferred, and narrowed solely for a
/// recorded account binding, as continuation routing does.
#[allow(clippy::too_many_arguments)]
pub fn affinity_shadow(
    policy: &crate::routing::Policy,
    owner: &str,
    role: &str,
    workload: Option<&str>,
    access: &str,
    purpose: Option<&str>,
    base: &crate::routing::RoutingInputs,
    tuple: &RouteTuple,
) -> Result<Route> {
    let mut inputs = base.clone();
    if tuple.account.is_some()
        && let Some(installed) = inputs.installed.as_mut()
    {
        installed.retain(|p| *p == tuple.provider);
    }
    inputs.preferred = Some(tuple.provider.clone());
    inputs.explicit_target = false;
    inputs.requested_account = tuple.account.clone();
    inputs.requested_model = None;
    inputs.requested_effort = None;
    crate::routing::allocate(policy, owner, role, workload, access, purpose, &inputs)
}

/// Inherit role, recorded scopes, workload, verifier and purpose from the newest
/// owned write dispatch for this owner lineage and task. Preserves empty recorded
/// scope lists rather than silently widening them to repository-wide `"."`.
#[allow(clippy::too_many_arguments)]
pub fn continuation_defaults(
    repo: &Path,
    owner: &str,
    main: Option<&str>,
    main_attempt: Option<&str>,
    task_id: &str,
    room_id: Option<&str>,
    service: &dyn Services,
    stop: &AtomicBool,
) -> Result<Option<ContinuationDefaults>> {
    crate::identifier(owner)?;
    crate::identifier(task_id)?;
    let store = Store::open(repo)?;
    let attempts = query(
        service,
        NativeCommand::Events,
        repo,
        &["list", "--json"],
        stop,
    )?;
    let attempt_rows = array(&attempts);
    let main_id = main_attempt.map(str::to_owned).or_else(|| {
        attempt_rows
            .iter()
            .filter(|v| {
                (v["tool"] == "panel-main" || v["refs"]["panel_role"] == "main")
                    && !crate::state::TERMINAL_STATES.contains(&text(v, "state").as_str())
                    && v["refs"]["panel_owner"]
                        .as_str()
                        .or_else(|| v["provider"].as_str())
                        == Some(owner)
                    && main.is_none_or(|m| crate::state::main_participant(v) == m)
                    && room_id.is_none_or(|r| v["refs"]["panel_room_id"] == r)
            })
            .max_by_key(|v| (text(v, "created_at"), text(v, "attempt_id")))
            .and_then(|v| v["attempt_id"].as_str().map(str::to_owned))
    });
    let parents: std::collections::BTreeSet<String> = if let Some(att) = main_id.as_deref() {
        continuation_lineage(repo, attempt_rows, owner, main, att, room_id, service, stop)?.1
    } else if main.is_none() && room_id.is_none() {
        attempt_rows
            .iter()
            .filter(|v| {
                (v["tool"] == "panel-main" || v["refs"]["panel_role"] == "main")
                    && v["refs"]["panel_room_participant"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty())
                    && v["refs"]["panel_owner"]
                        .as_str()
                        .or_else(|| v["provider"].as_str())
                        == Some(owner)
            })
            .filter_map(|v| v["attempt_id"].as_str().map(str::to_owned))
            .collect()
    } else {
        return Ok(None);
    };

    let foreign = execution_workers(repo, task_id, room_id, owner, service, stop)?;
    let all = with_execution_workers(attempt_rows, &foreign);
    let mut owned = all
        .iter()
        .filter(|v| {
            v["task_id"] == task_id
                && continued_row(v)
                && parents.contains(&text(v, "parent_attempt_id"))
                && worker_bound(v, room_id, owner)
        })
        .collect::<Vec<_>>();
    owned.sort_by_key(|v| (text(v, "created_at"), text(v, "attempt_id")));

    let room_participants = if let Some(room) = room_id {
        let state = query(
            service,
            NativeCommand::Room,
            repo,
            &["show", "--id", room, "--json"],
            stop,
        )?;
        array(&state["participants"])
            .iter()
            .filter(|v| !text(v, "participant").is_empty())
            .map(|v| (text(v, "participant"), v.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    } else {
        std::collections::BTreeMap::new()
    };

    if let Some(row) = owned.into_iter().next_back() {
        // A checkout row's refs are worker-writable: only its registry-bound
        // member and its final account are used; other route evidence comes
        // from the dispatch records.
        let checkout = foreign
            .iter()
            .any(|(other, _)| other["attempt_id"] == row["attempt_id"]);
        let member = text(&row["refs"], "panel_room_participant");
        let refs = if checkout { &Value::Null } else { &row["refs"] };

        let public_launch = if !member.is_empty() {
            store
                .json(
                    Path::new(&format!(
                        ".oms/artifacts/panel-dispatch/{member}-launch.json"
                    )),
                    65536,
                    true,
                )
                .ok()
                .flatten()
        } else {
            None
        };
        let private_launch = if !member.is_empty() {
            crate::control::private_record(repo, &member, "launch").ok()
        } else {
            None
        };

        let extract_scopes = |v: &Value| -> Option<Vec<String>> {
            v.get("scopes").and_then(|s| s.as_array()).map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
        };

        let scopes = private_launch
            .as_ref()
            .and_then(|v| extract_scopes(v).or_else(|| extract_scopes(&v["rework"])))
            .or_else(|| public_launch.as_ref().and_then(extract_scopes))
            .or_else(|| room_participants.get(&member).and_then(extract_scopes))
            .unwrap_or_default();

        let pick = |key: &str, ref_key: &str| -> Option<String> {
            private_launch
                .as_ref()
                .and_then(|v| {
                    v["route"][key]
                        .as_str()
                        .or_else(|| v[key].as_str())
                        .or_else(|| v["route"]["candidate"][key].as_str())
                })
                .or_else(|| {
                    public_launch.as_ref().and_then(|v| {
                        v["route"][key]
                            .as_str()
                            .or_else(|| v[key].as_str())
                            .or_else(|| v["route"]["candidate"][key].as_str())
                    })
                })
                .or_else(|| refs[ref_key].as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };

        let verify = private_launch
            .as_ref()
            .and_then(|v| v["verify"].as_str())
            .or_else(|| public_launch.as_ref().and_then(|v| v["verify"].as_str()))
            .filter(|v| !v.is_empty())
            .map(str::to_owned);

        // `panel_account` is `provider:id` or a legacy bare `id`.
        let role = if checkout {
            text(
                &public_launch
                    .as_ref()
                    .map_or(Value::Null, |v| v["route"].clone()),
                "role",
            )
        } else {
            text(refs, "panel_role")
        };
        let role = if role.is_empty() {
            "worker".to_owned()
        } else {
            role
        };
        let launched_account = public_launch.as_ref().and_then(|v| {
            let route = &v["route"];
            Some(format!(
                "{}:{}",
                route["provider"].as_str()?,
                route["account"].as_str().filter(|v| !v.is_empty())?
            ))
        });
        // The attempt's final account, recorded after any capacity retry moved
        // it off the launch binding, is the one the continuation inherits.
        // A checkout row's account naming another provider than its launch is
        // not evidence; the launch binding stands.
        let final_account = row["refs"]["panel_account"]
            .as_str()
            .filter(|v| !v.is_empty())
            .filter(|v| {
                !checkout
                    || launched_account.as_deref().is_none_or(|launched| {
                        launched.split_once(':').map(|(p, _)| p)
                            == v.split_once(':').map(|(p, _)| p)
                    })
            });
        let raw = final_account
            .or(launched_account.as_deref().filter(|_| checkout))
            .unwrap_or_default();
        let (account_provider, account) = match raw.split_once(':') {
            Some((p, id)) if !p.is_empty() && !id.is_empty() => {
                (Some(p.to_owned()), Some(id.to_owned()))
            }
            _ => (None, Some(raw.to_owned()).filter(|v| !v.is_empty())),
        };
        let recorded = pick("provider", "panel_provider")
            .or_else(|| row["provider"].as_str().map(str::to_owned));
        // A binding to another provider than the recorded one is inconsistent: drop it.
        let account_conflict = account.is_some()
            && account_provider.is_some()
            && recorded.is_some()
            && account_provider != recorded;
        let account = account.filter(|_| !account_conflict);
        return Ok(Some(ContinuationDefaults {
            record_sha256: route_record_digest(row),
            attempt_id: text(row, "attempt_id"),
            member,
            role,
            scopes,
            workload: pick("workload", "panel_workload"),
            verify,
            purpose: pick("purpose", "panel_purpose"),
            provider: pick("provider", "panel_provider")
                .or_else(|| row["provider"].as_str().map(str::to_owned))
                .or(account_provider),
            model: pick("model", "panel_model"),
            effort: pick("effort", "panel_effort"),
            account,
            account_conflict,
        }));
    }
    Ok(None)
}

/// Run the exact fixture against its temporary repository when the caller has
/// redirected Room or state storage. The child inherits the caller's role.
#[cfg(test)]
pub(crate) fn rerun_without_repo_overrides(test: &str) -> bool {
    let overrides = ["OMS_ROOM_REPO", "OMS_STATE_REPO"];
    if overrides.iter().all(|key| std::env::var_os(key).is_none()) {
        return false;
    }
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    for key in overrides {
        command.env_remove(key);
    }
    let output = command
        .args(["--exact", test, "--nocapture"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed;"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::Candidate;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn pending_room_result_survives_a_kill_and_notifies_main_once() {
        use crate::{CommandOutput, PeerExecutor};
        use std::os::unix::fs::DirBuilderExt;
        if rerun_without_repo_overrides(
            "dispatch::tests::pending_room_result_survives_a_kill_and_notifies_main_once",
        ) {
            return;
        }
        struct Directory(PathBuf);
        impl Drop for Directory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        struct Ops;
        impl oms_command_room::OperationsRead for Ops {
            fn attempts(&self) -> &[oms_command_room::Attempt] {
                &[]
            }
            fn check(&self) -> oms_command_room::Result<()> {
                Ok(())
            }
        }
        struct Fixture;
        impl oms_command_room::Services for Fixture {
            fn state_repository(&self, path: &Path) -> oms_command_room::Result<PathBuf> {
                oms_command_room::Services::state_repository(&oms_command_room::LocalServices, path)
            }
            fn canonical_provider(&self, value: &str) -> oms_command_room::Result<String> {
                oms_command_room::Services::canonical_provider(
                    &oms_command_room::LocalServices,
                    value,
                )
            }
            fn operations<'a>(
                &'a self,
                _: &Path,
            ) -> oms_command_room::Result<Box<dyn oms_command_room::OperationsRead + 'a>>
            {
                Ok(Box::new(Ops))
            }
        }
        // `Killed` dies after the event is sealed; `Live` keeps the default Room publication.
        struct Killed;
        struct Live;
        impl PeerExecutor for Killed {
            fn execute(&self, _: &ExecutionRequest, _: &AtomicBool) -> Result<CommandOutput> {
                panic!("no process is needed");
            }
        }
        impl PeerExecutor for Live {
            fn execute(&self, _: &ExecutionRequest, _: &AtomicBool) -> Result<CommandOutput> {
                panic!("no process is needed");
            }
        }
        impl Services for Killed {
            fn command(
                &self,
                _: NativeCommand,
                _: &Path,
                _: &[OsString],
                _: &AtomicBool,
            ) -> Result<CommandOutput> {
                Err(Error::new("no lifecycle projection"))
            }
            fn room_call_result(&self, _: &Path, _: &str, _: &Value, _: &AtomicBool) -> Result<()> {
                Err(Error::new("killed between seal and delivery"))
            }
        }
        impl Services for Live {
            fn command(
                &self,
                _: NativeCommand,
                _: &Path,
                _: &[OsString],
                _: &AtomicBool,
            ) -> Result<CommandOutput> {
                Err(Error::new("no lifecycle projection"))
            }
        }
        let root = std::env::temp_dir().join(format!(
            "oms-room-notice-{}",
            crate::value::unique().unwrap()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let root = Directory(std::fs::canonicalize(root).unwrap());
        let repo = root.0.as_path();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(repo)
                .status()
                .unwrap()
                .success()
        );
        let stop = AtomicBool::new(false);
        let room = |argv: &[&str]| {
            let argv = argv.iter().map(OsString::from).collect::<Vec<_>>();
            let (code, _, err) = oms_command_room::run_with_services(&argv, repo, &stop, &Fixture);
            assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        };
        room(&["new", "--id", "room-1", "--json"]);
        for argv in [
            &["--participant", "main-a", "--role", "main"][..],
            &[
                "--participant",
                "w1",
                "--role",
                "worker",
                "--parent",
                "main-a",
            ],
        ] {
            let base = ["join", "--id", "room-1", "--provider", "codex", "--json"];
            room(&[&base[..], argv].concat());
        }
        let registry = repo.join(".oms/artifacts/panel-dispatch/reservations.json");
        // Lock roots must not be group-writable whatever the caller's umask.
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(registry.parent().unwrap())
            .unwrap();
        std::fs::write(
            &registry,
            serde_json::to_vec(&json!({"schema":1,"calls":{"w1":{
                "state":"awaiting","exit":0,"room":"room-1","task_id":"t1",
                "route":{"kind":"worker","access":"read"},"room_result_pending":true
            }}}))
            .unwrap(),
        )
        .unwrap();
        assert!(
            publish_call_result(
                repo, repo, "room-1", "w1", "t1", "worker", "read", 0, &Killed, &stop
            )
            .is_err()
        );
        let sealed = repo.join(".oms/artifacts/panel-dispatch/w1-room-result.json");
        assert!(
            sealed.is_file(),
            "the result was not sealed before delivery"
        );
        let log = repo.join(".oms/threads/room-1.jsonl");
        let before = std::fs::read(&log).unwrap();
        // The tick retries without a dispatch; a second retry appends nothing.
        for _ in 0..2 {
            retry_room_results(repo, &Live, &stop).unwrap();
        }
        let pending: Value = serde_json::from_slice(&std::fs::read(&registry).unwrap()).unwrap();
        assert!(pending["calls"]["w1"].get("room_result_pending").is_none());
        let appended = std::fs::read(&log).unwrap()[before.len()..].to_vec();
        let rows = String::from_utf8(appended).unwrap();
        assert_eq!(rows.lines().count(), 2, "{rows}");
        assert!(
            publish_call_result(
                repo, repo, "room-1", "w1", "t1", "worker", "read", 0, &Live, &stop
            )
            .is_ok()
        );
        assert_eq!(
            std::fs::read(&log).unwrap().len(),
            before.len() + rows.len()
        );
        let core = oms_command_room::Room::open(
            repo,
            oms_command_room::Session::default(),
            &Fixture,
            &stop,
            false,
            false,
        )
        .unwrap();
        let mail = core.updates("room-1", "main-a", "", 65536, 50).unwrap();
        let turns = mail.list("turns");
        assert_eq!(turns.len(), 1, "{mail:?}");
        assert_eq!(turns[0]["room_event"].text("id"), "result-w1");
        assert_eq!(turns[0]["room_event"].text("message_kind"), "handoff");
        assert!(
            turns[0]
                .text("text")
                .starts_with("Call exit=0 task=t1 role=worker verify=not_run"),
            "{}",
            turns[0].text("text")
        );
        let status = core.status("room-1", false).unwrap();
        assert_eq!(status["call_results"]["w1"].text("kind"), "call-result");
        assert_eq!(status["call_results"]["w1"]["exit"].as_i64(), Some(0));
    }

    #[test]
    fn call_result_releases_overlapping_scope() {
        let mut room = json!({"participants":[
            {"participant":"main-a", "joined":true},
            {"participant":"main-b", "joined":true},
            {"participant":"call-a", "joined":true, "parent":"main-a", "owns":["src"]}
        ], "call_results":{}});
        let scopes = vec!["src/file.rs".to_owned()];
        assert_eq!(scope_overlaps(&room, "main-b", &scopes).unwrap().len(), 1);
        room["call_results"]["call-a"] = json!({"kind":"call-result"});
        assert!(scope_overlaps(&room, "main-b", &scopes).unwrap().is_empty());
    }

    fn sample_request(main_attempt: &str) -> DispatchRequest {
        DispatchRequest {
            route: Route {
                candidate: Candidate {
                    provider: "claude".into(),
                    model: "claude-sonnet-5-5".into(),
                    effort: "medium".into(),
                    public_only: false,
                    access: None,
                    id: None,
                },
                role: "builder".into(),
                kind: "worker".into(),
                owner: "antigravity".into(),
                workload: "routine".into(),
                access: "write".into(),
                purpose: "implement".into(),
                judged_family: None,
                judge_note: None,
                account: None,
                account_reason: None,
                account_pinned: false,
                explicit_target: false,
                snapshot: None,
            },
            task_id: "t1".into(),
            prompt: Some("task".into()),
            brief: None,
            verify: Some("true".into()),
            scopes: vec!["src/".into()],
            room: Some("room-1".into()),
            main: Some("main-a".into()),
            main_attempt: Some(main_attempt.into()),
            continue_task: None,
            predecessor: None,
            base: None,
            carried_patch: None,
            allow_stale_base: false,
            from_task: vec![],
            resume_session: None,
            candidate: None,
            dry_run: true,
            execution_repo: PathBuf::from("."),
            label: None,
            alias: None,
            no_web: false,
        }
    }

    #[test]
    fn dispatch_refusal_identifies_brief_line_without_content() {
        let root =
            std::env::temp_dir().join(format!("panel-scrub-{}", crate::value::unique().unwrap()));
        std::fs::create_dir(&root).unwrap();
        let line = concat!("private marker ", "/ho", "me/example-user/private-file");
        let brief = format!("first line\nsecond line\n{line}\n");
        std::fs::write(root.join("brief"), &brief).unwrap();
        let mut request = sample_request("attempt");
        request.prompt = None;
        request.brief = Some("brief".into());
        let error = command(&request, &Store::open(&root).unwrap()).unwrap_err();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(error.code, 2);
        assert!(
            error.message.contains("brief line 3: home-path"),
            "{}",
            error.message
        );
        assert!(!error.message.contains(line));
        assert!(!error.message.contains("example-user"));
        assert!(error.message.contains(
            "remove or rephrase the named lines; the scrubber text itself is never echoed"
        ));

        let root = std::env::temp_dir();
        request.brief = None;
        request.prompt = Some((0..6).map(|_| format!("{line}\n")).collect());
        let error = command(&request, &Store::open(&root).unwrap()).unwrap_err();
        assert!(error.message.contains("prompt line 1: home-path"));
        assert!(error.message.contains("prompt line 5: home-path"));
        assert!(!error.message.contains("line 6:"));
        assert!(!error.message.contains("example-user"));
    }

    #[test]
    fn affinity_shadow_keeps_current_quota_exclusions() {
        let policy = crate::routing::Policy::bundled().unwrap();
        let mut inputs = crate::routing::RoutingInputs {
            installed: Some(["claude".into(), "codex".into()].into()),
            catalogs: std::collections::BTreeMap::from([
                ("claude".into(), vec!["claude-sonnet-5-5".into()]),
                ("codex".into(), vec!["gpt-6.1-terra".into()]),
            ]),
            ..Default::default()
        };
        let shadow = |inputs: &crate::routing::RoutingInputs, tuple: &RouteTuple| {
            affinity_shadow(
                &policy,
                "codex",
                "worker",
                Some("routine"),
                "write",
                Some("implement"),
                inputs,
                tuple,
            )
            .map(|route| RouteTuple::of(&route))
        };
        let probe = RouteTuple {
            provider: "claude".into(),
            model: String::new(),
            effort: String::new(),
            account: None,
        };
        let claude = shadow(&inputs, &probe).unwrap();
        assert_eq!(claude.provider, "claude");
        assert_eq!(shadow(&inputs, &claude).unwrap(), claude);
        // An unbound Claude predecessor at 95% weekly use loses to an available
        // Codex alternative, exactly as normal allocation excludes it.
        inputs.status = json!({"claude": {
            "weekly_used": 95,
            "observed_at": crate::timestamp(),
        }});
        let normal = crate::routing::allocate(
            &policy,
            "codex",
            "worker",
            Some("routine"),
            "write",
            Some("implement"),
            &inputs,
        )
        .unwrap();
        assert_eq!(normal.candidate.provider, "codex");
        assert_ne!(shadow(&inputs, &claude).unwrap(), claude);
        let prev = Predecessor {
            attempt_id: "att-prev".into(),
            ..Default::default()
        };
        let report = route_affinity(
            &prev,
            Some(&ContinuationDefaults {
                attempt_id: "att-prev".into(),
                provider: Some(claude.provider.clone()),
                model: Some(claude.model.clone()),
                effort: Some(claude.effort.clone()),
                ..Default::default()
            }),
            false,
            |_| Some(false),
            |tuple| {
                affinity_shadow(
                    &policy,
                    "codex",
                    "worker",
                    Some("routine"),
                    "write",
                    Some("implement"),
                    &inputs,
                    tuple,
                )
            },
        );
        assert_eq!(report["status"], "ineligible", "{report}");
        // Recorded route strings are not screened: any value reaches the real
        // allocator, which returns without panicking and never reuses it.
        let refused = concat!("gh", "p_12345678901234567890abcd");
        for value in ["", "/srv/models/private", "a\"b\\c", refused] {
            for field in 0..4 {
                let mut odd = ContinuationDefaults {
                    attempt_id: "att-prev".into(),
                    provider: Some(claude.provider.clone()),
                    model: Some(claude.model.clone()),
                    effort: Some(claude.effort.clone()),
                    ..Default::default()
                };
                *[
                    &mut odd.provider,
                    &mut odd.model,
                    &mut odd.effort,
                    &mut odd.account,
                ][field] = Some(value.into());
                let report = route_affinity(
                    &prev,
                    Some(&odd),
                    false,
                    |_| Some(false),
                    |tuple| {
                        affinity_shadow(
                            &policy,
                            "codex",
                            "worker",
                            Some("routine"),
                            "write",
                            Some("implement"),
                            &inputs,
                            tuple,
                        )
                    },
                );
                assert_eq!(report["status"], "ineligible", "{field} {value:?} {report}");
            }
        }
    }

    #[test]
    fn wip_limit_defaults_bounds_and_checks() {
        assert_eq!(WIP_LIMIT, 10);
        assert_eq!(parse_wip_limit(None), 10);
        assert_eq!(parse_wip_limit(Some("12")), 12);
        assert_eq!(parse_wip_limit(Some("24")), 24);
        assert_eq!(parse_wip_limit(Some("0")), 10);
        assert_eq!(parse_wip_limit(Some("25")), 10);
        assert_eq!(parse_wip_limit(Some("notanumber")), 10);

        check_wip_with_limit(5, 4, false, WIP_LIMIT).unwrap();
        let err = check_wip_with_limit(6, 4, false, WIP_LIMIT).unwrap_err();
        assert!(
            err.message
                .contains("WIP limit 10 reached: 6 running, 4 awaiting")
        );
        check_wip_with_limit(10, 5, true, WIP_LIMIT).unwrap();
    }

    #[test]
    fn wip_counts_excludes_readonly_settled_and_other_mains_without_review_double_count() {
        let req = sample_request("att_main_1");
        let attempts = vec![
            // Read-only call under our main must be excluded.
            json!({
                "attempt_id": "att_ro",
                "parent_attempt_id": "att_main_1",
                "state": "working",
                "refs": {"panel_access": "read", "panel_room_participant": "call-ro"}
            }),
            // Settled write worker under our main must release WIP.
            json!({
                "attempt_id": "att_done",
                "parent_attempt_id": "att_main_1",
                "state": "done",
                "refs": {"panel_access": "write", "panel_room_participant": "call-done"}
            }),
            // Other main's write worker must not count against us.
            json!({
                "attempt_id": "att_other",
                "parent_attempt_id": "att_main_2",
                "state": "working",
                "refs": {"panel_access": "write", "panel_room_participant": "call-other"}
            }),
            // Live write worker (running).
            json!({
                "attempt_id": "att_live",
                "parent_attempt_id": "att_main_1",
                "state": "working",
                "refs": {"panel_access": "write", "panel_room_participant": "call-live"}
            }),
            // Write worker in review (awaiting only, not running).
            json!({
                "attempt_id": "att_rev",
                "parent_attempt_id": "att_main_1",
                "state": "review",
                "refs": {"panel_access": "write", "panel_room_participant": "call-rev"}
            }),
        ];
        let mut calls_val = json!({
            "call-ro": {"state": "awaiting", "main_attempt": "att_main_1", "route": {"access": "read", "owner": "antigravity"}},
            "call-done": {"state": "awaiting", "main_attempt": "att_main_1", "route": {"access": "write", "owner": "antigravity"}},
            "call-stale-no-att": {"state": "awaiting", "main_attempt": "att_main_1", "route": {"access": "write", "owner": "antigravity"}},
            "call-inflight": {"state": "reserved", "main_attempt": "att_main_1", "route": {"access": "write", "owner": "antigravity"}},
            "call-unconfirmed": {"state": "unknown", "main_attempt": "att_main_1", "route": {"access": "write", "owner": "antigravity"}},
            "call-other-inflight": {"state": "reserved", "main_attempt": "att_main_2", "route": {"access": "write", "owner": "antigravity"}},
            "call-live": {"state": "running", "main_attempt": "att_main_1", "route": {"access": "write", "owner": "antigravity"}},
            "call-rev": {"state": "awaiting", "main_attempt": "att_main_1", "route": {"access": "write", "owner": "antigravity"}}
        });
        let calls = calls_val.as_object_mut().unwrap();
        let (running, awaiting) = wip_counts(&req, &attempts, calls);
        assert_eq!(running, 3); // att_live + call-inflight + unknown launch/cleanup
        assert_eq!(awaiting, 1); // att_rev only
        assert_eq!(calls["call-ro"]["state"], "settled");
        assert_eq!(calls["call-done"]["state"], "settled");
        assert_eq!(calls["call-stale-no-att"]["state"], "settled");
        assert_eq!(calls["call-rev"]["state"], "awaiting");
        assert_eq!(calls["call-inflight"]["state"], "reserved");
        assert_eq!(calls["call-unconfirmed"]["state"], "unknown");
        // A lifecycle terminal alone does not settle an unconfirmed process.
        calls.insert(
            "call-done".into(),
            json!({"state":"unknown", "main_attempt":"att_main_1", "route":{"access":"write"}}),
        );
        assert_eq!(wip_counts(&req, &attempts, calls), (4, 1));
        for state in ["reserved", "running"] {
            calls["call-done"]["state"] = state.into();
            assert_eq!(wip_counts(&req, &attempts, calls), (4, 1));
            assert_eq!(
                calls["call-done"]["state"], state,
                "a terminal attempt cannot settle unacknowledged native execution"
            );
        }
    }

    /// A launching process's own OMS_OPERATION_ID never becomes a dispatched
    /// worker's: each child, spawned as the host spawns it, indexes its own.
    #[test]
    fn a_parent_operation_id_never_reaches_dispatched_workers() {
        use crate::services::{CommandOutput, PeerExecutor};
        use std::os::unix::fs::DirBuilderExt;
        const NAME: &str =
            "dispatch::tests::a_parent_operation_id_never_reaches_dispatched_workers";
        const STAGE: &str = "OMS_DISPATCH_OPERATION_TEST_STAGE";
        const ROOT: &str = "OMS_DISPATCH_OPERATION_TEST_ROOT";
        const SENTINEL: &str = "op_dispatch_parent_sentinel";
        let exe = std::env::current_exe().unwrap();
        let rerun = |stage: &str| {
            let mut child = std::process::Command::new(&exe);
            child.args(["--exact", NAME, "--nocapture", "--test-threads=1"]);
            child.env(STAGE, stage);
            child
        };
        let finish = |child: &mut std::process::Command| {
            let output = child.output().unwrap();
            let body = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                output.status.success() && body.contains("1 passed;"),
                "{body}"
            );
        };
        match std::env::var(STAGE).as_deref() {
            // Stands in for the peer child: it indexes under its inherited env.
            Ok("worker") => {
                let request = oms_command_telemetry::store::AppendArtifactRequest {
                    kind: "delegate".into(),
                    provider: "claude".into(),
                    task_id: Some("t1".into()),
                    inherit_env: true,
                    ..Default::default()
                };
                let root = PathBuf::from(std::env::var_os(ROOT).unwrap());
                oms_command_telemetry::store::append_artifact_index(
                    &root,
                    &request,
                    &AtomicBool::new(false),
                )
                .unwrap();
            }
            Ok("parent") => {
                assert_eq!(std::env::var("OMS_OPERATION_ID").unwrap(), SENTINEL);
                struct Host<'a>(&'a dyn Fn(&ExecutionRequest));
                impl PeerExecutor for Host<'_> {
                    fn execute(
                        &self,
                        _: &ExecutionRequest,
                        _: &AtomicBool,
                    ) -> Result<CommandOutput> {
                        panic!("dispatch launches through command_context");
                    }
                }
                impl Services for Host<'_> {
                    fn command(
                        &self,
                        command: NativeCommand,
                        _: &Path,
                        _: &[OsString],
                        _: &AtomicBool,
                    ) -> Result<CommandOutput> {
                        assert_eq!(command, NativeCommand::Events);
                        Ok(CommandOutput {
                            stdout: b"[]".to_vec(),
                            cleanup_complete: true,
                            output_complete: true,
                            ..Default::default()
                        })
                    }
                    fn command_context(
                        &self,
                        command: NativeCommand,
                        request: &ExecutionRequest,
                        _: &AtomicBool,
                    ) -> Result<CommandOutput> {
                        assert_eq!(command, NativeCommand::Delegate);
                        (self.0)(request);
                        Ok(CommandOutput {
                            cleanup_complete: true,
                            output_complete: true,
                            ..Default::default()
                        })
                    }
                }
                let root = std::env::temp_dir().join(format!(
                    "oms-dispatch-operation-{}",
                    crate::value::unique().unwrap()
                ));
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&root)
                    .unwrap();
                struct Directory(PathBuf);
                impl Drop for Directory {
                    fn drop(&mut self) {
                        let _ = std::fs::remove_dir_all(&self.0);
                    }
                }
                let directory = Directory(std::fs::canonicalize(root).unwrap());
                let root = directory.0.clone();
                // Removals first, then explicit values: the host spawner's order.
                let spawn = |request: &ExecutionRequest| {
                    let mut child = rerun("worker");
                    for key in &request.remove_environment {
                        child.env_remove(key);
                    }
                    finish(
                        child
                            .envs(request.environment.iter().cloned())
                            .env(ROOT, &root),
                    );
                };
                let mut request = sample_request("att_main_1");
                request.dry_run = false;
                request.execution_repo = root.clone();
                request.route.role = "worker".into();
                request.route.access = "read".into();
                request.route.purpose = "explain".into();
                request.verify = None;
                request.scopes.clear();
                request.room = None;
                for _ in 0..2 {
                    dispatch(&root, &request, &Host(&spawn), &AtomicBool::new(false)).unwrap();
                }
                let rows: Vec<Value> =
                    std::fs::read_to_string(root.join(".oms/artifacts/index.jsonl"))
                        .unwrap()
                        .lines()
                        .map(|line| serde_json::from_str(line).unwrap())
                        .filter(|row: &Value| row["kind"] == "delegate")
                        .collect();
                let ids: Vec<&str> = rows
                    .iter()
                    .map(|row| row["operation_id"].as_str().unwrap())
                    .collect();
                assert_eq!(ids.len(), 2, "{rows:?}");
                assert_ne!(ids[0], ids[1], "{rows:?}");
                assert!(ids.iter().all(|id| *id != SENTINEL), "{rows:?}");
            }
            // Other index identity sources would mask the operation under test.
            _ => finish(
                rerun("parent")
                    .env("OMS_OPERATION_ID", SENTINEL)
                    .env_remove("OMS_INDEX_OPERATION_ID")
                    .env_remove("OMS_HARNESS_CALL_ID")
                    .env_remove("OMS_ARTIFACT_INDEX"),
            ),
        }
    }

    #[test]
    fn dispatch_settlement_rechecks_the_admitted_identity_and_preserves_foreign_state() {
        use crate::services::{CommandOutput, PeerExecutor};
        use std::cell::{Cell, RefCell};
        use std::os::unix::fs::DirBuilderExt;
        struct Directory(PathBuf);
        impl Drop for Directory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        struct Host {
            mode: &'static str,
            calls: Cell<usize>,
            published: RefCell<Vec<u8>>,
            join: RefCell<Vec<OsString>>,
            results: RefCell<Vec<Value>>,
            failed_once: Cell<bool>,
            result_rooms: RefCell<Vec<String>>,
            bound: Option<String>,
        }
        impl PeerExecutor for Host {
            fn execute(&self, _: &ExecutionRequest, _: &AtomicBool) -> Result<CommandOutput> {
                panic!("no process is needed");
            }
        }
        impl Services for Host {
            fn command(
                &self,
                command: NativeCommand,
                _: &Path,
                args: &[OsString],
                _: &AtomicBool,
            ) -> Result<CommandOutput> {
                let stdout = match command {
                    NativeCommand::Events if self.mode == "label_no_attempt" && self.calls.get() > 0 => b"[]".to_vec(),
                    NativeCommand::Events if self.mode.starts_with("label") && self.calls.get() > 0 => {
                        let join = self.join.borrow();
                        let member = join.windows(2).find(|v| v[0] == "--participant").unwrap()[1].to_str().unwrap();
                        serde_json::to_vec(&json!([{"tool":"panel-main", "provider":"antigravity", "terminal":false, "attempt_id":"att_main_1", "refs":{"panel_room_id":"room-1", "panel_room_participant":"main-a"}}, {"attempt_id":"att_worker", "task_id":"t1", "refs":{"panel_room_id":"room-1", "panel_room_participant":member}}])).unwrap()
                    },
                    NativeCommand::Events if self.mode.starts_with("label") => serde_json::to_vec(&json!([{
                        "tool":"panel-main", "provider":"antigravity", "terminal":false,
                        "attempt_id":"att_main_1", "refs":{"panel_room_id":"room-1", "panel_room_participant":"main-a"}
                    }])).unwrap(),
                    NativeCommand::Events => b"[]".to_vec(),
                    NativeCommand::Room if args[0] == "show" && self.mode == "label_retry_fail" && self.calls.get() > 0 => {
                        let join = self.join.borrow();
                        let member = join.windows(2).find(|v| v[0] == "--participant").unwrap()[1].to_str().unwrap();
                        serde_json::to_vec(&json!({"participants":[{"participant":member,"joined":true}]})).unwrap()
                    },
                    NativeCommand::Room if args[0] == "show" => b"{\"participants\":[]}".to_vec(),
                    NativeCommand::Room if args[0] == "join" => {
                        *self.join.borrow_mut() = args.to_vec();
                        vec![]
                    }
                    _ => panic!("unexpected command"),
                };
                Ok(CommandOutput {
                    stdout,
                    cleanup_complete: true,
                    output_complete: true,
                    ..Default::default()
                })
            }
            fn room_call_result(
                &self,
                _: &Path,
                room: &str,
                event: &Value,
                _: &AtomicBool,
            ) -> Result<()> {
                if matches!(self.mode, "label_departed" | "label_retry_fail")
                    || (self.mode == "label_fail" && !self.failed_once.replace(true))
                {
                    return Err(Error::new("simulated Room publication failure"));
                }
                self.result_rooms.borrow_mut().push(room.to_owned());
                let mut results = self.results.borrow_mut();
                if let Some(old) = results.iter().find(|v| v["event_id"] == event["event_id"]) {
                    assert_eq!(old, event);
                } else {
                    results.push(event.clone());
                }
                Ok(())
            }
            fn command_context(
                &self,
                command: NativeCommand,
                request: &ExecutionRequest,
                interrupted: &AtomicBool,
            ) -> Result<CommandOutput> {
                assert_eq!(command, NativeCommand::Delegate);
                self.calls.set(self.calls.get() + 1);
                let store = Store::open(&request.cwd)?;
                let tx = store.transaction("panel-dispatch", Duration::from_secs(1))?;
                let path = Path::new(".oms/artifacts/panel-dispatch/reservations.json");
                let mut registry = tx.json(path, 4 * 1024 * 1024, false)?.unwrap();
                let member = registry["calls"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .find(|(_, v)| v["state"] == "running" || v["state"] == "reserved")
                    .unwrap()
                    .0
                    .clone();
                if matches!(self.mode, "metadata" | "label") {
                    let environment = |name: &str| {
                        request
                            .environment
                            .iter()
                            .find_map(|(key, value)| (key == name).then(|| value.to_str().unwrap()))
                    };
                    for (name, expected) in [
                        ("OMS_PANEL_DISPATCH", "1"),
                        ("OMS_TASK_ID", "t1"),
                        ("OMS_PANEL_MAIN_ATTEMPT", "att_main_1"),
                        ("OMS_PANEL_ROLE", "worker"),
                        ("OMS_PANEL_STRATEGY", "worker"),
                        ("OMS_PANEL_OWNER", "antigravity"),
                        ("OMS_PANEL_PURPOSE", "explain"),
                        ("OMS_PANEL_WORKLOAD", "routine"),
                        ("OMS_PANEL_ACCESS", "read"),
                        ("OMS_PANEL_MAIN_PARTICIPANT", "main-a"),
                    ] {
                        assert_eq!(environment(name), Some(expected), "{name}");
                    }
                    assert_eq!(environment("OMS_PANEL_ALIAS"), None);
                    assert_eq!(environment("OMS_PANEL_CONTINUES"), None);
                    assert_eq!(environment("OMS_PLAN_LEASE_ID"), None);
                    assert_eq!(
                        environment("OMS_PANEL_LABEL"),
                        (self.mode == "label").then_some("Fix dispatch labels")
                    );
                    assert_eq!(
                        environment("OMS_ROOM_ID"),
                        (self.mode == "label").then_some("room-1")
                    );
                    // A profile-bound route hands peer its tuple digest; any
                    // other route clears an inherited marker.
                    let marker = oms_command_peer::providers::BOUND_TUPLE_ENV;
                    assert_eq!(environment(marker), self.bound.as_deref());
                    assert_eq!(
                        request.remove_environment.iter().any(|key| key == marker),
                        self.bound.is_none()
                    );
                    // The bound account's recorded home identity travels with it.
                    let account = oms_command_peer::providers::BOUND_ACCOUNT_ENV;
                    let home = self.bound.as_ref().map(|_| {
                        oms_command_peer::providers::account_home_sha256(Path::new("/bound-home"))
                    });
                    assert_eq!(environment(account), home.as_deref());
                    assert_eq!(
                        request.remove_environment.iter().any(|key| key == account),
                        home.is_none()
                    );
                    for name in ["OMS_PANEL_ALIAS", "OMS_PANEL_LABEL", "OMS_PANEL_CONTINUES"] {
                        assert!(request.remove_environment.iter().any(|key| key == name));
                    }
                    // Each dispatch child mints its own operation; a Main's issued
                    // OMS_OPERATION_ID would make every worker one replay key.
                    assert_eq!(environment("OMS_OPERATION_ID"), None);
                    assert!(
                        request
                            .remove_environment
                            .iter()
                            .any(|key| key == "OMS_OPERATION_ID")
                    );
                }
                if self.mode.starts_with("label") {
                    let participant = request
                        .environment
                        .iter()
                        .find(|(key, _)| key == "OMS_ROOM_PARTICIPANT")
                        .unwrap();
                    let admitted = request
                        .environment
                        .iter()
                        .find(|(key, _)| key == "OMS_ROOM_ADMITTED_PARTICIPANT")
                        .unwrap();
                    assert_eq!(participant.1, OsString::from(&member));
                    assert_eq!(admitted.1, OsString::from(&member));
                }
                match self.mode {
                    "missing" => {
                        registry["calls"].as_object_mut().unwrap().remove(&member);
                    }
                    "null" => registry["calls"] = Value::Null,
                    "array" => registry["calls"] = json!([]),
                    "schema" => registry["schema"] = 2.into(),
                    "route" => registry["calls"][&member]["route"]["owner"] = "other".into(),
                    "snapshot" => {
                        registry["calls"][&member]["route"]["snapshot"]["catalog"]["reported_probe"] =
                            "forged".into()
                    }
                    "metadata" => {
                        registry["opaque"] = json!({"retain":"foreign metadata"});
                        registry["calls"][&member]["extension"] = json!({"retained":true});
                        registry["calls"]["other-call"] =
                            json!({"state":"unknown","route":{"access":"write"}});
                    }
                    "cancel" => interrupted.store(true, std::sync::atomic::Ordering::Release),
                    "error" | "policy" | "label" | "label_none" | "label_long"
                    | "label_unicode" | "label_unplain" | "label_dash" | "label_option"
                    | "label_unknown" | "label_fail" | "label_no_attempt" | "label_departed"
                    | "label_retry_fail" | "label_bad_verify" => {}
                    _ => unreachable!(),
                }
                tx.write_json(path, &registry, false, 4 * 1024 * 1024)?;
                *self.published.borrow_mut() = store.read(path, 4 * 1024 * 1024, false)?;
                if self.mode == "label_bad_verify" {
                    std::fs::write(request.cwd.join(".oms/artifacts/index.jsonl"), b"{\"kind\":\"delegate\",\"attempt_id\":\"att_worker\",\"artifact\":\".oms/artifacts/delegate/codex-delegate-20261211T071405Z-21820850.md\",\"verification\":\"passed\",\"verify_exit\":\"invalid\"}\n").unwrap();
                }
                // The bound delegate reports capacity in its own index row; a
                // later row for the same task under another artifact is not it.
                let stdout = if self.mode == "label" {
                    std::fs::write(request.cwd.join(".oms/artifacts/index.jsonl"), b"{\"kind\":\"delegate\",\"task_id\":\"t1\",\"artifact\":\".oms/artifacts/delegate-own.md\",\"bound_capacity\":\"bound tuple own hit capacity\"}\n{\"kind\":\"delegate\",\"task_id\":\"t1\",\"artifact\":\".oms/artifacts/delegate-other.md\",\"bound_capacity\":\"bound tuple other hit capacity\"}\n").unwrap();
                    format!(
                        "{}\n",
                        request.cwd.join(".oms/artifacts/delegate-own.md").display()
                    )
                    .into_bytes()
                } else {
                    Vec::new()
                };
                if self.mode == "error" {
                    return Err(Error {
                        code: 125,
                        ..Error::new("native acknowledgement unavailable")
                    });
                }
                Ok(CommandOutput {
                    code: if self.mode == "cancel" { 130 } else { 0 },
                    stdout,
                    cleanup_complete: self.mode != "label_unknown",
                    output_complete: true,
                    ..Default::default()
                })
            }
        }
        for mode in [
            "missing",
            "null",
            "array",
            "schema",
            "route",
            "snapshot",
            "metadata",
            "cancel",
            "error",
            "policy",
            "label",
            "label_none",
            "label_long",
            "label_unicode",
            "label_unplain",
            "label_dash",
            "label_option",
            "label_unknown",
            "label_fail",
            "label_no_attempt",
            "label_departed",
            "label_retry_fail",
            "label_bad_verify",
        ] {
            let root = std::env::temp_dir().join(format!(
                "oms-dispatch-settlement-{}",
                crate::value::unique().unwrap()
            ));
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&root)
                .unwrap();
            let root = Directory(std::fs::canonicalize(root).unwrap());
            let mut request = sample_request("att_main_1");
            request.dry_run = false;
            request.execution_repo = root.0.clone();
            request.route.role = "worker".into();
            request.route.access = "read".into();
            request.route.purpose = "explain".into();
            request.verify = None;
            request.scopes.clear();
            request.room = None;
            if mode.starts_with("label") {
                request.room = Some("room-1".into());
                request.label = match mode {
                    "label" => Some("Fix dispatch labels".into()),
                    "label_long" => Some("x".repeat(121)),
                    "label_unicode" => Some("한".repeat(120)),
                    "label_unplain" => Some("two  spaces".into()),
                    "label_dash" => Some("-fix auth".into()),
                    "label_option" => Some("--json".into()),
                    _ => None,
                };
            }
            if mode == "policy" {
                request.route = crate::routing::allocate(
                    &crate::routing::Policy::bundled().unwrap(),
                    "antigravity",
                    "worker",
                    None,
                    "read",
                    None,
                    &crate::routing::RoutingInputs {
                        installed: Some(["claude".into()].into()),
                        catalogs: std::collections::BTreeMap::from([(
                            "claude".into(),
                            vec!["claude-sonnet-5-6".into()],
                        )]),
                        ..Default::default()
                    },
                )
                .unwrap();
            }
            if mode == "label" {
                request.route.freeze_snapshot().unwrap();
                request.route.snapshot.as_mut().unwrap().strict_binding = Some(json!({"schema":1,
                    "selected":{"account_home_sha256":oms_command_peer::providers::account_home_sha256(Path::new("/bound-home"))}}));
            }
            let host = Host {
                mode,
                calls: Cell::new(0),
                published: RefCell::new(vec![]),
                join: RefCell::new(vec![]),
                results: RefCell::new(vec![]),
                failed_once: Cell::new(false),
                result_rooms: RefCell::new(vec![]),
                bound: (mode == "label").then(|| request.route.tuple_sha256().unwrap()),
            };
            let result = dispatch(&root.0, &request, &host, &AtomicBool::new(false));
            assert_eq!(host.calls.get(), 1, "{mode}: {result:?}");
            let path = root
                .0
                .join(".oms/artifacts/panel-dispatch/reservations.json");
            if matches!(mode, "label_fail" | "label_departed" | "label_retry_fail") {
                assert_eq!(result.unwrap()["state"], "awaiting");
                let mut registry: Value =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                let (member, entry) = registry["calls"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .next()
                    .unwrap();
                let member = member.clone();
                assert_eq!(entry["room_result_pending"], true);
                if mode == "label_fail" {
                    wip_counts(&request, &[], registry["calls"].as_object_mut().unwrap());
                    assert_eq!(registry["calls"][&member]["state"], "settled");
                    registry["calls"][&member]["main_attempt"] = "att_previous".into();
                    registry["calls"][&member]["main"] = "main-previous".into();
                    registry["calls"][&member]["room"] = "room-previous".into();
                    std::fs::write(&path, serde_json::to_vec(&registry).unwrap()).unwrap();
                }
                std::fs::remove_file(root.0.join(format!(
                    ".oms/artifacts/panel-dispatch/{member}-process.json"
                )))
                .unwrap();
                let second = dispatch(&root.0, &request, &host, &AtomicBool::new(false)).unwrap();
                assert_eq!(second["state"], "awaiting");
                let registry: Value =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                if mode == "label_retry_fail" {
                    assert_eq!(registry["calls"][&member]["room_result_pending"], true);
                } else {
                    assert!(
                        registry["calls"][&member]
                            .get("room_result_pending")
                            .is_none()
                    );
                }
                if mode == "label_fail" {
                    assert!(host.results.borrow().iter().any(|v| v["call_id"] == member));
                    assert!(
                        host.result_rooms
                            .borrow()
                            .iter()
                            .any(|r| r == "room-previous")
                    );
                }
                continue;
            }
            if mode.starts_with("label") {
                let join = host.join.borrow();
                let value = |flag: &str| {
                    join.windows(2)
                        .find(|pair| pair[0] == flag)
                        .map(|pair| pair[1].to_string_lossy().into_owned())
                };
                let member = result.as_ref().unwrap()["member"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                assert_eq!(value("--participant"), Some(member.clone()));
                let process: Value = serde_json::from_slice(
                    &std::fs::read(root.0.join(format!(
                        ".oms/artifacts/panel-dispatch/{member}-process.json"
                    )))
                    .unwrap(),
                )
                .unwrap();
                // No protected proof: cleanup is not whole-tree evidence.
                assert_eq!(process["supervision"], "unproven", "{mode}: {process}");
                assert_eq!(
                    process.get("bound_capacity").and_then(Value::as_str),
                    (mode == "label").then_some("bound tuple own hit capacity"),
                    "{mode}: {process}"
                );
                if mode == "label_unknown" {
                    assert!(host.results.borrow().is_empty());
                    assert_eq!(result.unwrap()["state"], "unknown");
                    continue;
                }
                let results = host.results.borrow();
                assert_eq!(results.len(), 1);
                assert_eq!(results[0]["call_id"], member);
                if mode == "label_bad_verify" {
                    assert_eq!(results[0]["verify_status"], "passed");
                    assert!(results[0]["verify_exit"].is_null());
                    assert_eq!(
                        results[0]["artifact"],
                        ".oms/artifacts/delegate/codex-delegate-20261211T071405Z-21820850.md"
                    );
                } else {
                    assert_eq!(results[0]["verify_status"], "not_run");
                    assert!(results[0].get("artifact").is_none());
                }
                if mode == "label_no_attempt" {
                    assert!(results[0].get("attempt_id").is_none());
                }
                drop(results);
                publish_call_result(
                    &root.0,
                    &root.0,
                    "room-1",
                    &member,
                    "t1",
                    "worker",
                    "read",
                    0,
                    &host,
                    &AtomicBool::new(false),
                )
                .unwrap();
                assert_eq!(host.results.borrow().len(), 1);
                assert_eq!(value("--task-id"), Some("t1".into()));
                assert_eq!(value("--parent"), Some("main-a".into()));
                assert_eq!(
                    join.iter()
                        .filter_map(|arg| arg.to_str().and_then(|arg| arg.strip_prefix("--label=")))
                        .collect::<Vec<_>>(),
                    match mode {
                        "label" | "label_unicode" | "label_dash" | "label_option" =>
                            vec![request.label.as_deref().unwrap()],
                        _ => vec![],
                    }
                );
                assert!(!join.iter().any(|arg| arg == "--label" || arg == "--json"));
            }
            if matches!(mode, "metadata" | "cancel" | "policy") || mode.starts_with("label") {
                let receipt = result.unwrap();
                let registry: Value =
                    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
                assert_eq!(receipt["state"], "awaiting");
                let admitted = &registry["calls"][receipt["member"].as_str().unwrap()];
                assert_eq!(receipt["route_snapshot"], admitted["route"]["snapshot"]);
                assert_eq!(
                    receipt["route_snapshot_sha256"],
                    admitted["route_snapshot_sha256"]
                );
                assert_eq!(receipt["route_snapshot"]["served_model"], Value::Null);
                if mode == "policy" {
                    assert_eq!(receipt["route_snapshot"]["policy_schema"], 2);
                    assert_eq!(receipt["route_snapshot"]["configured"]["model"], "sonnet");
                    assert_eq!(receipt["route_snapshot"]["resolved"]["model"], "sonnet");
                    assert!(receipt["route_snapshot"]["policy_sha256"].is_string());
                } else {
                    assert_eq!(receipt["route_snapshot"]["policy_sha256"], Value::Null);
                }
                assert_eq!(
                    receipt["route_snapshot"]["capabilities"]["effort_support"],
                    "unknown"
                );
                if mode == "cancel" {
                    assert_eq!(receipt["exit"], 130);
                    continue;
                }
                if mode == "policy" || mode.starts_with("label") {
                    continue;
                }
                assert_eq!(registry["opaque"]["retain"], "foreign metadata");
                assert_eq!(
                    registry["calls"][receipt["member"].as_str().unwrap()]["extension"]["retained"],
                    true
                );
                assert_eq!(registry["calls"]["other-call"]["state"], "unknown");
            } else {
                let error = result.expect_err(mode);
                if mode == "error" {
                    assert_eq!(error.code, 125);
                }
                assert!(
                    error.publication_uncertain,
                    "{mode}: execution already occurred"
                );
                assert_eq!(std::fs::read(path).unwrap(), *host.published.borrow());
            }
        }
        for label in ["bad\nlabel".to_owned(), "x".repeat(481)] {
            let mut request = sample_request("att_main_1");
            request.label = Some(label);
            let host = Host {
                mode: "label",
                calls: Cell::new(0),
                published: RefCell::new(vec![]),
                join: RefCell::new(vec![]),
                results: RefCell::new(vec![]),
                failed_once: Cell::new(false),
                result_rooms: RefCell::new(vec![]),
                bound: None,
            };
            assert!(dispatch(Path::new("."), &request, &host, &AtomicBool::new(false)).is_err());
            assert_eq!(host.calls.get(), 0);
            assert!(host.join.borrow().is_empty());
        }
    }

    #[test]
    fn continuation_defaults_inherit_a_checkout_attempts_final_account() {
        use crate::services::{CommandOutput, PeerExecutor};
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        struct Directory(PathBuf);
        impl Drop for Directory {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        struct Host {
            execution: PathBuf,
            account: &'static str,
        }
        impl PeerExecutor for Host {
            fn execute(&self, _: &ExecutionRequest, _: &AtomicBool) -> Result<CommandOutput> {
                panic!("no process is needed");
            }
        }
        impl Services for Host {
            fn command(
                &self,
                command: NativeCommand,
                repo: &Path,
                _: &[OsString],
                _: &AtomicBool,
            ) -> Result<CommandOutput> {
                assert_eq!(command, NativeCommand::Events);
                let rows = if repo == self.execution {
                    // A capacity retry moved the worker off the launch account.
                    json!([{
                        "attempt_id": "att-worker", "parent_attempt_id": "att-main",
                        "task_id": "t-acct", "provider": "codex", "state": "done",
                        "terminal": true,
                        "refs": {"panel_owner": "codex", "panel_access": "write",
                            "panel_role": "worker", "panel_room_participant": "call-acct",
                            "panel_account": self.account}
                    }])
                } else {
                    json!([{
                        "attempt_id": "att-main", "tool": "panel-main", "provider": "codex",
                        "state": "working", "terminal": false,
                        "refs": {"panel_role": "main", "panel_room_participant": "main-a"}
                    }])
                };
                Ok(CommandOutput {
                    stdout: serde_json::to_vec(&rows).unwrap(),
                    cleanup_complete: true,
                    output_complete: true,
                    ..CommandOutput::default()
                })
            }
        }
        let base = std::env::temp_dir().join(format!(
            "oms-cont-account-{}-{}",
            std::process::id(),
            crate::value::unique().unwrap()
        ));
        let _cleanup = Directory(base.clone());
        let (state, execution) = (base.join("state"), base.join("exec"));
        let records = state.join(DISPATCH_RECORDS);
        for dir in [&records, &execution] {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .recursive(true)
                .create(dir)
                .unwrap();
        }
        let (state, execution) = (
            std::fs::canonicalize(state).unwrap(),
            std::fs::canonicalize(execution).unwrap(),
        );
        let launch = json!({
            "schema": 2, "member": "call-acct", "task_id": "t-acct", "main_attempt": "att-main",
            "route": {"owner": "codex", "role": "worker", "provider": "codex", "account": "first",
                "model": "gpt", "effort": "medium"},
            "state": "awaiting", "execution_repo": execution.to_string_lossy()
        });
        for (name, body) in [
            (
                "reservations.json",
                json!({"schema": 1, "calls": {"call-acct": launch}}),
            ),
            ("call-acct-launch.json", launch.clone()),
        ] {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(state.join(DISPATCH_RECORDS).join(name))
                .unwrap();
            std::io::Write::write_all(&mut file, &serde_json::to_vec(&body).unwrap()).unwrap();
        }
        let stop = AtomicBool::new(false);
        let read = |account| {
            let host = Host {
                execution: execution.clone(),
                account,
            };
            continuation_defaults(&state, "codex", None, None, "t-acct", None, &host, &stop)
                .unwrap()
                .unwrap()
        };
        let defaults = read("codex:second");
        assert_eq!(defaults.attempt_id, "att-worker");
        assert_eq!(defaults.provider.as_deref(), Some("codex"));
        assert_eq!(defaults.account.as_deref(), Some("second"), "{defaults:?}");
        assert!(!defaults.account_conflict);
        // A worker-written account for another provider keeps the launch binding.
        let defaults = read("claude:other");
        assert_eq!(defaults.account.as_deref(), Some("first"), "{defaults:?}");
        assert!(!defaults.account_conflict);
    }

    #[test]
    fn continuation_defaults_require_exact_native_main_binding() {
        use crate::services::{CommandOutput, PeerExecutor};

        struct Host {
            room: Value,
        }
        impl PeerExecutor for Host {
            fn execute(&self, _: &ExecutionRequest, _: &AtomicBool) -> Result<CommandOutput> {
                panic!("continuation defaults must not execute a command");
            }
        }
        impl Services for Host {
            fn command(
                &self,
                command: NativeCommand,
                _: &Path,
                args: &[OsString],
                _: &AtomicBool,
            ) -> Result<CommandOutput> {
                let value = match command {
                    NativeCommand::Events => {
                        assert_eq!(args, &["list", "--json"]);
                        json!([
                            {
                                "attempt_id": "att-native-main",
                                "tool": "panel-main", "provider": "codex",
                                "state": "working", "terminal": false,
                                "refs": {"panel_role": "main", "panel_room_id": "room-1"}
                            },
                            {
                                "attempt_id": "att-owned-worker", "parent_attempt_id": "att-native-main",
                                "task_id": "native-continuation", "tool": "peer-delegate",
                                "state": "done", "terminal": true,
                                "refs": {
                                    "panel_role": "worker", "panel_access": "write",
                                    "panel_owner": "codex", "panel_room_id": "room-1",
                                    "panel_room_participant": "call-native-continuation"
                                }
                            },
                            // Same parent lineage, but the row names another
                            // owner or Room: never this dispatch's predecessor.
                            {
                                "attempt_id": "att-zz-other-owner", "parent_attempt_id": "att-native-main",
                                "task_id": "native-continuation", "state": "done", "terminal": true,
                                "refs": {
                                    "panel_role": "worker", "panel_access": "write",
                                    "panel_owner": "claude", "panel_room_id": "room-1",
                                    "panel_room_participant": "call-other-owner"
                                }
                            },
                            {
                                "attempt_id": "att-zz-other-room", "parent_attempt_id": "att-native-main",
                                "task_id": "native-continuation", "state": "done", "terminal": true,
                                "refs": {
                                    "panel_role": "worker", "panel_access": "write",
                                    "panel_owner": "codex", "panel_room_id": "room-other",
                                    "panel_room_participant": "call-other-room"
                                }
                            },
                            {
                                "attempt_id": "att-legacy-main",
                                "tool": "panel-main", "provider": "codex",
                                "state": "done", "terminal": true,
                                "refs": {
                                    "panel_role": "main", "panel_room_id": "room-other",
                                    "panel_room_participant": "legacy-main"
                                }
                            },
                            {
                                "attempt_id": "att-legacy-worker", "parent_attempt_id": "att-legacy-main",
                                "task_id": "native-continuation", "state": "done", "terminal": true,
                                "refs": {
                                    "panel_role": "worker", "panel_access": "write",
                                    "panel_owner": "codex", "panel_room_id": "room-other",
                                    "panel_room_participant": "call-legacy-continuation"
                                }
                            }
                        ])
                    }
                    NativeCommand::Room => {
                        assert!(
                            args == ["show", "--id", "room-1", "--exact", "--json"]
                                || args == ["show", "--id", "room-1", "--json"]
                        );
                        self.room.clone()
                    }
                    _ => panic!("unexpected continuation service {command:?}"),
                };
                Ok(CommandOutput {
                    stdout: serde_json::to_vec(&value).unwrap(),
                    cleanup_complete: true,
                    output_complete: true,
                    ..CommandOutput::default()
                })
            }
        }

        let mut host = Host {
            room: json!({
                "id": "room-1", "closed": false,
                "participants": [
                    {"participant": "att-native-main", "provider": "codex", "role": "main", "joined": true},
                    {"participant": "call-native-continuation", "role": "worker", "owns": ["src/"]}
                ]
            }),
        };
        let stop = AtomicBool::new(false);
        let read = |host: &Host, owner, main, attempt, room| {
            continuation_defaults(
                Path::new("."),
                owner,
                main,
                attempt,
                "native-continuation",
                room,
                host,
                &stop,
            )
        };
        let exact = Some("att-native-main");
        let room = Some("room-1");
        let defaults = read(&host, "codex", exact, None, room).unwrap().unwrap();
        assert_eq!(defaults.attempt_id, "att-owned-worker");
        assert_eq!(defaults.member, "call-native-continuation");
        assert!(
            read(&host, "codex", Some("other-main"), None, room)
                .unwrap()
                .is_none()
        );
        for (owner, main, room) in [
            ("claude", exact, room),
            ("codex", Some("other-main"), room),
            ("codex", exact, Some("room-other")),
        ] {
            assert!(
                read(&host, owner, main, exact, room)
                    .unwrap_err()
                    .message
                    .contains("continuation main does not match")
            );
        }

        // Route affinity: the recorded write dispatch must be the accepted
        // predecessor, fully evidenced, and re-resolved by current policy.
        // The final check accepts the attempt with the record digest it read.
        let pred = |id: &str| Predecessor {
            attempt_id: id.into(),
            record_sha256: defaults.record_sha256.clone(),
        };
        assert!(crate::hex(&defaults.record_sha256, 64), "{defaults:?}");
        let mut recorded = defaults.clone();
        recorded.provider = Some("claude".into());
        recorded.model = Some("claude-sonnet-5-5".into());
        recorded.effort = Some("medium".into());
        let mut reuse = sample_request("att-native-main").route;
        reuse.candidate.provider = "claude".into();
        reuse.candidate.model = "claude-sonnet-5-5".into();
        reuse.candidate.effort = "medium".into();
        let none = |_: &str| Some(false);
        let mut conflict = recorded.clone();
        conflict.account_conflict = true;
        let shadow_unused = |_: &RouteTuple| -> Result<Route> {
            panic!("affinity shadow must not run without exact evidence")
        };
        let affinity = |accepted,
                        d: Option<&ContinuationDefaults>,
                        accounts: &dyn Fn(&str) -> Option<bool>,
                        shadow: Result<Route>| {
            route_affinity(&pred(accepted), d, false, accounts, |_| shadow)
        };
        let report = affinity(
            "att-owned-worker",
            Some(&recorded),
            &none,
            Ok(reuse.clone()),
        );
        assert_eq!(report["status"], "reusable", "{report}");
        assert_eq!(report["reason"], "policy_resolves_predecessor");
        assert_eq!(
            report["predecessor_attempt_sha256"],
            crate::digest(b"att-owned-worker")
        );
        let digest = report["predecessor_tuple_sha256"].as_str().unwrap();
        assert!(crate::hex(digest, 64), "{report}");
        // The report is closed: no recorded route string, whatever the status.
        let keys = report.as_object().unwrap().keys().collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "schema",
                "kind",
                "status",
                "reason",
                "predecessor_attempt_sha256",
                "predecessor_tuple_sha256"
            ]
        );
        let mut drifted = reuse.clone();
        drifted.candidate.effort = "high".into();
        let report = affinity("att-owned-worker", Some(&recorded), &none, Ok(drifted));
        assert_eq!(report["status"], "ineligible");
        assert_eq!(report["reason"], "policy_re_resolves_predecessor");
        // The digest binds the recorded tuple, not the shadow's outcome.
        assert_eq!(report["predecessor_tuple_sha256"], digest);
        let report = affinity(
            "att-owned-worker",
            Some(&recorded),
            &none,
            Err(Error::new("no eligible")),
        );
        assert_eq!(report["status"], "ineligible");
        assert_eq!(report["reason"], "policy_excludes_predecessor");
        for (accepted, d, overridden, accounts, status, reason) in [
            (
                "att-legacy-worker",
                Some(&recorded),
                false,
                &none as &dyn Fn(&str) -> Option<bool>,
                "unknown",
                "predecessor_not_newest_dispatch",
            ),
            (
                "att-owned-worker",
                None,
                false,
                &none,
                "unknown",
                "predecessor_dispatch_unrecorded",
            ),
            (
                "att-owned-worker",
                Some(&defaults),
                false,
                &none,
                "unknown",
                "predecessor_route_unrecorded",
            ),
            (
                "att-owned-worker",
                Some(&recorded),
                false,
                &|p: &str| Some(p == "claude"),
                "unknown",
                "account_binding_unrecorded",
            ),
            // An unresolved registry or a binding recorded for another
            // provider is unresolved account evidence, never reuse.
            (
                "att-owned-worker",
                Some(&recorded),
                false,
                &|_: &str| None,
                "unknown",
                "account_registry_unresolved",
            ),
            (
                "att-owned-worker",
                Some(&conflict),
                false,
                &none,
                "unknown",
                "account_binding_conflict",
            ),
            (
                "att-owned-worker",
                Some(&recorded),
                true,
                &none,
                "overridden",
                "operator_route_override",
            ),
        ] {
            let report = route_affinity(&pred(accepted), d, overridden, accounts, shadow_unused);
            assert_eq!(report["status"], status, "{report}");
            assert_eq!(report["reason"], reason, "{report}");
        }
        // The same attempt whose record changed after defaults read it, such as
        // a rewritten account ref, is not the accepted record's evidence.
        let mut row = json!({
            "attempt_id": "att-owned-worker", "parent_attempt_id": "att-native-main",
            "task_id": "native-continuation", "tool": "peer-delegate",
            "state": "done", "terminal": true,
            "refs": {
                "panel_room_participant": "call-native-continuation",
                "panel_access": "write", "panel_role": "worker",
                "panel_owner": "codex", "panel_room_id": "room-1"
            }
        });
        assert_eq!(route_record_digest(&row), defaults.record_sha256);
        row["refs"]["panel_account"] = json!("claude:other");
        let changed = Predecessor {
            attempt_id: "att-owned-worker".into(),
            record_sha256: route_record_digest(&row),
        };
        assert_ne!(changed.record_sha256, defaults.record_sha256);
        let report = route_affinity(&changed, Some(&recorded), false, none, shadow_unused);
        assert_eq!(report["status"], "unknown", "{report}");
        assert_eq!(report["reason"], "predecessor_record_changed", "{report}");
        assert!(report["predecessor_tuple_sha256"].is_null(), "{report}");
        let mut bound = recorded.clone();
        bound.account = Some("work".into());
        let mut pinned = reuse.clone();
        pinned.account = Some("work".into());
        let report = affinity(
            "att-owned-worker",
            Some(&bound),
            &|_: &str| Some(true),
            Ok(pinned),
        );
        assert_eq!(report["status"], "reusable");
        assert_ne!(report["predecessor_tuple_sha256"], digest);
        assert_eq!(
            affinity(
                "att-owned-worker",
                Some(&bound),
                &|_: &str| Some(true),
                Ok(reuse)
            )["status"],
            "ineligible"
        );
        // Recorded route strings never reach the report, whatever their shape
        // or status, and an attempt id appears only when it is an identifier.
        let refused = concat!("gh", "p_12345678901234567890abcd");
        for value in [
            refused,
            "openrouter/thinkingmachines/inkling:free",
            "/srv/models/private",
            concat!("gh", "p_1234567890\"1234567890abcd"),
            concat!("gh", "p_1234567890\\1234567890abcd"),
        ] {
            for field in ["provider", "model", "effort", "account"] {
                let mut leaked = recorded.clone();
                let slot = match field {
                    "provider" => &mut leaked.provider,
                    "model" => &mut leaked.model,
                    "effort" => &mut leaked.effort,
                    _ => &mut leaked.account,
                };
                *slot = Some(value.into());
                for overridden in [false, true] {
                    let report = route_affinity(
                        &pred("att-owned-worker"),
                        Some(&leaked),
                        overridden,
                        |_: &str| Some(true),
                        |_| Err(Error::new("no eligible")),
                    );
                    let text = report.to_string();
                    let escaped = serde_json::to_string(value).unwrap();
                    assert!(
                        !text.contains(value) && !text.contains(&escaped[1..escaped.len() - 1]),
                        "{field} {report}"
                    );
                }
            }
        }
        // The accepted attempt id is reported only as a digest, whatever it holds.
        for id in ["../att", "att\"x", "", "att-owned-worker"] {
            let mut odd = recorded.clone();
            odd.attempt_id = id.into();
            let report =
                route_affinity(&pred(id), Some(&odd), false, none, |_| Err(Error::new("x")));
            assert_eq!(
                report["predecessor_attempt_sha256"],
                crate::digest(id.as_bytes())
            );
            if !id.is_empty() {
                assert!(!report.to_string().contains(id), "{report}");
            }
        }
        // A panic in the evidence or the shadow is unknown, never a failure.
        let accounts_panic = |_: &str| -> Option<bool> { panic!("affinity evidence fault") };
        for report in [
            route_affinity(
                &pred("att-owned-worker"),
                Some(&recorded),
                false,
                none,
                |_| panic!("affinity shadow fault"),
            ),
            route_affinity(
                &pred("att-owned-worker"),
                Some(&recorded),
                false,
                accounts_panic,
                shadow_unused,
            ),
        ] {
            assert_eq!(report["status"], "unknown", "{report}");
            assert_eq!(report["reason"], "shadow_error", "{report}");
            assert!(report["predecessor_tuple_sha256"].is_null(), "{report}");
        }

        host.room["participants"][0]["joined"] = false.into();
        assert!(
            read(&host, "codex", exact, None, room)
                .unwrap_err()
                .message
                .contains("native main Room membership is unconfirmed")
        );
    }

    #[test]
    fn pinned_account_is_forwarded_and_unpinned_is_not() {
        let store = Store::open(Path::new(".")).unwrap();
        let mut req = sample_request("att_main_1");
        req.route.role = "worker".into();
        req.route.access = "read".into();
        req.route.purpose = "explain".into();
        req.verify = None;
        req.brief = None;
        req.route.account = Some("work".into());
        let account = |req: &DispatchRequest| {
            let (_, argv) = command(req, &store).unwrap();
            argv.iter()
                .position(|v| v == "--account")
                .map(|i| argv[i + 1].clone())
        };
        assert!(!req.route.explicit_target);
        assert_eq!(account(&req), None);
        req.route.account_pinned = true;
        assert_eq!(account(&req), Some("work".into()));
        req.route.account = None;
        assert_eq!(account(&req), None);
    }
}
