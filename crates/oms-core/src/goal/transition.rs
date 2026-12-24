//! Apply one operation under the goal lock. External observations are taken by `update` beforehand.

use super::{
    Check, Goal, Item, MAX_TEXT, Next, Op, Request, Seen, State, TURNS, Verification,
    evidence::{matches_check, proves, recheck, takes, tick, validity},
    get, outdated, receipt,
    storage::{goal_file, prune, put},
    text,
};
use crate::{
    billing, github,
    provider::{self, ModelInfo},
    runs::{Manager, PARK_LIMIT},
    scrub,
    types::{Action, Failure, Instruction, Result, RunRecord, RunStatus},
};

const MAX_TURNS: u32 = 50;
/// Continuations in a row without a tool call that stop a goal.
const IDLE: u32 = 3;
/// Failed checks in a row of unchanged work, all ending the same way, that stop a goal.
pub(super) const SAME_FAILS: u32 = 6;
const CHECKS: usize = 10;
/// The least a usage limit pauses a goal, by how many limits in a row met it.
const BACKOFF: [i64; 4] = [60, 300, 900, 3600];
/// The session a handoff came from left its paused or stopped goal behind.
const BEHIND: &str = "goal-behind";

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

pub(super) fn apply(
    manager: &Manager,
    request: Request,
    seen: Seen,
) -> Result<(Option<Goal>, Next)> {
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
            let max_turns = turns.unwrap_or(TURNS);
            if !(1..=MAX_TURNS).contains(&max_turns) {
                return Err(Failure::invalid(format!("turns must be 1 to {MAX_TURNS}")));
            }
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
                max_turns,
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
            // An earlier reset is of another limit than the one it waits for.
            let until = until.map(|at| at.max(now + floor).max(goal.until.unwrap_or(at)));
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
                goal.signature.clear();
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
            let goal = match found {
                Ok(goal) => goal,
                Err(e) if model => return Err(e),
                Err(_) => None,
            };
            let state = goal.as_ref().map(|g| g.state);
            if model && matches!(state, Some(State::Paused | State::Stopped)) {
                return Err(Failure::invalid(
                    "only the user ends a paused or stopped goal, in the Agent Hub (/oms)",
                ));
            }
            // So that a model tired of the work cannot drop it in a turn of its own. Where
            // the goal says when to stop, its word ends the turns, and the user decides.
            match goal {
                Some(mut goal) if model && !asked && goal.state == State::Active => {
                    let Some(when) = &goal.stop_when else {
                        return Err(Failure::invalid(
                            "an active goal is ended only when the user asks for it in a new message, \
                             or in the Agent Hub (/oms)",
                        ));
                    };
                    goal.reason = Some(format!("the model says its stop condition holds: {when}"));
                    goal.state = State::Stopped;
                    Some(goal)
                }
                _ => None,
            }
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
            // Only a failed run of the check can show either. CI, and a client that
            // names no run, are judged by the signature alone.
            let (mut again, mut progress) = (false, false);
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
                        again = goal
                            .checks
                            .iter()
                            .any(|c| c.verification == Verification::Failed && c.run == run);
                        progress = goal
                            .checks
                            .last()
                            .filter(|c| !again && c.verification == Verification::Failed)
                            .and_then(|c| manager.get(c.run.as_deref()?).ok())
                            .is_some_and(|last| new_work(&last, &r));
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
            // The same failed run settled again spends a turn, but is no new attempt.
            if (goal.check.is_some() || goal.ci) && !again {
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
                goal.same = if counts && !progress && signature == goal.signature {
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

/// Whether `run` began on a workspace that the failed run `last` neither began on nor
/// left: what a check writes itself, kept or cleaned up, is no work. A snapshot that is
/// missing, incomplete or of another machine proves nothing.
fn new_work(last: &RunRecord, run: &RunRecord) -> bool {
    let (Some(then), Some(now)) = (&last.workspace_observation, &run.workspace_observation) else {
        return false;
    };
    let (Some(began), Some(left), Some(start)) = (&then.before, &then.after, &now.before) else {
        return false;
    };
    then.machine == now.machine
        && start.index.is_some()
        && [began, left]
            .iter()
            .all(|p| p.index.is_some() && p.changed(start))
}

/// The fixed rules after a turn of an active goal.
pub(super) fn settle(
    goal: &mut Goal,
    tools: u32,
    tokens: u64,
    continued: bool,
    met: bool,
    now: i64,
) -> Next {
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
