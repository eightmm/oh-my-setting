//! What GitHub says, through a stand-in for `gh`.
use crate::rig::{Client, Rig, eventually};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::symlink, path::Path, process::Output, time::Instant};

const OTHER: &str = "1111111111111111111111111111111111111111";

fn rig() -> Rig {
    let rig = Rig::new();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/gh.sh");
    symlink(fs::canonicalize(fake).unwrap(), rig.home.join("bin/gh")).unwrap();
    let url = "https://github.com/someone/thing.git";
    rig.git(&["remote", "add", "origin", url]);
    rig
}

fn check(name: &str, status: &str, conclusion: &str, started: &str) -> Value {
    json!({
        "__typename": "CheckRun", "name": name, "status": status, "conclusion": conclusion,
        "startedAt": started, "detailsUrl": "https://github.com/someone/thing/actions/runs/7/job/70",
        "checkSuite": {"workflowRun": {"event": "push", "workflow": {"name": "ci"}}}
    })
}
fn done(name: &str, conclusion: &str) -> Value {
    check(name, "COMPLETED", conclusion, "2026-01-01T00:00:00Z")
}
fn on(checks: &[Value]) -> Value {
    json!({
        "checkSuites": {"nodes": [{"status": "QUEUED", "workflowRun": null}]},
        "statusCheckRollup": {"contexts": {"totalCount": checks.len(), "nodes": checks}}
    })
}
fn pull(number: u64, state: &str, head: &str) -> Value {
    json!({
        "number": number, "title": "A change", "url": format!("https://github.com/someone/thing/pull/{number}"),
        "state": state, "isDraft": false, "baseRefName": "main", "headRefOid": head,
        "isCrossRepository": false, "reviewDecision": null, "mergeable": "MERGEABLE",
        "mergeStateStatus": "CLEAN", "mergeCommit": null,
        "reviewThreads": {"nodes": [{"isResolved": false}, {"isResolved": true}]},
        "reviews": {"nodes": [{"author": {"login": "me"}}, {"author": {"login": "other"}}]},
        "commits": {"nodes": [{"commit": {"oid": head, "statusCheckRollup": {"state": "SUCCESS"}}}]}
    })
}
fn answer(rig: &Rig, object: Value, pulls: &[Value]) {
    let repo = json!({"nameWithOwner": "someone/thing", "pullRequests": {"nodes": pulls}, "object": object});
    let reply = json!({"data": {"viewer": {"login": "me"}, "repository": repo}});
    rig.put("gh.json.new", &reply.to_string());
    fs::rename(rig.home.join("gh.json.new"), rig.home.join("gh.json")).unwrap();
}
fn ask(c: &mut Client, rig: &Rig, refresh: bool) -> Value {
    let params = json!({"cwd": rig.repo.display().to_string(), "refresh": refresh});
    c.call("github.status", params).unwrap()
}
fn calls(rig: &Rig) -> usize {
    rig.read("gh-calls").lines().count()
}
fn said(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into()
}

#[test]
fn checks_count_for_the_commit_here_and_only_in_their_newest_run() {
    let rig = rig();
    let mut c = rig.serve();
    let suite =
        |status: &str| json!({"nodes": [{"status": status, "workflowRun": {"event": "push"}}]});
    let mut waits = on(&[done("a", "SUCCESS")]);
    waits["checkSuites"] = suite("IN_PROGRESS");
    let mut many = on(&[done("a", "SUCCESS")]);
    many["statusCheckRollup"]["contexts"]["totalCount"] = json!(150);
    let status =
        json!({"__typename": "StatusContext", "context": "s", "state": "ERROR", "targetUrl": ""});
    let first = check("a", "COMPLETED", "FAILURE", "2026-01-01T00:00:00Z");
    let again = check("a", "COMPLETED", "SUCCESS", "2026-01-01T01:00:00Z");
    let rerun = check("a", "QUEUED", "", "");
    for (object, state) in [
        (Value::Null, "unknown"),
        (
            json!({"checkSuites": {"nodes": []}, "statusCheckRollup": null}),
            "no_checks",
        ),
        (on(&[done("a", "SUCCESS"), done("b", "SKIPPED")]), "passed"),
        (on(&[done("a", "SKIPPED"), done("b", "NEUTRAL")]), "skipped"),
        (
            on(&[done("a", "SUCCESS"), done("b", "CANCELLED")]),
            "cancelled",
        ),
        (
            on(&[
                done("a", "TIMED_OUT"),
                check("b", "IN_PROGRESS", "", "2026"),
            ]),
            "failed",
        ),
        (
            on(&[done("a", "SUCCESS"), check("b", "IN_PROGRESS", "", "2026")]),
            "pending",
        ),
        (on(&[done("a", "SUCCESS"), status]), "failed"),
        (on(&[again.clone(), first.clone()]), "passed"),
        (on(&[rerun, first, again]), "pending"),
        // A job of a running workflow has no check before the one it needs ends.
        (waits, "pending"),
        (many, "unknown"),
    ] {
        let pushed = !object.is_null();
        answer(&rig, object, &[]);
        let seen = ask(&mut c, &rig, true)["reading"]["value"].take();
        assert_eq!(seen["checks"]["state"], state, "{seen}");
        assert_eq!(seen["pushed"], pushed);
        assert_eq!(seen["pull"], Value::Null);
    }
}

#[test]
fn a_pull_request_belongs_here_by_commit_or_as_the_open_one_of_this_branch() {
    let contract: Value =
        serde_json::from_str(include_str!("../../../../tests/fixtures/protocol.json")).unwrap();
    let rig = rig();
    let mut c = rig.serve();
    let mut seen = |pulls: &[Value]| {
        answer(&rig, on(&[done("a", "SUCCESS")]), pulls);
        ask(&mut c, &rig, true)["reading"]["value"].take()
    };
    let all = seen(&[pull(5, "OPEN", "@HERE@")]);
    for (part, value) in [
        ("hosted", &all),
        ("checks", &all["checks"]),
        ("pull", &all["pull"]),
    ] {
        let mut want: Vec<_> = contract[part]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        want.sort_unstable();
        assert_eq!(
            value.as_object().unwrap().keys().collect::<Vec<_>>(),
            want,
            "{part}"
        );
    }
    let of = |p: &Value| (p["number"].clone(), p["state"].clone(), p["here"].clone());
    assert_eq!(of(&all["pull"]), (json!(5), json!("open"), json!(true)));
    assert_eq!(
        (&all["pull"]["unresolved"], &all["pull"]["reviews"]),
        (&json!(1), &json!(1))
    );

    // Pushed from elsewhere: its green light is not the light of this commit.
    let moved = seen(&[pull(5, "OPEN", OTHER)]);
    assert_eq!(of(&moved["pull"]), (json!(5), json!("open"), json!(false)));
    // An earlier use of the branch name, and a stranger's fork with the same one.
    let mut fork = pull(9, "OPEN", OTHER);
    fork["isCrossRepository"] = json!(true);
    assert_eq!(seen(&[fork, pull(3, "MERGED", OTHER)])["pull"], Value::Null);
    let merged = seen(&[pull(3, "MERGED", "@HERE@")]);
    assert_eq!(
        of(&merged["pull"]),
        (json!(3), json!("merged"), json!(true))
    );
    let mut draft = pull(6, "OPEN", "@HERE@");
    draft["isDraft"] = json!(true);
    let draft = seen(&[pull(3, "CLOSED", "@HERE@"), draft]);
    assert_eq!(of(&draft["pull"]), (json!(6), json!("draft"), json!(true)));
}

#[test]
fn sessions_share_one_reading_and_a_failure_keeps_the_last_good_one() {
    let rig = rig();
    answer(&rig, on(&[check("a", "IN_PROGRESS", "", "2026")]), &[]);
    let (mut one, mut two) = (rig.serve(), rig.serve());
    let params = json!({"cwd": rig.repo.display().to_string()});
    let ids = (
        one.send("github.status", params.clone()),
        two.send("github.status", params),
    );
    let (a, b) = (one.reply(ids.0.into()), two.reply(ids.1.into()));
    assert_eq!(a["result"], b["result"]);
    assert_eq!(a["result"]["again_secs"], 30);
    assert_eq!(calls(&rig), 1, "one of them asked");

    rig.put("gh.fail", "1 error connecting to api.github.com");
    let failed = ask(&mut one, &rig, true);
    assert_eq!(failed["reading"]["error"]["kind"], "transport_error");
    assert_eq!(failed["reading"]["value"]["checks"]["state"], "pending");
    assert_eq!(
        ask(&mut two, &rig, false),
        failed,
        "it pauses before the next try"
    );
    assert_eq!(calls(&rig), 2);
    for (words, kind) in [
        (
            "4 To get started with GitHub CLI, please run: gh auth login",
            "auth_required",
        ),
        (
            "1 gh: API rate limit exceeded for user ID 1",
            "rate_limited",
        ),
        ("1 gh: Could not resolve to a Repository", "command_failed"),
    ] {
        rig.put("gh.fail", words);
        assert_eq!(ask(&mut one, &rig, true)["reading"]["error"]["kind"], kind);
    }
    fs::remove_file(rig.home.join("gh.fail")).unwrap();
    assert_eq!(ask(&mut one, &rig, true)["reading"]["error"], Value::Null);

    // The commit changed: nothing of the old one is left.
    let id = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    rig.git(&[&id[..], &["commit", "-q", "--allow-empty", "-m", "next"]].concat());
    answer(&rig, Value::Null, &[]);
    let next = ask(&mut one, &rig, false);
    assert_eq!(next["reading"]["value"]["pushed"], false);
    assert_eq!(next["again_secs"], Value::Null);

    let before = calls(&rig);
    rig.git(&["remote", "set-url", "origin", "/some/where"]);
    assert_eq!(
        ask(&mut one, &rig, true),
        json!({"reading": null, "again_secs": null})
    );
    assert_eq!(calls(&rig), before);
}

#[test]
fn without_gh_that_is_what_it_says() {
    let mut rig = rig();
    rig.uninstall("gh");
    // The system may have one of its own.
    symlink("/usr/bin/git", rig.home.join("bin/git")).unwrap();
    let path = rig.home.join("bin").display().to_string();
    rig.env.push(("PATH".into(), path));
    let gone = ask(&mut rig.serve(), &rig, true);
    assert_eq!(gone["reading"]["error"]["kind"], "not_installed", "{gone}");
}

#[test]
fn ci_waits_for_the_push_and_for_the_last_check_then_tells_the_result() {
    let rig = rig();
    answer(&rig, Value::Null, &[]);
    // The HUD looked before the push; that must not count after it.
    ask(&mut rig.serve(), &rig, false);
    let wait = |args: &[&str]| {
        rig.command()
            .args(["ci", "--every", "1"])
            .args(args)
            .output()
            .unwrap()
    };
    std::thread::scope(|s| {
        let waits = s.spawn(|| wait(&[]));
        eventually("it looks", || calls(&rig) >= 3);
        answer(&rig, on(&[check("a", "IN_PROGRESS", "", "2026")]), &[]);
        let seen = calls(&rig);
        eventually("it looks on", || calls(&rig) >= seen + 2);
        assert!(!waits.is_finished());
        answer(&rig, on(&[done("a", "SUCCESS")]), &[]);
        let out = waits.join().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(said(&out).ends_with(": 1 passed\n"), "{out:?}");
    });

    rig.put("gh.log", "a\tTest\t2026-01-01T00:00:00.1Z running\na\tTest\t2026-01-01T00:00:01.1Z error: it broke\n");
    answer(&rig, on(&[done("a", "FAILURE"), done("b", "SUCCESS")]), &[]);
    let out = wait(&[]);
    assert_eq!(out.status.code(), Some(1));
    let text = said(&out);
    assert!(
        text.contains("1 passed, 1 failed\nfailed: a (ci) https://"),
        "{text}"
    );
    assert!(
        text.contains("log of a\nrunning\nerror: it broke"),
        "{text}"
    );

    answer(&rig, Value::Null, &[]);
    assert!(said(&wait(&[])).contains("is not on GitHub"));
    rig.put("gh.fail", "4 please run: gh auth login");
    let began = Instant::now();
    let out = wait(&[]);
    assert!(
        !out.status.success() && began.elapsed().as_secs() < 5,
        "{out:?}"
    );
}

#[test]
fn ci_wakes_for_what_others_wrote_and_ends_with_the_pull_request() {
    let rig = rig();
    let green = || on(&[done("a", "SUCCESS")]);
    answer(&rig, green(), &[pull(5, "OPEN", "@HERE@")]);
    let remark = |text: &str| json!({"comments": {"nodes": [{"body": text, "author": {"login": "other"}}]}, "isResolved": false, "path": "a.txt", "line": 3});
    let found = json!({"reviewDecision": null, "reviews": {"nodes": []}, "reviewThreads": {"nodes": [remark("say hello twice")]}});
    let found = json!({"data": {"repository": {"pullRequest": found}}});
    rig.put("gh-reviews.json", &found.to_string());
    let wait = || {
        rig.command()
            .args(["ci", "--every", "1", "--reviews"])
            .output()
            .unwrap()
    };
    std::thread::scope(|s| {
        let waits = s.spawn(wait);
        eventually("it looks", || calls(&rig) >= 2);
        assert!(!waits.is_finished(), "what was there before wakes nobody");
        let mut more = pull(5, "OPEN", "@HERE@");
        more["reviewThreads"]["nodes"][1]["isResolved"] = json!(false);
        answer(&rig, green(), &[more]);
        let text = said(&waits.join().unwrap());
        assert!(text.contains("other at a.txt:3: say hello twice"), "{text}");
    });
    answer(&rig, green(), &[pull(5, "MERGED", "@HERE@")]);
    let out = wait();
    assert!(
        out.status.success() && said(&out).starts_with("PR #5 is merged."),
        "{out:?}"
    );
}

#[test]
fn a_later_watch_of_the_branch_ends_the_one_before_and_never_a_worker() {
    let rig = rig();
    answer(&rig, on(&[check("a", "IN_PROGRESS", "", "2026")]), &[]);
    let mut c = rig.serve();
    let path = format!("{}:/usr/bin:/bin", rig.home.join("bin").display());
    let command = format!("{} ci --every 1", env!("CARGO_BIN_EXE_oms-v2"));
    let params = json!({
        "command": command, "cwd": rig.repo.display().to_string(),
        "env": {"PATH": path, "HOME": rig.home.display().to_string()}
    });
    let mut start = || {
        let seen = calls(&rig);
        let run = c.call("job.start", params.clone()).unwrap()["run"].take();
        eventually("it looks", || calls(&rig) > seen);
        run["id"].as_str().unwrap().to_string()
    };
    let (first, second) = (start(), start());
    assert_eq!(c.wait(&first)["status"], "cancelled");
    let run = c.call("agent.get", json!({"id": second})).unwrap();
    assert_eq!(run["run"]["status"], "running");
    answer(&rig, on(&[done("a", "SUCCESS")]), &[]);
    assert_eq!(c.wait(&second)["status"], "succeeded");
}
