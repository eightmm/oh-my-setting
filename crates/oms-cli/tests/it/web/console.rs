//! `oms web --control --terminal`: a shell in the browser, in a tmux of this test only.
// Elsewhere only a login through Tailscale may act, so most of this is not asked there.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]
use super::*;
use std::os::unix::fs::DirBuilderExt;
use std::process::Command;

/// A rig whose tmux sockets are all below its own directory. Every server there ends with
/// it, and no other one is ever asked anything.
struct Desk {
    rig: Rig,
    tmp: PathBuf,
}

impl Desk {
    fn new() -> Option<Self> {
        let tmux = Command::new("tmux").arg("-V").output();
        if !tmux.is_ok_and(|o| o.status.success()) {
            eprintln!("skipped: no tmux here");
            return None;
        }
        let mut rig = Rig::new();
        rig.env
            .push(("TMPDIR".into(), rig.home.display().to_string()));
        let tmp = rig.home.join("t");
        fs::DirBuilder::new().mode(0o700).create(&tmp).unwrap();
        for (name, value) in [
            ("TMUX_TMPDIR", tmp.to_str().unwrap()),
            ("TERM", "xterm"),
            ("SHELL", "/bin/bash"),
            ("LANG", "C.UTF-8"),
        ] {
            rig.env.push((name.into(), value.into()));
        }
        // The fake would take a pane it is asked to scope and never run it.
        for name in ["systemd-run", "systemctl"] {
            rig.uninstall(name);
        }
        save(&store(&rig), &record(&rig, "r1", 50, RunStatus::Succeeded));
        Some(Self { rig, tmp })
    }

    /// The real tmux, on a socket name below the private directory.
    fn tmux(&self, socket: &str, args: &[&str]) -> Output {
        Command::new("tmux")
            .args(["-u", "-L", socket, "-f", "/dev/null"])
            .args(args)
            .env_clear()
            .env("HOME", &self.rig.home)
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("TMUX_TMPDIR", &self.tmp)
            .output()
            .unwrap()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        // By path, and only of sockets found in the private directory.
        let Ok(users) = fs::read_dir(&self.tmp) else {
            return;
        };
        for user in users.flatten() {
            let Ok(sockets) = fs::read_dir(user.path()) else {
                continue;
            };
            for socket in sockets.flatten() {
                let _ = Command::new("tmux")
                    .arg("-S")
                    .arg(socket.path())
                    .arg("kill-server")
                    .env("PATH", "/usr/bin:/bin")
                    .env_remove("TMUX")
                    .output();
            }
        }
    }
}

/// A process that stands still until this is dropped, also by a failing test: nothing else
/// could end a tmux server that does not answer.
struct Stopped(String);

impl Stopped {
    fn new(pid: &str) -> Self {
        let sent = Command::new("kill").args(["-STOP", pid]).status();
        assert!(sent.unwrap().success());
        Self(pid.into())
    }
}

impl Drop for Stopped {
    fn drop(&mut self) {
        let _ = Command::new("kill").args(["-CONT", &self.0]).status();
    }
}

/// A server with terminals, and a login that may use them.
fn terminals(rig: &Rig) -> Web {
    let mut web = Web::with(rig, &["--control", "--terminal"]);
    web.log_in();
    web
}

/// Another login of the same server.
fn another(rig: &Rig, web: &Web, flags: &[&str]) -> Web {
    let link = rig.json(&[&["web", "link"], flags].concat());
    let code = link["code"].as_str().unwrap_or_else(|| panic!("{link}"));
    // A process of its own: dropping this `Web` must not end the server.
    let child = Command::new("true").spawn().unwrap();
    let mut other = Web {
        child,
        port: web.port,
        door: None,
        code: code.into(),
        cookie: String::new(),
    };
    other.log_in();
    other
}

#[test]
fn direct_interactive_start_checks_only_the_requested_plan_and_refuses_overage() {
    let rig = Rig::new();
    save(&store(&rig), &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = terminals(&rig);
    let id = project(&web, &rig);
    fs::write(rig.home.join("claude.unread"), "").unwrap();
    let start = json!({"action":"open","program":"claude","check_plan":true});
    let missing =
        json!({"action":"attach","program":"claude","reference":"0".repeat(24),"check_plan":true});
    assert_eq!(terminal(&web, &id, &missing).status, 404);
    assert_eq!(rig.read("calls"), "");
    let denied = terminal(&web, &id, &start);
    assert_eq!(denied.status, 409, "{}", denied.body);
    let calls = rig.read("calls");
    assert!(calls.contains("claude auth status"));
    assert!(calls.lines().all(|s| s.starts_with("claude ")));
    assert!(
        web.get("/api/v1/overview").json()["programs"]
            .as_array()
            .is_none_or(Vec::is_empty)
    );
}

#[test]
fn direct_board_and_long_prompts_stay_private() {
    let rig = Rig::new();
    save(&store(&rig), &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = terminals(&rig);
    let control = another(&rig, &web, &["--control"]);
    let other = another(&rig, &web, &["--control", "--terminal"]);
    let path = format!("/api/v1/projects/{}/direct", project(&web, &rig));
    let post = |w: &Web, b: &Value| w.send("POST", &path, &w.ours(), &b.to_string());
    let board = json!({"action":"board"});
    let mut note = json!({"action":"board","post":{"id":"a".repeat(32),"target":"codex","text":"한".repeat(80000)}});
    assert_eq!(post(&control, &note).status, 403);
    assert_eq!(
        post(&web, &note).json()["notes"][0]["text"],
        note["post"]["text"]
    );
    assert_eq!(
        post(&web, &note).json()["notes"].as_array().unwrap().len(),
        1
    );
    note["post"]["text"] = "changed".into();
    assert_eq!(post(&web, &note).status, 400);
    // Shared across terminal logins of this user and with `oms board` CLI.
    assert_eq!(post(&other, &board).json()["notes"][0]["target"], "codex");
    assert_eq!(post(&web, &board).json()["notes"][0]["target"], "codex");
    let cli_board = rig.json(&["board", "show"]);
    assert_eq!(cli_board["posts"][0]["target"], "codex");
    let _ = rig.json(&[
        "board", "claim", "--as", "codex", "--owner", "codex-1", "a.txt",
    ]);
    let seen = post(&web, &board).json();
    assert_eq!(seen["claims"][0]["owner"], "codex-1");
    assert_eq!(seen["claims"][0]["path"], "a.txt");
    let released = post(
        &web,
        &json!({"action":"board","release":{"owner":"codex-1","files":["a.txt"]}}),
    );
    assert_eq!(released.status, 200, "{}", released.body);
    assert_eq!(released.json()["claims"], json!([]));
    let mut long =
        json!({"action":"preview","provider":"claude","task":"한".repeat(80_000),"write":false});
    assert_eq!(post(&web, &long).status, 200);
    long["task"] = "한".repeat(90_000).into();
    assert_eq!(post(&web, &long).status, 400);
    long["task"] = "read them".into();
    for (id, name) in [
        ("../../not-an-upload", ""),
        ("file", "notes.md"),
        ("not-uploaded.png", ""),
    ] {
        long["attachments"] = json!([{"id":id, "name":name}]);
        assert_eq!(post(&web, &long).status, 400);
    }
    let binary = web
        .ours()
        .replace("application/json", "application/octet-stream");
    let file = web
        .send("POST", "/api/v1/attachments", &binary, "review data")
        .json();
    let id = file["id"].as_str().unwrap();
    long["attachments"] = json!([{"id":id, "name":"notes.md"}]);
    let preview = post(&web, &long);
    assert_eq!(preview.status, 200);
    let start = json!({"action":"start", "ticket":preview.json()["ticket"]});
    std::fs::remove_file(rig.home.join(STATE).join("web/attachments").join(id)).unwrap();
    assert_eq!(post(&web, &start).status, 400);
    assert!(rig.model_calls().is_empty());
}

#[test]
fn direct_ultracode_requires_an_explicit_workflow_request() {
    let rig = Rig::new();
    rig.put("version.claude", "2.1.358 (Claude Code)");
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = terminals(&rig);
    let path = format!("/api/v1/projects/{}/direct", project(&web, &rig));
    let post = |b: &Value| web.send("POST", &path, &web.ours(), &b.to_string());
    let mut ultra = json!({"action":"preview", "provider":"claude", "task":"inspect",
        "write":false, "model":"opus", "effort":"ultracode"});
    assert!(post(&ultra).status >= 400);
    ultra["write"] = true.into();
    let preview = post(&ultra);
    assert_eq!(preview.status, 200, "{}", preview.body);
    assert_eq!(preview.json()["effort"], "ultracode");
    assert!(rig.model_calls().is_empty());
    let answer = post(&json!({"action":"start","ticket":preview.json()["ticket"]}));
    assert_eq!(answer.status, 202, "{}", answer.body);
    let id = answer.json()["run"].as_str().unwrap().to_owned();
    eventually("workflow task ended", || {
        store.load(&id).is_ok_and(|r| !r.status.is_live())
    });
    let run = store.load(&id).unwrap();
    assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
    assert_eq!(run.effort.as_deref(), Some("ultracode"));
    let call = rig.model_calls().pop().unwrap();
    assert!(call.contains("--effort ultracode"));
    assert!(call.contains("Bash,Workflow") && call.contains("failIfUnavailable"));
}

#[test]
fn direct_chat_project_access_is_explicit_and_cannot_cross_into_a_worker() {
    let rig = Rig::new();
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = terminals(&rig);
    let path = format!("/api/v1/projects/{}/direct", project(&web, &rig));
    let post = |b: &Value| web.send("POST", &path, &web.ours(), &b.to_string());
    let mut request = json!({"action":"preview","provider":"claude","task":"FAKE=edit","write":true,"project_chat":true});
    assert_eq!(post(&request).status, 400);
    request["chat"] = "b".repeat(24).into();
    let control = another(&rig, &web, &["--control"]);
    assert_eq!(
        control
            .send("POST", &path, &control.ours(), &request.to_string())
            .status,
        403
    );
    let send = |req: &Value| {
        let plan = post(req);
        assert_eq!(plan.status, 200, "{}", plan.body);
        assert_eq!(plan.json()["project_chat"], req["project_chat"]);
        let started = post(&json!({"action":"start","ticket":plan.json()["ticket"]}));
        assert_eq!(started.status, 202, "{}", started.body);
        let id = started.json()["run"].as_str().unwrap().to_owned();
        eventually("project chat finished", || {
            store.load(&id).is_ok_and(|r| !r.status.is_live())
        });
        let run = store.load(&id).unwrap();
        assert_eq!(run.status, RunStatus::Succeeded, "{:?}", run.error);
        run
    };
    request["project_chat"] = false.into();
    let isolated = send(&request);
    assert!(isolated.patch.is_some() && !rig.repo.join("made-by-claude").exists());
    request["project_chat"] = true.into();
    request["previous"] = isolated.id.into();
    assert_eq!(post(&request).status, 400);
    request["previous"] = Value::Null;
    let native = send(&request);
    assert!(native.patch.is_none() && rig.repo.join("made-by-claude").exists());
    request["previous"] = native.id.into();
    request["project_chat"] = false.into();
    assert_eq!(post(&request).status, 400);
    request["project_chat"] = true.into();
    request["task"] = "continue FAKE=subagent".into();
    let resumed = send(&request);
    assert_eq!(resumed.tools, 2);
    let events = web.read(&format!("/runs/{}/events?after=0&limit=50", resumed.id));
    let history = events.to_string();
    assert!(history.contains("agent#1/Agent Explore"), "{history}");
    assert!(history.contains("agent#1/Read src/lib.rs"), "{history}");
    assert!(!history.contains("private-tool-id") && !history.contains("internal task"));
    let calls = rig.model_calls();
    assert!(calls[0].contains("--settings"));
    assert!(!calls[1].contains("--settings") && calls[2].contains("--resume s-claude"));
    let overview = web.get("/api/v1/overview").json();
    assert!(
        overview["chats"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["reference"] == "b".repeat(24) && c["program"] == "claude"),
        "expected web chat in overview chats: {overview}"
    );
}

#[test]
fn direct_chat_project_access_supports_codex_and_agy() {
    for (provider, chat_key, session_id) in [
        ("codex", "c".repeat(24), "s-codex"),
        ("agy", "d".repeat(24), "s-agy"),
    ] {
        let rig = Rig::new();
        let store = store(&rig);
        save(&store, &record(&rig, "r1", 50, RunStatus::Succeeded));
        let web = terminals(&rig);
        let path = format!("/api/v1/projects/{}/direct", project(&web, &rig));
        let post = |b: &Value| web.send("POST", &path, &web.ours(), &b.to_string());
        let mut request = json!({
            "action": "preview",
            "provider": provider,
            "task": "FAKE=edit",
            "write": true,
            "project_chat": true,
        });
        assert_eq!(post(&request).status, 400, "{provider} requires chat key");
        request["chat"] = chat_key.clone().into();
        let control = another(&rig, &web, &["--control"]);
        assert_eq!(
            control
                .send("POST", &path, &control.ours(), &request.to_string())
                .status,
            403,
            "{provider} requires terminal grant"
        );
        let send = |req: &Value| {
            let plan = post(req);
            assert_eq!(plan.status, 200, "{provider}: {}", plan.body);
            assert_eq!(plan.json()["project_chat"], req["project_chat"]);
            let started = post(&json!({"action": "start", "ticket": plan.json()["ticket"]}));
            assert_eq!(started.status, 202, "{provider}: {}", started.body);
            let id = started.json()["run"].as_str().unwrap().to_owned();
            eventually("project chat finished", || {
                store.load(&id).is_ok_and(|r| !r.status.is_live())
            });
            let run = store.load(&id).unwrap();
            assert_eq!(
                run.status,
                RunStatus::Succeeded,
                "{provider}: {:?}",
                run.error
            );
            run
        };
        let marker = rig.repo.join(format!("made-by-{provider}"));
        request["project_chat"] = false.into();
        let isolated = send(&request);
        assert!(isolated.patch.is_some() && !marker.exists(), "{provider}");
        request["project_chat"] = true.into();
        request["previous"] = isolated.id.into();
        assert_eq!(post(&request).status, 400, "{provider} cannot switch scope");
        request["previous"] = Value::Null;
        let native = send(&request);
        assert!(native.patch.is_none() && marker.exists(), "{provider}");
        request["previous"] = native.id.into();
        request["project_chat"] = false.into();
        assert_eq!(post(&request).status, 400, "{provider} cannot leave scope");
        request["project_chat"] = true.into();
        request["task"] = "continue".into();
        send(&request);
        let calls: Vec<_> = rig
            .model_calls()
            .into_iter()
            .filter(|c| c.starts_with(&format!("{provider} ")))
            .collect();
        let exec_calls: Vec<_> = match provider {
            "codex" => calls
                .into_iter()
                .filter(|c| c.starts_with("codex exec "))
                .collect(),
            "agy" => calls
                .into_iter()
                .filter(|c| c.contains("--input-format stream-json"))
                .collect(),
            _ => unreachable!(),
        };
        assert_eq!(exec_calls.len(), 3, "{provider}: {exec_calls:?}");
        match provider {
            "codex" => {
                assert!(
                    exec_calls[0].contains("--sandbox workspace-write"),
                    "{exec_calls:?}"
                );
                for direct in &exec_calls[1..] {
                    assert!(
                        direct.contains("--sandbox danger-full-access")
                            && direct.contains("--ignore-user-config")
                            && direct.contains("--ignore-rules"),
                        "{direct}"
                    );
                }
                assert!(
                    exec_calls[2].contains(&format!("resume {session_id}")),
                    "{}",
                    exec_calls[2]
                );
            }
            "agy" => {
                assert!(exec_calls[0].contains("--sandbox"), "{exec_calls:?}");
                for direct in &exec_calls[1..] {
                    assert!(
                        !direct.contains("--sandbox")
                            && direct.contains("--mode auto")
                            && direct.contains("\"useG1Credits\":false")
                            && direct.contains("mcp(*)"),
                        "{direct}"
                    );
                }
                assert!(
                    exec_calls[2].contains(&format!("--conversation {session_id}")),
                    "{}",
                    exec_calls[2]
                );
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn direct_chat_waits_for_the_same_writing_cli() {
    let rig = Rig::new();
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = terminals(&rig);
    let path = format!("/api/v1/projects/{}/direct", project(&web, &rig));
    let post = |b: &Value| web.send("POST", &path, &web.ours(), &b.to_string());
    let start = |request: &Value| {
        let plan = post(request);
        assert_eq!(plan.status, 200, "{}", plan.body);
        let accepted = post(&json!({"action":"start","ticket":plan.json()["ticket"]}));
        assert_eq!(accepted.status, 202, "{}", accepted.body);
        accepted.json()["run"].as_str().unwrap().to_owned()
    };
    let first = start(
        &json!({"action":"preview","provider":"claude","task":"FAKE=slow","write":true,"chat":"a".repeat(24)}),
    );
    eventually("CLI started and PID recorded", || {
        !rig.model_calls().is_empty()
            && store
                .load(&first)
                .is_ok_and(|r| r.child.is_some() || !r.status.is_live())
    });
    let details = || web.get(&format!("/api/v1/runs/{first}")).json();
    let pid = store.load(&first).unwrap().child.unwrap().pid;
    assert_eq!(details()["chat_pid"], pid);
    assert!(details()["run"].get("child").is_none());
    let mut next = json!({"action":"preview","provider":"codex","task":"follow up",
        "write":true,"previous":first,"after_success":true,"chat":"b".repeat(24)});
    assert_eq!(post(&next).status, 400);
    next["chat"] = "a".repeat(24).into();
    assert_eq!(post(&next).status, 400);
    next["provider"] = "claude".into();
    let second = start(&next);
    assert_eq!(rig.model_calls().len(), 1);
    eventually("follow-up ended", || {
        store.load(&second).is_ok_and(|r| !r.status.is_live())
    });
    let done = store.load(&second).unwrap();
    assert!(details()["chat_pid"].is_null());
    assert_eq!(done.status, RunStatus::Succeeded, "{:?}", done.error);
    let calls = rig.model_calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[1].contains("--resume s-claude"));
    let input: Value =
        serde_json::from_slice(&fs::read(rig.home.join("task.claude")).unwrap()).unwrap();
    assert_eq!(input["message"]["content"], "follow up");
}

#[test]
fn direct_tasks_require_a_private_preview_and_never_call_pi() {
    let rig = Rig::new();
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = terminals(&rig);
    let control = another(&rig, &web, &["--control"]);
    let other = another(&rig, &web, &["--control", "--terminal"]);
    let path = format!("/api/v1/projects/{}/direct", project(&web, &rig));
    let post = |w: &Web, b: &Value| w.send("POST", &path, &w.ours(), &b.to_string());
    let ask =
        json!({"action":"preview", "provider":"claude", "task":"private question", "write":false});
    assert_eq!(post(&control, &ask).status, 403);
    assert_eq!(web.send("POST", &path, "", &ask.to_string()).status, 403);
    for (name, value) in [
        ("provider", "pi"),
        ("cwd", "/"),
        ("paid", "claude"),
        ("previous", "r1"),
        ("verify", "true"),
        ("acceptance", "must change a file"),
    ] {
        let mut bad = ask.clone();
        bad[name] = value.into();
        assert!(post(&web, &bad).status >= 400);
    }
    let perform = |input: &Value| {
        let n = rig.model_calls().len();
        let preview = post(&web, input);
        assert_eq!(preview.status, 200, "{}", preview.body);
        assert!(preview.json()["room"]["remaining"].is_string());
        let start = json!({"action":"start","ticket":preview.json()["ticket"]});
        assert_eq!(post(&other, &start).status, 409);
        assert_eq!(rig.model_calls().len(), n);
        let answer = post(&web, &start);
        assert_eq!(answer.status, 202, "{}", answer.body);
        let id = answer.json()["run"].as_str().unwrap().to_owned();
        eventually("direct task ended", || {
            store.load(&id).is_ok_and(|r| !r.status.is_live())
        });
        let r = store.load(&id).unwrap();
        assert_eq!(r.status, RunStatus::Succeeded, "{:?}", r.error);
        assert_eq!(post(&web, &start).status, 409);
        assert_eq!(rig.model_calls().len(), n + 1);
        assert_eq!(json!(r.provider), input["provider"]);
        r
    };
    let catalog = json!({"action":"models", "provider":"claude", "write":false});
    let calls = rig.model_calls().len();
    assert_eq!(post(&control, &catalog).status, 403);
    let found = post(&web, &catalog);
    assert_eq!(found.status, 200, "{}", found.body);
    let options = found.json();
    assert_eq!(options["provider"], "claude");
    assert!(options.get("ticket").is_none());
    let model = &options["models"][0];
    assert!(model["id"].is_string(), "{options}");
    let mut chosen = ask.clone();
    chosen["model"] = model["id"].clone();
    chosen["effort"] = "not-a-level".into();
    assert!(post(&web, &chosen).status >= 400);
    assert_eq!(rig.model_calls().len(), calls);
    chosen["effort"] = model["efforts"][0].clone();
    let first = perform(&chosen);
    assert_eq!(json!(first.model), chosen["model"]);
    if !chosen["effort"].is_null() {
        assert_eq!(json!(first.effort), chosen["effort"]);
    }
    let mut next = ask.clone();
    next["previous"] = first.id.clone().into();
    next["task"] = "only the correction".into();
    assert_eq!(perform(&next).continues, Some(first.id));
    assert!(!rig.model_calls().iter().any(|s| s.contains("Workflow")));
    let patch = perform(
        &json!({"action":"preview","provider":"agy","task":"FAKE=edit", "write":true, "verify":"test -f made-by-agy"}),
    );
    assert!(patch.patch.is_some() && patch.verified.unwrap().passed);
    let mut handoff = json!({"action":"preview", "provider":"claude", "previous":patch.id,
        "task":"extend the change FAKE=edit", "write":true});
    assert_eq!(post(&web, &handoff).status, 400);
    handoff["verify"] = "test -f made-by-agy && test -f made-by-claude".into();
    handoff["acceptance"] = "keep edits from both workers".into();
    let after = perform(&handoff);
    assert_eq!(after.handoff(), Some("reviewable"));
    assert_eq!(
        after.acceptance.as_deref(),
        Some("keep edits from both workers")
    );
    assert!(after.verified.unwrap().passed);
    assert_eq!(after.continues.as_ref(), Some(&patch.id));
    assert_eq!(after.request_root, patch.request_root);
    assert!(!rig.repo.join("made-by-agy").exists());
    assert!(!rig.repo.join("made-by-claude").exists());
    // A correction keeps the check of its criteria. One that did not run is named by the
    // preview alone, which starts that command or nothing.
    let check = handoff["verify"].take();
    handoff.as_object_mut().unwrap().remove("verify");
    handoff["previous"] = after.id.into();
    rig.break_bwrap();
    let unchecked = perform(&handoff);
    assert!(unchecked.verified.is_none());
    handoff["previous"] = unchecked.id.clone().into();
    let preview = post(&web, &handoff);
    assert_eq!(preview.json()["verify"], check, "{}", preview.body);
    let page = web.get(&format!("/api/v1/runs/{}", unchecked.id));
    assert_eq!(page.json()["run"]["verify_pending"], true);
    assert!(!page.body.contains("test -f"), "{}", page.body);
    let mut changed = unchecked.clone();
    changed.pending_verify = Some("true".into());
    save(&store, &changed);
    let start = json!({"action":"start","ticket":preview.json()["ticket"]});
    let n = rig.model_calls().len();
    let refused = post(&web, &start).body;
    assert!(refused.contains("keeps the original"), "{refused}");
    assert_eq!(rig.model_calls().len(), n);
    let mut plain = unchecked;
    plain.acceptance = None;
    save(&store, &plain);
    handoff.as_object_mut().unwrap().remove("acceptance");
    assert_eq!(post(&web, &handoff).status, 400);
    let log = rig.read(ACTIONS);
    assert!(!log.contains("private question") && !log.contains("test -f"));
    assert!(!log.contains("keep edits from both workers"));
}

#[test]
fn direct_rechecks_routing_after_preview() {
    let rig = Rig::new();
    save(&store(&rig), &record(&rig, "r1", 50, RunStatus::Succeeded));
    let web = terminals(&rig);
    let path = format!("/api/v1/projects/{}/direct", project(&web, &rig));
    let post = |b: &Value| web.send("POST", &path, &web.ours(), &b.to_string());
    let ask = json!({"action":"preview", "provider":"claude", "task":"inspect", "write":false});
    let preview = post(&ask);
    assert_eq!(preview.status, 200);
    rig.config("[routing]\npreference = 'local-only'\n");
    let start = json!({"action":"start","ticket":preview.json()["ticket"]});
    assert_eq!(post(&start).status, 400);
    assert!(rig.model_calls().is_empty());
}

#[test]
fn adding_a_project_requires_host_authority_and_reuses_the_exact_directory() {
    let rig = Rig::new();
    let web = terminals(&rig);
    let control = another(&rig, &web, &["--control"]);
    let dir = rig.home.join("project 한 글");
    std::fs::create_dir(&dir).unwrap();
    let add = |w: &Web, path: &str| {
        w.send(
            "POST",
            "/api/v1/projects/add",
            &w.ours(),
            &json!({"directory":path}).to_string(),
        )
    };
    let path = "~/project 한 글";
    assert_eq!(add(&control, path).status, 403);
    for bad in ["/", "~", "relative", "~/missing", "~/project 한 글/.."] {
        assert_eq!(add(&web, bad).status, 409);
    }
    let got = add(&web, path);
    assert_eq!(got.status, 200, "{}", got.body);
    let id = got.json()["id"].as_str().unwrap().to_owned();
    assert_eq!(add(&web, dir.to_str().unwrap()).json()["id"], id);
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 0);
    let list = web.get("/api/v1/projects").json();
    assert!(list.to_string().contains(&id));
}

fn terminal(web: &Web, project: &str, body: &Value) -> Got {
    let path = format!("/api/v1/projects/{project}/terminal");
    web.send("POST", &path, &web.ours(), &body.to_string())
}

/// What a terminal action says.
struct Pane {
    id: String,
    seq: u64,
    screen: String,
}

fn pane(got: &Got) -> Pane {
    assert_eq!(got.status, 200, "{}", got.body);
    let body = got.json();
    assert_eq!(body["program"], "shell", "{body}");
    let said = |k: &str| {
        let value = body[k].as_str();
        value.unwrap_or_else(|| panic!("{k}: {body}")).to_string()
    };
    Pane {
        id: said("pane"),
        seq: body["seq"].as_u64().unwrap_or_else(|| panic!("{body}")),
        screen: strip_sgr(&said("screen")),
    }
}

fn open(web: &Web, project: &str) -> Pane {
    let body = json!({"action": "open", "program": "shell"});
    pane(&terminal(web, project, &body))
}

fn screen(web: &Web, project: &str, id: &str) -> Pane {
    let body = json!({"action": "view", "pane": id});
    pane(&terminal(web, project, &body))
}

/// `what` is `{"text": ...}` or `{"key": ...}`.
fn input(web: &Web, project: &str, id: &str, seq: u64, what: Value) -> Got {
    let data = match (what["text"].as_str(), what["key"].as_str()) {
        (Some(line), None) => format!("{line}\r"),
        (None, Some("Up")) => "\x1b[A".into(),
        (None, Some("Down")) => "\x1b[B".into(),
        (None, Some("Right")) => "\x1b[C".into(),
        (None, Some("Left")) => "\x1b[D".into(),
        (None, Some("Enter")) => "\r".into(),
        (None, Some("C-c")) => "\x03".into(),
        _ => panic!("{what}"),
    };
    let body = json!({"action": "type", "pane": id, "seq": seq, "data": data});
    terminal(web, project, &body)
}

/// Input that is taken, after which the next number is expected.
fn typed(web: &Web, project: &str, at: &mut Pane, what: Value) {
    let now = pane(&input(web, project, &at.id, at.seq, what));
    assert_eq!((&now.id, now.seq), (&at.id, at.seq + 1));
    at.seq = now.seq;
}

/// Asks for the screen until it has this line.
fn shows(web: &Web, project: &str, id: &str, line: &str) -> String {
    let mut seen = String::new();
    let until = Instant::now() + WAIT;
    while !seen.lines().any(|l| l.trim_end() == line) {
        assert!(Instant::now() < until, "no line {line:?} in:\n{seen}");
        std::thread::sleep(Duration::from_millis(100));
        seen = screen(web, project, id).screen;
    }
    seen
}

fn denied(got: &Got, secret: &str) {
    assert!(
        (400..500).contains(&got.status) && got.status != 429,
        "{}: {}",
        got.status,
        got.body
    );
    assert!(!got.body.contains(secret), "{}", got.body);
}

/// No file that the server keeps holds it.
fn kept_nowhere(dir: &Path, secret: &str) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let (path, kind) = (entry.path(), entry.file_type().unwrap());
        if kind.is_dir() {
            kept_nowhere(&path, secret);
        } else if kind.is_file() {
            let bytes = fs::read(&path).unwrap();
            let found = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!found, "{}", path.display());
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_shell_takes_each_line_once_and_nothing_typed_is_logged() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let mut web = terminals(rig);
    let project = project(&web, rig);
    let grouped = || web.read("/overview")["projects"][0]["idle_temporary"] == true;
    assert!(grouped());
    rig.put(
        ".bashrc",
        "echo \"<rc:${LOGIN_MARK:-interactive}:$HISTFILE>\"\n",
    );
    let mut at = open(&web, &project);
    shows(&web, &project, &at.id, "<rc:interactive:/dev/null>");
    assert!(!grouped(), "an open terminal keeps its project visible");
    assert!(!at.id.is_empty());
    let again = open(&web, &project);
    assert_eq!((&again.id, again.seq), (&at.id, at.seq), "reused");

    // The line that is typed differs from the one that is printed, which shows that it ran
    // and that nothing in it was expanded, or read by tmux: it ends in `;`.
    let said = "자물쇠 $HOME `id` $(id) | & \"q\" \\n * #{pane_id} C-c";
    let line = format!("printf '<%s>\\n' '{said}';");
    let first = at.seq;
    typed(&web, &project, &mut at, json!({"text": line}));
    shows(&web, &project, &at.id, &format!("<{said}>"));

    // A number already used and one not reached yet: nothing is typed.
    for seq in [first, at.seq + 1] {
        let twice = json!({"text": "printf '<%s>\\n' twice"});
        denied(&input(&web, &project, &at.id, seq, twice), "<twice>");
    }
    assert_eq!(screen(&web, &project, &at.id).seq, at.seq, "none counted");

    // Keys. What the child prints shows that it is there to be interrupted.
    let wait = "sh -c 'printf \"<%s>\\n\" go; exec sleep 300'";
    typed(&web, &project, &mut at, json!({"text": wait}));
    shows(&web, &project, &at.id, "<go>");
    typed(&web, &project, &mut at, json!({"key": "C-c"}));
    typed(
        &web,
        &project,
        &mut at,
        json!({"text": "printf '<%s>\\n' after"}),
    );
    let seen = shows(&web, &project, &at.id, "<after>");
    assert!(!seen.contains("<twice>"), "{seen}");
    // A line from the history runs again.
    typed(&web, &project, &mut at, json!({"text": "clear"}));
    for key in ["Up", "Up", "Enter"] {
        typed(&web, &project, &mut at, json!({"key": key}));
    }
    shows(&web, &project, &at.id, "<after>");
    for key in ["Down", "Left", "Right", "C-c"] {
        typed(&web, &project, &mut at, json!({"key": key}));
    }

    // The shell ends; what is opened then is a new one.
    typed(&web, &project, &mut at, json!({"text": "exit"}));
    eventually("the old pane is gone", || {
        terminal(&web, &project, &json!({"action":"view", "pane":at.id})).status == 404
    });
    rig.put(".profile", "LOGIN_MARK=profile; . \"$HOME/.bashrc\"\n");
    let mut new = open(&web, &project);
    assert_ne!(at.id, new.id);
    let started = shows(&web, &project, &new.id, "<rc:profile:/dev/null>");
    assert_eq!(started.matches("<rc:").count(), 1);
    assert!(!rig.home.join(".bash_history").exists());
    typed(
        &web,
        &project,
        &mut new,
        json!({"text": "printf '<%s>\\n' new"}),
    );
    shows(&web, &project, &new.id, "<new>");

    let state = rig.home.join(STATE);
    for secret in ["자물쇠", "<after>", "sleep 300", "' after"] {
        kept_nowhere(&state, secret);
    }
    let stop = rig.cli(&["web", "stop"]);
    assert!(stop.status.success(), "{}", text(&stop));
    eventually("the server ends", || {
        web.child.try_wait().unwrap().is_some()
    });
    assert!(web.child.wait().unwrap().success());
}

#[cfg(target_os = "linux")]
#[test]
fn a_pane_is_of_the_user_and_only_a_terminal_login_has_one() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = terminals(rig);
    let project = project(&web, rig);
    let mut mine = open(&web, &project);
    let secret = "<only-mine>";
    let line = json!({"text": "printf '<%s>\\n' only-mine"});
    typed(&web, &project, &mut mine, line);
    shows(&web, &project, &mine.id, secret);

    // Another device of the user that may have terminals goes on in the same one.
    let other = another(rig, &web, &["--control", "--terminal"]);
    let look = json!({"action": "view", "pane": mine.id});
    let mut theirs = open(&other, &project);
    assert_eq!((&theirs.id, theirs.seq), (&mine.id, mine.seq));
    assert!(theirs.screen.contains(secret), "{}", theirs.screen);
    let line = json!({"text": "printf '<%s>\\n' both"});
    typed(&other, &project, &mut theirs, line.clone());
    shows(&web, &project, &mine.id, "<both>");
    // What was typed for the screen of before is refused, and never typed.
    let late = input(&web, &project, &mine.id, mine.seq, line);
    assert_eq!(late.status, 409, "{}", late.body);

    // Host reports need the same grant and an opaque server-issued id, never a path.
    let report = |who: &Web, headers: &str| {
        who.send("POST", "/api/v1/report", headers, r#"{"id":"unknown"}"#)
    };
    assert_eq!(web.get("/api/v1/report").status, 405);
    assert_eq!(report(&web, &web.ours()).status, 404);
    let path = r#"{"id":"unknown","path":"/mnt/data/a.csv"}"#;
    assert_eq!(
        web.send("POST", "/api/v1/report", &web.ours(), path).status,
        400
    );

    // Logins that may not have a terminal: one that acts and one that only reads.
    let ask = json!({"action": "open", "program": "shell"});
    for flags in [&["--control"][..], &[]] {
        let less = another(rig, &web, flags);
        assert_eq!(report(&less, &less.ours()).status, 403);
        for body in [&ask, &look] {
            let got = terminal(&less, &project, body);
            assert_eq!(got.status, 403, "{flags:?}: {}", got.body);
            assert!(!got.body.contains(secret), "{}", got.body);
        }
    }

    // The headers of every action.
    let path = format!("/api/v1/projects/{project}/terminal");
    let origin = format!("Origin: http://{}\r\n", web.host());
    let kind = "Content-Type: application/json\r\n";
    for headers in [
        ACTS.to_string(),
        format!("{origin}{kind}"),
        format!("Origin: http://127.0.0.1:1\r\n{ACTS}"),
    ] {
        assert_eq!(report(&web, &headers).status, 403);
        let got = web.send("POST", &path, &headers, &look.to_string());
        assert_eq!(got.status, 403, "{headers}: {}", got.body);
        assert!(!got.body.contains(secret), "{}", got.body);
    }
    let mut none = another(rig, &web, &[]);
    none.cookie.clear();
    assert_eq!(terminal(&none, &project, &look).status, 401);
    assert_eq!(report(&none, &none.ours()).status, 401);
}

#[cfg(target_os = "linux")]
#[test]
fn only_known_programs_start_and_no_session_of_before_is_reached() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    // Sessions that are not the web's: on the socket of `oms` sessions and on the usual one.
    let sockets = ["oms", "default"];
    let shown = |socket: &str| {
        let out = desk.tmux(socket, &["capture-pane", "-p", "-t", "=decoy:"]);
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for socket in sockets {
        let run = "echo SENTINEL; exec cat";
        let made = desk.tmux(socket, &["new-session", "-d", "-s", "decoy", run]);
        assert!(made.status.success(), "{}", text(&made));
        eventually("the decoy is up", || shown(socket).contains("SENTINEL"));
    }
    let web = terminals(rig);
    let project = project(&web, rig);
    for id in ["%0", "0", "decoy", "=decoy:", "decoy:0.0", "@0", "$0", ""] {
        let look = json!({"action": "view", "pane": id});
        denied(&terminal(&web, &project, &look), "SENTINEL");
        let intrude = json!({"text": "intruder"});
        denied(&input(&web, &project, id, 0, intrude), "SENTINEL");
    }
    for program in ["bash", "sh", "/bin/sh", "shell; id", "Shell", ""] {
        let body = json!({"action": "open", "program": program});
        let got = terminal(&web, &project, &body);
        assert_eq!(got.status, 400, "{program:?}: {}", got.body);
    }
    let ask = json!({"action": "open", "program": "shell"});
    assert_eq!(terminal(&web, "p00000000", &ask).status, 404);
    let mine = open(&web, &project);
    assert!(!mine.screen.contains("SENTINEL"), "{}", mine.screen);
    rig.config("tmux=false");
    let got = input(
        &web,
        &project,
        &mine.id,
        mine.seq,
        json!({"text":"echo intruder"}),
    );
    assert_eq!(got.status, 409);
    assert_eq!(terminal(&web, &project, &ask).status, 409);
    assert_eq!(screen(&web, &project, &mine.id).seq, mine.seq);
    drop(web);
    for socket in sockets {
        let now = shown(socket);
        assert!(
            now.contains("SENTINEL") && !now.contains("intruder"),
            "{now}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn control_alone_gives_no_terminal() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = Web::acting(rig);
    let project = project(&web, rig);
    let ask = json!({"action": "open", "program": "shell"});
    let got = terminal(&web, &project, &ask);
    assert_eq!(got.status, 403, "{}", got.body);
}

const APPS: [&str; 3] = ["codex", "claude", "agy"];

/// Apps that say their name, and then what they do as the real ones say it: by the title of
/// the terminal, and Claude Code by its own record of the session.
fn apps(rig: &Rig) {
    fs::create_dir(rig.home.join("probe")).unwrap();
    for id in APPS {
        let path = format!("bin/{id}");
        fs::rename(rig.home.join(&path), rig.home.join("probe").join(id)).unwrap();
        rig.program(
            &path,
            r#"#!/bin/sh
name=${0##*/}
if [ ! -t 0 ]; then exec "$HOME/probe/$name" "$@"; fi
echo "$*" >"$HOME/started-$name"
echo "interactive-$name"
say() {
    case $name in
    claude) mkdir -p "$HOME/.claude/sessions"
        started=$(cut -d ' ' -f 22 "/proc/$$/stat")
        [ "$1" = idle ] && sign=idle || sign=busy
        echo "{\"pid\":$$,\"procStart\":\"$started\",\"status\":\"$sign\"}" >"$HOME/.claude/sessions/$$.json"
        printf '\033]0;✳ A plan\007' ;;
    codex) [ "$1" = idle ] && sign=Ready || sign='⠙ Working'; printf '\033]0;%s | A fix\007' "$sign" ;;
    agy) [ "$1" = idle ] && sign=idle || sign=tool_use; printf '\033]0;agent %s\007' "$sign" ;;
    esac
}
say idle
while read -r line; do say "$line"; done
"#,
        );
    }
}

/// A restart of the web server loses no terminal: the next one has them all, for each login
/// that may use terminals, and takes nothing that no web server opened.
#[cfg(target_os = "linux")]
#[test]
fn the_next_server_takes_over_the_terminals_that_still_run() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    apps(rig);
    rig.json(&["status", "--json"]);
    let web = terminals(rig);
    let id = project(&web, rig);
    let app = terminal(&web, &id, &json!({"action":"open","program":"claude"}));
    assert_eq!(app.status, 200, "{}", app.body);
    let app = app.json()["pane"].as_str().unwrap().to_string();
    let first = open(&web, &id);
    let mut second = slot(&web, &id, 3);
    let line = json!({"text": "printf '<%s>\\n' from-before"});
    typed(&web, &id, &mut second, line);
    shows(&web, &id, &second.id, "<from-before>");
    let pid = |id: &str| {
        let asked = ["display-message", "-p", "#{pid} #{pane_pid}"];
        text(&desk.tmux(&format!("oms-web-{id}"), &asked))
    };
    let before = [&app, &first.id, &second.id].map(|id| pid(id));
    // One with such a name that no web server opened.
    let decoy = format!("oms-web-{}", "d".repeat(32));
    let made = desk.tmux(&decoy, &["new-session", "-d", "-s", "web", "exec cat"]);
    assert!(made.status.success(), "{}", text(&made));
    drop(web);

    // A server without terminals says nothing of them.
    let web = Web::acting(rig);
    assert_eq!(web.get("/api/v1/overview").json()["programs"], json!([]));
    drop(web);
    let web = terminals(rig);
    let programs = || {
        let mut rows = web.get("/api/v1/overview").json()["programs"].take();
        let list = rows.as_array_mut().unwrap();
        for shell in [&first, &second] {
            assert!(list.iter().any(|r| r["reference"] == shell.id[..24]
                && r["program"] == "shell"
                && r["slot"].is_u64()));
        }
        list.retain(|r| r["shell"] != true);
        rows
    };
    let claude = |title: &str, state: &str| {
        json!([{"project": id, "program": "claude", "reference": &app[..24],
            "title": title, "state": state, "shell": false}])
    };
    assert_eq!(programs(), claude("A plan", "idle"));
    let listed = shells(&web, &id);
    let panes: Vec<_> = listed["shells"].as_array().unwrap().iter().collect();
    assert_eq!(panes.len(), 2, "{listed}");
    for shell in [&first, &second] {
        assert!(panes.iter().any(|p| p["pane"] == shell.id), "{listed}");
    }
    shows(&web, &id, &second.id, "<from-before>");
    for ask in [
        json!({"action":"attach","program":"claude","reference":&app[..24]}),
        json!({"action":"open","program":"claude"}),
    ] {
        assert_eq!(terminal(&web, &id, &ask).json()["pane"], app, "{ask}");
    }
    // It is the same one, and it still takes what is typed.
    let mut second = screen(&web, &id, &second.id);
    let line = json!({"text": "printf '<%s>\\n' after"});
    typed(&web, &id, &mut second, line);
    shows(&web, &id, &second.id, "<after>");
    assert_eq!(before, [&app, &first.id, &second.id].map(|id| pid(id)));
    // Another one only where one is asked for, and then the last is the one that opens.
    let ask = json!({"action":"open","program":"claude","fresh":true});
    let fresh = terminal(&web, &id, &ask).json()["pane"].clone();
    assert_ne!(fresh, app);
    let ask = json!({"action":"open","program":"claude"});
    assert_eq!(terminal(&web, &id, &ask).json()["pane"], fresh);
    let less = another(rig, &web, &["--control"]);
    assert_eq!(less.get("/api/v1/overview").json()["programs"], json!([]));
    // An app ends by its own word of the page, and only that one.
    let end = |who: &Web, pane: &str| {
        let ask = json!({"action":"end","program":"claude","reference":&pane[..24]});
        terminal(who, &id, &ask)
    };
    assert_eq!(end(&less, &app).status, 403);
    let fresh = fresh.as_str().unwrap();
    assert_eq!(end(&web, fresh).json()["result"], "closed");
    assert_eq!(end(&web, fresh).status, 404);
    assert_eq!(programs(), claude("A plan", "idle"));
    let close = json!({"action": "close", "pane": first.id, "seq": 0});
    assert_eq!(terminal(&web, &id, &close).json()["result"], "closed");
    eventually("it has ended", || {
        let socket = format!("oms-web-{}", first.id);
        !desk.tmux(&socket, &["has-session"]).status.success()
    });
}

/// The side menu says what an app is about and whether it works, as the app says it; also of
/// one that was started by hand in a shell, which then is led to as that shell.
#[cfg(target_os = "linux")]
#[test]
fn apps_are_shown_with_what_they_say_of_themselves() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    apps(rig);
    rig.json(&["status", "--json"]);
    let web = terminals(rig);
    let id = project(&web, rig);
    // They are asked while a page listens.
    let _page = Page::open(&web, "", None);
    let row = |reference: &str| {
        let all = web.get("/api/v1/overview").json()["programs"].take();
        let all = all.as_array().unwrap().clone();
        all.into_iter().find(|p| p["reference"] == reference)
    };
    for (program, title) in [
        ("codex", "A fix"),
        ("claude", "A plan"),
        ("agy", "busy bee"),
    ] {
        let got = terminal(&web, &id, &json!({"action":"open","program":program}));
        assert_eq!(got.status, 200, "{program}: {}", got.body);
        let pane = got.json()["pane"].as_str().unwrap().to_string();
        let says = |title: &str, state: &str| {
            row(&pane[..24]).is_some_and(|p| p["title"] == title && p["state"] == state)
        };
        let first = if program == "agy" { "" } else { title };
        eventually("it waits", || says(first, "idle"));
        // Lines are a message of their own in an app, whatever this tmux can tell of it.
        let body = json!({"action":"paste","pane":pane,"seq":0,"data":"busy bee\n\tmore"});
        assert_eq!(terminal(&web, &id, &body).status, 200);
        eventually("it works", || says(title, "working"));
        pty_type_raw(&web, &id, &pane, 1, "\ridle\r");
        eventually("it waits again", || says(title, "idle"));
    }
    assert_eq!(rig.read("started-claude"), "\n");
    assert!(rig.read("started-codex").contains("run-state"));
    assert!(rig.read("started-agy").contains("\"useG1Credits\":false"));

    let mut shell = slot(&web, &id, 1);
    let reference = shell.id[..24].to_owned();
    let plain = || {
        row(&reference).is_some_and(|p| {
            p["program"] == "shell" && p["shell"] == true && p["slot"] == 1 && p["title"] == ""
        })
    };
    assert!(plain());
    typed(&web, &id, &mut shell, json!({"text": "claude"}));
    eventually("one started by hand is there too", || {
        row(&shell.id[..24])
            .is_some_and(|p| p["program"] == "claude" && p["shell"] == true && p["state"] == "idle")
    });
    let ask = json!({"action":"attach","program":"shell","reference":&shell.id[..24]});
    assert_eq!(terminal(&web, &id, &ask).json()["pane"], shell.id);
    let ask = json!({"action":"end","program":"claude","reference":&shell.id[..24]});
    assert_eq!(terminal(&web, &id, &ask).status, 404, "not the shell of it");
    let at = screen(&web, &id, &shell.id);
    pty_type_raw(&web, &id, &shell.id, at.seq, "\x04");
    eventually("the same terminal stays after the app exits", plain);
    let at = screen(&web, &id, &shell.id);
    let close = json!({"action":"close","pane":shell.id,"seq":at.seq});
    assert_eq!(terminal(&web, &id, &close).json()["result"], "closed");
    assert!(row(&shell.id[..24]).is_none());
}

#[cfg(target_os = "linux")]
#[test]
fn interactive_clis_need_a_current_plan_and_open_the_requested_program_only() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    apps(rig);
    let web = terminals(rig);
    let id = project(&web, rig);
    let start = |name| terminal(&web, &id, &json!({"action":"open","program":name}));
    for name in APPS {
        assert_eq!(start(name).status, 409);
    }
    assert_eq!(rig.read("calls"), "");
    rig.json(&["status", "--json"]);
    let before = rig.read("calls");
    let policy = rig.repo.join(".oms.toml");
    fs::write(&policy, "deny_providers=['codex']").unwrap();
    assert_eq!(start("codex").status, 409);
    fs::remove_file(&policy).unwrap();
    for name in APPS {
        let got = start(name);
        assert_eq!(got.status, 200, "{name}: {}", got.body);
        let body = got.json();
        let pane = body["pane"].as_str().unwrap();
        let apps = web.get("/api/v1/overview").json()["programs"].clone();
        assert!(
            apps.as_array()
                .unwrap()
                .iter()
                .any(|p| p["program"] == name && p["reference"] == pane[..24])
        );
        let attach = json!({"action":"attach","program":name,"reference":&pane[..24]});
        assert_eq!(terminal(&web, &id, &attach).json()["pane"], pane);
        assert_eq!(
            terminal(
                &web,
                &id,
                &json!({"action":"attach","program":name,"reference":"0".repeat(24)})
            )
            .status,
            404
        );
        let closed = Instant::now() + WAIT;
        loop {
            let got = terminal(&web, &id, &json!({"action":"view","pane":pane}));
            assert_eq!(got.status, 200, "{name}: {}", got.body);
            if got.json()["screen"]
                .as_str()
                .unwrap()
                .contains(&format!("interactive-{name}"))
            {
                break;
            }
            assert!(Instant::now() < closed, "{name}: {}", got.body);
            std::thread::sleep(Duration::from_millis(50));
        }
        let past = history(&web, &id, pane);
        assert!(
            past.body.contains(&format!("interactive-{name}")),
            "{}",
            past.body
        );
    }
    fs::write(policy, "deny_providers=['codex']").unwrap();
    assert_ne!(start("codex").status, 200, "reopening also checks policy");
    assert_eq!(rig.read("calls"), before);
}

/// What a PTY view/type/resize action says.
struct PtyView {
    id: String,
    seq: u64,
    screen: String,
    cols: u64,
    rows: u64,
}

fn assert_sgr_only(screen: &str) {
    assert!(!screen.contains('\x07'), "BEL in screen: {screen:?}");
    let bytes = screen.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            assert!(
                i + 1 < bytes.len() && bytes[i + 1] == b'[',
                "non-CSI escape in screen: {screen:?}"
            );
            i += 2;
            while i < bytes.len() && matches!(bytes[i], b'0'..=b'9' | b';' | b':') {
                i += 1;
            }
            assert!(
                i < bytes.len() && bytes[i] == b'm',
                "non-SGR CSI in screen: {screen:?}"
            );
        }
        i += 1;
    }
}

fn strip_sgr(screen: &str) -> String {
    let mut out = String::with_capacity(screen.len());
    let mut chars = screen.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            while let Some(&p) = chars.peek() {
                chars.next();
                if p == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn pty_view_reply(got: &Got) -> PtyView {
    assert_eq!(got.status, 200, "{}", got.body);
    let body = got.json();
    assert_eq!(body["result"], "ok", "{body}");
    assert_eq!(body["program"], "shell", "{body}");
    let str_field = |k: &str| {
        body[k]
            .as_str()
            .unwrap_or_else(|| panic!("{k}: {body}"))
            .to_string()
    };
    let num_field = |k: &str| body[k].as_u64().unwrap_or_else(|| panic!("{k}: {body}"));
    for flag in ["cursor", "application", "bracketed", "alternate", "mouse"] {
        assert!(body[flag].is_boolean(), "{flag}: {body}");
    }
    let id = str_field("pane");
    assert!(!id.is_empty(), "{body}");
    let screen = str_field("screen");
    assert_sgr_only(&screen);
    let cols = num_field("cols");
    let rows = num_field("rows");
    let x = num_field("x");
    let y = num_field("y");
    assert!(cols > 0 && rows > 0, "{body}");
    assert!(x <= cols && y < rows, "{body}");
    PtyView {
        id,
        seq: num_field("seq"),
        screen,
        cols,
        rows,
    }
}

fn view_raw(web: &Web, project: &str, id: &str) -> Got {
    terminal(web, project, &json!({"action": "view", "pane": id}))
}

fn view(web: &Web, project: &str, id: &str) -> PtyView {
    pty_view_reply(&view_raw(web, project, id))
}

fn pty_type_raw(web: &Web, project: &str, id: &str, seq: u64, data: &str) -> Got {
    let body = json!({"action": "type", "pane": id, "seq": seq, "data": data});
    terminal(web, project, &body)
}

fn pty_type(web: &Web, project: &str, at: &mut PtyView, data: &str) -> PtyView {
    let now = pty_view_reply(&pty_type_raw(web, project, &at.id, at.seq, data));
    assert_eq!((&now.id, now.seq), (&at.id, at.seq + 1));
    at.seq = now.seq;
    at.cols = now.cols;
    at.rows = now.rows;
    now
}

fn pty_resize_raw(web: &Web, project: &str, id: &str, cols: u64, rows: u64) -> Got {
    let body = json!({"action": "resize", "pane": id, "cols": cols, "rows": rows});
    terminal(web, project, &body)
}

fn pty_resize(web: &Web, project: &str, at: &mut PtyView, cols: u64, rows: u64) -> PtyView {
    let now = pty_view_reply(&pty_resize_raw(web, project, &at.id, cols, rows));
    assert_eq!((&now.id, now.seq), (&at.id, at.seq));
    assert_eq!((now.cols, now.rows), (cols, rows));
    at.cols = now.cols;
    at.rows = now.rows;
    now
}

/// Polls `view` until a line (ignoring SGR escapes) equals `line`, returning the raw screen.
fn shows_view(web: &Web, project: &str, id: &str, line: &str) -> String {
    let mut seen = String::new();
    let until = Instant::now() + WAIT;
    loop {
        if strip_sgr(&seen).lines().any(|l| l.trim_end() == line) {
            return seen;
        }
        assert!(Instant::now() < until, "no line {line:?} in:\n{seen}");
        std::thread::sleep(Duration::from_millis(100));
        seen = view(web, project, id).screen;
    }
}

#[cfg(target_os = "linux")]
#[test]
fn pty_view_type_resize_and_privacy() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = terminals(rig);
    let project = project(&web, rig);
    let opened = open(&web, &project);

    let mut at = view(&web, &project, &opened.id);
    assert_eq!((&at.id, at.seq), (&opened.id, opened.seq));
    assert_eq!(
        view(&web, &project, &at.id).seq,
        at.seq,
        "view does not consume seq"
    );

    // `type` does not implicitly submit; only an explicit CR executes the command.
    let marker = rig.home.join("no-submit");
    pty_type(&web, &project, &mut at, "touch \"$HOME/no-submit\"");
    eventually("typed command appears without submitting", || {
        strip_sgr(&view(&web, &project, &at.id).screen).contains("no-submit")
    });
    assert!(!marker.exists(), "type must not implicitly press Enter");
    pty_type(&web, &project, &mut at, "\r");
    eventually("CR submits the command", || marker.exists());

    // A paste prepared for Readline must not become commands in a plain input reader.
    pty_type(
        &web,
        &project,
        &mut at,
        "printf '<%s>\\n' waiting; IFS= read -r answer; printf '<read:%s>\\n' \"$answer\"\r",
    );
    shows_view(&web, &project, &at.id, "<waiting>");
    let paste = "\x1b[200~echo first\recho second\x1b[201~";
    let refused = pty_type_raw(&web, &project, &at.id, at.seq, paste);
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(refused.body.contains("nothing pasted"));
    let now = view(&web, &project, &at.id);
    assert_eq!(now.seq, at.seq + 1);
    let refused = terminal(
        &web,
        &project,
        &json!({"action":"paste", "pane":at.id, "seq":now.seq, "data":"first\n\tsecond"}),
    );
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert!(refused.body.contains("nothing pasted"));
    at.seq = now.seq + 1;
    pty_type(&web, &project, &mut at, "still-waiting\r");
    shows_view(&web, &project, &at.id, "<read:still-waiting>");

    // tmux coalesces rapid SIGWINCHs. Inspect the actual slave before typing a command.
    let socket = format!("oms-web-{}", at.id);
    let tty = desk.tmux(&socket, &["display-message", "-p", "#{pane_tty}"]);
    let tty = String::from_utf8(tty.stdout).unwrap();
    assert!(tty.trim().starts_with("/dev/pts/"));
    let resized = |size: &str| {
        eventually("PTY has the new dimensions", || {
            Command::new("stty")
                .args(["-F", tty.trim(), "size"])
                .output()
                .is_ok_and(|o| o.status.success() && o.stdout == size.as_bytes())
        });
    };
    pty_resize(&web, &project, &mut at, 100, 32);
    resized("32 100\n");
    let after_resize = view(&web, &project, &at.id);
    assert_eq!(after_resize.seq, at.seq);
    assert_eq!((after_resize.cols, after_resize.rows), (100, 32));
    pty_type(
        &web,
        &project,
        &mut at,
        "printf '<sz:%s>\\n' \"$(stty size)\"\r",
    );
    shows_view(&web, &project, &at.id, "<sz:32 100>");

    pty_resize(&web, &project, &mut at, 64, 18);
    resized("18 64\n");
    pty_type(
        &web,
        &project,
        &mut at,
        "printf '<sz2:%s>\\n' \"$(stty size)\"\r",
    );
    shows_view(&web, &project, &at.id, "<sz2:18 64>");

    // Direct UTF-8 bytes, raw Ctrl-C, and raw escape sequence (Up arrow).
    pty_type(&web, &project, &mut at, "printf '<%s>\\n' '자물쇠-café'\r");
    shows_view(&web, &project, &at.id, "<자물쇠-café>");

    pty_type(
        &web,
        &project,
        &mut at,
        "sh -c 'printf \"<%s>\\n\" hold; exec sleep 300'\r",
    );
    shows_view(&web, &project, &at.id, "<hold>");
    pty_type(&web, &project, &mut at, "\x03");
    pty_type(&web, &project, &mut at, "printf '<%s>\\n' after-ctrl-c\r");
    shows_view(&web, &project, &at.id, "<after-ctrl-c>");
    pty_type(&web, &project, &mut at, "clear\r");
    eventually("screen cleared", || {
        !strip_sgr(&view(&web, &project, &at.id).screen).contains("<after-ctrl-c>")
    });
    pty_type(&web, &project, &mut at, "\x1b[A\x1b[A\r");
    shows_view(&web, &project, &at.id, "<after-ctrl-c>");

    // ANSI SGR color is preserved; OSC and DCS escapes are never returned.
    pty_type(
        &web,
        &project,
        &mut at,
        "printf '\\033[31m<RED_SECRET>\\033[0m\\033]0;OSC_%s\\007\\033PDCS_%s\\033\\\\\\n' SECRET SECRET\r",
    );
    let colored = shows_view(&web, &project, &at.id, "<RED_SECRET>");
    assert_sgr_only(&colored);
    assert!(
        colored.contains("31m<RED_SECRET>"),
        "expected ANSI SGR in screen:\n{colored:?}"
    );
    for forbidden in ["OSC_SECRET", "DCS_SECRET"] {
        assert!(!colored.contains(forbidden), "{colored:?}");
    }

    // Seq replay and future seq are denied; a change of size has none.
    let stale = at.seq - 1;
    let future = at.seq + 1;
    for seq in [stale, future] {
        denied(
            &pty_type_raw(&web, &project, &at.id, seq, "printf '<%s>\\n' replay\r"),
            "<replay>",
        );
    }

    // Invalid type inputs (empty, >4096 bytes, NUL, missing data) and resize bounds.
    let too_long = "a".repeat(4097);
    for body in [
        json!({"action": "type", "pane": at.id, "seq": at.seq, "data": ""}),
        json!({"action": "type", "pane": at.id, "seq": at.seq, "data": too_long}),
        json!({"action": "type", "pane": at.id, "seq": at.seq, "data": "hi\0there"}),
        json!({"action": "type", "pane": at.id, "seq": at.seq, "data": "\0"}),
        json!({"action": "type", "pane": at.id, "seq": at.seq}),
    ] {
        let got = terminal(&web, &project, &body);
        assert_eq!(got.status, 400, "{body}: {}", got.body);
    }
    for (cols, rows) in [(19, 24), (301, 24), (80, 3), (80, 101), (0, 0)] {
        let got = pty_resize_raw(&web, &project, &at.id, cols, rows);
        assert_eq!(got.status, 400, "{cols}x{rows}: {}", got.body);
    }
    let after_invalid = view(&web, &project, &at.id);
    assert_eq!(
        after_invalid.seq, at.seq,
        "invalid requests do not consume seq"
    );
    assert_eq!((after_invalid.cols, after_invalid.rows), (64, 18));

    // Neither typed commands nor screen output are persisted under state/audit.
    let state = rig.home.join(STATE);
    for secret in [
        "자물쇠",
        "<RED_SECRET>",
        "OSC_SECRET",
        "DCS_SECRET",
        "after-ctrl-c",
        "no-submit",
        "sleep 300",
    ] {
        kept_nowhere(&state, secret);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn pty_type_allows_more_than_thirty_batches_and_enforces_the_grant() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = terminals(rig);
    let project = project(&web, rig);
    let opened = open(&web, &project);
    let mut mine = view(&web, &project, &opened.id);

    // >30 successive type batches on a single login succeed without hitting the action limit.
    let start_seq = mine.seq;
    pty_type(&web, &project, &mut mine, "printf '<batch:");
    for _ in 0..33 {
        pty_type(&web, &project, &mut mine, ".");
    }
    pty_type(&web, &project, &mut mine, ">\\n'\r");
    assert_eq!(mine.seq, start_seq + 35);
    let secret = "<batch:.................................>";
    shows_view(&web, &project, &mine.id, secret);

    // Logins without terminal permission get 403; unauthenticated gets 401.
    for flags in [&["--control"][..], &[]] {
        let less = another(rig, &web, flags);
        for got in [
            view_raw(&less, &project, &mine.id),
            pty_type_raw(&less, &project, &mine.id, mine.seq, "x"),
            pty_resize_raw(&less, &project, &mine.id, 80, 24),
        ] {
            assert_eq!(got.status, 403, "{flags:?}: {}", got.body);
            assert!(!got.body.contains(secret), "{}", got.body);
        }
    }
    let mut anon = another(rig, &web, &[]);
    anon.cookie.clear();
    assert_eq!(view_raw(&anon, &project, &mine.id).status, 401);
}

fn slot(web: &Web, project: &str, slot: u8) -> Pane {
    let body = json!({"action": "open", "program": "shell", "slot": slot});
    pane(&terminal(web, project, &body))
}

/// The whole reply but its time, so that nothing else can be in it.
fn shells(web: &Web, project: &str) -> Value {
    let got = terminal(web, project, &json!({"action": "shells"}));
    assert_eq!(got.status, 200, "{}", got.body);
    let mut body = got.json();
    body.as_object_mut().unwrap().remove("now");
    body
}

fn listed(panes: &[(&str, u8)]) -> Value {
    let all: Vec<Value> = panes
        .iter()
        .map(|(pane, slot)| json!({"pane": pane, "slot": slot, "seq": 0}))
        .collect();
    json!({"result": "ok", "shells": all})
}

#[cfg(target_os = "linux")]
#[test]
fn each_slot_is_a_shell_of_its_own_in_its_project() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    // Both projects must exist before the server takes its first snapshot.
    let elsewhere = rig.home.join("elsewhere");
    rig.git(&["init", "-q", elsewhere.to_str().unwrap()]);
    let mut away = record(rig, "r2", 60, RunStatus::Succeeded);
    away.cwd = elsewhere.display().to_string();
    save(&store(rig), &away);
    let web = terminals(rig);
    let id = project(&web, rig);
    let log = || fs::read_to_string(rig.home.join(STATE).join("web/actions.jsonl")).ok();
    let before = log();
    assert_eq!(shells(&web, &id), listed(&[]));
    assert_eq!(shells(&web, &id), listed(&[]), "a list starts nothing");
    assert_eq!(log(), before, "and is not logged");

    // Opened out of order; none is slot 1.
    let mut second = slot(&web, &id, 2);
    let last = slot(&web, &id, 48);
    let first = open(&web, &id);
    assert_ne!(first.id, second.id);
    assert_eq!(slot(&web, &id, 1).id, first.id);
    assert_eq!(slot(&web, &id, 2).id, second.id);
    let mut all = listed(&[(&first.id, 1), (&second.id, 2), (&last.id, 48)]);
    let before = log();
    assert_eq!(shells(&web, &id), all);
    assert_eq!(log(), before);
    let said = before.clone().unwrap();
    assert_eq!(
        said.matches(r#""what":"open""#).count(),
        said.lines().count()
    );

    let line = json!({"text": "printf '<%s>\\n' in-second"});
    typed(&web, &id, &mut second, line);
    shows(&web, &id, &second.id, "<in-second>");
    assert_eq!(log(), before, "nor is what is typed");

    // A terminal that does not answer refuses what comes meanwhile, and holds up no other.
    let socket = format!("oms-web-{}", last.id);
    let server = text(&desk.tmux(&socket, &["display-message", "-p", "#{pid}"]));
    let until = Instant::now() + WAIT;
    loop {
        let stopped = Stopped::new(server.trim());
        let (both, waited) = std::thread::scope(|scope| {
            let look = || view_raw(&web, &id, &last.id).status;
            let both = [scope.spawn(look), scope.spawn(look)];
            eventually("one of two waits for tmux and the other is refused", || {
                both.iter().any(|b| b.is_finished())
            });
            typed(&web, &id, &mut second, json!({"key": "Enter"}));
            let waited = both.iter().any(|b| !b.is_finished());
            drop(stopped);
            (both.map(|b| b.join().unwrap()), waited)
        });
        // On a busy host tmux may have been given up before that.
        if both.contains(&504) && Instant::now() < until {
            continue;
        }
        assert!(waited, "none was waiting");
        assert!(both.contains(&503) && both.contains(&200), "{both:?}");
        break;
    }
    all["shells"][1]["seq"] = json!(second.seq);
    let untouched = screen(&web, &id, &first.id);
    assert_eq!(untouched.seq, first.seq);
    assert!(!untouched.screen.contains("in-second"));

    for body in [
        json!({"action": "open", "program": "shell", "slot": 0}),
        json!({"action": "open", "program": "shell", "slot": 49}),
        json!({"action": "open", "program": "shell", "slot": 257}),
        json!({"action": "open", "program": "shell", "slot": -1}),
        json!({"action": "open", "program": "shell", "slot": 1.5}),
        json!({"action": "open", "program": "shell", "slot": "2"}),
        json!({"action": "open", "program": "shell", "slot": null}),
        json!({"action": "open", "program": "shell", "fresh": true}),
        json!({"action": "open", "program": "codex", "slot": 1}),
        json!({"action": "open", "program": "claude", "slot": null}),
        json!({"action": "shells", "slot": 1}),
        json!({"action": "shells", "pane": first.id}),
        json!({"action": "close", "pane": first.id}),
        json!({"action": "close", "slot": 1, "seq": 0}),
        json!({"action": "close", "pane": first.id, "seq": 0, "slot": 1}),
    ] {
        let got = terminal(&web, &id, &body);
        assert_eq!(got.status, 400, "{body}: {}", got.body);
    }
    assert_eq!(shells(&web, &id), all);

    // Another project has none of these, and another login all.
    let all_projects = web.read("/projects?all=1");
    let beside = all_projects["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["root"] == json!(elsewhere.display().to_string()))
        .and_then(|p| p["id"].as_str())
        .unwrap_or_else(|| panic!("{all_projects}"))
        .to_string();
    assert_eq!(shells(&web, &beside), listed(&[]));
    let there = slot(&web, &beside, 2);
    assert_ne!(there.id, second.id);
    assert_eq!(shells(&web, &beside), listed(&[(&there.id, 2)]));
    let other = another(rig, &web, &["--control", "--terminal"]);
    assert_eq!(shells(&other, &id), all);
    assert_eq!(slot(&other, &id, 2).id, second.id);
    let less = another(rig, &web, &["--control"]);
    let got = terminal(&less, &id, &json!({"action": "shells"}));
    assert_eq!(got.status, 403, "{}", got.body);
    assert!(!got.body.contains(&first.id), "{}", got.body);

    let close = json!({"action": "close", "pane": second.id, "seq": second.seq});
    assert_eq!(terminal(&less, &id, &close).status, 403);
    assert_eq!(terminal(&web, &beside, &close).status, 404);
    let stale = json!({"action": "close", "pane": second.id, "seq": 0});
    assert_eq!(terminal(&web, &id, &stale).status, 409);
    assert_eq!(shells(&web, &id), all);
    let alive = || {
        desk.tmux(&format!("oms-web-{}", second.id), &["has-session"])
            .status
            .success()
    };
    assert!(alive());
    let closed = terminal(&web, &id, &close);
    assert_eq!(closed.status, 200, "{}", closed.body);
    assert_eq!(closed.json()["result"], "closed");
    assert_eq!(closed.json()["pane"], second.id);
    assert!(closed.json().get("screen").is_none());
    eventually("the private shell really ended", || !alive());
    let left = listed(&[(&first.id, 1), (&last.id, 48)]);
    eventually("the ended shell is not listed", || {
        shells(&web, &id) == left
    });
    let mut replacement = slot(&web, &id, 2);
    assert_ne!(replacement.id, second.id);
    assert_eq!(terminal(&web, &id, &close).status, 404);
    assert_eq!(slot(&web, &id, 2).id, replacement.id);
    typed(&web, &id, &mut replacement, json!({"text": "exit"}));
    eventually("normal exit still removes its own tab", || {
        shells(&web, &id) == left
    });
}

fn history(web: &Web, project: &str, id: &str) -> Got {
    terminal(web, project, &json!({"action": "history", "pane": id}))
}

fn scroll_body(id: &str, seq: u64, lines: i64, x: u64, y: u64) -> Value {
    json!({"action": "scroll", "pane": id, "seq": seq, "lines": lines, "x": x, "y": y})
}

/// A scroll that is taken: the frame after it, and the next number.
fn scrolled(web: &Web, project: &str, at: &mut PtyView, lines: i64) {
    let body = scroll_body(&at.id, at.seq, lines, 4, 5);
    let now = pty_view_reply(&terminal(web, project, &body));
    assert_eq!((&now.id, now.seq), (&at.id, at.seq + 1));
    at.seq = now.seq;
}

#[cfg(target_os = "linux")]
#[test]
fn history_is_plain_redacted_text_of_its_own_shell() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = terminals(rig);
    let project = project(&web, rig);
    let opened = open(&web, &project);
    let mut at = view(&web, &project, &opened.id);
    // The token wraps over two rows, and then leaves the screen. The quotes keep it out of
    // the echoed command line.
    pty_type(
        &web,
        &project,
        &mut at,
        "clear; printf '%080d ghp_%s\\n' 0 abcdefghijklmnopqrstuvwxyz''0123; \
         printf '\\033[31mearly\\033[0m\\n'; printf '%s\\n' {1..100}; echo '<'done'>'\r",
    );
    shows_view(&web, &project, &at.id, "<done>");
    let log = || fs::read_to_string(rig.home.join(STATE).join("web/actions.jsonl")).ok();
    let before = log();
    let got = history(&web, &project, &at.id);
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(log(), before, "a read is not logged");
    let mut body = got.json();
    body.as_object_mut().unwrap().remove("now");
    let said = body["history"].as_str().unwrap().to_string();
    assert_eq!(
        body,
        json!({"result": "ok", "pane": at.id, "history": said})
    );
    for line in ["early", "1", "100", "<done>"] {
        assert!(said.lines().any(|l| l.trim_end() == line), "{line}: {said}");
    }
    assert!(said.contains("[redacted]"), "{said}");
    assert!(
        !said.contains("ghp_a") && !said.contains("uvwxyz0123"),
        "{said}"
    );
    assert!(
        !said.chars().any(|c| c.is_control() && c != '\n'),
        "{said:?}"
    );
    assert_eq!(view(&web, &project, &at.id).seq, at.seq);

    let other = another(rig, &web, &["--control", "--terminal"]);
    assert!(history(&other, &project, &at.id).body.contains("early"));
    denied(&history(&web, "p00000000", &at.id), "early");
    let less = another(rig, &web, &["--control"]);
    assert_eq!(history(&less, &project, &at.id).status, 403);
    let mut anon = another(rig, &web, &[]);
    anon.cookie.clear();
    assert_eq!(history(&anon, &project, &at.id).status, 401);

    pty_type(&web, &project, &mut at, "printf '\\033[?1049h'\r");
    eventually("the alternate screen is refused", || {
        history(&web, &project, &at.id).status == 409
    });
    kept_nowhere(&rig.home.join(STATE), "uvwxyz0123");
}

#[cfg(target_os = "linux")]
#[test]
fn a_long_paste_reaches_the_application_once_without_enter() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = terminals(rig);
    let project = project(&web, rig);
    let opened = open(&web, &project);
    let mut at = view(&web, &project, &opened.id);
    let kept = rig.home.join("got");
    pty_type(
        &web,
        &project,
        &mut at,
        "stty raw -echo; printf '\\033[?2004h'; cat >\"$HOME/got\"\r",
    );
    eventually("the application reads pasted text", || kept.exists());
    let paste = |seq: u64, data: &str| {
        terminal(
            &web,
            &project,
            &json!({"action":"paste", "pane":at.id, "seq":seq, "data":data}),
        )
    };
    // The legacy server cannot attest to the mode. Check both versions with
    // the same 256 KiB limit, including tabs, indentation and an empty line.
    let socket = format!("oms-web-{}", at.id);
    let supported = desk.tmux(
        &socket,
        &["display-message", "-p", "-t", "%0", "#{bracket_paste_flag}"],
    );
    assert!(supported.status.success());
    let layout = match supported.stdout.as_slice() {
        b"1\n" => {
            assert_eq!(view_raw(&web, &project, &at.id).json()["bracketed"], true);
            "\n\n\t   끝!"
        }
        b"\n" => "plain text",
        other => panic!("unexpected paste mode: {other:?}"),
    };
    let long = "명세".repeat(43_689) + layout;
    assert_eq!(long.len(), 256 * 1024);
    for bad in [
        "",
        "a\n",
        "a\rb",
        "\x1b[201~",
        "\u{9b}x",
        &format!("{long}x"),
    ] {
        assert_eq!(paste(at.seq, bad).status, 400);
    }
    let got = paste(at.seq, &long);
    assert_eq!(got.status, 200);
    assert_eq!(got.json()["seq"], at.seq + 1);
    assert_eq!(paste(at.seq, &long).status, 409);
    let expected = format!("\x1b[200~{long}\x1b[201~");
    eventually("one bracketed paste arrived", || {
        fs::metadata(&kept).unwrap().len() >= expected.len() as u64
    });
    assert!(fs::read(&kept).unwrap() == expected.as_bytes());
    kept_nowhere(&rig.home.join(STATE), "명세");
}

#[cfg(target_os = "linux")]
#[test]
fn the_wheel_reaches_only_a_program_that_asks_for_it() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = terminals(rig);
    let project = project(&web, rig);
    let opened = open(&web, &project);
    let mut at = view(&web, &project, &opened.id);
    let socket = format!("oms-web-{}", at.id);
    let flag = |name: &str| {
        let format = format!("#{{{name}}}");
        let out = desk.tmux(&socket, &["display-message", "-p", "-t", "%0", &format]);
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let tty = flag("pane_tty");
    assert!(
        tty.strip_prefix("/dev/pts/")
            .and_then(|n| n.parse::<u32>().ok())
            .is_some()
    );
    let device = fs::OpenOptions::new().write(true).open(tty).unwrap();
    // What the program in the pane reads is kept in a file.
    let kept = rig.home.join("got");
    pty_type(
        &web,
        &project,
        &mut at,
        "stty raw -echo; cat >\"$HOME/got\"\r",
    );
    eventually("the reader is up", || kept.exists());
    // Modes are what is written to the terminal, not what the browser saw last.
    let mode = |sequence: &str, name: &str, value: &str| {
        std::io::Write::write_all(&mut &device, sequence.as_bytes()).unwrap();
        eventually("the mode changed", || flag(name) == value);
    };
    // Types a mark, so that all that was sent before it has arrived.
    let mut expected = String::new();
    let mut read = |at: &mut PtyView, more: &str, mark: &str| {
        pty_type(&web, &project, at, mark);
        expected.push_str(more);
        expected.push_str(mark);
        eventually("the mark arrived", || rig.read("got").ends_with(mark));
        assert_eq!(rig.read("got"), expected);
    };

    scrolled(&web, &project, &mut at, -3);
    scrolled(&web, &project, &mut at, 3);
    read(&mut at, "", "a");

    mode("\x1b[?1000h", "mouse_any_flag", "1");
    scrolled(&web, &project, &mut at, -3);
    read(&mut at, "", "b");
    mode("\x1b[?1006h", "mouse_sgr_flag", "1");
    assert_eq!(view_raw(&web, &project, &at.id).json()["mouse"], true);
    scrolled(&web, &project, &mut at, -2);
    read(&mut at, &"\x1b[<64;5;6M".repeat(2), "c");
    scrolled(&web, &project, &mut at, 1);
    read(&mut at, "\x1b[<65;5;6M", "d");

    // A used number and bad values send nothing and take no number.
    let stale = scroll_body(&at.id, at.seq - 1, -1, 0, 0);
    assert_eq!(terminal(&web, &project, &stale).status, 409);
    for (lines, x, y) in [(0, 0, 0), (13, 0, 0), (-13, 0, 0), (1, 300, 0), (1, 0, 100)] {
        let body = scroll_body(&at.id, at.seq, lines, x, y);
        assert_eq!(terminal(&web, &project, &body).status, 400, "{body}");
    }
    let spy = scroll_body(&at.id, at.seq, -1, 0, 0);
    let less = another(rig, &web, &["--control"]);
    assert_eq!(terminal(&less, &project, &spy).status, 403);
    read(&mut at, "", "e");

    // Nothing in a tmux mode.
    let entered = desk.tmux(&socket, &["copy-mode", "-t", "%0"]);
    assert!(entered.status.success(), "{}", text(&entered));
    scrolled(&web, &project, &mut at, -1);
    let left = desk.tmux(&socket, &["send-keys", "-t", "%0", "-X", "cancel"]);
    assert!(left.status.success(), "{}", text(&left));
    read(&mut at, "", "f");

    // A full screen program without the mouse gets one page key.
    mode("\x1b[?1000l\x1b[?1049h", "alternate_on", "1");
    eventually("the mouse is off", || flag("mouse_any_flag") == "0");
    scrolled(&web, &project, &mut at, -12);
    read(&mut at, "\x1b[5~", "g");
    scrolled(&web, &project, &mut at, 12);
    read(&mut at, "\x1b[6~", "h");
    // Back on the ordinary screen, as after that program ended.
    mode("\x1b[?1049l", "alternate_on", "0");
    scrolled(&web, &project, &mut at, -1);
    read(&mut at, "", "i");
}

/// Numbers, or null where a fact is unknown.
#[test]
fn resources_are_numbers_or_unknown() {
    fn leaves(value: &Value, at: &str, seen: &mut usize) {
        match value {
            Value::Object(all) => {
                for (name, value) in all {
                    leaves(value, &format!("{at}.{name}"), seen);
                }
            }
            Value::Array(all) => all.iter().for_each(|v| leaves(v, at, seen)),
            Value::Number(_) | Value::Null => *seen += 1,
            other => panic!("{at} is not a number: {other}"),
        }
    }
    let rig = Rig::new();
    let mut web = Web::known(&rig);
    let mut body = web.read("/resources");
    body.as_object_mut().unwrap().remove("now");
    let mut seen = 0;
    leaves(&body, "", &mut seen);
    assert!(seen > 0, "{body}");
    web.cookie.clear();
    assert_eq!(web.get("/api/v1/resources").status, 401);
}

#[cfg(target_os = "linux")]
#[test]
fn web_shell_pane_registers_and_leaves_shared_project_board() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = terminals(rig);
    let project = project(&web, rig);
    let opened = open(&web, &project);
    let owner = format!("web-pane-{}", &opened.id[..24]);

    let shown = rig.json(&["board", "show"]);
    assert!(
        shown["participants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["owner"] == owner && p["program"] == "shell"),
        "expected web pane participant in {shown}"
    );

    let closed = terminal(
        &web,
        &project,
        &json!({"action": "close", "pane": opened.id, "seq": opened.seq}),
    );
    assert_eq!(closed.status, 200, "{}", closed.body);

    let after = rig.json(&["board", "show"]);
    assert!(
        after["participants"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["owner"] != owner),
        "expected web pane participant to be removed in {after}"
    );
}
