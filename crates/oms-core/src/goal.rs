//! A goal of one Pi session: work that goes on across turns until it is met. The
//! main model starts one when the user asks for such work; the core keeps it, so
//! that it outlives /reload and moves with a handoff, and holds it to fixed rules.
//! It is met by the caller's check (a command's exit code, the commit's CI) or by
//! criteria the model ticks with evidence, never by a model's word alone.
use crate::{
    billing,
    provider::{self, ModelInfo},
    runs::{Manager, PARK_LIMIT},
    scrub,
    types::{Failure, Result, RunStatus},
};
use serde::{Deserialize, Serialize};

/// Turns when none are named, and the most a goal gets.
pub const TURNS: u32 = 20;
const MAX_TURNS: u32 = 50;
/// Continuations in a row without a tool call that stop a goal.
const IDLE: u32 = 3;
/// Checks in a row that failed the same way and stop a goal.
const SAME: u32 = 5;
const CHECKS: usize = 10;
const MAX_TEXT: usize = 4000;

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
    pub done: bool,
    pub evidence: Option<String>,
    /// The evidence is a run that succeeded; otherwise it is only claimed.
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
    /// Criteria the model ticks with evidence; all ticked meets it.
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
    /// Failed checks in a row that ended the same way.
    pub same: u32,
    #[serde(default)]
    signature: String,
    /// The last checks, oldest first.
    pub checks: Vec<Check>,
    pub progress: Option<String>,
    pub started_at: i64,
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
        criteria: Vec<String>,
        stop_when: Option<String>,
        turns: Option<u32>,
        tokens: Option<u64>,
        hours: Option<f64>,
        workers: Option<u32>,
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
    Stop {
        reason: String,
    },
    Clear,
    /// A handoff: the goal goes on in the session `to`.
    Move {
        to: String,
    },
    /// Progress in the model's words, and or a criterion, counted from 1, ticked
    /// with evidence; `run` is evidence that can be checked.
    Update {
        progress: Option<String>,
        item: Option<usize>,
        evidence: Option<String>,
        run: Option<String>,
    },
    /// A turn has ended: what it cost and what the caller's check said.
    Settle {
        tools: u32,
        tokens: u64,
        #[serde(default)]
        continued: bool,
        #[serde(default)]
        met: bool,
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

pub fn get(manager: &Manager, session: &str) -> Option<Goal> {
    let text = manager.store.recall("goal", &[session])?;
    serde_json::from_str(&text).ok()
}

/// How many agents the active goal of `session` lets run at once, if it says.
pub fn workers(manager: &Manager, session: &str) -> Option<u32> {
    get(manager, session)
        .filter(|g| g.state == State::Active)?
        .max_workers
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

fn text(what: &str, value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > MAX_TEXT {
        return Err(Failure::invalid(format!(
            "{what} must be 1 to {MAX_TEXT} bytes"
        )));
    }
    Ok(scrub::redact(value).into_owned())
}

pub async fn update(manager: &Manager, request: Request) -> Result<(Option<Goal>, Next)> {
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
        } => {
            if found.as_ref().is_some_and(|g| g.state == State::Active) {
                return Err(Failure::invalid(
                    "a goal is active already; clear it first if the user wants another",
                ));
            }
            let check = check.map(|c| text("check", &c)).transpose()?;
            if check.is_some() && ci {
                return Err(Failure::invalid("give a check command or ci, not both"));
            }
            let items = criteria.iter().take(20).map(|c| text("a criterion", c));
            let items = items
                .map(|t| {
                    t.map(|text| Item {
                        text,
                        done: false,
                        evidence: None,
                        verified: false,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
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
            Some(Goal {
                objective: text("objective", &objective)?,
                check,
                ci,
                items,
                stop_when: stop_when.map(|s| text("stop_when", &s)).transpose()?,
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
                signature: String::new(),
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
            let mut goal = found.ok_or_else(none)?;
            if matches!(goal.state, State::Met | State::Stopped) {
                return Ok((Some(goal), next));
            }
            let mut reason = scrub::head(&scrub::redact(&reason), 300).to_string();
            let until = match (limit, until) {
                (false, _) => None,
                (true, Some(at)) => Some(at),
                (true, None) => main_provider.as_deref().and_then(|p| reset_of(manager, p)),
            };
            goal.until = until.filter(|at| at - crate::now() <= PARK_LIMIT);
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
            let mut goal = found.ok_or_else(none)?;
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
            let mut goal = found.ok_or_else(none)?;
            if goal.state != State::Met {
                goal.state = State::Stopped;
                goal.reason = Some(text("reason", &reason)?);
            }
            Some(goal)
        }
        Op::Clear => None,
        Op::Move { to } => {
            let goal = found.ok_or_else(none)?;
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
            let mut goal = found.ok_or_else(none)?;
            if let Some(progress) = progress {
                goal.progress = Some(text("progress", &progress)?);
            }
            if let Some(item) = item {
                tick(manager, &mut goal, item, evidence, run)?;
            }
            Some(goal)
        }
        Op::Settle {
            tools,
            tokens,
            continued,
            met,
            said,
            signature,
        } => {
            let mut goal = match found {
                Some(goal) if goal.state == State::Active => goal,
                other => return Ok((other, next)),
            };
            let passed = met || goal.check.is_none() && !goal.ci;
            if goal.check.is_some() || goal.ci {
                goal.same = match !met && signature == goal.signature {
                    true => goal.same + 1,
                    false => 0,
                };
                goal.signature = signature;
                let said = scrub::head(&scrub::redact(&said), 300).to_string();
                goal.checks.push(Check {
                    at: crate::now(),
                    said,
                    passed,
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

fn tick(
    manager: &Manager,
    goal: &mut Goal,
    item: usize,
    evidence: Option<String>,
    run: Option<String>,
) -> Result<()> {
    let count = goal.items.len();
    let started = goal.started_at;
    let Some(entry) = item.checked_sub(1).and_then(|at| goal.items.get_mut(at)) else {
        return Err(Failure::invalid(match count {
            0 => "this goal has no criteria; its check decides".to_string(),
            n => format!("item must be 1 to {n}"),
        }));
    };
    let mut evidence = text("evidence", evidence.as_deref().unwrap_or_default())?;
    if let Some(id) = &run {
        let r = manager.get(id)?;
        let good = r.status == RunStatus::Succeeded
            && r.exit_code.is_none_or(|c| c == 0)
            && r.finished_at.is_some_and(|at| at >= started);
        if !good {
            let how = format!("{:?}", r.status).to_lowercase();
            return Err(Failure::invalid(format!(
                "run {id} did not succeed after the goal was started ({how}); nothing was ticked"
            )));
        }
        evidence = format!("{evidence} (run {id})");
    }
    (entry.done, entry.evidence, entry.verified) = (true, Some(evidence), run.is_some());
    Ok(())
}

/// The fixed rules after a turn of an active goal.
fn settle(goal: &mut Goal, tools: u32, tokens: u64, continued: bool, met: bool, now: i64) -> Next {
    goal.turns += 1;
    goal.tokens += tokens;
    let listed = !goal.items.is_empty();
    let ticked = goal.items.iter().all(|i| i.done);
    // Criteria alone need every tick; with a check, the check decides.
    let checked = goal.check.is_some() || goal.ci;
    if met || (!checked && listed && ticked) {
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
    } else if goal.same >= SAME {
        let why = format!("the check failed the same way {} times in a row", SAME + 1);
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

/// When the plan behind Pi's own model resets, as far as an account of the same
/// vendor tells; Pi's login need not be one of them.
fn reset_of(manager: &Manager, main_provider: &str) -> Option<i64> {
    let vendor = provider::vendor(main_provider)?;
    let any = ModelInfo::named("");
    let statuses = manager
        .ids()
        .into_iter()
        .filter_map(|id| manager.kept_status(id));
    let same = statuses.filter(|s| provider::vendor(&s.provider) == Some(vendor));
    same.filter_map(|s| billing::resets(&manager.cfg, &s, &any))
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn goal(items: usize) -> Goal {
        let item = |n| Item {
            text: format!("part {n}"),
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
            signature: String::new(),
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
        (g.max_turns, g.same) = (10, SAME);
        assert_eq!(settle(&mut g, 1, 0, true, false, 0), Next::Stopped);
        assert_eq!(
            g.reason.as_deref(),
            Some("the check failed the same way 6 times in a row")
        );

        // Met wins over a limit reached in the same turn.
        let mut g = goal(0);
        g.max_turns = 1;
        assert_eq!(settle(&mut g, 0, 0, true, true, 0), Next::Met);
        // Criteria alone: all ticked meets it; with a check, the check decides.
        let mut g = goal(2);
        g.items.iter_mut().for_each(|i| i.done = true);
        assert_eq!(settle(&mut g, 1, 0, true, false, 0), Next::Continue);
        g.check = None;
        assert_eq!(settle(&mut g, 1, 0, true, false, 0), Next::Met);
    }
}
