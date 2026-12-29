//! Match live and historical Slurm rows to submissions before updating or controlling jobs.

use super::{
    By, Contact, Event, Link, MOST_ROWS, Progress, Record, Span, Word, follow, load, records,
    recover, save, transport::settled, unread, word,
};
use crate::{
    cache::{self, Reading},
    config::{Config, Paths, Project, Submit},
    machines::{self, State},
    runs::Manager,
    scrub,
    slurm::{self, Job, Phase},
    store::Store,
    types::{Failure, FailureKind, Result},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs::File, path::Path, time::Duration};
use tokio::time::Instant;

/// Looks that have to agree before something uncertain counts.
pub(super) const SURE: u32 = 3;
/// Seconds from one of them to the next that counts: each submission is a look too.
const APART: i64 = super::PACE / 2;
/// How long a submission waits for another. What a display's look settles takes less.
const TURN: Duration = Duration::from_secs(30);
const BRIEF: Duration = Duration::from_secs(20);
/// More than a slow cluster takes for its login files, its queue and its accounting.
const LONG: Duration = Duration::from_secs(150);
/// Seconds between two tries of a machine that refused the login, as more of them can lock
/// an address out.
const REFUSED: i64 = 3600;
/// Seconds after which a start nobody heard of is given up.
const GIVEN_UP: i64 = 2 * 3600;

/// One submission to a machine at a time: its limits are for all of them together.
fn try_turn(store: &Store, machine: &str) -> Result<Option<File>> {
    store.lock(&format!("remote/submit-{machine}.lock"))
}

pub(super) async fn turn(store: &Store, machine: &str) -> Result<File> {
    let until = Instant::now() + TURN;
    loop {
        if let Some(turn) = try_turn(store, machine)? {
            return Ok(turn);
        }
        if Instant::now() > until {
            return Err(Failure::invalid("another submission is under way"));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Finds the number of a job whose submission had no answer.
async fn number(
    link: &Link<'_>,
    record: &mut Record,
    patience: Duration,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<()> {
    if record.numbered() {
        return Ok(());
    }
    let done = follow(link, record, None, patience, on).await;
    save(link.store, record)?;
    done
}

/// Ends what a submission began: finds the job's number, then lets the job go or
/// cancels it. `turned` is the turn of whoever has it already.
pub(super) async fn settle(
    link: &Link<'_>,
    record: &mut Record,
    patience: Duration,
    turned: Option<File>,
    cwd: Option<&Path>,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<()> {
    number(link, record, patience, on).await?;
    if !record.live() || !record.slurm.as_ref().is_some_and(|s| s.held) {
        return Ok(());
    }
    let limits = link.machine.submit.as_ref();
    let limits = limits.ok_or_else(|| Failure::invalid("submitting is not allowed there"))?;
    let _turn = match turned {
        Some(turn) => turn,
        None => turn(link.store, link.name).await?,
    };
    vet(link, record, limits, cwd, false).await
}

/// Settles the submission among these runs that waits longest for it, one a look, where a
/// process ended before it had: the user asked for that job. Only while no start is under
/// way, and by what the files say now: this process may have read them long ago. Without the
/// directory `cwd` of its project nobody is there, and this only finds its number:
/// [`let_go`] does the rest.
pub(super) async fn resume(link: &Link<'_>, ids: &[String], cwd: Option<&Path>, age: i64) {
    let (store, name) = (link.store, link.name);
    let Ok(Some(turn)) = try_turn(store, name) else {
        return;
    };
    let before = crate::now() - age;
    let left = ids.iter().filter_map(|id| load(store, id).ok());
    let left = left.filter(|r| {
        let held = || r.slurm.as_ref().is_some_and(|s| s.held);
        let held = || cwd.is_some() && held() && !recover::given_up(store, &r.id, link.by);
        r.live() && r.seen_at <= before && (!r.numbered() || held())
    });
    // One look saw all that have a number: then the one that was refused last comes last.
    let key = |r: &Record| (r.seen_at, recover::written(store, &r.id));
    let Some(mut record) = left.min_by_key(key) else {
        return;
    };
    let Ok(cfg) = Paths::from_env().and_then(|paths| Config::for_machines(&paths)) else {
        return;
    };
    let machine = match cwd {
        Some(cwd) => {
            let barred = Project::load(cwd).map_or(true, |project| project.bars(name));
            let machine = machines::allowed(&cfg, name, barred).ok();
            machine.filter(|m| m.submit.is_some())
        }
        // One whose use is over is still looked at.
        None => cfg.machines.get(name).filter(|m| m.enabled),
    };
    // A revocation still counts, but a later grant cannot authorize this look.
    if machine != Some(link.machine) || !link.holds(&record) {
        return;
    }
    // A machine that failed a moment ago is left alone, as by the look itself.
    let last = cache::peek::<Found>(store, &shared(link));
    if last.and_then(|r| r.retry_secs()).is_some_and(|s| s > 1) {
        return;
    }
    let mut quiet = |_: Event| {};
    let done = async {
        let once = Duration::ZERO;
        match cwd {
            Some(_) => settle(link, &mut record, once, Some(turn), cwd, &mut quiet).await,
            None => number(link, &mut record, once, &mut quiet).await,
        }
    };
    // What it did not come to, the next look does. A machine that did not answer is left
    // alone for longer each time, as by the look.
    let error = match tokio::time::timeout(BRIEF, done).await {
        // Local records, user limits and command outcomes say nothing
        // about whether the machine will answer an unrelated attach.
        Ok(Err(e)) if matches!(e.kind, FailureKind::TransportError | FailureKind::Timeout) => e,
        Ok(Err(e)) => return recover::refuse(store, &record.id, &e),
        Ok(Ok(())) => return,
        Err(_) => Failure::new(FailureKind::Timeout, "no answer in time"),
    };
    gone(link, error);
}

/// Lets one job go that a process left on hold as it ended, with nobody there, from where the
/// user started it. What stands against it is only kept for whoever asks: it says nothing
/// about the machine, where others wait for their next look.
pub(super) async fn let_go(link: &Link<'_>, ids: &[String]) {
    let (store, name) = (link.store, link.name);
    let Ok(Some(_turn)) = try_turn(store, name) else {
        return;
    };
    let Ok(cfg) = Paths::from_env().and_then(|paths| Config::for_machines(&paths)) else {
        return;
    };
    let same = cfg.machines.get(name) == Some(link.machine);
    let Some(limits) = link.machine.submit.as_ref().filter(|_| same) else {
        return;
    };
    let held = ids.iter().filter_map(|id| load(store, id).ok());
    let held = held.filter(|r| {
        let held = |s: &super::Submitted| s.held && !s.stopping;
        r.live() && r.numbered() && link.holds(r) && r.slurm.as_ref().is_some_and(held)
    });
    let held = held.filter_map(|r| Some((recover::home(store, &cfg, &r).ok()?, r)));
    // One a round, the one that was refused last after the others.
    let Some((cwd, mut record)) = held.min_by_key(|(_, r)| recover::written(store, &r.id)) else {
        return;
    };
    // Another submission waits for its turn meanwhile.
    let done = vet(link, &mut record, limits, Some(&cwd), false);
    let done = tokio::time::timeout(BRIEF, done).await.unwrap_or_else(|_| {
        let why = format!("its check took more than {} s", BRIEF.as_secs());
        Err(Failure::new(FailureKind::Timeout, why))
    });
    if let Err(e) = done {
        recover::refuse(store, &record.id, &e);
    }
}

/// The machine did not answer: counted like a failed look, so that nobody tries at once.
pub(super) fn gone(link: &Link<'_>, error: Failure) {
    cache::gave_up::<Found>(link.store, &shared(link), error);
}

/// What the last connection failed with, if it ended at `since` or later.
pub(super) fn silent(link: &Link<'_>, since: i64) -> Option<Failure> {
    let last = machines::last(link.store, link.name);
    let last = last.filter(|l| l.at >= since && l.state != State::Available)?;
    let why = last.detail.unwrap_or_else(|| "no answer".into());
    Some(Failure::new(FailureKind::TransportError, why))
}

/// Seconds until this machine may be tried by somebody nobody waits for; 0 for now.
pub(super) fn resting(link: &Link<'_>) -> i64 {
    let last = cache::peek::<Found>(link.store, &shared(link));
    let refused = machines::last(link.store, link.name)
        .filter(|l| l.state == State::LoginRequired)
        .map_or(0, |l| l.at + REFUSED - crate::now());
    last.map_or(0, |r| r.rest()).max(refused).max(0)
}

/// How the looks at a machine went.
pub(super) struct Looked {
    pub failures: u32,
    /// When the newest began, in milliseconds.
    pub tried_at: i64,
    /// When it was answered, if the newest was; else 0.
    pub answered_at: i64,
    pub error: Option<String>,
}

pub(super) fn last_look(link: &Link<'_>) -> Looked {
    let last = cache::peek::<Found>(link.store, &shared(link));
    let answered = last.as_ref().filter(|r| r.error.is_none());
    Looked {
        failures: last.as_ref().map_or(0, Reading::failures),
        tried_at: last.as_ref().map_or(0, |r| r.tried_at),
        answered_at: answered.map_or(0, |r| r.observed_at),
        error: last
            .as_ref()
            .and_then(|r| Some(r.error.as_ref()?.message.clone())),
    }
}

/// Looks for the schedules that wait for the end of these runs, at each machine once and side
/// by side, where no session looked lately. Waits for them as long as `patience`: one that
/// hangs must not hold the other schedules. A look that takes longer goes on by itself.
pub(crate) async fn glance(store: &Store, cfg: &Config, runs: &[String], patience: Duration) {
    refresh(store, cfg, runs, patience, 2 * super::PACE).await
}

/// Await a new observation or a terminal record. Dropping the future only
/// stops the reader. The device-wide cache outlives any individual waiter.
pub(crate) async fn wait(
    manager: &Manager,
    id: String,
    until_end: bool,
    secs: u64,
) -> Result<&'static str> {
    if !(1..=300).contains(&secs) {
        return Err(Failure::invalid("remote wait takes 1 to 300 seconds"));
    }
    let store = &manager.store;
    let first = load(store, &id)?;
    if !first.live() {
        return Ok("ended");
    }
    let state = |record: &Record| {
        record
            .slurm
            .as_ref()
            .map(|s| (s.job.clone(), s.state.clone(), s.held, record.attempt()))
    };
    let initial = state(&first);
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut next = Instant::now();
    loop {
        let now = Instant::now();
        if now >= next && now < deadline {
            let cfg = manager.recovery_config()?;
            let machine = cfg.machines.get(&first.machine).ok_or_else(|| {
                Failure::invalid("the original machine is no longer available; check settings before reloading OMS")
            })?;
            Link::new(store, &first.machine, machine).held(&first)?;
            let left = deadline.saturating_duration_since(now);
            refresh(
                store,
                &cfg,
                std::slice::from_ref(&id),
                left.min(super::SOON),
                super::PACE / 6,
            )
            .await;
            next = now + BRIEF;
        }
        let current = load(store, &id)?;
        if current.machine != first.machine
            || current.place != first.place
            || current.commit != first.commit
        {
            return Err(Failure::invalid(
                "remote run identity changed while waiting",
            ));
        }
        if !current.live() {
            return Ok("ended");
        }
        if !until_end && (current.progress != first.progress || state(&current) != initial) {
            return Ok("changed");
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok("timeout");
        }
        tokio::time::sleep_until(deadline.min(now + Duration::from_secs(1))).await;
    }
}

async fn refresh(store: &Store, cfg: &Config, runs: &[String], patience: Duration, age: i64) {
    let live = runs.iter().filter_map(|id| load(store, id).ok());
    let names = live.filter(Record::live).map(|r| r.machine);
    let looks = names
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|name| {
            let machine = machines::known(cfg, &name).ok().filter(|m| m.enabled)?;
            let (store, machine) = (store.clone(), machine.clone());
            Some(tokio::spawn(async move {
                brief(&Link::new(&store, &name, &machine), age).await;
            }))
        });
    let looks: Vec<_> = looks.collect();
    let until = Instant::now() + patience.min(LONG);
    for look in looks {
        let _ = tokio::time::timeout_at(until, look).await;
    }
}

/// A look that nobody waits for: one that takes too long counts as no answer.
pub(super) async fn brief(link: &Link<'_>, age: i64) -> Option<Reading<Found>> {
    match tokio::time::timeout(LONG, look(link, false, age)).await {
        Ok(reading) => reading.ok(),
        Err(_) => {
            let late = Failure::new(FailureKind::Timeout, "no answer in time");
            gone(link, late);
            None
        }
    }
}

/// Strict one-shot conditions must not rely on a successful submission that
/// Slurm has already requeued. Ask once per machine, outside the schedule lock. Unless
/// somebody `asked`, a machine that did not answer is left alone, as by a look.
pub(crate) async fn confirmed(
    store: &Store,
    cfg: &Config,
    watched: BTreeSet<String>,
    asked: bool,
    patience: Duration,
) -> std::collections::HashMap<String, i64> {
    let mut machines = std::collections::BTreeMap::new();
    for id in watched {
        if let Ok(record) = load(store, &id)
            && !record.live()
            && record.slurm.as_ref().is_some_and(|s| s.job.is_some())
        {
            machines
                .entry(record.machine.clone())
                .or_insert_with(Vec::new)
                .push(record);
        }
    }
    let mut set = tokio::task::JoinSet::new();
    for (name, mut records) in machines {
        let Some(machine) = cfg.machines.get(&name).filter(|m| m.enabled).cloned() else {
            continue;
        };
        let store = store.clone();
        set.spawn(async move {
            let mut confirmed = Vec::new();
            let link = Link::new(&store, &name, &machine);
            let all = super::records(&store);
            records.retain(|r| link.holds(r) && successor(&link, &all, r).is_none());
            if records.is_empty() || !asked && resting(&link) > 0 {
                return confirmed;
            }
            let jobs = records
                .iter()
                .filter_map(|r| r.slurm.as_ref()?.job.as_deref())
                .collect::<Vec<_>>()
                .join(" ");
            let reading = match ask(&link, "", "", &jobs, "1").await {
                Ok(found) if !found.blind => found,
                Ok(_) => return confirmed,
                Err(e) => {
                    let away = [FailureKind::TransportError, FailureKind::Timeout];
                    if !asked && away.contains(&e.kind) {
                        gone(&link, e);
                    }
                    return confirmed;
                }
            };
            for mut r in records {
                let before = r.attempt();
                if !reading.jobs.iter().any(|j| r.owns(j)) || !learn(&mut r, &reading) {
                    continue;
                }
                // What nobody can tell for sure, as of an accounting that lags behind, undoes
                // no end that is known.
                if r.live()
                    && r.attempt() == before
                    && r.slurm.as_ref().is_some_and(|s| s.unsure > 0)
                {
                    continue;
                }
                if before != r.attempt() || r.live() {
                    r.seen_at = crate::now();
                    if save(&store, &r).is_ok() {
                        unread(&store, &r.id);
                    }
                    continue;
                }
                let Some(attempt) = r.attempt() else { continue };
                let Ok(stored) = load(&store, &r.id) else {
                    continue;
                };
                if stored.progress == r.progress
                    && stored.cancelled == r.cancelled
                    && stored.attempt() == Some(attempt)
                {
                    confirmed.push((r.id.clone(), attempt));
                }
            }
            confirmed
        });
    }
    let mut all = std::collections::HashMap::new();
    let until = Instant::now() + patience.min(LONG);
    while let Ok(Some(found)) = tokio::time::timeout_at(until, set.join_next()).await {
        if let Ok(found) = found {
            all.extend(found);
        }
    }
    all
}

/// The name of the reading of a machine that every session shares.
fn shared(link: &Link<'_>) -> String {
    cache::name("machine", &[link.name, link.machine.host(link.name)])
}

/// Catches the mistake, not somebody who hides it: a command can do all the user can.
pub(super) fn submits(command: &str) -> bool {
    let mut words = command.split(|c: char| !c.is_alphanumeric() && !"_-.".contains(c));
    words.any(|w| ["sbatch", "srun", "salloc"].contains(&w))
}

/// Lets a job go that keeps to the user's limits, and cancels one that does not. It
/// was submitted on hold: only Slurm knows what all its options add up to. `sent` is whether
/// that was just now, so that the job of its number is surely this one.
pub(super) async fn vet(
    link: &Link<'_>,
    record: &mut Record,
    limits: &Submit,
    cwd: Option<&Path>,
    sent: bool,
) -> Result<()> {
    // The look of the round that is under way will do for the timer: whoever let a job go in
    // the meantime has looked again before.
    let seen = look(link, link.by != By::Timer, super::PACE / 6).await?;
    let Some(seen) = seen.value.filter(|_| seen.error.is_none()) else {
        let why = seen
            .error
            .map_or(String::new(), |e| format!(": {}", e.message));
        return Err(Failure::new(
            FailureKind::TransportError,
            format!("{} is on hold, as nobody could check it{why}", record.id),
        ));
    };
    // With what that look found out about this one.
    *record = load(link.store, &record.id)?;
    if !record.live() {
        return Ok(());
    }
    let slurm = record.slurm.get_or_insert_default();
    let stopping = slurm.stopping;
    let job = slurm.job.clone().unwrap_or_default();
    let rows: Vec<_> = seen.jobs.iter().filter(|j| j.id == job).collect();
    if rows.is_empty() {
        return Err(Failure::new(
            FailureKind::TransportError,
            format!(
                "{} is on hold: Slurm does not show job {job}, so nobody could check it",
                record.id
            ),
        ));
    }
    if sent && slurm.rows.is_empty() {
        // `--chdir` took it out of its copy. From now on it is known by where it is.
        slurm.rows = rows.iter().copied().take(MOST_ROWS).cloned().collect();
        learn(record, &seen);
        save(link.store, record)?;
    }
    let slurm = record.slurm.get_or_insert_default();
    let tasks = rows.iter().map(|r| r.tasks()).fold(0, u64::saturating_add);
    slurm.covers(rows.iter().copied(), tasks);
    // Somebody let it go, or the answer to that was lost: it may run, and is left alone.
    if rows.iter().any(|row| !row.held()) {
        slurm.held = false;
        return save(link.store, record);
    }
    if !seen.confirms(record, &job) {
        let why = format!(
            "cannot confirm that held job {job} belongs to {}; nothing was released or cancelled",
            record.id
        );
        return Err(Failure::new(FailureKind::PermissionDenied, why));
    }
    let over = record
        .slurm
        .as_ref()
        .and_then(|s| s.resume())
        .is_some_and(|resume| {
            rows.iter()
                .any(|row| row.limit.is_none_or(|limit| limit > resume.remaining))
        });
    let why = match stopping {
        true => Some("you stopped it".into()),
        false if over => Some("time limit exceeds remaining resume budget".into()),
        false => {
            let all = super::records::scan(link.store, true)?;
            let ours: Vec<_> = all
                .iter()
                .filter(|r| r.live() && r.machine == record.machine)
                .filter_map(|r| r.slurm.as_ref()?.job.as_ref())
                .collect();
            // It has ended for sure only once enough looks agree: until then it is neither
            // counted nor left out.
            let mut gone = seen.jobs.iter().skip(seen.queued);
            if let Some(old) =
                gone.find(|j| j.id != job && j.phase() == Phase::Unknown && ours.contains(&&j.id))
            {
                return Err(Failure::invalid(format!(
                    "{0} stays on hold: job {1} is {2}, and may count until {SURE} looks in a \
                     row find it so; `oms attach {0}` looks again and releases this one",
                    record.id, old.id, old.state
                )));
            }
            let jobs = seen
                .jobs
                .iter()
                .filter(|j| j.live() && ours.contains(&&j.id));
            let jobs: Vec<_> = jobs.collect();
            let why = slurm::beyond(limits, &job, &jobs);
            // One that waits on hold for the user may be all that stands against it.
            let stuck = jobs.iter().find(|j| j.id != job && j.held());
            let number = |r: &&Record| r.slurm.as_ref()?.job.clone();
            let stuck = stuck.and_then(|j| all.iter().find(|r| number(r).as_ref() == Some(&j.id)));
            match stuck.filter(|_| slurm::beyond(limits, &job, &rows).is_none()) {
                Some(r) => why.map(|why| {
                    let (id, job) = (&r.id, number(&r).unwrap_or_default());
                    format!(
                        "{why}; job {job} is on hold: `oms attach {id}` lets it go or says who can"
                    )
                }),
                None => why,
            }
        }
    };
    // Checking the queue can outlive the grant. Never use changed limits
    // either to release this job or to decide on a cancellation.
    let current = Config::for_machines(&Paths::from_env()?)?;
    if current.machines.get(link.name) != Some(link.machine)
        || (!stopping
            && cwd
                .is_some_and(|p| Project::load(p).map_or(true, |project| project.bars(link.name))))
    {
        return Err(Failure::invalid(format!(
            "{} stays on hold: check the current settings for {} before attaching again",
            record.id, link.name
        )));
    }
    link.held(record)?;
    if let Some(why) = why {
        if link.by == By::Timer {
            // The end of another job makes no room for what is too much by itself.
            let kind = match over || slurm::beyond(limits, &job, &rows).is_some() {
                true => FailureKind::LimitReached,
                false => FailureKind::InvalidRequest,
            };
            return Err(Failure::new(kind, why));
        }
        control(link, record, "scancel").await?;
        let why = format!("job {job} was cancelled before it started: {why}");
        record.progress = Progress::Never;
        record.cancelled = stopping;
        record.because(&why);
        save(link.store, record)?;
        return Err(Failure::new(FailureKind::LimitReached, why));
    }
    if let Some((_, why)) = machines::closed(link.machine) {
        let (id, name) = (&record.id, link.name);
        return Err(Failure::invalid(format!(
            "{id} stays on hold: {name}: {why}"
        )));
    }
    let other = |row: &&&Job| row.reason.as_deref() != Some("JobHeldUser");
    if link.by != By::User
        && let Some(row) = rows.iter().find(other)
    {
        // `sbatch --hold` gives no other reason.
        let why = row.reason.as_deref().unwrap_or_default();
        let why = format!("somebody else holds job {job}: {why}");
        return Err(Failure::new(FailureKind::PermissionDenied, why));
    }
    // Slurm counts the wait of a job only while it is free, or by its settings from when it was
    // submitted or from its `--begin`.
    let free = |row: &&&Job| {
        let since = row.accrued_at.zip(row.submitted_at.zip(seen.clock));
        since.is_some_and(|(at, (submitted, now))| (submitted + 1..=now).contains(&at))
    };
    if link.by != By::User && rows.iter().any(|row| free(&row)) {
        let why = format!("job {job} was let go before, so you may hold it yourself");
        return Err(Failure::new(FailureKind::PermissionDenied, why));
    }
    control(link, record, "scontrol release").await?;
    if let Some(slurm) = &mut record.slurm {
        slurm.held = false;
        slurm.state = "PENDING".into();
        // As it was looked at, except that nobody holds it any more.
        let rows = seen.jobs.into_iter().filter(|j| j.id == job);
        let free = rows.map(|row| Job {
            reason: None,
            ..row
        });
        slurm.rows = free.take(MOST_ROWS).collect();
    }
    record.seen_at = crate::now();
    save(link.store, record)
}

/// Does something to exactly the job that this run submitted.
async fn control(link: &Link<'_>, record: &Record, how: &str) -> Result<()> {
    let (contact, heard) = order(link, record, how).await?;
    // A refusal, unlike trouble on the way, is no reason to ask again.
    let refused = matches!(heard, Some(Word::No(_)));
    settled(contact, heard)
        .map(drop)
        .map_err(|e| match refused {
            true => Failure::new(FailureKind::CommandFailed, e.message),
            false => e,
        })
}

/// The same, with all that is known of how it went.
pub(super) async fn order(
    link: &Link<'_>,
    record: &Record,
    how: &str,
) -> Result<(Contact, Option<Word>)> {
    let job = record.slurm.as_ref().and_then(|s| s.job.as_deref());
    let job = job.ok_or_else(|| Failure::invalid("it has no job number"))?;
    let vars = [
        ("DO", "control"),
        ("PROJECT", &*record.place),
        ("ID", &*record.id),
        ("JOB", job),
        ("HOW", how),
        ("ALONE", if link.by == By::User { "" } else { "1" }),
    ];
    let mut heard = None;
    let mut said = |line: &str| heard = Some(word(line));
    let contact = link.contact(&vars, &[], &mut said, &mut |_| true).await?;
    Ok((contact, heard))
}

/// What one look at a machine found out about what OMS started there.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Found {
    /// Commands that have ended, with the exit code if they left one, and when.
    runs: Vec<(String, Option<i32>, Span)>,
    /// Commands that run on the computer that answered.
    #[serde(default)]
    alive: Vec<String>,
    #[serde(default)]
    stopped: Vec<String>,
    /// Commands that had not begun, and cannot any more.
    #[serde(default)]
    never: Vec<String>,
    jobs: Vec<Job>,
    /// Only the prefix came from squeue. Accounting cannot authorize control.
    #[serde(default)]
    queued: usize,
    /// Lines of the queue that nobody can read.
    odd: usize,
    /// The accounting did not answer, so a job that is missing may well have ended.
    blind: bool,
    /// The cluster's clock before it asked Slurm.
    clock: Option<i64>,
}

impl Found {
    /// A recorded number alone may now belong to someone else's job. Require
    /// live queue evidence, and refuse conflicting rows of the same array.
    fn confirms(&self, record: &Record, job: &str) -> bool {
        let queue = self.jobs.get(..self.queued).unwrap_or_default();
        let mut live = false;
        for row in queue.iter().filter(|row| row.id == job) {
            if !record.owns(row) || row.submitted_at.is_none() || !record.contains(row) {
                return false;
            }
            live |= row.live();
        }
        live
    }
}

/// What the state script says of these runs and jobs: the queue, then the accounting for what it no longer lists.
/// The runs in `given_up` cannot begin any more if they have not.
async fn ask(
    link: &Link<'_>,
    runs: &str,
    given_up: &str,
    jobs: &str,
    slurm: &str,
) -> Result<Found> {
    let vars = [
        ("DO", "state"),
        ("PROJECT", "-"),
        ("ID", "-"),
        ("RUNS", runs),
        ("SETTLE", given_up),
        ("JOBS", jobs),
        ("SLURM", slurm),
    ];
    let (mut found, mut ended) = (Found::default(), None);
    let mut said = |line: &str| match word(line) {
        Word::Run(id, how, _) if how == "alive" => found.alive.push(id),
        Word::Run(id, how, _) if how == "stopped" => found.stopped.push(id),
        Word::Run(id, how, _) if how == "never" => found.never.push(id),
        Word::Run(id, how, span) => found.runs.push((id, how.parse().ok(), span)),
        Word::Clock(at) => found.clock = Some(at),
        Word::Other if line == "blind" => found.blind = true,
        Word::Other => {}
        other => ended = Some(other),
    };
    let names = ["queue", "history"];
    let (contact, texts) = link.parts(&vars, &names, Duration::MAX, &mut said).await?;
    let code = settled(contact, ended)?;
    let text = |name| texts.get(name).map_or("", String::as_str);
    let queue = text("queue");
    let failed = |why: String| Failure::new(FailureKind::CommandFailed, why);
    let (jobs, odd) = slurm::queue(queue).map_err(failed)?;
    if code != Progress::Ended(0) {
        let said = scrub::foreign(queue.trim(), false);
        return Err(failed(format!("squeue: {}", scrub::tail(&said, 300))));
    }
    found.queued = jobs.len();
    found.jobs = jobs;
    found.odd = odd;
    for job in slurm::history(text("history")) {
        // Only decorate a matching queue entry with data from this submission.
        // Retain the authoritative queue membership used for cancellation.
        if let Some(row) = found.jobs[..found.queued]
            .iter_mut()
            .find(|r| r.id == job.id && r.task == job.task)
        {
            if row.phase() == Phase::Done
                && job.phase() == Phase::Done
                && job.submitted_at.is_some()
                && job.submitted_at == row.submitted_at
                && row.directory == job.directory
            {
                row.allocated_gpu_seconds = job.allocated_gpu_seconds.or(row.allocated_gpu_seconds);
                row.derived_exit = job.derived_exit;
                row.failed_steps = job.failed_steps;
            }
        } else if !found.jobs[..found.queued].iter().any(|r| r.id == job.id) {
            // The controller was asked just before and has no such job, so nothing of it waits
            // or runs, whatever is left of it here, as after the loss of a node.
            let state = match job.live() {
                true => format!("{} only in the accounting", job.state),
                false => job.state.clone(),
            };
            found.jobs.push(Job { state, ..job });
        }
    }
    Ok(found)
}

/// Refresh a predecessor under the submission lock before reusing either
/// its number or the list of failed tasks. A new attempt needs a new decision.
pub(super) async fn predecessor(link: &Link<'_>, record: &mut Record) -> Result<()> {
    link.held(record)?;
    let Some(slurm) = &record.slurm else {
        return Ok(());
    };
    let stale = || {
        Failure::invalid(format!(
            "cannot confirm the current Slurm attempt of {}; attach first",
            record.id
        ))
    };
    let job = slurm.job.as_deref().ok_or_else(stale)?;
    let found = ask(link, "", "", job, "1").await?;
    let mut jobs = found.jobs.iter().filter(|j| j.id == job).peekable();
    if found.blind
        || jobs.peek().is_none()
        || jobs.any(|j| !record.owns(j) || j.submitted_at.is_none() || j.directory.is_empty())
    {
        return Err(stale());
    }
    let attempt = record.attempt().ok_or_else(stale)?;
    let mut now = record.clone();
    if !learn(&mut now, &found)
        || now.attempt() != Some(attempt)
        || now.progress != record.progress
        || now.cancelled != record.cancelled
        || (record.live() && !found.confirms(record, job))
    {
        return Err(stale());
    }
    *record = now;
    Ok(())
}

/// One connection for all that lives on a machine, shared by every session. A
/// reading younger than `age` seconds will do.
pub(super) async fn look(link: &Link<'_>, now: bool, age: i64) -> Result<Reading<Found>> {
    let live = || {
        let all = records(link.store).into_iter();
        all.filter(|r| r.live() && r.machine == link.name && link.holds(r))
    };
    let mut queried = std::collections::HashSet::new();
    let read = async |_| {
        let (jobs, runs): (Vec<_>, Vec<_>) = live().partition(|r| r.slurm.is_some());
        if now {
            queried.extend(jobs.iter().chain(&runs).map(|r| r.id.clone()));
        }
        let path = |r: &Record| format!("{}/runs/{}", r.place, r.id);
        let given_up = runs.iter().filter(|r| {
            r.progress == Progress::Unknown
                && r.computer.is_none()
                && r.started_at < crate::now() - GIVEN_UP
        });
        let given_up: Vec<_> = given_up.map(path).collect();
        let runs: Vec<_> = runs.iter().map(path).collect();
        let jobs: Vec<_> = jobs.into_iter().filter_map(|r| r.slurm?.job).collect();
        if jobs.is_empty() && runs.is_empty() {
            return Ok(Found::default());
        }
        let slurm = if jobs.is_empty() { "" } else { "1" };
        let (runs, given_up) = (runs.join(" "), given_up.join(" "));
        ask(link, &runs, &given_up, &jobs.join(" "), slurm).await
    };
    let name = shared(link);
    let reading = cache::shared(link.store, &name, now, |_, old| old < age, read).await?;
    if let Some(found) = reading.value.as_ref().filter(|_| reading.error.is_none()) {
        // A record can reopen while the answer is in flight. Within the same
        // second, only the caller that actually queried it knows it was live.
        let asked = reading.tried_at / 1000;
        let all = records(link.store);
        for mut record in
            live().filter(|r| r.seen_at < asked || (r.seen_at == asked && queried.contains(&r.id)))
        {
            if let Some(next) = successor(link, &all, &record) {
                record.progress = Progress::Lost;
                record.seen_at = reading.observed_at;
                record.because(&next);
                if let Some(slurm) = &mut record.slurm {
                    slurm.held = false;
                }
                save(link.store, &record)?;
                continue;
            }
            // Accounting that does not answer has not seen a job that left the queue.
            let known =
                record.slurm.is_none() || !found.blind || found.jobs.iter().any(|j| record.owns(j));
            if learn(&mut record, found) {
                if known {
                    record.seen_at = reading.observed_at;
                }
                save(link.store, &record)?;
            }
        }
    }
    Ok(reading)
}

/// Which later run has the job number of this one, if any does. Slurm gives a number again
/// only once it has no such job any more, and one submission to a machine comes after another.
fn successor(link: &Link<'_>, all: &[Record], record: &Record) -> Option<String> {
    let number = |r: &Record| r.slurm.as_ref()?.job.clone();
    let when = |r: &Record| (r.started_at, r.started_ms);
    let job = number(record)?;
    let next = all.iter().find(|r| {
        r.machine == record.machine
            && when(r) > when(record)
            && number(r).as_ref() == Some(&job)
            && link.holds(r)
    })?;
    Some(format!("Slurm gave its number {job} to {}", next.id))
}

/// Takes over what a look found; false when it says nothing about this one.
fn learn(record: &mut Record, found: &Found) -> bool {
    // Its number alone may be another job's by now.
    let owned: Vec<_> = found.jobs.iter().filter(|j| record.owns(j)).collect();
    let listed = found.jobs.iter().take(found.queued).any(|j| record.owns(j));
    // Somebody let it go: a hold after that is not the one of OMS.
    let free = listed && owned.iter().any(|j| !j.held());
    let Some(slurm) = &mut record.slurm else {
        let mine = found.runs.iter().find(|(id, ..)| *id == record.id);
        if let Some((_, code, span)) = mine {
            record.progress = code.map_or(Progress::Lost, Progress::Ended);
            record.cancelled = found.stopped.contains(&record.id);
            record.ran(*span);
        } else if found.alive.contains(&record.id) {
            record.progress = Progress::Running;
        } else if record.progress == Progress::Unknown && found.never.contains(&record.id) {
            record.progress = Progress::Never;
        } else {
            return false;
        }
        record.why = None;
        return true;
    };
    if slurm.job.is_none() {
        return false;
    }
    slurm.asked_at = found.clock.or(slurm.asked_at);
    let rows = owned;
    if rows.is_empty() && found.blind {
        slurm.state = "out of the queue; the accounting does not answer".into();
        return true;
    }
    let count = |jobs: &[Job]| jobs.iter().map(Job::tasks).fold(0, u64::saturating_add);
    let mut states = std::collections::BTreeMap::new();
    for row in &rows {
        let n = states.entry((row.phase(), &*row.state)).or_insert(0u64);
        *n = n.saturating_add(row.tasks());
    }
    let seen = states.values().copied().fold(0, u64::saturating_add);
    let before = std::mem::take(&mut slurm.rows);
    // Older records kept only a high-water count and some rows.
    if slurm.task_ids.is_empty() && !before.is_empty() {
        slurm.covers(before.iter(), count(&before));
    }
    let covered = slurm.covers(rows.iter().copied(), seen);
    // A requeue submits a job anew. A slow reading, or an accounting that lags behind,
    // may still name the run before it, whose end is not the end of the job.
    let newer = |row: &Job| {
        before.iter().find(|b| {
            b.task == row.task
                && row
                    .submitted_at
                    .zip(b.submitted_at)
                    .is_some_and(|(at, last)| at < last)
        })
    };
    let earlier = rows.iter().any(|row| newer(row).is_some());
    slurm.state = match &states.iter().collect::<Vec<_>>()[..] {
        [] => "no longer known to Slurm".into(),
        [((_, state), 1)] => state.to_string(),
        all => {
            let all = all.iter().map(|((_, state), n)| format!("{n} {state}"));
            all.collect::<Vec<_>>().join(", ")
        }
    };
    record.progress = Progress::Running;
    record.cancelled = false;
    record.why = None;
    let worst = states.keys().map(|(phase, _)| *phase);
    if !rows.iter().any(|r| r.live()) {
        let mut worst = worst.min().unwrap_or(Phase::Unknown);
        // Failure of one task does not tell us that all its siblings ended.
        if !rows.is_empty()
            && (!covered || earlier || states.keys().any(|(phase, _)| *phase == Phase::Unknown))
        {
            slurm.state.push_str("; incomplete accounting");
            worst = Phase::Unknown;
        } else if worst == Phase::Done
            && rows
                .iter()
                .any(|r| r.exit.is_some_and(|exit| exit != (0, 0)))
        {
            worst = Phase::Failed;
        }
        let mut step_code = None;
        if worst == Phase::Done {
            for row in &rows {
                match row.step_failure(&slurm.optional_steps) {
                    Ok(None) => continue,
                    Ok(Some((code, why))) => {
                        slurm.state.push_str(&format!("; {why}"));
                        step_code = Some(code);
                        worst = Phase::Failed;
                    }
                    Err(why) => {
                        slurm.state.push_str(&format!("; {why}"));
                        worst = Phase::Unknown;
                    }
                }
                break;
            }
        }
        // The accounting may lag behind, and Slurm may start a job again. While the queue
        // still lists some of an array, nobody has asked the accounting for the rest.
        let sure = !matches!(worst, Phase::Unknown | Phase::Broken);
        let unasked = listed && seen < slurm.task_ids.len() as u64;
        let soon = slurm.unsure > 0
            && (found.clock.zip(slurm.unsure_at)).is_some_and(|(now, last)| now - last < APART);
        if sure {
            slurm.unsure = 0;
        } else if !unasked && !soon {
            slurm.unsure = slurm.unsure.saturating_add(1);
            slurm.unsure_at = found.clock;
        }
        if sure || slurm.unsure >= SURE {
            let code = rows
                .iter()
                .filter_map(|r| r.exit)
                .map(|(code, _)| code)
                .chain(step_code)
                .max();
            record.cancelled = worst == Phase::Cancelled;
            record.progress = match worst {
                Phase::Done => Progress::Ended(0),
                Phase::Unknown => Progress::Lost,
                _ => Progress::Ended(code.filter(|c| *c != 0).unwrap_or(1)),
            };
            // Slurm's word: a job over its limits has no exit code of its own to show.
            let code = code.filter(|c| *c != 0 && worst != Phase::Unknown);
            let code = code.map_or(String::new(), |c| format!(" with exit code {c}"));
            let why = format!("{}{code}", slurm.state);
            record.why = (worst != Phase::Done).then(|| scrub::tail(&why, 300).into());
        }
    } else {
        slurm.unsure = 0;
    }
    // Only the queue names the file of the output, and it forgets a job in minutes.
    let named = |row: &Job| before.iter().find(|b| b.task == row.task);
    let rows = rows.into_iter().map(|row| newer(row).unwrap_or(row));
    // Of all tasks, not only of the rows that are kept.
    let began = rows.clone().filter_map(|r| r.started_at).min();
    let ended = rows.clone().filter_map(|r| r.ended_at).max();
    slurm.rows = rows
        .take(MOST_ROWS)
        .map(|row| Job {
            output: (row.output.clone()).or_else(|| named(row)?.output.clone()),
            errors: (row.errors.clone()).or_else(|| named(row)?.errors.clone()),
            gpu_type: (row.gpu_type.clone()).or_else(|| named(row)?.gpu_type.clone()),
            ..row.clone()
        })
        .collect();
    // What Slurm last said of it tells its job from another of the same number later,
    // and its last run from an earlier one.
    if slurm.rows.is_empty() {
        slurm.rows = before;
    } else {
        let ended = ended.filter(|_| !record.live());
        record.ran((began, ended));
    }
    // One that ended on hold, as cancelled, is not waiting to be checked.
    let live = record.live();
    if let Some(slurm) = record.slurm.as_mut().filter(|_| !live || free) {
        slurm.held = false;
    }
    true
}

/// A job that ended may wait or run again, requeued, or have run again and ended:
/// the queue, and the accounting for what it no longer lists, are asked once. The
/// record changes only for a live job, a later run, or a lost result that
/// accounting can now resolve for the same submission.
/// False when they could not tell: then what is read of it may be of an earlier run.
pub(super) async fn again(
    link: &Link<'_>,
    record: &mut Record,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<bool> {
    let job = record.slurm.as_ref().and_then(|s| s.job.clone());
    let Some(job) = job.filter(|_| !record.live()) else {
        return Ok(true);
    };
    if successor(link, &records(link.store), record).is_some() {
        return Ok(true);
    }
    let asked = ask(link, "", "", &job, "1").await.ok().filter(|f| !f.blind);
    let Some(Found { jobs, clock, .. }) = asked else {
        on(Event::Note(format!(
            "Slurm could not say whether it ran job {job} again: what follows may be of an earlier run"
        )));
        return Ok(false);
    };
    let rows = record.slurm.iter().flat_map(|s| &s.rows);
    let before = rows.filter_map(|r| r.submitted_at).max();
    // Slurm gives a requeued job a new submit time.
    let later = |j: &Job| j.submitted_at.zip(before).is_some_and(|(at, b)| at > b);
    let owned = || jobs.iter().filter(|j| record.owns(j));
    let rerun = owned().any(|j| j.live() || later(j));
    // Accounting may have caught up after the last uncertain reading. Do
    // not adopt an older attempt, or assume missing submit times match.
    let resolving = record.progress == Progress::Lost
        && before.is_some()
        && owned().next().is_some()
        && owned().all(|j| j.submitted_at == before && !j.directory.is_empty());
    if !rerun && !resolving {
        // What is read now is of this moment.
        if let Some(slurm) = record.slurm.as_mut().filter(|_| clock.is_some()) {
            slurm.asked_at = clock;
            save(link.store, record)?;
        }
        return Ok(true);
    }
    let mut now = record.clone();
    // A new observation must stand on its own, not inherit the previous
    // attempt's uncertainty count.
    if let Some(slurm) = &mut now.slurm {
        slurm.unsure = 0;
    }
    learn(
        &mut now,
        &Found {
            jobs: owned().cloned().collect(),
            clock,
            ..Found::default()
        },
    );
    if !rerun && !matches!(now.progress, Progress::Ended(_)) {
        return Ok(false);
    }
    now.seen_at = crate::now();
    save(link.store, &now)?;
    unread(link.store, &now.id);
    let state = now.slurm.as_ref().map_or("", |s| &s.state);
    let what = if rerun {
        "Slurm ran this job again"
    } else {
        "Slurm now reports the missing result"
    };
    on(Event::Note(format!("{what}: {state}")));
    *record = now;
    Ok(true)
}

/// Nothing is cancelled unless Slurm's job of that number is still the one this record
/// submitted: Slurm gives a number again once its job is gone.
pub(super) async fn mine(link: &Link<'_>, record: &Record, job: &str) -> Result<()> {
    let no = |why: String| Err(Failure::invalid(format!("{why}; nothing was cancelled")));
    if !record.live() {
        return no(format!(
            "{} has ended, and job {job} may be another job by now",
            record.id
        ));
    }
    let seen = look(link, true, 0).await?;
    let Some(found) = seen.value.filter(|_| seen.error.is_none()) else {
        let why = seen
            .error
            .map_or(String::new(), |e| format!(": {}", e.message));
        return Err(Failure::new(
            FailureKind::TransportError,
            format!(
                "nobody could check that job {job} is still this one{why}; nothing was cancelled"
            ),
        ));
    };
    if let Some(next) = successor(link, &records(link.store), record) {
        return no(next);
    }
    match found.jobs.iter().find(|j| j.id == job && !record.owns(j)) {
        Some(other) => no(format!(
            "job {job} on {} was submitted at {}, and {} began at {}: it is another job",
            record.machine,
            other.submitted_at.unwrap_or_default(),
            record.id,
            record.started_at
        )),
        None if found.confirms(record, job) => Ok(()),
        None => no(format!("cannot confirm a live job {job} for {}", record.id)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{Submitted, tests::job};

    #[test]
    fn partial_accounting_cannot_finish_an_array() {
        let array = || {
            let mut r = job("r1", Progress::Running);
            r.slurm = Some(Submitted {
                job: Some("101".into()),
                ..Default::default()
            });
            r
        };
        let mut record = array();
        let row = |task: &str, state: &str| Job {
            id: "101".into(),
            task: Some(task.into()),
            state: state.into(),
            exit: Some((0, 0)),
            derived_exit: Some((0, 0)),
            ..Job::default()
        };
        let observe = |record: &mut Record, jobs| {
            assert!(learn(
                record,
                &Found {
                    jobs,
                    ..Default::default()
                }
            ));
        };
        observe(&mut record, vec![row("0-2%2", "PENDING")]);
        assert!(record.slurm.as_ref().unwrap().complete_rows());
        // Restart after squeue has already forgotten all but the last task.
        observe(&mut record, vec![row("2", "RUNNING")]);
        let mut record: Record =
            serde_json::from_value(serde_json::to_value(record).unwrap()).unwrap();
        let completed = |i| row(i, "COMPLETED");
        observe(&mut record, vec![completed("0"), completed("1")]);
        assert!(record.live(), "sacct omitted task 2");
        observe(
            &mut record,
            vec![completed("0"), completed("1"), row("2", "UNRECOGNIZED")],
        );
        assert!(record.live(), "one unknown state");
        observe(
            &mut record,
            vec![completed("0"), completed("1"), row("2", "REQUEUED")],
        );
        assert!(record.live());
        observe(
            &mut record,
            vec![completed("0"), completed("1"), row("2", "FAILED")],
        );
        assert_eq!(record.progress, Progress::Ended(1));
        let mut conflicting = completed("2");
        conflicting.exit = Some((3, 0));
        observe(
            &mut record,
            vec![completed("0"), completed("1"), conflicting],
        );
        assert_eq!(record.progress, Progress::Ended(3));
        observe(
            &mut record,
            vec![completed("0"), completed("1"), completed("2")],
        );
        assert_eq!(record.progress, Progress::Ended(0));

        // A repeated row, a new task or an overlapping range cannot stand
        // in for an old one, even if the count matches after a restart.
        let mut swapped = array();
        observe(&mut swapped, vec![row("1", "RUNNING"), row("2", "RUNNING")]);
        observe(&mut swapped, vec![completed("1"), completed("3")]);
        assert!(swapped.live(), "task 2 never reached an end");
        let mut swapped: Record =
            serde_json::from_slice(&serde_json::to_vec(&swapped).unwrap()).unwrap();
        observe(&mut swapped, vec![completed("1"), completed("3")]);
        assert!(swapped.live(), "the previous rows now omit task 2 too");
        assert!(!swapped.slurm.as_ref().unwrap().complete_rows());
        observe(&mut swapped, vec![completed("1-3")]);
        assert_eq!(swapped.progress, Progress::Ended(0));

        let mut partial = array();
        observe(&mut partial, vec![row("1-2", "RUNNING")]);
        observe(&mut partial, vec![row("1", "FAILED")]);
        assert!(
            partial.live(),
            "a failed task is not the end of a missing sibling"
        );
        observe(&mut partial, vec![row("1", "FAILED"), completed("2")]);
        assert_eq!(partial.progress, Progress::Ended(1));

        let mut repeated = array();
        observe(&mut repeated, vec![row("1-2", "RUNNING")]);
        observe(&mut repeated, vec![completed("1"), completed("1")]);
        assert!(repeated.live(), "two rows of task 1 stand in for task 2");
        observe(&mut repeated, vec![completed("1-2"), completed("2")]);
        assert!(repeated.live());
        let mut still_missing = repeated.clone();
        observe(&mut still_missing, vec![completed("1-2"), completed("2")]);
        assert_eq!(still_missing.progress, Progress::Lost);
        observe(&mut repeated, vec![completed("1-2")]);
        assert_eq!(repeated.progress, Progress::Ended(0));

        let mut large = array();
        // A task beyond the display cap still belongs to the array.
        observe(
            &mut large,
            (0..30).map(|i| row(&i.to_string(), "RUNNING")).collect(),
        );
        assert_eq!(large.slurm.as_ref().unwrap().rows.len(), MOST_ROWS);
        assert!(!large.slurm.as_ref().unwrap().complete_rows());
        observe(&mut large, vec![completed("0-28,30")]);
        assert!(large.live(), "missing task 29");
        observe(&mut large, vec![completed("0-30")]);
        assert_eq!(large.progress, Progress::Ended(0));
        let mut legacy = array();
        observe(&mut legacy, vec![row("0-30", "PENDING")]);
        let mut saved = serde_json::to_value(legacy).unwrap();
        saved["slurm"]
            .as_object_mut()
            .unwrap()
            .remove("task_ids")
            .unwrap();
        let mut legacy = serde_json::from_value(saved).unwrap();
        observe(&mut legacy, vec![completed("0-29,31")]);
        assert!(
            legacy.live(),
            "use older records' rows when IDs were not saved"
        );

        let mut oversized = array();
        observe(&mut oversized, vec![completed("0-4294967295")]);
        assert!(oversized.live());
        // A queue that lists it for good does not keep open what nobody can count.
        let listed = Found {
            jobs: vec![completed("0-4294967295")],
            queued: 1,
            ..Default::default()
        };
        (1..SURE).for_each(|_| assert!(learn(&mut oversized, &listed)));
        assert_eq!(oversized.progress, Progress::Lost);
        assert!(oversized.slurm.unwrap().task_ids.is_empty());
    }

    #[test]
    fn a_job_says_why_and_when_it_ended_and_forgets_what_was_thought_before() {
        let mut record = job("r1", Progress::Lost);
        record.slurm = Some(Submitted {
            job: Some("7".into()),
            ..Default::default()
        });
        // Its number came late: then it is not true any more that there is none.
        record.because("sbatch gave no job number");
        let mut observe = |state: &str, exit, started_at, ended_at| {
            let row = Job {
                id: "7".into(),
                state: state.into(),
                exit,
                derived_exit: Some((0, 0)),
                started_at,
                ended_at,
                ..Job::default()
            };
            let found = Found {
                jobs: vec![row],
                ..Default::default()
            };
            assert!(learn(&mut record, &found));
            (record.why.clone(), record.began_at, record.ended_at)
        };
        let why = |text: &str| Some(text.to_string());
        let live = observe("RUNNING", None, Some(50), None);
        assert_eq!(live, (None, Some(50), None));
        let late = observe("TIMEOUT", Some((0, 15)), Some(50), Some(90));
        assert_eq!(late, (why("TIMEOUT"), Some(50), Some(90)));
        let failed = observe("FAILED", Some((3, 0)), Some(50), Some(60));
        assert_eq!(failed.0, why("FAILED with exit code 3"));
        let good = observe("COMPLETED", Some((0, 0)), Some(50), Some(60));
        assert_eq!(good.0, None);
    }
}
