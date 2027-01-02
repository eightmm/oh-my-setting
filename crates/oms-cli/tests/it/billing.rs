//! What may run at all: login, billing source, quota and fallback.
use crate::rig::{Client, ReadOnly, Rig, eventually};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Stdio};

fn kind(run: &Value) -> &str {
    run["error"]["kind"].as_str().unwrap_or("none")
}

#[test]
fn looking_around_never_calls_a_model() {
    let rig = Rig::new();
    let mut c = rig.serve();
    c.call("providers.list", json!({"refresh": true})).unwrap();
    for args in [
        &["status"][..],
        &["doctor"],
        &["models"],
        &["agents"],
        &["run", "--dry-run", "x"],
    ] {
        assert!(rig.cli(args).status.success(), "{args:?}");
    }
    assert!(rig.read("calls").contains("codex app-server"));
    assert_eq!(rig.model_calls(), [""; 0]);
}

#[test]
fn claude_labels_show_current_aliases_without_inventing_selectors() {
    let rig = Rig::new();
    rig.put(
        "claude.models",
        &json!({"type":"control_response","response":{"request_id":"0","response":{"models":[
            {"value":"claude-opus-9-2"}, {"value":"opus","displayName":"Opus 9.10"},
            {"value":"sonnet","displayName":"Sonnet 9.3"}, {"value":"claude-sonnet-9-2"},
            {"value":"haiku","displayName":"Haiku 9.2"}, {"value":"claude-haiku-9-1-20260301"},
            {"value":"fable","displayName":"Fable 9.2"}, {"value":"claude-fable-9-1"},
            {"value":"claude-opus-9-2-mini"}, {"value":"claude-opus-9-2[1m]"},
            {"value":"extra","displayName":"Other 9.9"}, {"value":"claude-extra-9-1"},
            {"value":"test","displayName":"Test 9.5 beta"}
        ]}}})
        .to_string(),
    );
    let catalog = rig.json(&["models", "claude", "--all"]);
    let models = catalog[0]["models"].as_array().unwrap();
    assert_eq!(
        models
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "opus",
            "sonnet",
            "haiku",
            "fable",
            "claude-opus-9-2-mini",
            "claude-opus-9-2[1m]",
            "extra",
            "claude-extra-9-1",
            "test"
        ]
    );
    assert_eq!(models[0]["alias_version"], "9.10");
    assert!(models[6]["alias_version"].is_null() && models[8]["alias_version"].is_null());
    for args in [&["models", "claude"][..], &["models", "--all", "claude"]] {
        let out = String::from_utf8(rig.cli(args).stdout).unwrap();
        assert!(
            out.contains("opus (9.10)") && out.contains("sonnet (9.3)"),
            "{out}"
        );
    }
    for (id, allowed) in [
        ("opus", true),
        ("claude-opus-9-10", true),
        ("claude-opus-9-2", false),
        ("claude-sonnet-9-2[1m]", false),
    ] {
        let result = rig.cli(&[
            "run",
            "--dry-run",
            "--provider",
            "claude",
            "--model",
            id,
            "test",
        ]);
        assert_eq!(result.status.success(), allowed, "{id}: {result:?}");
    }
    assert!(rig.model_calls().is_empty());
}

#[test]
fn an_alias_keeps_no_evidence_of_a_release_it_has_left() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let id = c.run("x", json!({"provider":"claude","model":"sonnet"}));
    assert_eq!(c.wait(&id)["status"], "succeeded");
    let file = format!(".local/state/oms/runs/{id}/run.json");
    let mut record: Value = serde_json::from_str(&rig.read(&file)).unwrap();
    record["tools"] = json!(1);
    for (label, served, flagged, counts) in [
        ("9.2", Some("claude-sonnet-9-2-20260301"), false, true),
        ("9.3", Some("claude-sonnet-9-2-20260301"), false, false),
        ("9.3", Some("claude-sonnet-9.3"), false, true),
        // Unknown on either side is no sign of a change.
        ("9.3", None, false, true),
        ("9.3", Some("served"), false, true),
        ("", Some("claude-sonnet-9-2"), false, true),
        // What a record says was of another vendor stays out under any name.
        ("9.3", Some("served"), true, false),
    ] {
        let models = json!([{"value":"sonnet","displayName":format!("Sonnet {label}")}]);
        let catalog = json!({"type":"control_response","response":{"request_id":"0","response":{"models":models}}});
        rig.put("claude.models", &catalog.to_string());
        record["served_model"] = json!(served);
        record["served_mismatch"] = json!(flagged);
        rig.put(&file, &record.to_string());
        let all = c.call("providers.list", json!({"refresh": true})).unwrap();
        let model = &all["providers"][1]["models"][0];
        assert_eq!(model["alias_version"].is_null(), label.is_empty());
        let at = &model["last_verified_at"];
        assert_eq!(at.is_i64(), counts, "{label} {served:?}");
    }
}

#[test]
fn local_only_never_probes_a_cloud_login_or_selects_an_owned_remote() {
    let rig = Rig::new();
    rig.config(
        "[providers.pi]\nown_hosts = [\"gpu-box\"]\n[accounts.pi-work]\nprovider = \"pi\"\n",
    );
    rig.put(
        "pi.models",
        &json!({"id":"1","data":{"models":[
            {"provider":"lab","id":"m","baseUrl":"http://gpu-box:8000/v1","contextWindow":32768},
            {"provider":"lab","id":"m","baseUrl":"http://gpu-box:8001/v1","contextWindow":32768},
            {"provider":"loop","id":"m","baseUrl":"http://127.0.0.1:1/v1","contextWindow":32768}
        ]}})
        .to_string(),
    );
    let mut c = rig.serve();
    let mut req = json!({"action":"ask","task":"private","cwd":rig.repo,"requirements":{"preference":"local-only"}});
    // A group reads none of the cloud logins it names beside Pi's. It comes first: with
    // Pi's known already, no start would wait and nothing could be read meanwhile.
    let group = json!({"request": req, "accounts": ["pi", "codex", "claude", "agy"]});
    let done = crate::workers::group(&mut c, "agent.independent", group).unwrap();
    let parts = done["group"]["parts"].as_array().unwrap();
    let kinds: Vec<_> = parts.iter().map(kind).collect();
    let denied = "permission_denied";
    assert_eq!(
        kinds,
        ["unsupported_model", denied, denied, denied],
        "{done}"
    );
    // The refusal of a write says why, and offers no model whose server is down.
    let write = json!({"action":"delegate","mode":"write","task":"private","cwd":rig.repo,"requirements":{"preference":"local-only"}});
    let refused = c.call("agent.run", write.clone()).unwrap_err().to_string();
    assert!(
        refused.contains("loop/m: no run on it has succeeded yet"),
        "{refused}"
    );
    assert!(!refused.contains("It can go to"), "{refused}");
    let mut half = write.clone();
    half["model"] = json!("loop/m");
    let refused = c.call("agent.run", half.clone()).unwrap_err().to_string();
    assert!(refused.contains("`pi` for one of Pi's"), "{refused}");
    half["provider"] = json!("loop");
    let refused = c.call("agent.run", half).unwrap_err().to_string();
    assert!(
        refused.contains("is provider `pi` with a model like `loop/MODEL`"),
        "{refused}"
    );
    let mut switched = req.clone();
    switched["accounts"] = json!(["pi-work"]);
    let err = c.call("agent.run", switched).unwrap_err();
    assert!(
        err["message"].as_str().unwrap().contains("pi-work"),
        "{err}"
    );
    for provider in ["codex", "claude", "agy"] {
        req["provider"] = json!(provider);
        assert!(c.call("agent.run", req.clone()).is_err());
    }
    req["provider"] = json!("pi");
    req["model"] = json!("lab/m");
    assert!(c.call("agent.run", req.clone()).is_err());
    req["provider"] = Value::Null;
    req["model"] = Value::Null;
    req["details"] = json!(true);
    let result = c.call("route.resolve", req).unwrap();
    assert_eq!(result["total"], 1, "{result}");
    assert_eq!(result["routes"][0]["model"], "loop/m");
    assert!(result["refusal"].is_string());
    // Nothing answers at its address. Named, it is asked first where the route was
    // previewed or must stay here, which the config can say for every request.
    let config = rig.read(".config/oms/config.toml");
    rig.config(&format!("{config}[routing]\npreference = \"local-only\"\n"));
    let mut bound = rig.serve();
    let named =
        |requirements: Value| json!({"provider":"pi","model":"loop/m","requirements":requirements});
    let previewed = json!({"route_id":result["routes"][0]["route_id"]});
    for run in [
        c.finish("private", named(json!({"preference":"local-only"}))),
        c.finish("private", named(previewed)),
        bound.finish("private", named(json!({}))),
    ] {
        assert_eq!(kind(&run), "transport_error", "{run}");
        let said = run["error"]["message"].as_str().unwrap();
        assert!(said.starts_with("loop/m is down: "), "{run}");
    }
    let other = named(json!({"preference":"balanced"}));
    let err = bound.try_run("private", other).unwrap_err().to_string();
    assert!(err.contains("conflicts with routing.preference"), "{err}");
    let calls = rig.read("calls");
    for remote in ["codex ", "claude ", "agy ", "kiro-cli "] {
        assert!(!calls.contains(remote), "{calls}");
    }
    assert!(rig.model_calls().is_empty());
    // Any other named route goes ahead on the caller's word.
    let plain = c.finish("private", named(json!({})));
    assert_eq!(plain["status"], "succeeded", "{plain}");
    // By default too, a refusal with no plan left speaks of it, known to be down by now.
    rig.config(&config);
    for plan in ["codex", "claude", "agy"] {
        rig.uninstall(plan);
    }
    let mut plain = write;
    plain.as_object_mut().unwrap().remove("requirements");
    let refused = rig
        .serve()
        .call("agent.run", plain)
        .unwrap_err()
        .to_string();
    assert!(refused.contains("loop/m: down ("), "{refused}");
}

#[test]
fn missing_and_logged_out_providers_are_reported_and_skipped() {
    let rig = Rig::new();
    rig.uninstall("codex");
    rig.uninstall("pi");
    rig.put(
        "claude.auth",
        r#"{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}"#,
    );
    let status = rig.json(&["status"]);
    assert_eq!(status["providers"][0]["program"], Value::Null);
    assert_eq!(status["providers"][1]["auth"], "required");
    let mut c = rig.serve();
    assert_eq!(c.finish("x", json!({}))["provider"], "agy");
    for (provider, expected) in [("codex", "not_installed"), ("claude", "auth_required")] {
        let error = c.try_run("x", json!({"provider": provider})).unwrap_err();
        assert_eq!(error["data"]["kind"], expected);
    }
}

#[test]
fn a_spent_plan_switches_before_the_call_and_never_buys_credits() {
    let rig = Rig::new();
    let limits = |used: u32, credits: bool| {
        format!(
            r#"{{"id":3,"result":{{"rateLimits":{{"primary":{{"usedPercent":{used},
            "windowDurationMins":10080,"resetsAt":4102444800}},"credits":{{"hasCredits":{credits}}}}}}}}}"#
        )
        .replace('\n', "")
    };
    rig.put("codex.limits", &limits(100, false));
    assert_eq!(rig.json(&["run", "x"])["run"]["provider"], "claude");
    let out = rig.cli(&["run", "--provider", "codex", "x"]);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("quota_exhausted"),
        "{out:?}"
    );
    // A malformed second window can bind even with ample weekly room.
    let partial = limits(20, true).replace(r#""credits""#, r#""secondary":{},"credits""#);
    rig.put("codex.limits", &partial);
    let out = rig.cli(&["run", "--provider", "codex", "x"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage could not be read"));
    assert_eq!(rig.model_calls().len(), 1);
    let status = rig.cli(&["status"]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(text.contains("window_unread blocked") && !text.contains("USED UP"));
    let usage = rig.json(&["status", "--usage"]);
    assert!(!usage["quota"].to_string().contains("window_unread"));
    // A workspace's spend control is named as such, without a reset of the plan's windows.
    let spent = limits(20, true).replace(r#""credits""#, r#""spendControlReached":true,"credits""#);
    rig.put("codex.limits", &spent);
    let out = rig.cli(&["run", "--provider", "codex", "x"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("workspace spend limit reached"), "{said}");
    assert!(!said.contains("resets in"), "{said}");
    let status = rig.cli(&["status"]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(
        text.contains("weekly 80%") && text.contains("spend_limit blocked"),
        "{text}"
    );
    assert!(!text.contains("spend_limit 0%") && !text.contains("USED UP"));
    // A plan that is used up as well is said to be.
    rig.put("codex.limits", &spent.replace("20", "100"));
    let status = rig.cli(&["status"]);
    let text = String::from_utf8_lossy(&status.stdout);
    assert!(
        text.contains("spend_limit blocked") && text.contains("PLAN USED UP"),
        "{text}"
    );
    rig.put("codex.limits", &spent);
    let usage = rig.json(&["status", "--usage"]);
    assert!(!usage["quota"].to_string().contains("spend_limit"));

    // With credits on the account the plan limit alone would not stop the CLI.
    rig.put("codex.limits", &limits(99, true));
    assert_eq!(rig.json(&["run", "y"])["run"]["provider"], "claude");
    rig.put("codex.limits", &limits(99, false));
    let run = rig.json(&["run", "--provider", "codex", "z"]);
    assert_eq!(run["run"]["status"], "succeeded");
    assert!(
        rig.model_calls()[..2]
            .iter()
            .all(|c| c.starts_with("claude"))
    );

    rig.put("codex.limits", &limits(100, true));
    rig.config("[billing]\non_quota_exhausted = \"stop\"\n");
    let out = rig.cli(&["run", "w"]);
    assert!(!out.status.success());
    assert_eq!(rig.model_calls().len(), 3);
    // A read that fails is tried once more; then the last good reading stands for 15
    // minutes, saying so, and is judged as before: this one is spent.
    rig.put("codex.limits", &limits(100, false));
    rig.json(&["status", "--json"]);
    let servers = || rig.read("calls").matches("codex app-server").count();
    let before = servers();
    rig.put(
        "codex.limits",
        r#"{"id":3,"error":{"code":-32603,"message":"failed to fetch codex rate limits: error sending request"}}"#,
    );
    let codex = &rig.json(&["status", "--json"])["providers"][0];
    assert_eq!(servers() - before, 2);
    assert_eq!(
        (&codex["billing"], &codex["state"]),
        (&json!("subscription"), &json!("exhausted"))
    );
    let notes = codex["notes"].to_string();
    let said =
        "this reading failed (plan limits could not be read: failed to fetch codex rate limits";
    assert!(
        notes.contains(said) && notes.contains("ago stands"),
        "{notes}"
    );
    let out = rig.cli(&["run", "--provider", "codex", "v"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("quota_exhausted"));
    // Older, it is no proof of a covered run.
    rig.age("codex", 901);
    rig.put("codex.limits", r#"{"id":3,"result":{}}"#);
    let out = rig.cli(&["run", "--provider", "codex", "v"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("billing_blocked"), "{said}");
    let codex = &rig.json(&["status", "--json"])["providers"][0];
    assert_eq!(
        (&codex["billing"], &codex["quota"]),
        (&json!("unknown"), &Value::Null)
    );
    assert!(
        codex["notes"]
            .to_string()
            .contains("plan limits could not be read")
    );
    // Nor does Claude answering without its limits pass for a plan that has none.
    rig.put(
        "claude.usage",
        r#"{"type":"control_response","response":{"request_id":"1","response":{}}}"#,
    );
    let claude = &rig.json(&["status", "--json"])["providers"][1];
    assert!(
        claude["notes"]
            .to_string()
            .contains("plan limits could not be read"),
        "{claude}"
    );
    // Claude's extra usage at its own spend limit pays for nothing more.
    rig.put(
        "claude.usage",
        r#"{"type":"control_response","response":{"request_id":"1","response":{"rate_limits":{"extra_usage":{"is_enabled":true,"spend_limit_reached":true},"limits":[{"kind":"weekly_all","percent":20,"resets_at":"2099-01-01T00:00:00Z"}]}}}}"#,
    );
    let claude = &rig.json(&["status", "--json"])["providers"][1];
    assert_eq!(claude["quota"]["overage"], "disabled");
    let notes = claude["notes"].to_string();
    assert!(
        notes.contains("extra usage spend limit reached: credits can't pay"),
        "{notes}"
    );
    // The same holds when the limit is only met during the run.
    rig.put("codex.limits", &limits(10, false));
    let run = rig.json(&["run", "FAKE=quota@codex"]);
    assert_eq!(run["run"]["error"]["kind"], "quota_exhausted");
    assert_eq!(rig.model_calls().len(), 4);
    // One that resets soon holds the run until then, and the CLI says so.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let soon = now.unwrap().as_secs() + 7;
    rig.put(
        "codex.limits",
        &limits(100, false).replace("4102444800", &soon.to_string()),
    );
    let out = rig.cli(&["run", "--provider", "codex", "u"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && said.contains("waits for its plan to reset in "),
        "{out:?}"
    );
    assert_eq!(rig.model_calls().len(), 5);
    // Where OMS may switch, and another account is logged out, the login the user
    // can give is the answer, not a reset to wait for.
    rig.config("");
    for name in ["agy", "kiro-cli", "pi"] {
        rig.uninstall(name);
    }
    rig.put(
        "claude.auth",
        r#"{"loggedIn":false,"authMethod":"none","apiProvider":"firstParty"}"#,
    );
    let hour = soon + 3600;
    rig.put(
        "codex.limits",
        &limits(100, false).replace("4102444800", &hour.to_string()),
    );
    let out = rig.cli(&["run", "u"]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && said.contains("auth_required") && !said.contains("waits"),
        "{out:?}"
    );
    assert_eq!(rig.model_calls().len(), 5);
}

#[test]
fn a_queued_run_and_a_paused_goal_wait_for_a_used_up_plan_to_reset() {
    let rig = Rig::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let limits = |used: u32, at: u64| {
        format!(
            r#"{{"id":3,"result":{{"rateLimits":{{"primary":{{"usedPercent":{used},"windowDurationMins":300,"resetsAt":{at}}},"credits":{{"hasCredits":false}}}}}}}}"#
        )
    };
    let mut c = rig.serve();
    // A follow-up that its run's last tokens left without a plan: beyond a day it fails.
    let first = c.run("look FAKE=gate", json!({"provider": "codex"}));
    let late = c.run("and why?", json!({"continue_run": first}));
    crate::rig::eventually("the first one is up", || rig.model_calls().len() == 1);
    rig.put("codex.limits", &limits(100, now + 2 * 86400));
    rig.put("open", "");
    let late = c.wait(&late);
    assert_eq!(late["error"]["kind"], "quota_exhausted");
    assert!(
        late["error"]["message"]
            .as_str()
            .unwrap()
            .contains("after the 24 h"),
        "{late}"
    );
    // So does a new request, at once.
    let refused = c.try_run("look", json!({"provider": "codex"})).unwrap_err();
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("after the 24 h"),
        "{refused}"
    );
    // Within it the run waits, takes no place meanwhile, and the plan is read again.
    fs::remove_file(rig.home.join("open")).unwrap();
    rig.put("codex.limits", &limits(10, now + 3600));
    // A refusal does not throw away a reading that is seconds old.
    c.call("providers.list", json!({"refresh": true})).unwrap();
    let first = c.run("look again FAKE=gate", json!({"provider": "codex"}));
    let next = c.run("and then?", json!({"continue_run": first}));
    let dropped = c.run("and else?", json!({"continue_run": first}));
    crate::rig::eventually("the second one is up", || rig.model_calls().len() == 2);
    let clock = || {
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        at.unwrap().as_secs()
    };
    let soon = clock() + 10;
    rig.put("codex.limits", &limits(100, soon));
    rig.put("open", "");
    let parked = c.until(|n| n["params"]["id"] == next && !n["params"]["resume_at"].is_null());
    assert_eq!(
        (
            &parked["params"]["resume_at"],
            &parked["params"]["activity"],
            &parked["params"]["status"]
        ),
        (&json!(soon), &json!("waiting for reset"), &json!("waiting"))
    );
    assert_eq!(
        c.call("agent.get", json!({"id": next})).unwrap()["run"]["status"],
        "waiting"
    );
    // One that waits can be cancelled.
    c.until(|n| n["params"]["id"] == dropped && !n["params"]["resume_at"].is_null());
    // A new request waits too, instead of failing at once.
    let fresh = c.run("look later", json!({"provider": "codex"}));
    c.until(|n| n["params"]["id"] == fresh && !n["params"]["resume_at"].is_null());
    c.call("agent.cancel", json!({"id": dropped})).unwrap();
    let gone = c.wait(&dropped);
    assert_eq!(
        (&gone["status"], &gone["resume_at"]),
        (&json!("cancelled"), &Value::Null)
    );
    assert!(clock() < soon);
    assert_eq!(
        c.finish("meanwhile", json!({"provider": "claude"}))["status"],
        "succeeded"
    );
    // A core that ends meanwhile leaves the waiting run interrupted, and the next
    // core starts it again to wait on.
    c.child.kill().unwrap();
    c.child.wait().unwrap();
    let mut c = rig.serve();
    let mut again = |id: &str| {
        let old = c.call("agent.get", json!({"id": id})).unwrap()["run"].take();
        assert_eq!(
            (&old["status"], &old["resume_at"]),
            (&json!("interrupted"), &Value::Null)
        );
        let route = old["route"].to_string();
        let new = route.split("for the reset as ").nth(1).expect(&route)[..17].to_string();
        assert!(new.starts_with('r') && new != id, "{route}");
        new
    };
    let (next, fresh) = (again(&next), again(&fresh));
    // It waits on with the count of its waits so far.
    let kept = rig
        .home
        .join(".local/state/oms/runs")
        .join(&next)
        .join("request.json");
    crate::rig::eventually("it waits again", || {
        fs::read_to_string(&kept).is_ok_and(|t| t.contains("\"parks\":2"))
    });
    // A goal paused on the plan behind Pi's own model waits for the same reset, but
    // at least a minute, and longer for each limit in a row.
    let cwd = rig.repo.display().to_string();
    // A compatible model name doesn't identify the exhausted plan.
    let other = json!({"session":"local", "op":"start", "cwd":cwd, "objective":"done", "criteria":[{"text":"it"}]});
    c.call("goal.update", other).unwrap();
    let limit = json!({"session":"local", "op":"pause", "reason":"usage limit", "limit":true, "main_provider":"private/gpt-compatible"});
    let other = c.call("goal.update", limit).unwrap();
    assert_eq!(other["goal"]["state"], "paused");
    assert!(other["goal"]["until"].is_null(), "{other}");
    let set = json!({"session": "s1", "op": "start", "cwd": cwd, "objective": "done", "criteria": [{"text": "it"}]});
    c.call("goal.update", set).unwrap();
    let pause = json!({"session": "s1", "op": "pause", "reason": "usage limit", "limit": true, "main_provider": "openai-codex/gpt-9-sol"});
    let paused = c.call("goal.update", pause).unwrap()["goal"].take();
    let until = paused["until"].as_u64().unwrap();
    assert_eq!(paused["state"], "paused");
    assert!((clock() + 55..=clock() + 60).contains(&until), "{paused}");
    let resume = json!({"session": "s1", "op": "resume", "model": true});
    let early = c.call("goal.update", resume.clone()).unwrap_err();
    assert!(
        early["message"]
            .as_str()
            .unwrap()
            .contains("goes on by itself")
    );
    // A reset already past is no reason to go on at once either.
    let again = json!({"session": "s1", "op": "pause", "reason": "usage limit", "limit": true, "until": clock() - 100});
    let longer = c.call("goal.update", again).unwrap()["goal"].take();
    assert!(
        longer["until"].as_u64().unwrap() >= clock() + 295,
        "{longer}"
    );
    let run = c.wait(&next);
    assert_eq!(
        (&run["status"], &run["provider"], &run["resume_at"]),
        (&json!("succeeded"), &json!("codex"), &Value::Null)
    );
    // Its request went with the wait, so nothing had to hold back the next core.
    assert!(!kept.exists() && !kept.parent().unwrap().with_extension("hold").exists());
    assert_eq!(c.wait(&fresh)["status"], "succeeded");
    assert_eq!(rig.model_calls().len(), 5);
    // Once that time has passed, the model may go on with it.
    let file = rig
        .home
        .join(".local/state/oms/cache")
        .join(oms_core::cache::name("goal", &["s1"]));
    let mut kept: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    kept["until"] = json!(clock() - 1);
    fs::write(&file, kept.to_string()).unwrap();
    let resumed = c.call("goal.update", resume).unwrap();
    assert_eq!(resumed["goal"]["state"], "active");
    // A reset that is not known, or too far, leaves the goal to the user.
    let pause = json!({"session": "s1", "op": "pause", "reason": "usage limit", "limit": true, "main_provider": "anthropic/claude-9"});
    let paused = c.call("goal.update", pause).unwrap();
    assert_eq!(paused["goal"]["until"], Value::Null);
    assert!(
        paused["goal"]["reason"]
            .as_str()
            .unwrap()
            .ends_with("when its plan resets is not known")
    );
    // A turn that meets the limit counts, so the last one allowed ends the goal.
    let set = json!({"session": "s1", "op": "start", "cwd": cwd, "objective": "done", "criteria": [{"text": "it"}], "turns": 1, "replace": true});
    c.call("goal.update", set).unwrap();
    let pause = json!({"session": "s1", "op": "pause", "reason": "usage limit", "limit": true, "until": soon});
    let ended = c.call("goal.update", pause).unwrap();
    assert_eq!(
        (
            &ended["goal"]["state"],
            &ended["goal"]["reason"],
            &ended["goal"]["until"]
        ),
        (&json!("stopped"), &json!("1 turns"), &Value::Null)
    );
}

#[test]
fn a_waiting_run_that_was_given_instructions_is_not_started_again_without_them() {
    let rig = Rig::new();
    rig.config("order = [\"claude\", \"codex\"]\n");
    let mut c = rig.serve();
    let codex = json!({"provider": "codex"});
    // Its first worker had taken the instruction when the last plan was used up.
    let begun = c.run("change it FAKE=gatequota@claude", json!({}));
    crate::rig::eventually("the first worker is up", || rig.model_calls().len() == 1);
    crate::rig::eventually("it takes the instruction", || {
        let told = c.call("agent.steer", json!({"id": begun, "text": "only a.txt"}));
        told.unwrap()["delivery"] == "sent"
    });
    let hour = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let limits = json!({"id": 3, "result": {"rateLimits": {
        "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": hour},
        "credits": {"hasCredits": false}}}});
    rig.put("codex.limits", &limits.to_string());
    rig.put("open", "");
    let long = c.run("change what you like", codex.clone());
    let lost = c.run("change the rest", codex.clone());
    let sensitive = c.run("look but do not repeat", codex.clone());
    let plain = c.run("look later", codex);
    for id in [&begun, &long, &lost, &sensitive, &plain] {
        c.until(|n| n["params"]["id"] == **id && n["params"]["resume_at"] == hour);
    }
    // What narrows it comes after the short preview on the wire.
    let limit = "Never touch b.txt.";
    let text = format!("{}{limit}", "Keep to the plan. ".repeat(40));
    for (id, text) in [
        (&long, text.as_str()),
        (&long, "only a.txt"),
        (&lost, "only a.txt"),
        (&sensitive, "password=example3"),
    ] {
        let told = c.call("agent.steer", json!({"id": id, "text": text}));
        assert_eq!(told.unwrap()["delivery"], "queued");
    }
    c.child.kill().unwrap();
    c.child.wait().unwrap();
    // As if it had ended between the entry in the log and the record.
    let runs = rig.home.join(".local/state/oms/runs");
    let record = runs.join(&lost).join("run.json");
    let mut kept: Value = serde_json::from_str(&fs::read_to_string(&record).unwrap()).unwrap();
    assert_eq!(kept["instructions"].as_array().unwrap().len(), 1);
    kept["instructions"] = json!([]);
    fs::write(&record, kept.to_string()).unwrap();

    let mut c = rig.serve();
    let mut settled = |id: &str| {
        let mut run = Value::Null;
        crate::rig::eventually("it is settled", || {
            run = c.call("agent.get", json!({"id": id})).unwrap()["run"].take();
            run["status"] != "orphaned"
        });
        assert_eq!(
            (&run["status"], kind(&run), &run["resume_at"]),
            (&json!("interrupted"), "interrupted", &Value::Null),
            "{run}"
        );
        run
    };
    for id in [&begun, &sensitive, &lost] {
        let run = settled(id);
        assert!(!run["route"].to_string().contains("waits on"), "{run}");
        let why = run["error"]["message"].as_str().unwrap();
        assert!(
            why.contains("waited for its plan to reset")
                && why.contains("not started again without them")
                && why.contains("start a new run with the task and all of them"),
            "{why}"
        );
        // What it was asked, and what is left of what it was told, stay with it.
        assert!(runs.join(id).join("request.json").is_file());
    }
    let resumed = settled(&long);
    let preview = resumed["instructions"][0]["text"].as_str().unwrap();
    assert!(!preview.contains(limit) && preview.len() <= 200);
    let route = resumed["route"].to_string();
    let again = route.split("for the reset as ").nth(1).expect(&route)[..17].to_string();
    let record: Value =
        serde_json::from_slice(&fs::read(runs.join(&again).join("run.json")).unwrap()).unwrap();
    assert_eq!(record["instructions"][0]["text"], text);
    assert_eq!(record["instructions"][1]["text"], "only a.txt");
    assert!(
        !fs::read_to_string(runs.join(sensitive).join("run.json"))
            .unwrap()
            .contains("example3")
    );
    // An untouched request also waits on.
    let route = settled(&plain)["route"].to_string();
    let next = route.split("for the reset as ").nth(1).expect(&route)[..17].to_string();
    c.until(|n| n["params"]["id"] == *next && n["params"]["resume_at"] == hour);
    let all = c.call("agent.list", json!({})).unwrap()["runs"].take();
    let all = all.as_array().unwrap();
    assert_eq!(all.len(), 7, "{all:?}");
    let live: Vec<_> = all
        .iter()
        .filter(|r| r["status"] != "interrupted")
        .map(|r| (&r["id"], &r["task"], &r["status"]))
        .collect();
    let waits = (&json!(next), &json!("look later"), &json!("waiting"));
    assert_eq!(live.len(), 2);
    assert!(live.contains(&waits), "{all:?}");
    assert!(live.iter().any(|r| r.0 == &again));
    assert_eq!(rig.model_calls().len(), 1, "{:?}", rig.model_calls());
    let owner: oms_core::types::ProcessId =
        serde_json::from_value(record["owner"].clone()).unwrap();
    assert_eq!(owner.pid as u32, c.child.id());
    assert!(oms_core::process::is_alive(&owner));
    c.child.kill().unwrap();
    c.child.wait().unwrap();
    fs::remove_file(rig.home.join("codex.limits")).unwrap();
    rig.age("codex", 901);
    let mut c = rig.serve();
    let previous = c.call("agent.get", json!({"id":again})).unwrap();
    let route = previous["run"]["route"].to_string();
    let last = route.split("for the reset as ").nth(1).expect(&route)[..17].to_string();
    let done = c.wait(&last);
    assert_eq!(done["instructions"][0]["delivery"], "in_prompt", "{done}");
    assert_eq!(done["instructions"][1]["delivery"], "in_prompt", "{done}");
}

/// A run that waits an hour for the one plan it may use, and its directory.
fn waiting(rig: &Rig, c: &mut Client) -> (String, PathBuf) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let hour = now.unwrap().as_secs() + 3600;
    let limits = json!({"id": 3, "result": {"rateLimits": {
        "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": hour},
        "credits": {"hasCredits": false}}}});
    rig.put("codex.limits", &limits.to_string());
    let id = c.run("look later", json!({"provider": "codex"}));
    c.until(|n| n["params"]["id"] == *id && n["params"]["resume_at"] == hour);
    let dir = rig.home.join(".local/state/oms/runs").join(&id);
    (id, dir)
}

fn unwritable(dir: &std::path::Path) -> Option<ReadOnly> {
    let held = ReadOnly::new(&[dir, &dir.join("events.jsonl")]);
    fs::write(dir.join("probe"), "").is_err().then_some(held)
}

/// Ends a core that this test started, as a crash would.
fn killed(mut c: Client) {
    c.child.kill().unwrap();
    c.child.wait().unwrap();
}

fn listed(c: &mut Client) -> Vec<Value> {
    let all = c.call("agent.list", json!({})).unwrap();
    all["runs"].as_array().unwrap().clone()
}

#[test]
fn a_cancel_of_a_waiting_run_that_cannot_be_saved_says_so_and_holds_once_it_is() {
    let rig = Rig::new();
    let (mut c, mut peer) = (rig.serve(), rig.serve());
    let (id, dir) = waiting(&rig, &mut c);
    let Some(broken) = unwritable(&dir) else {
        return;
    };
    let ask = json!({"id": id});
    let refused = |c: &mut Client, what: &str| {
        let error = c.call("agent.cancel", ask.clone()).unwrap_err();
        let text = error["message"].as_str().unwrap();
        assert!(
            text.contains(what)
                && text.contains("could not be saved (Permission denied")
                && text.ends_with("restore writable storage, then cancel it again"),
            "{text}"
        );
    };
    // Its core cannot hear of a cancel from another one, so it waits on.
    refused(&mut peer, "was not cancelled");
    let run = c.call("agent.get", ask.clone()).unwrap()["run"].take();
    assert_eq!(run["status"], "waiting", "{run}");
    // Its own core stops it, but nothing on disk tells the next one.
    let parent = ReadOnly::new(&[dir.parent().unwrap()]);
    refused(
        &mut c,
        "stops here, but the next OMS process may start it again",
    );
    drop(parent);
    let next = "stops here and automatic restart is blocked";
    let run = c.wait(&id);
    assert_eq!(run["status"], "cancelled", "{run}");
    assert!(run["route"].to_string().contains("incomplete recording"));
    refused(&mut c, next);
    drop(broken);
    let kept = fs::read_to_string(dir.join("run.json")).unwrap();
    assert!(kept.contains("\"waiting\"") && !dir.join("cancel").exists());
    // Asked again it is saved now, and so it holds when this core is gone.
    let again = c.call("agent.cancel", ask.clone()).unwrap();
    assert_eq!(again["run"]["status"], "cancelled");
    killed(c);
    let runs = listed(&mut rig.serve());
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(
        (&runs[0]["status"], kind(&runs[0]), &runs[0]["resume_at"]),
        (&json!("cancelled"), "cancelled", &Value::Null)
    );
    assert_eq!(rig.model_calls(), [""; 0]);
}

#[test]
fn a_local_cancel_blocks_restart_even_if_only_the_parent_directory_takes_a_mark() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let (id, dir) = waiting(&rig, &mut c);
    let Some(broken) = unwritable(&dir) else {
        return;
    };
    let err = c.call("agent.cancel", json!({"id": id})).unwrap_err();
    assert!(err.to_string().contains("automatic restart is blocked"));
    killed(c);
    drop(broken);
    let runs = listed(&mut rig.serve());
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0]["status"], "interrupted");
    assert!(
        runs[0]["error"]
            .to_string()
            .contains("automatic restart was blocked")
    );
    assert!(rig.model_calls().is_empty());
}

#[test]
fn a_cancel_of_a_waiting_run_holds_when_its_core_is_gone() {
    // By a core that was there before, or by a command, which recovers as it starts.
    for command in [false, true] {
        let rig = Rig::new();
        let (mut c, mut peer) = (rig.serve(), rig.serve());
        let (id, _) = waiting(&rig, &mut c);
        killed(c);
        if command {
            let out = rig.cli(&["cancel", &id]);
            assert!(
                out.status.success() && out.stdout == b"cancelling\n",
                "{out:?}"
            );
        } else {
            peer.call("agent.cancel", json!({"id": id})).unwrap();
        }
        let runs = listed(&mut rig.serve());
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(
            (&runs[0]["status"], &runs[0]["resume_at"]),
            (&json!("cancelled"), &Value::Null)
        );
        assert_eq!(rig.model_calls(), [""; 0]);
    }
}

#[test]
fn one_unsaved_run_does_not_prevent_settling_other_dead_workers() {
    use oms_core::{store::Store, types::RunStatus};
    let rig = Rig::new();
    let mut c = rig.serve();
    let (id, dir) = waiting(&rig, &mut c);
    killed(c);
    let store = Store::open(&rig.home.join(".local/state/oms")).unwrap();
    let older = |age: i64, waiting: bool| {
        let mut run = store.load(&id).unwrap();
        run.id = store.new_id().unwrap();
        run.created_at -= age;
        if !waiting {
            run.resume_at = None;
            run.status = RunStatus::Running;
        }
        store.save(&run).unwrap();
        run.id
    };
    let cancelled = older(10, true);
    store.request_cancel(&cancelled).unwrap();
    let worker = older(20, false);
    let later = older(30, true);
    let Some(held) = unwritable(&dir) else { return };
    for _ in 0..2 {
        let mut c = rig.serve_raw();
        let error = c
            .call(
                "initialize",
                json!({"protocol_version": oms_core::PROTOCOL_VERSION}),
            )
            .unwrap_err();
        assert!(error.to_string().contains("Permission denied"), "{error}");
        killed(c);
        assert_eq!(store.load(&cancelled).unwrap().status, RunStatus::Cancelled);
        assert_eq!(store.load(&worker).unwrap().status, RunStatus::Interrupted);
        assert!(store.load(&later).unwrap().resume_at.is_some());
        assert_eq!(store.list().unwrap().len(), 4);
        assert!(rig.model_calls().is_empty());
    }
    drop(held);
    store.request_cancel(&id).unwrap();

    let mut c = rig.serve();
    assert_eq!(listed(&mut c).len(), 4);
    assert_eq!(store.load(&id).unwrap().status, RunStatus::Cancelled);
    assert_eq!(store.load(&later).unwrap().status, RunStatus::Interrupted);
    assert!(rig.model_calls().is_empty());
}

#[test]
fn unreadable_records_are_reported_without_blocking_other_dead_workers() {
    use oms_core::{store::Store, types::RunStatus};
    let rig = Rig::new();
    let mut c = rig.serve();
    let (id, _) = waiting(&rig, &mut c);
    killed(c);
    let store = Store::open(&rig.home.join(".local/state/oms")).unwrap();
    store.request_cancel(&id).unwrap();
    let older = |age: i64| {
        let mut run = store.load(&id).unwrap();
        run.id = store.new_id().unwrap();
        run.created_at -= age;
        run.resume_at = None;
        run.status = RunStatus::Running;
        store.save(&run).unwrap();
        run.id
    };
    let file = |id: &str| store.dir(id).join("run.json");
    let read = |id: &str| fs::read_to_string(file(id)).unwrap();
    let rewrite = |id: &str, to: Value| {
        let mut run: Value = serde_json::from_str(&read(id)).unwrap();
        let to = to.as_object().unwrap().clone();
        run.as_object_mut().unwrap().extend(to);
        fs::write(file(id), run.to_string()).unwrap();
    };
    let bad = [(); 5].map(|()| older(40));
    let whole = bad.each_ref().map(|id| read(id));
    fs::write(file(&bad[0]), "").unwrap();
    fs::write(file(&bad[1]), "{").unwrap();
    // The parser's own words would quote this, as they would the task.
    rewrite(&bad[2], json!({"created_at": "look later"}));
    fs::remove_file(file(&bad[3])).unwrap();
    fs::create_dir(file(&bad[3])).unwrap();
    let copy = store.worktree(&bad[3]);
    fs::create_dir(&copy).unwrap();
    // Nothing is amiss with a stray file, a run that is only being made and those of a later
    // OMS: one that ended, one that has its owner and one on another computer.
    fs::write(store.dir("stray"), "").unwrap();
    store.new_id().unwrap();
    let me = oms_core::process::identify(std::process::id() as i32);
    for to in [
        json!({"mode": "new", "status": "succeeded"}),
        json!({"mode": "new", "owner": me}),
        json!({"mode": "new", "action": "remote"}),
    ] {
        rewrite(&older(40), to);
    }
    // The newest is settled first, and Git holds that up until another one is damaged.
    fs::create_dir(store.worktree(&id)).unwrap();
    store.put(&id, "base", &"0".repeat(40)).unwrap();
    let git = "#!/bin/sh\nn=0; while [ ! -e ~/open ] && [ $n -lt 200 ]; do n=$((n+1)); sleep 0.05; done\nexit 1\n";
    rig.program("bin/git", git);
    let last = older(50);
    let status = |id: &str| store.load(id).unwrap().status;
    let (out, err) = (Stdio::piped(), Stdio::piped());
    let agents = rig
        .command()
        .arg("agents")
        .stdout(out)
        .stderr(err)
        .spawn()
        .unwrap();
    eventually("all are listed", || status(&last) == RunStatus::Orphaned);
    fs::write(file(&bad[4]), "{").unwrap();
    rig.put("open", "");
    let out = agents.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(status(&id), RunStatus::Cancelled);
    assert_eq!(status(&last), RunStatus::Interrupted);
    // It names the newest, counts the others and says what to do.
    let said = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<_> = said.lines().collect();
    assert_eq!(lines.len(), 5, "{said}");
    let kept = format!(
        "(Is a directory (os error 21)); its changes may be in {}",
        copy.display()
    );
    let named = [
        (&bad[4], "(Eof error at line 1, column 1)"),
        (&bad[3], kept.as_str()),
        (&bad[2], "(Data error at line 1, column "),
    ];
    for (line, (id, why)) in lines.iter().zip(named) {
        let file = file(id).display().to_string();
        let what = format!("oms: cannot recover run {id}: {file} cannot be read {why}");
        assert!(line.starts_with(&what), "{line}");
    }
    assert!(lines[3].starts_with("oms: nor 2 more in "), "{said}");
    assert!(
        lines[4].contains("make its record readable again"),
        "{said}"
    );
    assert!(!said.contains("look later"), "{said}");
    // They are left as they are. Only the last one was whole when its loss was logged.
    let files = |id: &String| fs::read_dir(store.dir(id)).unwrap().count();
    assert_eq!(bad.each_ref().map(files), [1, 1, 1, 1, 2]);
    assert_eq!(
        [&bad[0], &bad[1], &bad[4]].map(|id| read(id)),
        ["", "{", "{"]
    );
    assert!(copy.exists());
    // Until they are mended each command says so, and it fails none: neither one whose output
    // is read by a program, nor one that nobody listens to, nor a start of Pi.
    let out = rig.cli(&["--json", "agents"]);
    assert_eq!(String::from_utf8(out.stderr).unwrap(), said);
    let runs: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success() && runs.len() == 2, "{runs:?}");
    let (listener, err) = std::io::pipe().unwrap();
    drop(listener);
    let unheard = rig.command().arg("agents").stderr(err).output().unwrap();
    assert!(unheard.status.success(), "{unheard:?}");
    assert_eq!(listed(&mut rig.serve()).len(), 2);
    fs::remove_dir(file(&bad[3])).unwrap();
    for (id, whole) in bad.iter().zip(whole) {
        fs::write(file(id), whole).unwrap();
    }
    let out = rig.cli(&["agents"]);
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    assert!(bad.iter().all(|id| status(id) == RunStatus::Interrupted));

    let mut c = rig.serve();
    assert_eq!(listed(&mut c).len(), 7);
    assert_eq!(store.load(&id).unwrap().status, RunStatus::Cancelled);

    // A complete record copied to the wrong directory is still unreadable.
    let other = store.new_id().unwrap();
    let text = read(&id);
    fs::write(file(&other), &text).unwrap();
    let out = rig.cli(&["--json", "agents"]);
    assert!(out.status.success());
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(
        said.contains(&format!("cannot recover run {other}:")),
        "{said}"
    );
    assert!(said.contains("it is of another run"), "{said}");
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&out.stdout)
            .unwrap()
            .len(),
        7
    );
    assert_eq!(read(&other), text);
    assert_eq!(read(&id), text);
    assert!(rig.model_calls().is_empty());
}

#[test]
fn a_waiting_run_is_started_again_once_and_only_if_that_can_be_saved() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let (id, dir) = waiting(&rig, &mut c);
    killed(c);
    // Its plan is free again, so whatever starts it anew calls the model at once.
    fs::remove_file(rig.home.join("codex.limits")).unwrap();
    rig.age("codex", 901);
    // An earlier recovery logged that it found the run, and died before it saved the record.
    let log = dir.join("events.jsonl");
    let found = r#"{"seq":99,"at":1,"kind":"status","from":"waiting","to":"orphaned"}"#;
    fs::write(&log, fs::read_to_string(&log).unwrap() + found + "\n").unwrap();
    let Some(broken) = unwritable(&dir) else {
        return;
    };
    let runs = || fs::read_dir(dir.parent().unwrap()).unwrap().count();
    let refused = || {
        let mut c = rig.serve_raw();
        let hello = c.call(
            "initialize",
            json!({"protocol_version": oms_core::PROTOCOL_VERSION}),
        );
        let error = hello.unwrap_err().to_string();
        assert!(error.contains("Permission denied"), "{error}");
        c
    };
    for attempt in 0..2 {
        if attempt == 1 {
            // The earlier core got as far as marking it, then died.
            let file = dir.join("run.json");
            let mut run: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            run["status"] = json!("orphaned");
            fs::write(file, run.to_string()).unwrap();
        }
        killed(refused());
        assert_eq!(runs(), 1, "started anew with no way to note it");
    }
    // Where only its log takes no entry, its record still ends it.
    drop(broken);
    let _held = ReadOnly::new(&[&log]);
    let c = refused();
    eventually("the new run has ended", || {
        rig.json(&["agents"])[0]["status"] == "succeeded"
    });
    killed(c);
    let all = listed(&mut rig.serve());
    let states: Vec<_> = all.iter().map(|r| &r["status"]).collect();
    assert_eq!(states, ["succeeded", "interrupted"], "{all:?}");
    let next = format!("for the reset as {}", all[0]["id"].as_str().unwrap());
    assert!(all[1]["id"] == *id && all[1]["route"].to_string().contains(&next));
    assert_eq!((runs(), rig.model_calls().len()), (2, 1));
}

#[test]
fn a_waiting_run_that_is_not_started_again_says_why_and_quotes_neither_task_nor_secret() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let (plain, first) = waiting(&rig, &mut c);
    let runs = first.parent().unwrap();
    let sub = rig.repo.join("sub");
    fs::create_dir(&sub).unwrap();
    let secret = "abcd1234".repeat(3);
    let mut waits = |task: &str, cwd: &std::path::Path| {
        let id = c.run(task, json!({"provider": "codex", "cwd": cwd}));
        c.until(|n| n["params"]["id"] == *id && !n["params"]["resume_at"].is_null());
        id
    };
    let gone = waits("look at one", &rig.repo);
    let broken = waits(&format!("look at two with api_key={secret}"), &rig.repo);
    let late = waits("look at three", &rig.repo);
    let invalid = waits("bad reset time", &rig.repo);
    let barred = waits("look at four", &sub);
    let private = c.run(
        "write later",
        json!({
            "provider":"codex", "mode":"write", "verify":format!("test api_key={secret}")
        }),
    );
    c.until(|n| n["params"]["id"] == *private && !n["params"]["resume_at"].is_null());
    killed(c);

    let read = |id: &str, name: &str| fs::read_to_string(runs.join(id).join(name)).unwrap();
    let load = |id: &str, name: &str| -> Value { serde_json::from_str(&read(id, name)).unwrap() };
    for file in ["request.json", "run.json"] {
        assert!(!read(&private, file).contains(&secret));
    }
    fs::remove_file(runs.join(&gone).join("request.json")).unwrap();
    // The parser's own words would quote the task, which this file keeps as it was given.
    let mut kept = load(&broken, "request.json");
    kept["request"] = kept["request"]["task"].take();
    assert!(kept.to_string().contains(&secret));
    fs::write(runs.join(&broken).join("request.json"), kept.to_string()).unwrap();
    // As after the clock was set back.
    let mut run = load(&late, "run.json");
    run["resume_at"] = json!(run["resume_at"].as_u64().unwrap() + 86400);
    fs::write(runs.join(&late).join("run.json"), run.to_string()).unwrap();
    let mut run = load(&invalid, "run.json");
    run["resume_at"] = json!(i64::MIN);
    fs::write(runs.join(&invalid).join("run.json"), run.to_string()).unwrap();
    // The parser quotes the offending line. Even unlabelled text must stay out of the record.
    let line = format!(
        "x = private-project-text api_key=\u{1b}[31m{secret} api\u{200b}_key={secret} https://me:{}@db {}",
        secret.repeat(25),
        "more ".repeat(200)
    );
    fs::write(sub.join(".oms.toml"), line).unwrap();
    // The plan is free again, so whatever is started anew calls the model.
    fs::remove_file(rig.home.join("codex.limits")).unwrap();
    rig.age("codex", 901);

    let waited = "the last saved record says it waited for its plan to reset";
    let causes = [
        (
            &gone,
            "its kept request could not be read (No such file or directory (os error 2)), so it \
             was not started again; a worker may have started since that record",
        ),
        (
            &broken,
            "its kept request could not be parsed (Data error at line 1, column ",
        ),
        (
            &late,
            "that is after the 24 h that OMS waits for a reset, so it was not started again",
        ),
        (&invalid, "the saved reset time is invalid"),
        (&barred, "it could not be started again: invalid_request: "),
        (&private, "the saved verify command was redacted"),
    ];
    let mut next = String::new();
    // The core that recovers them, and one that finds them settled.
    for _ in 0..2 {
        let mut c = rig.serve();
        eventually("they are settled", || {
            // Before it tries, recovery saves that it did not record how that went.
            let open = |r: &Value| r["error"].to_string().contains("did not record");
            listed(&mut c)
                .iter()
                .all(|r| r["status"] != "orphaned" && !open(r))
        });
        for (id, cause) in causes {
            let run = load(id, "run.json");
            assert_eq!(
                (&run["status"], kind(&run), &run["resume_at"]),
                (&json!("interrupted"), "interrupted", &Value::Null),
                "{run}"
            );
            let why = run["error"]["message"].as_str().unwrap();
            assert!(why.starts_with(&format!("{waited}; {cause}")), "{why}");
            assert!(!why.contains("look at") && !why.contains("abcd"), "{why}");
            assert!(why.len() < 640 && !why.contains('\n'), "{why}");
            assert!(!run["route"].to_string().contains("waits on"), "{run}");
            // Its log ends as its record does.
            let log = read(id, "events.jsonl");
            let end: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
            assert_eq!((&end["to"], &end["error"]), (&run["status"], &run["error"]));
        }
        let why = load(&barred, "run.json")["error"].to_string();
        assert!(why.contains("sub/.oms.toml: TOML parse error at line 1"));
        assert!(!why.contains("private-project-text"), "{why}");
        // The one with nothing in its way was started again, and only that one, once.
        let run = load(&plain, "run.json");
        let error = json!({"kind": "interrupted", "message": waited});
        assert_eq!(run["error"], error);
        let route = run["route"].to_string();
        next = route.split("for the reset as ").nth(1).expect(&route)[..17].to_string();
        assert_eq!(c.wait(&next)["status"], "succeeded");
        assert_eq!((listed(&mut c).len(), rig.model_calls().len()), (8, 1));
        killed(c);
    }
    // The command that lists them gives each its line.
    let out = String::from_utf8(rig.cli(&["agents"]).stdout).unwrap();
    assert_eq!(out.lines().count(), 8, "{out}");
    let row = |id: &str| out.lines().find(|l| l.starts_with(id)).unwrap();
    for (id, cause) in causes {
        assert!(row(id).contains(cause), "{out}");
    }
    assert!(row(&next).contains("succeeded"), "{out}");
}

#[test]
fn a_recovery_that_dies_while_it_starts_a_run_again_leaves_open_whether_it_did() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let (id, dir) = waiting(&rig, &mut c);
    killed(c);
    // Before it can start anything the next core asks for the plan, and gets no answer.
    rig.age("codex", 901);
    rig.put("hang.codex", "");
    let mut c = rig.serve_raw();
    c.send(
        "initialize",
        json!({"protocol_version": oms_core::PROTOCOL_VERSION}),
    );
    eventually("it asks", || !rig.read("hung").is_empty());
    killed(c);
    fs::remove_file(rig.home.join("hang.codex")).unwrap();
    let saved = fs::read_to_string(dir.join("run.json")).unwrap();
    // Nobody knows, so the core after that starts nothing either and says no more.
    let runs = listed(&mut rig.serve());
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(
        (&runs[0]["id"], &runs[0]["status"], &runs[0]["resume_at"]),
        (&json!(id), &json!("interrupted"), &Value::Null)
    );
    assert_eq!(
        runs[0]["error"]["message"],
        "the last saved record says it waited for its plan to reset; recovery did not record \
         whether a replacement started"
    );
    assert_eq!(fs::read_to_string(dir.join("run.json")).unwrap(), saved);
    assert_eq!(rig.model_calls(), [""; 0]);
}

/// A run that waits seconds for the reset of its last plan, and its directory. Its first
/// worker left a transcript there, which is all that the next one needs to start.
fn resetting(rig: &Rig, c: &mut Client) -> (String, PathBuf) {
    let id = c.run("look FAKE=gatequota@claude", json!({}));
    eventually("the first worker is up", || rig.model_calls().len() == 1);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let soon = now.unwrap().as_secs() + 10;
    let limits = json!({"id": 3, "result": {"rateLimits": {
        "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": soon},
        "credits": {"hasCredits": false}}}});
    rig.put("codex.limits", &limits.to_string());
    let usage = json!({"type": "control_response", "response": {"request_id": "1", "response": {
        "rate_limits": {"limits": [
            {"kind": "weekly_all", "percent": 100, "resets_at": "2099-01-01T00:00:00Z"}]}}}});
    rig.put("claude.usage", &usage.to_string());
    rig.put("open", "");
    c.until(|n| n["params"]["id"] == *id && n["params"]["resume_at"] == soon);
    let dir = rig.home.join(".local/state/oms/runs").join(&id);
    assert!(dir.join("transcript.txt").is_file());
    (id, dir)
}

#[test]
fn a_run_that_goes_on_after_a_reset_nobody_could_save_is_not_started_again() {
    let rig = Rig::new();
    rig.config("order = [\"claude\", \"codex\"]\n");
    let mut c = rig.serve();
    let (id, dir) = resetting(&rig, &mut c);
    let Some(broken) = unwritable(&dir) else {
        return;
    };
    eventually("its plan has reset", || rig.model_calls().len() == 2);
    killed(c);
    drop(broken);
    // To the next core it still waits for that reset, with the request to start it from.
    let kept: Value = serde_json::from_slice(&fs::read(dir.join("run.json")).unwrap()).unwrap();
    assert!(kept["status"] == "waiting" && kept["resume_at"].is_u64());
    assert!(dir.join("request.json").is_file());
    let runs = listed(&mut rig.serve());
    assert_eq!(runs.len(), 1, "started twice: {runs:?}");
    assert_eq!(
        (&runs[0]["id"], &runs[0]["status"]),
        (&json!(id), &json!("interrupted"))
    );
    let why = runs[0]["error"]["message"].as_str().unwrap();
    assert!(why.contains("automatic restart was blocked"), "{why}");
    assert!(why.contains("a worker may have started"), "{why}");
    assert_eq!(rig.model_calls().len(), 2, "{:?}", rig.model_calls());
}

#[test]
fn a_run_whose_plan_reset_does_not_start_while_the_next_core_could_start_it_too() {
    let rig = Rig::new();
    rig.config("order = [\"claude\", \"codex\"]\n");
    let mut c = rig.serve();
    let (id, dir) = resetting(&rig, &mut c);
    let Some(broken) = unwritable(&dir) else {
        return;
    };
    let parent = ReadOnly::new(&[dir.parent().unwrap()]);
    let mut run = Value::Null;
    eventually("its wait is over", || {
        run = c.call("agent.get", json!({"id": id})).unwrap()["run"].take();
        !run["finished_at"].is_null()
    });
    assert_eq!(rig.model_calls().len(), 1, "{:?} {run}", rig.model_calls());
    assert_eq!(run["status"], "failed", "{run}");
    let why = run["error"]["message"].as_str().unwrap();
    for part in [
        "its plan has reset",
        "not started",
        "Permission denied",
        "the next OMS process may start it",
        &id,
    ] {
        assert!(why.contains(part), "{part}: {why}");
    }
    killed(c);
    drop((broken, parent));
    // As it said: the work is done once, by the next core.
    let mut c = rig.serve();
    let runs = listed(&mut c);
    assert_eq!(runs.len(), 2, "{runs:?}");
    assert_eq!(
        (&runs[1]["id"], &runs[1]["status"]),
        (&json!(id), &json!("interrupted"))
    );
    let next = c.wait(runs[0]["id"].as_str().unwrap());
    assert_eq!(next["status"], "succeeded", "{next}");
    assert_eq!(rig.model_calls().len(), 2, "{:?}", rig.model_calls());
}

#[test]
fn a_waiting_run_never_calls_an_instruction_queued_that_no_file_could_keep() {
    // Nothing is read-only to root.
    if rustix::process::geteuid().is_root() {
        return;
    }
    let rig = Rig::new();
    let mut c = rig.serve();
    let hour = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let limits = json!({"id": 3, "result": {"rateLimits": {
        "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": hour},
        "credits": {"hasCredits": false}}}});
    rig.put("codex.limits", &limits.to_string());
    let runs = rig.home.join(".local/state/oms/runs");
    let mut waits = |task: &str| {
        let id = c.run(task, json!({"provider": "codex"}));
        c.until(|n| n["params"]["id"] == *id && n["params"]["resume_at"] == hour);
        let dir = runs.join(&id);
        (id, dir.join("events.jsonl"), dir)
    };
    let (lost, lost_log, lost_dir) = waits("change what you like");
    let (full, full_log, full_dir) = waits("change the rest");
    let (mended, mended_log, mended_dir) = waits("change more");
    let (logged, _, logged_dir) = waits("change less");
    let (saved, saved_log, _) = waits("change nothing");
    let steer = |c: &mut Client, id: &str| {
        let told = json!({"id": id, "key": "k", "text": "only a.txt"});
        c.call("agent.steer", told)
    };
    // It says why, what the next core would do, and that this one has it all the same.
    let unkept = |c: &mut Client, id: &str| {
        let error = steer(c, id).unwrap_err();
        let why = error["message"].as_str().unwrap();
        for part in [
            id,
            "Permission denied",
            "will be in its prompt when it starts",
            "Automatic restart is blocked",
            "with the key k",
        ] {
            assert!(why.contains(part), "{part}: {why}");
        }
        let run = c.call("agent.get", json!({"id": id})).unwrap()["run"].take();
        let told = run["instructions"].as_array().unwrap();
        assert_eq!((told.len(), &told[0]["delivery"]), (1, &json!("queued")));
        assert_eq!(run["status"], "waiting", "{run}");
    };
    let queued = |c: &mut Client, id: &str, duplicate: bool| {
        let reply = steer(c, id).unwrap();
        assert_eq!(
            (&reply["delivery"], &reply["duplicate"], &reply["why"]),
            (&json!("queued"), &json!(duplicate), &Value::Null)
        );
    };
    let request = fs::read(lost_dir.join("request.json")).unwrap();
    let held = ReadOnly::new(&[&lost_dir, &lost_log]);
    // Asked again it is as little on disk, and still the one instruction.
    unkept(&mut c, &lost);
    unkept(&mut c, &lost);
    // A full log leaves an instruction out without an error.
    let line = json!({"seq": 9, "at": 0, "kind": "activity", "text": "x".repeat(256 * 1024)});
    let mut text = fs::read_to_string(&full_log).unwrap();
    text.push_str(&format!("{line}\n"));
    fs::write(&full_log, text).unwrap();
    fs::write(full_dir.join("events.truncated"), "").unwrap();
    let held_full = ReadOnly::new(&[&full_dir]);
    unkept(&mut c, &full);
    // Once its files can be written again, asking again puts it there.
    let held_mended = ReadOnly::new(&[&mended_dir, &mended_log]);
    unkept(&mut c, &mended);
    drop(held_mended);
    queued(&mut c, &mended, true);
    // One of the two files is enough: the next core looks in both.
    let held_logged = ReadOnly::new(&[&logged_dir]);
    queued(&mut c, &logged, false);
    let held_saved = ReadOnly::new(&[&saved_log]);
    queued(&mut c, &saved, false);
    c.child.kill().unwrap();
    c.child.wait().unwrap();
    drop((held, held_full, held_logged, held_saved));
    let told = |id: &str, name: &str| {
        let text = fs::read_to_string(runs.join(id).join(name)).unwrap();
        text.matches("\"key\"").count()
    };
    let files = ["run.json", "events.jsonl"];
    for (id, kept) in [(&lost, [0, 0]), (&full, [0, 0]), (&mended, [1, 1])] {
        assert_eq!(files.map(|name| told(id, name)), kept, "{id}");
    }
    assert_eq!(files.map(|name| told(&logged, name)), [0, 1]);
    assert_eq!(files.map(|name| told(&saved, name)), [1, 0]);
    // The request that is started again is the one the user made.
    assert_eq!(fs::read(lost_dir.join("request.json")).unwrap(), request);

    let mut c = rig.serve();
    let mut route = |id: &str| {
        let mut run = Value::Null;
        crate::rig::eventually("it is settled", || {
            run = c.call("agent.get", json!({"id": id})).unwrap()["run"].take();
            run["status"] != "orphaned"
        });
        assert_eq!(run["status"], "interrupted", "{run}");
        (run["route"].to_string(), run["error"].to_string())
    };
    for id in [&logged, &saved] {
        let (route, error) = route(id);
        assert!(!route.contains("waits on"), "{route}");
        assert!(error.contains("not started again without them"), "{error}");
    }
    // A storage hold prevents a restart even after the instruction files are repaired.
    for id in [&lost, &full, &mended] {
        let (route, error) = route(id);
        assert!(!route.contains("waits on"), "{route}");
        assert!(error.contains("automatic restart was blocked"), "{error}");
    }
    assert_eq!(rig.model_calls(), [""; 0]);
}

#[test]
fn a_reading_that_stands_in_routes_only_where_credits_cannot_take_over() {
    let rig = Rig::new();
    let status = |id: &str| {
        let all = rig.json(&["status", "--json"])["providers"].clone();
        let all = all.as_array().unwrap().iter();
        all.into_iter().find(|p| p["id"] == id).unwrap().clone()
    };
    let routes = |id: &str| {
        let named = rig.cli(&["run", "--dry-run", "--provider", id, "u"]);
        let plan = rig.json(&["run", "--dry-run", "--json", "u"]);
        // Unnamed, one that does not route is passed over.
        let listed = plan["choices"].as_array().unwrap().iter();
        let listed = listed.into_iter().any(|c| c["provider"] == id);
        let ok = named.status.success();
        let blocked = String::from_utf8_lossy(&named.stderr).contains("billing_blocked");
        assert!(ok || blocked && !listed, "{named:?} {plan}");
        ok
    };
    let flag = |name: &str, on: bool| match on {
        true => rig.put(name, ""),
        false => fs::remove_file(rig.home.join(name)).unwrap_or_default(),
    };
    // Codex: only with credits known off. Its guard keeps billing unknown otherwise.
    let failed =
        r#"{"id":3,"error":{"code":-32603,"message":"failed to fetch codex rate limits"}}"#;
    for (credits, ok, billing) in [
        (r#","credits":{"hasCredits":true}"#, false, "unknown"),
        ("", false, "unknown"),
        (r#","credits":{"hasCredits":false}"#, true, "subscription"),
    ] {
        let limits = format!(
            r#"{{"id":3,"result":{{"rateLimits":{{"primary":{{"usedPercent":50,"resetsAt":4102444800}}{credits}}}}}}}"#
        );
        rig.put("codex.limits", &limits);
        assert!(routes("codex"), "{limits}");
        rig.put("codex.limits", failed);
        let codex = status("codex");
        assert_eq!(
            (&codex["quota"]["kept"], &codex["billing"]),
            (&json!(true), &json!(billing)),
            "{limits}"
        );
        assert_eq!(routes("codex"), ok, "{limits}");
    }
    // Claude without a word on extra usage: shown, not routed.
    rig.put(
        "claude.usage",
        r#"{"type":"control_response","response":{"request_id":"1","response":{"rate_limits":{"limits":[{"kind":"weekly_all","percent":20,"resets_at":"2099-01-01T00:00:00Z"}]}}}}"#,
    );
    assert!(routes("claude"));
    flag("claude.unread", true);
    assert_eq!(status("claude")["quota"]["kept"], true);
    assert!(!routes("claude"));
    // Logged out meanwhile: a new reading, nothing kept.
    rig.put("claude.auth", r#"{"loggedIn":false}"#);
    let claude = status("claude");
    assert_eq!(
        (&claude["auth"], &claude["quota"]),
        (&json!("required"), &Value::Null),
        "{claude}"
    );
    assert!(
        !claude["notes"].to_string().contains("ago stands"),
        "{claude}"
    );
    // Kiro never says whether credits pay: up to 80% used it routes.
    let kiro = |used: u32| {
        format!(
            r#"{{"type":"runFinished","data":{{"status":"success","finalText":"Estimated Usage | resets on 2099-01-01 | KIRO PRO\nCredits ({used}.00 of 100 covered in plan), {used}.0%"}}}}"#
        )
    };
    for (used, ok) in [(50, true), (90, false)] {
        flag("kiro.unread", false);
        rig.put("kiro.usage", &kiro(used));
        assert!(routes("kiro"), "{used}");
        flag("kiro.unread", true);
        let kept = status("kiro");
        assert_eq!(
            (&kept["quota"]["kept"], &kept["billing"]),
            (&json!(true), &json!("subscription")),
            "{kept}"
        );
        assert_eq!(routes("kiro"), ok, "{used}");
    }
}

#[test]
fn metered_and_unknown_billing_are_never_used_by_default() {
    let rig = Rig::new();
    rig.put(
        "codex.account",
        r#"{"id":2,"result":{"account":{"type":"apiKey"}}}"#,
    );
    rig.put(
        "claude.auth",
        r#"{"loggedIn":true,"authMethod":"oddity","apiProvider":"firstParty"}"#,
    );
    let mut c = rig.serve();
    assert_eq!(c.finish("x", json!({}))["provider"], "agy");
    for provider in ["codex", "claude"] {
        let error = c.try_run("x", json!({"provider": provider})).unwrap_err();
        assert_eq!(error["data"]["kind"], "billing_blocked", "{provider}");
    }
    assert_eq!(rig.model_calls().len(), 1);

    // A listed AGY model and a success envelope do not establish a plan
    // when the binding bucket cannot be read. No earlier snapshot here.
    let fresh = Rig::new();
    fresh.put(
        "agy.usage",
        &json!({"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[
            {"id":"gemini-weekly","remaining_fraction":1.0},
            {"id":"gemini-5h","remaining_fraction":null}
        ]}]}}})
        .to_string(),
    );
    let mut client = fresh.serve();
    let refused = client.try_run("x", json!({"provider":"agy"})).unwrap_err();
    assert_eq!(refused["data"]["kind"], "billing_blocked", "{refused}");
    assert!(fresh.model_calls().is_empty());
}

#[test]
fn api_keys_in_the_environment_do_not_reach_workers() {
    let mut rig = Rig::new();
    for key in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
        "ANTHROPIC_BASE_URL",
        "UNRELATED",
    ] {
        rig.env.push((key.into(), "do-not-use".into()));
    }
    rig.env.push(("LANG".into(), "C.UTF-8".into()));
    let mut c = rig.serve();
    for provider in ["codex", "claude", "agy"] {
        c.finish("x", json!({"provider": provider}));
        let env = rig.read(&format!("env.{provider}"));
        assert!(!env.contains("do-not-use"), "{env}");
        assert!(env.contains("LANG=C.UTF-8") && env.contains("OMS_DEPTH=1"));
    }
}

#[test]
fn only_recent_judged_work_breaks_an_otherwise_equal_route() {
    let rig = Rig::new();
    rig.config("order = [\"codex\", \"claude\"]\n");
    let plan = || rig.json(&["run", "--dry-run", "compare"])["choices"].take();
    let initial = plan();
    assert_eq!(initial[0]["provider"], "codex", "{initial}");
    assert_eq!(initial[1]["provider"], "claude", "{initial}");
    let now = oms_core::now();
    let populate = |n: usize, action: &str, status: &str, at: i64, version: bool| {
        let mut ledger = String::new();
        for (i, choice) in initial.as_array().unwrap().iter().enumerate() {
            let model = if version {
                choice["model"]["id"].clone()
            } else {
                json!("earlier-model")
            };
            for k in 0..n {
                let id = format!("r{i}x{k}");
                let row = json!({"row":"run","id":id,"provider":choice["provider"],"login":choice["provider"],"model":model,
                    "action":action,"mode":"read_only","status":status,"created":at-5,"started":at-3,"finished":at,
                    "fallbacks":0,"patch":false,"input_tokens":0,"output_tokens":0});
                let verdict = if i == 0 { "rejected" } else { "accepted" };
                let rated = json!({"row":"verdict","id":id,"verdict":verdict,"at":at});
                // Recovery can log a run twice, not create another sample.
                ledger.push_str(&format!("{row}\n{rated}\n{row}\n"));
            }
        }
        rig.put(".local/state/oms/usage/runs.jsonl", &ledger);
        plan()[0]["provider"].clone()
    };
    assert_eq!(populate(7, "ask", "succeeded", now, true), "codex");
    assert_eq!(populate(8, "review", "succeeded", now, true), "codex");
    assert_eq!(populate(8, "ask", "cancelled", now, true), "codex");
    assert_eq!(populate(8, "ask", "failed", now, true), "codex");
    assert_eq!(
        populate(8, "ask", "succeeded", now - 60 * 86400, true),
        "codex"
    );
    assert_eq!(populate(8, "ask", "succeeded", now, false), "codex");
    assert_eq!(populate(8, "ask", "succeeded", now, true), "claude");
    assert!(plan()[0]["reasons"].to_string().contains("8/8"));
    // Without requirements, history does not cross a soft vendor preference.
    let preview = rig
        .serve()
        .call(
            "route.resolve",
            json!({"action":"ask","task":"compare", "main_provider":"anthropic", "cwd":rig.repo}),
        )
        .unwrap();
    assert_eq!(preview["choices"][0]["provider"], "codex", "{preview}");
    let named = rig.json(&["run", "--dry-run", "--provider", "codex", "compare"]);
    assert_eq!(named["choices"][0]["provider"], "codex");
    assert!(rig.model_calls().is_empty());

    // AGY's catalog strips the effort from its served slug. A different
    // version or an ambiguous family alias still isn't the same model.
    let ledger = ".local/state/oms/usage/runs.jsonl";
    let original = rig.read(ledger);
    // A later correction supersedes the archived sample even if its new
    // completion time puts it outside the window. Seven verdicts cannot rank.
    let archive = format!("{ledger}.1");
    rig.put(&archive, &original);
    let mut correction: Value = original
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|r| r["row"] == "run" && r["id"] == "r1x7")
        .unwrap();
    for field in ["created", "started", "finished"] {
        correction[field] = json!(correction[field].as_i64().unwrap() - 60 * 86400);
    }
    rig.put(ledger, &format!("{correction}\n"));
    assert_eq!(
        plan()[0]["provider"],
        "codex",
        "expired correction must retire the eighth verdict"
    );
    let summary = rig
        .serve()
        .call("usage.summary", json!({"by":"provider"}))
        .unwrap();
    let groups = summary["summary"]["groups"].as_array().unwrap();
    assert_eq!(
        groups
            .iter()
            .map(|g| g["runs"].as_u64().unwrap())
            .sum::<u64>(),
        15
    );
    rig.put(&archive, "");
    // With comparable category evidence the real route may cross vendor preference.
    let category = original.replace(
        "\"row\":\"run\"",
        "\"row\":\"run\",\"task_kind\":\"analysis\"",
    );
    rig.put(ledger, &category);
    let preview =
        |kind: &str| {
            rig.serve().call("route.resolve", json!({
        "action":"ask", "task":"compare", "cwd":rig.repo, "main_provider":"anthropic",
        "requirements":{"task_kind":kind}, "details":true
    })).unwrap()
        };
    assert_eq!(preview("other")["choices"][0]["provider"], "codex");
    // Equal plans: one that takes several times as long comes second, and one a little
    // slower does not.
    let samples = |secs: i64, kind: Option<&str>| {
        let mut all = String::new();
        for line in original.lines() {
            let mut row: Value = serde_json::from_str(line).unwrap();
            if row["verdict"] == "rejected" {
                row["verdict"] = json!("accepted");
            }
            if row["row"] == "run" && row["provider"] == "codex" {
                // The wait for a place, which says nothing of the plan, and as Codex
                // reports now: not which model served it.
                row["created"] = json!(now - secs - 60);
                row["started"] = json!(now - secs);
                if kind.is_none() {
                    row["unconfirmed_selection"] = row["model"].take();
                }
            }
            if row["row"] == "run" && kind.is_some() {
                row["task_kind"] = json!(kind);
            }
            all.push_str(&format!("{row}\n"));
        }
        all
    };
    let slower = |secs| samples(secs, None);
    rig.put(ledger, &slower(5));
    assert_eq!(plan()[0]["provider"], "codex");
    rig.put(ledger, &slower(15));
    let quick = plan();
    assert_eq!(quick[0]["provider"], "claude", "{quick}");
    let why = quick[1]["reasons"].to_string();
    assert!(
        why.contains("usually 15s") && why.contains("against 3s"),
        "{why}"
    );
    // When a task kind is requested, only exact comparable evidence drives speed.
    let typed_speed = |kind: &str, secs| samples(secs, Some(kind));
    // One warm controller must not retain evidence across requests or kinds.
    let mut server = rig.serve();
    let mut resolve_kind = |kind: &str, profile: Option<&str>, scope: Option<&str>| {
        let mut req = json!({
            "action":"ask", "task":"compare", "cwd":rig.repo,
            "requirements":{"task_kind":kind}, "details":true
        });
        if let Some(p) = profile {
            req["profile"] = json!(p);
        }
        let plan = server.call("route.resolve", req).unwrap();
        let first = plan["routes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["rank"] == 1)
            .unwrap();
        assert_eq!(plan["choices"][0]["provider"], first["provider"]);
        assert_eq!(plan["choices"][0]["model"]["id"], first["model"]);
        if let Some(scope) = scope {
            assert_eq!(first["evidence_28d"]["scope"], scope, "{kind} {first}");
        } else {
            // Deep selected a different model. Its sibling's history must not follow it.
            assert_ne!(first["model"], initial[0]["model"]["id"]);
            assert!(first["evidence_28d"].is_null(), "{first}");
        }
        plan
    };
    // Unrelated slow history does not demote peers for a different task kind,
    // whether the requested kind has no history or exact comparable peers.
    let cost = || {
        let plan = rig.json(&["run", "--dry-run", "--task-kind", "analysis", "compare"]);
        plan["choices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["provider"] == "codex")
            .unwrap()["reasons"]
            .to_string()
    };
    let unrelated_slow = typed_speed("documentation", 15);
    rig.put(ledger, &unrelated_slow);
    assert!(cost().contains("28d: no samples"));
    let no_exact = resolve_kind("analysis", None, Some("action_mode"));
    assert_eq!(no_exact["choices"][0]["provider"], "codex", "{no_exact}");
    assert!(!no_exact["choices"].to_string().contains("speed:"));
    let mut mixed = typed_speed("analysis", 3);
    for k in 0..9 {
        let id = format!("extra{k}");
        let row = json!({"row":"run","id":id,"provider":"codex","login":"codex",
            "model":initial[0]["model"]["id"],"action":"ask","mode":"read_only",
            "task_kind":"documentation","status":"succeeded",
            "created":now - 90,"started":now - 30,"finished":now,
            "fallbacks":0,"patch":false,"input_tokens":0,"output_tokens":0});
        let rated = json!({"row":"verdict","id":id,"verdict":"accepted","at":now});
        mixed.push_str(&format!("{row}\n{rated}\n"));
    }
    rig.put(ledger, &mixed);
    let insulated = resolve_kind("analysis", None, Some("exact"));
    assert_eq!(insulated["choices"][0]["provider"], "codex", "{insulated}");
    assert!(!insulated["choices"].to_string().contains("speed:"));
    // Costs include rejected work, not just the seven accepted results. Neither
    // replays nor a different category can inflate the numerator or sample size.
    let priced = mixed
        .lines()
        .map(|line| {
            let mut row: Value = serde_json::from_str(line).unwrap();
            if row["task_kind"] == "analysis" {
                row["selected_effort"] = json!("medium");
                row["input_tokens"] = json!(if row["id"] == "r0x0" { 900 } else { 100 });
                row["cached_tokens"] = json!(60);
                row["cache_write_tokens"] = json!(10);
                row["output_tokens"] = json!(20);
            } else if row["id"] == "r0x0" && row["row"] == "verdict" {
                row["verdict"] = json!("rejected");
            }
            format!("{row}\n")
        })
        .collect::<String>();
    rig.put(ledger, &priced);
    let text = cost();
    assert!(
        text.contains("28d: n=8") && text.contains("median wall 63s"),
        "{text}"
    );
    assert!(
        text.contains("7/8 accepted; worker totals 1600 in (480 read, 80 write), 160 out"),
        "{text}"
    );
    assert!(
        text.contains("per acceptance (rounded up) 229 in, 23 out"),
        "{text}"
    );
    assert!(text.contains("selected medium: 7/8 accepted"), "{text}");
    let old: Value = serde_json::from_str(
        priced
            .lines()
            .find(|s| s.contains("r0x0") && s.contains("input_tokens"))
            .unwrap(),
    )
    .unwrap();
    let mut changed = old.clone();
    changed["selected_effort"] = json!("high");
    rig.put(ledger, &format!("{priced}{changed}\n"));
    assert!(!cost().contains("selected medium:"));
    for (field, value) in [
        ("input_incomplete", json!(true)),
        ("output_incomplete", json!(true)),
        ("fallbacks", json!(1)),
        ("continues", json!("previous")),
        ("input_tokens", json!(u64::MAX)),
        ("input_tokens", json!(0)),
    ] {
        let mut row = old.clone();
        row[field] = value;
        rig.put(ledger, &format!("{priced}{row}\n"));
        assert!(!cost().contains("worker totals"), "{field}");
    }
    rig.put(
        ledger,
        &priced.replace("\"cached_tokens\":60", "\"cached_tokens\":null"),
    );
    assert!(cost().contains("worker totals 1600 in (unknown read, 80 write), 160 out"));
    // Related (non-exact) samples also do not demote by speed.
    rig.put(ledger, &typed_speed("debugging", 15));
    let related_speed = resolve_kind("bug-fix", None, Some("related"));
    assert_eq!(
        related_speed["choices"][0]["provider"], "codex",
        "{related_speed}"
    );
    assert!(!related_speed["choices"].to_string().contains("speed:"));
    // Exact comparable evidence does demote the slower peer, except on deep profile.
    rig.put(ledger, &typed_speed("analysis", 15));
    let exact_speed = resolve_kind("analysis", None, Some("exact"));
    assert_eq!(
        exact_speed["choices"][0]["provider"], "claude",
        "{exact_speed}"
    );
    let why = exact_speed["choices"][1]["reasons"].to_string();
    assert!(
        why.contains("usually 15s for analysis") && why.contains("against 3s"),
        "{why}"
    );
    let deep_speed = resolve_kind("analysis", Some("deep"), None);
    drop(server);
    assert_eq!(
        deep_speed["choices"][0]["provider"], "codex",
        "{deep_speed}"
    );
    assert!(!deep_speed["choices"].to_string().contains("speed:"));
    // What is left counts among those that are not slow, whoever came first.
    let agy = slower(15).replace("\"codex\"", "\"agy\"");
    let agy = agy.replace(
        &initial[0]["model"]["id"].to_string(),
        "\"gemini-9-neon-medium\"",
    );
    rig.put(ledger, &agy);
    rig.config("order = [\"agy\", \"codex\", \"claude\"]\n");
    let limits = |used: i64| {
        format!(
            r#"{{"id":3,"result":{{"rateLimits":{{"primary":{{"usedPercent":{used},"windowDurationMins":10080,"resetsAt":4102444800}},"credits":{{"hasCredits":false}}}}}}}}"#
        )
    };
    rig.put("codex.limits", &limits(65));
    let three = plan();
    let order: Vec<_> = (0..3).map(|i| three[i]["provider"].clone()).collect();
    assert_eq!(json!(order), json!(["claude", "codex", "agy"]), "{three}");
    // A free second place on the quick, roomier account beats a first place
    // elsewhere. Once both are full, use the next quick plan before the slow one.
    let slots = Rig::new();
    slots.config("order = [\"agy\", \"codex\", \"claude\"]\n[limits]\nmax_provider_workers = 2\nmax_parallel_workers = 4\n");
    slots.put(ledger, &agy);
    slots.put("codex.limits", &limits(65));
    let mut a = slots.serve();
    let mut b = slots.serve();
    let mut jobs = Vec::new();
    for i in 0..5 {
        let id = if i == 0 {
            a.run("FAKE=gate named", json!({"provider":"claude"}))
        } else {
            b.run(&format!("FAKE=gate part{i}"), json!({}))
        };
        jobs.push(id);
        eventually("a peer has a place", || slots.model_calls().len() == i + 1);
    }
    slots.put("open", "");
    assert_eq!(a.wait(&jobs[0])["provider"], "claude");
    for (id, expected) in jobs[1..].iter().zip(["claude", "codex", "codex", "agy"]) {
        let run = b.wait(id);
        assert_eq!(run["provider"], expected, "{}", run["route"]);
        assert_eq!(run["attempts"], json!([]));
        assert_eq!(run["status"], "succeeded");
    }
    drop((a, b));
    fs::remove_file(rig.home.join("codex.limits")).unwrap();
    rig.json(&["status", "--json"]);
    rig.config("order = [\"codex\", \"claude\"]\n");
    // A few good results of one plan do not end its tie with one that has none.
    let one: String = slower(5)
        .lines()
        .filter(|l| l.contains("\"r1x"))
        .map(|l| format!("{l}\n"))
        .collect();
    rig.put(ledger, &one);
    let ask = json!({"action":"ask", "task":"compare", "cwd":rig.repo, "details":true});
    let tie = rig.serve().call("route.resolve", ask).unwrap();
    assert_eq!(tie["parallel_peers"], json!(["codex", "claude"]), "{tie}");
    rig.put(ledger, &category);
    let matched = preview("analysis");
    assert_eq!(matched["choices"][0]["provider"], "claude", "{matched}");
    // A third, unjudged login must neither erase the comparison nor be scored as a failure.
    rig.config("order = [\"codex\", \"agy\", \"claude\"]\n");
    let expanded = preview("analysis");
    let order: Vec<_> = expanded["choices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["provider"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["claude", "agy", "codex"]);
    assert!(
        !expanded["choices"][1]["reasons"]
            .to_string()
            .contains("accepted")
    );
    rig.config("order = [\"codex\", \"claude\"]\n");
    assert!(
        matched["choices"][0]["reasons"]
            .to_string()
            .contains("28d analysis: 8/8")
    );
    rig.put(ledger, &category.replace("analysis", "debugging"));
    let related = preview("bug-fix");
    assert_eq!(related["choices"][0]["provider"], "claude");
    assert!(
        related["choices"][0]["reasons"]
            .to_string()
            .contains("28d related tasks: 8/8")
    );
    assert_eq!(preview("documentation")["choices"][0]["provider"], "codex");
    rig.put(ledger, &category);
    assert!(rig.model_calls().is_empty());
    let actual = rig.serve().finish(
        "compare",
        json!({"main_provider":"anthropic","requirements":{"task_kind":"analysis"}}),
    );
    assert_eq!(actual["provider"], "claude", "{actual}");
    assert_eq!(rig.model_calls().len(), 1);
    rig.config("order = [\"codex\", \"claude\"]\n[routing]\nhistory = false\n");
    assert_eq!(preview("analysis")["choices"][0]["provider"], "codex");
    let agy = Rig::new();
    agy.config("order = [\"codex\", \"agy\"]\n");
    agy.program("bin/agy", r#"#!/bin/sh
case $1 in
  models) printf 'gemini-9-neon-medium\tNeon\nclaude-sonnet-5-5-medium\tSonnet\n' ;;
  usage) echo '{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"id":"gemini-weekly","remaining_fraction":0,"reset_time":"2099-01-01T00:00:00Z"}]},{"buckets":[{"id":"3p-weekly","remaining_fraction":0.8,"reset_time":"2099-01-01T00:00:00Z"}]}]}}}' ;;
  *) exit 1 ;;
esac
"#);
    let catalog = agy.cli(&["models", "agy"]);
    let shown = String::from_utf8(catalog.stdout).unwrap();
    assert!(shown.contains("google, AGY quota: gemini"), "{shown}");
    assert!(shown.contains("anthropic, AGY quota: 3p"), "{shown}");
    assert!(agy.model_calls().is_empty());
    let routed = |served: &str| {
        let rows = original
            .replace(
                &initial[1]["model"]["id"].to_string(),
                &json!(served).to_string(),
            )
            .replace("\"claude\"", "\"agy\"");
        agy.put(ledger, &rows);
        let mut plan = agy.json(&["run", "--dry-run", "compare"]);
        assert_eq!(plan["choices"].as_array().unwrap().len(), 2, "{plan}");
        plan["choices"].take()
    };
    let exact = routed("claude-sonnet-5-5");
    assert_eq!(exact[0]["provider"], "agy", "{exact}");
    assert_eq!(routed("claude-sonnet-5-4-medium")[0]["provider"], "codex");
    assert_eq!(routed("sonnet")[0]["provider"], "codex");
    for served in ["claude-sonnet-5-5-medium", "claude-sonnet-5.5-20261101"] {
        let choices = routed(served);
        assert_eq!(choices[0]["provider"], "agy", "{served}");
        assert!(choices[0]["reasons"].to_string().contains("8/8"));
    }
}

#[test]
fn cheap_failures_cannot_lower_the_reservation_for_comparable_successes() {
    let rig = Rig::new();
    rig.config("[limits.request]\ntokens = 50\n");
    let plan = rig.json(&["run", "--dry-run", "--provider", "codex", "compare"]);
    let now = oms_core::now();
    let mut history = String::new();
    for i in 0..17 {
        let row = json!({"row":"run","id":format!("r{i}"),"provider":"codex","login":"codex",
            "model":plan["choices"][0]["model"]["id"],"action":"ask","mode":"read_only",
            "task_kind":"analysis", "status":if i < 9 { "failed" } else { "succeeded" },
            "created":now-3,"started":now-2,"finished":now,"fallbacks":0,"patch":false,
            "input_tokens":if i < 9 { 1 } else { 180 }, "output_tokens":20});
        history.push_str(&format!("{row}\n"));
    }
    rig.put(".local/state/oms/usage/runs.jsonl", &history);
    let mut c = rig.serve();
    let ask = |kind: &str| json!({"request_root":"b".repeat(32),"provider":"codex", "requirements":{"task_kind":kind}});
    let denied = c.finish("compare", ask("analysis"));
    assert_eq!(denied["error"]["kind"], "limit_reached", "{denied}");
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Estimated for this start: 200 tokens")
    );
    assert!(rig.model_calls().is_empty());
    assert_eq!(
        c.finish("different", ask("documentation"))["status"],
        "succeeded"
    );
}

#[test]
fn fallback_follows_provider_trouble_only() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let run = c.finish("FAKE=quota@codex", json!({}));
    assert_eq!(
        (&run["provider"], &run["status"]),
        (&json!("claude"), &json!("succeeded"))
    );
    assert_eq!(run["attempts"][0]["error"]["kind"], "quota_exhausted");
    let shown = rig.cli(&["result", run["id"].as_str().unwrap()]);
    let shown = String::from_utf8_lossy(&shown.stdout);
    assert!(shown.contains("\nnot used: codex"), "{shown}");
    // The first attempt's leftovers do not describe the second.
    assert_eq!(run["provider_session"], "s-claude");

    let run = c.finish("x FAKE=quota@codex", json!({"provider": "codex"}));
    assert_eq!(
        (kind(&run), &run["attempts"]),
        ("quota_exhausted", &json!([]))
    );
    let run = c.finish("FAKE=crash@codex", json!({}));
    assert_eq!(
        (kind(&run), &run["provider"]),
        ("provider_crashed", &json!("codex"))
    );
    let run = c.finish("FAKE=editquota@codex", json!({"mode": "write"}));
    assert_eq!(
        (kind(&run), &run["provider"]),
        ("quota_exhausted", &json!("codex"))
    );
    assert_eq!(run["changed_files"], json!(["M\ta.txt"]));

    // Where the reset is known it waits for that, as one refused before it starts does.
    let calls = rig.model_calls().len();
    let id = c.run("y FAKE=gatequota@codex", json!({"provider": "codex"}));
    eventually("codex works", || rig.model_calls().len() == calls + 1);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let soon = now.unwrap().as_secs() + 10;
    let limits = json!({"id": 3, "result": {"rateLimits": {
        "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": soon},
        "credits": {"hasCredits": false}}}});
    rig.put("codex.limits", &limits.to_string());
    rig.put("open", "");
    c.until(|n| n["params"]["id"] == *id && n["params"]["resume_at"] == soon);
    // The second worker meets a limit whose reset is not known.
    let run = c.wait(&id);
    assert_eq!(rig.model_calls().len(), calls + 2);
    assert_eq!(
        (kind(&run), &run["provider"]),
        ("quota_exhausted", &json!("codex"))
    );
    let tried = run["attempts"].as_array().unwrap();
    assert_eq!(tried.len(), 1, "{run}");
    assert_eq!(tried[0]["error"]["kind"], "quota_exhausted");

    // So does a follow-up that has changed nothing, whether it holds what the run before
    // it did or that left nothing. The conversation is free for a core that takes over.
    fs::remove_file(rig.home.join("codex.limits")).unwrap();
    let write = json!({"provider": "codex", "action": "delegate", "mode": "write"});
    let before = ["z FAKE=edit", "z FAKE=ok"].map(|task| c.finish(task, write.clone()));
    fs::remove_file(rig.home.join("open")).unwrap();
    let calls = rig.model_calls().len();
    let ids = before.map(|run| c.run("FAKE=gatequota", json!({"continue_run": run["id"]})));
    eventually("both work", || rig.model_calls().len() == calls + 2);
    let later = json!({"id": 3, "result": {"rateLimits": {
        "primary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": soon + 3600},
        "credits": {"hasCredits": false}}}});
    rig.put("codex.limits", &later.to_string());
    rig.put("open", "");
    for id in ids {
        c.until(|n| n["params"]["id"] == *id && n["params"]["resume_at"] == soon + 3600);
        let waits = c.call("agent.get", json!({"id": id})).unwrap();
        for free in ["patch", "provider_session"] {
            assert_eq!(waits["run"][free], Value::Null, "{waits}");
        }
    }
}

#[test]
fn a_route_page_matches_the_full_preview_without_changing_its_ranking() {
    let rig = Rig::new();
    let models: Vec<_> = (0..270).map(|i| {
        let slug = format!("probe-{}{}", (b'a' + (i / 26) as u8) as char, (b'a' + (i % 26) as u8) as char);
        json!({"slug":slug,"visibility":"list","default_reasoning_level":"medium","supported_reasoning_levels":[{"effort":"medium"}]})
    }).collect();
    rig.put("codex.models", &json!({"models":models}).to_string());
    let mut c = rig.serve();
    let mut req =
        json!({"action":"ask","task":"look","provider":"codex","cwd":rig.repo,"details":true});
    let all = c.call("route.resolve", req.clone()).unwrap();
    assert_eq!(all["total"], 270);
    let rows = all["routes"].as_array().unwrap();
    assert_eq!(rows.len(), 256);
    for offset in [0usize, 16, 239, 250, 256, 300] {
        req["offset"] = json!(offset);
        let page = c.call("route.resolve", req.clone()).unwrap();
        assert_eq!(page["candidates"], all["candidates"]);
        assert_eq!(page["total"], all["total"]);
        assert_eq!(
            page["routes"],
            json!(&rows[offset.min(256)..(offset + 16).min(256)])
        );
        assert_eq!(page["truncated"], true);
        assert_eq!(
            page["next_offset"],
            json!((offset + 16 < 256).then_some(offset + 16))
        );
    }
    req["offset"] = json!(-1);
    assert!(c.call("route.resolve", req.clone()).is_err());
    req["offset"] = json!(0);
    req["details"] = json!(false);
    assert!(c.call("route.resolve", req).is_err());
    assert!(rig.model_calls().is_empty());
}

#[test]
fn a_pinned_preview_is_not_approval_to_start_after_conditions_change() {
    // Resolve while the original login and model still work. Both a cold
    // execution-time check and a refreshed catalog must refuse the old choice.
    for (file, contents, reason) in [
        (
            "codex.account",
            r#"{"id":2,"result":{"account":null}}"#,
            "auth_required",
        ),
        (
            "codex.limits",
            r#"{"id":3,"result":{"rateLimits":{"primary":{"usedPercent":100,"windowDurationMins":10080,"resetsAt":4102444800}}}}"#,
            "quota_exhausted",
        ),
        (
            "codex.models",
            r#"{"models":[{"slug":"gpt-9.1-sol","visibility":"list","supported_reasoning_levels":[{"effort":"low"}]}]}"#,
            "unsupported_model",
        ),
        (
            "repo/.oms.toml",
            "deny_providers = [\"codex\"]\n",
            "permission_denied",
        ),
    ] {
        let rig = Rig::new();
        let mut c = rig.serve();
        let mut request = json!({"action":"ask", "cwd":rig.repo, "task":"inspect", "details":true,
            "provider":"codex", "model":"gpt-9-sol"});
        let plan = c.call("route.resolve", request.clone()).unwrap();
        let token = plan["routes"][0]["route_id"].as_str().unwrap();
        request.as_object_mut().unwrap().remove("details");
        request["requirements"] = json!({"route_id":token});
        rig.put(file, contents);
        for refresh in [false, true] {
            if refresh {
                c.call("providers.list", json!({"refresh":true})).unwrap();
            }
            let failure = match c.call("agent.run", request.clone()) {
                Ok(start) => c.wait(start["run"]["id"].as_str().unwrap())["error"].take(),
                Err(error) => error["data"].clone(),
            };
            assert_eq!(
                failure["kind"], reason,
                "{file} refresh={refresh}: {failure}"
            );
            assert!(
                rig.model_calls().is_empty(),
                "{file}: no fallback or paid call"
            );
        }
    }
}

#[test]
fn a_new_project_denial_stops_the_fallback_chain() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let id = c.run("FAKE=gatequota@codex", json!({}));
    crate::rig::eventually("codex works", || rig.model_calls().len() == 1);
    // The plan admitted Claude and AGY. A policy change isn't provider trouble.
    rig.put("repo/.oms.toml", "deny_providers = [\"claude\"]\n");
    rig.put("open", "");
    let run = c.wait(&id);
    assert_eq!(kind(&run), "permission_denied", "{run}");
    assert_eq!(rig.model_calls().len(), 1);
}

#[test]
fn a_fallback_that_filled_up_meanwhile_is_passed_over() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let id = c.run("FAKE=gatequota@codex", json!({}));
    crate::rig::eventually("codex works", || rig.model_calls().len() == 1);
    let full = r#"{"type":"control_response","response":{"request_id":"1","response":{"rate_limits":{"limits":[{"kind":"weekly_all","percent":100,"resets_at":"2099-01-01T00:00:00Z"}]}}}}"#;
    rig.put("claude.usage", full);
    rig.put("open", "");
    let run = c.wait(&id);
    assert_eq!((&run["provider"], kind(&run)), (&json!("agy"), "none"));
    let tried: Vec<_> = (0..2).map(|i| &run["attempts"][i]["provider"]).collect();
    assert_eq!(tried, ["codex", "claude"]);
}

#[test]
fn pi_models_have_their_own_efforts_and_no_foreign_endpoint() {
    let rig = Rig::new();
    let models = rig.json(&["models", "pi"])[0]["models"].clone();
    assert_eq!(models.as_array().unwrap().len(), 1, "{models}");
    assert_eq!(models[0]["efforts"], json!(["low", "medium", "high"]));
    assert_eq!(models[0]["context_window"], 272000);
    let wanted = [
        "run",
        "--provider",
        "pi",
        "--model",
        "openai-codex/gpt-9-luna",
    ];
    let out = rig.cli(&[&wanted[..], &["--effort", "max", "x"]].concat());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unsupported_effort"));
    // `openai` takes keys and sign-ins at one address; a sign-in there may be billed per
    // token to an API organization, so neither is known to be a plan.
    rig.put(
        "pi.models",
        r#"{"id":"1","data":{"models":[{"provider":"openai","id":"gpt-9-sol","baseUrl":"https://api.openai.com/v1"}]}}"#,
    );
    for (kind, billing) in [("api_key", "metered"), ("oauth", "unknown")] {
        rig.put(
            "pi.openai",
            &format!(r#"{{"status":"ready","authType":"{kind}"}}"#),
        );
        let found = rig.json(&["models", "pi"])[0]["models"].clone();
        assert_eq!(found[0]["billing"], billing, "{kind}: {found}");
    }
    let pi = &rig.json(&["status"])["providers"][4];
    assert!(pi["notes"].to_string().contains("api.openai.com"), "{pi}");
    // A plan login sent elsewhere is shown, but as a login of unknown billing.
    rig.put(
        "pi.models",
        r#"{"id":"1","data":{"models":[{"provider":"openai-codex","id":"gpt-9-luna","baseUrl":"https://proxy.test","reasoning":true}]}}"#,
    );
    let pi = &rig.json(&["status"])["providers"][4];
    assert_eq!(pi["models"][0]["billing"], "unknown", "{pi}");
    assert_eq!(
        (&pi["billing"], &pi["state"]),
        (&json!("unknown"), &json!("unknown"))
    );
    assert!(pi["notes"].to_string().contains("another endpoint"), "{pi}");

    // The same endpoint fixtures drive Pi's main-model guard.
    let cases: Vec<(String, bool)> =
        serde_json::from_str(include_str!("../../../../tests/fixtures/pi-plan.json")).unwrap();
    let models: Vec<_> = cases.iter().zip('a'..='z').map(|((url, _), suffix)| {
        json!({"provider":"openai-codex", "id":format!("case-{suffix}"), "baseUrl":url})
    }).collect();
    rig.put(
        "pi.models",
        &json!({"id":"1","data":{"models":models}}).to_string(),
    );
    let found = &rig.json(&["models", "pi"])[0]["models"];
    assert_eq!(found.as_array().unwrap().len(), cases.len());
    for ((url, plan), row) in cases.iter().zip(found.as_array().unwrap()) {
        assert_eq!(
            row["billing"],
            if *plan { "subscription" } else { "unknown" },
            "{url}"
        );
    }
    assert!(rig.model_calls().is_empty());
}

#[test]
fn pi_catalog_errors_are_not_login_verdicts() {
    let rig = Rig::new();
    for (reply, why) in [
        (
            r#"{"id":"1","success":false,"error":"catalog read failed","data":{"models":[]}}"#,
            "catalog read failed",
        ),
        (r#"{"id":"1","data":{}}"#, "missing models"),
    ] {
        rig.put("pi.models", reply);
        let pi = &rig.json(&["status"])["providers"][4];
        assert_eq!(pi["auth"], "unknown", "{pi}");
        assert!(pi["notes"].to_string().contains(why), "{pi}");
    }
    rig.put("pi.models", r#"{"id":"1","data":{"models":[]}}"#);
    assert_eq!(rig.json(&["status"])["providers"][4]["auth"], "required");
    assert!(rig.model_calls().is_empty());
}

#[test]
fn pi_shows_every_login_and_endpoint_it_has_and_routes_only_its_plans() {
    let rig = Rig::new();
    // A server of the user's that lists its model, as `GET /v1/models` does, until it stops.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let stopped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop = stopped.clone();
    let loaded = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
    let waiting = loaded.clone();
    let gauges = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reads = gauges.clone();
    std::thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            use std::io::{Read, Write};
            let mut asked = [0; 1024];
            let _ = stream.read(&mut asked);
            let body = if asked.starts_with(b"GET /metrics ") {
                reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                match waiting.load(std::sync::atomic::Ordering::SeqCst) {
                    1 => "vllm:num_requests_waiting{model_name=\"qwen-9-coder\"} 2.0\n",
                    2 => {
                        "vllm:num_requests_waiting 0\nvllm:num_requests_running{engine=\"0\"} 1\nvllm:num_requests_running{engine=\"1\"} 1\n"
                    }
                    _ => "vllm:num_requests_waiting 0\nvllm:num_requests_running 1\n",
                }
            } else {
                r#"{"object":"list","data":[{"id":"qwen-9-coder"}]}"#
            };
            let _ = match stop.load(std::sync::atomic::Ordering::SeqCst) {
                true => write!(stream, "HTTP/1.0 503 Service Unavailable\r\n\r\n"),
                false => write!(stream, "HTTP/1.0 200 OK\r\n\r\n{body}"),
            };
        }
    });
    // Fragments that match a route of each kind before the plan.
    let first = r#"["m-9", "opus", "any", "qwen", "sonnet"]"#;
    let fragments = format!("fast = {first}\nbalanced = {first}\ndeep = {first}");
    rig.config(&format!(
        "[providers.pi]\nown_hosts = [\"gpu-box\"]\n{fragments}\n[local]\nworkers = 2\n"
    ));
    let row = |provider: &str, id: &str, url: &str| json!({"provider": provider, "id": id, "baseUrl": url, "reasoning": true, "contextWindow": 32768});
    let catalog = json!({"id": "1", "data": {"models": [
        row("openai-codex", "gpt-9-luna", "https://chatgpt.com/backend-api"),
        row("github-copilot", "claude-sonnet-9", "https://api.individual.githubcopilot.com"),
        row("minimax", "m-9", "https://api.minimax.test"),
        row("anthropic", "claude-opus-9", "https://api.anthropic.com"),
        row("deepinfra", "any/model", "https://api.deepinfra.test"),
        row("ollama", "qwen-9-coder", &format!("http://127.0.0.1:{port}/v1")),
        row("lab", "qwen-9-big", "http://gpu-box:8000/v1"),
        row("google-ai-ultra", "gemini-9-neon", "https://generativelanguage.googleapis.com"),
    ]}});
    rig.put("pi.models", &catalog.to_string());
    for (provider, kind) in [
        ("github-copilot", "oauth"),
        ("minimax", "oauth"),
        ("anthropic", "oauth"),
        ("deepinfra", "api_key"),
    ] {
        let ready = json!({"status": "ready", "authType": kind});
        rig.put(&format!("pi.auth.{provider}"), &ready.to_string());
    }
    let pi = rig.json(&["status"])["providers"][4].clone();
    let seen: Vec<_> = pi["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            let id = m["id"].as_str().unwrap();
            let (billing, at) = (&m["billing"], &m["execution_location"]);
            format!(
                "{id} {} {} {}",
                billing.as_str().unwrap(),
                at.as_str().unwrap(),
                m["vendor"]
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            "openai-codex/gpt-9-luna subscription cloud \"openai\"",
            "github-copilot/claude-sonnet-9 subscription cloud \"anthropic\"",
            "minimax/m-9 unknown cloud null",
            "deepinfra/any/model metered cloud null",
            "ollama/qwen-9-coder local local null",
            "lab/qwen-9-big local remote null",
        ],
        "{pi}"
    );
    assert_eq!(
        (&pi["billing"], &pi["auth"]),
        (&json!("subscription"), &json!("ok"))
    );
    let notes = pi["notes"].to_string();
    // A failed Google login in Pi is Pi's alone; agy has its own.
    assert!(
        notes.contains("no login for google-ai-ultra in Pi"),
        "{notes}"
    );
    assert!(
        notes.contains("billing unknown, so they run only when named: minimax"),
        "{notes}"
    );
    // Anthropic's terms keep its plan logins in its own client.
    assert!(
        notes.contains("Pi's Anthropic login is not used for workers"),
        "{notes}"
    );
    assert!(
        notes.contains("OMS also picks it for light work while its server answers: ollama, lab"),
        "{notes}"
    );
    let agy = &rig.json(&["status"])["providers"][2];
    assert_eq!(
        (&agy["id"], &agy["auth"]),
        (&json!("agy"), &json!("ok")),
        "{agy}"
    );
    // Endpoints of the user's own need no login, so Pi is not asked about them.
    let calls = rig.read("calls");
    assert!(calls.contains("auth check --provider minimax"), "{calls}");
    assert!(
        !calls.contains("--provider ollama") && !calls.contains("--provider lab"),
        "{calls}"
    );

    let mut c = rig.serve();
    // The Hub may ask loopback servers for their list, never remote ones.
    // Listing a model is not evidence of a successful run.
    let listed = |c: &mut crate::rig::Client, params| {
        c.call("providers.list", params).unwrap()["providers"][4]["models"].clone()
    };
    let full = c.call("providers.list", json!({})).unwrap();
    let plain = &full["providers"][4]["models"];
    assert!(plain[4]["health"].is_null());
    let brief = c
        .call("providers.list", json!({"accounts_only":true}))
        .unwrap();
    assert!(brief.get("models").is_none());
    let mut expected = full.clone();
    expected.as_object_mut().unwrap().remove("models");
    for account in expected["providers"].as_array_mut().unwrap() {
        account["models"] = json!([]);
    }
    assert_eq!(brief, expected);
    assert_eq!(listed(&mut c, json!({})), *plain, "cached catalog survives");
    let panel = listed(&mut c, json!({"local_health":true}));
    assert_eq!(panel[4]["health"]["up"], true, "{panel}");
    assert!(panel[4]["last_verified_at"].is_null());
    assert!(panel[5]["health"].is_null());
    let pane = c
        .call(
            "providers.list",
            json!({"accounts_only":true,"local_health":true}),
        )
        .unwrap();
    assert!(pane.get("models").is_none());
    assert_eq!(pane["providers"][4]["models"][4]["health"]["up"], true);
    assert_eq!(
        pane["providers"][4]["models"].as_array().unwrap().len(),
        plain.as_array().unwrap().len()
    );
    // A write goes to no model unasked before one has shown it can. The refusal names
    // the one that would take it.
    let write = json!({"action":"delegate","mode":"write","task":"x","cwd":rig.repo,"requirements":{"preference":"local-only"}});
    let refused = c.call("agent.run", write).unwrap_err().to_string();
    let offer = "It can go to provider `pi` with model `ollama/qwen-9-coder` if both are named";
    assert!(refused.contains(offer), "{refused}");
    let trial = json!({"action":"ask","task":"summarize","cwd":rig.repo,"profile":"fast","requirements":{"preference":"local-only"}});
    let mut details = trial.clone();
    details["details"] = json!(true);
    let plan = c.call("route.resolve", details.clone()).unwrap();
    assert_eq!(plan["routes"][0]["state"], "reachable", "{plan}");
    // An empty explanation page and a subscription-only preview must not
    // sample a local server's queue, even with a warm health reading.
    let count = || gauges.load(std::sync::atomic::Ordering::SeqCst);
    let before = count();
    assert!(before > 0);
    let mut next = details.clone();
    next["offset"] = json!(16);
    let page = c.call("route.resolve", next).unwrap();
    assert_eq!(page["routes"], json!([]));
    assert_eq!(page["choices"], plan["choices"]);
    let mut plans = details.clone();
    plans["requirements"]["preference"] = json!("subscription-only");
    c.call("route.resolve", plans).unwrap();
    assert_eq!(count(), before);
    assert!(
        plan["choices"][0]["reasons"]
            .to_string()
            .contains("first read-only trial")
    );
    assert!(rig.model_calls().is_empty());
    // Credit only the model actually served, not the fixture's default "served" alias.
    rig.put("pi.reply", &format!("{}\n", json!({"type":"message_end","message":{"role":"assistant","model":"ollama/qwen-9-coder","content":[{"type":"text","text":"summary"}],"stopReason":"stop"}})));
    let cold = c.finish("summarize", trial);
    std::fs::remove_file(rig.home.join("pi.reply")).unwrap();
    assert_eq!(cold["status"], "succeeded", "{cold}");
    assert_eq!(cold["model"], "ollama/qwen-9-coder");
    assert_eq!(rig.model_calls().len(), 1);
    let unjudged = c.call("route.resolve", json!({"action":"ask", "task":"again", "cwd":rig.repo, "details":true, "requirements":{"preference":"local-only"}})).unwrap();
    let row = &unjudged["routes"][0];
    assert_eq!(row["state"], "task-tested");
    assert_eq!(row["evidence_28d"]["adopted"]["of"], 0, "{row}");
    assert!(row["evidence_28d"]["posterior_percent"].is_null());
    let writing = c.call("route.resolve", json!({"action":"delegate", "task":"change", "mode":"write", "profile":"deep", "cwd":rig.repo, "details":true, "requirements":{"preference":"local-only"}})).unwrap();
    let option = &writing["routes"][0];
    assert_eq!(
        option["automatic_exclusion"], "no recent patch with a passing check",
        "{writing}"
    );
    assert!(option["route_id"].is_string() && option["rank"].is_null());
    assert_eq!(rig.model_calls().len(), 1);
    // Picked by OMS, Pi offers only its plans.
    let root = "7".repeat(32);
    let run = c.finish("look", json!({"provider": "pi", "request_root":root}));
    assert_eq!(run["model"], "github-copilot/claude-sonnet-9", "{run}");
    assert!(
        rig.read("calls")
            .contains("--model github-copilot/claude-sonnet-9")
    );
    // Named, a model on a computer of the user's runs, and one of unknown billing does not.
    let local = c.finish(
        "look",
        json!({"provider": "pi", "request_root":root, "model": "ollama/qwen-9-coder", "requirements":{"preference":"local-only"}}),
    );
    assert_eq!(local["status"], "succeeded", "{local}");
    assert_eq!(local["local_only"], true);
    let before = rig.model_calls();
    for requirements in [json!({}), json!({"preference":"subscription-only"})] {
        let denied = c.try_run("check", json!({"action":"verify", "of":local["id"], "provider":"codex", "requirements":requirements})).unwrap_err();
        assert!(denied.to_string().contains("local-only"), "{denied}");
    }
    assert_eq!(rig.model_calls(), before);
    let unknown = c.try_run(
        "look",
        json!({"provider": "pi", "request_root":root, "model": "minimax/m-9"}),
    );
    assert_eq!(unknown.unwrap_err()["data"]["kind"], "billing_blocked");
    let report = c
        .call("usage.summary", json!({"request_root":root}))
        .unwrap();
    let endpoints = &report["summary"]["request"]["worker_endpoints"];
    assert_eq!(
        *endpoints,
        json!({"cloud":1,"local":1,"remote":0,"unknown":0}),
        "{report}"
    );
    assert_eq!(
        &rig.json(&["status", "--usage", "--request", &root])["worker_endpoints"],
        endpoints
    );
    assert!(!endpoints.to_string().contains("http"));
    assert_eq!(rig.model_calls(), before);
    // The last success of each route is known from the run records, with no call.
    let models = rig.json(&["models", "pi"])[0]["models"].clone();
    let verified = |id: &str| {
        models
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap()["last_verified_at"]
            .clone()
    };
    assert!(verified("ollama/qwen-9-coder").is_i64(), "{models}");
    assert_eq!(verified("minimax/m-9"), Value::Null);
    // Having worked, and listed by its server, it takes fast work unnamed, and
    // other light work when the plans cannot.
    let fast = c.finish("look", json!({"profile": "fast"}));
    assert_eq!(
        (&fast["provider"], &fast["model"]),
        (&json!("pi"), &json!("ollama/qwen-9-coder")),
        "{fast}"
    );
    let route = fast["route"].to_string();
    assert!(route.contains("local: up, verified"), "{route}");
    assert!(
        route.contains("server compute") && route.contains("no plan"),
        "{route}"
    );
    assert!(!route.contains("costs nothing"), "{route}");
    // A local run whose failure lets another try passes the run on, and says why.
    let failed = c.finish("FAKE=quota@pi", json!({"profile": "fast"}));
    assert_eq!(failed["status"], "succeeded", "{failed}");
    assert_ne!(failed["provider"], "pi", "{failed}");
    let first = &failed["attempts"][0];
    assert_eq!(
        (&first["provider"], &first["model"]),
        (&json!("pi"), &json!("ollama/qwen-9-coder")),
        "{failed}"
    );
    // Its server takes two runs at once, named or not: it is usually one GPU.
    let calls = || {
        rig.model_calls()
            .iter()
            .filter(|c| c.contains("qwen-9-coder"))
            .count()
    };
    let before = calls();
    let named = json!({"provider": "pi", "model": "ollama/qwen-9-coder"});
    let mut held: Vec<_> = (0..2)
        .map(|i| c.run(&format!("FAKE=gate {i}"), named.clone()))
        .collect();
    crate::rig::eventually("two run on it", || calls() - before == 2);
    // Picked by OMS, it does not wait while another can take the run.
    let passed = c.finish("look past", json!({"profile": "fast"}));
    assert_eq!(passed["provider"], "codex", "{passed}");
    assert_eq!(
        passed["attempts"][0]["error"]["kind"], "limit_reached",
        "{passed}"
    );
    // Named, it waits.
    held.push(c.run("FAKE=gate 2", named.clone()));
    let third = c.until(|n| n.to_string().contains("2 runs use the server of"));
    assert_eq!(calls() - before, 2, "{third}");
    rig.put("open", "");
    for id in &held {
        assert_eq!(c.wait(id)["status"], "succeeded");
    }
    // OMS has free slots, but another client has filled the inference queue.
    let before = rig.model_calls().len();
    loaded.store(1, std::sync::atomic::Ordering::SeqCst);
    let held = c.run("only here", named.clone());
    crate::rig::eventually("named local model waits for the server", || {
        let seen = c.call("agent.get", json!({"id":held})).unwrap();
        assert_ne!(seen["run"]["status"], "succeeded", "{seen}");
        seen["run"]["activity"]
            .as_str()
            .is_some_and(|s| s.contains("inference queue"))
    });
    c.call("agent.cancel", json!({"id":held})).unwrap();
    assert_eq!(c.wait(&held)["status"], "cancelled");
    let mut short = named.clone();
    short["timeout_secs"] = json!(1);
    let timed = c.finish("still only here", short);
    assert_eq!(kind(&timed), "limit_reached", "{timed}");
    assert!(
        timed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("inference queue")
    );
    assert_eq!(rig.model_calls().len(), before);
    let passed = c.finish("light work", json!({"profile":"fast"}));
    assert_eq!(passed["provider"], "codex", "{passed}");
    assert!(
        passed["attempts"][0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("inference queue")
    );
    // Two active generations can fill this server even with no queue.
    loaded.store(2, std::sync::atomic::Ordering::SeqCst);
    let local_before = calls();
    let busy = c.finish("another light task", json!({"profile":"fast"}));
    assert_eq!(busy["provider"], "codex", "{busy}");
    assert!(
        busy["attempts"][0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("active generation")
    );
    assert_eq!(calls(), local_before);
    // A queued request must not reuse the old local billing decision if the
    // same Pi model ID has moved to an external endpoint while it waited.
    let dispatches = rig.model_calls();
    let queued = c.run("local while queued", named.clone());
    crate::rig::eventually("local waits before catalog change", || {
        c.call("agent.get", json!({"id":queued})).unwrap()["run"]["status"] == "waiting"
    });
    let mut redirected = catalog.clone();
    redirected["data"]["models"][5]["baseUrl"] = json!("https://other.example.invalid/v1");
    // Without a fake login Pi omits the cloud entry altogether. Keep the
    // exact ID selectable so this exercises billing, not catalog absence.
    rig.put(
        "pi.auth.ollama",
        r#"{"status":"ready","authType":"api_key"}"#,
    );
    rig.put("pi.models", &redirected.to_string());
    loaded.store(0, std::sync::atomic::Ordering::SeqCst);
    let refused = c.wait(&queued);
    assert_eq!(kind(&refused), "billing_blocked", "{refused}");
    assert_eq!(rig.model_calls(), dispatches);
    rig.put("pi.models", &catalog.to_string());
    c.call("providers.list", json!({"refresh":true})).unwrap();
    assert_eq!(c.finish("local now", named)["provider"], "pi");
    let plan = String::from_utf8(rig.cli(&["run", "--dry-run", "x"]).stdout).unwrap();
    let last = plan
        .lines()
        .rfind(|l| l.contains(" chosen: ") || l.contains(" fallback: "))
        .unwrap_or_default();
    assert!(
        last.starts_with("pi ollama/qwen-9-coder") && last.contains("fallback"),
        "{plan}"
    );
    let review = rig.cli(&[
        "run",
        "--dry-run",
        "--profile",
        "deep",
        "--action",
        "review",
        "x",
    ]);
    let review = String::from_utf8(review.stdout).unwrap();
    assert!(
        review.contains("pi skipped: local models:")
            && review.contains("no recent review with tools"),
        "{review}"
    );
    // Non-light work is previewed, not silently re-routed. No model query,
    // no invented proof of reasoning from a successful read-only ask.
    let before = rig.model_calls();
    assert!(
        review.contains("preview only: pi ollama/qwen-9-coder"),
        "{review}"
    );
    for (action, mode) in [
        ("delegate", "write"),
        ("verify", "read_only"),
        ("ask", "read_only"),
    ] {
        let plan = c
            .call(
                "route.resolve",
                json!({"action":action,"mode":mode,"task":"x","cwd":rig.repo,"profile":"deep"}),
            )
            .unwrap();
        assert_ne!(plan["choices"][0]["provider"], "pi");
        assert!(
            plan["candidates"][0]["reasons"]
                .to_string()
                .contains("preview only: pi ollama/qwen-9-coder"),
            "{plan}"
        );
    }
    // The only local model cannot independently check its own work. The
    // ordinary fast run used that same model but did not require locality.
    let check = |id: &Value| json!({"action":"verify","of":id,"task":"x","cwd":rig.repo});
    let denied = c.call("route.resolve", check(&local["id"])).unwrap_err();
    assert!(
        denied.to_string().contains("made the result under check"),
        "{denied}"
    );
    let own = c.call("route.resolve", check(&fast["id"])).unwrap();
    assert!(
        !own.to_string()
            .contains("preview only: pi ollama/qwen-9-coder")
    );
    let huge = c.call("route.resolve",json!({"action":"ask","provider":"pi","model":"ollama/qwen-9-coder","task":"x".repeat(70000),"cwd":rig.repo}));
    assert!(huge.unwrap_err().to_string().contains("context"));
    assert_eq!(rig.model_calls(), before);
    let fast = || {
        String::from_utf8(
            rig.cli(&["run", "--dry-run", "--profile", "fast", "x"])
                .stdout,
        )
    };
    // Off: as before.
    let config = rig.read(".config/oms/config.toml");
    assert!(fast().unwrap().contains("local: up"));
    rig.config(&config.replace("workers = 2", "workers = 2\nauto = false"));
    assert!(!fast().unwrap().contains("local"));
    let mut off = rig.serve();
    let run = off.finish("look", json!({"profile": "fast"}));
    assert_eq!(run["provider"], "codex", "{run}");
    assert_eq!(run["attempts"], json!([]), "{run}");
    rig.config(&config);
    // A server that stopped after routing last asked it is passed over at the start.
    assert!(fast().unwrap().starts_with("pi ollama/qwen-9-coder"));
    stopped.store(true, std::sync::atomic::Ordering::SeqCst);
    let passed = c.finish("look", json!({"profile": "fast"}));
    assert_eq!(passed["provider"], "codex", "{passed}");
    let first = &passed["attempts"][0];
    assert_eq!(first["provider"], "pi", "{passed}");
    assert_eq!(first["error"]["kind"], "transport_error", "{passed}");
    let said = first["error"]["message"].as_str().unwrap_or_default();
    assert!(said.contains("ollama/qwen-9-coder is down"), "{passed}");
    let refresh = json!({"local_health":true,"refresh":true});
    assert_eq!(listed(&mut c, refresh.clone())[4]["health"]["up"], false);
    stopped.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(listed(&mut c, refresh)[4]["health"]["up"], true);
    // A changed catalog at the same address also invalidates the old evidence.
    let mut resized = catalog.clone();
    resized["data"]["models"][5]["contextWindow"] = json!(16384);
    rig.put("pi.models", &resized.to_string());
    let fresh = listed(&mut c, json!({"refresh":true}));
    assert_eq!(fresh[4]["context_window"], 16384, "{fresh}");
    assert_eq!(fresh[4]["last_verified_at"], Value::Null);
    assert!(fast().unwrap().starts_with("codex"));
    // The same model at another address has not worked there yet.
    let moved = catalog
        .to_string()
        .replace(&format!("127.0.0.1:{port}"), &format!("localhost:{port}"));
    rig.put("pi.models", &moved);
    c.call("providers.list", json!({"refresh": true})).unwrap();
    let models = rig.json(&["models", "pi"])[0]["models"].clone();
    let at = models
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "ollama/qwen-9-coder");
    assert_eq!(at.unwrap()["last_verified_at"], Value::Null, "{models}");
    let plan = fast().unwrap();
    assert!(plan.starts_with("codex"), "{plan}");
}

#[test]
fn local_only_passes_a_busy_server_without_leaving_the_host() {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    let rig = Rig::new();
    rig.config("[limits]\nmax_global_workers = 1\n");
    let loaded = AtomicBool::new(false);
    let (quit, stop) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let servers = ["first", "second"].map(|name| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let url = format!("http://{}/v1", listener.local_addr().unwrap());
            (
                listener,
                json!({"provider": name, "id":"fixture", "baseUrl":url, "contextWindow":32768}),
            )
        });
        // Cold entries must not exhaust the preview's eight-endpoint budget
        // before it reaches the two that can actually take this request.
        let mut models: Vec<_> = (0..8).map(|i| json!({"provider":format!("cold{i}"),"id":"cold", "baseUrl":format!("http://{}/cold{i}", servers[0].0.local_addr().unwrap()), "contextWindow":32768})).collect();
        models.extend(servers.each_ref().map(|(_, row)| row.clone()));
        rig.put(
            "pi.models",
            &json!({"id":"1", "data":{"models":models}}).to_string(),
        );
        let busy = &loaded;
        scope.spawn(move || {
            for _ in 0..6000 {
                if stop.recv_timeout(Duration::from_millis(5))
                    != Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                {
                    break;
                }
                for (i, (server, _)) in servers.iter().enumerate() {
                    let Ok((mut stream, _)) = server.accept() else {
                        continue;
                    };
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    let mut buf = [0; 1024];
                    let _ = stream.read(&mut buf);
                    let body = if !buf.starts_with(b"GET /metrics ") {
                        r#"{"data":[{"id":"fixture"}]}"#
                    } else if i == 0 && busy.load(Ordering::Relaxed) {
                        "vllm:num_requests_waiting 2\n"
                    } else if i == 0 {
                        // An old, timestamped queue must not override today's reading.
                        "vllm:num_requests_waiting 2 1600000000000\nvllm:num_requests_waiting 0\n"
                    } else {
                        "vllm:num_requests_waiting 0\n"
                    };
                    let _ = write!(stream, "HTTP/1.0 200 OK\r\n\r\n{body}");
                }
            }
        });
        let mut core = rig.serve();
        let mut observer = rig.serve();
        let local = json!({"task":"choose", "action":"ask", "cwd":rig.repo, "details":true, "requirements":{"preference":"local-only"}});
        assert!(observer.call("route.resolve", local.clone()).unwrap()["refusal"].is_string());
        for name in ["first", "second"] {
            let run = core.finish("seed", json!({"provider":"pi", "model":format!("{name}/fixture"), "requirements":{"preference":"local-only"}}));
            assert_eq!(run["status"], "succeeded", "{run}");
        }
        observer
            .call("providers.list", json!({"refresh":true}))
            .unwrap();
        let preview = observer.call("route.resolve", local).unwrap();
        assert_eq!(
            preview["choices"][0]["model"]["id"], "first/fixture",
            "{}",
            preview["refusal"]
        );
        // Nor is a login that it rules out shown as one to name instead.
        let looked = preview["candidates"].as_array().unwrap();
        assert!(looked.iter().all(|c| c["provider"] == "pi"), "{preview}");
        loaded.store(true, Ordering::Relaxed);
        let run = core.finish(
            "choose",
            json!({"requirements":{"preference":"local-only"},"timeout_secs":5}),
        );
        assert_eq!(run["status"], "succeeded", "{run}");
        assert_eq!(run["model"], "second/fixture", "{run}");
        assert_eq!(run["attempts"][0]["model"], "first/fixture", "{run}");
        assert_eq!(rig.model_calls().len(), 3);
        assert!(rig.model_calls().iter().all(|c| c.starts_with("pi ")));

        // A review of the change stays here too. It has shown no review by the model, as the
        // CLI says that another one served it.
        let mut native = json!({"provider":"pi", "model":"second/fixture", "requirements":{"preference":"local-only"}});
        fs::write(rig.repo.join("a.txt"), "goodbye\n").unwrap();
        native["action"] = json!("review");
        let review = core.finish("look", native.clone());
        assert_eq!(review["status"], "succeeded", "{review}");
        assert!(rig.read("task.pi").contains("+goodbye"));
        let mut ask = native.clone();
        for (key, value) in [
            ("task", json!("x")),
            ("cwd", json!(rig.repo)),
            ("details", json!(true)),
        ] {
            ask[key] = value;
        }
        let row = core.call("route.resolve", ask).unwrap()["routes"][0].take();
        assert!(
            row["observed"].is_object() && row["observed"]["reviewed"].is_null(),
            "{row}"
        );
        assert!(row["evidence_28d"]["runs"].is_null(), "{row}");

        // Two failures in a row rank it behind a plan, and take back what it had shown.
        let standing = |core: &mut crate::rig::Client| {
            let ask = json!({"task":"x", "action":"ask", "cwd":rig.repo, "requirements":{"preference":"prefer-local"}});
            let plan = core.call("route.resolve", ask).unwrap();
            let all = core.call("providers.list", json!({})).unwrap();
            let streams = &all["providers"][4]["capabilities"]["streaming"];
            (plan["choices"][0]["provider"].clone(), streams.clone())
        };
        assert_eq!(standing(&mut core), (json!("pi"), json!("verified")));
        native["action"] = json!("ask");
        for task in ["FAKE=garbage", "FAKE=garbage again"] {
            let garbage = core.finish(task, native.clone());
            assert_eq!(kind(&garbage), "malformed_output", "{garbage}");
        }
        assert_eq!(standing(&mut core), (json!("codex"), json!("supported")));
        drop(quit);
    });
}

#[test]
fn servers_in_one_group_share_its_places() {
    let rig = Rig::new();
    // Bound and never answering: their metrics and lists stay unknown.
    let servers: Vec<_> = (0..3)
        .map(|_| std::net::TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    let [a, b, c]: [u16; 3] = std::array::from_fn(|i| servers[i].local_addr().unwrap().port());
    let row = |id: &str, url: String| json!({"provider": "ollama", "id": id, "baseUrl": url, "reasoning": true, "contextWindow": 32768});
    let catalog = json!({"id": "1", "data": {"models": [
        row("a", format!("http://127.0.0.1:{a}/v1")),
        row("b", format!("http://[::1]:{b}/v1")),
        row("c", format!("http://127.0.0.1:{c}/v1")),
    ]}});
    rig.put("pi.models", &catalog.to_string());
    let config = |groups: &str| format!("[local]\nworkers = 2\ngroups = {groups}\n");

    // What is not a server, or puts one in two groups, is refused unrepeated.
    for groups in [
        r#"[["localhost:1"]]"#,
        r#"[["localhost", "localhost:2"]]"#,
        r#"[["localhost:0", "localhost:2"]]"#,
        r#"[["http://localhost:1", "localhost:2"]]"#,
        r#"[["me:hunter2@localhost:1", "localhost:2"]]"#,
        r#"[["localhost:1", "localhost:2"], ["127.0.0.1:1", "localhost:3"]]"#,
        r#"[["localhost:1", "127.0.0.1:1"]]"#,
    ] {
        rig.config(&config(groups));
        let out = rig.cli(&["status"]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && said.contains("local.groups["),
            "{said}"
        );
    }

    // Members are written with other names of this computer than the endpoints.
    rig.config(&config(&format!(r#"[["localhost:{a}", "127.0.0.1:{b}"]]"#)));
    let named = |id: &str| json!({"provider": "pi", "model": format!("ollama/{id}")});
    let calls = || rig.model_calls().len();
    let (mut one, mut two) = (rig.serve(), rig.serve());
    let first = one.run("FAKE=gate a", named("a"));
    let second = two.run("FAKE=gate b", named("b"));
    crate::rig::eventually("one runs on each server", || calls() == 2);
    // Each server has a place left, the group none, across sessions.
    let third = two.run("FAKE=gate b again", named("b"));
    two.until(|n| n.to_string().contains("2 runs use the server"));
    assert_eq!(calls(), 2);
    // A server outside the group is not held up.
    let other = one.run("FAKE=gate c", named("c"));
    crate::rig::eventually("the other server runs", || calls() == 3);
    rig.put("open", "");
    for id in [first, other] {
        assert_eq!(one.wait(&id)["status"], "succeeded");
    }
    for id in [second, third] {
        assert_eq!(two.wait(&id)["status"], "succeeded");
    }
}

#[test]
fn a_run_stops_when_the_account_starts_to_pay_extra() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let run = c.finish("FAKE=overage", json!({"provider": "claude"}));
    assert_eq!(kind(&run), "quota_exhausted");
    assert!(
        run["error"]["message"]
            .as_str()
            .unwrap()
            .contains("beyond its plan")
    );
    assert!(run["finished_at"].as_i64().unwrap() - run["started_at"].as_i64().unwrap() < 10);
}

#[test]
fn unsupported_choices_are_refused_before_any_call() {
    let rig = Rig::new();
    let mut c = rig.serve();
    for (extra, expected) in [
        (
            json!({"provider": "codex", "model": "gpt-9-hidden"}),
            "unsupported_model",
        ),
        (
            json!({"provider": "codex", "model": "gpt-9-luna", "effort": "high"}),
            "unsupported_effort",
        ),
        (json!({"model": "gpt-9-luna"}), "invalid_request"),
        (json!({"provider": "nobody"}), "invalid_request"),
        (json!({"cwd": "/no/such/dir"}), "invalid_request"),
    ] {
        assert_eq!(c.try_run("x", extra).unwrap_err()["data"]["kind"], expected);
    }
    assert!(rig.model_calls().is_empty());
    let run = c.finish(
        "x",
        json!({"provider": "codex", "model": "gpt-9-sol", "effort": "low"}),
    );
    assert_eq!(
        (&run["model"], &run["effort"]),
        (&json!("gpt-9-sol"), &json!("low"))
    );
    // An excluded model is never chosen, but may be named.
    assert_eq!(
        c.finish("x", json!({"provider": "agy"}))["model"],
        "gemini-9-neon"
    );
    let run = c.finish("x", json!({"provider": "agy", "model": "gemini-9-argon"}));
    assert_eq!(run["status"], "succeeded");
}

#[test]
fn a_project_can_keep_a_provider_out_and_nothing_below_lets_it_in() {
    let rig = Rig::new();
    let file = rig.repo.join(".oms.toml");
    fs::write(&file, "deny_providers = [\"codex\", \"agy\"]\n").unwrap();
    fs::create_dir(rig.repo.join("sub")).unwrap();
    let nested = rig.repo.join("sub/.oms.toml");
    fs::write(&nested, "deny_providers = []\n").unwrap();
    let sub = rig.repo.join("sub").display().to_string();
    let mut c = rig.serve();
    assert_eq!(c.finish("x", json!({"cwd": sub}))["provider"], "claude");
    let pi = json!({"cwd": sub, "provider": "pi", "model": "openai-codex/gpt-9-luna"});
    for denied in [json!({"cwd": sub, "provider": "agy"}), pi.clone()] {
        let error = c.try_run("x", denied).unwrap_err();
        assert_eq!(error["data"]["kind"], "permission_denied");
    }
    // What cannot be understood is refused, not skipped.
    for text in [
        &b"deny_providers = [\"antigravity\"]"[..],
        b"# \xff",
        b"deny = []",
    ] {
        fs::write(&nested, text).unwrap();
        let error = c.try_run("x", json!({"cwd": sub})).unwrap_err();
        assert_eq!(error["data"]["kind"], "invalid_request");
    }
    let before = rig.model_calls();
    for invalid in [
        "deny_providers = ['sensitive-test-value'\n",
        "deny_providers = 'sensitive-test-value'\n",
    ] {
        fs::write(&nested, invalid).unwrap();
        let error = c.try_run("x", json!({"cwd": sub})).unwrap_err();
        assert!(
            !error.to_string().contains("sensitive-test-value"),
            "{error}"
        );
    }
    fs::write(&nested, "#".repeat(65_537)).unwrap();
    let error = c.try_run("x", json!({"cwd": sub})).unwrap_err();
    assert_eq!(error["data"]["kind"], "invalid_request");
    fs::remove_file(&nested).unwrap();
    std::os::unix::fs::symlink("missing-policy", &nested).unwrap();
    let error = c.try_run("x", json!({"cwd": sub})).unwrap_err();
    assert_eq!(error["data"]["kind"], "invalid_request");
    fs::remove_file(nested).unwrap();
    assert_eq!(rig.model_calls(), before);
    fs::write(&file, "deny_providers = [\"pi/openai-codex\"]\n").unwrap();
    let error = c.try_run("x", pi).unwrap_err();
    assert_eq!(error["data"]["kind"], "permission_denied");
    assert_eq!(c.finish("x", json!({"cwd": sub}))["provider"], "codex");
}

#[test]
fn a_plan_that_runs_out_during_a_run_stops_it_and_keeps_the_work() {
    let rig = Rig::new();
    // Near enough to wait for, which a run that changed files must not do.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let hour = now.unwrap().as_secs() + 3600;
    let limits = |used: u32, credits: bool| {
        format!(
            r#"{{"id":3,"result":{{"accountId":"acct-secret","rateLimits":{{"primary":{{"usedPercent":{used},"windowDurationMins":10080,"resetsAt":{hour}}},"credits":{{"hasCredits":{credits}}}}}}}}}"#
        )
    };
    // A recheck takes longer than the polling interval. Both running
    // workers must use that one probe, not merely merge duplicate receipts.
    fs::create_dir(rig.home.join("real")).unwrap();
    fs::rename(rig.home.join("bin/codex"), rig.home.join("real/codex")).unwrap();
    rig.program(
        "bin/codex",
        r#"#!/bin/sh
if [ "$1" = app-server ] && [ -e "$HOME/slow-limits" ]; then
    echo probe >>"$HOME/rechecks"
    sleep 3.1
fi
exec "$HOME/real/codex" "$@"
"#,
    );
    // A reading counts as new for that many ticks of the clock. With one, the second
    // worker reads again whenever a second ends between the two.
    rig.config("[billing]\nrecheck_secs = 3\n");
    rig.put("codex.limits", &limits(97, true));
    let mut c = rig.serve();
    let wanted = json!({"provider": "codex", "mode": "write"});
    let (a, b) = (
        c.run("FAKE=editgate", wanted.clone()),
        c.run("y FAKE=editgate", wanted),
    );
    crate::rig::eventually("both are at work", || {
        rig.read("edited").lines().count() == 2
    });
    rig.put("slow-limits", "");
    rig.put("codex.limits", &limits(98, true));
    for id in [a, b] {
        let run = c.wait(&id);
        assert_eq!(kind(&run), "quota_exhausted", "{run}");
        let text = run["error"]["message"].as_str().unwrap();
        assert!(
            text.contains("98.0%") && text.contains("may include credits"),
            "{text}"
        );
        assert_eq!(run["changed_files"], json!(["M\ta.txt"]));
    }
    assert_eq!(rig.read("rechecks").lines().count(), 1);
    fs::remove_file(rig.home.join("slow-limits")).unwrap();
    // Read the ledger before status asks the CLI again. Both workers saw the same change.
    let usage = rig.json(&["status", "--usage"]);
    let week = usage["quota"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["login"] == "codex" && r["window"] == "weekly")
        .unwrap();
    assert_eq!(week["first_used"], 97.0);
    assert_eq!(week["last_used"], 98.0);
    assert_eq!(week["readings"], 2);
    // The account is told apart, never named.
    let status = rig.json(&["status"]);
    assert_eq!(status["providers"][0]["account"].as_str().unwrap().len(), 8);
    assert!(!status.to_string().contains("acct-secret"));
}

#[test]
fn pi_runs_without_the_limits_of_another_tool() {
    let rig = Rig::new();
    let reply = json!({"type":"message_end", "message":{
        "role":"assistant", "provider":"openai-codex", "model":"gpt-9-luna",
        "content":[{"type":"text", "text":"ok"}], "stopReason":"stop"
    }});
    rig.put("pi.reply", &format!("{reply}\n"));
    let run = rig.json(&[
        "run",
        "--provider",
        "pi",
        "--model",
        "openai-codex/gpt-9-luna",
        "x",
    ]);
    assert!(
        run["run"]["route"].to_string().contains("quota unknown"),
        "{run}"
    );
    let plan = rig.json(&[
        "run",
        "--dry-run",
        "--provider",
        "pi",
        "--model",
        "openai-codex/gpt-9-luna",
        "x",
    ]);
    assert!(
        plan["choices"][0]["reasons"]
            .to_string()
            .contains("28d: n=1"),
        "{plan}"
    );
    assert_eq!(run["run"]["served_model"], "openai-codex/gpt-9-luna");
    let calls = rig.read("calls");
    assert!(!calls.lines().any(|l| l.starts_with("codex ")), "{calls}");
    let status = rig.json(&["status"]);
    assert_eq!(status["providers"][4]["quota"], Value::Null);
    assert_eq!(status["providers"][4]["state"], "quota_unknown");
    rig.config("[billing]\nstrict_no_overage = true\n");
    let out = rig.cli(&[
        "run",
        "--provider",
        "pi",
        "--model",
        "openai-codex/gpt-9-luna",
        "x",
    ]);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("strict_no_overage"),
        "{out:?}"
    );
    assert_eq!(rig.json(&["run", "x"])["run"]["provider"], "codex");
}

#[test]
fn a_usage_based_workspace_is_not_a_plan() {
    let rig = Rig::new();
    let row = r#"{"id":2,"result":{"account":{"type":"chatgpt","planType":"enterprise_cbp_usage_based"}}}"#;
    rig.put("codex.account", row);
    let out = rig.cli(&["run", "--provider", "codex", "x"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("billing_blocked"));
}

#[test]
fn a_second_login_is_used_by_probe_and_run() {
    let rig = Rig::new();
    fs::create_dir(rig.home.join("second")).unwrap();
    rig.config("[providers.codex]\nhome = \"~/second\"\n");
    rig.json(&["run", "--provider", "codex", "x"]);
    let home = format!("CODEX_HOME={}", rig.home.join("second").display());
    assert!(rig.read("env.codex").contains(&home));
    for (text, said) in [
        ("[providers.codex]\nhome = \"~/none\"\n", "no directory"),
        (
            "[accounts.x]\nprovider = \"codex\"\nkey = \"sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaa\"\n",
            "unknown field",
        ),
        (
            "[billing]\nstrict_no_overage = true\nallow_credit_overage = true\n",
            "exclude",
        ),
    ] {
        rig.config(text);
        let out = rig.cli(&["status"]);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(said),
            "{out:?}"
        );
        assert!(!String::from_utf8_lossy(&out.stderr).contains("aaaaaaaa"));
    }
}

const ACCOUNTS: &str = r#"
[accounts.codex-work]
provider = "codex"
[accounts.claude-api]
provider = "claude"
key_env = "MY_KEY"
metered = true
[accounts.claude-off]
provider = "claude"
key_env = "MY_KEY"
[accounts.codex-api]
provider = "codex"
key_env = "MY_KEY"
metered = true
[accounts.router]
provider = "pi"
pi_provider = "openrouter"
key_env = "ROUTER_WORK"
key_as = "OPENROUTER_API_KEY"
metered = true
[accounts.kiro-api]
provider = "kiro"
key_env = "MY_KEY"
metered = true
"#;
const KEY: &str = "not-a-real-key-1234";

#[test]
fn two_subscriptions_of_one_provider_work_side_by_side() {
    let rig = Rig::new();
    rig.config(&format!("order = [\"codex\", \"codex-work\"]\n{ACCOUNTS}"));
    let home = rig.home.join(".local/state/oms/accounts/codex-work");
    let home = format!("CODEX_HOME={}", home.display());
    let mut c = rig.serve();
    let first = c.finish("x", json!({}));
    assert_eq!(first["provider"], "codex");
    assert!(!rig.read("env.codex").contains("CODEX_HOME"));
    let second = c.finish("x", json!({"provider": "codex-work"}));
    assert_eq!(second["status"], "succeeded");
    assert_eq!(second["provider"], "codex-work");
    assert!(rig.read("env.codex").contains(&home));

    // Switched: requests that name the provider, and automatic ones, follow.
    for (task, named) in [("y", json!({})), ("z", json!({"provider": "codex"}))] {
        let mut extra = named;
        extra["accounts"] = json!(["codex-work"]);
        assert_eq!(c.finish(task, extra)["provider"], "codex-work");
    }
    // A follow-up stays with the account that holds the session.
    let next = json!({"continue_run": first["id"], "accounts": ["codex-work"]});
    assert_eq!(c.finish("more", next)["provider"], "codex");
    let wrong = json!({"continue_run": first["id"], "provider": "codex-work"});
    assert!(c.try_run("more", wrong).is_err());

    // One model, separate histories. Inspecting them is local to the ledger.
    let before = rig.read("calls");
    let routes = c
        .call("usage.summary", json!({"by":"route", "since_secs":2419200}))
        .unwrap();
    let cli = rig.json(&["status", "--usage", "--by", "route", "--days", "28"]);
    assert_eq!(routes["summary"]["groups"], cli["groups"]);
    let rows = cli["groups"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (login, count) in [("codex", 2), ("codex-work", 3)] {
        let key = format!("{login}/gpt-9-sol");
        let row = rows.iter().find(|r| r["key"] == key).unwrap();
        assert_eq!(row["runs"], count);
        assert_eq!(row["succeeded"], count);
        assert!(row["median_secs"].is_u64());
    }
    assert_eq!(rig.read("calls"), before);

    // What denies a provider denies each account of it.
    rig.put("repo/.oms.toml", "deny_providers = [\"codex\"]");
    let error = c
        .try_run("x", json!({"provider": "codex-work"}))
        .unwrap_err();
    assert_eq!(error["data"]["kind"], "permission_denied");
}

#[test]
fn a_key_is_paid_for_only_when_its_account_is_named() {
    let mut rig = Rig::new();
    let order = "order = [\"claude-api\", \"codex\"]\npass_env = [\"*\"]\n";
    rig.config(&format!("{order}{ACCOUNTS}"));
    let unset = rig.json(&["status"]);
    let find = |status: &Value, id: &str| {
        let all = status["providers"].as_array().unwrap().iter();
        all.clone().find(|p| p["id"] == id).unwrap().clone()
    };
    assert_eq!(find(&unset, "claude-api")["auth"], "required");
    assert_eq!(find(&unset, "claude-api")["notes"][0], "MY_KEY is not set");

    rig.env.push(("MY_KEY".into(), KEY.into()));
    rig.env.push(("ROUTER_WORK".into(), KEY.into()));
    let status = rig.json(&["status"]);
    for id in [
        "claude-api",
        "claude-off",
        "codex-api",
        "router",
        "kiro-api",
    ] {
        assert_eq!(find(&status, id)["billing"], "metered", "{id}");
    }
    assert_eq!(find(&status, "claude")["billing"], "subscription");

    let mut c = rig.serve();
    // Automatic routing passes it by, even at the head of `order`.
    let auto = c.finish("x", json!({}));
    assert_eq!(auto["provider"], "codex");
    assert!(auto["route"].to_string().contains("only when it is named"));
    // Why each login ran or not is on the record, logins outside `order` too.
    let why = |id: &str| {
        let all = auto["candidates"].as_array().unwrap().iter();
        all.clone().find(|c| c["provider"] == id).unwrap().clone()
    };
    assert_eq!(why("codex")["outcome"], "chosen", "{auto}");
    assert_eq!(why("claude-api")["kind"], "billing_blocked");
    let paid = "codex-api is a paid account, which runs only when it is named";
    assert_eq!(why("codex-api")["reasons"], json!([paid]));
    let unlisted = "claude is not in `order`, so it runs only when named";
    assert_eq!(why("claude")["reasons"], json!([unlisted]));
    assert!(!auto["route"].to_string().contains("not in `order`"));
    // So does a switch, which would make every later request a paid one.
    for (extra, said) in [
        (
            json!({"accounts": ["claude-api"], "provider": "claude"}),
            "only when it is named",
        ),
        (json!({"provider": "claude-off"}), "metered = true"),
    ] {
        let error = c.try_run("x", extra).unwrap_err();
        assert_eq!(error["data"]["kind"], "billing_blocked");
        assert!(error["message"].as_str().unwrap().contains(said), "{error}");
    }
    assert!(!rig.model_calls().iter().any(|l| l.starts_with("claude")));

    for (id, program, name) in [
        ("claude-api", "claude", "ANTHROPIC_API_KEY"),
        ("codex-api", "codex", "CODEX_API_KEY"),
        ("router", "pi", "OPENROUTER_API_KEY"),
        ("codex", "codex", ""),
        ("claude", "claude", ""),
    ] {
        let mut extra = json!({"provider": id});
        if !name.is_empty() {
            extra["paid"] = json!(id);
        }
        if id == "router" {
            extra["model"] = json!("openrouter/any/model");
        }
        let run = c.finish("x", extra);
        assert_eq!(run["status"], "succeeded", "{run}");
        let env = rig.read(&format!("env.{program}"));
        let with: Vec<_> = env.lines().filter(|l| l.contains(KEY)).collect();
        let expected = (!name.is_empty()).then(|| format!("{name}={KEY}"));
        assert_eq!(with, expected.iter().collect::<Vec<_>>(), "{id}");
    }
    // A worker that prints its key puts it in no record, log or answer.
    rig.put("secret", KEY);
    let paid = |id: &str| json!({"provider": id, "paid": id});
    let run = c.finish("FAKE=secret", paid("claude-api"));
    assert_eq!(run["summary"], "found [redacted]");
    let run = c.finish("FAKE=secret", paid("codex-api"));
    assert!(!run.to_string().contains(KEY));
    drop(c);
    for args in [
        &["--json", "doctor"][..],
        &["doctor"],
        &["--json", "agents"],
    ] {
        let out = rig.cli(args);
        assert!(!String::from_utf8_lossy(&out.stdout).contains(KEY));
    }
    let state = rig.home.join(".local/state/oms");
    let found = std::process::Command::new("grep")
        .args(["-rl", KEY])
        .arg(state)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&found.stdout), "");
}

#[test]
fn naming_a_paid_account_is_not_the_users_consent() {
    let mut rig = Rig::new();
    rig.env.push(("MY_KEY".into(), KEY.into()));
    rig.config(ACCOUNTS);
    let mut c = rig.serve();
    let wanted = json!({"provider": "codex-api", "model": "gpt-9-sol"});
    let error = c.try_run("x", wanted.clone()).unwrap_err();
    assert_eq!(
        error["data"],
        json!({"kind": "billing_blocked", "paid": {"account": "codex-api", "provider": "codex",
            "model": "gpt-9-sol", "cost": "paid per use"}})
    );
    let with = |paid: &str| {
        let mut extra = wanted.clone();
        extra["paid"] = json!(paid);
        extra
    };
    // Consent for one account is none for another.
    assert!(c.try_run("x", with("claude-api")).is_err());
    // A request that cannot run is not worth a question.
    let mut bad = wanted.clone();
    bad["effort"] = json!("ultra");
    let error = c.try_run("x", bad).unwrap_err();
    assert_eq!(error["data"], json!({"kind": "unsupported_effort"}));
    assert_eq!(rig.model_calls(), [""; 0]);

    let first = c.finish("x", with("codex-api"));
    assert_eq!(first["status"], "succeeded", "{first}");
    let route = first["route"].as_array().unwrap();
    assert!(route.contains(&json!("paid per use")), "{first}");
    // A follow-up is another paid run, though it names no account.
    let next = json!({"continue_run": first["id"]});
    let error = c.try_run("more", next.clone()).unwrap_err();
    assert_eq!(error["data"]["paid"]["account"], "codex-api");
    let mut next = next;
    next["paid"] = json!("codex-api");
    assert_eq!(c.finish("more", next)["status"], "succeeded");
    assert_eq!(rig.model_calls().len(), 2);

    let run = ["run", "--provider", "codex-api", "y"];
    let out = rig.cli(&run);
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && said.contains("billing_blocked"));
    assert!(said.contains("the user agrees") && !said.contains("--paid"));
    // Looking at the route is free and says what it would cost.
    let plan = rig.cli(&["run", "--dry-run", "--provider", "codex-api", "y"]);
    assert!(String::from_utf8_lossy(&plan.stdout).contains("paid per use"));
    assert_eq!(rig.model_calls().len(), 2);
    let out = rig.cli(&[&run[..], &["--paid"]].concat());
    assert!(out.status.success(), "{out:?}");

    rig.config(&format!(
        "[billing]\nrequire_paid_confirmation = false\n{ACCOUNTS}"
    ));
    assert!(rig.cli(&run).status.success());
    assert_eq!(rig.model_calls().len(), 4);
}

#[test]
fn a_yes_to_every_run_that_ends_starts_nothing_that_still_waits() {
    let mut rig = Rig::new();
    rig.env.push(("MY_KEY".into(), KEY.into()));
    rig.config(&format!("[limits]\nmax_provider_workers = 1\n{ACCOUNTS}"));
    let mut c = rig.serve();
    let paid = json!({"provider": "codex-api", "paid": "codex-api", "session": "s1"});
    let mut every = paid.clone();
    every["standing"] = json!({});
    let first = c.run("FAKE=gate", every.clone());
    crate::rig::eventually("codex works", || rig.model_calls().len() == 1);
    // Behind it: on the same yes for a place and after the run itself, on a yes
    // to this run alone, and on a yes of another session.
    let waits = c.run("waits", every.clone());
    c.until(|n| n.to_string().contains("all places for codex-api"));
    let mut after = every.clone();
    after["continue_run"] = json!(first);
    let follows = c.run("follows", after);
    let own = c.run("own", paid);
    let mut other = every.clone();
    other["session"] = json!("s2");
    let elsewhere = c.run("elsewhere", other);
    let ms = || {
        let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        since.unwrap().as_millis() as i64
    };
    let given = ms();
    let stopped = c.call(
        "agent.withdraw",
        json!({"session": "s1", "account": "codex-api"}),
    );
    let mut ids: Vec<_> = stopped.unwrap()["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].clone())
        .collect();
    ids.sort_by_key(|id| id.to_string());
    let mut want = vec![json!(waits), json!(follows)];
    want.sort_by_key(|id| id.to_string());
    assert_eq!(ids, want);
    // A yes that ended while the run waited.
    let mut ended = every.clone();
    ended["standing"]["until"] = json!(oms_core::now());
    let late = c.run("late", ended);
    rig.put("open", "");
    for id in [&first, &own, &elsewhere] {
        assert_eq!(c.wait(id)["status"], "succeeded", "{id}");
    }
    for (id, why) in [
        (&waits, "withdrew"),
        (&follows, "withdrew"),
        (&late, "ended before"),
    ] {
        let run = c.wait(id);
        assert_eq!(kind(&run), "billing_blocked", "{run}");
        assert!(
            run["error"]["message"].as_str().unwrap().contains(why),
            "{run}"
        );
        assert_eq!(run["started_at"], Value::Null, "{run}");
        let started =
            |n: &Value| n["method"] == "agent.started" && n["params"]["run"]["id"] == json!(id);
        assert!(!c.notices.iter().any(started), "{run}");
    }
    assert_eq!(rig.model_calls().len(), 3);
    // Sent on the yes before the withdrawal, and taken on after it: it never starts,
    // however late it comes. A yes given after the withdrawal holds.
    for (task, at, status) in [
        ("sent before", given, "failed"),
        ("new yes", ms(), "succeeded"),
    ] {
        let mut run = every.clone();
        run["standing"]["given_ms"] = json!(at);
        let run = c.finish(task, run);
        assert_eq!(run["status"], status, "{run}");
        assert_eq!(run["started_at"].is_null(), status == "failed", "{run}");
    }
    assert_eq!(rig.model_calls().len(), 4);
}

#[test]
fn unnamed_parallel_workers_stay_on_the_first_plan_without_fallbacks() {
    let rig = Rig::new();
    rig.config(
        "order = [\"codex\", \"claude\"]\n[limits]\nmax_fallbacks = 0\nmax_provider_workers = 1\n",
    );
    let mut c = rig.serve();
    let first = c.run("FAKE=gate", json!({"provider": "codex"}));
    crate::rig::eventually("codex works", || rig.model_calls().len() == 1);
    let second = c.run("second", json!({}));
    let third = c.run("third", json!({}));
    for id in [&second, &third] {
        c.until(|n| {
            n["params"]["id"] == json!(id) && n.to_string().contains("all places for codex")
        });
    }
    assert_eq!(rig.model_calls().len(), 1);
    rig.put("open", "");
    for id in [&first, &second, &third] {
        let run = c.wait(id);
        assert_eq!(run["status"], "succeeded", "{run}");
        assert_eq!(run["provider"], "codex", "{run}");
    }
    let calls = rig.model_calls();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|call| call.starts_with("codex exec")));
}

#[test]
fn a_login_that_becomes_paid_while_a_run_waits_is_not_used() {
    let rig = Rig::new();
    rig.config(
        "[billing]\nsubscription_only = false\nallow_metered_api = true\n\
         [limits]\nmax_provider_workers = 1\n",
    );
    let mut c = rig.serve();
    let first = c.run("FAKE=gate", json!({"provider": "codex"}));
    crate::rig::eventually("codex works", || rig.model_calls().len() == 1);
    let second = c.run("second", json!({"provider": "codex"}));
    c.until(|n| n.to_string().contains("all places for codex"));
    rig.put(
        "codex.account",
        r#"{"id":2,"result":{"account":{"type":"apiKey"}}}"#,
    );
    rig.put("open", "");
    assert_eq!(c.wait(&first)["status"], "succeeded");
    let run = c.wait(&second);
    assert_eq!(kind(&run), "billing_blocked", "{run}");
    assert_eq!(rig.model_calls().len(), 1);
}

#[test]
fn waiting_refreshes_share_one_reading_and_a_later_one_reads_anew() {
    let rig = Rig::new();
    fs::create_dir(rig.home.join("real")).unwrap();
    fs::rename(rig.home.join("bin/codex"), rig.home.join("real/codex")).unwrap();
    rig.program(
        "bin/codex",
        "#!/bin/sh\ncase $1 in --version) echo x >>\"$HOME/looks\"\n\
         while [ -e \"$HOME/hold\" ]; do sleep 0.02; done ;; esac\n\
         exec \"$HOME/real/codex\" \"$@\"\n",
    );
    let looks = || rig.read("looks").lines().count();
    let mut c = rig.serve();
    rig.put("hold", "");
    let refresh = json!({"refresh": true});
    // Early in a second, so that the first reading ends in the one they ask in.
    crate::rig::eventually("a second begins", || {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap();
        now.subsec_millis() < 100
    });
    let mut asked = vec![c.send("providers.list", refresh.clone())];
    crate::rig::eventually("the first probe began", || looks() == 1);
    asked.extend((0..6).map(|_| c.send("providers.list", refresh.clone())));
    std::thread::sleep(std::time::Duration::from_millis(300));
    fs::remove_file(rig.home.join("hold")).unwrap();
    for id in asked {
        assert!(c.reply(id.into())["result"].is_object());
    }
    // The one that was under way, and at most one more for all that asked meanwhile.
    let before = looks();
    assert!(before <= 2, "{before} probes");

    // Within the same second too, a later question is not answered by that reading.
    turns_into_a_key(&rig);
    let now = c.call("providers.list", refresh).unwrap();
    assert_eq!(looks(), before + 1);
    let mut all = now["providers"].as_array().unwrap().iter();
    let codex = all.find(|p| p["id"] == "codex").unwrap();
    assert_eq!(codex["billing"], "metered", "{codex}");
}

/// A plan login that turns into an API key after OMS last looked.
fn turns_into_a_key(rig: &Rig) {
    rig.put(
        "codex.account",
        r#"{"id":2,"result":{"account":{"type":"apiKey"}}}"#,
    );
}

#[test]
fn a_login_that_became_a_key_since_the_last_look_is_not_used() {
    let rig = Rig::new();
    let mut c = rig.serve();
    // The reading is cached for minutes, as the Pi panel's refresh leaves it.
    c.call("providers.list", json!({})).unwrap();
    turns_into_a_key(&rig);
    let id = c.run("x", json!({"provider": "codex"}));
    assert_eq!(kind(&c.wait(&id)), "billing_blocked");
    assert_eq!(rig.model_calls(), [""; 0]);

    // The same while the run waits for a place held by another provider.
    rig.put(
        "codex.account",
        r#"{"id":2,"result":{"account":{"type":"chatgpt","planType":"pro"}}}"#,
    );
    rig.config("[limits]\nmax_parallel_workers = 1\n");
    // A key reading is shared for 15 s only; this session starts later than that.
    let _ = fs::remove_dir_all(rig.home.join(".local/state/oms/cache"));
    let mut c = rig.serve();
    let held = c.run("FAKE=gate", json!({"provider": "claude"}));
    crate::rig::eventually("claude works", || rig.model_calls().len() == 1);
    let queued = c.run("second", json!({"provider": "codex"}));
    c.call("providers.list", json!({})).unwrap();
    turns_into_a_key(&rig);
    rig.put("open", "");
    assert_eq!(c.wait(&held)["status"], "succeeded");
    assert_eq!(kind(&c.wait(&queued)), "billing_blocked");
    assert_eq!(rig.model_calls().len(), 1);

    // After a run on it, routing reads a login anew for the next one. A previewed route
    // is read once more before its call all the same; no other start waits for that.
    fs::remove_file(rig.home.join("codex.account")).unwrap();
    c.call("providers.list", json!({"refresh": true})).unwrap();
    let review = |more: Value| json!({"action": "review", "provider": "codex", "model": "gpt-9-sol", "requirements": more});
    let mut preview = review(json!({}));
    (preview["task"], preview["cwd"]) = (json!("look"), json!(rig.repo));
    preview["details"] = json!(true);
    let route = c.call("route.resolve", preview).unwrap()["routes"][0]["route_id"].take();
    let looks = || rig.read("calls").matches("codex --version").count();
    for (requirements, expected) in [(json!({"route_id": route}), 2), (json!({}), 1)] {
        fs::remove_file(rig.home.join("open")).unwrap();
        let calls = rig.model_calls().len();
        let held = c.run("FAKE=gate", json!({"provider": "codex"}));
        crate::rig::eventually("codex works", || rig.model_calls().len() > calls);
        let queued = c.run("look", review(requirements));
        let before = looks();
        rig.put("open", "");
        for id in [&held, &queued] {
            assert_eq!(c.wait(id)["status"], "succeeded");
        }
        assert_eq!(looks() - before, expected);
    }
}

#[test]
fn a_probe_that_fails_does_not_make_a_key_account_free_to_pick() {
    let mut rig = Rig::new();
    rig.env.push(("MY_KEY".into(), KEY.into()));
    // The probe never answers.
    rig.env.push(("OMS_PROBE_SECS".into(), "3".into()));
    rig.config(
        "order = [\"codex-api\", \"agy\"]\n[billing]\nsubscription_only = false\n\
         require_paid_confirmation = false\n\
         [accounts.codex-api]\nprovider = \"codex\"\nkey_env = \"MY_KEY\"\n",
    );
    rig.put("codex.account", r#"{"id":9,"result":{}}"#);
    let mut c = rig.serve();
    let run = c.finish("x", json!({}));
    assert_eq!(run["provider"], "agy", "{run}");
    let error = c.try_run("x", json!({"provider": "codex-api"}));
    assert!(error.is_err(), "{error:?}");
    assert!(!rig.model_calls().iter().any(|l| l.starts_with("codex")));
}

#[test]
fn a_paid_account_is_not_asked_about_when_nothing_new_would_run() {
    let mut rig = Rig::new();
    rig.env.push(("MY_KEY".into(), KEY.into()));
    rig.config(ACCOUNTS);
    let mut c = rig.serve();
    let paid = json!({"provider": "codex-api", "paid": "codex-api"});
    // An identical request joins the run that works.
    let id = c.run("same FAKE=slow", paid.clone());
    let twin = c.try_run("same FAKE=slow", json!({"provider": "codex-api"}));
    assert_eq!(twin.unwrap()["run"]["id"], json!(id));
    c.wait(&id);
    for _ in 0..2 {
        assert_eq!(c.finish("FAKE=crash", paid.clone())["status"], "failed");
    }
    // No question that ends in a refusal: the limit comes first, with or without consent.
    for extra in [json!({"provider": "codex-api"}), paid] {
        let error = c.try_run("FAKE=crash", extra).unwrap_err();
        assert_eq!(error["data"]["kind"], "limit_reached", "{error}");
    }
}

#[test]
fn consent_without_a_named_provider_counts_nowhere() {
    let mut rig = Rig::new();
    rig.env.push(("MY_KEY".into(), KEY.into()));
    rig.config(&format!(
        "order = [\"codex\"]\n[billing]\nsubscription_only = false\nallow_metered_api = true\n\
         [limits]\nmax_provider_workers = 1\n{ACCOUNTS}"
    ));
    let mut c = rig.serve();
    let first = c.run("FAKE=gate", json!({"provider": "codex"}));
    crate::rig::eventually("codex works", || rig.model_calls().len() == 1);
    let second = c.run("second", json!({"paid": "codex"}));
    c.until(|n| n.to_string().contains("all places for codex"));
    turns_into_a_key(&rig);
    rig.put("open", "");
    assert_eq!(c.wait(&first)["status"], "succeeded");
    let run = c.wait(&second);
    assert_eq!(kind(&run), "billing_blocked", "{run}");
    assert_eq!(rig.model_calls().len(), 1);
}

#[test]
fn a_paid_account_without_a_key_variable_opens_its_cli_only_on_a_terminal() {
    let rig = Rig::new();
    rig.put("acc/.keep", "");
    rig.config("[accounts.codex-home]\nprovider = \"codex\"\nhome = \"~/acc\"\nmetered = true\n");
    let out = rig.cli(&["cli", "codex-home", "exec", "x"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("paid per use"),
        "{out:?}"
    );
    assert_eq!(rig.model_calls(), [""; 0]);
}

#[test]
fn a_key_passed_on_to_a_plan_login_makes_it_a_paid_one() {
    let mut rig = Rig::new();
    rig.env.push(("CODEX_API_KEY".into(), KEY.into()));
    let billing = |rig: &Rig| rig.json(&["status"])["providers"][0]["billing"].clone();
    // Kept from workers, it changes nothing.
    assert_eq!(billing(&rig), "subscription");
    rig.config(
        "pass_env = [\"CODEX_API_KEY\"]\n\
         [billing]\nsubscription_only = false\nallow_metered_api = true\n",
    );
    assert_eq!(billing(&rig), "metered");
    let mut c = rig.serve();
    assert_eq!(c.finish("x", json!({}))["provider"], "claude");
    let error = c.try_run("x", json!({"provider": "codex"})).unwrap_err();
    assert_eq!(error["data"]["paid"]["account"], "codex");
}

#[test]
fn a_providers_own_cli_opens_as_an_account() {
    let mut rig = Rig::new();
    rig.config(ACCOUNTS);
    let shim = "#!/bin/sh\necho \"$0 $*\"\nenv\n";
    for name in ["codex", "claude"] {
        rig.uninstall(name);
        rig.program(&format!("bin/{name}"), shim);
    }
    let shown = |rig: &Rig, args: &[&str]| {
        let out = rig.cli(args);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    rig.env.push(("OPENAI_API_KEY".into(), "stray".into()));
    rig.env.push(("EDITOR".into(), "vi".into()));
    let work = shown(&rig, &["cli", "codex-work", "login", "--device-auth"]);
    assert!(work.contains("codex login --device-auth"), "{work}");
    assert!(work.contains("accounts/codex-work") && work.contains("EDITOR=vi"));
    assert!(!work.contains("stray"));
    // The login a CLI has by itself runs as if OMS were not there.
    let plain = shown(&rig, &["cli", "codex", "login"]);
    assert!(plain.contains("stray") && !plain.contains("CODEX_HOME"));

    assert!(!rig.cli(&["cli", "claude-api"]).status.success());
    rig.env.push(("MY_KEY".into(), KEY.into()));
    // An agent's shell has no terminal, and its user has not agreed to anything.
    let out = rig.cli(&["cli", "claude-api", "-p", "x"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("billing_blocked"));
    assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
    let off = "[billing]\nrequire_paid_confirmation = false\n";
    rig.config(&format!("{off}{ACCOUNTS}"));
    let paid = shown(&rig, &["cli", "claude-api", "-p", "x"]);
    assert!(paid.contains(&format!("ANTHROPIC_API_KEY={KEY}")));
    assert!(!paid.contains("MY_KEY="));
}

#[test]
fn a_broken_config_is_an_error_everywhere() {
    let rig = Rig::new();
    rig.config("[billing]\nallow_metered = true\n");
    let out = rig.cli(&["status"]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("allow_metered"),
        "{out:?}"
    );
    let mut c = rig.serve_raw();
    let error = c
        .call(
            "initialize",
            json!({"protocol_version": oms_core::PROTOCOL_VERSION}),
        )
        .unwrap_err();
    assert!(error["message"].as_str().unwrap().contains("allow_metered"));
    for (invalid, hint) in [
        (
            "# saved setting\n[notify]\ndesktop = true\n[billing]\nsubscription_only=true\n",
            "- [notify]",
        ),
        (
            "# inline\nnotify = { desktop = 'never_echo_value' }\n",
            "no replacement",
        ),
        (
            "[billing]\nsubscripton_only = 'never_echo_value'\n",
            "- subscripton_only\n+ subscription_only",
        ),
        (
            "[billing]\nsubscription_only = 'never_echo_value, expected fake'\n",
            "expected a boolean",
        ),
        (
            "# setting\nhud = 'never_echo_value'\n",
            "expected one of `auto`",
        ),
        (
            "[limits]\nmax_global_workers = -1234567\n",
            "expected usize",
        ),
    ] {
        rig.config(invalid);
        let out = rig.cli(&["status"]);
        let why = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success());
        assert!(
            why.contains("config.toml: TOML parse error at line 2") && why.contains(hint),
            "{why}"
        );
        assert!(
            !why.contains("never_echo_value") && !why.contains("-1234567") && !why.contains("fake"),
            "{why}"
        );
        assert_eq!(rig.read(".config/oms/config.toml"), invalid);
        let mut c = rig.serve_raw();
        let e = c
            .call(
                "initialize",
                json!({"protocol_version":oms_core::PROTOCOL_VERSION}),
            )
            .unwrap_err();
        assert!(e["message"].as_str().unwrap().contains(hint), "{e}");
        assert!(
            !e.to_string().contains("never_echo_value") && !e.to_string().contains("-1234567"),
            "{e}"
        );
    }
    rig.config("[billing]\nstrict_no_overag = true\n[notify]\ndesktop = false\n");
    let out = rig.cli(&["status"]);
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(
        why.contains("+ strict_no_overage") && !why.contains("- [notify]"),
        "{why}"
    );
    assert!(rig.model_calls().is_empty());
}

#[test]
fn an_install_uses_one_store_and_leaves_what_is_not_its_own() {
    let rig = Rig::new();
    rig.put(".oms/state.json", "other");
    rig.put(".config/oms/other", "mine");
    rig.json(&["run", "x"]);
    assert!(rig.home.join(".local/state/oms/runs").is_dir());
    assert_eq!(rig.read(".oms/state.json"), "other");
    assert_eq!(rig.read(".config/oms/other"), "mine");
    assert_eq!(rig.git(&["status", "--porcelain"]), "");
}

/// Starts of provider CLIs so far; no run was made, so every line is a probe.
fn probes(rig: &Rig) -> usize {
    rig.read("calls").lines().count()
}

/// Every core asks at once for the providers; returns the starts it took.
fn ask_together(rig: &Rig, cores: &mut [crate::rig::Client], refresh: bool) -> usize {
    let before = probes(rig);
    let ids: Vec<_> = (cores.iter_mut())
        .map(|c| c.send("providers.list", json!({"refresh": refresh})))
        .collect();
    for (c, id) in cores.iter_mut().zip(ids) {
        c.reply(json!(id));
    }
    probes(rig) - before
}

#[test]
fn sessions_share_what_one_of_them_read_about_the_providers() {
    let alone = Rig::new();
    let one = ask_together(&alone, &mut [alone.serve()], false);
    assert!(one > 0);

    // Each from a login of its own, as over ssh.
    let mut rig = Rig::new();
    let mut cores = Vec::new();
    for login in 0..4 {
        rig.env.push(("XDG_SESSION_ID".into(), login.to_string()));
        cores.push(rig.serve());
    }
    let at_once = ask_together(&rig, &mut cores, false);
    assert_eq!(at_once, one, "four sessions cost what one costs");
    // Within the freshness time nothing is started again, by anyone.
    assert_eq!(ask_together(&rig, &mut cores, false), 0);
    // `refresh` asks at once; a reading begun before the question does not answer it,
    // so the cores that ask a moment apart may each cause a probe, but not all of them.
    let asked = ask_together(&rig, &mut cores, true);
    assert!((one..one * 3).contains(&asked), "{asked}");
    // A session with other billing settings is not given the reading of these.
    rig.config("[billing]\nallow_credit_overage = true\n");
    let mut other = [rig.serve()];
    assert!(ask_together(&rig, &mut other, false) > 0);

    // What only the project, the shell or the terminal differ in is the same login:
    // sessions in other directories, inside tmux or not, over ssh or not, share.
    let mut rig = Rig::new();
    rig.config("pass_env = [\"SSH_*\"]\n");
    let shells: [&[(&str, &str)]; 3] = [
        &[("SHLVL", "1"), ("LANG", "C.UTF-8")],
        &[
            ("TMUX", "/tmp/tmux-1/oms,7,0"),
            ("TMUX_PANE", "%3"),
            ("SHLVL", "3"),
            ("_", "/usr/bin/oms"),
            ("OLDPWD", "/"),
            ("WINDOWID", "41"),
            ("COLUMNS", "120"),
            ("LS_COLORS", "di=01;34"),
            ("TERM_PROGRAM", "tmux"),
            ("LC_TERMINAL", "iTerm2"),
            ("VIRTUAL_ENV", "/w/venv"),
        ],
        &[
            ("SSH_CLIENT", "192.0.2.1 50000 22"),
            ("SSH_CONNECTION", "192.0.2.1 50000 192.0.2.2 22"),
            ("SSH_TTY", "/dev/pts/9"),
            ("SSH_AUTH_SOCK", "/tmp/ssh-x/agent.1"),
            ("LC_TERMINAL", "other"),
            ("LC_TERMINAL_VERSION", "3.5"),
            ("LANG", "ko_KR.UTF-8"),
            ("CONDA_PREFIX", "/w/conda"),
            ("OMS_DEPTH", "1"),
        ],
    ];
    let mut cores = Vec::new();
    for (n, vars) in shells.iter().enumerate() {
        let (repo, env) = (rig.repo.clone(), rig.env.len());
        rig.repo = rig.home.join(format!("project{n}"));
        std::fs::create_dir_all(&rig.repo).unwrap();
        let pwd = rig.repo.display().to_string();
        rig.env.push(("PWD".into(), pwd));
        rig.env
            .extend(vars.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        cores.push(rig.serve());
        (rig.repo, _) = (repo, rig.env.truncate(env));
    }
    let three = ask_together(&rig, &mut cores, false);
    assert_eq!(
        three, one,
        "three sessions in three terminals cost what one costs"
    );
    // So does `doctor` in a login terminal of its own.
    let mut doctor = rig.command();
    doctor.arg("doctor").current_dir(&rig.home);
    doctor.envs([
        ("LC_TERMINAL", "x"),
        ("SSH_TTY", "/dev/pts/1"),
        ("SHLVL", "1"),
    ]);
    let shown = String::from_utf8(doctor.output().unwrap().stdout).unwrap();
    assert!(
        shown.contains(" s ago") && !shown.contains("not read yet"),
        "{shown}"
    );
    // `status` asks anew whatever is kept, and `doctor`, from another terminal, shows
    // what it read without asking.
    let alone = Rig::new();
    let oms = |vars: &[(&str, &str)], verb: &str| {
        let out = alone
            .command()
            .arg(verb)
            .envs(vars.iter().copied())
            .output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    };
    let shell = [
        ("TMUX", "/tmp/tmux-1/default,7,0"),
        ("LC_TERMINAL", "x"),
        ("USER", "someone"),
    ];
    assert!(oms(&shell, "doctor").contains("not read yet"));
    oms(&shell, "status");
    let asked = probes(&alone);
    assert!(asked > 0);
    oms(&shell, "status");
    assert!(probes(&alone) > asked, "status asks anew");
    let asked = probes(&alone);
    // A login shell hands on the same variables in another order: HOME comes last here.
    let doctor = std::process::Command::new("env")
        .env_clear()
        .envs(
            alone
                .command()
                .get_envs()
                .filter_map(|(k, v)| Some((k, v?)))
                .filter(|(k, _)| *k != "HOME"),
        )
        .envs([
            ("SSH_TTY", "/dev/pts/2"),
            ("LANG", "C.UTF-8"),
            ("USER", "someone"),
        ])
        .arg(format!("HOME={}", alone.home.display()))
        .args([env!("CARGO_BIN_EXE_oms"), "doctor"])
        .current_dir(&alone.home)
        .output();
    let read = String::from_utf8(doctor.unwrap().stdout).unwrap();
    assert!(
        read.contains(" s ago") && !read.contains("not read yet"),
        "{read}"
    );
    // Only its own look at Pi as a tool.
    let calls = alone.read("calls");
    let new: Vec<_> = calls.lines().skip(asked).collect();
    assert_eq!(new, ["pi --version"]);
    // Another CODEX_HOME is another login, of codex only.
    let codex = rig.home.join("other-codex").display().to_string();
    rig.env.push(("CODEX_HOME".into(), codex));
    let before = rig.read("calls").lines().count();
    let mut apart = [rig.serve()];
    assert!(ask_together(&rig, &mut apart, false) > 0);
    let calls = rig.read("calls");
    let new: Vec<_> = calls.lines().skip(before).collect();
    assert!(new.iter().all(|l| l.starts_with("codex")), "{new:?}");
}

#[test]
fn a_group_keeps_the_billing_rules_of_each_run() {
    let rig = Rig::new();
    rig.put(
        "codex.account",
        r#"{"id":2,"result":{"account":{"type":"apiKey"}}}"#,
    );
    let mut c = rig.serve();
    let ask = json!({"action": "ask", "task": "x", "cwd": rig.repo});
    let params = json!({"request": ask, "accounts": ["codex", "agy"]});
    let done = crate::workers::group(&mut c, "agent.independent", params).unwrap();
    // The paid account is refused and nothing stands in for it.
    let parts = &done["group"]["parts"];
    assert_eq!(parts[0]["error"]["kind"], "billing_blocked", "{done}");
    assert_eq!(parts[0]["runs"], json!([]));
    // A named account without a model never gets an excluded one.
    assert_eq!(done["runs"][0]["model"], "gemini-9-neon");
    let write =
        json!({"action": "delegate", "task": "FAKE=put", "cwd": rig.repo, "provider": "codex"});
    let tasks = json!([{"task": "PUT=a"}, {"task": "PUT=b"}]);
    let done = crate::workers::group(
        &mut c,
        "agent.batch",
        json!({"request": write, "tasks": tasks}),
    )
    .unwrap();
    for part in done["group"]["parts"].as_array().unwrap() {
        assert_eq!(
            (kind(part), &part["runs"]),
            ("billing_blocked", &json!([])),
            "{done}"
        );
    }
    assert_eq!(done["group"]["combined"]["patch"], Value::Null);
    // A yes to pay is for one run alone: a group that brings one is refused whole.
    let mut paid = json!({"action": "ask", "task": "x", "cwd": rig.repo, "paid": "codex"});
    let accounts = json!(["codex", "claude"]);
    let mut standing = write.clone();
    standing["paid"] = json!("codex");
    standing["standing"] = json!({});
    for (method, params) in [
        (
            "agent.independent",
            json!({"request": paid.clone(), "accounts": accounts}),
        ),
        ("agent.batch", json!({"request": standing, "tasks": tasks})),
    ] {
        let refused = c.call(method, params).unwrap_err();
        assert_eq!(
            refused["data"]["kind"], "billing_blocked",
            "{method}: {refused}"
        );
    }
    paid.as_object_mut().unwrap().remove("paid");
    paid["standing"] = json!({});
    let refused = c.call(
        "agent.independent",
        json!({"request": paid, "accounts": ["agy", "claude"]}),
    );
    assert_eq!(refused.unwrap_err()["data"]["kind"], "billing_blocked");
    assert_eq!(rig.model_calls().len(), 1, "only agy answered");
}

#[test]
fn a_group_reads_only_logins_it_may_use_and_each_again_before_its_call() {
    let mut rig = Rig::new();
    rig.env.push(("MY_KEY".into(), KEY.into()));
    rig.config(&format!("[limits]\nmax_parallel_workers = 1\n{ACCOUNTS}"));
    // Notes for which login codex is called; its own has no directory set.
    let (bin, own) = (rig.home.join("bin/codex"), rig.home.join("own-codex"));
    fs::create_dir(&own).unwrap();
    fs::rename(&bin, own.join("codex")).unwrap();
    let noted = "#!/bin/sh\necho \"${CODEX_HOME##*/}\" >>~/logins\nexec ~/own-codex/codex \"$@\"\n";
    rig.program("bin/codex", noted);
    let logins = || {
        let mut all: Vec<_> = rig.read("logins").lines().map(String::from).collect();
        all.dedup();
        all
    };
    let mut c = rig.serve();
    let request = |task: &str, switched: &[&str]| {
        let ask = json!({"action": "ask", "task": task, "cwd": rig.repo, "accounts": switched});
        json!({"request": ask, "accounts": ["claude", "codex"]})
    };
    // A switch to a paid account leaves neither login of codex to look at.
    let paid = request("x", &["codex-api"]);
    let done = crate::workers::group(&mut c, "agent.independent", paid).unwrap();
    let parts = &done["group"]["parts"];
    assert_eq!(parts[0]["state"], "succeeded", "{done}");
    assert_eq!(kind(&parts[1]), "billing_blocked", "{done}");
    assert_eq!(logins(), [""; 0]);
    // One to a second plan has that one read, not the login it stands for.
    let plan = request("y", &["codex-work"]);
    let done = crate::workers::group(&mut c, "agent.independent", plan).unwrap();
    assert_eq!(done["runs"][1]["provider"], "codex-work", "{done}");
    assert_eq!(done["runs"][1]["status"], "succeeded", "{done}");
    assert_eq!(logins(), ["codex-work"]);

    // Admitted on the reading they share, it waits for the only place meanwhile.
    let before = rig.model_calls().len();
    let gate = request("FAKE=gate@claude", &[]);
    let started = c.call("agent.independent", gate).unwrap();
    assert_eq!(started["runs"].as_array().unwrap().len(), 2, "{started}");
    let called = || rig.model_calls().len() - before;
    crate::rig::eventually("claude works", || called() == 1);
    turns_into_a_key(&rig);
    rig.put("open", "");
    let id = json!({"id": started["group"]["id"], "wait": true});
    let done = c.call("agent.group", id).unwrap();
    assert_eq!(done["runs"][0]["status"], "succeeded", "{done}");
    assert_eq!(kind(&done["runs"][1]), "billing_blocked", "{done}");
    assert_eq!(called(), 1);
}

#[test]
fn a_run_goes_on_watching_its_plan_after_a_group_stops_reading_it() {
    let rig = Rig::new();
    let limits = |used: u32| {
        json!({"id": 3, "result": {"rateLimits": {"credits": {"hasCredits": true}, "primary":
            {"usedPercent": used, "windowDurationMins": 10080, "resetsAt": 4102444800u32}}}})
        .to_string()
    };
    rig.config("[billing]\nrecheck_secs = 1\n");
    rig.put("codex.limits", &limits(97));
    rig.put("ready", "");
    crate::workers::held(&rig, &["codex", "claude"]);
    let mut c = rig.serve();
    let id = c.run(
        "FAKE=editgate",
        json!({"provider": "codex", "mode": "write"}),
    );
    crate::rig::eventually("it is at work", || !rig.read("edited").is_empty());
    // One that ends leaves the reading to be made anew, so the group starts one.
    let other = c.finish("x", json!({"provider": "codex"}));
    assert_eq!(other["status"], "succeeded", "{other}");
    let before = crate::workers::readings(&rig).len();
    fs::remove_file(rig.home.join("ready")).unwrap();
    let ask = json!({"action": "ask", "task": "y", "cwd": rig.repo});
    let params = json!({"request": ask, "accounts": ["claude", "codex"]});
    let asked = c.send("agent.independent", params);
    crate::rig::eventually("both logins are asked", || {
        crate::workers::readings(&rig).len() == before + 2
    });
    crate::workers::stopped_reading(&rig, &mut c, asked);
    // The plan fills up: credits would pay for what the run does from here.
    rig.put("codex.limits", &limits(98));
    rig.put("ready", "");
    let run = c.wait(&id);
    assert_eq!(kind(&run), "quota_exhausted", "{run}");
}

#[test]
fn a_scoped_spec_selects_the_live_middle_model_without_overriding_a_request() {
    let rig = Rig::new();
    let models: Vec<_> = ["gpt-9-sol", "gpt-9-terra", "gpt-9-luna"]
        .into_iter()
        .map(|slug| json!({"slug": slug, "visibility":"list", "supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"}]}))
        .collect();
    rig.put("codex.models", &json!({"models":models}).to_string());
    rig.config("order = [\"codex\"]\n");
    let mut c = rig.serve();
    for (profile, model, effort) in [
        ("fast", "gpt-9-luna", "low"),
        ("scoped", "gpt-9-terra", "medium"),
        ("balanced", "gpt-9-sol", "medium"),
    ] {
        let plan = c
            .call(
                "route.resolve",
                json!({"action":"delegate", "profile":profile, "task":"same task", "cwd":rig.repo}),
            )
            .unwrap();
        let choice = &plan["choices"][0];
        assert_eq!(choice["model"]["id"], model, "{plan}");
        assert_eq!(choice["effort"], effort, "{plan}");
    }
    // Missing extreme levels should not turn quality-first into the lowest
    // reasoning level, or a quick lookup into a deep one.
    for (profile, preference) in [("deep", "balanced"), ("fast", "quality-first")] {
        let plan = c.call("route.resolve", json!({"action":"ask", "profile":profile, "provider":"codex", "model":"gpt-9-sol", "requirements":{"preference":preference}, "task":"same task", "cwd":rig.repo})).unwrap();
        assert_eq!(plan["choices"][0]["effort"], "medium", "{plan}");
    }
    for action in ["delegate", "review"] {
        let plan = c
            .call(
                "route.resolve",
                json!({"action":action,"task":"same task", "cwd":rig.repo}),
            )
            .unwrap();
        assert_eq!(plan["choices"][0]["model"]["id"], "gpt-9-terra", "{plan}");
        assert_eq!(plan["choices"][0]["effort"], "medium");
    }
    let plan = c.call("route.resolve", json!({"action":"ask", "profile":"scoped", "task":"same task", "provider":"codex", "model":"gpt-9-sol", "effort":"low", "cwd":rig.repo})).unwrap();
    assert_eq!(plan["choices"][0]["model"]["id"], "gpt-9-sol");
    assert_eq!(plan["choices"][0]["effort"], "low");
    let cli = rig.cli(&["run", "--dry-run", "--profile", "scoped", "x"]);
    assert!(
        cli.status.success() && String::from_utf8_lossy(&cli.stdout).contains("gpt-9-terra"),
        "{cli:?}"
    );
}

#[test]
fn a_broker_cannot_automatically_reuse_an_older_origin_release() {
    let rig = Rig::new();
    rig.config("order = [\"kiro\", \"claude\"]\n");
    rig.put("claude.models", &json!({"type":"control_response","response":{"request_id":"0","response":{"models":[{"value":"sonnet","displayName":"Sonnet 9.1"}]}}}).to_string());
    let mut c = rig.serve();
    let mut req = json!({"action":"ask","task":"explain", "cwd":rig.repo,"details":true});
    let plan = c.call("route.resolve", req.clone()).unwrap();
    assert_eq!(plan["choices"][0]["provider"], "claude", "{plan}");
    req["provider"] = json!("kiro");
    let plan = c.call("route.resolve", req.clone()).unwrap();
    assert!(plan["refusal"].is_string(), "{plan}");
    assert!(
        plan["routes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["model"] == "claude-sonnet-9" && r["automatic_exclusion"].is_string()),
        "{plan}"
    );
    req["model"] = json!("claude-sonnet-9");
    let plan = c.call("route.resolve", req).unwrap();
    assert_eq!(
        plan["choices"][0]["model"]["id"], "claude-sonnet-9",
        "{plan}"
    );
}

#[test]
fn superseded_models_are_removed_from_the_catalog_and_routing() {
    let rig = Rig::new();
    let old = "gpt-9.9-sol";
    let newest = "gpt-9.10-sol";
    let kept = [
        newest,
        "gpt-9.8-sol-mini",
        "gpt-9.8-sol-max",
        "other-9.9-sol",
    ];
    let models: Vec<_> = std::iter::once(old)
        .chain(kept)
        .map(|id| {
            json!({"slug": id, "visibility": "list",
            "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}]})
        })
        .collect();
    rig.put("codex.models", &json!({"models": models}).to_string());
    // Prefer the old ID in every automatic profile, if it is still known.
    rig.config(&format!(
        "order = [\"codex\"]\n[providers.codex]\nfast = [\"{old}\", \"{newest}\"]\nbalanced = [\"{old}\", \"{newest}\"]\ndeep = [\"{old}\", \"{newest}\"]\n"
    ));
    let check_catalog = |models: &Value| {
        let mut ids: Vec<_> = models
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        let mut expected = kept;
        ids.sort_unstable();
        expected.sort_unstable();
        assert_eq!(ids, expected, "{models}");
    };
    for args in [&["models", "codex"][..], &["models", "codex", "--all"]] {
        check_catalog(&rig.json(args)[0]["models"]);
        let out = rig.cli(args);
        assert!(out.status.success(), "{out:?}");
        let view = String::from_utf8(out.stdout).unwrap();
        assert!(!view.contains(old), "{view}");
        assert!(view.contains(newest), "{view}");
        if args.contains(&"--all") {
            for id in kept {
                assert!(view.contains(id), "{view}");
            }
        }
    }
    let mut c = rig.serve();
    let listed = c.call("providers.list", json!({"refresh": true})).unwrap();
    check_catalog(&listed["providers"][0]["models"]);
    let shelf = &listed["models"][0];
    assert_eq!(shelf["id"], "codex");
    for view in [&shelf["all"], &shelf["lines"]] {
        assert!(!view.to_string().contains(old), "{view}");
        assert!(view.to_string().contains(newest), "{view}");
    }
    for profile in ["fast", "scoped", "balanced", "deep"] {
        let plan = c
            .call(
                "route.resolve",
                json!({"action": "ask", "task": "x",
            "profile": profile, "cwd": rig.repo}),
            )
            .unwrap();
        assert_eq!(plan["choices"][0]["provider"], "codex", "{plan}");
        assert_eq!(plan["choices"][0]["model"]["id"], newest, "{plan}");
        assert!(!plan.to_string().contains(old), "{plan}");
    }
    let refused = c
        .try_run("x", json!({"provider": "codex", "model": old}))
        .unwrap_err();
    assert_eq!(refused["data"]["kind"], "unsupported_model", "{refused}");
    assert!(rig.model_calls().is_empty());
}

#[test]
fn softer_quota_headroom_breaks_an_equal_unnamed_delegate_tie() {
    let rig = Rig::new();
    rig.config("order = [\"codex\", \"agy\"]\n");
    // 75% versus AGY's 0.95 remaining is exactly the 20-point boundary.
    rig.put(
        "codex.limits",
        r#"{"id":3,"result":{"rateLimits":{"primary":{"usedPercent":25,"windowDurationMins":10080,"resetsAt":4102444800},"credits":{"hasCredits":false}}}}"#,
    );
    let agy_usage = |gemini_left: f64, three_p_left: f64| {
        json!({"status":"SUCCESS","command":{"data":{"groups":[
            {"buckets":[{"id":"gemini-weekly","remaining_fraction":gemini_left,"reset_time":"2099-01-01T00:00:00Z"}]},
            {"buckets":[{"id":"3p-weekly","remaining_fraction":three_p_left,"reset_time":"2099-01-01T00:00:00Z"}]}
        ]}}})
        .to_string()
    };
    rig.put("agy.usage", &agy_usage(0.95, 0.05));
    let mut c = rig.serve();
    let resolve = |c: &mut crate::rig::Client| {
        c.call(
            "route.resolve",
            json!({"action": "delegate", "task": "x", "cwd": rig.repo}),
        )
        .unwrap()
    };
    let plan = resolve(&mut c);
    assert_eq!(plan["choices"][0]["provider"], "agy", "{plan}");
    assert_eq!(plan["choices"][1]["provider"], "codex", "{plan}");
    let run = c.finish("x", json!({"action": "delegate"}));
    assert_eq!(run["provider"], "agy", "{run}");

    rig.put("agy.usage", &agy_usage(0.05, 0.95));
    c.call("providers.list", json!({"refresh": true})).unwrap();
    let plan = resolve(&mut c);
    assert_eq!(plan["choices"][0]["provider"], "codex", "{plan}");
    assert_eq!(plan["choices"][1]["provider"], "agy", "{plan}");
    let run = c.finish("x", json!({"action": "delegate"}));
    assert_eq!(run["provider"], "codex", "{run}");
}

#[test]
fn a_local_model_earns_unnamed_work_in_a_throwaway_repository() {
    let rig = Rig::new();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            use std::io::{Read, Write};
            let _ = stream.read(&mut [0; 1024]);
            let _ = write!(
                stream,
                "HTTP/1.0 200 OK\r\n\r\n{{\"data\":[{{\"id\":\"m\"}}]}}"
            );
        }
    });
    rig.config("[routing]\npreference = \"local-only\"\n");
    rig.put(
        "pi.models",
        &json!({"id":"1","data":{"models":[
            {"provider":"loop","id":"m","baseUrl":format!("http://127.0.0.1:{port}/v1"),"contextWindow":32768},
            {"provider":"openai-codex","id":"gpt-9","baseUrl":"https://chatgpt.com/backend-api","contextWindow":32768}
        ]}})
        .to_string(),
    );
    // A plan takes an ask without a look at Pi, whose model never ran.
    rig.config("");
    rig.json(&["status"]);
    rig.age("pi", 3_600);
    let calls = |rig: &Rig| rig.read("calls").matches("pi --mode rpc").count();
    let before = calls(&rig);
    assert!(rig.cli(&["run", "x"]).status.success());
    assert_eq!(calls(&rig), before);
    rig.config("[routing]\npreference = \"local-only\"\n");
    // It uses a tool and answers `text`, but changes no file.
    let reply = |text: &str| {
        rig.put("pi.reply", &format!(
            "{}\n{}\n",
            json!({"type":"tool_execution_start","toolCallId":"1","toolName":"read","args":{"path":"total.sh"}}),
            json!({"type":"message_end","message":{"role":"assistant","model":"loop/m","content":[{"type":"text","text":text}],"stopReason":"stop"}})
        ));
    };
    let asked = rig.model_calls().len();
    let plan = rig.cli(&["models", "--try", "openai-codex/gpt-9"]);
    assert!(!plan.status.success() && rig.model_calls().len() == asked);
    // Started from a Git hook of someone who signs commits.
    rig.put(
        ".gitconfig",
        "[commit]\ngpgsign = true\n[gpg]\nprogram = false\n",
    );
    rig.put("tmp/.keep", "");
    let head = rig.git(&["rev-parse", "HEAD"]);
    let attempt = |skills: bool| {
        let mut c = rig.command();
        c.env("GIT_DIR", rig.repo.join(".git"))
            .env("TMPDIR", rig.home.join("tmp"));
        c.args(["--json", "models", "--try", "loop/m"]);
        if skills {
            c.arg("--skills");
        }
        let out = c.output().unwrap();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let steps: Value = serde_json::from_slice(&out.stdout).unwrap();
        let ok: Vec<_> = (0..3).map(|i| steps[i]["ok"] == true).collect();
        (ok, steps)
    };
    let fast = json!({"action":"ask","profile":"fast","task":"x","cwd":rig.repo});
    reply("`s += $1` became `s = $1`, which is correct.\nRight, prints 31");
    let (ok, steps) = attempt(false);
    assert_eq!(ok, [false; 3], "{steps}");
    let refused = rig.serve().call("route.resolve", fast.clone()).unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("every result of it was rejected")
    );
    reply("Prints Ada Ada. The change keeps the last number only.\nWrong, prints 31");
    let (ok, steps) = attempt(false);
    assert_eq!(ok, [false, true, true], "{steps}");
    assert_eq!(steps[0]["why"], "its patch did not pass the check");
    assert_eq!(rig.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(rig.git(&["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_dir(rig.home.join("tmp")).unwrap().count(),
        1,
        "the repository is gone"
    );
    let mut projects = rig.command();
    projects
        .env("TMPDIR", rig.home.join("tmp"))
        .args(["--json", "projects"]);
    let projects = String::from_utf8(projects.output().unwrap().stdout).unwrap();
    assert!(
        projects.contains("repo") && !projects.contains("oms-try"),
        "{projects}"
    );
    // Only what it managed goes to it unnamed.
    let mut c = rig.serve();
    assert!(c.call("route.resolve", fast).is_ok());
    let route = |c: &mut crate::rig::Client, action: &str, mode: Option<&str>| {
        let ask = json!({"action":action,"mode":mode,"profile":"deep","task":"x","cwd":rig.repo});
        c.call("route.resolve", ask)
            .map(|plan| plan["choices"][0]["model"]["id"].clone())
    };
    assert_eq!(route(&mut c, "review", None).unwrap(), "loop/m");
    let refused = route(&mut c, "delegate", Some("write"))
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("no recent patch with a passing check"),
        "{refused}"
    );
    // Nor what was turned down since.
    c.call(
        "agent.verdict",
        json!({"id": steps[1]["run"], "verdict": "rejected"}),
    )
    .unwrap();
    let refused = route(&mut c, "review", None).unwrap_err().to_string();
    assert!(refused.contains("no recent review with tools"), "{refused}");
    // A short success never opens even a fast write. A structured response
    // can pass one exercise and leave the rest failed or blocked.
    let ask =
        json!({"action":"delegate","mode":"write","profile":"fast","task":"x","cwd":rig.repo});
    let refused = c.call("route.resolve", ask).unwrap_err().to_string();
    assert!(
        refused.contains("no recent patch with a passing check"),
        "{refused}"
    );
    reply(r#"{"errors":4, "ok":2}"#);
    let (_, skills) = attempt(true);
    let rows = skills.as_array().unwrap();
    assert_eq!(rows.len(), 9);
    let passed: Vec<_> = rows
        .iter()
        .filter(|r| r["ok"] == true)
        .map(|r| &r["kind"])
        .collect();
    assert_eq!(passed, [&json!("json")], "{skills}");
    assert_eq!(rows[5]["why"], "fewer than two tool calls");
    assert_eq!(rows[6]["tools"], 1);
    assert!(rows[6]["config"].is_string());
    assert!(rows[6]["input_tokens"].is_null());
    assert_eq!(rows[8]["why"], "no checked change to continue");
    let prompt = rig.read("task.pi");
    assert!(prompt.contains("Use the requested output format exactly"));
    assert!(!prompt.contains("Defects, one per line"));
    assert!(!prompt.contains("with evidence and limits"));

    let load = || rig.json(&["models", "--try", "loop/m", "--load"]);
    let before = rig.model_calls().len();
    reply("BUSY 3");
    let rounds = load();
    assert_eq!(rig.model_calls().len(), before + 15);
    for (i, n) in [1, 2, 4, 8].iter().enumerate() {
        assert_eq!(rounds[i]["requests"], *n);
        assert_eq!(rounds[i]["passed"], *n);
        assert_eq!(rounds[i]["results"].as_array().unwrap().len(), *n as usize);
        assert!(rounds[i]["server_interval"].is_null());
    }
    reply("WRONG");
    let failed = rig.cli(&["models", "--try", "loop/m", "--load"]);
    assert!(!failed.status.success());
    assert_eq!(
        rig.model_calls().len(),
        before + 16,
        "stop after a failed round"
    );
    assert_eq!(rig.git(&["status", "--porcelain"]), "");
}
