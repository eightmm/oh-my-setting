use super::transition::{SAME_FAILS, settle};
use super::*;

fn goal(items: usize) -> Goal {
    let item = |n| Item {
        text: format!("part {n}"),
        command: None,
        worker: None,
        remote: None,
        proof: None,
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
