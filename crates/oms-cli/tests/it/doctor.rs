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
    let out = rig.cli(&["doctor"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    text.split("\nTools\n")
        .nth(1)
        .unwrap()
        .lines()
        .map(Into::into)
        .collect()
}
fn line<'a>(all: &'a [String], name: &str) -> &'a str {
    all.iter()
        .find(|l| l.starts_with(name))
        .unwrap_or_else(|| panic!("{name}: {all:?}"))
}

#[test]
fn doctor_names_what_runs_beside_oms_and_keeps_secrets_off_the_screen() {
    let rig = rigged();
    let all = lines(&rig);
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
        String::from_utf8(rig.cli(&["doctor"]).stdout).unwrap(),
        rig.json(&["doctor"]).to_string(),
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
    let all = lines(&rig);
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
    let all = lines(&rig);
    assert!(line(&all, "OMS extension").contains("disabled"));
    assert!(line(&all, "Pi mobile").contains("yours"));
    assert!(line(&all, "Pi extensions").contains("does not answer"));
    assert!(line(&all, "gh").contains("login required"));

    rig.put(".pi/agent/settings.json", "{ // mine\n}");
    rig.put("pi.version", "1.9.12");
    let all = lines(&rig);
    assert!(line(&all, "Pi settings").contains("cannot read settings.json"));
    assert!(line(&all, "Pi ").contains("unsupported version"));
    assert!(!all.iter().any(|l| l.contains("install it: scripts")));

    rig.put(
        "else/settings.json",
        r#"{"packages":["npm:pi-mobile@1.0.0"]}"#,
    );
    rig.env
        .push(("PI_CODING_AGENT_DIR".into(), "~/else".into()));
    assert!(line(&lines(&rig), "Pi mobile").contains("its files are missing"));
}

#[test]
fn a_probe_that_hangs_does_not_hang_doctor() {
    let rig = rigged();
    stub(&rig, "ssh", "sleep 60");
    stub(&rig, "gh", "sleep 60");
    let start = Instant::now();
    let all = lines(&rig);
    assert!(start.elapsed().as_secs() < 20);
    assert!(line(&all, "ssh").contains("does not answer"));
    assert!(line(&all, "gh").contains("does not answer"));
    let probes = fs::read_to_string(rig.home.join("probes")).unwrap();
    assert!(!probes.contains("gh auth token"), "asked again: {probes}");
}
