//! What Claude Code and agy get from `oms statusline`, and the settings it is put in.
use crate::rig::Rig;
use serde_json::{Value, json};
use std::{fs, io::Write, os::unix::fs::PermissionsExt, process::Stdio};

fn shown(rig: &Rig, state: &Value, columns: &str) -> String {
    let mut cmd = rig.command();
    cmd.arg("statusline").env("COLUMNS", columns);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let text = state.to_string();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim_end().into()
}

#[test]
fn a_status_line_says_what_is_known_and_drops_the_last_first() {
    let rig = Rig::new();
    let now = std::time::SystemTime::now();
    let now = now.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let folder = rig.repo.to_str().unwrap();
    fs::write(rig.repo.join("a.txt"), "one\ntwo\n").unwrap();
    rig.git(&["add", "a.txt"]);
    rig.git(&["commit", "-qm", "two lines"]);
    fs::write(rig.repo.join("a.txt"), "one\n2\n3\n").unwrap();
    rig.git(&["checkout", "-qb", "topic"]);
    let mut state = json!({
        "model": {"display_name": "Some\u{1b}[31m Model\n"},
        "effort": {"level": "high"},
        "workspace": {"current_dir": folder},
        "context_window": {"used_percentage": 82.4},
        "rate_limits": {
            "five_hour": {"used_percentage": 93.5, "resets_at": now + 2 * 3600},
            "seven_day": {"used_percentage": 20, "resets_at": now + 3 * 86400},
        },
        "email": "someone@example.com",
    });
    let all = "Some[31m Model high · \x1b[33mcontext 82% used\x1b[0m · \
               \x1b[31m5h 6% left, low (2h)\x1b[0m · week 80% left (3d) · topic +2 -1 · repo";
    assert_eq!(shown(&rig, &state, ""), all);
    assert_eq!(shown(&rig, &state, "200"), all);
    rig.program(
        "bin/git",
        "#!/bin/sh\necho git >>\"$HOME/looked\"\nexec /usr/bin/git \"$@\"\n",
    );
    let narrow = shown(&rig, &state, "50");
    assert!(!rig.home.join("looked").exists());
    assert_eq!(
        narrow,
        "Some[31m Model high · \x1b[33mcontext 82% used\x1b[0m"
    );

    // Early in a session nothing is known yet, and a plan can lack a window. That is not 0%.
    state["context_window"]["used_percentage"] = Value::Null;
    state["rate_limits"] = json!({"seven_day": {"used_percentage": 100}});
    let early = shown(&rig, &state, "200");
    assert!(rig.home.join("looked").exists());
    let early = early.strip_prefix("Some[31m Model high · ").unwrap();
    assert_eq!(early, "\x1b[31mweek used up\x1b[0m · topic +2 -1 · repo");

    // One that has reset since says nothing about now, and no width is no limit.
    state["rate_limits"] = json!({"five_hour": {"used_percentage": 95, "resets_at": now - 60}});
    let ended = shown(&rig, &state, "0");
    assert_eq!(ended, "Some[31m Model high · topic +2 -1 · repo");

    // agy names its model in a line of its own, and here the bucket that counts for it.
    let mut agy = json!({
        "product": "antigravity",
        "cwd": rig.home,
        "terminal_width": 90,
        "model": {"display_name": "Other", "quota_bucket": "one-weekly"},
        "context_window": {"used_percentage": 0},
        "quota": {
            "one-weekly": {"remaining_fraction": 0.57, "reset_in_seconds": 361_805},
            "two-5h": {"remaining_fraction": 0.5},
        },
    });
    let name = rig.home.file_name().unwrap().to_str().unwrap();
    let said = format!("context 0% used · week 57% left (4d) · {name}");
    assert_eq!(shown(&rig, &agy, ""), said);
    agy["model"]["quota_bucket"] = "two-5h".into();
    let said = format!("context 0% used · 5h 50% left · {name}");
    assert_eq!(shown(&rig, &agy, ""), said);
}

#[test]
fn suggestion_requests_are_independent_of_status_line_ownership() {
    let rig = Rig::new();
    let file = ".claude/settings.json";
    let install = ["statusline", "--set", "--no-suggestions"];
    let remove = ["statusline", "--unset"];
    let mine = r#"{"statusLine":{"type":"command","command":"mine"},"other":42}"#;
    assert!(rig.cli(&install).status.success());
    assert!(!rig.home.join(file).exists());
    rig.put(file, mine);
    assert!(rig.cli(&install).status.success());
    let installed = rig.read(file);
    let settings: Value = serde_json::from_str(&installed).unwrap();
    assert_eq!(settings["promptSuggestionEnabled"], false);
    assert_eq!(settings["statusLine"]["command"], "mine");
    let mut invalid = vec!["statusline", "--no-suggestions"];
    assert!(!rig.cli(&invalid).status.success());
    invalid.push("--unset");
    assert!(!rig.cli(&invalid).status.success());
    assert_eq!(rig.read(file), installed);
    assert!(rig.cli(&install).status.success());
    assert_eq!(rig.read(file), installed);
    rig.put(file, mine);
    assert!(rig.cli(&install).status.success());
    assert_eq!(rig.read(file), mine, "manual removal survives an upgrade");
    assert!(rig.cli(&remove).status.success());
    for value in ["true", "false", "null"] {
        let own = format!(r#"{{"promptSuggestionEnabled":{value}}}"#);
        rig.put(file, &own);
        assert!(rig.cli(&install).status.success());
        assert!(rig.cli(&remove).status.success());
        assert_eq!(rig.read(file), own);
    }
    rig.put(file, mine);
    assert!(rig.cli(&install).status.success());
    let changed = rig.read(file).replace(": false", ": true");
    rig.put(file, &changed);
    assert!(rig.cli(&remove).status.success());
    assert_eq!(rig.read(file), changed);
}

#[test]
fn settings_get_a_status_line_once_and_lose_only_that() {
    let rig = Rig::new();
    let set = |args: &[&str]| {
        let out = rig.cli(&[&["statusline"], args].concat());
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    // Whoever does not use a CLI gets no settings for it.
    assert_eq!(set(&["--set"]), "");
    let claude = "{\n  \"zeta\": 1,\n  \"env\": {\n    \"A\": \"b\"\n  }\n}\n";
    let codex =
        "model = \"x\" # mine\n\n[tui]\n# how it looks\ntheme = \"dark\"\n\n[other]\na = 1\n";
    let agy = "{}\n";
    rig.put(".claude/settings.json", claude);
    rig.put("elsewhere/config.toml", codex);
    fs::create_dir_all(rig.home.join(".codex")).unwrap();
    let link = rig.home.join(".codex/config.toml");
    std::os::unix::fs::symlink(rig.home.join("elsewhere/config.toml"), &link).unwrap();
    rig.put(".gemini/antigravity-cli/settings.json", agy);
    let file = rig.home.join(".claude/settings.json");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();

    let would = set(&["--set", "--dry-run"]);
    assert_eq!(
        would.matches("status line would be set").count(),
        3,
        "{would}"
    );
    assert_eq!(rig.read(".claude/settings.json"), claude);
    assert_eq!(set(&["--set"]).matches("status line set").count(), 3);
    assert_eq!(set(&["--set"]).matches("already set").count(), 3);
    let now: Value = serde_json::from_str(&rig.read(".claude/settings.json")).unwrap();
    let command = now["statusLine"]["command"].as_str().unwrap();
    assert!(
        command.starts_with('/') && command.ends_with("/oms statusline"),
        "{command}"
    );
    assert_eq!(now["env"]["A"], "b");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    let toml = rig.read("elsewhere/config.toml");
    assert!(
        toml.contains("[tui]\nstatus_line = [\"model-with-reasoning\", "),
        "{toml}"
    );
    let now: Value =
        serde_json::from_str(&rig.read(".gemini/antigravity-cli/settings.json")).unwrap();
    assert_eq!(now["statusLine"]["stack_with_default"], true);

    // Settings added behind it since then stay.
    let more = rig.read(".gemini/antigravity-cli/settings.json");
    let more = more.trim_end().strip_suffix("\n}").unwrap().to_owned() + ",\n  \"new\": 2\n}\n";
    rig.put(".gemini/antigravity-cli/settings.json", &more);
    assert_eq!(set(&["--unset"]).matches("status line removed").count(), 3);
    assert_eq!(rig.read(".claude/settings.json"), claude);
    assert_eq!(rig.read("elsewhere/config.toml"), codex);
    assert_eq!(
        rig.read(".gemini/antigravity-cli/settings.json"),
        "{\n  \"new\": 2\n}\n"
    );
    assert_eq!(set(&["--unset"]), "");

    // Ours in another layout is still ours. A copy in a comment is not.
    set(&["--set"]);
    let wide = rig.read(".claude/settings.json").replace("  ", "    ");
    rig.put(".claude/settings.json", &wide);
    let toml = rig.read("elsewhere/config.toml");
    let line = toml.lines().find(|l| l.starts_with("status_line")).unwrap();
    let hidden = toml.replace(line, &format!("# {line}\nstatus_line = [\"model\"]"));
    rig.put("elsewhere/config.toml", &hidden);
    let said = set(&["--set"]);
    assert!(
        said.contains(".claude/settings.json: status line already set"),
        "{said}"
    );
    assert!(said.contains("config.toml: status line yours"), "{said}");
    let said = set(&["--unset"]);
    assert!(
        said.contains("config.toml: status line changed since"),
        "{said}"
    );
    assert_eq!(rig.read("elsewhere/config.toml"), hidden);
    assert_eq!(
        rig.read(".claude/settings.json"),
        claude.replace("  ", "    ")
    );

    // A file of comments and ours over several lines is not emptied, one that broke since then
    // is still ours once it is mended, and a comment behind ours stays.
    rig.put(".claude/settings.json", claude);
    rig.put("elsewhere/config.toml", "# notes\n");
    set(&["--set"]);
    let ours = rig.read("elsewhere/config.toml");
    let tall = ours.replace("[\"model", "[\n\"model");
    rig.put("elsewhere/config.toml", &tall);
    let wrong = rig.read(".claude/settings.json").replace("1,", "1,,");
    rig.put(".claude/settings.json", &wrong);
    let said = set(&["--unset"]);
    assert_eq!(
        said.matches("left alone: OMS cannot edit its form").count(),
        2,
        "{said}"
    );
    assert_eq!(rig.read("elsewhere/config.toml"), tall);
    rig.put(
        "elsewhere/config.toml",
        &format!("{} # mine\n", ours.trim_end()),
    );
    rig.put(".claude/settings.json", &wrong.replace("1,,", "1,"));
    assert_eq!(set(&["--unset"]).matches("status line removed").count(), 2);
    assert_eq!(
        rig.read("elsewhere/config.toml"),
        "# notes\n\n[tui]\n # mine\n"
    );
    assert_eq!(rig.read(".claude/settings.json"), claude);

    // A form without a place for it is refused, also in a dry run, and so is a link to nothing.
    rig.put("elsewhere/config.toml", "tui = { theme = \"d\" }\n");
    fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(rig.home.join("nowhere"), &file).unwrap();
    let said = set(&["--set", "--dry-run"]);
    assert!(
        said.contains("config.toml: status line left alone: OMS cannot"),
        "{said}"
    );
    assert!(
        said.contains("left alone: it is a link to nothing"),
        "{said}"
    );
    assert_eq!(set(&["--set"]), said.replace("would be set", "set"));
    assert!(fs::symlink_metadata(&file).unwrap().is_symlink());
    fs::remove_file(&file).unwrap();
    rig.put(".claude/settings.json", claude);
    let short = "[tui] # look\ntheme = \"d\"";
    rig.put("elsewhere/config.toml", short);
    assert_eq!(set(&["--set"]).matches("status line set").count(), 2);
    set(&["--unset"]);
    assert_eq!(rig.read("elsewhere/config.toml"), short);

    // One's own, a broken file and one that was taken out again all stay as they are.
    let own = "[tui]\nstatus_line = [\"model\"]\n";
    rig.put("elsewhere/config.toml", own);
    rig.put(".gemini/antigravity-cli/settings.json", "{broken");
    set(&["--set"]);
    rig.put(".claude/settings.json", claude);
    let said = set(&["--set"]);
    assert!(
        said.contains("config.toml: status line yours; left alone"),
        "{said}"
    );
    assert!(
        said.contains("status line taken out by you; left alone"),
        "{said}"
    );
    assert!(said.contains("OMS cannot edit its form"), "{said}");
    assert_eq!(rig.read("elsewhere/config.toml"), own);
    assert_eq!(rig.read(".claude/settings.json"), claude);
    assert_eq!(rig.read(".gemini/antigravity-cli/settings.json"), "{broken");
}
