//! Bind checks to a goal and turn, then validate run and workspace evidence.

use super::storage::{get, put};
use super::{CheckTurn, Goal, Item, Seen, State, Verification, text};
use crate::{
    runs::Manager,
    scrub,
    types::{
        Action, Failure, JobRequest, Result, RunRecord, RunStatus, WorkspaceObservation,
        WorkspacePoint,
    },
};

/// Called with goals.lock held from authorization through reservation. A
/// concurrent client can retrieve the receipt, not start another command.
pub(crate) fn automatic(
    manager: &Manager,
    job: &JobRequest,
    cwd: &std::path::Path,
    expected: &CheckTurn,
) -> Result<Goal> {
    let refused = || {
        Failure::invalid(
            "the goal, turn or approved check changed; inspect the goal before continuing",
        )
    };
    let session = job.session.as_deref().ok_or_else(refused)?;
    let goal = get(manager, session)?.ok_or_else(refused)?;
    let command = goal.check.as_deref().ok_or_else(refused)?;
    let matches = match &goal.prefix {
        Some(p) => job.command == format!("{p}\n{command}"),
        None => job.command == command,
    };
    if !matches
        || goal.state != State::Active
        || cwd != std::path::Path::new(&goal.cwd)
        || goal.id != expected.id
        || goal.turns != expected.turn
    {
        return Err(refused());
    }
    Ok(goal)
}

/// A reservation never transfers a job across sessions or authorizes
/// repeating a missing record. Callers hold goals.lock.
pub(crate) fn receipt(
    manager: &Manager,
    session: &str,
    goal: &Goal,
    id: &str,
) -> Result<RunRecord> {
    if let Ok(run) = manager.get(id)
        && goal
            .check
            .as_deref()
            .is_some_and(|cmd| matches_check(goal, session, cmd, &run))
        && run
            .workspace_observation
            .as_ref()
            .and_then(|o| o.goal_id.as_ref())
            == Some(&goal.id)
    {
        return Ok(run);
    }
    let reason = format!(
        "the check was reserved as {id} but its result is unknown; not running it again. Inspect the workspace and end the goal"
    );
    if goal.state == State::Active {
        let mut paused = goal.clone();
        paused.state = State::Paused;
        paused.reason = Some(reason.clone());
        paused.until = None;
        put(manager, session, Some(&paused))?;
    }
    Err(Failure::invalid(reason))
}

pub(crate) fn reserve(manager: &Manager, session: &str, goal: &mut Goal, id: &str) -> Result<()> {
    goal.check_run = Some(id.to_string());
    put(manager, session, Some(goal))
}

/// Match at job creation, before any command can change the workspace. No
/// caller flag is necessary, and a later goal cannot adopt an earlier job.
pub(crate) fn for_job(
    manager: &Manager,
    job: &JobRequest,
    cwd: &std::path::Path,
) -> Option<WorkspaceObservation> {
    let goal = get(manager, job.session.as_deref()?).ok()??;
    if goal.state != State::Active || cwd != std::path::Path::new(&goal.cwd) {
        return None;
    }
    let task = scrub::redact(&job.command);
    let mut commands = goal
        .check
        .iter()
        .chain(goal.items.iter().filter_map(|i| i.command.as_ref()));
    if !commands.any(|cmd| takes(&goal, cmd, &task)) {
        return None;
    }
    // A later read of two second-resolution timestamps cannot prove order.
    // Record which prerequisites actually held before starting this command.
    let ready_workers = goal
        .items
        .iter()
        .filter_map(|i| i.worker.as_ref())
        .filter_map(|id| manager.heir(id).ok().filter(worker_ready))
        .map(|r| r.id)
        .collect();
    Some(WorkspaceObservation {
        goal_id: Some(goal.id),
        goal_turn: job.goal_check.as_ref().map(|check| check.turn),
        ready_workers,
        ..Default::default()
    })
}

/// For explicit status, check active ticks against one current point without
/// resuming a paused goal or rewriting a historical completion.
pub(crate) async fn refresh(manager: &Manager, goal: &mut Goal) {
    if matches!(goal.state, State::Active | State::Paused)
        && goal.items.iter().any(Item::recheckable)
    {
        let seen = Seen {
            point: manager.observe_workspace(goal.cwd.as_ref(), false).await,
            remote: super::remote::read(manager, goal, None, true).await,
            ..Default::default()
        };
        recheck(manager, goal, Some(&seen));
    }
}

/// For a result requested outside Pi: validity of this run on disk, not
/// permission to transfer a tick to a different goal or session.
pub async fn evidence(manager: &Manager, r: &RunRecord) -> Verification {
    let Some(id) = r
        .workspace_observation
        .as_ref()
        .and_then(|o| o.goal_id.as_deref())
    else {
        return Verification::Unverified;
    };
    if r.status.is_live() {
        return Verification::Unverified;
    }
    if r.status != RunStatus::Succeeded || r.exit_code != Some(0) {
        return Verification::Failed;
    }
    let now = manager.observe_workspace(r.cwd.as_ref(), false).await;
    validity(id, r, now.as_ref())
}

pub(super) fn validity(id: &str, r: &RunRecord, now: Option<&WorkspacePoint>) -> Verification {
    let Some(o) = &r.workspace_observation else {
        return Verification::Unverified;
    };
    if o.goal_id.as_deref() != Some(id) {
        return Verification::Unverified;
    }
    let (Some(before), Some(after), Some(now)) = (&o.before, &o.after, now) else {
        return Verification::Inconclusive;
    };
    if o.machine.as_deref() != Some(&crate::verify::machine())
        || before.changed(after)
        || before.index.is_none()
        || now.index.is_none()
    {
        Verification::Inconclusive
    } else if after.changed(now) {
        Verification::Stale
    } else {
        Verification::Valid
    }
}

pub(super) fn finished_before(worker: &RunRecord, job: &RunRecord) -> bool {
    worker_ready(worker)
        && job
            .workspace_observation
            .as_ref()
            .is_some_and(|o| o.ready_workers.contains(&worker.id))
}

fn worker_ready(worker: &RunRecord) -> bool {
    worker.status == RunStatus::Succeeded
        && worker.finished_at.is_some()
        && worker.verified.as_ref().is_none_or(|check| check.passed)
        && !matches!(
            worker.verdict,
            Some(crate::types::Verdict::Rejected | crate::types::Verdict::Superseded)
        )
}

pub(super) fn recheck(manager: &Manager, goal: &mut Goal, seen: Option<&Seen>) {
    let point = seen.and_then(|s| s.point.as_ref());
    // Only an explicit move can carry an already accepted tick across sessions.
    for item in goal.items.iter_mut().filter(|i| i.recheckable()) {
        item.verification = item
            .run
            .as_deref()
            .and_then(|id| manager.get(id).ok())
            .filter(|r| {
                r.cwd == goal.cwd
                    && r.status == RunStatus::Succeeded
                    && r.exit_code == Some(0)
                    && item.worker.as_ref().is_none_or(|id| {
                        manager
                            .heir(id)
                            .is_ok_and(|worker| finished_before(&worker, r))
                    })
            })
            .map_or(Verification::Unverified, |r| validity(&goal.id, &r, point));
        if item.verification == Verification::Valid
            && let Some(remote) = &item.remote
        {
            item.verification = match (seen, item.run.as_deref(), item.proof.as_ref()) {
                (Some(seen), Some(id), Some(proof)) => match remote.check(manager, seen, id) {
                    Ok(fresh) if &fresh == proof => Verification::Valid,
                    Ok(_) => Verification::Stale,
                    Err(state) => state,
                },
                _ => Verification::Inconclusive,
            };
        }
        item.verified = item.verification == Verification::Valid;
    }
}

/// Whether `r` is a run of `command` as the user approved it (behind the session's
/// shell prefix, if any), in `session`, where the goal works, begun at or after the
/// second the goal was set (times have one-second resolution).
pub(super) fn matches_check(goal: &Goal, session: &str, command: &str, r: &RunRecord) -> bool {
    r.action == Action::Job
        && takes(goal, command, &r.task)
        && r.cwd == goal.cwd
        && r.session.as_deref() == Some(session)
        && r.created_at >= goal.started_at
}

pub(super) fn proves(goal: &Goal, session: &str, command: &str, r: &RunRecord) -> bool {
    matches_check(goal, session, command, r)
        && r.status == RunStatus::Succeeded
        && r.exit_code == Some(0)
}

/// Whether `task` is `command`, alone or behind the shell prefix the goal was set with.
pub(super) fn takes(goal: &Goal, command: &str, task: &str) -> bool {
    let prefixed = |p: &String| task == format!("{p}\n{command}");
    task == command || goal.prefix.as_ref().is_some_and(prefixed)
}

/// Ticks a criterion. Only a run (`run`) that `proves` its command verifies it; one
/// run verifies every criterion of that command. Words alone claim it.
pub(super) fn tick(
    manager: &Manager,
    session: &str,
    goal: &mut Goal,
    item: usize,
    evidence: Option<String>,
    run: Option<String>,
    seen: &Seen,
) -> Result<()> {
    let count = goal.items.len();
    let Some(at) = item.checked_sub(1).filter(|at| *at < count) else {
        return Err(Failure::invalid(match count {
            0 => "this goal has no criteria; its check decides".to_string(),
            n => format!("item must be 1 to {n}"),
        }));
    };
    let mut evidence = text("evidence", evidence.as_deref().unwrap_or_default())?;
    if let Some(id) = run.as_deref() {
        let Some(command) = &goal.items[at].command else {
            return Err(Failure::invalid(
                "this criterion has no command to verify it; tick it without run, as claimed",
            ));
        };
        let record = manager.get(id)?;
        if !proves(goal, session, command, &record) {
            return Err(Failure::invalid(format!(
                "run {id} is no run of `{command}` where the goal works, in this session, \
                 begun after the goal was set, that exited 0; nothing was ticked"
            )));
        }
        let state = validity(&goal.id, &record, seen.point.as_ref());
        if state != Verification::Valid {
            return Err(Failure::invalid(format!(
                "run {id}: {state:?} evidence; repeat the check on the current workspace"
            )));
        }
        evidence = format!("{evidence} (run {id})");
    }
    let entry = &mut goal.items[at];
    if let Some(remote) = &entry.remote {
        let id = run.as_deref().ok_or_else(|| {
            Failure::invalid("remote evidence needs the background command run ID")
        })?;
        let proof = remote.check(manager,seen,id).map_err(|state| Failure::invalid(format!(
            "{state:?} remote evidence for {id}; check its child run, attempt, results and thresholds"
        )))?;
        evidence.push_str(&format!(" (remote {})", proof.run));
        entry.proof = Some(proof);
    }
    (entry.done, entry.evidence, entry.verified) = (true, Some(evidence), run.is_some());
    entry.verification = if entry.verified {
        Verification::Valid
    } else {
        Verification::Unverified
    };
    entry.run = run;
    Ok(())
}
