//! Recover the last durable status and collect orphaned work without replaying it.

use super::journal::{Seen, happened};
use super::{Manager, Member, PARK_LIMIT};
use crate::types::{
    Action, Delivery, Failure, FailureKind, Happened, Instruction, Result, RunRecord, RunRequest,
    RunStatus,
};
use crate::workspace::{Base, Checkout};
use crate::{process, scrub, store};
use std::path::Path;
use std::sync::Arc;
use tokio::task::JoinHandle;

/// Keep only the newest three examples, even if an entire store is unreadable.
#[derive(Default)]
struct Unread {
    examples: Vec<(String, String)>,
    total: usize,
}

impl Unread {
    fn note(&mut self, store: &store::Store, id: String) {
        if let Some(why) = store.unreadable(&id) {
            self.total += 1;
            let at = self.examples.partition_point(|(other, _)| other > &id);
            if at < 3 {
                self.examples.insert(at, (id, why));
                self.examples.truncate(3);
            }
        }
    }
}

impl Manager {
    /// Settles runs whose owner died: stops a worker that outlived it and keeps
    /// the text and file changes it had produced so far. One process at a time
    /// does this; the others go on without waiting. Returns how many there are
    /// and the work, which goes on without its caller. What it found and
    /// concluded goes into each run's event log. A run whose record cannot be
    /// read is left alone, and stderr says so.
    pub fn recover(self: &Arc<Self>) -> Result<(usize, JoinHandle<Result<()>>)> {
        let Some(claim) = self.store.claim_recovery()? else {
            return Ok((0, tokio::spawn(async { Ok(()) })));
        };
        let manager = self.clone();
        let mut orphans = Vec::new();
        let mut unread = Unread::default();
        let found = self.store.scan_orphans(|id| unread.note(&self.store, id))?;
        // All of them before the first is collected, which can take long.
        for run in found {
            let worker = run.child.as_ref().is_some_and(process::is_alive);
            let mut facts = vec!["the process that ran it had ended".to_string()];
            facts.push(if worker {
                "its worker still ran and was stopped".into()
            } else {
                "its worker had ended".into()
            });
            // Read again: its owner may have finished it before it died.
            if let Ok(mut marked) = self.store.load(&run.id)
                && marked.status.is_live()
                && marked.status != RunStatus::Orphaned
                && let logged = self.read_log(&run.id)
                && logged.ended.is_none()
            {
                marked.seq = marked.seq.max(logged.seq);
                let before = logged.seen(&marked);
                if marked.enter(RunStatus::Orphaned) {
                    let what = happened(Some(&before), &marked, false);
                    self.keep(&mut marked, what);
                }
            }
            process::stop_orphan(run.child.as_ref(), &run.id);
            orphans.push((run, facts));
        }
        let count = orphans.len();
        let busy = self.recovering.clone().try_lock_owned();
        let work = async move {
            let (_claim, _busy) = (claim, busy);
            manager.settle_orphans(orphans, unread).await
        };
        Ok((count, tokio::spawn(work)))
    }

    /// What a run's log says, which can be ahead of its record when its owner or
    /// an earlier recovery died between the two.
    fn read_log(&self, id: &str) -> Logged {
        let events = self.store.events(id, 0, usize::MAX).unwrap_or_default();
        let mut logged = Logged {
            seq: events.iter().map(|e| e.seq).max().unwrap_or(0),
            ..Logged::default()
        };
        for event in events {
            match event.what {
                Happened::Status {
                    to,
                    error,
                    exit_code,
                    ..
                } => {
                    logged.status = Some(to);
                    if to.is_live() {
                        logged.recovered = false;
                    } else {
                        logged.ended = Some((to, error, exit_code, event.at));
                    }
                }
                Happened::Recovered { .. } => logged.recovered = true,
                Happened::Instruction { key, delivery } => logged.told.push((key, delivery)),
                _ => {}
            }
        }
        logged
    }

    async fn settle_orphans(
        self: &Arc<Self>,
        orphans: Vec<(RunRecord, Vec<String>)>,
        mut unread: Unread,
    ) -> Result<()> {
        // One that cannot be recorded stays as it is for the next recovery, and the
        // others are settled all the same.
        let mut first_error = None;
        for (stale, mut facts) in orphans {
            // Its owner may have finished it between the listing and its exit.
            let Ok(mut run) = self.store.load(&stale.id) else {
                unread.note(&self.store, stale.id);
                continue;
            };
            if !run.status.is_live() {
                continue;
            }
            let copy = self.store.worktree(&run.id);
            if copy.exists() {
                if run.mode == crate::types::Mode::ReadOnly && run.action == Action::Review {
                    facts.push("its read-only review copy was discarded".into());
                    Checkout::discard(Path::new(&run.cwd), &copy).await;
                } else if self.store.is_collected(&run.id) {
                    facts.push("its already collected copy was discarded".into());
                    Checkout::discard(Path::new(&run.cwd), &copy).await;
                } else {
                    let kept = match self.store.base(&run.id) {
                        Some(base)
                            if matches!(base.len(), 40 | 64)
                                && base.bytes().all(|b| b.is_ascii_hexdigit()) =>
                        {
                            self.keep_change(&mut run, Checkout::reopen(&copy, base), None)
                                .await
                        }
                        _ => Err(Failure::invalid(format!(
                            "missing or unreadable base; inspect the copy in {}",
                            copy.display()
                        ))),
                    };
                    match kept {
                        Ok(()) => facts.push("its copy held a change, which was kept".into()),
                        Err(e) => {
                            run.kept = Some(copy.display().to_string());
                            facts.push(
                                "its copy could not be collected and was left in place".into(),
                            );
                            run.route.push(e.to_string());
                        }
                    }
                }
            }
            let logged = self.read_log(&run.id);
            run.seq = run.seq.max(logged.seq);
            // What is logged already is not logged again by a recovery that runs twice.
            let before = logged.seen(&run);
            // An agent's success also needs its result, which the lost save may not have
            // been the only record of.
            let ended = logged.ended.filter(|(to, ..)| {
                *to != RunStatus::Succeeded
                    || run.action == Action::Job
                    || self
                        .store
                        .result(&run.id)
                        .is_ok_and(|r| !r.trim().is_empty())
            });
            match ended {
                // Only an end that its owner logged; files that are there prove nothing.
                Some((status, error, exit_code, at)) => {
                    let name = serde_json::to_value(status).unwrap_or_default();
                    facts.push(format!(
                        "its log says it ended {}",
                        name.as_str().unwrap_or("")
                    ));
                    run.enter(status);
                    run.finished_at = Some(at);
                    run.error = error;
                    run.exit_code = exit_code.or(run.exit_code);
                }
                // Its owner ended before it saw the cancel, or could not save its end.
                // The group marker may be the only one saved if its driver died
                // before recording member IDs or a member directory refused writes.
                None if run.resume_at.is_some()
                    && (self.store.cancel_requested(&run.id)
                        || run.group.as_deref().is_some_and(|id| {
                            self.store.group_file(id).is_ok() && self.told_to_stop(id)
                        })) =>
                {
                    facts.push("it was cancelled while it waited for its plan to reset".into());
                    run.enter(RunStatus::Cancelled);
                    run.finished_at = Some(crate::now());
                    let why = "cancelled on request";
                    run.error = Some(Failure::new(FailureKind::Cancelled, why));
                }
                // Whoever asked for this recovery ends on its failure, and what is started
                // again here would end with it. The next one finds the run still waiting.
                None if run.resume_at.is_some() && first_error.is_some() => continue,
                None => {
                    facts.push("its log has no end, so it counts as interrupted".into());
                    run.enter(RunStatus::Interrupted);
                    run.finished_at = Some(crate::now());
                    let mut why =
                        "the process that ran this worker ended before it finished".to_string();
                    if let Some(at) = run.resume_at {
                        why = "the last saved record says it waited for its plan to reset".into();
                        // Require an intact record and exactly the logged sequence. A sent
                        // instruction might already have changed the provider conversation.
                        let complete = run.instructions.len() <= super::MAX_ADDED
                            && run.instructions.iter().all(|i| {
                                i.replayable
                                    && i.text.len() <= 8192
                                    && i.delivery == Delivery::Queued
                                    && !i.text.contains(scrub::MARK)
                                    && Instruction::digest(&i.text) == i.digest
                            })
                            && run
                                .instructions
                                .iter()
                                .map(|i| (&i.key, i.delivery))
                                .eq(logged.told.iter().map(|(k, d)| (k, *d)));
                        let told = complete.then(|| run.instructions.clone());
                        // Retire the old request before starting a replacement. Orphaned may
                        // be left by an earlier recovery and says nothing about today's writes.
                        run.resume_at = None;
                        run.activity = None;
                        run.error = Some(Failure::new(
                            FailureKind::Interrupted,
                            format!("{why}; recovery did not record whether a replacement started"),
                        ));
                        if let Err(e) = self.store.save(&run) {
                            eprintln!("oms: cannot retire run {} before restart: {e}", run.id);
                            first_error.get_or_insert(e);
                            continue;
                        }
                        match self.repark(&run.id, run.group.clone(), at, told).await {
                            Ok(next) => run
                                .route
                                .push(format!("it waits on for the reset as {next}")),
                            Err(cause) => why = format!("{why}; {cause}"),
                        }
                    }
                    run.error = Some(Failure::new(FailureKind::Interrupted, why));
                }
            }
            run.resume_at = None;
            run.activity = None;
            if run.action == Action::Job {
                self.conclude(&mut run, None);
            } else if run.summary.is_empty() {
                match self.store.transcript(&run.id, None, store::PAGE) {
                    Ok((text, _)) => run.summary = scrub::tail(&text, 1500).to_string(),
                    Err(e) => run
                        .route
                        .push(format!("could not read the recovery transcript: {e}")),
                }
            }
            let mut what = Vec::new();
            if !logged.recovered {
                what.push(Happened::Recovered { facts });
            }
            what.extend(happened(Some(&before), &run, false));
            // Its record ends it also without the entry, or the next core starts it again.
            let logged = self.store.log(&run.id, &mut run.seq, what);
            if let Err(e) = self.store.save(&run).and(logged) {
                eprintln!("oms: cannot record how run {} ended: {e}", run.id);
                first_error.get_or_insert(e);
                continue;
            }
            self.ledger(&run);
        }
        self.tell_unread(unread);
        if let Some(first) = first_error {
            return Err(first);
        }
        self.store.prune(self.cfg.limits.keep_runs);
        Ok(())
    }

    /// Says on stderr which records cannot be read and what to do about it: the newest runs
    /// by name, the others as a count. That fails nothing, as nobody can tell whether such
    /// a run needed recovery at all.
    fn tell_unread(&self, unread: Unread) {
        use std::io::Write;
        if unread.total == 0 {
            return;
        }
        let say = |line: &str| {
            // A closed stderr pipe must not break recovery.
            let _ = writeln!(
                std::io::stderr(),
                "oms: {}",
                scrub::visible(&scrub::redact(line), false)
            );
        };
        for (id, why) in &unread.examples {
            let file = self.store.dir(id).join("run.json");
            let file = file.display();
            let mut line = format!("cannot recover run {id}: {file} cannot be read ({why})");
            let copy = self.store.worktree(id);
            if copy.exists() {
                line += &format!("; its changes may be in {}", copy.display());
            }
            say(&line);
        }
        let more = unread.total - unread.examples.len();
        if more > 0 {
            say(&format!(
                "nor {more} more in {}",
                self.store.dir("").display()
            ));
        }
        say(
            "a skipped worker may still be running; make its record readable again or use the OMS version that wrote it",
        );
    }

    /// Starts a run that waited for a reset when its core ended once more, as it was
    /// asked, if that reset is still within [`PARK_LIMIT`]; returns the new id. It
    /// carries no consent to pay, which belonged to its first start. A schedule's, held
    /// where nothing may be paid, is never started again by a core that may pay. A queued
    /// instruction follows the request only when it is intact and still unsent.
    /// The error says why nothing was started, for the record to keep: it is short and
    /// quotes neither the task nor a secret.
    async fn repark(
        self: &Arc<Self>,
        id: &str,
        group: Option<String>,
        at: i64,
        told: Option<Vec<Instruction>>,
    ) -> std::result::Result<String, String> {
        let Some(instructions) = told else {
            return Err(
                "further instructions are incomplete, redacted or already sent, so it was not started again without them; start a new run with the task and all of them".into(),
            );
        };
        if self.store.restart_held(id).map_err(|e| e.message)? {
            return Err("automatic restart was blocked after a storage failure; a worker may have started since that record. Check the transcript, task and restrictions before retrying".into());
        }
        if at < 0 {
            return Err("the saved reset time is invalid, so it was not started again".into());
        }
        if at > crate::now().saturating_add(PARK_LIMIT) {
            let hours = PARK_LIMIT / 3600;
            return Err(format!(
                "that is after the {hours} h that OMS waits for a reset, so it was not started \
                 again"
            ));
        }
        #[derive(serde::Deserialize)]
        struct Kept {
            request: RunRequest,
            since: i64,
            parks: u32,
            #[serde(default)]
            unpaid: bool,
            #[serde(default)]
            from: Option<Base>,
        }
        let kept = self.store.dir(id).join("request.json");
        let text = std::fs::read_to_string(kept).map_err(|e| {
            // It goes when the wait ends, which the record says only if that could be saved.
            let risk = match e.kind() {
                std::io::ErrorKind::NotFound => "; a worker may have started since that record",
                _ => "",
            };
            format!("its kept request could not be read ({e}), so it was not started again{risk}")
        })?;
        let Kept {
            mut request,
            since,
            parks,
            unpaid,
            from,
        } = serde_json::from_str(&text).map_err(|e| {
            // Only what and where: the rest of the message can quote the task.
            format!(
                "its kept request could not be parsed ({:?} error at line {}, column {}), so it \
                 was not started again",
                e.classify(),
                e.line(),
                e.column()
            )
        })?;
        if request
            .verify
            .as_ref()
            .is_some_and(|cmd| cmd.contains(scrub::MARK))
        {
            return Err("the saved verify command was redacted, so it was not started again. Supply a new verify command".into());
        }
        if unpaid && !self.cfg.billing.never_pay {
            return Err(
                "a scheduled run goes on only where nothing can be paid, which this process does not promise".into(),
            );
        }
        (request.paid, request.standing) = (None, None);
        // Its files can hold the changes of the parts it builds on, which its task names.
        let member = group.map(|group| Member {
            group,
            salt: id.into(),
            from,
        });
        let started = self
            .launch(
                request,
                member,
                Some(super::admission::Restart {
                    previous: id.into(),
                    parked: (since, parks),
                    instructions,
                }),
                None,
            )
            .await;
        started.map(|r| r.run.id).map_err(|e| {
            // Keep the diagnostic, not the source lines a parser may quote below it.
            let said = scrub::visible(&scrub::plain(&e.to_string()), true);
            let said = scrub::redact(&said);
            let first = said.lines().next().unwrap_or_default();
            format!("it could not be started again: {}", scrub::head(first, 500))
        })
    }
}

/// How a run ended: its status, error, exit code and when.
type Ended = (RunStatus, Option<Failure>, Option<i32>, i64);

/// What a run's event log says.
#[derive(Default)]
struct Logged {
    seq: u64,
    /// The last status in it.
    status: Option<RunStatus>,
    /// The last end in it.
    ended: Option<Ended>,
    /// A recovery was logged after the last live status.
    recovered: bool,
    /// It was given an instruction, which its record can lack.
    told: Vec<(String, Delivery)>,
}

impl Logged {
    /// The run as the log last saw it, which is what a new entry follows.
    fn seen(&self, run: &RunRecord) -> Seen {
        let mut seen = Seen::of(run);
        seen.status = self.status.unwrap_or(seen.status);
        seen
    }
}

/// A run on disk whose owner is gone, until a core settles it. A remote job has
/// no owner here.
pub(crate) fn orphaned(run: &mut RunRecord) {
    let owned = run.action != Action::Remote;
    if owned && run.status.is_live() && !run.owner.as_ref().is_some_and(process::is_alive) {
        run.enter(RunStatus::Orphaned);
    }
}
