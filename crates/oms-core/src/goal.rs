//! The goal a user set for one Pi session with `/oms goal`. The core keeps it, so
//! that it outlives /reload and moves with a handoff, and judges it by fixed rules:
//! the caller's check (a command's exit code, the commit's CI) or a checklist whose
//! items are ticked with evidence. No model judges it.
use crate::{
    billing,
    provider::{self, ModelInfo},
    runs::{Manager, PARK_LIMIT},
    scrub,
    types::{Failure, Result, RunStatus},
};
use serde::{Deserialize, Serialize};

/// Turns when the user names no limit.
pub const TURNS: u32 = 20;
/// Continuations in a row without a tool call that stop a goal.
const IDLE: u32 = 3;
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Goal {
    pub condition: String,
    /// A command whose exit code 0 meets it.
    pub check: Option<String>,
    /// Passed checks of the commit checked out meet it.
    pub ci: bool,
    /// Without a check: the parts of the condition, each to be ticked.
    pub items: Vec<Item>,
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
    /// Continuations in a row that called no tool.
    pub idle: u32,
    /// What the last check said.
    pub last: Option<String>,
    pub started_at: i64,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Set {
        cwd: String,
        condition: String,
        check: Option<String>,
        #[serde(default)]
        ci: bool,
        turns: Option<u32>,
        tokens: Option<u64>,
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
    Resume,
    Clear,
    /// A handoff: the goal goes on in the session `to`.
    Move {
        to: String,
    },
    /// Ticks item `item`, counted from 1. `run` is evidence that can be checked.
    Tick {
        item: usize,
        evidence: String,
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
    },
}

#[derive(Deserialize)]
pub struct Update {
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
    /// A turn or token limit: the model says what is left.
    Capped,
    Stopped,
}

pub fn get(manager: &Manager, session: &str) -> Option<Goal> {
    let text = manager.store.recall("goal", &[session])?;
    serde_json::from_str(&text).ok()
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

pub async fn update(manager: &Manager, up: Update) -> Result<(Option<Goal>, Next)> {
    let session = up.session.as_str();
    let found = get(manager, session);
    let none = || Failure::invalid("no goal is set; only the user sets one, with /oms goal");
    let mut next = Next::None;
    let goal = match up.op {
        Op::Set {
            cwd,
            condition,
            check,
            ci,
            turns,
            tokens,
        } => {
            let condition = text("a goal", &condition)?;
            let check = check.map(|c| text("a check", &c)).transpose()?;
            let items = match (&check, ci) {
                (None, false) => condition
                    .split(';')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .take(20)
                    .map(|t| Item {
                        text: t.into(),
                        done: false,
                        evidence: None,
                        verified: false,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Some(Goal {
                condition,
                check,
                ci,
                items,
                cwd,
                state: State::Active,
                reason: None,
                until: None,
                turns: 0,
                max_turns: turns.unwrap_or(TURNS).clamp(1, 1000),
                tokens: 0,
                max_tokens: tokens.filter(|t| *t > 0),
                idle: 0,
                last: None,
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
            if goal.state == State::Met {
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
        Op::Resume => {
            let mut goal = found.ok_or_else(none)?;
            if goal.state == State::Met {
                return Err(Failure::invalid("this goal was met; set a new one"));
            }
            if goal.state == State::Stopped {
                // Another budget, as for a new goal.
                (goal.turns, goal.tokens, goal.idle) = (0, 0, 0);
            }
            (goal.state, goal.reason, goal.until) = (State::Active, None, None);
            Some(goal)
        }
        Op::Clear => None,
        Op::Move { to } => {
            let goal = found.ok_or_else(none)?;
            put(manager, &to, Some(&goal))?;
            put(manager, session, None)?;
            return Ok((Some(goal), next));
        }
        Op::Tick {
            item,
            evidence,
            run,
        } => {
            let mut goal = found.ok_or_else(none)?;
            let count = goal.items.len();
            let started = goal.started_at;
            let Some(entry) = item.checked_sub(1).and_then(|at| goal.items.get_mut(at)) else {
                return Err(Failure::invalid(match count {
                    0 => "this goal has no checklist; its check decides".to_string(),
                    n => format!("item must be 1 to {n}"),
                }));
            };
            let mut evidence = text("evidence", &evidence)?;
            if let Some(id) = &run {
                let r = manager.get(id)?;
                let good = r.status == RunStatus::Succeeded
                    && r.exit_code.is_none_or(|c| c == 0)
                    && r.finished_at.is_some_and(|at| at >= started);
                if !good {
                    let how = format!("{:?}", r.status).to_lowercase();
                    return Err(Failure::invalid(format!(
                        "run {id} did not succeed after the goal was set ({how}); nothing was ticked"
                    )));
                }
                evidence = format!("{evidence} (run {id})");
            }
            (entry.done, entry.evidence, entry.verified) = (true, Some(evidence), run.is_some());
            Some(goal)
        }
        Op::Settle {
            tools,
            tokens,
            continued,
            met,
            said,
        } => {
            let mut goal = match found {
                Some(goal) if goal.state == State::Active => goal,
                other => return Ok((other, next)),
            };
            next = settle(&mut goal, tools, tokens, continued, met, said);
            Some(goal)
        }
    };
    put(manager, session, goal.as_ref())?;
    Ok((goal, next))
}

/// The fixed rules after a turn of an active goal.
fn settle(
    goal: &mut Goal,
    tools: u32,
    tokens: u64,
    continued: bool,
    met: bool,
    said: String,
) -> Next {
    goal.turns += 1;
    goal.tokens += tokens;
    let ticked = goal.items.iter().filter(|i| i.done).count();
    let listed = !goal.items.is_empty();
    goal.last = Some(match listed {
        true => format!("{ticked} of {} items ticked", goal.items.len()),
        false => scrub::head(&scrub::redact(&said), 300).to_string(),
    });
    if met || (listed && ticked == goal.items.len()) {
        goal.state = State::Met;
        return Next::Met;
    }
    goal.idle = if continued && tools == 0 {
        goal.idle + 1
    } else {
        0
    };
    let (stop, next) = if goal.idle >= IDLE {
        (
            format!("{IDLE} continuations in a row called no tool"),
            Next::Stopped,
        )
    } else if goal.turns >= goal.max_turns {
        (format!("{} turns", goal.max_turns), Next::Capped)
    } else if goal.max_tokens.is_some_and(|max| goal.tokens >= max) {
        (format!("{} tokens", goal.tokens), Next::Capped)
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
            condition: "x".into(),
            check: None,
            ci: false,
            items: (0..items).map(item).collect(),
            cwd: "/".into(),
            state: State::Active,
            reason: None,
            until: None,
            turns: 0,
            max_turns: 4,
            tokens: 0,
            max_tokens: Some(1000),
            idle: 0,
            last: None,
            started_at: 0,
        }
    }

    #[test]
    fn a_goal_stops_at_its_limits_and_after_idle_continuations() {
        let mut g = goal(0);
        assert_eq!(
            settle(&mut g, 0, 10, false, false, "exit 1".into()),
            Next::Continue
        );
        assert_eq!(g.idle, 0, "the user's own turn is no continuation");
        assert_eq!(
            settle(&mut g, 2, 10, true, false, "exit 1".into()),
            Next::Continue
        );
        assert_eq!(
            settle(&mut g, 1, 10, true, false, "exit 1".into()),
            Next::Continue
        );
        assert_eq!(
            settle(&mut g, 1, 10, true, false, "exit 1".into()),
            Next::Capped
        );
        assert_eq!(
            (g.state, g.reason.as_deref()),
            (State::Stopped, Some("4 turns"))
        );

        let mut g = goal(0);
        assert_eq!(
            settle(&mut g, 1, 1200, true, false, String::new()),
            Next::Capped
        );
        assert_eq!(g.reason.as_deref(), Some("1200 tokens"));

        let mut g = goal(0);
        g.max_turns = 10;
        for _ in 0..2 {
            assert_eq!(
                settle(&mut g, 0, 0, true, false, String::new()),
                Next::Continue
            );
        }
        assert_eq!(
            settle(&mut g, 0, 0, true, false, String::new()),
            Next::Stopped
        );

        // Met wins over a limit reached in the same turn.
        let mut g = goal(0);
        g.max_turns = 1;
        assert_eq!(settle(&mut g, 0, 0, true, true, "exit 0".into()), Next::Met);
        let mut g = goal(2);
        g.items.iter_mut().for_each(|i| i.done = true);
        assert_eq!(settle(&mut g, 0, 0, true, false, String::new()), Next::Met);
        assert_eq!(g.last.as_deref(), Some("2 of 2 items ticked"));
    }
}
