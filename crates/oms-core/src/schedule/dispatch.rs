//! Claim due work once, record its outcome and keep the tick alive through settlement.

use super::{
    CiOn, Do, ENDED, Fire, KEEP, LATE, LOST, Offset, Outcome, PASS, RunOn, Schedule, State, UNREAD,
    When, load, local_offset, settled, tick_lock, under_lock,
};
use crate::{
    blocking,
    github::{self, CheckState},
    process, remote,
    runs::Manager,
    scrub,
    store::Store,
    types::{Failure, Result, RunRecord, RunRequest, RunStatus},
};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

/// How a run looks to a pass.
#[derive(Clone, Debug)]
pub struct Going {
    pub status: RunStatus,
    pub live: bool,
    /// Why it ended so, as its record says.
    pub why: Option<String>,
    /// Its owner died and no core has recorded its end yet.
    pub orphan: bool,
    pub artifacts_verified: bool,
    pub slurm: bool,
    pub attempt: Option<i64>,
}

/// A run's status, and whether it still goes on: one whose owner died does not,
/// though no core has settled it yet. None once it is pruned; an error says nothing of it.
pub(super) fn going(store: &Store, id: &str) -> Result<Option<Going>> {
    let Some(run) = store.known(id)? else {
        return Ok(None);
    };
    let why = run.error.as_ref().map(|e| e.message.clone());
    let dead = run.owner.as_ref().is_some_and(|o| !process::is_alive(o));
    let orphan = run.status.is_live() && dead;
    let remote = run.remote.as_deref();
    Ok(Some(Going {
        status: if orphan {
            RunStatus::Interrupted
        } else {
            run.status
        },
        live: run.status.is_live() && !dead,
        why,
        orphan,
        artifacts_verified: remote.is_some_and(|r| r.artifacts_verified(store)),
        slurm: remote.is_some_and(|r| r.slurm.is_some()),
        attempt: remote.and_then(remote::Record::attempt),
    }))
}

/// What a pass knows besides the schedules.
pub struct Seen<'a> {
    pub now: i64,
    /// Whether this process starts agent work.
    pub agents: bool,
    /// None for a run that is gone, an error while nobody can tell.
    pub run: &'a dyn Fn(&str) -> Result<Option<Going>>,
    /// The checks of each CI schedule that could be read, by schedule id.
    pub checks: &'a HashMap<String, CheckState>,
    pub watched: &'a HashMap<String, Option<i64>>,
    pub confirmed: &'a HashMap<String, i64>,
    pub offset: Offset<'a>,
}

/// Agent work a pass claimed; the caller starts it and records how that went.
pub struct Start {
    pub id: String,
    pub due: i64,
    pub request: RunRequest,
}

fn settle(s: &mut Schedule, seen: &Seen) {
    let mut told = Vec::new();
    let mut unresolved = None;
    for f in &mut s.history {
        match (f.outcome, &f.run) {
            (Outcome::Started, Some(run)) => match (seen.run)(run) {
                Ok(Some(g)) if g.live => (f.status, f.note) = (Some(g.status), None),
                // The core that recovers it records how it ended, and why.
                Ok(Some(g)) if g.orphan => f.note = None,
                Ok(Some(g)) => {
                    (f.outcome, f.status) = (Outcome::Ended, Some(g.status));
                    f.note = g
                        .why
                        .map(|w| scrub::head(&scrub::redact(&w), 300).to_string());
                }
                Ok(None) => {
                    (f.outcome, f.note) = (Outcome::Lost, Some("its run's record is gone".into()))
                }
                // It may still go on: its fire stays open, and a later look reads it again.
                Err(Failure { message, .. }) => {
                    let why = format!("its run's record could not be read ({message})");
                    f.note = Some(scrub::head(&scrub::redact(&why), 300).to_string());
                    if seen.now.saturating_sub(f.at) > UNREAD {
                        f.outcome = Outcome::Lost;
                        unresolved = Some(run.clone());
                    }
                }
            },
            (Outcome::Starting, _) if seen.now - f.at > LOST => {
                (f.outcome, f.note) = (
                    Outcome::Lost,
                    Some("its process ended while it was starting".into()),
                );
            }
            _ => continue,
        }
        if f.outcome != Outcome::Started {
            told.push(f.due);
        }
    }
    // A queue or a retry can outlast a single attempt. Never infer that it is safe to overlap.
    if let Some(run) = unresolved
        && matches!(s.state, State::Active | State::Paused)
    {
        s.end(
            State::Failed,
            format!(
                "cannot read run {run}; check whether it is still running before scheduling again"
            ),
            seen.now,
        );
    }
    for due in told {
        s.tell(due);
    }
}

/// When the schedule is due now, if it is; it may end it instead.
fn due(s: &mut Schedule, seen: &Seen) -> Option<i64> {
    let now = seen.now;
    match &s.when {
        When::AfterRun { run } | When::AfterOutcome { run, .. } => match (seen.run)(run) {
            // A dead owner cannot tell us that its worker has stopped.
            Ok(Some(g)) if g.live || g.orphan => None,
            Ok(Some(g)) => {
                let When::AfterOutcome { on, .. } = s.when else {
                    return Some(now);
                };
                if g.slurm
                    && g.attempt
                        .is_none_or(|a| seen.confirmed.get(run) != Some(&a))
                {
                    return None;
                }
                let matches = match on {
                    RunOn::Completed => true,
                    RunOn::Succeeded => g.status == RunStatus::Succeeded,
                    RunOn::Failed => matches!(g.status, RunStatus::Failed | RunStatus::TimedOut),
                    RunOn::Cancelled => g.status == RunStatus::Cancelled,
                    RunOn::ArtifactsVerified
                        if g.status == RunStatus::Succeeded && !g.artifacts_verified =>
                    {
                        return None;
                    }
                    RunOn::ArtifactsVerified => g.artifacts_verified,
                };
                if matches {
                    return Some(now);
                }
                let why = format!("run {run} ended as {:?}", g.status);
                s.record(Fire::new(now, now, Outcome::NotNeeded, Some(why.clone())));
                s.tell(now);
                s.end(State::Done, why, now);
                None
            }
            // Nor can a record that cannot be read now; `until` ends the wait.
            Err(_) => None,
            Ok(None) => {
                // Its session hears the loss once, before the schedule ends.
                let why = format!("run {run} is not known any more");
                s.record(Fire::new(now, now, Outcome::Lost, Some(why.clone())));
                s.tell(now);
                s.end(State::Failed, why, now);
                None
            }
        },
        When::Watch { .. } => super::watch::due(s, seen),
        When::Ci { on, .. } => match seen.checks.get(&s.id)? {
            CheckState::Pending | CheckState::NoChecks | CheckState::Unknown => None,
            CheckState::Failed | CheckState::Cancelled => Some(now),
            _ if *on == CiOn::Done => Some(now),
            _ => {
                let note = Some("the checks passed, so there was nothing to do".into());
                s.record(Fire::new(now, now, Outcome::NotNeeded, note));
                s.tell(now);
                s.end(State::Done, "the checks passed", now);
                None
            }
        },
        _ => s.next_due.filter(|d| *d <= now),
    }
}

/// Ended schedules stay a while for their history, unless their directory is gone;
/// the newest [`ENDED`] of them at most. One whose run may still go on stays.
fn prune(all: &mut Vec<Schedule>, now: i64) {
    all.retain(|s| {
        let kept = s
            .ended_at
            .is_none_or(|t| now - t < KEEP && Path::new(&s.cwd).is_dir());
        kept || s.open()
    });
    let mut ended: Vec<_> = all
        .iter()
        .filter_map(|s| s.ended_at.filter(|_| !s.open()))
        .collect();
    ended.sort_unstable_by(|a, b| b.cmp(a));
    if let Some(oldest) = ended.get(ENDED).copied() {
        all.retain(|s| s.ended_at.is_none_or(|t| t > oldest) || s.open());
    }
}

/// One look at every schedule: settles earlier fires, ends what expired and fires
/// what is due, each due time once. Agent work goes back to the caller to start.
pub fn claim(all: &mut Vec<Schedule>, seen: &Seen) -> Vec<Start> {
    let now = seen.now;
    prune(all, now);
    let mut starts = Vec::new();
    for s in all.iter_mut() {
        settle(s, seen);
        if s.state != State::Active {
            continue;
        }
        if s.until.is_some_and(|u| now >= u) {
            s.end(State::Expired, "its end passed", now);
            continue;
        }
        if s.agent() && !seen.agents {
            continue;
        }
        if s.needs_approval() && !s.approved {
            s.end(State::Failed, "it was stored without the user's yes", now);
            continue;
        }
        let Some(due) = due(s, seen) else { continue };
        // settle already read each started run. Its fire remains open until
        // recovery resolves an orphan, even if the owner is no longer live.
        let busy = s.history.iter().rev().find(|f| f.open());
        if let Some(busy) = busy {
            let run = busy.run.as_deref().unwrap_or("the run before");
            // An open fire has a note only while its run cannot be read.
            let note = Some(match &busy.note {
                Some(why) => format!("{run} may still go on: {why}"),
                None => format!("{run} still went on"),
            });
            s.record(Fire::new(due, now, Outcome::Skipped, note));
            s.advance(now, seen.offset);
            continue;
        }
        s.fires += 1;
        let mut fire = Fire::new(due, now, Outcome::Reminded, None);
        if let When::AfterOutcome { run, .. } = &s.when
            && let Some(attempt) = seen.confirmed.get(run)
        {
            fire.note = Some(format!("run {run}, submission {attempt}"));
        }
        fire.late_secs = if now - due > LATE { now - due } else { 0 };
        match &s.action {
            Do::Remind { .. } => s.tell(due),
            Do::Agent {
                action,
                task,
                provider,
                model,
            } => {
                fire.outcome = Outcome::Starting;
                starts.push(Start {
                    id: s.id.clone(),
                    due,
                    request: RunRequest {
                        action: *action,
                        task: task.clone(),
                        cwd: s.cwd.clone(),
                        provider: provider.clone(),
                        model: model.clone(),
                        session: s.session.clone(),
                        ..Default::default()
                    },
                });
            }
        }
        s.record(fire);
        s.advance(now, seen.offset);
        if s.state == State::Active && !s.when.recurring() {
            s.end(State::Done, "it fired", now);
        }
    }
    starts
}

/// Records how starting a claimed fire went. A run that a used-up plan refuses
/// waits for its reset by itself, as every queued run does; it is never paid instead.
fn started(
    store: &Store,
    book: fs::File,
    id: &str,
    due: i64,
    outcome: Result<RunRecord>,
) -> Result<bool> {
    under_lock(store, book, |all| {
        let Some(s) = all.iter_mut().find(|s| s.id == id) else {
            return Ok(false);
        };
        let Some(at) = s
            .history
            .iter()
            .rposition(|f| f.due == due && f.outcome == Outcome::Starting)
        else {
            return Ok(false);
        };
        // A one-shot is Done firing before its provider probe. Re-read the
        // claim after that probe; cancellation can still win in between.
        let f = &mut s.history[at];
        if !s.approved || !matches!(s.state, State::Active | State::Done) {
            f.outcome = Outcome::Refused;
            f.note = Some("schedule no longer active or approved; no dispatch".into());
            // The history is still visible. Pausing or cancelling is not
            // permission to wake Pi for a new turn.
            if !matches!(s.state, State::Paused | State::Cancelled) {
                s.tell(due);
            }
            return Ok(false);
        }
        match outcome {
            Ok(run) => {
                (f.outcome, f.run, f.status, f.note) =
                    (Outcome::Started, Some(run.id), Some(run.status), None)
            }
            Err(e) => {
                let why = scrub::redact(&e.message);
                (f.outcome, f.note) = (Outcome::Refused, Some(scrub::head(&why, 500).to_string()));
                s.tell(due);
                return Ok(false);
            }
        }
        Ok(true)
    })
}

/// Nothing can happen now: no time has come, no event is watched, no fire is open.
pub fn quiet(all: &[Schedule], now: i64) -> bool {
    all.iter().all(|s| {
        !s.open()
            && (s.state != State::Active
                || !s.when.event()
                    && s.next_due.is_none_or(|d| d > now)
                    && s.until.is_none_or(|u| u > now))
    })
}

/// When a look is next worth it, in seconds from now: at most `PASS`.
/// Agent work counts only where this process starts it.
pub(super) fn next_look(all: &[Schedule], now: i64, agents: bool) -> u64 {
    let soonest = all
        .iter()
        .filter(|s| s.state == State::Active && (agents || !s.agent()))
        .filter_map(|s| s.next_due)
        .min();
    soonest.map_or(PASS, |d| (d - now).clamp(1, PASS as i64) as u64)
}

/// The state of a commit's checks as all sessions share them, through `gh`.
async fn checks(store: &Store, cwd: &str, commit: &str) -> Option<CheckState> {
    let mut here = github::here(Path::new(cwd)).await.ok()??;
    here.commit = commit.into();
    let reading = github::status(store, &here, false).await.ok()?;
    // A lookup error can carry the previous value for display, not for action.
    let hosted = reading.value?;
    (reading.error.is_none() && hosted.commit == commit && hosted.pushed_at.is_some())
        .then_some(hosted.checks.state)
}

/// A tick starts agents and returns their IDs. A session instead reports whether
/// a detached tick is needed, using the same observations under the book lock.
pub(super) async fn pass(manager: &Arc<Manager>, agents: bool) -> Result<(Vec<String>, bool)> {
    let store = manager.store.clone();
    let all = load(&store)?;
    if all.is_empty() {
        return Ok((Vec::new(), false));
    }
    let mut read = HashMap::new();
    let mut away = Vec::new();
    let mut strict = Vec::new();
    for s in &all {
        if let (State::Active, When::Ci { commit, .. }) = (s.state, &s.when)
            && let Some(state) = checks(&store, &s.cwd, commit).await
        {
            read.insert(s.id.clone(), state);
        }
        if s.state == State::Active {
            match &s.when {
                When::AfterRun { run } if run.starts_with('m') => away.push(run.clone()),
                When::AfterOutcome { run, on } if run.starts_with('m') => {
                    away.push(run.clone());
                    strict.push((run, *on));
                }
                _ => {}
            }
        }
    }
    // Their records are only as new as the last look, and with Pi closed nobody else looks. A
    // session reads what comes later in its next pass; a tick ends after this one.
    let patience = if agents { Duration::MAX } else { remote::SOON };
    let (_, watched) = tokio::join!(
        async {
            if !away.is_empty()
                && let Ok(cfg) = manager.recovery_config()
            {
                remote::glance(&store, &cfg, &away, patience).await;
            }
        },
        super::watch::observe(manager, &all),
    );
    // Until the results of one that succeeded are here, no answer of Slurm makes it due.
    let waits = |(run, on): &(&String, RunOn)| {
        *on == RunOn::ArtifactsVerified
            && going(&store, run).is_ok_and(|g| {
                g.is_some_and(|g| g.status == RunStatus::Succeeded && !g.artifacts_verified)
            })
    };
    strict.retain(|one| !waits(one));
    let strict: BTreeSet<_> = strict.into_iter().map(|(run, _)| run.clone()).collect();
    // Read anew: the settings may have changed during the look.
    let confirmed = if !strict.is_empty()
        && let Ok(cfg) = manager.recovery_config()
    {
        remote::confirmed(&store, &cfg, strict, false, patience).await
    } else {
        HashMap::new()
    };
    let book = if agents {
        Some(tick_lock(&store).await?)
    } else {
        None
    };
    let kept = store.clone();
    let (starts, ready) = blocking(move || {
        let book = match book {
            Some(guard) => guard,
            None => kept.hold("schedules/lock", "holds the schedules")?,
        };
        let run = |id: &str| going(&kept, id);
        let seen = Seen {
            now: crate::now(),
            agents,
            run: &run,
            checks: &read,
            confirmed: &confirmed,
            watched: &watched,
            offset: &local_offset,
        };
        under_lock(&kept, book, |all| {
            let starts = claim(all, &seen);
            Ok((starts, !agents && agent_due(all, &seen)))
        })
    })
    .await?;
    let mut ids = Vec::new();
    for start in starts {
        let (release, linked) = oneshot::channel();
        let outcome = manager.scheduled(start.request, linked).await;
        if let Ok(run) = &outcome {
            ids.push(run.id.clone());
        }
        let store = store.clone();
        let book = tick_lock(&store).await?;
        // The sender is dropped on every error or missing claim. No worker
        // may call a provider before the book contains its run ID.
        if blocking(move || started(&store, book, &start.id, start.due, outcome)).await? {
            let _ = release.send(());
        }
    }
    Ok((ids, ready))
}

/// The detached look: starts the agent work that is due, and stays while that runs
/// so that its outcome is recorded, looking again meanwhile. One at a time runs;
/// with nothing to do it ends at once and, once no agent work is scheduled and no
/// remote run is followed, stops its timer. Beside that it looks at the remote runs that
/// are due and brings what they owe: neither holds up the other.
pub async fn tick(manager: Arc<Manager>) -> Result<()> {
    let wake = manager.store.schedules().join("wake");
    let Some(turn) = manager.store.lock("schedules/tick.lock")? else {
        // Coalesce wake-ups. This empty file never authorizes work; a missed
        // hint costs at most the usual interval. The book alone decides.
        let _ = fs::File::create_new(&wake);
        return Ok(());
    };
    let mut waits = tokio::task::JoinSet::new();
    let mut round = None::<(Instant, tokio::task::AbortHandle)>;
    loop {
        let _ = fs::remove_file(&wake);
        // A terminal status can precede the last durable write. Only retire
        // waiters before a pass, so it reconciles every completion we consume.
        while waits.try_join_next().is_some() {}
        // Before the pass, and at most one a pass: a try that ends at once may leave its run due.
        let idle = |(at, last): &(Instant, tokio::task::AbortHandle)| {
            last.is_finished() && at.elapsed().as_secs() >= PASS
        };
        if round.as_ref().is_none_or(idle) {
            let store = manager.store.clone();
            let next = blocking(move || Ok(remote::next(&store))).await;
            if next == Ok(Some(0))
                && let Ok(cfg) = manager.machine_config()
            {
                let looks = remote::recover(manager.store.clone(), cfg);
                round = Some((Instant::now(), waits.spawn(looks)));
            }
        }
        for id in pass(&manager, true).await?.0 {
            let manager = manager.clone();
            waits.spawn(async move {
                let _ = manager.wait(&id).await;
            });
        }
        if waits.is_empty() {
            // A one-shot can be saved after our last pass. Its new tick might
            // already have yielded to us. Give up ownership under the same
            // lock as add(), so either we see it or its tick can take over.
            let _book = tick_lock(&manager.store).await?;
            let now = crate::now();
            if load(&manager.store)?.iter().any(|s| {
                s.state == State::Active
                    && s.agent()
                    && matches!(s.when, When::At { .. })
                    && s.next_due.is_some_and(|d| d <= now)
            }) {
                continue;
            }
            drop(turn);
            break;
        }
        // While we own a live run, look only for a wake hint, not the whole
        // schedule, CI or the run list. No timer at all after the last run.
        let notified = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if wake.is_file() {
                    break;
                }
            }
        };
        tokio::select! {
            _ = waits.join_next() => (),
            () = notified => (),
            () = tokio::time::sleep(Duration::from_secs(PASS)) => (),
        }
    }
    settled(&manager.store);
    Ok(())
}

/// Whether agent work is due that this process should hand to a tick.
pub(super) fn agent_due(all: &mut [Schedule], seen: &Seen) -> bool {
    all.iter_mut()
        .any(|s| s.state == State::Active && s.agent() && due(s, seen).is_some())
}
