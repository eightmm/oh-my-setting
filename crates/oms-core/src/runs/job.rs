//! Shell commands in the background. A job is a run without a provider: it shows
//! up, is cancelled, recovered and pruned like one, but takes no worker's place,
//! works in its directory itself, and may be repeated as often as one likes.
use super::{Live, MAX_TASK, Manager, Notice, Writer, lock};
use crate::digest;
use crate::process::{End, Spec};
use crate::store::{Store, Transcript};
use crate::types::{
    Action, Failure, FailureKind, Instruction, JobRequest, Result, RunRecord, RunRequest,
    RunStatus, WorkspaceObservation, WorkspacePoint,
};
use crate::{history, process, scrub, workspace};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Commands at once; more is a mistake in a loop, not parallel work.
const MAX_JOBS: usize = 16;
const HARD_LIMIT: u64 = 7 * 24 * 3600;
/// What goes into the conversation by itself, and what a reader gets on request.
const SUMMARY: usize = 2500;
const REPORT: usize = 20_000;
/// More of one line is cut. Nobody reads it, and a log is made of lines.
const MAX_LINE: usize = 256 * 1024;
/// Preserve the old whole-log digest through the former limit plus markers.
const WHOLE: u64 = SAMPLE_HEAD + SAMPLE_TAIL + 1024;
/// What is read of a larger one.
const SAMPLE_HEAD: u64 = 3 * 1024 * 1024;
const SAMPLE_TAIL: u64 = 1024 * 1024;

/// A command without the steps that only prepare for it, such as `set -e; cd DIR &&`:
/// they are alike in many commands and would fill its name. What is not plainly such a
/// step stays, and so does a command that is nothing else.
fn subject(command: &str) -> &str {
    let mut rest = command.trim();
    while let Some((step, after)) = step(rest) {
        let first = step.split_whitespace().next().unwrap_or_default();
        let assigns = first.split_once('=').is_some_and(|(name, _)| {
            !name.is_empty() && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        });
        let only = assigns && step.trim() == first;
        if !only && !matches!(first, "cd" | "set" | "export" | "unset" | "umask" | "") {
            break;
        }
        rest = after.trim_start();
        while let Some(more) = rest.strip_prefix("\\\n") {
            rest = more.trim_start();
        }
    }
    if rest.is_empty() {
        command.trim()
    } else {
        rest
    }
}

/// The first step of a shell command and what follows it; `None` when it is the last
/// or more than words and quotes.
fn step(text: &str) -> Option<(&str, &str)> {
    let mut quote = None;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|(_, c)| *c);
        match (quote, c) {
            (Some('\''), c) if c != '\'' => {}
            (_, '`' | '\\') => return None,
            (_, '$') if next == Some('(') => return None,
            (None, '$') if next == Some('{') => return None,
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, ';' | '\n') => return Some((&text[..at], &text[at + 1..])),
            (None, '&') if next == Some('&') => return Some((&text[..at], &text[at + 2..])),
            (None, '&' | '|' | '(' | '<' | '>' | '#') => return None,
            _ => {}
        }
    }
    None
}

impl Manager {
    pub fn start_job(self: &Arc<Self>, mut job: JobRequest) -> Result<RunRecord> {
        if job.command.trim().is_empty() || job.command.len() > MAX_TASK {
            return Err(Failure::invalid(format!(
                "command must be 1 to {MAX_TASK} bytes"
            )));
        }
        let cwd = std::fs::canonicalize(&job.cwd)
            .ok()
            .filter(|p| p.is_dir())
            .ok_or_else(|| Failure::invalid(format!("not a directory: {}", job.cwd)))?;
        let shell = job.shell.clone().unwrap_or_else(|| "/bin/bash".into());
        if !Path::new(&shell).is_file() {
            return Err(Failure::invalid(format!("no such shell: {shell}")));
        }
        let mut automatic = if let Some(expected) = &job.goal_check {
            let guard = self.store.hold("goals.lock", "is updating a goal")?;
            let goal = crate::goal::automatic(self, &job, &cwd, expected)?;
            if let Some(id) = &goal.check_run {
                let run = crate::goal::receipt(
                    self,
                    job.session.as_deref().expect("checked session"),
                    &goal,
                    id,
                )?;
                if run.status.is_live() {
                    return Err(Failure::invalid(format!(
                        "the goal check is already running as {id}"
                    )));
                }
                return Ok(run);
            }
            let now = crate::now();
            if goal.deadline.is_some_and(|d| d <= now)
                || goal.turns >= goal.max_turns
                || goal.max_tokens.is_some_and(|n| goal.tokens >= n)
            {
                return Err(Failure::invalid("no budget left to start the goal check"));
            }
            let left = goal.deadline.map_or(HARD_LIMIT, |d| d.abs_diff(now));
            job.timeout_secs = Some(
                job.timeout_secs
                    .unwrap_or(HARD_LIMIT)
                    .min(goal.check_secs)
                    .min(left),
            );
            Some((guard, goal))
        } else {
            None
        };
        let observation = crate::goal::for_job(self, &job, &cwd)
            .or_else(|| job.record_workspace.then(WorkspaceObservation::default));
        let record = observation.is_some();
        let (cancel, cancelled) = watch::channel(false);
        let (finished, done) = watch::channel(false);
        let run = {
            let mut live = lock(&self.live);
            let jobs = live
                .values()
                .filter(|l| l.run.action == Action::Job && l.run.status.is_live());
            if jobs.count() >= MAX_JOBS {
                return Err(Failure::new(
                    FailureKind::LimitReached,
                    format!("{MAX_JOBS} background commands already run; cancel one or wait"),
                ));
            }
            let mut run = self.record(
                &live,
                &RunRequest {
                    requirements: Default::default(),
                    action: Action::Job,
                    task: job.command.clone(),
                    cwd: cwd.display().to_string(),
                    provider: None,
                    model: None,
                    effort: None,
                    profile: None,
                    mode: None,
                    timeout_secs: None,
                    continue_run: None,
                    base: None,
                    verify: None,
                    accounts: Vec::new(),
                    main_provider: None,
                    of: None,
                    paid: None,
                    standing: None,
                    session: job.session.clone(),
                },
            )?;
            run.name = job.name.as_deref().map(|name| {
                let name = scrub::redact(scrub::head(name, MAX_TASK));
                let line = subject(&name).lines().next().unwrap_or_default();
                scrub::middle(line, 80).into_owned()
            });
            run.enter(RunStatus::Running);
            run.workspace_observation = observation;
            run.started_at = Some(run.created_at);
            if let Some((_, goal)) = automatic.as_mut() {
                crate::goal::reserve(
                    self,
                    job.session.as_deref().expect("checked session"),
                    goal,
                    &run.id,
                )?;
            }
            live.insert(
                run.id.clone(),
                Live {
                    run: run.clone(),
                    // Never equal to another: the same command may run again.
                    key: run.id.clone(),
                    timeout_and_diff: (None, None),
                    claim: None,
                    cancel,
                    done,
                    input: None,
                    added: Vec::new(),
                    standing: None,
                    withdrawn: None,
                    from: None,
                    logged: None,
                    writer: Writer::opened(&run),
                },
            );
            run
        };
        let mut run = run;
        if let Err(e) = self.open_log(&mut run) {
            lock(&self.live).remove(&run.id);
            return Err(e);
        }
        drop(automatic);
        let (me, id) = (self.clone(), run.id.clone());
        let began = run.clone();
        tokio::spawn(async move {
            if let Some(tx) = &me.notices {
                let run = Box::new(began);
                let _ = tx.send(Notice::Started { run }).await;
            }
            // Ours replaces the one of a run that Pi itself may work in.
            job.env.insert(process::RUN_ENV.into(), id.clone());
            job.env.insert(process::OLD_RUN_ENV.into(), id.clone());
            if record {
                let environment = crate::verify::environment(&job.command, &cwd, &job.env).await;
                let before = me.observe_workspace(&cwd, true).await;
                me.update(&id, |run| {
                    if let Some(observation) = &mut run.workspace_observation {
                        observation.before = before;
                        observation.machine = Some(crate::verify::machine());
                        observation.environment = environment;
                    }
                });
                let _ = me.save_live(&id);
            }
            let mut log_error = None;
            let outcome = me
                .supervise(&id, job, shell, cwd.clone(), cancelled, &mut log_error)
                .await;
            let mut run = me.update(&id, |_| {}).expect("live until it is settled");
            run.child = None;
            let (code, failure) = match outcome {
                Ok(code) => (Some(code), None),
                Err((code, failure)) => (code, Some(failure)),
            };
            run.exit_code = code;
            if let Some(observation) = &mut run.workspace_observation {
                observation.after = me.observe_workspace(&cwd, false).await;
            }
            let status = match failure.as_ref().map(|f| f.kind) {
                None => RunStatus::Succeeded,
                Some(FailureKind::Cancelled) => RunStatus::Cancelled,
                Some(FailureKind::Timeout) => RunStatus::TimedOut,
                Some(_) => RunStatus::Failed,
            };
            // A long log, and the earlier runs a failure is compared with, take a moment
            // to read; others are served meanwhile.
            let (core, before) = (me.clone(), run.clone());
            let why = failure.as_ref().map(|f| f.message.clone());
            let work = move || {
                core.conclude(&mut run, log_error);
                run.failure_cause = crate::verify::judge(&core.store, &run, status, why);
                run
            };
            let run = tokio::task::spawn_blocking(work).await.unwrap_or(before);
            let run = me.ended(run, status, failure);
            me.settle(run, finished).await;
        });
        Ok(run)
    }

    pub(crate) async fn compare_job_workspace(&self, run: &RunRecord) -> &'static str {
        let Some(observation) = &run.workspace_observation else {
            return "not_recorded";
        };
        let (Some(before), Some(after)) = (&observation.before, &observation.after) else {
            return "unknown";
        };
        if before.changed(after) {
            return "changed_during";
        }
        if before.index.is_none() || after.index.is_none() {
            return "unknown";
        }
        match self.observe_workspace(Path::new(&run.cwd), false).await {
            Some(now) if now.changed(after) => "changed_since",
            Some(now) if now.index.is_some() => "matches_snapshot",
            _ => "unknown",
        }
    }

    /// `before` also asks whether the commit is all there is: what a later failure is
    /// compared with.
    pub(crate) async fn observe_workspace(
        &self,
        cwd: &Path,
        before: bool,
    ) -> Option<WorkspacePoint> {
        tokio::time::timeout(
            Duration::from_secs(10),
            Self::observe_point(&self.store, cwd, before),
        )
        .await
        .ok()?
    }

    pub(crate) async fn observe_point(
        store: &Store,
        cwd: &Path,
        before: bool,
    ) -> Option<WorkspacePoint> {
        // Reuse the turn-history rules and temporary index, without changing
        // the real index or consuming the turn-history start cache.
        let seen = tokio::time::timeout(Duration::from_secs(5), history::observe(store, cwd))
            .await
            .ok()?
            .ok()?;
        let Some(tree) = seen.tree else {
            return workspace::directory_point(cwd).await;
        };
        // The same files may have been staged (or unstaged) without a byte on
        // disk changing. Hash the stage listing, never write to the real index.
        let index = if seen.incomplete {
            None
        } else {
            let rows = workspace::git(
                cwd,
                &["ls-files", "--stage", "--full-name", "--", ":/"],
                &[],
            )
            .await
            .ok()?;
            let hash =
                workspace::git_with(cwd, &["hash-object", "--stdin"], &[], rows.into_bytes())
                    .await
                    .ok()?;
            Some(hash.trim().to_owned())
        };
        // A check can depend on the branch even at the same commit. Ask
        // for both in one process; detached checkouts report literal HEAD.
        let refs = workspace::git(
            cwd,
            &[
                "rev-parse",
                "--revs-only",
                "HEAD",
                "--symbolic-full-name",
                "HEAD",
            ],
            &[],
        )
        .await
        .ok()?;
        let (head, branch) = if refs.is_empty() {
            // No commit yet: rev-parse has no object to name.
            let name = workspace::git(cwd, &["symbolic-ref", "HEAD"], &[])
                .await
                .ok()?;
            (None, name.trim_end_matches('\n').to_owned())
        } else {
            let (oid, name) = refs.trim_end_matches('\n').split_once('\n')?;
            (Some(oid.to_owned()), name.to_owned())
        };
        if branch.contains(['\n', '\u{fffd}']) || !(branch == "HEAD" || branch.starts_with("refs/"))
        {
            return None;
        }
        // Only ignored files may differ: a new file is as much a change as an edit.
        let mut clean = false;
        if before && head.is_some() {
            let status = workspace::git(cwd, &["status", "--porcelain", "-uall"], &[]);
            let status = tokio::time::timeout(Duration::from_secs(5), status).await;
            clean = matches!(status, Ok(Ok(s)) if s.trim().is_empty());
        }
        Some(WorkspacePoint {
            tree,
            omitted: seen.left_out.len(),
            index,
            branch: Some(Instruction::digest(&branch)),
            head,
            clean,
        })
    }

    async fn supervise(
        &self,
        id: &str,
        job: JobRequest,
        shell: String,
        cwd: std::path::PathBuf,
        cancelled: watch::Receiver<bool>,
        log_error: &mut Option<io::Error>,
    ) -> std::result::Result<i32, (Option<i32>, Failure)> {
        let limit = job.timeout_secs.unwrap_or(HARD_LIMIT).clamp(1, HARD_LIMIT);
        let boxed = match job.sandbox {
            true => {
                let top = workspace::root(&cwd).await.unwrap_or_else(|| cwd.clone());
                Some(self.boundary(&top, &cwd, &job.command).await)
            }
            false => None,
        };
        // Snapshotting or preparing the sandbox may have taken seconds. The
        // user could have stopped the goal in another client meanwhile.
        let limit = if let Some(expected) = &job.goal_check {
            let goal = crate::goal::automatic(self, &job, &cwd, expected).map_err(|e| {
                // Consent was withdrawn during preparation, not a failing test.
                (None, Failure::new(FailureKind::Cancelled, e.message))
            })?;
            let now = crate::now();
            if goal.check_run.as_deref() != Some(id) || goal.deadline.is_some_and(|at| at <= now) {
                return Err((
                    None,
                    Failure::new(FailureKind::Cancelled, "the goal check is no longer due"),
                ));
            }
            goal.deadline
                .map_or(limit, |at| limit.min(at.abs_diff(now)))
        } else {
            limit
        };
        let spec = Spec {
            program: shell.into(),
            args: vec!["-c".into(), job.command.into()],
            // The user's own command, not a worker: nothing is held back.
            env: job.env.into_iter().collect(),
            merged: true,
            cwd,
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: Duration::from_secs(limit),
        };
        let spec = match boxed {
            Some(Ok(boxed)) => Spec {
                timeout: spec.timeout,
                ..boxed
            },
            // Asked for, so not run without it.
            Some(Err(why)) => {
                let text = format!(
                    "the OMS sandbox is unavailable: {why}; install bubblewrap or set [goal] \
                     check_sandbox = false"
                );
                return Err((None, Failure::new(FailureKind::PermissionDenied, text)));
            }
            None => spec,
        };
        let mut out = Output {
            manager: self,
            id,
            log: self
                .store
                .open_log(id, self.cfg.limits.job_head_mib)
                .map_err(|e| (None, e))?,
            line: Vec::new(),
            cut: 0,
            redrawn: false,
            last: None,
            told: None,
        };
        if *cancelled.borrow() || self.store.cancel_requested(id) {
            return Err((
                None,
                Failure::new(FailureKind::Cancelled, "cancelled before launch"),
            ));
        }
        let exit = process::stream(
            spec,
            None,
            cancelled,
            |child| {
                self.update(id, |run| run.child = Some(child.clone()));
                let _ = self.save_live(id);
                // As for workers: one of us and a canceller always sees the other.
                if self.store.cancel_requested(id) {
                    process::stop_orphan(Some(&child), id);
                }
            },
            |bytes| {
                out.push(bytes);
                true
            },
        );
        let exit = exit.await.map_err(|e| (None, e))?;
        if !out.line.is_empty() {
            out.emit();
        }
        out.log.flush();
        *log_error = out.log.write_error;
        let fail = |code, kind, text: String| Err((code, Failure::new(kind, text)));
        match exit.end {
            End::Cancelled | End::Stopped => {
                fail(None, FailureKind::Cancelled, "cancelled on request".into())
            }
            End::TimedOut => fail(
                None,
                FailureKind::Timeout,
                format!("stopped after {limit} s"),
            ),
            End::Exited(_) if self.store.cancel_requested(id) => fail(
                None,
                FailureKind::Cancelled,
                "cancelled from another session".into(),
            ),
            End::Exited(0) => Ok(0),
            End::Exited(code) => fail(
                Some(code),
                FailureKind::CommandFailed,
                format!("exit code {code}"),
            ),
        }
    }

    /// Closes the log of an ended job and says what is in it.
    pub(super) fn conclude(&self, run: &mut RunRecord, log_error: Option<io::Error>) {
        let (summary, report) = match self.store.seal(&run.id) {
            Ok(path) => {
                run.log = Some(path.display().to_string());
                digest_log(&path)
            }
            Err(e) => unread(&e),
        };
        let warn = |text: String, max: usize| match &log_error {
            Some(error) => {
                scrub::head(&format!("[incomplete command log: {error}]\n{text}"), max).to_owned()
            }
            None => text,
        };
        run.summary = warn(summary, SUMMARY);
        let _ = self.store.put(&run.id, "result.md", &warn(report, REPORT));
    }
}

/// The summary and the report of a sealed log.
fn digest_log(path: &Path) -> (String, String) {
    let (bytes, gap) = match sample(path) {
        Ok(sample) => sample,
        Err(e) => return unread(&e),
    };
    let text = String::from_utf8_lossy(&bytes);
    let output = digest::Output::new(&text);
    // Said up front: a summary may leave out the marker in the sample.
    let note = gap.map_or_else(String::new, |(from, to, size)| {
        format!(
            "[sample of a {size} byte log: transcript.txt bytes {from}..{to} were not read; \
             line numbers count the sample]\n"
        )
    });
    let say = |max: usize| format!("{note}{}", output.summary(max - note.len()));
    (say(SUMMARY), say(REPORT))
}

fn unread(error: &dyn std::fmt::Display) -> (String, String) {
    let text = format!("[the log of this command could not be read: {error}]");
    (text.clone(), text)
}

/// What a sample lacks: the bytes `from..to` of a file of this size.
type Gap = (u64, u64, u64);

/// The whole log, or whole lines of its start and end around a marker.
fn sample(path: &Path) -> io::Result<(Vec<u8>, Option<Gap>)> {
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    if size <= WHOLE {
        file.take(WHOLE).read_to_end(&mut bytes)?;
        return Ok((bytes, None));
    }
    (&mut file).take(SAMPLE_HEAD).read_to_end(&mut bytes)?;
    let end = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |at| at + 1);
    bytes.truncate(end);
    // One byte more, to see whether the window begins a line.
    let window = size - SAMPLE_TAIL - 1;
    file.seek(SeekFrom::Start(window))?;
    let mut tail = Vec::new();
    file.take(SAMPLE_TAIL + 1).read_to_end(&mut tail)?;
    let inner = &tail[..tail.len().saturating_sub(1)];
    let (start, partial) = match inner.iter().position(|b| *b == b'\n') {
        Some(at) => (at + 1, false),
        // The last line alone is longer: its end is better than nothing.
        None => {
            let inside = |b: &&u8| **b & 0xc0 == 0x80;
            let skip = tail.iter().skip(1).take(3).take_while(inside).count();
            ((1 + skip).min(tail.len()), true)
        }
    };
    let (from, to) = (end as u64, window + start as u64);
    let cut = if partial {
        "; the line below lacks its start"
    } else {
        ""
    };
    let marker = format!(
        "[… not the original: bytes {from}..{to} of the {size} byte log are not in this sample{cut} …]\n"
    );
    bytes.extend_from_slice(marker.as_bytes());
    bytes.extend_from_slice(&tail[start..]);
    Ok((bytes, Some((from, to, size))))
}

/// Turns the bytes of a command into log lines.
struct Output<'a> {
    manager: &'a Manager,
    id: &'a str,
    log: Transcript,
    line: Vec<u8>,
    /// Bytes of this line beyond the limit.
    cut: usize,
    /// The line was drawn before, so it shows progress and not a piece of text.
    redrawn: bool,
    last: Option<String>,
    told: Option<Instant>,
}

impl Output<'_> {
    fn push(&mut self, mut bytes: &[u8]) {
        while let Some(end) = bytes.iter().position(|b| *b == b'\n') {
            self.extend(&bytes[..end]);
            self.emit();
            bytes = &bytes[end + 1..];
        }
        self.extend(bytes);
        self.log.flush();
        self.tell();
    }

    /// A carriage return starts the line again, unless the line ends there.
    fn extend(&mut self, mut bytes: &[u8]) {
        let Some(end) = bytes.iter().rposition(|b| *b != b'\r') else {
            if !bytes.is_empty() {
                self.line.push(b'\r');
            }
            return;
        };
        let start = bytes[..end].iter().rposition(|b| *b == b'\r');
        if start.is_some() || self.line.last() == Some(&b'\r') {
            self.line.clear();
            self.cut = 0;
            self.redrawn = true;
        }
        bytes = &bytes[start.map_or(0, |at| at + 1)..];
        let room = MAX_LINE.saturating_sub(self.line.len()).min(bytes.len());
        self.line.extend_from_slice(&bytes[..room]);
        self.cut += bytes.len() - room;
    }

    fn emit(&mut self) {
        let mut text = String::from_utf8_lossy(&self.line).into_owned();
        text.truncate(text.trim_end_matches('\r').len());
        if self.cut > 0 {
            text.push_str(&format!(" [… {} bytes of this line left out]", self.cut));
        }
        if let Some(line) = self.log.line(&text).filter(|l| !l.trim().is_empty()) {
            self.last = Some(line);
        }
        self.line.clear();
        (self.cut, self.redrawn) = (0, false);
    }

    /// The last line of output, as a hint that may be dropped.
    fn tell(&mut self) {
        if self
            .told
            .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        let text = if self.redrawn {
            scrub::redact(&String::from_utf8_lossy(&self.line)).into_owned()
        } else {
            match self.last.take() {
                Some(line) => line,
                None => return,
            }
        };
        let activity = scrub::head(text.trim(), 120).to_string();
        if activity.is_empty() {
            return;
        }
        self.told = Some(Instant::now());
        let run = self
            .manager
            .update(self.id, |run| run.activity = Some(activity.clone()));
        if let (Some(tx), Some(run)) = (&self.manager.notices, run) {
            let _ = tx.try_send(Notice::Progress {
                id: self.id.into(),
                activity,
                status: run.status,
                resume_at: None,
                seq: run.seq,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of these bytes, gone when `read` returns.
    fn with<T>(name: &str, bytes: &[u8], read: impl FnOnce(&Path) -> T) -> T {
        let path = std::env::temp_dir().join(format!("oms-v2-job-{name}-{}", std::process::id()));
        use std::io::Write;
        std::fs::File::create_new(&path)
            .unwrap()
            .write_all(bytes)
            .unwrap();
        let seen = read(&path);
        std::fs::remove_file(path).unwrap();
        seen
    }

    /// Numbered lines of 64 bytes.
    fn rows(bytes: u64) -> Vec<u8> {
        (0..bytes / 64)
            .flat_map(|n| format!("{n:>63}\n").into_bytes())
            .collect()
    }

    #[test]
    fn a_log_within_the_limit_is_read_byte_for_byte() {
        let mut log = vec![b'x'; WHOLE as usize];
        log[..4].copy_from_slice(b"a\n\xff\r");
        let (bytes, gap) = with("whole", &log, |path| sample(path).unwrap());
        assert!(bytes == log && gap.is_none());
        let short = b"first\nerror: no newline";
        let (summary, report) = with("short", short, digest_log);
        assert_eq!(summary.as_bytes(), short);
        assert_eq!(report, summary);
    }

    #[test]
    fn a_larger_log_keeps_whole_lines_of_both_ends_and_says_what_is_missing() {
        // Lines that do not fall on either cut, and a last one without an end.
        let mut log = b"start\n".to_vec();
        log.extend(rows(6 * 1024 * 1024));
        log.extend_from_slice(b"error: the last line");
        let (bytes, gap) = with("large", &log, |path| sample(path).unwrap());
        let (from, to, size) = gap.unwrap();
        assert_eq!(size, log.len() as u64);
        assert!(from <= SAMPLE_HEAD && from > SAMPLE_HEAD - 64);
        assert!(size - to <= SAMPLE_TAIL && size - to > SAMPLE_TAIL - 64);
        let (head, tail) = (&log[..from as usize], &log[to as usize..]);
        assert!(head.ends_with(b"\n") && log[to as usize - 1] == b'\n');
        assert!(bytes.starts_with(head) && bytes.ends_with(tail));
        let marker = std::str::from_utf8(&bytes[head.len()..bytes.len() - tail.len()]).unwrap();
        assert_eq!(marker.lines().count(), 1);
        assert!(marker.contains(&format!("bytes {from}..{to} of the {size} byte log")));
        assert!(!marker.contains("lacks its start"));
        let (summary, report) = with("large-said", &log, digest_log);
        for (text, max) in [(summary, SUMMARY), (report, REPORT)] {
            assert!(text.len() <= max, "{}", text.len());
            assert!(text.starts_with("[sample of a "), "{text}");
            assert!(text.contains(&format!("bytes {from}..{to} were not read")));
            assert!(text.ends_with("error: the last line"), "{text}");
        }
    }

    #[test]
    fn a_cut_on_a_line_boundary_loses_no_line() {
        let log = rows(6 * 1024 * 1024);
        let (_, gap) = with("aligned", &log, |path| sample(path).unwrap());
        let size = log.len() as u64;
        assert_eq!(gap, Some((SAMPLE_HEAD, size - SAMPLE_TAIL, size)));
    }

    #[test]
    fn a_line_longer_than_the_sample_keeps_its_end_and_is_marked() {
        let mut log = "é".repeat(3 * 1024 * 1024).into_bytes();
        log.extend_from_slice(b"END\n");
        let (bytes, gap) = with("line", &log, |path| sample(path).unwrap());
        let (from, to, size) = gap.unwrap();
        assert_eq!(from, 0);
        assert!(size - to <= SAMPLE_TAIL);
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(text.contains("lacks its start …]\né"), "cut a character");
        assert!(text.ends_with("éEND\n"));
    }

    #[test]
    fn a_log_that_cannot_be_read_is_said_so() {
        for path in [std::env::temp_dir(), "/nonexistent/oms-log".into()] {
            let (summary, report) = digest_log(&path);
            assert!(summary.contains("could not be read"), "{summary}");
            assert_eq!(summary, report);
        }
    }
}
