//! What may run at all: login, billing source, quota and fallback.
use crate::rig::Rig;
use serde_json::{Value, json};
use std::fs;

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
    // Limits that cannot be read are no proof of a covered run.
    rig.put("codex.limits", r#"{"id":3,"result":{}}"#);
    let out = rig.cli(&["run", "--provider", "codex", "v"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("billing_blocked"));
    // The same holds when the limit is only met during the run.
    rig.put("codex.limits", &limits(10, false));
    let run = rig.json(&["run", "FAKE=quota@codex"]);
    assert_eq!(run["run"]["error"]["kind"], "quota_exhausted");
    assert_eq!(rig.model_calls().len(), 4);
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
        assert!(env.contains("LANG=C.UTF-8") && env.contains("OMS_V2_DEPTH=1"));
    }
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
    // `openai` serves both plans and paid keys from one address; the login decides.
    rig.put(
        "pi.models",
        r#"{"id":"1","data":{"models":[{"provider":"openai","id":"gpt-9-sol","baseUrl":"https://api.openai.com/v1"}]}}"#,
    );
    for (kind, count) in [("api_key", 0), ("oauth", 1)] {
        rig.put(
            "pi.openai",
            &format!(r#"{{"status":"ready","authType":"{kind}"}}"#),
        );
        let found = rig.json(&["models", "pi"])[0]["models"].clone();
        assert_eq!(found.as_array().unwrap().len(), count, "{kind}: {found}");
    }
    rig.put(
        "pi.models",
        r#"{"id":"1","data":{"models":[{"provider":"openai-codex","id":"gpt-9-luna","baseUrl":"https://proxy.test","reasoning":true}]}}"#,
    );
    let pi = &rig.json(&["status"])["providers"][4];
    assert_eq!(pi["models"], json!([]));
    assert!(pi["notes"].to_string().contains("another endpoint"), "{pi}");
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
    let file = rig.repo.join(".oms-v2.toml");
    fs::write(&file, "deny_providers = [\"codex\", \"agy\"]\n").unwrap();
    fs::create_dir(rig.repo.join("sub")).unwrap();
    let nested = rig.repo.join("sub/.oms-v2.toml");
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
    fs::remove_file(nested).unwrap();
    fs::write(&file, "deny_providers = [\"pi/openai-codex\"]\n").unwrap();
    let error = c.try_run("x", pi).unwrap_err();
    assert_eq!(error["data"]["kind"], "permission_denied");
    assert_eq!(c.finish("x", json!({"cwd": sub}))["provider"], "codex");
}

#[test]
fn a_plan_that_runs_out_during_a_run_stops_it_and_keeps_the_work() {
    let rig = Rig::new();
    let limits = |used: u32, credits: bool| {
        format!(
            r#"{{"id":3,"result":{{"accountId":"acct-secret","rateLimits":{{"primary":{{"usedPercent":{used},"windowDurationMins":10080,"resetsAt":4102444800}},"credits":{{"hasCredits":{credits}}}}}}}}}"#
        )
    };
    rig.config("[billing]\nrecheck_secs = 1\n");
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
    // The account is told apart, never named.
    let status = rig.json(&["status"]);
    assert_eq!(status["providers"][0]["account"].as_str().unwrap().len(), 8);
    assert!(!status.to_string().contains("acct-secret"));
}

#[test]
fn pi_runs_without_the_limits_of_another_tool() {
    let rig = Rig::new();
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
        ("[providers.agy]\nhome = \"~/second\"\n", "no setting"),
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
    }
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
        .call("initialize", json!({"protocol_version": 1}))
        .unwrap_err();
    assert!(error["message"].as_str().unwrap().contains("allow_metered"));
}

#[test]
fn only_the_v2_namespace_is_written() {
    let rig = Rig::new();
    for old in [
        ".oms/state.json",
        ".config/oms/config.toml",
        ".local/state/oms/x",
    ] {
        rig.put(old, "v1");
    }
    rig.json(&["run", "x"]);
    for old in [
        ".oms/state.json",
        ".config/oms/config.toml",
        ".local/state/oms/x",
    ] {
        assert_eq!(rig.read(old), "v1");
    }
    let state: Vec<_> = fs::read_dir(rig.home.join(".local/state"))
        .unwrap()
        .collect();
    assert_eq!(state.len(), 2);
    assert_eq!(rig.git(&["status", "--porcelain"]), "");
}
