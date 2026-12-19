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
    types::{Action, Failure, Instruction, Result, RunRecord, RunStatus},
};
use serde::{Deserialize, Serialize};
use std::{sync::Mutex, time::Duration};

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
/// Goal changes, one at a time: a user's pause must not be lost to a settle.
static ONE: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Active,
    Paused,
    Met,
    Stopped,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub text: String,
    /// The command whose run verifies it; without one it can only be claimed.
    pub command: Option<String>,
    pub done: bool,
    pub evidence: Option<String>,
    /// The evidence is a run of `command` in the session, begun after the goal was
    /// set, that exited 0; otherwise it is only claimed.
    pub verified: bool,
}

/// A check the caller ran after a turn.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Check {
    pub at: i64,
    pub said: String,
    pub passed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Goal {
    pub objective: String,
    /// A command whose exit code 0 meets it.
    pub check: Option<String>,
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
    },
    /// Ends it, not met.
    Stop { reason: String },
    /// `model`: the model asks, which a paused or stopped goal refuses, and an active
    /// one unless `asked`: the user asked in a new message.
    Clear {
        #[serde(default)]
        model: bool,
        #[serde(default)]
        asked: bool,
    },
    /// A handoff: the goal goes on in the session `to`.
    Move { to: String },
    /// Progress in the model's words, and or a criterion, counted from 1, ticked
    /// with evidence; `run`, the id of a run of its command, verifies it.
    Update {
        progress: Option<String>,
        item: Option<usize>,
        evidence: Option<String>,
        run: Option<String>,
    },
    /// A turn has ended: what it cost and what the caller's check said. `run`: the run
    /// of the check command, which the core verifies; CI it reads itself.
    Settle {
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

/// The goal of `session`; an error if its file cannot be read.
pub fn get(manager: &Manager, session: &str) -> Result<Option<Goal>> {
    let Some(text) = manager.store.recall("goal", &[session]) else {
        return Ok(None);
    };
    let goal = serde_json::from_str(&text)
        .map_err(|e| Failure::invalid(format!("the goal of this session cannot be read: {e}")))?;
    Ok(Some(goal))
}

/// How many agents the active goal of `session` lets run at once, if it says.
pub fn workers(manager: &Manager, session: &str) -> Option<u32> {
    let goal = get(manager, session).ok().flatten();
    goal.filter(|g| g.state == State::Active)?.max_workers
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
    /// The commit checked out where a CI goal is set.
    head: Option<String>,
    /// For a settle of a CI goal: when that goal was set, and the commit here if it is
    /// on GitHub and its checks passed.
    ci: Option<(i64, Option<String>)>,
}

pub async fn update(manager: &Manager, request: Request) -> Result<(Option<Goal>, Next)> {
    let mut seen = Seen::default();
    match &request.op {
        Op::Start { ci: true, cwd, .. } => seen.head = head(cwd).await,
        Op::Settle { .. } => {
            if let Ok(Some(goal)) = get(manager, &request.session)
                && goal.ci
            {
                seen.ci = Some((goal.started_at, passed_ci(manager, &goal.cwd).await));
            }
        }
        _ => {}
    }
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    apply(manager, request, seen)
}

async fn head(cwd: &str) -> Option<String> {
    let here = github::here(std::path::Path::new(cwd)).await.ok()??;
    Some(here.commit)
}

/// The commit checked out at `cwd`, if it is on GitHub and its checks passed, as the
/// core last read them: the caller has just refreshed that reading.
async fn passed_ci(manager: &Manager, cwd: &str) -> Option<String> {
    let here = github::here(std::path::Path::new(cwd)).await.ok()??;
    let hosted = github::status(&manager.store, &here, false)
        .await
        .ok()?
        .value?;
    let passed = hosted.pushed_at.is_some() && hosted.checks.state == github::CheckState::Passed;
    passed.then_some(hosted.commit)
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

fn apply(manager: &Manager, request: Request, seen: Seen) -> Result<(Option<Goal>, Next)> {
    let session = request.session.as_str();
    let found = get(manager, session);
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
            let items = criteria.iter().take(20).map(|c| {
                Ok(Item {
                    text: text("a criterion", &c.text)?,
                    command: c
                        .command
                        .as_deref()
                        .map(|c| exact("a criterion's command", c))
                        .transpose()?,
                    done: false,
                    evidence: None,
                    verified: false,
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
            // As run records keep commands: redacted.
            let prefix = prefix
                .filter(|p| !p.is_empty() && p.len() <= MAX_TEXT)
                .map(|p| scrub::redact(&p).into_owned());
            // Runs record where they ran as such; a tick compares with it.
            let cwd = std::fs::canonicalize(&cwd)
                .map_err(|e| Failure::invalid(format!("{cwd}: {e}")))?
                .display()
                .to_string();
            let stop_when = stop_when.map(|s| text("stop_when", &s)).transpose()?;
            // Last, so that a goal the user approved is not refused for another reason.
            if commands && !approved {
                return Err(Failure::invalid(
                    "a check command runs only once the user approved it",
                ));
            }
            prune(manager);
            manager.store.forget(BEHIND, &[session])?;
            Some(Goal {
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
                check_secs: manager.cfg.limits.timeout_secs,
                signature: String::new(),
                head: seen.head,
                checks: Vec::new(),
                progress: None,
                started_at: crate::now(),
            })
        }
        Op::Pause {
            reason,
            limit,
            until,
            main_provider,
        } => {
            let mut goal = found?.ok_or_else(none)?;
            if matches!(goal.state, State::Met | State::Stopped) {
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
                goal.limits += 1;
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
            goal.state = State::Paused;
            // The turn that met the limit counts, so a plan that never resets as said
            // cannot wake it forever.
            if limit {
                goal.turns += 1;
            }
            if limit && goal.turns >= goal.max_turns {
                (goal.state, goal.until) = (State::Stopped, None);
                reason = format!("{} turns", goal.max_turns);
            }
            goal.reason = Some(reason);
            Some(goal)
        }
        Op::Resume { model } => {
            let mut goal = found?.ok_or_else(none)?;
            let reset =
                goal.state == State::Paused && goal.until.is_some_and(|at| at <= crate::now());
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
            if goal.state == State::Stopped {
                // Another budget, as for a new goal; a deadline that passed stays.
                (goal.turns, goal.tokens, goal.idle, goal.same) = (0, 0, 0, 0);
            }
            (goal.state, goal.reason, goal.until) = (State::Active, None, None);
            Some(goal)
        }
        Op::Stop { reason } => {
            let mut goal = found?.ok_or_else(none)?;
            if goal.state != State::Met {
                goal.state = State::Stopped;
                goal.reason = Some(text("reason", &reason)?);
            }
            Some(goal)
        }
        Op::Clear { model, asked } => {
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
        Op::Move { to } => {
            let goal = found?.ok_or_else(none)?;
            if matches!(goal.state, State::Paused | State::Stopped) {
                // So that the session it was handed to knows, also after a reload.
                manager.store.remember(BEHIND, &[&to], session)?;
                return Err(Failure::invalid(
                    "a paused or stopped goal stays until the user resumes or ends it",
                ));
            }
            if get(manager, &to)?.is_some() {
                return Err(Failure::invalid(format!("session {to} has a goal already")));
            }
            put(manager, &to, Some(&goal))?;
            put(manager, session, None)?;
            return Ok((Some(goal), next));
        }
        Op::Update {
            progress,
            item,
            evidence,
            run,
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
                tick(manager, session, &mut goal, item, evidence, run)?;
            }
            Some(goal)
        }
        Op::Settle {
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
            goal.limits = 0;
            let mut said = scrub::head(&scrub::redact(&said), 300).to_string();
            let found = run.as_deref().map(|id| manager.get(id));
            // The check behind another shell prefix than the one the goal was set with
            // could never meet it: the user is asked, and no turn is spent.
            if let (Some(check), Some(Ok(r))) = (&goal.check, &found)
                && r.session.as_deref() == Some(session)
                && r.task.ends_with(&format!("\n{check}"))
                && !takes(&goal, check, &r.task)
            {
                goal.state = State::Paused;
                goal.reason =
                    Some("the check command changed since the goal was set (shell prefix?)".into());
                put(manager, session, Some(&goal))?;
                return Ok((Some(goal), next));
            }
            // The core decides: the caller's word meets nothing.
            let met = match (&goal.check, found) {
                (Some(check), Some(Ok(r))) => {
                    let proved = proves(&goal, session, check, &r);
                    if !proved && r.status == RunStatus::Succeeded && r.exit_code == Some(0) {
                        said.push_str("; not a run of the goal's check where it works");
                    }
                    proved
                }
                (Some(_), _) => false,
                (None, _) => match &seen.ci {
                    Some((at, Some(commit))) if goal.ci && *at == goal.started_at => {
                        let fresh = goal.head.as_ref() != Some(commit);
                        if !fresh {
                            said.push_str("; on the commit the goal began with, so no new work");
                        }
                        fresh
                    }
                    _ => false,
                },
            };
            if goal.check.is_some() || goal.ci {
                // Kept as a digest: it holds the end of a check's output.
                let signature = Instruction::digest(&signature);
                goal.same = match !met && signature == goal.signature {
                    true => goal.same + 1,
                    false => 0,
                };
                goal.signature = signature;
                goal.checks.push(Check {
                    at: crate::now(),
                    said,
                    passed: met,
                });
                let extra = goal.checks.len().saturating_sub(CHECKS);
                goal.checks.drain(..extra);
            }
            next = settle(&mut goal, tools, tokens, continued, met, crate::now());
            Some(goal)
        }
    };
    put(manager, session, goal.as_ref())?;
    Ok((goal, next))
}

/// Whether `r` is a run of `command` as the user approved it (behind the session's
/// shell prefix, if any), in `session`, where the goal works, begun at or after the
/// second the goal was set (times have one-second resolution), that exited 0.
fn proves(goal: &Goal, session: &str, command: &str, r: &RunRecord) -> bool {
    r.action == Action::Job
        && takes(goal, command, &r.task)
        && r.cwd == goal.cwd
        && r.session.as_deref() == Some(session)
        && r.created_at >= goal.started_at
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
        if !proves(goal, session, command, &manager.get(id)?) {
            return Err(Failure::invalid(format!(
                "run {id} is no run of `{command}` where the goal works, in this session, \
                 begun after the goal was set, that exited 0; nothing was ticked"
            )));
        }
        evidence = format!("{evidence} (run {id})");
    }
    let entry = &mut goal.items[at];
    (entry.done, entry.evidence, entry.verified) = (true, Some(evidence), run.is_some());
    Ok(())
}

/// The fixed rules after a turn of an active goal.
fn settle(goal: &mut Goal, tools: u32, tokens: u64, continued: bool, met: bool, now: i64) -> Next {
    goal.turns += 1;
    goal.tokens += tokens;
    let listed = !goal.items.is_empty();
    let verified = goal.items.iter().all(|i| i.done && i.verified);
    // Criteria alone need every one verified; with a check, the check decides.
    let checked = goal.check.is_some() || goal.ci;
    if met || (!checked && listed && verified) {
        goal.state = State::Met;
        return Next::Met;
    }
    goal.idle = match continued && tools == 0 {
        true => goal.idle + 1,
        false => 0,
    };
    let (stop, next) = if goal.idle >= IDLE {
        let why = format!("{IDLE} continuations in a row called no tool");
        (why, Next::Stopped)
    } else if goal.same + 1 >= SAME_FAILS {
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
            done: false,
            evidence: None,
            verified: false,
        };
        Goal {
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
