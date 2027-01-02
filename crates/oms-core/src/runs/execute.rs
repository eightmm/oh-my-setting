//! Run one provider process and fold its event stream into a report.

use super::{Call, DEPTH_ENV, Manager, Notice, UNREAD, lock, wire_id};
use crate::process::{End, Spec};
use crate::provider::{Billing, Event, Job, Kind, classify};
use crate::store::Transcript;
use crate::types::{
    Delivery, Failure, FailureKind, Finding, Mode, Result, RunRecord, RunStatus, Usage,
};
use crate::workspace::Checkout;
use crate::{billing, process, scrub, workspace};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

const MAX_SUMMARY: usize = 6000;

impl Manager {
    fn request_checkpoint(&self, call: &Call<'_>) {
        let text = "Time is nearly up. Finish now with a brief handoff: changes, checks, blockers and next step. Do not start more work.";
        let Some(message) = call
            .login
            .kind
            .message(text, &wire_id(call.id, "\0deadline"))
        else {
            return;
        };
        // This is a deadline for this attempt, never a user instruction to
        // replay on a continuation. A full channel leaves user messages first.
        let sent = lock(&self.live).get(call.id).is_some_and(|live| {
            live.run.status == RunStatus::Running
                && live
                    .input
                    .as_ref()
                    .is_some_and(|tx| tx.try_send(message).is_ok())
        });
        if sent {
            self.update(call.id, |r| {
                r.route
                    .push("handoff requested before timeout, receipt unknown".into())
            });
        }
    }

    pub(super) async fn execute(
        &self,
        call: Call<'_>,
        cancelled: watch::Receiver<bool>,
    ) -> Result<()> {
        if self.local_only(call.req) && !call.choice.model.on_this_host() {
            return Err(Failure::new(
                FailureKind::PermissionDenied,
                "local-only: refused a non-local worker",
            ));
        }
        let began = std::time::SystemTime::now();
        let log = self.store.open_transcript(call.id)?;
        // The caller's subdirectory may be a symlink or absent at the target.
        let pinned = match call.review {
            Some(target) => Some((target.repo.as_path(), target.base().await?)),
            None => None,
        };
        let at = self.store.worktree(call.id);
        let prepare = async |from: &Path, base: Option<&workspace::Base>| {
            let mut stop = cancelled.clone();
            let made = tokio::select! {
                copy = Checkout::create(from, &at, base) => Some(copy?),
                _ = stop.wait_for(|stop| *stop) => None,
            };
            if made.is_none() {
                Checkout::discard(from, &at).await;
            }
            Ok::<_, Failure>(made)
        };
        let mode = call.req.mode();
        let goes_on = call
            .req
            .continue_run
            .as_deref()
            .filter(|_| mode == Mode::Write);
        let mut left = "No changes were left so far";
        let mut inherited = None;
        let checkout = match mode {
            Mode::Write if call.req.project_chat.is_some() => {
                if !call.req.cli_chat
                    || call.req.provider.as_deref() != Some("claude")
                    || call.login.kind != Kind::Claude
                    || call.login.id != "claude"
                    || call.req.paid.is_some()
                    || call.req.verify.is_some()
                    || pinned.is_some()
                    || call.req.action != crate::types::Action::Delegate
                {
                    return Err(Failure::invalid("invalid native project conversation"));
                }
                None
            }
            Mode::Write => {
                let (from, mut base) = match pinned {
                    Some((repo, base)) => (repo, Some(base)),
                    None => (
                        Path::new(&call.req.cwd),
                        lock(&self.live).get(call.id).and_then(|l| l.from.clone()),
                    ),
                };
                if let Some(of) = call.req.of.as_deref().filter(|_| base.is_none()) {
                    base = self.files_of(&self.get(of)?).await?.map(|(files, _)| files);
                }
                // Goes on from what an earlier run left, and returns that too.
                let mut whole = None;
                if let Some(id) = goes_on {
                    // The record or its base may have disappeared while this run waited.
                    let first = self.worked(self.get(id)?)?;
                    if self.in_place(&first).await {
                        left = "The changes so far were put into the original, and your copy \
                                holds its files as they are now";
                    } else if let Some((files, original)) = self.files_of(&first).await? {
                        base = Some(files);
                        whole = Some((first.id, original));
                        left = "The changes so far are in your copy, committed";
                    }
                }
                let Some(mut copy) = prepare(from, base.as_ref()).await? else {
                    let text = "cancelled on request";
                    return Err(Failure::new(FailureKind::Cancelled, text));
                };
                if let Some((first, base)) = whole {
                    copy.base = base;
                    inherited = Some(first);
                }
                self.store.copied(call.id, &copy.base)?;
                let skipped = copy.skipped.join(", ");
                if let Some(run) = self.update(call.id, |run| {
                    run.root = copy.repo.as_ref().map(|r| r.display().to_string());
                    if !skipped.is_empty() {
                        run.route
                            .push(format!("not copied for the worker: {skipped}"));
                    }
                }) {
                    let notes = self.overlaps(&run, false).await;
                    self.update(call.id, |run| run.route.extend(notes));
                }
                Some(copy)
            }
            Mode::ReadOnly => match pinned {
                Some((repo, base)) => {
                    Some(prepare(repo, Some(&base)).await?.ok_or_else(|| {
                        Failure::new(FailureKind::Cancelled, "cancelled on request")
                    })?)
                }
                None => None,
            },
        };
        let cwd = match &checkout {
            Some(copy) => copy.cwd.clone(),
            None => call.req.cwd.clone().into(),
        };
        let mut prompt = call.prompt.to_string();
        let cited = self.relevant_locations(&call, &cwd).await.map(|places| {
            let names = places.join(", ");
            prompt.push_str(&format!(
                "\n\nEarlier accepted reports cited these unchanged locations: {names}. \
                 Start there if useful. Recheck before editing."
            ));
            places.len()
        });
        if mode == Mode::Write && goes_on.is_some() {
            prompt.push_str(&format!("\n\n{left}."));
        }
        if mode == Mode::Write && call.resume.is_some() {
            // The conversation names the old folder, where some CLIs still start commands.
            prompt.push_str(&format!(
                " Your old folder is gone. Your copy is now {}: work and run every command \
                 there. It returns a patch again: do not commit.",
                cwd.display()
            ));
        }
        if let Some(Checkout {
            repo: Some(repo),
            skipped,
            ..
        }) = &checkout
            && call.review.is_none()
        {
            prompt.push_str(
                "\n\nFiles that Git ignores, such as installed dependencies and build output, are \
                 not in your copy.",
            );
            // A CLI's sandbox may leave the temporary directory writable. Pi's
            // tools see only the copy, since files left out of it can be secrets.
            let shown = call.login.kind != Kind::Pi;
            if shown && !repo.starts_with(std::env::temp_dir()) && !repo.starts_with("/tmp") {
                let at = repo.display();
                prompt.push_str(&format!(
                    " The original is {at}; read it there, never change it."
                ));
            }
            if !skipped.is_empty() {
                let names = skipped.join(", ");
                prompt.push_str(&format!(" Also left out: {names}."));
            }
        }
        if call.login.kind == Kind::Agy && mode == Mode::ReadOnly {
            // Not every model of agy has a tool that lists files, and the shell
            // is refused. One then reported that a file did not exist.
            let files = workspace::files(&cwd).await;
            prompt.push_str(
                "\n\nShell commands are refused in this run. Open files with your file tools",
            );
            prompt.push_str(&files.map_or(".".into(), |list| format!("; these exist:\n{list}")));
        }
        // A command of the CLI's own takes nothing after it.
        let mut turn = call.prompt.to_string();
        if call.req.project_chat.is_some()
            && !turn.trim_start().starts_with('/')
            && let Some(run) = self.update(call.id, |_| {})
        {
            let before = call.req.continue_run.as_deref();
            let before = before.and_then(|id| self.store.load(id).ok());
            let since = before.map_or(0, |run| run.started_at.unwrap_or(run.created_at));
            if let Some(others) = crate::board::around(&self.store, &cwd, &run, since).await {
                turn.push_str(&format!("\n\n{others}"));
            }
        }
        let (sandbox, billing) = {
            let status = call.cached.lock().await;
            (
                status.as_ref().and_then(|s| s.sandbox.clone()),
                call.choice
                    .model
                    .billing
                    .or_else(|| status.as_ref().map(|s| s.billing)),
            )
        };
        let limit = call
            .req
            .timeout_secs
            .unwrap_or(self.cfg.limits.timeout_secs);
        let limit = call.choice.timeout_secs(limit);
        if mode == Mode::Write && limit >= 120 {
            // One that knows of no limit works into it, and leaves no report.
            prompt.push_str(&format!(
                "\n\nYou are stopped after {} minutes. Leave time to end with your report.",
                limit / 60
            ));
        }
        let job = Job {
            prompt: if call.req.cli_chat { &turn } else { &prompt },
            model: &call.choice.model,
            effort: call.choice.effort.as_deref(),
            mode,
            resume: call.resume,
            cfg: &self.cfg,
            paths: &self.paths,
            cwd: &cwd,
            copy: checkout.as_ref().map(|copy| copy.path.as_path()),
            sandbox: sandbox.as_deref(),
        };
        let mut env = billing::worker_env(&self.cfg, call.login, process::own_env().into_iter());
        let command = if call.req.project_chat.is_some() {
            if mode != Mode::Write || billing != Some(Billing::Subscription) {
                return Err(Failure::invalid("project chat requires a subscription"));
            }
            crate::provider::project_chat(&job)
        } else if call.req.cli_chat {
            call.login.kind.chat_command(&job)
        } else {
            call.login.kind.command(&job)
        };
        let depth = self.depth.saturating_add(1).to_string();
        env.push((DEPTH_ENV.into(), depth));
        env.push((process::RUN_ENV.into(), call.id.into()));
        env.extend(command.env);
        let spec = Spec {
            program: call.program.into(),
            args: command.args,
            env,
            merged: false,
            cwd,
            stdin: command.stdin,
            hold_stdin: false,
            timeout: Duration::from_secs(limit.clamp(1, 7 * 24 * 3600)),
        };
        // Routing preceded checkout, file discovery and prompt preparation.
        // A denial added meanwhile belongs to the original, not the pinned
        // copy. Check again before opening the worker's input or spawning it.
        let original = call.req.cwd.clone();
        let policy =
            crate::blocking(move || crate::config::Project::load(Path::new(&original))).await;
        let allowed = if self.stopping(call.id) {
            Err(Failure::new(FailureKind::Cancelled, "cancelled on request"))
        } else {
            policy.and_then(|project| {
                let provider = call.login.kind.id();
                if let Some(directory) = call.req.project_chat {
                    use std::os::unix::fs::MetadataExt;
                    if !spec
                        .cwd
                        .metadata()
                        .is_ok_and(|m| (m.dev(), m.ino()) == directory)
                    {
                        return Err(Failure::invalid("project directory changed"));
                    }
                    self.check_interactive(provider, &spec.cwd)?;
                }
                if project.denies(provider, &call.choice.model.id) {
                    return Err(Failure::new(
                        FailureKind::PermissionDenied,
                        format!("this project denies the selected {provider} worker"),
                    ));
                }
                Ok(())
            })
        };
        if let Err(why) = allowed {
            if let Some(copy) = checkout {
                copy.remove().await;
                if mode == Mode::Write {
                    self.forget_copy(call.id);
                }
            }
            return Err(why);
        }
        let mut seen = Collector {
            manager: self,
            call: &call,
            log,
            earlier: String::new(),
            text: String::new(),
            delta: String::new(),
            usage: None,
            last_step: None,
            agent_keys: Vec::new(),
            missing_step: false,
            error: None,
            done: false,
            answered: false,
            overage: false,
            resets_at: None,
            events: 0,
            told: None,
        };
        seen.log
            .line(&format!("# {} {}", call.login.id, call.choice.model.id));
        let (halt, halted) = watch::channel(false);
        let mut spent = None;
        // All of these are in the prompt; what comes from here on goes to the input.
        let carried = lock(&self.live).get(call.id).map_or(0, |l| l.added.len());
        let more = call.login.kind.message("", "").map(|_| {
            let (input, more) = mpsc::channel(UNREAD);
            self.feed(call.id, Some(input));
            more
        });
        // A last instruction is useful only in the existing turn. Never start
        // a follow-up, use a metered account or extend the deadline for it.
        let mut warn = !call.req.cli_chat
            && mode == Mode::Write
            && call.req.paid.is_none()
            && !call.login.account.metered
            && matches!(billing, Some(Billing::Subscription | Billing::Local))
            && limit >= 2
            && more.is_some();
        let lead = Duration::from_secs((limit / 10).clamp(1, 30));
        let checkpoint = tokio::time::sleep(spec.timeout.saturating_sub(lead));
        tokio::pin!(checkpoint);
        let run = process::run_fed(
            spec,
            more,
            halted,
            |child| {
                self.update(call.id, |run| {
                    run.child = Some(child.clone());
                    if let Some(n) = cited {
                        run.route
                            .push(format!("accepted locations in the worker prompt: {n}"));
                    }
                });
                let _ = self.save_live(call.id);
                // Saved first, then checked; a canceller marks first, then looks
                // for the child. So one of the two always sees the other.
                if self.store.cancel_requested(call.id) {
                    process::stop_orphan(Some(&child), call.id);
                    return;
                }
                // Only now is there a worker for the prompt that carries them. What the worker
                // of a failed attempt was sent, or confirmed, says nothing of this one.
                if carried > 0 {
                    self.update(call.id, |run| {
                        for told in run.instructions.iter_mut().take(carried) {
                            told.delivery = Delivery::InPrompt;
                        }
                    });
                }
            },
            |line| seen.line(line),
        );
        let stop = cancelled.clone();
        let exit = {
            let (mut cancelled, mut halting) = (cancelled, false);
            let plan = self.out_of_plan(&call);
            tokio::pin!(run, plan);
            loop {
                tokio::select! {
                    exit = &mut run => break exit,
                    () = &mut checkpoint, if warn && !halting => {
                        warn = false;
                        if !self.stopping(call.id) {
                            self.request_checkpoint(&call);
                        }
                    }
                    // A dropped sender means the owner is gone.
                    _ = cancelled.wait_for(|c| *c), if !halting => {
                        halting = true;
                        halt.send_replace(true);
                    }
                    why = &mut plan, if !halting => {
                        halting = true;
                        spent = Some(why);
                        halt.send_replace(true);
                    }
                }
            }
        };
        self.feed(call.id, None);
        let text = seen.finish();
        let outcome = match (spent, exit) {
            // It may have finished just before it was stopped.
            (Some(why), Ok(exit)) if exit.end == End::Cancelled => Err(why),
            (_, exit) => exit.and_then(|exit| seen.outcome(&exit, &text, limit)),
        };
        let mut usage = seen.usage.take();
        if seen.missing_step
            && let Some(u) = &mut usage
        {
            u.input_incomplete = true;
            u.output_incomplete = true;
            u.cached_tokens_known = Some(false);
        }
        let mut run = self.update(call.id, |_| {}).expect("run is live");
        if let Some(root) = &run.request_root {
            let endpoint = run.child.as_ref().and(call.choice.model.execution_location);
            crate::usage::request::attempt(&self.store, root, &run, endpoint, usage.as_ref());
        }
        if let Some(usage) = usage {
            Usage::record(&mut run.usage, usage);
        }
        run.child = None;
        describe(&mut run, &text);
        let reusable =
            (outcome.is_ok() && call.req.base.is_none() && checkout.is_none()).then_some(began);
        self.report_locations(&mut run, &text, reusable);
        // Worker-written code runs only inside the OMS sandbox, in the copy.
        let submitted = call.req.acceptance.is_some();
        let verify = match (&call.req.verify, &checkout) {
            (Some(command), Some(copy)) if outcome.is_ok() && !submitted => {
                match self
                    .boundary(&copy.path, &copy.cwd, copy.repo.as_deref(), command)
                    .await
                {
                    Ok(spec) => Some((spec, stop.clone())),
                    Err(why) => {
                        run.route.push(format!("verify did not run: {why}"));
                        None
                    }
                }
            }
            _ => None,
        };
        let kept = match checkout {
            Some(copy) if mode == Mode::ReadOnly => {
                copy.remove().await;
                Ok(())
            }
            Some(copy) => self.keep_change(&mut run, copy, verify).await,
            None => Ok(()),
        };
        // Check what can actually be handed over. Rebuild after collecting and
        // removing the worker copy; never trust its ignored files or build state.
        if submitted
            && outcome.is_ok()
            && kept.is_ok()
            && run.patch_identity.is_some()
            && run.kept.is_none()
            && run.left_out.is_empty()
            && let Some(command) = &call.req.verify
        {
            let checked = async {
                let (files, _) = self
                    .files_of(&run)
                    .await?
                    .ok_or_else(|| Failure::invalid("no patch"))?;
                self.check_stack(Path::new(&run.cwd), &at, &files, command, stop, None)
                    .await
            }
            .await;
            match checked {
                Ok(result) => {
                    run.verified = Some(result);
                    run.pending_verify = None;
                }
                Err(e) => run.route.push(format!("verify did not run: {}", e.message)),
            }
        }
        if let Some(first) = inherited.filter(|_| run.patch.is_some()) {
            run.route.push(format!(
                "continues {first}: this patch holds its changes too"
            ));
        }
        run.route.retain(|note| !note.starts_with("overlap: "));
        run.route.extend(self.overlaps(&run, true).await);
        // Instructions given and entries logged meanwhile are only on the live copy.
        self.update(call.id, |live| {
            let (seq, instructions) = (live.seq, std::mem::take(&mut live.instructions));
            *live = run;
            (live.seq, live.instructions) = (seq, instructions);
        });
        // Also when empty: the text of an earlier attempt is not this result.
        let saved = self.store.put(call.id, "result.md", &text);
        // Lost changes outrank how the worker ended, and forbid a fallback.
        kept.and(outcome).and(saved)
    }
}

/// Folds the event stream of one attempt.
struct Collector<'a> {
    manager: &'a Manager,
    call: &'a Call<'a>,
    log: Transcript,
    /// Answers of turns that ended before this one began.
    earlier: String,
    text: String,
    delta: String,
    usage: Option<Usage>,
    last_step: Option<u64>,
    agent_keys: Vec<String>,
    missing_step: bool,
    error: Option<Failure>,
    done: bool,
    /// A turn gave its final answer, and another turn began after it.
    answered: bool,
    overage: bool,
    resets_at: Option<i64>,
    events: usize,
    told: Option<Instant>,
}

impl Collector<'_> {
    fn line(&mut self, line: &str) -> bool {
        let Ok(row) = serde_json::from_str(line) else {
            if !line.trim().is_empty() {
                self.log
                    .line(&format!("? {}", scrub::head(&scrub::redact(line), 500)));
            }
            return true;
        };
        for event in self.call.login.kind.events(&row) {
            self.events += 1;
            if !self.event(event) {
                return false;
            }
        }
        true
    }

    fn event(&mut self, event: Event) -> bool {
        let (manager, id) = (self.manager, self.call.id);
        if self.events == 1 {
            // The first word of the worker: set up is over, also for other processes.
            manager.update(id, |run| {
                if run.status == RunStatus::Starting {
                    run.enter(RunStatus::Running);
                }
            });
            self.tell("working".into(), true);
        }
        let works = matches!(
            event,
            Event::Text(_) | Event::Delta(_) | Event::Tool { .. } | Event::AgentTool { .. }
        );
        if self.done && works {
            // An instruction came too late for the last turn and gets its own.
            self.done = false;
            self.answered = true;
            self.earlier.push_str(std::mem::take(&mut self.text).trim());
            self.earlier.push_str("\n\n");
        }
        let declined = matches!(event, Event::Declined(_));
        match event {
            Event::Session(session) if !session.is_empty() => {
                manager.update(id, |run| run.provider_session = Some(session));
            }
            Event::Served(model) if !model.is_empty() => {
                let model = scrub::redact(&model).into_owned();
                manager.update(id, |run| {
                    if run.served_model.as_ref().is_some_and(|old| old != &model) {
                        run.context_input = None;
                        run.context_window = None;
                    }
                    run.served_model = Some(model);
                });
            }
            Event::Session(_) | Event::Served(_) => {}
            Event::ContextInput(tokens) => {
                manager.update(id, |run| run.context_input = Some(tokens));
            }
            Event::ContextWindow(model, size) => {
                manager.update(id, |run| {
                    if run.served_model.as_ref() == Some(&model) {
                        run.context_window = Some(size);
                    }
                });
            }
            Event::Thinking => self.tell("thinking".into(), false),
            Event::Received(wire) | Event::Declined(wire) => {
                manager.update(id, |run| {
                    let told = run.instructions.iter_mut();
                    let mut told = told.filter(|t| wire_id(id, &t.key) == wire);
                    if let Some(told) = told.next().filter(|t| t.delivery == Delivery::Sent) {
                        told.delivery = if declined {
                            Delivery::Rejected
                        } else {
                            Delivery::Acknowledged
                        };
                    }
                });
            }
            Event::Text(text) => {
                let text = scrub::redact(&text).into_owned();
                if !text.trim().is_empty() {
                    // A later answer means an earlier error was retried.
                    self.error = None;
                    self.log.line(&text);
                    self.tell(scrub::head(text.trim(), 120).replace('\n', " "), true);
                    self.text = text;
                }
            }
            Event::Delta(delta) => {
                self.delta.push_str(&delta);
                while let Some(end) = self.delta.find('\n') {
                    let line: String = self.delta.drain(..=end).collect();
                    self.log.line(line.trim_end());
                    self.text.push_str(&line);
                }
                self.tell("writing".into(), false);
            }
            Event::Tool {
                name,
                detail,
                failed,
            } => self.tool(&name, &detail, failed),
            Event::AgentTool {
                key,
                launch,
                name,
                detail,
            } => {
                // Only a matching launch proves this was a subagent, not another nested tool.
                let number = self.agent_keys.iter().position(|k| k == &key).or_else(|| {
                    if !launch || self.agent_keys.len() >= 64 {
                        return None;
                    }
                    self.agent_keys.push(key);
                    Some(self.agent_keys.len() - 1)
                });
                if let Some(i) = number {
                    self.tool(&format!("agent#{}/{name}", i + 1), &detail, false);
                } else {
                    self.tool(&name, &detail, false);
                }
            }
            Event::StepUsage(index, usage) => {
                // AGY streams only the new steps, even on --conversation.
                // Terminal updates are ordered and may be repeated.
                if index.is_some() && index > self.last_step {
                    self.last_step = index;
                    self.missing_step |= !usage.has_tokens();
                    Usage::record(&mut self.usage, usage);
                } else if index.is_none() || index < self.last_step {
                    self.missing_step = true;
                }
            }
            Event::Usage(usage) if self.call.login.kind == Kind::Agy => {
                // Result totals include previous turns. They can cover this
                // whole process only when it started a new conversation.
                if self.call.resume.is_none() {
                    self.missing_step &=
                        !usage.has_tokens() || usage.input_incomplete || usage.output_incomplete;
                    self.usage = Some(crate::usage::request::reported(usage, self.usage.take()));
                }
            }
            Event::Usage(usage) => Usage::record(&mut self.usage, usage),
            Event::Resets(at) => self.resets_at = Some(at),
            Event::Overage => {
                self.overage = true;
                return manager.cfg.billing.allow_credit_overage;
            }
            Event::Done(text) => {
                self.done = true;
                manager.feed(id, None);
                self.flush();
                if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
                    self.text = text;
                }
            }
            Event::Error(failure) => {
                manager.feed(id, None);
                self.log.line(&format!("! {failure}"));
                self.error = Some(failure);
            }
        }
        true
    }

    fn tool(&mut self, name: &str, detail: &str, failed: bool) {
        let mark = if failed { "✗" } else { "→" };
        let line = scrub::redact(&format!("{mark} {name} {detail}")).into_owned();
        self.log.line(&line);
        let run = self
            .manager
            .record_update(self.call.id, self.call.req.cli_chat, |run| {
                run.tools += 1;
                run.activity = Some(line);
            });
        if let (Some(tx), Some(run)) = (&self.manager.notices, run) {
            self.told = Some(Instant::now());
            let _ = tx.try_send(Notice::progress(&run));
        }
    }

    /// Progress is a hint: throttled, and dropped when the client is behind.
    fn tell(&mut self, activity: String, always: bool) {
        let due = always
            || self
                .told
                .is_none_or(|t| t.elapsed() > Duration::from_millis(250));
        let tx = self.manager.notices.as_ref().filter(|_| due);
        // Most deltas change nothing and tell nobody. `update` would still
        // copy the whole record for each of them.
        if tx.is_none()
            && lock(&self.manager.live)
                .get(self.call.id)
                .is_some_and(|live| live.run.activity.as_ref() == Some(&activity))
        {
            return;
        }
        let run = self
            .manager
            .update(self.call.id, |run| run.activity = Some(activity));
        if let (Some(tx), Some(run)) = (tx, run) {
            self.told = Some(Instant::now());
            let _ = tx.try_send(Notice::progress(&run));
        }
    }

    /// The last streamed line may come without its line break.
    fn flush(&mut self) {
        let rest = std::mem::take(&mut self.delta);
        if !rest.is_empty() {
            self.log.line(&rest);
            self.text.push_str(&rest);
        }
    }

    fn finish(&mut self) -> String {
        self.flush();
        let whole = std::mem::take(&mut self.earlier) + self.text.trim();
        scrub::redact(whole.trim()).into_owned()
    }

    /// A later turn that dies does not take back the answer of a finished one.
    /// Only a timeout or a crash counts; a stop for money or an error the CLI
    /// reported stays a failure. So does a turn that could change files: the patch
    /// holds what it had done by then, which the answer before it does not tell.
    fn outcome(&mut self, exit: &process::Exit, text: &str, limit: u64) -> Result<()> {
        let kept = (self.done || self.answered && self.call.req.mode() != Mode::Write)
            && !text.is_empty()
            && self.error.is_none()
            && !self.overage;
        match self.check(exit, text, limit) {
            Err(e)
                if kept
                    && matches!(e.kind, FailureKind::Timeout | FailureKind::ProviderCrashed) =>
            {
                let note =
                    format!("a later instruction failed ({e}); the answer before it is kept");
                self.manager
                    .update(self.call.id, |run| run.route.push(note));
                Ok(())
            }
            Err(mut e) if e.kind == FailureKind::QuotaExhausted => {
                e.resets_at = e.resets_at.or(self.resets_at);
                Err(e)
            }
            other => other,
        }
    }

    fn check(&mut self, exit: &process::Exit, text: &str, limit: u64) -> Result<()> {
        let fail = |kind, message: String| Err(Failure::new(kind, message));
        if exit.dropped_lines > 0 {
            self.log
                .line(&format!("! {} oversized lines dropped", exit.dropped_lines));
        }
        let code = match exit.end {
            End::Cancelled => return fail(FailureKind::Cancelled, "cancelled on request".into()),
            End::TimedOut => {
                return fail(FailureKind::Timeout, format!("no result within {limit} s"));
            }
            End::Stopped if self.overage => {
                return fail(
                    FailureKind::QuotaExhausted,
                    "stopped: the account began to spend beyond its plan".into(),
                );
            }
            End::Stopped => return fail(FailureKind::Unknown, "stopped".into()),
            End::Exited(code) => code,
        };
        if self.manager.store.cancel_requested(self.call.id) {
            return fail(
                FailureKind::Cancelled,
                "cancelled from another session".into(),
            );
        }
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        if code != 0 {
            return Err(classify(&exit.stderr, code));
        }
        match (self.done, self.events, text.is_empty()) {
            (true, _, false) => Ok(()),
            (true, _, true) => fail(
                FailureKind::MalformedOutput,
                "finished without an answer".into(),
            ),
            (false, 0, _) => fail(
                FailureKind::MalformedOutput,
                "no readable events in the output".into(),
            ),
            (false, ..) => fail(
                FailureKind::ProviderCrashed,
                "ended before its final event".into(),
            ),
        }
    }
}

const SEVERITIES: [&str; 4] = ["critical", "high", "medium", "low"];

impl RunRecord {
    /// The initial model-facing view only. Keep all prose and the most severe
    /// occurrence of each distinct claim, with at most three lower-priority
    /// details. Machine checks, status and required failures are independent
    /// fields. Never shorten a partial report or a failed run further.
    pub(crate) fn focused_report(&self) -> Option<(String, usize)> {
        use crate::types::Action;
        if !matches!(self.action, Action::Ask | Action::Review)
            || self.status != RunStatus::Succeeded
            || self.findings.len() < 4
            || self.summary.contains("bytes omitted; read the full result")
        {
            return None;
        }
        let lines: Vec<_> = self.summary.lines().collect();
        let mut claims = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            if let Some(c) = FINDING.captures(line) {
                let rank = SEVERITIES
                    .iter()
                    .position(|s| s.eq_ignore_ascii_case(&c[1]))?;
                claims.push((rank, index, c.get(2)?.as_str().trim()));
            }
        }
        claims.sort_unstable_by_key(|&(rank, index, _)| (rank, index));
        let mut seen = std::collections::HashSet::new();
        let mut detail = 0;
        let mut hidden = std::collections::HashSet::new();
        for (rank, index, claim) in claims {
            if !seen.insert(claim) || (rank >= 2 && detail >= 3) {
                hidden.insert(index);
            } else if rank >= 2 {
                detail += 1;
            }
        }
        if hidden.is_empty() {
            return None;
        }
        let compact = lines
            .into_iter()
            .enumerate()
            .filter_map(|(i, line)| (!hidden.contains(&i)).then_some(line))
            .collect::<Vec<_>>()
            .join("\n");
        (self.summary.len() > compact.len() + 72).then_some((compact, hidden.len()))
    }
}

static FINDING: LazyLock<Regex> = LazyLock::new(|| {
    // Brackets or a list marker; plain prose may start with "High" too.
    Regex::new(
        r"(?i)^\s*(?:(?:[-*]|\d+[.)])\s+[*`]*\[?|[*`]*\[)(critical|high|medium|low)\]?[*`]*[:\s]+([^:\s].*)$",
    )
        .expect("static pattern")
});

// A list marker or bold label must not hide an explicit blocker.
fn report_label(line: &str) -> Option<(&str, &str)> {
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line)
        .trim_start();
    let (label, value) = line.split_once(':')?;
    let (label, value) = match label.strip_prefix("**") {
        Some(bold) => (
            bold.strip_suffix("**").unwrap_or(bold),
            value.strip_prefix("**").unwrap_or(value),
        ),
        None => (label, value),
    };
    Some((label, value.strip_prefix(' ')?))
}

/// Optional labels work across plain-text and streamed CLI replies. Keep
/// each list bounded independently. Only the final line can open a question.
fn notes(id: &str, text: &str) -> Option<crate::types::WorkerNotes> {
    use crate::types::{WorkerNotes, WorkerQuestion};
    let mut notes = WorkerNotes::default();
    for line in text.lines().map(str::trim) {
        let Some((label, value)) = report_label(line) else {
            continue;
        };
        let items = match label {
            "Check" => &mut notes.reported_checks,
            "Unresolved" => &mut notes.unresolved,
            "Limit" => &mut notes.limitations,
            "Next" => &mut notes.suggested_next_steps,
            _ => continue,
        };
        if items.len() < 4 {
            items.push(scrub::head(value, 256).to_owned());
        }
    }
    let last = text.trim().lines().next_back().unwrap_or_default().trim();
    if let Some((kind, question)) = report_label(last)
        && matches!(kind, "Question (technical)" | "Question (user)")
        && (1..=512).contains(&question.trim().len())
    {
        notes.question = Some(WorkerQuestion {
            id: format!("{id}-q1"),
            text: question.trim().into(),
            needs_user: kind == "Question (user)",
            answered_by: None,
            answer_key: None,
        });
    }
    (notes != WorkerNotes::default()).then_some(notes)
}

/// Derives the short fields from the report. The full text stays available.
fn describe(run: &mut RunRecord, text: &str) {
    run.notes = notes(&run.id, text);
    run.summary = if text.len() <= MAX_SUMMARY {
        text.into()
    } else {
        // Conclusions sit at either end, so keep both.
        let (head, tail) = (scrub::head(text, 4000), scrub::tail(text, 1500));
        let cut = text.len() - head.len() - tail.len();
        format!("{head}\n[… {cut} bytes omitted; read the full result …]\n{tail}")
    };
    // Never let a dangling severity consume a separate check or limitation.
    // Keep only borrowed candidates until the worst 50 are known, stable on ties.
    const MOST: usize = 50;
    let mut by_rank = SEVERITIES.map(|_| Vec::new());
    for c in text.lines().filter_map(|line| FINDING.captures(line)) {
        if let Some(rank) = SEVERITIES
            .iter()
            .position(|s| s.eq_ignore_ascii_case(&c[1]))
            && by_rank[rank].len() < MOST
            && let Some(claim) = c.get(2)
        {
            by_rank[rank].push(claim.as_str().trim());
        }
    }
    run.findings = SEVERITIES
        .into_iter()
        .zip(by_rank)
        .flat_map(|(severity, claims)| {
            claims.into_iter().map(move |text| Finding {
                severity: severity.into(),
                text: text.into(),
            })
        })
        .take(MOST)
        .collect();
}
