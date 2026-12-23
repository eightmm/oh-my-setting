//! Validate a request, reserve its places and hand it to the driver.

use super::{Live, MAX_TASK, Manager, Member, Started, Writer, lock};
use crate::provider::{Capabilities, Capability};
use crate::types::{Action, Failure, FailureKind, Mode, Result, RunRecord, RunRequest, RunStatus};
use crate::{cache, scrub, workspace};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{oneshot, watch};

impl Manager {
    pub async fn start(self: &Arc<Self>, req: RunRequest) -> Result<Started> {
        self.launch(req, None, None, None).await
    }

    pub(crate) async fn start_in(
        self: &Arc<Self>,
        req: RunRequest,
        member: Option<Member>,
    ) -> Result<Started> {
        self.launch(req, member, None, None).await
    }

    /// Only a durable fire may release a prepared run to its provider.
    pub(crate) async fn scheduled(
        self: &Arc<Self>,
        req: RunRequest,
        linked: oneshot::Receiver<()>,
    ) -> Result<RunRecord> {
        let started = self.launch(req, None, None, Some(linked)).await?;
        // A second schedule must not gain cancellation rights to the first.
        if started.duplicate {
            return Err(Failure::new(
                FailureKind::LimitReached,
                format!(
                    "an identical request in this session already has run {}; this fire started nothing",
                    started.run.id
                ),
            ));
        }
        Ok(started.run)
    }

    /// `parked`: since when, and how often, it waited for a reset before a restart.
    pub(super) async fn launch(
        self: &Arc<Self>,
        mut req: RunRequest,
        member: Option<Member>,
        parked: Option<(i64, u32)>,
        linked: Option<oneshot::Receiver<()>>,
    ) -> Result<Started> {
        if self.depth >= self.cfg.limits.max_nested_depth {
            return Err(Failure::new(
                FailureKind::LimitReached,
                "workers may not start further workers (max_nested_depth)",
            ));
        }
        if req.task.trim().is_empty() || req.task.len() > MAX_TASK {
            return Err(Failure::invalid(format!(
                "task must be 1 to {MAX_TASK} bytes"
            )));
        }
        let cwd = std::fs::canonicalize(&req.cwd)
            .ok()
            .filter(|p| p.is_dir())
            .ok_or_else(|| Failure::invalid(format!("not a directory: {}", req.cwd)))?;
        req.cwd = cwd.display().to_string();
        self.author_of(&mut req).await?;
        if req.continue_run.is_some() && req.mode() == Mode::Write {
            return Err(Failure::invalid(
                "a follow-up continues a read-only run only",
            ));
        }
        // As the caller put it, before the run it follows fills in the rest.
        let asked = req.clone();
        let (mut resume, mut after) = (None, None);
        if let Some(id) = &req.continue_run {
            after = lock(&self.live).get(id).map(|l| l.done.clone());
            resume =
                self.resumable(id, &mut req.provider, &mut req.model, &mut req.requirements)?;
            if resume.is_some() {
                after = None;
            } else if after.is_none() {
                return Err(Failure::invalid(format!(
                    "run {id} is still working in another OMS process; ask again when it has ended"
                )));
            }
        }
        // Refuse an impossible request now instead of through a failed run.
        if req.base.is_some() && req.action != Action::Review {
            return Err(Failure::invalid("`base` belongs to a review"));
        }
        let (size, review) = if req.action == Action::Review {
            match workspace::review_input(&cwd, req.base.as_deref()).await {
                Ok((text, full)) => {
                    let text = Self::reviewable(&req, text).unwrap_or_default();
                    let key = cache::name("review", &[&text, full.as_deref().unwrap_or_default()]);
                    (Some(text.len()), Some(key))
                }
                Err(e) if req.base.is_some() => return Err(e),
                Err(_) => (None, None),
            }
        } else {
            (Some(0), None)
        };
        if let Some(command) = &req.verify {
            if req.mode() != Mode::Write {
                return Err(Failure::invalid("`verify` belongs to a write run"));
            }
            if command.trim().is_empty() || command.len() > MAX_TASK {
                return Err(Failure::invalid(format!(
                    "`verify` must be 1 to {MAX_TASK} bytes"
                )));
            }
        }
        let key = serde_json::json!([
            asked.session,
            asked.main_provider,
            asked.profile,
            asked.requirements,
            asked.action,
            asked.mode(),
            asked.cwd,
            asked.task.trim(),
            asked.provider,
            asked.model,
            asked.effort,
            asked.continue_run,
            asked.base,
            asked.verify,
            asked.of,
            asked.accounts,
            member.as_ref().map(|m| (&m.group, &m.salt))
        ])
        .to_string();
        // Changing the diff or timeout must not reset the retry budget.
        let timeout_and_diff = (asked.timeout_secs, review);
        if lock(&self.repeats).get(&key).is_some_and(|n| *n >= 2) {
            return Err(Failure::new(
                FailureKind::LimitReached,
                "this exact request already failed twice; change the task or the provider",
            ));
        }
        let twin = |live: &HashMap<String, Live>| {
            let same = live.values().find(|l| {
                l.key == key
                    && l.timeout_and_diff == timeout_and_diff
                    && (l.run.status.is_live() || l.claim.is_some())
            })?;
            Some(Started {
                run: same.run.clone(),
                duplicate: true,
            })
        };
        // Before the route, which asks for consent to pay: this starts nothing.
        if let Some(twin) = twin(&lock(&self.live)) {
            return Ok(twin);
        }
        // Only plans that are used up keep it from starting: then it waits in the queue
        // for their reset, as a queued run would. A refusal that offers to pay is told.
        if let Err(mut e) = self.route_sized(&req, size).await
            && (e.paid.is_some()
                || self
                    .resumes(&req, &mut e, parked.map_or_else(crate::now, |p| p.0))
                    .await
                    .is_none())
        {
            return Err(e);
        }
        let (cancel, cancelled) = watch::channel(false);
        let (finished, done) = watch::channel(false);
        // Read before the lock, which holds no file read.
        let session = req.session.as_deref();
        let budget = session
            .map(|s| crate::goal::worker_budget(self, s))
            .transpose()?
            .flatten();
        // Peers have distinct live maps. Keep a shared reservation from
        // admission through the end of drive, including queues and retries.
        let place = budget
            .as_ref()
            .map(|(id, max)| self.goal_place(id, *max))
            .transpose();
        // A login probe may have outlived the group cancellation. Its record
        // cannot yet name this run, so the cancelling core could not stop it.
        if member.as_ref().is_some_and(|m| self.told_to_stop(&m.group)) {
            return Err(Failure::new(
                FailureKind::Cancelled,
                "group cancelled before admission",
            ));
        }
        let (run, place) = {
            // No await between the duplicate check and the insert.
            let mut live = lock(&self.live);
            if let Some(twin) = twin(&live) {
                return Ok(twin);
            }
            let place = place?;
            // Also count local agents that predate the goal and have no reservation.
            if let Some((_, max)) = budget {
                let mine = live
                    .values()
                    .filter(|l| l.run.status.is_live() && l.run.session.as_deref() == session);
                if mine.filter(|l| l.run.action != Action::Job).count() >= max as usize {
                    return Err(Failure::new(
                        FailureKind::LimitReached,
                        format!("the goal of this session lets {max} agents run at once"),
                    ));
                }
            }
            // Group members have their own durable driver; anonymous CLI
            // requests in unrelated processes do not share a session.
            // Keep the original cross-version lock until the last variant ends.
            let claim = if session.is_some() && member.is_none() {
                match live
                    .values()
                    .find(|l| l.key == key)
                    .and_then(|l| l.claim.clone())
                {
                    Some(held) => Some(held),
                    None => Some(Arc::new(self.store.claim_request(&key)?)),
                }
            } else {
                None
            };
            let mut run = self.record(&live, &req)?;
            run.group = member.as_ref().map(|m| m.group.clone());
            if let (Some(id), Some(_)) = (&req.continue_run, &after) {
                run.enter(RunStatus::Waiting);
                run.activity = Some(format!("waiting for {id}"));
            }
            live.insert(
                run.id.clone(),
                Live {
                    run: run.clone(),
                    key: key.clone(),
                    timeout_and_diff,
                    claim,
                    cancel,
                    done,
                    input: None,
                    added: Vec::new(),
                    standing: req.standing.and(req.paid.clone()),
                    withdrawn: None,
                    from: member.and_then(|m| m.from),
                    logged: None,
                    writer: Writer::opened(&run),
                },
            );
            (run, place)
        };
        let mut run = run;
        if let Err(e) = self.open_log(&mut run) {
            lock(&self.live).remove(&run.id);
            return Err(e);
        }
        if let Some(of) = &run.of {
            self.checked(of, &run.id);
        }
        let (me, id) = (self.clone(), run.id.clone());
        // The run it waits for can still end on another provider.
        let req = if after.is_some() { asked } else { req };
        tokio::spawn(async move {
            if let Some(linked) = linked
                && linked.await.is_err()
            {
                let held = me.get(&id).expect("live until settlement");
                let reason = Failure::new(
                    FailureKind::Cancelled,
                    "the schedule did not release this run",
                );
                let ended = me.ended(held, RunStatus::Cancelled, Some(reason));
                drop(place);
                me.settle(ended, finished).await;
                return;
            }
            let run = me.drive(&id, req, resume, after, cancelled, parked).await;
            drop(place);
            {
                use FailureKind::*;
                let mut repeats = lock(&me.repeats);
                // A login or limit can change; these are about the request.
                match run.error.as_ref().map(|e| e.kind) {
                    Some(Timeout | ProviderCrashed | MalformedOutput | Unknown) => {
                        *repeats.entry(key).or_default() += 1;
                    }
                    None => {
                        repeats.remove(&key);
                    }
                    Some(_) => {}
                }
            }
            me.settle(run, finished).await;
        });
        Ok(Started {
            run,
            duplicate: false,
        })
    }

    /// Reuse unlink-on-drop claims rather than leaving one slot file per goal.
    /// As with global slots, bound the number of probes even for a huge budget.
    fn goal_place(&self, id: &str, max: u32) -> Result<crate::store::RequestClaim> {
        for n in 0..max.min(64) {
            let key = cache::name("goal-worker", &[id, &n.to_string()]);
            match self.store.claim_request(&key) {
                Err(e) if e.kind == FailureKind::LimitReached => continue,
                result => return result,
            }
        }
        Err(Failure::new(
            FailureKind::LimitReached,
            format!(
                "the goal of this session lets {} agents run at once",
                max.min(64)
            ),
        ))
    }

    /// The provider session a follow-up continues, or None while the run that
    /// holds it still works. Fills in the provider and model of that run.
    pub(super) fn resumable(
        &self,
        id: &str,
        provider: &mut Option<String>,
        model: &mut Option<String>,
        requirements: &mut crate::types::Requirements,
    ) -> Result<Option<String>> {
        let old = self.get(id)?;
        requirements.inherit_locality(&old)?;
        if old.backend.is_some() {
            return Err(Failure::invalid(
                "this isolated Pi child has no resumable session",
            ));
        }
        if old.action == Action::Job {
            return Err(Failure::invalid(format!("run {id} is a command, no agent")));
        }
        if old.mode == Mode::Write {
            return Err(Failure::invalid(
                "the worktree of a write run does not outlive it; start a new run",
            ));
        }
        if let (Some(named), Some(used)) = (&provider, &old.provider)
            && named != used
        {
            return Err(Failure::invalid(format!("run {id} belongs to {used}")));
        }
        // A refused live instruction may come back as a follow-up. Do not queue it
        // for a result we already know is being cancelled.
        if old.status.is_live() && self.stopping(id) {
            return Err(Failure::invalid(format!("run {id} is being stopped")));
        }
        // A follow-up sent while the run works waits for it, where its provider allows.
        let kind = old.provider.as_deref().and_then(|p| self.login(p));
        if let Some((login, _)) = kind.filter(|_| old.status.is_live())
            && !Capabilities::of(login.kind).usable(Capability::QueuedFollowup)
        {
            let name = login.kind.id();
            return Err(Failure::invalid(format!(
                "run {id} is on {name}, which takes no follow-up"
            )));
        }
        if !old.status.is_live() && (old.provider.is_none() || old.provider_session.is_none()) {
            return Err(Failure::invalid(format!(
                "run {id} has no provider session"
            )));
        }
        *provider = provider.take().or(old.provider);
        *model = model.take().or(old.model);
        Ok(old.provider_session.filter(|_| !old.status.is_live()))
    }

    /// The session for a follow-up that was sent while its run still worked. It
    /// was written for a result, so without one it does not start.
    pub(super) fn follow(&self, id: &str, req: &mut RunRequest) -> Result<String> {
        let first = self.get(id)?;
        if first.status != RunStatus::Succeeded {
            let kind = match first.status {
                RunStatus::Cancelled => FailureKind::Cancelled,
                _ => FailureKind::InvalidRequest,
            };
            let why = first.error.map_or("no result".into(), |e| e.to_string());
            let text = format!("not started, because {id} ended without a result: {why}");
            return Err(Failure::new(kind, text));
        }
        self.resumable(id, &mut req.provider, &mut req.model, &mut req.requirements)?
            .ok_or_else(|| Failure::invalid(format!("run {id} is still working")))
    }

    pub(super) fn record(
        &self,
        live: &HashMap<String, Live>,
        req: &RunRequest,
    ) -> Result<RunRecord> {
        // Completed entries remain here only if even the final save failed.
        if live.values().filter(|l| *l.done.borrow()).count() >= 8 {
            return Err(Failure::new(
                FailureKind::LimitReached,
                "run storage is not writable; recover the unsaved results and fix storage before restarting OMS",
            ));
        }
        let task = scrub::redact(&req.task).into_owned();
        let (id, cwd) = (self.store.new_id()?, req.cwd.clone());
        Ok(RunRecord {
            session: req.session.clone(),
            owner: self.me.clone(),
            of: req.of.clone(),
            task_kind: req.requirements.task_kind.clone(),
            backend: req.requirements.backend,
            local_only: self.local_only(req),
            ..RunRecord::new(id, req.action, req.mode(), task, cwd)
        })
    }
}
