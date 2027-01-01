//! Background shell commands through the real binary.
use crate::rig::{Client, Rig, alive, boundary, eventually};
use serde_json::{Value, json};
use std::fs;

fn start(c: &mut Client, rig: &Rig, command: &str, extra: Value) -> Result<Value, Value> {
    let mut params = json!({"command": command, "cwd": rig.repo.display().to_string(), "env": {"PATH": "/usr/bin:/bin"}});
    for (key, value) in extra.as_object().unwrap() {
        params[key] = value.clone();
    }
    Ok(c.call("job.start", params)?["run"].take())
}
fn finish(c: &mut Client, rig: &Rig, command: &str, extra: Value) -> Value {
    let run = start(c, rig, command, extra).unwrap();
    c.wait(run["id"].as_str().unwrap())
}
fn log(run: &Value) -> String {
    fs::read_to_string(run["log"].as_str().unwrap()).unwrap()
}

#[test]
fn watching_an_ended_run_prints_all_of_its_output() {
    let rig = Rig::new();
    let mut c = rig.serve();
    // More than one page of it.
    let run = finish(&mut c, &rig, "seq 1 40000", json!({}));
    let shown = rig.cli(&["watch", run["id"].as_str().unwrap()]);
    let shown = String::from_utf8(shown.stdout).unwrap();
    assert_eq!(shown.lines().count(), 40000, "{}", shown.len());
    assert!(shown.ends_with(" 40000\n"));
}

#[test]
fn a_job_is_a_run_that_reports_its_output_in_order_and_its_exit_code() {
    let mut rig = Rig::new();
    rig.env
        .push(("GONE".into(), "since the core started".into()));
    let mut c = rig.serve();
    // An exported function, and the mark of a run that Pi itself works in.
    let env = json!({"MY_SETTING": "from the user", "BASH_FUNC_module%%": "() { echo \"loaded $1\"; }", "OMS_RUN": "outer", "OMS_PROJECT_ROOT": "/elsewhere", "OMS_ARTIFACTS": "/elsewhere"});
    let command = "test \"$OMS_PROJECT_ROOT\" = \"$PWD\" && test \"$OMS_ARTIFACTS\" = \"$PWD/artifacts\" || exit 9; echo one; echo two >&2; echo three; echo \"$MY_SETTING$GONE in $PWD\"; module cuda\n\
                   read -r x || echo no input; printf 'four'; exit 3";
    let run = start(&mut c, &rig, command, json!({"session": "s1", "env": env})).unwrap();
    assert_eq!(
        (&run["status"], &run["action"], &run["task"]),
        (&json!("running"), &json!("job"), &json!(command))
    );
    let run = c.wait(run["id"].as_str().unwrap());
    let said = format!(
        "one\ntwo\nthree\nfrom the user in {}\nloaded cuda\nno input\nfour",
        rig.repo.display()
    );
    assert_eq!(run["summary"], said);
    assert_eq!(log(&run), said + "\n");
    // On the command line as for the model: the end so far, or on from a byte.
    let id = run["id"].as_str().unwrap();
    let shown = |args: &[&str]| {
        String::from_utf8(
            rig.cli(&[&["result", id, "--transcript"], args].concat())
                .stdout,
        )
        .unwrap()
    };
    let end = shown(&[]);
    assert!(
        end.contains(&format!(
            "{}\n\n[the end so far; --offset 0 is the beginning]",
            run["summary"].as_str().unwrap()
        )),
        "{end}"
    );
    let on = shown(&["--offset", "4"]);
    assert!(
        on.contains("\ntwo\nthree\n")
            && !on.contains("one\n")
            && on.contains("[continue with --offset"),
        "{on}"
    );
    assert!(
        shown(&["--offset", &log(&run).len().to_string()]).contains("[nothing after this offset]")
    );
    assert_eq!(
        (&run["status"], &run["exit_code"], &run["error"]),
        (
            &json!("failed"),
            &json!(3),
            &json!({"kind": "command_failed", "message": "exit code 3"})
        )
    );
    let done = c.until(|n| n["method"] == "agent.finished");
    assert_eq!(done["params"]["run"]["id"], run["id"]);
    let listed = c.call("agent.list", json!({"session": "s1"})).unwrap();
    assert_eq!(listed["runs"][0]["id"], run["id"]);

    // The same again at once and after failures: nothing holds a command back.
    for _ in 0..3 {
        let a = start(&mut c, &rig, "exit 1", json!({"name": "check"})).unwrap();
        let b = start(&mut c, &rig, "exit 1", json!({})).unwrap();
        assert_ne!(a["id"], b["id"]);
        assert_eq!(a["name"], "check");
        assert_eq!(c.wait(a["id"].as_str().unwrap())["exit_code"], 1);
    }
    // What only prepares for the command is no part of its name.
    for (name, kept) in [
        (
            "set -euC;cd '/a b;c' && export X=\"1 2\"\nA=1; cargo test -q\ntrue",
            "cargo test -q",
        ),
        ("cd /tmp && A=1 make; true", "A=1 make; true"),
        ("cd \"$(git root)\" && make", "cd \"$(git root)\" && make"),
        ("cd a || exit; make", "cd a || exit; make"),
        ("cd a && \\\n  make all", "make all"),
        ("A=${P//;/ }; make", "A=${P//;/ }; make"),
        ("cd /tmp; ", "cd /tmp;"),
        ("cd /tmp", "cd /tmp"),
        ("", ""),
    ] {
        let run = finish(&mut c, &rig, "true", json!({"name": name}));
        assert_eq!(run["name"], kept, "{name}");
    }
    let ok = finish(&mut c, &rig, "true", json!({"shell": "/bin/sh"}));
    assert_eq!(
        (&ok["status"], &ok["exit_code"], &ok["error"]),
        (&json!("succeeded"), &json!(0), &Value::Null)
    );
    let text = String::from_utf8(rig.cli(&["agents"]).stdout).unwrap();
    assert!(text.contains("failed      job      check"), "{text}");
    // Seen from elsewhere, a run says whose it is.
    let away = rig.command().arg("agents").current_dir(&rig.home).output();
    let text = String::from_utf8(away.unwrap().stdout).unwrap();
    let project = rig.repo.file_name().unwrap().to_string_lossy();
    let row = format!("failed      job      [{project}] check");
    assert!(text.contains(&row), "{text}");
    assert!(rig.model_calls().is_empty());
}

#[test]
fn a_job_can_record_the_git_tree_at_both_ends() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let original_objects = rig.git(&["count-objects"]);
    let ordinary = finish(&mut c, &rig, "true", json!({}));
    assert!(ordinary.get("workspace_observation").is_none());
    let check = |c: &mut Client, command| {
        finish(
            c,
            &rig,
            command,
            json!({"record_workspace": true, "session": "here"}),
        )
    };
    let same_run = check(&mut c, "true");
    let compare = |c: &mut Client, run: &Value| {
        c.call(
            "agent.result",
            json!({"id": run["id"], "check_workspace": true}),
        )
        .unwrap()["workspace_comparison"]
            .clone()
    };
    assert_eq!(compare(&mut c, &ordinary), "not_recorded");
    assert_eq!(compare(&mut c, &same_run), "matches_snapshot");
    let same = &same_run["workspace_observation"];
    assert!(same["before"]["tree"].is_string());
    // Only the start says whether the commit is all there is.
    let files = |point: &Value| {
        (
            point["tree"].clone(),
            point["omitted"].clone(),
            point["head"].clone(),
        )
    };
    assert_eq!(files(&same["before"]), files(&same["after"]));
    assert!(same["after"].get("clean").is_none(), "{same}");

    let changed_run = check(&mut c, "printf 'changed\\n' > tracked.txt");
    assert_eq!(changed_run["exit_code"], 0);
    assert_eq!(compare(&mut c, &changed_run), "changed_during");
    assert_eq!(compare(&mut c, &same_run), "changed_since");
    let changed = &changed_run["workspace_observation"];
    assert_eq!(files(&changed["before"]), files(&same["after"]));
    assert!(changed["after"]["tree"].is_string());
    assert_ne!(changed["before"]["tree"], changed["after"]["tree"]);

    let failed = check(&mut c, "exit 3");
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["exit_code"], 3);
    assert!(failed["workspace_observation"]["before"]["tree"].is_string());
    assert_eq!(rig.git(&["count-objects"]), original_objects);

    // A note may cite a finished run, not claim today's HEAD as its evidence.
    rig.git(&[
        "commit",
        "--allow-empty",
        "-qm",
        "move HEAD after the observation",
    ]);
    let active = start(&mut c, &rig, "sleep 30", json!({"session":"here"})).unwrap();
    let note = json!({"cwd":rig.repo, "session":"here", "scope":"experiment", "kind":"fact",
        "content":"The baseline used ten samples", "source":"inferred", "related_run":same_run["id"]});
    for (field, value) in [
        ("session", json!("other")),
        ("session", json!("")),
        ("cwd", json!(rig.home)),
        ("related_run", json!("r0000000000000000")),
        ("related_run", active["id"].clone()),
        ("related_commit", same["before"]["head"].clone()),
        ("scope", json!("user")),
        ("scope", json!("machine")),
    ] {
        let mut bad = note.clone();
        bad["source"] = json!("user_confirmed");
        bad[field] = value;
        assert!(c.call("memory.save", bad).is_err(), "{field}");
    }
    c.call("agent.cancel", json!({"id":active["id"]})).unwrap();
    assert_eq!(
        c.wait(active["id"].as_str().unwrap())["status"],
        "cancelled"
    );
    let keep = c.call("memory.save", note.clone()).unwrap();
    let entry = &keep["entry"];
    assert_eq!(entry["related_run"], same_run["id"]);
    assert!(entry["related_commit"].is_string());
    assert_eq!(entry["related_commit"], same["before"]["head"]);
    assert_eq!(entry["updated_at"], entry["created_at"]);
    assert_eq!(entry["source"], "inferred");
    assert!(entry.get("session").is_none());
    drop(c);
    let mut c = rig.serve();
    let again = c.call("memory.save", note.clone()).unwrap();
    assert_eq!(again["known"], true);
    assert_eq!(&again["entry"], entry);
    let mut citation = note;
    for run in [&changed_run, &failed, &active] {
        citation["related_run"] = run["id"].clone();
        assert!(
            c.call("memory.save", citation.clone()).is_err(),
            "no silent rebinding"
        );
        citation["content"] = json!(format!("Result number {}", run["exit_code"]));
        let saved = c.call("memory.save", citation.clone()).unwrap();
        assert_eq!(saved["entry"]["related_run"], run["id"]);
        assert!(saved["entry"].get("related_commit").is_none());
    }
    let recalled = c.call("memory.recall", json!({"cwd":rig.repo})).unwrap();
    assert_eq!(recalled["entries"].as_array().unwrap().len(), 4);
    let id = entry["id"].as_str().unwrap();
    assert_eq!(recalled["assessments"][id]["confidence"], "recheck");
    // An explicit decision citing the same moved run is preserved, not invalidated.
    let decision = c
        .call(
            "memory.save",
            json!({"cwd":rig.repo, "session":"here", "scope":"project", "kind":"decision",
                "content":"Keep the ten-sample baseline for comparison",
                "source":"explicit_user_instruction", "related_run":same_run["id"]}),
        )
        .unwrap()["entry"]
        .clone();
    let decision_id = decision["id"].as_str().unwrap();
    let prompt = c
        .call(
            "memory.recall",
            json!({"cwd":rig.repo,"prefer":"unrelated"}),
        )
        .unwrap();
    assert!(prompt["assessments"].get(id).is_none(), "{prompt}");
    assert_eq!(
        prompt["assessments"][decision_id]["confidence"],
        "user_backed"
    );
    let matched = c
        .call("memory.recall", json!({"cwd":rig.repo,"prefer":"baseline"}))
        .unwrap();
    assert_eq!(matched["assessments"][id]["confidence"], "recheck");
    assert_eq!(
        matched["assessments"][decision_id]["confidence"],
        "user_backed"
    );
    // An inferred environment note citing a clean run from another machine still asks
    // for recheck even when the repository is clean at the exact same commit.
    fs::remove_file(rig.repo.join("tracked.txt")).unwrap();
    let clean_now = check(&mut c, "true");
    let run_id = clean_now["id"].as_str().unwrap();
    let run_path = rig
        .home
        .join(format!(".local/state/oms/runs/{run_id}/run.json"));
    let mut record: Value = serde_json::from_slice(&fs::read(&run_path).unwrap()).unwrap();
    record["workspace_observation"]["machine"] = json!("elsewhere");
    fs::write(&run_path, serde_json::to_vec(&record).unwrap()).unwrap();
    let env_note = c
        .call(
            "memory.save",
            json!({"cwd":rig.repo, "session":"here", "scope":"project", "kind":"environment",
                "content":"The build uses system clang", "source":"inferred",
                "related_run":run_id}),
        )
        .unwrap()["entry"]
        .clone();
    assert_eq!(env_note["machine"], "elsewhere");
    assert_eq!(
        env_note["related_commit"],
        clean_now["workspace_observation"]["before"]["head"]
    );
    let env_id = env_note["id"].as_str().unwrap();
    let env_prompt = c
        .call(
            "memory.recall",
            json!({"cwd":rig.repo,"prefer":"unrelated"}),
        )
        .unwrap();
    assert!(
        env_prompt["assessments"].get(env_id).is_none(),
        "{env_prompt}"
    );
    let env_listed = c.call("memory.recall", json!({"cwd":rig.repo})).unwrap();
    assert_eq!(env_listed["assessments"][env_id]["confidence"], "recheck");
    assert!(
        recalled["text"]
            .as_str()
            .unwrap()
            .contains(same_run["id"].as_str().unwrap())
    );
}

#[test]
fn a_goal_needs_the_checked_workspace_at_completion() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let session = json!({"session":"proof"});
    let start = |cmd: &str| json!({"session":"proof","op":"start","cwd":rig.repo,"objective":"green","approved":true,"check":cmd});
    let settle =
        |run: &Value| json!({"session":"proof","op":"settle","tools":1,"tokens":0,"run":run["id"]});
    let edit = |text| fs::write(rig.repo.join("a.txt"), text).unwrap();
    let check = "test -f a.txt";
    fs::write(rig.repo.join(".gitignore"), "build/\n").unwrap();
    c.call("goal.update", start(check)).unwrap();
    for change in [
        "same size",
        "stage only",
        "same commit on a different branch",
        "detach at the same commit",
        "new file",
        "empty commit",
        "delete",
        "rename",
        "mode",
    ] {
        let passed = finish(&mut c, &rig, check, session.clone());
        match change {
            "same size" => edit("HELLO\n"),
            "stage only" => {
                rig.git(&["add", "a.txt"]);
            }
            "same commit on a different branch" => {
                rig.git(&["checkout", "-qb", "other-branch"]);
            }
            "detach at the same commit" => {
                rig.git(&["checkout", "-q", "--detach"]);
            }
            "new file" => fs::write(rig.repo.join("Cargo.lock"), "v1").unwrap(),
            "empty commit" => {
                rig.git(&["commit", "--allow-empty", "-qm", "stage"]);
                rig.git(&["commit", "--allow-empty", "-qm", "same files"]);
            }
            "delete" => fs::remove_file(rig.repo.join("Cargo.lock")).unwrap(),
            "rename" => fs::rename(rig.repo.join(".gitignore"), rig.repo.join("ignore")).unwrap(),
            _ => {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(rig.repo.join("a.txt"), fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
        }
        if change == "same size" {
            let result = rig.json(&["result", passed["id"].as_str().unwrap()]);
            assert_eq!(result["verification"], "stale");
        }
        let out = c.call("goal.update", settle(&passed)).unwrap();
        assert_eq!(out["next"], "continue", "{change}: {out}");
        assert_eq!(
            out["goal"]["checks"].as_array().unwrap().last().unwrap()["verification"],
            "stale",
            "{change}"
        );
    }
    fs::rename(rig.repo.join("ignore"), rig.repo.join(".gitignore")).unwrap();
    let passed = finish(&mut c, &rig, check, session.clone());
    fs::create_dir(rig.repo.join("build")).unwrap();
    fs::write(rig.repo.join("build/out"), "ok").unwrap();
    assert_eq!(
        c.call("goal.update", settle(&passed)).unwrap()["next"],
        "met"
    );
    c.call("goal.update", start(check)).unwrap();
    assert_eq!(
        c.call("goal.update", settle(&passed)).unwrap()["next"],
        "continue"
    );
    c.call("goal.update", json!({"session":"proof","op":"clear"}))
        .unwrap();
    let switch = "git checkout -qb moved-during-check";
    c.call("goal.update", start(switch)).unwrap();
    let changed = finish(&mut c, &rig, switch, session.clone());
    assert_eq!(changed["status"], "succeeded");
    let out = c.call("goal.update", settle(&changed)).unwrap();
    assert_eq!(out["next"], "continue");
    assert_eq!(out["goal"]["checks"][0]["verification"], "inconclusive");
    c.call("goal.update", json!({"session":"proof","op":"clear"}))
        .unwrap();
    let writes = "printf changed > a.txt";
    c.call("goal.update", start(writes)).unwrap();
    let ran = finish(&mut c, &rig, writes, session);
    let out = c.call("goal.update", settle(&ran)).unwrap();
    assert_eq!(out["next"], "continue");
    assert_eq!(out["goal"]["checks"][0]["verification"], "inconclusive");
    // Outside Git the selected directory, not its siblings, is the scope.
    let dir = rig.home.join("plain");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("a.txt");
    fs::write(&file, "one").unwrap();
    let mut plain = start(check);
    plain["cwd"] = json!(dir);
    plain["session"] = json!("plain");
    c.call("goal.update", plain).unwrap();
    fs::write(dir.join("\"notes"), "ok").unwrap();
    for (i, expected) in ["continue", "continue", "met"].into_iter().enumerate() {
        let passed = finish(&mut c, &rig, check, json!({"session":"plain", "cwd":dir}));
        if i == 1 {
            fs::create_dir(dir.join("empty")).unwrap();
        }
        let mut judge = settle(&passed);
        judge["session"] = json!("plain");
        fs::write(&file, "two").unwrap();
        let out = c.call("goal.update", judge).unwrap();
        assert_eq!(out["next"], expected, "{out}");
        if i < 2 {
            assert_eq!(out["goal"]["checks"][i]["verification"], "stale");
        }
    }
}

/// Settles a turn as a client to which every failure of the check looks alike.
/// Returns what comes next and how often the failure repeated.
fn settle_alike(c: &mut Client, run: &Value) -> (Value, Value) {
    let settle = json!({"session":"s","op":"settle","run":run["id"],"signature":"alike","tools":1,"tokens":0});
    let mut out = c.call("goal.update", settle).unwrap();
    (out["next"].take(), out["goal"]["same"].take())
}

#[test]
fn new_work_between_failed_checks_is_no_stall_where_it_was_fully_seen() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let goal = c.call("goal.update", json!({"session":"s","op":"start","cwd":rig.repo,"objective":"green","approved":true,"check":"exit 1"})).unwrap()["goal"].take();
    let edit = |text: &str| fs::write(rig.repo.join("a.txt"), text).unwrap();
    let mut turn = 0;
    let mut attempt = |work: &str| {
        edit(work);
        let check = json!({"session":"s","goal_check":{"id":goal["id"],"turn":turn}});
        let run = finish(&mut c, &rig, "exit 1", check);
        turn += 1;
        (settle_alike(&mut c, &run), run)
    };
    let going = |same: u32| (json!("continue"), json!(same));
    let mut last = Value::Null;
    for n in 0..6 {
        let (after, run) = attempt(&format!("try {n}"));
        assert_eq!(after, going(0), "attempt {n}");
        last = run;
    }
    // Edits go on, but a snapshot of another machine or without some of the files
    // does not prove them: only the failures are left to judge by.
    let id = last["id"].as_str().unwrap();
    let path = rig
        .home
        .join(format!(".local/state/oms/runs/{id}/run.json"));
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record["workspace_observation"]["machine"] = json!("elsewhere");
    fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    assert_eq!(attempt("seen from two machines").0, going(1));
    rig.git(&["init", "-q", "nested"]);
    assert_eq!(attempt("this one is incomplete").0, going(2));
    fs::remove_dir_all(rig.repo.join("nested")).unwrap();
    assert_eq!(attempt("the one before was").0, going(3));
    assert_eq!(attempt("both are complete again").0, going(0));
    // Nor is there a snapshot where an older client names no run.
    edit("not named");
    assert_eq!(settle_alike(&mut c, &Value::Null), going(1));
}

#[test]
fn only_distinct_failed_checks_of_unchanged_work_stop_a_goal() {
    let rig = Rig::new();
    let mut c = rig.serve();
    // What the check itself writes is no work toward the goal.
    let check = "i=0; until [ -e ../open ]; do i=$((i+1)); [ $i -lt 500 ] || exit 2; sleep 0.02; done; echo x >> log.txt; exit 1";
    let session = json!({"session":"s"});
    c.call("goal.update", json!({"session":"s","op":"start","cwd":rig.repo,"objective":"green","approved":true,"check":check})).unwrap();
    let going = |same: u32| (json!("continue"), json!(same));
    // Settled while it still runs, it has yet to fail.
    let first = start(&mut c, &rig, check, session.clone()).unwrap();
    assert_eq!(settle_alike(&mut c, &first), going(0));
    rig.put("open", "");
    assert_eq!(c.wait(first["id"].as_str().unwrap())["exit_code"], 1);
    assert_eq!(settle_alike(&mut c, &first), going(0));
    let mut last = first.clone();
    for same in 1..6 {
        // None of this is work either.
        match same {
            // Cleaned up this once; from here on it stays as the check left it.
            1 => fs::remove_file(rig.repo.join("log.txt")).unwrap(),
            3 => {
                for run in [&last, &first, &last, &last, &last, &last] {
                    assert_eq!(settle_alike(&mut c, run), going(2), "settled again");
                }
            }
            4 => {
                drop(c);
                c = rig.serve();
            }
            _ => {}
        }
        let note = json!({"session":"s","op":"update","progress":format!("closer: {same}")});
        c.call("goal.update", note).unwrap();
        last = finish(&mut c, &rig, check, session.clone());
        let next = if same == 5 { "stopped" } else { "continue" };
        assert_eq!(
            settle_alike(&mut c, &last),
            (json!(next), json!(same)),
            "failure {same}"
        );
    }
    // Every turn counted: one while it ran, six failures and six settled again.
    let goal = c.call("goal.get", session.clone()).unwrap()["goal"].take();
    assert_eq!(goal["turns"], 13);
    assert_eq!(
        goal["reason"],
        "the check failed the same way 6 times in a row"
    );
    // A new budget allows as many failures as the first.
    c.call("goal.update", json!({"session":"s","op":"resume"}))
        .unwrap();
    for same in 0..6 {
        let run = finish(&mut c, &rig, check, session.clone());
        let next = if same == 5 { "stopped" } else { "continue" };
        assert_eq!(
            settle_alike(&mut c, &run),
            (json!(next), json!(same)),
            "failure {same} once resumed"
        );
    }
}

#[test]
fn a_goal_never_drops_a_criterion_or_continues_the_same_turn_twice() {
    let rig = Rig::new();
    let (mut a, mut b) = (rig.serve(), rig.serve());
    let mut start = json!({"op":"start","session":"shared","cwd":rig.repo,"objective":"all","approved":true,"check":"true"});
    start["criteria"] = json!(vec![json!({"text":"must pass", "command":"false"}); 21]);
    assert!(a.call("goal.update", start.clone()).is_err());
    start["criteria"] = json!([{"text":"required", "command":"false"}]);
    let goal = a.call("goal.update", start.clone()).unwrap()["goal"].take();
    let guard = json!({"session":"shared","goal_check":{"id":goal["id"],"turn":0}});
    // Even a successful check must not run twice while two clients of this
    // session race to settle a turn. Recover its receipt instead.
    let passed = finish(&mut a, &rig, "true", guard.clone());
    let repeated = self::start(&mut b, &rig, "true", guard.clone()).unwrap();
    assert_eq!(repeated["id"], passed["id"]);
    let settle = json!({"op":"settle","session":"shared","goal_id":goal["id"],"turn":0,"run":passed["id"],"tokens":1,"tools":1});
    assert_eq!(
        a.call("goal.update", settle.clone()).unwrap()["next"],
        "continue"
    );
    let replay = b.call("goal.update", settle.clone()).unwrap();
    assert_eq!(replay["next"], "none");
    assert_eq!(replay["goal"]["turns"], 1);
    assert!(self::start(&mut b, &rig, "true", guard.clone()).is_err());
    a.call("goal.update", json!({"op":"clear","session":"shared"}))
        .unwrap();
    a.call("goal.update", start).unwrap();
    let late = b.call("goal.update", settle).unwrap();
    assert_eq!(late["next"], "none");
    assert_eq!(late["goal"]["turns"], 0);
    assert!(self::start(&mut b, &rig, "true", guard).is_err());
    // A delayed progress update, hard limit or end-of-turn cleanup must
    // not act on the replacement, even if it reuses the same objective.
    for mut op in [
        json!({"op":"update","progress":"earlier"}),
        json!({"op":"update","item":1,"evidence":"earlier"}),
        json!({"op":"stop","reason":"earlier"}),
        json!({"op":"clear"}),
    ] {
        op["session"] = json!("shared");
        op["goal_id"] = goal["id"].clone();
        let err = b.call("goal.update", op).unwrap_err();
        assert!(
            err["message"].as_str().unwrap().contains("goal changed"),
            "{err}"
        );
        let current = a.call("goal.get", json!({"session":"shared"})).unwrap();
        assert_eq!(current["goal"], late["goal"]);
    }
    let repaired = b
        .call(
            "goal.update",
            json!({"op":"clear","session":"shared","unreadable_only":true}),
        )
        .unwrap_err();
    assert!(
        repaired["message"]
            .as_str()
            .unwrap()
            .contains("readable again")
    );
    b.call(
        "goal.update",
        json!({"op":"clear","session":"shared","goal_id":late["goal"]["id"]}),
    )
    .unwrap();
}

#[test]
fn an_automatic_goal_check_must_still_be_authorized_before_it_starts() {
    let rig = Rig::new();
    let mut a = rig.serve();
    let mut b = rig.serve();
    let command = "printf x >> ../checks";
    let goal = a.call("goal.update", json!({"op":"start","session":"auto","cwd":rig.repo,"objective":"once","approved":true,"prefix":"set -e","check":command})).unwrap()["goal"].take();
    let req = json!({"session":"auto", "goal_check":{"id":goal["id"],"turn":0}});
    let exact = format!("set -e\n{command}");
    for changed in [command, "set +e\nprintf x >> ../checks", "set -e\ntrue"] {
        assert!(start(&mut a, &rig, changed, req.clone()).is_err());
    }
    assert!(!rig.home.join("checks").exists());
    let passed = finish(&mut a, &rig, &exact, req.clone());
    assert_eq!(passed["exit_code"], 0);
    drop(a);
    let mut reopened = rig.serve();
    let original = start(&mut reopened, &rig, &exact, req.clone()).unwrap();
    assert_eq!(original["id"], passed["id"]);
    assert_eq!(rig.read("checks"), "x");
    b.call(
        "goal.update",
        json!({"session":"auto", "op":"stop", "reason":"user stopped"}),
    )
    .unwrap();
    assert!(start(&mut reopened, &rig, &exact, req.clone()).is_err());
    let resumed = b
        .call("goal.update", json!({"session":"auto","op":"resume"}))
        .unwrap();
    let stale_pause = b.call("goal.update", json!({"session":"auto","op":"pause","goal_id":goal["id"],"turn":0,"reason":"earlier client"})).unwrap();
    assert_eq!(stale_pause["goal"]["state"], "active");
    let late = reopened.call("goal.update", json!({"session":"auto","op":"settle","run":passed["id"],"goal_id":goal["id"],"turn":0,"tools":1,"tokens":4})).unwrap();
    assert_eq!(late["next"], "none", "{late}");
    assert_ne!(resumed["goal"]["id"], goal["id"]);
    assert!(start(&mut reopened, &rig, &exact, req).is_err());
    assert_eq!(rig.read("checks"), "x");

    // The workspace is still identical, but pausing retired this receipt.
    // Even a legacy settlement with no turn must not finish the next one.
    let id = &resumed["goal"]["id"];
    let req = json!({"session":"auto", "goal_check":{"id":id,"turn":0}});
    let passed = finish(&mut reopened, &rig, &exact, req);
    assert_eq!(passed["exit_code"], 0);
    b.call(
        "goal.update",
        json!({"session":"auto","op":"pause","reason":"inspect"}),
    )
    .unwrap();
    let after = b
        .call("goal.update", json!({"session":"auto","op":"resume"}))
        .unwrap();
    assert_eq!(after["goal"]["turns"], 1);
    for legacy in [true, false] {
        let mut settle =
            json!({"session":"auto","op":"settle","run":passed["id"],"tools":1,"tokens":2});
        if !legacy {
            settle["goal_id"] = id.clone();
            settle["turn"] = json!(1);
        }
        let old = reopened.call("goal.update", settle).unwrap();
        assert_eq!(old["next"], "none", "{old}");
        assert_eq!(old["goal"], after["goal"]);
    }

    // A second client may stop it, not adopt a live check as its own or
    // discharge an outstanding receipt with an unrelated settlement.
    let slow = "printf ready > ../ready; exec sleep 15";
    let g = b.call("goal.update", json!({"op":"start","session":"live","cwd":rig.repo,"objective":"stop","approved":true,"check":slow})).unwrap()["goal"].take();
    let check = json!({"session":"live","goal_check":{"id":g["id"],"turn":0}});
    let run = start(&mut reopened, &rig, slow, check.clone()).unwrap();
    eventually("the automatic check runs", || {
        rig.home.join("ready").exists()
    });
    let replay = start(&mut b, &rig, slow, check).unwrap_err();
    assert!(
        replay["message"]
            .as_str()
            .unwrap()
            .contains("already running")
    );
    let ignored = b
        .call(
            "goal.update",
            json!({"session":"live","op":"settle","goal_id":g["id"],"turn":0,"tools":1,"tokens":1}),
        )
        .unwrap();
    assert_eq!(ignored["next"], "none");
    assert_eq!(ignored["goal"]["check_run"], run["id"]);
    b.call(
        "goal.update",
        json!({"session":"live","op":"stop","reason":"user stopped"}),
    )
    .unwrap();
    let ended = reopened.wait(run["id"].as_str().unwrap());
    assert_eq!(ended["status"], "cancelled", "{ended}");
}

#[test]
fn an_unsettled_check_belongs_to_its_session_and_a_pause_retires_its_turn() {
    let rig = Rig::new();
    let mut a = rig.serve();
    let mut b = rig.serve();
    let slow = "printf ready > ../ready; exec sleep 15";
    let g = a.call("goal.update", json!({"op":"start","session":"owner","cwd":rig.repo,"objective":"pause","approved":true,"check":slow})).unwrap()["goal"].take();
    let guard = json!({"session":"owner","goal_check":{"id":g["id"],"turn":0}});
    let check = start(&mut a, &rig, slow, guard.clone()).unwrap();
    eventually("the check runs", || rig.home.join("ready").exists());
    let move_goal = json!({"op":"move","session":"owner","to":"other"});
    assert!(b.call("goal.update", move_goal.clone()).is_err());
    b.call(
        "goal.update",
        json!({"op":"pause","session":"owner","reason":"user paused"}),
    )
    .unwrap();
    assert_eq!(a.wait(check["id"].as_str().unwrap())["status"], "cancelled");
    let delayed = a
        .call(
            "goal.update",
            json!({"session":"owner","op":"pause","limit":true,"until":1,"reason":"late reset"}),
        )
        .unwrap();
    assert_eq!(delayed["goal"]["reason"], "user paused");
    assert!(delayed["goal"]["until"].is_null());
    assert!(b.call("goal.update", move_goal.clone()).is_err());
    let resumed = b
        .call("goal.update", json!({"session":"owner","op":"resume"}))
        .unwrap()["goal"]
        .take();
    assert_eq!(resumed["turns"], 1, "{resumed}");
    assert!(resumed["check_run"].is_null());
    assert!(start(&mut a, &rig, slow, guard).is_err());
    assert_eq!(resumed["checks"], json!([]));
    b.call("goal.update", move_goal).unwrap();
    let next = start(
        &mut b,
        &rig,
        slow,
        json!({"session":"other","goal_check":{"id":g["id"],"turn":1}}),
    )
    .unwrap();
    assert_ne!(next["id"], check["id"]);
    b.call(
        "goal.update",
        json!({"session":"other","op":"stop","reason":"finished"}),
    )
    .unwrap();
    assert_eq!(b.wait(next["id"].as_str().unwrap())["status"], "cancelled");
}

#[test]
fn a_missing_automatic_check_needs_inspection_not_another_try() {
    let rig = Rig::new();
    let mut a = rig.serve();
    let command = "printf x >> ../checks";
    let g = a.call("goal.update", json!({"session":"lost","op":"start","cwd":rig.repo,"objective":"once","approved":true,"check":command})).unwrap()["goal"].take();
    let request = json!({"session":"lost","goal_check":{"id":g["id"],"turn":0}});
    let run = finish(&mut a, &rig, command, request.clone());
    drop(a);
    fs::remove_file(
        rig.home
            .join(".local/state/oms/runs")
            .join(run["id"].as_str().unwrap())
            .join("run.json"),
    )
    .unwrap();
    let mut b = rig.serve();
    let refused = start(&mut b, &rig, command, request).unwrap_err();
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("not running it again")
    );
    let paused = b.call("goal.get", json!({"session":"lost"})).unwrap();
    assert_eq!(paused["goal"]["state"], "paused");
    assert!(
        b.call("goal.update", json!({"session":"lost","op":"resume"}))
            .is_err()
    );
    assert_eq!(rig.read("checks"), "x");
}

#[test]
fn a_plan_reset_can_only_wake_its_original_pause_once_and_with_time_left() {
    let rig = Rig::new();
    let mut a = rig.serve();
    let mut b = rig.serve();
    let start = json!({"session":"plan","op":"start","cwd":rig.repo,"objective":"test","criteria":[{"text":"ready"}]});
    let g = a.call("goal.update", start).unwrap()["goal"].clone();
    let file = rig
        .home
        .join(".local/state/oms/cache")
        .join(oms_core::cache::name("goal", &["plan"]));
    // A reset that is due now, without advancing a real clock.
    let mut paused = g.clone();
    paused["state"] = json!("paused");
    paused["until"] = json!(1);
    paused["turns"] = json!(1);
    paused["tokens"] = json!(15);
    let wake = json!({"session":"plan","op":"resume","model":true,"goal_id":g["id"],"turn":1});
    for (key, value) in [
        ("deadline", json!(1)),
        ("max_turns", json!(1)),
        ("max_tokens", json!(15)),
        ("id", json!("replacement")),
        ("turns", json!(2)),
        ("state", json!("stopped")),
    ] {
        let mut changed = paused.clone();
        changed[key] = value;
        let saved = serde_json::to_vec(&changed).unwrap();
        fs::write(&file, &saved).unwrap();
        assert!(a.call("goal.update", wake.clone()).is_err(), "{key}");
        assert_eq!(fs::read(&file).unwrap(), saved);
    }
    fs::write(&file, serde_json::to_vec(&paused).unwrap()).unwrap();
    let awake = a.call("goal.update", wake.clone()).unwrap();
    assert_eq!(awake["goal"]["state"], "active");
    assert!(b.call("goal.update", wake).is_err());
    // A later limit can only put off when it goes on, never bring that forward.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (told, held) in [(3600, 3600), (600, 3600), (7200, 7200)] {
        let limit = json!({"session":"plan","op":"pause","reason":"usage limit","limit":true,"until":now + told});
        let paused = a.call("goal.update", limit).unwrap()["goal"].take();
        assert_eq!(paused["until"], now + held, "{paused}");
    }
}

#[test]
fn a_goal_check_does_not_cross_worktrees_or_ignore_a_submodule() {
    let rig = Rig::new();
    rig.git(&["worktree", "add", "-q", "--detach", "../sibling"]);
    rig.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        "../sibling",
        "module",
    ]);
    rig.git(&["commit", "-qm", "with module"]);
    let mut c = rig.serve();
    c.call("goal.update", json!({"op":"start","session":"modules","cwd":rig.repo,"objective":"check","approved":true,"check":"true"})).unwrap();
    let settle = |c: &mut Client, run: Value| {
        let out = c
            .call(
                "goal.update",
                json!({"op":"settle","session":"modules","run":run["id"],"tools":1,"tokens":0}),
            )
            .unwrap();
        out["goal"]["checks"].as_array().unwrap().last().unwrap()["verification"].clone()
    };
    let other = finish(
        &mut c,
        &rig,
        "true",
        json!({"session":"modules", "cwd":rig.home.join("sibling")}),
    );
    assert_eq!(settle(&mut c, other), "unverified");
    let here = |c: &mut Client| finish(c, &rig, "true", json!({"session":"modules"}));
    let before = here(&mut c);
    rig.git(&[
        "-C",
        "module",
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "--allow-empty",
        "-qm",
        "submodule revision",
    ]);
    assert_eq!(settle(&mut c, before), "stale");
    let clean = here(&mut c);
    fs::write(rig.repo.join("module/a.txt"), "dirty").unwrap();
    assert_eq!(settle(&mut c, clean), "inconclusive");
}

#[test]
fn a_required_worker_must_finish_and_its_patch_must_be_in_the_checked_tree() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let mine = json!({"session":"s"});
    let gate = c.run("FAKE=gate", json!({"session":"s","provider":"claude"}));
    let checks = crate::rig::boundary();
    let mut write = json!({"provider":"codex","action":"delegate","mode":"write","session":"s"});
    if checks {
        rig.break_bwrap();
        write["verify"] = json!("true");
    }
    let patch = c.finish("FAKE=edit", write);
    if checks {
        assert_eq!(patch["verify_pending"], true);
        fs::remove_file(rig.home.join("bin/bwrap")).unwrap();
    }
    // One that left nothing, and that another goes on with later.
    let short = json!({"provider":"codex","action":"delegate","mode":"write","session":"s","timeout_secs":1});
    let none = c.finish("FAKE=hang", short);
    let criterion = |worker: &str| json!({"text":"checked","command":"true","worker":worker});
    let worker = |run: &Value| criterion(run["id"].as_str().unwrap());
    let items = json!([criterion(&gate), worker(&patch), worker(&none)]);
    let mut start = json!({"session":"other","op":"start","objective":"integrate","criteria":items,"approved":true,"cwd":rig.repo});
    let foreign = c.call("goal.update", start.clone()).unwrap_err();
    assert!(
        foreign["message"].as_str().unwrap().contains("session"),
        "{foreign}"
    );
    start["session"] = json!("s");
    c.call("goal.update", start).unwrap();
    let tick = |item, run: &Value| json!({"session":"s","op":"update","item":item,"run":run["id"],"evidence":"checked"});
    let early = finish(&mut c, &rig, "true", mine.clone());
    for (n, why) in [(1, "worker"), (2, if checks { "worker" } else { "patch" })] {
        let refused = c.call("goal.update", tick(n, &early)).unwrap_err();
        assert!(
            refused["message"].as_str().unwrap().contains(why),
            "{refused}"
        );
    }
    assert_eq!(rig.git(&["status", "--porcelain"]), "");
    rig.put("open", "");
    c.wait(&gate);
    // Make the same-second ordering deterministic: the command already
    // ended before this worker, even if the recorded wall clocks tie.
    let path = rig
        .home
        .join(format!(".local/state/oms/runs/{gate}/run.json"));
    let mut worker: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    worker["finished_at"] = early["created_at"].clone();
    fs::write(&path, serde_json::to_vec(&worker).unwrap()).unwrap();
    let stale = c.call("goal.update", tick(1, &early)).unwrap_err();
    assert!(
        stale["message"].as_str().unwrap().contains("worker"),
        "{stale}"
    );
    // A follow-up that holds its changes too stands for it from then on.
    let more = c.finish(
        "FAKE=put PUT=more",
        json!({"continue_run":patch["id"],"session":"s"}),
    );
    let before = finish(&mut c, &rig, "true", mine.clone());
    let refused = c.call("goal.update", tick(2, &before)).unwrap_err();
    assert!(
        refused["message"].as_str().unwrap().contains("patch"),
        "{refused}"
    );
    let apply = json!({"cwd":rig.repo,"id":more["id"],"forward":true});
    assert!(c.call("history.undo", apply).unwrap()["entry"].is_object());
    c.finish("FAKE=ok", json!({"continue_run":none["id"],"session":"s"}));
    let done = finish(&mut c, &rig, "true", mine);
    for n in 1..=3 {
        c.call("goal.update", tick(n, &done)).unwrap();
    }
    drop(c);
    let mut c = rig.serve();
    let settle = json!({"session":"s","op":"settle","tools":1,"tokens":0});
    assert_eq!(c.call("goal.update", settle).unwrap()["next"], "met");
}

#[test]
fn criteria_are_rechecked_together_even_after_reload() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let criteria = json!([{"text":"first","command":"true"},{"text":"second","command":"true"}]);
    c.call("goal.update", json!({"session":"criteria","op":"start","cwd":rig.repo,"objective":"both","approved":true,"criteria":criteria})).unwrap();
    let tick = |c: &mut Client, n| {
        let run = finish(c, &rig, "true", json!({"session":"criteria"}));
        c.call(
            "goal.update",
            json!({"session":"criteria","op":"update","item":n,"run":run["id"],"evidence":"ok"}),
        )
        .unwrap();
    };
    tick(&mut c, 1);
    let settle = json!({"session":"criteria","op":"settle","tools":1,"tokens":0});
    // Fail closed while the workspace is missing. Once it is available, check
    // the very same evidence again without re-running or re-ticking anything.
    let away = rig.home.join("repo-away");
    fs::rename(&rig.repo, &away).unwrap();
    let gone = c.call("goal.update", settle.clone()).unwrap();
    assert_eq!(gone["next"], "continue");
    assert_eq!(gone["goal"]["items"][0]["verification"], "inconclusive");
    assert_eq!(gone["goal"]["items"][0]["verified"], false);
    fs::rename(&away, &rig.repo).unwrap();
    let back = c.call("goal.update", settle.clone()).unwrap();
    assert_eq!(back["goal"]["items"][0]["verified"], true);
    assert_eq!(
        back["goal"]["items"][0]["run"],
        gone["goal"]["items"][0]["run"]
    );
    fs::write(rig.repo.join("a.txt"), "other\n").unwrap();
    drop(c);
    let mut c = rig.serve();
    tick(&mut c, 2);
    let out = c.call("goal.update", settle.clone()).unwrap();
    assert_eq!(out["next"], "continue");
    assert_eq!(out["goal"]["items"][0]["verification"], "stale");
    assert_eq!(out["goal"]["items"][1]["verified"], true);
    tick(&mut c, 1);
    assert_eq!(c.call("goal.update", settle).unwrap()["next"], "met");
}

#[test]
fn a_goal_takes_checked_evidence_counts_turns_and_moves_with_its_session() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let cwd = rig.repo.display().to_string();
    let get = |c: &mut Client, session: &str| {
        c.call("goal.get", json!({"session": session})).unwrap()["goal"].take()
    };
    let message = |e: Value| e["message"].as_str().unwrap().to_string();
    assert_eq!(get(&mut c, "s1"), Value::Null);
    let tick = |item: u32, run: &Value| json!({"session": "s1", "op": "update", "item": item, "evidence": "ran it", "run": run["id"]});
    let refused = c.call("goal.update", tick(1, &Value::Null)).unwrap_err();
    assert!(message(refused).contains("has no goal"));
    // Nothing to check it by: no goal.
    let vague = json!({"session": "s1", "op": "start", "cwd": cwd, "objective": "better"});
    let refused = c.call("goal.update", vague).unwrap_err();
    assert!(message(refused).contains("a goal needs a check"));
    // A criterion's command verifies it, so the user approves it, exactly as it runs.
    let criteria = json!([{"text": "port it", "command": "test -f a.txt"}, {"text": "tests pass", "command": "true"}]);
    // Times count in seconds: one from the second before the goal is older.
    let early = finish(&mut c, &rig, "true", json!({"session": "s1"}));
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // The user's shell prefix, which may hold a secret, is kept as runs keep it.
    let prefix = concat!("export GOAL_", "TOKEN=", "abc123def456ghi789");
    let mut start = json!({"session": "s1", "op": "start", "cwd": cwd, "objective": "port it", "criteria": criteria, "turns": 5, "workers": 1, "prefix": prefix});
    let unasked = c.call("goal.update", start.clone()).unwrap_err();
    assert!(message(unasked).contains("once the user approved it"));
    start["approved"] = json!(true);
    let mut padded = start.clone();
    padded["criteria"][1]["command"] = json!(" true");
    let refused = c.call("goal.update", padded).unwrap_err();
    assert!(message(refused).contains("exactly as it runs"));
    // Shown as one line, it hides nothing: no second line, no reordered or unseen text.
    for hidden in [
        "true\nrm -rf x",
        "true \u{202e}x",
        "true\u{200b}",
        "true\u{3164}",
    ] {
        let mut sly = start.clone();
        sly["criteria"][1]["command"] = json!(hidden);
        let refused = c.call("goal.update", sly).unwrap_err();
        assert!(message(refused).contains("one line, without invisible or direction"));
    }
    let started = c.call("goal.update", start.clone()).unwrap();
    assert!(!started.to_string().contains("abc123def456ghi789"));
    assert_eq!(
        (
            started["goal"]["items"].as_array().unwrap().len(),
            &started["goal"]["max_turns"]
        ),
        (2, &json!(5))
    );
    // A session hears about a different session's goal only in the same directory.
    let mut elsewhere = |session: &str, dir: &str| {
        c.call("goal.get", json!({"session": session, "cwd": dir}))
            .unwrap()["elsewhere"]
            == true
    };
    assert!(!elsewhere("s1", &cwd));
    assert!(elsewhere("s2", &format!("{cwd}/.")));
    assert!(!elsewhere("s2", &format!("{cwd}/..")));
    let again = c.call("goal.update", start).unwrap_err();
    assert!(message(again).contains("a goal is active already"));
    // Only a run of its own command where the goal works, in this session, since the
    // start, that exited 0 verifies it: not another command that passed, nor one of
    // another session, elsewhere, from before, or one that failed.
    let s1 = json!({"session": "s1"});
    let elsewhere = json!({"session": "s1", "cwd": "/"});
    for (item, run) in [
        (1, finish(&mut c, &rig, "true", s1.clone())),
        (
            1,
            finish(&mut c, &rig, "test -f a.txt", json!({"session": "other"})),
        ),
        (1, finish(&mut c, &rig, "test -f a.txt", elsewhere.clone())),
        (2, finish(&mut c, &rig, "true", elsewhere)),
        (2, early),
    ] {
        let refused = c.call("goal.update", tick(item, &run)).unwrap_err();
        assert!(message(refused).contains("where the goal works, in this session"));
    }
    // Behind the user's shell prefix it is still that command.
    let passed = finish(
        &mut c,
        &rig,
        &format!("{prefix}\ntest -f a.txt"),
        s1.clone(),
    );
    let ticked = c.call("goal.update", tick(1, &passed)).unwrap();
    assert_eq!(ticked["goal"]["items"][0]["verified"], true);
    let progress = json!({"session": "s1", "op": "update", "progress": "ported; tests left"});
    let noted = c.call("goal.update", progress).unwrap();
    assert_eq!(noted["goal"]["progress"], "ported; tests left");
    let settle =
        json!({"session": "s1", "op": "settle", "tools": 2, "tokens": 100, "continued": true});
    let after = c.call("goal.update", settle).unwrap();
    assert_eq!(
        (&after["next"], &after["goal"]["turns"]),
        (&json!("continue"), &json!(1))
    );
    // The goal lets one agent of its session run at once.
    let busy = c.run("look FAKE=gate", json!({"session": "s1"}));
    let error = c.try_run("and more", json!({"session": "s1"})).unwrap_err();
    assert_eq!(error["data"]["kind"], "limit_reached", "{error}");
    assert!(message(error).contains("lets 1 agents run at once"));
    // The detached scheduler and a second Pi have their own live maps.
    // Neither gets a fresh allowance for the same active goal.
    let mut peer = rig.serve();
    let error = peer
        .try_run("other request", json!({"session":"s1"}))
        .unwrap_err();
    assert_eq!(error["data"]["kind"], "limit_reached", "{error}");
    assert!(message(error).contains("lets 1 agents run at once"));
    let separate = peer.run("unrelated", json!({"session":"other"}));
    rig.put("open", "");
    c.wait(&busy);
    assert_eq!(peer.wait(&separate)["status"], "succeeded");
    let next = peer.run("other request", json!({"session":"s1"}));
    assert_eq!(peer.wait(&next)["status"], "succeeded");
    // A criterion without a command can only be claimed, so such a goal is never
    // met by ticks.
    let taken = json!({"session": "taken", "op": "start", "cwd": cwd, "objective": "x", "criteria": [{"text": "y"}]});
    c.call("goal.update", taken).unwrap();
    let mut proof = tick(1, &passed);
    proof["session"] = json!("taken");
    let refused = c.call("goal.update", proof.clone()).unwrap_err();
    assert!(message(refused).contains("has no command to verify it"));
    let claim = json!({"session": "taken", "op": "update", "item": 1, "evidence": "done"});
    c.call("goal.update", claim.clone()).unwrap();
    let settle = json!({"session": "taken", "op": "settle", "tools": 1, "tokens": 0});
    assert_eq!(c.call("goal.update", settle).unwrap()["next"], "continue");
    // A handoff takes a goal along, but not over a goal of the session it goes to,
    // and not one that is paused or stopped, which stays the user's; nor does that
    // take ticks.
    let onto = c.call(
        "goal.update",
        json!({"session": "s1", "op": "move", "to": "taken"}),
    );
    assert!(message(onto.unwrap_err()).contains("has a goal already"));
    let pause = json!({"session": "taken", "op": "pause", "reason": "Escape"});
    c.call("goal.update", pause).unwrap();
    let note = json!({"session": "taken", "op": "update", "progress": "more"});
    let refused = c.call("goal.update", note).unwrap_err();
    assert!(message(refused).contains("only an active goal takes ticks and progress"));
    let away = c.call(
        "goal.update",
        json!({"session": "taken", "op": "move", "to": "t2"}),
    );
    assert!(message(away.unwrap_err()).contains("stays until the user resumes or ends it"));
    // The session it was handed to sets no goal of its own until the user asks.
    let fresh = json!({"session": "t2", "op": "start", "cwd": cwd, "objective": "y", "criteria": [{"text": "z"}]});
    let refused = c.call("goal.update", fresh.clone()).unwrap_err();
    assert!(message(refused).contains("stays there, the user's to resume or end"));
    // A failed CI baseline is not a replacement and cannot release the guard.
    let bad = json!({"session":"t2","op":"start","cwd":rig.home,"objective":"CI","ci":true,"replace":true});
    assert!(c.call("goal.update", bad).is_err());
    let refused = c.call("goal.update", fresh.clone()).unwrap_err();
    assert!(message(refused).contains("stays there, the user's to resume or end"));
    let mut asked = fresh;
    asked["replace"] = json!(true);
    c.call("goal.update", asked).unwrap();
    // The model ends an active goal only in a turn the user's message began.
    let mut clear = json!({"session": "t2", "op": "clear", "model": true});
    let refused = c.call("goal.update", clear.clone()).unwrap_err();
    assert!(message(refused).contains("only when the user asks for it in a new message"));
    clear["asked"] = json!(true);
    c.call("goal.update", clear).unwrap();
    let refused = c.call("goal.update", claim).unwrap_err();
    assert!(message(refused).contains("only an active goal takes ticks"));
    // A handoff names the goal it saw: one set in its place since stays.
    let stale = json!({"session": "s1", "op": "move", "to": "s2", "goal_id": "replaced"});
    let refused = c.call("goal.update", stale).unwrap_err();
    assert!(message(refused).contains("goal changed since the handoff"));
    assert_eq!(get(&mut c, "s2"), Value::Null);
    let seen = get(&mut c, "s1")["id"].clone();
    // No crash window with two active owners: move the file itself. Holding
    // the old descriptor excludes an inode reused after unlink.
    use std::os::unix::fs::MetadataExt;
    let path = |s: &str| {
        rig.home
            .join(".local/state/oms/cache")
            .join(oms_core::cache::name("goal", &[s]))
    };
    let source = fs::File::open(path("s1")).unwrap();
    c.call(
        "goal.update",
        json!({"session": "s1", "op": "move", "to": "s2", "goal_id": seen}),
    )
    .unwrap();
    assert_eq!(get(&mut c, "s1"), Value::Null);
    assert_eq!(
        source.metadata().unwrap().ino(),
        fs::metadata(path("s2")).unwrap().ino()
    );
    // A tick without a run is only claimed, even for a criterion with a command, and
    // a claim meets nothing.
    let claim = json!({"session": "s2", "op": "update", "item": 2, "evidence": "the tests pass"});
    assert_eq!(
        c.call("goal.update", claim).unwrap()["goal"]["items"][1]["verified"],
        false
    );
    let settle = json!({"session": "s2", "op": "settle", "tools": 1, "tokens": 0});
    let after = c.call("goal.update", settle).unwrap();
    assert_eq!(after["next"], "continue");
    let passed = finish(&mut c, &rig, "true", json!({"session": "s2"}));
    let mut proof = tick(2, &passed);
    proof["session"] = json!("s2");
    c.call("goal.update", proof).unwrap();
    let met = c
        .call(
            "goal.update",
            json!({"session": "s2", "op": "settle", "tools": 1, "tokens": 0}),
        )
        .unwrap();
    assert_eq!(
        (&met["next"], &met["goal"]["state"]),
        (&json!("met"), &json!("met"))
    );
    // A new core still knows it: /reload with nothing running starts one.
    drop(c);
    let mut c = rig.serve();
    assert_eq!(get(&mut c, "s2")["state"], "met");
    let resumed = c
        .call("goal.update", json!({"session": "s2", "op": "resume"}))
        .unwrap_err();
    assert!(message(resumed).contains("start a new one"));
    // A check command runs only as the user approved it.
    let mut start = json!({"session": "s2", "op": "start", "cwd": cwd, "objective": "green", "check": "cargo test"});
    // A limit that cannot be met is refused, not lowered.
    for turns in [0, 51] {
        start["turns"] = json!(turns);
        let refused = c.call("goal.update", start.clone()).unwrap_err();
        assert!(message(refused).contains("turns must be 1 to 50"));
    }
    start["turns"] = json!(50);
    let unasked = c.call("goal.update", start.clone()).unwrap_err();
    assert!(message(unasked).contains("once the user approved it"));
    start["approved"] = json!(true);
    // Repeatedly seeing a live check does not make it a repeated failure.
    let pending = json!({"session":"pending","op":"start","cwd":cwd,"objective":"wait","check":"sleep 60","approved":true});
    c.call("goal.update", pending).unwrap();
    let running = self::start(&mut c, &rig, "sleep 60", json!({"session":"pending"})).unwrap();
    for _ in 0..6 {
        let op = json!({"session":"pending","op":"settle","run":running["id"],"signature":"running","tools":1,"tokens":0});
        let answer = c.call("goal.update", op).unwrap();
        assert_eq!(answer["next"], "continue");
        assert_eq!(answer["goal"]["same"], 0);
    }
    c.call("agent.cancel", json!({"id":running["id"]})).unwrap();
    c.wait(running["id"].as_str().unwrap());
    // A check that fails the same way again and again is counted.
    let started = c.call("goal.update", start.clone()).unwrap();
    assert_eq!(started["goal"]["max_turns"], 50);
    for same in 0..3 {
        let settle = json!({"session": "s2", "op": "settle", "tools": 1, "tokens": 0, "said": "cargo test: exit 101", "signature": "a"});
        let after = c.call("goal.update", settle).unwrap();
        assert_eq!(after["goal"]["same"], same);
    }
    let checks = get(&mut c, "s2")["checks"].take();
    assert_eq!(
        checks[2]["said"], "cargo test: exit 101",
        "the runtime keeps what each check said"
    );
    // The core meets a check goal itself, by a run of its check where the goal works,
    // in this session, since the start, that exited 0; the caller cannot claim it.
    let early = finish(&mut c, &rig, "test -f a.txt", json!({"session": "s3"}));
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let gate = json!({"session": "s3", "op": "start", "cwd": cwd, "objective": "a.txt", "check": "test -f a.txt", "approved": true, "prefix": "export P=1"});
    let mut both = gate.clone();
    both["ci"] = json!(true);
    let refused = c.call("goal.update", both).unwrap_err();
    assert!(message(refused).contains("a check command or ci, not both"));
    c.call("goal.update", gate).unwrap();
    let settle = |run: &Value| json!({"session": "s3", "op": "settle", "tools": 1, "tokens": 0, "said": "exit 0", "run": run["id"]});
    let mut claim = settle(&Value::Null);
    claim["met"] = json!(true);
    assert!(c.call("goal.update", claim).is_err());
    let s3 = json!({"session": "s3"});
    // Elsewhere the same command passes too.
    fs::write(rig.home.join("a.txt"), "").unwrap();
    let away = json!({"session": "s3", "cwd": rig.home});
    for run in [
        early,
        finish(&mut c, &rig, "true", s3.clone()),
        finish(&mut c, &rig, "test -f a.txt", json!({"session": "other"})),
        finish(&mut c, &rig, "test -f a.txt", away),
        finish(&mut c, &rig, "test -f gone.txt", s3.clone()),
    ] {
        assert_eq!(
            c.call("goal.update", settle(&run)).unwrap()["next"],
            "continue"
        );
    }
    let checks = get(&mut c, "s3")["checks"].take();
    assert_eq!(checks[4]["verification"], "unverified", "unrelated failure");
    let elsewhere = "exit 0; not a run of the goal's check where it works";
    for (at, said) in [elsewhere, elsewhere, elsewhere, elsewhere, "exit 0"]
        .iter()
        .enumerate()
    {
        assert_eq!(checks[at]["said"], *said, "check {at}");
    }
    // The check behind another shell prefix (a changed setting, a /reload) could never
    // meet it: the goal pauses for the user, and no turn is spent.
    let drifted = finish(&mut c, &rig, "export P=2\ntest -f a.txt", s3.clone());
    let paused = c.call("goal.update", settle(&drifted)).unwrap()["goal"].take();
    assert_eq!(
        (&paused["state"], &paused["reason"], &paused["turns"]),
        (
            &json!("paused"),
            &json!("the check command changed since the goal was set (shell prefix?)"),
            &json!(5)
        )
    );
    c.call("goal.update", json!({"session": "s3", "op": "resume"}))
        .unwrap();
    // Behind the prefix it was set with, it is the check.
    let passed = finish(&mut c, &rig, "export P=1\ntest -f a.txt", s3);
    assert_eq!(
        c.call("goal.update", settle(&passed)).unwrap()["next"],
        "met"
    );
    let stop = json!({"session": "s2", "op": "stop", "reason": "the user asked"});
    let stopped = c.call("goal.update", stop).unwrap()["goal"].take();
    assert_eq!(
        (&stopped["state"], &stopped["reason"]),
        (&json!("stopped"), &json!("the user asked"))
    );
    // What the user or a rule ended, only the user resumes or ends; the model
    // replaces it only when the user asked in a new message.
    let resume = json!({"session": "s2", "op": "resume", "model": true});
    let refused = c.call("goal.update", resume).unwrap_err();
    assert!(message(refused).contains("only the user resumes"));
    let clear = json!({"session": "s2", "op": "clear", "model": true});
    let refused = c.call("goal.update", clear).unwrap_err();
    assert!(message(refused).contains("only the user ends a paused or stopped goal"));
    let refused = c.call("goal.update", start.clone()).unwrap_err();
    assert!(message(refused).contains("only when they ask in a new message"));
    start["replace"] = json!(true);
    let fresh = c.call("goal.update", start).unwrap()["goal"].take();
    assert_eq!(
        (&fresh["state"], &fresh["same"]),
        (&json!("active"), &json!(0))
    );
    c.call("goal.update", json!({"session": "s2", "op": "clear"}))
        .unwrap();
    assert_eq!(get(&mut c, "s2"), Value::Null);
    // A goal file that cannot be read is said so, not taken for none; the user can
    // still clear it.
    let cache = rig.home.join(".local/state/oms/cache");
    let file = cache.join(oms_core::cache::name("goal", &["s2"]));
    fs::write(&file, "{").unwrap();
    let broken = c.call("goal.get", json!({"session": "s2"})).unwrap_err();
    assert!(message(broken).contains("cannot be read"));
    let model = json!({"session": "s2", "op": "clear", "model": true});
    let refused = c.call("goal.update", model).unwrap_err();
    assert!(message(refused).contains("cannot be read"));
    let set = json!({"session": "s2", "op": "start", "cwd": cwd, "objective": "x", "criteria": [{"text": "y"}]});
    assert!(c.call("goal.update", set.clone()).is_err());
    fs::write(&file, [0xc3]).unwrap();
    assert!(c.call("goal.update", set).is_err());
    assert_eq!(fs::read(&file).unwrap(), [0xc3]);
    c.call("goal.update", json!({"session": "s2", "op": "clear"}))
        .unwrap();
    assert_eq!(get(&mut c, "s2"), Value::Null);
    // A check command asked for the OMS sandbox runs in it around its repository: the
    // repository is writable, the home directory around it is not. Where it cannot be
    // made, the command does not run, and `initialize` says it is not there.
    let env = json!({"PATH": "/usr/bin:/bin", "HOME": rig.home});
    let boxed = json!({"sandbox": true, "env": env});
    let there = |c: &mut Client| {
        let hello = c.call(
            "initialize",
            json!({"protocol_version": oms_core::PROTOCOL_VERSION}),
        );
        let expected = hello.unwrap()["goal_check_sandbox"].as_bool().unwrap();
        let lazy = c
            .call(
                "initialize",
                json!({"protocol_version":oms_core::PROTOCOL_VERSION,"defer_goal_probe": true}),
            )
            .unwrap();
        assert_eq!(lazy.get("goal_check_sandbox"), Some(&Value::Null));
        assert_eq!(
            c.call("goal.sandbox", json!({})).unwrap()["sandbox"],
            expected
        );
        expected
    };
    if boundary() {
        assert!(there(&mut c));
        let run = finish(&mut c, &rig, "touch made \"$HOME/out\"", boxed.clone());
        assert!(rig.repo.join("made").exists(), "{run}");
        assert!(!rig.home.join("out").exists(), "{run}");
        rig.break_bwrap();
    }
    assert!(!there(&mut c));
    let run = finish(&mut c, &rig, "touch never", boxed);
    assert_eq!(run["status"], "failed", "{run}");
    assert!(message(run["error"].clone()).contains("the OMS sandbox is unavailable: "));
    assert!(!rig.repo.join("never").exists());
}

#[test]
fn what_cannot_be_a_job_is_refused() {
    let rig = Rig::new();
    let mut c = rig.serve();
    for (command, extra) in [
        (" ", json!({})),
        ("true", json!({"cwd": "/no/such/place"})),
        ("true", json!({"shell": "/no/such/shell"})),
    ] {
        let error = start(&mut c, &rig, command, extra).unwrap_err();
        assert_eq!(error["data"]["kind"], "invalid_request");
    }
    let error = c.try_run("rm -r x", json!({"action": "job"})).unwrap_err();
    assert_eq!(error["data"]["kind"], "invalid_request", "{error}");

    // Jobs take no worker's place, and their number has an end too.
    for _ in 0..16 {
        start(&mut c, &rig, "sleep 60", json!({})).unwrap();
    }
    let error = start(&mut c, &rig, "true", json!({})).unwrap_err();
    assert_eq!(error["data"]["kind"], "limit_reached", "{error}");
    assert_eq!(c.finish("look", json!({}))["status"], "succeeded");
}

#[test]
fn the_middle_of_a_ten_mib_job_survives_by_default() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let run = finish(
        &mut c,
        &rig,
        "awk 'BEGIN { for(i=0;i<10240;i++) {if(i==5120) print \"CUDA kernel.cu:73\"; printf \"%01023d\\n\", i} }'; exit 17",
        json!({}),
    );
    assert_eq!(run["exit_code"], 17);
    let page = c
        .call("agent.output", json!({"id":run["id"],"offset":5*1024*1024}))
        .unwrap();
    assert!(
        page["text"]
            .as_str()
            .unwrap()
            .starts_with("CUDA kernel.cu:73\n")
    );
}

#[test]
fn the_end_of_a_long_log_survives_and_any_part_can_be_read() {
    let rig = Rig::new();
    rig.config("[limits]\njob_head_mib = 3\n");
    let mut c = rig.serve();
    let command =
        "seq -f 'line %.0f of a long log' 1 300000; echo 'boom: error in the last part'; exit 1";
    let run = finish(&mut c, &rig, command, json!({}));
    let text = log(&run);
    assert!(text.len() < 5 * 1024 * 1024, "{}", text.len());
    assert!(text.starts_with("line 1 of") && text.contains("\n[… the middle of this output"));
    assert!(text.ends_with("line 300000 of a long log\nboom: error in the last part\n"));
    let summary = run["summary"].as_str().unwrap();
    assert!(summary.len() <= 2500 && summary.ends_with("boom: error in the last part"));

    let mut page = |offset: Value| {
        let mut params = json!({"id": run["id"]});
        if !offset.is_null() {
            params["offset"] = offset;
        }
        c.call("agent.output", params).unwrap()
    };
    let (first, last) = (page(json!(0)), page(Value::Null));
    assert!(last["text"].as_str().unwrap().ends_with("last part\n"));
    let next = page(first["next"].clone());
    let joined = format!(
        "{}{}",
        first["text"].as_str().unwrap(),
        next["text"].as_str().unwrap()
    );
    assert!(text.starts_with(&joined) && joined.len() > 40_000);
    let files = fs::read_dir(
        std::path::Path::new(run["log"].as_str().unwrap())
            .parent()
            .unwrap(),
    );
    assert!(
        files
            .unwrap()
            .all(|f| !f.unwrap().file_name().to_string_lossy().starts_with("tail"))
    );

    // So does a failure among passed cases, though its time begins like a total of zero.
    let command = "seq -f 'case %.0f passed 0.41s' 1 200; echo 'case 201 failed 0.42s'; \
                   seq -f 'case %.0f passed 0.40s' 202 400; echo '399 passed, 1 failed'; exit 1";
    let run = finish(&mut c, &rig, command, json!({}));
    assert_eq!(
        (&run["status"], &run["exit_code"]),
        (&json!("failed"), &json!(1))
    );
    let summary = run["summary"].as_str().unwrap();
    assert!(
        summary.len() <= 2500 && summary.contains("\ncase 201 failed 0.42s\n"),
        "{summary}"
    );
}

#[test]
fn what_a_long_command_said_outlives_many_short_ones() {
    let rig = Rig::new();
    rig.config("[limits]\nkeep_runs = 2\n");
    let mut c = rig.serve();
    let agent = c.finish("look", json!({}));
    let command = "echo building; while [ ! -e ../open ]; do sleep 0.02; done; echo built";
    let long = start(&mut c, &rig, command, json!({})).unwrap();
    let short: Vec<_> = (0..4)
        .map(|_| finish(&mut c, &rig, "true", json!({})))
        .collect();
    rig.put("open", "");
    let long = c.wait(long["id"].as_str().unwrap());
    finish(&mut c, &rig, "true", json!({}));
    assert_eq!(log(&long), "building\nbuilt\n");
    eventually("the others are gone", || {
        short
            .iter()
            .all(|run| !std::path::Path::new(run["log"].as_str().unwrap()).exists())
    });
    // Nor do they push out what an agent reported.
    c.call("agent.result", json!({"id": agent["id"]})).unwrap();
}

#[test]
fn progress_shows_as_activity_and_only_its_last_state_is_kept() {
    let rig = Rig::new();
    let mut c = rig.serve();
    // Don't require a throttled notification to land between two wall-clock sleeps.
    let command = "printf '\\r2/3 steps'; while [ ! -e ../next_progress ]; do sleep 0.05; done; \
                   printf '\\r3/3 steps\\n'; \
                   printf 'dos\\r\\n'; while [ ! -e ../open ]; do sleep 0.05; done; \
                   seq -f 'row %.0f 0123456789012345678901234567890123456789' 1 90000; \
                   while [ ! -e ../close ]; do sleep 0.05; done";
    let run = start(&mut c, &rig, command, json!({})).unwrap();
    c.until(|n| n["params"]["activity"] == "2/3 steps");
    rig.put("next_progress", "");
    let id = json!({"id": run["id"]});
    eventually("the first lines", || {
        rig.read(&format!(
            ".local/state/oms/runs/{}/log-0",
            run["id"].as_str().unwrap()
        )) == "3/3 steps\ndos\n"
    });
    // Also beyond what the first part of a log holds, the newest lines show.
    rig.put("open", "");
    let mut shown = String::new();
    eventually("the newest lines", || {
        let page = c.call("agent.output", id.clone()).unwrap();
        shown = page["text"].as_str().unwrap().into();
        shown.contains("row 90000 ")
    });
    rig.put("close", "");
    assert_eq!(c.wait(run["id"].as_str().unwrap())["status"], "succeeded");
}

#[test]
fn timeout_and_cancel_end_the_whole_tree() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let tree = "echo begun; sleep 300 & echo $! >../grandchild; setsid sleep 300 & echo $! >../detached; wait";
    let run = finish(&mut c, &rig, tree, json!({"timeout_secs": 1}));
    assert_eq!(
        (&run["status"], &run["error"]["kind"], &run["summary"]),
        (&json!("timed_out"), &json!("timeout"), &json!("begun"))
    );
    assert_eq!(run["exit_code"], Value::Null);
    eventually("nothing is left", || {
        !alive(&rig.read("grandchild")) && !alive(&rig.read("detached"))
    });

    for elsewhere in [false, true] {
        fs::remove_file(rig.home.join("detached")).unwrap();
        let run = start(&mut c, &rig, tree, json!({})).unwrap();
        let id = run["id"].as_str().unwrap();
        eventually("it runs", || rig.read("detached").ends_with('\n'));
        if elsewhere {
            assert!(rig.cli(&["cancel", id]).status.success());
        } else {
            c.call("agent.cancel", json!({"id": id})).unwrap();
        }
        assert_eq!(c.wait(id)["status"], "cancelled");
        eventually("nothing is left", || {
            !alive(&rig.read("grandchild")) && !alive(&rig.read("detached"))
        });
    }

    // A program in a session of its own, like the core of a nested Pi, can still
    // clean up although the shell is gone at once.
    let tree = "setsid sh -c 'trap \"sleep 0.5; echo clean >../said; exit\" TERM; echo up >../up; \
                while :; do sleep 0.1; done' & wait";
    let run = start(&mut c, &rig, tree, json!({})).unwrap();
    eventually("it runs", || rig.read("up") == "up\n");
    c.call("agent.cancel", json!({"id": run["id"]})).unwrap();
    assert_eq!(c.wait(run["id"].as_str().unwrap())["status"], "cancelled");
    assert_eq!(rig.read("said"), "clean\n");
    // So can one that a second process stops.
    let tree = "trap 'sleep 0.5; echo clean >../bye; exit' TERM; echo up >../here; \
                while :; do sleep 0.1; done";
    let run = start(&mut c, &rig, tree, json!({})).unwrap();
    eventually("it runs", || rig.read("here") == "up\n");
    let id = run["id"].as_str().unwrap();
    assert!(rig.cli(&["cancel", id]).status.success());
    assert_eq!(c.wait(id)["status"], "cancelled");
    assert_eq!(rig.read("bye"), "clean\n");

    // Pi takes a second signal for an order to stop at once.
    let tree = "sh -c 'trap \"echo term >>../terms\" TERM; echo up >../second; \
                until [ -s ../terms ]; do sleep 0.1; done; sleep 0.5; echo end >>../terms'; echo done";
    let run = start(&mut c, &rig, tree, json!({})).unwrap();
    eventually("it runs", || rig.read("second") == "up\n");
    c.call("agent.cancel", json!({"id": run["id"]})).unwrap();
    assert_eq!(c.wait(run["id"].as_str().unwrap())["status"], "cancelled");
    assert_eq!(rig.read("terms"), "term\nend\n");
}

#[test]
fn a_job_ends_with_its_core_however_that_ends() {
    let rig = Rig::new();
    let command = "echo begun; setsid sleep 300 & echo $! >../detached; wait";
    let mut c = rig.serve();
    let first = start(&mut c, &rig, command, json!({})).unwrap();
    eventually("it runs", || rig.read("detached").ends_with('\n'));
    drop(c);
    assert!(!alive(&rig.read("detached")));
    let runs = rig.json(&["agents"]);
    assert_eq!(
        (&runs[0]["id"], &runs[0]["error"]["message"]),
        (&first["id"], &json!("its session ended"))
    );

    fs::remove_file(rig.home.join("detached")).unwrap();
    let mut c = rig.serve();
    let second = start(&mut c, &rig, command, json!({})).unwrap();
    eventually("it runs", || rig.read("detached").ends_with('\n'));
    // What a killed core had not read yet is lost with it.
    eventually("the core has its output", || {
        let run = c.call("agent.get", json!({"id": second["id"]})).unwrap();
        run["run"]["activity"] == "begun"
    });
    c.child.kill().unwrap();
    c.child.wait().unwrap();
    let mut c = rig.serve();
    let run = c.call("agent.get", json!({"id": second["id"]})).unwrap()["run"].take();
    assert_eq!(
        (&run["status"], &run["summary"]),
        (&json!("interrupted"), &json!("begun"))
    );
    assert_eq!(log(&run), "begun\n");
    assert!(!alive(&rig.read("detached")));
}

#[test]
fn secrets_stay_out_of_every_record_of_a_job() {
    let rig = Rig::new();
    let secret = [
        "sk-",
        "ant-",
        "api03-",
        "abcdefghijklmnopqrstuvwxyz0123456789",
    ]
    .concat();
    rig.put("secret", &secret);
    let mut c = rig.serve();
    let command = format!("cat ../secret; echo; printf '\\033[31mred\\033[0m\\n'; [ {secret} ]");
    let run = finish(
        &mut c,
        &rig,
        &command,
        json!({"name": format!("with {secret}"), "env": {"PATH": "/usr/bin:/bin", "X": "only-the-command-knows"}}),
    );
    assert!(!run.to_string().contains("only-the-command-knows"));
    assert_eq!(
        run["status"], "succeeded",
        "the command itself is untouched"
    );
    assert_eq!(run["summary"], "[redacted]\nred");
    let dir = std::path::Path::new(run["log"].as_str().unwrap())
        .parent()
        .unwrap();
    for file in fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        let text = fs::read_to_string(&path).unwrap();
        for hidden in [&secret, "only-the-command-knows"] {
            assert!(!text.contains(hidden), "{path:?}");
        }
    }
}

/// Only refusals: nothing here gets as far as starting a program or a unit.
#[test]
fn limit_refuses_what_it_cannot_launch() {
    let rig = Rig::new();
    // No such program, should a refusal ever be lost.
    let program = "/nonexistent/oms-limit-test";
    let refused = |args: &[&str], says: &str| {
        let out = rig.cli(args);
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        assert!(error.contains(says), "{args:?}: {error}");
    };
    refused(&["limit"], "PROGRAM");
    refused(&["limit", "--"], "PROGRAM");
    refused(&["limit", "--threads", "2"], "PROGRAM");
    for wait in ["0", "3601"] {
        refused(&["limit", "--wait", wait, "--", program], "--wait");
    }
    refused(&["limit", "--", ""], "needs a program");
    refused(&["limit", program], "unexpected argument");
    for threads in ["0", "65536", "-1", "two", ""] {
        let threads = format!("--threads={threads}");
        refused(&["limit", &threads, "--", program], "--threads");
    }
    refused(&["limit", "--json", "--", program], "has no --json");
    refused(&["--json", "limit", "--", program], "has no --json");
    refused(&["--view", "limit", "--", program], "open a session");
    rig.config("[resources]\ncpus = 4\nthreads = 2\n");
    refused(&["limit", "--threads=3", "--", program], "exceeds");
    rig.config("[resources]\ncpus = 0\n");
    refused(&["limit", "--", program], "resources.cpus");
}
