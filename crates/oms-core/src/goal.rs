//! A goal of one Pi session: work that goes on across turns until it is met. The
//! main model starts one when the user asks for such work; the core keeps it, so
//! that it outlives /reload and moves with a handoff, and holds it to fixed rules.
//! It is met by its check, which the core verifies itself: a run of the very command
//! the user approved that exited 0, or the passed CI of the commit as the core reads
//! it. Or by criteria the model ticks, each verified the same way by a run of its own
//! command; a criterion it only claims does not count. These rules stop an overeager
//! model, not one that can write to the state folder.
use crate::{
    billing, github,
    provider::{self, ModelInfo},
    runs::{Manager, PARK_LIMIT},
    scrub,
    types::{
        Action, Failure, Instruction, JobRequest, Result, RunRecord, RunStatus,
        WorkspaceObservation, WorkspacePoint,
    },
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Turns when none are named, and the most a goal gets.
pub const TURNS: u32 = 20;
const MAX_TURNS: u32 = 50;
/// Continuations in a row without a tool call that stop a goal.
const IDLE: u32 = 3;
/// Failed checks in a row, all ending the same way, that stop a goal.
const SAME_FAILS: u32 = 6;
const CHECKS: usize = 10;
const MAX_TEXT: usize = 4000;
/// The least a usage limit pauses a goal, by how many limits in a row met it.
const BACKOFF: [i64; 4] = [60, 300, 900, 3600];
/// A goal file nobody touched for this long belongs to a session that is gone.
const STALE: Duration = Duration::from_secs(30 * 86400);
/// An active goal touched within this long is one a new session should hear of.
const RECENT: Duration = Duration::from_secs(86400);
/// The session a handoff came from left its paused or stopped goal behind.
const BEHIND: &str = "goal-behind";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Active,
    Paused,
    Met,
    Stopped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    #[default]
    Unverified,
    Valid,
    Stale,
    Inconclusive,
    Failed,
}

impl Verification {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Valid => "the checked workspace still matches",
            Self::Stale => "workspace or HEAD differs from the checked revision",
            Self::Inconclusive => "workspace changed during the check or was not fully observed",
            Self::Failed => "the check did not succeed",
            Self::Unverified => "no matching completed check",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub text: String,
    /// The command whose run verifies it; without one it can only be claimed.
    pub command: Option<String>,
    /// An existing worker this command must check, not optional advice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    pub done: bool,
    pub evidence: Option<String>,
    /// The evidence is a run of `command` in the session, begun after the goal was
    /// set, that exited 0; otherwise it is only claimed.
    pub verified: bool,
    #[serde(default)]
    pub run: Option<String>,
    #[serde(default)]
    pub verification: Verification,
}

impl Item {
    // A temporary failure to observe the current tree cannot prove the tick,
    // but the next observation can still check its accepted run. A known
    // mismatch, on the other hand, needs a new tick.
    fn recheckable(&self) -> bool {
        self.verified || (self.verification == Verification::Inconclusive && self.run.is_some())
    }
}

/// A check the caller ran after a turn.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Check {
    pub at: i64,
    pub said: String,
    pub passed: bool,
    #[serde(default)]
    pub verification: Verification,
    #[serde(default)]
    pub run: Option<String>,
}

/// An automatic check belongs to a specific turn, not just a session.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckTurn {
    pub id: String,
    pub turn: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Goal {
    /// Survives an explicit move, but not a replacement in the same second.
    #[serde(default)]
    pub id: String,
    pub objective: String,
    /// A command whose exit code 0 meets it.
    pub check: Option<String>,
    /// Reserved before spawning. A lost receipt is never permission to repeat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_run: Option<String>,
    /// Passed checks of the commit checked out meet it.
    pub ci: bool,
    /// Criteria the model ticks with evidence; all verified meets it.
    pub items: Vec<Item>,
    /// When the model is to stop and report instead.
    pub stop_when: Option<String>,
    pub cwd: String,
    pub state: State,
    /// Why it is paused or stopped.
    pub reason: Option<String>,
    /// A paused goal goes on at this time, when the plan that stopped it has reset.
    pub until: Option<i64>,
    pub turns: u32,
    pub max_turns: u32,
    pub tokens: u64,
    pub max_tokens: Option<u64>,
    pub deadline: Option<i64>,
    /// Agents of the session that may run at once.
    pub max_workers: Option<u32>,
    /// Continuations in a row that called no tool.
    pub idle: u32,
    /// Failed checks in a row that ended as the one before.
    pub same: u32,
    /// Usage limits in a row that paused it; each pauses it longer.
    #[serde(default)]
    pub limits: u32,
    /// What the shell of the session puts before every command, a line of its own.
    #[serde(default)]
    pub prefix: Option<String>,
    /// How long one run of the check may take (`limits.timeout_secs`), and never past
    /// the deadline.
    #[serde(default)]
    pub check_secs: u64,
    #[serde(default)]
    signature: String,
    /// The commit checked out when a CI goal was set: its checks alone are no new work.
    #[serde(default)]
    pub head: Option<String>,
    /// The last checks, oldest first.
    pub checks: Vec<Check>,
    pub progress: Option<String>,
    pub started_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Criterion {
    pub text: String,
    pub command: Option<String>,
    pub worker: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Start {
        cwd: String,
        objective: String,
        check: Option<String>,
        #[serde(default)]
        ci: bool,
        #[serde(default)]
        criteria: Vec<Criterion>,
        stop_when: Option<String>,
        turns: Option<u32>,
        tokens: Option<u64>,
        hours: Option<f64>,
        workers: Option<u32>,
        /// The user approved `check`, which runs after every turn, and the commands of
        /// the criteria.
        #[serde(default)]
        approved: bool,
        /// The user asked in a new message, so a paused or stopped goal may go.
        #[serde(default)]
        replace: bool,
        /// The user's shell prefix, which a run of a criterion's command carries.
        prefix: Option<String>,
    },
    /// `limit`: a plan ran out, so it goes on at `until`, or at the reset of the
    /// plan of `main_provider` as the core last read it.
    Pause {
        goal_id: Option<String>,
        turn: Option<u32>,
        reason: String,
        #[serde(default)]
        limit: bool,
        until: Option<i64>,
        main_provider: Option<String>,
    },
    /// `model`: the model asks, which only a plan's reset that has passed allows;
    /// other pauses are the user's to end.
    Resume {
        #[serde(default)]
        model: bool,
        /// A reset timer is not the user's permission to resume a different pause.
        goal_id: Option<String>,
        turn: Option<u32>,
    },
    /// Ends it, not met.
    Stop {
        goal_id: Option<String>,
        reason: String,
    },
    /// `model`: the model asks, which a paused or stopped goal refuses, and an active
    /// one unless `asked`: the user asked in a new message.
    Clear {
        goal_id: Option<String>,
        #[serde(default)]
        unreadable_only: bool,
        #[serde(default)]
        model: bool,
        #[serde(default)]
        asked: bool,
    },
    /// A handoff: the goal goes on in the session `to`. `goal_id` is the one the
    /// client saw before it began; older clients omit it.
    Move { to: String, goal_id: Option<String> },
    /// Progress in the model's words, and or a criterion, counted from 1, ticked
    /// with evidence; `run`, the id of a run of its command, verifies it.
    Update {
        goal_id: Option<String>,
        progress: Option<String>,
        item: Option<usize>,
        evidence: Option<String>,
        run: Option<String>,
    },
    /// A turn has ended: what it cost and what the caller's check said. `run`: the run
    /// of the check command, which the core verifies; CI it reads itself.
    Settle {
        /// The goal and turn the client checked. Older clients omit both.
        goal_id: Option<String>,
        turn: Option<u32>,
        tools: u32,
        tokens: u64,
        #[serde(default)]
        continued: bool,
        run: Option<String>,
        #[serde(default)]
        said: String,
        /// What makes two failed checks the same.
        #[serde(default)]
        signature: String,
    },
}

#[derive(Deserialize)]
pub struct Request {
    pub session: String,
    #[serde(flatten)]
    pub op: Op,
}

/// What the caller does after a turn.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Next {
    None,
    Continue,
    Met,
    /// A limit: the model reports what is left.
    Capped,
    Stopped,
}

fn goal_file(manager: &Manager, session: &str) -> std::path::PathBuf {
    manager
        .store
        .cache()
        .join(crate::cache::name("goal", &[session]))
}

/// The goal of `session`; an error if its file cannot be read.
pub fn get(manager: &Manager, session: &str) -> Result<Option<Goal>> {
    let bytes = match std::fs::read(goal_file(manager, session)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Failure::invalid(format!(
                "the goal of this session cannot be read: {e}"
            )));
        }
    };
    let mut goal: Goal = serde_json::from_slice(&bytes)
        .map_err(|e| Failure::invalid(format!("the goal of this session cannot be read: {e}")))?;
    if goal.check_secs == 0 {
        // Older records predate the per-goal timeout. Match Pi's default,
        // respecting a shorter configured limit.
        goal.check_secs = manager.cfg.limits.timeout_secs.min(1800);
    }
    if goal.id.is_empty() {
        goal.id = format!(
            "legacy-{}-{}",
            goal.started_at,
            Instruction::digest(session)
        );
    }
    Ok(Some(goal))
}

/// How many agents the active goal of `session` lets run at once, if it says.
pub fn workers(manager: &Manager, session: &str) -> Option<u32> {
    worker_budget(manager, session)
        .ok()
        .flatten()
        .map(|(_, max)| max)
}

/// Admission needs both the limit and its owner from one read. A handoff
/// moves a goal to a new session without giving it another set of places.
pub(crate) fn worker_budget(manager: &Manager, session: &str) -> Result<Option<(String, u32)>> {
    Ok(get(manager, session)?
        .filter(|goal| goal.state == State::Active)
        .and_then(|goal| goal.max_workers.map(|max| (goal.id, max))))
}

/// Whether another session has an active goal in `cwd`, touched within [`RECENT`].
pub fn elsewhere(manager: &Manager, session: &str, cwd: &str) -> bool {
    let (Ok(here), Ok(all)) = (
        std::fs::canonicalize(cwd),
        std::fs::read_dir(manager.store.cache()),
    ) else {
        return false;
    };
    let mine = crate::cache::name("goal", &[session]);
    all.filter_map(|e| e.ok()).any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("goal-") || name.len() != mine.len() || name == mine {
            return false;
        }
        entry.metadata().is_ok_and(|m| {
            m.is_file()
                && m.len() <= 1024 * 1024
                && m.modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|a| a < RECENT)
        }) && std::fs::read_to_string(entry.path())
            .ok()
            .and_then(|text| serde_json::from_str::<Goal>(&text).ok())
            .is_some_and(|g| {
                g.state == State::Active
                    && std::fs::canonicalize(&g.cwd).is_ok_and(|there| there == here)
            })
    })
}

fn put(manager: &Manager, session: &str, goal: Option<&Goal>) -> Result<()> {
    match goal {
        Some(goal) => {
            let text = serde_json::to_string(goal).map_err(|e| Failure::invalid(e.to_string()))?;
            manager.store.remember("goal", &[session], &text)
        }
        None => manager.store.forget("goal", &[session]),
    }
}

/// Removes goal files that nobody touched for [`STALE`].
fn prune(manager: &Manager) {
    let Ok(all) = std::fs::read_dir(manager.store.cache()) else {
        return;
    };
    for entry in all.filter_map(|e| e.ok()) {
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok()?.elapsed().ok());
        if entry.file_name().to_string_lossy().starts_with("goal-")
            && old.is_some_and(|o| o > STALE)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn text(what: &str, value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > MAX_TEXT {
        return Err(Failure::invalid(format!(
            "{what} must be 1 to {MAX_TEXT} bytes"
        )));
    }
    Ok(scrub::redact(value).into_owned())
}

/// What is read of Git and GitHub before the lock, which such a read must not hold.
#[derive(Default)]
struct Seen {
    /// Report a lookup failure only after validating the start request.
    head: Option<Result<String>>,
    /// The goal and the fresh GitHub reading for its pushed commit.
    ci: Option<(String, github::Hosted)>,
    point: Option<WorkspacePoint>,
}

fn outdated(goal: &Goal, id: Option<&str>, turn: Option<u32>) -> bool {
    id.is_some_and(|id| id != goal.id) || turn.is_some_and(|n| n != goal.turns)
}

pub async fn update(
    manager: &std::sync::Arc<Manager>,
    request: Request,
) -> Result<(Option<Goal>, Next)> {
    let mut seen = Seen::default();
    match &request.op {
        Op::Start { ci: true, cwd, .. } => seen.head = Some(head(cwd).await),
        Op::Settle { run, .. }
        | Op::Update {
            item: Some(_), run, ..
        } => {
            if let Some(goal) = get(manager, &request.session)?
                && goal.state == State::Active
            {
                if let Op::Settle { goal_id, turn, .. } = &request.op
                    && outdated(&goal, goal_id.as_deref(), *turn)
                {
                    return Ok((Some(goal), Next::None));
                }
                // A preview can run Git, so do it before the goals lock. The
                // command proof below binds this observation to the same goal.
                if let Op::Update {
                    item: Some(n),
                    run: Some(id),
                    ..
                } = &request.op
                    && let Some(item) = n.checked_sub(1).and_then(|i| goal.items.get(i))
                    && let Some(worker) = &item.worker
                {
                    let job = manager.get(id)?;
                    if job.action != Action::Job {
                        return Err(Failure::invalid(format!(
                            "run {id} is no run of `{}`",
                            item.command.as_deref().unwrap_or_default()
                        )));
                    }
                    let required = manager.get(worker)?;
                    if !finished_before(&required, &job) {
                        return Err(Failure::invalid(format!(
                            "worker {worker} must succeed before its check"
                        )));
                    }
                    if required.patch.is_some() && required.action != Action::Verify {
                        let preview = manager
                            .revert(&crate::history::Request {
                                id: worker.clone(),
                                cwd: goal.cwd.clone(),
                                forward: true,
                                dry_run: true,
                                ..Default::default()
                            })
                            .await?;
                        if !preview.already {
                            return Err(Failure::invalid(format!(
                                "worker {worker}'s patch is not fully present; check the integrated workspace"
                            )));
                        }
                    }
                }
                let settling = matches!(request.op, Op::Settle { .. });
                let ci = settling && goal.ci && goal.head.is_some();
                if ci {
                    seen.ci = current_ci(manager, &goal.cwd)
                        .await
                        .map(|h| (goal.id.clone(), h));
                }
                if run.is_some() || ci || (settling && goal.items.iter().any(Item::recheckable)) {
                    seen.point = manager.observe_workspace(goal.cwd.as_ref(), ci).await;
                }
            }
        }
        _ => {}
    }
    // Two Pi processes may have resumed one session. Serialize only the
    // read/modify/write, including both ends of a handoff, never a Git/CI call.
    let manager = manager.clone();
    crate::blocking(move || {
        let _one = manager.store.hold("goals.lock", "is updating a goal")?;
        apply(&manager, request, seen)
    })
    .await
}

/// Record the local baseline even if the remote will be added later. Git
/// explicitly reports `(initial)` before the first commit; no guess on errors.
async fn head(cwd: &str) -> Result<String> {
    let args = [
        "--no-optional-locks",
        "status",
        "--porcelain=v2",
        "--branch",
        "-uno",
    ];
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        crate::workspace::git(cwd.as_ref(), &args, &[]),
    )
    .await
    .map_err(|_| Failure::invalid("timed out reading the starting commit for CI"))??;
    status
        .lines()
        .find_map(|line| line.strip_prefix("# branch.oid "))
        .filter(|id| {
            *id == "(initial)"
                || matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .map(String::from)
        .ok_or_else(|| Failure::invalid("cannot establish the starting commit for CI"))
}

/// Re-read at the decision boundary. A failed refresh may retain a green
/// value for display; that is never a passing check.
async fn current_ci(manager: &Manager, cwd: &str) -> Option<github::Hosted> {
    let here = github::here(std::path::Path::new(cwd)).await.ok()??;
    let reading = github::status(&manager.store, &here, true).await.ok()?;
    if reading.error.is_some() {
        return None;
    }
    let hosted = reading.value?;
    (hosted.commit == here.commit && hosted.pushed_at.is_some()).then_some(hosted)
}

/// A command as the user approved it: the core stores and runs it unchanged.
/// It is shown to the user as one line, so nothing in it may hide or reorder text.
fn exact(what: &str, value: &str) -> Result<String> {
    if text(what, value)? != value {
        return Err(Failure::invalid(format!(
            "{what} must be given exactly as it runs, without spaces around it or secrets in it"
        )));
    }
    let unseen = |c: char| {
        matches!(
            c,
            '\n' | '\r' | '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{feff}'
        ) || ('\u{200b}'..='\u{200f}').contains(&c)
            || ('\u{202a}'..='\u{202e}').contains(&c)
            || ('\u{2060}'..='\u{2069}').contains(&c)
    };
    if value.chars().any(unseen) {
        return Err(Failure::invalid(format!(
            "{what} must be one line, without invisible or direction characters"
        )));
    }
    Ok(value.into())
}

fn new_id() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        std::time::UNIX_EPOCH
            .elapsed()
            .unwrap_or_default()
            .as_nanos()
    )
}

fn apply(manager: &Manager, request: Request, seen: Seen) -> Result<(Option<Goal>, Next)> {
    let session = request.session.as_str();
    let found = get(manager, session);
    let current = found.as_ref().ok().and_then(Option::as_ref);
    // A peer may have replaced this session's goal while Pi waited for a
    // job or finished a turn. Never direct those requests at its successor.
    if let Op::Clear { goal_id, .. } | Op::Stop { goal_id, .. } | Op::Update { goal_id, .. } =
        &request.op
        && let Some(id) = goal_id
        && current.is_none_or(|g| g.id != *id)
    {
        return Err(Failure::invalid(
            "the goal changed or cannot be read; check its current state",
        ));
    }
    // The owner of a running check can be another core. A cancellation
    // request must stay scoped to this goal, session and local job.
    let cancel = current.and_then(|g| {
        let id = g.check_run.as_ref()?;
        Some((g.id.clone(), id.clone()))
    });
    let none = || Failure::invalid("this session has no goal");
    let mut next = Next::None;
    let goal = match request.op {
        Op::Start {
            cwd,
            objective,
            check,
            ci,
            criteria,
            stop_when,
            turns,
            tokens,
            hours,
            workers,
            approved,
            replace,
            prefix,
        } => {
            match found?.map(|g| g.state) {
                Some(State::Active) => {
                    return Err(Failure::invalid(
                        "a goal is active already; it ends when it is met or stopped",
                    ));
                }
                Some(State::Paused | State::Stopped) if !replace => {
                    return Err(Failure::invalid(
                        "this session has a paused or stopped goal: the user resumes or ends it in \
                         the Agent Hub (/oms), and a new goal replaces it only when they ask in a new message",
                    ));
                }
                _ => {}
            }
            if !replace && manager.store.recall(BEHIND, &[session]).is_some() {
                return Err(Failure::invalid(
                    "the goal of the earlier session is paused or stopped and stays there, the \
                     user's to resume or end; a new one is set only when they ask in a new message",
                ));
            }
            let check = check.map(|c| exact("check", &c)).transpose()?;
            if check.is_some() && ci {
                return Err(Failure::invalid("give a check command or ci, not both"));
            }
            if criteria.len() > 20 {
                return Err(Failure::invalid(
                    "a goal takes at most 20 criteria; none were saved",
                ));
            }
            let items = criteria.iter().map(|c| {
                Ok(Item {
                    text: text("a criterion", &c.text)?,
                    worker: c.worker.clone(),
                    command: c
                        .command
                        .as_deref()
                        .map(|c| exact("a criterion's command", c))
                        .transpose()?,
                    done: false,
                    evidence: None,
                    verified: false,
                    run: None,
                    verification: Verification::Unverified,
                })
            });
            let items = items.collect::<Result<Vec<_>>>()?;
            let commands = check.is_some() || items.iter().any(|i| i.command.is_some());
            if check.is_none() && !ci && items.is_empty() {
                return Err(Failure::invalid(
                    "a goal needs a check: a command, ci, or criteria to tick with evidence",
                ));
            }
            let deadline = match hours {
                Some(h) if h > 0.0 && h <= 168.0 => Some(crate::now() + (h * 3600.0) as i64),
                Some(_) => return Err(Failure::invalid("hours must be above 0, at most 168")),
                None => None,
            };
            let objective = text("objective", &objective)?;
            // An automatic check must be shown and matched exactly. Manual
            // criterion runs keep the shell prefix redacted as in run records.
            let prefix = prefix.filter(|p| !p.is_empty());
            let prefix = if check.is_some() {
                prefix
                    .as_deref()
                    .map(|p| exact("the check's shell prefix", p))
                    .transpose()?
            } else {
                prefix
                    .filter(|p| p.len() <= MAX_TEXT)
                    .map(|p| scrub::redact(&p).into_owned())
            };
            // Runs record where they ran as such; a tick compares with it.
            let cwd = std::fs::canonicalize(&cwd)
                .map_err(|e| Failure::invalid(format!("{cwd}: {e}")))?
                .display()
                .to_string();
            for item in &items {
                if let Some(id) = &item.worker {
                    let worker = manager.get(id)?;
                    if item.command.is_none()
                        || worker.cwd != cwd
                        || worker.session.as_deref() != Some(session)
                        || matches!(worker.action, Action::Job | Action::Remote)
                    {
                        return Err(Failure::invalid(
                            "a worker criterion needs a command and a worker of this session and directory",
                        ));
                    }
                }
            }
            let stop_when = stop_when.map(|s| text("stop_when", &s)).transpose()?;
            // Last, so that a goal the user approved is not refused for another reason.
            if commands && !approved {
                return Err(Failure::invalid(
                    "a check command runs only once the user approved it",
                ));
            }
            let head = seen.head.transpose()?;
            prune(manager);
            manager.store.forget(BEHIND, &[session])?;
            Some(Goal {
                id: new_id(),
                objective,
                check,
                ci,
                items,
                stop_when,
                cwd,
                state: State::Active,
                reason: None,
                until: None,
                turns: 0,
                max_turns: turns.unwrap_or(TURNS).clamp(1, MAX_TURNS),
                tokens: 0,
                max_tokens: tokens.filter(|t| *t > 0),
                deadline,
                max_workers: workers.filter(|w| *w > 0),
                idle: 0,
                same: 0,
                limits: 0,
                prefix,
                check_run: None,
                check_secs: manager.cfg.limits.timeout_secs,
                signature: String::new(),
                head,
                checks: Vec::new(),
                progress: None,
                started_at: crate::now(),
            })
        }
        Op::Pause {
            goal_id,
            turn,
            reason,
            limit,
            until,
            main_provider,
        } => {
            let mut goal = found?.ok_or_else(none)?;
            if matches!(goal.state, State::Met | State::Stopped)
                || outdated(&goal, goal_id.as_deref(), turn)
                // Another reset can extend an existing timer, never install
                // one over an indefinite pause (including a user's pause).
                || (goal.state == State::Paused && limit && goal.until.is_none())
            {
                return Ok((Some(goal), next));
            }
            let mut reason = scrub::head(&scrub::redact(&reason), 300).to_string();
            let now = crate::now();
            let until = match (limit, until) {
                (false, _) => None,
                (true, Some(at)) => Some(at),
                (true, None) => main_provider.as_deref().and_then(|p| reset_of(manager, p)),
            };
            if limit {
                // Each limit in a row waits longer, so a reset that is not one cannot spin.
                goal.limits = goal.limits.saturating_add(1);
            }
            let floor = BACKOFF[(goal.limits.max(1) as usize - 1).min(BACKOFF.len() - 1)];
            let until = until.map(|at| at.max(now + floor));
            goal.until = until.filter(|at| at - now <= PARK_LIMIT);
            if limit && goal.until.is_none() {
                let hours = PARK_LIMIT / 3600;
                reason.push_str(&match until {
                    Some(_) => format!("; its plan resets after the {hours} h OMS waits"),
                    None => "; when its plan resets is not known".into(),
                });
            }
            // Retire an interrupted check's turn exactly once. Keep the
            // reservation until cancellation is known to have finished.
            let retire = goal.state == State::Active && (limit || goal.check_run.is_some());
            goal.state = State::Paused;
            if retire {
                goal.turns = goal.turns.saturating_add(1);
            }
            if retire && goal.turns >= goal.max_turns {
                (goal.state, goal.until) = (State::Stopped, None);
                reason = format!("{} turns", goal.max_turns);
            }
            goal.reason = Some(reason);
            Some(goal)
        }
        Op::Resume {
            model,
            goal_id,
            turn,
        } => {
            let mut goal = found?.ok_or_else(none)?;
            if outdated(&goal, goal_id.as_deref(), turn) {
                return Err(Failure::invalid(
                    "the goal or turn changed; check its current state",
                ));
            }
            let now = crate::now();
            let reset = goal.state == State::Paused && goal.until.is_some_and(|at| at <= now);
            if model && !reset {
                return Err(Failure::invalid(match goal.until {
                    Some(_) if goal.state == State::Paused => {
                        "it goes on by itself when its plan resets"
                    }
                    _ => "only the user resumes this goal, in the Agent Hub (/oms)",
                }));
            }
            if goal.state == State::Met {
                return Err(Failure::invalid("this goal was met; start a new one"));
            }
            if goal.deadline.is_some_and(|at| at <= now) {
                return Err(Failure::invalid(
                    "the goal's deadline passed; start a new one",
                ));
            }
            if model
                && (goal.turns >= goal.max_turns
                    || goal.max_tokens.is_some_and(|n| goal.tokens >= n))
            {
                return Err(Failure::invalid(
                    "the goal has no remaining turn or token budget",
                ));
            }
            if matches!(goal.state, State::Paused | State::Stopped)
                && let Some(id) = &goal.check_run
            {
                let check = receipt(manager, session, &goal, id)?;
                if check.status.is_live() {
                    return Err(Failure::invalid(format!(
                        "wait for check {id} to stop before resuming"
                    )));
                }
                goal.check_run = None;
            }
            if goal.state == State::Stopped {
                // A new budget starts at turn zero. A late settlement or
                // timer from the previous budget must not match that turn.
                goal.id = new_id();
                recheck(manager, &mut goal, None);
                (goal.turns, goal.tokens, goal.idle, goal.same) = (0, 0, 0, 0);
            }
            (goal.state, goal.reason, goal.until) = (State::Active, None, None);
            Some(goal)
        }
        Op::Stop { reason, .. } => {
            let mut goal = found?.ok_or_else(none)?;
            if goal.state != State::Met {
                goal.state = State::Stopped;
                goal.reason = Some(text("reason", &reason)?);
            }
            Some(goal)
        }
        Op::Clear {
            model,
            asked,
            unreadable_only,
            ..
        } => {
            if unreadable_only && current.is_some() {
                return Err(Failure::invalid(
                    "the goal is readable again; check it before clearing",
                ));
            }
            // The user can clear even a file that cannot be read; the model cannot.
            let state = match found {
                Ok(goal) => goal.map(|g| g.state),
                Err(e) if model => return Err(e),
                Err(_) => None,
            };
            if model && matches!(state, Some(State::Paused | State::Stopped)) {
                return Err(Failure::invalid(
                    "only the user ends a paused or stopped goal, in the Agent Hub (/oms)",
                ));
            }
            // So that a model tired of the work cannot drop it in a turn of its own.
            if model && !asked && state == Some(State::Active) {
                return Err(Failure::invalid(
                    "an active goal is ended only when the user asks for it in a new message, \
                     or in the Agent Hub (/oms)",
                ));
            }
            None
        }
        Op::Move { to, goal_id } => {
            let goal = found?.ok_or_else(none)?;
            if matches!(goal.state, State::Paused | State::Stopped) {
                // So that the session it was handed to knows, also after a reload.
                manager.store.remember(BEHIND, &[&to], session)?;
                return Err(Failure::invalid(
                    "a paused or stopped goal stays until the user resumes or ends it",
                ));
            }
            if let Some(id) = &goal.check_run {
                manager.store.remember(BEHIND, &[&to], session)?;
                return Err(Failure::invalid(format!(
                    "unsettled goal check {id} stays in the earlier session; settle it there before handing off"
                )));
            }
            if outdated(&goal, goal_id.as_deref(), None) {
                return Err(Failure::invalid(
                    "the goal changed since the handoff began; it stays in the earlier session",
                ));
            }
            if get(manager, &to)?.is_some() {
                return Err(Failure::invalid(format!("session {to} has a goal already")));
            }
            // Both paths share the goals lock and directory. Never publish a
            // second owner before retiring the first. Materialize an old file's
            // session-derived ID before moving it out of that session.
            if goal.id.starts_with("legacy-") {
                put(manager, session, Some(&goal))?;
            }
            std::fs::rename(goal_file(manager, session), goal_file(manager, &to))?;
            return Ok((Some(goal), next));
        }
        Op::Update {
            progress,
            item,
            evidence,
            run,
            ..
        } => {
            let mut goal = found?.ok_or_else(none)?;
            if goal.state != State::Active {
                return Err(Failure::invalid(
                    "only an active goal takes ticks and progress",
                ));
            }
            if let Some(progress) = progress {
                goal.progress = Some(text("progress", &progress)?);
            }
            if let Some(item) = item {
                tick(
                    manager,
                    session,
                    &mut goal,
                    item,
                    evidence,
                    run,
                    seen.point.as_ref(),
                )?;
            }
            Some(goal)
        }
        Op::Settle {
            goal_id,
            turn,
            tools,
            tokens,
            continued,
            run,
            said,
            signature,
        } => {
            let mut goal = match found? {
                Some(goal) if goal.state == State::Active => goal,
                other => return Ok((other, next)),
            };
            if outdated(&goal, goal_id.as_deref(), turn) {
                return Ok((Some(goal), Next::None));
            }
            let found = if let Some(id) = &goal.check_run {
                // Never advance past another client's unrelated or live check.
                if run.as_ref() != Some(id) {
                    return Ok((Some(goal), Next::None));
                }
                let checked = receipt(manager, session, &goal, id)?;
                if checked.status.is_live() {
                    return Ok((Some(goal), Next::None));
                }
                Some(Ok(checked))
            } else {
                run.as_deref().map(|id| manager.get(id))
            };
            // A legacy caller may omit the turn, or a stale client may put
            // the current turn on a receipt retired by a pause.
            if let Some(Ok(r)) = &found
                && let Some(t) = r.workspace_observation.as_ref().and_then(|o| o.goal_turn)
                && (t != goal.turns || goal.check_run != run)
            {
                return Ok((Some(goal), Next::None));
            }
            goal.check_run = None;
            goal.limits = 0;
            let mut said = scrub::head(&scrub::redact(&said), 300).to_string();
            // No later turn can recover a missing baseline or the original
            // shell prefix. Preserve the goal for the user without spending one.
            let pause = match (&goal.check, &found) {
                _ if goal.ci && goal.head.is_none() => Some(
                    "this older CI goal has no starting commit; set a new goal before the next change",
                ),
                (Some(check), Some(Ok(r)))
                    if r.session.as_deref() == Some(session)
                        && r.task.ends_with(&format!("\n{check}"))
                        && !takes(&goal, check, &r.task) =>
                {
                    Some("the check command changed since the goal was set (shell prefix?)")
                }
                _ => None,
            };
            if let Some(reason) = pause {
                goal.state = State::Paused;
                goal.reason = Some(reason.into());
                put(manager, session, Some(&goal))?;
                return Ok((Some(goal), next));
            }
            // One current observation for the entire set, including evidence from
            // earlier turns. A lost record or an old boolean is not proof.
            recheck(manager, &mut goal, seen.point.as_ref());
            let verification = match (&goal.check, found) {
                (Some(check), Some(Ok(r))) if proves(&goal, session, check, &r) => {
                    validity(&goal.id, &r, seen.point.as_ref())
                }
                (Some(_), Some(Ok(r))) if r.status.is_live() => {
                    said.push_str("; check still in progress");
                    Verification::Unverified
                }
                (Some(check), Some(Ok(r))) => {
                    if r.status == RunStatus::Succeeded && r.exit_code == Some(0) {
                        said.push_str("; not a run of the goal's check where it works");
                        Verification::Unverified
                    } else if matches_check(&goal, session, check, &r)
                        && r.workspace_observation
                            .as_ref()
                            .and_then(|o| o.goal_id.as_ref())
                            == Some(&goal.id)
                    {
                        Verification::Failed
                    } else {
                        Verification::Unverified
                    }
                }
                (None, _) if goal.ci => match &seen.ci {
                    Some((id, hosted)) if *id == goal.id => {
                        let commit = &hosted.commit;
                        if goal.head.as_ref() == Some(commit) {
                            said.push_str("; on the commit the goal began with, so no new work");
                            Verification::Unverified
                        } else if seen.point.as_ref().is_none_or(|p| p.index.is_none()) {
                            Verification::Inconclusive
                        } else if seen
                            .point
                            .as_ref()
                            .is_some_and(|p| p.clean && p.head.as_ref() == Some(commit))
                        {
                            match hosted.checks.state {
                                github::CheckState::Passed => Verification::Valid,
                                github::CheckState::Failed => Verification::Failed,
                                _ => Verification::Unverified,
                            }
                        } else {
                            Verification::Stale
                        }
                    }
                    _ => Verification::Unverified,
                },
                _ => Verification::Unverified,
            };
            let met = verification == Verification::Valid;
            if matches!(
                verification,
                Verification::Stale | Verification::Inconclusive
            ) {
                said.push_str(&format!("; {verification:?}: {}", verification.reason()));
            }
            if goal.check.is_some() || goal.ci {
                // Kept as a digest: it holds the end of a check's output.
                // A live or unrelated run is not a repeated failure. Older
                // clients can report command failures without a run id.
                let counts = verification == Verification::Failed
                    || (run.is_none() && !goal.ci && !signature.is_empty());
                let signature = if counts {
                    Instruction::digest(&signature)
                } else {
                    String::new()
                };
                goal.same = if counts && signature == goal.signature {
                    goal.same.saturating_add(1)
                } else {
                    0
                };
                goal.signature = signature;
                goal.checks.push(Check {
                    at: crate::now(),
                    said,
                    passed: met,
                    verification,
                    run,
                });
                let extra = goal.checks.len().saturating_sub(CHECKS);
                goal.checks.drain(..extra);
            }
            next = settle(&mut goal, tools, tokens, continued, met, crate::now());
            Some(goal)
        }
    };
    put(manager, session, goal.as_ref())?;
    if goal
        .as_ref()
        .is_none_or(|g| matches!(g.state, State::Stopped | State::Paused))
        && let Some((owner, id)) = cancel
        && let Ok(run) = manager.get(&id)
        && run.action == Action::Job
        && run.status.is_live()
        && run.session.as_deref() == Some(session)
        && run
            .workspace_observation
            .as_ref()
            .and_then(|o| o.goal_id.as_ref())
            == Some(&owner)
    {
        manager.cancel(&id)?;
    }
    Ok((goal, next))
}

/// Called with goals.lock held from authorization through reservation. A
/// concurrent client can retrieve the receipt, not start another command.
pub(crate) fn automatic(
    manager: &Manager,
    job: &JobRequest,
    cwd: &std::path::Path,
    expected: &CheckTurn,
) -> Result<Goal> {
    let refused = || {
        Failure::invalid(
            "the goal, turn or approved check changed; inspect the goal before continuing",
        )
    };
    let session = job.session.as_deref().ok_or_else(refused)?;
    let goal = get(manager, session)?.ok_or_else(refused)?;
    let command = goal.check.as_deref().ok_or_else(refused)?;
    let matches = match &goal.prefix {
        Some(p) => job.command == format!("{p}\n{command}"),
        None => job.command == command,
    };
    if !matches
        || goal.state != State::Active
        || cwd != std::path::Path::new(&goal.cwd)
        || goal.id != expected.id
        || goal.turns != expected.turn
    {
        return Err(refused());
    }
    Ok(goal)
}

/// A reservation never transfers a job across sessions or authorizes
/// repeating a missing record. Callers hold goals.lock.
pub(crate) fn receipt(
    manager: &Manager,
    session: &str,
    goal: &Goal,
    id: &str,
) -> Result<RunRecord> {
    if let Ok(run) = manager.get(id)
        && goal
            .check
            .as_deref()
            .is_some_and(|cmd| matches_check(goal, session, cmd, &run))
        && run
            .workspace_observation
            .as_ref()
            .and_then(|o| o.goal_id.as_ref())
            == Some(&goal.id)
    {
        return Ok(run);
    }
    let reason = format!(
        "the check was reserved as {id} but its result is unknown; not running it again. Inspect the workspace and end the goal"
    );
    if goal.state == State::Active {
        let mut paused = goal.clone();
        paused.state = State::Paused;
        paused.reason = Some(reason.clone());
        paused.until = None;
        put(manager, session, Some(&paused))?;
    }
    Err(Failure::invalid(reason))
}

pub(crate) fn reserve(manager: &Manager, session: &str, goal: &mut Goal, id: &str) -> Result<()> {
    goal.check_run = Some(id.to_string());
    put(manager, session, Some(goal))
}

/// Match at job creation, before any command can change the workspace. No
/// caller flag is necessary, and a later goal cannot adopt an earlier job.
pub(crate) fn for_job(
    manager: &Manager,
    job: &JobRequest,
    cwd: &std::path::Path,
) -> Option<WorkspaceObservation> {
    let goal = get(manager, job.session.as_deref()?).ok()??;
    if goal.state != State::Active || cwd != std::path::Path::new(&goal.cwd) {
        return None;
    }
    let task = scrub::redact(&job.command);
    let mut commands = goal
        .check
        .iter()
        .chain(goal.items.iter().filter_map(|i| i.command.as_ref()));
    if !commands.any(|cmd| takes(&goal, cmd, &task)) {
        return None;
    }
    // A later read of two second-resolution timestamps cannot prove order.
    // Record which prerequisites actually held before starting this command.
    let ready_workers = goal
        .items
        .iter()
        .filter_map(|i| i.worker.as_ref())
        .filter(|id| manager.get(id).is_ok_and(|r| worker_ready(&r)))
        .cloned()
        .collect();
    Some(WorkspaceObservation {
        goal_id: Some(goal.id),
        goal_turn: job.goal_check.as_ref().map(|check| check.turn),
        ready_workers,
        ..Default::default()
    })
}

/// For explicit status, check active ticks against one current point without
/// resuming a paused goal or rewriting a historical completion.
pub(crate) async fn refresh(manager: &Manager, goal: &mut Goal) {
    if matches!(goal.state, State::Active | State::Paused)
        && goal.items.iter().any(Item::recheckable)
    {
        let now = manager.observe_workspace(goal.cwd.as_ref(), false).await;
        recheck(manager, goal, now.as_ref());
    }
}

/// For a result requested outside Pi: validity of this run on disk, not
/// permission to transfer a tick to a different goal or session.
pub async fn evidence(manager: &Manager, r: &RunRecord) -> Verification {
    let Some(id) = r
        .workspace_observation
        .as_ref()
        .and_then(|o| o.goal_id.as_deref())
    else {
        return Verification::Unverified;
    };
    if r.status.is_live() {
        return Verification::Unverified;
    }
    if r.status != RunStatus::Succeeded || r.exit_code != Some(0) {
        return Verification::Failed;
    }
    let now = manager.observe_workspace(r.cwd.as_ref(), false).await;
    validity(id, r, now.as_ref())
}

fn validity(id: &str, r: &RunRecord, now: Option<&WorkspacePoint>) -> Verification {
    let Some(o) = &r.workspace_observation else {
        return Verification::Unverified;
    };
    if o.goal_id.as_deref() != Some(id) {
        return Verification::Unverified;
    }
    let (Some(before), Some(after), Some(now)) = (&o.before, &o.after, now) else {
        return Verification::Inconclusive;
    };
    if o.machine.as_deref() != Some(&crate::verify::machine())
        || before.changed(after)
        || before.index.is_none()
        || now.index.is_none()
    {
        Verification::Inconclusive
    } else if after.changed(now) {
        Verification::Stale
    } else {
        Verification::Valid
    }
}

fn finished_before(worker: &RunRecord, job: &RunRecord) -> bool {
    worker_ready(worker)
        && job
            .workspace_observation
            .as_ref()
            .is_some_and(|o| o.ready_workers.contains(&worker.id))
}

fn worker_ready(worker: &RunRecord) -> bool {
    worker.status == RunStatus::Succeeded
        && worker.finished_at.is_some()
        && worker.verified.as_ref().is_none_or(|check| check.passed)
        && !matches!(
            worker.verdict,
            Some(crate::types::Verdict::Rejected | crate::types::Verdict::Superseded)
        )
}

fn recheck(manager: &Manager, goal: &mut Goal, point: Option<&WorkspacePoint>) {
    // Only an explicit move can carry an already accepted tick across sessions.
    for item in goal.items.iter_mut().filter(|i| i.recheckable()) {
        item.verification = item
            .run
            .as_deref()
            .and_then(|id| manager.get(id).ok())
            .filter(|r| {
                r.cwd == goal.cwd
                    && r.status == RunStatus::Succeeded
                    && r.exit_code == Some(0)
                    && item.worker.as_ref().is_none_or(|id| {
                        manager
                            .get(id)
                            .is_ok_and(|worker| finished_before(&worker, r))
                    })
            })
            .map_or(Verification::Unverified, |r| validity(&goal.id, &r, point));
        item.verified = item.verification == Verification::Valid;
    }
}

/// Whether `r` is a run of `command` as the user approved it (behind the session's
/// shell prefix, if any), in `session`, where the goal works, begun at or after the
/// second the goal was set (times have one-second resolution).
fn matches_check(goal: &Goal, session: &str, command: &str, r: &RunRecord) -> bool {
    r.action == Action::Job
        && takes(goal, command, &r.task)
        && r.cwd == goal.cwd
        && r.session.as_deref() == Some(session)
        && r.created_at >= goal.started_at
}

fn proves(goal: &Goal, session: &str, command: &str, r: &RunRecord) -> bool {
    matches_check(goal, session, command, r)
        && r.status == RunStatus::Succeeded
        && r.exit_code == Some(0)
}

/// Whether `task` is `command`, alone or behind the shell prefix the goal was set with.
fn takes(goal: &Goal, command: &str, task: &str) -> bool {
    let prefixed = |p: &String| task == format!("{p}\n{command}");
    task == command || goal.prefix.as_ref().is_some_and(prefixed)
}

/// Ticks a criterion. Only a run (`run`) that `proves` its command verifies it; one
/// run verifies every criterion of that command. Words alone claim it.
fn tick(
    manager: &Manager,
    session: &str,
    goal: &mut Goal,
    item: usize,
    evidence: Option<String>,
    run: Option<String>,
    point: Option<&WorkspacePoint>,
) -> Result<()> {
    let count = goal.items.len();
    let Some(at) = item.checked_sub(1).filter(|at| *at < count) else {
        return Err(Failure::invalid(match count {
            0 => "this goal has no criteria; its check decides".to_string(),
            n => format!("item must be 1 to {n}"),
        }));
    };
    let mut evidence = text("evidence", evidence.as_deref().unwrap_or_default())?;
    if let Some(id) = run.as_deref() {
        let Some(command) = &goal.items[at].command else {
            return Err(Failure::invalid(
                "this criterion has no command to verify it; tick it without run, as claimed",
            ));
        };
        let record = manager.get(id)?;
        if !proves(goal, session, command, &record) {
            return Err(Failure::invalid(format!(
                "run {id} is no run of `{command}` where the goal works, in this session, \
                 begun after the goal was set, that exited 0; nothing was ticked"
            )));
        }
        let state = validity(&goal.id, &record, point);
        if state != Verification::Valid {
            return Err(Failure::invalid(format!(
                "run {id}: {state:?} evidence; repeat the check on the current workspace"
            )));
        }
        evidence = format!("{evidence} (run {id})");
    }
    let entry = &mut goal.items[at];
    (entry.done, entry.evidence, entry.verified) = (true, Some(evidence), run.is_some());
    entry.verification = if entry.verified {
        Verification::Valid
    } else {
        Verification::Unverified
    };
    entry.run = run;
    Ok(())
}

/// The fixed rules after a turn of an active goal.
fn settle(goal: &mut Goal, tools: u32, tokens: u64, continued: bool, met: bool, now: i64) -> Next {
    goal.turns = goal.turns.saturating_add(1);
    goal.tokens = goal.tokens.saturating_add(tokens);
    let listed = !goal.items.is_empty();
    let verified = goal.items.iter().all(|i| i.done && i.verified);
    // With a separate check, prose items are notes, but a criterion that names
    // its own command is a required check too.
    let checked = goal.check.is_some() || goal.ci;
    let required = goal
        .items
        .iter()
        .filter(|i| i.command.is_some())
        .all(|i| i.done && i.verified);
    if (met && required) || (!checked && listed && verified) {
        goal.state = State::Met;
        return Next::Met;
    }
    goal.idle = match continued && tools == 0 {
        true => goal.idle.saturating_add(1),
        false => 0,
    };
    let (stop, next) = if goal.idle >= IDLE {
        let why = format!("{IDLE} continuations in a row called no tool");
        (why, Next::Stopped)
    } else if goal.same >= SAME_FAILS - 1 {
        let why = format!("the check failed the same way {SAME_FAILS} times in a row");
        (why, Next::Stopped)
    } else if goal.turns >= goal.max_turns {
        (format!("{} turns", goal.max_turns), Next::Capped)
    } else if goal.max_tokens.is_some_and(|max| goal.tokens >= max) {
        (format!("{} tokens", goal.tokens), Next::Capped)
    } else if goal.deadline.is_some_and(|at| now >= at) {
        ("its time".into(), Next::Capped)
    } else {
        return Next::Continue;
    };
    goal.state = State::Stopped;
    goal.reason = Some(stop);
    next
}

/// When the plan behind Pi's own model resets, if one account of the same vendor
/// tells, which is then the one it ran on; Pi's login need not be one of them.
fn reset_of(manager: &Manager, main_provider: &str) -> Option<i64> {
    let vendor = provider::vendor(main_provider)?;
    let any = ModelInfo::named("");
    let statuses = manager
        .ids()
        .into_iter()
        .filter_map(|id| manager.kept_status(id));
    let same: Vec<_> = statuses
        .filter(|s| provider::vendor(&s.provider) == Some(vendor))
        .collect();
    let [only] = same.as_slice() else {
        return None;
    };
    // A window that ended already says nothing of the next reset.
    billing::resets(&manager.cfg, only, &any).filter(|at| *at > crate::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal(items: usize) -> Goal {
        let item = |n| Item {
            text: format!("part {n}"),
            command: None,
            worker: None,
            done: false,
            evidence: None,
            verified: false,
            run: None,
            verification: Verification::Unverified,
        };
        Goal {
            id: "test".into(),
            objective: "x".into(),
            check: Some("true".into()),
            ci: false,
            items: (0..items).map(item).collect(),
            stop_when: None,
            cwd: "/".into(),
            state: State::Active,
            reason: None,
            until: None,
            turns: 0,
            max_turns: 4,
            tokens: 0,
            max_tokens: Some(1000),
            deadline: None,
            max_workers: None,
            idle: 0,
            same: 0,
            limits: 0,
            prefix: None,
            check_run: None,
            check_secs: 0,
            signature: String::new(),
            head: None,
            checks: Vec::new(),
            progress: None,
            started_at: 0,
        }
    }

    #[test]
    fn a_goal_stops_at_its_limits_and_after_idle_or_repeated_turns() {
        let mut g = goal(0);
        assert_eq!(settle(&mut g, 0, 10, false, false, 0), Next::Continue);
        assert_eq!(g.idle, 0, "the user's own turn is no continuation");
        assert_eq!(settle(&mut g, 2, 10, true, false, 0), Next::Continue);
        assert_eq!(settle(&mut g, 1, 10, true, false, 0), Next::Continue);
        assert_eq!(settle(&mut g, 1, 10, true, false, 0), Next::Capped);
        assert_eq!(
            (g.state, g.reason.as_deref()),
            (State::Stopped, Some("4 turns"))
        );

        let mut g = goal(0);
        assert_eq!(settle(&mut g, 1, 1200, true, false, 0), Next::Capped);
        assert_eq!(g.reason.as_deref(), Some("1200 tokens"));

        // A malformed cost report must not wrap a capped budget back to zero.
        let mut g = goal(0);
        g.tokens = 1;
        assert_eq!(settle(&mut g, 1, u64::MAX, true, false, 0), Next::Capped);
        assert_eq!(g.tokens, u64::MAX);
        let mut g = goal(0);
        g.same = u32::MAX;
        assert_eq!(settle(&mut g, 1, 1, true, false, 0), Next::Stopped);

        let mut g = goal(0);
        g.deadline = Some(100);
        assert_eq!(settle(&mut g, 1, 0, true, false, 99), Next::Continue);
        assert_eq!(settle(&mut g, 1, 0, true, false, 100), Next::Capped);
        assert_eq!(g.reason.as_deref(), Some("its time"));

        let mut g = goal(0);
        g.max_turns = 10;
        for _ in 0..2 {
            assert_eq!(settle(&mut g, 0, 0, true, false, 0), Next::Continue);
        }
        assert_eq!(settle(&mut g, 0, 0, true, false, 0), Next::Stopped);

        let mut g = goal(0);
        (g.max_turns, g.same) = (10, SAME_FAILS - 1);
        assert_eq!(settle(&mut g, 1, 0, true, false, 0), Next::Stopped);
        assert_eq!(
            g.reason.as_deref(),
            Some("the check failed the same way 6 times in a row")
        );

        // Met wins over a limit reached in the same turn.
        let mut g = goal(0);
        g.max_turns = 1;
        assert_eq!(settle(&mut g, 0, 0, true, true, 0), Next::Met);
        // Criteria alone: all verified meets it, claimed ones do not; with a check,
        // the check decides.
        let mut g = goal(2);
        g.max_turns = 10;
        g.items.iter_mut().for_each(|i| i.done = true);
        g.check = None;
        assert_eq!(settle(&mut g, 1, 0, true, false, 0), Next::Continue);
        g.items.iter_mut().for_each(|i| i.verified = true);
        g.check = Some("true".into());
        assert_eq!(settle(&mut g, 1, 0, true, false, 0), Next::Continue);
        g.check = None;
        assert_eq!(settle(&mut g, 1, 0, true, false, 0), Next::Met);
    }
}
