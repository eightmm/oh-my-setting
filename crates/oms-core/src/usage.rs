//! What runs and plan readings were, kept apart from the runs themselves, which go after
//! `keep_runs`: one line per ended run and per verdict, and one per reading of a plan
//! that changed. Ids, names of logins and models, kinds, counts and times only: no task,
//! report, path, account or provider message, so nothing a secret could hide in.
use crate::{
    quota::Quota,
    store::Store,
    types::{Action, FailureKind, Mode, RunRecord, RunStatus, Usage, Verdict},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

/// A file is moved aside at this size, and the one moved aside before goes.
const MOST_BYTES: u64 = 2 << 20;
/// How far back a summary may look; older rows are gone anyway by then, mostly.
pub const LONGEST: i64 = 90 * 86_400;
pub const WEEK: i64 = 7 * 86_400;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "row", rename_all = "snake_case")]
enum Row {
    Run(Ran),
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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Ran {
    id: String,
    /// The login's name in OMS, such as `codex-work`; never the account behind it.
    login: String,
    provider: String,
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_config: Option<String>,
    action: Action,
    mode: Mode,
    status: RunStatus,
    failure: Option<FailureKind>,
    created: i64,
    started: Option<i64>,
    finished: i64,
    /// Logins tried before the one that ended it.
    fallbacks: usize,
    verified: Option<bool>,
    patch: bool,
    input_tokens: u64,
    output_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cached_tokens: Option<u64>,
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
fn record(store: &Store, row: &Row) {
    if let Ok(_guard) = store.hold("usage-runs.lock", "is recording usage") {
        append(&place(store, "runs.jsonl"), row);
    }
}

fn append(file: &Path, row: &impl Serialize) -> bool {
    let Ok(mut line) = serde_json::to_vec(row) else {
        return false;
    };
    line.push(b'\n');
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if fs::metadata(file).is_ok_and(|m| m.len() >= MOST_BYTES)
        && fs::rename(file, file.with_extension("jsonl.1")).is_err()
    {
        return false;
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
        .and_then(|mut out| out.write_all(&line))
        .is_ok()
}

/// The rows of both files, the older first; a line that does not parse is skipped.
fn rows<T: for<'a> Deserialize<'a>>(file: &Path, mut accept: impl FnMut(T)) {
    for path in [file.with_extension("jsonl.1").as_path(), file] {
        if let Ok(text) = fs::read_to_string(path) {
            text.lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .for_each(&mut accept);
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

/// An agent's run that ended, by the login and provider that ran it last.
pub fn ran(store: &Store, run: &RunRecord, provider: &str) {
    let (Some(login), Some(finished)) = (&run.provider, run.finished_at) else {
        return;
    };
    if matches!(run.action, Action::Job | Action::Remote) || run.status.is_live() {
        return;
    }
    let usage = run.usage.clone().unwrap_or_default();
    let row = Row::Run(Ran {
        id: run.id.clone(),
        login: login.clone(),
        provider: provider.into(),
        // Names only: a provider's own text could carry anything.
        model: [&run.served_model, &run.model]
            .into_iter()
            .flatten()
            .find(|m| identifier(m))
            .cloned(),
        local_config: run.local_config.clone(),
        action: run.action,
        mode: run.mode,
        status: run.status,
        failure: run.error.as_ref().map(|e| e.kind),
        created: run.created_at,
        started: run.started_at,
        finished,
        fallbacks: run.attempts.len(),
        verified: run.verified.as_ref().map(|v| v.passed),
        patch: run.patch.is_some(),
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cached_tokens: (1..=usage.input_tokens)
            .contains(&usage.cached_tokens)
            .then_some(usage.cached_tokens),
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

pub fn applied(store: &Store, id: &str) {
    let row = Row::Applied {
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
    /// Positive provider cache reads, included in input. Missing or zero
    /// cannot establish whether a provider reports cache usage at all.
    pub cached_tokens: Option<u64>,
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
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Summary {
    pub since: i64,
    pub by: By,
    /// Counted from OMS's own records of runs that ended.
    pub groups: Vec<Group>,
    /// As each provider reported its plan; a change is kept, a repeat is not.
    pub quota: Vec<Trend>,
}

fn history(store: &Store, since: i64) -> impl Iterator<Item = (Ran, Option<Verdict>, bool)> {
    let mut runs: HashMap<String, Ran> = HashMap::new();
    let mut verdicts: HashMap<String, Verdict> = HashMap::new();
    let mut applied: HashSet<String> = HashSet::new();
    rows(&place(store, "runs.jsonl"), |row| match row {
        // A run settled twice, as after a recovery, counts once, as it was last.
        Row::Run(r) if r.finished >= since => {
            runs.insert(r.id.clone(), r);
        }
        Row::Run(_) => {}
        Row::Verdict { id, verdict, .. } => {
            verdicts.insert(id, verdict);
        }
        Row::Applied { id, .. } => {
            applied.insert(id);
        }
    });
    runs.into_values().map(move |r| {
        let judged = verdicts.get(&r.id).copied();
        let used = applied.contains(&r.id);
        (r, judged, used)
    })
}

/// Measurements for an explicit dry run only. Include unsuccessful requests
/// and time spent queued or trying fallbacks. The ledger knows the final login,
/// not the cost of individual attempts or subsequent integration work.
#[derive(Default)]
struct Cost {
    elapsed: Vec<u64>,
    input: Vec<u64>,
    unsuccessful: usize,
    accepted: Share,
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

    fn count(&mut self, accepted: bool) {
        self.of += 1;
        self.yes += u32::from(accepted);
    }
}

fn adoption(r: &Ran, verdict: Option<Verdict>, applied: bool) -> Option<bool> {
    if r.status != RunStatus::Succeeded {
        return None;
    }
    match verdict {
        Some(Verdict::Accepted) => Some(true),
        Some(Verdict::Rejected) => Some(false),
        None if applied && r.patch => Some(true),
        _ => None,
    }
}

impl Cost {
    fn describe(mut self) -> String {
        let n = self.elapsed.len();
        let median = |v: &mut [u64]| {
            v.sort_unstable();
            v[(v.len() - 1) / 2].midpoint(v[v.len() / 2])
        };
        let caution = if n < 8 { " (small sample)" } else { "" };
        let seconds = median(&mut self.elapsed);
        let input = match self.input.len() {
            0 => "input unknown".into(),
            count => format!(
                "median input {} tokens ({count} reported)",
                median(&mut self.input)
            ),
        };
        format!(
            "28d: n={n}{caution}, {} unsuccessful, median wall {seconds}s, {input}",
            self.unsuccessful
        )
    }
}

/// Login, model and, for a model on a computer of the user's, its configuration.
/// Evidence about one is none about another.
pub(crate) type RouteKey = (String, String, Option<String>);
type RouteCosts = HashMap<RouteKey, (String, Share)>;

pub(crate) fn costs(store: &Store, action: Action, mode: Mode) -> RouteCosts {
    let mut costs = HashMap::new();
    let now = crate::now();
    for (r, verdict, applied) in history(store, now - 4 * WEEK) {
        if r.action != action
            || r.mode != mode
            || r.status.is_live()
            || r.finished > now
            || r.created < 0
            || r.finished < r.created
        {
            continue;
        }
        let accepted = adoption(&r, verdict, applied);
        let Some(model) = r.model else { continue };
        let key = (r.login, crate::served::outcome_key(&model), r.local_config);
        let cost = costs.entry(key).or_insert_with(Cost::default);
        if let Some(accepted) = accepted {
            cost.accepted.count(accepted);
        }
        cost.elapsed.push((r.finished - r.created) as u64);
        cost.unsuccessful += usize::from(r.status != RunStatus::Succeeded);
        // Older rows used zero for an absent provider report.
        if r.input_tokens != 0 {
            cost.input.push(r.input_tokens);
        }
    }
    costs
        .into_iter()
        .map(|(k, mut c)| {
            let share = std::mem::take(&mut c.accepted);
            (k, (c.describe(), share))
        })
        .collect()
}

/// A reply alone is no evidence. Only explicit decisions or actual patch
/// adoption count; a failed check may be infrastructure, not model quality.
pub(crate) fn outcomes(store: &Store, action: Action, mode: Mode) -> HashMap<RouteKey, Share> {
    let mut out = HashMap::new();
    let now = crate::now();
    for (r, verdict, applied) in history(store, now - 4 * WEEK) {
        if r.action != action
            || r.mode != mode
            || r.status != RunStatus::Succeeded
            || r.finished > now
        {
            continue;
        }
        let Some(accepted) = adoption(&r, verdict, applied) else {
            continue;
        };
        let Some(model) = r.model else { continue };
        let n = out
            .entry((r.login, crate::served::outcome_key(&model), r.local_config))
            .or_insert_with(Share::default);
        n.count(accepted);
    }
    out
}

pub fn summary(store: &Store, since_secs: i64, by: By) -> Summary {
    let now = crate::now();
    let since = now - since_secs.clamp(60, LONGEST);
    let mut groups: BTreeMap<String, (Group, Vec<i64>, i64)> = BTreeMap::new();
    for (r, verdict, applied) in history(store, since) {
        if r.finished > now || r.status.is_live() {
            continue;
        }
        let key = match by {
            By::Provider => r.provider,
            By::Login => r.login,
            // Login IDs cannot contain '/'. Never attribute an unnamed model
            // to a real model called `default`.
            By::Route => format!("{}/{}", r.login, r.model.as_deref().unwrap_or_default()),
            By::Model => format!("{}/{}", r.provider, r.model.as_deref().unwrap_or("default")),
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
        if let Some(started) = r.started
            && r.created >= 0
            && (r.created..=r.finished).contains(&started)
        {
            took.push(r.finished - started);
            *waited += started - r.created;
        }
        if let Some(passed) = r.verified {
            g.verified.of += 1;
            g.verified.yes += u32::from(passed);
        }
        if r.patch {
            g.patches += 1;
            let taken = matches!(
                verdict,
                Some(Verdict::Accepted | Verdict::PartiallyAccepted)
            );
            if applied || verdict.is_some() {
                g.adopted.of += 1;
                g.adopted.yes += u32::from(taken || applied);
            }
        }
        g.input_tokens = g.input_tokens.saturating_add(r.input_tokens);
        g.output_tokens = g.output_tokens.saturating_add(r.output_tokens);
        if let Some(read) = r.cached_tokens.filter(|n| (1..=r.input_tokens).contains(n)) {
            g.cached_tokens = Some(g.cached_tokens.unwrap_or_default().saturating_add(read));
        }
        if let Some(c) = r.credits {
            g.credits = Usage::add_credits(g.credits, c);
        }
    }
    let mean = |v: &[i64]| (!v.is_empty()).then(|| v.iter().sum::<i64>() / v.len() as i64);
    let groups = groups
        .into_iter()
        .map(|(key, (mut g, mut took, waited))| {
            g.key = key;
            if !took.is_empty() {
                took.sort_unstable();
                g.median_secs = mean(&took[(took.len() - 1) / 2..=took.len() / 2]);
                g.mean_secs = mean(&took);
                g.mean_wait_secs = Some(waited / took.len() as i64);
            }
            g
        })
        .collect();
    let mut trends: BTreeMap<(String, String), Trend> = BTreeMap::new();
    rows(&place(store, "quota.jsonl"), |r: Reading| {
        if r.at < since || r.at > now {
            return;
        }
        let t = trends
            .entry((r.login, r.window))
            .or_insert_with_key(|(login, window)| Trend {
                login: login.clone(),
                window: window.clone(),
                readings: 0,
                first_at: r.at,
                first_used: r.used,
                last_at: r.at,
                last_used: r.used,
                resets_at: r.resets_at,
            });
        t.readings += 1;
        if r.at >= t.last_at {
            (t.last_at, t.last_used, t.resets_at) = (r.at, r.used, r.resets_at);
        }
    });
    Summary {
        since,
        by,
        groups,
        quota: trends.into_values().collect(),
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
                format!("{a} adopted")
            });
            let s = if g.patches == 1 { "" } else { "es" };
            parts.push(format!("{} patch{s}, {adopted}", g.patches));
        }
        if g.input_tokens > 0 || g.output_tokens > 0 {
            parts.push(format!(
                "{} tokens in, {} out as providers reported",
                g.input_tokens, g.output_tokens
            ));
            if let Some(read) = g.cached_tokens {
                parts.push(format!("{read} input tokens reported read from cache"));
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
        out.push(line);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Failure;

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
        assert_eq!(summary(&store, WEEK, By::Login).groups[0].runs, 1);
        let mut other = run.clone();
        other.id = "r2".into();
        other.started_at = Some(now - 10);
        // A record without cache evidence stays compatible with older ledgers.
        other.usage.as_mut().unwrap().cached_tokens = 0;
        ran(&store, &other, "codex");
        let two = &summary(&store, WEEK, By::Login).groups[0];
        assert_eq!(two.cached_tokens, Some(4));
        assert_eq!(two.credits, Some(f64::MAX));
        assert_eq!((two.median_secs, two.mean_wait_secs), (Some(20), Some(10)));
        other.provider = Some("pi".into());
        other.started_at = None;
        other.usage.as_mut().unwrap().cached_tokens = 11;
        ran(&store, &other, "pi");
        let queued = &summary(&store, WEEK, By::Login).groups[1];
        assert_eq!((queued.median_secs, queued.mean_wait_secs), (None, None));
        assert_eq!(queued.cached_tokens, None, "cannot exceed input");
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
            costs_for()[&key].0,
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
            costs_for()[&other].0,
            "28d: n=1 (small sample), 1 unsuccessful, median wall 30s, input unknown"
        );
        assert!(costs(&store, Action::Delegate, Mode::ReadOnly).is_empty());
        // Acceptance is scoped to the configuration, as costs are.
        for (id, config) in [("plain", None), ("old", Some("a")), ("new", Some("b"))] {
            let mut judged_run = sample.clone();
            judged_run.id = id.into();
            judged_run.provider = Some("scoped".into());
            judged_run.model = Some("gpt-x".into());
            judged_run.finished_at = Some(now);
            judged_run.status = RunStatus::Succeeded;
            judged_run.local_config = config.map(String::from);
            ran(&store, &judged_run, "scoped");
            judged(&store, id, Verdict::Accepted);
        }
        let scores = outcomes(&store, Action::Delegate, Mode::Write);
        for config in [None, Some("a"), Some("b")] {
            let key = (
                "scoped".to_string(),
                "gpt-x".to_string(),
                config.map(String::from),
            );
            assert_eq!(scores[&key], Share { of: 1, yes: 1 });
            assert_eq!(costs_for()[&key].1, scores[&key]);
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
}
