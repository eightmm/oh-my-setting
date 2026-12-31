//! Durable remote runs and their retention.

use super::{Collected, Progress, Record, fetch::collected, recover, seen, storage};
use crate::{
    store::{Store, write_atomic},
    types::{Action, Failure, FailureKind, Happened, Mode, Result, RunRecord, RunStatus},
    workspace,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

const MOST_RECORDS: usize = 200;

/// A remote job is a run of action `remote`: `runs/<id>/run.json` holds it, with
/// what is known there in `remote`, and its event log each change of status.
pub(super) fn save(store: &Store, record: &Record) -> Result<()> {
    save_with_request(store, record, None)
}

pub(super) fn save_with_request(
    store: &Store,
    record: &Record,
    request_root: Option<String>,
) -> Result<()> {
    let id = &record.id;
    if !crate::store::plain_id(id) {
        return Err(Failure::invalid("invalid remote run id"));
    }
    // Stage the first observation outside the inventory. An existing run
    // directory without its record is damage, never a fresh start.
    // A concurrent forget can move the directory just before the open.
    // Check for absence after the lock attempt, then honor the tombstone.
    let turn = match turn_of(store, id) {
        Ok(lock) => Some(lock),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && dropped(store, id) => None,
        Err(e) => return Err(e.into()),
    };
    if retired(store, id)? {
        return Ok(());
    }
    let known = if turn.is_some() {
        let run = store.load(id)?;
        if run.action != Action::Remote {
            return Err(Failure::invalid(format!("{id} is no remote job")));
        }
        Some(run)
    } else {
        None
    };
    // The log says what was last logged, also when a look died before it saved
    // the record: that is not logged again.
    let logged = if known.is_some() {
        store.events(id, 0, usize::MAX)?
    } else {
        Vec::new()
    };
    let last = logged.iter().rev().find_map(|e| match e.what {
        Happened::Status { to, .. } => Some(to),
        _ => None,
    });
    let from = last.or(known.as_ref().map(|r| r.status));
    let mut run = known.unwrap_or_else(|| {
        let (task, cwd) = (record.command.clone(), record.project.clone());
        RunRecord {
            request_root,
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
    if before
        .as_ref()
        .is_some_and(|b| b.cancelled && record.slurm.is_none())
    {
        record.cancelled = true;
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
    // A new attempt can replace an ended one without an intervening live observation.
    let usage = run.request_root.as_deref().and_then(|root| {
        let times = record.reported_times();
        let allocations = record.allocations();
        let changed = before
            .as_ref()
            .is_none_or(|old| old.reported_times() != times || old.allocations() != allocations);
        changed.then_some((root, times, allocations))
    });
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
    let events = what.into_iter().collect();
    if turn.is_some() {
        store.log(&run.id, &mut run.seq, events)?;
        store.save(&run)?;
    } else {
        let (_stage, name) = staging(store)?;
        let ready = store.dir(&name);
        crate::store::private_dir(&ready)?;
        store.log(&name, &mut run.seq, events)?;
        Store::write_record(&ready, &run, true)?;
        // Some state filesystems support directory rename but not its
        // exclusive flag. Starts hold the ID claim. Recheck absence on the
        // fallback; even a racing nonempty directory cannot be replaced.
        use rustix::{
            fs::{CWD, RenameFlags, renameat_with},
            io::Errno,
        };
        let dest = store.dir(id);
        match renameat_with(CWD, &ready, CWD, &dest, RenameFlags::NOREPLACE) {
            Ok(()) => {}
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) if dropped(store, id) => {
                std::fs::rename(ready, dest)?;
            }
            Err(e) => return Err(std::io::Error::from(e).into()),
        }
        // The name too, before anything begins there under it.
        let _ = std::fs::File::open(store.dir("")).and_then(|d| d.sync_all());
    }
    if let Some((root, times, allocations)) = usage {
        crate::usage::request::remote(store, root, &run.id, times, allocations);
    }
    Ok(())
}

// Keep both renames on the runs filesystem. Neither the temporary name nor
// a crash remnant is a run ID. Only clean up a directory we just created.
fn staging(store: &Store) -> Result<(crate::history::Temp, String)> {
    use std::os::unix::fs::DirBuilderExt;
    let name = format!(".remote-{:016x}", super::fresh());
    let dir = store.dir(&name);
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok((crate::history::Temp(dir), format!("{name}/run")))
}

/// Each process that looks writes the record: one at a time, so that a change of
/// status is logged once.
fn turn_of(store: &Store, id: &str) -> std::io::Result<std::fs::File> {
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

pub(super) fn retired(store: &Store, id: &str) -> Result<bool> {
    Ok(tombstone(store, id).try_exists()?)
}

/// A remote job's status by what its computer said last.
pub(super) fn outcome(record: &Record) -> (RunStatus, Option<Failure>) {
    let why = record.why.clone();
    let failed = |kind, text: String| Some(Failure::new(kind, why.unwrap_or(text)));
    match record.progress {
        Progress::Unknown => (RunStatus::Starting, None),
        Progress::Running => (RunStatus::Running, None),
        Progress::Ended(_) | Progress::Never if record.cancelled => (
            RunStatus::Cancelled,
            failed(FailureKind::Cancelled, "cancelled".into()),
        ),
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
    let run = store.load(id).ok().filter(|r| r.action == Action::Remote);
    let record = run.and_then(|r| r.remote);
    record
        .map(|r| *r)
        .ok_or_else(|| Failure::invalid(format!("no command `{id}` was started")))
}

/// Newest first.
pub fn records(store: &Store) -> Vec<Record> {
    scan(store, false).unwrap_or_default()
}

// A display can omit damaged entries. A submit or a release cannot count
// a possibly live job as free space, even if its machine is unknown.
pub(super) fn scan(store: &Store, strict: bool) -> Result<Vec<Record>> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(store.dir(""))? {
        let dir = match entry {
            Ok(dir) => dir,
            Err(e) if strict => return Err(e.into()),
            Err(_) => continue,
        };
        let Ok(id) = dir.file_name().into_string() else {
            continue;
        };
        if !id.starts_with('m') || !crate::store::plain_id(&id) {
            continue;
        }
        match load(store, &id) {
            Ok(record) => all.push(record),
            Err(_) if strict && !dropped(store, &id) => {
                return Err(Failure::invalid(format!(
                    "cannot check submit limits: inspect the record of {id} before submitting or releasing a job"
                )));
            }
            Err(_) => {}
        }
    }
    all.sort_by(|a, b| {
        (b.started_at, b.started_ms, &b.id).cmp(&(a.started_at, a.started_ms, &a.id))
    });
    Ok(all)
}

pub(super) fn dropped(store: &Store, id: &str) -> bool {
    crate::store::plain_id(id)
        && store
            .dir(id)
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

impl Record {
    /// The bounded display rows can establish individual observations even when
    /// the array as a whole is incomplete. Never guess the identity of an attempt.
    fn allocations(&self) -> Vec<crate::usage::request::Allocation> {
        self.slurm
            .iter()
            .flat_map(|s| &s.rows)
            .take(super::MOST_ROWS)
            .filter_map(|row| {
                row.task_seconds()?;
                let task = match row.task.as_deref() {
                    Some(index) => Some(crate::slurm::indices(index).next()?),
                    None => None,
                };
                Some(crate::usage::request::Allocation {
                    task,
                    submitted: row.submitted_at.filter(|at| *at > 0)?,
                    gpu_seconds: row.allocated_gpu_seconds,
                })
            })
            .collect()
    }

    fn reported_times(&self) -> crate::usage::request::RemoteTimes {
        let mut times = crate::usage::request::RemoteTimes {
            gpu_seconds: None,
            queue_seconds: None,
            execution_seconds: None,
            preparation_ms: self.preparation_ms,
            transfer_ms: self.transfer_ms,
            attempt: self.attempt(),
        };
        let Some(slurm) = self.slurm.as_ref() else {
            times.execution_seconds = self.ran_for().and_then(|s| s.try_into().ok());
            return times;
        };
        if !matches!(self.progress, Progress::Ended(_)) || !slurm.complete_rows() {
            return times;
        }
        // Each measure needs complete coverage, but not the other measures.
        let rows = &slurm.rows;
        times.gpu_seconds = rows
            .iter()
            .try_fold(0u64, |n, row| n.checked_add(row.allocated_gpu_seconds?));
        times.execution_seconds = rows
            .iter()
            .try_fold(0u64, |n, row| n.checked_add(row.task_seconds()?));
        times.queue_seconds = rows.iter().try_fold(0u64, |n, row| {
            n.checked_add(row.queue_seconds()?.try_into().ok()?)
        });
        times
    }

    pub(super) fn owes_results(&self, store: &Store) -> bool {
        collected(store, self).is_some_and(|c| c != Collected::Complete)
    }
}

/// Ended ones make room; one that may still run is kept, whatever its age, and one whose
/// named results are not here for five times as many others.
pub(super) fn prune(store: &Store) {
    let old = records(store).into_iter().enumerate().skip(MOST_RECORDS);
    for (at, old) in old.filter(|(_, r)| !r.live()) {
        if old.owes_results(store) {
            if at < 5 * MOST_RECORDS {
                continue;
            }
            // Once the record goes, storage only has this receipt to go by.
            // An automatic eviction must not amount to an explicit --forget.
            if !old.required.is_empty() && !super::unread(store, &old.id) {
                continue;
            }
        }
        let _ = discard(store, &old.id);
    }
    // What an interrupted start or fetch has left.
    let day = Duration::from_secs(86_400);
    for file in std::fs::read_dir(store.remote()).into_iter().flatten() {
        let Ok(file) = file else { continue };
        let name = file.file_name();
        let name = name.to_string_lossy();
        // Most entries are not temporary. Only stat a deletion candidate, once.
        let keep = if name.contains(".index") || name.contains(".tmp-") || name.ends_with(".tar") {
            day
        } else if name.ends_with(".gone") {
            day * 7
        } else {
            continue;
        };
        if crate::store::age(&file).is_some_and(|age| age > keep) {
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
        Err(e) if !dropped(store, id) => return Err(e),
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
    recover::revoke(store, id);
    recover::heard(store, id);
    let _turn = turn_of(store, id)?;
    // Drop the visible name in one step, before deleting any files.
    let (_stage, name) = staging(store)?;
    let retired = store.dir(&name);
    std::fs::rename(store.dir(id), &retired)?;
    std::fs::remove_dir_all(retired)?;
    Ok(())
}

/// The trees of commits, none for one that is not here, so that code here and elsewhere
/// compares.
async fn trees(cwd: &Path, commits: &[&str]) -> Vec<Option<String>> {
    let names: String = commits.iter().map(|c| format!("{c}^{{tree}}\n")).collect();
    let args = ["cat-file", "--batch-check=%(objectname)"];
    let said = workspace::git_with(cwd, &args, &[], names.into_bytes()).await;
    let said = said.unwrap_or_default();
    let mut said = said.lines().map(|l| (!l.contains(' ')).then(|| l.into()));
    commits.iter().map(|_| said.next().flatten()).collect()
}

/// Which commits have the files that are here now, for display. A clean tree needs no private index, LFS
/// search or snapshot commit. This is never used to admit work or apply a patch.
pub async fn matching<'a>(cwd: &Path, store: &Store, commits: &[&'a str]) -> BTreeSet<&'a str> {
    let mut matches = BTreeSet::new();
    if commits.is_empty() {
        return matches;
    }
    let Ok((head, status)) = workspace::history_status(cwd).await else {
        return matches;
    };
    let head = head.as_str();
    let changed = || status.lines().filter(|s| !s.starts_with("# "));
    let only_head = commits.iter().all(|c| *c == head);
    let clean = changed().next().is_none();
    // An edit can undo a staged edit. With only such paths, compare the
    // working files directly: no new, deleted or private paths to filter.
    if only_head && changed().all(|s| s.starts_with("1 MM N... ")) {
        let args = [
            "diff",
            "--quiet",
            "--no-ext-diff",
            "--ignore-submodules=none",
            head,
            "--",
        ];
        if (clean || workspace::git(cwd, &args, &[]).await.is_ok())
            && workspace::ensure_head(cwd, head).await.is_ok()
        {
            matches.insert(commits[0]);
        }
        return matches;
    }
    if clean {
        let mut revisions = Vec::with_capacity(commits.len() + 1);
        revisions.push(head);
        revisions.extend_from_slice(commits);
        let trees = trees(cwd, &revisions).await;
        if let Some(now) = trees[0].as_ref() {
            // Check HEAD again after looking up objects, including in linked worktrees.
            if workspace::ensure_head(cwd, head).await.is_ok() {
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
    // repository root and leave private files and large skipped inputs to `projected`.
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
    if let Ok(now) = super::projected(store, cwd, head).await {
        matches.extend(
            commits
                .iter()
                .copied()
                .zip(trees(cwd, commits).await)
                .filter_map(|(c, t)| (t.as_ref() == Some(&now.here)).then_some(c)),
        );
    }
    matches
}
