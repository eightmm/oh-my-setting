//! Work the user asked for later: at a time, again and again, or when something
//! happens. Every schedule is in one file, changed under one lock, so each due
//! time fires once, whoever looks first. The core of an open Pi looks while it
//! runs; agent work is started only by `oms-v2 schedule tick`, which a transient
//! systemd user timer runs, or the core starts apart from itself where there is
//! no systemd: that work goes on when Pi quits. A fire starts work only through
//! `agent.run`'s own path, with its checks and never paid. What an event said
//! is never part of that work.
use crate::{
    billing,
    github::{self, CheckState},
    process,
    runs::{Manager, Notice},
    scrub,
    store::{Store, private_dir, write_atomic},
    types::{Action, Failure, FailureKind, ProcessId, Result, RunRecord, RunRequest, RunStatus},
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
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, Weekday};
use tokio::sync::{Notify, mpsc};

const SCHEMA: u32 = 1;
/// Schedules that have not ended, at most.
const MOST: usize = 50;
const HISTORY: usize = 50;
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
/// A plan's reset further away than this is no reason to wait; nor is a fourth wait.
const LONGEST_WAIT: i64 = 86_400;
const WAITS: u32 = 3;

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
    fn of(day: Weekday) -> Self {
        match day {
            Weekday::Monday => Self::Mon,
            Weekday::Tuesday => Self::Tue,
            Weekday::Wednesday => Self::Wed,
            Weekday::Thursday => Self::Thu,
            Weekday::Friday => Self::Fri,
            Weekday::Saturday => Self::Sat,
            Weekday::Sunday => Self::Sun,
        }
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
    /// When this login's plan resets, as its last reading said.
    QuotaReset {
        provider: String,
        at: i64,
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
            Self::At { at } | Self::QuotaReset { at, .. } => (*at > t).then_some(*at),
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
    let t = text.trim();
    let (day, rest) = t.split_at_checked(10).ok_or_else(bad)?;
    let rest = rest.strip_prefix(['T', 't', ' ']).ok_or_else(bad)?;
    let (hms, zone) = rest.split_at(rest.find(['Z', 'z', '+', '-']).unwrap_or(rest.len()));
    let number = |s: &str| s.parse::<u32>().map_err(|_| bad());
    let ymd: Vec<_> = day.split('-').map(number).collect::<Result<_>>()?;
    let hms: Vec<_> = hms.split(':').map(number).collect::<Result<_>>()?;
    let ([y, mo, d], [h, mi, rest @ ..]) = (&ymd[..], &hms[..]) else {
        return Err(bad());
    };
    let s = match rest {
        [] => 0,
        [s] => *s,
        _ => return Err(bad()),
    };
    let month = Month::try_from(*mo as u8).map_err(|_| bad())?;
    let date = Date::from_calendar_date(*y as i32, month, *d as u8).map_err(|_| bad())?;
    let time = Time::from_hms(*h as u8, *mi as u8, s as u8).map_err(|_| bad())?;
    let wall = PrimitiveDateTime::new(date, time)
        .assume_utc()
        .unix_timestamp();
    match zone {
        "" => local(wall, offset),
        "Z" | "z" => Ok(wall),
        z => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let digits = z[1..].replace(':', "");
            let (zh, zm) = digits.split_at_checked(2).ok_or_else(bad)?;
            let (zh, zm) = (number(zh)? as i64, number(zm)? as i64);
            if digits.len() != 4 || zh > 23 || zm > 59 {
                return Err(bad());
            }
            Ok(wall - sign * (zh * 3600 + zm * 60))
        }
    }
}

/// Asks `date` rather than a time zone database of our own; GNU and BSD spell it apart.
pub fn local_offset(t: i64) -> Result<i64> {
    let (at, plain) = (format!("@{t}"), t.to_string());
    for args in [["-d", &at, "+%z"], ["-r", &plain, "+%z"]] {
        let out = Command::new("date")
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let Some(out) = out.ok().filter(|o| o.status.success()) else {
            continue;
        };
        let text = String::from_utf8_lossy(&out.stdout);
        let (sign, digits) = match text.trim().split_at_checked(1) {
            Some(("-", digits)) => (-1, digits),
            Some(("+", digits)) => (1, digits),
            _ => continue,
        };
        if digits.len() == 4
            && let (Ok(h), Ok(m)) = (digits[..2].parse::<i64>(), digits[2..].parse::<i64>())
        {
            return Ok(sign * (h * 3600 + m * 60));
        }
    }
    Err(Failure::invalid(
        "the local time zone cannot be read: `date` answered neither way",
    ))
}

/// A moment as the local clock shows it, `MM-DD HH:MM`.
pub fn local_clock(t: i64) -> String {
    let wall = OffsetDateTime::from_unix_timestamp(t + local_offset(t).unwrap_or(0));
    let wall = wall.unwrap_or(OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:02}-{:02} {:02}:{:02}",
        u8::from(wall.month()),
        wall.day(),
        wall.hour(),
        wall.minute()
    )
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
    /// Every allowed plan was used up: it fires again at the reset.
    Waiting,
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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub schema: u32,
    pub id: String,
    /// The session that set it, which hears of its fires.
    pub session: Option<String>,
    pub cwd: String,
    /// The user's words for it.
    pub text: String,
    pub when: When,
    #[serde(rename = "do")]
    pub action: Do,
    pub until: Option<i64>,
    pub max_fires: Option<u32>,
    /// The user said yes to it in a dialog.
    pub approved: bool,
    pub state: State,
    pub why: Option<String>,
    pub created_at: i64,
    pub ended_at: Option<i64>,
    pub next_due: Option<i64>,
    /// Set while it waits for a plan's reset.
    pub wait_until: Option<i64>,
    pub waits: u32,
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
        self.wait_until = None;
    }
    fn tell(&mut self, due: i64) {
        if !self.pending.contains(&due) {
            self.pending.push(due);
        }
        let over = self.pending.len().saturating_sub(PENDING);
        self.pending.drain(..over);
    }
    fn record(&mut self, fire: Fire) {
        self.history.push(fire);
        let over = self.history.len().saturating_sub(HISTORY);
        self.history.drain(..over);
        self.pending
            .retain(|due| self.history.iter().any(|f| f.due == *due));
    }
    /// When it is next due by the clock, a wait for a plan included.
    fn due_by_clock(&self) -> Option<i64> {
        self.wait_until.or(self.next_due)
    }
    fn open(&self) -> bool {
        self.history
            .iter()
            .any(|f| matches!(f.outcome, Outcome::Starting | Outcome::Started))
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
    let mut turn = None;
    for _ in 0..250 {
        turn = store.lock("schedules/lock")?;
        if turn.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _turn = turn.ok_or_else(|| Failure::invalid("another process holds the schedules"))?;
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
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Add {
    pub session: Option<String>,
    pub cwd: String,
    pub text: Option<String>,
    pub at: Option<String>,
    pub in_minutes: Option<u64>,
    pub every_minutes: Option<u64>,
    pub daily: Option<String>,
    #[serde(default)]
    pub days: Vec<Day>,
    pub after_run: Option<String>,
    pub ci: Option<CiOn>,
    pub quota_reset: Option<String>,
    pub until: Option<Moment>,
    pub max_fires: Option<u32>,
    pub remind: Option<String>,
    pub action: Option<Action>,
    pub task: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Set by the client only from the user's yes in a dialog.
    #[serde(default)]
    pub approved: bool,
    /// Returns the schedule as it would be stored, which the dialog shows.
    #[serde(default)]
    pub dry_run: bool,
}

/// What only the caller can find out: the commit checked out, and a plan's reset.
#[derive(Default)]
pub struct Facts {
    pub commit: Option<String>,
    pub reset: Option<i64>,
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
        add.quota_reset.is_some(),
    ];
    if given.iter().filter(|g| **g).count() != 1 {
        return Err(Failure::invalid(
            "say when with exactly one of at, in_minutes, every_minutes, daily, after_run, ci or quota_reset",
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
        if !(1..=400 * 1440).contains(&m) {
            return Err(Failure::invalid("in_minutes is 1 to 576000"));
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
    } else if let Some(on) = add.ci {
        let commit = facts
            .commit
            .ok_or_else(|| Failure::invalid("no commit to follow"))?;
        When::Ci { on, commit }
    } else {
        let provider = add.quota_reset.clone().unwrap_or_default();
        let at = facts
            .reset
            .ok_or_else(|| Failure::invalid("no reset to wait for"))?;
        When::QuotaReset { provider, at }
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
    let text = match &add.text {
        Some(text) => words("text", text, 300)?,
        None => match &action {
            Do::Remind { text } | Do::Agent { task: text, .. } => {
                scrub::head(text, 120).to_string()
            }
        },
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
    if add.max_fires == Some(0) {
        return Err(Failure::invalid("max_fires is at least 1"));
    }
    let next_due = match &when {
        When::At { at } | When::QuotaReset { at, .. } => Some(*at),
        when => when.after(now, offset)?,
    };
    Ok(Schedule {
        schema: SCHEMA,
        id: new_id(),
        session: add.session,
        cwd: cwd.display().to_string(),
        text,
        when,
        action,
        until,
        max_fires: add.max_fires,
        approved: false,
        state: State::Active,
        why: None,
        created_at: now,
        ended_at: None,
        next_due,
        wait_until: None,
        waits: 0,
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
        if all
            .iter()
            .filter(|s| matches!(s.state, State::Active | State::Paused))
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
    pub session: Option<String>,
    pub cwd: Option<String>,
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
            Op::Cancel if matches!(state, State::Active | State::Paused) => {
                s.end(State::Cancelled, "cancelled", now);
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
#[derive(Clone, Copy, Debug)]
pub struct Going {
    pub status: RunStatus,
    pub live: bool,
}

/// A run's status, and whether it still goes on: one whose owner died does not,
/// though no core has settled it yet.
fn going(store: &Store, id: &str) -> Option<Going> {
    let run: RunRecord = store.load(id).ok()?;
    let dead = run.owner.as_ref().is_some_and(|o| !process::is_alive(o));
    Some(match run.status.is_live() && dead {
        true => Going {
            status: RunStatus::Interrupted,
            live: false,
        },
        false => Going {
            status: run.status,
            live: run.status.is_live(),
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
                Some(g) => (f.outcome, f.status) = (Outcome::Ended, Some(g.status)),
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
    if let Some(at) = s.wait_until {
        return (at <= now).then_some(at);
    }
    match s.when.clone() {
        When::AfterRun { run } => match (seen.run)(&run) {
            Some(g) if g.live => None,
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
            _ if on == CiOn::Done => Some(now),
            _ => {
                let note = Some("the checks passed, so there was nothing to do".into());
                s.record(Fire {
                    due: now,
                    at: now,
                    late_secs: 0,
                    outcome: Outcome::NotNeeded,
                    run: None,
                    status: None,
                    note,
                });
                s.tell(now);
                s.end(State::Done, "the checks passed", now);
                None
            }
        },
        _ => s.next_due.filter(|d| *d <= now),
    }
}

/// One look at every schedule: settles earlier fires, ends what expired and fires
/// what is due, each due time once. Agent work goes back to the caller to start.
pub fn claim(all: &mut Vec<Schedule>, seen: &Seen) -> Vec<Start> {
    let now = seen.now;
    all.retain(|s| s.ended_at.is_none_or(|t| now - t < KEEP) || !s.pending.is_empty() || s.open());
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
        let Some(due) = due(s, seen) else { continue };
        let busy = s
            .history
            .iter()
            .rev()
            .find(|f| matches!(f.outcome, Outcome::Starting | Outcome::Started));
        if let Some(busy) = busy {
            let note = Some(format!(
                "{} still went on",
                busy.run.as_deref().unwrap_or("the run before")
            ));
            s.record(Fire {
                due,
                at: now,
                late_secs: 0,
                outcome: Outcome::Skipped,
                run: None,
                status: None,
                note,
            });
            s.wait_until = None;
            match s.when.after(now, seen.offset) {
                Ok(next) => s.next_due = next,
                Err(e) => s.end(State::Failed, e.message, now),
            }
            continue;
        }
        s.fires += 1;
        s.wait_until = None;
        let late_secs = if now - due > LATE { now - due } else { 0 };
        let mut fire = Fire {
            due,
            at: now,
            late_secs,
            outcome: Outcome::Reminded,
            run: None,
            status: None,
            note: None,
        };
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
                        base: None,
                        accounts: Vec::new(),
                        paid: None,
                        standing: None,
                        main_provider: None,
                        session: s.session.clone(),
                    },
                });
            }
        }
        s.record(fire);
        match s.when.after(now, seen.offset) {
            Ok(next) => s.next_due = next,
            Err(e) => s.end(State::Failed, e.message, now),
        }
        if s.state == State::Active {
            if s.max_fires.is_some_and(|most| s.fires >= most) {
                s.end(State::Done, "it fired as often as asked", now);
            } else if !s.when.recurring() {
                s.end(State::Done, "it fired", now);
            }
        }
    }
    starts
}

/// Records how starting a claimed fire went. A used-up plan holds it until the
/// reset, a few times at most; it never spends instead.
pub fn started(
    store: &Store,
    id: &str,
    due: i64,
    outcome: Result<RunRecord>,
    now: i64,
) -> Result<()> {
    change(store, |all| {
        let Some(s) = all.iter_mut().find(|s| s.id == id) else {
            return Ok(());
        };
        let Some(at) = s
            .history
            .iter()
            .rposition(|f| f.due == due && f.outcome == Outcome::Starting)
        else {
            return Ok(());
        };
        let f = &mut s.history[at];
        match outcome {
            Ok(run) => {
                (f.outcome, f.run, f.status) = (Outcome::Started, Some(run.id), Some(run.status))
            }
            Err(e) => {
                let reset = e.resets_at.filter(|r| *r > now && *r - now <= LONGEST_WAIT);
                let used_up = matches!(
                    e.kind,
                    FailureKind::QuotaExhausted | FailureKind::RateLimited
                );
                if let (true, Some(reset), true) = (used_up, reset, s.waits < WAITS) {
                    let note =
                        "every allowed plan was used up; it fires again when the plan resets";
                    (f.outcome, f.note) = (Outcome::Waiting, Some(note.into()));
                    s.waits += 1;
                    s.fires = s.fires.saturating_sub(1);
                    if s.state == State::Done {
                        (s.state, s.why, s.ended_at) = (State::Active, None, None);
                    }
                    s.wait_until = Some(reset + 5);
                } else {
                    let why = scrub::redact(&e.message);
                    (f.outcome, f.note) =
                        (Outcome::Refused, Some(scrub::head(&why, 500).to_string()));
                    s.tell(due);
                }
                return Ok(());
            }
        }
        s.waits = 0;
        Ok(())
    })
}

/// Nothing can happen now: no time has come, no event is watched, no fire is open.
pub fn quiet(all: &[Schedule], now: i64) -> bool {
    all.iter().all(|s| {
        !s.open()
            && (s.state != State::Active
                || !s.when.event()
                    && s.due_by_clock().is_none_or(|d| d > now)
                    && s.until.is_none_or(|u| u > now))
    })
}

/// When a look is next worth it, in seconds from now: at most `PASS`.
fn next_look(all: &[Schedule], now: i64) -> u64 {
    let soonest = all
        .iter()
        .filter(|s| s.state == State::Active)
        .filter_map(Schedule::due_by_clock)
        .min();
    soonest.map_or(PASS, |d| (d - now).clamp(1, PASS as i64) as u64)
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| Failure::new(FailureKind::Unknown, e.to_string()))?
}

/// The state of a commit's checks as all sessions share them, through `gh`.
async fn checks(store: &Store, cwd: &str, commit: &str) -> Option<CheckState> {
    let mut here = github::here(Path::new(cwd)).await.ok()??;
    here.commit = commit.into();
    let reading = github::status(store, &here, false).await.ok()?;
    Some(reading.value?.checks.state)
}

/// The first reset among the plans that are used up, as their last readings say.
fn earliest_reset(manager: &Manager, now: i64) -> Option<i64> {
    let ids = manager
        .ids()
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
    let resets = ids.iter().filter_map(|id| {
        let quota = manager.kept_status(id)?.quota?;
        let full = quota
            .fullest(None, now)
            .filter(|w| w.used_percent >= 100.0)?;
        full.resets_at
    });
    resets.filter(|r| *r > now).min()
}

/// One look: fires what is due, records how earlier fires went. `agents`: whether
/// this process starts agent work, which only `tick` does. Returns the runs it started.
pub async fn pass(manager: &Arc<Manager>, agents: bool) -> Result<Vec<String>> {
    let store = manager.store.clone();
    let mut read = HashMap::new();
    for s in load(&store)? {
        if let (State::Active, When::Ci { commit, .. }) = (s.state, &s.when)
            && let Some(state) = checks(&store, &s.cwd, commit).await
        {
            read.insert(s.id.clone(), state);
        }
    }
    let now = crate::now();
    let kept = store.clone();
    let starts = blocking(move || {
        let run = |id: &str| going(&kept, id);
        let seen = Seen {
            now,
            agents,
            run: &run,
            checks: &read,
            offset: &local_offset,
        };
        change(&kept, |all| Ok(claim(all, &seen)))
    })
    .await?;
    let mut ids = Vec::new();
    for start in starts {
        let outcome = match manager.start(start.request).await {
            Ok(started) => Ok(started.run),
            Err(mut e) => {
                if e.kind == FailureKind::QuotaExhausted && e.resets_at.is_none() {
                    e.resets_at = earliest_reset(manager, now);
                }
                Err(e)
            }
        };
        if let Ok(run) = &outcome {
            ids.push(run.id.clone());
        }
        let store = store.clone();
        blocking(move || started(&store, &start.id, start.due, outcome, now)).await?;
    }
    Ok(ids)
}

/// The detached look: starts the agent work that is due, and stays while that runs
/// so that its outcome is recorded, looking again meanwhile. One at a time runs;
/// with nothing to do it ends at once and, once no agent work is scheduled, stops
/// its timer.
pub async fn tick(manager: Arc<Manager>) -> Result<()> {
    let Some(_turn) = manager.store.lock("schedules/tick.lock")? else {
        return Ok(());
    };
    let mut own: Vec<String> = Vec::new();
    loop {
        own.extend(pass(&manager, true).await?);
        own.retain(|id| manager.get(id).is_ok_and(|r| r.status.is_live()));
        if own.is_empty() {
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
        let _ = tokio::time::timeout(Duration::from_secs(PASS), rx.recv()).await;
        waits.iter().for_each(tokio::task::JoinHandle::abort);
    }
    settled(&manager.store);
    Ok(())
}

/// Stops the timer once no agent work is scheduled.
pub fn settled(store: &Store) {
    if load(store).is_ok_and(|all| !all.iter().any(|s| s.state == State::Active && s.agent())) {
        disarm(store);
    }
}

/// Whether agent work is due that this process should hand to a tick.
fn agent_due(all: &[Schedule], now: i64) -> bool {
    all.iter().any(|s| {
        s.state == State::Active
            && s.agent()
            && (s.when.event() || s.due_by_clock().is_some_and(|d| d <= now))
    })
}

/// Starts `oms-v2 schedule tick` apart from this process, where no timer does:
/// in a process group of its own, which Pi's end does not reach.
fn hand_over() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut tick = tokio::process::Command::new(exe);
    tick.args(["schedule", "tick"])
        .env_clear()
        .envs(billing::unit_env(process::own_env().into_iter()));
    tick.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if let Ok(mut child) = tick.spawn() {
        tokio::spawn(async move { child.wait().await });
    }
}

/// Where this core's client works, which its `schedule.*` calls say.
#[derive(Default)]
pub struct Client {
    place: Mutex<Option<(String, String)>>,
    /// Fires this core has told of, until the place changes.
    told: Mutex<HashSet<(String, i64)>>,
    wake: Notify,
}

fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Serialize, Deserialize)]
struct Open {
    owner: ProcessId,
    session: String,
}

impl Client {
    /// The session in this directory is the one this core serves now; other cores
    /// see it as open while this process lives.
    pub fn arrive(&self, store: &Store, session: &str, cwd: &str) {
        let cwd =
            fs::canonicalize(cwd).map_or_else(|_| cwd.to_string(), |p| p.display().to_string());
        let place = Some((session.to_string(), cwd));
        // Asked by a session, the look comes now.
        if *guard(&self.place) == place {
            self.wake.notify_one();
            return;
        }
        *guard(&self.place) = place;
        guard(&self.told).clear();
        if let Some(owner) = process::identify(std::process::id() as i32) {
            let dir = store.schedules().join("open");
            let open = Open {
                owner,
                session: session.into(),
            };
            if private_dir(&dir).is_ok()
                && let Ok(bytes) = serde_json::to_vec(&open)
            {
                let _ = write_atomic(&dir.join(format!("{}.json", std::process::id())), &bytes);
            }
        }
        self.wake.notify_one();
    }
}

/// The sessions some live core serves now.
fn open_sessions(store: &Store) -> HashSet<String> {
    let dir = store.schedules().join("open");
    let mut open = HashSet::new();
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let found = fs::read(entry.path())
            .ok()
            .and_then(|b| serde_json::from_slice::<Open>(&b).ok());
        match found {
            Some(o) if process::is_alive(&o.owner) => drop(open.insert(o.session)),
            _ => drop(fs::remove_file(entry.path())),
        }
    }
    open
}

/// The fires to tell a session: its own, and those of sessions in its directory
/// that no core serves any more, which say so (`earlier`).
pub fn fired(
    all: &[Schedule],
    session: &str,
    cwd: &str,
    open: &HashSet<String>,
) -> Vec<(Schedule, Fire, bool)> {
    let mut out = Vec::new();
    for s in all {
        let mine = s.session.as_deref() == Some(session);
        let left = !mine && s.cwd == cwd && s.session.as_ref().is_none_or(|x| !open.contains(x));
        if !mine && !left {
            continue;
        }
        for due in &s.pending {
            if let Some(f) = s.history.iter().rev().find(|f| f.due == *due) {
                out.push((s.clone(), f.clone(), !mine));
            }
        }
    }
    out
}

/// The core's own look while it serves: reminders and outcomes for its session,
/// agent work for a tick. It ends with the core.
pub async fn watch(manager: Arc<Manager>, client: Arc<Client>, tx: mpsc::Sender<Notice>) {
    let store = manager.store.clone();
    loop {
        let _ = pass(&manager, false).await;
        let all = load(&store).unwrap_or_default();
        let now = crate::now();
        if agent_due(&all, now) && !armed(&store) {
            hand_over();
        }
        let place = guard(&client.place).clone();
        if let Some((session, cwd)) = place {
            let open = open_sessions(&store);
            for (schedule, fire, earlier) in fired(&all, &session, &cwd, &open) {
                if guard(&client.told).insert((schedule.id.clone(), fire.due)) {
                    let schedule = Box::new(schedule);
                    let _ = tx
                        .send(Notice::Fired {
                            schedule,
                            fire,
                            earlier,
                        })
                        .await;
                }
            }
        }
        let wait = Duration::from_secs(next_look(&all, now));
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = client.wake.notified() => {}
        }
    }
}

/// The transient systemd timer of this state directory, as last armed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timer {
    pub unit: String,
    pub armed: bool,
    pub at: i64,
    /// The boot it was armed in: a reboot removes it.
    pub boot: Option<String>,
    pub note: Option<String>,
}

fn timer_file(store: &Store) -> PathBuf {
    store.schedules().join("timer.json")
}

pub fn timer(store: &Store) -> Option<Timer> {
    serde_json::from_slice(&fs::read(timer_file(store)).ok()?).ok()
}

fn boot() -> Option<String> {
    let id = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(id.trim().to_string())
}

/// Whether the timer runs now, as far as its record tells.
pub fn armed(store: &Store) -> bool {
    timer(store).is_some_and(|t| t.armed && t.boot == boot())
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

fn save_timer(store: &Store, timer: &Timer) {
    if let Ok(bytes) = serde_json::to_vec_pretty(timer) {
        let _ = write_atomic(&timer_file(store), &bytes);
    }
}

/// Makes sure the timer that runs `oms-v2 schedule tick` runs, while agent work is
/// scheduled. It is no installed unit: systemd forgets it at a reboot, and at logout
/// unless the user lingers; the next core arms it again. Blocks for a moment.
pub fn arm(store: &Store) -> Timer {
    let unit = unit(store);
    let mut timer = Timer {
        unit: unit.clone(),
        armed: false,
        at: crate::now(),
        boot: boot(),
        note: None,
    };
    if systemctl(&["is-active", "--quiet", &format!("{unit}.timer")]) {
        timer.armed = true;
    } else if let Ok(exe) = std::env::current_exe() {
        let env = billing::unit_env(process::own_env().into_iter());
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
            Ok(o) if o.status.success() => timer.armed = true,
            Ok(o) => {
                timer.note =
                    Some(scrub::head(String::from_utf8_lossy(&o.stderr).trim(), 300).to_string())
            }
            Err(e) => timer.note = Some(format!("systemd-run: {e}")),
        }
    }
    if !timer.armed {
        let why = timer.note.take().unwrap_or_default();
        timer.note = Some(format!(
            "no systemd user timer ({why}); agent schedules fire only while a Pi is open, and go on after it"
        ));
    }
    save_timer(store, &timer);
    timer
}

/// Stops the timer, once no agent work is scheduled.
pub fn disarm(store: &Store) {
    let Some(mut timer) = timer(store).filter(|t| t.armed) else {
        return;
    };
    systemctl(&["stop", &format!("{}.timer", timer.unit)]);
    (timer.armed, timer.at, timer.note) = (
        false,
        crate::now(),
        Some("no agent work is scheduled".into()),
    );
    save_timer(store, &timer);
}

/// Arms the timer if agent work is scheduled and the record does not say it runs,
/// as after a reboot.
pub fn rearm(store: &Store) {
    let wanted =
        load(store).is_ok_and(|all| all.iter().any(|s| s.state == State::Active && s.agent()));
    if wanted && !armed(store) {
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
        plan(add, Facts::default(), now, &new_york).unwrap()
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
    fn agent_work_is_claimed_once_skipped_while_its_run_goes_and_ends_with_its_limits() {
        let now = utc("2026-07-01T12:00Z");
        let add = Add {
            every_minutes: Some(10),
            task: Some("check CI".into()),
            max_fires: Some(2),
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
            })
        };
        assert!(look(&mut all, now + 1200, &going).is_empty());
        assert_eq!(all[0].history[1].outcome, Outcome::Skipped);
        let ended = |_: &str| {
            Some(Going {
                status: RunStatus::Succeeded,
                live: false,
            })
        };
        assert_eq!(look(&mut all, now + 1800, &ended).len(), 1);
        let s = &all[0];
        assert_eq!(
            (s.history[0].outcome, s.history[0].status),
            (Outcome::Ended, Some(RunStatus::Succeeded))
        );
        assert_eq!(s.pending, vec![now + 600]);
        assert_eq!(s.state, State::Done, "two fires were asked for");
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
            })
        };
        look(&mut all, now + 60, &going);
        assert_eq!(all[0].fires, 0);
        let ended = |_: &str| {
            Some(Going {
                status: RunStatus::Failed,
                live: false,
            })
        };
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
}
