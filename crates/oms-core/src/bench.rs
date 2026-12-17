//! A measured number tied to the code that gave it, and what it is compared with.
//! One file of records per project, in the state directory.
use crate::{
    remote, scrub,
    store::{Store, write_atomic},
    types::{Failure, Result},
    workspace,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};

const MOST_RECORDS: usize = 1000;
/// Of the output, the end is where a command says what came out.
const MOST_TAIL: usize = 1 << 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub name: String,
    pub metric: String,
    /// None for a command that failed, or gave no number that can be compared.
    pub value: Option<f64>,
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
    /// The commit that was checked out, and the files that differed from it.
    pub commit: Option<String>,
    pub changed: usize,
    /// The exact files: a tree here, the commit made of them for what ran elsewhere.
    pub tree: Option<String>,
    pub started_at: i64,
    pub secs: i64,
    pub exit: i32,
}

/// The end of some output, in memory only.
#[derive(Default)]
pub struct Tail {
    bytes: Vec<u8>,
    cut: bool,
}

impl Tail {
    pub fn push(&mut self, chunk: &[u8]) {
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
/// or `"name": 1`, with an exponent and a unit or % after it. Not finite is possible.
pub fn read_value(text: &str, metric: &str) -> Option<f64> {
    let number =
        r"[+-]?(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?|(?i:[+-]?(?:nan|inf(?:inity)?))\b";
    let name = regex::escape(metric);
    let pattern =
        format!(r#"(?m)(?:^|[^A-Za-z0-9_]){name}(["']?[ \t]*[:=]?[ \t]*["']?)({number})"#);
    let found = Regex::new(&pattern)
        .ok()?
        .captures_iter(text)
        .collect::<Vec<_>>();
    // Nothing between the name and the digits means the name goes on: `loss12`.
    let found = found.iter().filter(|c| !c[1].is_empty());
    found.filter_map(|c| c[2].parse().ok()).next_back()
}

/// The value of a finished command and the exit code `bench` gives, with a word
/// for the reader. One that failed is not read; one that gave no number is no success.
pub fn settle(text: &str, metric: &str, exit: i32) -> (Option<f64>, i32, Option<String>) {
    if exit != 0 {
        return (None, exit, None);
    }
    match read_value(text, metric) {
        Some(v) if v.is_finite() => (Some(v), 0, None),
        Some(v) => (None, 1, Some(format!("{metric} is {v}: not compared"))),
        None => (
            None,
            1,
            Some(format!("no number for `{metric}` in the output")),
        ),
    }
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
    let root = workspace::root(cwd).await;
    let root = root.ok_or_else(|| Failure::invalid("this is no git repository"))?;
    let head = workspace::git(&root, &["rev-parse", "HEAD"], &[]).await?;
    let head = head.trim().to_string();
    let index = store.bench().join(format!("{}.index", std::process::id()));
    let seen = workspace::snapshot(&root, &index).await;
    let _ = std::fs::remove_file(&index);
    let (tree, _) = seen?;
    let before = workspace::tree(&root, &head).await?;
    let args = [
        "diff-tree",
        "-r",
        "--no-renames",
        "--name-only",
        &before,
        &tree,
    ];
    let changed = workspace::git(&root, &args, &[]).await?.lines().count();
    Ok((head, changed, tree))
}

fn file(store: &Store, key: &str) -> std::path::PathBuf {
    store.bench().join(format!("{key}.jsonl"))
}

/// Oldest first. A line that cannot be read is skipped.
pub fn load(store: &Store, key: &str) -> Vec<Record> {
    let text = std::fs::read_to_string(file(store, key)).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Rewrites the file under a lock, so that two processes lose nothing.
pub fn save(store: &Store, key: &str, record: &Record) -> Result<()> {
    let mut turn = None;
    for _ in 0..100 {
        turn = store.lock(&format!("bench/{key}.lock"))?;
        if turn.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _turn = turn.ok_or_else(|| Failure::invalid("another bench is writing the records"))?;
    let line = serde_json::to_string(record).map_err(|e| Failure::invalid(e.to_string()))?;
    let old = std::fs::read_to_string(file(store, key)).unwrap_or_default();
    let mut lines: Vec<&str> = old.lines().collect();
    lines.push(&line);
    let text = lines[lines.len().saturating_sub(MOST_RECORDS)..].join("\n") + "\n";
    write_atomic(&file(store, key), text.as_bytes())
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

/// How `then` was measured otherwise than `now`; nothing when they can be compared.
fn differences(then: &Record, now: &Record) -> Vec<String> {
    let unknown = |c: &Option<String>| c.clone().unwrap_or_else(|| "unknown".into());
    let mut out = Vec::new();
    if then.metric != now.metric {
        out.push(format!("other metric ({})", then.metric));
    }
    if then.lower != now.lower {
        out.push("other direction".into());
    }
    if then.command != now.command {
        out.push("other command".into());
    }
    if then.machine != now.machine {
        out.push(format!("other machine ({})", then.machine));
    }
    if then.computer != now.computer {
        out.push(format!("other computer ({})", unknown(&then.computer)));
    }
    if let (Some(a), Some(b)) = (then.gpus, now.gpus)
        && a != b
    {
        out.push(format!("other number of GPUs ({a})"));
    }
    out
}

/// What `now` makes of the records before it. A verdict needs the same name, metric,
/// direction, command, machine and computer; it says better or worse and no more.
pub fn compare(earlier: &[Record], now: &Record) -> String {
    let Some(value) = now.value else {
        return format!("{}: no value recorded, exit code {}", now.name, now.exit);
    };
    let head = format!("{} {value} at {}", now.name, at(now));
    let seen = earlier.iter().filter(|r| r.name == now.name);
    let seen: Vec<_> = seen.filter_map(|r| Some((r.value?, r))).collect();
    let Some(&(then, latest)) = seen.last() else {
        return head;
    };
    let same: Vec<_> = seen
        .iter()
        .filter(|(_, r)| differences(r, now).is_empty())
        .collect();
    let Some(&&(then, last)) = same.last() else {
        let why = differences(latest, now).join(", ");
        return format!(
            "{head}: not comparable with {then} at {}: {why}",
            at(latest)
        );
    };
    let better = |a: f64, b: f64| if now.lower { a < b } else { a > b };
    let how = match value {
        v if v == then => "the same as".to_string(),
        v => {
            let word = if better(v, then) { "better" } else { "worse" };
            match then {
                0.0 => format!("{word} than"),
                _ => format!("{:.1}% {word} than", (v - then).abs() / then.abs() * 100.0),
            }
        }
    };
    let all = same.iter().copied().copied();
    let (top, best) = all
        .reduce(|a, b| if better(b.0, a.0) { b } else { a })
        .unwrap_or((then, last));
    let best = if better(value, top) {
        ", the best so far".into()
    } else if std::ptr::eq(best, last) {
        String::new()
    } else {
        format!(", best so far {top} at {}", at(best))
    };
    format!("{head}: {how} the last ({then} at {}){best}", at(last))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<f64> {
        read_value(text, "name")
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
        assert_eq!(read_value("a.b (x): 4", "a.b (x)"), Some(4.0));
    }

    #[test]
    fn a_tail_keeps_the_end_and_drops_the_line_it_cut() {
        let mut tail = Tail::default();
        let line = format!("{}\n", "x".repeat(999));
        for _ in 0..4000 {
            tail.push(line.as_bytes());
        }
        tail.push(b"name: 5\n");
        assert!(tail.bytes.len() <= 2 * MOST_TAIL);
        let text = tail.text();
        assert!(text.len() <= MOST_TAIL && text.starts_with('x') && text.ends_with("name: 5\n"));
        assert_eq!(read(&text), Some(5.0));
    }

    #[test]
    fn a_failure_or_a_missing_number_is_no_success() {
        assert_eq!(settle("name: 2", "name", 0), (Some(2.0), 0, None));
        assert_eq!(settle("name: 2", "name", 4), (None, 4, None));
        let (value, exit, note) = settle("nothing", "name", 0);
        assert_eq!((value, exit), (None, 1));
        assert!(note.unwrap().contains("no number"));
        assert_eq!(settle("name: nan", "name", 0).1, 1);
    }

    fn rec(value: f64, commit: &str) -> Record {
        Record {
            name: "b".into(),
            metric: "m".into(),
            value: Some(value),
            lower: false,
            command: "run".into(),
            machine: "local".into(),
            computer: Some("pc".into()),
            job: None,
            gpus: None,
            commit: Some(commit.into()),
            changed: 0,
            tree: None,
            started_at: 0,
            secs: 1,
            exit: 0,
        }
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
             best so far 1300 at 55555555"
        );
        now.lower = true;
        assert!(
            compare(&before[..1], &now)
                .contains("not comparable with 1200 at 77aa01cd: other direction")
        );
        now.lower = false;
        assert!(compare(&before, &rec(1500.0, "x")).ends_with(", the best so far"));
        assert!(
            compare(&before[..1], &rec(1200.0, "x"))
                .contains("the same as the last (1200 at 77aa01cd)")
        );
        assert!(compare(&before[..1], &rec(900.0, "x")).contains("25.0% worse than the last"));
        let mut other = rec(1.0, "x");
        other.machine = "lab".into();
        other.command = "other".into();
        let text = compare(&before, &other);
        assert!(
            text.ends_with("other command, other machine (local)"),
            "{text}"
        );
        // Numbers of jobs on one and on four GPUs say nothing about the code.
        let gpus = |n| Record {
            gpus: Some(n),
            ..rec(1.0, "x")
        };
        let text = compare(&[gpus(4)], &gpus(1));
        assert!(text.ends_with("other number of GPUs (4)"), "{text}");
        assert_eq!(compare(&[], &now), "b 1250 at 3f2a91bc+2 files");
    }
}
