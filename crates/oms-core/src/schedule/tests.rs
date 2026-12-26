use super::*;
use super::{
    clock::daily,
    dispatch::{agent_due, going},
};
use crate::types::RunRecord;
use std::process::Command;

/// New York's rules of 2026: EDT from 8 March 07:00 UTC to 1 November 06:00 UTC.
fn new_york(t: i64) -> Result<i64> {
    Ok(if (1_772_953_200..1_793_512_800).contains(&t) {
        -4 * 3600
    } else {
        -5 * 3600
    })
}
fn utc(text: &str) -> i64 {
    moment(text, &|_| Ok(0)).unwrap()
}
fn nobody(_: &str) -> Result<Option<Going>> {
    Ok(None)
}
fn unread(_: &str) -> Result<Option<Going>> {
    Err(Failure::new(FailureKind::Unknown, "not now"))
}

fn schedule(add: Add, now: i64) -> Schedule {
    let add = Add {
        cwd: std::env::temp_dir().display().to_string(),
        ..add
    };
    let mut s = plan(add, Facts::default(), now, &new_york).unwrap();
    s.approved = true;
    s
}

fn look(
    all: &mut Vec<Schedule>,
    now: i64,
    run: &dyn Fn(&str) -> Result<Option<Going>>,
) -> Vec<Start> {
    let checks = HashMap::new();
    claim(
        all,
        &Seen {
            now,
            agents: true,
            run,
            watched: &HashMap::new(),
            confirmed: &HashMap::new(),
            checks: &checks,
            offset: &new_york,
        },
    )
}

#[test]
fn a_daily_time_is_local_across_a_change_of_clocks_and_fires_once_on_each_date() {
    let at = |t: &str| daily("09:00", &[], utc(t), &new_york).unwrap();
    // 09:00 EST is 14:00 UTC, 09:00 EDT 13:00 UTC.
    assert_eq!(at("2026-03-07T12:00Z"), utc("2026-03-07T14:00Z"));
    assert_eq!(at("2026-03-07T14:00:05Z"), utc("2026-03-08T13:00Z"));
    // On the day the clock repeats 01:00-02:00, 01:30 comes once.
    let first = daily("01:30", &[], utc("2026-11-01T04:00Z"), &new_york).unwrap();
    assert_eq!(first, utc("2026-11-01T05:30Z"));
    let next = daily("01:30", &[], first + 5, &new_york).unwrap();
    assert_eq!(next, utc("2026-11-02T06:30Z"));
    // Nor in the second pass of that hour, when the first one's 01:30 lies behind.
    let again = daily("01:30", &[], utc("2026-11-01T06:10Z"), &new_york).unwrap();
    assert_eq!(again, utc("2026-11-02T06:30Z"));
    let sunday = daily("01:30", &[Day::Sun], utc("2026-11-01T06:10Z"), &new_york).unwrap();
    assert_eq!(sunday, utc("2026-11-08T06:30Z"));
    // East of UTC too the first of a repeated time counts: Berlin's CEST ends at 01:00 UTC.
    let berlin = |t| {
        Ok(if t < utc("2026-10-25T01:00Z") {
            2 * 3600
        } else {
            3600
        })
    };
    let twice = moment("2026-10-25T02:30", &berlin).unwrap();
    assert_eq!(twice, utc("2026-10-25T00:30Z"));
    // A time the clock skips comes an hour later.
    let skipped = daily("02:30", &[], utc("2026-03-08T05:00Z"), &new_york).unwrap();
    assert_eq!(skipped, utc("2026-03-08T07:30Z"));
    // Only on the days asked for: 7 March 2026 is a Saturday.
    let monday = daily("09:00", &[Day::Mon], utc("2026-03-07T12:00Z"), &new_york).unwrap();
    assert_eq!(monday, utc("2026-03-09T13:00Z"));
    assert_eq!(
        moment("2026-07-01T09:00", &new_york).unwrap(),
        utc("2026-07-01T13:00Z")
    );
    assert_eq!(
        moment("2026-07-01T09:00+09:00", &new_york).unwrap(),
        utc("2026-07-01T00:00Z")
    );
    assert!(moment("tomorrow", &new_york).is_err());
}

#[test]
fn the_local_clock_is_read_from_date_with_a_posix_zone() {
    let read = |t: i64| {
        let out = Command::new("date")
            .env("TZ", "EST5EDT,M3.2.0,M11.1.0")
            .args(["-d", &format!("@{t}"), "+%z"])
            .output();
        let text = String::from_utf8(out.unwrap().stdout).unwrap();
        let sign = if text.starts_with('-') { -1 } else { 1 };
        sign * (text[1..3].parse::<i64>().unwrap() * 3600 + text[3..5].parse::<i64>().unwrap() * 60)
    };
    for t in [
        utc("2026-03-07T12:00Z"),
        utc("2026-07-01T12:00Z"),
        utc("2026-11-01T05:30Z"),
        utc("2026-11-01T06:30Z"),
    ] {
        assert_eq!(read(t), new_york(t).unwrap(), "at {t}");
    }
    assert!(local_offset(0).is_ok());
}

#[test]
fn each_due_time_fires_once_and_a_missed_one_once_late() {
    let now = utc("2026-07-01T12:00Z");
    let mut all = vec![schedule(
        Add {
            every_minutes: Some(60),
            remind: Some("look".into()),
            ..Add::default()
        },
        now,
    )];
    assert!(look(&mut all, now, &nobody).is_empty());
    assert_eq!(all[0].history.len(), 0);
    // Asleep for five hours: one fire, late, and the next one ahead, not a backlog.
    let later = now + 5 * 3600 + 120;
    look(&mut all, later, &nobody);
    look(&mut all, later, &nobody);
    let s = &all[0];
    assert_eq!((s.history.len(), s.fires, s.pending.len()), (1, 1, 1));
    assert_eq!(s.history[0].due, now + 3600);
    assert_eq!(s.history[0].late_secs, later - now - 3600);
    assert_eq!(s.next_due, Some(now + 6 * 3600));
    assert!(quiet(&all, later));
    assert!(!quiet(&all, now + 6 * 3600));
}

#[test]
fn immediate_approval_is_single_use_even_after_expiry_and_pruning() {
    let root = std::env::temp_dir().join(format!("oms-v2-approve-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let store = Store::open(&root).unwrap();
    let client = Client::default();
    let plan = schedule(
        Add {
            session: Some("one".into()),
            in_minutes: Some(0),
            task: Some("once".into()),
            ..Add::default()
        },
        crate::now(),
    );
    let given = client.preview(&plan.id, "shown").unwrap();
    let confirm = || client.confirm(&store, plan.clone(), &given, "shown");
    *lock(&client.previews).get_mut(&given).unwrap() -= Duration::from_secs(601);
    assert!(confirm().is_err());
    assert!(load(&store).unwrap().is_empty());
    client.preview(&plan.id, "shown").unwrap();
    std::thread::scope(|scope| {
        let other = scope.spawn(confirm);
        let here = confirm();
        assert!(other.join().unwrap().is_ok() || here.is_ok());
    });
    assert_eq!(load(&store).unwrap().len(), 1);
    assert_eq!(confirm().unwrap().id, plan.id);
    change(&store, |all| {
        all.clear();
        Ok(())
    })
    .unwrap();
    assert!(confirm().is_err());
    assert!(load(&store).unwrap().is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn two_cores_then_a_restart_never_replay_a_claimed_due_time() {
    let root = std::env::temp_dir().join(format!("oms-v2-claim-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let now = utc("2026-07-01T12:00Z");
    let work = schedule(
        Add {
            cwd: root.display().to_string(),
            every_minutes: Some(10),
            task: Some("check CI".into()),
            ..Add::default()
        },
        now,
    );
    add(&Store::open(&root).unwrap(), work, true).unwrap();
    let due = now + 600;
    let tick = |at| {
        change(&Store::open(&root).unwrap(), |all| {
            Ok(look(all, at, &nobody))
        })
        .unwrap()
    };
    let gate = std::sync::Barrier::new(2);
    let race = || {
        gate.wait();
        tick(due)
    };
    std::thread::scope(|scope| {
        let other = scope.spawn(race);
        assert_eq!(race().len() + other.join().unwrap().len(), 1);
    });
    // The winner died between saving its claim and attaching a run.
    assert!(tick(due + 1).is_empty());
    assert!(tick(due + 600).is_empty());
    assert!(tick(due + LOST + 1).is_empty());
    let next = tick(due + 1200);
    assert_eq!((next.len(), next[0].due), (1, due + 1200));
    let book = load(&Store::open(&root).unwrap()).unwrap();
    let history: Vec<_> = book[0].history.iter().map(|f| f.outcome).collect();
    assert_eq!(
        history,
        [Outcome::Lost, Outcome::Skipped, Outcome::Starting]
    );
    assert!(book[0].pending.contains(&due));
    fs::remove_dir_all(root).unwrap();
}

fn recovering(_: &str) -> Result<Option<Going>> {
    Ok(Some(Going {
        status: RunStatus::Interrupted,
        live: false,
        why: None,
        artifacts_verified: false,
        slurm: false,
        attempt: None,
        orphan: true,
    }))
}

#[test]
fn a_run_is_gone_with_its_directory_and_not_for_a_record_that_cannot_be_read() {
    let root = std::env::temp_dir().join(format!("oms-v2-known-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let store = Store::open(&root).unwrap();
    let id = store.new_id().unwrap();
    let why = || going(&store, &id).unwrap_err().message;
    assert!(why().contains("No such file"), "{}", why());
    let (mode, task) = (crate::types::Mode::ReadOnly, "x".to_string());
    let mut run = RunRecord::new(id.clone(), Action::Ask, mode, task, "/p".into());
    run.enter(RunStatus::Running);
    store.save(&run).unwrap();
    assert!(going(&store, &id).unwrap().unwrap().live);
    fs::write(store.dir(&id).join("run.json"), "{").unwrap();
    assert!(why().contains(&id), "{}", why());
    // Nor when nobody may look whether it is there, which stops no root.
    if !rustix::process::geteuid().is_root() {
        use std::os::unix::fs::PermissionsExt;
        let runs = |mode| fs::set_permissions(root.join("runs"), fs::Permissions::from_mode(mode));
        runs(0).unwrap();
        let why = going(&store, &id);
        runs(0o700).unwrap();
        assert!(why.unwrap_err().message.contains("Permission denied"));
    }
    fs::remove_dir_all(store.dir(&id)).unwrap();
    assert!(going(&store, &id).unwrap().is_none());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn agent_work_is_claimed_once_and_skipped_for_as_long_as_its_run_goes() {
    let now = utc("2026-07-01T12:00Z");
    let add = Add {
        every_minutes: Some(10),
        task: Some("check CI".into()),
        ..Add::default()
    };
    let mut all = vec![schedule(add, now)];
    assert_eq!(
        all[0].until,
        Some(now + DEFAULT_END),
        "recurring agent work ends in a week"
    );
    // One that would end before it starts is refused, not stored to end unused.
    let weekly = |until: Option<i64>| Add {
        every_minutes: Some(7 * 1440),
        task: Some("check CI".into()),
        cwd: std::env::temp_dir().display().to_string(),
        until: until.map(Moment::Epoch),
        ..Add::default()
    };
    let refused = plan(weekly(None), Facts::default(), now, &new_york).unwrap_err();
    assert!(refused.message.contains("before it first starts"));
    let month = plan(
        weekly(Some(now + 30 * 86_400)),
        Facts::default(),
        now,
        &new_york,
    );
    assert_eq!(month.unwrap().next_due, Some(now + 7 * 86_400));
    let checks = HashMap::new();
    let only_reminders = Seen {
        now: now + 600,
        agents: false,
        run: &nobody,
        watched: &HashMap::new(),
        confirmed: &HashMap::new(),
        checks: &checks,
        offset: &new_york,
    };
    assert!(
        claim(&mut all, &only_reminders).is_empty(),
        "a core leaves agent work to the tick"
    );
    let starts = look(&mut all, now + 600, &nobody);
    assert_eq!((starts.len(), starts[0].request.paid.is_none()), (1, true));
    assert_eq!(starts[0].request.task, "check CI");
    assert!(
        look(&mut all, now + 600, &nobody).is_empty(),
        "claimed once"
    );
    let s = &mut all[0];
    s.history[0].outcome = Outcome::Started;
    s.history[0].run = Some("r1".into());
    let going = |_: &str| {
        Ok(Some(Going {
            status: RunStatus::Running,
            live: true,
            why: None,
            artifacts_verified: false,
            slurm: false,
            attempt: None,
            orphan: false,
        }))
    };
    // However long it goes, no second one starts, and the skips are one entry.
    for n in 2..60 {
        assert!(look(&mut all, now + n * 600, &going).is_empty(), "look {n}");
    }
    let skips = &all[0].history[1];
    assert_eq!(
        (all[0].history.len(), skips.outcome, skips.count),
        (2, Outcome::Skipped, 58)
    );
    // Losing the owner is not permission to overlap its unfinished run.
    let mut pending = all.clone();
    assert!(
        look(&mut pending, now + 60 * 600, &recovering).is_empty(),
        "overlap during recovery"
    );
    assert_eq!((pending[0].fires, pending[0].history[1].count), (1, 59));
    // Nor is a record that nobody can read just now, of which nothing is told.
    let said = |s: &Schedule, at: usize| s.history[at].note.clone().unwrap_or_default();
    let why = "its run's record could not be read (not now)";
    let mut dark = all.clone();
    dark[0].until = None;
    assert!(look(&mut dark, now + 60 * 600, &unread).is_empty());
    let s = &dark[0];
    assert_eq!((s.history[0].outcome, s.fires), (Outcome::Started, 1));
    assert_eq!((said(s, 0).as_str(), s.pending.len()), (why, 0));
    assert_eq!(said(s, 1), format!("r1 may still go on: {why}"));
    let mut back = dark.clone();
    look(&mut back, now + 61 * 600, &going);
    assert_eq!(back[0].history[0].note, None, "it can be read again");
    assert_eq!(said(&back[0], 1), "r1 still went on");
    // A deadline cannot prove a queued or retried run stopped. End the schedule,
    // not the worker, and never start another while its status is unknown.
    let last = now + 600 + UNREAD;
    assert!(look(&mut dark, last, &unread).is_empty());
    assert_eq!(dark[0].pending.len(), 0);
    assert!(look(&mut dark, last + 600, &unread).is_empty());
    assert!(look(&mut dark, last + 1200, &going).is_empty());
    let s = &dark[0];
    assert_eq!((s.state, s.next_due, s.fires), (State::Failed, None, 1));
    assert_eq!(
        (s.history[0].outcome, said(s, 0).as_str(), &s.pending),
        (Outcome::Lost, why, &vec![now + 600])
    );
    // A pruned one had ended.
    let mut pruned = all.clone();
    assert_eq!(look(&mut pruned, now + 60 * 600, &nobody).len(), 1);
    assert_eq!(pruned[0].history[0].outcome, Outcome::Lost);
    assert_eq!(said(&pruned[0], 0), "its run's record is gone");
    let ended = |_: &str| {
        Ok(Some(Going {
            status: RunStatus::Succeeded,
            live: false,
            why: None,
            artifacts_verified: false,
            slurm: false,
            attempt: None,
            orphan: false,
        }))
    };
    assert_eq!(look(&mut pending, now + 61 * 600, &ended).len(), 1);
    assert_eq!(look(&mut all, now + 60 * 600, &ended).len(), 1);
    let s = &all[0];
    assert_eq!(
        (s.history[0].outcome, s.history[0].status),
        (Outcome::Ended, Some(RunStatus::Succeeded))
    );
    assert_eq!(s.pending, vec![now + 600]);
    // Stored without the user's yes, it never starts.
    all[0].approved = false;
    assert!(look(&mut all, now + 70 * 600, &ended).is_empty());
    assert_eq!(all[0].state, State::Failed);
}

#[test]
fn approval_events_and_expiry() {
    let now = utc("2026-07-01T12:00Z");
    let once = schedule(
        Add {
            in_minutes: Some(5),
            remind: Some("look".into()),
            ..Add::default()
        },
        now,
    );
    assert!(!once.needs_approval());
    let again = schedule(
        Add {
            daily: Some("9:00".into()),
            remind: Some("look".into()),
            ..Add::default()
        },
        now,
    );
    assert!(again.needs_approval());
    assert_eq!(again.until, None);
    let after = Add {
        after_run: Some("r1".into()),
        remind: Some("look".into()),
        ..Add::default()
    };
    let mut all = vec![schedule(after, now)];
    assert_eq!(
        all[0].until,
        Some(now + DEFAULT_END),
        "a condition ends too"
    );
    let going = |_: &str| {
        Ok(Some(Going {
            status: RunStatus::Running,
            live: true,
            why: None,
            artifacts_verified: false,
            slurm: false,
            attempt: None,
            orphan: false,
        }))
    };
    look(&mut all, now + 60, &going);
    assert_eq!(all[0].fires, 0);
    let ended = |_: &str| {
        Ok(Some(Going {
            status: RunStatus::Failed,
            live: false,
            why: None,
            artifacts_verified: false,
            slurm: false,
            attempt: None,
            orphan: false,
        }))
    };
    let event = schedule(
        Add {
            after_run: Some("r1".into()),
            task: Some("check the result".into()),
            ..Add::default()
        },
        now,
    );
    let mut events = [event];
    let mut seen = Seen {
        now,
        agents: false,
        run: &going,
        watched: &HashMap::new(),
        confirmed: &HashMap::new(),
        checks: &HashMap::new(),
        offset: &new_york,
    };
    assert!(
        !agent_due(&mut events, &seen),
        "a live run needs no detached tick"
    );
    // The owner is gone, but its worker may still be writing. Wait for
    // recovery to say how it ended before either kind of follow-up.
    seen.run = &recovering;
    assert!(
        !agent_due(&mut events, &seen),
        "owner loss is not a terminal event"
    );
    look(&mut all, now + 90, &recovering);
    assert_eq!((all[0].fires, all[0].state), (0, State::Active));
    // Neither is a record that cannot be read; one that was pruned never tells.
    seen.run = &unread;
    assert!(!agent_due(&mut events, &seen), "unreadable is not ended");
    look(&mut all, now + 100, &unread);
    assert_eq!((all[0].fires, all[0].state), (0, State::Active));
    let mut pruned = all.clone();
    look(&mut pruned, now + 110, &nobody);
    assert_eq!((pruned[0].fires, pruned[0].state), (0, State::Failed));
    seen.run = &ended;
    assert!(agent_due(&mut events, &seen));
    assert_eq!(events[0].fires, 0, "only the tick can start the work");
    look(&mut all, now + 120, &ended);
    assert_eq!((all[0].fires, all[0].state), (1, State::Done));
    let key = format!(
        "{}{}",
        "sk-ant-api03-", "abcdefghijklmnopqrstuvwxyz0123456789"
    );
    let secret = Add {
        in_minutes: Some(5),
        remind: Some(format!("token {key}")),
        ..Add::default()
    };
    let add = Add {
        cwd: std::env::temp_dir().display().to_string(),
        ..secret
    };
    assert!(plan(add, Facts::default(), now, &new_york).is_err());
    let mut all = vec![schedule(
        Add {
            every_minutes: Some(5),
            remind: Some("x".into()),
            until: Some(Moment::Epoch(now + 400)),
            ..Add::default()
        },
        now,
    )];
    look(&mut all, now + 400, &nobody);
    assert_eq!(all[0].state, State::Expired);
    all[0].ended_at = Some(now - KEEP - 1);
    all[0].pending.clear();
    look(&mut all, now, &nobody);
    assert!(all.is_empty(), "an old ended schedule goes");
}

#[test]
fn ended_schedules_go_with_their_directory_and_past_the_newest_hundred() {
    let now = utc("2026-07-01T12:00Z");
    let add = || Add {
        in_minutes: Some(5),
        remind: Some("x".into()),
        ..Add::default()
    };
    let mut all: Vec<Schedule> = (0..105)
        .map(|i| {
            let mut s = schedule(add(), now);
            s.end(State::Cancelled, "test", now - 1000 + i as i64);
            s
        })
        .collect();
    let mut gone = schedule(add(), now);
    gone.cwd = "/nonexistent/oms-test-dir".into();
    gone.end(State::Cancelled, "test", now - 10);
    all.push(gone);
    let mut stays = schedule(add(), now);
    stays.cwd = "/nonexistent/oms-test-dir".into();
    stays.end(State::Cancelled, "test", now - 2000);
    stays
        .history
        .push(Fire::new(now - 5, now - 5, Outcome::Started, None));
    all.push(stays);
    look(&mut all, now, &nobody);
    let there = all
        .iter()
        .filter(|s| s.cwd == "/nonexistent/oms-test-dir")
        .collect::<Vec<_>>();
    assert_eq!(
        (there.len(), there[0].ended_at),
        (1, Some(now - 2000)),
        "the one whose directory is gone goes; the one whose run may go on stays"
    );
    let smallest = all
        .iter()
        .filter(|s| s.cwd != "/nonexistent/oms-test-dir")
        .filter_map(|s| s.ended_at)
        .min()
        .unwrap();
    assert_eq!(smallest, now - 1000 + 5);
    assert_eq!(all.len(), 101);
}

#[test]
fn a_watch_needs_distinct_recent_positive_readings_across_passes_and_sessions() {
    let now = 1_800_000_000;
    let watch = || Add {
        cwd: std::env::temp_dir().display().to_string(),
        watch: Some("machine:lab".into()),
        remind: Some("look".into()),
        ..Add::default()
    };
    for bad in [
        Add {
            watch: Some("gpu:lab".into()),
            ..watch()
        },
        Add {
            watch: Some("machine:lab:".into()),
            ..watch()
        },
        Add {
            remind: None,
            task: Some("act".into()),
            ..watch()
        },
        Add {
            until: Some(Moment::Epoch(now + DEFAULT_END + 1)),
            ..watch()
        },
    ] {
        assert!(plan(bad, Facts::default(), now, &new_york).is_err());
    }
    let mut all = vec![schedule(watch(), now)];
    let mut pass = |elapsed: i64, reading: Option<i64>| {
        let watched = HashMap::from([(all[0].id.clone(), reading.map(|v| now + v))]);
        let seen = Seen {
            now: now + elapsed,
            agents: false,
            run: &nobody,
            watched: &watched,
            confirmed: &HashMap::new(),
            checks: &HashMap::new(),
            offset: &new_york,
        };
        assert!(claim(&mut all, &seen).is_empty());
        all = serde_json::from_str(&serde_json::to_string(&all).unwrap()).unwrap();
        all[0].fires
    };
    assert_eq!(pass(0, Some(0)), 0);
    assert_eq!(pass(1, Some(1)), 0);
    assert_eq!(pass(120, Some(0)), 0);
    assert_eq!(pass(240, None), 0);
    assert_eq!(pass(360, Some(360)), 0);
    assert_eq!(pass(480, Some(200)), 0, "stale cache");
    assert_eq!(pass(600, Some(600)), 0);
    assert_eq!(pass(720, Some(720)), 1);
    assert_eq!(pass(840, Some(840)), 1);
}
