//! The Tools part of `doctor`, with stand-ins for every program it asks.
use crate::rig::Rig;
use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, time::Instant};

fn stub(rig: &Rig, name: &str, body: &str) {
    let path = rig.home.join("bin").join(name);
    let _ = fs::remove_file(&path);
    fs::write(
        &path,
        format!("#!/bin/sh\necho \"{name} $*\" >>\"$HOME/probes\"\n{body}\n"),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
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
    let share = rig.home.join(".local/share/oms-v2/pi");
    fs::create_dir_all(share.join("src")).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    rig.put(
        ".local/share/oms-v2/pi/package.json",
        &format!(r#"{{"version":"{version}"}}"#),
    );
    rig.put(
        ".local/share/oms-v2/pi/src/protocol.ts",
        "export const PROTOCOL_VERSION = 2;\n",
    );
    let settings = format!(
        r#"{{"packages":["{}","npm:@ian-pascoe/pi-lsp@0.15.6","npm:pi-mobile@0.3.0"]}}"#,
        share.display()
    );
    rig.put(".pi/agent/settings.json", &settings);
    for (name, version) in [("@ian-pascoe/pi-lsp", "0.15.6"), ("pi-mobile", "0.3.0")] {
        let file = format!(".pi/agent/npm/node_modules/{name}/package.json");
        rig.put(&file, &format!(r#"{{"version":"{version}"}}"#));
    }
    rig.put(
        ".local/state/oms-v2/packages",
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
    let version = concat!(" ", env!("CARGO_PKG_VERSION"), " protocol 2");
    seen("OMS extension", &["ready", version]);
    seen("Pi lsp", &["ready", "0.15.6", "installed by OMS"]);
    seen(
        "Pi mobile",
        &["unsupported version", "0.3.0", "tested with 0.4.0", "yours"],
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
        ".local/share/oms-v2/pi/src/protocol.ts",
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
    assert!(line(&all, "OMS extension").contains("protocol 1; oms-v2 is"));
    assert!(line(&all, "Pi lsp").contains("available"));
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
    let share = rig
        .home
        .join(".local/share/oms-v2/pi")
        .display()
        .to_string();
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
    assert!(!all.iter().any(|l| l.contains("install it: scripts")));

    rig.put(
        "else/settings.json",
        r#"{"packages":["npm:pi-mobile@1.0.0"]}"#,
    );
    rig.env
        .push(("PI_CODING_AGENT_DIR".into(), "~/else".into()));
    assert!(line(&deep(&rig), "Pi mobile").contains("its files are missing"));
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
            "#!/bin/sh\necho ran >\"$HOME/ran\"\n\0oms-v2 build 2.0.0-alpha.1 {revision}\0\n"
        );
        rig.put(".local/bin/oms-v2", &text);
        let path = rig.home.join(".local/bin/oms-v2");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    installed("0123456789ab");
    rig.put(".local/share/oms-v2/pi/revision", "0123456789ab\n");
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
    let oms = line(&all, "oms-v2 ");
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

    rig.put(".local/share/oms-v2/pi/revision", "fedcba987654\n");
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
    let file = rig.home.join("old/oms-v2");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_oms-v2"), &file).unwrap();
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
