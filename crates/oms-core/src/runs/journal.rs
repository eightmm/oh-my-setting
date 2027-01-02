//! Ordered updates to live records, event logs and terminal receipts.

use super::{Manager, Notice, lock};
use crate::scrub;
use crate::store::Store;
use crate::types::{
    Delivery, Failure, FailureKind, Happened, Result, RunRecord, RunStatus, TaskEvent,
};
use std::fs::File;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Sample progress hints. A bounded set of CLI chat tool calls is recorded separately.
const ACTIVITY_GAP: Duration = Duration::from_secs(2);

/// Writes a live run's log and record in the order its changes were made, so that
/// no disk write happens under the lock of all live runs: a change is queued under
/// that lock, and written after it under this run's own.
#[derive(Default)]
pub(super) struct Writer {
    pending: Mutex<Pending>,
    /// Held while writing: the `seq` of the last entry on disk.
    io: Mutex<u64>,
}

#[derive(Default)]
struct Pending {
    what: Vec<Happened>,
    record: Option<RunRecord>,
    /// Whether anything queued must reach the disk before the record does.
    lasting: bool,
}

impl Writer {
    /// A new run's writer, with its first entries in line before anything else
    /// can queue: made in the same lock as the run joins the live ones.
    pub(super) fn opened(run: &RunRecord) -> Arc<Self> {
        let writer = Arc::new(Self::default());
        writer.queue(happened(None, run, false), run, true);
        writer
    }

    /// `lasting` asks for a synced record even when nothing in `what` does.
    pub(super) fn queue(&self, what: Vec<Happened>, run: &RunRecord, lasting: bool) {
        let mut pending = lock(&self.pending);
        pending.lasting |= lasting || what.iter().any(|w| !matches!(w, Happened::Activity { .. }));
        pending.what.extend(what);
        pending.record = Some(run.clone());
    }
}

impl Manager {
    /// The ended run in the usage ledger, which outlives `keep_runs`.
    pub(super) fn ledger(&self, run: &RunRecord) {
        let login = run.provider.as_deref().and_then(|id| self.login(id));
        let kind = login.map_or("unknown", |(l, _)| l.kind.id());
        crate::usage::ran(&self.store, run, kind);
    }

    /// Makes an ended run known, first to the store, then to who waits for it.
    /// The live copy becomes the ended one, in line after every earlier change, and
    /// leaves the live ones only once that is on disk: a reader finds one or the
    /// other, and nothing saves a live copy over the ended record.
    pub(super) async fn settle(&self, mut run: RunRecord, finished: watch::Sender<bool>) {
        let writer = {
            let mut live = lock(&self.live);
            live.get_mut(&run.id).map(|last| {
                // The copy that ended may predate entries logged and instructions given since.
                run.seq = run.seq.max(last.run.seq);
                run.instructions = last.run.instructions.clone();
                let what = happened(Some(&Seen::of(&last.run)), &run, false);
                last.run = run.clone();
                last.writer.queue(what, &run, true);
                last.writer.clone()
            })
        };
        // Retrying persistence must neither replay work nor hold waiters
        // forever on a full disk. Spread simultaneous retries over 256 ms.
        let mut saved = false;
        if let Some(writer) = writer {
            let jitter = run.id.bytes().fold(0u8, u8::wrapping_add);
            for delay in [0, 1000, 2000, 4000] {
                if delay != 0 {
                    tokio::time::sleep(Duration::from_millis(delay + u64::from(jitter))).await;
                    writer.queue(Vec::new(), &run, true);
                }
                let (seq, written) = self.flush(&run.id, &writer);
                run.seq = seq;
                if written.is_ok() {
                    saved = true;
                    break;
                }
            }
        }
        if !saved {
            run.route.push("incomplete recording: could not flush run history after retries; inspect the saved result before repeating any work".into());
            saved = self.store.save(&run).is_ok();
        }
        if saved {
            lock(&self.live).remove(&run.id);
        } else if let Some(last) = lock(&self.live).get_mut(&run.id) {
            // Keep the terminal record for get/wait until this core exits.
            run.route.push(
                "incomplete recording: final status only in memory; restore writable storage before restarting OMS"
                    .into(),
            );
            last.run = run.clone();
            // The only terminal record is here. Retain its claim, or retrying
            // this exact request in either core could start the work twice.
            last.writer = Arc::default();
        }
        self.ledger(&run);
        // Waiters on this core can now read either the store or the retained copy.
        let _ = finished.send(true);
        self.store.prune(self.cfg.limits.keep_runs);
        if let Some(tx) = &self.notices {
            let _ = tx.send(Notice::Finished { run: Box::new(run) }).await;
        }
    }

    /// Applies a change to the live copy and returns it. This is where a live run
    /// changes: a new status or delivery, and activity now and then, go into its
    /// event log and its record, under the same lock.
    pub(super) fn update(
        &self,
        id: &str,
        change: impl FnOnce(&mut RunRecord),
    ) -> Option<RunRecord> {
        self.record_update(id, false, change)
    }

    pub(super) fn record_update(
        &self,
        id: &str,
        chat_tool: bool,
        change: impl FnOnce(&mut RunRecord),
    ) -> Option<RunRecord> {
        let (mut run, writer) = {
            let mut live = lock(&self.live);
            let live = live.get_mut(id)?;
            let mut before = Seen::of(&live.run);
            change(&mut live.run);
            // A fast child can launch and finish between two progress samples. Keep
            // separate calls (even identical ones) up to the chat history budget.
            let keep = chat_tool && live.run.tools <= 100;
            if keep {
                before.activity = None;
            }
            let due = keep || live.logged.is_none_or(|t| t.elapsed() >= ACTIVITY_GAP);
            let what = happened(Some(&before), &live.run, due);
            if what.is_empty() {
                return Some(live.run.clone());
            }
            if what.iter().any(|w| matches!(w, Happened::Activity { .. })) {
                live.logged = Some(Instant::now());
            }
            live.writer.queue(what, &live.run, false);
            (live.run.clone(), live.writer.clone())
        };
        run.seq = self.flush(id, &writer).0;
        Some(run)
    }

    /// Writes what is queued for a live run, in order, and gives the `seq` on disk.
    /// Whoever comes first writes what others queued before it. A failure is said
    /// on stderr, and given for a caller that must not go on without the record.
    pub(super) fn flush(&self, id: &str, writer: &Writer) -> (u64, Result<()>) {
        self.flush_run(id, writer, false)
    }

    fn flush_run(&self, id: &str, writer: &Writer, opening: bool) -> (u64, Result<()>) {
        let (seq, written) = Self::persist(&self.store, id, writer, opening);
        if let Some(live) = lock(&self.live).get_mut(id) {
            live.run.seq = live.run.seq.max(seq);
        }
        (seq, written)
    }

    fn persist(store: &Store, id: &str, writer: &Writer, opening: bool) -> (u64, Result<()>) {
        let mut seq = lock(&writer.io);
        let Pending {
            what,
            record,
            lasting,
        } = std::mem::take(&mut *lock(&writer.pending));
        let mut written = Ok(());
        if let Some(mut run) = record {
            // Once more at once: a status must not go missing for a passing error.
            let mut logged = store.log(id, &mut seq, what.clone());
            if logged.is_err() {
                logged = store.log(id, &mut seq, what.clone());
            }
            if let Err(e) = logged {
                eprintln!("oms: cannot log run {id}: {e}");
                if opening {
                    // No supervisor will start. Preserve the reservation as a
                    // failed attempt, not a live check owned by this process.
                    run.enter(RunStatus::Failed);
                    run.finished_at = Some(crate::now());
                    run.error = Some(e.clone());
                } else {
                    // In line again for the next write, before what came since;
                    // activity is a hint and goes.
                    let kept = what
                        .into_iter()
                        .filter(|w| !matches!(w, Happened::Activity { .. }));
                    let mut pending = lock(&writer.pending);
                    pending.what.splice(0..0, kept);
                    pending.lasting = true;
                    pending.record.get_or_insert_with(|| run.clone());
                }
                written = Err(e);
            }
            // Then the record claims no entry that is not there.
            run.seq = *seq;
            let saved = store.put_record(&run, lasting);
            if let Err(e) = saved {
                eprintln!("oms: cannot save run {id}: {e}");
                written = written.and(Err(e));
            }
        }
        (*seq, written)
    }

    /// Writes a new run's first entries and record, queued when it became live;
    /// it does not start without them.
    pub(super) fn open_log(&self, run: &mut RunRecord) -> Result<()> {
        let writer = lock(&self.live).get(&run.id).map(|l| l.writer.clone());
        let (seq, written) = self.flush_run(&run.id, &writer.unwrap_or_default(), true);
        run.seq = seq;
        written
    }

    /// Admission created a durable record, then could not bind its request.
    /// Leave an explicit terminal outcome even though no worker was released.
    pub(super) fn unstarted(&self, run: &mut RunRecord, error: &Failure) {
        lock(&self.live).remove(&run.id);
        if self.store.load(&run.id).is_ok() {
            let before = Seen::of(run);
            run.enter(RunStatus::Failed);
            run.error = Some(error.clone());
            run.finished_at = Some(crate::now());
            let events = happened(Some(&before), run, false);
            self.keep(run, events);
        }
    }

    /// Logs what happened to a run that is not live, as one being recovered, and
    /// saves it; nothing when nothing happened.
    pub(super) fn keep(&self, run: &mut RunRecord, what: Vec<Happened>) {
        if what.is_empty() {
            return;
        }
        let lasting = !what.iter().all(|w| matches!(w, Happened::Activity { .. }));
        if let Err(e) = self.store.log(&run.id, &mut run.seq, what) {
            eprintln!("oms: cannot log run {}: {e}", run.id);
        }
        let saved = self.store.put_record(run, lasting);
        if let Err(e) = saved {
            eprintln!("oms: cannot save run {}: {e}", run.id);
        }
    }

    /// Saves the live copy as it is, in line with its other changes, for a change
    /// the log does not record; a copy saved out of line could replace a newer one.
    pub(super) fn save_live(&self, id: &str) -> Result<()> {
        let writer = {
            let live = lock(&self.live);
            let Some(live) = live.get(id) else {
                return Ok(());
            };
            live.writer.queue(Vec::new(), &live.run, true);
            live.writer.clone()
        };
        self.flush(id, &writer).1
    }

    /// Makes sure that the record or the log of `run` holds an instruction, or says what
    /// keeps it out of both: the core that takes over looks nowhere else. They are read,
    /// as no write tells: the one that failed can be another change's that took this one
    /// along, and a full log leaves an instruction out without an error.
    pub(super) fn noted(&self, run: &RunRecord, key: &str) -> Result<()> {
        let id = &run.id;
        let saved = |run: RunRecord| run.instructions.iter().any(|told| told.key == key);
        let entry = |event: &TaskEvent| match &event.what {
            Happened::Instruction { key: of, .. } => of == key,
            _ => false,
        };
        let logged = |all: Vec<TaskEvent>| {
            // The record is synced as it is saved, an instruction in the log is not.
            let log = self.store.dir(id).join("events.jsonl");
            all.iter().any(entry) && File::open(log).is_ok_and(|log| log.sync_data().is_ok())
        };
        let held = || {
            self.store.load(id).is_ok_and(saved)
                || self.store.events(id, 0, usize::MAX).is_ok_and(logged)
        };
        if held() {
            return Ok(());
        }
        // Once more, with what is still in line. An ended run is saved by `settle` alone.
        let tried = match run.status.is_live() {
            true => self.save_live(id),
            false => Ok(()),
        };
        if held() {
            return Ok(());
        }
        let unsaved = Failure::new(FailureKind::Unknown, "its record is not saved");
        tried.and(Err(unsaved))
    }

    /// A run's event log after `after`, and its `seq` now.
    pub fn events(&self, id: &str, after: u64, limit: usize) -> Result<(Vec<TaskEvent>, u64)> {
        let seq = self.get(id)?.seq;
        Ok((self.store.events(id, after, limit)?, seq))
    }
}

/// What the event log tells apart, to see what a change did.
pub(super) struct Seen {
    pub(super) status: RunStatus,
    deliveries: Vec<(String, Delivery)>,
    activity: Option<String>,
}

impl Seen {
    pub(super) fn of(run: &RunRecord) -> Self {
        let told = run.instructions.iter();
        Self {
            status: run.status,
            deliveries: told.map(|t| (t.key.clone(), t.delivery)).collect(),
            activity: run.activity.clone(),
        }
    }
}

/// The log entries for what changed since `before`, or since nothing for a new run.
pub(super) fn happened(before: Option<&Seen>, run: &RunRecord, activity: bool) -> Vec<Happened> {
    let mut what = Vec::new();
    if before.is_none_or(|b| b.status != run.status) {
        let ended = !run.status.is_live();
        what.push(Happened::Status {
            from: before.map(|b| b.status),
            to: run.status,
            error: run.error.clone().filter(|_| ended),
            exit_code: run.exit_code.filter(|_| ended),
        });
    }
    for told in &run.instructions {
        let pair = (told.key.clone(), told.delivery);
        if before.is_none_or(|b| !b.deliveries.contains(&pair)) {
            what.push(Happened::Instruction {
                key: told.key.clone(),
                delivery: told.delivery,
            });
        }
    }
    if let Some(text) = run.activity.as_ref().filter(|_| activity)
        && before.is_none_or(|b| b.activity.as_ref() != Some(text))
    {
        let text = scrub::redact(text).into_owned();
        what.push(Happened::Activity { text });
    }
    what
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Action, Mode};

    #[test]
    fn a_failed_opening_journal_never_leaves_a_live_check_on_disk() {
        let root = std::env::temp_dir().join(format!("oms-first-log-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let id = store.new_id().unwrap();
        let mut run = RunRecord::new(
            id.clone(),
            Action::Job,
            Mode::ReadOnly,
            "check".into(),
            "/p".into(),
        );
        run.enter(RunStatus::Running);
        // The journal is unwritable, but saving the reserved check's record works.
        std::fs::create_dir(store.dir(&id).join("events.jsonl")).unwrap();
        let (_, written) = Manager::persist(&store, &id, &Writer::opened(&run), true);
        let saved = store.load(&id).unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert!(written.is_err());
        assert_eq!(saved.status, RunStatus::Failed);
        assert!(saved.finished_at.is_some() && saved.error.is_some());
        assert_eq!(saved.exit_code, None);
    }
}
