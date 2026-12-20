//! Work the user asked for later: at a time, again and again, or when something
//! happens. Every schedule is in one file, changed under one lock, so each due
//! time fires once, whoever looks first. The core of an open Pi looks while it
//! runs; agent work is started only by `oms-v2 schedule tick`, which a transient
//! systemd user timer runs, or the core starts apart from itself where there is
//! no systemd: that work goes on when Pi quits. A fire starts work only through
//! `agent.run`'s own path, with its checks and never paid. What an event said
//! is never part of that work.
use crate::{
    billing, blocking,
    github::{self, CheckState},
    process,
    runs::{Manager, Notice, lock},
    scrub,
    store::{Store, write_atomic},
    types::{Action, Failure, FailureKind, Result, RunRecord, RunRequest, RunStatus},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use time::{
    Date, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset,
    format_description::{parse_borrowed, parse_owned},
};
use tokio::sync::{Notify, mpsc, oneshot};

const SCHEMA: u32 = 1;
/// Schedules that have not ended, at most.
const MOST: usize = 50;
const HISTORY: usize = 50;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Day {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Day {
    fn of(day: time::Weekday) -> Self {
        use Day::*;
        [Mon, Tue, Wed, Thu, Fri, Sat, Sun][usize::from(day.number_days_from_monday())]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiOn {
    /// Whatever the outcome.
    Done,
    /// Only if a check failed or was cancelled; passing checks end the schedule unfired.
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum When {
    At {
        at: i64,
    },
    Every {
        minutes: u64,
        from: i64,
    },
    /// At this local time, `HH:MM`, on these days, or on every day.
    Daily {
        at: String,
        days: Vec<Day>,
    },
    /// When this run, background command or remote job ends, however.
    AfterRun {
        run: String,
    },
    /// When GitHub's checks of this commit end, the one checked out when it was set.
    Ci {
        on: CiOn,
        commit: String,
    },
}

/// Seconds east of UTC that the local clock shows at a moment.
pub type Offset<'a> = &'a dyn Fn(i64) -> Result<i64>;

impl When {
    pub fn recurring(&self) -> bool {
        matches!(self, Self::Every { .. } | Self::Daily { .. })
    }
    fn event(&self) -> bool {
        matches!(self, Self::AfterRun { .. } | Self::Ci { .. })
    }
    /// The first due time after `t` of what follows a clock; none for an event or
    /// when none is left.
    fn after(&self, t: i64, offset: Offset) -> Result<Option<i64>> {
        Ok(match self {
            Self::At { at } => (*at > t).then_some(*at),
            Self::Every { minutes, from } => {
                let step = *minutes as i64 * 60;
                Some(if t < *from {
                    *from
                } else {
                    from + ((t - from) / step + 1) * step
                })
            }
            Self::Daily { at, days } => Some(daily(at, days, t, offset)?),
            Self::AfterRun { .. } | Self::Ci { .. } => None,
        })
    }
}

fn bad_time(text: &str) -> Failure {
    Failure::invalid(format!(
        "not a time: `{text}`; give YYYY-MM-DDTHH:MM in local time, or with Z or +HH:MM"
    ))
}

fn clock(text: &str) -> Result<(u8, u8)> {
    let (h, m) = text.trim().split_once(':').ok_or_else(|| bad_time(text))?;
    let (h, m) = (h.parse::<u8>(), m.parse::<u8>());
    match (h, m) {
        (Ok(h), Ok(m)) if h < 24 && m < 60 => Ok((h, m)),
        _ => Err(Failure::invalid(format!(
            "not a time of day: `{text}`; give HH:MM"
        ))),
    }
}

/// The moment the local clock shows `wall`, counted as if it were UTC. In the hour
/// a clock skips, the moment an hour later; in the hour it repeats, the first.
fn local(wall: i64, offset: Offset) -> Result<i64> {
    let a = wall - offset(wall)?;
    let b = wall - offset(a)?;
    let fits = |t: i64| -> Result<bool> { Ok(t + offset(t)? == wall) };
    Ok(match (fits(a)?, fits(b)?) {
        (true, true) => a.min(b),
        (true, false) => a,
        (false, true) => b,
        (false, false) => a.max(b),
    })
}

/// The next `at` on one of `days` after `t`. Days are the local calendar's, so a
/// repeated hour does not fire twice and a skipped one fires once.
fn daily(at: &str, days: &[Day], t: i64, offset: Offset) -> Result<i64> {
    let (hour, minute) = clock(at)?;
    let wall = OffsetDateTime::from_unix_timestamp(t + offset(t)?).map_err(|_| bad_time(at))?;
    let mut date = wall.date();
    let next = |d: Date| d.next_day().ok_or_else(|| bad_time(at));
    if (wall.hour(), wall.minute()) >= (hour, minute) {
        date = next(date)?;
    }
    let time = Time::from_hms(hour, minute, 0).map_err(|_| bad_time(at))?;
    for _ in 0..7 {
        if days.is_empty() || days.contains(&Day::of(date.weekday())) {
            return local(
                PrimitiveDateTime::new(date, time)
                    .assume_utc()
                    .unix_timestamp(),
                offset,
            );
        }
        date = next(date)?;
    }
    Err(Failure::invalid("no day to run on"))
}

/// `YYYY-MM-DDTHH:MM[:SS]`, in local time or with `Z` or `±HH:MM`.
pub fn moment(text: &str, offset: Offset) -> Result<i64> {
    let bad = || bad_time(text);
    let t = text.trim().replacen([' ', 't'], "T", 1).replace('z', "Z");
    let t = t
        .strip_suffix('Z')
        .map_or(t.clone(), |t| format!("{t}+00:00"));
    let wall = "[year]-[month]-[day]T[hour]:[minute][optional [:[second]]]";
    let zoned = format!("{wall}[offset_hour sign:mandatory]:[offset_minute]");
    let form = |f: &str| parse_owned::<2>(f).map_err(|_| bad());
    if let Ok(at) = OffsetDateTime::parse(&t, &form(&zoned)?) {
        return Ok(at.unix_timestamp());
    }
    let at = PrimitiveDateTime::parse(&t, &form(wall)?).map_err(|_| bad())?;
    local(at.assume_utc().unix_timestamp(), offset)
}

/// Asks `date` rather than a time zone database of our own; GNU and BSD spell it apart.
pub fn local_offset(t: i64) -> Result<i64> {
    let (at, plain) = (format!("@{t}"), t.to_string());
    let form = parse_borrowed::<2>("[offset_hour sign:mandatory][offset_minute]");
    let form = form.map_err(|e| Failure::invalid(e.to_string()))?;
    for args in [["-d", &at, "+%z"], ["-r", &plain, "+%z"]] {
        let out = Command::new("date")
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let text = out.ok().filter(|o| o.status.success()).map(|o| o.stdout);
        let text = String::from_utf8_lossy(&text.unwrap_or_default())
            .trim()
            .to_string();
        if let Ok(offset) = UtcOffset::parse(&text, &form) {
            return Ok(offset.whole_seconds().into());
        }
    }
    Err(Failure::invalid(
        "the local time zone cannot be read: `date` answered neither way",
    ))
}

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
    /// The run of the fire before still went on.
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
    /// The user said yes to it in a dialog.
    pub approved: bool,
    pub state: State,
    pub why: Option<String>,
    pub created_at: i64,
    pub ended_at: Option<i64>,
    pub next_due: Option<i64>,
    pub fires: u32,
    pub history: Vec<Fire>,
    /// Fires its session has not been told of, by due time.
    pub pending: Vec<i64>,
}

impl Schedule {
    pub fn needs_approval(&self) -> bool {
        self.when.recurring() || matches!(self.action, Do::Agent { .. })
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
    let cwd = fs::canonicalize(&add.cwd)
        .ok()
        .filter(|p| p.is_dir())
        .ok_or_else(|| Failure::invalid(format!("not a directory: {}", add.cwd)))?;
    let given = [
        add.at.is_some(),
        add.in_minutes.is_some(),
        add.every_minutes.is_some(),
        add.daily.is_some(),
        add.after_run.is_some(),
        add.ci.is_some(),
    ];
    if given.iter().filter(|g| **g).count() != 1 {
        return Err(Failure::invalid(
            "say when with exactly one of at, in_minutes, every_minutes, daily, after_run or ci",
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
    } else if let Some(run) = &add.after_run {
        When::AfterRun { run: run.clone() }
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
    let agent = matches!(action, Do::Agent { .. });
    // Nothing spends or polls for ever by default.
    let until =
        until.or(((agent && when.recurring()) || when.event()).then_some(now + DEFAULT_END));
    let next_due = match &when {
        When::At { at } => Some(*at),
        when => when.after(now, offset)?,
    };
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
        fires: 0,
        history: Vec::new(),
        pending: Vec::new(),
    })
}

/// Stores a planned schedule; `approved` is the user's yes from the dialog.
pub fn add(store: &Store, mut schedule: Schedule, approved: bool) -> Result<Schedule> {
    if schedule.needs_approval() && !approved {
        return Err(Failure::invalid(
            "a schedule that starts agents, or repeats, needs the user's yes in a dialog, which \
             only Pi's interactive or RPC mode can show; a one-time reminder needs none",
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
        all.push(schedule.clone());
        Ok(schedule)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Pause,
    Resume,
    Cancel,
    /// The session has told its model of the fire due at `due`.
    Delivered,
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

pub fn update(store: &Store, ch: &Change, now: i64, offset: Offset) -> Result<Schedule> {
    change(store, |all| {
        let s = all
            .iter_mut()
            .find(|s| s.id == ch.id)
            .ok_or_else(|| Failure::invalid(format!("no schedule `{}`", ch.id)))?;
        let state = s.state;
        let wrong = |what: &str| {
            Failure::invalid(format!("{} is {state:?}, so it cannot {what}", s.id).to_lowercase())
        };
        match ch.op {
            Op::Pause if state == State::Active => s.state = State::Paused,
            Op::Pause => return Err(wrong("pause")),
            Op::Resume if state == State::Paused => {
                if s.needs_approval() && !ch.approved {
                    return Err(Failure::invalid(
                        "resuming it needs the user's yes in a dialog",
                    ));
                }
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
                for f in s.history.iter().filter(|f| f.outcome == Outcome::Started) {
                    let Some(run) = &f.run else { continue };
                    let waits = going(store, run).is_some_and(|g| {
                        g.live && matches!(g.status, RunStatus::Queued | RunStatus::Waiting)
                    });
                    if waits {
                        let _ = store.request_cancel(run);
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
        }
        Ok(s.clone())
    })
}

/// How a run looks to a pass.
#[derive(Clone, Debug)]
pub struct Going {
    pub status: RunStatus,
    pub live: bool,
    /// Why it ended so, as its record says.
    pub why: Option<String>,
    /// Its owner died and no core has recorded its end yet.
    pub orphan: bool,
}

/// A run's status, and whether it still goes on: one whose owner died does not,
/// though no core has settled it yet.
fn going(store: &Store, id: &str) -> Option<Going> {
    let run: RunRecord = store.load(id).ok()?;
    let why = run.error.as_ref().map(|e| e.message.clone());
    let dead = run.owner.as_ref().is_some_and(|o| !process::is_alive(o));
    Some(match run.status.is_live() && dead {
        true => Going {
            status: RunStatus::Interrupted,
            live: false,
            why,
            orphan: true,
        },
        false => Going {
            status: run.status,
            live: run.status.is_live(),
            why,
            orphan: false,
        },
    })
}

/// What a pass knows besides the schedules.
pub struct Seen<'a> {
    pub now: i64,
    /// Whether this process starts agent work.
    pub agents: bool,
    pub run: &'a dyn Fn(&str) -> Option<Going>,
    /// The checks of each CI schedule that could be read, by schedule id.
    pub checks: &'a HashMap<String, CheckState>,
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
    for f in &mut s.history {
        match (f.outcome, &f.run) {
            (Outcome::Started, Some(run)) => match (seen.run)(run) {
                Some(g) if g.live => f.status = Some(g.status),
                // The core that recovers it records how it ended, and why.
                Some(g) if g.orphan => {}
                Some(g) => {
                    (f.outcome, f.status) = (Outcome::Ended, Some(g.status));
                    f.note = g
                        .why
                        .map(|w| scrub::head(&scrub::redact(&w), 300).to_string());
                }
                None => {
                    (f.outcome, f.note) = (Outcome::Lost, Some("its run's record is gone".into()))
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
    for due in told {
        s.tell(due);
    }
}

/// When the schedule is due now, if it is; it may end it instead.
fn due(s: &mut Schedule, seen: &Seen) -> Option<i64> {
    let now = seen.now;
    match &s.when {
        When::AfterRun { run } => match (seen.run)(run) {
            // A dead owner cannot tell us that its worker has stopped.
            Some(g) if g.live || g.orphan => None,
            Some(_) => Some(now),
            None => {
                s.end(
                    State::Failed,
                    format!("run {run} is not known any more"),
                    now,
                );
                None
            }
        },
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
            let note = Some(format!(
                "{} still went on",
                busy.run.as_deref().unwrap_or("the run before")
            ));
            s.record(Fire::new(due, now, Outcome::Skipped, note));
            s.advance(now, seen.offset);
            continue;
        }
        s.fires += 1;
        let mut fire = Fire::new(due, now, Outcome::Reminded, None);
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
                        effort: None,
                        profile: None,
                        mode: None,
                        timeout_secs: None,
                        continue_run: None,
                        of: None,
                        base: None,
                        accounts: Vec::new(),
                        paid: None,
                        standing: None,
                        verify: None,
                        main_provider: None,
                        session: s.session.clone(),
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
fn next_look(all: &[Schedule], now: i64, agents: bool) -> u64 {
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
async fn pass(manager: &Arc<Manager>, agents: bool) -> Result<(Vec<String>, bool)> {
    let store = manager.store.clone();
    let all = load(&store)?;
    if all.is_empty() {
        return Ok((Vec::new(), false));
    }
    let mut read = HashMap::new();
    for s in all {
        if let (State::Active, When::Ci { commit, .. }) = (s.state, &s.when)
            && let Some(state) = checks(&store, &s.cwd, commit).await
        {
            read.insert(s.id, state);
        }
    }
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
        let outcome = manager
            .scheduled(start.request, linked)
            .await
            .map(|s| s.run);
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
/// with nothing to do it ends at once and, once no agent work is scheduled, stops
/// its timer.
pub async fn tick(manager: Arc<Manager>) -> Result<()> {
    let wake = manager.store.schedules().join("wake");
    let Some(turn) = manager.store.lock("schedules/tick.lock")? else {
        // Coalesce wake-ups. This empty file never authorizes work; a missed
        // hint costs at most the usual interval. The book alone decides.
        let _ = fs::File::create_new(&wake);
        return Ok(());
    };
    let mut own: Vec<String> = Vec::new();
    loop {
        let _ = fs::remove_file(&wake);
        own.extend(pass(&manager, true).await?.0);
        own.retain(|id| manager.get(id).is_ok_and(|r| r.status.is_live()));
        if own.is_empty() {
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
        let (tx, mut rx) = mpsc::channel::<()>(own.len());
        let waits: Vec<_> = own
            .iter()
            .map(|id| {
                let (manager, id, tx) = (manager.clone(), id.clone(), tx.clone());
                tokio::spawn(async move {
                    let _ = manager.wait(&id).await;
                    let _ = tx.send(()).await;
                })
            })
            .collect();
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
            _ = rx.recv() => (),
            () = notified => (),
            () = tokio::time::sleep(Duration::from_secs(PASS)) => (),
        }
        waits.iter().for_each(tokio::task::JoinHandle::abort);
    }
    settled(&manager.store);
    Ok(())
}

/// Whether agent work is due that this process should hand to a tick.
fn agent_due(all: &mut [Schedule], seen: &Seen) -> bool {
    all.iter_mut()
        .any(|s| s.state == State::Active && s.agent() && due(s, seen).is_some())
}

/// Starts `oms-v2 schedule tick` apart from this process, where no timer does:
/// in a process group of its own, which Pi's end does not reach.
pub(crate) fn hand_over() -> std::io::Result<()> {
    let exe = program().ok_or_else(|| std::io::Error::other("cannot locate oms-v2"))?;
    let mut tick = tokio::process::Command::new(exe);
    tick.args(["schedule", "tick"])
        .env_clear()
        .envs(billing::unit_env(process::own_env().into_iter()));
    tick.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = tick.spawn()?;
    tokio::spawn(async move { child.wait().await });
    Ok(())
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
                    // Relative times are resolved again on a later RPC. Compare
                    // the interval, not the new clock reading or the next fire.
                    && match (&s.when, &plan.when) {
                        (When::At { at: a }, When::At { at: b }) => {
                            a == b || a.checked_sub(s.created_at) == b.checked_sub(plan.created_at)
                        }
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
    loop {
        let ready = matches!(pass(&manager, false).await, Ok((_, true)));
        let here = lock(&client.inbox).place.clone();
        if place != here {
            delivery = None;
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
        let book = load(&store);
        let readable = book.is_ok();
        let all = book.unwrap_or_default();
        let now = crate::now();
        // Arms the timer again after a logout, a stop by hand, or a tick that stopped
        // it as work came; where it cannot, hands what is due to a tick.
        let work = all.iter().any(|s| s.state == State::Active && s.agent());
        let kept = store.clone();
        if work
            && blocking(move || Ok(arm(&kept)))
                .await
                .ok()
                .flatten()
                .is_some()
            && ready
            && let Err(e) = hand_over()
        {
            eprintln!("oms: could not start schedule tick: {e}");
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
                        earlier: false, // Kept on the wire for older clients.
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

/// The transient systemd timer of this state directory, as systemd says now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Timer {
    pub unit: String,
    pub armed: bool,
    /// Why agent work waits for an open Pi, when it does.
    pub note: Option<String>,
}

/// A name for the timer of this state directory, the same with every build.
fn unit(store: &Store) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in store.schedules().as_os_str().as_encoded_bytes() {
        hash = (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
    }
    format!("oms-v2-schedule-{hash:08x}")
}

fn systemctl(args: &[&str]) -> bool {
    let mut cmd = Command::new("systemctl");
    cmd.arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.status().is_ok_and(|s| s.success())
}

/// Whether the timer runs now. A logout, a reboot or a stop by hand ends it.
pub fn armed(store: &Store) -> bool {
    systemctl(&["is-active", "--quiet", &format!("{}.timer", unit(store))])
}

pub fn timer(store: &Store) -> Timer {
    let (unit, armed) = (unit(store), armed(store));
    let note = (!armed)
        .then(|| "no systemd user timer runs; agent schedules fire only while a Pi is open".into());
    Timer { unit, armed, note }
}

/// This program, as installed: one replaced since it started is named anew.
fn program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = exe.to_string_lossy();
    Some(
        name.strip_suffix(" (deleted)")
            .map_or(exe.clone(), PathBuf::from),
    )
}

/// Makes sure the timer that runs `oms-v2 schedule tick` runs, while agent work is
/// scheduled. It is no installed unit: systemd forgets it at a reboot, and at logout
/// unless the user lingers; the next core arms it again. Blocks for a moment.
/// Returns why it could not.
pub fn arm(store: &Store) -> Option<String> {
    let unit = unit(store);
    if armed(store) {
        return None;
    }
    let exe = program()?;
    let mut env = billing::unit_env(process::own_env().into_iter());
    // Proxy URLs can contain credentials. Unlike a direct handover, systemd
    // retains the values of --setenv names in the transient unit.
    env.retain(|(name, _)| !name.ends_with("_PROXY") && !name.ends_with("_proxy"));
    let start = || {
        let mut run = Command::new("systemd-run");
        run.env_clear().envs(env.iter().cloned());
        run.args(["--user", &format!("--unit={unit}"), "--collect", "--quiet"]);
        run.args([
            "--on-active=30s",
            "--on-unit-inactive=30s",
            "--timer-property=AccuracySec=5s",
        ]);
        // The values stay in this process's environment, not on a command line.
        for (name, _) in &env {
            run.arg(format!("--setenv={name}"));
        }
        run.arg("--").arg(&exe).args(["schedule", "tick"]);
        run.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
    };
    let mut out = start();
    if !out.as_ref().is_ok_and(|o| o.status.success()) {
        // What an earlier one left behind holds the name.
        systemctl(&[
            "reset-failed",
            &format!("{unit}.timer"),
            &format!("{unit}.service"),
        ]);
        out = start();
    }
    match out {
        Ok(o) if o.status.success() => None,
        Ok(o) => {
            let said = String::from_utf8_lossy(&o.stderr);
            Some(scrub::head(&scrub::redact(said.trim()), 300).to_string())
        }
        Err(e) => Some(format!("systemd-run: {e}")),
    }
}

fn agent_work(store: &Store) -> bool {
    load(store).is_ok_and(|all| all.iter().any(|s| s.state == State::Active && s.agent()))
}

/// Stops the timer once no agent work is scheduled, under the book's lock, so that
/// none is added meanwhile; a core arms it again for work added after.
pub fn settled(store: &Store) {
    let Ok(_held) = store.hold("schedules/lock", "the schedules are busy") else {
        return;
    };
    if !agent_work(store) && armed(store) {
        systemctl(&["stop", &format!("{}.timer", unit(store))]);
    }
}

/// Arms the timer while agent work is scheduled.
pub fn rearm(store: &Store) {
    if agent_work(store) {
        arm(store);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// New York's rules of 2026: EDT from 8 March 07:00 UTC to 1 November 06:00 UTC.
    fn new_york(t: i64) -> Result<i64> {
        Ok(if (1_772_953_200..1_793_512_800).contains(&t) {
            -4 * 3600
        } else {
            -5 * 3600
        })
    }
    fn utc(text: &str) -> i64 {
        moment(text, &|_| Ok(0)).unwrap()
    }
    fn nobody(_: &str) -> Option<Going> {
        None
    }

    fn schedule(add: Add, now: i64) -> Schedule {
        let add = Add {
            cwd: std::env::temp_dir().display().to_string(),
            ..add
        };
        let mut s = plan(add, Facts::default(), now, &new_york).unwrap();
        s.approved = true;
        s
    }

    fn look(all: &mut Vec<Schedule>, now: i64, run: &dyn Fn(&str) -> Option<Going>) -> Vec<Start> {
        let checks = HashMap::new();
        claim(
            all,
            &Seen {
                now,
                agents: true,
                run,
                checks: &checks,
                offset: &new_york,
            },
        )
    }

    #[test]
    fn a_daily_time_is_local_across_a_change_of_clocks_and_fires_once_on_each_date() {
        let at = |t: &str| daily("09:00", &[], utc(t), &new_york).unwrap();
        // 09:00 EST is 14:00 UTC, 09:00 EDT 13:00 UTC.
        assert_eq!(at("2026-03-07T12:00Z"), utc("2026-03-07T14:00Z"));
        assert_eq!(at("2026-03-07T14:00:05Z"), utc("2026-03-08T13:00Z"));
        // On the day the clock repeats 01:00-02:00, 01:30 comes once.
        let first = daily("01:30", &[], utc("2026-11-01T04:00Z"), &new_york).unwrap();
        assert_eq!(first, utc("2026-11-01T05:30Z"));
        let next = daily("01:30", &[], first + 5, &new_york).unwrap();
        assert_eq!(next, utc("2026-11-02T06:30Z"));
        // A time the clock skips comes an hour later.
        let skipped = daily("02:30", &[], utc("2026-03-08T05:00Z"), &new_york).unwrap();
        assert_eq!(skipped, utc("2026-03-08T07:30Z"));
        // Only on the days asked for: 7 March 2026 is a Saturday.
        let monday = daily("09:00", &[Day::Mon], utc("2026-03-07T12:00Z"), &new_york).unwrap();
        assert_eq!(monday, utc("2026-03-09T13:00Z"));
        assert_eq!(
            moment("2026-07-01T09:00", &new_york).unwrap(),
            utc("2026-07-01T13:00Z")
        );
        assert_eq!(
            moment("2026-07-01T09:00+09:00", &new_york).unwrap(),
            utc("2026-07-01T00:00Z")
        );
        assert!(moment("tomorrow", &new_york).is_err());
    }

    #[test]
    fn the_local_clock_is_read_from_date_with_a_posix_zone() {
        let read = |t: i64| {
            let out = Command::new("date")
                .env("TZ", "EST5EDT,M3.2.0,M11.1.0")
                .args(["-d", &format!("@{t}"), "+%z"])
                .output();
            let text = String::from_utf8(out.unwrap().stdout).unwrap();
            let sign = if text.starts_with('-') { -1 } else { 1 };
            sign * (text[1..3].parse::<i64>().unwrap() * 3600
                + text[3..5].parse::<i64>().unwrap() * 60)
        };
        for t in [
            utc("2026-03-07T12:00Z"),
            utc("2026-07-01T12:00Z"),
            utc("2026-11-01T05:30Z"),
            utc("2026-11-01T06:30Z"),
        ] {
            assert_eq!(read(t), new_york(t).unwrap(), "at {t}");
        }
        assert!(local_offset(0).is_ok());
    }

    #[test]
    fn each_due_time_fires_once_and_a_missed_one_once_late() {
        let now = utc("2026-07-01T12:00Z");
        let mut all = vec![schedule(
            Add {
                every_minutes: Some(60),
                remind: Some("look".into()),
                ..Add::default()
            },
            now,
        )];
        assert!(look(&mut all, now, &nobody).is_empty());
        assert_eq!(all[0].history.len(), 0);
        // Asleep for five hours: one fire, late, and the next one ahead, not a backlog.
        let later = now + 5 * 3600 + 120;
        look(&mut all, later, &nobody);
        look(&mut all, later, &nobody);
        let s = &all[0];
        assert_eq!((s.history.len(), s.fires, s.pending.len()), (1, 1, 1));
        assert_eq!(s.history[0].due, now + 3600);
        assert_eq!(s.history[0].late_secs, later - now - 3600);
        assert_eq!(s.next_due, Some(now + 6 * 3600));
        assert!(quiet(&all, later));
        assert!(!quiet(&all, now + 6 * 3600));
    }

    #[test]
    fn immediate_approval_is_single_use_even_after_expiry_and_pruning() {
        let root = std::env::temp_dir().join(format!("oms-v2-approve-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let client = Client::default();
        let plan = schedule(
            Add {
                session: Some("one".into()),
                in_minutes: Some(0),
                task: Some("once".into()),
                ..Add::default()
            },
            crate::now(),
        );
        let given = client.preview(&plan.id, "shown").unwrap();
        let confirm = || client.confirm(&store, plan.clone(), &given, "shown");
        *lock(&client.previews).get_mut(&given).unwrap() -= Duration::from_secs(601);
        assert!(confirm().is_err());
        assert!(load(&store).unwrap().is_empty());
        client.preview(&plan.id, "shown").unwrap();
        std::thread::scope(|scope| {
            let other = scope.spawn(confirm);
            let here = confirm();
            assert!(other.join().unwrap().is_ok() || here.is_ok());
        });
        assert_eq!(load(&store).unwrap().len(), 1);
        assert_eq!(confirm().unwrap().id, plan.id);
        change(&store, |all| {
            all.clear();
            Ok(())
        })
        .unwrap();
        assert!(confirm().is_err());
        assert!(load(&store).unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn two_cores_then_a_restart_never_replay_a_claimed_due_time() {
        let root = std::env::temp_dir().join(format!("oms-v2-claim-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let now = utc("2026-07-01T12:00Z");
        let work = schedule(
            Add {
                cwd: root.display().to_string(),
                every_minutes: Some(10),
                task: Some("check CI".into()),
                ..Add::default()
            },
            now,
        );
        add(&Store::open(&root).unwrap(), work, true).unwrap();
        let due = now + 600;
        let tick = |at| {
            change(&Store::open(&root).unwrap(), |all| {
                Ok(look(all, at, &nobody))
            })
            .unwrap()
        };
        let gate = std::sync::Barrier::new(2);
        let race = || {
            gate.wait();
            tick(due)
        };
        std::thread::scope(|scope| {
            let other = scope.spawn(race);
            assert_eq!(race().len() + other.join().unwrap().len(), 1);
        });
        // The winner died between saving its claim and attaching a run.
        assert!(tick(due + 1).is_empty());
        assert!(tick(due + 600).is_empty());
        assert!(tick(due + LOST + 1).is_empty());
        let next = tick(due + 1200);
        assert_eq!((next.len(), next[0].due), (1, due + 1200));
        let book = load(&Store::open(&root).unwrap()).unwrap();
        let history: Vec<_> = book[0].history.iter().map(|f| f.outcome).collect();
        assert_eq!(
            history,
            [Outcome::Lost, Outcome::Skipped, Outcome::Starting]
        );
        assert!(book[0].pending.contains(&due));
        fs::remove_dir_all(root).unwrap();
    }

    fn recovering(_: &str) -> Option<Going> {
        Some(Going {
            status: RunStatus::Interrupted,
            live: false,
            why: None,
            orphan: true,
        })
    }

    #[test]
    fn agent_work_is_claimed_once_and_skipped_for_as_long_as_its_run_goes() {
        let now = utc("2026-07-01T12:00Z");
        let add = Add {
            every_minutes: Some(10),
            task: Some("check CI".into()),
            ..Add::default()
        };
        let mut all = vec![schedule(add, now)];
        assert_eq!(
            all[0].until,
            Some(now + DEFAULT_END),
            "recurring agent work ends in a week"
        );
        let checks = HashMap::new();
        let only_reminders = Seen {
            now: now + 600,
            agents: false,
            run: &nobody,
            checks: &checks,
            offset: &new_york,
        };
        assert!(
            claim(&mut all, &only_reminders).is_empty(),
            "a core leaves agent work to the tick"
        );
        let starts = look(&mut all, now + 600, &nobody);
        assert_eq!((starts.len(), starts[0].request.paid.is_none()), (1, true));
        assert_eq!(starts[0].request.task, "check CI");
        assert!(
            look(&mut all, now + 600, &nobody).is_empty(),
            "claimed once"
        );
        let s = &mut all[0];
        s.history[0].outcome = Outcome::Started;
        s.history[0].run = Some("r1".into());
        let going = |_: &str| {
            Some(Going {
                status: RunStatus::Running,
                live: true,
                why: None,
                orphan: false,
            })
        };
        // However long it goes, no second one starts, and the skips are one entry.
        for n in 2..60 {
            assert!(look(&mut all, now + n * 600, &going).is_empty(), "look {n}");
        }
        let skips = &all[0].history[1];
        assert_eq!(
            (all[0].history.len(), skips.outcome, skips.count),
            (2, Outcome::Skipped, 58)
        );
        // Losing the owner is not permission to overlap its unfinished run.
        let mut pending = all.clone();
        assert!(
            look(&mut pending, now + 60 * 600, &recovering).is_empty(),
            "overlap during recovery"
        );
        assert_eq!((pending[0].fires, pending[0].history[1].count), (1, 59));
        let ended = |_: &str| {
            Some(Going {
                status: RunStatus::Succeeded,
                live: false,
                why: None,
                orphan: false,
            })
        };
        assert_eq!(look(&mut pending, now + 61 * 600, &ended).len(), 1);
        assert_eq!(look(&mut all, now + 60 * 600, &ended).len(), 1);
        let s = &all[0];
        assert_eq!(
            (s.history[0].outcome, s.history[0].status),
            (Outcome::Ended, Some(RunStatus::Succeeded))
        );
        assert_eq!(s.pending, vec![now + 600]);
        // Stored without the user's yes, it never starts.
        all[0].approved = false;
        assert!(look(&mut all, now + 70 * 600, &ended).is_empty());
        assert_eq!(all[0].state, State::Failed);
    }

    #[test]
    fn approval_events_and_expiry() {
        let now = utc("2026-07-01T12:00Z");
        let once = schedule(
            Add {
                in_minutes: Some(5),
                remind: Some("look".into()),
                ..Add::default()
            },
            now,
        );
        assert!(!once.needs_approval());
        let again = schedule(
            Add {
                daily: Some("9:00".into()),
                remind: Some("look".into()),
                ..Add::default()
            },
            now,
        );
        assert!(again.needs_approval());
        assert_eq!(again.until, None);
        let after = Add {
            after_run: Some("r1".into()),
            remind: Some("look".into()),
            ..Add::default()
        };
        let mut all = vec![schedule(after, now)];
        assert_eq!(
            all[0].until,
            Some(now + DEFAULT_END),
            "a condition ends too"
        );
        let going = |_: &str| {
            Some(Going {
                status: RunStatus::Running,
                live: true,
                why: None,
                orphan: false,
            })
        };
        look(&mut all, now + 60, &going);
        assert_eq!(all[0].fires, 0);
        let ended = |_: &str| {
            Some(Going {
                status: RunStatus::Failed,
                live: false,
                why: None,
                orphan: false,
            })
        };
        let event = schedule(
            Add {
                after_run: Some("r1".into()),
                task: Some("check the result".into()),
                ..Add::default()
            },
            now,
        );
        let mut events = [event];
        let mut seen = Seen {
            now,
            agents: false,
            run: &going,
            checks: &HashMap::new(),
            offset: &new_york,
        };
        assert!(
            !agent_due(&mut events, &seen),
            "a live run needs no detached tick"
        );
        // The owner is gone, but its worker may still be writing. Wait for
        // recovery to say how it ended before either kind of follow-up.
        seen.run = &recovering;
        assert!(
            !agent_due(&mut events, &seen),
            "owner loss is not a terminal event"
        );
        look(&mut all, now + 90, &recovering);
        assert_eq!((all[0].fires, all[0].state), (0, State::Active));
        seen.run = &ended;
        assert!(agent_due(&mut events, &seen));
        assert_eq!(events[0].fires, 0, "only the tick can start the work");
        look(&mut all, now + 120, &ended);
        assert_eq!((all[0].fires, all[0].state), (1, State::Done));
        let key = format!(
            "{}{}",
            "sk-ant-api03-", "abcdefghijklmnopqrstuvwxyz0123456789"
        );
        let secret = Add {
            in_minutes: Some(5),
            remind: Some(format!("token {key}")),
            ..Add::default()
        };
        let add = Add {
            cwd: std::env::temp_dir().display().to_string(),
            ..secret
        };
        assert!(plan(add, Facts::default(), now, &new_york).is_err());
        let mut all = vec![schedule(
            Add {
                every_minutes: Some(5),
                remind: Some("x".into()),
                until: Some(Moment::Epoch(now + 400)),
                ..Add::default()
            },
            now,
        )];
        look(&mut all, now + 400, &nobody);
        assert_eq!(all[0].state, State::Expired);
        all[0].ended_at = Some(now - KEEP - 1);
        all[0].pending.clear();
        look(&mut all, now, &nobody);
        assert!(all.is_empty(), "an old ended schedule goes");
    }

    #[test]
    fn ended_schedules_go_with_their_directory_and_past_the_newest_hundred() {
        let now = utc("2026-07-01T12:00Z");
        let add = || Add {
            in_minutes: Some(5),
            remind: Some("x".into()),
            ..Add::default()
        };
        let mut all: Vec<Schedule> = (0..105)
            .map(|i| {
                let mut s = schedule(add(), now);
                s.end(State::Cancelled, "test", now - 1000 + i as i64);
                s
            })
            .collect();
        let mut gone = schedule(add(), now);
        gone.cwd = "/nonexistent/oms-test-dir".into();
        gone.end(State::Cancelled, "test", now - 10);
        all.push(gone);
        let mut stays = schedule(add(), now);
        stays.cwd = "/nonexistent/oms-test-dir".into();
        stays.end(State::Cancelled, "test", now - 2000);
        stays
            .history
            .push(Fire::new(now - 5, now - 5, Outcome::Started, None));
        all.push(stays);
        look(&mut all, now, &nobody);
        let there = all
            .iter()
            .filter(|s| s.cwd == "/nonexistent/oms-test-dir")
            .collect::<Vec<_>>();
        assert_eq!(
            (there.len(), there[0].ended_at),
            (1, Some(now - 2000)),
            "the one whose directory is gone goes; the one whose run may go on stays"
        );
        let smallest = all
            .iter()
            .filter(|s| s.cwd != "/nonexistent/oms-test-dir")
            .filter_map(|s| s.ended_at)
            .min()
            .unwrap();
        assert_eq!(smallest, now - 1000 + 5);
        assert_eq!(all.len(), 101);
    }
}
