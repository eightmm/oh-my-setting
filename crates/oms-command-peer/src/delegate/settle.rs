//! A delegate result is exposed only after its final artifact and
//! digest-bearing index row are durable; the lifecycle transition names that
//! row, so a replay of the same operation settles from it exactly once.
use crate::{Result, V, fail, obj, storage};
use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const INDEX: &str = ".oms/artifacts/index.jsonl";
/// Lifecycle states in which no outcome has been exposed yet.
const PENDING: &[&str] = &[
    "queued",
    "starting",
    "working",
    "waiting_input",
    "waiting_approval",
    "verifying",
];

/// The lifecycle outcome an indexed result stands for.
pub(super) fn outcome(row: &V) -> Result<&str> {
    match row.get("state").text() {
        Some("stalled") => Ok("timed_out"),
        Some(state @ ("review" | "failed" | "timed_out" | "cancelled")) => Ok(state),
        _ => fail("indexed delegate result has no lifecycle outcome"),
    }
}

fn refs(row: &V, account: &str) -> V {
    let mut refs = obj([
        ("artifact", row.get("artifact").clone()),
        ("patch", row.get("patch").clone()),
        ("verify_status", row.get("verification").clone()),
        ("admit", "pending".into()),
        ("result_event_id", row.get("event_id").clone()),
        ("artifact_sha256", row.get("artifact_sha256").clone()),
        ("patch_sha256", row.get("patch_sha256").clone()),
    ]);
    if row.get("state").text() == Some("stalled") {
        refs.set("termination_reason", "stalled");
    }
    if let Some(class) = row.get("failure_class").text() {
        refs.set("failure_class", class);
    }
    if !account.is_empty() {
        refs.set("panel_account", account);
    }
    refs
}

fn settled_by(rows: &[V], attempt: &str, event: &V) -> bool {
    rows.iter().any(|row| {
        row.get("attempt_id").text() == Some(attempt)
            && row.get("event_type").text() == Some("attempt.state_changed")
            && row.get("refs").get("result_event_id") == event
    })
}

/// Refuses to index a result for an attempt that already left its running
/// state (cancelled, abandoned or settled elsewhere).
pub(super) fn preflight(repo: &Path, attempt: &str) -> Result<()> {
    let (_, attempts) = oms_command_operations::load_projection(repo)?;
    let state = attempts
        .iter()
        .find(|row| row.get("attempt_id").text() == Some(attempt))
        .and_then(|row| row.get("state").text())
        .unwrap_or("");
    if PENDING.contains(&state) {
        Ok(())
    } else {
        fail(format!(
            "attempt {attempt} left its running state ({state}) before its result was indexed"
        ))
    }
}

/// Moves the attempt to the outcome of its durable index row. Returns whether
/// this call appended the transition; an attempt already settled by that row,
/// or already at its outcome, is left unchanged.
pub(super) fn settle(
    repo: &Path,
    attempt: &str,
    row: &V,
    account: &str,
    interrupted: &AtomicBool,
) -> Result<bool> {
    let target = outcome(row)?;
    let event = row.get("event_id");
    if !event.truth() {
        return fail("indexed delegate result has no event identity");
    }
    let mut fields = obj([
        ("from_state", V::Null),
        ("to_state", target.into()),
        (
            "actor",
            obj([("kind", "harness".into()), ("name", "peer".into())]),
        ),
        ("refs", refs(row, account)),
    ]);
    if row.get("failure_class").text() == Some("setup") {
        fields.set("reason_code", "setup_failed");
    }
    let candidate =
        oms_command_operations::new_event(attempt, 0usize.into(), "attempt.state_changed", fields)?;
    let already = Cell::new(false);
    let appended = oms_command_operations::append_lifecycle_checked(
        repo,
        candidate,
        interrupted,
        |rows, current| {
            let state = current
                .and_then(|row| row.get("state").text())
                .ok_or_else(|| format!("unknown attempt: {attempt}"))?;
            if settled_by(rows, attempt, event) || state == target {
                already.set(true);
                return Err(String::new());
            }
            if PENDING.contains(&state) {
                Ok(())
            } else {
                Err(format!(
                    "attempt {attempt} left its running state ({state}) before its result was settled"
                ))
            }
        },
    );
    match appended {
        Ok(_) => Ok(true),
        Err(_) if already.get() => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Closes a settled read-only review once; an attempt already done is left.
pub(super) fn close(
    repo: &Path,
    attempt: &str,
    account: &str,
    interrupted: &AtomicBool,
) -> Result<()> {
    let refs = if account.is_empty() {
        obj([])
    } else {
        obj([("panel_account", account.into())])
    };
    let candidate = oms_command_operations::new_event(
        attempt,
        0usize.into(),
        "attempt.state_changed",
        obj([
            ("from_state", V::Null),
            ("to_state", "done".into()),
            (
                "actor",
                obj([("kind", "harness".into()), ("name", "peer".into())]),
            ),
            ("refs", refs),
        ]),
    )?;
    let already = Cell::new(false);
    let appended = oms_command_operations::append_lifecycle_checked(
        repo,
        candidate,
        interrupted,
        |_, current| match current.and_then(|row| row.get("state").text()) {
            Some("review") => Ok(()),
            Some("done") => {
                already.set(true);
                Err(String::new())
            }
            state => Err(format!(
                "read-only attempt {attempt} is not in review: {}",
                state.unwrap_or("unknown")
            )),
        },
    );
    match appended {
        Ok(_) => Ok(()),
        Err(_) if already.get() => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Only an operation identity supplied by the issuer can name a replay; a
/// self-minted identity is never looked up or serialised.
fn issued_operation() -> Option<String> {
    std::env::var("OMS_OPERATION_ID")
        .ok()
        .filter(|id| storage::identifier(id))
}

/// Serialises one caller-issued operation from its replay lookup through its
/// index append and settlement, so overlapping retries never run two workers.
/// The wait is bounded: a provider child inherits the operation identity.
/// Both bridge locks share one `OMS_LOCK_TIMEOUT` deadline.
pub(super) fn claim(repo: &Path, interrupted: &AtomicBool) -> Result<Option<super::BridgeLocks>> {
    let Some(operation) = issued_operation() else {
        return Ok(None);
    };
    let held = |error: crate::Error| {
        crate::Error::new(
            error.code,
            format!(
                "operation {operation} is held by another delegate ({}); retry after it settles",
                error.message
            ),
        )
    };
    // Resolved before any lock: a diverted store is refused, not waited on.
    let store = operation_store_lock(repo, &operation)?;
    let timeout = Duration::from_secs(oms_lock::legacy_seconds(
        std::env::var_os("OMS_LOCK_TIMEOUT").as_deref(),
        300,
    ));
    let start = Instant::now();
    let path = Path::new(".oms/tmp").join(format!("delegate-operation-{operation}"));
    let legacy = storage::lock(repo, &path, interrupted).map_err(held)?;
    loop {
        crate::check(interrupted)?;
        match store.try_acquire() {
            Ok(guard) => return Ok(Some(super::BridgeLocks::new(legacy, guard))),
            Err(oms_lock::Error::Busy) if start.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(error) => {
                return Err(held(crate::Error::new(
                    error.exit_code(),
                    "could not acquire state lock",
                )));
            }
        }
    }
}

/// The operation's store lock, `<repo>/.oms/artifacts/.oms-locks/
/// delegate-operation-<sha256(id)>`, independent of `OMS_LOCK_DIR`, TMPDIR,
/// HOME and PATH. The id is hashed because an issued id may contain the
/// `.stale.` infix or `.reclaim-queue` suffix that lock keys refuse.
pub(super) fn operation_store_lock(repo: &Path, operation: &str) -> Result<oms_lock::Lock> {
    let physical = storage::root(repo)?.physical_root().to_owned();
    let key = format!("delegate-operation-{}", storage::hash(operation.as_bytes()));
    let lock = oms_lock::Lock::for_store(
        &physical.join(".oms/artifacts"),
        &key,
        oms_lock::Mode::Flock,
    )
    .map_err(|e| crate::Error::new(e.exit_code(), "cannot derive delegate operation lock"))?;
    // `for_store` follows existing components; a link at `.oms` or
    // `.oms/artifacts` would move the lock away from the index it guards.
    if lock.path() != physical.join(".oms/artifacts/.oms-locks").join(&key) {
        return fail("delegate artifact store is not a real directory");
    }
    Ok(lock)
}

pub(super) fn matching(raw: &[u8], operation: &str) -> Result<Option<V>> {
    let mut rows = storage::rows(raw)?.into_iter().filter(|row| {
        row.get("kind").text() == Some("delegate")
            && row.get("operation_id").text() == Some(operation)
    });
    match (rows.next(), rows.next()) {
        (None, _) => Ok(None),
        (Some(row), None) => Ok(Some(row)),
        _ => fail(format!(
            "operation {operation} has more than one indexed delegate result; reconcile before retrying"
        )),
    }
}

/// The one indexed delegate result of the caller-issued operation, if any.
/// A row can be readable before its writer synced it, so the index is made
/// durable under its writer lock before the row is returned.
pub(super) fn indexed(repo: &Path, interrupted: &AtomicBool) -> Result<Option<V>> {
    let Some(operation) = issued_operation() else {
        return Ok(None);
    };
    let Some(row) = matching(&storage::read(repo, Path::new(INDEX), true)?, &operation)? else {
        return Ok(None);
    };
    storage::log(repo, Path::new(INDEX), interrupted, |old, _| {
        if matching(old, &operation)?.as_ref() != Some(&row) {
            return fail(
                "indexed delegate result changed during replay; reconcile before retrying",
            );
        }
        Ok((Vec::new(), ()))
    })?;
    Ok(Some(row))
}

/// Appends the delegate result row unless the caller-issued operation already
/// indexed one; the index never holds two results of one operation.
pub(super) fn append(repo: &Path, row: &V, interrupted: &AtomicBool) -> Result<()> {
    let mut body = row.json(false)?;
    body.push(b'\n');
    if body.len() > storage::MAX_ROW {
        return fail("record exceeds size limit");
    }
    let operation = issued_operation();
    storage::log(repo, Path::new(INDEX), interrupted, |old, _| {
        if let Some(operation) = &operation
            && matching(old, operation)?.is_some()
        {
            return fail(format!(
                "operation {operation} already indexed a delegate result; refusing a second"
            ));
        }
        storage::rows(old)?;
        Ok((body, ()))
    })
}

/// Syncs an indexed result file and its directory; the bytes were checked
/// against their recorded digest just before.
fn sync(repo: &Path, path: &Path) -> Result<()> {
    use rustix::fs::{Mode, OFlags, fsync, open};
    let unsafe_file = |_| crate::Error::new(2, "indexed delegate result is not durable");
    let file = open(
        repo.join(path),
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(unsafe_file)?;
    fsync(&file).map_err(unsafe_file)?;
    let parent = repo.join(path.parent().unwrap_or(Path::new("")));
    let directory = open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(unsafe_file)?;
    fsync(&directory).map_err(unsafe_file)
}

/// Proves the indexed bytes are still the recorded result of this request and
/// makes them durable. A Plan-bound replay is bound by its issued task digest,
/// so it has no prompt text to compare.
pub(super) fn check_replay(
    repo: &Path,
    row: &V,
    provider: &str,
    task_id: &str,
    question: Option<&str>,
    binding: Option<V>,
) -> Result<()> {
    if row.get("provider").text() != Some(provider)
        || row.get("task_id").text().unwrap_or("") != task_id
        || binding.as_ref().unwrap_or(&V::Null) != row.get("plan_binding")
        || !row.get("attempt_id").truth()
    {
        return fail(
            "operation already indexed a delegate result for a different request; refusing to re-run",
        );
    }
    for (field, digest) in [("artifact", "artifact_sha256"), ("patch", "patch_sha256")] {
        let path = row
            .get(field)
            .text()
            .ok_or_else(|| crate::Error::new(2, "indexed delegate result path missing"))?;
        let bytes = storage::read(repo, Path::new(path), false)?;
        if Some(storage::hash(&bytes).as_str()) != row.get(digest).text() {
            return fail("indexed delegate result bytes changed; refusing to re-run or settle");
        }
        if field == "artifact"
            && let Some(question) = question
            && !bytes
                .windows(question.len().max(1))
                .any(|window| window == question.as_bytes())
        {
            return fail(
                "operation already indexed a delegate result for a different brief; refusing to re-run",
            );
        }
        sync(repo, Path::new(path))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(state: &str, setup: bool) -> V {
        let mut row = obj([
            ("event_id", "evt_fixture1".into()),
            ("artifact", ".oms/artifacts/delegate/a.md".into()),
            ("patch", ".oms/artifacts/delegate/a.patch".into()),
            ("artifact_sha256", "a".repeat(64).into()),
            ("patch_sha256", "b".repeat(64).into()),
            ("verification", "not_run".into()),
            ("state", state.into()),
        ]);
        if setup {
            row.set("failure_class", "setup");
        }
        row
    }

    #[test]
    fn setup_failure_settles_typed_and_never_as_review_or_candidate_failure() {
        let dir = std::env::temp_dir().join(format!(
            "oms-settle-{}-{}",
            std::process::id(),
            crate::id("t_").unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        let stop = AtomicBool::new(false);
        let attempt = oms_command_operations::create_attempt(
            &dir,
            &oms_command_operations::StartRequest {
                tool: "peer-delegate".into(),
                ..Default::default()
            },
            &stop,
        )
        .unwrap();
        for state in ["starting", "working"] {
            let event = oms_command_operations::new_event(
                &attempt,
                0usize.into(),
                "attempt.state_changed",
                obj([("from_state", V::Null), ("to_state", state.into())]),
            )
            .unwrap();
            oms_command_operations::append_lifecycle(&dir, event, &stop).unwrap();
        }
        preflight(&dir, &attempt).unwrap();
        let setup = row("failed", true);
        assert!(settle(&dir, &attempt, &setup, "", &stop).unwrap());
        // Settled once: a replay appends nothing.
        assert!(!settle(&dir, &attempt, &setup, "", &stop).unwrap());
        let (rows, attempts) = oms_command_operations::load_projection(&dir).unwrap();
        let last = rows.last().unwrap();
        assert_eq!(last.get("to_state").text(), Some("failed"));
        assert_eq!(last.get("reason_code").text(), Some("setup_failed"));
        assert_eq!(last.get("refs").get("failure_class").text(), Some("setup"));
        assert_eq!(
            last.get("refs").get("verify_status").text(),
            Some("not_run")
        );
        assert_eq!(
            rows.iter()
                .filter(|r| r.get("to_state").text() == Some("failed"))
                .count(),
            1
        );
        assert_eq!(attempts[0].get("state").text(), Some("failed"));
        // A settled attempt refuses another result and a later index row.
        assert!(preflight(&dir, &attempt).is_err());
        let mut other = row("review", false);
        other.set("event_id", "evt_fixture2");
        assert!(settle(&dir, &attempt, &other, "", &stop).is_err());
        assert_eq!(outcome(&row("stalled", false)).unwrap(), "timed_out");
        assert!(outcome(&row("bogus", false)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
