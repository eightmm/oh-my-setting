//! The usage ledger outlives `keep_runs`. One line per completed run, verdict,
//! main turn, measured attempt and changed plan reading. Ids, names of logins and models, kinds, counts and times only: no task,
//! report, path, account or provider message, so nothing a secret could hide in.
pub mod request;

use crate::{
    quota::Quota,
    store::Store,
    types::{Action, FailureKind, Mode, RunRecord, RunStatus, Usage, Verdict},
};
use rustix::fs::{Mode as FileMode, OFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
};

/// A file is moved aside at this size, and the one moved aside before goes.
const MOST_BYTES: u64 = 2 << 20;
/// The longest line read back, without its LF. Every text in a row is a short name
/// or ID, so a row written here stays near 1 KiB at most.
const MOST_ROW: usize = 4 << 10;
/// How far back a summary may look; older rows are gone anyway by then, mostly.
pub const LONGEST: i64 = 90 * 86_400;
pub const WEEK: i64 = 7 * 86_400;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "row", rename_all = "snake_case")]
enum Row {
    Run(Ran),
    Turn(request::Turn),
    Remote {
        request_root: String,
        id: String,
        #[serde(flatten)]
        times: request::RemoteTimes,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allocations: Vec<request::Allocation>,
    },
    Collection {
        request_root: String,
        id: String,
        attempt: Option<i64>,
        collection_ms: u64,
    },
    Admission {
        request_root: String,
        id: String,
        number: usize,
        created: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        estimated_tokens: Option<u64>,
    },
    Attempt {
        request_root: String,
        id: String,
        number: usize,
        provider: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint_location: Option<crate::provider::Location>,
        usage: Option<Usage>,
    },
    Verdict {
        id: String,
        at: i64,
        verdict: Verdict,
    },
    /// Its patch was put in through OMS.
    Applied {
        id: String,
        at: i64,
    },
    /// It was taken out again.
    Undone {
        id: String,
        at: i64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Ran {
    // The direct reader sees the tag; the enum reader has already consumed
    // it. Track it so duplicate tags are errors in either representation.
    #[serde(default, rename = "row", skip_serializing)]
    _tag: serde::de::IgnoredAny,
    // Validate unknown values too, as the tagged reader does, without
    // buffering the known fields that account for nearly every ledger row.
    #[serde(flatten, skip_serializing)]
    _extensions: serde::de::IgnoredAny,
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    continues: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    of: Option<String>,
    /// The login's name in OMS, such as `codex-work`; never the account behind it.
    login: String,
    provider: Box<str>,
    model: Option<Box<str>>,
    /// Cost route only, when the provider didn't identify the served variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unconfirmed_selection: Option<Box<str>>,
    /// Requested reasoning level on the final route, not measured reasoning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    selected_effort: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_config: Option<String>,
    action: Action,
    mode: Mode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task_kind: Option<Box<str>>,
    status: RunStatus,
    failure: Option<FailureKind>,
    created: i64,
    started: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    budget_denied_before_start: bool,
    finished: i64,
    /// Logins tried before the one that ended it.
    fallbacks: usize,
    verified: Option<bool>,
    patch: bool,
    input_tokens: u64,
    output_tokens: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    input_incomplete: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    output_incomplete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_write_tokens: Option<u64>,
    credits: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Reading {
    login: String,
    window: String,
    used: f64,
    resets_at: Option<i64>,
    at: i64,
}

fn place(store: &Store, name: &str) -> PathBuf {
    store.usage().join(name)
}

/// Hold the same lock through rotation and append, including across Pi sessions.
fn record(store: &Store, row: &Row) -> bool {
    let Ok(_guard) = store.hold("usage-runs.lock", "is recording usage") else {
        return false;
    };
    append(&place(store, "runs.jsonl"), row)
}

fn ledger(path: &Path, flags: OFlags) -> io::Result<(fs::File, u64)> {
    let flags = flags | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = fs::File::from(rustix::fs::open(
        path,
        flags,
        FileMode::RUSR | FileMode::WUSR,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("expected a regular usage ledger"));
    }
    Ok((file, meta.len()))
}

fn append(file: &Path, row: &impl Serialize) -> bool {
    let Ok(mut line) = serde_json::to_vec(row) else {
        return false;
    };
    if line.len() > MOST_ROW {
        return false;
    }
    line.push(b'\n');
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let flags = OFlags::RDWR | OFlags::APPEND | OFlags::CREATE;
    ledger(file, flags)
        .and_then(|(mut out, mut len)| {
            if len >= MOST_BYTES {
                let archive = file.with_extension("jsonl.1");
                if file.file_name().is_some_and(|n| n == "runs.jsonl") {
                    request::before_discard(&archive)?;
                }
                fs::rename(file, archive)?;
                (out, len) = ledger(file, flags | OFlags::EXCL)?;
            }
            // Under the same lock as rotation, keep a torn final row from
            // swallowing this one. Never truncate a valid row lacking its LF.
            if len > 0 {
                let mut last = [0];
                out.read_exact_at(&mut last, len - 1)?;
                if last[0] != b'\n' {
                    out.write_all(b"\n")?;
                }
            }
            out.write_all(&line)
        })
        .is_ok()
}

impl Row {
    /// Choosing a variant by its tag makes serde buffer every field first. Most rows
    /// are runs, written with the tag in front, so read those as they are; anything
    /// else goes the general way.
    fn parse(text: &str) -> Option<Self> {
        let row = if text.starts_with(r#"{"row":"run","#) {
            Row::Run(serde_json::from_str(text).ok()?)
        } else {
            serde_json::from_str(text).ok()?
        };
        // `ran` never writes remote work: it has a separate receipt and
        // clock. An inconsistent tag cannot settle a local reservation.
        match row {
            Row::Run(r) if r.action == Action::Remote => None,
            row => Some(row),
        }
    }
}

/// The rows of both files, the older first; a line that does not parse is skipped.
fn rows<T: for<'a> Deserialize<'a>>(file: &Path, mut accept: impl FnMut(T)) {
    lines(file, |text| {
        if let Ok(row) = serde_json::from_str(text) {
            accept(row);
        }
    });
}

/// The lines of both files, the older first, read one at a time. A line that is too
/// long or not UTF-8 is skipped.
fn lines(file: &Path, mut accept: impl FnMut(&str)) -> bool {
    // Best-effort history can still use the other file, but never reuse a
    // failed read. Request budgets use pin_locked and require both reads.
    let mut complete = true;
    for path in [&file.with_extension("jsonl.1"), file] {
        complete &= match snapshot(path) {
            Ok(None) => true,
            Err(_) => false,
            Ok(Some(input)) => scan_open(input, |line| {
                if let Ok(text) = line {
                    accept(text);
                }
            })
            .is_ok(),
        };
    }
    complete
}

// Rotation renames files and appends to a new one. Pin both the inode and
// the end of this generation so a later append cannot extend this read.
fn snapshot(path: &Path) -> io::Result<Option<io::Take<fs::File>>> {
    match ledger(path, OFlags::RDONLY) {
        Ok((file, len)) => Ok(Some(file.take(len))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Errors carry only the bounded prefix. Never count it as a receipt;
// it may still identify a request whose budget cannot be recovered.
fn scan_open(
    open: io::Take<fs::File>,
    mut accept: impl FnMut(Result<&str, &[u8]>),
) -> io::Result<()> {
    let mut line = Vec::new();
    // Batch large ledger reads without reserving a full buffer for small files.
    let mut input = BufReader::with_capacity(open.limit().min(64 << 10) as usize, open);
    loop {
        line.clear();
        let mut bounded = (&mut input).take(MOST_ROW as u64 + 1);
        if bounded.read_until(b'\n', &mut line)? == 0 {
            return if input.get_ref().limit() == 0 {
                Ok(())
            } else {
                Err(io::Error::other("usage ledger shortened during read"))
            };
        }
        if line.len() > MOST_ROW && line.last() != Some(&b'\n') {
            input.skip_until(b'\n')?;
            accept(Err(&line[..MOST_ROW]));
        } else {
            accept(std::str::from_utf8(&line).map_err(|_| line.as_slice()));
        }
    }
}

/// Keep identifiers only, never a path, an address, or free text from a provider.
fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && !s.starts_with('/')
        && !s.contains("..")
        && !s.contains("://")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._/:".contains(c))
        && crate::scrub::redact(s) == s
}

/// Only a short category supplied by the caller may enter the ledger.
pub(crate) fn category(s: &str) -> bool {
    s.len() <= 32
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        && identifier(s)
}

/// The category of `oms models --try`. Its runs show what a model can do, but tiny practice
/// says nothing of how long or how well it does real work, so no route is measured by them.
pub const TRIAL: &str = "model-trial";

/// Spellings and close names of one kind of work, for matching only: the ledger
/// keeps the category as the caller wrote it.
fn family(kind: &str) -> String {
    let mut name = kind.to_ascii_lowercase();
    name.retain(|c| !matches!(c, '-' | '_'));
    match name.as_str() {
        "debugging" | "fixbug" => "bugfix".into(),
        _ => name,
    }
}

/// An agent's run that ended, by the login and provider that ran it last.
pub fn ran(store: &Store, run: &RunRecord, provider: &str) {
    let Some(finished) = run.finished_at else {
        return;
    };
    if run.status.is_live() || run.action == Action::Remote {
        return;
    }
    // Keep jobs in a request's history only. They consume no model tokens.
    if run.request_root.is_none() && (run.action == Action::Job || run.provider.is_none()) {
        return;
    }
    let usage = run.usage.clone().unwrap_or_default();
    // Only the catalog's literal window tag is allowed beyond identifier().
    let name = |m: &&str| m.len() <= 80 && identifier(m.strip_suffix("[1m]").unwrap_or(m));
    let model = run
        .served_model
        .as_deref()
        .filter(name)
        .filter(|m| crate::served::specific(m).is_some());
    let unconfirmed = run
        .model
        .as_deref()
        .filter(|selected| {
            model.is_none_or(|m| {
                selected.ends_with("[1m]")
                    && !m.ends_with("[1m]")
                    && crate::served::check(selected, m) == crate::served::Served::Same
            })
        })
        .filter(name);
    let row = Row::Run(Ran {
        _tag: serde::de::IgnoredAny,
        _extensions: serde::de::IgnoredAny,
        id: run.id.clone(),
        request_root: run.request_root.clone(),
        continues: run.continues.clone(),
        of: run.of.clone(),
        login: run.provider.clone().unwrap_or_default(),
        provider: provider.into(),
        model: model.map(Box::from),
        unconfirmed_selection: unconfirmed.map(Box::from),
        selected_effort: run
            .effort
            .as_deref()
            .filter(|s| s.len() <= 24 && identifier(s))
            .map(Box::from),
        local_config: run.local_config.clone(),
        action: run.action,
        mode: run.mode,
        task_kind: run
            .task_kind
            .as_deref()
            .filter(|s| category(s))
            .map(Box::from),
        status: run.status,
        failure: run.error.as_ref().map(|e| e.kind),
        created: run.created_at,
        started: run.started_at,
        budget_denied_before_start: run.budget_denied_before_start,
        finished,
        fallbacks: run.attempts.len(),
        verified: run.verified.as_ref().map(|v| v.passed),
        patch: run.patch.is_some(),
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        input_incomplete: usage.input_incomplete,
        output_incomplete: usage.output_incomplete,
        cached_tokens: usage.cached_read_tokens(),
        cache_write_tokens: usage.valid_write(),
        credits: usage.credits,
    });
    record(store, &row);
}

pub fn judged(store: &Store, id: &str, verdict: Verdict) {
    let row = Row::Verdict {
        id: id.into(),
        at: crate::now(),
        verdict,
    };
    record(store, &row);
}

/// When each login last ended a run well, also of runs whose records are gone.
pub fn last_success(store: &Store) -> HashMap<String, i64> {
    let mut last = HashMap::new();
    for (run, ..) in history(store, 0, |r| r.status == RunStatus::Succeeded).0 {
        let at = last.entry(run.login).or_insert(run.finished);
        *at = run.finished.max(*at);
    }
    last
}

pub fn applied(store: &Store, id: &str) {
    let row = Row::Applied {
        id: id.into(),
        at: crate::now(),
    };
    record(store, &row);
}

pub fn undone(store: &Store, id: &str) {
    let row = Row::Undone {
        id: id.into(),
        at: crate::now(),
    };
    record(store, &row);
}

/// A plan reading, as a row per window, when any window differs from the last row of
/// this login. The time of a reading that changed nothing is not kept.
pub fn read(store: &Store, login: &str, quota: &Quota) {
    if quota.kept {
        return;
    }
    let file = place(store, "quota.jsonl");
    let now: Vec<(String, f64, Option<i64>)> = quota
        .windows
        .iter()
        .filter(|w| w.cause().is_none() && identifier(&w.id))
        .map(|w| (w.id.clone(), w.used_percent, w.resets_at))
        .collect();
    if now.is_empty() {
        return;
    }
    let Ok(_guard) = store.hold("usage-quota.lock", "is recording a plan reading") else {
        return;
    };
    let said = store.recall("usage-quota", &[login]);
    let text = serde_json::to_string(&now).unwrap_or_default();
    if said.as_deref() == Some(&*text) {
        return;
    }
    for (window, used, resets_at) in now {
        let row = Reading {
            login: login.into(),
            window,
            used,
            resets_at,
            at: quota.observed_at,
        };
        if !append(&file, &row) {
            return;
        }
    }
    let _ = store.remember("usage-quota", &[login], &text);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum By {
    #[default]
    Provider,
    Login,
    Model,
    /// Exact login and full model ID, not the shared provider or vendor.
    Route,
    Action,
}

/// A share of `n`, which says how far it can be trusted.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Share {
    pub of: u32,
    pub yes: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Group {
    pub key: String,
    pub runs: u32,
    pub succeeded: u32,
    pub failed: u32,
    /// Recorded kinds only, never a provider's message. Missing is not `unknown`.
    pub failures: BTreeMap<String, u32>,
    pub cancelled: u32,
    /// Ended runs that a login after the first one ran.
    pub fell_back: u32,
    /// Seconds from start to end, of runs that started.
    pub median_secs: Option<i64>,
    pub mean_secs: Option<i64>,
    /// Seconds from asking to starting: queues, places and plan resets.
    pub mean_wait_secs: Option<i64>,
    /// Write runs whose verify command passed, of those that had one.
    pub verified: Share,
    /// Patches put in through OMS or judged accepted, even partly, of those put in or judged.
    pub adopted: Share,
    pub patches: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub input_incomplete: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub output_incomplete: bool,
    /// Runs whose provider reported no tokens, as after a timeout: unknown, not none.
    pub unmeasured: u32,
    /// Cache counts are part of input. None means no reports, not zero.
    pub cached_tokens: Option<u64>,
    /// Only input from runs with a reported read count belongs in its denominator.
    pub cache_read_input: u64,
    pub cache_write_tokens: Option<u64>,
    /// The same for writes: the rest of `input_tokens` has unknown writes, not none.
    pub cache_write_input: u64,
    pub credits: Option<f64>,
}

/// One window of one login over the period: its first and last reading.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Trend {
    pub login: String,
    pub window: String,
    pub readings: u32,
    pub first_at: i64,
    pub first_used: f64,
    pub last_at: i64,
    pub last_used: f64,
    pub resets_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pace: Option<Pace>,
}

/// Observed across the whole login. Not a debit for a run or a forecast.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Pace {
    pub since: i64,
    pub points_per_day: f64,
    pub runs_out_at_this_pace: bool,
}

#[derive(Default)]
struct Interval {
    start: i64,
    used: f64,
    samples: u32,
}

impl Interval {
    fn observe(&mut self, t: &mut Trend, at: i64, used: f64, reset: Option<i64>) {
        t.readings += 1;
        // Never join different resets, corrections, or out-of-order samples.
        if at < t.last_at {
            self.samples = 0;
            return;
        }
        if self.samples == 0 || reset != t.resets_at || used < t.last_used {
            *self = Self {
                start: at,
                used,
                samples: 1,
            };
        } else if at > t.last_at && used > t.last_used {
            self.samples += 1;
        }
        (t.last_at, t.last_used, t.resets_at) = (at, used, reset);
    }

    fn pace(&self, t: &Trend, now: i64) -> Option<Pace> {
        let reset = t.resets_at.filter(|at| *at > now)?;
        let elapsed = t.last_at.saturating_sub(self.start);
        if self.samples < 3
            || elapsed < 3600
            || now - t.last_at > 3600
            || !(0.0..t.last_used).contains(&self.used)
            || t.last_used >= 100.0
        {
            return None;
        }
        let rate = (t.last_used - self.used) / elapsed as f64;
        Some(Pace {
            since: self.start,
            points_per_day: rate * 86400.0,
            runs_out_at_this_pace: rate * (reset - t.last_at) as f64 >= 100.0 - t.last_used,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Summary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<request::Summary>,
    pub since: i64,
    pub by: By,
    /// Counted from OMS's own records of runs that ended.
    pub groups: Vec<Group>,
    /// As each provider reported its plan; a change is kept, a repeat is not.
    pub quota: Vec<Trend>,
}

/// A plan snapshot, separate from the historical trend. Only login IDs and
/// window labels go to the browser, never account details, sources or errors.
#[derive(Serialize)]
pub struct Allowance {
    login: String,
    window: String,
    last_at: i64,
    last_used: f64,
    resets_at: Option<i64>,
    valid_until: i64,
    kept: bool,
}

/// A repeated reading need not enter the ledger. Conversely, a mid-run check
/// can reach the ledger but not the shared cache. Never splice two different
/// snapshots: a missing window may have stopped applying to this login.
pub fn allowances(
    manager: &crate::runs::Manager,
    trends: &[Trend],
) -> (Vec<Allowance>, Vec<String>) {
    let now = crate::now();
    let mut plans = Vec::new();
    let mut unreported = Vec::new();
    for login in manager.cfg.logins() {
        let id = &login.id;
        let previous = trends.iter().filter(|t| t.login == *id);
        let last = previous
            .clone()
            .map(|t| t.last_at)
            .max()
            .unwrap_or_default();
        let start = plans.len();
        let mut show = |name: &str, used: f64, at: i64, reset, kept: bool| {
            if identifier(name) && used.is_finite() && used >= 0.0 && (1..=now).contains(&at) {
                plans.push(Allowance {
                    login: id.clone(),
                    window: name.into(),
                    last_at: at,
                    last_used: used,
                    resets_at: reset,
                    valid_until: crate::quota::until(at, reset),
                    kept: kept || now - at >= crate::billing::FRESH,
                });
            }
        };
        let saved = manager.saved_login(&login);
        let status = saved.as_ref().and_then(|r| r.value.as_ref());
        if status.is_some_and(|s| {
            s.id != *id
                || s.provider != login.kind.id()
                || (s.auth == crate::provider::Auth::Required && s.checked_at >= last)
        }) {
            unreported.push(login.id);
            continue;
        }
        if let Some(q) = status
            .and_then(|s| s.quota.as_ref())
            .filter(|q| q.observed_at >= last)
        {
            // A provider refusal or an unread cap is not a measurement of zero left.
            if !q.windows.iter().any(|w| w.cause().is_some()) {
                let kept = q.kept || saved.as_ref().is_some_and(|r| r.error.is_some());
                for w in &q.windows {
                    show(&w.id, w.used_percent, q.observed_at, w.resets_at, kept);
                }
            }
        } else {
            for t in previous.filter(|t| t.last_at == last) {
                show(&t.window, t.last_used, t.last_at, t.resets_at, true);
            }
        }
        if plans.len() == start {
            unreported.push(login.id);
        }
    }
    (plans, unreported)
}

// Keep each run in its original allocation. Draining the map into a route's
// history then grows a vector of pointers and labels, not another arena of runs.
type Observation = (Box<Ran>, Option<Verdict>, bool);

fn history(
    store: &Store,
    since: i64,
    mut keep: impl FnMut(&Ran) -> bool,
) -> (impl Iterator<Item = Observation>, bool) {
    let mut h = History::default();
    let complete = lines(&place(store, "runs.jsonl"), |text| {
        if !request_only(text)
            && let Some(row) = Row::parse(text)
        {
            h.add(row, since, &mut keep);
        }
    });
    (h.observations(), complete)
}

// Skip only an unambiguous top-level tag. A request ID may precede it;
// quoted, nested and other noncanonical fields still use the general reader.
fn request_only(text: &str) -> bool {
    let Some(mut fields) = text.strip_prefix('{') else {
        return false;
    };
    if let Some(rest) = fields.strip_prefix(r#""request_root":""#)
        && let Some((id, tail)) = rest.split_once(r#"","#)
        && id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        fields = tail;
    }
    let tag = fields
        .strip_prefix(r#""row":""#)
        .and_then(|s| s.split_once('"'));
    matches!(
        tag.map(|(name, _)| name),
        Some("turn" | "attempt" | "admission" | "remote" | "collection")
    )
}

#[derive(Default)]
struct History {
    // Keep allocations near each other when scanning; a correction can move a slot.
    slots: HashMap<String, usize>,
    #[allow(clippy::vec_box)] // Move pointers, not whole records, on growth and grouping.
    runs: Vec<Box<Ran>>,
    verdicts: HashMap<String, Verdict>,
    applied: HashSet<String>,
}

impl History {
    fn add(&mut self, row: Row, since: i64, keep: impl FnOnce(&Ran) -> bool) {
        match row {
            // A run settled twice, as after a recovery, counts once, as it was last.
            Row::Run(r) => {
                // Every scope check, including the time window, applies to the
                // last observation. A correction may retire an archived row.
                if r.finished >= since && r.action != Action::Job && !r.login.is_empty() && keep(&r)
                {
                    let i = *self.slots.entry(r.id.clone()).or_insert(self.runs.len());
                    if let Some(old) = self.runs.get_mut(i) {
                        **old = r;
                    } else {
                        self.runs.push(Box::new(r));
                    }
                } else if let Some(i) = self.slots.remove(&r.id) {
                    self.runs.swap_remove(i);
                    if let Some(moved) = self.runs.get(i) {
                        *self.slots.get_mut(&moved.id).unwrap() = i;
                    }
                }
            }
            Row::Turn(_)
            | Row::Remote { .. }
            | Row::Collection { .. }
            | Row::Admission { .. }
            | Row::Attempt { .. } => {}
            Row::Verdict { id, verdict, .. } => {
                self.verdicts.insert(id, verdict);
            }
            Row::Applied { id, .. } => {
                self.applied.insert(id);
            }
            Row::Undone { id, .. } => {
                self.applied.remove(&id);
            }
        }
    }

    fn observations(self) -> impl Iterator<Item = Observation> {
        self.runs.into_iter().map(move |r| {
            let judged = self.verdicts.get(&r.id).copied();
            let used = self.applied.contains(&r.id);
            (r, judged, used)
        })
    }
}

/// Measurements for an explicit dry run only. Include unsuccessful requests
/// and time spent queued or trying fallbacks. The ledger knows the final login,
/// not the cost of individual attempts or subsequent integration work.
#[derive(Default)]
struct Cost {
    elapsed: Vec<u64>,
    input: Vec<u64>,
    unsuccessful: usize,
    follow_ups: usize,
    follow_secs: u128,
    judged: Share,
    tokens: Option<Usage>,
    efforts: std::collections::BTreeMap<Box<str>, Share>,
}

impl Share {
    pub(crate) fn band(&self) -> u8 {
        if 4 * self.yes >= 3 * self.of {
            0
        } else if 2 * self.yes >= self.of {
            1
        } else {
            2
        }
    }

    /// Mean of Beta(2,2) after these judgments, so 1/1 is 60% and not 100%.
    /// No judgment is no estimate.
    pub(crate) fn posterior_percent(&self) -> Option<u8> {
        (self.of > 0).then(|| percent(u64::from(self.yes) + 2, u64::from(self.of) + 4))
    }

    /// Keep weak evidence neutral for routing. Use coarse bands rather than
    /// interpreting tiny differences between smoothed estimates as expertise.
    pub(crate) fn routing_band(&self) -> Option<u8> {
        if self.of < ENOUGH {
            return None;
        }
        self.posterior_percent().map(|pct| match pct {
            75.. => 0,
            50.. => 1,
            _ => 2,
        })
    }

    /// The weight of the judgments against the four that the prior counts for,
    /// not a probability of being right.
    pub(crate) fn confidence_percent(&self) -> u8 {
        percent(self.of.into(), u64::from(self.of) + 4)
    }

    fn count(&mut self, accepted: bool) {
        self.of += 1;
        self.yes += u32::from(accepted);
    }
}

/// Rounded half up. `part` is at most `whole`, which is not zero.
fn percent(part: u64, whole: u64) -> u8 {
    ((200 * part + whole) / (2 * whole)) as u8
}

/// The quality label of a run, if it has one: a partial or superseded judgment has
/// none. Of a run that did not succeed only one out of time has any, if what it left
/// was rejected.
fn adoption(r: &Ran, verdict: Option<Verdict>) -> Option<bool> {
    if r.unconfirmed_selection.is_some() {
        return None;
    }
    match (verdict, r.status) {
        (Some(Verdict::Accepted), RunStatus::Succeeded) => Some(true),
        (Some(Verdict::Rejected), RunStatus::Succeeded | RunStatus::TimedOut) => Some(false),
        _ => None,
    }
}

// Only the middle pair matters. For even sizes the left partition is
// unordered, so take its maximum, not its last element.
fn median(v: &mut [u64]) -> u64 {
    let n = v.len();
    let (left, middle, _) = v.select_nth_unstable(n / 2);
    if n.is_multiple_of(2) {
        middle.midpoint(*left.iter().max().unwrap())
    } else {
        *middle
    }
}

/// Nonnegative intervals from `phases` or a checked timestamp difference.
fn seconds(v: &mut [u64]) -> (Option<i64>, Option<i64>) {
    if v.is_empty() {
        return (None, None);
    }
    let mean = v.iter().map(|&s| u128::from(s)).sum::<u128>() / v.len() as u128;
    (Some(median(v) as i64), Some(mean as i64))
}

impl Cost {
    fn describe(mut self) -> String {
        let n = self.elapsed.len();
        let caution = if n < ENOUGH as usize {
            " (small sample)"
        } else {
            ""
        };
        let seconds = median(&mut self.elapsed);
        let input = match self.input.len() {
            0 => "input unknown".into(),
            count => format!(
                "median input {} tokens ({count} reported)",
                median(&mut self.input)
            ),
        };
        let mut text = format!(
            "28d: n={n}{caution}, {} unsuccessful, median wall {seconds}s, {input}",
            self.unsuccessful
        );
        if self.follow_ups > 0 {
            text.push_str(&format!(
                ", including {} follow-ups ({}s total)",
                self.follow_ups, self.follow_secs
            ));
        }
        // Include the cost of rejections. Never present a partial subtotal
        // alongside a denominator that describes a different population.
        if self.judged.of >= ENOUGH
            && self.judged.of as usize == n
            && let Some(t) = self.tokens
            && !t.input_incomplete
            && !t.output_incomplete
        {
            let show = |v: Option<u64>| v.map_or_else(|| "unknown".into(), |n| n.to_string());
            text.push_str(&format!(
                ", {}/{n} accepted; worker totals {} in ({} read, {} write), {} out",
                self.judged.yes,
                t.input_tokens,
                show(t.cached_read_tokens()),
                show(t.valid_write()),
                t.output_tokens
            ));
            if self.judged.yes > 0 {
                let accepted = u64::from(self.judged.yes);
                text.push_str(&format!(
                    "; per acceptance (rounded up) {} in, {} out",
                    t.input_tokens.div_ceil(accepted),
                    t.output_tokens.div_ceil(accepted)
                ));
            }
        }
        for (effort, share) in self.efforts.iter().filter(|(_, s)| s.of >= ENOUGH).take(6) {
            text.push_str(&format!(
                "; selected {effort}: {}/{} accepted",
                share.yes, share.of
            ));
        }
        text
    }
}

/// Login, model and, for a model on a computer of the user's, its configuration.
/// Evidence about one is none about another.
pub(crate) type RouteKey = (String, String, Option<String>);
type RouteCosts = HashMap<RouteKey, String>;

impl Ran {
    fn usage(&self) -> Usage {
        Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            input_incomplete: self.input_incomplete,
            output_incomplete: self.output_incomplete,
            cached_tokens: self.cached_tokens.unwrap_or_default(),
            cached_tokens_known: self.cached_tokens.map(|_| true),
            cache_write_tokens: self.cache_write_tokens,
            credits: self.credits,
        }
    }

    /// Wait and execution share one boundary. Neither is observable if
    /// start is missing or outside the recorded local interval.
    fn phases(&self) -> Option<(i64, i64)> {
        let start = self.started?;
        if self.created < 0 || !(self.created..=self.finished).contains(&start) {
            return None;
        }
        Some((start - self.created, self.finished - start))
    }

    fn route_model(&self) -> Option<&str> {
        self.unconfirmed_selection
            .as_deref()
            .or(self.model.as_deref())
    }
}

type Routes = HashMap<RouteKey, Vec<Observation>>;

// A scoped preview need not evict the general one. Keep two scopes within
// one route budget, never a choice, provider reading, admission or raw rows.
type Version = ((u64, u64, i64, i64), u64);
#[derive(PartialEq)]
struct PreviewKey(Action, Mode, Option<String>, [Option<Version>; 2]);

pub(crate) struct Preview {
    key: PreviewKey,
    valid: std::ops::RangeInclusive<i64>,
    scores: HashMap<RouteKey, Evidence>,
    costs: RouteCosts,
}

/// The ended runs of one action and mode in the last four weeks, for one request.
pub(crate) struct Recent {
    store: Store,
    action: Action,
    mode: Mode,
    runs: std::sync::OnceLock<(Routes, Option<std::ops::RangeInclusive<i64>>)>,
    kind: Option<String>,
    scores: std::sync::OnceLock<HashMap<RouteKey, Evidence>>,
}

impl Recent {
    pub(crate) fn new(store: &Store, action: Action, mode: Mode, kind: Option<String>) -> Self {
        Self {
            store: store.clone(),
            action,
            mode,
            runs: std::sync::OnceLock::new(),
            kind,
            scores: std::sync::OnceLock::new(),
        }
    }

    /// The ranking and its explanation use the same snapshot and task scope.
    pub(crate) fn evidence(&self) -> &HashMap<RouteKey, Evidence> {
        self.scores
            .get_or_init(|| evidence(self, self.kind.as_deref()))
    }

    fn key(&self) -> io::Result<PreviewKey> {
        let file = place(&self.store, "runs.jsonl");
        let version = |path: &Path| -> io::Result<_> {
            let Some(input) = snapshot(path)? else {
                return Ok(None);
            };
            let meta = input.get_ref().metadata()?;
            Ok(Some((crate::store::stamp(&meta), input.limit())))
        };
        Ok(PreviewKey(
            self.action,
            self.mode,
            self.kind.clone(),
            [version(&file.with_extension("jsonl.1"))?, version(&file)?],
        ))
    }

    pub(crate) async fn preview(
        mut self,
        shared: std::sync::Arc<std::sync::Mutex<Vec<Preview>>>,
    ) -> crate::types::Result<(Self, RouteCosts)> {
        crate::blocking(move || {
            let mut saved = crate::runs::lock(&shared);
            let key = self.key().ok();
            let now = crate::now();
            saved
                .retain(|p| key.as_ref().is_some_and(|k| k.3 == p.key.3) && p.valid.contains(&now));
            if let Some(hit) = saved.iter().find(|p| Some(&p.key) == key.as_ref()) {
                self.scores.get_or_init(|| hit.scores.clone());
                return Ok((self, hit.costs.clone()));
            }
            let scores = self.evidence();
            let costs = costs(&self);
            if scores.len() <= 256
                && let Some((_, Some(valid))) = self.runs.get()
                && let Some(key) = key
                && self.key().is_ok_and(|after| after == key)
            {
                if saved.len() == 2 {
                    saved.remove(0);
                }
                if saved
                    .first()
                    .is_some_and(|p| p.scores.len() + scores.len() > 256)
                {
                    saved.clear();
                }
                saved.push(Preview {
                    key,
                    valid: valid.clone(),
                    scores: scores.clone(),
                    costs: costs.clone(),
                });
            }
            drop(saved);
            // Destroy full rows here, not on the async executor.
            self.runs.take();
            Ok((self, costs))
        })
        .await
    }

    /// Reads the ledger now, away from the async threads.
    pub(crate) async fn load(self) -> crate::types::Result<Self> {
        crate::blocking(move || {
            self.routes();
            Ok(self)
        })
        .await
    }

    // Group only after corrections and retirements. Ranking, admission and
    // dry-run costs share the route normalization, not just the file read.
    fn routes(&self) -> &Routes {
        let (routes, _) = self.runs.get_or_init(|| {
            let now = crate::now();
            let mut routes = HashMap::new();
            let mut until = i64::MAX;
            let (rows, complete) = history(&self.store, now - 4 * WEEK, |r| {
                if r.action != self.action || r.mode != self.mode {
                    return false;
                }
                // With unchanged files only a time boundary can change the set.
                // Include future corrections even when they retire an older run.
                until = until.min(if r.finished > now {
                    r.finished - 1
                } else {
                    r.finished.saturating_add(4 * WEEK)
                });
                ended(r, now) && r.created >= 0 && r.created <= r.finished
            });
            for mut observation in rows {
                // The route owns these strings from here on; judgments still
                // need the run's model confirmation, not its login or config.
                let r = &mut observation.0;
                if let Some(model) = r.route_model().map(crate::served::outcome_key) {
                    let key = (std::mem::take(&mut r.login), model, r.local_config.take());
                    routes.entry(key).or_insert_with(Vec::new).push(observation);
                }
            }
            (routes, complete.then_some(now..=until))
        });
        routes
    }

    /// Admission hint only. Use whole-run reports from the same route, action
    /// and mode; never invent a tokenizer or a price for an unseen model.
    pub(crate) fn estimated_tokens(&self) -> HashMap<RouteKey, u64> {
        let mut estimates = HashMap::new();
        for (key, runs) in self.routes() {
            let (mut all, mut fresh) = (Vec::new(), Vec::new());
            for (r, ..) in runs {
                if r.input_tokens > 0
                    && !r.input_incomplete
                    && !r.output_incomplete
                    && let Some(n) = r.input_tokens.checked_add(r.output_tokens)
                {
                    all.push(n);
                    if r.status == RunStatus::Succeeded
                        && r.continues.is_none()
                        && r.fallbacks == 0
                        && self
                            .kind
                            .as_deref()
                            .is_none_or(|kind| r.task_kind.as_deref() == Some(kind))
                    {
                        fresh.push(n);
                    }
                }
            }
            if all.len() >= ENOUGH as usize {
                // Cheap failures must not drown out the cost of doing the work.
                // Never lower an existing reservation or add the two samples.
                let mut estimate = median(&mut all);
                if fresh.len() >= ENOUGH as usize && fresh.len() < all.len() {
                    estimate = estimate.max(median(&mut fresh));
                }
                estimates.insert(key.clone(), estimate);
            }
        }
        estimates
    }
}

pub(crate) fn costs(recent: &Recent) -> RouteCosts {
    let mut costs = HashMap::new();
    for (key, runs) in recent.routes() {
        let mut cost = Cost::default();
        for (r, verdict, _) in runs {
            if recent.kind.is_some() && r.task_kind.as_deref() != recent.kind.as_deref() {
                continue;
            }
            // Only compare fresh, single-route work of the requested kind.
            if recent.kind.is_some()
                && r.continues.is_none()
                && r.fallbacks == 0
                && let Some(accepted) = adoption(r, *verdict)
            {
                if let Some(level) = &r.selected_effort
                    && level.len() <= 24
                    && identifier(level)
                {
                    cost.efforts
                        .entry(level.clone())
                        .or_default()
                        .count(accepted);
                }
                if r.input_tokens > 0 {
                    cost.judged.count(accepted);
                    Usage::record(&mut cost.tokens, r.usage());
                }
            }
            let elapsed = (r.finished - r.created) as u64;
            cost.elapsed.push(elapsed);
            if r.continues.is_some() {
                cost.follow_ups += 1;
                cost.follow_secs += u128::from(elapsed);
            }
            cost.unsuccessful += usize::from(r.status != RunStatus::Succeeded);
            // Older rows used zero for an absent provider report.
            if r.input_tokens != 0 && !r.input_incomplete {
                cost.input.push(r.input_tokens);
            }
        }
        if !cost.elapsed.is_empty() {
            costs.insert(key.clone(), cost.describe());
        }
    }
    costs
}

/// Which runs of a route its evidence counts. Each includes the ones before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Scope {
    /// The requested category as written.
    Exact,
    /// Its other spellings and close names too.
    Related,
    /// Every run of this action and mode.
    #[default]
    ActionMode,
}

/// Recent process and quality observations for one route. Counts are of runs, each
/// counted once. `succeeded`, `failed`, `cancelled` and `timed_out` add up to `runs`.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct Evidence {
    pub(crate) runs: u32,
    /// Execution is observable even when the served model is not.
    pub(crate) unconfirmed_selections: u32,
    pub(crate) succeeded: u32,
    /// Neither cancelled nor out of time; an interrupted run is one of these.
    pub(crate) failed: u32,
    pub(crate) cancelled: u32,
    pub(crate) timed_out: u32,
    /// Another attempt came first. The ledger does not say whose.
    pub(crate) fell_back: u32,
    /// Its patch was put in, whatever was judged of it.
    pub(crate) applied: u32,
    /// Explicit acceptances among runs marked accepted or rejected, see `adoption`. A patch
    /// that was only applied does not count: that can be done just to test it.
    pub(crate) adopted: Share,
    pub(crate) partial: u32,
    /// Explicit partial or superseded decisions among judged successes.
    pub(crate) partial_or_replaced: Share,
    /// Of explicitly judged patches, those fully applied after a passing check. This
    /// cannot attest to CI after integration or work outside OMS.
    pub(crate) checked_and_applied: Share,
    /// `adopted` smoothed; missing without a judgment.
    pub(crate) posterior_percent: Option<u8>,
    pub(crate) confidence_percent: u8,
    pub(crate) verified: Share,
    pub(crate) median_secs: Option<i64>,
    pub(crate) mean_secs: Option<i64>,
    /// How long the worker itself took, where enough successes say so: without the wait
    /// for a place, and not where another plan was tried first.
    #[serde(skip)]
    pub(crate) usual_secs: Option<i64>,
    pub(crate) last_failure: Option<FailureKind>,
    pub(crate) last_at: i64,
    pub(crate) scope: Scope,
    /// `scope` is `exact`.
    pub(crate) exact: bool,
}

#[derive(Default)]
struct Observations {
    evidence: Evidence,
    elapsed: Vec<u64>,
    worked: Vec<u64>,
    failure_at: Option<(i64, String)>,
}

impl Observations {
    fn count(&mut self, r: &Ran, verdict: Option<Verdict>, applied: bool) {
        let e = &mut self.evidence;
        e.runs += 1;
        e.last_at = e.last_at.max(r.finished);
        e.fell_back += u32::from(r.fallbacks > 0);
        e.applied += u32::from(applied);
        match r.status {
            RunStatus::Succeeded => e.succeeded += 1,
            RunStatus::Cancelled => e.cancelled += 1,
            RunStatus::TimedOut => e.timed_out += 1,
            _ => e.failed += 1,
        }
        // How fast it was does not depend on what the provider reports of the model.
        if r.status == RunStatus::Succeeded
            && r.fallbacks == 0
            && r.verified != Some(false)
            && matches!(verdict, None | Some(Verdict::Accepted))
            && let Some((_, worked)) = r.phases()
        {
            self.worked.push(worked as u64);
        }
        if r.unconfirmed_selection.is_some() {
            e.unconfirmed_selections += 1;
            if r.status == RunStatus::Succeeded {
                return;
            }
        }
        if let Some(accepted) = adoption(r, verdict) {
            e.adopted.count(accepted);
        }
        if r.status == RunStatus::Succeeded {
            // Fast failures and cancellations aren't evidence of fast delivery.
            // Recent excludes negative or reversed timestamps.
            self.elapsed.push((r.finished - r.created) as u64);
            e.partial += u32::from(verdict == Some(Verdict::PartiallyAccepted));
            if verdict.is_some() {
                e.partial_or_replaced.count(matches!(
                    verdict,
                    Some(Verdict::PartiallyAccepted | Verdict::Superseded)
                ));
                if r.patch {
                    e.checked_and_applied
                        .count(applied && r.verified == Some(true));
                }
            }
            if let Some(passed) = r.verified {
                e.verified.count(passed);
            }
        } else if let Some(kind) = r.failure
            && self
                .failure_at
                .as_ref()
                .is_none_or(|(at, id)| (r.finished, &r.id) > (*at, id))
        {
            self.failure_at = Some((r.finished, r.id.clone()));
            e.last_failure = Some(kind);
        }
    }

    fn finish(mut self, scope: Scope) -> Evidence {
        let e = &mut self.evidence;
        if self.worked.len() >= ENOUGH as usize {
            e.usual_secs = Some(median(&mut self.worked) as i64);
        }
        (e.median_secs, e.mean_secs) = seconds(&mut self.elapsed);
        e.posterior_percent = e.adopted.posterior_percent();
        e.confidence_percent = e.adopted.confidence_percent();
        e.scope = scope;
        e.exact = scope == Scope::Exact;
        self.evidence
    }
}

/// Judgments a narrower scope needs before it stands for its route.
const ENOUGH: u32 = 8;

/// Each route on its own: the narrowest scope with enough judgments, else all recent
/// runs of the action and mode, however few.
fn evidence(recent: &Recent, task_kind: Option<&str>) -> HashMap<RouteKey, Evidence> {
    let wanted = task_kind.filter(|s| category(s)).map(|s| (s, family(s)));
    // Exact, related, all: a run counts in its own scope and the wider ones.
    let mut scores = HashMap::new();
    for (key, runs) in recent.routes() {
        let mut scopes: [Observations; 3] = Default::default();
        for (r, verdict, applied) in runs {
            // A quick correction is not a fast first delivery. Keep its actual
            // cost and verdict in the ledger, not in the fresh-route sample.
            if r.continues.is_some() {
                continue;
            }
            let narrowest = match (&wanted, r.task_kind.as_deref()) {
                (Some((name, _)), Some(kind)) if kind == *name => 0,
                (Some((_, like)), Some(kind)) if family(kind) == *like => 1,
                _ => 2,
            };
            for scope in &mut scopes[narrowest..] {
                scope.count(r, *verdict, *applied);
            }
        }
        let enough = |o: &Observations| o.evidence.adopted.of >= ENOUGH;
        let [exact, related, all] = scopes;
        if all.evidence.runs == 0 {
            continue;
        }
        let e = if enough(&exact) {
            exact.finish(Scope::Exact)
        } else if enough(&related) {
            related.finish(Scope::Related)
        } else {
            all.finish(Scope::ActionMode)
        };
        scores.insert(key.clone(), e);
    }
    scores
}

fn ended(r: &Ran, now: i64) -> bool {
    r.finished <= now && !r.status.is_live() && r.task_kind.as_deref() != Some(TRIAL)
}

pub fn summary(store: &Store, since_secs: i64, by: By) -> Summary {
    let now = crate::now();
    let since = now - since_secs.clamp(60, LONGEST);
    grouped(
        store,
        since,
        now,
        by,
        history(store, since, |r| ended(r, now)).0,
    )
}

/// The request and ended-run groups must see the same ledger generation.
pub(crate) fn with_request(
    store: &Store,
    since_secs: i64,
    by: By,
    root: &str,
) -> crate::types::Result<Summary> {
    // A terminal correction can arrive in a later second while we wait
    // for the writer. Use a cutoff at least as recent as the snapshot.
    let pinned = request::pin(store, root)?;
    let now = crate::now();
    let since = now - since_secs.clamp(60, LONGEST);
    let mut history = History::default();
    let report = request::collect(
        pinned,
        Some(&mut |row| history.add(row, since, |r| ended(r, now))),
    )?;
    let mut summary = grouped(store, since, now, by, history.observations());
    summary.request = Some(report);
    Ok(summary)
}

fn grouped(
    store: &Store,
    since: i64,
    now: i64,
    by: By,
    runs: impl Iterator<Item = Observation>,
) -> Summary {
    let mut groups: BTreeMap<String, (Group, Vec<u64>, u128)> = BTreeMap::new();
    for (r, verdict, applied) in runs {
        let phases = r.phases();
        let usage = r.usage();
        let key = match by {
            By::Provider => r.provider.into(),
            By::Login => r.login,
            // Login IDs cannot contain '/'. Never attribute an unnamed model
            // to a real model called `default`.
            By::Route => format!("{}/{}", r.login, r.route_model().unwrap_or_default()),
            By::Model => format!("{}/{}", r.provider, r.model.as_deref().unwrap_or("unknown")),
            By::Action => serde_json::to_value(r.action)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default(),
        };
        let (g, took, waited) = groups.entry(key).or_default();
        g.runs += 1;
        match r.status {
            RunStatus::Succeeded => g.succeeded += 1,
            RunStatus::Cancelled => g.cancelled += 1,
            _ => {
                g.failed += 1;
                let kind = r.failure.and_then(|k| serde_json::to_value(k).ok());
                let name = kind
                    .as_ref()
                    .and_then(|k| k.as_str())
                    .unwrap_or("unrecorded");
                *g.failures.entry(name.to_owned()).or_default() += 1;
            }
        }
        g.fell_back += u32::from(r.fallbacks > 0);
        if let Some((queue, execution)) = phases {
            took.push(execution as u64);
            *waited += queue as u128;
        }
        if let Some(passed) = r.verified {
            g.verified.count(passed);
        }
        if r.patch {
            g.patches += 1;
            let taken = matches!(
                verdict,
                Some(Verdict::Accepted | Verdict::PartiallyAccepted)
            );
            if applied || verdict.is_some() {
                g.adopted.count(taken || applied);
            }
        }
        let empty = r.input_tokens == 0 && r.output_tokens == 0;
        g.unmeasured += u32::from(empty);
        g.input_incomplete |=
            empty || r.input_incomplete || g.input_tokens.checked_add(r.input_tokens).is_none();
        g.output_incomplete |=
            empty || r.output_incomplete || g.output_tokens.checked_add(r.output_tokens).is_none();
        g.input_tokens = g.input_tokens.saturating_add(r.input_tokens);
        g.output_tokens = g.output_tokens.saturating_add(r.output_tokens);
        if let Some(read) = usage.cached_read_tokens() {
            g.cached_tokens = Some(g.cached_tokens.unwrap_or_default().saturating_add(read));
            g.cache_read_input = g.cache_read_input.saturating_add(r.input_tokens);
        }
        if let Some(write) = usage.valid_write() {
            g.cache_write_tokens = Some(
                g.cache_write_tokens
                    .unwrap_or_default()
                    .saturating_add(write),
            );
            g.cache_write_input = g.cache_write_input.saturating_add(r.input_tokens);
        }
        if let Some(c) = r.credits {
            g.credits = Usage::add_credits(g.credits, c);
        }
    }
    let groups = groups
        .into_iter()
        .map(|(key, (mut g, mut took, waited))| {
            g.key = key;
            if !took.is_empty() {
                (g.median_secs, g.mean_secs) = seconds(&mut took);
                g.mean_wait_secs = Some((waited / took.len() as u128) as i64);
            }
            g
        })
        .collect();
    let mut trends: BTreeMap<(String, String), (Trend, Interval)> = BTreeMap::new();
    rows(&place(store, "quota.jsonl"), |r: Reading| {
        if r.at < since || r.at > now {
            return;
        }
        let (t, interval) =
            trends
                .entry((r.login, r.window))
                .or_insert_with_key(|(login, window)| {
                    (
                        Trend {
                            login: login.clone(),
                            window: window.clone(),
                            readings: 0,
                            first_at: r.at,
                            first_used: r.used,
                            last_at: r.at,
                            last_used: r.used,
                            resets_at: r.resets_at,
                            pace: None,
                        },
                        Interval::default(),
                    )
                });
        interval.observe(t, r.at, r.used, r.resets_at);
    });
    Summary {
        request: None,
        since,
        by,
        groups,
        quota: trends
            .into_values()
            .map(|(mut t, interval)| {
                t.pace = interval.pace(&t, now);
                t
            })
            .collect(),
    }
}

/// For a reader: what OMS counted, then what providers said of their plans.
pub fn text(s: &Summary) -> String {
    let days = ((crate::now() - s.since) as f64 / 86_400.0)
        .round()
        .max(1.0);
    let by = serde_json::to_value(s.by).ok();
    let by = by.as_ref().and_then(|v| v.as_str()).unwrap_or("provider");
    let mut out = Vec::new();
    if let Some(summary) = &s.request {
        out.push(summary.text());
    }
    if s.groups.is_empty() {
        out.push(format!("No agent runs ended in the last {days} days."));
    } else {
        out.push(format!(
            "Runs that ended in the last {days} days, by {by}, as OMS recorded them:"
        ));
    }
    let share = |s: &Share| (s.of > 0).then(|| format!("{}/{}", s.yes, s.of));
    for g in &s.groups {
        let mut parts = vec![format!(
            "{}: {} run{}, {} succeeded, {} failed, {} cancelled",
            g.key,
            g.runs,
            if g.runs == 1 { "" } else { "s" },
            g.succeeded,
            g.failed,
            g.cancelled
        )];
        if !g.failures.is_empty() {
            let kinds: Vec<_> = g
                .failures
                .iter()
                .map(|(kind, n)| format!("{kind} {n}"))
                .collect();
            parts.push(format!("failures: {}", kinds.join(", ")));
        }
        if g.fell_back > 0 {
            parts.push(format!("{} after a fallback", g.fell_back));
        }
        if let (Some(median), Some(mean)) = (g.median_secs, g.mean_secs) {
            parts.push(format!("median {median} s, mean {mean} s"));
        }
        if let Some(wait) = g.mean_wait_secs.filter(|w| *w > 0) {
            parts.push(format!("waited {wait} s on average"));
        }
        if let Some(v) = share(&g.verified) {
            parts.push(format!("verify passed {v}"));
        }
        if g.patches > 0 {
            let adopted = share(&g.adopted).map_or("none judged or applied yet".into(), |a| {
                format!("{a} applied or accepted in whole or part")
            });
            let s = if g.patches == 1 { "" } else { "es" };
            parts.push(format!("{} patch{s}, {adopted}", g.patches));
        }
        if g.input_tokens > 0 || g.output_tokens > 0 {
            let count = |n: u64, partial| {
                if partial {
                    format!("unknown ({n} observed)")
                } else {
                    n.to_string()
                }
            };
            parts.push(format!(
                "{} tokens in, {} out as providers reported",
                count(g.input_tokens, g.input_incomplete),
                count(g.output_tokens, g.output_incomplete)
            ));
            if g.unmeasured > 0 {
                parts.push(format!("{} of {} runs reported none", g.unmeasured, g.runs));
            }
            let covered = |n: u64| {
                if n < g.input_tokens {
                    format!("partial: {n} of {} input covered", g.input_tokens)
                } else if g.input_incomplete {
                    format!("partial: {n} observed input covered")
                } else {
                    format!("{n} input covered")
                }
            };
            if let Some(read) = g.cached_tokens {
                parts.push(format!(
                    "{read} input tokens reported read from cache ({})",
                    covered(g.cache_read_input)
                ));
            }
            if let Some(write) = g.cache_write_tokens {
                parts.push(format!(
                    "{write} input tokens reported written to cache ({})",
                    covered(g.cache_write_input)
                ));
            }
        }
        if let Some(c) = g.credits {
            parts.push(format!("{c:.1} credits as reported"));
        }
        out.push(format!("- {}", parts.join("; ")));
    }
    if !s.quota.is_empty() {
        out.push("Plan usage as providers reported it, first and last reading:".into());
    }
    for t in &s.quota {
        let mut line = format!(
            "- {} {}: {:.0}% → {:.0}%",
            t.login, t.window, t.first_used, t.last_used
        );
        if t.readings > 1 {
            line += &format!(" over {} readings", t.readings);
        }
        if let Some(at) = t.resets_at.filter(|at| *at > crate::now()) {
            line += &format!(", resets in {}", crate::billing::span(at - crate::now()));
        }
        if let Some(pace) = &t.pace {
            line += &format!(", {:.1} points/day across login", pace.points_per_day);
            if pace.runs_out_at_this_pace {
                line += " (would run out before reset at this pace)";
            }
        }
        out.push(line);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Failure;

    fn costs(store: &Store, action: Action, mode: Mode) -> RouteCosts {
        super::costs(&Recent::new(store, action, mode, None))
    }

    fn evidence(
        store: &Store,
        action: Action,
        mode: Mode,
        task_kind: Option<&str>,
    ) -> HashMap<RouteKey, Evidence> {
        super::evidence(&Recent::new(store, action, mode, None), task_kind)
    }

    #[test]
    fn rows_skip_bad_lines_and_read_on() {
        let top = std::env::temp_dir().join(format!(
            "oms-rows-{}-{}",
            std::process::id(),
            crate::millis()
        ));
        fs::create_dir(&top).unwrap();
        let file = top.join("runs.jsonl");
        // A JSON number padded to a line of `len` bytes, without its LF.
        let line = |n: u32, len: usize| format!("{n:<len$}\n").into_bytes();
        let older = [
            line(1, MOST_ROW),
            line(90, MOST_ROW + 1),
            line(2, 1),
            line(91, 15 * MOST_ROW), // starts after two full rows, crosses the read buffer
            b"\"\xff\"\n{broken\n\n".to_vec(),
            b"3\r\n".to_vec(),
            line(92, 3 * MOST_ROW),
        ]
        .concat();
        fs::write(file.with_extension("jsonl.1"), older).unwrap();
        // The last line needs no LF, up to the same length.
        for (len, kept) in [(1, true), (MOST_ROW, true), (MOST_ROW + 1, false)] {
            let mut last = line(5, len);
            last.pop();
            fs::write(&file, [b"4\n".to_vec(), last].concat()).unwrap();
            let mut seen = Vec::new();
            rows(&file, |n: u32| seen.push(n));
            let want: &[u32] = if kept {
                &[1, 2, 3, 4, 5]
            } else {
                &[1, 2, 3, 4]
            };
            assert_eq!(seen, want, "{len}");
        }
        // A later append and even a rotation cannot change an open reading.
        fs::write(&file, "old\n").unwrap();
        let pinned = snapshot(&file).unwrap().unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b"later\n")
            .unwrap();
        fs::rename(&file, file.with_extension("jsonl.1")).unwrap();
        fs::write(&file, "new\n").unwrap();
        let mut seen = Vec::new();
        scan_open(pinned, |line| seen.push(line.unwrap().to_owned())).unwrap();
        assert_eq!(seen, ["old\n"]);
        let short = snapshot(&file).unwrap().unwrap();
        fs::write(&file, "").unwrap();
        assert!(scan_open(short, |_| ()).is_err());
        let _ = fs::remove_dir_all(top);
    }

    #[test]
    fn a_run_reads_the_same_wherever_its_tag_is() {
        assert!(request_only(r#"{"request_root":"ab12","row":"turn"}"#));
        assert!(!request_only(r#"{"request_root":"abc","row":"run"}"#));
        assert!(!request_only(
            r#"{"request_root":"abc\",\"row\":\"turn\"","row":"run"}"#
        ));
        assert!(!request_only(
            r#"{"request_root":"ab","extra":{"row":"turn"},"row":"run"}"#
        ));
        let tag = r#""row":"run""#;
        let fields = r#""id":"r1","login":"l","provider":"p","model":null,"action":"ask","mode":"read_only","status":"failed","failure":"timeout","created":1,"started":null,"finished":2,"fallbacks":0,"verified":null,"patch":false,"input_tokens":3,"output_tokens":4,"credits":1,"later":{"a":[1]}"#;
        let front = Row::parse(&format!("{{{tag},{fields}}}\r\n"));
        let Some(Row::Run(r)) = &front else {
            panic!("{front:?}");
        };
        assert_eq!((r.id.as_str(), r.credits), ("r1", Some(1.0)));
        assert_eq!((r.task_kind.as_deref(), r.cached_tokens), (None, None));
        for other in [
            format!("{{{fields},{tag}}}"),
            format!("{{ {tag}, {fields} }}"),
            format!("{{{tag},{fields}}}").replace("r1", r#"r\u0031"#),
        ] {
            assert_eq!(format!("{:?}", Row::parse(&other)), format!("{front:?}"));
        }
        for bad in [
            format!("{{{tag},{fields}"),
            format!("{{{tag},{fields},\"id\":\"twice\"}}"),
            format!("{{{tag},{fields},{tag}}}"),
            format!(r#"{{{tag},{fields},"unknown":1e999}}"#),
            format!(r#"{{{tag},{fields},"r\u006fw":"applied"}}"#),
            format!("{{\"row\":\"ran\",{fields}}}"),
            format!("{{{tag},\"id\":\"r1\"}}"),
        ] {
            assert!(Row::parse(&bad).is_none(), "{bad}");
        }
        // Retiring a row must not break later corrections to any other ID.
        let mut history = History::default();
        for (id, keep) in [
            (1, true),
            (2, true),
            (3, true),
            (1, false),
            (3, true),
            (3, false),
        ] {
            let text = format!("{{{tag},{fields}}}").replace("r1", &format!("r{id}"));
            history.add(Row::parse(&text).unwrap(), 0, |_| keep);
        }
        // Undo changes application, not the user's independent judgment.
        for text in [
            r#"{"row":"applied","id":"r2","at":1}"#,
            r#"{"row":"verdict","id":"r2","at":2,"verdict":"accepted"}"#,
            r#"{"row":"undone","id":"r2","at":3}"#,
        ] {
            history.add(Row::parse(text).unwrap(), 0, |_| true);
        }
        let mut kept = history.observations();
        let (run, verdict, applied) = kept.next().unwrap();
        assert_eq!(run.id, "r2");
        assert_eq!(verdict, Some(Verdict::Accepted));
        assert!(!applied);
        assert!(kept.next().is_none());
    }

    #[test]
    fn evidence_prefers_categories_with_enough_judgments() {
        let top = std::env::temp_dir().join(format!(
            "oms-evidence-{}-{}",
            std::process::id(),
            crate::millis()
        ));
        fs::create_dir(&top).unwrap();
        let store = Store::open(&top.join("state")).unwrap();
        let now = crate::now();
        let mut run = RunRecord::new(
            "old".into(),
            Action::Delegate,
            Mode::Write,
            "private task".into(),
            "/tmp".into(),
        );
        run.provider = Some("login".into());
        run.model = Some("model".into());
        run.served_model = run.model.clone();
        run.status = RunStatus::Succeeded;
        run.created_at = now - 20;
        run.finished_at = Some(now);
        ran(&store, &run, "provider");
        judged(&store, &run.id, Verdict::Rejected);
        run.task_kind = Some("bug-fix".into());
        run.created_at = now - 10;
        run.patch = Some("patch".into());
        run.verified = Some(crate::types::Verified {
            command: String::new(),
            passed: false,
            exit_code: Some(1),
            tail: String::new(),
            hint: None,
        });
        let key = ("login".into(), "model".into(), None);
        let get = || evidence(&store, Action::Delegate, Mode::Write, Some("bug-fix"));
        for n in 0..7 {
            run.id = format!("labeled-{n}");
            ran(&store, &run, "provider");
            judged(&store, &run.id, Verdict::Accepted);
        }
        assert!(!get()[&key].exact);
        assert_eq!(get()[&key].adopted, Share { of: 8, yes: 7 });
        run.id = "partial".into();
        ran(&store, &run, "provider");
        applied(&store, &run.id);
        judged(&store, &run.id, Verdict::PartiallyAccepted);
        assert!(!get()[&key].exact, "a partial judgment is not a label");
        run.id = "eighth".into();
        ran(&store, &run, "provider");
        judged(&store, &run.id, Verdict::Rejected);
        for (id, status, failure) in [
            ("infra", RunStatus::Failed, FailureKind::TransportError),
            ("cancel", RunStatus::Cancelled, FailureKind::Cancelled),
            ("unknown", RunStatus::Failed, FailureKind::Unknown),
        ] {
            run.id = id.into();
            run.status = status;
            run.created_at = now - 1;
            run.error = Some(Failure::new(failure, "private failure"));
            ran(&store, &run, "provider");
            judged(&store, &run.id, Verdict::Rejected);
        }
        let e = &get()[&key];
        assert!(e.exact);
        assert_eq!((e.runs, e.succeeded, e.partial), (12, 9, 1));
        assert_eq!(e.adopted, Share { of: 8, yes: 7 });
        assert_eq!(e.verified, Share { of: 9, yes: 0 });
        assert_eq!((e.median_secs, e.mean_secs), (Some(10), Some(10)));
        assert_eq!(e.last_failure, Some(FailureKind::Unknown));
        assert_eq!(e.last_at, now);
        run.id = "other-config".into();
        run.local_config = Some("other".into());
        run.task_kind = Some("private/category".into());
        ran(&store, &run, "provider");
        let other = ("login".into(), "model".into(), Some("other".into()));
        assert!(!get()[&other].exact);
        assert_eq!(get()[&other].median_secs, None);
        let ledger = fs::read_to_string(store.usage().join("runs.jsonl")).unwrap();
        assert!(!ledger.contains("private"));
        assert!(!ledger.lines().next().unwrap().contains("task_kind"));
        run.id = "expired".into();
        run.local_config = None;
        run.finished_at = Some(now - 4 * WEEK - 1);
        run.created_at = now - 4 * WEEK - 10;
        ran(&store, &run, "provider");
        let all = evidence(&store, Action::Delegate, Mode::Write, None);
        assert_eq!(all[&key].runs, 13);
        assert!(!all[&key].exact);
        assert!(evidence(&store, Action::Delegate, Mode::ReadOnly, None).is_empty());
        let _ = fs::remove_dir_all(top);
    }

    #[tokio::test]
    async fn a_live_retry_stays_a_retry_without_its_old_ledger_rows() {
        let top = std::env::temp_dir().join(format!(
            "oms-retry-{}-{}",
            std::process::id(),
            crate::millis()
        ));
        fs::create_dir(&top).unwrap();
        let store = Store::open(&top.join("state")).unwrap();
        let mut run = RunRecord::new(
            "active".into(),
            Action::Ask,
            Mode::ReadOnly,
            "task".into(),
            "/tmp".into(),
        );
        run.request_root = Some("a".repeat(32));
        let limits = crate::config::RequestLimits {
            retries: Some(0),
            ..Default::default()
        };
        run.started_at = Some(crate::now());
        let error = request::reserve(store.clone(), limits, run.clone(), None)
            .await
            .unwrap_err();
        assert_eq!(error.kind, FailureKind::LimitReached);
        run.started_at = None;
        request::reserve(store.clone(), limits, run.clone(), None)
            .await
            .unwrap();
        // An initial admission can fall out before a live worker retries.
        // Once loss is known, don't call the next attempt a first start.
        let limits = crate::config::RequestLimits {
            retries: Some(1),
            ..Default::default()
        };
        run.started_at = Some(crate::now());
        let ledger = store.usage().join("runs.jsonl");
        for _ in 0..2 {
            fs::OpenOptions::new()
                .write(true)
                .open(&ledger)
                .unwrap()
                .set_len(MOST_BYTES)
                .unwrap();
            judged(&store, "other", Verdict::Accepted);
        }
        let error = request::reserve(store, limits, run, None)
            .await
            .unwrap_err();
        assert_eq!(error.kind, FailureKind::LimitReached);
        assert!(error.message.contains("rotated"));
        let _ = fs::remove_dir_all(top);
    }

    #[tokio::test]
    async fn preview_respects_scope_and_changes_to_either_generation() {
        let top = std::env::temp_dir().join(format!(
            "oms-preview-{}-{}",
            std::process::id(),
            crate::millis()
        ));
        fs::create_dir(&top).unwrap();
        let store = Store::open(&top.join("state")).unwrap();
        let file = place(&store, "runs.jsonl");
        let archive = file.with_extension("jsonl.1");
        let shared = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let read =
            |action| Recent::new(&store, action, Mode::ReadOnly, None).preview(shared.clone());
        let mut run = RunRecord::new(
            "r1".into(),
            Action::Ask,
            Mode::ReadOnly,
            "ask".into(),
            "/".into(),
        );
        run.status = RunStatus::Succeeded;
        run.finished_at = Some(crate::now());
        run.provider = Some("login".into());
        run.model = Some("model".into());
        run.served_model = run.model.clone();
        ran(&store, &run, "provider");
        let key = ("login".into(), "model".into(), None);
        let (first, costs) = read(Action::Ask).await.unwrap();
        assert!(costs.contains_key(&key));
        assert_eq!(first.evidence()[&key].adopted.of, 0);
        let window = || shared.lock().unwrap().last().unwrap().valid.clone();
        let valid = window();
        assert!(!valid.contains(&(valid.start() - 1)), "clock rollback");
        assert_eq!(*valid.end(), run.finished_at.unwrap() + 4 * WEEK);
        let (again, same) = read(Action::Ask).await.unwrap();
        assert_eq!(again.evidence(), first.evidence());
        assert_eq!(same, costs);
        assert!(read(Action::Review).await.unwrap().1.is_empty());
        assert_eq!(shared.lock().unwrap().len(), 2);
        assert_eq!(read(Action::Ask).await.unwrap().1, costs);
        assert_eq!(
            shared.lock().unwrap()[0].key.0,
            Action::Ask,
            "hit, not reinsertion"
        );
        Recent::new(&store, Action::Ask, Mode::ReadOnly, Some("analysis".into()))
            .preview(shared.clone())
            .await
            .unwrap();
        assert_eq!(shared.lock().unwrap().len(), 2);
        judged(&store, "r1", Verdict::Accepted);
        assert_eq!(
            read(Action::Ask).await.unwrap().0.evidence()[&key]
                .adopted
                .yes,
            1
        );
        assert_eq!(
            shared.lock().unwrap().len(),
            1,
            "both old scopes invalidated"
        );
        fs::rename(&file, &archive).unwrap();
        judged(&store, "r1", Verdict::Rejected);
        let (after, _) = read(Action::Ask).await.unwrap();
        assert_eq!(after.evidence()[&key].adopted, Share { of: 1, yes: 0 });
        fs::remove_file(archive).unwrap();
        assert!(read(Action::Ask).await.unwrap().0.evidence().is_empty());
        run.finished_at = Some(crate::now() + 3600);
        ran(&store, &run, "provider");
        assert!(read(Action::Ask).await.unwrap().0.evidence().is_empty());
        assert_eq!(*window().end(), run.finished_at.unwrap() - 1);
        fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn evidence_backs_off_per_route_and_counts_each_run_once() {
        let top = std::env::temp_dir().join(format!(
            "oms-backoff-{}-{}",
            std::process::id(),
            crate::millis()
        ));
        fs::create_dir(&top).unwrap();
        let store = Store::open(&top.join("state")).unwrap();
        let now = crate::now();
        let mut run = RunRecord::new(
            String::new(),
            Action::Delegate,
            Mode::Write,
            "task".into(),
            "/tmp".into(),
        );
        run.model = Some("model".into());
        run.served_model = run.model.clone();
        run.status = RunStatus::Succeeded;
        run.created_at = now - 10;
        run.started_at = Some(now - 9);
        run.finished_at = Some(now);
        run.patch = Some("patch".into());
        let mut next = 0;
        let mut add = |run: &RunRecord, login: &str, kind: &str, verdict: Option<Verdict>| {
            let mut run = run.clone();
            next += 1;
            run.id = format!("r{next}");
            run.provider = Some(login.into());
            run.task_kind = Some(kind.into());
            ran(&store, &run, "provider");
            if let Some(v) = verdict {
                judged(&store, &run.id, v);
                // Settled and judged twice, as after a recovery.
                ran(&store, &run, "provider");
                judged(&store, &run.id, v);
            }
            run.id
        };
        let yes = Some(Verdict::Accepted);
        let no = Some(Verdict::Rejected);
        for _ in 0..8 {
            add(&run, "exact", "bugfix", yes);
        }
        let mut correction = run.clone();
        correction.started_at = Some(now - 2);
        correction.continues = Some("earlier".into());
        for _ in 0..8 {
            add(&correction, "revised", "bugfix", yes);
        }
        add(&run, "revised", "bugfix", no);
        add(&correction, "follow-only", "bugfix", yes);
        for kind in ["bug-fix", "review", "docs"] {
            add(&run, "exact", kind, no);
        }
        for kind in ["bugfix", "bug-fix", "debugging", "fix-bug", "Bug_Fix"] {
            add(&run, "related", kind, yes);
        }
        for kind in ["bugfix", "bug-fix", "debugging"] {
            add(&run, "related", kind, no);
        }
        add(&run, "related", "review", no);
        add(&run, "broad", "bugfix", yes);
        add(&run, "broad", "bug-report", no);
        add(&run, "broad", TRIAL, no); // practice, not work
        // A newer observation outside the route's scope still supersedes
        // the earlier one, including when it had an explicit verdict.
        let mut practice = run.clone();
        practice.id = add(&run, "broad", "bugfix", no);
        practice.provider = Some("broad".into());
        practice.task_kind = Some(TRIAL.into());
        ran(&store, &practice, "provider");
        // Invalid timestamps cannot influence the default tie-break while
        // being absent from the detailed evidence for the same route.
        let mut reversed = run.clone();
        reversed.created_at = now + 10;
        add(&reversed, "broad", "bugfix", no);
        let recent = Recent::new(&store, Action::Delegate, Mode::Write, None);
        assert_eq!(
            super::evidence(&recent, None)[&("broad".into(), "model".into(), None)].adopted,
            Share { of: 2, yes: 1 }
        );
        // Applying even eight patches is not a decision about quality.
        for _ in 0..8 {
            let id = add(&run, "installed", "bugfix", None);
            applied(&store, &id);
        }
        let installed = ("installed".into(), "model".into(), None);
        let all = evidence(&store, Action::Delegate, Mode::Write, Some("bugfix"));
        let e = &all[&installed];
        assert_eq!((e.succeeded, e.applied), (8, 8));
        assert_eq!(e.adopted, Share::default());
        assert_eq!(e.checked_and_applied, Share::default());
        assert_eq!(e.partial_or_replaced, Share::default());
        // Work without a quality label: unjudged, partial, superseded, trouble.
        add(&run, "unlabelled", "bugfix", None);
        let partial = Some(Verdict::PartiallyAccepted);
        for _ in 0..8 {
            add(&run, "unfinished", "bugfix", partial);
        }
        let id = add(&run, "unlabelled", "bugfix", partial);
        applied(&store, &id);
        applied(&store, &id);
        add(&run, "unlabelled", "bugfix", Some(Verdict::Superseded));
        run.attempts = vec![crate::types::Attempt {
            provider: "other".into(),
            model: None,
            error: Failure::new(FailureKind::RateLimited, "busy"),
        }];
        for (status, kind) in [
            (RunStatus::Failed, FailureKind::TransportError),
            (RunStatus::Interrupted, FailureKind::Interrupted),
            (RunStatus::Cancelled, FailureKind::Cancelled),
            (RunStatus::TimedOut, FailureKind::Timeout),
        ] {
            run.status = status;
            run.error = Some(Failure::new(kind, "trouble"));
            add(&run, "unlabelled", "bugfix", no);
        }

        let all = evidence(&store, Action::Delegate, Mode::Write, Some("bugfix"));
        let of = |login: &str| &all[&(login.into(), "model".into(), None)];
        assert!(!all.contains_key(&("follow-only".into(), "model".into(), None)));
        let e = of("unfinished");
        assert_eq!((e.partial, e.usual_secs), (8, None));
        let e = of("revised");
        assert_eq!((e.scope, e.usual_secs), (Scope::ActionMode, None));
        assert_eq!(e.adopted, Share { of: 1, yes: 0 });
        let costs = costs(&store, Action::Delegate, Mode::Write);
        let cost = &costs[&("revised".into(), "model".into(), None)];
        assert!(cost.contains("n=9") && cost.contains("8 follow-ups (80s total)"));
        let e = of("exact");
        assert_eq!((e.scope, e.exact, e.runs), (Scope::Exact, true, 8));
        assert_eq!(e.usual_secs, Some(9));
        assert_eq!(e.adopted, Share { of: 8, yes: 8 });
        assert_eq!((e.posterior_percent, e.confidence_percent), (Some(83), 67));
        let e = of("related");
        assert_eq!((e.scope, e.exact, e.runs), (Scope::Related, false, 8));
        assert_eq!(e.adopted, Share { of: 8, yes: 5 });
        assert_eq!((e.posterior_percent, e.confidence_percent), (Some(58), 67));
        let e = of("broad");
        assert_eq!((e.scope, e.exact, e.runs), (Scope::ActionMode, false, 2));
        assert_eq!(e.adopted, Share { of: 2, yes: 1 });
        assert_eq!((e.posterior_percent, e.confidence_percent), (Some(50), 33));
        let e = of("unlabelled");
        // Only what was left of the one out of time was judged as work.
        assert_eq!(e.adopted, Share { of: 1, yes: 0 });
        assert_eq!((e.runs, e.succeeded, e.partial), (7, 3, 1));
        assert_eq!((e.failed, e.cancelled, e.timed_out), (2, 1, 1));
        assert_eq!((e.fell_back, e.applied), (4, 1));
        let json = serde_json::to_value(of("related")).unwrap();
        assert_eq!(json["scope"], "related");
        assert_eq!(json["posterior_percent"], 58);
        assert_eq!(json["adopted"], serde_json::json!({"of": 8, "yes": 5}));
        let json = serde_json::to_value(of("broad")).unwrap();
        assert_eq!(json["scope"], "action_mode");

        // Without a category every run counts, each once.
        let all = evidence(&store, Action::Delegate, Mode::Write, None);
        let e = &all[&("exact".into(), "model".into(), None)];
        assert_eq!((e.scope, e.runs), (Scope::ActionMode, 11));
        assert_eq!(e.adopted, Share { of: 11, yes: 8 });
        // Matching never rewrites what was recorded.
        let ledger = fs::read_to_string(store.usage().join("runs.jsonl")).unwrap();
        for kind in ["bugfix", "bug-fix", "debugging", "fix-bug", "Bug_Fix"] {
            assert!(ledger.contains(&format!("\"task_kind\":\"{kind}\"")));
        }
        let _ = fs::remove_dir_all(top);
    }

    #[test]
    fn middle_pair_matches_a_sorted_copy_without_overflow() {
        assert_eq!(seconds(&mut []), (None, None));
        for n in 1..=100 {
            let mut values: Vec<u64> = (0..n).map(|i| u64::MAX - (i * 17 % 73) as u64).collect();
            let mut sorted = values.clone();
            sorted.sort_unstable();
            let expected = sorted[(n - 1) / 2].midpoint(sorted[n / 2]);
            assert_eq!(median(&mut values), expected, "size {n}");
        }
    }

    #[test]
    fn a_small_sample_is_drawn_to_the_middle() {
        for (of, yes, posterior, confidence) in [
            (0, 0, None, 0),
            (1, 1, Some(60), 20),
            (1, 0, Some(40), 20),
            (4, 4, Some(75), 50),
            (8, 0, Some(17), 67),
            (100, 100, Some(98), 96),
            (u32::MAX, u32::MAX, Some(100), 100),
        ] {
            let share = Share { of, yes };
            assert_eq!(share.posterior_percent(), posterior, "{yes}/{of}");
            assert_eq!(share.confidence_percent(), confidence, "{yes}/{of}");
        }
    }

    #[test]
    fn the_ledger_keeps_counts_not_words_and_rotates_at_its_cap() {
        let top = std::env::temp_dir().join(format!("oms-usage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&top);
        let store = Store::open(&top.join("state")).unwrap();
        let mut run = RunRecord::new(
            "r1".into(),
            Action::Delegate,
            Mode::Write,
            "SECRET TASK".into(),
            "/somewhere/SECRET".into(),
        );
        run.provider = Some("codex-work".into());
        run.served_model = Some("/somewhere/SECRET".into());
        run.model = Some("gpt-x".into());
        run.status = RunStatus::Failed;
        run.error = Some(Failure::new(FailureKind::RateLimited, "SECRET message"));
        run.summary = "SECRET summary".into();
        let now = crate::now();
        run.created_at = now - 30;
        run.started_at = Some(now - 30);
        run.finished_at = Some(now);
        run.patch = Some("p".into());
        run.usage = Some(Usage {
            input_tokens: 10,
            output_tokens: 5,
            cached_tokens: 4,
            credits: Some(f64::MAX),
            ..Usage::default()
        });
        ran(&store, &run, "codex");
        // A run settled twice counts once.
        ran(&store, &run, "codex");
        judged(&store, "r1", Verdict::Rejected);
        applied(&store, "r1");
        let text = fs::read_to_string(store.usage().join("runs.jsonl")).unwrap();
        assert!(!text.contains("SECRET"));
        let s = summary(&store, WEEK, By::Login);
        assert_eq!(s.groups.len(), 1);
        let g = &s.groups[0];
        assert_eq!(
            (g.key.as_str(), g.runs, g.failed, g.patches),
            ("codex-work", 1, 1, 1)
        );
        assert_eq!(g.adopted, Share { of: 1, yes: 1 });
        assert_eq!((g.input_tokens, g.output_tokens), (10, 5));
        assert_eq!(g.median_secs, Some(30));
        assert_eq!(g.cached_tokens, Some(4), "a duplicate must not count twice");
        // A live run is not written.
        let mut live = run.clone();
        live.status = RunStatus::Running;
        live.id = "r2".into();
        ran(&store, &live, "codex");
        // Practice is not work.
        let mut trial = run.clone();
        trial.id = "t1".into();
        trial.task_kind = Some(TRIAL.into());
        ran(&store, &trial, "codex");
        assert_eq!(summary(&store, WEEK, By::Login).groups[0].runs, 1);
        let mut other = run.clone();
        other.id = "r2".into();
        other.started_at = Some(now - 10);
        // A record without cache evidence stays compatible with older ledgers.
        other.usage.as_mut().unwrap().cached_tokens = 0;
        ran(&store, &other, "codex");
        let two = &summary(&store, WEEK, By::Login).groups[0];
        assert_eq!(two.cached_tokens, Some(4));
        assert_eq!(
            two.cache_read_input, 10,
            "unknown reads do not lower the share"
        );
        assert_eq!(two.credits, Some(f64::MAX));
        assert_eq!((two.median_secs, two.mean_wait_secs), (Some(20), Some(10)));
        other.provider = Some("pi".into());
        other.started_at = None;
        other.usage.as_mut().unwrap().cached_tokens = 11;
        ran(&store, &other, "pi");
        let queued = &summary(&store, WEEK, By::Login).groups[1];
        assert_eq!((queued.median_secs, queued.mean_wait_secs), (None, None));
        assert_eq!(queued.cached_tokens, None, "cannot exceed input");
        // Correct the same run with an explicit zero read and a reported write.
        other.usage = Some(Usage {
            input_tokens: 7,
            cached_tokens_known: Some(true),
            cache_write_tokens: Some(5),
            ..Usage::default()
        });
        ran(&store, &other, "pi");
        let pi = &summary(&store, WEEK, By::Login).groups[1];
        assert_eq!(
            (pi.cached_tokens, pi.cache_read_input, pi.cache_write_tokens),
            (Some(0), 7, Some(5))
        );
        // One that reported nothing is told apart from one that used nothing.
        let mut silent = other.clone();
        (silent.id, silent.usage) = ("r0".into(), None);
        ran(&store, &silent, "pi");
        let pi = &summary(&store, WEEK, By::Login).groups[1];
        assert_eq!((pi.runs, pi.unmeasured, pi.input_tokens), (2, 1, 7));
        assert!(pi.input_incomplete && pi.output_incomplete);
        let text = super::text(&summary(&store, WEEK, By::Login));
        assert!(text.contains("unknown (7 observed) tokens in, unknown (0 observed) out"));
        assert!(text.contains("partial: 7 observed input covered"));
        // Quota rows only on change.
        let mut q = crate::quota::Quota {
            windows: vec![crate::quota::Window {
                id: "5h".into(),
                group: None,
                used_percent: 40.0,
                resets_at: Some(crate::now() + 3600),
            }],
            overage: crate::quota::Overage::Unknown,
            observed_at: crate::now(),
            source: "test".into(),
            kept: false,
        };
        read(&store, "codex-work", &q);
        read(&store, "codex-work", &q);
        q.windows[0].used_percent = 50.0;
        q.kept = true;
        read(&store, "codex-work", &q);
        q.kept = false;
        q.windows[0].used_percent = 55.0;
        q.windows.push(crate::quota::Window {
            id: "SECRET@example.com".into(),
            ..q.windows[0].clone()
        });
        read(&store, "codex-work", &q);
        let t = &summary(&store, WEEK, By::Login).quota;
        assert_eq!(t.len(), 1);
        assert_eq!(
            (t[0].readings, t[0].first_used, t[0].last_used),
            (2, 40.0, 55.0)
        );
        assert!(t[0].pace.is_none());
        q.windows.truncate(1);
        for (ago, used) in [(7200, 25.0), (3600, 45.0), (1, 85.0)] {
            q.observed_at = now - ago;
            q.windows[0].used_percent = used;
            read(&store, "shared", &q);
        }
        let pace = || summary(&store, WEEK, By::Login).quota.pop().unwrap().pace;
        let p = pace().unwrap();
        assert!(p.runs_out_at_this_pace && p.since == now - 7200);
        q.observed_at = now;
        q.windows[0].used_percent = 83.0;
        read(&store, "shared", &q);
        assert!(pace().is_none());
        // At the cap the file is moved aside and a new one starts.
        run.id = "r3".into();
        let file = store.usage().join("runs.jsonl");
        let mut first = fs::read(&file).unwrap();
        first.resize(MOST_BYTES as usize, b' ');
        fs::write(&file, first).unwrap();
        ran(&store, &run, "codex");
        let aside = file.with_extension("jsonl.1");
        assert!(aside.exists());
        assert_eq!(fs::metadata(&aside).unwrap().len(), MOST_BYTES);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"r3\""));
        assert!(text.len() < 1000);
        // The older file is still counted, and a correction in the new file wins.
        other.started_at = Some(now - 4);
        ran(&store, &other, "pi");
        let across = summary(&store, WEEK, By::Provider);
        assert_eq!(across.groups[0].runs, 2);
        assert_eq!(across.groups[1].median_secs, Some(4));

        // Time covers the whole request, not just execution. Duplicate IDs,
        // future observations and unknown token counts cannot bias the medians.
        let costs_for = || costs(&store, Action::Delegate, Mode::Write);
        let key = ("codex-work".to_string(), "gpt-x".to_string(), None);
        assert_eq!(
            costs_for()[&key],
            "28d: n=2 (small sample), 2 unsuccessful, median wall 30s, median input 10 tokens (2 reported)"
        );
        let mut sample = run.clone();
        sample.provider = Some("other".into());
        sample.usage = None;
        sample.id = "unreported".into();
        ran(&store, &sample, "other");
        sample.id = "future".into();
        sample.finished_at = Some(now + WEEK);
        ran(&store, &sample, "other");
        let other = ("other".to_string(), "gpt-x".to_string(), None);
        assert_eq!(
            costs_for()[&other],
            "28d: n=1 (small sample), 1 unsuccessful, median wall 30s, input unknown"
        );
        assert!(costs(&store, Action::Delegate, Mode::ReadOnly).is_empty());
        // Acceptance is scoped to the configuration, as costs are.
        for (id, config) in [("plain", None), ("old", Some("a")), ("new", Some("b"))] {
            let mut judged_run = sample.clone();
            judged_run.id = id.into();
            judged_run.provider = Some("scoped".into());
            judged_run.model = Some("gpt-x".into());
            judged_run.served_model = judged_run.model.clone();
            judged_run.finished_at = Some(now);
            judged_run.status = RunStatus::Succeeded;
            judged_run.local_config = config.map(String::from);
            ran(&store, &judged_run, "scoped");
            judged(&store, id, Verdict::Accepted);
        }
        let scores = evidence(&store, Action::Delegate, Mode::Write, None);
        for config in [None, Some("a"), Some("b")] {
            let key = (
                "scoped".to_string(),
                "gpt-x".to_string(),
                config.map(String::from),
            );
            assert_eq!(scores[&key].adopted, Share { of: 1, yes: 1 });
        }
        // No model, a model literally called default and a qualified Pi
        // model are three routes. A reversed clock cannot time one.
        sample.finished_at = Some(now);
        sample.started_at = Some(now + 1);
        for model in ["", "default", "vllm/small"] {
            sample.id = format!("case-{model}");
            sample.model = (!model.is_empty()).then(|| model.to_string());
            ran(&store, &sample, "other");
        }
        let by_route = summary(&store, WEEK, By::Route);
        for key in ["other/", "other/default", "other/vllm/small", "other/gpt-x"] {
            let row = by_route.groups.iter().find(|r| r.key == key).unwrap();
            assert_eq!(row.runs, 1);
            assert_eq!(row.median_secs, (key == "other/gpt-x").then_some(30));
        }

        // A missing kind differs from a recorded Unknown. Neither cancellations
        // nor successful runs contribute to the total, even after recovery.
        for (i, (status, kind)) in [
            (RunStatus::Failed, Some(FailureKind::TransportError)),
            (RunStatus::Failed, Some(FailureKind::TransportError)),
            (RunStatus::TimedOut, Some(FailureKind::Timeout)),
            (RunStatus::Interrupted, None),
            (RunStatus::Failed, Some(FailureKind::Unknown)),
            (RunStatus::Cancelled, Some(FailureKind::Cancelled)),
            (RunStatus::Succeeded, None),
        ]
        .into_iter()
        .enumerate()
        {
            run.id = format!("k{i}");
            run.status = status;
            run.error = kind.map(|k| Failure::new(k, "SECRET raw"));
            ran(&store, &run, "kinds");
            ran(&store, &run, "kinds");
        }
        let s = summary(&store, WEEK, By::Provider);
        let g = s.groups.iter().find(|g| g.key == "kinds").unwrap();
        assert_eq!((g.failed, g.cancelled, g.succeeded), (5, 1, 1));
        assert_eq!(g.failures.values().sum::<u32>(), g.failed);
        let readable = super::text(&s);
        assert!(
            readable.contains("failures: timeout 1, transport_error 2, unknown 1, unrecorded 1")
        );
        assert!(!readable.contains("SECRET"));
        let _ = fs::remove_dir_all(&top);
    }

    #[test]
    fn a_cache_write_total_names_the_input_it_covers() {
        let top = std::env::temp_dir().join(format!(
            "oms-writes-{}-{}",
            std::process::id(),
            crate::millis()
        ));
        fs::create_dir(&top).unwrap();
        let now = crate::now();
        // The group of two runs as a client sees it, each run given as its input, read
        // and written tokens. None is no report; a row from before writes were kept has
        // no count either.
        let group = |name: &str, runs: [(u64, Option<u64>, Option<u64>); 2]| {
            let store = Store::open(&top.join(name)).unwrap();
            for (id, (input, read, write)) in ["a", "b"].into_iter().zip(runs) {
                let mut run = RunRecord::new(
                    id.into(),
                    Action::Ask,
                    Mode::ReadOnly,
                    "task".into(),
                    "/tmp".into(),
                );
                run.provider = Some("login".into());
                run.status = RunStatus::Succeeded;
                run.finished_at = Some(now);
                run.usage = Some(Usage {
                    input_tokens: input,
                    cached_tokens: read.unwrap_or_default(),
                    cached_tokens_known: read.map(|_| true),
                    cache_write_tokens: write,
                    ..Usage::default()
                });
                ran(&store, &run, "provider");
            }
            let s = summary(&store, WEEK, By::Login);
            (serde_json::to_value(&s.groups[0]).unwrap(), text(&s))
        };
        let one = (100, Some(10), Some(40));
        let zero = (100, Some(0), Some(0));
        let blank = (0, Some(0), Some(0));
        let rest = |write| (900, Some(0), write);
        // The same 40 written, of all the input and of a tenth of it.
        let (total, _) = group("total", [one, rest(Some(0))]);
        let (subtotal, said) = group("subtotal", [one, rest(None)]);
        assert_ne!(total, subtotal, "a subtotal looks like a total: {said}");

        let whole = "1000 input covered";
        let part = "partial: 100 of 1000 input covered";
        let nothing = "partial: 0 of 900 input covered";
        for (name, runs, written, covered, label) in [
            ("total", [one, rest(Some(0))], 40, 1000, whole),
            ("subtotal", [one, rest(None)], 40, 100, part),
            ("zero", [zero, rest(Some(0))], 0, 1000, whole),
            ("some-zero", [zero, rest(None)], 0, 100, part),
            // More than the input that was not read is no count.
            ("excess", [one, (900, Some(890), Some(11))], 40, 100, part),
            // A call that failed can report nothing but zeroes.
            ("no-input", [blank, (900, None, None)], 0, 0, nothing),
        ] {
            // Runs settled again under the same name count once.
            let (group, said) = group(name, runs);
            assert_eq!(group["runs"], 2, "{name}");
            assert_eq!(group["cache_write_tokens"], written, "{name}");
            assert_eq!(group["cache_write_input"], covered, "{name}");
            let line = format!("; {written} input tokens reported written to cache ({label})");
            assert!(said.contains(&line), "{name}: {said}");
        }
        // Historical rows can predate normalization. Discard an impossible pair
        // together, just as in request totals; do not give its write full room.
        let store = Store::open(&top.join("total")).unwrap();
        let ledger = place(&store, "runs.jsonl");
        let raw = fs::read_to_string(&ledger).unwrap();
        let invalid = raw.replace(r#""cached_tokens":10,"#, r#""cached_tokens":101,"#);
        assert_ne!(raw, invalid);
        fs::write(&ledger, invalid).unwrap();
        let g = &summary(&store, WEEK, By::Login).groups[0];
        assert_eq!((g.cache_read_input, g.cache_write_input), (900, 900));
        assert_eq!(g.cache_write_tokens, Some(0));
        let (none, said) = group("none", [(100, Some(0), None), rest(None)]);
        assert!(none["cache_write_tokens"].is_null(), "unknown is not zero");
        assert_eq!(none["cache_write_input"], 0);
        assert!(!said.contains("written to cache"), "{said}");
        // A run corrected with its count joins the total and what it covers, once.
        let (fixed, _) = group("subtotal", [one, rest(Some(7))]);
        assert_eq!(fixed["input_tokens"], 1000);
        assert_eq!(fixed["cache_write_tokens"], 47);
        assert_eq!(fixed["cache_write_input"], 1000);
        let _ = fs::remove_dir_all(&top);
    }
}
