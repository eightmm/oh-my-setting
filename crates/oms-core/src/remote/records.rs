//! Durable remote runs, adoption of older records and retention.

use super::{Progress, Record, seen, storage};
use crate::{
    runs::lock,
    store::{Store, write_atomic},
    types::{Action, Failure, FailureKind, Happened, Mode, Result, RunRecord, RunStatus},
};
use std::{path::PathBuf, sync::Mutex, time::Duration};

const MOST_RECORDS: usize = 200;

/// A remote job is a run of action `remote`: `runs/<id>/run.json` holds it, with
/// what is known there in `remote`, and its event log each change of status. The
/// id is the one it had in `remote/`, so taking an old record over again changes
/// nothing.
pub(super) fn save(store: &Store, record: &Record) -> Result<()> {
    store.make_dir(&record.id)?;
    let _turn = turn_of(store, &record.id)?;
    // Forgotten while this look was under way: it does not come back.
    if gone(store, &record.id) {
        let _ = std::fs::remove_dir_all(store.dir(&record.id));
        return Ok(());
    }
    let known = match store.load(&record.id) {
        Ok(run) if run.action == Action::Remote => Some(run),
        Ok(_) => return Err(Failure::invalid(format!("{} is no remote job", record.id))),
        Err(_) => None,
    };
    // The log says what was last logged, also when a look died before it saved
    // the record: that is not logged again.
    let logged = store.events(&record.id, 0, usize::MAX)?;
    let last = logged.iter().rev().find_map(|e| match e.what {
        Happened::Status { to, .. } => Some(to),
        _ => None,
    });
    let from = last.or(known.as_ref().map(|r| r.status));
    let mut run = known.unwrap_or_else(|| {
        let (task, cwd) = (record.command.clone(), record.project.clone());
        RunRecord {
            created_at: record.started_at,
            ..RunRecord::new(record.id.clone(), Action::Remote, Mode::Write, task, cwd)
        }
    });
    let before = run.remote.take();
    let mut record = record.clone();
    // The exit code of a command is final: whoever did not hear it does not undo it.
    if let Some(done) = before.as_ref().filter(|b| {
        matches!(b.progress, Progress::Ended(_)) && record.slurm.is_none() && record.live()
    }) {
        record.progress = done.progress;
        (record.began_at, record.ended_at) = (done.began_at, done.ended_at);
        record.why.clone_from(&done.why);
    }
    let (to, error) = outcome(&record);
    run.revise(to);
    let ended = !to.is_live();
    // Both by that machine's clock where it was read: readers subtract them. One that
    // is ahead of this clock is set back, or the run would have ended in the future.
    let start = record.began_at.unwrap_or(record.started_at);
    let known = run.finished_at.unwrap_or(record.seen_at);
    let end = record.ended_at.unwrap_or(known).max(start);
    let ahead = (if ended { end } else { start } - known).max(0);
    run.started_at = Some(start - ahead);
    run.finished_at = ended.then_some(end - ahead);
    run.exit_code = match record.progress {
        Progress::Ended(code) => Some(code),
        _ => None,
    };
    run.error = error;
    run.activity = record
        .slurm
        .as_ref()
        .map(|s| s.state.clone())
        .filter(|s| !ended && !s.is_empty());
    // Whoever saves a record that it read before the user's stop does not undo that.
    let before = before.and_then(|r| r.slurm);
    if let (Some(now), Some(before)) = (&mut record.slurm, before) {
        now.stopping |= before.stopping;
    }
    run.remote = Some(Box::new(record));
    run.seq = run.seq.max(logged.last().map_or(0, |e| e.seq));
    let what = (from != Some(to)).then(|| Happened::Status {
        from,
        to,
        error: run.error.clone().filter(|_| ended),
        exit_code: run.exit_code.filter(|_| ended),
    });
    store.log(&run.id, &mut run.seq, what.into_iter().collect())?;
    store.save(&run)
}

/// Each process that looks writes the record: one at a time, so that a change of
/// status is logged once.
fn turn_of(store: &Store, id: &str) -> Result<std::fs::File> {
    let turn = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(store.dir(id).join("remote.lock"))?;
    turn.lock()?;
    Ok(turn)
}

/// Marks a record that the user forgot.
fn tombstone(store: &Store, id: &str) -> PathBuf {
    store.remote().join(format!("{id}.gone"))
}

fn gone(store: &Store, id: &str) -> bool {
    tombstone(store, id).exists()
}

/// A remote job's status by what its computer said last.
pub(super) fn outcome(record: &Record) -> (RunStatus, Option<Failure>) {
    let why = record.why.clone();
    let failed = |kind, text: String| Some(Failure::new(kind, why.unwrap_or(text)));
    match record.progress {
        Progress::Unknown => (RunStatus::Starting, None),
        Progress::Running => (RunStatus::Running, None),
        Progress::Ended(0) => (RunStatus::Succeeded, None),
        Progress::Ended(code) => (
            RunStatus::Failed,
            failed(FailureKind::CommandFailed, format!("exit code {code}")),
        ),
        Progress::Lost => (
            RunStatus::Interrupted,
            failed(
                FailureKind::Interrupted,
                "gone there without an exit code".into(),
            ),
        ),
        Progress::Never => (
            RunStatus::Failed,
            failed(FailureKind::Unknown, "it never started there".into()),
        ),
    }
}

pub fn load(store: &Store, id: &str) -> Result<Record> {
    adopt(store, id);
    let run = store.load(id).ok().filter(|r| r.action == Action::Remote);
    let record = run.and_then(|r| r.remote);
    record
        .map(|r| *r)
        .ok_or_else(|| Failure::invalid(format!("no command `{id}` was started")))
}

/// Newest first.
pub fn records(store: &Store) -> Vec<Record> {
    take_over(store);
    // Their ids start with `m`, those of other runs with `r`: no other record is read.
    let dirs = std::fs::read_dir(store.dir("")).into_iter().flatten();
    let ids = dirs.filter_map(|d| d.ok()?.file_name().into_string().ok());
    let ids = ids.filter(|id| id.starts_with('m'));
    let mut all: Vec<_> = ids.filter_map(|id| load(store, &id).ok()).collect();
    all.sort_by_key(|r| std::cmp::Reverse(r.started_at));
    all
}

/// Takes over every record that an older version kept in `remote/`.
pub fn take_over(store: &Store) {
    let files = std::fs::read_dir(store.remote()).into_iter().flatten();
    let names = files.filter_map(|f| f.ok()?.file_name().into_string().ok());
    for id in names.filter_map(|n| n.strip_suffix(".json").map(String::from)) {
        adopt(store, &id);
    }
}

/// Takes over a record that an older version kept in `remote/<id>.json`. The old
/// file stays where it is, so that an older binary still attached to the job goes
/// on; when that wrote it again and learned more, it is taken over again. A prune
/// removes it once nothing wrote it for a week.
fn adopt(store: &Store, id: &str) {
    let plain = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()) && !gone(store, id);
    let old = store.remote().join(format!("{id}.json"));
    let Some(text) = plain.then(|| std::fs::read(&old).ok()).flatten() else {
        return;
    };
    let Ok(record) = serde_json::from_slice::<Record>(&text) else {
        return;
    };
    let current = store.load(id).ok().and_then(|r| r.remote);
    if current.is_none_or(|c| record.seen_at > c.seen_at) && save(store, &record).is_ok() {
        lock(&ADOPTED).push(id.into());
    }
}

/// Whether the run holds all that the old record of `id` says.
fn taken_over(store: &Store, id: &str) -> bool {
    let old = std::fs::read(store.remote().join(format!("{id}.json")));
    let old = old
        .ok()
        .and_then(|t| serde_json::from_slice::<Record>(&t).ok());
    let run = store.load(id).ok().and_then(|r| r.remote);
    matches!((old, run), (Some(old), Some(run)) if run.seen_at >= old.seen_at)
}

/// Old records this process took over: removed by a later one, never in the same
/// step.
static ADOPTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Ended ones make room; one that may still run is kept, whatever its age.
pub(super) fn prune(store: &Store) {
    let old = records(store).into_iter().skip(MOST_RECORDS);
    for old in old.filter(|r| !r.live()) {
        let _ = discard(store, &old.id);
    }
    // What an interrupted start or fetch has left, and old records taken over that
    // no older binary wrote for a week.
    let day = Duration::from_secs(86_400);
    for file in std::fs::read_dir(store.remote()).into_iter().flatten() {
        let Ok(file) = file else { continue };
        let name = file.file_name().to_string_lossy().into_owned();
        let old = crate::store::age(&file).is_some_and(|age| age > day);
        let marks =
            name.ends_with(".gone") && crate::store::age(&file).is_some_and(|a| a > day * 7);
        if marks || (old && (name.contains(".index") || name.ends_with(".tar"))) {
            let _ = std::fs::remove_file(file.path());
        }
        let week = crate::store::age(&file).is_some_and(|age| age > day * 7);
        let now = |id: &str| lock(&ADOPTED).iter().any(|r| r == id);
        let taken = name.strip_suffix(".json").filter(|id| !id.contains('.'));
        if week && taken.is_some_and(|id| !now(id) && taken_over(store, id)) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// Drops the record. What runs there goes on, and nothing there is deleted.
/// Of a run that has ended and whose project names results, the user gives up what was
/// not fetched, and lets its copy go.
/// Of a job whose record is gone already and that was read before OMS kept when Slurm
/// was asked, nobody can read it again: the user lets that read count, and its copy go.
pub fn forget(store: &Store, id: &str) -> Result<()> {
    let missing = match load(store, id) {
        Ok(record) => {
            if !record.live() && !record.results.is_empty() {
                seen(store, &record);
            }
            return discard(store, id);
        }
        Err(missing) => missing,
    };
    let file = store.remote().join(format!("{id}.read"));
    let text = std::fs::read_to_string(&file).map_err(|_| missing)?;
    let words: Vec<&str> = text.split(' ').map(str::trim).collect();
    if words.get(3).is_some_and(|at| at.parse::<i64>().is_ok()) {
        return Err(Failure::invalid(format!(
            "{id} has no record, and its read needs no word from you"
        )));
    }
    let [machine, place, submitted] = [0, 1, 2].map(|i| words.get(i).copied().unwrap_or("-"));
    let text = format!("{machine} {place} {submitted} {}", storage::VOUCHED);
    write_atomic(&file, text.as_bytes())
}

fn discard(store: &Store, id: &str) -> Result<()> {
    // First the mark, so that a look under way does not write it again.
    std::fs::write(tombstone(store, id), "")?;
    let _turn = turn_of(store, id)?;
    std::fs::remove_dir_all(store.dir(id))?;
    // Or the next look would take it over again.
    let _ = std::fs::remove_file(store.remote().join(format!("{id}.json")));
    Ok(())
}
