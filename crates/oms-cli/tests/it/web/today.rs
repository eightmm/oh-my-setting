//! What to do today: one question to a model for a press, and none without one.
use super::{
    talk::{Pi, greeting},
    *,
};

const TODAY: &str = "/api/v1/today";

fn press(web: &Web) -> Got {
    web.send("POST", TODAY, &web.ours(), "{}")
}

/// The answer, once nobody is asked any more.
fn ended(web: &Web) -> Value {
    let mut said = Value::Null;
    eventually("the question ended", || {
        said = web.read("/today");
        said["state"] != "working"
    });
    said
}

/// The model of Pi answers with this.
fn answers(rig: &Rig, text: &str) {
    let content = json!([{"type": "text", "text": text}]);
    let message = json!({
        "role": "assistant", "model": "openai-codex/gpt-9-luna", "content": content,
        "stopReason": "stop",
    });
    let line = json!({"type": "message_end", "message": message});
    rig.put("pi.reply", &format!("{line}\n"));
}

fn goal(client: &mut Client, session: &str, cwd: &Path, objective: &str) {
    let criteria = json!([{"text": "it builds", "command": "make"}]);
    let start = json!({
        "op": "start", "session": session, "cwd": cwd, "objective": objective,
        "criteria": criteria, "approved": true,
    });
    client.call("goal.update", start).unwrap();
}

#[test]
fn a_press_asks_one_model_once_and_its_answer_is_checked_and_kept() {
    let rig = Rig::new();
    rig.config(
        "order = [\"pi\"]\n[providers.pi]\nfast = [\"luna\"]\n[machines.lab]\nhost = \"lab\"\n",
    );
    listen_for(&rig, &["ssh"]);
    let last = json!({"at": 1000, "state": "unreachable", "detail": null});
    rig.put(&format!("{STATE}/machines/lab"), &last.to_string());
    let mut client = rig.serve();
    goal(&mut client, "s1", &rig.repo, "FAKE=gate 파서를 끝낸다");
    let store = store(&rig);
    // Its words were for a model of this computer only.
    let mut run = record(&rig, "r1", 60, RunStatus::Failed);
    (run.local_only, run.task) = (true, "INWARD".into());
    save(&store, &run);
    // A policy below the root counts for what happened there.
    let other = rig.home.join("other");
    rig.git(&["clone", "-q", ".", other.to_str().unwrap()]);
    rig.put("other/sub/.oms.toml", "deny_providers = [\"codex\"]\n");
    let mut run = record(&rig, "r2", 60, RunStatus::Failed);
    (run.cwd, run.task) = (other.join("sub").display().to_string(), "BARRED".into());
    save(&store, &run);

    let asks = json!({"state": "asking", "asks": {"kind": "confirm", "title": "Run it?"}});
    let _pi = Pi::talks(&rig, greeting(&rig, 4242, asks));
    let mut web = Web::acting(&rig);
    let id = project(&web, &rig);
    let told = web.read("/projects")["projects"].take();
    let said = web.read("/today");
    for (name, is) in [
        ("state", json!("none")),
        ("run", Value::Null),
        ("at", Value::Null),
        ("items", json!([])),
    ] {
        assert_eq!(said[name], is, "{name}: {said}");
    }
    let acts = web.cookie.clone();
    web.code = rig.json(&["web", "link"])["code"].as_str().unwrap().into();
    web.log_in();
    assert_eq!(press(&web).refused().1, "read_only");
    web.cookie = acts;
    assert_eq!(web.send("POST", TODAY, "", "{}").status, 403);
    assert_eq!(web.send("DELETE", TODAY, "", "").status, 405);
    assert!(rig.model_calls().is_empty() && !rig.home.join(ACTIONS).exists());
    assert!(!rig.home.join(STATE).join("web/today").exists());

    let key = format!("ghp_{}", "a1B2".repeat(9));
    let item = |project: &str, what: &str, words: &str| json!({"project": project, "what": what, "why": "\u{202e}지금", "words": words});
    let mut all = vec![
        item(
            &id,
            &"가".repeat(130),
            &format!("고쳐줘 {key}\n\u{200b}다음"),
        ),
        item("p00000000", "not told of", "go"),
        item(&id, "a command", "!rm -rf x"),
        json!({"project": id, "what": "no words"}),
    ];
    all.extend((0..6).map(|n| item(&id, &format!("n{n}"), &"x".repeat(1300))));
    answers(&rig, &format!("```json\n{}\n```", json!(all)));
    let mut page = first_page(&web, "");
    let results: Vec<_> = (0..2)
        .map(|_| press(&web).json()["result"].take())
        .collect();
    assert_eq!(results, ["started", "working"]);
    eventually("the model was asked", || {
        let said = web.read("/today");
        assert_eq!(said["state"], "working", "{said}");
        // It notes the call first, and then what it was told.
        rig.read("task.pi").contains("The facts end here.")
    });
    let said = web.read("/today");
    assert_eq!(
        (&said["state"], &said["at"]),
        (&json!("working"), &Value::Null)
    );
    let run = said["run"].as_str().unwrap().to_string();
    let asked = rig.read("task.pi");
    for has in [
        "파서를 끝낸다 | 1 open: it builds",
        "ask r1: (kept on",
        "- lab: unreachable",
        "- Pi is asking, it asks: Run it?\\n",
        &id,
    ] {
        assert!(asked.contains(has), "{has}: {asked}");
    }
    // The last of these is what Pi said in its conversation.
    for hidden in ["INWARD", "BARRED", "I run them"] {
        assert!(!asked.contains(hidden), "{hidden}: {asked}");
    }
    rig.put("open", "");
    let said = ended(&web);
    assert_eq!(said["state"], "ready", "{said}");
    assert_eq!(said["model"], "pi/openai-codex/gpt-9-luna");
    assert_eq!(
        (&said["run"], &said["left_out"]),
        (&json!(run), &json!(["other"]))
    );
    let items = said["items"].as_array().unwrap();
    let first = json!({
        "project_id": id, "name": "repo", "what": "가".repeat(120), "why": "지금",
        "words": "고쳐줘 [redacted]\n다음",
    });
    assert_eq!((items.len(), &items[0]), (5, &first));
    assert_eq!(items[4]["what"], "n3");
    assert_eq!(items[4]["words"].as_str().unwrap().len(), 1200);
    // An open page is told to read again once it is over.
    while page.next().1 != "reset" {}

    // It is the work of no project, and nobody has to decide on it.
    assert_eq!(rig.model_calls().len(), 1);
    let ids = |all: &Value| {
        let all = all.as_array().unwrap().iter();
        let mut ids: Vec<_> = all.map(|p| p["id"].to_string()).collect();
        ids.sort();
        ids
    };
    rig.json(&["projects", "list", "--all"]);
    assert_eq!(ids(&web.read("/projects?all=1")["projects"]), ids(&told));
    let all = rig.json(&["projects"]);
    assert!(!all.to_string().contains("web/today"), "{all}");
    assert!(!web.read("/inbox").to_string().contains(&run));

    // What cannot be read takes nothing away.
    answers(&rig, "I would begin with the parser.");
    assert_eq!(press(&web).json()["result"], "started");
    let failed = ended(&web);
    assert_eq!(failed["state"], "failed", "{failed}");
    let why = "the model answered with something else than the list it was asked for";
    assert_eq!(failed["message"], why);
    assert_eq!(
        (&failed["items"], &failed["at"]),
        (&said["items"], &said["at"])
    );
    assert_ne!(failed["run"], said["run"]);
    let lines: Vec<_> = actions(&rig)
        .iter()
        .map(|l| (l["act"].clone(), l["step"].clone(), l["result"].clone()))
        .collect();
    assert_eq!(lines.len(), 6);
    assert_eq!(lines[1], (json!("today"), json!("ended"), json!("started")));
    let kept = rig.home.join(STATE).join("web/today.json");
    assert_eq!(
        fs::metadata(&kept).unwrap().permissions().mode() & 0o777,
        0o600
    );

    drop(web);
    let mut web = Web::known(&rig);
    let again = web.read("/today");
    for name in ["items", "at", "run", "model", "left_out"] {
        assert_eq!(again[name], said[name], "{name}");
    }
    assert_eq!(
        (&again["state"], rig.model_calls().len()),
        (&json!("ready"), 2)
    );

    // Of a file that is not of this server no more is taken than an answer has, or nothing.
    let mut file: Value = serde_json::from_str(&fs::read_to_string(&kept).unwrap()).unwrap();
    for (words, state, items) in [(10, "ready", 5), (300_000, "none", 0)] {
        drop(web);
        file["items"] = json!(vec![item_of(&id, words); 50]);
        fs::write(&kept, file.to_string()).unwrap();
        web = Web::known(&rig);
        let said = web.read("/today");
        assert_eq!(said["state"], state);
        assert_eq!(said["items"].as_array().unwrap().len(), items);
    }
}

fn item_of(project: &str, words: usize) -> Value {
    json!({"project_id": project, "name": "repo", "what": "w", "why": "y", "words": "x".repeat(words)})
}

#[test]
fn each_press_goes_by_the_settings_of_now_and_asks_again_after_failures() {
    let rig = Rig::new();
    let config = "order = [\"pi\"]\n[providers.pi]\nfast = [\"luna\"]\n";
    rig.config(config);
    let mut client = rig.serve();
    goal(&mut client, "s1", &rig.repo, "FAKE=crash finish");
    let web = Web::acting(&rig);
    eventually("the goal is seen", || {
        web.read("/projects")["projects"][0]["now"]["goals"]["active"] == 1
    });
    let asks = || {
        assert_eq!(press(&web).json()["result"], "started");
        let said = ended(&web);
        assert_eq!(said["state"], "failed", "{said}");
        (said, rig.model_calls().len())
    };
    rig.put("repo/.oms.toml", "deny_providers = [\"pi\"]\n");
    let (said, calls) = asks();
    assert_eq!((&said["left_out"], calls), (&json!(["repo"]), 0));
    fs::remove_file(rig.repo.join(".oms.toml")).unwrap();

    // Who was left out is of the last question, also where that ends before it is known.
    rig.config("order = 7\n");
    let (said, calls) = asks();
    assert_eq!((&said["left_out"], calls), (&json!([]), 0), "{said}");
    rig.config(config);
    // The same question, that nobody repeats but the user.
    for n in 1..=3 {
        let (said, calls) = asks();
        assert_eq!(calls, n, "{said}");
    }
    rig.config(&format!("{config}[routing]\npreference = \"local-only\"\n"));
    let (said, calls) = asks();
    let why = said["message"].as_str().unwrap();
    assert!(why.contains("local-only") && calls == 3, "{said}");
}

#[test]
fn a_question_that_fails_goes_nowhere_else_and_ends_with_the_server() {
    let rig = Rig::new();
    rig.config("order = [\"pi\", \"claude\"]\n[providers.pi]\nfast = [\"luna\"]\n");
    let mut client = rig.serve();
    save(&store(&rig), &record(&rig, "r1", 60, RunStatus::Succeeded));
    let mut web = Web::acting(&rig);
    // Nothing to do is no question.
    assert_eq!(press(&web).status, 200);
    let said = ended(&web);
    assert_eq!(
        (&said["state"], &said["items"]),
        (&json!("ready"), &json!([]))
    );

    // The next provider is one that the project denies.
    goal(&mut client, "s1", &rig.repo, "FAKE=quota finish");
    rig.put("repo/.oms.toml", "deny_providers = [\"claude\"]\n");
    eventually("the goal is seen", || {
        web.read("/projects")["projects"][0]["now"]["goals"]["active"] == 1
    });
    press(&web);
    let said = ended(&web);
    assert_eq!(said["state"], "failed", "{said}");
    let calls = rig.model_calls();
    assert!(calls.len() == 1 && calls[0].starts_with("pi "), "{calls:?}");
    let run = said["run"].as_str().unwrap().to_string();

    // One that cannot be read denies all.
    rig.put("repo/.oms.toml", "deny_providers = 7\n");
    press(&web);
    let said = ended(&web);
    assert_eq!(
        (&said["left_out"], &said["run"]),
        (&json!(["repo"]), &Value::Null)
    );
    let why = said["message"].as_str().unwrap();
    assert!(why.starts_with("the policy of each project"), "{why}");
    assert_eq!(rig.model_calls().len(), 1);
    // The board is of after that press by now, and the one that failed waits for nobody.
    assert!(!web.read("/inbox").to_string().contains(&run));

    fs::remove_file(rig.repo.join(".oms.toml")).unwrap();
    let clear = json!({"op": "clear", "session": "s1"});
    client.call("goal.update", clear).unwrap();
    goal(&mut client, "s1", &rig.repo, "FAKE=gate finish");
    let at_work = |web: &Web, calls| {
        press(web);
        eventually("a model is at work", || {
            let said = web.read("/today");
            assert_eq!(said["state"], "working", "{said}");
            rig.model_calls().len() == calls
        });
        web.read("/today")["run"].as_str().unwrap().to_string()
    };
    // It can be cancelled as any other run.
    let id = at_work(&web, 2);
    let path = format!("/api/v1/runs/{id}/cancel");
    let done = web.send("POST", &path, &web.ours(), "{}");
    assert_eq!(done.json()["result"], "requested");
    assert_eq!(ended(&web)["state"], "failed");
    assert_eq!(store(&rig).load(&id).unwrap().status, RunStatus::Cancelled);
    let id = at_work(&web, 3);
    let out = rig.cli(&["web", "stop"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(web.child.wait().unwrap().code(), Some(0));
    assert_eq!(store(&rig).load(&id).unwrap().status, RunStatus::Cancelled);
}
