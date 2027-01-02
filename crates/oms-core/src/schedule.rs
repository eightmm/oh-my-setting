//! Work the user asked for later: at a time, again and again, or when something
//! happens. Every schedule is in one file, changed under one lock, so each due
//! time fires once, whoever looks first. The core of an open Pi looks while it
//! runs; agent work is started only by `oms schedule tick`, which a transient
//! systemd user timer runs, or the core starts apart from itself where there is
//! no systemd: that work goes on when Pi quits. The same tick looks at what the user started
//! on other computers. A fire starts work only through
//! `agent.run`'s own path, with its checks and never paid. What an event said
//! is never part of that work.

use crate::{
    blocking, remote,
    runs::{Manager, Notice, lock},
    scrub,
    store::{Store, write_atomic},
    types::{Action, Failure, FailureKind, Result, RunStatus},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, mpsc};

mod clock;
mod dispatch;
mod timer;
mod watch;
pub use watch::validate as validate_watch;

use clock::clock;
pub use clock::{CiOn, Day, Offset, RunOn, When, local_offset, moment};
pub use dispatch::{Going, Seen, Start, claim, quiet, tick};
use dispatch::{next_look, pass};
pub use timer::hand_over;
pub use timer::{Timer, arm, armed, rearm, restore, settled, startup, timer};

const SCHEMA: u32 = 1;
/// Schedules that have not ended, at most.
const MOST: usize = 50;
const HISTORY: usize = 50;
/// One-time reminders a session may set in [`DAY`]: they need no yes, and each
/// starts a turn that could set the next.
const REMINDERS: usize = 20;
const DAY: i64 = 86_400;
/// Ended schedules kept, at most.
const ENDED: usize = 100;
const PENDING: usize = 20;
/// How long an ended schedule stays for its history.
const KEEP: i64 = 30 * 86_400;
/// When recurring agent work, and a condition, end unless the user says otherwise.
const DEFAULT_END: i64 = 7 * 86_400;
/// A fire this much after its time says so.
const LATE: i64 = 90;
/// Seconds between two looks of a core, at most.
const PASS: u64 = 30;
const MIN_EVERY: u64 = 5;
const MOST_TEXT: usize = 4000;
/// A start whose run was never written down, as when its process died.
const LOST: i64 = 600;
/// Stop tracking unreadable runs after the usual scheduling window, not the worker itself.
const UNREAD: i64 = DEFAULT_END;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Do {
    /// A message to the session that set it, which starts a turn there.
    Remind { text: String },
    /// One agent run, as `agent.run` would start it, never paid.
    Agent {
        action: Action,
        task: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Active,
    Paused,
    Done,
    Cancelled,
    Expired,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Reminded,
    /// Being started; `started` once its run exists, `ended` once that ended.
    Starting,
    Started,
    Ended,
    /// The run of the fire before still went on, or nobody could tell.
    Skipped,
    Refused,
    /// Its condition can no longer come true, as checks that passed.
    NotNeeded,
    Lost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fire {
    pub due: i64,
    pub at: i64,
    /// Set when it fired more than a little after its time.
    pub late_secs: i64,
    pub outcome: Outcome,
    pub run: Option<String>,
    pub status: Option<RunStatus>,
    pub note: Option<String>,
    /// How many fires in a row this one stands for: skips are kept as one.
    pub count: u32,
}

impl Fire {
    fn new(due: i64, at: i64, outcome: Outcome, note: Option<String>) -> Self {
        let (late_secs, run, status, count) = (0, None, None, 1);
        Self {
            due,
            at,
            late_secs,
            outcome,
            run,
            status,
            note,
            count,
        }
    }
    fn open(&self) -> bool {
        matches!(self.outcome, Outcome::Starting | Outcome::Started)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub schema: u32,
    pub id: String,
    /// The session that set it, which hears of its fires.
    pub session: Option<String>,
    pub cwd: String,
    pub when: When,
    #[serde(rename = "do")]
    pub action: Do,
    pub until: Option<i64>,
    /// The user said yes to it in a dialog; false where none was needed.
    pub approved: bool,
    pub state: State,
    pub why: Option<String>,
    pub created_at: i64,
    pub ended_at: Option<i64>,
    pub next_due: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sample: Option<watch::Sample>,
    pub fires: u32,
    pub history: Vec<Fire>,
    /// Fires its session has not been told of, by due time.
    pub pending: Vec<i64>,
}

impl Schedule {
    /// No schedule can ask for write mode: its agent reads, or verifies in a disposable copy.
    /// Once needs no more of the user than the same agent now.
    pub fn needs_approval(&self) -> bool {
        self.when.recurring()
    }
    fn agent(&self) -> bool {
        matches!(self.action, Do::Agent { .. })
    }
    fn end(&mut self, state: State, why: impl Into<String>, now: i64) {
        (self.state, self.why, self.ended_at, self.next_due) =
            (state, Some(why.into()), Some(now), None);
    }
    fn tell(&mut self, due: i64) {
        if !self.pending.contains(&due) {
            self.pending.push(due);
        }
        let over = self.pending.len().saturating_sub(PENDING);
        self.pending.drain(..over);
    }
    /// Skips in a row are kept as one; the oldest fires go first, but never one
    /// whose run may still go on or that its session has not been told of.
    fn record(&mut self, fire: Fire) {
        match self.history.last_mut() {
            Some(last) if last.outcome == Outcome::Skipped && fire.outcome == Outcome::Skipped => {
                (last.due, last.at, last.note, last.count) =
                    (fire.due, fire.at, fire.note, last.count + 1);
            }
            _ => self.history.push(fire),
        }
        while self.history.len() > HISTORY {
            let pending = &self.pending;
            let Some(old) =
                (self.history.iter()).position(|f| !f.open() && !pending.contains(&f.due))
            else {
                break;
            };
            self.history.remove(old);
        }
    }
    fn advance(&mut self, now: i64, offset: Offset) {
        match self.when.after(now, offset) {
            Ok(next) => self.next_due = next,
            Err(e) => self.end(State::Failed, e.message, now),
        }
    }
    pub(crate) fn open(&self) -> bool {
        self.history.iter().any(Fire::open)
    }
}

#[derive(Serialize, Deserialize)]
struct Book {
    schema: u32,
    schedules: Vec<Schedule>,
}

fn file(store: &Store) -> PathBuf {
    store.schedules().join("book.json")
}

/// Every schedule, without the lock: what a look needs.
pub fn load(store: &Store) -> Result<Vec<Schedule>> {
    let bytes = match fs::read(file(store)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let book: Book = serde_json::from_slice(&bytes).map_err(|e| {
        Failure::invalid(format!(
            "the schedules cannot be read ({e}); nothing was changed"
        ))
    })?;
    if book.schema > SCHEMA {
        return Err(Failure::invalid(
            "a newer OMS wrote the schedules; install OMS again",
        ));
    }
    Ok(book.schedules)
}

/// Reads, changes and writes them while no other process does. It blocks.
fn change<T>(store: &Store, work: impl FnOnce(&mut Vec<Schedule>) -> Result<T>) -> Result<T> {
    let turn = store.hold("schedules/lock", "holds the schedules")?;
    under_lock(store, turn, work)
}

/// A detached owner can be the only process left. Yield to other tasks during
/// contention, for at most one scheduling interval. Only retry acquisition,
/// never a claim, provider start or possibly committed write.
async fn tick_lock(store: &Store) -> Result<fs::File> {
    let mut delay = Duration::from_millis(20);
    let acquire = async {
        loop {
            if let Some(guard) = store.lock("schedules/lock")? {
                return Ok(guard);
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_millis(500));
        }
    };
    tokio::time::timeout(Duration::from_secs(PASS), acquire)
        .await
        .map_err(|_| Failure::new(FailureKind::Timeout, "another process holds the schedules"))?
}

fn under_lock<T>(
    store: &Store,
    _turn: fs::File,
    work: impl FnOnce(&mut Vec<Schedule>) -> Result<T>,
) -> Result<T> {
    let mut all = load(store)?;
    let before = all.clone();
    let done = work(&mut all)?;
    if all != before {
        let book = Book {
            schema: SCHEMA,
            schedules: all,
        };
        write_atomic(
            &file(store),
            &serde_json::to_vec_pretty(&book).map_err(std::io::Error::from)?,
        )?;
    }
    Ok(done)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum Moment {
    Epoch(i64),
    Text(String),
}

/// A new schedule as a client asks for it: exactly one of the times or events, and
/// either `remind` or `task`.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Add {
    pub session: Option<String>,
    pub cwd: String,
    pub at: Option<String>,
    pub in_minutes: Option<u64>,
    pub every_minutes: Option<u64>,
    pub daily: Option<String>,
    #[serde(default)]
    pub days: Vec<Day>,
    pub after_run: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_condition: Option<RunOn>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watch: Option<String>,
    pub ci: Option<CiOn>,
    #[serde(skip_serializing)]
    pub until: Option<Moment>,
    pub remind: Option<String>,
    pub action: Option<Action>,
    pub task: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Set by the client only from the user's yes in a dialog, with the `digest`
    /// of what that dialog showed.
    #[serde(default, skip_serializing)]
    pub approved: bool,
    #[serde(skip_serializing)]
    pub digest: Option<String>,
    /// Returns the schedule as it would be stored, which the dialog shows, and its digest.
    #[serde(default, skip_serializing)]
    pub dry_run: bool,
}

/// What a yes is to: the request as sent (without what only marks it), the end it
/// resolves to, canonical directory and the commit it follows.
pub fn digest(request: &serde_json::Value, plan: &Schedule) -> String {
    let commit = match &plan.when {
        When::Ci { commit, .. } => Some(commit),
        _ => None,
    };
    let text = serde_json::to_string(&(request, plan.until, &plan.cwd, commit)).unwrap_or_default();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Shared by RPC and non-interactive callers. Only the client that issued
/// a preview can confirm it. A saved ID is a receipt even if the tick fails.
pub async fn create(
    manager: &Manager,
    mut req: Add,
    client: Option<&Arc<Client>>,
) -> Result<Value> {
    let immediate = req.in_minutes == Some(0);
    let mut facts = Facts::default();
    if let Some(run) = &req.after_run {
        let source = manager
            .store
            .load(run)
            .map_err(|_| Failure::invalid(format!("no run `{run}` to wait for")))?;
        if req.after_condition == Some(RunOn::ArtifactsVerified)
            && source.remote.is_none_or(|r| r.required.is_empty())
        {
            return Err(Failure::invalid(
                "artifacts_verified needs a remote run with required results",
            ));
        }
    }
    if let Some(event) = &req.watch {
        validate_watch(manager, Path::new(&req.cwd), event)?;
    }
    if req.ci.is_some() {
        let here = crate::github::here(Path::new(&req.cwd))
            .await?
            .ok_or_else(|| Failure::invalid("no commit here that Git would push to GitHub"))?;
        facts.commit = Some(here.commit);
    }
    let (approved, dry_run, given) = (req.approved, req.dry_run, req.digest.take());
    let request = serde_json::to_value(&req).map_err(|e| Failure::invalid(e.to_string()))?;
    let now = crate::now();
    let planned = blocking(move || plan(req, facts, now, &local_offset)).await?;
    let needs = planned.needs_approval();
    let digest = digest(&request, &planned);
    let interactive =
        || client.ok_or_else(|| Failure::invalid("missing interactive schedule confirmation"));
    if dry_run {
        let token = if needs {
            interactive()?.preview(&planned.id, &digest)?
        } else {
            digest
        };
        return Ok(json!({"schedule": planned, "needs_approval": needs, "digest": token}));
    }
    let store = manager.store.clone();
    let (s, receipt) = if needs && approved {
        let given = given.ok_or_else(|| Failure::invalid("missing schedule confirmation"))?;
        let client = interactive()?.clone();
        blocking(move || Ok((client.confirm(&store, planned, &given, &digest)?, given))).await?
    } else {
        (blocking(move || add(&store, planned, false)).await?, digest)
    };
    let mut result = json!({"schedule": s, "needs_approval": needs, "digest": receipt});
    if s.state != State::Active {
        return Ok(result);
    }
    if immediate && let Err(e) = hand_over() {
        result["note"] = json!(format!(
            "Saved, but could not launch the tick: {e}. Check this schedule, do not submit again."
        ));
    } else if !immediate && matches!(s.action, Do::Agent { .. }) {
        let store = manager.store.clone();
        blocking(move || Ok(arm(&store))).await?;
    }
    Ok(result)
}

/// What only the caller can find out: the commit checked out.
#[derive(Default)]
pub struct Facts {
    pub commit: Option<String>,
}

fn words(what: &str, text: &str, most: usize) -> Result<String> {
    let text = text.trim();
    if text.is_empty() || text.len() > most {
        return Err(Failure::invalid(format!("{what} has 1 to {most} bytes")));
    }
    // Stored and shown again later: nothing a redaction would hide, no control characters.
    if scrub::redact(text) != text {
        return Err(Failure::invalid(format!(
            "{what} holds what looks like a secret or a control character; say it without"
        )));
    }
    Ok(text.into())
}

fn new_id() -> String {
    let micros = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros());
    format!("s{micros:x}{:03x}", std::process::id() & 0xfff)
}

/// The schedule a request would store; nothing is stored.
pub fn plan(add: Add, facts: Facts, now: i64, offset: Offset) -> Result<Schedule> {
    let cwd = crate::directory(&add.cwd)?;
    if add.after_condition.is_some() && add.after_run.is_none() {
        return Err(Failure::invalid("after_condition needs after_run"));
    }
    let given = [
        add.at.is_some(),
        add.in_minutes.is_some(),
        add.every_minutes.is_some(),
        add.daily.is_some(),
        add.after_run.is_some(),
        add.ci.is_some(),
        add.watch.is_some(),
    ];
    if given.iter().filter(|g| **g).count() != 1 {
        return Err(Failure::invalid(
            "say when with exactly one of at, in_minutes, every_minutes, daily, after_run, watch or ci",
        ));
    }
    if !add.days.is_empty() && add.daily.is_none() {
        return Err(Failure::invalid("days go with daily"));
    }
    let when = if let Some(at) = &add.at {
        let at = moment(at, offset)?;
        if at < now - 60 || at > now + 400 * 86_400 {
            return Err(Failure::invalid(
                "`at` lies in the past or more than 400 days ahead",
            ));
        }
        When::At { at }
    } else if let Some(m) = add.in_minutes {
        if m > 400 * 1440
            || m == 0
                && (add.task.is_none()
                    || add.session.as_deref().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(Failure::invalid(
                "in_minutes is 1 to 576000, or 0 for an agent with a session",
            ));
        }
        When::At {
            at: now + m as i64 * 60,
        }
    } else if let Some(minutes) = add.every_minutes {
        if !(MIN_EVERY..=31 * 1440).contains(&minutes) {
            return Err(Failure::invalid(format!(
                "every_minutes is {MIN_EVERY} to 44640"
            )));
        }
        When::Every {
            minutes,
            from: now + minutes as i64 * 60,
        }
    } else if let Some(at) = &add.daily {
        let (h, m) = clock(at)?;
        let mut days = add.days.clone();
        days.dedup();
        When::Daily {
            at: format!("{h:02}:{m:02}"),
            days,
        }
    } else if let Some(event) = &add.watch {
        if add.remind.is_none() {
            return Err(Failure::invalid("watch takes a reminder only"));
        }
        let event = words("watch", event, 200)?;
        watch::parse(&event)?;
        When::Watch { event }
    } else if let Some(run) = &add.after_run {
        match add.after_condition.unwrap_or_default() {
            RunOn::Completed => When::AfterRun { run: run.clone() },
            on => When::AfterOutcome {
                run: run.clone(),
                on,
            },
        }
    } else {
        let on = add.ci.unwrap_or(CiOn::Done);
        let commit = facts
            .commit
            .ok_or_else(|| Failure::invalid("no commit to follow"))?;
        When::Ci { on, commit }
    };
    let action = match (&add.remind, &add.task) {
        (Some(text), None)
            if add.action.is_none() && add.provider.is_none() && add.model.is_none() =>
        {
            Do::Remind {
                text: words("a reminder", text, MOST_TEXT)?,
            }
        }
        (None, Some(task)) => {
            let action = add.action.unwrap_or(Action::Ask);
            if matches!(action, Action::Job | Action::Remote) {
                return Err(Failure::invalid(
                    "a schedule starts ask, review, verify or delegate",
                ));
            }
            let task = words("the task", task, MOST_TEXT)?;
            Do::Agent {
                action,
                task,
                provider: add.provider.clone(),
                model: add.model.clone(),
            }
        }
        _ => {
            return Err(Failure::invalid(
                "give either remind, or task with its action",
            ));
        }
    };
    let until = match &add.until {
        None => None,
        Some(Moment::Epoch(t)) => Some(*t),
        Some(Moment::Text(t)) => Some(moment(t, offset)?),
    };
    if until.is_some_and(|u| u <= now) {
        return Err(Failure::invalid("`until` has passed"));
    }
    if add.watch.is_some() && until.is_some_and(|u| u > now + DEFAULT_END) {
        return Err(Failure::invalid("watch can last up to seven days"));
    }
    let agent = matches!(action, Do::Agent { .. });
    // Nothing spends or polls for ever by default.
    let until =
        until.or(((agent && when.recurring()) || when.event()).then_some(now + DEFAULT_END));
    let next_due = match &when {
        When::At { at } => Some(*at),
        when => when.after(now, offset)?,
    };
    if let (Some(due), Some(until)) = (next_due, until)
        && due >= until
    {
        return Err(Failure::invalid(
            "it would end before it first starts; give an `until` after that",
        ));
    }
    Ok(Schedule {
        schema: SCHEMA,
        id: new_id(),
        session: add.session,
        cwd: cwd.display().to_string(),
        when,
        action,
        until,
        approved: false,
        state: State::Active,
        why: None,
        created_at: now,
        ended_at: None,
        next_due,
        sample: None,
        fires: 0,
        history: Vec::new(),
        pending: Vec::new(),
    })
}

/// Stores a planned schedule; `approved` is the user's yes from the dialog.
pub fn add(store: &Store, mut schedule: Schedule, approved: bool) -> Result<Schedule> {
    if schedule.needs_approval() && !approved {
        return Err(Failure::invalid(
            "a schedule that repeats needs the user's yes in a dialog, which only Pi's \
             interactive or RPC mode can show; a one-time reminder or agent needs none",
        ));
    }
    schedule.approved = approved;
    change(store, |all| {
        if all.iter().any(|s| s.id == schedule.id) {
            return Err(Failure::invalid(
                "schedule ID already in use; check the saved schedule",
            ));
        }
        if all
            .iter()
            .filter(|s| matches!(s.state, State::Active | State::Paused) || s.open())
            .count()
            >= MOST
        {
            return Err(Failure::new(
                FailureKind::LimitReached,
                format!("{MOST} schedules are set already; cancel one first"),
            ));
        }
        let recent = all.iter().filter(|s| {
            !s.needs_approval()
                && s.session == schedule.session
                && s.created_at > schedule.created_at - DAY
        });
        if !schedule.needs_approval() && recent.count() >= REMINDERS {
            return Err(Failure::new(
                FailureKind::LimitReached,
                format!(
                    "this session set {REMINDERS} one-time schedules within a day; tell the user \
                     what is left, or propose a repeating schedule, which they approve"
                ),
            ));
        }
        all.push(schedule.clone());
        Ok(schedule)
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Pause,
    Resume,
    Cancel,
    /// The session has told its model of the fire due at `due`.
    Delivered,
    /// This session goes on with the work of the one that started the remote run `id`.
    Take(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub id: String,
    pub op: Op,
    pub due: Option<i64>,
    #[serde(default)]
    pub approved: bool,
}

/// The end of a remote run as its session is told of it: a fire of no schedule that the book
/// holds, so it meets no limit, never expires and is in no list.
fn end_of(store: &Store, r: &remote::Record, session: &str, cwd: &str) -> Schedule {
    // The start does not change, so the end is told once.
    let (due, at) = (r.started_at, r.seen_at);
    let (status, note) = remote::ending(store, r);
    let fire = Fire {
        run: Some(r.id.clone()),
        status: Some(status),
        ..Fire::new(due, at, Outcome::Ended, note)
    };
    let line = r.command.lines().next().unwrap_or_default();
    Schedule {
        schema: SCHEMA,
        id: r.id.clone(),
        session: Some(session.into()),
        cwd: cwd.into(),
        when: When::AfterRun { run: r.id.clone() },
        action: Do::Remind {
            text: format!("{}: {}", r.machine, scrub::head(line, 200)),
        },
        until: None,
        approved: false,
        state: State::Done,
        why: None,
        created_at: due,
        ended_at: Some(at),
        next_due: None,
        sample: None,
        fires: 1,
        history: vec![fire],
        pending: vec![due],
    }
}

/// Cancels a run that has not begun, also one whose owner died: the core that settles it
/// looks for the same mark. Says why a run may start all the same.
fn call_off(store: &Store, run: &str) -> std::result::Result<(), String> {
    let found = match store.known(run) {
        Ok(Some(found)) => found,
        Ok(None) => return Ok(()),
        // It may be at work, which the mark would stop too.
        Err(e) => return Err(format!("its record could not be read ({})", e.message)),
    };
    let waits = match found.status {
        RunStatus::Queued | RunStatus::Waiting => true,
        // A recovery marks all it found before it settles the first.
        RunStatus::Orphaned => found.resume_at.is_some(),
        _ => false,
    };
    if !waits {
        return Ok(());
    }
    (store.request_cancel(run))
        .map_err(|e| format!("its cancel could not be saved ({})", e.message))
}

/// Changes one schedule. A cancel that the book holds is still an error if a run that may
/// not have begun could not be told: it names that run, which needs a cancel of its own.
pub fn update(store: &Store, ch: &Change, now: i64, offset: Offset) -> Result<Schedule> {
    // The book holds nothing of a remote run.
    let ended = ch.op == Op::Delivered && ch.id.starts_with('m') && ch.due.is_some();
    if ended || matches!(ch.op, Op::Take(_)) {
        let record = remote::load(store, &ch.id)?;
        match &ch.op {
            Op::Take(session) => remote::pass_on(store, &ch.id, session)?,
            _ => remote::heard(store, &ch.id),
        }
        return Ok(end_of(store, &record, "", ""));
    }
    let mut left = Vec::new();
    let s = change(store, |all| {
        let s = all
            .iter_mut()
            .find(|s| s.id == ch.id)
            .ok_or_else(|| Failure::invalid(format!("no schedule `{}`", ch.id)))?;
        let state = s.state;
        let wrong = |what: &str| {
            Failure::invalid(format!("{} is {state:?}, so it cannot {what}", s.id).to_lowercase())
        };
        match &ch.op {
            Op::Pause if state == State::Active => s.state = State::Paused,
            Op::Pause => return Err(wrong("pause")),
            Op::Resume if state == State::Paused => {
                if s.needs_approval() && !ch.approved {
                    return Err(Failure::invalid(
                        "resuming it needs the user's yes in a dialog",
                    ));
                }
                s.sample = None;
                s.state = State::Active;
                // A time that passed while it was paused fires once; a repeat goes on from now.
                if s.when.recurring() && s.next_due.is_some_and(|d| d < now) {
                    s.next_due = s.when.after(now, offset)?;
                }
                if s.until.is_some_and(|u| u <= now) {
                    s.end(State::Expired, "its end passed while it was paused", now);
                }
            }
            Op::Resume => return Err(wrong("resume")),
            Op::Cancel
                if matches!(state, State::Active | State::Paused)
                    || (state == State::Done
                        && s.history.iter().any(|f| f.outcome == Outcome::Starting)) =>
            {
                s.end(State::Cancelled, "cancelled", now);
                // A run of it that has not begun, as one waiting for a reset, goes too.
                for f in &s.history {
                    // One given up as lost may still wait: nobody could read its record.
                    if matches!(f.outcome, Outcome::Started | Outcome::Lost)
                        && let Some(run) = &f.run
                        && let Err(why) = call_off(store, run)
                    {
                        left.push(format!("run {run} was not and may still start, as {why}"));
                    }
                }
            }
            Op::Cancel => return Err(wrong("be cancelled")),
            Op::Delivered => {
                let due = ch
                    .due
                    .ok_or_else(|| Failure::invalid("delivered needs due"))?;
                s.pending.retain(|d| *d != due);
            }
            Op::Take(_) => return Err(wrong("be taken")),
        }
        Ok(s.clone())
    })?;
    if left.is_empty() {
        return Ok(s);
    }
    let text = format!(
        "schedule {} is cancelled, but {}; restore readable and writable storage, then cancel it \
         by its run ID",
        s.id,
        left.join("; ")
    );
    Err(Failure::new(FailureKind::Unknown, text))
}

/// Where this core's client works, which its `schedule.*` calls say.
#[derive(Default)]
pub struct Client {
    inbox: Mutex<Inbox>,
    // Only this client can accept a fresh confirmation. After disconnect a
    // retried RPC can read the stored receipt, never authorize a second start.
    previews: Mutex<HashMap<String, std::time::Instant>>,
    wake: Notify,
}

#[derive(Default)]
struct Inbox {
    place: Option<(String, String)>,
    told: HashSet<(String, i64)>,
}

impl Client {
    /// Each dialog gets its own identity, even for two identical requests.
    pub(crate) fn preview(&self, id: &str, digest: &str) -> Result<String> {
        let mut previews = lock(&self.previews);
        previews.retain(|_, t| t.elapsed() < Duration::from_secs(600));
        if previews.len() >= MOST {
            return Err(Failure::new(
                FailureKind::LimitReached,
                "too many open confirmations",
            ));
        }
        let key = format!("{id}:{digest}");
        previews.insert(key.clone(), std::time::Instant::now());
        Ok(key)
    }

    pub(crate) fn confirm(
        &self,
        store: &Store,
        mut plan: Schedule,
        given: &str,
        digest: &str,
    ) -> Result<Schedule> {
        let invalid = || {
            Failure::invalid(
                "confirmation missing, expired or for another schedule; check the saved schedules before asking again",
            )
        };
        let (id, expected) = given.split_once(':').ok_or_else(invalid)?;
        if expected != digest {
            return Err(invalid());
        }
        if lock(&self.previews)
            .remove(given)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(600))
        {
            plan.id = id.to_owned();
            return add(store, plan, true);
        }
        // This is a replay, possibly from a new core after the reply was lost.
        // A missing or pruned record is not permission to repeat an external action.
        load(store)?
            .into_iter()
            .find(|s| {
                s.id == id
                    && s.approved
                    && s.session == plan.session
                    && s.cwd == plan.cwd
                    && s.action == plan.action
                    && s.until == plan.until
                    // Compare the interval, not the new clock reading or the next fire.
                    && match (&s.when, &plan.when) {
                        (When::Every { minutes: a, .. }, When::Every { minutes: b, .. }) => a == b,
                        _ => s.when == plan.when,
                    }
            })
            .ok_or_else(invalid)
    }

    /// Knowing a schedule ID from the Hub is not a delivery receipt.
    pub(crate) fn check_receipt(&self, change: &Change) -> Result<()> {
        if change.op == Op::Delivered
            && let Some(due) = change.due
            && !lock(&self.inbox).told.contains(&(change.id.clone(), due))
        {
            return Err(Failure::invalid(
                "this core did not deliver that fire to this session",
            ));
        }
        Ok(())
    }

    /// Only this session in this directory can consume its pending notices.
    pub fn arrive(&self, session: &str, cwd: &str) {
        let cwd =
            fs::canonicalize(cwd).map_or_else(|_| cwd.to_string(), |p| p.display().to_string());
        let mut inbox = lock(&self.inbox);
        let place = Some((session.to_string(), cwd));
        if inbox.place != place {
            inbox.place = place;
            inbox.told.clear();
        }
        self.wake.notify_one();
    }
}

/// The core's own look while it serves: reminders and outcomes for its session,
/// agent work for a tick. It ends with the core.
pub async fn watch(manager: Arc<Manager>, client: Arc<Client>, tx: mpsc::Sender<Notice>) {
    let store = manager.store.clone();
    let mut place = None;
    let mut delivery = None;
    let mut ends = None;
    loop {
        let ready = matches!(pass(&manager, false).await, Ok((_, true)));
        let here = lock(&client.inbox).place.clone();
        if place != here {
            (delivery, ends) = (None, None);
            place = here;
        }
        // One reader of a session's inbox, even across cores. Acquire before
        // reading pending: the previous owner may just have acknowledged it.
        if delivery.is_none()
            && let Some((session, cwd)) = &place
        {
            let key = crate::cache::name("schedule", &[session, cwd]);
            delivery = store.claim_request(&key).ok();
        }
        // A remote run knows its session only, which can be open in another directory too.
        if delivery.is_some()
            && ends.is_none()
            && let Some((session, _)) = &place
        {
            let key = crate::cache::name("ends", &[session]);
            ends = store.claim_request(&key).ok();
        }
        let book = load(&store);
        let readable = book.is_ok();
        let mut all = book.unwrap_or_default();
        let now = crate::now();
        // Arms the timer again after a logout, a stop by hand, or a tick that stopped
        // it as work came; where it cannot, hands what is due to a tick.
        let work = all.iter().any(|s| s.state == State::Active && s.agent());
        let kept = store.clone();
        let refused = blocking(move || {
            // Also for remote runs, so that a Pi that closes need not do anything for them.
            let work = work || remote::next(&kept).is_some();
            Ok(work.then(|| arm(&kept)).flatten())
        });
        if refused.await.ok().flatten().is_some()
            && work
            && ready
            && let Err(e) = hand_over()
        {
            eprintln!("oms: could not start schedule tick: {e}");
        }
        if ends.is_some()
            && let Some((session, cwd)) = place.clone()
        {
            let kept = store.clone();
            let news = blocking(move || {
                let news = remote::news(&kept, &session);
                let end = |r| end_of(&kept, r, &session, &cwd);
                Ok(news.iter().map(end).collect::<Vec<_>>())
            });
            all.extend(news.await.unwrap_or_default());
        }
        if readable
            && delivery.is_some()
            && let Some((session, cwd)) = &place
        {
            let mut pending = HashSet::new();
            for s in &all {
                if s.session.as_ref() != Some(session) || s.cwd != *cwd {
                    continue;
                }
                for &due in &s.pending {
                    let Some(fire) = s.history.iter().rev().find(|f| f.due == due) else {
                        continue;
                    };
                    {
                        let mut inbox = lock(&client.inbox);
                        if inbox.place != place {
                            break;
                        }
                        let key = (s.id.clone(), due);
                        pending.insert(key.clone());
                        if !inbox.told.insert(key) {
                            continue;
                        }
                    }
                    let notice = Notice::Fired {
                        schedule: Box::new(s.clone()),
                        fire: fire.clone(),
                    };
                    if tx.send(notice).await.is_err() {
                        return;
                    }
                }
            }
            lock(&client.inbox).told.retain(|k| pending.contains(k));
        }
        let wait = Duration::from_secs(next_look(&all, now, false));
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = client.wake.notified() => {}
        }
    }
}

#[cfg(test)]
mod tests;
