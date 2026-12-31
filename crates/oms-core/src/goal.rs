//! A goal of one Pi session: work that goes on across turns until it is met. The
//! main model starts one when the user asks for such work; the core keeps it, so
//! that it outlives /reload and moves with a handoff, and holds it to fixed rules.
//! It is met by its check, which the core verifies itself: a run of the very command
//! the user approved that exited 0, or the passed CI of the commit as the core reads
//! it. Or by criteria the model ticks, each verified the same way by a run of its own
//! command; a criterion it only claims does not count. These rules stop an overeager
//! model, not one that can write to the state folder.
use crate::{
    github,
    runs::Manager,
    scrub,
    types::{Action, Failure, Result, WorkspacePoint},
};
use serde::{Deserialize, Serialize};

mod evidence;
mod remote;
pub use remote::{RemoteCheck, RemoteProof, Threshold};
mod storage;
mod transition;

pub use evidence::evidence;
use evidence::finished_before;
pub(crate) use evidence::{automatic, for_job, receipt, refresh, reserve};
pub(crate) use storage::worker_budget;
pub use storage::{all, elsewhere, get, saved};
use transition::apply;

/// Turns when none are named, and the most a goal gets.
pub const TURNS: u32 = 20;
const MAX_TEXT: usize = 4000;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<RemoteProof>,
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
    pub remote: Option<RemoteCheck>,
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
    remote: remote::Readings,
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
                    let required = manager.heir(worker)?;
                    if !finished_before(&required, &job) {
                        return Err(Failure::invalid(format!(
                            "worker {worker} must succeed before its check"
                        )));
                    }
                    if required.patch.is_some() && required.action != Action::Verify {
                        let preview = manager
                            .revert(&crate::history::Request {
                                id: required.id.clone(),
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
                let ticking = match &request.op {
                    Op::Update {
                        item: Some(n),
                        run: Some(id),
                        ..
                    } if n
                        .checked_sub(1)
                        .and_then(|i| goal.items.get(i))
                        .is_some_and(|i| i.remote.is_some()) =>
                    {
                        Some(id.as_str())
                    }
                    _ => None,
                };
                seen.remote = remote::read(manager, &goal, ticking, settling).await;
                let ci = settling && goal.ci;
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
        let one = manager.store.hold("goals.lock", "is updating a goal")?;
        let mut theirs = None;
        let done = apply(&manager, request, seen, &mut theirs);
        drop(one);
        crate::process::stop_others(theirs.as_slice());
        done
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

#[cfg(test)]
mod tests;
