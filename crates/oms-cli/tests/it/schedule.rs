//! Work asked for later, through `schedule.*`, the timer's tick and the CLI.
use crate::rig::{Client, ReadOnly, Rig, alive, eventually};
use serde_json::{Value, json};
use std::time::Instant;

fn cwd(rig: &Rig) -> String {
    rig.repo.display().to_string()
}

fn calls(rig: &Rig, start: &str) -> Vec<String> {
    let all = rig.read("calls");
    all.lines()
        .filter(|l| l.starts_with(start))
        .map(Into::into)
        .collect()
}

/// An older core marked unreadable records lost immediately, even for active schedules.
fn old_lost_fire(rig: &Rig, id: &str) {
    let dir = rig.home.join(".local/state/oms/schedules");
    let lock = std::fs::File::options().write(true).open(dir.join("lock"));
    let lock = lock.unwrap();
    lock.lock().unwrap();
    let mut all = rig.schedules();
    let s = all.iter_mut().find(|s| s["id"] == *id).unwrap();
    s["history"][0]["outcome"] = json!("lost");
    s["pending"] = json!([s["history"][0]["due"]]);
    let book = json!({"schema": 1, "schedules": all}).to_string();
    std::fs::write(dir.join("book.json"), book).unwrap();
}

#[test]
fn one_time_reminders_of_a_session_end_after_twenty_in_a_day() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let remind = |session: &str| json!({"session": session, "cwd": cwd(&rig), "in_minutes": 30, "remind": "look again"});
    for at in 0..20 {
        let set = c.call("schedule.set", remind("s1")).unwrap();
        // One that has fired still counts: a reminder can set the next.
        if at == 9 {
            rig.due(1);
            c.call("schedule.list", json!({"session": "s1", "cwd": cwd(&rig)}))
                .unwrap();
            eventually("they fire", || {
                rig.schedules().iter().all(|s| s["state"] == "done")
            });
        }
        assert_eq!(set["needs_approval"], false);
    }
    let error = c.call("schedule.set", remind("s1")).unwrap_err();
    assert_eq!(error["data"]["kind"], "limit_reached", "{error}");
    assert!(error["message"].as_str().unwrap().contains("tell the user"));
    c.call("schedule.set", remind("s2")).unwrap();
    // A day later it may again.
    let dir = rig.home.join(".local/state/oms/schedules");
    let lock = std::fs::File::options().write(true).open(dir.join("lock"));
    let lock = lock.unwrap();
    lock.lock().unwrap();
    let mut all = rig.schedules();
    all[0]["created_at"] = json!(all[0]["created_at"].as_i64().unwrap() - 86_400);
    let book = json!({"schema": 1, "schedules": all}).to_string();
    std::fs::write(dir.join("book.json"), book).unwrap();
    drop(lock);
    c.call("schedule.set", remind("s1")).unwrap();
}

#[test]
fn a_reminder_waits_for_its_session_and_only_one_core_delivers_it() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let remind = json!({"session": "s1", "cwd": cwd(&rig), "in_minutes": 30, "remind": "look at the benchmark"});
    let set = c.call("schedule.set", remind).unwrap();
    assert_eq!(
        set["needs_approval"], false,
        "a one-time reminder needs no yes"
    );
    let id = set["schedule"]["id"].as_str().unwrap().to_string();
    rig.due(200);
    c.call("schedule.list", json!({"session": "s1", "cwd": cwd(&rig)}))
        .unwrap();
    // Only `schedule.list` says which session a core serves.
    let other = json!({"session": "s9", "cwd": cwd(&rig), "in_minutes": 90, "remind": "x", "dry_run": true});
    c.call("schedule.set", other).unwrap();
    let fired = c.until(|n| n["method"] == "schedule.fired");
    let (schedule, fire) = (&fired["params"]["schedule"], &fired["params"]["fire"]);
    assert_eq!(schedule["id"], *id);
    assert_eq!(fire["outcome"], "reminded");
    assert!(
        fire["late_secs"].as_i64().unwrap() >= 200,
        "it says it was late"
    );
    assert_eq!(schedule["do"]["text"], "look at the benchmark");
    let delivered = json!({"id": id, "op": "delivered", "due": fire["due"]});
    let here = json!({"session": "s1", "cwd": cwd(&rig)});
    let mut peer = rig.serve();
    peer.call("schedule.list", here.clone()).unwrap();
    peer.drain(std::time::Duration::from_millis(500));
    assert!(
        peer.notices.iter().all(|n| n["method"] != "schedule.fired"),
        "two cores sent the same reminder"
    );
    assert!(
        peer.call("schedule.set", delivered.clone()).is_err(),
        "an observer cannot acknowledge another core's notice"
    );
    assert_eq!(rig.schedules()[0]["pending"], json!([fire["due"]]));
    // The first process died before Pi saved anything. Its successor can take
    // the outstanding notice, but does not run the schedule again.
    c.child.kill().unwrap();
    c.child.wait().unwrap();
    peer.call("schedule.list", here.clone()).unwrap();
    assert_eq!(peer.until(|n| n["method"] == "schedule.fired"), fired);
    let mut c = peer;
    c.call("schedule.set", delivered).unwrap();
    let all = c.call("schedule.list", json!({"all": true})).unwrap();
    let s = &all["schedules"][0];
    assert_eq!(
        (s["state"].as_str(), s["fires"].as_u64()),
        (Some("done"), Some(1))
    );
    assert_eq!(s["pending"], json!([]));
    let one = c.call("schedule.list", json!({"id": id})).unwrap();
    assert_eq!(one["schedules"][0]["history"].as_array().unwrap().len(), 1);

    // Even in the same directory, /new must not consume an earlier session's work.
    let again = json!({"session": "s1", "cwd": cwd(&rig), "in_minutes": 30, "remind": "rerun it"});
    c.call("schedule.set", again).unwrap();
    c.call("shutdown", json!({})).unwrap();
    assert!(c.child.wait().unwrap().success());
    rig.due(10);
    let mut next = rig.serve();
    next.call("schedule.list", json!({"session": "s2", "cwd": cwd(&rig)}))
        .unwrap();
    next.drain(std::time::Duration::from_millis(500));
    assert!(next.notices.iter().all(|n| n["method"] != "schedule.fired"));
    // Another directory does not get it, even with the same session id.
    let elsewhere = rig.home.join("bin").display().to_string();
    let mut other = rig.serve();
    other
        .call("schedule.list", json!({"session": "s1", "cwd": elsewhere}))
        .unwrap();
    other.drain(std::time::Duration::from_millis(500));
    assert!(
        other
            .notices
            .iter()
            .all(|n| n["method"] != "schedule.fired")
    );
    next.call("schedule.list", here).unwrap();
    let fired = next.until(|n| n["method"] == "schedule.fired");
    assert_eq!(fired["params"]["schedule"]["do"]["text"], "rerun it");
}

#[test]
fn agent_work_needs_the_users_yes_arms_a_minimal_timer_and_each_tick_runs_it_once() {
    let mut rig = Rig::new();
    rig.env.push(("BASH_ENV".into(), "/nonexistent/rc".into()));
    rig.env.push((
        "OPENAI_API_KEY".into(),
        ["sk", "proj", "abcdefghijklmnop"].join("-"),
    ));
    // A proxy URL can include credentials. Only use synthetic values here.
    let proxy = [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
    ];
    for name in proxy {
        rig.env.push((name.into(), "proxy.invalid".into()));
    }
    let mut c = rig.serve();
    let ask = json!({"session": "s1", "cwd": cwd(&rig), "every_minutes": 60, "task": "check the nightly run", "provider": "codex"});
    let refused = c.call("schedule.set", ask.clone()).unwrap_err();
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("needs the user's yes"),
        "{refused}"
    );
    assert!(rig.schedules().is_empty());
    let mut preview = ask.clone();
    preview["dry_run"] = json!(true);
    let shown = c.call("schedule.set", preview).unwrap();
    assert_eq!(shown["needs_approval"], true);
    let until = shown["schedule"]["until"].as_i64().unwrap();
    let created = shown["schedule"]["created_at"].as_i64().unwrap();
    assert_eq!(
        until - created,
        7 * 86_400,
        "recurring agent work ends in a week by default"
    );
    assert!(rig.schedules().is_empty(), "a preview stores nothing");
    // A yes counts only for what its dialog showed.
    let mut yes = ask;
    (yes["approved"], yes["until"]) = (json!(true), json!(until));
    yes["digest"] = json!("0000000000000000");
    let other = c.call("schedule.set", yes.clone()).unwrap_err();
    assert!(
        other["message"]
            .as_str()
            .unwrap()
            .contains("another schedule")
    );
    yes["digest"] = shown["digest"].clone();
    let id = c.call("schedule.set", yes.clone()).unwrap()["schedule"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // Reposting a lost approval reply after a reconnect must not arm a
    // second copy of a recurring workflow, even with a fresh core.
    let mut reopened = rig.serve();
    let replay = reopened.call("schedule.set", yes.clone()).unwrap();
    assert_eq!(replay["schedule"]["id"], id);
    assert_eq!(rig.schedules().len(), 1);
    let mut changed = yes.clone();
    changed["every_minutes"] = json!(5);
    assert!(reopened.call("schedule.set", changed).is_err());
    drop(reopened);
    let armed = calls(&rig, "systemd-run");
    assert_eq!(armed.len(), 1, "{armed:?}");
    let listed: Value = serde_json::from_slice(&rig.cli(&["schedule"]).stdout).unwrap();
    let unit = listed["timer"]["unit"].as_str().unwrap();
    assert!(unit.starts_with("oms-v2-schedule-"), "{listed}");
    for word in [
        "--user",
        &format!("--unit={unit}"),
        "--collect",
        "--setenv=PATH",
        "--setenv=HOME",
        "schedule tick",
    ] {
        assert!(armed[0].contains(word), "{word} in {}", armed[0]);
    }
    // Names only: no value is on the command line.
    for set in armed[0]
        .split(' ')
        .filter_map(|w| w.strip_prefix("--setenv="))
    {
        assert!(!set.contains('='), "{set}");
        assert!(!proxy.contains(&set), "unexpected --setenv={set}");
    }
    let env = rig.read("timer.env");
    for name in proxy {
        assert!(
            !env.lines()
                .any(|line| line.starts_with(&format!("{name}="))),
            "{name}"
        );
    }
    assert!(!env.contains("proxy.invalid") && !armed[0].contains("proxy.invalid"));
    assert!(env.contains("HOME=") && env.contains("PATH="));
    assert!(
        !env.contains("BASH_ENV") && !env.contains("OPENAI_API_KEY"),
        "{env}"
    );
    assert_eq!(listed["timer"]["armed"], true, "{listed}");
    // Paused, it starts again only with the user's yes, whoever asks.
    c.call("schedule.set", json!({"id": id, "op": "pause"}))
        .unwrap();
    let replay = c.call("schedule.set", yes).unwrap();
    assert_eq!(replay["schedule"]["state"], "paused");
    assert_eq!(rig.schedules().len(), 1);
    let resume = json!({"id": id, "op": "resume"});
    let refused = c.call("schedule.set", resume.clone()).unwrap_err();
    assert!(
        refused["message"].as_str().unwrap().contains("yes"),
        "{refused}"
    );
    let mut resume = resume;
    resume["approved"] = json!(true);
    c.call("schedule.set", resume).unwrap();
    // A core leaves the work to the tick.
    rig.due(300);
    c.call("schedule.list", json!({"session": "s1", "cwd": cwd(&rig)}))
        .unwrap();
    c.drain(std::time::Duration::from_millis(500));
    assert!(rig.model_calls().is_empty());

    let tick = rig.cli(&["schedule", "tick"]);
    assert!(tick.status.success(), "{tick:?}");
    assert_eq!(rig.model_calls().len(), 1);
    let s = &rig.schedules()[0];
    let fire = &s["history"][0];
    assert_eq!(
        (fire["outcome"].as_str(), fire["status"].as_str()),
        (Some("ended"), Some("succeeded"))
    );
    assert!(fire["late_secs"].as_i64().unwrap() >= 300);
    assert_eq!(s["pending"], json!([fire["due"]]));
    let run = fire["run"].as_str().unwrap();
    let got = c.call("agent.get", json!({"id": run})).unwrap();
    assert_eq!(
        (got["run"]["session"].as_str(), got["run"]["task"].as_str()),
        (Some("s1"), Some("check the nightly run"))
    );
    // The session hears how it went.
    c.call("schedule.list", json!({"session": "s1", "cwd": cwd(&rig)}))
        .unwrap();
    let told =
        c.until(|n| n["method"] == "schedule.fired" && n["params"]["fire"]["outcome"] == "ended");
    assert_eq!(told["params"]["fire"]["run"], run);

    // Nothing due: no config, login or provider is read, and it ends at once.
    let others = || {
        let all = rig.read("calls");
        let lines = all.lines().filter(|l| !l.starts_with("systemctl"));
        lines.map(String::from).collect::<Vec<_>>()
    };
    let before = others();
    let started = Instant::now();
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    assert!(started.elapsed().as_millis() < 2000);
    assert_eq!(others(), before);

    let cancel = rig.cli(&["schedule", "cancel", &id]);
    assert!(
        String::from_utf8_lossy(&cancel.stdout).contains("cancelled"),
        "{cancel:?}"
    );
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    let stopped = calls(&rig, "systemctl --user stop");
    assert!(
        stopped.iter().any(|l| l.contains(&format!("{unit}.timer"))),
        "{stopped:?}"
    );
}

#[test]
fn immediate_agent_survives_disconnect_and_a_replayed_approval_does_not_run_twice() {
    let rig = Rig::new();
    rig.put("no-systemd", "");
    let mut c = rig.serve();
    let mut ask = json!({"session":"s1", "cwd":cwd(&rig), "in_minutes":0,
        "task":"FAKE=gate check this once", "provider":"codex"});
    assert!(c.call("schedule.set", ask.clone()).is_err());
    ask["dry_run"] = json!(true);
    let shown = c.call("schedule.set", ask.clone()).unwrap();
    assert_eq!(shown["needs_approval"], true);
    ask["dry_run"] = json!(false);
    ask["approved"] = json!(true);
    ask["digest"] = shown["digest"].clone();
    for (key, changed) in [
        ("task", json!("different task")),
        ("session", json!("s2")),
        ("cwd", json!(rig.home)),
        ("provider", json!("claude")),
        ("approved", json!(false)),
    ] {
        let mut other = ask.clone();
        other[key] = changed;
        assert!(c.call("schedule.set", other).is_err(), "{key}");
    }
    let mut stranger = rig.serve();
    assert!(stranger.call("schedule.set", ask.clone()).is_err());
    assert!(rig.model_calls().is_empty());
    let saved = c.call("schedule.set", ask.clone()).unwrap();
    assert_eq!(saved["schedule"]["id"], shown["schedule"]["id"]);
    // No schedule.list to wake a watcher. The tick owns it before Pi goes away.
    c.child.kill().unwrap();
    c.child.wait().unwrap();
    eventually("one call after disconnect", || rig.model_calls().len() == 1);
    let mut back = rig.serve();
    let replayed = back.call("schedule.set", ask).unwrap();
    assert_eq!(replayed["schedule"]["id"], saved["schedule"]["id"]);
    rig.put("open", "");
    eventually("the same run finishes", || {
        let book = rig.schedules();
        book.len() == 1 && book[0]["history"][0]["outcome"] == "ended"
    });
    let book = rig.schedules();
    assert_eq!(book[0]["history"][0]["status"], "succeeded");
    assert_eq!(book[0]["fires"], 1);
    assert_eq!(rig.model_calls().len(), 1);
    back.call("schedule.list", json!({"session":"s1", "cwd":cwd(&rig)}))
        .unwrap();
    let notice = back.until(|n| n["method"] == "schedule.fired");
    assert_eq!(
        notice["params"]["fire"]["run"],
        book[0]["history"][0]["run"]
    );
}

#[test]
fn the_tick_keeps_ownership_through_book_contention_and_another_immediate_request() {
    let rig = Rig::new();
    rig.put("no-systemd", "");
    let mut c = rig.serve();
    let mut ask = json!({"session":"s1", "cwd":cwd(&rig), "in_minutes":30,
        "task":"FAKE=gate first", "provider":"codex"});
    c.approved(&ask);
    c.call("shutdown", json!({})).unwrap();
    rig.due(2);
    let dir = rig.home.join(".local/state/oms/schedules");
    let book = std::fs::File::options()
        .write(true)
        .open(dir.join("lock"))
        .unwrap();
    book.lock().unwrap();
    let mut tick = rig.command().args(["schedule", "tick"]).spawn().unwrap();
    eventually("tick owns the schedule", || {
        std::fs::File::open(dir.join("tick.lock")).is_ok_and(|file| file.try_lock().is_err())
    });
    // Inject a writer stall past the normal interactive lock deadline. A
    // concurrent tick yields: only this owner can take the due work now.
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    std::thread::sleep(std::time::Duration::from_millis(2500));
    drop(book);
    assert!(tick.try_wait().unwrap().is_none(), "lost the only tick");
    eventually("first run", || rig.model_calls().len() == 1);
    let mut c = rig.serve();
    ask["in_minutes"] = json!(0);
    ask["task"] = json!("second");
    let next = c.approved(&ask);
    c.call("shutdown", json!({})).unwrap();
    let start = Instant::now();
    let claimed = || {
        rig.schedules()
            .iter()
            .any(|s| s["id"] == next["id"] && s["fires"] == 1)
    };
    eventually("another tick wakes the owner", || {
        claimed() || start.elapsed().as_secs() >= 10
    });
    let before_release = claimed();
    rig.put("open", "");
    assert!(tick.wait().unwrap().success());
    assert!(
        before_release,
        "owner missed the wake while the first run was live"
    );
    assert_eq!(rig.model_calls().len(), 2);
    assert!(
        rig.schedules()
            .iter()
            .all(|s| s["fires"] == 1 && s["history"][0]["outcome"] == "ended")
    );
}

#[test]
fn a_woken_tick_finishes_its_workers_durable_write_before_retiring() {
    let rig = Rig::new();
    rig.put("no-systemd", "");
    let mut c = rig.serve();
    c.approved(&json!({"session":"s1", "cwd":cwd(&rig), "in_minutes":30,
        "task":"FAKE=gate", "provider":"codex"}));
    c.call("shutdown", json!({})).unwrap();
    rig.due(2);
    let mut tick = rig.command().args(["schedule", "tick"]).spawn().unwrap();
    eventually("one gated worker", || {
        rig.model_calls().len() == 1 && rig.schedules()[0]["history"][0]["run"].is_string()
    });
    let fire = &rig.schedules()[0]["history"][0];
    let id = fire["run"].as_str().unwrap();
    let run = format!(".local/state/oms/runs/{id}");
    let events = format!("{run}/events.jsonl");
    let path = rig.home.join(&events);
    // Keep the original inode and swap in a directory link atomically.
    // A worker can still append its first activity after the gate starts;
    // leaving the path absent even briefly lets it create another log.
    let blocked = path.with_extension("blocked");
    std::fs::hard_link(&path, path.with_extension("kept")).unwrap();
    std::os::unix::fs::symlink(".", &blocked).unwrap();
    std::fs::rename(blocked, &path).unwrap();
    rig.put("open", "");
    eventually(
        "the terminal status is visible before the log retry",
        || {
            rig.read(&format!("{run}/run.json"))
                .contains("\"succeeded\"")
        },
    );
    // A concurrent tick wakes the owner in the middle of persistence.
    // Seeing a terminal status is not the same as finishing the worker.
    rig.put(".local/state/oms/schedules/wake", "");
    eventually("owner made another pass", || {
        rig.schedules()[0]["history"][0]["outcome"] == "ended"
    });
    std::fs::rename(path.with_extension("kept"), &path).unwrap();
    assert!(tick.wait().unwrap().success());
    let mut successes = 0;
    for (i, line) in rig.read(&events).lines().enumerate() {
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(event["seq"], i + 1);
        if event["to"] == "succeeded" {
            successes += 1;
        }
    }
    assert_eq!(successes, 1, "lost or duplicated the terminal event");
    assert_eq!(rig.model_calls().len(), 1);
}

#[test]
fn identical_schedules_due_together_never_share_a_run_or_its_cancellation() {
    let rig = Rig::new();
    rig.put("no-systemd", "");
    let mut c = rig.serve();
    let ask = json!({"session":"s1", "cwd":cwd(&rig), "every_minutes":60,
        "task":"FAKE=gate the same work", "provider":"codex"});
    let first = c.approved(&ask)["id"].clone();
    let second = c.approved(&ask)["id"].clone();
    assert_ne!(first, second);
    rig.due(5);
    // Keep the first run live while the tick tries the second fire.
    let tick = rig.command().args(["schedule", "tick"]).spawn().unwrap();
    eventually("both claims resolved", || {
        rig.schedules().iter().all(|s| {
            matches!(
                s["history"][0]["outcome"].as_str(),
                Some("started" | "refused")
            )
        })
    });
    let all = rig.schedules();
    let refused = all.iter().find(|s| s["history"][0]["outcome"] == "refused");
    if let Some(s) = refused {
        c.call("schedule.set", json!({"id":s["id"], "op":"cancel"}))
            .unwrap();
    }
    // Cancelling the refused schedule must not touch the owner's run.
    rig.put("open", "");
    assert!(tick.wait_with_output().unwrap().status.success());
    let refused = &refused.expect("one fire must refuse the duplicate")["history"][0];
    assert!(refused["run"].is_null());
    assert!(
        refused["note"]
            .as_str()
            .unwrap()
            .contains("started nothing")
    );
    let book = rig.schedules();
    let owner = book
        .iter()
        .find(|s| s["history"][0]["outcome"] == "ended")
        .unwrap();
    assert_eq!(owner["history"][0]["status"], "succeeded");
    assert_eq!(rig.model_calls().len(), 1);
}

#[test]
fn cancelling_during_the_provider_probe_never_dispatches_a_claimed_fire() {
    let rig = Rig::new();
    rig.put("no-systemd", "");
    let held = rig.program(
        "held/codex",
        r#"#!/bin/sh
: > "$HOME/probing"
i=0
while [ ! -f "$HOME/release" ] && [ "$i" -lt 100 ]; do sleep 0.03; i=$((i+1)); done
exec "$HOME/bin/codex" "$@"
"#,
    );
    rig.config(&format!("[providers.codex]\nprogram = {:?}\n", held));
    let mut c = rig.serve();
    let ask = json!({"session":"s1", "cwd":cwd(&rig), "in_minutes":1,
        "task":"do not start", "provider":"codex"});
    let s = c.approved(&ask);
    rig.due(1);
    let mut tick = rig.command().args(["schedule", "tick"]).spawn().unwrap();
    eventually("the tick is probing", || rig.home.join("probing").exists());
    let claim = &rig.schedules()[0]["history"][0];
    assert_eq!(claim["outcome"], "starting");
    assert!(claim["run"].is_null());
    let cancelled = c.call("schedule.set", json!({"id":s["id"],"op":"cancel"}));
    rig.put("release", "");
    assert!(tick.wait().unwrap().success());
    assert!(rig.model_calls().is_empty(), "{cancelled:?}");
    assert_eq!(cancelled.unwrap()["schedule"]["state"], "cancelled");
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    assert!(rig.model_calls().is_empty());
    assert_eq!(rig.schedules()[0]["history"][0]["outcome"], "refused");
    assert_eq!(rig.schedules()[0]["pending"], json!([]));
}

#[test]
fn a_detached_run_can_be_stopped_by_id_from_another_core_and_stays_stopped() {
    let rig = Rig::new();
    rig.put("no-systemd", "");
    let mut c = rig.serve();
    for bad in [
        json!({"session":"s1", "cwd":cwd(&rig), "in_minutes":0, "remind":"not a task"}),
        json!({"cwd":cwd(&rig), "in_minutes":0, "task":"no session"}),
    ] {
        let mut preview = bad;
        preview["dry_run"] = json!(true);
        assert!(c.call("schedule.set", preview).is_err());
    }
    let ask = json!({"session":"s1", "cwd":cwd(&rig), "in_minutes":0,
        "task":"FAKE=gate stop this one", "provider":"codex"});
    let saved = c.approved(&ask);
    c.call("shutdown", json!({})).unwrap();
    eventually("a live detached run", || {
        rig.model_calls().len() == 1 && rig.schedules()[0]["history"][0]["run"].is_string()
    });
    let mut other = rig.serve();
    let listed = other.call("schedule.list", json!({})).unwrap();
    let s = &listed["schedules"][0];
    assert_eq!(s["id"], saved["id"]);
    other
        .call("agent.cancel", json!({"id":s["history"][0]["run"]}))
        .unwrap();
    eventually("a recorded cancellation", || {
        rig.schedules()[0]["history"][0]["status"] == "cancelled"
    });
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    assert_eq!(rig.model_calls().len(), 1);
    assert_eq!(rig.schedules()[0]["fires"], 1);
}

#[test]
fn without_systemd_the_core_hands_due_agent_work_to_a_tick_that_outlives_it() {
    let rig = Rig::new();
    rig.put("no-systemd", "");
    let mut c = rig.serve();
    let ask = json!({"session": "s1", "cwd": cwd(&rig), "in_minutes": 30, "task": "summarise the log", "provider": "codex"});
    c.approved(&ask);
    let listed = c.call("schedule.list", json!({})).unwrap();
    assert_eq!(listed["timer"]["armed"], false);
    assert!(
        listed["timer"]["note"]
            .as_str()
            .unwrap()
            .contains("only while a Pi is open"),
        "{listed}"
    );
    rig.due(5);
    c.call("schedule.list", json!({"session": "s1", "cwd": cwd(&rig)}))
        .unwrap();
    eventually("a tick takes it", || {
        rig.schedules()[0]["history"]
            .as_array()
            .is_some_and(|h| !h.is_empty())
    });
    // The core ends; the tick it started goes on.
    c.call("shutdown", json!({})).unwrap();
    eventually("the scheduled run ends", || {
        let s = rig.schedules();
        s[0]["history"][0]["outcome"] == "ended"
    });
    assert_eq!(rig.model_calls().len(), 1);
}

#[test]
fn a_schedule_cancel_names_a_waiting_run_it_could_not_cancel_and_leaves_a_worker_alone() {
    // Nothing is read-only to root.
    if rustix::process::geteuid().is_root() {
        return;
    }
    let rig = Rig::new();
    rig.config("[limits]\nmax_provider_workers = 1\n");
    let mut c = rig.serve();
    let find = |id: &str| {
        let all = rig.schedules();
        all.into_iter().find(|s| s["id"] == *id).unwrap()
    };
    let due = |c: &mut Client, task: &str| {
        let ask = json!({"session": "s1", "cwd": cwd(&rig), "every_minutes": 60, "task": task, "provider": "codex"});
        let id = c.approved(&ask)["id"].as_str().unwrap().to_string();
        rig.due(1);
        id
    };
    let reaches = |c: &mut Client, id: &str, status: &str| {
        let mut run = String::new();
        eventually(status, || {
            run = find(id)["history"][0]["run"].as_str().unwrap_or("").into();
            let got = c.call("agent.get", json!({"id": run}));
            got.is_ok_and(|got| got["run"]["status"] == status)
        });
        let dir = rig.home.join(".local/state/oms/runs").join(&run);
        (run, dir)
    };
    // A run at work goes on: nothing is written for it, so nothing can fail.
    let working = due(&mut c, "FAKE=gate has the only place");
    let tick = rig.command().args(["schedule", "tick"]).spawn().unwrap();
    let (_, dir) = reaches(&mut c, &working, "running");
    let broken = ReadOnly::new(&[&dir]);
    let cancel = json!({"id": working, "op": "cancel"});
    let told = c.call("schedule.set", cancel).unwrap();
    assert_eq!(told["schedule"]["state"], "cancelled");
    drop(broken);
    // The others wait for its place, in the tick that holds it. A cancel cannot be saved
    // there, or nobody can read what the run does, also once a look gave it up as lost.
    for (command, unread, looked) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (false, true, true),
    ] {
        let id = due(&mut c, &format!("waits: {command}, {unread}, {looked}"));
        assert!(rig.cli(&["schedule", "tick"]).status.success());
        let (run, dir) = reaches(&mut c, &id, "waiting");
        let record = dir.join("run.json");
        let before = std::fs::read(&record).unwrap();
        let broken = (!unread).then(|| ReadOnly::new(&[&dir]));
        if unread {
            std::fs::write(&record, "{").unwrap();
        }
        if looked {
            let here = json!({"session": "s1", "cwd": cwd(&rig)});
            c.call("schedule.list", here.clone()).unwrap();
            eventually("a look cannot read it", || {
                !find(&id)["history"][0]["note"].is_null()
            });
            // A failed read is not evidence that the run ended.
            let open = find(&id);
            assert_eq!(open["history"][0]["outcome"], "started", "{open}");
            assert_eq!(open["pending"], json!([]), "{open}");
            old_lost_fire(&rig, &id);
            c.call("schedule.list", here).unwrap();
            eventually("a look gives it up", || {
                find(&id)["history"][0]["outcome"] == "lost"
            });
            let lost = find(&id);
            assert_eq!(lost["history"][0]["note"], open["history"][0]["note"]);
            assert_eq!(lost["pending"], json!([lost["history"][0]["due"]]));
        }
        let text = if command {
            let out = rig.cli(&["schedule", "cancel", &id]);
            assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
            String::from_utf8(out.stderr).unwrap()
        } else {
            let cancel = json!({"id": id, "op": "cancel"});
            let error = c.call("schedule.set", cancel).unwrap_err();
            error["message"].as_str().unwrap().to_string()
        };
        drop(broken);
        let why = match unread {
            true => format!("its record could not be read (run {run}: "),
            false => "its cancel could not be saved (Permission denied".into(),
        };
        assert!(
            text.contains(&format!(
                "schedule {id} is cancelled, but run {run} was not and may still start, as {why}"
            )) && text.trim_end().ends_with("cancel it by its run ID"),
            "{text}"
        );
        if unread {
            // The mark would also stop a run at work, which this could have been.
            assert!(!dir.join("cancel").exists());
            std::fs::write(&record, before).unwrap();
        }
        // The schedule's own part holds, and its run is as it was.
        let kept = find(&id);
        assert_eq!(kept["state"], "cancelled", "{kept}");
        assert_eq!(kept["next_due"], Value::Null, "{kept}");
        reaches(&mut c, &id, "waiting");
        c.call("agent.cancel", json!({"id": run})).unwrap();
        reaches(&mut c, &id, "cancelled");
        eventually("the cancel of the run itself holds", || {
            looked || find(&id)["history"][0]["status"] == "cancelled"
        });
    }
    rig.put("open", "");
    assert!(tick.wait_with_output().unwrap().status.success());
    assert_eq!(find(&working)["history"][0]["status"], "succeeded");
    // Nothing that was cancelled began, and nothing fired twice.
    assert_eq!(rig.model_calls().len(), 1, "{:?}", rig.model_calls());
    assert!(rig.schedules().iter().all(|s| s["fires"] == 1));
}

#[test]
fn a_schedule_cancel_reaches_a_reset_wait_whose_tick_died_but_not_its_worker_at_work() {
    let rig = Rig::new();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let hour = now.unwrap().as_secs() + 3600;
    let limits = json!({"id": 3, "result": {"rateLimits": {
        "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": hour},
        "credits": {"hasCredits": false}}}});
    rig.put("codex.limits", &limits.to_string());
    let mut c = rig.serve();
    let ids = [
        ("waits", "codex"),
        ("waits and was found", "codex"),
        ("waits and is gone", "codex"),
        ("FAKE=gate is at work", "claude"),
        ("has ended", "claude"),
    ]
    .map(|(task, provider)| {
        let ask = json!({"session": "s1", "cwd": cwd(&rig), "every_minutes": 60, "task": task, "provider": provider});
        c.approved(&ask)["id"].clone()
    });
    rig.due(1);
    let mut tick = rig.command().args(["schedule", "tick"]).spawn().unwrap();
    let fire = |at: usize| rig.schedules()[at]["history"][0].clone();
    let runs = rig.home.join(".local/state/oms/runs");
    let dir = |at: usize| runs.join(fire(at)["run"].as_str().unwrap_or("none"));
    let record = |at: usize| -> Value {
        let text = std::fs::read(dir(at).join("run.json")).unwrap_or_default();
        serde_json::from_slice(&text).unwrap_or_default()
    };
    eventually("three wait, one works and one has ended", || {
        (0..3).all(|at| record(at)["resume_at"] == hour)
            && record(3)["status"] == "running"
            && fire(4)["outcome"] == "ended"
    });
    tick.kill().unwrap();
    tick.wait().unwrap();
    // A recovery marks what it found, and can die before it settles that.
    let mut found = record(1);
    found["status"] = json!("orphaned");
    std::fs::write(dir(1).join("run.json"), found.to_string()).unwrap();
    // Neither a pruned run nor what an ended fire left is anything to report.
    std::fs::remove_dir_all(dir(2)).unwrap();
    std::fs::write(dir(4).join("run.json"), "{").unwrap();
    for id in &ids {
        let told = c.call("schedule.set", json!({"id": id, "op": "cancel"}));
        assert_eq!(told.unwrap()["schedule"]["state"], "cancelled");
    }
    let marked = [0, 1, 3, 4].map(|at| dir(at).join("cancel").exists());
    assert_eq!(marked, [true, true, false, false]);
    let worker = record(3)["child"]["pid"].to_string();
    assert!(alive(&worker), "a run at work goes on");
    // The plan is free again, so whatever started one anew would call its model at once.
    std::fs::remove_file(rig.home.join("codex.limits")).unwrap();
    rig.age("codex", 901);
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    let mut next = rig.serve();
    eventually("the next core settles them", || {
        [0, 1, 3]
            .iter()
            .all(|at| !record(*at)["finished_at"].is_null())
    });
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    let states = [0, 1, 3].map(|at| record(at)["status"].clone());
    assert_eq!(states, ["cancelled", "cancelled", "interrupted"]);
    // The pruned one is gone for good, and said to be.
    let gone = (fire(2)["outcome"].clone(), fire(2)["note"].clone());
    assert_eq!(gone, (json!("lost"), json!("its run's record is gone")));
    // Told as cancelled, it starts no turn in Pi.
    next.call("schedule.list", json!({"session": "s1", "cwd": cwd(&rig)}))
        .unwrap();
    let told =
        next.until(|n| n["method"] == "schedule.fired" && n["params"]["schedule"]["id"] == ids[0]);
    assert_eq!(told["params"]["fire"]["status"], "cancelled", "{told}");
    let left = std::fs::read_dir(&runs).unwrap().count();
    assert_eq!((left, rig.model_calls().len()), (4, 2));
}

#[test]
fn a_record_that_cannot_be_read_for_a_while_ends_no_run_and_starts_none_beside_it() {
    // While its tick is at work, and of a worker that outlived its tick.
    for (killed, end) in [(false, "succeeded"), (true, "interrupted")] {
        let rig = Rig::new();
        rig.put("repo/a.txt", "changed\n");
        let mut c = rig.serve();
        let here = json!({"session": "s1", "cwd": cwd(&rig)});
        let ask = json!({"session": "s1", "cwd": cwd(&rig), "every_minutes": 60, "action": "review", "task": "FAKE=gate", "provider": "codex"});
        c.approved(&ask);
        rig.due(5);
        let tick = || rig.command().args(["schedule", "tick"]).spawn().unwrap();
        let mut owner = tick();
        let fire = |at: usize| rig.schedules()[0]["history"][at].clone();
        let runs = rig.home.join(".local/state/oms/runs");
        let record = || {
            let run = fire(0)["run"].as_str().unwrap_or("none").to_string();
            runs.join(run).join("run.json")
        };
        eventually("its worker is at work", || {
            std::fs::read_to_string(record()).is_ok_and(|r| r.contains("\"running\""))
        });
        let (run, record) = (fire(0)["run"].clone(), record());
        let then =
            json!({"session": "s1", "cwd": cwd(&rig), "after_run": run, "remind": "read it"});
        c.call("schedule.set", then).unwrap();
        if killed {
            owner.kill().unwrap();
            owner.wait().unwrap();
        }
        let before = std::fs::read(&record).unwrap();
        let running: Value = serde_json::from_slice(&before).unwrap();
        std::fs::write(&record, "{").unwrap();
        // Another diff, so that the next fire asks for something else than what runs.
        rig.put("repo/a.txt", "changed again\n");
        rig.due(1);
        let mut next = tick();
        eventually("a look at the next fire", || !fire(1).is_null());
        assert!(alive(&running["child"]["pid"].to_string()), "it had ended");
        assert_eq!(fire(1)["outcome"], "skipped", "{}", fire(1));
        assert!(next.wait().unwrap().success());
        let why = "its run's record could not be read (run ";
        let (open, skip) = (fire(0), fire(1));
        assert_eq!(open["outcome"], "started", "{open}");
        assert!(open["note"].as_str().unwrap().starts_with(why), "{open}");
        let still = format!("{} may still go on: {why}", run.as_str().unwrap());
        assert!(skip["note"].as_str().unwrap().starts_with(&still), "{skip}");
        // Its session hears nothing of it, and what waits for its end waits on.
        c.call("schedule.list", here.clone()).unwrap();
        c.drain(std::time::Duration::from_millis(500));
        let told = |n: &Value| n["method"] == "schedule.fired";
        assert!(!c.notices.iter().any(told), "{:?}", c.notices);
        assert_eq!(rig.schedules()[1]["state"], "active");
        // It can be read again: how it really ended is recorded, and told once.
        std::fs::write(&record, &before).unwrap();
        let _heir = killed.then(|| rig.serve());
        rig.put("open", "");
        eventually("its end is recorded", || fire(0)["outcome"] == "ended");
        assert_eq!(fire(0)["status"], end);
        c.call("schedule.list", here).unwrap();
        let first = c.until(|n| told(n) && n["params"]["fire"]["run"] == run);
        assert_eq!(first["params"]["fire"]["outcome"], "ended", "{first}");
        let then = c.until(|n| told(n) && n["params"]["fire"]["outcome"] == "reminded");
        assert_eq!(then["params"]["schedule"]["when"]["run"], run);
        assert_eq!(owner.wait().unwrap().success(), !killed);
        assert_eq!(rig.model_calls().len(), 1, "{:?}", rig.model_calls());
    }
}

#[test]
fn a_used_up_plan_holds_scheduled_work_until_its_reset_and_nothing_is_paid() {
    let mut rig = Rig::new();
    // A config that would let paid work through anywhere else, with a metered
    // account of the same provider at hand.
    rig.config(
        "[billing]\nsubscription_only = false\nallow_metered_api = true\nallow_paid_fallback = true\n\
         require_paid_confirmation = false\nallow_credit_overage = true\n\
         [accounts.codex-api]\nprovider = \"codex\"\nkey_env = \"MY_KEY\"\nmetered = true\n\
         [accounts.codex-paid]\nprovider = \"codex\"\nmetered = true\n",
    );
    rig.env
        .push(("MY_KEY".into(), format!("{}{}", "not-a-real-", "key-1234")));
    let mut c = rig.serve();
    let ask = json!({"session": "s1", "cwd": cwd(&rig), "every_minutes": 60, "task": "go on with it", "provider": "codex"});
    let id = c.approved(&ask)["id"].clone();
    let clock = || {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        at.unwrap().as_secs()
    };
    let parked = |c: &mut crate::rig::Client, fire: usize| {
        rig.due(5);
        let reset = clock() + 60;
        let limits = json!({"id": 3, "result": {"rateLimits": {
            "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": reset},
            "credits": {"hasCredits": true}}}});
        rig.put("codex.limits", &limits.to_string());
        let tick = rig.command().args(["schedule", "tick"]).spawn().unwrap();
        // The run it started waits for the reset, as every queued run does.
        let run = || {
            rig.schedules()[0]["history"][fire]["run"]
                .as_str()
                .map(String::from)
        };
        eventually("the run starts", || run().is_some());
        let run = run().unwrap();
        // At a reset ahead: this one, or what a shared reading of a moment ago says.
        eventually("it waits for the reset", || {
            let at = c.call("agent.get", json!({"id": run})).unwrap()["run"]["resume_at"].as_u64();
            at.is_some_and(|at| at > clock() && at <= reset)
        });
        (tick, run)
    };
    let (mut tick, first) = parked(&mut c, 0);
    // Its tick is gone: a core that may pay does not start it again.
    tick.kill().unwrap();
    tick.wait().unwrap();
    drop(c);
    let mut c = rig.serve();
    let left = c.call("agent.get", json!({"id": first})).unwrap()["run"].clone();
    assert_eq!(left["status"], "interrupted", "{left}");
    let runs = c.call("agent.list", json!({})).unwrap()["runs"].clone();
    assert_eq!(runs.as_array().unwrap().len(), 1, "{runs}");
    // Its session hears why.
    c.call("schedule.list", json!({"session": "s1", "cwd": cwd(&rig)}))
        .unwrap();
    let told =
        c.until(|n| n["method"] == "schedule.fired" && n["params"]["fire"]["outcome"] == "ended");
    let note = told["params"]["fire"]["note"].as_str().unwrap_or("");
    assert!(note.contains("nothing can be paid"), "{told}");
    // Cancelling the schedule takes a run of it that still waits along.
    let (tick, second) = parked(&mut c, 1);
    c.call("schedule.set", json!({"id": id, "op": "cancel"}))
        .unwrap();
    assert!(tick.wait_with_output().unwrap().status.success());
    let gone = c.call("agent.get", json!({"id": second})).unwrap()["run"].clone();
    assert_eq!(gone["status"], "cancelled", "{gone}");
    // A login the user marked paid is not used by a tick, though this config lets
    // it through elsewhere.
    std::fs::remove_file(rig.home.join("codex.limits")).unwrap();
    let ask = json!({"session": "s1", "cwd": cwd(&rig), "in_minutes": 30, "task": "go on", "provider": "codex-paid"});
    c.approved(&ask);
    rig.due(5);
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    let fire = &rig.schedules()[1]["history"][0];
    assert_eq!(fire["outcome"], "refused", "{fire}");
    assert!(
        fire["note"]
            .as_str()
            .unwrap()
            .contains("nothing may be paid"),
        "{fire}"
    );
    assert!(rig.model_calls().is_empty(), "{:?}", rig.model_calls());
}

#[test]
fn a_task_behind_a_missing_run_is_told_lost_once_and_survives_a_restart() {
    let rig = Rig::new();
    rig.put("no-systemd", "");
    let mut c = rig.serve();
    let here = json!({"session": "s1", "cwd": cwd(&rig)});
    // A run that ends, then is pruned before any look at what waited for it.
    let source = c.run("note what changed", json!({"provider": "codex"}));
    assert_eq!(c.wait(&source)["status"], "succeeded");
    let ask = json!({"session": "s1", "cwd": cwd(&rig), "after_run": source,
        "task": "check what it found", "provider": "codex"});
    let id = c.approved(&ask)["id"].as_str().unwrap().to_string();
    std::fs::remove_dir_all(rig.home.join(".local/state/oms/runs").join(&source)).unwrap();
    let launched = || rig.model_calls().len();
    let before = launched();

    // The first tick tells the session of the loss once and ends the schedule.
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    let s = &rig.schedules()[0];
    assert_eq!(s["state"], "failed", "{s}");
    assert_eq!(s["fires"], 0, "{s}");
    let fires = s["history"].as_array().unwrap();
    assert_eq!(fires.len(), 1, "{s}");
    assert_eq!(fires[0]["outcome"], "lost", "{s}");
    let why = fires[0]["note"].as_str().unwrap();
    assert!(
        why.contains("not known any more") && why.contains(&source),
        "{why}"
    );
    let due = fires[0]["due"].as_i64().unwrap();
    assert_eq!(s["pending"], json!([due]), "{s}");
    assert_eq!(launched(), before, "a missing run starts no task");

    // A restart and a second tick leave that one lost fire and its notice alone.
    c.call("shutdown", json!({})).unwrap();
    assert!(c.child.wait().unwrap().success());
    let mut c = rig.serve();
    assert!(rig.cli(&["schedule", "tick"]).status.success());
    let s = &rig.schedules()[0];
    assert_eq!(s["state"], "failed", "{s}");
    assert_eq!(s["history"].as_array().unwrap().len(), 1, "{s}");
    assert_eq!(s["pending"], json!([due]), "{s}");
    assert_eq!(launched(), before);

    // Its session hears the loss, and acknowledging the notice clears the pending.
    c.call("schedule.list", here).unwrap();
    let told = c.until(|n| n["method"] == "schedule.fired");
    assert_eq!(told["params"]["schedule"]["id"], id);
    assert_eq!(told["params"]["fire"]["outcome"], "lost");
    assert_eq!(told["params"]["fire"]["due"], json!(due));
    c.call(
        "schedule.set",
        json!({"id": id, "op": "delivered", "due": due}),
    )
    .unwrap();
    assert_eq!(rig.schedules()[0]["pending"], json!([]));
}

#[test]
fn startup_only_rearms_the_same_store_and_leaves_foreign_files_alone() {
    let rig = Rig::new();
    let install = || rig.json(&["schedule", "startup"]);
    let one = install();
    assert_eq!(install(), one);
    let path = std::path::Path::new(one["path"].as_str().unwrap());
    assert!(path.starts_with(rig.home.join(".config/systemd/user")));
    let contents = std::fs::read_to_string(path).unwrap();
    assert!(!contents.contains("Environment"));
    let id = rig.json(&["schedule"])["timer"]["unit"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(contents.contains(&format!("schedule restore {id}")));
    assert_eq!(rig.json(&["schedule"])["timer"]["startup"], true);
    assert!(
        !rig.cli(&["schedule", "restore", "foreign"])
            .status
            .success()
    );
    assert!(rig.cli(&["schedule", "restore", &id]).status.success());
    assert!(rig.model_calls().is_empty());
    std::fs::write(path, "my changes").unwrap();
    assert!(
        !rig.cli(&["schedule", "startup", "--remove"])
            .status
            .success()
    );
    assert!(!rig.cli(&["schedule", "startup"]).status.success());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "my changes");
    std::fs::write(path, contents).unwrap();
    for _ in 0..2 {
        assert_eq!(
            rig.json(&["schedule", "startup", "--remove"])["startup"],
            false
        );
        assert!(!path.exists());
    }
}
