//! Advisory work-discovery rows from the CI producer's state-repository ledger.
//! These observations never certify the current checkout or authorize delivery.
use crate::{Error, Result, V, obj, require};
use oms_safe_fs::{Policy, Root};
use std::{collections::BTreeMap, path::Path, sync::atomic::AtomicBool};

const TAIL_BYTES: usize = 256 * 1024;
const ROW_BYTES: usize = 16 * 1024;

/// Coverage describes the read ledgers, not a live GitHub scan. `gap` names a
/// producer ledger that was not read; its rows are absent, not negative.
pub struct Rows {
    pub items: Vec<V>,
    pub scanned: usize,
    pub rejected: usize,
    pub complete: bool,
    pub gap: Option<&'static str>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Branch(String, String),
    Run(String, u64),
}

fn read(root: &Root, ledger: &Path) -> std::result::Result<(Vec<u8>, bool), oms_safe_fs::Error> {
    let relative = ledger
        .strip_prefix(Path::new("/"))
        .map_err(|_| oms_safe_fs::Error::InvalidPath)?;
    let tail =
        root.read_head_and_tail_os(relative.as_os_str(), 0, TAIL_BYTES, Policy::manifest())?;
    Ok((tail.tail, tail.truncated))
}

/// Read the state-repository ledger shared by `ci-status record` and
/// `observe_attempt`. `OMS_CI_LEDGER` redirects only `ci-status record`, so an
/// override is read together with the state ledger that `observe_attempt`
/// always writes. The override is an absolute, no-follow file, never an
/// alternate repository or a GitHub scan. A missing, unsafe or unreadable
/// selected ledger is unavailable to the caller; under an override, an absent
/// state ledger holds no attempts and an unreadable one is a coverage gap.
pub fn rows(state: &Path, limit: usize, interrupted: &AtomicBool) -> Result<Rows> {
    crate::check(interrupted)?;
    require((1..=32).contains(&limit), "invalid CI discovery row limit")?;
    let canonical = state.join(".oms/ci.jsonl");
    let selected = std::env::var_os("OMS_CI_LEDGER")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| canonical.clone());
    require(
        selected.is_absolute(),
        "CI discovery ledger must be absolute",
    )?;
    // Root at / so every component of an external override is checked without
    // canonicalizing a symlinked parent into apparently trusted storage.
    let root =
        Root::open(Path::new("/")).map_err(|_| Error::new(2, "CI discovery root unavailable"))?;
    let primary =
        read(&root, &selected).map_err(|_| Error::new(2, "CI discovery ledger unavailable"))?;
    let mut sources = Vec::new();
    let mut gap = None;
    if selected != canonical {
        crate::check(interrupted)?;
        match read(&root, &canonical) {
            Ok(source) => sources.push(source),
            Err(oms_safe_fs::Error::Missing) => {}
            Err(_) => gap = Some("state CI ledger unreadable"),
        }
    }
    sources.push(primary);
    let mut rows = from_tails(&sources, limit, interrupted)?;
    if gap.is_some() {
        rows.complete = false;
        rows.gap = gap;
    }
    crate::check(interrupted)?;
    Ok(rows)
}

/// Sources are ordered oldest first. Append order is recency only inside one
/// ledger, so a key observed with different rows in two ledgers keeps the
/// later source's row and marks coverage incomplete.
fn from_tails(sources: &[(Vec<u8>, bool)], limit: usize, stop: &AtomicBool) -> Result<Rows> {
    let mut result = Rows {
        items: Vec::new(),
        scanned: 0,
        rejected: 0,
        complete: true,
        gap: None,
    };
    let mut latest = BTreeMap::new();
    let mut order = 0usize;
    for (raw, truncated) in sources {
        result.complete &= !truncated;
        let mut own = BTreeMap::new();
        // A cut prefix and an unterminated append are not complete observations.
        let start = if *truncated {
            raw.iter()
                .position(|b| *b == b'\n')
                .map_or(raw.len(), |n| n + 1)
        } else {
            0
        };
        for line in raw[start..].split_inclusive(|b| *b == b'\n') {
            crate::check(stop)?;
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            result.scanned += 1;
            order += 1;
            let selected = line
                .strip_suffix(b"\n")
                .filter(|line| line.len() <= ROW_BYTES)
                .and_then(|line| project(line).ok());
            if let Some((key, row)) = selected {
                // Append order is the ledger's recency. Timestamps are evidence,
                // never mixed with ids or used to reorder producer observations.
                own.insert(key, (order, row));
            } else {
                result.rejected += 1;
                result.complete = false;
            }
        }
        for (key, (order, row)) in own {
            if latest
                .get(&key)
                .is_some_and(|(_, earlier): &(usize, V)| earlier != &row)
            {
                result.complete = false;
            }
            latest.insert(key, (order, row));
        }
    }
    let mut rows = latest.into_values().collect::<Vec<_>>();
    rows.sort_by_key(|(order, row)| {
        let priority = if super::red(row.get("conclusion").text().unwrap_or("")) {
            0
        } else if row.get("status").text() == Some("completed")
            && ["success", "neutral", "skipped"]
                .contains(&row.get("conclusion").text().unwrap_or(""))
        {
            2
        } else {
            1
        };
        (priority, std::cmp::Reverse(*order))
    });
    result.complete &= rows.len() <= limit;
    result.items = rows.into_iter().take(limit).map(|(_, row)| row).collect();
    Ok(result)
}

fn text<'a>(row: &'a V, key: &str, max: usize) -> Result<&'a str> {
    row.get(key)
        .text()
        .filter(|s| !s.trim().is_empty() && s.len() <= max && !s.chars().any(char::is_control))
        .ok_or_else(|| Error::new(2, "invalid CI discovery string"))
}

fn positive(row: &V, key: &str) -> Result<()> {
    require(
        row.get(key).integer(true) && row.get(key).py().parse::<u64>().is_ok(),
        "invalid CI discovery integer",
    )
}

fn scalar_shapes(row: &V) -> bool {
    let mut pending = vec![row];
    while let Some(value) = pending.pop() {
        match value {
            V::Null | V::Bool(_) => {}
            V::Str(bytes) if std::str::from_utf8(bytes).is_ok() => {}
            V::Num(n) => {
                let valid = if n.contains(['.', 'e', 'E']) {
                    n.parse::<f64>().is_ok_and(f64::is_finite)
                } else {
                    n.parse::<u64>().is_ok() || n.parse::<i64>().is_ok()
                };
                if !valid {
                    return false;
                }
            }
            V::Arr(values) => pending.extend(values),
            V::Obj(values) if values.keys().all(|k| std::str::from_utf8(k).is_ok()) => {
                pending.extend(values.values());
            }
            _ => return false,
        }
    }
    true
}

fn project(line: &[u8]) -> Result<(Key, V)> {
    // Strict parsing also rejects duplicate keys; the legacy V codec alone
    // accepts Python JSON constants and keeps the last duplicate object key.
    oms_context::parse_json_bounded(line, ROW_BYTES).map_err(|e| Error::new(2, e))?;
    let input = V::parse(line)?;
    require(scalar_shapes(&input), "invalid CI discovery scalar")?;
    require(
        input.get("schema") == &1usize.into(),
        "invalid CI discovery schema",
    )?;
    let status = text(&input, "status", 32)?;
    let conclusion = match input.get("conclusion") {
        V::Null => V::Null,
        _ => text(&input, "conclusion", 32)?.into(),
    };
    let mut row = obj([("status", status.into()), ("conclusion", conclusion)]);
    if input.has("ts") {
        let ts = text(&input, "ts", 40)?;
        require(
            chrono::DateTime::parse_from_rfc3339(ts).is_ok(),
            "invalid CI timestamp",
        )?;
        row.set("ts", ts);
    }
    let key = if input.get("kind").text() == Some("exact-run-attempt") {
        let identity = input.get("identity");
        let repository = text(identity, "repository", 256)?;
        let (owner, name) = repository
            .split_once('/')
            .ok_or_else(|| Error::new(2, "invalid CI repository"))?;
        require(
            crate::report::github_slug(owner, name)? == repository,
            "invalid CI repository",
        )?;
        let head = text(identity, "head_sha", 64)?;
        require(
            crate::hex(head, 40) || crate::hex(head, 64),
            "invalid CI head",
        )?;
        for name in ["workflow_id", "run_id", "run_attempt"] {
            positive(identity, name)?;
        }
        row.set("kind", "exact-run-attempt");
        row.set("sha", head);
        row.set("repository", repository);
        for name in ["workflow_id", "run_id", "run_attempt"] {
            row.set(name, identity.get(name).clone());
        }
        Key::Run(
            repository.to_owned(),
            identity.get("run_id").py().parse().unwrap(),
        )
    } else {
        require(!input.has("kind"), "unknown CI observation kind")?;
        let branch = text(&input, "branch", 256)?;
        let head = text(&input, "sha", 64)?;
        require(
            crate::hex(head, 40) || crate::hex(head, 64),
            "invalid CI head",
        )?;
        row.set("kind", "ci-status");
        row.set("branch", branch);
        row.set("sha", head);
        for name in ["run_id", "attempt"] {
            if input.has(name) {
                positive(&input, name)?;
                row.set(name, input.get(name).clone());
            }
        }
        if input.has("workflow") {
            row.set("workflow", text(&input, "workflow", 256)?);
        }
        if input.has("url") {
            row.set("url", text(&input, "url", 512)?);
        }
        Key::Branch(
            branch.to_owned(),
            row.get("workflow").text().unwrap_or("").to_owned(),
        )
    };
    // A changed structured field can alter identity or collide with another
    // row. Withhold that whole row; never substitute a line-redacted value.
    if let V::Obj(fields) = &row {
        for value in fields.values() {
            if let Some(value) = value.text() {
                oms_scrub::check_outbound(value.as_bytes())
                    .map_err(|_| Error::new(3, "CI discovery row withheld"))?;
            }
        }
    }
    use sha2::{Digest, Sha256};
    let encoded = row.json(false)?;
    oms_scrub::check_outbound(&encoded).map_err(|_| Error::new(3, "CI discovery row withheld"))?;
    row.set("ref", format!("ci-{:x}", Sha256::digest(encoded)));
    Ok((key, row))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(branch: &str, status: &str, conclusion: &str) -> V {
        obj([
            ("schema", 1usize.into()),
            ("branch", branch.into()),
            ("sha", "a".repeat(40).into()),
            ("status", status.into()),
            ("conclusion", conclusion.into()),
        ])
    }

    fn lines(rows: &[V]) -> Vec<u8> {
        rows.iter()
            .flat_map(|v| {
                let mut raw = v.json(false).unwrap();
                raw.push(b'\n');
                raw
            })
            .collect()
    }

    #[test]
    fn latest_rows_and_independent_workflows_survive_partial_evidence() {
        let mut first = row("main", "completed", "failure");
        first.set("workflow", "checks");
        let mut other = row("main", "completed", "failure");
        other.set("workflow", "security");
        let mut after = first.clone();
        after.set("conclusion", "success");
        let mut raw = lines(&[first, other, after, row("feature", "", "failure")]);
        raw.extend_from_slice(b"{\"schema\":1,\"status\":NaN}\nunfinished");
        let result = from_tails(&[(raw.clone(), false)], 16, &AtomicBool::new(false)).unwrap();
        assert!(!result.complete);
        assert_eq!(result.rejected, 3);
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].get("workflow").text(), Some("security"));
        assert_eq!(result.items[1].get("conclusion").text(), Some("success"));
        let limited = from_tails(&[(raw.clone(), false)], 1, &AtomicBool::new(false)).unwrap();
        assert!(!limited.complete);
        assert_eq!(limited.items.len(), 1);
        // Two ledgers have no shared append order: an identical row is one
        // observation, while a differing row keeps the later source's value
        // and cannot claim complete coverage.
        let state = lines(&[row("main", "completed", "failure")]);
        let selected = lines(&[row("main", "completed", "success")]);
        let same = from_tails(
            &[(state.clone(), false), (state.clone(), false)],
            16,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(same.complete);
        assert_eq!(same.items.len(), 1);
        let merged = from_tails(
            &[(state, false), (selected, false)],
            16,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(!merged.complete);
        assert_eq!(merged.scanned, 2);
        assert_eq!(merged.items[0].get("conclusion").text(), Some("success"));
    }

    #[test]
    fn malformed_and_sensitive_scalars_do_not_discard_other_rows() {
        let clean = row("main", "in_progress", "in_progress");
        let mut raw = lines(&[clean]);
        for value in ["NaN", "1e999", "18446744073709551616", "\"\\ud800\""] {
            let mut malformed = row("other", "completed", "failure").json(false).unwrap();
            malformed.pop();
            malformed.extend_from_slice(format!(",\"run_id\":{value}}}\n").as_bytes());
            raw.extend(malformed);
        }
        let mut sensitive = row("other", "completed", "failure");
        sensitive.set("branch", ["gh", "p_", &"x".repeat(36)].concat());
        raw.extend(lines(&[sensitive]));
        let result = from_tails(&[(raw.clone(), false)], 16, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.rejected, 5);
        assert!(!result.complete);
        assert_eq!(result.items[0].get("branch").text(), Some("main"));
    }

    #[test]
    fn exact_attempts_and_cut_tails_keep_explicit_coverage() {
        let exact = obj([
            ("schema", 1usize.into()),
            ("kind", "exact-run-attempt".into()),
            ("status", "queued".into()),
            ("conclusion", V::Null),
            (
                "identity",
                obj([
                    ("repository", "example/repository".into()),
                    ("head_sha", "b".repeat(40).into()),
                    ("workflow_id", 1usize.into()),
                    ("run_id", 2usize.into()),
                    ("run_attempt", 1usize.into()),
                ]),
            ),
        ]);
        let raw = lines(&[row("cut", "completed", "success"), exact]);
        let result = from_tails(&[(raw[3..].to_vec(), true)], 16, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.items.len(), 1);
        assert_eq!(
            result.items[0].get("kind").text(),
            Some("exact-run-attempt")
        );
        assert!(!result.complete);
        assert_eq!(
            from_tails(&[(raw.clone(), false)], 16, &AtomicBool::new(true))
                .err()
                .unwrap()
                .code,
            130
        );
    }
}
