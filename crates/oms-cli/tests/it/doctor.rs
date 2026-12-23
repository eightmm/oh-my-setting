//! The Tools part of `doctor`, with stand-ins for every program it asks.
use crate::rig::{Rig, alive, eventually};
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn stub(rig: &Rig, name: &str, body: &str) {
    let text = format!("#!/bin/sh\necho \"{name} $*\" >>\"$HOME/probes\"\n{body}\n");
    rig.program(&format!("bin/{name}"), &text);
}

/// PATH holds the stand-ins and a few plain tools: no real pi, gh, ssh, tailscale or Slurm.
fn rigged() -> Rig {
    let mut rig = Rig::new();
    for tool in [
        "cat", "sed", "tr", "sleep", "date", "mkdir", "rm", "mv", "head", "tail", "grep", "cp",
        "dirname", "basename", "sort", "wc", "env", "sh",
    ] {
        let _ =
            std::os::unix::fs::symlink(format!("/usr/bin/{tool}"), rig.home.join("bin").join(tool));
    }
    rig.env
        .push(("PATH".into(), rig.home.join("bin").display().to_string()));
    stub(
        &rig,
        "pi",
        r#"case "$*" in
--version) cat "$HOME/pi.version" 2>/dev/null || echo 1.10.0 ;;
"--help --offline") [ ! -f "$HOME/pi.silent" ] || exit 1; [ ! -f "$HOME/pi.broken" ] || echo 'Error: Failed to load extension "x": boom' >&2 ;;
esac"#,
    );
    stub(&rig, "tmux", "echo tmux 3.4");
    stub(&rig, "git", "echo git version 2.43.0");
    stub(&rig, "ssh", "echo OpenSSH_9.6p1 Ubuntu >&2");
    stub(&rig, "squeue", "echo slurm 23.11.4");
    stub(&rig, "rust-analyzer", "");
    stub(
        &rig,
        "gh",
        r#"case "$*" in
--version) echo gh version 2.108.0 ;;
"auth token") [ -f "$HOME/gh.out" ] && exit 1; echo gho_NotForTheScreen99 ;;
esac"#,
    );
    stub(
        &rig,
        "tailscale",
        r#"case "$*" in
version) echo 1.2.3 ;;
"status --json --peers=false")
    echo '{"BackendState":"NeedsLogin","AuthURL":"https://login.example.invalid/SecretLink","User":{"LoginName":"someone@example.invalid"}}' ;;
esac"#,
    );
    let share = rig.home.join(".local/share/oms/pi");
    fs::create_dir_all(share.join("src")).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    rig.put(
        ".local/share/oms/pi/package.json",
        &format!(r#"{{"version":"{version}"}}"#),
    );
    rig.put(
        ".local/share/oms/pi/src/protocol.ts",
        &format!(
            "export const PROTOCOL_VERSION = {};\n",
            oms_core::PROTOCOL_VERSION
        ),
    );
    let settings = format!(
        r#"{{"packages":["{}","npm:@ian-pascoe/pi-lsp@0.15.6","npm:pi-mobile@0.3.0","npm:@howaboua/pi-unicode-charts@0.1.6"]}}"#,
        share.display()
    );
    rig.put(".pi/agent/settings.json", &settings);
    for (name, version) in [
        ("@ian-pascoe/pi-lsp", "0.15.6"),
        ("pi-mobile", "0.3.0"),
        ("@howaboua/pi-unicode-charts", "0.1.6"),
    ] {
        let file = format!(".pi/agent/npm/node_modules/{name}/package.json");
        rig.put(
            &file,
            &format!(r#"{{"name":"{name}","version":"{version}"}}"#),
        );
    }
    rig.put(
        ".local/state/oms/packages",
        "npm:@ian-pascoe/pi-lsp@0.15.6\n",
    );
    rig
}

fn lines(rig: &Rig) -> Vec<String> {
    checked(rig, &[])
}
fn deep(rig: &Rig) -> Vec<String> {
    checked(rig, &["--deep"])
}
fn checked(rig: &Rig, args: &[&str]) -> Vec<String> {
    let out = rig.cli(&[&["doctor"], args].concat());
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    text.split("\nTools\n")
        .nth(1)
        .unwrap()
        .lines()
        .map(Into::into)
        .collect()
}
fn line_of<'a>(all: &'a [String], name: &str) -> Option<&'a str> {
    all.iter().find(|l| l.starts_with(name)).map(String::as_str)
}
fn line<'a>(all: &'a [String], name: &str) -> &'a str {
    all.iter()
        .find(|l| l.starts_with(name))
        .unwrap_or_else(|| panic!("{name}: {all:?}"))
}

#[test]
fn doctor_names_what_runs_beside_oms_and_keeps_secrets_off_the_screen() {
    let rig = rigged();
    // Quick and local: neither Pi's extensions nor the providers' CLIs are asked.
    let all = lines(&rig);
    assert!(line(&all, "Pi extensions").contains("not checked"));
    assert!(!rig.read("probes").contains("pi --help"));
    assert_eq!(rig.read("calls"), "");
    let all = deep(&rig);
    let seen = |name: &str, words: &[&str]| {
        let l = line(&all, name);
        assert!(words.iter().all(|w| l.contains(w)), "{l}");
    };
    seen("Pi ", &["ready", "1.10.0"]);
    seen("Pi extensions", &["ready"]);
    // The version is longer than the others and still stands apart from the note.
    let version = format!(
        " {} protocol {}",
        env!("CARGO_PKG_VERSION"),
        oms_core::PROTOCOL_VERSION
    );
    seen("OMS extension", &["ready", &version]);
    seen("Pi lsp", &["ready", "0.15.6", "installed by OMS"]);
    seen(
        "Pi mobile",
        &["unsupported version", "0.3.0", "tested with 0.4.0", "yours"],
    );
    seen(
        "Pi charts",
        &["unsupported version", "0.1.6", "tested with 0.1.7", "yours"],
    );
    seen("tmux", &["ready", "3.4"]);
    seen("git", &["ready", "2.43.0"]);
    seen("ssh", &["ready", "9.6"]);
    seen("gh", &["ready", "2.108.0"]);
    seen("tailscale", &["login required", "1.2.3", "tailscale up"]);
    seen("Slurm", &["ready", "23.11.4"]);
    seen("language servers", &["ready", "rust-analyzer"]);
    let everything = [
        String::from_utf8(rig.cli(&["doctor", "--deep"]).stdout).unwrap(),
        rig.json(&["doctor", "--deep"]).to_string(),
    ];
    for text in everything {
        for secret in ["NotForTheScreen", "SecretLink", "someone@"] {
            assert!(!text.contains(secret), "{secret}");
        }
    }
    let tools = rig.json(&["doctor"])["tools"].clone();
    assert!(
        tools
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "Pi" && t["state"] == "ready")
    );
    assert_eq!(rig.json(&["status"]).get("tools"), None::<&Value>);
    assert_eq!(rig.model_calls(), [""; 0]);
}

#[test]
fn doctor_says_what_is_wrong_and_never_fails_for_a_missing_tool() {
    let rig = rigged();
    rig.put("pi.broken", "");
    rig.put(
        ".local/share/oms/pi/src/protocol.ts",
        "export const PROTOCOL_VERSION = 1;\n",
    );
    for name in ["tmux", "gh", "tailscale", "squeue", "rust-analyzer"] {
        rig.uninstall(name);
    }
    rig.put(
        ".pi/agent/settings.json",
        r#"{"packages":["npm:pi-mobile@0.4.0"]}"#,
    );
    let all = deep(&rig);
    assert!(line(&all, "Pi extensions").contains("conflict"));
    assert!(line(&all, "Pi extensions").contains("Pi does not start"));
    assert!(line(&all, "Pi extensions").contains("boom"));
    assert!(line(&all, "OMS extension").contains("unsupported version"));
    assert!(line(&all, "OMS extension").contains("protocol 1; oms is"));
    assert!(line(&all, "Pi lsp").contains("available"));
    assert!(line(&all, "Pi charts").contains("scripts/install.sh --with charts"));
    assert!(
        line(&all, "Pi mobile").contains("0.4.0"),
        "settings name it, its files are those of 0.3.0"
    );
    assert!(line(&all, "tmux").contains("not installed"));
    assert!(line(&all, "tailscale").contains("not installed"));
}

#[test]
fn doctor_reads_pis_settings_as_pi_does_and_claims_nothing_it_did_not_see() {
    let mut rig = rigged();
    let share = rig.home.join(".local/share/oms/pi").display().to_string();
    rig.put("gh.out", "");
    rig.put("pi.silent", "");
    let off = format!(
        r#"{{"packages":[{{"source":"{share}","extensions":[]}},"npm: pi-mobile@https://example.invalid/a.tgz"]}}"#
    );
    rig.put(".pi/agent/settings.json", &off);
    let all = deep(&rig);
    assert!(line(&all, "OMS extension").contains("disabled"));
    assert!(line(&all, "Pi mobile").contains("yours"));
    assert!(line(&all, "Pi extensions").contains("does not answer"));
    assert!(line(&all, "gh").contains("login required"));

    rig.put(".pi/agent/settings.json", "{ // mine\n}");
    rig.put("pi.version", "1.9.12");
    let all = deep(&rig);
    assert!(line(&all, "Pi settings").contains("cannot read settings.json"));
    assert!(line(&all, "Pi ").contains("unsupported version"));
    // The child profile is none of Pi's packages, so what is known of it is still said.
    let offered = all.iter().filter(|l| l.contains("install it: scripts"));
    assert_eq!(offered.collect::<Vec<_>>(), [line(&all, "Pi subagents")]);

    rig.put(
        "else/settings.json",
        r#"{"packages":["npm:pi-mobile@1.0.0"]}"#,
    );
    rig.env
        .push(("PI_CODING_AGENT_DIR".into(), "~/else".into()));
    assert!(line(&deep(&rig), "Pi mobile").contains("its files are missing"));
}

#[test]
fn doctor_advises_for_a_package_only_what_the_installer_would_do() {
    let rig = rigged();
    let packages = [
        ("lsp", "@ian-pascoe/pi-lsp", "0.15.6"),
        ("mobile", "pi-mobile", "0.4.0"),
        ("charts", "@howaboua/pi-unicode-charts", "0.1.7"),
    ];
    let fill = |text: &str, (label, name, tested): (&str, &str, &str)| {
        text.replace("PIN", &format!("npm:{name}@{tested}"))
            .replace("OLD", &format!("npm:{name}@0.0.9"))
            .replace("TESTED", tested)
            .replace("LABEL", label)
            .replace("NAME", name)
    };
    let (pin, older, both) = (r#""PIN""#, r#""OLD""#, r#""PIN","OLD""#);
    let off = r#"{"source":"PIN","extensions":[]}"#;
    let old = r#"{"name":"NAME","version":"0.0.9"}"#;
    let other = r#"{"name":"pi-other","version":"TESTED"}"#;
    let (unsupported, gone) = ("unsupported version", "not installed");
    let tested = "tested with TESTED";
    let bad = "PIN is in Pi's settings but its files are missing or damaged";
    let with = "run scripts/install.sh --with LABEL";
    let again = "run scripts/install.sh --without LABEL, then --with LABEL";
    let twice = "Pi's settings name it more than once";
    // Pi's settings, the installer's record and the manifest, if any; then the row.
    for (listed, record, manifest, state, note) in [
        // Alone, --with refuses its own pin over other files.
        (pin, "PIN", old, unsupported, vec![tested, again]),
        (pin, "PIN", other, gone, vec![bad, again]),
        (
            pin,
            "PIN",
            r#"{"version":"TESTED"}"#,
            gone,
            vec![bad, again],
        ),
        (pin, "PIN", "{", gone, vec![bad, again]),
        (pin, "PIN", "", gone, vec![bad, again]),
        // It upgrades an older one of its own.
        (older, "OLD", old, unsupported, vec![tested, with]),
        // The user's own stays, also one beside ours, which --without would take too.
        (pin, "OLD", old, unsupported, vec!["yours", tested]),
        (pin, "OLD", "{", gone, vec![bad]),
        (both, "PIN", old, unsupported, vec![tested, twice]),
        // What is switched off would come back switched on.
        (off, "PIN", old, "disabled", vec!["installed by OMS"]),
        (off, "PIN", "{", gone, vec![bad]),
    ] {
        let all = |text: &str, by: &str| packages.map(|p| fill(text, p)).join(by);
        let settings = format!(r#"{{"packages":[{}]}}"#, all(listed, ","));
        rig.put(".pi/agent/settings.json", &settings);
        rig.put(".local/state/oms/packages", &all(record, "\n"));
        for p in packages {
            let file = format!(".pi/agent/npm/node_modules/{}/package.json", p.1);
            rig.put(&file, &fill(manifest, p));
            if manifest.is_empty() {
                fs::remove_file(rig.home.join(file)).unwrap();
            }
        }
        let tools = rig.json(&["doctor"])["tools"].take();
        for p in packages {
            let mut rows = tools.as_array().unwrap().iter();
            let row = rows.find(|t| t["name"] == format!("Pi {}", p.0)).unwrap();
            let want = (&json!(state), &json!(fill(&note.join("; "), p)));
            assert_eq!((&row["state"], &row["note"]), want, "{listed} {manifest}");
        }
    }
    // There, but not to be read, is not the same as damaged.
    let settings = fill(r#"{"packages":["PIN"]}"#, packages[1]);
    rig.put(".pi/agent/settings.json", &settings);
    let file = rig
        .home
        .join(".pi/agent/npm/node_modules/pi-mobile/package.json");
    fs::remove_file(&file).unwrap();
    fs::create_dir(&file).unwrap();
    let all = lines(&rig);
    let row = line(&all, "Pi mobile");
    assert!(
        row.contains("not configured") && row.contains("cannot read"),
        "{row}"
    );
    assert!(!row.contains("install.sh"), "{row}");
}

#[test]
fn a_child_profile_is_installed_only_where_a_run_would_take_it() {
    use std::os::unix::fs::PermissionsExt;
    let rig = Rig::new();
    let put = |file: &str, text: &str| rig.put(&format!(".local/share/oms/{file}"), text);
    // One in the main session is no child profile.
    let settings = r#"{"packages":["npm:pi-subagents@0.91.0"]}"#;
    rig.put(".pi/agent/settings.json", settings);
    let model = json!({"provider": "loop", "id": "m", "baseUrl": "http://127.0.0.1:1/v1",
        "api": "openai-completions", "contextWindow": 32768, "maxTokens": 1024});
    let catalog = json!({"id": "1", "data": {"models": [model]}});
    rig.put("pi.models", &catalog.to_string());
    let mut core = rig.serve();
    let ask = json!({"action": "ask", "task": "x", "cwd": rig.repo, "details": true,
        "provider": "pi", "model": "loop/m",
        "requirements": {"backend": "pi-subagents", "preference": "local-only"}});
    let again = "--without subagents, then --with";
    // The same files, as `doctor` shows them and as the check before a run takes them.
    let mut look = |what: &str, state: &str, words: &str| {
        let tools = rig.json(&["doctor"])["tools"].clone();
        let mut rows = tools.as_array().unwrap().iter();
        let row = rows.find(|t| t["name"] == "Pi subagents").unwrap();
        let note = row["note"].as_str().unwrap();
        assert_eq!(row["state"], state, "{what}: {row}");
        assert!(note.contains(words), "{what}: {row}");
        // Only damaged files of ours are to be taken out first.
        let damaged = [again, "entry missing"].contains(&words);
        assert_eq!(note.contains("--without"), damaged, "{what}: {row}");
        let routes = core.call("route.resolve", ask.clone()).unwrap()["routes"].take();
        let said = routes[0]["excluded"].as_str().unwrap_or_default();
        let refused = said.strip_prefix("no private child host: ");
        assert_eq!(routes[0]["backend"], "pi-subagents", "{what}: {routes}");
        if state == "installed" {
            // The files pass, but the fixture has no serving model. Installation
            // must not override the independent health check.
            assert_eq!(routes[0]["health"]["up"], false, "{what}: {routes}");
            assert!(!said.is_empty() && refused.is_none(), "{what}: {routes}");
            assert_eq!(routes[0]["health"]["why"], said, "{what}: {routes}");
        } else {
            let why = refused.unwrap_or_else(|| panic!("{what}: {routes}"));
            if !["available", "unsupported version"].contains(&state) {
                assert!(note.contains(why), "{note}: {said}");
            }
        }
        row["version"].clone()
    };
    let share = rig.home.join(".local/share/oms");
    let profile = share.join("subagents");
    look("nothing", "available", "install.sh --with subagents");
    assert!(!profile.exists(), "doctor made a profile");

    let package = "subagents/npm/node_modules/pi-subagents";
    let (mark, record) = ("subagents/.oms-profile", "subagents/packages");
    let manifest = &format!("{package}/package.json");
    let entry = &format!("{package}/bundle/index.js");
    let named = |name: &str, version: &str, entry: &str| {
        json!({"name": name, "version": version, "pi": {"extensions": [entry]}}).to_string()
    };
    let pinned = named("pi-subagents", "0.91.0", "./bundle/index.js");
    let (pin, ours) = ("npm:pi-subagents@0.91.0\n", "pi/src/child.ts");
    let install = || {
        put(mark, "oms\n");
        put(record, pin);
        put(manifest, &pinned);
        put(entry, "");
        put(ours, "");
    };
    install();
    assert_eq!(look("whole", "installed", "runtime not probed"), "0.91.0");
    let moved = share.join("moved");
    fs::rename(&profile, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &profile).unwrap();
    look("linked profile", "not configured", "unmanaged");
    fs::remove_file(&profile).unwrap();
    fs::rename(&moved, &profile).unwrap();
    // A run reads no settings of this profile or of the main session, so they decide nothing.
    put("subagents/settings.json", "{ // mine\n}");
    rig.put(".pi/agent/settings.json", "{ // mine\n}");
    look("whole", "installed", "runtime not probed");

    // Records that the installer refuses, whatever it is asked.
    let mixed = format!("{pin}npm:mine@1.0.0\n");
    let latest = "npm:pi-subagents@latest\n";
    let theirs = "unmanaged";
    let malformed = format!("{pin}npm:pi-subagents@0..2\n");
    let three = pin.repeat(3);
    let long = format!("{pin}{}npm:mine@1.0.0\n", "\n".repeat(256));
    let other = [
        named("pi-other", "0.91.0", "./bundle/index.js"),
        named("pi-subagents", "0.90.0", "./bundle/index.js"),
        named("pi-subagents", "0.91.0", "./index.ts"),
        format!("{}{pinned}", " ".repeat(65536)),
    ];
    for (file, text, state, words) in [
        (mark, None, "not configured", "unmanaged"),
        (mark, Some("mine\n"), "not configured", "unmanaged"),
        (record, None, "not configured", "unmanaged"),
        (record, Some(&mixed), "not configured", theirs),
        (record, Some(latest), "not configured", theirs),
        (record, Some(&malformed), "not configured", theirs),
        (record, Some(&three), "not configured", theirs),
        (record, Some(&long), "not configured", "cannot read"),
        (manifest, None, "not installed", again),
        (manifest, Some("{"), "not installed", again),
        (manifest, Some(&other[0]), "not installed", again),
        (manifest, Some(&other[1]), "not installed", again),
        (manifest, Some(&other[2]), "not installed", again),
        (manifest, Some(&other[3]), "not configured", "cannot read"),
        (entry, None, "not installed", "entry missing"),
        (ours, None, "not installed", "install.sh --pi"),
    ] {
        match text {
            Some(text) => put(file, text),
            None => fs::remove_file(share.join(file)).unwrap(),
        }
        look(&format!("{file} {text:.99?}"), state, words);
        install();
    }
    put(record, "npm:pi-subagents@0.90.0\n");
    let version = look("older", "unsupported version", "tested with 0.91.0; run");
    assert_eq!(version, "0.90.0");
    install();
    // Both pins, as the installer keeps them during an upgrade. If Pi was done with it, all
    // that `--with` has left to do is this record.
    put(record, &format!("npm:pi-subagents@0.90.0\n{pin}"));
    let finish = "possible interrupted upgrade; run scripts/install.sh --with subagents";
    look("interrupted", "not installed", finish);
    put(record, pin);
    look("finished", "installed", "runtime not probed");

    // There, but not to be read, is not the same as not there. A pipe keeps nobody waiting.
    for file in [mark, record, manifest, entry, ours] {
        let path = share.join(file);
        fs::remove_file(&path).unwrap();
        let made = Command::new("mkfifo").arg(&path).status();
        assert!(made.unwrap().success());
        look(file, "not configured", "cannot read");
        fs::remove_file(&path).unwrap();
        install();
    }
    let mode = |mode| fs::set_permissions(&profile, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o000);
    if fs::read_dir(&profile).is_err() {
        look("closed", "not configured", "cannot read");
    }
    mode(0o700);

    // As `--without subagents` leaves it.
    fs::remove_file(share.join(record)).unwrap();
    fs::remove_dir_all(share.join(package)).unwrap();
    look("removed", "available", "install.sh --with subagents");
    // Neither of the two loaded it or asked a model.
    assert!(!rig.read("calls").contains("subagents"));
    assert_eq!(rig.model_calls(), [""; 0]);
}

#[test]
fn a_probe_that_hangs_does_not_hang_doctor() {
    let rig = rigged();
    stub(&rig, "ssh", "sleep 60");
    stub(&rig, "gh", "sleep 60");
    let start = Instant::now();
    let all = lines(&rig);
    assert!(start.elapsed().as_millis() < 3000, "{:?}", start.elapsed());
    assert!(line(&all, "ssh").contains("timed out"));
    assert!(line(&all, "tmux").contains("ready"), "the others are shown");
    let tools = rig.json(&["doctor"])["tools"].clone();
    let ssh = tools
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "ssh");
    assert_eq!(ssh.unwrap()["ms"], 700);
    let start = Instant::now();
    let all = deep(&rig);
    assert!(start.elapsed().as_secs() < 20);
    assert!(line(&all, "ssh").contains("does not answer"));
    assert!(line(&all, "gh").contains("does not answer"));
    let probes = fs::read_to_string(rig.home.join("probes")).unwrap();
    assert!(!probes.contains("gh auth token"), "asked again: {probes}");
}

#[test]
fn doctor_compares_the_installed_revisions_with_every_running_core() {
    let mut rig = rigged();
    // A core of the build under test, which is not the installed file, in a pane of our tmux.
    let uid = rustix::process::getuid().as_raw();
    rig.put(&format!("tmux-{uid}/oms-v2"), "");
    let tmux = format!("{}/tmux-{uid}/oms-v2,1,0", rig.home.display());
    rig.env
        .extend([("TMUX".into(), tmux), ("TMUX_PANE".into(), "%7".into())]);
    let core = rig.serve();
    rig.env.truncate(rig.env.len() - 2);
    let name = format!("core {} ", core.child.id());
    // Read, never run: what is installed only says what it is, as a build does in its file.
    let installed = |revision: &str| {
        let text = format!(
            "#!/bin/sh\necho ran >\"$HOME/ran\"\n{}2.0.0-alpha.1 {revision}\0\n",
            oms_core::BUILD_MARK
        );
        rig.program(".local/bin/oms", &text);
    };
    installed("0123456789ab");
    rig.put(".local/share/oms/pi/revision", "0123456789ab\n");
    stub(
        &rig,
        "tmux",
        r#"case "$*" in
*list-panes*) [ ! -f "$HOME/tmux.stuck" ] || exec sleep 60; echo "%7 work" ;;
*) echo tmux 3.4 ;;
esac"#,
    );
    let all = deep(&rig);
    let (version, this) = (env!("CARGO_PKG_VERSION"), oms_core::REVISION);
    let oms = line(&all, "oms ");
    assert!(
        oms.contains("ready") && oms.contains("revision 0123456789ab"),
        "{oms}"
    );
    assert!(
        oms.contains(&format!("this command is {version} {this}")),
        "{oms}"
    );
    let extension = line(&all, "OMS extension");
    assert!(extension.contains("ready") && extension.contains("revision 0123456789ab"));
    let older = line(&all, &name);
    assert!(
        older.contains("outdated") && older.contains("/reload"),
        "{older}"
    );
    assert!(older.contains(&format!("revision {this}")), "{older}");
    assert!(
        older.contains(&format!(" in {}", rig.repo.display())),
        "{older}"
    );
    assert!(older.contains("session work"), "{older}");
    assert!(
        !rig.home.join("ran").exists(),
        "doctor ran the installed file"
    );

    rig.put(".local/share/oms/pi/revision", "fedcba987654\n");
    let extension = deep(&rig);
    let extension = line(&extension, "OMS extension");
    assert!(extension.contains("mismatch"), "{extension}");
    assert!(
        extension.contains("run scripts/install.sh --pi"),
        "{extension}"
    );
    installed(this);
    let current = deep(&rig);
    let current = line(&current, &name);
    assert!(
        current.contains("ready") && !current.contains("/reload"),
        "{current}"
    );

    // A tmux server that does not answer costs its bound, and hides nothing else.
    rig.put("tmux.stuck", "");
    let start = Instant::now();
    let all = lines(&rig);
    assert!(start.elapsed().as_millis() < 3000, "{:?}", start.elapsed());
    let row = line(&all, &name);
    assert!(row.contains("ready") && !row.contains("session"), "{row}");
    drop(core);

    // A core whose file was replaced since it started is older, whatever it says.
    let file = rig.copy_of_oms("old/oms-v2");
    let env = rig.command();
    let env = env.get_envs().filter_map(|(k, v)| Some((k, v?)));
    let mut old = std::process::Command::new(&file);
    old.arg("serve")
        .env_clear()
        .envs(env)
        .current_dir(&rig.repo);
    let mut old = old.stdin(std::process::Stdio::piped()).spawn().unwrap();
    let name = format!("core {} ", old.id());
    crate::rig::eventually("it runs", || line_of(&deep(&rig), &name).is_some());
    fs::remove_file(&file).unwrap();
    let replaced = deep(&rig);
    let replaced = line(&replaced, &name);
    assert!(
        replaced.contains("outdated") && replaced.contains(&format!("revision {this}")),
        "{replaced}"
    );
    old.kill().unwrap();
    old.wait().unwrap();
}

/// Every provider CLI as a stand-in that never answers and has a child of its own.
/// Returns the file where each writes its own and its child's process id.
fn hanging(rig: &Rig) -> std::path::PathBuf {
    let pids = rig.home.join("pids");
    let body = format!(
        "echo $$ >>'{0}'\nsleep 300 &\necho $! >>'{0}'\nwait",
        pids.display()
    );
    for name in ["codex", "claude", "agy", "kiro-cli", "pi"] {
        stub(rig, name, &body);
    }
    pids
}

fn left(pids: &std::path::Path) -> Vec<String> {
    let all = fs::read_to_string(pids).unwrap_or_default();
    all.lines().filter(|p| alive(p)).map(Into::into).collect()
}

#[test]
fn status_ends_within_its_bound_when_no_cli_answers_and_leaves_none_running() {
    let mut rig = Rig::new();
    rig.env.push(("OMS_PROBE_SECS".into(), "3".into()));
    let pids = hanging(&rig);
    let start = Instant::now();
    let shown = String::from_utf8(rig.cli(&["status"]).stdout).unwrap();
    // Each gets a second try.
    assert!(
        start.elapsed() < Duration::from_secs(12),
        "{:?}",
        start.elapsed()
    );
    let late = shown
        .matches("note: its CLI did not answer within 3 s")
        .count();
    assert_eq!(late, 5, "{shown}");
    eventually("no probe is left", || left(&pids).is_empty());
}

#[test]
fn a_stop_signal_ends_the_probes_of_a_command_and_of_the_core() {
    use std::os::unix::process::ExitStatusExt;
    let rig = Rig::new();
    let pids = hanging(&rig);
    let started = || {
        fs::read_to_string(&pids)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let term = |pid: u32| {
        let sent = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
        assert!(sent.unwrap().success());
    };
    let mut status = rig.command();
    status
        .arg("status")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut status = status.spawn().unwrap();
    // Each of the five asks for its version first.
    eventually("the probes run", || started() >= 10);
    term(status.id());
    let ended = status.wait().unwrap();
    assert_eq!(ended.code().or(ended.signal().map(|s| 128 + s)), Some(143));
    eventually("no probe of status is left", || left(&pids).is_empty());
    fs::remove_file(&pids).unwrap();
    // The core, asked by a session.
    let mut core = rig.serve();
    core.send("providers.list", json!({"refresh": true}));
    eventually("the core's probes run", || started() >= 10);
    term(core.child.id());
    assert!(core.child.wait().unwrap().success());
    eventually("no probe of the core is left", || left(&pids).is_empty());
}

#[test]
fn a_cli_that_stops_answering_leaves_its_last_reading_standing_for_a_while() {
    let mut rig = Rig::new();
    rig.env.push(("OMS_V2_PROBE_SECS".into(), "3".into()));
    let first = rig.json(&["status"]);
    let claude = |all: &Value| {
        let rows = all["providers"].as_array().unwrap();
        rows.iter().find(|p| p["id"] == "claude").unwrap().clone()
    };
    assert_eq!(claude(&first)["auth"], "ok", "{first}");
    rig.put("hang.claude", "");
    let start = Instant::now();
    let late = claude(&rig.json(&["status"]));
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "{:?}",
        start.elapsed()
    );
    let notes = late["notes"].to_string();
    let said = "this reading failed (its CLI did not answer within 3 s); the one from";
    assert!(notes.contains(said), "{late}");
    assert_eq!(
        (&late["auth"], &late["state"]),
        (&json!("ok"), &json!("available"))
    );
    eventually("no probe is left", || {
        left(&rig.home.join("hung")).is_empty()
    });
    // `doctor` shows what was read before; nothing new was kept.
    let kept = claude(&rig.json(&["doctor"]));
    assert_eq!(kept["auth"], "ok", "{kept}");
    assert!(kept["checked_at"].as_i64() > Some(0), "{kept}");
    assert_eq!(kept["checked_at"], claude(&first)["checked_at"], "{kept}");
    // After 15 minutes it says nothing; a session takes that without asking again.
    rig.age("claude", 901);
    let mut core = rig.serve();
    let all = core.call("providers.list", json!({})).unwrap();
    let late = claude(&all);
    assert_ne!(late["auth"], "ok", "{late}");
    assert!(
        late["notes"]
            .to_string()
            .contains("did not answer within 3 s"),
        "{late}"
    );
}

fn send(signal: &str, pid: u32) {
    let sent = Command::new("kill")
        .args([signal, &pid.to_string()])
        .status();
    assert!(sent.unwrap().success());
}

/// The one run's record, once it has a worker.
fn the_run(rig: &Rig) -> Option<Value> {
    let runs = rig.home.join(".local/state/oms/runs");
    let one = fs::read_dir(runs).ok()?.flatten().next()?;
    serde_json::from_slice(&fs::read(one.path().join("run.json")).ok()?).ok()
}

#[test]
fn a_command_that_waits_for_the_stop_signal_ends_its_own_way() {
    for signal in ["-INT", "-TERM"] {
        let rig = Rig::new();
        let mut run = rig.command();
        run.args(["run", "--provider", "codex", "FAKE=gate hello"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let run = run.spawn().unwrap();
        let worker = || the_run(&rig)?["child"]["pid"].as_i64();
        eventually("the worker runs", || worker().is_some());
        let worker = worker().unwrap().to_string();
        send(signal, run.id());
        let out = run.wait_with_output().unwrap();
        let shown = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(130), "{signal}: {shown}");
        assert!(shown.contains("cancelled"), "{signal}: {shown}");
        assert!(!alive(&worker), "{signal}: the worker is left");
        assert_eq!(the_run(&rig).unwrap()["status"], "cancelled", "{signal}");
    }
    // What `bench` measures goes with it.
    let rig = Rig::new();
    let mut bench = rig.command();
    bench
        .args([
            "bench",
            "speed",
            "--metric",
            "rate",
            "--",
            "echo $$ >pid; exec sleep 77",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let bench = bench.spawn().unwrap();
    let measured = || fs::read_to_string(rig.repo.join("pid")).unwrap_or_default();
    eventually("the command runs", || !measured().is_empty());
    send("-TERM", bench.id());
    let out = bench.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(130));
    eventually("the command is gone", || !alive(&measured()));
}

#[test]
fn doctor_says_per_provider_what_worked_what_failed_and_where_a_failure_goes() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let run = c.finish("FAKE=auth@codex x", json!({}));
    assert_eq!(run["provider"], "claude", "{run}");
    let why = run["candidates"].as_array().unwrap().iter();
    let why: Vec<_> = why
        .map(|c| (c["provider"].clone(), c["outcome"].clone()))
        .collect();
    assert_eq!(
        why[..2],
        [
            (json!("codex"), json!("tried")),
            (json!("claude"), json!("chosen"))
        ]
    );
    drop(c);
    let (before, models) = (rig.read("calls"), rig.model_calls().len());
    let out = rig.cli(&["doctor"]);
    let text = String::from_utf8_lossy(&out.stdout);
    // A provider's line and the indented lines under it.
    let said = |id: &str| {
        let mut rest = text
            .lines()
            .skip_while(|l| !l.starts_with(&format!("{id} ")));
        let head = rest.next().unwrap_or_default();
        let under = rest.take_while(|l| l.starts_with(' '));
        [head]
            .into_iter()
            .chain(under)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let codex = said("codex");
    assert!(
        codex.contains("version codex 9.9.9: no run seen working on it yet"),
        "{text}"
    );
    // However long ago, in whatever unit the span uses.
    assert!(
        codex.contains("no success recorded; last failure "),
        "{codex}"
    );
    assert!(
        codex.contains(" ago: auth_required: Not logged in"),
        "{codex}"
    );
    assert!(codex.contains("a read-only ask goes here; if it fails: claude, then agy"));
    let claude = said("claude");
    assert!(
        claude.contains("version claude 9.9.9: runs seen working on it"),
        "{text}"
    );
    assert!(claude.contains("3 models; limits readable"));
    assert!(
        claude.contains("last success ") && claude.contains(" ago; no failure among the runs kept")
    );
    assert!(claude.contains("a read-only ask comes here as a fallback; if it fails: agy"));
    let kiro = "a read-only ask skips it: kiro is not in `order`, so it runs only when named";
    assert!(said("kiro").contains(kiro), "{text}");
    let all = rig.json(&["doctor"])["compatibility"].clone();
    assert_eq!(
        all[0]["last_failure"]["error"]["kind"], "auth_required",
        "{all}"
    );
    assert_eq!(all[1]["verified_version"], "claude 9.9.9");
    assert_eq!(all[1]["routing"]["if_it_fails"], json!(["agy"]));
    // Read from records and the readings a session kept: no provider CLI was
    // started, only Pi's version for the Tools part.
    let calls = rig.read("calls").replace("pi --version\n", "");
    assert_eq!((calls, rig.model_calls().len()), (before, models));
    // The ledger still knows of a success whose record is gone.
    std::fs::remove_dir_all(rig.home.join(".local/state/oms/runs")).unwrap();
    let all = rig.json(&["doctor"])["compatibility"].clone();
    assert!(all[1]["last_success_at"].is_i64(), "{all}");
    assert!(all[0]["last_success_at"].is_null(), "{all}");
}
