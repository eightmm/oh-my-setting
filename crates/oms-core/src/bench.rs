//! A measured number tied to the code that gave it, and what it is compared with.
//! One file of records per project, in the state directory.
use crate::{
    cluster::is_kind,
    projects::ago,
    remote, scrub, slurm,
    store::{Store, write_atomic},
    types::{Failure, Result},
    workspace,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::LazyLock,
};

mod query;
mod report;
pub use query::{CSV, assess, assess_seeds, csv, select};
pub use report::{Report, metrics};

const MOST_RECORDS: usize = 1000;
/// Of the output, the end is where a command says what came out.
const MOST_TAIL: usize = 1 << 20;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Record {
    pub name: String,
    pub metric: String,
    /// None for a command that failed, or gave no number that can be compared.
    pub value: Option<f64>,
    /// Absent for older readings and for a rejected value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_source: Option<ValueSource>,
    /// What was printed after the number: `%` on it, ` ms` behind a space, empty for
    /// nothing. None in records made before it, and without a value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub lower: bool,
    pub command: String,
    /// `local` or the registered name.
    pub machine: String,
    /// None for a job: Slurm chose its node.
    pub computer: Option<String>,
    /// Slurm's number.
    pub job: Option<String>,
    /// Of one task of a job; unknown where nobody counted.
    pub gpus: Option<u64>,
    /// The kind of GPU Slurm gave the job, as `a100`; unknown where it named none.
    #[serde(default)]
    pub gpu_type: Option<String>,
    /// What `oms on --data` gave the run, whatever the conditions say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset: Option<remote::Dataset>,
    /// The commit that was checked out, and the files that differed from it.
    pub commit: Option<String>,
    pub changed: usize,
    /// The exact files, as a tree. None when unknown or changed there.
    /// Earlier imports could store the commit ID if no tree was available.
    pub tree: Option<String>,
    pub started_at: i64,
    pub secs: i64,
    pub exit: i32,
    /// A category, not untrusted command output or paths from the report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
    /// Optional references supplied by a local report, not comparison conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_experiment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    /// What decides which conditions must match. Records made before it have none.
    #[serde(default)]
    pub kind: Option<Kind>,
    /// What the user or the results file said about the run, as text.
    #[serde(default)]
    pub conditions: BTreeMap<String, String>,
    /// The project's directory name.
    #[serde(default)]
    pub repository: Option<String>,
    /// The directory it ran in on another machine.
    #[serde(default)]
    pub workspace: Option<String>,
    /// The command elsewhere it was read from; read again, it replaces this record.
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_id: Option<String>,
    /// Where the local measurement or import was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<std::path::PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<std::path::PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mlflow_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// Repeated on each member so the loss of even the first row is detectable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expected_metrics: Vec<String>,
}

impl Record {
    pub fn id(&self) -> Option<&str> {
        self.from.as_deref().or(self.local_id.as_deref())
    }

    /// The raw value remains readable even if its execution did not finish.
    fn measured(&self) -> Option<f64> {
        self.value
            .filter(|v| v.is_finite() && !self.partial && self.exit == 0 && self.failure.is_none())
    }

    /// A damaged batch still occupies its place in the time series even when
    /// the missing sibling was the metric being monitored.
    pub(crate) fn covers(&self, metric: &str) -> bool {
        self.metric == metric || self.partial && self.expected_metrics.iter().any(|m| m == metric)
    }

    pub fn local_id() -> String {
        format!("b{:016x}", remote::fresh())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Throughput, latency: the hardware and the precision decide it.
    Speed,
    /// Accuracy, loss: the data and the evaluation decide it, not the GPU.
    Quality,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueSource {
    Output,
    Report,
}

/// How far two runs can be compared; worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Incomparable,
    Unknown,
    PartiallyComparable,
    Comparable,
}

impl Level {
    fn words(self) -> &'static str {
        match self {
            Level::Incomparable => "incomparable",
            Level::Unknown => "unknown",
            Level::PartiallyComparable => "partially_comparable",
            Level::Comparable => "comparable",
        }
    }
}

/// The end of some output, in memory only.
#[derive(Default)]
pub struct Tail {
    bytes: Vec<u8>,
    cut: bool,
    stderr: bool,
}

impl Tail {
    /// A line that stdout left open does not go on with what came on stderr, nor the
    /// other way around: `rate: 80` and `5 warnings` are no `rate: 805`.
    pub fn push(&mut self, chunk: &[u8], stderr: bool) {
        if self.stderr != stderr && self.bytes.last().is_some_and(|b| *b != b'\n') {
            self.bytes.push(b'\n');
        }
        self.stderr = stderr;
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() > 2 * MOST_TAIL {
            self.bytes.drain(..self.bytes.len() - MOST_TAIL);
            self.cut = true;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Without a first line that the cut may have split.
    pub fn text(&self) -> String {
        let start = self.bytes.len().saturating_sub(MOST_TAIL);
        let text = String::from_utf8_lossy(&self.bytes[start..]);
        match text.split_once('\n') {
            Some((_, rest)) if self.cut || start > 0 => rest.into(),
            _ => text.into_owned(),
        }
    }
}

/// The last number that follows the whole name, as `name: 1`, `name = 1`, `name 1`
/// or `"name": 1`, with an exponent, and the rest of its line. Not finite is possible.
pub fn read_value<'a>(text: &'a str, metric: &str) -> Option<(&'a str, &'a str)> {
    let number =
        r"[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?|(?i:[+-]?(?:nan|inf(?:inity)?))\b";
    let name = regex::escape(metric);
    let pattern =
        format!(r#"(?m)(?:^|[^A-Za-z0-9_]){name}(["']?[ \t]*[:=]?[ \t]*["']?)({number})"#);
    // Nothing between the name and the digits means the name goes on: `loss12`.
    let found = Regex::new(&pattern)
        .ok()?
        .captures_iter(text)
        .filter(|c| !c[1].is_empty())
        .last()?
        .get(2)?;
    let rest = text[found.end()..].split(['\n', '\r']).next()?;
    Some((found.as_str(), rest))
}

/// What can follow a number on its line.
static AFTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        // More of the number: `1,234`, `1.2.3`, `1:30`, `1m30s`, `1.2x10^3`.
        // A complete exponent was already consumed. `1.2e-` is not 1.2 in units of e.
        r"^(?:([,._'][0-9]|:[0-9]{2}|[eE][+-]|[\p{L}×]+[+-]?[0-9])",
        // Another number beside it: `0.5/0.4`.
        r"|[ \t]*/[ \t]*[0-9]*\.[0-9]",
        // A unit on it, or the total it is a part of: `%`, `ms`, `/s`, `/50`.
        r"|[ \t]*([%°]\p{L}*|/[ \t]*[0-9]+)|([\p{L}/][\p{L}0-9/%°]*)",
        // One behind a space: a word that no other word, number or name follows.
        r"|[ \t]*([ \t]\p{L}[\p{L}/%°]*)[ \t]*(?:$|[^\s\p{L}0-9_:=/%°]))",
    ))
    .expect("static pattern")
});

const UNIT_BYTES: usize = 24;

/// The unit printed after a number, with a space before it if it had one; empty for none.
/// None where the number itself goes on: its first digits are another number.
fn unit(number: &str, rest: &str) -> Option<String> {
    let Some(found) = AFTER.captures(rest) else {
        return Some(String::new());
    };
    if found.get(1).is_some() {
        // After a fraction a comma only separates: `0.5,0.4`.
        return (number.contains('.') && rest.starts_with(',')).then(String::new);
    }
    let unit = found.iter().skip(2).flatten().next();
    let unit = unit.map_or("", |m| m.as_str()).replace('\t', " ");
    // The output is not ours: what is too long for a unit, or a credential, is not kept.
    let fine = unit.len() <= UNIT_BYTES && scrub::redact(&unit) == unit;
    Some(if fine { unit } else { String::new() })
}

/// The value of a finished command with its unit, and the exit code `bench` gives, with a
/// word for the reader. One that failed is not read; one that gave no number is no success.
pub fn settle(text: &str, metric: &str, exit: i32) -> (Option<(f64, String)>, i32, Option<String>) {
    if exit != 0 {
        return (None, exit, None);
    }
    let Some((number, rest)) = read_value(text, metric) else {
        let why = format!("no number for `{metric}` in the output");
        return (None, 1, Some(why));
    };
    let value = number.parse().unwrap_or(f64::NAN);
    let why = match unit(number, rest) {
        // A nonzero mantissa can round to zero when parsed as f64. It is not a zero loss.
        Some(_)
            if value == 0.0
                && number
                    .bytes()
                    .take_while(|b| !matches!(b, b'e' | b'E'))
                    .any(|b| matches!(b, b'1'..=b'9')) =>
        {
            "too small to represent as a nonzero number".into()
        }
        Some(unit) if value.is_finite() => return (Some((value, unit)), 0, None),
        Some(_) => format!("{value}, not a finite number"),
        None => {
            let more = rest.split_whitespace().next().unwrap_or_default();
            let shown = scrub::redact(&format!("{number}{more}")).into_owned();
            format!(
                "{}, not a plain number",
                scrub::head(&shown, CONDITION_BYTES)
            )
        }
    };
    let why = format!("{metric} is {why}: no value recorded");
    (None, 1, Some(why))
}

/// The mark of a non-finite number in a results file once it can be read.
const NOT_FINITE: &str = "oms-v2 not finite: ";

/// Conditions a results file may hold without being asked, and where; other places
/// only with `--pick`, as a metric at the top may share a condition's name.
const KNOWN: [(&str, &str); 16] = [
    ("dataset", "dataset.name"),
    ("dataset_version", "dataset.version"),
    ("split", "dataset.split"),
    ("dataset_fingerprint", "dataset.fingerprint"),
    ("gpu_model", "hardware.gpu_model"),
    ("gpu_count", "hardware.gpu_count"),
    ("cpu_model", "hardware.cpu_model"),
    ("cpu_count", "hardware.cpu_count"),
    ("compiler", "runtime.compiler"),
    ("dependencies", "runtime.dependencies"),
    ("cuda", "runtime.cuda"),
    ("driver", "runtime.driver"),
    ("precision", "runtime.precision"),
    ("seed", "configuration.seed"),
    ("batch_size", "configuration.batch_size"),
    ("evaluation_budget", "configuration.evaluation_budget"),
];

/// `KEY=VALUE`, as given with `--set` or `--pick`.
pub fn pair(text: &str) -> Result<(String, String)> {
    let bad = || Failure::invalid(format!("`{text}` is no KEY=VALUE"));
    let (key, value) = text.split_once('=').ok_or_else(bad)?;
    let key = key.trim().to_ascii_lowercase();
    let fine = |c: char| c.is_ascii_alphanumeric() || "_.-".contains(c);
    if key.is_empty() || !key.chars().all(fine) || value.trim().is_empty() {
        return Err(bad());
    }
    Ok((key, condition(value)))
}

const CONDITION_BYTES: usize = 200;

fn condition(value: &str) -> String {
    scrub::head(&scrub::redact(value.trim()), CONDITION_BYTES).into()
}

/// A field by its whole name, else by its dotted path.
fn field<'a>(json: &'a Value, path: &str) -> Option<&'a Value> {
    json.get(path).or_else(|| {
        let (first, rest) = path.split_once('.')?;
        field(json.get(first)?, rest)
    })
}

/// Text that compares the same for `4` and `4.0`; None for what is no single value.
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(condition(s)),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => n.to_string(),
        }),
        _ => None,
    }
}

/// Numeric evidence from an already verified JSON report, using the same
/// finality and finiteness rules as an ordinary benchmark import.
pub(crate) fn report_number(text: &str, metric: &str) -> Option<f64> {
    read_fields(&parse_meta(text).ok()?, metric, &[]).ok()?.1
}

fn parse_meta(text: &str) -> std::result::Result<Value, String> {
    serde_json::from_str(text).or_else(|e| {
        // Python writes NaN where JSON has none; only the fields read must be finite.
        serde_json::from_str(&mark_not_finite(text)).map_err(|marked| match () {
            () if text.trim().is_empty() => "is empty".into(),
            () if marked.is_eof() => "ends too early: the output is incomplete".into(),
            () => format!("is no JSON ({e})"),
        })
    })
}

/// The conditions in a results file, those asked for by path, and the metric's value
/// when the file has it. A reason for the reader when it cannot be used.
fn read_fields(
    json: &Value,
    metric: &str,
    picks: &[(String, String)],
) -> std::result::Result<(BTreeMap<String, String>, Option<f64>), String> {
    // A producer can finish writing a valid JSON snapshot before the run ends.
    let status = json["status"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if matches!(
        status.as_str(),
        "failed" | "error" | "cancelled" | "canceled" | "timeout" | "timed_out" | "out_of_memory"
    ) {
        return Err("is marked unsuccessful".into());
    }
    if json["final"] == false
        || matches!(
            status.as_str(),
            "partial" | "incomplete" | "running" | "pending" | "interrupted"
        )
    {
        return Err("is marked incomplete".into());
    }
    let not_finite = |v: &Value| {
        v.as_str()
            .and_then(|s| s.strip_prefix(NOT_FINITE))
            .map(String::from)
    };
    let mut found = BTreeMap::new();
    let wanted = KNOWN.iter().map(|&(k, p)| (k, p, false));
    let picked = picks.iter().map(|(k, p)| (&k[..], &p[..], true));
    for (key, path, needed) in wanted.chain(picked) {
        let v = field(json, path);
        if let Some(word) = v.and_then(not_finite) {
            return Err(format!("has {path} = {word}, not a finite number"));
        }
        match v.and_then(scalar) {
            Some(v) => found.insert(key.to_string(), v),
            None if needed => return Err(format!("has no value at `{path}`")),
            None => None,
        };
    }
    let value = field(json, metric).or_else(|| field(json, &format!("metrics.{metric}")));
    let number = |v: &Value| match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.strip_prefix(NOT_FINITE).unwrap_or(s).trim().parse().ok(),
        _ => None,
    };
    let value = match value {
        None => None,
        Some(v) => match number(v) {
            Some(n) if n.is_finite() => Some(n),
            _ => {
                // It can be a list as long as the file, or hold a credential.
                let shown = not_finite(v).unwrap_or_else(|| {
                    let safe = scrub::redact(&v.to_string()).into_owned();
                    scrub::head(&safe, CONDITION_BYTES).to_owned()
                });
                return Err(format!("has {metric} = {shown}, not a finite number"));
            }
        },
    };
    Ok((found, value))
}

/// Bare NaN and Infinity as marked strings; nothing inside a string changes.
fn mark_not_finite(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    let (mut quoted, mut escaped) = (false, false);
    while let Some(c) = rest.chars().next() {
        let word = ["NaN", "-Infinity", "Infinity"].into_iter();
        if let Some(word) = word.filter(|_| !quoted).find(|w| rest.starts_with(w)) {
            out.push_str(&format!(r#""{NOT_FINITE}{word}""#));
            rest = &rest[word.len()..];
            continue;
        }
        if c == '"' && !escaped {
            quoted = !quoted;
        }
        escaped = quoted && c == '\\' && !escaped;
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// What tells a file that was written apart from one that was not: its time to the
/// nanosecond, size and inode. None for no file.
pub fn stamp(path: &Path) -> Option<(i64, i64, u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(path).ok()?;
    Some((m.mtime(), m.mtime_nsec(), m.size(), m.ino()))
}

/// The trees of commits, none for one that is not here, so that code here and elsewhere
/// compares.
pub async fn trees(cwd: &Path, commits: &[&str]) -> Vec<Option<String>> {
    let names: String = commits.iter().map(|c| format!("{c}^{{tree}}\n")).collect();
    let args = ["cat-file", "--batch-check=%(objectname)"];
    let said = workspace::git_with(cwd, &args, &[], names.into_bytes()).await;
    let said = said.unwrap_or_default();
    let mut said = said.lines().map(|l| (!l.contains(' ')).then(|| l.into()));
    commits.iter().map(|_| said.next().flatten()).collect()
}

/// Marks earlier results for display. A clean tree needs no private index, LFS
/// search or snapshot commit. This is never used to admit work or apply a patch.
pub async fn matching<'a>(
    cwd: &Path,
    store: &Store,
    commits: &[&'a str],
) -> std::collections::BTreeSet<&'a str> {
    let mut matches = std::collections::BTreeSet::new();
    if commits.is_empty() {
        return matches;
    }
    let args = [
        "status",
        "--porcelain=v2",
        "--no-renames",
        "--branch",
        "--no-ahead-behind",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ];
    let Ok(status) = workspace::git(cwd, &args, &[]).await else {
        return matches;
    };
    let Some(head) = status
        .lines()
        .find_map(|s| s.strip_prefix("# branch.oid "))
        .filter(|id| *id != "(initial)")
    else {
        return matches;
    };
    let changed = || status.lines().filter(|s| !s.starts_with("# "));
    let only_head = commits.iter().all(|c| *c == head);
    if changed().next().is_none() {
        if only_head {
            // Resolve the tree and recheck HEAD together. There is no other
            // revision to compare, even when several jobs used this commit.
            let args = ["rev-parse", "HEAD^{tree}", "HEAD"];
            if let Ok(seen) = workspace::git(cwd, &args, &[]).await
                && seen.lines().nth(1) == Some(head)
            {
                matches.insert(commits[0]);
            }
            return matches;
        }
        let mut revisions = Vec::with_capacity(commits.len() + 1);
        revisions.push(head);
        revisions.extend_from_slice(commits);
        let trees = trees(cwd, &revisions).await;
        if let Some(now) = trees[0].as_ref() {
            // Check HEAD again after looking up objects, including in linked worktrees.
            let seen = workspace::git(cwd, &["rev-parse", "--verify", "HEAD"], &[]).await;
            if seen.as_ref().is_ok_and(|s| s.trim() == head) {
                matches.extend(
                    commits
                        .iter()
                        .copied()
                        .zip(&trees[1..])
                        .filter_map(|(c, t)| (t.as_ref() == Some(now)).then_some(c)),
                );
            }
        }
        return matches;
    }
    // With only this HEAD to compare, one changed tracked file is conclusive
    // unless the working tree can have undone a staged change. A new private
    // file, unlike an edit to a tracked one, stays out of the shared tree.
    if only_head
        && changed().any(|s| {
            s.starts_with("1 .M N... ")
                || s.starts_with("1 M. N... ")
                || s.starts_with("1 .D N... ")
        })
    {
        return matches;
    }
    // An ordinary new file also rules out HEAD. Check paths relative to the
    // repository root and defer private files and large skipped inputs to identify.
    if only_head
        && changed().all(|s| s.starts_with("? "))
        && let Some(root) = workspace::root(cwd).await
        && changed().filter_map(|s| s.strip_prefix("? ")).any(|name| {
            !workspace::private(name)
                && workspace::found(&root, &workspace::unquote(name))
                    .is_some_and(|m| m.is_file() && m.len() <= workspace::MAX_FILE)
        })
    {
        return matches;
    }
    if let Ok((.., now)) = identify(cwd, store).await {
        matches.extend(
            commits
                .iter()
                .copied()
                .zip(trees(cwd, commits).await)
                .filter_map(|(c, t)| (t.as_ref() == Some(&now)).then_some(c)),
        );
    }
    matches
}

/// The project's name and the key of its file, the same as for its copies elsewhere.
pub async fn project(cwd: &Path) -> Result<(String, String)> {
    let found = workspace::project(cwd).await;
    let (name, objects) = found.ok_or_else(|| {
        Failure::invalid("bench needs a git repository: a number belongs to the code that gave it")
    })?;
    let key = remote::place(&name, &objects);
    Ok((name, key))
}

/// The commit, how many files differ from it, and the tree of the files as they are.
pub async fn identify(cwd: &Path, store: &Store) -> Result<(String, usize, String)> {
    // As it goes to another machine, without the new private files, so that a run
    // there and here on the same code have the same tree. An edit of a private file
    // stays here but was used here: it is part of the code of a run here.
    let sent = remote::snapshot(store, cwd).await?;
    Ok((sent.head, sent.changed + sent.edited, sent.here))
}

fn file(store: &Store, key: &str) -> std::path::PathBuf {
    store.bench().join(format!("{key}.jsonl"))
}

/// The file scopes a project. Timestamps are not identifiers: two measurements
/// may start in one second. Older rows without run IDs predate batch recording.
fn batches(rows: &[Record]) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut index = BTreeMap::new();
    for (i, r) in rows.iter().enumerate() {
        let next = groups.len();
        let at = match r.id() {
            Some(id) => *index.entry((&r.name, id, r.attempt)).or_insert(next),
            None => next,
        };
        if at == next {
            groups.push(Vec::new());
        }
        groups[at].push(i);
    }
    groups
}

/// Check the full set *before* a query filters it down to one metric. Never
/// discard a readable raw value merely because a sibling is absent or damaged.
pub fn load(store: &Store, key: &str) -> Vec<Record> {
    let text = std::fs::read_to_string(file(store, key)).unwrap_or_default();
    let mut rows: Vec<Record> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    for group in batches(&rows) {
        let first = &rows[group[0]];
        if first.expected_metrics.is_empty() && first.id().is_none() && group.len() == 1 {
            continue;
        }
        let names: BTreeSet<_> = group.iter().map(|&i| &rows[i].metric).collect();
        if group.len() != names.len()
            || !names.into_iter().eq(&first.expected_metrics)
            || group.iter().any(|&i| {
                let r = &rows[i];
                r.expected_metrics != first.expected_metrics
                    || group.len() > 1 && r.measured().is_none()
            })
        {
            for i in group {
                rows[i].partial = true;
            }
        }
    }
    rows
}

/// Read a former checkout's measurements without changing either project's identity.
/// A shared commit permits displaying a measurement, not reusing a remote checkout.
pub async fn with_history(
    store: &Store,
    cwd: &Path,
    key: &str,
    former: &Path,
) -> Result<Vec<Record>> {
    if !former.is_absolute()
        || former
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(Failure::invalid(
            "--history-from needs the original absolute repository root",
        ));
    }
    // A moved repository no longer has a .git there. Do not resolve whatever
    // might have taken its place, nor read a path supplied by the old project.
    let name = former
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Failure::invalid("missing original repository name"))?;
    let other = remote::place(name, &former.join(".git"));
    if other == key {
        return Err(Failure::invalid("that is already this project's history"));
    }
    let mut prior = load(store, &other);
    let ids: BTreeSet<_> = prior
        .iter()
        .filter_map(|r| r.commit.as_deref())
        .filter(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .take(MOST_RECORDS)
        .collect();
    if ids.is_empty() {
        return Err(Failure::invalid(
            "no benchmark history with commits at that root",
        ));
    }
    let input = ids.iter().map(|s| format!("{s}\n")).collect::<String>();
    let kinds = workspace::git_with(
        cwd,
        &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
        &[
            ("GIT_NO_LAZY_FETCH", Path::new("1")),
            ("GIT_NO_REPLACE_OBJECTS", Path::new("1")),
        ],
        input.into_bytes(),
    )
    .await?;
    let shared: BTreeSet<_> = kinds
        .lines()
        .filter_map(|line| line.strip_suffix(" commit"))
        .collect();
    prior.retain(|r| r.commit.as_deref().is_some_and(|id| shared.contains(id)));
    if prior.is_empty() {
        return Err(Failure::invalid(
            "no benchmark commit from that root is present here",
        ));
    }
    prior.extend(load(store, key));
    prior.sort_by_key(|r| r.started_at);
    Ok(prior)
}

/// An activity hint, not a measurement.
pub(crate) fn activity(store: &Store, root: &Path, since: i64, now: i64) -> Option<i64> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 16 * 1024;
    let path = file(store, &crate::projects::key(root)?);
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut f = std::fs::File::open(path).ok()?;
    // Include the preceding byte when the file is longer. Drop through its
    // first newline so a cut line can never masquerade as a whole record.
    let start = f.metadata().ok()?.len().saturating_sub(TAIL + 1);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    f.take(TAIL + 1).read_to_end(&mut bytes).ok()?;
    bytes
        .split(|&b| b == b'\n')
        .skip(usize::from(start > 0))
        .filter_map(|line| serde_json::from_slice::<Record>(line).ok())
        .map(|row| row.started_at)
        .filter(|at| (since..=now).contains(at))
        .max()
}

/// Whether two records are one reading: the same benchmark and metric read from the
/// same command elsewhere.
pub fn same_reading(a: &Record, b: &Record) -> bool {
    a.from.is_some()
        && a.from == b.from
        && a.attempt == b.attempt
        && a.name == b.name
        && a.metric == b.metric
}

/// Publish a batch under one lock. A failed re-read of the same remote
/// attempt cannot erase a useful measurement. Unknown old fields survive.
pub fn save(store: &Store, key: &str, records: &mut [Record]) -> Result<bool> {
    if records.is_empty()
        || records.len() > 32
        || records[0].id().is_none()
        || batches(records).len() != 1
    {
        return Err(Failure::invalid(
            "expected one identified benchmark measurement",
        ));
    }
    let mut expected: Vec<_> = records.iter().map(|r| r.metric.clone()).collect();
    expected.sort();
    expected.dedup();
    if expected.len() != records.len() {
        return Err(Failure::invalid("duplicate benchmark metric"));
    }
    let incomplete = records.iter().any(|r| r.measured().is_none());
    let multi = records.len() > 1;
    for row in records.iter_mut() {
        row.expected_metrics.clone_from(&expected);
        row.partial |= multi && incomplete;
    }
    let _turn = store.hold(&format!("bench/{key}.lock"), "is writing the bench records")?;
    let old = match std::fs::read_to_string(file(store, key)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let raw: Vec<_> = old.lines().collect();
    let prior = raw
        .iter()
        .map(|line| serde_json::from_str::<Record>(line))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| Failure::invalid(format!("cannot update damaged benchmark history: {e}")))?;
    let mut groups = batches(&prior);
    let first = &records[0];
    if let Some(index) = groups.iter().position(|g| {
        let r = &prior[g[0]];
        r.id() == first.id() && r.name == first.name && r.attempt == first.attempt
    }) {
        if first.from.is_none() {
            return Err(Failure::invalid("local measurement ID already in use"));
        }
        // An incomplete retry or a request for a subset must not splice new
        // values into the other metrics of an older, successful observation.
        let previous = groups.remove(index);
        if incomplete && previous.iter().any(|&i| prior[i].value.is_some()) {
            return Ok(false);
        }
        if previous.iter().any(|&i| {
            let r = &prior[i];
            !expected.contains(&r.metric)
                || r.expected_metrics.iter().any(|m| !expected.contains(m))
        }) {
            return Err(Failure::invalid(
                "repeat all metrics of that measurement; its earlier values stay",
            ));
        }
    }
    let mut remaining = MOST_RECORDS - records.len();
    let mut keep = vec![false; prior.len()];
    for group in groups.iter().rev() {
        if group.len() > remaining {
            break;
        }
        remaining -= group.len();
        for &i in group {
            keep[i] = true;
        }
    }
    let mut lines: Vec<_> = raw
        .into_iter()
        .zip(keep)
        .filter_map(|(line, keep)| keep.then_some(line))
        .collect();
    let added = records
        .iter()
        .map(serde_json::to_string)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| Failure::invalid(e.to_string()))?;
    lines.extend(added.iter().map(String::as_str));
    write_atomic(&file(store, key), (lines.join("\n") + "\n").as_bytes())?;
    Ok(true)
}

/// `3f2a91bc+2 files`
pub fn at(r: &Record) -> String {
    let Some(commit) = &r.commit else {
        return "unknown code".into();
    };
    let files = match r.changed {
        0 => String::new(),
        1 => "+1 file".into(),
        n => format!("+{n} files"),
    };
    format!("{}{files}", scrub::head(commit, 8))
}

/// The conditions of a run, with the GPUs Slurm gave where nobody said otherwise.
// Comparing a history need not copy every condition of every record.
fn comparison_fields(r: &Record) -> BTreeMap<&str, Cow<'_, str>> {
    let given = r.conditions.iter().map(|(k, v)| (&k[..], v.into()));
    let mut all: BTreeMap<_, Cow<_>> = given.collect();
    if let Some(n) = r.gpus {
        all.entry("gpu_count")
            .or_insert_with(|| n.to_string().into());
    }
    if let Some(kind) = &r.gpu_type {
        all.entry("gpu_model").or_insert(kind.into());
    }
    all
}

/// The GPUs of one task and their kind that Slurm gave a job on its compute nodes,
/// each only where all its rows agree.
pub fn allocated(rows: &[slurm::Job]) -> (Option<u64>, Option<String>) {
    fn one<T: PartialEq>(mut all: impl Iterator<Item = Option<T>>) -> Option<T> {
        let first = all.next()??;
        all.all(|x| x.as_ref() == Some(&first)).then_some(first)
    }
    let kinds = rows
        .iter()
        .map(|j| j.gpu_type.as_ref().map(|k| k.to_lowercase()));
    (one(rows.iter().map(|j| j.gpus)), one(kinds))
}

/// The conditions that a run's dataset states; a version nobody checked is unknown.
pub fn data_conditions(dataset: &remote::Dataset) -> BTreeMap<String, String> {
    let (set, version) = dataset.id.split_once('@').unwrap_or((&dataset.id, ""));
    let version = if dataset.checked { version } else { "unknown" };
    let all = [("dataset", set), ("dataset_version", version)];
    all.map(|(key, value)| (key.into(), value.into())).into()
}

/// What the user gave that differs from what Slurm gave the job, or from its dataset.
pub fn disagreements(r: &Record) -> Vec<String> {
    let given = |key: &str| r.conditions.get(key);
    let mut out = Vec::new();
    if let (Some(n), Some(said)) = (r.gpus, given("gpu_count"))
        && *said != n.to_string()
    {
        out.push(format!(
            "gpu_count {said} was given; Slurm gave {n} for one task of the job"
        ));
    }
    if let (Some(kind), Some(said)) = (&r.gpu_type, given("gpu_model"))
        && !is_kind(said, kind)
    {
        out.push(format!(
            "gpu_model {said} was given; Slurm gave the job {kind}"
        ));
    }
    if let Some(dataset) = &r.dataset {
        let (set, version) = dataset.id.split_once('@').unwrap_or((&dataset.id, ""));
        for (key, ran) in [("dataset", set), ("dataset_version", version)] {
            let said = given(key).filter(|s| known(s) && !s.eq_ignore_ascii_case(ran));
            out.extend(said.map(|said| format!("{key} {said} was given; the run had {dataset}")));
        }
        if !dataset.checked {
            out.push(format!("the run had {dataset}: it names none there"));
        }
    }
    out
}

/// The exact files of a run; None when they are not known.
fn code(r: &Record) -> Option<&str> {
    let commit = r.commit.as_deref().filter(|_| r.changed == 0);
    r.tree.as_deref().or(commit)
}

struct Judged(Level, Vec<String>);

impl Judged {
    fn say(&mut self, level: Level, why: impl Into<String>) {
        self.0 = self.0.min(level);
        self.1.push(why.into());
    }
}

/// Whether `then` can be compared with `now`, and why not, as far as it is known:
/// what one side lacks is unknown, never the same. Seeds are for groups of runs.
pub fn judge(then: &Record, now: &Record) -> (Level, Vec<String>) {
    use Level::*;
    if then.measured().is_none() || now.measured().is_none() {
        return (Unknown, vec!["incomplete measurement".into()]);
    }
    let mut j = Judged(Comparable, Vec::new());
    for row in [then, now] {
        for reason in disagreements(row) {
            j.say(Unknown, reason);
        }
    }
    if then.metric != now.metric {
        j.say(Incomparable, format!("other metric ({})", then.metric));
    }
    if then.lower != now.lower {
        j.say(Incomparable, "other direction");
    }
    // A missing label cannot establish the scale of a labelled reading.
    let [x, y] = [then, now].map(|r| r.unit.as_deref().unwrap_or_default().trim_start());
    if x != y {
        let level = if x.is_empty() || y.is_empty() {
            Unknown
        } else {
            Incomparable
        };
        let [old, new] = [x, y].map(|s| if s.is_empty() { "none" } else { s });
        j.say(level, format!("printed unit differs ({old}, now {new})"));
    }
    if !complete(&then.command, scrub::COMMAND_BYTES)
        || !complete(&now.command, scrub::COMMAND_BYTES)
    {
        j.say(Unknown, "command not fully known");
    } else if then.command != now.command {
        j.say(Incomparable, "other command");
    }
    let kind = match (then.kind, now.kind) {
        (Some(a), Some(b)) if a != b => {
            j.say(Incomparable, format!("other kind ({a:?})").to_lowercase());
            return (j.0, j.1);
        }
        (_, b) => b,
    };
    let (a, b) = (comparison_fields(then), comparison_fields(now));
    let keys: BTreeSet<&str> = a.keys().chain(b.keys()).copied().collect();
    let no_gpu = |c: &BTreeMap<_, _>| c.get("gpu_count").is_some_and(|n: &Cow<str>| n == "0");
    let hardware = if no_gpu(&a) && no_gpu(&b) {
        "cpu_model"
    } else {
        "gpu_model"
    };
    let (required, decisive, ignored): (BTreeSet<&str>, &[&str], &[&str]) = match kind {
        Some(Kind::Speed) => (
            [hardware, "gpu_count", "precision"].into(),
            // Less work is not faster work.
            &[
                "batch_size",
                "cpu_model",
                "dataset",
                "dataset_version",
                "dataset_fingerprint",
                "split",
                "evaluation_budget",
            ],
            &[],
        ),
        Some(Kind::Quality) => (
            ["dataset", "dataset_version", "split", "evaluation_budget"].into(),
            &["dataset_fingerprint"],
            &["gpu_model", "gpu_count", "cpu_model", "cuda", "driver"],
        ),
        None => (
            keys.iter().copied().filter(|k| *k != "seed").collect(),
            &[],
            &[],
        ),
    };
    let rest = keys
        .difference(&required)
        .filter(|k| **k != "seed" && !ignored.contains(k));
    for &key in required.iter().chain(rest) {
        // What the number counts, whatever the kind: `Mb/s` is not `MB/s`.
        let unit = key == "unit";
        // What a value that differs, and one that is not known, make of the pair.
        let (differs, open) = if unit || required.contains(key) || decisive.contains(&key) {
            (Incomparable, Unknown)
        } else {
            (PartiallyComparable, PartiallyComparable)
        };
        match (stated(a.get(key)), stated(b.get(key))) {
            (Ok(x), Ok(y)) if x == y || !unit && x.eq_ignore_ascii_case(y) => {}
            (Ok(x), Ok(_)) => j.say(differs, format!("other {key} ({x})")),
            (Err(x), Err(y)) if x == y => j.say(open, format!("{key} {x} for both")),
            (Err(x), Err(y)) => {
                let why = format!("{key} {x} for the earlier run, {y} for this run");
                j.say(open, why);
            }
            (Err(x), _) => j.say(open, format!("{key} {x} for the earlier run")),
            (_, Err(y)) => j.say(open, format!("{key} {y} for this run")),
        }
    }
    // Without a kind, the place stands for what nobody wrote down.
    if kind.is_none() {
        if then.machine != now.machine {
            j.say(Incomparable, format!("other machine ({})", then.machine));
        }
        match (&then.computer, &now.computer) {
            (Some(x), Some(y)) if x == y => {}
            (Some(x), Some(_)) => j.say(Incomparable, format!("other computer ({x})")),
            _ if a.contains_key("gpu_model") && b.contains_key("gpu_model") => {}
            _ => j.say(
                Unknown,
                "the computer Slurm chose is unknown: --set gpu_model=… names it",
            ),
        }
    }
    (j.0, j.1)
}

/// `at`, with the tree when files had changed: two such runs on one commit differ.
/// Explicit comparisons and regression alerts compare one pair, not a
/// distribution with several seeds. The automatic summary pairs by seed later.
pub(crate) fn judge_pair(a: &Record, b: &Record) -> (Level, Vec<String>) {
    let (level, why) = judge(a, b);
    if level == Level::Comparable
        && (a.kind != b.kind || a.conditions.get("seed") != b.conditions.get("seed"))
    {
        return (Level::Unknown, vec!["different kinds or seeds".into()]);
    }
    (level, why)
}

fn which(r: &Record) -> String {
    match (&r.tree, r.changed) {
        (Some(tree), 1..) => format!("{}, tree {}", at(r), scrub::head(tree, 8)),
        _ => at(r),
    }
}

/// `0.4`, `1250`, `91.333`
fn num(x: f64) -> String {
    if x != 0.0 && x.abs() < 0.01 {
        return format!("{x:.3e}");
    }
    let text = format!("{x:.3}");
    text.trim_end_matches('0').trim_end_matches('.').into()
}

fn median(sorted: &[f64]) -> f64 {
    let mid = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        sorted[mid - 1].midpoint(sorted[mid])
    } else {
        sorted[mid]
    }
}

/// Sample spread for at least two observations. Divide before accumulating
/// with hypot: even when every square overflows the SD may be representable.
fn sample_sd(values: &[f64], center: f64) -> String {
    if values.iter().all(|&x| x == values[0]) {
        return "0".into();
    }
    let divisor = ((values.len() - 1) as f64).sqrt();
    let sd = values.iter().fold(0.0_f64, |norm, &x| {
        let d = x - center;
        norm.hypot(if d.is_finite() {
            d / divisor
        } else {
            x / divisor - center / divisor
        })
    });
    if sd.is_finite() {
        num(sd)
    } else {
        "out of range".into()
    }
}

/// Of runs under the same conditions; no claim about chance.
fn describe(values: &[f64]) -> String {
    let n = values.len();
    if n == 1 {
        return "one observation".into();
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mean = mean(values);
    format!(
        "n={n}, mean {}, median {}, min {}, max {}, sd {}",
        num(mean),
        num(median(&sorted)),
        num(sorted[0]),
        num(sorted[n - 1]),
        sample_sd(values, mean)
    )
}

fn mean(values: &[f64]) -> f64 {
    let n = values.len() as f64;
    let sum = values.iter().sum::<f64>();
    if sum.is_finite() {
        return sum / n;
    }
    // Even a mean of two identical finite values can overflow the sum.
    let scale = values.iter().map(|v| v.abs()).fold(0.0, f64::max);
    (values.iter().map(|v| v / scale).sum::<f64>() / n) * scale
}

fn complete(value: &str, cap: usize) -> bool {
    // A truncated prefix can stop just before a four-byte character.
    !value.trim().is_empty() && value.len() <= cap - 4 && !value.contains(scrub::MARK)
}

fn known(value: &str) -> bool {
    let is = |word| value.trim().eq_ignore_ascii_case(word);
    // The last two are what a script makes of a field that is not there.
    let nothing = ["unknown", "n/a", "?", "null", "nan"];
    complete(value, CONDITION_BYTES) && !nothing.into_iter().any(is)
}

/// A condition of a run, or in what way it is open: not there at all, or there but it says
/// nothing or may be cut.
fn stated<'a>(value: Option<&'a Cow<str>>) -> std::result::Result<&'a str, &'static str> {
    match value {
        None => Err("unknown"),
        Some(v) if !known(v) => Err("not fully known"),
        Some(v) => Ok(v),
    }
}

fn by_seed<'a>(runs: &[(f64, &'a Record)]) -> BTreeMap<Option<&'a String>, Vec<f64>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for &(value, run) in runs {
        groups
            .entry(run.conditions.get("seed"))
            .or_default()
            .push(value);
    }
    groups
}

/// Largest one-based rank k with 2 P(Bin(n, 1/2) < k) <= 1/20. The k-th
/// smallest and largest bracket the population median with at least 95%
/// coverage for independent draws. Ties make this conservative. Six is the
/// first usable sample size; limit the exact integer calculation to 100.
fn median_rank(n: usize) -> Option<usize> {
    if !(6..=100).contains(&n) {
        return None;
    }
    let (mut term, mut tail, mut k) = (1_u128, 1_u128, 0);
    while tail.checked_mul(40)? <= 1_u128 << n {
        k += 1;
        term = term.checked_mul((n - k + 1) as u128)? / k as u128;
        tail = tail.checked_add(term)?;
    }
    Some(k)
}

/// Signed differences retain the original units and direction. Bound the
/// displayed list, not the sample; an overflowing pair must not be dropped.
fn paired(pairs: &[(&str, f64)], lower: bool) -> String {
    let direction = if lower { "lower" } else { "higher" };
    let head = format!("\npaired differences (this code - the last, {direction} is better)");
    if pairs.iter().any(|(_, d)| !d.is_finite()) {
        return format!("{head}: difference out of range");
    }
    let signed = |v| {
        if v > 0.0 {
            format!("+{}", num(v))
        } else {
            num(v)
        }
    };
    let mut shown: Vec<_> = pairs
        .iter()
        .take(10)
        .map(|(seed, d)| format!("seed {seed} {}", signed(*d)))
        .collect();
    let n = pairs.len();
    if n > shown.len() {
        shown.push(format!("+{} more", n - shown.len()));
    }
    let mut values: Vec<_> = pairs.iter().map(|p| p.1).collect();
    let center = mean(&values);
    values.sort_by(f64::total_cmp);
    let mut text = format!(
        "{head}: {}; count {n}, mean {}, median {}",
        shown.join(", "),
        signed(center),
        signed(median(&values))
    );
    if n > 1 {
        text.push_str(&format!(", sample sd {}", sample_sd(&values, center)));
    }
    // Do not round the endpoints inward with num(). The observations are
    // the same signed per-seed differences (including roundoff ties) as above.
    if let Some(k) = median_rank(n) {
        text.push_str(&format!(
            "\nat least 95% interval for the median paired difference: [{}, {}] \
             (assumes independent representative seeds from one population)",
            values[k - 1],
            values[n - k]
        ));
    }
    text
}

/// `a - b` for the means of `runs` values in all, zero where it is only roundoff: don't
/// call (0.1 + 0.2) / 2 a win over 0.15. The bound is relative to the values, not a
/// fixed tolerance in metric units.
fn difference(a: f64, b: f64, runs: usize) -> f64 {
    let roundoff = a.abs().max(b.abs()) * (f64::EPSILON * runs as f64);
    if (a - b).abs() > roundoff { a - b } else { 0.0 }
}

/// Compare the same seeds once each, even when their repetition counts differ.
fn matched_seeds(
    ours: &BTreeMap<Option<&String>, Vec<f64>>,
    theirs: &BTreeMap<Option<&String>, Vec<f64>>,
    lower: bool,
) -> String {
    let mut pairs = Vec::new();
    let mut wins = 0;
    let mut losses = 0;
    let (mut current, mut previous) = (Vec::new(), Vec::new());
    for (seed, values) in ours {
        let before = &theirs[seed];
        let (a, b) = (mean(values), mean(before));
        let d = difference(a, b, values.len() + before.len());
        if d != 0.0 {
            let won = (d < 0.0) == lower;
            wins += usize::from(won);
            losses += usize::from(!won);
        }
        if let Some(label) = seed {
            pairs.push((label.as_str(), d));
        }
        current.push(a);
        previous.push(b);
    }
    let n = current.len();
    let noun = if n == 1 { "seed" } else { "seeds" };
    let tied = n - wins - losses;
    format!(
        "\n{n} matched {noun}: {} vs {}, {wins} better, {losses} worse, {tied} tied (this code vs the last){}",
        num(mean(&current)),
        num(mean(&previous)),
        paired(&pairs, lower),
    )
}

/// Quality may ignore a GPU change; a trade-off against elapsed time cannot.
/// The caller supplies only successful, comparable runs of this measurement.
fn frontier<'a>(
    now: &'a Record,
    value: f64,
    earlier: impl Iterator<Item = (f64, &'a Record)>,
) -> String {
    if now.kind != Some(Kind::Quality) || now.secs <= 0 || !disagreements(now).is_empty() {
        return String::new();
    }
    let same = comparison_fields(now);
    let Some(gpus) = same.get("gpu_count").and_then(|s| s.parse::<u64>().ok()) else {
        return String::new();
    };
    let model = if gpus == 0 { "cpu_model" } else { "gpu_model" };
    if [model, "precision", "seed"]
        .iter()
        .any(|k| !same.contains_key(*k))
        || same.values().any(|s| !known(s))
    {
        return String::new();
    }
    // For equal seconds, put the best metric first. Each strict improvement
    // then adds one distinct point, even if several runs measured it.
    let score = |v: f64| if now.lower { -v } else { v };
    let mut points: Vec<_> = earlier
        .filter(|(_, r)| {
            r.kind == now.kind
                && r.secs > 0
                && comparison_fields(r) == same
                && disagreements(r).is_empty()
        })
        .chain([(value, now)])
        .map(|(v, r)| (r.secs, v))
        .collect();
    let runs = points.len();
    if runs < 2 {
        return String::new();
    }
    points
        .sort_unstable_by(|(a, x), (b, y)| a.cmp(b).then_with(|| score(*y).total_cmp(&score(*x))));
    let mut best = f64::NEG_INFINITY;
    points.retain(|(_, v)| {
        let better = score(*v) > best;
        best = best.max(score(*v));
        better
    });
    let n = points.len();
    let mut shown: Vec<_> = points
        .iter()
        .take(5)
        .map(|(s, v)| format!("{v} at {s}s"))
        .collect();
    if n > 5 {
        shown.push(format!("+{} more", n - 5));
    }
    let direction = if now.lower { "lower" } else { "higher" };
    let noun = if n == 1 { "point" } else { "points" };
    format!(
        "\nPareto ({direction} vs seconds): {} ({n} distinct {noun} from {runs} runs)",
        shown.join(", ")
    )
}

/// What `now` makes of the records before it, a line each. Its repeats are the runs
/// of the same files under the same conditions; the last is the latest other code
/// that is comparable, else one that is in part, with its own repeats. Without one, the
/// closest run that is no repeat is named with the reasons. Only like for like is one
/// better or the best. Only the median paired difference gets an interval, never the
/// pooled mean.
pub fn compare(earlier: &[Record], now: &Record) -> String {
    use Level::*;
    if now.partial && now.value.is_some() {
        return format!(
            "{} {}: incomplete measurement; comparison withheld",
            now.name, now.metric
        );
    }
    let Some(value) = now.measured() else {
        return format!("{}: no value recorded, exit code {}", now.name, now.exit);
    };
    let head = format!("{} {value} at {}", now.name, at(now));
    let seen = earlier.iter().filter(|r| r.name == now.name);
    if let Some(last) = seen.clone().rev().find(|r| r.covers(&now.metric))
        && last.measured().is_none()
    {
        let reason = if last.metric == now.metric && last.lower != now.lower {
            " (other direction)"
        } else {
            ""
        };
        return format!("{head}: latest measurement incomplete{reason}; comparison withheld");
    }
    let seen: Vec<_> = seen
        .filter_map(|r| Some((r.measured()?, r, judge(r, now))))
        .collect();
    let tradeoff = frontier(
        now,
        value,
        seen.iter()
            .filter(|s| s.2.0 == Comparable)
            .map(|s| (s.0, s.1)),
    );
    let mine = code(now);
    let ours: Vec<_> = seen
        .iter()
        .filter(|(_, r, (level, _))| mine.is_some() && code(r) == mine && *level == Comparable)
        .map(|s| (s.0, s.1))
        .chain([(value, now)])
        .collect();
    let other = |least: Level| {
        seen.iter()
            .rev()
            .find(|(_, r, (level, _))| *level >= least && (mine.is_none() || code(r) != mine))
    };
    // A later run that matches only in part hides none that is like for like.
    let last = other(Comparable).or_else(|| other(PartiallyComparable));
    let Some((_, last, (level, why))) = last else {
        let mut lines = Vec::new();
        if ours.len() > 1 {
            let values: Vec<_> = ours.iter().map(|o| o.0).collect();
            lines.push(format!("{head}: this code: {}", describe(&values)));
        }
        // Every comparable run is in `ours`; a partial match of the same code is not.
        let others = seen.iter().filter(|s| s.2.0 < Comparable);
        if let Some((then, r, (level, why))) = others.max_by_key(|s| s.2.0) {
            let what = format!(
                "{} against {then} at {}: {}",
                level.words(),
                which(r),
                why.join(", ")
            );
            match lines.is_empty() {
                true => lines.push(format!("{head}: {what}")),
                false => lines.push(what),
            }
        }
        if lines.is_empty() {
            // It is the first: whatever it lacks now, no later run can compare with it.
            let (level, why) = judge(now, now);
            let why = why.join(", ").replace(" for both", "");
            lines.push(match level {
                Unknown => format!("{head}: no later run will compare with it: {why}; `--set KEY=VALUE` adds what is known"),
                _ => head,
            });
        }
        return lines.join("\n") + &tradeoff;
    };
    let theirs: Vec<_> = seen
        .iter()
        .filter(|(_, r, (l, _))| {
            std::ptr::eq(*r, *last)
                || (*l >= *level && code(r).is_some() && code(r) == code(last) && {
                    judge(r, last).0 == Comparable
                })
        })
        .map(|s| (s.0, s.1))
        .collect();
    let (mut level, mut why) = (*level, why.clone());
    let mut shared = by_seed(&ours);
    let baseline = by_seed(&theirs);
    let seeded = shared.keys().chain(baseline.keys()).any(Option::is_some);
    // The means of all runs tell the code apart only where both sides ran the same seeds,
    // each equally often. Else they tell which seeds ran.
    let mut pooled = true;
    if seeded {
        let all = shared.len().max(baseline.len());
        shared.retain(|key, _| key.is_some_and(|s| known(s)) && baseline.contains_key(key));
        let even = |runs: &BTreeMap<_, Vec<f64>>| {
            let counts: BTreeSet<_> = runs.values().map(Vec::len).collect();
            counts.len() == 1
        };
        if shared.is_empty() {
            level = level.min(PartiallyComparable);
            why.push("no matched seeds".into());
        } else if shared.len() < all || !even(&shared) || !even(&baseline) {
            pooled = false;
            why.push("seeds or repeats differ, so each matched seed counts once".into());
        }
    }
    let values = |runs: &[(f64, &Record)]| runs.iter().map(|r| r.0).collect::<Vec<_>>();
    let (va, vb) = (values(&ours), values(&theirs));
    let (ma, mb) = if pooled {
        (mean(&va), mean(&vb))
    } else {
        let each = |runs: &BTreeMap<_, Vec<f64>>| {
            mean(&shared.keys().map(|s| mean(&runs[s])).collect::<Vec<_>>())
        };
        (each(&shared), each(&baseline))
    };
    let better = |a: f64, b: f64| if now.lower { a < b } else { a > b };
    let matched = if seeded && level == Comparable && va.len() > 1 && vb.len() > 1 {
        matched_seeds(&shared, &baseline, now.lower)
    } else {
        String::new()
    };
    // Single observations were never averaged. Compare them exactly, like the ranking.
    let delta = if va.len() == 1 && vb.len() == 1 {
        ma - mb
    } else {
        difference(ma, mb, va.len() + vb.len())
    };
    let how = if delta == 0.0 {
        "the same as".to_string()
    } else {
        // Not like for like, a number is only higher or lower.
        let word = match level {
            Comparable if better(ma, mb) => "better",
            Comparable => "worse",
            _ if ma > mb => "higher",
            _ => "lower",
        };
        let percent = if delta.is_finite() {
            (delta / mb).abs()
        } else {
            (ma / mb - 1.0).abs()
        } * 100.0;
        if percent < 0.05 {
            format!("<0.1% {word} than")
        } else if percent.is_finite() {
            format!("{percent:.1}% {word} than")
        } else {
            format!("{word} than")
        }
    };
    let points = if now.unit.as_deref() == Some("%") && delta.is_finite() {
        let sign = if delta > 0.0 { "+" } else { "" };
        format!(", {sign}{} percentage points", num(delta))
    } else {
        String::new()
    };
    let on = match shared.len() {
        _ if pooled => String::new(),
        1 => " on 1 matched seed".into(),
        n => format!(" on {n} matched seeds"),
    };
    let last_side = match vb.len() {
        _ if !pooled => format!("{} vs {}", num(ma), num(mb)),
        1 => num(mb),
        n => format!("mean {} of {n} runs", num(mb)),
    };
    let mine_side = match va.len() {
        1 => String::new(),
        _ if !pooled => String::new(),
        n if seeded => format!(", pooled mean {} of {n} runs of this code", num(ma)),
        n => format!(", mean {} of {n} runs of this code", num(ma)),
    };
    // A partial comparison can explain the latest difference, not a record.
    // Rank individual observations on seeds shared by both versions.
    let ranks =
        |r: &Record, l: Level| l == Comparable && shared.contains_key(&r.conditions.get("seed"));
    let top = seen
        .iter()
        .filter(|(_, r, (l, _))| level == Comparable && ranks(r, *l))
        .map(|s| (s.0, s.1))
        .reduce(|a, b| if better(b.0, a.0) { b } else { a });
    let best = match top {
        Some((top, _)) if better(value, top) && ranks(now, Comparable) => {
            // Of several runs one can be the best while their mean, said before it, is worse.
            let one = if va.len().max(vb.len()) > 1 {
                "single run "
            } else {
                ""
            };
            Some((value, format!("the best {one}so far")))
        }
        Some((top, r)) if !std::ptr::eq(r, *last) => {
            Some((top, format!("best so far {top} at {}", which(r))))
        }
        _ => None,
    };
    let best = best.map_or_else(String::new, |(top, claim)| {
        // The history can hold a better number that does not rank: say so.
        let passed = seen.iter().any(|(v, r, (l, _))| {
            let same = r.metric == now.metric && r.lower == now.lower;
            same && better(*v, top) && !ranks(r, *l)
        });
        match passed || better(value, top) {
            true => format!("; among comparable runs, {claim}"),
            false => format!(", {claim}"),
        }
    });
    let verdict = match why.is_empty() {
        true => level.words().to_string(),
        false => format!("{}: {}", level.words(), why.join(", ")),
    };
    let spread = match (va.len(), vb.len()) {
        (1, 1) => "one run each: a difference of two numbers, not evidence of a change".into(),
        (x, y) => format!(
            "this code: {}; {}: {}; {}",
            describe(&va),
            which(last),
            describe(&vb),
            match x.min(y) {
                1 => "one observation on a side says nothing about chance",
                _ => "no test of chance was made",
            }
        ),
    };
    format!(
        "{head}{mine_side}: {how} the last{on} ({last_side} at {}){points}{best}\n{verdict}{matched}\n{spread}{tradeoff}",
        which(last)
    )
}

/// One record for a reader.
pub fn line(r: &Record, now: i64) -> String {
    let value = match r.value {
        Some(v) => format!("{v}{} {}", r.unit.as_deref().unwrap_or_default(), r.metric),
        None => format!(
            "no value (exit {}){}",
            r.exit,
            r.failure
                .as_ref()
                .map(|s| format!(" {s}"))
                .unwrap_or_default()
        ),
    };
    let command = scrub::head(r.command.lines().next().unwrap_or_default(), 60);
    let from = r.id().map(|id| match r.attempt {
        Some(at) => format!(" {id}@{at}"),
        None => format!(" {id}"),
    });
    let place = format!("{}{} {}s", r.machine, from.unwrap_or_default(), r.secs);
    let kind = r.kind.map(|k| format!("{k:?} ").to_lowercase());
    let given = r.conditions.iter().map(|(k, v)| format!("{k}={v} "));
    let given: String = kind.into_iter().chain(given).collect();
    format!(
        "{} ago  {value}  {}  {place}  {given}{command}",
        ago(now - r.started_at),
        at(r)
    )
}

/// Each benchmark with how often it ran and its last record.
pub fn names(all: &[Record]) -> BTreeMap<&str, (usize, &Record)> {
    let mut out = BTreeMap::new();
    let mut runs = BTreeSet::new();
    for r in all {
        let fresh = r
            .id()
            .is_none_or(|id| runs.insert((&r.name, id, r.attempt)));
        let seen = out.entry(r.name.as_str()).or_insert((0, r));
        *seen = (seen.0 + usize::from(fresh), r);
    }
    out
}

/// Each benchmark of a project in one line: how often it ran and its last record.
pub fn recent(all: &[Record], now: i64, most: usize) -> Vec<String> {
    let mut names: Vec<_> = names(all).into_iter().collect();
    names.sort_by_key(|(_, (_, last))| -last.started_at);
    let more = names.len().saturating_sub(most);
    let mut lines: Vec<String> = names
        .into_iter()
        .take(most)
        .map(|(name, (runs, last))| format!("{name}: {runs} runs, last {}", line(last, now)))
        .collect();
    if more > 0 {
        lines.push(format!("and {more} more benchmarks"));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_meta(
        text: &str,
        metric: &str,
        picks: &[(String, String)],
    ) -> std::result::Result<(BTreeMap<String, String>, Option<f64>), String> {
        read_fields(&parse_meta(text)?, metric, picks)
    }

    fn read(text: &str) -> Option<f64> {
        read_value(text, "name").map(|(number, _)| number.parse().unwrap())
    }

    #[test]
    fn the_last_number_of_the_whole_name_counts() {
        for (text, want) in [
            ("name: 12.5", Some(12.5)),
            ("name = 12.5", Some(12.5)),
            ("name 12.5", Some(12.5)),
            (r#"{"a": 1, "name": 12.5}"#, Some(12.5)),
            (r#"{"name":"7"}"#, Some(7.0)),
            ("name: 1\nthen name: 2e3 ms\n", Some(2000.0)),
            ("name: 95.5%", Some(95.5)),
            ("name: -0.25", Some(-0.25)),
            ("my_name: 3\nname_x 4\nname5\nrename 6", None),
            ("name: 3\nmy_name: 4", Some(3.0)),
            ("the name was 4", None),
            ("name\n9", None),
            ("", None),
        ] {
            assert_eq!(read(text), want, "{text:?}");
        }
        assert!(read("name: nan").unwrap().is_nan());
        assert_eq!(read("name = -inf"), Some(f64::NEG_INFINITY));
        assert_eq!(read("name: info"), None);
        assert_eq!(read_value("a.b (x): 4", "a.b (x)"), Some(("4", "")));
    }

    #[test]
    fn a_unit_stays_with_its_number_and_one_that_goes_on_is_refused() {
        // Neither a credential nor what is far too long for a unit is kept.
        let key = ["ghp", "_", &"a".repeat(30)].concat();
        let long = "x".repeat(UNIT_BYTES + 1);
        for (text, value, unit) in [
            ("95.5%", 95.5, "%"),
            ("95.5 % (191/200)", 95.5, "%"),
            ("12.3k", 12.3, "k"),
            ("45/50 passed", 45.0, "/50"),
            ("45 / 50", 45.0, "/ 50"),
            ("12/s", 12.0, "/s"),
            ("1.234 s ±  0.010 s    [User: 1.1 s]", 1.234, " s"),
            ("987 ns/iter (+/- 56)", 987.0, " ns/iter"),
            ("2e3\tit/s\r", 2000.0, " it/s"),
            ("2E+3ms", 2000.0, "ms"),
            ("-0.00e-999", 0.0, ""),
            ("5e-324", f64::from_bits(1), ""),
            ("2eV", 2.0, "eV"),
            (r#""7 ms", "x": 1}"#, 7.0, " ms"),
            // What follows is no unit, or belongs to something else.
            ("0.9±0.02", 0.9, ""),
            ("0.5,0.4,0.3", 0.5, ""),
            ("1.5/0.4", 1.5, ""),
            ("5.3:1", 5.3, ""),
            ("0.5 lr 0.1", 0.5, ""),
            ("0.5 lr=0.1", 0.5, ""),
            ("0.5 at step 7", 0.5, ""),
            ("0.5 step7", 0.5, ""),
            (&format!("1 {key}"), 1.0, ""),
            (&format!("1 {long}"), 1.0, ""),
        ] {
            let read = settle(&format!("name: {text}\nend"), "name", 0);
            assert_eq!(read, (Some((value, unit.into())), 0, None), "{text}");
        }
        for text in [
            "1,234",
            "12,5",
            "1_000",
            "1.2.3",
            "1:02.5",
            "0m58.9s",
            "0x1f",
            "1.2D+05",
            "1.2e-",
            "3E+",
            "1.2×10^3",
        ] {
            let why = format!("name is {text}, not a plain number: no value recorded");
            let read = settle(&format!("name: {text} ns (+/- 5)"), "name", 0);
            assert_eq!(read, (None, 1, Some(why)));
        }
    }

    #[test]
    fn a_tail_keeps_the_end_and_drops_the_line_it_cut() {
        let mut tail = Tail::default();
        let line = format!("{}\n", "x".repeat(999));
        for _ in 0..4000 {
            tail.push(line.as_bytes(), false);
        }
        tail.push(b"name: 5\n", false);
        assert!(tail.bytes.len() <= 2 * MOST_TAIL);
        let text = tail.text();
        assert!(text.len() <= MOST_TAIL && text.starts_with('x') && text.ends_with("name: 5\n"));
        assert_eq!(read(&text), Some(5.0));
        // What comes on stderr does not lengthen a number that stdout left open.
        tail.push(b"name: 8", false);
        tail.push(b"0", false);
        tail.push(b"5 warnings\n", true);
        assert_eq!(read(&tail.text()), Some(80.0));
    }

    #[test]
    fn a_failure_or_a_missing_number_is_no_success() {
        let two = Some((2.0, String::new()));
        assert_eq!(settle("name: 2", "name", 0), (two, 0, None));
        assert_eq!(settle("name: 2", "name", 4), (None, 4, None));
        let (value, exit, note) = settle("nothing", "name", 0);
        assert_eq!((value, exit), (None, 1));
        assert!(note.unwrap().contains("no number"));
        assert_eq!(settle("name: nan", "name", 0).1, 1);
        for tiny in ["4e-999", "-1E-500", "2e-324"] {
            let (value, exit, why) = settle(&format!("name: {tiny}"), "name", 0);
            assert_eq!((value, exit), (None, 1));
            assert!(why.unwrap().contains("too small"));
        }
    }

    fn rec(value: f64, commit: &str) -> Record {
        Record {
            name: "b".into(),
            metric: "m".into(),
            value: Some(value),
            command: "run".into(),
            machine: "local".into(),
            computer: Some("pc".into()),
            commit: Some(commit.into()),
            secs: 1,
            ..Record::default()
        }
    }

    fn first(text: &str) -> &str {
        text.lines().next().unwrap()
    }

    #[test]
    fn incomplete_measurements_cannot_win_or_disappear_behind_an_older_result() {
        let baseline = rec(100., "old");
        let mut partial = rec(80., "middle");
        partial.partial = true;
        let complete = rec(120., "new");
        for (prior, next) in [
            (vec![baseline.clone()], &partial),
            (vec![partial.clone()], &complete),
            (vec![baseline, partial.clone()], &complete),
        ] {
            let text = compare(&prior, next);
            assert!(
                text.contains("incomplete")
                    && !text.contains("best")
                    && !text.contains("worse")
                    && !text.contains("Pareto"),
                "{text}"
            );
        }
    }

    #[test]
    fn incomplete_retention_never_slices_an_old_measurement_in_three() {
        let dir = std::env::temp_dir().join(format!("oms-batches-{}", Record::local_id()));
        let store = Store::open(&dir).unwrap();
        let batch = |i: usize| {
            ["a", "b", "c"].map(|metric| Record {
                local_id: Some(format!("b{i}")),
                expected_metrics: ["a", "b", "c"].map(String::from).to_vec(),
                metric: metric.into(),
                ..rec(i as f64, "same")
            })
        };
        let mut raw = String::new();
        for row in (0..333).flat_map(batch) {
            raw.push_str(&serde_json::to_string(&row).unwrap());
            raw.push('\n');
        }
        write_atomic(&file(&store, "sample"), raw.as_bytes()).unwrap();
        save(&store, "sample", &mut batch(333)).unwrap();
        let rows = load(&store, "sample");
        assert_eq!(rows.len(), 999);
        assert!(rows.iter().all(|r| !r.partial));
        save(&store, "sample", &mut batch(334)[..1]).unwrap();
        assert_eq!(load(&store, "sample").len(), 1000);
        save(&store, "sample", &mut batch(335)[..1]).unwrap();
        let mixed = load(&store, "sample");
        assert_eq!(mixed.len(), 998);
        assert!(mixed.iter().all(|r| !r.partial && r.id() != Some("b1")));
        std::fs::remove_dir_all(dir).unwrap();
        for (i, group) in rows.chunks(3).enumerate() {
            assert_eq!(
                group.iter().map(|r| r.metric.as_str()).collect::<Vec<_>>(),
                ["a", "b", "c"]
            );
            assert!(
                group
                    .iter()
                    .all(|r| r.local_id == Some(format!("b{}", i + 1)))
            );
        }
    }

    #[test]
    fn reimport_is_atomic_per_attempt_and_damaged_history_is_read_only_evidence() {
        let dir = std::env::temp_dir().join(format!("oms-reimport-{}", Record::local_id()));
        let store = Store::open(&dir).unwrap();
        let run = |at| {
            ["rate", "accuracy"].map(|metric| Record {
                from: Some("m1".into()),
                attempt: Some(at),
                metric: metric.into(),
                ..rec(1., "same")
            })
        };
        for at in [1, 1, 2] {
            assert!(save(&store, "p", &mut run(at)).unwrap());
        }
        let path = file(&store, "p");
        let good = std::fs::read_to_string(&path).unwrap();
        assert_eq!(good.lines().count(), 4);
        let mut retry = run(1);
        retry[0].value = Some(900.);
        retry[1].value = None;
        assert!(!save(&store, "p", &mut retry).unwrap());
        assert!(save(&store, "p", &mut run(2)[..1]).is_err());
        let duplicate = run(1)[0].clone();
        assert!(save(&store, "p", &mut [duplicate.clone(), duplicate]).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), good);
        // One missing member cannot be supplied by the other attempt.
        let cut = good.split_once('\n').unwrap().1;
        write_atomic(&path, cut.as_bytes()).unwrap();
        let rows = load(&store, "p");
        assert_eq!(rows.len(), 3);
        assert!(rows[0].partial && rows[0].value == Some(1.));
        assert!(rows[1..].iter().all(|r| !r.partial));
        assert!(save(&store, "p", &mut run(1)).unwrap());
        let restored = load(&store, "p");
        assert_eq!(restored.len(), 4);
        assert!(restored.iter().all(|r| !r.partial));
        // Unversioned multi-metric imports cannot prove their original width.
        let old = run(1)
            .map(|row| serde_json::to_string(&row).unwrap())
            .join("\n");
        write_atomic(&path, old.as_bytes()).unwrap();
        assert!(
            load(&store, "p")
                .iter()
                .all(|r| r.partial && r.measured().is_none())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_verdict_needs_the_same_conditions_and_says_no_more_than_better_or_worse() {
        let before = [
            rec(1200.0, "77aa01cd11"),
            rec(1300.0, "5555555555"),
            rec(1000.0, "1111111111"),
        ];
        let mut now = rec(1250.0, "3f2a91bc99");
        now.changed = 2;
        let text = compare(&before, &now);
        assert_eq!(
            text,
            "b 1250 at 3f2a91bc+2 files: 25.0% better than the last (1000 at 11111111), \
             best so far 1300 at 55555555\ncomparable\n\
             one run each: a difference of two numbers, not evidence of a change"
        );
        now.lower = true;
        assert!(
            compare(&before[..1], &now)
                .contains("incomparable against 1200 at 77aa01cd: other direction")
        );
        now.lower = false;
        assert!(first(&compare(&before, &rec(1500.0, "x"))).ends_with(", the best so far"));
        assert!(
            compare(&before[..1], &rec(1200.0, "x"))
                .contains("the same as the last (1200 at 77aa01cd)")
        );
        assert!(compare(&before[..1], &rec(900.0, "x")).contains("25.0% worse than the last"));
        let tiny = compare(&[rec(1.0, "old")], &rec(1.0_f64.next_up(), "x"));
        assert!(
            first(&tiny).contains("<0.1% better than the last")
                && first(&tiny).ends_with("the best so far"),
            "{tiny}"
        );
        // What averaging equal numbers rounds off makes them neither better nor worse.
        for lower in [false, true] {
            let at = |commit| Record {
                lower,
                ..rec(0.1, commit)
            };
            let text = compare(&[at("old"), at("x"), at("x")], &at("x"));
            assert_eq!(
                first(&text),
                "b 0.1 at x, mean 0.1 of 3 runs of this code: the same as the last (0.1 at old)"
            );
        }
        let mut other = rec(1.0, "x");
        other.machine = "lab".into();
        other.command = "other".into();
        let text = compare(&before, &other);
        assert!(
            text.ends_with("other command, other machine (local)"),
            "{text}"
        );
        // Numbers of jobs on one and on four GPUs say nothing about the code, and
        // two jobs on as many GPUs may have had other GPUs.
        let job = |n| Record {
            gpus: Some(n),
            computer: None,
            ..rec(1.0, "x")
        };
        let text = compare(&[job(4)], &job(1));
        assert!(text.contains("other gpu_count (4)"), "{text}");
        let text = compare(&[job(4)], &job(4));
        assert!(
            text.contains("unknown against") && text.contains("Slurm chose"),
            "{text}"
        );
        assert_eq!(compare(&[], &now), "b 1250 at 3f2a91bc+2 files");
        for command in [
            format!("test {}", scrub::MARK),
            "x".repeat(500),
            "x".repeat(497),
        ] {
            let prior = Record {
                command: command.clone(),
                ..rec(1., "t1")
            };
            let current = Record {
                command,
                ..rec(2., "t2")
            };
            let text = compare(&[prior], &current);
            assert!(
                text.contains("unknown against") && !text.contains("best so far"),
                "{text}"
            );
        }
    }

    fn with(kind: Option<Kind>, value: f64, tree: &str, conditions: &[(&str, &str)]) -> Record {
        let mut r = rec(value, tree);
        (r.kind, r.tree) = (kind, Some(tree.into()));
        r.conditions = conditions
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        r
    }

    #[test]
    fn quality_against_seconds_needs_both_sets_of_conditions() {
        let sample = |value, secs| {
            let mut r = with(
                Some(Kind::Quality),
                value,
                "tree",
                &[
                    ("dataset", "set"),
                    ("dataset_version", "1"),
                    ("split", "test"),
                    ("evaluation_budget", "100"),
                    ("seed", "5"),
                    ("precision", "bf16"),
                    ("gpu_count", "1"),
                    ("gpu_model", "A100"),
                ],
            );
            r.secs = secs;
            r.lower = false;
            r
        };
        let mut earlier = vec![
            sample(3., 2),
            sample(4., 3),
            sample(2., 2),
            sample(4., 4),
            sample(7., 0),
        ];
        let mut now = sample(4., 3);
        let mut foreign = sample(9., 1);
        foreign
            .conditions
            .insert("gpu_model".into(), "other".into());
        earlier.push(foreign);
        earlier.push(Record {
            exit: 3,
            ..sample(8., 1)
        });
        assert!(compare(&earlier, &now).contains("comparison withheld"));
        earlier.swap(0, 6);
        let text = compare(&earlier, &now);
        assert!(
            text.ends_with(
                "Pareto (higher vs seconds): 3 at 2s, 4 at 3s (2 distinct points from 5 runs)"
            ),
            "{text}"
        );
        now.lower = true;
        earlier.iter_mut().for_each(|r| r.lower = true);
        let text = compare(&earlier, &now);
        assert!(
            text.contains("Pareto (lower vs seconds): 2 at 2s (1 distinct point from 5 runs)"),
            "{text}"
        );
        for r in earlier.iter_mut().chain([&mut now]) {
            r.conditions.remove("seed");
        }
        assert!(!compare(&earlier, &now).contains("Pareto"));
    }

    #[test]
    fn speed_needs_the_hardware_and_precision_and_quality_the_data_and_budget() {
        let speed = Some(Kind::Speed);
        let gpu = [
            ("gpu_model", "A100"),
            ("gpu_count", "4"),
            ("precision", "bf16"),
        ];
        let level = |then: &Record, now: &Record| judge(then, now);
        let a = with(speed, 1.0, "t1", &gpu);
        // Same conditions on other computers: the hardware is what counts.
        let mut b = with(speed, 2.0, "t2", &gpu);
        (b.machine, b.computer) = ("lab".into(), None);
        assert_eq!(level(&a, &b), (Level::Comparable, vec![]));
        let other_gpu = with(speed, 2.0, "t2", &[("gpu_model", "H100"), gpu[1], gpu[2]]);
        assert_eq!(
            level(&a, &other_gpu),
            (Level::Incomparable, vec!["other gpu_model (A100)".into()])
        );
        let no_gpu = with(speed, 2.0, "t2", &gpu[1..]);
        assert_eq!(
            level(&no_gpu, &a),
            (
                Level::Unknown,
                vec!["gpu_model unknown for the earlier run".into()]
            )
        );
        let fp32 = with(speed, 2.0, "t2", &[gpu[0], gpu[1], ("precision", "fp32")]);
        assert_eq!(level(&a, &fp32).0, Level::Incomparable);
        let cuda = with(
            speed,
            2.0,
            "t2",
            &[gpu[0], gpu[1], gpu[2], ("cuda", "12.4")],
        );
        assert_eq!(
            level(&a, &cuda),
            (
                Level::PartiallyComparable,
                vec!["cuda unknown for the earlier run".into()]
            )
        );
        // On the same code a partial match is no repeat, and no other code to compare
        // with. It is still named, before a run that cannot be compared at all.
        let again = |r: &Record| Record {
            tree: a.tree.clone(),
            ..r.clone()
        };
        assert_eq!(
            compare(&[a.clone(), again(&other_gpu)], &again(&cuda)),
            "b 2 at t2: partially_comparable against 1 at t1: cuda unknown for the earlier run"
        );
        // What would decide against it, known on one side only, leaves it open.
        let batch = with(
            speed,
            2.0,
            "t2",
            &[gpu[0], gpu[1], gpu[2], ("batch_size", "64")],
        );
        assert_eq!(
            level(&a, &batch),
            (
                Level::Unknown,
                vec!["batch_size unknown for the earlier run".into()]
            )
        );
        // A tenth of the work in less time is no speed.
        for key in ["evaluation_budget", "dataset", "split"] {
            let of = |v| with(speed, 1.0, "t2", &[&gpu[..], &[(key, v)]].concat());
            assert_eq!(
                level(&of("1000"), &of("100")),
                (Level::Incomparable, vec![format!("other {key} (1000)")])
            );
            let one_side = vec![format!("{key} unknown for this run")];
            assert_eq!(level(&of("1000"), &a), (Level::Unknown, one_side));
        }
        // A run without a kind is judged by the rule without one, not by the earlier's.
        assert_eq!(
            level(&b, &with(None, 2.0, "t3", &gpu)),
            (Level::Incomparable, vec!["other machine (lab)".into()])
        );
        let cpu = [
            ("cpu_model", "epyc"),
            ("gpu_count", "0"),
            ("precision", "fp32"),
        ];
        assert_eq!(
            level(&with(speed, 1.0, "t1", &cpu), &with(speed, 2.0, "t2", &cpu)).0,
            Level::Comparable
        );

        let quality = Some(Kind::Quality);
        let data = [
            ("dataset", "casf"),
            ("dataset_version", "2016"),
            ("split", "test"),
            ("evaluation_budget", "1000"),
        ];
        let q = with(quality, 0.8, "t1", &[&data[..], &gpu[..]].concat());
        // Accuracy on other GPUs is still accuracy on the same data.
        let other_gpus = with(
            quality,
            0.9,
            "t2",
            &[
                &data[..],
                &[("gpu_model", "H100"), ("gpu_count", "1"), gpu[2]],
            ]
            .concat(),
        );
        assert_eq!(level(&q, &other_gpus).0, Level::Comparable);
        let other_data = with(
            quality,
            0.9,
            "t2",
            &[("dataset", "pdbbind"), data[1], data[2], data[3]],
        );
        let (to, why) = level(&q, &other_data);
        assert_eq!(
            (to, &why[0][..]),
            (Level::Incomparable, "other dataset (casf)")
        );
        let budget = with(
            quality,
            0.9,
            "t2",
            &[data[0], data[1], data[2], ("evaluation_budget", "50")],
        );
        assert_eq!(level(&q, &budget).0, Level::Incomparable);
        let half = with(
            quality,
            0.9,
            "t2",
            &[&data[..], &[("precision", "fp16")]].concat(),
        );
        assert_eq!(
            level(&q, &half),
            (
                Level::PartiallyComparable,
                vec!["other precision (bf16)".into()]
            )
        );
        assert_eq!(level(&q, &a).0, Level::Incomparable);
        // Without a kind every condition counts, and one side's alone is unknown.
        let plain = with(None, 1.0, "t1", &[("dataset", "casf")]);
        assert_eq!(level(&plain, &with(None, 1.0, "t2", &[])).0, Level::Unknown);
        assert_eq!(
            level(&plain, &with(None, 1.0, "t2", &[("dataset", "CASF")])).0,
            Level::Comparable
        );
        // The unit is part of the number, for every kind and to the letter.
        for (kind, rest) in [(speed, &gpu[..]), (quality, &data[..]), (None, &[])] {
            let given = |unit| with(kind, 1.0, "t1", &[rest, &[("unit", unit)]].concat());
            assert_eq!(level(&given("MB/s"), &given("MB/s")).0, Level::Comparable);
            assert_eq!(
                level(&given("MB/s"), &given("Mb/s")),
                (Level::Incomparable, vec!["other unit (MB/s)".into()])
            );
            assert_eq!(
                level(&with(kind, 1.0, "t1", rest), &given("MB/s")),
                (
                    Level::Unknown,
                    vec!["unit unknown for the earlier run".into()]
                )
            );
            let printed = |unit: Option<&str>| Record {
                unit: unit.map(Into::into),
                ..with(kind, 1.0, "t1", rest)
            };
            for (then, now, to, shown) in [
                (" s", " ms", Level::Incomparable, "(s, now ms)"),
                ("", "%", Level::Unknown, "(none, now %)"),
                ("k", "", Level::Unknown, "(k, now none)"),
                ("k", " it/s", Level::Incomparable, "(k, now it/s)"),
                (" it/s", "", Level::Unknown, "(it/s, now none)"),
                ("", " it/s", Level::Unknown, "(none, now it/s)"),
            ] {
                let why = vec![format!("printed unit differs {shown}")];
                assert_eq!(level(&printed(Some(then)), &printed(Some(now))), (to, why));
            }
            // A space is no difference, and older records do not hold the unit.
            assert_eq!(level(&printed(None), &printed(Some("%"))).0, Level::Unknown);
            for (then, now) in [(Some(" ms"), Some("ms")), (None, Some("")), (None, None)] {
                assert_eq!(
                    level(&printed(then), &printed(now)),
                    (Level::Comparable, vec![])
                );
            }
        }
        // What was never given, and what was given but says nothing, are named apart.
        let cut = |budget| with(quality, 0.9, "t2", &[&data[..3], budget].concat());
        let (none, open) = (cut(&[]), cut(&[("evaluation_budget", "null")]));
        for (then, now, reason) in [
            (&q, &none, "unknown for this run"),
            (&q, &open, "not fully known for this run"),
            (&none, &none, "unknown for both"),
            (&open, &open, "not fully known for both"),
            (
                &none,
                &open,
                "unknown for the earlier run, not fully known for this run",
            ),
        ] {
            let (to, why) = level(then, now);
            assert_eq!(to, Level::Unknown);
            assert!(
                why.contains(&format!("evaluation_budget {reason}")),
                "{why:?}"
            );
        }
        // Identical placeholders or clipped prefixes are not matched inputs.
        let long = "x".repeat(CONDITION_BYTES);
        for value in ["unknown", "N/A", "?", "null", "NaN", scrub::MARK, &long] {
            for (kind, key, expected) in [
                (quality, "dataset", Level::Unknown),
                (quality, "dataset_fingerprint", Level::Unknown),
                (None, "data", Level::Unknown),
                (quality, "note", Level::PartiallyComparable),
            ] {
                let r = with(kind, 1., "t1", &[&data[..], &[(key, value)]].concat());
                let (got, why) = level(&r, &r);
                assert_eq!(got, expected, "{key}={value}: {why:?}");
                assert_ne!(level(&q, &r).0, Level::Comparable);
            }
        }
    }

    #[test]
    fn repeats_are_summarized_and_shared_seeds_count_once_each() {
        let at = |v, tree: &str, seed: &str| with(None, v, tree, &[("seed", seed)]);
        let text = compare(&[at(80.0, "aaaaaaaa1", "1")], &at(90.0, "bbbbbbbb1", "2"));
        assert!(
            text.contains("12.5% higher than the last (80 at aaaaaaaa)")
                && !text.contains("best so far")
                && text.contains("\npartially_comparable: no matched seeds\n"),
            "{text}"
        );
        let before = [
            at(80.0, "aaaaaaaa1", "1"),
            at(82.0, "aaaaaaaa1", "2"),
            at(88.0, "bbbbbbbb1", "1"),
            at(92.0, "bbbbbbbb1", "2"),
        ];
        let text = compare(&before, &at(91.0, "bbbbbbbb1", "3"));
        assert_eq!(
            text,
            "b 91 at bbbbbbbb: 11.1% better than the last on 2 matched seeds \
             (90 vs 81 at aaaaaaaa), best so far 92 at bbbbbbbb\n\
             comparable: seeds or repeats differ, so each matched seed counts once\n\
             2 matched seeds: 90 vs 81, 2 better, 0 worse, 0 tied (this code vs the last)\n\
             paired differences (this code - the last, higher is better): seed 1 +8, seed 2 +10; \
             count 2, mean +9, median +9, sample sd 1.414\n\
             this code: n=3, mean 90.333, median 91, min 88, max 92, sd 2.082; \
             aaaaaaaa: n=2, mean 81, median 81, min 80, max 82, sd 1.414; \
             no test of chance was made"
        );
        let unpaired = compare(&before, &at(99.0, "bbbbbbbb1", "3"));
        assert!(
            first(&unpaired).ends_with("; among comparable runs, best so far 92 at bbbbbbbb"),
            "{unpaired}"
        );
        // The same seeds, each equally often: the means of all runs say the same.
        let even = compare(&before[..3], &before[3]);
        assert!(
            first(&even).ends_with(
                "pooled mean 90 of 2 runs of this code: 11.1% better than the last \
                 (mean 81 of 2 runs at aaaaaaaa), the best single run so far"
            ) && even.contains("\ncomparable\n"),
            "{even}"
        );
        // One good run does not make code that lost the best.
        let lost = [
            before[2].clone(),
            before[2].clone(),
            at(70.0, "aaaaaaaa1", "1"),
        ];
        let lost = compare(&lost, &at(89.0, "aaaaaaaa1", "1"));
        assert!(
            first(&lost).ends_with(
                "pooled mean 79.5 of 2 runs of this code: 9.7% worse than the last \
                 (mean 88 of 2 runs at bbbbbbbb), the best single run so far"
            ),
            "{lost}"
        );
        // The first seed of new code is set against that seed, not against the easier one.
        let easier = [at(80.0, "old", "1"), at(95.0, "old", "2")];
        assert_eq!(
            compare(&easier, &at(84.0, "new", "1")),
            "b 84 at new: 5.0% better than the last on 1 matched seed (84 vs 80 at old); \
             among comparable runs, the best single run so far\n\
             comparable: seeds or repeats differ, so each matched seed counts once\n\
             this code: one observation; old: n=2, mean 87.5, median 87.5, min 80, max 95, \
             sd 10.607; one observation on a side says nothing about chance"
        );
        let same = [
            at(0.1, "old", "1"),
            at(0.1, "old", "1"),
            at(0.1, "old", "1"),
            at(0.1, "new", "1"),
        ];
        assert!(compare(&same, &at(0.5, "new", "2")).contains("0 better, 0 worse, 1 tied"));
        let decimal = [
            at(0.15, "old", "1"),
            at(1.0, "old", "2"),
            at(0.1, "new", "1"),
            at(0.2, "new", "1"),
        ];
        assert!(compare(&decimal, &at(1.0, "new", "2")).contains("0 better, 0 worse, 2 tied"));
        // The first line follows the same rule as the seeds under it.
        let text = compare(
            &[decimal[0].clone(), decimal[0].clone(), decimal[2].clone()],
            &decimal[3],
        );
        assert!(
            first(&text).contains("the same as the last (mean 0.15 of 2 runs at old)")
                && text.contains("1 matched seed: 0.15 vs 0.15, 0 better, 0 worse, 1 tied"),
            "{text}"
        );
        let huge = [
            at(f64::MAX, "old", "1"),
            at(f64::MAX, "old", "2"),
            at(f64::MAX, "new", "1"),
        ];
        let text = compare(&huge, &at(f64::MAX, "new", "2"));
        assert!(
            text.contains("2 tied") && !text.contains("inf") && !text.contains("NaN"),
            "{text}"
        );
        // More repetitions of the easier seed can reverse the pooled result
        // even when this code lost on every seed. Count each shared seed once.
        let mut repeats = [
            at(10.0, "old", "1"),
            at(12.0, "old", "1"),
            at(14.0, "old", "1"),
            at(90.0, "old", "2"),
            at(11.0, "new", "1"),
            at(88.0, "new", "2"),
            at(89.0, "new", "2"),
            at(90.0, "new", "2"),
        ];
        let summary = |runs: &[Record]| compare(&runs[..7], &runs[7]);
        let text = summary(&repeats);
        assert!(
            text.contains("mean 69.5") && text.contains("mean 31.5"),
            "{text}"
        );
        assert!(
            text.contains("2 matched seeds: 50 vs 51, 0 better, 2 worse"),
            "{text}"
        );
        assert_eq!(
            first(&text),
            "b 90 at new: 2.0% worse than the last on 2 matched seeds (50 vs 51 at old)"
        );
        for r in &mut repeats {
            r.lower = true;
        }
        let text = summary(&repeats);
        assert!(text.contains("2 matched seeds: 50 vs 51, 2 better, 0 worse"));
        assert!(
            first(&text).contains("2.0% better than the last on 2 matched seeds"),
            "{text}"
        );
        assert!(
            text.contains(
                "lower is better): seed 1 -1, seed 2 -1; count 2, mean -1, median -1, sample sd 0\n"
            ),
            "{text}"
        );
        repeats[4].value = Some(12.0);
        assert!(summary(&repeats).contains("1 better, 0 worse, 1 tied"));
        for r in &mut repeats[4..] {
            r.conditions.remove("seed");
        }
        let text = summary(&repeats);
        assert!(
            text.contains("no matched seeds") && !text.contains("best so far"),
            "{text}"
        );
        for r in &mut repeats[..4] {
            r.conditions.remove("seed");
        }
        assert!(!summary(&repeats).contains("matched seeds"));
        for label in ["unknown", "?", scrub::MARK] {
            for r in &mut repeats {
                r.conditions.insert("seed".into(), label.into());
            }
            assert!(summary(&repeats).contains("no matched seeds"));
        }

        // Repeats without another code to compare with are only described.
        let text = compare(&before[2..3], &at(88.0, "bbbbbbbb1", "3"));
        assert_eq!(
            text,
            "b 88 at bbbbbbbb: this code: n=2, mean 88, median 88, min 88, max 88, sd 0"
        );
        // What rounding leaves of equal values is no spread.
        let tenths = [at(0.1, "c1", "1"), at(0.1, "c1", "2")];
        assert!(compare(&tenths, &at(0.1, "c1", "3")).ends_with(", sd 0"));

        // A partial match must not win a superlative in a later comparison, even when
        // the most recent baseline is comparable. That it was left out is said.
        let observation = |v, tree, seed, precision| {
            with(
                Some(Kind::Quality),
                v,
                tree,
                &[
                    ("dataset", "fixture"),
                    ("dataset_version", "r1"),
                    ("split", "test"),
                    ("evaluation_budget", "100"),
                    ("seed", seed),
                    ("precision", precision),
                ],
            )
        };
        for mut other in [
            observation(0.94, "t", "4", "bf16"),
            observation(0.81, "z", "3", "fp32"),
        ] {
            let mut baseline = observation(0.72, "base", "4", "fp32");
            let mut current = observation(0.76, "y", "4", "fp32");
            let best = "; among comparable runs, the best so far";
            let summary = compare(&[other.clone(), baseline.clone()], &current);
            assert!(first(&summary).ends_with(best), "{summary}");
            for r in [&mut other, &mut baseline, &mut current] {
                r.lower = true;
                r.value = r.value.map(|v| 1.0 - v);
            }
            let summary = compare(&[other, baseline], &current);
            assert!(first(&summary).ends_with(best), "{summary}");
        }
        // Nor does it hide the earlier run that shows this code lost.
        let now = observation(0.79, "y", "4", "fp32");
        let base = |v, seed, precision| observation(v, "base", seed, precision);
        let text = compare(&[base(0.8, "4", "fp32"), base(0.78, "4", "bf16")], &now);
        assert!(
            text.starts_with("b 0.79 at y: 1.3% worse than the last (0.8 at base)\ncomparable\n"),
            "{text}"
        );
        // Alone it makes a number higher, not better, and gives all the reasons.
        for lower in [false, true] {
            let mut runs = [
                base(0.78, "5", "bf16"),
                base(0.78, "6", "bf16"),
                observation(0.79, "y", "7", "fp32"),
                now.clone(),
            ];
            runs.iter_mut().for_each(|r| r.lower = lower);
            let text = compare(&runs[..3], &runs[3]);
            assert!(
                text.starts_with(
                    "b 0.79 at y, pooled mean 0.79 of 2 runs of this code: \
                     1.3% higher than the last (mean 0.78 of 2 runs at base)\n\
                     partially_comparable: other precision (bf16), no matched seeds\n"
                ),
                "{text}"
            );
        }
        // At the retention limit, different budgets and failed runs cannot
        // enter either mean, even when they share the code of a good run.
        let quality = |tree, seed, budget| {
            with(
                Some(Kind::Quality),
                0.5,
                tree,
                &[
                    ("dataset", "sample"),
                    ("dataset_version", "1"),
                    ("split", "test"),
                    ("evaluation_budget", budget),
                    ("seed", seed),
                ],
            )
        };
        let many: Vec<_> = (0..MOST_RECORDS)
            .map(|i| match (i + 1) % 4 {
                0 => quality("aaaaaaaa", "1", "100"),
                1 => quality("bbbbbbbb", "2", "100"),
                2 => quality("aaaaaaaa", "3", "200"),
                _ => Record {
                    value: None,
                    exit: 3,
                    ..quality("bbbbbbbb", "4", "100")
                },
            })
            .collect();
        let text = compare(&many, &quality("bbbbbbbb", "5", "100"));
        assert!(
            text.contains("this code: n=251") && text.contains("aaaaaaaa: n=250"),
            "{text}"
        );
    }

    #[test]
    fn sign_interval_uses_two_tails_without_truncating_the_sample() {
        for n in [0, 1, 5, 101, usize::MAX] {
            assert_eq!(median_rank(n), None, "{n}");
        }
        for (n, k) in [
            (6, 1),
            (8, 1),
            (9, 2),
            (12, 3),
            (20, 6),
            (50, 18),
            (100, 40),
        ] {
            assert_eq!(median_rank(n), Some(k), "{n}");
        }
    }

    #[test]
    fn paired_differences_include_only_successful_shared_seeds() {
        let at = |v, tree: &str, seed: &str| with(None, v, tree, &[("seed", seed)]);
        let records = [
            at(1.0, "old", "1"),
            at(5.0, "old", "2"),
            at(7.0, "old", "3"),
            Record {
                exit: 3,
                ..at(1000.0, "new", "2")
            },
            Record {
                value: None,
                failure: Some("invalid report".into()),
                ..at(0.0, "new", "3")
            },
            at(4.0, "new", "1"),
        ];
        let text = compare(&records, &at(100.0, "new", "9"));
        assert!(
            text.contains("seed 1 +3; count 1, mean +3, median +3\n")
                && !text.contains("sample sd"),
            "{text}"
        );
        let records = [
            at(10.0, "old", "1"),
            at(10.0, "old", "2"),
            at(10.0, "old", "3"),
            at(8.0, "new", "1"),
            at(10.0, "new", "2"),
        ];
        let text = compare(&records, &at(17.0, "new", "3"));
        assert!(
            text.contains(
                "seed 1 -2, seed 2 0, seed 3 +7; count 3, mean +1.667, median 0, sample sd 4.726"
            ),
            "{text}"
        );
        let many: Vec<_> = (0..12)
            .flat_map(|i| {
                let seed = format!("{i:02}");
                [at(1.0, "old", &seed), at(2.0, "new", &seed)]
            })
            .collect();
        let text = compare(&many[..23], &many[23]);
        assert!(text.contains("seed 09 +1, +2 more; count 12, mean +1, median +1, sample sd 0"));
        assert!(text.contains("median paired difference: [1, 1]"), "{text}");
        // Repeats are not new seeds. Roundoff ties count as zero.
        let repeated: Vec<_> = (0..6)
            .flat_map(|i| {
                let s = i.to_string();
                [at(0.15, "old", &s), at(0.1, "new", &s), at(0.2, "new", &s)]
            })
            .collect();
        let five = compare(&repeated[..14], &repeated[14]);
        assert!(
            five.contains("5 matched seeds") && !five.contains("interval"),
            "{five}"
        );
        let six = compare(&repeated[..17], &repeated[17]);
        assert!(
            six.contains("6 tied") && six.contains("median paired difference: [0, 0]"),
            "{six}"
        );
        let interval = |values: &[f64]| {
            let pairs: Vec<_> = values.iter().map(|&v| ("seed", v)).collect();
            paired(&pairs, false)
        };
        // The second smallest and largest of nine. Rounding either endpoint to
        // three places would narrow the interval.
        let nine = interval(&[9., -1., -5., -5.0001, -9., -3., -2., -4., 1.0001]);
        assert!(
            nine.contains("median paired difference: [-5.0001, 1.0001]"),
            "{nine}"
        );
        assert!(nine.contains("independent") && nine.contains("95%"));
        assert!(interval(&[1.; 100]).contains("interval"));
        assert!(!interval(&[1.; 101]).contains("interval"));
        assert!(!interval(&[0., 0., 0., 0., 0., f64::INFINITY]).contains("interval"));
    }

    #[test]
    fn finite_observations_do_not_print_infinite_percentages_or_spreads() {
        let at = |v, tree: &str, seed: &str| with(None, v, tree, &[("seed", seed)]);
        let huge = [
            at(-f64::MAX, "old", "1"),
            at(0.0, "old", "2"),
            at(f64::MAX, "new", "1"),
        ];
        let text = compare(&huge, &at(1.0, "new", "2"));
        assert!(
            !text.contains("inf") && text.contains("difference out of range"),
            "{text}"
        );
        let text = compare(&[at(-f64::MAX, "old", "1")], &at(f64::MAX, "new", "1"));
        assert!(text.contains("200.0% better"), "{text}");
        let text = compare(
            &[at(f64::MIN_POSITIVE, "old", "1")],
            &at(f64::MAX, "new", "1"),
        );
        assert!(!text.contains("inf%"), "{text}");
        assert!(!describe(&[1e200, -1e200]).contains("inf"));
        assert!(describe(&[1e12, 1e12 + 1.0]).ends_with("sd 0.707"));
    }

    #[test]
    fn slurm_s_gpus_count_only_where_its_rows_agree_and_what_is_given_wins() {
        let row = |gpus, kind: Option<&str>| slurm::Job {
            gpus,
            gpu_type: kind.map(Into::into),
            ..Default::default()
        };
        let a100 = row(Some(2), Some("A100"));
        assert_eq!(
            allocated(&[a100.clone(), a100.clone()]),
            (Some(2), Some("a100".into()))
        );
        assert_eq!(
            allocated(&[a100.clone(), row(Some(2), Some("h100"))]),
            (Some(2), None)
        );
        assert_eq!(allocated(&[a100.clone(), row(Some(4), None)]), (None, None));
        assert_eq!(allocated(&[]), (None, None));
        // Two jobs whose GPUs Slurm named compare without anybody saying more.
        let job = |kind: &str| Record {
            gpus: Some(2),
            gpu_type: Some(kind.into()),
            computer: None,
            ..rec(1.0, "x")
        };
        assert_eq!(judge(&job("a100"), &job("a100")).0, Level::Comparable);
        assert_eq!(
            judge(&job("a100"), &job("h100")),
            (Level::Incomparable, vec!["other gpu_model (a100)".into()])
        );
        let mut given = job("a100");
        given.conditions.insert("gpu_model".into(), "H100".into());
        given.conditions.insert("gpu_count".into(), "2".into());
        assert_eq!(comparison_fields(&given)["gpu_model"], "H100");
        assert_eq!(
            disagreements(&given),
            ["gpu_model H100 was given; Slurm gave the job a100"]
        );
        for (slurm, said, same) in [
            ("a100", "NVIDIA A100-SXM4-40GB", true),
            ("2080ti", "NVIDIA GeForce RTX 2080 Ti", true),
            ("a10", "NVIDIA A100-SXM4-40GB", false),
            ("l4", "L40S", false),
        ] {
            given.gpu_type = Some(slurm.into());
            given.conditions.insert("gpu_model".into(), said.into());
            assert_eq!(disagreements(&given).is_empty(), same, "{slurm} {said}");
        }
        // A version that nobody checked compares as unknown.
        let id = "casf@2016".to_string();
        let mut dataset = remote::Dataset { id, checked: true };
        let version = |d: &remote::Dataset| data_conditions(d)["dataset_version"].clone();
        assert_eq!(version(&dataset), "2016");
        dataset.checked = false;
        assert!(!known(&version(&dataset)));
    }

    #[test]
    fn records_of_before_the_conditions_still_load() {
        let old = r#"{"name":"b","metric":"m","value":1.0,"lower":false,"command":"run",
            "machine":"local","computer":null,"job":null,"gpus":null,"commit":"x","changed":0,
            "tree":null,"started_at":0,"secs":1,"exit":0}"#;
        let r: Record = serde_json::from_str(&old.replace('\n', "")).unwrap();
        assert!(r.kind.is_none() && r.conditions.is_empty() && r.workspace.is_none());
        assert!(r.unit.is_none());
    }

    #[test]
    fn a_results_file_gives_conditions_and_the_value_or_a_reason() {
        let picks = [("data".to_string(), "eval.set.name".to_string())];
        let text = r#"{"dataset": {"name": "casf", "version": 2016}, "hardware": {"gpu_model": "A100"},
            "configuration": {"seed": 7, "batch_size": 32.0}, "eval": {"set": {"name": "core"}},
            "metrics": {"auc": 0.91}}"#;
        let (found, value) = read_meta(text, "auc", &picks).unwrap();
        let want = [
            ("batch_size", "32"),
            ("data", "core"),
            ("dataset", "casf"),
            ("dataset_version", "2016"),
            ("gpu_model", "A100"),
            ("seed", "7"),
        ];
        let want: BTreeMap<_, _> = want
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!((found, value), (want, Some(0.91)));
        assert_eq!(
            read_meta(r#"{"a.b": "3"}"#, "a.b", &[]).unwrap().1,
            Some(3.0)
        );
        assert_eq!(
            read_meta("{}", "auc", &[]).unwrap(),
            (BTreeMap::new(), None)
        );
        // A metric named like a condition is no condition; NaN where nothing is read is
        // no matter.
        let metrics = r#"{"auc": 0.9, "precision": 0.83, "seed": 1, "curve": [NaN, -Infinity],
            "note": "x: NaN \"y, Infinity\" \\", "z": NaN}"#;
        assert_eq!(
            read_meta(metrics, "auc", &[]).unwrap(),
            (BTreeMap::new(), Some(0.9))
        );
        for (text, why) in [
            ("", "is empty"),
            (r#"{"auc": 0.9"#, "incomplete"),
            (r#"{"auc": NaN}"#, "has auc = NaN, not a finite number"),
            (
                r#"{"auc": 1, "runtime": {"precision": NaN}}"#,
                "runtime.precision = NaN",
            ),
            (r#"{"auc": null}"#, "not a finite number"),
            (r#"{"auc": "inf"}"#, "not a finite number"),
            ("[1, 2", "incomplete"),
            // The NaN before the end is not what is wrong with the file.
            (r#"{"curve": [NaN, 1], "auc": 0.9"#, "incomplete"),
        ] {
            let got = read_meta(text, "auc", &[]).unwrap_err();
            assert!(got.contains(why), "{text}: {got}");
        }
        // The metric may name a whole list, or what must not be shown.
        let key = ["ghp", "_", &"a".repeat(30)].concat();
        // Redact before clipping: a partial token may no longer be recognizable.
        let pad = "x".repeat(CONDITION_BYTES - 18);
        let crossed =
            read_meta(&format!(r#"{{"auc":["{pad}","{key}"]}}"#), "auc", &[]).unwrap_err();
        assert!(crossed.contains("[redacted]"));
        for (value, shown) in [
            (
                format!("[{}1]", "0.5, ".repeat(9999)),
                "has auc = [0.5,0.5,",
            ),
            (
                format!(r#"{{"by": "{key}"}}"#),
                r#"has auc = {"by":"[redacted]"}, not a finite number"#,
            ),
        ] {
            let got = read_meta(&format!(r#"{{"auc": {value}}}"#), "auc", &[]).unwrap_err();
            assert!(got.starts_with(shown) && got.len() < 300, "{shown}: {got}");
        }
        assert!(
            read_meta("{}", "auc", &picks)
                .unwrap_err()
                .contains("eval.set.name")
        );
        assert!(pair("gpu_model=A100").is_ok() && pair("x").is_err() && pair("a b=1").is_err());
    }
}
