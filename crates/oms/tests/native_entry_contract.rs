use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
static NEXT: AtomicUsize = AtomicUsize::new(0);
static OMS_DIGEST: OnceLock<String> = OnceLock::new();

fn alloc_short_runtime_dir() -> PathBuf {
    use std::os::unix::fs::DirBuilderExt;
    let pid = std::process::id();
    for raw_base in [std::env::temp_dir(), PathBuf::from("/tmp")] {
        let Ok(base) = std::fs::canonicalize(&raw_base) else {
            continue;
        };
        for _ in 0..1000 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let cand = base.join(format!("oms-rt-{pid}-{n}"));
            if cand.to_string_lossy().len() > 48 {
                break;
            }
            match std::fs::DirBuilder::new().mode(0o700).create(&cand) {
                Ok(()) => return cand,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => break,
            }
        }
    }
    panic!("cannot allocate short 0700 runtime directory");
}

struct Fixture(PathBuf, PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "oms-native-entry-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(&root)
                .status()
                .unwrap()
                .success()
        );
        let revision = "1111111111111111111111111111111111111111";
        std::fs::write(root.join(".git/HEAD"), format!("{revision}\n")).unwrap();
        let dir = root.join("target/oms-native").join(revision);
        std::fs::create_dir_all(&dir).unwrap();
        // Copy out-of-process so concurrent test threads doing fork()+exec()
        // never inherit a writable FD to the copied executable (ETXTBSY).
        assert!(
            Command::new("cp")
                .arg(env!("CARGO_BIN_EXE_oms"))
                .arg(dir.join("oms"))
                .status()
                .unwrap()
                .success()
        );
        let digest = OMS_DIGEST.get_or_init(|| {
            format!(
                "{:x}",
                Sha256::digest(std::fs::read(env!("CARGO_BIN_EXE_oms")).unwrap())
            )
        });
        std::fs::write(dir.join("manifest.json"), format!("{{\"schema\":1,\"source_commit\":\"{revision}\",\"artifacts\":{{\"oms\":\"{digest}\"}}}}" )).unwrap();
        std::fs::write(dir.join("oms.sha256"), format!("{digest}\n")).unwrap();
        std::fs::create_dir(root.join("scripts")).unwrap();
        let source = std::env::var_os("OMS_CONTRACT_REPO")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
        std::fs::copy(source.join("scripts/oms"), root.join("scripts/oms")).unwrap();
        std::fs::create_dir(root.join("scripts/lib")).unwrap();
        std::fs::copy(
            source.join("scripts/lib/platform.sh"),
            root.join("scripts/lib/platform.sh"),
        )
        .unwrap();
        Self(root, alloc_short_runtime_dir())
    }
    fn runtime_dir(&self) -> &std::path::Path {
        &self.1
    }
    fn binary(&self) -> PathBuf {
        self.0
            .join("target/oms-native/1111111111111111111111111111111111111111/oms")
    }
    fn tool_path(&self) -> PathBuf {
        use std::os::unix::fs::symlink;
        let bin = self.0.join("tools");
        std::fs::create_dir(&bin).unwrap();
        for name in [
            "bash", "git", "dirname", "uname", "readlink", "awk", "wc", "sort", "env",
        ] {
            let path = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .map(|p| p.join(name))
                .find(|p| p.is_file())
                .unwrap();
            symlink(std::fs::canonicalize(path).unwrap(), bin.join(name)).unwrap();
        }
        let paths = std::env::var_os("PATH").unwrap();
        let (name, executable) = ["sha256sum", "shasum", "openssl"]
            .into_iter()
            .find_map(|name| {
                std::env::split_paths(&paths)
                    .map(|p| p.join(name))
                    .find(|p| p.is_file())
                    .map(|p| (name, p))
            })
            .expect("portable SHA-256 tool required by the public bootstrap");
        symlink(std::fs::canonicalize(executable).unwrap(), bin.join(name)).unwrap();
        bin
    }
    fn guarded_tools(&self) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let bin = self.tool_path();
        std::fs::write(
            bin.join("python3"),
            "#!/bin/sh\n: > \"$OMS_TEST_PREFLIGHT\"\nexit 99\n",
        )
        .unwrap();
        std::fs::set_permissions(bin.join("python3"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        for name in ["data", "home", "global"] {
            std::fs::create_dir(self.0.join(name)).unwrap();
        }
        assert!(
            self.command(&bin, &bin.join("git"))
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success()
        );
        bin
    }
    fn command(&self, bin: &std::path::Path, program: &std::path::Path) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.0.join("data"))
            .env("PATH", bin)
            .env("HOME", self.0.join("home"))
            .env("XDG_RUNTIME_DIR", self.runtime_dir())
            .env("OMS_LOCK_DIR", self.0.join("locks"))
            .env("OH_MY_SETTING_ROLES_DIR", self.0.join("global"))
            .env("OMS_PYTHON_RUNTIME_ROOT", self.0.join("missing-python"))
            .env("OMS_TEST_PREFLIGHT", self.0.join("preflight"))
            .env("OMS_HARNESS_CHILD", "0")
            .env("OMS_HARNESS_DELEGATE_DEPTH", "0");
        for key in [
            "OMS_ROOM_REPO",
            "OMS_ROOM_ID",
            "OMS_ROOM_PARTICIPANT",
            "OMS_FAIL_LEDGER",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
        ] {
            command.env_remove(key);
        }
        command
    }
    fn public(&self, bin: &std::path::Path) -> Command {
        let mut command = self.command(bin, &bin.join("bash"));
        command.arg(self.0.join("scripts/oms"));
        command
    }
    fn private(&self, bin: &std::path::Path, mode: &str) -> Command {
        let mut command = self.command(bin, &self.binary());
        command
            .arg(mode)
            .arg(&self.0)
            .args(["1111111111111111111111111111111111111111", "--"]);
        command
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.1);
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

fn exact(output: std::process::Output, code: i32, stdout: &[u8], stderr: &[u8]) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(stdout)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(stderr)
    );
    assert_eq!(output.stdout, stdout);
    assert_eq!(output.stderr, stderr);
}

fn files(root: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    fn visit(
        root: &std::path::Path,
        path: &std::path::Path,
        found: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
    ) {
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            found.insert(
                path.strip_prefix(root).unwrap().to_path_buf(),
                if path.is_dir() {
                    vec![]
                } else {
                    std::fs::read(&path).unwrap()
                },
            );
            if path.is_dir() {
                visit(root, &path, found);
            }
        }
    }
    let mut found = std::collections::BTreeMap::new();
    visit(root, root, &mut found);
    found
}

#[test]
fn dispatch_availability_does_not_replace_incoming_source_proof() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let bin = f.tool_path();
    for name in ["data", "home", "global", "config", "state", "cache"] {
        std::fs::create_dir(f.0.join(name)).unwrap();
        std::fs::set_permissions(f.0.join(name), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::set_permissions(&f.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let run = |args: &[&str]| {
        f.private(&bin, "--oms-dispatch")
            .env("XDG_CONFIG_HOME", f.0.join("config"))
            .env("XDG_DATA_HOME", f.0.join("data"))
            .env("XDG_STATE_HOME", f.0.join("state"))
            .env("XDG_CACHE_HOME", f.0.join("cache"))
            .env("OMS_INSTALL_RECEIPT", f.0.join("config/install.json"))
            .env("TMPDIR", &f.0)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(run(&["list"]).status.success());
    let before = files(&f.0.join("home"));
    let out = run(&["link", "--plan"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("native payload/source proof failed"));
    assert_eq!(files(&f.0.join("home")), before);
    assert!(!f.0.join("config/install.json").exists());
    assert!(files(&f.0.join("data")).is_empty());
}

#[test]
fn native_state_views_use_fresh_canonical_runtime_evidence() {
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let repo = f.0.join("data");
    let project = repo.join("PROJECT.md");
    std::fs::write(
        &project,
        "# Project\n\n## Acceptance\n- A canonical criterion is visible.\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = f
            .public(&bin)
            .current_dir(&f.0)
            .env_remove("OMS_STATE_REPO")
            .env("OMS_AGENT_TASK_TTL", "604800")
            .args(args)
            .output()
            .unwrap();
        assert!(
            !output.stdout.is_empty(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let path = repo.to_str().unwrap();
    let canonical = run(&["runtime", "envelope", "show", "--repo", path]);
    assert_eq!(canonical["criteria"].as_array().unwrap().len(), 1);
    assert!(!canonical["next_actions"].as_array().unwrap().is_empty());
    let state = run(&["state", "--repo", path, "--json"]);
    assert_eq!(state["runtime"]["healthy"], true);
    assert_eq!(state["runtime"]["criteria"], canonical["criteria"]);
    assert_eq!(state["runtime"]["next_actions"], canonical["next_actions"]);
    let dashboard = run(&["state", "dashboard", "--repo", path, "--json"]);
    assert_eq!(dashboard["acceptance"]["criteria"], canonical["criteria"]);
    // Each command reads current producers, not the preceding rendered envelope.
    std::fs::write(&project, "# Project\n\n## Acceptance\n- A revised canonical criterion is visible.\n- Another criterion is visible.\n").unwrap();
    let refreshed = run(&["state", "--repo", path, "--json"]);
    assert_eq!(
        refreshed["runtime"]["criteria"].as_array().unwrap().len(),
        2
    );
    assert_ne!(refreshed["runtime"]["criteria"], canonical["criteria"]);

    std::fs::write(&project, "# Project\n\n## 목표\nProject objective\n").unwrap();
    let plan = repo.join(".oms/plan/tasks.json");
    let packet = repo.join(".oms/task/current.md");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::create_dir_all(packet.parent().unwrap()).unwrap();
    let active_plan = r#"{"schema":3,"goal":"Plan objective","tasks":{"one":{"id":"one","title":"Task one","state":"ready","depends":[]}}}"#;
    std::fs::write(&plan, active_plan).unwrap();
    let recent = oms_command_room::now();
    for (activity, expected, source) in [
        (recent.as_str(), "Packet objective", "task"),
        ("2000-01-01T00:00:00Z", "Plan objective", "plan"),
        ("", "Plan objective", "plan"),
        ("bad-date", "Plan objective", "plan"),
        ("2999-01-01T00:00:00Z", "Plan objective", "plan"),
    ] {
        let raw = format!(
            "# Active Task\n- task_id: handoff\n- status: active\n- updated: {activity}\n\n## Goal\nPacket objective\n"
        );
        std::fs::write(&packet, &raw).unwrap();
        let objective = serde_json::json!({"text":expected,"source":source});
        let envelope = run(&["runtime", "envelope", "show", "--repo", path]);
        assert_eq!(envelope["objective"], objective, "{envelope}");
        assert_eq!(envelope["task"]["goal"], "Packet objective");
        let state = run(&["state", "--repo", path, "--json"]);
        assert_eq!(state["runtime"]["objective"], objective);
        assert_eq!(state["task"]["goal"], "Packet objective");
        assert_eq!(
            run(&["state", "dashboard", "--repo", path, "--json"])["goal"],
            objective
        );
        let panel = run(&[
            "state",
            "dashboard",
            "--repo",
            path,
            "--json",
            "--panel-snapshot",
        ]);
        assert_eq!(panel["dashboard"]["goal"], expected);
        assert_eq!(std::fs::read_to_string(&packet).unwrap(), raw);
        assert_eq!(std::fs::read_to_string(&plan).unwrap(), active_plan);
    }
    // An untouched open plan is dormant through the canonical runtime; a fresh
    // history entry (amend leaves `updated` alone) is activity.
    let actions = |history: &str| {
        let raw = format!(
            r#"{{"schema":3,"goal":"Plan objective","tasks":{{"one":{{"id":"one","title":"Task one","state":"ready","depends":[],"created":"2000-01-01T00:00:00Z","updated":"2000-01-01T00:00:00Z","history":[{history}]}}}}}}"#
        );
        std::fs::write(&plan, raw).unwrap();
        let envelope = run(&["runtime", "envelope", "show", "--repo", path]);
        envelope["next_actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert!(actions("").contains(&"inspect_dormant_plan".to_owned()));
    let amended = actions(&format!(r#"{{"kind":"amended","ts":"{recent}"}}"#));
    assert!(
        !amended.contains(&"inspect_dormant_plan".to_owned()),
        "{amended:?}"
    );
    let empty_plan = r#"{"schema":3,"goal":"Original plan objective","tasks":{}}"#;
    std::fs::write(&plan, empty_plan).unwrap();
    let envelope = run(&["runtime", "envelope", "show", "--repo", path]);
    assert_eq!(
        envelope["objective"],
        serde_json::json!({"text":"Project objective","source":"project"})
    );
    assert_eq!(std::fs::read_to_string(&plan).unwrap(), empty_plan);
}

#[test]
fn public_entry_dispatches_without_python() {
    let f = Fixture::new();
    use std::os::unix::fs::PermissionsExt;
    let bin = f.tool_path();
    let python = bin.join("python3");
    std::fs::write(&python, "#!/bin/sh\n: > \"$OMS_TEST_PREFLIGHT\"\nexit 99\n").unwrap();
    std::fs::set_permissions(&python, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new(bin.join("bash"))
        .arg(f.0.join("scripts/oms"))
        .args(["runtime", "context-inspect", "--help"])
        .env("PATH", &bin)
        .env("OMS_TEST_PREFLIGHT", f.0.join("preflight"))
        .env("OMS_PYTHON_RUNTIME_ROOT", f.0.join("missing"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("context-inspect"));
    assert!(!f.0.join("preflight").exists());
}

#[test]
fn dispatch_owns_runtime_subcommands_and_rejects_unowned_tools() {
    let f = Fixture::new();
    let owned = Command::new(f.binary())
        .arg("--oms-dispatch")
        .arg(&f.0)
        .args([
            "1111111111111111111111111111111111111111",
            "--",
            "runtime",
            "envelope",
            "--help",
        ])
        .output()
        .unwrap();
    assert_eq!(owned.status.code(), Some(0));
    assert!(!owned.stdout.is_empty());

    for sub in ["ssh-adapter", "exec-snapshot", "resources"] {
        let out = Command::new(f.binary())
            .arg("--oms-dispatch")
            .arg(&f.0)
            .args([
                "1111111111111111111111111111111111111111",
                "--",
                "runtime",
                sub,
                "--help",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{sub}");
        assert!(!out.stdout.is_empty(), "{sub}");
    }

    exact(
        Command::new(f.binary())
            .arg("--oms-select")
            .arg(&f.0)
            .args([
                "1111111111111111111111111111111111111111",
                "--",
                "unowned-legacy-probe",
                "--help",
            ])
            .output()
            .unwrap(),
        75,
        b"",
        b"",
    );
    exact(
        Command::new(f.binary())
            .arg("--oms-dispatch")
            .arg(&f.0)
            .args([
                "1111111111111111111111111111111111111111",
                "--",
                "unowned-legacy-probe",
                "--help",
            ])
            .output()
            .unwrap(),
        2,
        b"",
        b"error: unknown tool: unowned-legacy-probe (run: oms list --all)\n",
    );
}

#[test]
fn public_source_symlink_and_copy_use_native_without_interpreter() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let linked = f.0.join("linked");
    symlink(f.0.join("scripts/oms"), &linked).unwrap();
    let copied = f.0.join("copy");
    let quoted = f.0.join("source ' with spaces");
    std::fs::create_dir(&quoted).unwrap();
    symlink(f.0.join("scripts/oms"), quoted.join("oms")).unwrap();
    let rendered = Command::new("bash")
        .args([
            "-c",
            "printf '#!/usr/bin/env bash\\nexec \"${BASH:-bash}\" %q \"$@\"\\n' \"$1\"",
            "renderer",
        ])
        .arg(quoted.join("oms"))
        .output()
        .unwrap();
    assert!(rendered.status.success());
    std::fs::write(&copied, rendered.stdout).unwrap();
    for entry in [&f.0.join("scripts/oms"), &linked, &copied] {
        let out = Command::new("bash")
            .arg(entry)
            .args([
                "runtime",
                "--repo=context-inspect",
                "context-inspect",
                "--help",
            ])
            .env("PATH", &bin)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains("context-inspect"));
        for args in [
            vec!["runtime", "experiment", "template", "--help"],
            vec!["artifact-index", "telemetry", "--help"],
            vec!["input", "attach", "file", "--help"],
            vec!["agent-events", "show", "--bundle", "--help"],
        ] {
            let output = Command::new("bash")
                .arg(entry)
                .args(args)
                .env("PATH", &bin)
                .env("OMS_TEST_PREFLIGHT", f.0.join("preflight"))
                .env("OMS_PYTHON_RUNTIME_ROOT", f.0.join("missing-python"))
                .env("OMS_HARNESS_CHILD", "0")
                .env("OMS_HARNESS_DELEGATE_DEPTH", "0")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(!output.stdout.is_empty());
            assert!(output.stderr.is_empty());
        }
    }
    let out = Command::new("bash")
        .arg(&copied)
        .args(["runtime", "context-inspect", "--session", "missing"])
        .env("PATH", &bin)
        .env("OMS_HARNESS_CHILD", "1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("a harness child"));
    assert!(!f.0.join("preflight").exists());
}

#[test]
fn corrupt_manifest_fails_closed() {
    let f = Fixture::new();
    let bin = f.tool_path();
    let path = f.binary().parent().unwrap().join("manifest.json");
    let valid = std::fs::read(&path).unwrap();
    for invalid in ["", "{}", "{", "{\"schema\":\"1\"}"] {
        std::fs::write(&path, invalid).unwrap();
        let out = Command::new("bash")
            .arg(f.0.join("scripts/oms"))
            .args(["runtime", "context-inspect", "--help"])
            .env("PATH", &bin)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("native manifest"));
    }
    let mut padded = valid;
    padded.resize(4 * 1024 * 1024, b' ');
    std::fs::write(&path, &padded).unwrap();
    let call = || {
        Command::new("bash")
            .arg(f.0.join("scripts/oms"))
            .args(["runtime", "context-inspect", "--help"])
            .env("PATH", &bin)
            .output()
            .unwrap()
    };
    assert!(call().status.success());
    padded.push(b' ');
    std::fs::write(&path, padded).unwrap();
    let out = call();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn nonfinite_manifest_values_are_rejected() {
    let f = Fixture::new();
    let path = f.binary().parent().unwrap().join("manifest.json");
    let valid = std::fs::read_to_string(&path).unwrap();
    for constant in ["NaN", "Infinity", "-Infinity"] {
        std::fs::write(
            &path,
            format!("{},\"extra\":{constant}}}", &valid[..valid.len() - 1]),
        )
        .unwrap();
        let out = Command::new(f.binary())
            .arg("--oms-dispatch")
            .arg(&f.0)
            .args([
                "1111111111111111111111111111111111111111",
                "--",
                "runtime",
                "context-inspect",
                "--help",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("invalid native manifest"));
    }
}

#[test]
fn manifest_extra_large_integer_is_valid() {
    let f = Fixture::new();
    let path = f.binary().parent().unwrap().join("manifest.json");
    let valid = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        format!(
            "{},\"extra\":{}}}",
            &valid[..valid.len() - 1],
            "9".repeat(5000)
        ),
    )
    .unwrap();
    let out = Command::new(f.binary())
        .arg("--oms-dispatch")
        .arg(&f.0)
        .args([
            "1111111111111111111111111111111111111111",
            "--",
            "runtime",
            "context-inspect",
            "--help",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn root_option_errors_and_raw_paths_stay_native() {
    use std::os::unix::ffi::OsStringExt;
    let f = Fixture::new();
    let bin = f.tool_path();
    for args in [
        vec![
            "runtime".into(),
            "--repo".into(),
            "--pretty".into(),
            "context-inspect".into(),
        ],
        vec![
            "runtime".into(),
            "context-inspect".into(),
            "--limit".into(),
            "0".into(),
        ],
        vec![
            "runtime".into(),
            "context-inspect".into(),
            "--limit".into(),
            "malformed".into(),
        ],
        vec![
            "runtime".into(),
            "--repo".into(),
            std::ffi::OsString::from_vec(b"bad\xff".to_vec()),
            "context-inspect".into(),
            "--session".into(),
            "missing".into(),
        ],
    ] {
        let out = Command::new("bash")
            .arg(f.0.join("scripts/oms"))
            .args(args)
            .env("PATH", &bin)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("python"));
    }
}

#[test]
fn root_errors_match_standalone_without_legacy_fallback() {
    let f = Fixture::new();
    let bin = f.tool_path();
    for args in [
        vec!["runtime", "--repo", "-h", "context-inspect"],
        vec!["runtime", "--repo", "--help"],
        vec!["runtime", "--repo", "--version"],
        vec!["runtime", "-h=foo", "context-inspect"],
        vec!["runtime", "--help=foo", "context-inspect"],
        vec!["runtime", "--version=foo", "context-inspect"],
        vec!["runtime", "--", "-h", "context-inspect"],
        vec!["runtime", "--", "--unknown", "context-inspect"],
        vec!["runtime", "-", "context-inspect"],
    ] {
        let expected = Command::new(env!("CARGO_BIN_EXE_oms"))
            .args(&args)
            .output()
            .unwrap();
        let actual = Command::new("bash")
            .arg(f.0.join("scripts/oms"))
            .args(&args)
            .env("PATH", &bin)
            .output()
            .unwrap();
        assert_eq!(
            actual.status.code(),
            expected.status.code(),
            "{args:?}: {}",
            String::from_utf8_lossy(&actual.stderr)
        );
        assert_eq!(actual.stdout, expected.stdout, "{args:?}");
        assert_eq!(actual.stderr, expected.stderr, "{args:?}");
    }
}

#[test]
fn foreign_git_environment_does_not_choose_payload() {
    let f = Fixture::new();
    let bin = f.tool_path();
    let foreign = f.0.join("other");
    std::fs::create_dir(&foreign).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&foreign)
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(foreign.join(".git/HEAD"), format!("{}\n", "2".repeat(40))).unwrap();
    let out = Command::new("bash")
        .arg(f.0.join("scripts/oms"))
        .args(["runtime", "context-inspect", "--help"])
        .env("PATH", bin)
        .env("GIT_DIR", foreign.join(".git"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn absent_corrupt_and_declined_payloads_never_execute_shell_files() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let bin = f.tool_path();
    let rogue = f.0.join("scripts/runtime.sh");
    std::fs::write(&rogue, "echo unexpected\n").unwrap();
    symlink(&rogue, f.0.join("scripts/custom.sh")).unwrap();
    exact(
        Command::new("bash")
            .arg(f.0.join("scripts/oms"))
            .arg("custom")
            .env("PATH", &bin)
            .output()
            .unwrap(),
        2,
        b"",
        b"error: unknown tool: custom (run: oms list --all)\n",
    );
    let current = f.binary().parent().unwrap().to_path_buf();
    let old = current.with_file_name("2222222222222222222222222222222222222222");
    std::fs::rename(&current, &old).unwrap();
    let call = || {
        Command::new("bash")
            .arg(f.0.join("scripts/oms"))
            .args(["runtime", "--help"])
            .env("PATH", &bin)
            .output()
            .unwrap()
    };
    let out = call();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("native payload unavailable"));
    symlink(&old, &current).unwrap();
    let out = call();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn private_dispatch_accepts_symlinked_checkout_parent() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let alias = f.0.join("alias");
    symlink(&f.0, &alias).unwrap();
    let out = Command::new(f.binary())
        .arg("--oms-dispatch")
        .arg(alias)
        .args([
            "1111111111111111111111111111111111111111",
            "--",
            "runtime",
            "context-inspect",
            "--help",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn public_entry_executes_native_context_modes() {
    let f = Fixture::new();
    let bin = f.tool_path();
    std::fs::write(f.0.join("session.jsonl"), b"{}\n").unwrap();
    for args in [
        vec!["--session", "session.jsonl"],
        vec!["--session", "session.jsonl", "--timeline"],
        vec!["--injections"],
        vec!["--injections", "--limit", "100"],
    ] {
        let out = Command::new("bash")
            .arg(f.0.join("scripts/oms"))
            .current_dir(&f.0)
            .args(["runtime", "--repo"])
            .arg(&f.0)
            .arg("context-inspect")
            .args(args)
            .env("PATH", &bin)
            .env_remove("OMS_HARNESS_CHILD")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(serde_json::from_slice::<serde_json::Value>(&out.stdout).is_ok());
    }
}

#[test]
fn public_entry_forwards_interrupt_to_native_command() {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::time::{Duration, Instant};
    let f = Fixture::new();
    let bin = f.tool_path();
    let git = bin.join("git");
    let real_git = std::fs::canonicalize(&git).unwrap();
    std::fs::remove_file(&git).unwrap();
    std::fs::write(&git, format!("#!/bin/sh\ncase \"$*\" in *'rev-parse --verify HEAD'*) printf '%s\\n' 1111111111111111111111111111111111111111;; *'rev-parse --show-toplevel'*) read -r unused < \"$OMS_TEST_FIFO\";; *) exec '{}' \"$@\";; esac\n", real_git.display())).unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fifo = f.0.join("git-config");
    nix::unistd::mkfifo(
        &fifo,
        nix::sys::stat::Mode::S_IRUSR | nix::sys::stat::Mode::S_IWUSR,
    )
    .unwrap();
    let mut child = Command::new("bash")
        .arg(f.0.join("scripts/oms"))
        .args(["runtime", "--repo"])
        .arg(&f.0)
        .args(["context-inspect", "missing"])
        .env("PATH", &bin)
        .env("OMS_TEST_FIFO", &fifo)
        .env_remove("OMS_HARNESS_CHILD")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let timeout = std::env::var("OMS_TEST_CALL_TIMEOUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let writer = loop {
        if let Ok(file) = std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(nix::libc::O_NONBLOCK)
            .open(&fifo)
        {
            break file;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("native command exited before opening fixture: {status}");
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("git did not open fixture");
        }
        std::thread::yield_now();
    };
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(child.id() as i32),
        nix::sys::signal::Signal::SIGINT,
    )
    .unwrap();
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("native command did not stop");
        }
        std::thread::yield_now();
    }
    drop(writer);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(130));
    assert!(out.stdout.is_empty());
    assert_eq!(out.stderr, b"runtime-core: interrupted\n");
}

#[test]
fn tampered_executable_is_rejected_before_execution() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let bin = f.tool_path();
    let marker = f.0.join("unrelated-executed");
    std::fs::write(
        f.binary(),
        b"#!/bin/sh\nprintf executed > \"$OMS_UNRELATED_MARKER\"\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(f.binary(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = Command::new("bash")
        .arg(f.0.join("scripts/oms"))
        .args(["runtime", "context-inspect", "--help"])
        .env("PATH", &bin)
        .env("OMS_UNRELATED_MARKER", &marker)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("checksum mismatch"));
    assert!(
        !marker.exists(),
        "unrelated candidate executed before validation"
    );
}

#[test]
fn missing_or_malformed_preexecution_checksum_fails_closed() {
    let f = Fixture::new();
    let bin = f.tool_path();
    let checksum = f.binary().parent().unwrap().join("oms.sha256");
    let call = || {
        Command::new("bash")
            .arg(f.0.join("scripts/oms"))
            .args(["runtime", "context-inspect", "--help"])
            .env("PATH", &bin)
            .output()
            .unwrap()
    };
    for invalid in [
        Vec::new(),
        vec![b'a'; 64],
        vec![b'a'; 66],
        [vec![b'z'; 64], vec![b'\n']].concat(),
        [vec![b'0'; 64], vec![b'\n']].concat(),
    ] {
        std::fs::write(&checksum, invalid).unwrap();
        let out = call();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
    std::fs::remove_file(&checksum).unwrap();
    let out = call();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn public_failure_namespace_runs_without_python_and_preserves_caller_directory() {
    let cases: &[(&[&str], i32, &str)] = &[
        (
            &["runtime", "--foo bar", "failure", "catalog"],
            2,
            "argument command: invalid choice: '--foo bar'",
        ),
        (&["runtime", "failure", "catalog"], 0, "provider_capacity"),
        (
            &["runtime", "failure", "classify", "-fail now"],
            0,
            "unknown_failure",
        ),
        (
            &[
                "runtime", "--repo", "chosen", "--pretty", "failure", "catalog",
            ],
            0,
            "\n  ",
        ),
        (
            &[
                "runtime", "--repo", "missing", "failure", "--repo", "chosen", "catalog",
            ],
            0,
            "provider_capacity",
        ),
        (
            &["runtime", "--repo", "-a b", "failure", "catalog"],
            2,
            "repository path is not a directory: -a b",
        ),
        (
            &["runtime", "--bogus", "failure", "classify", "text"],
            2,
            "unrecognized arguments: --bogus",
        ),
        (&["runtime", "failure", "unknown"], 2, "invalid choice"),
    ];
    for (argv, status, fragment) in cases {
        let f = Fixture::new();
        let bin = f.tool_path();
        let data = f.0.join("data");
        std::fs::create_dir_all(data.join("chosen")).unwrap();
        let output = Command::new(bin.join("bash"))
            .arg(f.0.join("scripts/oms"))
            .args(*argv)
            .current_dir(&data)
            .env("PATH", &bin)
            .env("OMS_PYTHON_RUNTIME_ROOT", f.0.join("missing-python"))
            .env("OMS_HARNESS_CHILD", "1")
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(*status),
            "{argv:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = if *status == 0 {
            &output.stdout
        } else {
            &output.stderr
        };
        assert!(
            String::from_utf8_lossy(bytes).contains(fragment),
            "{argv:?}: {}",
            String::from_utf8_lossy(bytes)
        );
        if *status == 0 {
            assert!(output.stderr.is_empty());
        } else {
            assert!(output.stdout.is_empty());
        }
    }
}

#[test]
fn public_telemetry_normal_and_grouped_match_canonical_goldens() {
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let data = f.0.join("data");
    std::fs::create_dir_all(data.join(".oms/artifacts")).unwrap();
    let fixtures: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../oms-command-telemetry/tests/fixtures.json"
    ))
    .unwrap();
    for fixture in fixtures
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| matches!(v["name"].as_str(), Some("empty" | "minimal")))
    {
        std::fs::write(
            data.join(".oms/artifacts/index.jsonl"),
            fixture["index"].as_str().unwrap(),
        )
        .unwrap();
        let before = files(&data);
        for case in fixture["cases"].as_array().unwrap() {
            for (json, expected) in [(false, "human"), (true, "json")] {
                let mut command = f.public(&bin);
                command.args(["artifact-index", "--repo", ".", "telemetry"]);
                command.args(
                    case["args"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_str().unwrap()),
                );
                if json {
                    command.arg("--json");
                }
                exact(
                    command.output().unwrap(),
                    0,
                    case[expected].as_str().unwrap().as_bytes(),
                    b"",
                );
            }
        }
        assert_eq!(files(&data), before);
    }
    exact(
        f.public(&bin)
            .args(["artifact-index", "telemetry", "--help"])
            .output()
            .unwrap(),
        0,
        include_bytes!("../../oms-command-telemetry/src/usage.txt"),
        b"",
    );
    exact(f.public(&bin).args(["artifact-index", "telemetry", "--by", "bad"]).output().unwrap(), 2, b"", b"error: --by must be day, model, provider, task, role or effort\nhint: run `oms artifact-index --help` for usage\n");
    assert!(!f.0.join("preflight").exists());
}

#[test]
fn public_input_snapshots_and_cli_goldens_stay_native_for_parents() {
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let data = f.0.join("data");
    assert!(
        f.command(&bin, &bin.join("git"))
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    let cases: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../oms-command-input/tests/fixtures/cli.json"
    ))
    .unwrap();
    let before = files(&data);
    for case in cases.as_array().unwrap() {
        let args: Vec<_> = case["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        if !matches!(
            args.as_slice(),
            ["attach", "file" | "selection", "--help" | "--repo"]
                | ["attachment" | "attachments", "--help" | "--repo"]
        ) {
            continue;
        }
        let code = case["exit"].as_i64().unwrap() as i32;
        let error = format!(
            "{}{}",
            case["stderr"].as_str().unwrap(),
            if code == 2 {
                "hint: run `oms input --help` for usage\n"
            } else {
                ""
            }
        );
        exact(
            f.public(&bin).arg("input").args(args).output().unwrap(),
            code,
            case["stdout"].as_str().unwrap().as_bytes(),
            error.as_bytes(),
        );
    }
    assert_eq!(files(&data), before);
    std::fs::write(data.join("source.txt"), b"first\nlast\n").unwrap();
    let mut expected = files(&data);
    exact(
        f.public(&bin)
            .args(["input", "attachments"])
            .output()
            .unwrap(),
        0,
        b"{\n  \"attachments\": [],\n  \"schema\": 1\n}\n",
        b"",
    );
    for args in [
        vec!["attach", "file", "source.txt"],
        vec![
            "attach",
            "selection",
            "--source",
            "text",
            "--origin",
            "fixture",
            "--text",
            "selected",
        ],
    ] {
        let output = f.public(&bin).arg("input").args(args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty());
        let record: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let id = record["id"].as_str().unwrap();
        let folder = data.join(".oms/inputs/attachments").join(id);
        assert_eq!(
            std::fs::read(folder.join("meta.json")).unwrap(),
            output.stdout
        );
        for path in [".oms", ".oms/inputs", ".oms/inputs/attachments"] {
            expected.insert(PathBuf::from(path), vec![]);
        }
        expected.insert(PathBuf::from(".oms/inputs/.gitignore"), b"*\n".to_vec());
        expected.insert(folder.strip_prefix(&data).unwrap().to_path_buf(), vec![]);
        for name in ["meta.json", "content.txt"] {
            expected.insert(
                folder.join(name).strip_prefix(&data).unwrap().to_path_buf(),
                std::fs::read(folder.join(name)).unwrap(),
            );
        }
        assert_eq!(files(&data), expected);
        let before = files(&data);
        let retrieved = f
            .public(&bin)
            .args(["input", "attachment", id, "--full"])
            .output()
            .unwrap();
        assert_eq!(
            retrieved.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&retrieved.stderr)
        );
        assert!(retrieved.stderr.is_empty());
        let result: serde_json::Value = serde_json::from_slice(&retrieved.stdout).unwrap();
        assert_eq!(
            result["content"].as_str().unwrap().as_bytes(),
            std::fs::read(folder.join("content.txt")).unwrap()
        );
        let listing = f
            .public(&bin)
            .args(["input", "attachments"])
            .output()
            .unwrap();
        assert_eq!(listing.status.code(), Some(0));
        assert!(listing.stderr.is_empty());
        let result: serde_json::Value = serde_json::from_slice(&listing.stdout).unwrap();
        assert!(
            result["attachments"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["id"] == id)
        );
        assert_eq!(files(&data), before);
    }
    assert!(!f.0.join("preflight").exists());
}

#[test]
fn public_attempt_bundle_matches_canonical_json_and_text() {
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let data = f.0.join("data");
    for (name, bytes) in [
        (
            ".oms/lifecycle/events.jsonl",
            include_bytes!("../../oms-command-operations/tests/fixtures/events.jsonl").as_slice(),
        ),
        (
            ".oms/artifacts/index.jsonl",
            include_bytes!("../../oms-command-operations/tests/fixtures/artifacts.jsonl")
                .as_slice(),
        ),
        (
            ".oms/failures.jsonl",
            include_bytes!("../../oms-command-operations/tests/fixtures/failures.jsonl").as_slice(),
        ),
        (
            "transcript.jsonl",
            include_bytes!("../../oms-command-operations/tests/fixtures/transcript.jsonl")
                .as_slice(),
        ),
    ] {
        let path = data.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    let before = files(&data);
    for (extra, expected) in [
        (
            &[][..],
            include_bytes!("../../oms-command-operations/tests/fixtures/bundle.txt").as_slice(),
        ),
        (
            &["--json"][..],
            include_bytes!("../../oms-command-operations/tests/fixtures/bundle.json").as_slice(),
        ),
    ] {
        exact(
            f.public(&bin)
                .args([
                    "agent-events",
                    "--repo",
                    ".",
                    "show",
                    "--attempt",
                    "attempt1",
                    "--bundle",
                    "--transcript",
                    "transcript.jsonl",
                ])
                .args(extra)
                .output()
                .unwrap(),
            0,
            expected,
            b"",
        );
    }
    exact(
        f.public(&bin)
            .args(["agent-events", "show", "--bundle", "--help"])
            .output()
            .unwrap(),
        0,
        include_bytes!("../../oms-command-operations/tests/fixtures/help.txt"),
        b"",
    );
    exact(f.public(&bin).args(["agent-events", "show", "--bundle"]).output().unwrap(), 2, b"", b"usage: oms agent-events show [-h] --attempt ATTEMPT [--json] [--bundle]\n                            [--transcript PATH]\noms agent-events show: error: the following arguments are required: --attempt\nhint: run `oms agent-events --help` for usage\n");
    assert_eq!(files(&data), before);
    assert!(!f.0.join("preflight").exists());
}

#[test]
fn selection_is_inert_and_unowned_dispatch_reports_error() {
    use std::os::unix::ffi::OsStringExt;
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let data = f.0.join("data");
    std::fs::create_dir(data.join(".oms")).unwrap();
    std::fs::write(data.join(".oms/inputs"), b"must never be read as state").unwrap();
    let before = files(&data);
    for (argv, dispatch_err) in [
        (
            vec!["slurm-submit".into(), "--help".into()],
            b"error: unknown tool: slurm-submit (use: oms slurm submit)\n".as_slice(),
        ),
        (
            vec!["slurm-lint.sh".into(), "--help".into()],
            b"error: unknown tool: slurm-lint.sh (run: oms list --all)\n".as_slice(),
        ),
        (
            vec!["harness-hook.sh".into()],
            b"error: unknown tool: harness-hook.sh (run: oms list --all)\n".as_slice(),
        ),
        (
            vec![std::ffi::OsString::from("")],
            b"error: unknown tool:  (run: oms list --all)\n".as_slice(),
        ),
        (
            vec!["artifact-index.sh".into(), "telemetry".into()],
            b"error: unknown tool: artifact-index.sh (run: oms list --all)\n".as_slice(),
        ),
        (
            vec!["unowned-legacy-probe".into(), "--help".into()],
            b"error: unknown tool: unowned-legacy-probe (run: oms list --all)\n".as_slice(),
        ),
        (
            vec!["zzz".into()],
            b"error: unknown tool: zzz (run: oms list --all)\n".as_slice(),
        ),
        (
            vec!["plan".into()],
            b"error: unknown tool: plan (run: oms list --all)\n".as_slice(),
        ),
        (
            vec![std::ffi::OsString::from_vec(b"bad\xff".to_vec())],
            b"error: unknown tool: bad\xff (run: oms list --all)\n".as_slice(),
        ),
    ] {
        exact(
            f.private(&bin, "--oms-select")
                .args(&argv)
                .output()
                .unwrap(),
            75,
            b"",
            b"",
        );
        exact(
            f.private(&bin, "--oms-dispatch")
                .args(&argv)
                .output()
                .unwrap(),
            2,
            b"",
            dispatch_err,
        );
    }
    exact(
        f.private(&bin, "--oms-select")
            .args(["input", "attachment", "missing"])
            .env_remove("OMS_HARNESS_CHILD")
            .env_remove("OMS_HARNESS_DELEGATE_DEPTH")
            .output()
            .unwrap(),
        0,
        b"",
        b"",
    );
    for argv in [
        vec!["runtime", "experiment", "launch", "--help"],
        vec![
            "runtime",
            "--repo",
            "template",
            "experiment",
            "show",
            "template",
        ],
        vec!["run", "digest", "123", "missing.log"],
        vec!["slurm", "lint"],
        vec!["slurm", "lint", "missing.sh"],
        vec!["slurm", "lint", "--template"],
        vec!["slurm", "lint", "--snapshot"],
        vec!["slurm", "lint", "--unknown"],
        vec!["artifact-index", "telemetry", "--repo", "absent"],
        vec!["artifact-index", "telemetry", "--by", "bad"],
        vec!["artifact-index", "telemetry", "--waste"],
        vec!["artifact-index", "list"],
        vec!["input", "--help"],
        vec!["input", "attach", "terminal"],
        vec!["input", "list"],
        vec!["input", "attach", "file", "absent"],
        vec!["input", "attachment", "missing"],
        vec![
            "runtime",
            "experiment",
            "template",
            "--output",
            "never-created.json",
        ],
        vec!["runtime", "experiment", "validate", "absent"],
        vec![
            "runtime",
            "--first",
            "experiment",
            "compare",
            "absent",
            "absent",
            "--last",
        ],
        vec!["agent-events", "show", "--attempt", "missing"],
        vec!["agent-events", "list"],
        vec!["agent-events", "show", "--attempt", "missing", "--bundle"],
    ] {
        exact(
            f.private(&bin, "--oms-select").args(argv).output().unwrap(),
            0,
            b"",
            b"",
        );
    }
    // Child restrictions are native: selection owns every child invocation and
    // dispatch reaches the native room-membership refusal, never Python.
    let refusal =
        "error: worker attachment reads require an admitted room repository and participant\n";
    for (child, depth) in [
        ("1", "0"),
        ("0", "1"),
        ("0", "2"),
        ("0", ""),
        ("0", "bad"),
        ("0", "0"),
    ] {
        let run = |mode: &str| {
            f.private(&bin, mode)
                .args(["input", "attachment", "missing", "--full"])
                .env("OMS_HARNESS_CHILD", child)
                .env("OMS_HARNESS_DELEGATE_DEPTH", depth)
                .output()
                .unwrap()
        };
        exact(run("--oms-select"), 0, b"", b"");
        if (child, depth) != ("0", "0") {
            let out = run("--oms-dispatch");
            assert_eq!(out.status.code(), Some(2), "{child}/{depth}");
            assert!(out.stdout.is_empty());
            assert!(
                String::from_utf8_lossy(&out.stderr).starts_with(refusal),
                "{child}/{depth}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
    assert_eq!(files(&data), before);
    exact(
        f.public(&bin)
            .args(["input", "attachment", "missing", "--full"])
            .env("OMS_HARNESS_CHILD", "1")
            .output()
            .unwrap(),
        2,
        b"",
        format!("{refusal}hint: run `oms input --help` for usage\n").as_bytes(),
    );
    assert!(!f.0.join("preflight").exists());
    assert_eq!(files(&data), before);
}

#[test]
fn public_owned_status_and_stream_failures_never_retry() {
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let output = f
        .public(&bin)
        .args(["run", "ledger", "--", "bash", "-c", "exit 75"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(75), "{output:?}");
    let rows = std::fs::read_to_string(f.0.join("data/docs/EXPERIMENTS.jsonl")).unwrap();
    assert_eq!(rows.lines().count(), 1);
    exact(f.public(&bin).args(["runtime", "failure", "classify"]).output().unwrap(), 2, b"", b"usage: oms runtime failure classify [-h] [--repo REPO] [--pretty]\n                                    [--exit EXIT] [--code CODE]\n                                    text\noms runtime failure classify: error: the following arguments are required: text\nhint: run `oms runtime --help` for usage\n");
    if std::path::Path::new("/dev/full").exists() {
        for (args, stderr) in [
            (&["state", "--help"][..], false),
            (&["state", "--invalid"][..], true),
        ] {
            let mut command = f.public(&bin);
            command.args(args);
            let full = std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap();
            if stderr {
                command.stderr(full);
            } else {
                command.stdout(full);
            }
            let output = command.output().unwrap();
            assert_eq!(output.status.code(), Some(1));
            assert!(output.stdout.is_empty() && output.stderr.is_empty());
        }
    }
    assert!(!f.0.join("preflight").exists());
}

// Leaf bytes come from the immutable reference checkout; root choices also
// include explicitly added native commands.
#[test]
fn public_experiment_modes_preserve_root_forwarding_and_precedence() {
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let data = f.0.join("data");
    std::fs::create_dir(data.join("chosen")).unwrap();
    const CONTRACT: &str = "{\"schema\":2,\"question\":\"q\",\"hypothesis\":\"h\",\"prediction\":\"p\",\"baseline\":{\"x\":1},\"treatment\":{\"independent_change\":\"x\"},\"controlled_variables\":{},\"metrics\":{\"primary\":{\"name\":\"score\",\"direction\":\"maximize\"}},\"seeds\":[0],\"success\":{\"min_improvement\":0}}";
    std::fs::write(data.join("contract.json"), CONTRACT).unwrap();
    let before = files(&data);
    let cases: &[(&[&str], i32, &str, &str)] = &[
        (
            &["runtime", "experiment", "template"],
            0,
            "{\"baseline\":{\"config_digest\":\"\",\"run_id\":\"\"},\"controlled_variables\":{\"code_base\":\"\",\"dataset_split\":\"\",\"parameter_count_tolerance\":0.01,\"training_steps\":null},\"hypothesis\":\"\",\"invariant_pack\":[],\"metrics\":{\"primary\":{\"direction\":\"minimize\",\"name\":\"\"},\"secondary\":[]},\"prediction\":\"\",\"question\":\"\",\"schema\":2,\"seeds\":[0,1,2],\"success\":{\"min_improvement\":0.0,\"no_regression\":{}},\"treatment\":{\"config_digest\":\"\",\"independent_change\":\"\"}}\n",
            "",
        ),
        (
            &["runtime", "experiment", "validate", "contract.json"],
            0,
            "{\"baseline\":{\"x\":1},\"contract_digest\":\"d171c9b0d2a6ef262a46c825361d9444f0e8bc8ea7a078ccaa64c6d49948b6fb\",\"controlled_variables\":{},\"hypothesis\":\"h\",\"invariant_pack\":[],\"metric_specs\":{\"score\":{\"direction\":\"maximize\",\"name\":\"score\"}},\"metrics\":{\"primary\":{\"direction\":\"maximize\",\"name\":\"score\"},\"secondary\":[]},\"prediction\":\"p\",\"primary_metric\":\"score\",\"question\":\"q\",\"schema\":2,\"seeds\":[0],\"success\":{\"min_improvement\":0.0,\"no_regression\":{}},\"treatment\":{\"independent_change\":\"x\"}}\n",
            "",
        ),
        (
            &[
                "runtime",
                "experiment",
                "compare",
                "contract.json",
                CONTRACT,
            ],
            0,
            "{\"comparable\":true,\"issues\":[],\"left_digest\":\"d171c9b0d2a6ef262a46c825361d9444f0e8bc8ea7a078ccaa64c6d49948b6fb\",\"right_digest\":\"d171c9b0d2a6ef262a46c825361d9444f0e8bc8ea7a078ccaa64c6d49948b6fb\",\"schema\":1}\n",
            "",
        ),
        (
            &[
                "runtime",
                "--repo",
                "chosen",
                "--pretty",
                "experiment",
                "template",
            ],
            0,
            "{\n  \"baseline\": {\n    \"config_digest\": \"\",\n    \"run_id\": \"\"\n  },\n  \"controlled_variables\": {\n    \"code_base\": \"\",\n    \"dataset_split\": \"\",\n    \"parameter_count_tolerance\": 0.01,\n    \"training_steps\": null\n  },\n  \"hypothesis\": \"\",\n  \"invariant_pack\": [],\n  \"metrics\": {\n    \"primary\": {\n      \"direction\": \"minimize\",\n      \"name\": \"\"\n    },\n    \"secondary\": []\n  },\n  \"prediction\": \"\",\n  \"question\": \"\",\n  \"schema\": 2,\n  \"seeds\": [\n    0,\n    1,\n    2\n  ],\n  \"success\": {\n    \"min_improvement\": 0.0,\n    \"no_regression\": {}\n  },\n  \"treatment\": {\n    \"config_digest\": \"\",\n    \"independent_change\": \"\"\n  }\n}\n",
            "",
        ),
        (
            &[
                "runtime",
                "--repo",
                "missing",
                "experiment",
                "template",
                "--repo",
                ".",
            ],
            0,
            "{\"baseline\":{\"config_digest\":\"\",\"run_id\":\"\"},\"controlled_variables\":{\"code_base\":\"\",\"dataset_split\":\"\",\"parameter_count_tolerance\":0.01,\"training_steps\":null},\"hypothesis\":\"\",\"invariant_pack\":[],\"metrics\":{\"primary\":{\"direction\":\"minimize\",\"name\":\"\"},\"secondary\":[]},\"prediction\":\"\",\"question\":\"\",\"schema\":2,\"seeds\":[0,1,2],\"success\":{\"min_improvement\":0.0,\"no_regression\":{}},\"treatment\":{\"config_digest\":\"\",\"independent_change\":\"\"}}\n",
            "",
        ),
        (
            &["runtime", "--first", "experiment", "template", "--last"],
            2,
            "",
            "usage: oms runtime [-h] [--repo REPO] [--pretty] [--version]\n                   {envelope,evidence,next,brief,failure,context,context-inspect,profile,release,capsule,backend,experiment,benchmark,resources,doctor}\n                   ...\noms runtime: error: unrecognized arguments: --first --last\nhint: run `oms runtime --help` for usage\n",
        ),
        (
            &["runtime", "--first", "experiment", "validate"],
            2,
            "",
            "usage: oms runtime experiment validate [-h] [--repo REPO] [--pretty] contract\noms runtime experiment validate: error: the following arguments are required: contract\nhint: run `oms runtime --help` for usage\n",
        ),
        (
            &[
                "runtime",
                "--first",
                "experiment",
                "validate",
                "{}",
                "--help",
            ],
            0,
            "usage: oms runtime experiment validate [-h] [--repo REPO] [--pretty] contract\n\npositional arguments:\n  contract\n\noptions:\n  -h, --help   show this help message and exit\n  --repo REPO  project repository or directory\n  --pretty     pretty-print JSON\n",
            "",
        ),
        (
            &["runtime", "--repo", "--pretty", "experiment", "template"],
            2,
            "",
            "usage: oms runtime [-h] [--repo REPO] [--pretty] [--version]\n                   {envelope,evidence,next,brief,failure,context,context-inspect,profile,release,capsule,backend,experiment,benchmark,resources,doctor}\n                   ...\noms runtime: error: argument --repo: expected one argument\nhint: run `oms runtime --help` for usage\n",
        ),
        (
            &["runtime", "experiment", "compare", "{}"],
            2,
            "",
            "usage: oms runtime experiment compare [-h] [--repo REPO] [--pretty] left right\noms runtime experiment compare: error: the following arguments are required: right\nhint: run `oms runtime --help` for usage\n",
        ),
        (
            &["runtime", "experiment", "template", "--help"],
            0,
            "usage: oms runtime experiment template [-h] [--repo REPO] [--pretty]\n                                       [--output OUTPUT]\n\noptions:\n  -h, --help       show this help message and exit\n  --repo REPO      project repository or directory\n  --pretty         pretty-print JSON\n  --output OUTPUT\n",
            "",
        ),
    ];
    for (args, code, output, error) in cases {
        exact(
            f.public(&bin).args(*args).output().unwrap(),
            *code,
            output.as_bytes(),
            error.as_bytes(),
        );
    }
    assert_eq!(files(&data), before);
    exact(f.public(&bin).args(["runtime", "experiment", "template", "--output", "blocked/template.json"]).env("OMS_HARNESS_CHILD", "1").output().unwrap(), 2, b"", b"runtime-core: a harness child may only use read-only runtime actions\nhint: run `oms runtime --help` for usage\n");
    assert_eq!(files(&data), before);
    let output = f
        .public(&bin)
        .args([
            "runtime",
            "experiment",
            "template",
            "--output",
            "template.json",
        ])
        .output()
        .unwrap();
    exact(output, 0, cases[0].2.as_bytes(), b"");
    let bytes = std::fs::read(data.join("template.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        serde_json::from_str::<serde_json::Value>(cases[0].2).unwrap()
    );
    let mut expected = before;
    expected.insert(PathBuf::from("template.json"), bytes);
    assert_eq!(files(&data), expected);
    assert!(!f.0.join("preflight").exists());
}

#[test]
fn public_job_digest_routes_all_leaf_arguments_without_python_or_writes() {
    use std::ffi::OsString;
    fn stable_output(bytes: &[u8]) -> Vec<u8> {
        let prefix = b"# Job digest\n\n- generated: ";
        let Some(rest) = bytes.strip_prefix(prefix) else {
            return bytes.to_vec();
        };
        let end = rest.iter().position(|b| *b == b'\n').unwrap();
        let stamp = &rest[..end];
        assert_eq!(stamp.len(), 20);
        for (i, byte) in stamp.iter().enumerate() {
            match i {
                4 | 7 => assert_eq!(*byte, b'-'),
                10 => assert_eq!(*byte, b'T'),
                13 | 16 => assert_eq!(*byte, b':'),
                19 => assert_eq!(*byte, b'Z'),
                _ => assert!(byte.is_ascii_digit()),
            }
        }
        let mut output = prefix.to_vec();
        output.extend_from_slice(b"<generated>");
        output.extend_from_slice(&rest[end..]);
        output
    }
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let data = f.0.join("data");
    std::fs::write(data.join("run.log"), b"ok\nERROR fixture\nlast\n").unwrap();
    std::fs::write(
        data.join("metrics.jsonl"),
        b"{\"step\":1,\"name\":\"loss\",\"value\":2}\n{\"step\":2,\"name\":\"loss\",\"value\":1}\n",
    )
    .unwrap();
    let before = files(&data);
    for args in [
        vec!["--help"],
        vec![],
        vec!["--tail"],
        vec!["--metrics"],
        vec!["--max-bytes", "511", "run.log"],
        vec!["--wait-timeout", "0", "123"],
        vec!["missing.log"],
        vec!["--tail", "1", "--patterns", "1", "run.log"],
        vec!["--metrics", "metrics.jsonl"],
        vec!["--metrics", "metrics.jsonl", "--tail", "1", "run.log"],
    ] {
        let argv: Vec<_> = args.iter().map(OsString::from).collect();
        let (code, expected, mut error) =
            oms_command_job_digest::run(&argv, &data, &std::sync::atomic::AtomicBool::new(false));
        if code == 2 {
            error.extend_from_slice(b"hint: run `oms run digest --help` for usage\n");
        }
        for child in ["0", "1"] {
            let mut output = f
                .public(&bin)
                .args(["run", "digest"])
                .args(&args)
                .env("OMS_HARNESS_CHILD", child)
                .output()
                .unwrap();
            output.stdout = stable_output(&output.stdout);
            exact(output, code, &stable_output(&expected), &error);
        }
        assert_eq!(files(&data), before);
    }
    #[cfg(not(target_os = "macos"))]
    {
        use std::os::unix::ffi::OsStringExt;
        let raw = OsString::from_vec(b"raw-\xff.log".to_vec());
        std::fs::write(data.join(&raw), b"ERROR \xfe\n").unwrap();
        let before_raw = files(&data);
        let (code, expected, error) = oms_command_job_digest::run(
            std::slice::from_ref(&raw),
            &data,
            &std::sync::atomic::AtomicBool::new(false),
        );
        let mut output = f
            .public(&bin)
            .args([OsString::from("run"), OsString::from("digest"), raw])
            .output()
            .unwrap();
        assert!(
            output
                .stdout
                .windows(b"- log: raw-\xff.log".len())
                .any(|part| part == b"- log: raw-\xff.log")
        );
        output.stdout = stable_output(&output.stdout);
        exact(output, code, &stable_output(&expected), &error);
        assert_eq!(files(&data), before_raw);
    }
    let before = files(&data);
    exact(
        f.private(&bin, "--oms-select")
            .args(["run", "digest", "123", "missing.log"])
            .output()
            .unwrap(),
        0,
        b"",
        b"",
    );
    assert_eq!(files(&data), before);
    assert!(!f.0.join("preflight").exists());
}

#[test]
fn public_slurm_lint_preserves_static_modes_source_roots_and_raw_arguments() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let data = f.0.join("data");
    for root in [&f.0, &data] {
        std::fs::create_dir(root.join("templates")).unwrap();
        std::fs::create_dir(root.join("local")).unwrap();
    }
    let template = b"#!/bin/bash\n# source template\n: > executed\n";
    std::fs::write(f.0.join("templates/slurm-job.sh"), template).unwrap();
    std::fs::write(
        data.join("templates/slurm-job.sh"),
        b"wrong caller template\n",
    )
    .unwrap();
    let snapshot = b"- QOS default: high\n## QOS\nName|PreemptMode|MaxTRESPJ|MaxWall\nhigh|CANCEL|gres/gpu=2|01:00:00\n";
    std::fs::write(f.0.join("local/slurm.md"), snapshot).unwrap();
    std::fs::write(data.join("local/slurm.md"), b"wrong caller snapshot\n").unwrap();
    std::fs::write(data.join("snapshot.md"), snapshot).unwrap();
    std::fs::write(data.join("empty.md"), b"").unwrap();
    std::fs::write(data.join("job.sh"), b"#!/bin/bash\n#SBATCH --time=01:00:00\n#SBATCH --gpus=2\n#SBATCH --output=run-%j.log\n: > executed\n").unwrap();
    std::fs::write(
        data.join("zero.sh"),
        b"#SBATCH --time=0\n#SBATCH --gpus=0\n#SBATCH --output=run-%j.log\n",
    )
    .unwrap();
    std::fs::write(data.join("empty.sh"), b"").unwrap();
    let raw = if cfg!(target_os = "macos") {
        OsString::from("job space.sh")
    } else {
        OsString::from_vec(b"job-\xff.sh".to_vec())
    };
    std::fs::copy(data.join("job.sh"), data.join(&raw)).unwrap();
    let before = files(&data);
    let source_before = [files(&f.0.join("templates")), files(&f.0.join("local"))];
    let reference = |args: &[OsString]| {
        let (code, output, mut error) = oms_command_slurm_lint::run_with_source(
            args,
            &data,
            &f.0,
            &std::sync::atomic::AtomicBool::new(false),
        );
        if code == 2 {
            error.extend_from_slice(b"hint: run `oms slurm lint --help` for usage\n");
        }
        (code, output, error)
    };
    for (args, expected_code) in [
        (vec![], 2),
        (vec![""], 2),
        (vec!["--help"], 0),
        (vec!["-h", "--unknown"], 0),
        (vec!["--unknown", "--help"], 2),
        (vec!["--snapshot"], 2),
        (vec!["missing.sh"], 2),
        (vec!["job.sh", "other.sh"], 2),
        (vec!["job.sh", "--template"], 2),
        (vec!["--template", "extra"], 2),
        (vec!["--template"], 0),
        (vec!["--preview", "--template"], 0),
        (vec!["job.sh", "--snapshot", "snapshot.md"], 0),
        (vec!["empty.sh", "--snapshot", "snapshot.md"], 1),
        (vec!["zero.sh", "--snapshot", "snapshot.md"], 1),
        (vec!["--preview", "job.sh", "--snapshot", "snapshot.md"], 0),
        (vec!["--preview", "empty.sh", "--snapshot", "empty.md"], 0),
        (vec!["--preview", "zero.sh", "--snapshot", "absent.md"], 0),
    ] {
        let argv: Vec<_> = args.iter().map(OsString::from).collect();
        let (code, expected, error) = reference(&argv);
        assert_eq!(code, expected_code, "{args:?}");
        if args == ["--template"] {
            assert_eq!(expected, template);
        }
        exact(
            f.public(&bin)
                .args(["slurm", "lint"])
                .args(&argv)
                .env_remove("OH_MY_SETTING_SLURM_REF")
                .output()
                .unwrap(),
            code,
            &expected,
            &error,
        );
    }
    for args in [["--template"], ["--unknown"]] {
        let argv: Vec<_> = args.iter().map(OsString::from).collect();
        let (code, expected, error) = reference(&argv);
        exact(
            f.public(&bin)
                .args(["slurm", "lint"])
                .args(argv)
                .env("OMS_HARNESS_CHILD", "1")
                .output()
                .unwrap(),
            code,
            &expected,
            &error,
        );
    }
    for preview in [false, true] {
        for (setting, snapshot) in [
            (None, f.0.join("local/slurm.md").into_os_string()),
            (Some(""), f.0.join("local/slurm.md").into_os_string()),
            (Some("snapshot.md"), OsString::from("snapshot.md")),
        ] {
            let mut args = vec![raw.clone()];
            if preview {
                args.push(OsString::from("--preview"));
            }
            let mut explicit = args.clone();
            explicit.extend([OsString::from("--snapshot"), snapshot]);
            let (code, expected, error) = reference(&explicit);
            assert_eq!(code, 0);
            assert!(
                expected
                    .windows(raw.as_encoded_bytes().len())
                    .any(|v| v == raw.as_encoded_bytes())
            );
            if preview {
                assert!(String::from_utf8_lossy(&expected).contains("per job asks 2    within"));
            }
            let mut command = f.public(&bin);
            command
                .args(["slurm", "lint"])
                .args(args)
                .env_remove("OH_MY_SETTING_SLURM_REF");
            if let Some(value) = setting {
                command.env("OH_MY_SETTING_SLURM_REF", value);
            }
            exact(command.output().unwrap(), code, &expected, &error);
        }
    }
    exact(
        f.command(&bin, &PathBuf::from(env!("CARGO_BIN_EXE_oms")))
            .args(["slurm", "lint", "--template"]).env("OMS_SOURCE_ROOT", &f.0)
            .output().unwrap(),
        2, b"", b"error: slurm-lint requires validated native source metadata\nhint: run `oms slurm lint --help` for usage\n",
    );
    std::fs::remove_file(f.0.join("templates/slurm-job.sh")).unwrap();
    exact(
        f.public(&bin)
            .args(["slurm", "lint", "--template"])
            .output()
            .unwrap(),
        2,
        b"",
        format!(
            "error: template missing: {}\nhint: run `oms slurm lint --help` for usage\n",
            f.0.join("templates/slurm-job.sh").display()
        )
        .as_bytes(),
    );
    std::fs::write(f.0.join("templates/slurm-job.sh"), template).unwrap();
    assert_eq!(files(&data), before);
    assert_eq!(
        [files(&f.0.join("templates")), files(&f.0.join("local"))],
        source_before
    );
    assert!(!f.0.join("preflight").exists());
    assert!(!f.0.join("executed").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn dispatch_digest_assertion_is_bound_to_manifest_and_running_inode() {
    let fixture = Fixture::new();
    let rev = "1111111111111111111111111111111111111111";
    let fake = "a".repeat(64);
    let dir = fixture.binary().parent().unwrap().to_owned();
    std::fs::write(
        dir.join("manifest.json"),
        format!(
            "{{\"schema\":1,\"source_commit\":\"{rev}\",\"artifacts\":{{\"oms\":\"{fake}\"}}}}"
        ),
    )
    .unwrap();
    let run = |assertion: Option<&str>| {
        let mut cmd = Command::new(fixture.binary());
        cmd.args(["--oms-dispatch"]).arg(&fixture.0).arg(rev);
        if let Some(digest) = assertion {
            cmd.args(["--verified-oms", digest]);
        }
        cmd.args(["--", "list"]).output().unwrap()
    };
    assert!(run(Some(&fake)).status.success());
    for digest in [None, Some("b".repeat(64).as_str())] {
        let output = run(digest);
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("digest mismatch"));
    }
    let output = run(Some("BAD"));
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("invalid private dispatch invocation")
    );
}

#[test]
fn private_dispatch_accepts_verified_companions() {
    let fixture = Fixture::new();
    add_companions(
        &fixture,
        &[
            "oms-supervisor",
            "oms-state-queue-worker",
            "oms-mcp-peer-owner",
            "oms-run-bounded-helper",
            "oms-graph-python-helper",
        ],
    );
    let dir = fixture.binary().parent().unwrap().to_owned();
    let run = |route: &str, tool: &[&str]| {
        Command::new(fixture.binary())
            .current_dir(&fixture.0)
            .arg(route)
            .arg(&fixture.0)
            .args(["1111111111111111111111111111111111111111", "--"])
            .args(tool)
            .output()
            .unwrap()
    };
    assert!(run("--oms-select", &["list"]).status.success());
    std::fs::write(dir.join("oms-supervisor"), "changed").unwrap();
    // Companion bytes are proven when the companion runs, not at startup.
    assert!(run("--oms-select", &["list"]).status.success());
    let output = run("--oms-dispatch", &["agent-supervisor", "status"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("failed verification"));
}

#[test]
fn companions_are_verified_only_when_used() {
    use std::io::Write;
    use std::process::Stdio;
    let fixture = Fixture::new();
    add_companions(
        &fixture,
        &["oms-state-queue-worker", "oms-graph-python-helper"],
    );
    let dir = fixture.binary().parent().unwrap().to_owned();
    std::fs::write(dir.join("oms-state-queue-worker"), b"corrupt").unwrap();
    let run = |tool: &str| {
        let mut cmd = Command::new(fixture.binary());
        cmd.current_dir(&fixture.0)
            .arg("--oms-dispatch")
            .arg(&fixture.0)
            .args(["1111111111111111111111111111111111111111", "--", tool]);
        cmd
    };
    assert!(run("--version").output().unwrap().status.success());
    std::fs::write(dir.join("oms-graph-python-helper"), b"corrupt").unwrap();
    std::fs::create_dir(fixture.0.join(".oms")).unwrap();
    let file = fixture.0.join("module.py");
    std::fs::write(&file, b"x = 1\n").unwrap();
    let payload = serde_json::json!({"tool_name": "Write", "tool_input": {"file_path": file}, "cwd": fixture.0});
    let mut child = run("syntax-guard-hook")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("verification"));
}

#[test]
fn newly_wired_wave3_families_select_and_dispatch_without_python() {
    let f = Fixture::new();
    let bin = f.guarded_tools();
    for argv in [
        vec!["doctor", "--help"],
        vec!["intent", "--help"],
        vec!["agent-plan", "--help"],
        vec!["agent-task", "--help"],
        vec!["room", "--help"],
        vec!["intake", "--help"],
        vec!["journal", "--help"],
        vec!["graph", "--help"],
        vec!["land", "--help"],
        vec!["state", "--help"],
        vec!["run", "ledger", "--help"],
        vec!["peer-ask", "--help"],
        vec!["models", "--help"],
        vec!["panel", "--help"],
        vec!["agent-supervisor", "--help"],
        vec!["slurm", "submit", "--help"],
        vec!["runtime", "envelope", "--help"],
        vec!["runtime", "--help"],
        vec!["runtime", "--version"],
    ] {
        exact(
            f.private(&bin, "--oms-select")
                .args(&argv)
                .output()
                .unwrap(),
            0,
            b"",
            b"",
        );
        let out = f
            .private(&bin, "--oms-dispatch")
            .args(&argv)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{argv:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.stdout.is_empty(), "{argv:?} stdout empty");
    }
    exact(
        f.private(&bin, "--oms-select")
            .args(["linear", "--help"])
            .output()
            .unwrap(),
        75,
        b"",
        b"",
    );
    exact(
        f.private(&bin, "--oms-dispatch")
            .args(["linear", "--help"])
            .output()
            .unwrap(),
        2,
        b"",
        b"error: unknown tool: linear (run: oms list --all)\n",
    );
    for hook in ["command-guard-hook", "harness-hook"] {
        exact(
            f.private(&bin, "--oms-select").arg(hook).output().unwrap(),
            0,
            b"",
            b"",
        );
    }
    exact(
        f.private(&bin, "--oms-select")
            .args(["mcp-server"])
            .output()
            .unwrap(),
        0,
        b"",
        b"",
    );
    assert!(!f.0.join("preflight").exists());
}

#[test]
fn shipped_codex_plugin_shim_only_advertises_routable_callbacks() {
    let source = std::env::var_os("OMS_CONTRACT_REPO")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let shim =
        std::fs::read_to_string(source.join("plugins/oh-my-setting/scripts/harness-hook.sh"))
            .unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(source.join("plugins/oh-my-setting/hooks.json")).unwrap(),
    )
    .unwrap();
    let allow = shim
        .lines()
        .find(|line| line.starts_with("case \"$tool\" in "))
        .unwrap();
    for group in manifest["hooks"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|v| v.as_array().unwrap())
    {
        for hook in group["hooks"].as_array().unwrap() {
            let command = hook["command"].as_str().unwrap();
            let verb = command.split("harness-hook.sh\" ").nth(1).unwrap();
            let verb = verb.split(' ').next().unwrap();
            assert!(
                allow.contains(&format!("{verb}|")) || allow.contains(&format!("|{verb})")),
                "{verb}"
            );
        }
    }
    assert!(manifest["hooks"].get("PreToolUse").is_none());
    assert!(!allow.contains("main-write-guard-hook"));
}

#[test]
fn validate_payload_rejects_foreign_entry_in_staged_dir() {
    let f = Fixture::new();
    let dir = f.binary().parent().unwrap().to_path_buf();
    std::fs::write(dir.join("stray.txt"), b"unexpected").unwrap();
    for mode in ["--oms-select", "--oms-dispatch"] {
        let out = Command::new(f.binary())
            .arg(mode)
            .arg(&f.0)
            .args(["1111111111111111111111111111111111111111", "--", "list"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{mode}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("unexpected file in native payload directory"),
            "{mode}: {err}"
        );
    }
}

#[test]
fn frontdoor_routes_navigation_and_native_commands_without_python() {
    fn copy_regular_tree(src: &std::path::Path, dst: &std::path::Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let from = entry.path();
            let to = dst.join(entry.file_name());
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                copy_regular_tree(&from, &to);
            } else if kind.is_file() {
                std::fs::copy(&from, &to).unwrap();
            }
        }
    }
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let source = std::env::var_os("OMS_CONTRACT_REPO")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    for rel in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "VERSION"] {
        let src_file = source.join(rel);
        if src_file.is_file() {
            std::fs::copy(&src_file, f.0.join(rel)).unwrap();
        }
    }
    for entry_dir in std::fs::read_dir(source.join("crates")).unwrap() {
        let entry_dir = entry_dir.unwrap();
        if !entry_dir.file_type().unwrap().is_dir() {
            continue;
        }
        let crate_src = entry_dir.path();
        let crate_dst = f.0.join("crates").join(entry_dir.file_name());
        std::fs::create_dir_all(&crate_dst).unwrap();
        for file in ["Cargo.toml", "build.rs"] {
            let src_file = crate_src.join(file);
            if src_file.is_file() {
                std::fs::copy(&src_file, crate_dst.join(file)).unwrap();
            }
        }
        let src_tree = crate_src.join("src");
        if src_tree.is_dir() {
            copy_regular_tree(&src_tree, &crate_dst.join("src"));
        }
    }
    for data_root in ["config", "roles", "prompts"] {
        let dir = source.join(data_root);
        if dir.is_dir() {
            copy_regular_tree(&dir, &f.0.join(data_root));
        }
    }
    let entry = f.0.join("scripts/oms");

    let nav = f
        .command(&bin, &f.binary())
        .arg("--oms-frontdoor")
        .arg(&entry)
        .args(["--", "list", "--all"])
        .output()
        .unwrap();
    assert_eq!(
        nav.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&nav.stderr)
    );
    let nav_out = String::from_utf8_lossy(&nav.stdout);
    assert!(nav_out.contains("install-profile"));
    assert!(nav_out.contains("panel"));

    let version = std::fs::read(source.join("VERSION")).unwrap();
    exact(
        f.command(&bin, &entry).arg("--version").output().unwrap(),
        0,
        &version,
        b"",
    );
    for argv in [&["--version"][..], &["runtime", "--version"][..]] {
        let out = f
            .command(&bin, &f.binary())
            .arg("--oms-frontdoor")
            .arg(&entry)
            .arg("--")
            .args(argv)
            .output()
            .unwrap();
        exact(out, 0, &version, b"");
    }

    for argv in [
        vec!["room", "--help"],
        vec!["agent-plan", "--help"],
        vec!["runtime", "envelope", "--help"],
        vec!["runtime", "ssh-adapter", "--help"],
        vec!["runtime", "exec-snapshot", "--help"],
    ] {
        let out = f
            .command(&bin, &f.binary())
            .arg("--oms-frontdoor")
            .arg(&entry)
            .arg("--")
            .args(&argv)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{argv:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.stdout.is_empty(), "{argv:?} stdout empty");
    }
    assert!(!f.0.join("preflight").exists());
}

#[test]
fn child_input_runs_natively_with_child_restrictions() {
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let data = f.0.join("data");
    std::fs::write(data.join("source.txt"), b"child view\n").unwrap();
    let parent = f
        .public(&bin)
        .args(["input", "attach", "file", "source.txt"])
        .output()
        .unwrap();
    assert_eq!(
        parent.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&parent.stderr)
    );
    let record: serde_json::Value = serde_json::from_slice(&parent.stdout).unwrap();
    let id = record["id"].as_str().unwrap();
    for (key, value) in [
        ("OMS_HARNESS_CHILD", "1"),
        ("OMS_HARNESS_DELEGATE_DEPTH", "1"),
    ] {
        exact(
            f.public(&bin)
                .args(["input", "attachments"])
                .env(key, value)
                .output()
                .unwrap(),
            2,
            b"",
            b"error: workers may retrieve only explicitly addressed attachment IDs; queue inspection is parent-only\nhint: run `oms input --help` for usage\n",
        );
        // Addressed retrieval reaches the native room-membership check.
        exact(
            f.public(&bin)
                .args(["input", "attachment", id, "--full"])
                .env(key, value)
                .output()
                .unwrap(),
            2,
            b"",
            b"error: worker attachment reads require an admitted room repository and participant\nhint: run `oms input --help` for usage\n",
        );
    }
    assert!(!f.0.join("preflight").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn sigterm_on_native_peer_command_reaps_setsid_descendants() {
    native_peer_cancellation_reaps_setsid_descendants("codex:model=gpt-5.4", &["codex"]);
}

#[cfg(target_os = "linux")]
#[test]
fn sigterm_on_concurrent_native_council_reaps_every_setsid_descendant() {
    native_peer_cancellation_reaps_setsid_descendants(
        "codex:model=gpt-5.4,claude:model=claude-sonnet-4-6",
        &["codex", "claude"],
    );
}

#[cfg(target_os = "linux")]
fn native_peer_cancellation_reaps_setsid_descendants(providers: &str, seats: &[&str]) {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::process::CommandExt;
    use std::time::{Duration, Instant};

    let f = Fixture::new();
    let bin = f.guarded_tools();
    for tool in ["sh", "setsid", "sleep"] {
        let link = bin.join(tool);
        if !link.exists() {
            let found = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .map(|p| p.join(tool))
                .find(|p| p.is_file())
                .unwrap_or_else(|| panic!("{tool} on PATH"));
            symlink(std::fs::canonicalize(found).unwrap(), link).unwrap();
        }
    }
    let source = std::env::var_os("OMS_CONTRACT_REPO")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    fn copy_tree(src: &std::path::Path, dst: &std::path::Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let ft = entry.file_type().unwrap();
            let to = dst.join(entry.file_name());
            if ft.is_dir() {
                copy_tree(&entry.path(), &to);
            } else if ft.is_file() {
                std::fs::copy(entry.path(), to).unwrap();
            }
        }
    }
    for data_root in ["config", "roles", "prompts"] {
        let dir = source.join(data_root);
        if dir.is_dir() {
            copy_tree(&dir, &f.0.join(data_root));
        }
    }
    let grand_pid_file = f.0.join("grand.pid");
    let grand_ready_file = f.0.join("grand.ready");
    for seat in seats {
        std::fs::write(
            bin.join(seat),
            "#!/bin/sh\nOMS_CANCEL_SEAT=${0##*/}; export OMS_CANCEL_SEAT\nsetsid /bin/sh -c 'trap \"\" TERM; printf \"%s\\n\" \"$$\" > \"$OMS_GRAND_PID.$OMS_CANCEL_SEAT\"; : > \"$OMS_GRAND_READY.$OMS_CANCEL_SEAT\"; exec sleep 30' </dev/null >/dev/null 2>&1 &\nexec sleep 30\n",
        )
        .unwrap();
        std::fs::set_permissions(bin.join(seat), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let seat_file = |base: &std::path::Path, seat: &str| {
        base.with_file_name(format!(
            "{}.{seat}",
            base.file_name().unwrap().to_string_lossy()
        ))
    };
    let ready = |base: &std::path::Path| seats.iter().all(|seat| seat_file(base, seat).exists());
    let pids = |base: &std::path::Path| {
        seats
            .iter()
            .map(|seat| {
                std::fs::read_to_string(seat_file(base, seat))
                    .unwrap()
                    .trim()
                    .parse::<i32>()
                    .unwrap()
            })
            .collect::<Vec<_>>()
    };

    let mut cmd = f.private(&bin, "--oms-dispatch");
    cmd.args(["peer-ask", "--providers", providers, "--prompt", "ping"])
        .env("OMS_GRAND_PID", &grand_pid_file)
        .env("OMS_GRAND_READY", &grand_ready_file)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0);

    let mut child = cmd.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    // Every seat must be running before cancellation. A serial implementation
    // cannot reach this barrier while the first fixture provider sleeps.
    while !ready(&grand_ready_file) {
        if let Some(status) = child.try_wait().unwrap() {
            let out = child.wait_with_output().unwrap();
            panic!(
                "oms peer-ask exited early ({status}): stdout={} stderr={}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
            );
        }
        assert!(
            Instant::now() < deadline,
            "all Council fixture seats did not start concurrently"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let grand_pids = pids(&grand_pid_file);

    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(child.id() as i32),
        nix::sys::signal::Signal::SIGTERM,
    )
    .unwrap();

    let reap_deadline = Instant::now() + Duration::from_secs(6);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= reap_deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("native oms did not exit cleanly after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    assert_eq!(status.code(), Some(130));
    std::thread::sleep(Duration::from_millis(50));
    for grand_pid in grand_pids {
        let alive = Command::new("kill")
            .args(["-0", &grand_pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(
            !alive,
            "setsid TERM-ignoring grandchild {grand_pid} survived SIGTERM on native oms"
        );
    }

    // Also verify nested `Scope::ProcessGroup` supervision (`5s` grace, matching
    // `ControlServices::invoke_with_scope`) cleanly cancels and reaps the child `oms`
    // and its `WholeTree` detached grandchild via `Reactor::new()`.
    let grand2_pid_file = f.0.join("grand2.pid");
    let grand2_ready_file = f.0.join("grand2.ready");
    let mut request = oms_supervisor::process::Request::new(vec![
        f.binary().into_os_string(),
        "--oms-dispatch".into(),
        f.0.clone().into_os_string(),
        "1111111111111111111111111111111111111111".into(),
        "--".into(),
        "peer-ask".into(),
        "--providers".into(),
        providers.into(),
        "--prompt".into(),
        "ping".into(),
    ]);
    request.cwd = Some(f.0.join("data"));
    request.stdin = Some(Vec::new());
    request.environment = vec![
        ("PATH".into(), bin.into_os_string()),
        ("HOME".into(), f.0.join("home").into_os_string()),
        (
            "OH_MY_SETTING_ROLES_DIR".into(),
            f.0.join("global").into_os_string(),
        ),
        (
            "OMS_PYTHON_RUNTIME_ROOT".into(),
            f.0.join("missing-python").into_os_string(),
        ),
        (
            "OMS_TEST_PREFLIGHT".into(),
            f.0.join("preflight").into_os_string(),
        ),
        ("OMS_HARNESS_CHILD".into(), "0".into()),
        ("OMS_HARNESS_DELEGATE_DEPTH".into(), "0".into()),
        (
            "OMS_GRAND_PID".into(),
            grand2_pid_file.clone().into_os_string(),
        ),
        (
            "OMS_GRAND_READY".into(),
            grand2_ready_file.clone().into_os_string(),
        ),
    ];
    request.remove_environment = [
        "OMS_ROOM_REPO",
        "OMS_ROOM_ID",
        "OMS_ROOM_PARTICIPANT",
        "OMS_FAIL_LEDGER",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    request.scope = oms_supervisor::process::Scope::ProcessGroup;
    request.terminate_grace = Duration::from_secs(5);
    request.deadline = Some(Instant::now() + Duration::from_secs(30));

    let mut reactor = oms_supervisor::process::Reactor::new();
    let job = reactor.start(request).unwrap();
    let ready2_deadline = Instant::now() + Duration::from_secs(10);
    while !ready(&grand2_ready_file) {
        match reactor.poll(job, Duration::from_millis(20)).unwrap() {
            oms_supervisor::process::Progress::Pending(_) => {}
            oms_supervisor::process::Progress::Complete(done) => {
                panic!(
                    "nested oms exited early: exit={:?} stop={:?} stderr={}",
                    done.exit,
                    done.stop,
                    String::from_utf8_lossy(done.stderr.as_ref().map_or(&[][..], |s| &s.bytes))
                );
            }
        }
        assert!(
            Instant::now() < ready2_deadline,
            "all nested Council fixture seats did not start concurrently"
        );
    }
    let grand2_pids = pids(&grand2_pid_file);
    reactor
        .stop(job, oms_supervisor::process::StopReason::Cancelled)
        .unwrap();
    let cancel2_deadline = Instant::now() + Duration::from_secs(7);
    let done = loop {
        match reactor.poll(job, Duration::from_millis(25)).unwrap() {
            oms_supervisor::process::Progress::Pending(_) => {
                assert!(
                    Instant::now() < cancel2_deadline,
                    "nested oms did not finish cancelling within 5s grace"
                );
            }
            oms_supervisor::process::Progress::Complete(done) => break done,
        }
    };
    assert_eq!(
        done.stop,
        Some(oms_supervisor::process::StopReason::Cancelled)
    );
    assert!(done.cleanup_complete());
    std::thread::sleep(Duration::from_millis(50));
    for grand2_pid in grand2_pids {
        let alive2 = Command::new("kill")
            .args(["-0", &grand2_pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(
            !alive2,
            "setsid TERM-ignoring grandchild {grand2_pid} survived nested ProcessGroup cancellation"
        );
    }
}

// ---- native landing services through the real binary -----------------------

const UNAVAILABLE: &str = "service unavailable; parent CLI integration is required";

#[test]
fn slurm_template_requires_native_checkpoint_provenance_before_training() {
    use serde_json::json;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Landing::new();
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let template = source.join("templates/slurm-job.sh");
    let mkdir = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("mkdir"))
        .find(|p| p.is_file())
        .unwrap();
    symlink(mkdir, f.tools.join("mkdir")).unwrap();
    std::fs::create_dir(f.repo.join("tests")).unwrap();
    std::fs::write(f.repo.join("tests/check.sh"), "true\n").unwrap();
    std::fs::write(f.repo.join("PROJECT.md"),"# Project\n## Status\n- State: confirmed\n## Project\n- Goal: verify checkpoint provenance\n## Verification\n- Required checks: `bash tests/check.sh`\n- Required check files: tests/check.sh\n## Scope\n- Scope defaults: a.txt\n## Acceptance\n- Native checks pass\n").unwrap();
    std::fs::write(
        f.repo.join(".git/info/exclude"),
        ".oms/\ncheckpoints/\nlogs/\n",
    )
    .unwrap();
    f.git(&["add", "PROJECT.md", "tests/check.sh"]);
    f.git(&["commit", "-qm", "checkpoint contract"]);
    let head = f.git(&["rev-parse", "HEAD"]);
    std::fs::create_dir(f.repo.join(".oms")).unwrap();
    let raw = json!({"schema":2,"question":"q","hypothesis":"h","prediction":"p","baseline":{"config_digest":"b".repeat(64)},"treatment":{"independent_change":"x","config_digest":"c".repeat(64)},"controlled_variables":{"code_base":head,"dataset_split":"frozen-data"},"metrics":{"primary":{"name":"score","direction":"maximize"}},"seeds":[0],"success":{"min_improvement":1},"budget":{"runs":2}});
    std::fs::write(f.repo.join(".oms/experiment-input.json"), raw.to_string()).unwrap();
    f.ok(&[
        "runtime",
        "experiment",
        "register",
        ".oms/experiment-input.json",
        "--id",
        "resume",
    ]);
    let (code, out, err) = f.oms(&[
        "runtime",
        "experiment",
        "run",
        "--id",
        "resume",
        "--arm",
        "baseline",
        "--seed",
        "0",
        "--metrics",
        ".oms/metrics.json",
        "--",
        "bash",
        "-c",
        "printf '{\"score\":10}\\n' > .oms/metrics.json",
    ]);
    assert_eq!(code, 0, "{out}{err}");
    let row: serde_json::Value = serde_json::from_str(&out).unwrap();
    let c: serde_json::Value = serde_json::from_slice(
        &std::fs::read(f.repo.join(".oms/experiments/contracts/resume.json")).unwrap(),
    )
    .unwrap();
    std::fs::create_dir(f.repo.join("checkpoints")).unwrap();
    std::fs::write(f.repo.join("checkpoints/latest.pt"), b"model-state").unwrap();
    let eval =
        json!({"metrics":c["metrics"],"success":c["success"],"invariant_pack":c["invariant_pack"]});
    let manifest = json!({"schema":1,"experiment_id":"resume","run_id":row["run_id"],"contract_digest":c["contract_digest"],"arm":"baseline","seed":0,"snapshot":null,"code_base":head,"dataset_split":"frozen-data","config_digest":"b".repeat(64),"evaluation_sha256":oms_runtime::value::sha(oms_runtime::value::canonical(&oms_runtime::value::from_serde(&eval).unwrap()).unwrap()),"step":7,"rng_state_sha256":"e".repeat(64),"checkpoint":{"path":"checkpoints/latest.pt","size":11,"sha256":format!("{:x}",Sha256::digest(b"model-state"))}});
    std::fs::write(f.repo.join(".oms/checkpoint.json"), manifest.to_string()).unwrap();
    let oms = f.tools.join("oms");
    std::fs::write(&oms,format!("#!/bin/sh\nexec '{}' --oms-dispatch '{}' 1111111111111111111111111111111111111111 -- \"$@\"\n",f.f.binary().display(),f.f.0.display())).unwrap();
    std::fs::set_permissions(&oms, std::fs::Permissions::from_mode(0o755)).unwrap();
    let srun = f.tools.join("srun");
    std::fs::write(
        &srun,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$TRAIN_LOG\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&srun, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = f.f.0.join("training-called");
    let run = || {
        let mut command = Command::new(f.tools.join("bash"));
        f.env(&mut command);
        command
            .arg(&template)
            .env("SLURM_SUBMIT_DIR", &f.repo)
            .env("SLURM_RESTART_COUNT", "1")
            .env("CKPT_DIR", "checkpoints")
            .env("OMS_EXPERIMENT_ID", "resume")
            .env("OMS_EXPERIMENT_RUN_ID", row["run_id"].as_str().unwrap())
            .env("OMS_CHECKPOINT_MANIFEST", ".oms/checkpoint.json")
            .env("TRAIN_LOG", &log)
            .output()
            .unwrap()
    };
    let out = run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        std::fs::read_to_string(&log)
            .unwrap()
            .contains("checkpoints/latest.pt")
    );
    std::fs::remove_file(&log).unwrap();
    let mut wrong = manifest.clone();
    wrong["seed"] = 1.into();
    std::fs::write(f.repo.join(".oms/checkpoint.json"), wrong.to_string()).unwrap();
    assert!(!run().status.success());
    assert!(!log.exists(), "mismatched provenance cannot reach training");
    std::fs::write(f.repo.join(".oms/checkpoint.json"), manifest.to_string()).unwrap();
    std::fs::rename(
        f.repo.join(".oms/experiments/runs.jsonl"),
        f.repo.join(".oms/experiments/runs.retained"),
    )
    .unwrap();
    assert!(!run().status.success());
    assert!(
        !log.exists(),
        "a Git-only remote checkout has no canonical run authority"
    );
}

#[test]
fn native_autopilot_review_repair_calls_the_worker_after_acceptance_passes() {
    use std::os::unix::fs::PermissionsExt;
    let f = Landing::new();
    f.configure_commit_identity();
    f.provider_config();
    std::fs::create_dir(f.repo.join("tests")).unwrap();
    std::fs::write(
        f.repo.join("tests/check.sh"),
        "set -eu\ntest \"$(cat a.txt)\" != a\n",
    )
    .unwrap();
    std::fs::write(f.repo.join("PROJECT.md"),"# Project\n## Status\n- State: confirmed\n## Project\n- Goal: repair the source-backed semantic defect\n## Verification\n- Required checks: `bash tests/check.sh`\n- Required check files: tests/check.sh\n## Scope\n- Scope defaults: a.txt\n## Acceptance\n- Native checks pass\n").unwrap();
    f.git(&["add", "PROJECT.md", "tests/check.sh"]);
    f.git(&["commit", "-qm", "contract"]);
    let python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("python3"))
        .find(|p| p.is_file())
        .unwrap();
    let script = format!(
        "#!{}\n{}",
        python.display(),
        r#"import json, os, pathlib, re, sys
prompt=sys.stdin.read()
provider=pathlib.Path(sys.argv[0]).name
log=pathlib.Path(os.environ['ADAPTIVE_LOG'])
if provider == 'codex':
    role='review'
    bad=pathlib.Path('a.txt').read_text().strip()=='bad'
    finding={'file':'a.txt','line':1,'summary':'replace the demonstrated bad result','severity':'blocking','quote':'bad'}
    answer=('```findings\n'+json.dumps(finding)+'\n```\nGATE: fail') if bad else 'GATE: pass'
    print(json.dumps({'type':'item.completed','item':{'type':'agent_message','text':answer}}))
    print(json.dumps({'type':'turn.completed','usage':{'input_tokens':1,'output_tokens':1}}))
elif 'Decompose remaining work into at most' in prompt:
    role='planner'
    prefix=json.loads(re.search(r'Ids start with ("[^"]*")\.',prompt).group(1))
    answer=json.dumps({'tasks':[{'id':prefix+'t1','title':'repair the demonstrated source defect','brief':'Repair the demonstrated defect in a.txt.','allowed':['a.txt'],'verify':'bash tests/check.sh','depends':[]}]})
    print(json.dumps({'type':'result','subtype':'success','is_error':False,'result':answer}))
else:
    role='worker'
    p=pathlib.Path('a.txt');p.write_text('bad\n' if p.read_text().strip()=='a' else 'good\n')
    print(json.dumps({'type':'result','subtype':'success','is_error':False,'result':'updated the assigned file'}))
with log.open('a') as out: out.write(json.dumps({'role':role,'cwd':os.getcwd(),'prompt':prompt})+'\n')
"#
    );
    for name in ["claude", "codex"] {
        let p = f.tools.join(name);
        std::fs::write(&p, &script).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let log = f.f.0.join("adaptive-provider-calls.jsonl");
    let ci_run = f.f.0.join("ci-run.json");
    let ci_jobs = f.f.0.join("ci-jobs.json");
    let invoke = |args: &[&str]| {
        f.oms_env(
            args,
            &[
                ("ADAPTIVE_LOG", log.to_str().unwrap()),
                ("EXACT_CI_RUN", ci_run.to_str().unwrap()),
                ("EXACT_CI_JOBS", ci_jobs.to_str().unwrap()),
            ],
        )
    };
    let receipt = || {
        serde_json::from_slice::<serde_json::Value>(
            &std::fs::read(f.repo.join(".oms/plan/autopilot-run.json")).unwrap(),
        )
        .unwrap()
    };
    let status = || {
        let (code, out, err) = invoke(&["autopilot", "status"]);
        assert_eq!(code, 0, "{out}{err}");
        serde_json::from_str::<serde_json::Value>(&out).unwrap()
    };
    let count = |role: &str| {
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .filter(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["role"] == role)
            .count()
    };
    let (code, out, err) = invoke(&[
        "autopilot",
        "propose",
        "--planner",
        "claude",
        "--planner-model",
        "fixture",
        "--worker",
        "claude",
        "--worker-model",
        "fixture",
        "--reviewer",
        "codex",
        "--reviewer-model",
        "fixture",
        "--review-mode",
        "gate",
        "--allowed",
        "a.txt",
        "--base",
        "main",
        "--max-cycles",
        "4",
        "--initial-tasks",
        "1",
        "--replan-tasks",
        "1",
        "--provider-timeout",
        "30s",
    ]);
    assert_eq!(code, 4, "{out}{err}");
    let first = receipt();
    let run = |row: &serde_json::Value| {
        invoke(&[
            "autopilot",
            "run",
            "--proposal",
            row["proposal"]["path"].as_str().unwrap(),
            "--expected-proposal-sha256",
            row["proposal"]["sha256"].as_str().unwrap(),
        ])
    };
    let (code, out, err) = run(&first);
    assert_eq!(code, 3, "{out}{err}");
    assert_eq!(count("worker"), 1, "{out}{err}");
    assert_eq!(
        std::fs::read_to_string(f.repo.join("a.txt")).unwrap(),
        "bad\n"
    );
    let stopped = receipt();
    assert_eq!(
        stopped["diagnostic"]["reason_code"], "semantic-review-failed",
        "{out}{err}"
    );
    let ready = status();
    assert_eq!(
        ready["next_action"]["action"], "propose-revision",
        "{ready}"
    );
    // Actual native host observation, pending refusal, stale decision CAS,
    // terminal consumption and duplicate rejection all run through the CLI.
    f.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/example/project.git",
    ]);
    let head = f.git(&["rev-parse", "HEAD"]);
    let binding = serde_json::json!({"schema":1,"source":"ci","identity":{"repository":"example/project","head_sha":head,"workflow_id":7,"run_id":9,"run_attempt":1}});
    let raw = binding.to_string();
    let binding_path = f.repo.join(".oms/wait.json");
    std::fs::write(&binding_path, &raw).unwrap();
    let wait_sha = format!("{:x}", Sha256::digest(raw.as_bytes()));
    let mut ci = serde_json::json!({"id":9,"workflow_id":7,"run_attempt":1,"head_sha":head,"repository":{"full_name":"example/project"},"status":"in_progress","conclusion":null,"updated_at":"2026-11-23T10:00:00Z"});
    let mut jobs = serde_json::json!({"total_count":1,"jobs":[{"id":11,"run_id":9,"run_attempt":1,"head_sha":head,"run_url":"https://api.github.com/repos/example/project/actions/runs/9","name":"check","status":"in_progress","conclusion":null}]});
    std::fs::write(&ci_run, ci.to_string()).unwrap();
    std::fs::write(&ci_jobs, jobs.to_string()).unwrap();
    let gh = f.tools.join("gh");
    std::fs::write(
        &gh,
        r#"#!/bin/bash
[[ "$1 $2 $3" == 'api --method GET' ]] || exit 93
case "${@: -1}" in
  repos/example/project/actions/runs/9) cat "$EXACT_CI_RUN";;
  'repos/example/project/actions/runs/9/attempts/1/jobs?per_page=100') cat "$EXACT_CI_JOBS";;
  *) exit 94;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ready = status();
    let (code, out, err) = invoke(&[
        "autopilot",
        "decide",
        "--expected-decision-sha256",
        ready["next_action"]["decision_sha256"].as_str().unwrap(),
        "--action",
        "wait",
        "--wait-binding",
        binding_path.to_str().unwrap(),
        "--expected-wait-sha256",
        &wait_sha,
        "--reason",
        "await this exact CI run",
    ]);
    assert_eq!(code, 0, "{out}{err}");
    let waiting = status();
    assert_eq!(waiting["next_action"]["wait"]["status"], "running");
    let (code, _, _) = invoke(&[
        "autopilot",
        "decide",
        "--expected-decision-sha256",
        waiting["next_action"]["decision_sha256"].as_str().unwrap(),
        "--action",
        "resume",
    ]);
    assert_eq!(code, 2, "pending external work cannot resume");
    assert_eq!(count("worker"), 1);
    assert_eq!(count("review"), 1);
    ci["status"] = "completed".into();
    ci["conclusion"] = "failure".into();
    jobs["jobs"][0]["status"] = "completed".into();
    jobs["jobs"][0]["conclusion"] = "failure".into();
    std::fs::write(&ci_run, ci.to_string()).unwrap();
    std::fs::write(&ci_jobs, jobs.to_string()).unwrap();
    let (code, _, _) = invoke(&[
        "autopilot",
        "decide",
        "--expected-decision-sha256",
        waiting["next_action"]["decision_sha256"].as_str().unwrap(),
        "--action",
        "resume",
    ]);
    assert_eq!(
        code, 2,
        "refresh exposes a new exact decision before it can be consumed"
    );
    let terminal = status();
    assert_eq!(terminal["next_action"]["action"], "resume");
    let (code, out, err) = invoke(&[
        "autopilot",
        "decide",
        "--expected-decision-sha256",
        terminal["next_action"]["decision_sha256"].as_str().unwrap(),
        "--action",
        "resume",
    ]);
    assert_eq!(code, 0, "{out}{err}");
    let consumed = receipt();
    assert_eq!(
        consumed["adaptive"]["wait"]["consumed_result_sha256"],
        terminal["next_action"]["wait"]["result_sha256"]
    );
    let result_sha = terminal["next_action"]["wait"]["result_sha256"]
        .as_str()
        .unwrap();
    let (code, handoff, err) = invoke(&["session-handoff", "prompt", "--max-bytes", "8192"]);
    assert_eq!(code, 0, "{handoff}{err}");
    assert!(
        handoff.contains(result_sha) && handoff.contains("source-checked journal experience"),
        "{handoff}"
    );
    assert_eq!(count("worker"), 1, "handoff never dispatches work");
    assert_eq!(count("review"), 1, "handoff never calls a model");
    std::fs::write(f.repo.join("a.txt"), "dirty unrelated state\n").unwrap();
    let (code, stale, err) = invoke(&["session-handoff", "prompt", "--max-bytes", "8192"]);
    assert_eq!(code, 0, "{stale}{err}");
    assert!(
        !stale.contains("Advisory prior outcome:"),
        "experience with stale worktree applicability must be withheld: {stale}"
    );
    std::fs::write(f.repo.join("a.txt"), "bad\n").unwrap();
    let (code, _, _) = invoke(&[
        "autopilot",
        "decide",
        "--expected-decision-sha256",
        terminal["next_action"]["decision_sha256"].as_str().unwrap(),
        "--action",
        "resume",
    ]);
    assert_eq!(code, 2, "duplicate result cannot be consumed twice");
    let (code, out, err) = run(&consumed);
    assert_eq!(
        code, 3,
        "a failed CI result never grants acceptance: {out}{err}"
    );
    assert_eq!(
        count("worker"),
        1,
        "observation and fresh review do not resend completed tasks"
    );
    // Read the decision after this fresh acceptance receipt, preserving CAS
    // over all producer evidence rather than reusing the earlier projection.
    assert_eq!(f.oms(&["agent-plan", "accept"]).0, 0);
    let ready = status();
    assert_eq!(
        ready["next_action"]["action"], "propose-revision",
        "{ready}"
    );
    // The verifier already succeeds; the semantic finding, source bytes,
    // native scope/verdicts and exact review receipt authorize the correction.
    let (code, out, err) = invoke(&[
        "autopilot",
        "decide",
        "--expected-decision-sha256",
        ready["next_action"]["decision_sha256"].as_str().unwrap(),
        "--action",
        "propose-revision",
        "--reason",
        "repair the retained source-backed finding",
    ]);
    assert_eq!(code, 4, "{out}{err}");
    let correction = receipt();
    assert_eq!(correction["stage"], "proposal-review");
    let planner_calls = std::fs::read_to_string(&log).unwrap();
    let planner = planner_calls
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .rfind(|row| row["role"] == "planner")
        .unwrap();
    let prompt = planner["prompt"].as_str().unwrap();
    assert!(
        prompt.contains("advisory experience") && prompt.contains(result_sha),
        "the next real planner must receive the exact source-checked prior result: {prompt}"
    );
    assert_eq!(
        count("worker"),
        1,
        "proposing a correction cannot execute it"
    );
    let proposal: serde_json::Value = serde_json::from_slice(
        &std::fs::read(correction["proposal"]["path"].as_str().unwrap()).unwrap(),
    )
    .unwrap();
    assert!(
        proposal["tasks"][0]["id"]
            .as_str()
            .unwrap()
            .starts_with("r1-")
    );
    let (code, out, err) = run(&correction);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(
        count("worker"),
        2,
        "reviewed corrective work must execute although the prior acceptance command already passed"
    );
    assert_eq!(
        count("review"),
        2,
        "each exact resulting snapshot gets its native review"
    );
    assert_eq!(receipt()["stage"], "done", "{out}{err}");
    assert_eq!(
        std::fs::read_to_string(f.repo.join("a.txt")).unwrap(),
        "good\n"
    );
    let tasks: serde_json::Value =
        serde_json::from_slice(&std::fs::read(f.repo.join(".oms/plan/tasks.json")).unwrap())
            .unwrap();
    assert_eq!(tasks["tasks"]["r1-t1"]["state"], "done");
    let (code, _, _) = run(&correction);
    assert_eq!(code, 0);
    assert_eq!(
        count("worker"),
        2,
        "replay never dispatches an already completed correction"
    );
}

#[test]
fn native_autopilot_reviews_and_repairs_the_exact_unattended_candidate() {
    unattended_candidate("pass");
}

#[test]
fn native_autopilot_records_an_eligible_managed_write_consultation() {
    unattended_candidate("consult-eligible");
}

#[test]
fn native_autopilot_holds_a_tampered_managed_write_consultation() {
    unattended_candidate("consult-tampered");
}

#[test]
fn native_autopilot_holds_a_managed_write_consultation_under_live_custody() {
    unattended_candidate("consult-live");
}

#[test]
fn native_autopilot_ignores_a_parallel_owners_managed_write_consultation() {
    unattended_candidate("consult-parallel");
}

#[test]
fn native_autopilot_holds_a_managed_write_consultation_with_an_altered_finding() {
    unattended_candidate("consult-finding");
}

#[test]
fn native_autopilot_holds_a_managed_write_consultation_with_partial_cleanup() {
    unattended_candidate("consult-partial");
}

#[test]
fn native_autopilot_holds_a_managed_write_consultation_under_a_wrong_lease() {
    unattended_candidate("consult-lease");
}

/// The lease moves after the owner's task snapshot, before the decision row.
#[test]
fn native_autopilot_holds_a_consultation_whose_lease_changes_before_the_decision() {
    unattended_candidate("consult-stale-lease");
}

/// The Review expires after the owner's task snapshot, before the decision row.
#[test]
fn native_autopilot_holds_a_consultation_whose_review_expires_before_the_decision() {
    unattended_candidate("consult-stale-expired");
}

/// The Review expires after Plan's locked check, during the progress lock wait.
#[test]
fn native_autopilot_holds_a_consultation_whose_review_expires_before_the_append() {
    unattended_candidate("consult-publish-expired");
}

#[test]
fn native_autopilot_reuses_an_unchanged_eligible_consultation_after_the_repair_claim() {
    unattended_candidate("consult-resume");
}

#[test]
fn native_autopilot_recomputes_a_replayed_managed_write_consultation() {
    unattended_candidate("consult-replay");
}

#[test]
fn native_autopilot_returns_one_peer_answer_through_the_sealed_repair() {
    unattended_candidate("consult-answered");
}

#[test]
fn native_autopilot_replays_a_settled_consultation_without_another_start() {
    unattended_candidate("consult-settled");
}

#[test]
fn native_autopilot_holds_then_reconciles_an_unknown_consultation() {
    unattended_candidate("consult-unknown");
}

#[test]
fn native_autopilot_repairs_unadvised_after_a_declined_consultation() {
    unattended_candidate("consult-declined");
}

#[test]
fn native_autopilot_reconciles_a_charged_consultation_lost_before_settlement() {
    unattended_candidate("consult-spent");
}

#[test]
fn native_autopilot_declines_a_consultation_after_writer_route_drift() {
    unattended_candidate("consult-drift");
}

#[test]
fn native_autopilot_holds_the_second_failed_candidate() {
    unattended_candidate("second-failure");
}

#[test]
fn native_autopilot_continues_after_repaired_candidate_closed_before_review() {
    unattended_candidate("closed-before-review");
}

#[test]
fn native_autopilot_holds_an_unanchored_candidate_finding() {
    unattended_candidate("stale-finding");
}

#[test]
fn native_autopilot_holds_an_inconclusive_candidate() {
    unattended_candidate("malformed-seat");
}

#[test]
fn native_autopilot_honors_a_cancelled_candidate_review() {
    unattended_candidate("cancelled-seat");
}

#[test]
fn native_autopilot_tries_an_independent_route_after_a_family_collision() {
    unattended_candidate("route-collision");
}

#[test]
fn native_autopilot_tries_an_independent_route_after_resolution_fails() {
    unattended_candidate("route-resolution");
}

#[test]
fn native_autopilot_keeps_the_review_when_the_repair_budget_is_spent() {
    unattended_candidate("repair-budget");
}

#[test]
fn native_autopilot_rejects_a_repair_that_repeats_the_original_patch() {
    unattended_candidate("same-repair");
}

#[test]
fn native_autopilot_refixes_a_parallel_candidate_after_its_sibling_lands() {
    unattended_candidate("parallel");
}

#[test]
fn native_autopilot_parks_a_stale_parallel_candidate_with_insufficient_budget() {
    unattended_candidate("parallel-budget");
}

#[test]
fn native_autopilot_fixed_policy_matched_shadow_evaluates_the_measured_pair() {
    let mut observations = Vec::new();
    unattended_candidate_collect("fixed-1", Some(&mut observations));
    unattended_candidate_collect("fixed-2", Some(&mut observations));
    assert_eq!(observations.len(), 2);
}

#[test]
fn native_autopilot_fixed_policy_runs_the_frozen_pair_with_one_writer() {
    unattended_candidate("fixed-1");
}

#[test]
fn native_autopilot_fixed_policy_overlaps_two_writers_with_deterministic_admission() {
    unattended_candidate("fixed-2");
}

#[test]
fn native_autopilot_fixed_policy_never_dispatches_conflicting_scopes_together() {
    unattended_candidate("fixed-conflict");
}

#[test]
fn native_autopilot_fixed_policy_publishes_one_bound_draft_and_replays_locally() {
    unattended_candidate("fixed-publish");
}

#[test]
fn native_autopilot_replays_an_old_pass_only_to_close_its_base_drift_reservation() {
    unattended_candidate("reviewed-drift");
}

#[test]
fn native_autopilot_refreshes_repaired_candidate_after_base_drift() {
    unattended_candidate("repaired-drift");
}

#[test]
fn native_autopilot_refuses_second_repair_after_base_refresh() {
    unattended_candidate("repaired-drift-second-failure");
}

#[test]
fn native_autopilot_resumes_a_repair_reserved_before_its_plan_claim() {
    unattended_candidate("repair-reserved");
}

#[test]
fn native_autopilot_admits_a_durable_same_base_pass_once() {
    unattended_candidate("fixed-admission");
}

/// A genuine stale proof for the fixed pair: t2's PASS on t1's landed commit
/// goes stale when a sibling lands first. The owner is restored to that
/// review moment (prepared t2 intent, t1 landing only) and resumed; recovery
/// must re-review the same patch on the moved base, never admit the old PASS.
fn stale_fixed_pass(
    f: &Landing,
    log: &std::path::Path,
    starts: &std::path::Path,
    index: &[serde_json::Value],
    old_pass: &serde_json::Value,
    run: &dyn Fn() -> (i32, String, String),
    rows: &dyn Fn(&std::path::Path) -> Vec<serde_json::Value>,
) {
    let calls = rows(log);
    let entries = rows(starts).len();
    let old_base = f.git(&["rev-parse", "HEAD^"]);
    assert_eq!(old_pass["review"]["candidate"]["base"], old_base);
    let finished = f.git(&["rev-parse", "HEAD"]);
    let work_ref = f.git(&["symbolic-ref", "HEAD"]);
    f.git(&["switch", "--detach", &old_base]);
    // A distinct blob whose checked content (trailing newlines dropped) stays `good`.
    std::fs::write(f.repo.join("a.txt"), "good\n\n").unwrap();
    f.git(&["add", "a.txt"]);
    f.git(&["commit", "-qm", "integrate a sibling before t2 lands"]);
    let moved = f.git(&["rev-parse", "HEAD"]);
    f.git(&["update-ref", &work_ref, &moved, &finished]);
    f.git(&["switch", work_ref.strip_prefix("refs/heads/").unwrap()]);
    std::fs::copy(
        log.with_extension("b-review"),
        f.repo.join(".oms/plan/tasks.json"),
    )
    .unwrap();
    let progress = f.repo.join(".oms/plan/progress.jsonl");
    let prepared = rows(&progress)
        .into_iter()
        .find(|row| {
            row["kind"] == "commit-intent" && row["phase"] == "prepared" && row["task_id"] == "t2"
        })
        .unwrap();
    let mut crashed = rows(&log.with_extension("b-progress"));
    crashed.push(prepared.clone());
    write_native_rows(&progress, &crashed);
    std::fs::copy(
        log.with_extension("driving"),
        f.repo.join(".oms/plan/autopilot-run.json"),
    )
    .unwrap();
    let artifact_path = f.repo.join(".oms/artifacts/index.jsonl");
    let verdict = index
        .iter()
        .position(|row| row["event_id"] == old_pass["event_id"])
        .unwrap();
    write_native_rows(&artifact_path, &index[..=verdict]);
    let landings = f.repo.join(".oms/landings.jsonl");
    let records = rows(&landings);
    let a_landing = &records.iter().find(|row| row["task"] == "t1").unwrap()["landing_id"];
    let before_b: Vec<_> = records
        .iter()
        .filter(|row| row["landing_id"] == *a_landing)
        .cloned()
        .collect();
    write_native_rows(&landings, &before_b);

    let (code, out, err) = run();
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        rows(&progress)
            .iter()
            .any(|r| r["intent_id"] == prepared["intent_id"] && r["phase"] == "abandoned")
    );
    let b = &serde_json::from_slice::<serde_json::Value>(
        &std::fs::read(f.repo.join(".oms/plan/tasks.json")).unwrap(),
    )
    .unwrap()["tasks"]["t2"];
    assert_eq!(b["state"], "done");
    assert_eq!(
        f.git(&["rev-list", "--count", &format!("{moved}..HEAD")]),
        "1"
    );
    for event in ["intent", "complete"] {
        assert_eq!(
            rows(&landings)
                .iter()
                .filter(|row| row["task"] == "t2" && row["event"] == event)
                .count(),
            1,
            "t2 landing {event}"
        );
    }
    let new_review = rows(&artifact_path)
        .into_iter()
        .rev()
        .find(|row| row["kind"] == "review-outcome" && row["task_id"] == "t2")
        .unwrap();
    let (prior, current) = (
        &old_pass["review"]["candidate"],
        &new_review["review"]["candidate"],
    );
    assert_eq!(prior["patch_sha256"], current["patch_sha256"]);
    assert_eq!(current["base"], moved, "re-proven on the sibling's commit");
    assert_ne!(prior["result_tree"], current["result_tree"]);
    assert_eq!(current["result_tree"], f.git(&["rev-parse", "HEAD^{tree}"]));
    assert_ne!(new_review["operation_id"], old_pass["operation_id"]);
    assert_eq!(
        b["candidate_review_acceptance"]["outcome_event_id"],
        new_review["event_id"]
    );
    assert_eq!(f.git(&["show", "HEAD:b.txt"]), "good");
    let recovered_entries = rows(starts);
    let recovery = &recovered_entries[entries..];
    let roles: Vec<_> = recovery
        .iter()
        .filter(|r| r["event"] == "entry")
        .map(|entry| {
            let start = recovery
                .iter()
                .find(|r| r["pid"] == entry["pid"] && r["event"] == "start")
                .expect("every recovery entry must reach its prompt");
            start["role"].as_str().unwrap()
        })
        .collect();
    assert_eq!(roles, ["worker", "review", "review"]);
    let recovered = rows(log);
    assert_eq!(
        recovered[calls.len()..]
            .iter()
            .map(|row| row["role"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["worker", "review", "review"]
    );
}

/// The fixed pair's t2 PASS on t1's landed commit is durable, but the owner
/// stops before the base moves and before t2 commits: first before admission
/// starts, then with only its prepared commit intent. Each resume must admit
/// that exact PASS once without another candidate review.
struct AdmissionCut<'a> {
    f: &'a Landing,
    log: &'a std::path::Path,
    starts: &'a std::path::Path,
    verifier_log: &'a std::path::Path,
    git_log: &'a std::path::Path,
    index: &'a [serde_json::Value],
    old_pass: &'a serde_json::Value,
    run: Call<'a>,
    rows: Rows<'a>,
}

/// Every directory (`None`) and file under `root`, keyed by relative path.
type Tree = std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>>;

fn read_tree(root: &std::path::Path) -> Tree {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Tree) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            if kind.is_dir() {
                out.insert(rel, None);
                walk(root, &path, out);
            } else {
                assert!(kind.is_file(), "{}", path.display());
                out.insert(rel, Some(std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Tree::new();
    walk(root, root, &mut out);
    out
}

/// Rewrites `root` to `saved` in place: extras go (children first), missing
/// or changed entries are written privately and unchanged files are untouched.
fn restore_tree(root: &std::path::Path, saved: &Tree) {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    for (rel, kind) in read_tree(root).iter().rev() {
        if saved.get(rel).map(Option::is_some) != Some(kind.is_some()) {
            let path = root.join(rel);
            if kind.is_some() {
                std::fs::remove_file(path).unwrap();
            } else {
                std::fs::remove_dir_all(path).unwrap();
            }
        }
    }
    for (rel, bytes) in saved {
        let path = root.join(rel);
        match bytes {
            None if !path.is_dir() => std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .unwrap(),
            Some(bytes) if std::fs::read(&path).ok().as_ref() != Some(bytes) => {
                use std::io::Write;
                std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&path)
                    .unwrap()
                    .write_all(bytes)
                    .unwrap();
            }
            _ => {}
        }
    }
}

fn admitted_fixed_pass(c: &AdmissionCut<'_>) {
    use oms_command_telemetry::store::{dispatch, usage};
    let (f, log, starts, index, old_pass, run, rows) =
        (c.f, c.log, c.starts, c.index, c.old_pass, c.run, c.rows);
    let old_base = f.git(&["rev-parse", "HEAD^"]);
    let finished_tree = f.git(&["rev-parse", "HEAD^{tree}"]);
    assert_eq!(old_pass["review"]["candidate"]["base"], old_base);
    assert_eq!(
        old_pass["review"]["candidate"]["result_tree"],
        finished_tree
    );
    let oms = f.repo.join(".oms");
    let plan_path = oms.join("plan/tasks.json");
    let progress = oms.join("plan/progress.jsonl");
    let artifact_path = oms.join("artifacts/index.jsonl");
    let landings = oms.join("landings.jsonl");
    let registry_path = f.repo.join(dispatch::REGISTRY);
    let usage_path = f.repo.join(usage::RECEIPTS);
    let physical = || -> serde_json::Map<String, serde_json::Value> {
        let registry: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&registry_path).unwrap()).unwrap();
        registry["physical"]["calls"].as_object().unwrap().clone()
    };
    let git_verbs = || -> Vec<String> {
        std::fs::read_to_string(c.git_log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    };
    let count = |verbs: &[String], verb: &str| verbs.iter().filter(|v| *v == verb).count();
    let writes = ["commit", "am", "cherry-pick", "merge", "rebase", "revert"];
    // The counter sees product writes: the uninterrupted run made two commits.
    let uninterrupted = git_verbs();
    assert_eq!(count(&uninterrupted, "commit-tree"), 2, "{uninterrupted:?}");
    let t2_intent =
        |row: &serde_json::Value| row["kind"] == "commit-intent" && row["task_id"] == "t2";
    let prepared = rows(&progress)
        .into_iter()
        .find(|row| t2_intent(row) && row["phase"] == "prepared")
        .unwrap();
    let reviewed = rows(&log.with_extension("b-progress"));
    assert!(
        !reviewed.iter().any(t2_intent),
        "the review moment precedes any t2 admission"
    );
    let t2_reviews = |history: &[serde_json::Value]| {
        history
            .iter()
            .filter(|r| {
                r["kind"] == "autopilot-candidate-review-reserved"
                    && r["binding"]["task_id"] == "t2"
            })
            .count()
    };
    let outcomes = |rows: &[serde_json::Value]| -> Vec<serde_json::Value> {
        rows.iter()
            .filter(|r| r["kind"] == "review-outcome" && r["task_id"] == "t2")
            .cloned()
            .collect()
    };
    let verdict = index
        .iter()
        .position(|row| row["event_id"] == old_pass["event_id"])
        .unwrap();
    let proven = outcomes(&index[..=verdict]);
    assert_eq!(
        proven.last().unwrap()["operation_id"],
        old_pass["operation_id"]
    );

    // Build the cut once. The only physical call after the PASS is the
    // whole-goal review: its dispatch, usage, context manifest and artifacts
    // are later history and go, leaving earlier calls value-identical.
    let later: Vec<_> = index[verdict + 1..]
        .iter()
        .filter(|r| r["kind"] == "review")
        .collect();
    assert_eq!(later.len(), 1, "{later:?}");
    let whole_goal = later[0]["operation_id"].clone();
    let calls = physical();
    let identity = |call: &serde_json::Value| call["request"]["identity"]["operation_id"].clone();
    let proven_ops: std::collections::BTreeSet<_> = index[..=verdict]
        .iter()
        .map(|r| r["operation_id"].to_string())
        .collect();
    let after_cut: Vec<_> = calls
        .iter()
        .filter(|(_, call)| !proven_ops.contains(&identity(call).to_string()))
        .collect();
    assert_eq!(after_cut.len(), 1, "{calls:?}");
    let (call_id, call) = after_cut[0];
    assert_eq!(identity(call), whole_goal);
    let last = calls
        .values()
        .map(|call| call["usage_ordinal"].as_u64().unwrap())
        .max();
    assert_eq!(call["usage_ordinal"].as_u64(), last);
    let receipts = rows(&usage_path);
    let tail = receipts
        .iter()
        .position(|r| r["operation_id"] == whole_goal)
        .unwrap();
    assert!(
        receipts[tail..]
            .iter()
            .all(|r| r["operation_id"] == whole_goal),
        "its usage is the ledger tail: {receipts:?}"
    );
    remove_candidate_test_calls(f, &[&whole_goal]);
    assert_eq!(rows(&usage_path), receipts[..tail]);
    std::fs::remove_file(
        oms.join("runtime/context/calls")
            .join(format!("{call_id}.json")),
    )
    .unwrap();
    let goal_reviews: Vec<_> = std::fs::read_dir(oms.join("artifacts"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("autopilot-review-"))
        .collect();
    assert_eq!(goal_reviews.len(), 1, "{goal_reviews:?}");
    let names = |rows: &[serde_json::Value]| {
        rows.iter()
            .any(|r| r.to_string().contains(&goal_reviews[0]))
    };
    assert!(names(&index[verdict + 1..]) && !names(&index[..=verdict]));
    std::fs::remove_dir_all(oms.join("artifacts").join(&goal_reviews[0])).unwrap();
    std::fs::copy(log.with_extension("b-review"), &plan_path).unwrap();
    write_native_rows(&progress, &reviewed);
    std::fs::copy(
        log.with_extension("driving"),
        oms.join("plan/autopilot-run.json"),
    )
    .unwrap();
    write_native_rows(&artifact_path, &index[..=verdict]);
    let records = rows(&landings);
    let a_landing = &records.iter().find(|row| row["task"] == "t1").unwrap()["landing_id"];
    let before_b: Vec<_> = records
        .iter()
        .filter(|row| row["landing_id"] == *a_landing)
        .cloned()
        .collect();
    write_native_rows(&landings, &before_b);
    let cut_calls = physical();
    let cut_usage = rows(&usage_path);
    // Its journal holds only the goal and owner outcomes recorded after t2
    // lands, so the cut has none and each resume must write them.
    let journal = oms.join("work-journal/events.jsonl");
    let outcome_refs = |rows: &[serde_json::Value]| -> Vec<serde_json::Value> {
        rows.iter()
            .map(|r| r["evidence"][0]["type"].clone())
            .collect()
    };
    let journaled = rows(&journal);
    assert_eq!(outcome_refs(&journaled), ["goal-drive", "autopilot"]);
    std::fs::remove_dir_all(oms.join("work-journal")).unwrap();
    let saved = read_tree(&oms);

    // Each sub-cut starts from that saved tree, never from the other's end.
    for intent in [None, Some(&prepared)] {
        restore_tree(&oms, &saved);
        f.git(&["reset", "-q", "--hard", &old_base]);
        let mut cut = reviewed.clone();
        if let Some(intent) = intent {
            cut.push(intent.clone());
        } else {
            // Its frozen patch is written only while preparing the intent.
            std::fs::remove_file(f.repo.join(prepared["patch"].as_str().unwrap())).unwrap();
        }
        write_native_rows(&progress, &cut);
        let plan: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&plan_path).unwrap()).unwrap();
        assert_eq!(
            (&plan["tasks"]["t1"]["state"], &plan["tasks"]["t2"]["state"]),
            (&"done".into(), &"review".into())
        );
        assert_eq!(physical(), cut_calls);
        assert_eq!(rows(&usage_path), cut_usage);
        let calls = rows(log);
        let entries = rows(starts).len();
        let checked = rows(c.verifier_log).len();
        let mark = git_verbs().len();

        let (code, out, err) = run();
        assert_eq!(code, 0, "{intent:?}: {out}{err}");
        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(oms.join("plan/autopilot-run.json")).unwrap())
                .unwrap();
        assert_eq!(receipt["stage"], "done", "{out}{err}");
        let b = &serde_json::from_slice::<serde_json::Value>(&std::fs::read(&plan_path).unwrap())
            .unwrap()["tasks"]["t2"];
        assert_eq!(b["state"], "done");
        // The admitted proof is the old PASS: same event, operation and tree.
        assert_eq!(
            b["candidate_review_acceptance"]["outcome_event_id"],
            old_pass["event_id"]
        );
        assert_eq!(
            outcomes(&rows(&artifact_path)),
            proven,
            "no further t2 review outcome"
        );
        let history = rows(&progress);
        assert_eq!(t2_reviews(&history), t2_reviews(&cut));
        // One commit intent carries the admission; a prepared one is reused.
        let intents: std::collections::BTreeSet<_> = history
            .iter()
            .filter(|r| t2_intent(r))
            .map(|r| r["intent_id"].as_str().unwrap())
            .collect();
        assert_eq!(intents.len(), 1, "{history:?}");
        let id = intents.first().unwrap();
        if let Some(intent) = intent {
            assert_eq!(intent["intent_id"], *id);
        }
        // It commits once, and its only commit-bearing row names the admitted
        // commit and the proven result tree.
        let rows_of: Vec<_> = history.iter().filter(|r| r["intent_id"] == *id).collect();
        let phases: Vec<_> = rows_of
            .iter()
            .map(|r| r["phase"].as_str().unwrap())
            .collect();
        assert_eq!(
            (phases.first(), phases.last()),
            (Some(&"prepared"), Some(&"committed")),
            "{rows_of:?}"
        );
        assert_eq!(phases.iter().filter(|p| **p == "committed").count(), 1);
        let bound: Vec<_> = rows_of
            .iter()
            .filter(|r| r.get("commit").is_some())
            .collect();
        assert_eq!(bound.len(), 1, "{rows_of:?}");
        assert_eq!(bound[0]["commit"], f.git(&["rev-parse", "HEAD"]));
        assert_eq!(bound[0]["expected_tree"], finished_tree);
        assert_eq!(f.git(&["rev-parse", "HEAD^"]), old_base);
        assert_eq!(
            f.git(&["rev-list", "--count", &format!("{old_base}..HEAD")]),
            "1"
        );
        assert_eq!(f.git(&["rev-parse", "HEAD^{tree}"]), finished_tree);
        assert_eq!(f.git(&["show", "HEAD:b.txt"]), "good");
        // Physically: one commit object and one ref move, by no other route.
        let resumed = git_verbs()[mark..].to_vec();
        for (verb, n) in [("commit-tree", 1), ("update-ref", 1)] {
            assert_eq!(count(&resumed, verb), n, "{verb}: {resumed:?}");
        }
        for verb in writes {
            assert_eq!(count(&resumed, verb), 0, "{verb}: {resumed:?}");
        }
        for event in ["intent", "complete"] {
            assert_eq!(
                rows(&landings)
                    .iter()
                    .filter(|row| row["task"] == "t2" && row["event"] == event)
                    .count(),
                1,
                "t2 landing {event}"
            );
        }
        // Physical deltas from the pre-stdin entry log: only the whole-goal
        // review runs; no candidate gate seat, planner or writer enters.
        let started = rows(starts);
        let delta: Vec<_> = started[entries..]
            .iter()
            .map(|r| {
                (
                    r["event"].as_str().unwrap(),
                    r["role"].as_str().unwrap(),
                    r["gate"].as_bool().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            delta,
            [
                ("entry", "review", false),
                ("start", "review", false),
                ("exit", "review", false)
            ],
            "{started:?}"
        );
        let outcomes_now = rows(&journal);
        assert_eq!(outcome_refs(&outcomes_now), ["goal-drive", "autopilot"]);
        assert_eq!(outcomes_now[1]["event_id"], journaled[1]["event_id"]);
        let recovered = rows(log);
        assert_eq!(recovered[..calls.len()], calls[..]);
        assert_eq!(recovered.len(), calls.len() + 1);
        assert_eq!(recovered.last().unwrap()["role"], "review");
        // Durable call history grows by that one review alone.
        let grown = physical();
        let added: Vec<_> = grown
            .iter()
            .filter(|(key, _)| !cut_calls.contains_key(*key))
            .map(|(_, call)| call)
            .collect();
        assert_eq!(grown.len(), cut_calls.len() + 1);
        assert_eq!(added.len(), 1);
        assert!(!proven_ops.contains(&identity(added[0]).to_string()));
        assert_eq!(rows(&usage_path)[..cut_usage.len()], cut_usage[..]);
        assert!(
            rows(c.verifier_log).len() > checked,
            "the goal review and fresh acceptance verify"
        );

        // A terminal replay changes no byte of the journals, logs or ledgers,
        // and writes no Git object or ref.
        let durable = [
            progress.clone(),
            landings.clone(),
            artifact_path.clone(),
            registry_path.clone(),
            usage_path.clone(),
            plan_path.clone(),
            journal.clone(),
            c.verifier_log.to_path_buf(),
            log.to_path_buf(),
            starts.to_path_buf(),
        ];
        let settled = durable.clone().map(|path| std::fs::read(path).unwrap());
        let head = f.git(&["rev-parse", "HEAD"]);
        let mark = git_verbs().len();
        let (code, out, err) = run();
        assert_eq!(code, 0, "{out}{err}");
        for (path, before) in durable.iter().zip(&settled) {
            assert!(
                std::fs::read(path).unwrap() == *before,
                "terminal replay changed {}",
                path.display()
            );
        }
        assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
        let replayed = git_verbs()[mark..].to_vec();
        for verb in writes.iter().chain(&["commit-tree", "update-ref", "reset"]) {
            assert_eq!(count(&replayed, verb), 0, "{verb}: {replayed:?}");
        }
    }
}

type Rows<'a> = &'a dyn Fn(&std::path::Path) -> Vec<serde_json::Value>;
type Call<'a> = &'a dyn Fn() -> (i32, String, String);
type Invoke<'a> = &'a dyn Fn(&[&str]) -> (i32, String, String);

/// Restored state for the cut between a durable repair reservation and the
/// Plan repair claim, with the uninterrupted run it must reproduce.
struct ReservedRepair<'a> {
    f: &'a Landing,
    log: &'a std::path::Path,
    starts: &'a std::path::Path,
    uninterrupted: &'a [serde_json::Value],
    repair: &'a serde_json::Value,
    first_delegate: &'a serde_json::Value,
    plan: &'a serde_json::Value,
    invoke: Invoke<'a>,
    run: Call<'a>,
    rows: Rows<'a>,
}

/// The owner stops right after persisting the repair reservation, before Plan
/// moves the reviewed task to `claimed`. Resume must spend that one
/// reservation on exactly one repair writer under the original lease.
fn reserved_repair_resume(c: &ReservedRepair<'_>) {
    let (f, rows) = (c.f, c.rows);
    let progress = f.repo.join(".oms/plan/progress.jsonl");
    let plan_path = f.repo.join(".oms/plan/tasks.json");
    let receipt_path = f.repo.join(".oms/plan/autopilot-run.json");
    let reserved = |history: &[serde_json::Value], kind: &str| {
        history.iter().filter(|r| r["kind"] == kind).count()
    };
    let spent = |history: &[serde_json::Value]| -> u64 {
        history
            .iter()
            .filter(|r| {
                matches!(
                    r["kind"].as_str(),
                    Some(
                        "autopilot-candidate-review-reserved"
                            | "autopilot-candidate-repair-reserved"
                    )
                )
            })
            .map(|r| r["budget_units"].as_u64().unwrap())
            .sum()
    };
    let held = std::fs::read(&receipt_path).unwrap();
    let held: serde_json::Value = serde_json::from_slice(&held).unwrap();
    std::fs::copy(c.log.with_extension("reviewing"), &plan_path).unwrap();
    std::fs::copy(c.log.with_extension("driving"), &receipt_path).unwrap();

    // The cut is real: the repair row is the last durable step, its sealed
    // feedback exists and Plan still holds the exact reviewed candidate.
    let cut = rows(&progress);
    assert_eq!(cut.last(), Some(c.repair));
    assert_eq!(
        reserved(&cut, "autopilot-candidate-repair-reserved"),
        1,
        "{cut:?}"
    );
    let operation = c.repair["operation_id"].clone();
    assert!(
        !cut.iter()
            .any(|r| r["kind"] == "autopilot-worker-call" && r["operation_id"] == operation)
    );
    let feedback =
        std::fs::read(f.repo.join(c.repair["finding"]["path"].as_str().unwrap())).unwrap();
    assert_eq!(
        oms_command_plan::json::sha(&feedback),
        c.repair["finding"]["sha256"].as_str().unwrap()
    );
    let (code, shown, err) = (c.invoke)(&["agent-plan", "show", "--id", "t1"]);
    assert_eq!(code, 0, "{shown}{err}");
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown["state"], "review", "{shown}");
    assert_eq!(shown["repair_count"].as_u64().unwrap_or(0), 0, "{shown}");
    assert_eq!(shown["task_sha256"], c.repair["binding"]["task_sha256"]);
    assert_eq!(shown["lease_id"], c.repair["binding"]["lease_id"]);
    // The finding is sealed, but the claim's extensionless snapshot is the
    // claim's own publication: the uninterrupted run's copy is later state.
    use oms_command_plan::decision::CATALOG;
    let digest = c.repair["finding"]["sha256"].as_str().unwrap();
    assert_eq!(
        c.repair["finding"]["path"],
        format!("{CATALOG}/{digest}.json")
    );
    let catalog = f.repo.join(CATALOG);
    let snapshot = catalog.join(digest);
    std::fs::remove_file(&snapshot).unwrap();
    let snapshots = || -> Vec<String> {
        std::fs::read_dir(&catalog)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|name| !name.ends_with(".json"))
            .collect()
    };
    assert_eq!(snapshots(), Vec::<String>::new());
    // The repair writer records the claimed Plan it ran under.
    let running = c.log.with_extension("running");
    std::fs::remove_file(&running).unwrap();
    let calls = rows(c.log);
    let entries = rows(c.starts).len();

    let (code, out, err) = (c.run)();
    assert_eq!(code, 3, "{out}{err}");
    assert!(err.contains("second blocking"), "{out}{err}");
    let resumed = rows(c.log);
    assert_eq!(&resumed[..calls.len()], calls.as_slice());
    let added: Vec<_> = resumed[calls.len()..]
        .iter()
        .map(|r| (r["role"].as_str().unwrap(), r["prior"].as_str().unwrap()))
        .collect();
    assert_eq!(
        added,
        [("worker", "bad"), ("review", "good")],
        "one repair writer on the reviewed candidate, then its one review"
    );
    // Pre-stdin entries: each resumed child read its prompt and exited, and
    // only the repaired candidate's review entered as a gate seat.
    let started = rows(c.starts);
    let delta = &started[entries..];
    let entered: Vec<_> = delta
        .iter()
        .filter(|r| r["event"] == "entry")
        .map(|r| r["gate"].as_bool().unwrap())
        .collect();
    assert_eq!(entered, [false, true], "{delta:?}");
    for event in ["start", "exit"] {
        assert_eq!(
            delta
                .iter()
                .filter(|r| r["event"] == event)
                .map(|r| r["role"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["worker", "review"],
            "{delta:?}"
        );
    }

    // Custody: the same reservation, one worker intent, one physical call and
    // the original lease; spend and cycles match the uninterrupted run.
    let history = rows(&progress);
    let repairs: Vec<_> = history
        .iter()
        .filter(|r| r["kind"] == "autopilot-candidate-repair-reserved")
        .collect();
    assert_eq!(repairs, [c.repair]);
    assert_eq!(
        history
            .iter()
            .filter(|r| r["kind"] == "autopilot-worker-call"
                && r["phase"] == "intent"
                && r["operation_id"] == operation)
            .count(),
        1
    );
    for kind in [
        "autopilot-cycle",
        "autopilot-candidate-review-reserved",
        "autopilot-candidate-repair-reserved",
    ] {
        assert_eq!(
            reserved(&history, kind),
            reserved(c.uninterrupted, kind),
            "{kind}"
        );
    }
    assert_eq!(spent(&history), spent(c.uninterrupted));
    use oms_command_telemetry::store::dispatch;
    let registry: serde_json::Value =
        serde_json::from_slice(&std::fs::read(f.repo.join(dispatch::REGISTRY)).unwrap()).unwrap();
    assert_eq!(
        registry["physical"]["calls"]
            .as_object()
            .unwrap()
            .values()
            .filter(|call| call["request"]["identity"]["operation_id"] == operation)
            .count(),
        1
    );
    let delegates: Vec<_> = rows(&f.repo.join(".oms/artifacts/index.jsonl"))
        .into_iter()
        .filter(|r| r["kind"] == "delegate" && r["task_id"] == "t1")
        .collect();
    assert_eq!(delegates.len(), 2);
    assert_eq!(delegates[0], *c.first_delegate);
    assert_eq!(delegates[1]["operation_id"], operation);
    for key in ["lease_id", "lease_epoch"] {
        assert_eq!(
            delegates[1]["plan_binding"][key], c.first_delegate["plan_binding"][key],
            "no fresh lease: {key}"
        );
    }

    // Plan, receipt and Git end where the uninterrupted run ended.
    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&plan_path).unwrap()).unwrap();
    // The resumed claim published the sealed finding's exact snapshot.
    assert_eq!(snapshots(), [digest]);
    assert_eq!(
        oms_command_plan::json::sha(std::fs::read(&snapshot).unwrap()),
        digest
    );
    let claimed: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&running).unwrap()).unwrap();
    assert_eq!(
        claimed["tasks"]["t1"]["repair_artifact"],
        format!("{CATALOG}/{digest}")
    );
    for id in ["t1", "t2"] {
        for key in [
            "state",
            "repair_count",
            "lease_id",
            "lease_epoch",
            "repair_artifact",
        ] {
            assert_eq!(
                after["tasks"][id][key], c.plan["tasks"][id][key],
                "{id}.{key}"
            );
        }
    }
    let receipt: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    assert_eq!(receipt["stage"], held["stage"]);
    assert!(!f.repo.join(".oms/landings.jsonl").exists());
    let (_, out, err) = (c.run)();
    assert!(err.contains("autopilot receipt is parked"), "{out}{err}");
    assert_eq!(rows(c.log), resumed, "a held replay calls no provider");
    assert_eq!(rows(&progress), history, "a held replay reserves nothing");
}

/// The one base tree all AE-08 fixed-policy runs commit; any fixture byte
/// change must update it.
const FIXED_POLICY_BASE_TREE: &str = "e64099f4ab95846f6b381e5aa66b650701d65f91";
/// AE-08 fixed-policy verifier bodies; every paired run commits exactly these.
const FIXED_POLICY_CHECKS: [(&str, &str); 3] = [
    ("a.sh", "test \"$(cat a.txt)\" = good\n"),
    ("b.sh", "test \"$(cat b.txt)\" = good\n"),
    (
        "check.sh",
        "test \"$(cat a.txt)\" = good && test \"$(cat b.txt)\" = good\n",
    ),
];

/// Package 2 over a seeded grant: one peer start per owner reservation, the
/// advice reaching only the sealed repair, a settled replay that starts
/// nothing, an unknown outcome that holds until the same reservation is
/// reconciled, and route drift declined before any peer call.
fn managed_consult_outcome(
    f: &Landing,
    consult: &str,
    (code, out, err): (i32, String, String),
    run: &dyn Fn() -> (i32, String, String),
    [log, starts, grant, cut]: [&std::path::Path; 4],
) {
    let jsonl = |path: &std::path::Path| -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let ledger = |kind: &str| -> Vec<serde_json::Value> {
        jsonl(&f.repo.join(".oms/plan/progress.jsonl"))
            .into_iter()
            .filter(|row| row["kind"] == kind)
            .collect()
    };
    let started = |role: &str| {
        jsonl(starts)
            .iter()
            .filter(|row| row["event"] == "start" && row["role"] == role)
            .count()
    };
    let charged = || {
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(grant).unwrap()).unwrap()
            ["calls"]
            .as_array()
            .unwrap()
            .len()
    };
    let t1 = || {
        serde_json::from_slice::<serde_json::Value>(
            &std::fs::read(f.repo.join(".oms/plan/tasks.json")).unwrap(),
        )
        .unwrap()["tasks"]["t1"]
            .clone()
    };
    let resume = || {
        std::fs::write(cut.with_extension("release"), "").unwrap();
        std::fs::write(
            f.repo.join(".oms/plan/autopilot-run.json"),
            std::fs::read(log.with_extension("driving")).unwrap(),
        )
        .unwrap();
        run()
    };
    let calls = || {
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(grant).unwrap()).unwrap()
            ["calls"]
            .clone()
    };
    let (code, out, err) = match consult {
        "declined" | "spent" => {
            // Ordinary repair continues unadvised: a decline spends nothing; a
            // call charged but lost before settlement stays charged in the
            // grant and settles as spent under the same owner reservation.
            assert_eq!(code, 0, "{out}{err}");
            let settled = ledger("autopilot-candidate-consult-settled");
            assert_eq!(settled.len(), 1, "{out}{err}");
            let reserved = ledger("autopilot-candidate-consult-reserved");
            if consult == "declined" {
                assert_eq!(settled[0]["decision"], "declined");
                assert_eq!(settled[0]["reason"], "grant-disabled", "{}", settled[0]);
                assert!(reserved.is_empty());
                assert_eq!((started("peer"), charged()), (0, 0));
            } else {
                assert_eq!(settled[0]["decision"], "spent", "{}", settled[0]);
                assert_eq!(settled[0]["reason"], "peer-outcome-unknown");
                assert_eq!(reserved.len(), 1);
                assert_eq!(settled[0]["request_id"], reserved[0]["request_id"]);
                let calls = calls();
                assert_eq!(calls.as_array().unwrap().len(), 1, "{calls}");
                assert_eq!(calls[0]["request_id"], reserved[0]["request_id"]);
                assert!(calls[0]["result"].is_null(), "{calls}");
                assert_eq!(started("peer"), 1);
            }
            assert!(settled[0]["advice_sha256"].is_null());
            assert_eq!(t1()["state"], "done", "{out}{err}");
            return;
        }
        "drift" => {
            assert_ne!(code, 0, "{out}{err}");
            let settled = ledger("autopilot-candidate-consult-settled");
            assert_eq!(settled.len(), 1, "{out}{err}");
            assert_eq!(settled[0]["decision"], "declined");
            assert_eq!(settled[0]["reason"], "writer-route-drift", "{}", settled[0]);
            assert!(ledger("autopilot-candidate-consult-reserved").is_empty());
            assert_eq!((started("peer"), charged()), (0, 0));
            return;
        }
        "unknown" => {
            // Held with the reservation durable and nothing spent or repaired.
            assert_eq!(code, 3, "{out}{err}");
            assert!(err.contains("outcome unknown"), "{out}{err}");
            assert_eq!(ledger("autopilot-candidate-consult-reserved").len(), 1);
            assert!(ledger("autopilot-candidate-consult-settled").is_empty());
            assert_eq!((started("peer"), started("worker"), charged()), (0, 1, 0));
            assert_eq!(t1()["state"], "review", "{out}{err}");
            // Reconciliation re-enters the same reservation once the grant is back.
            let text = std::fs::read_to_string(grant).unwrap();
            std::fs::write(grant, text.replace("grant_moved", "grant_fixture")).unwrap();
            resume()
        }
        "settled" => {
            // Interrupted after settlement, before the repair writer starts.
            assert_ne!(code, 0, "{out}{err}");
            assert_eq!(ledger("autopilot-candidate-consult-settled").len(), 1);
            assert_eq!((started("peer"), started("worker")), (1, 1), "{out}{err}");
            resume()
        }
        _ => (code, out, err),
    };
    let newest = || {
        let dir = f.repo.join(".oms/artifacts/delegate");
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .map(|entries| entries.map(|e| e.unwrap().path()).collect())
            .unwrap_or_default();
        names.retain(|path: &std::path::PathBuf| path.extension().is_some_and(|e| e == "md"));
        names.sort();
        names
            .last()
            .map(|path| std::fs::read_to_string(path).unwrap_or_default())
            .unwrap_or_default()
    };
    let reserved = ledger("autopilot-candidate-consult-reserved");
    let settled = ledger("autopilot-candidate-consult-settled");
    assert_eq!(
        settled.last().map(|row| row["decision"].clone()),
        Some("answered".into()),
        "{settled:?}\n{}",
        std::fs::read_to_string(grant).unwrap_or_default()
    );
    assert_eq!(code, 0, "{out}{err}\n{}", newest());
    assert_eq!((reserved.len(), settled.len()), (1, 1), "{settled:?}");
    let settled = &settled[0];
    assert_eq!(settled["decision"], "answered", "{settled}");
    assert_eq!(settled["request_id"], reserved[0]["request_id"]);
    // The settlement names the physical launcher's operation id: the one
    // recorded with the grant's charge and on the peer's artifact index row.
    assert!(reserved[0]["peer_operation_id"].is_null());
    let operation = settled["peer_operation_id"].as_str().unwrap();
    assert!(
        operation.starts_with("op_") && settled["request_id"] != operation,
        "{settled}"
    );
    assert_eq!(calls()[0]["operation_id"], operation);
    assert!(
        std::fs::read_to_string(f.repo.join(".oms/artifacts/index.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .any(|row| row["operation_id"] == operation),
        "no artifact row for {operation}"
    );
    let digest = settled["advice_sha256"].as_str().unwrap();
    let advice = std::fs::read_to_string(
        f.repo
            .join(format!(".oms/artifacts/managed-consult/{digest}.txt")),
    )
    .unwrap();
    assert!(advice.contains("Use the Plan lock for a.txt."), "{advice}");
    // One peer start and one charged call; the original writer, its advised
    // repair and t2's writer; the repair gets a fresh passing Review.
    assert_eq!(
        (started("peer"), started("worker"), charged()),
        (1, 3, 1),
        "{out}{err}"
    );
    assert_eq!(t1()["state"], "done");
    let roles: Vec<String> = jsonl(log)
        .iter()
        .map(|call| call["role"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        roles,
        [
            "planner", "worker", "review", "peer", "worker", "review", "worker", "review", "review"
        ],
        "{out}{err}"
    );
    // No provider process holds owner identity or owner-settled advice.
    let owned: Vec<_> = jsonl(starts)
        .into_iter()
        .filter(|row| row["owner"] != false)
        .collect();
    assert!(owned.is_empty(), "{owned:?}");
}

fn evaluate_fixed_pair(f: &Landing, measured: &[serde_json::Value], starts: &std::path::Path) {
    use oms_runtime::value::{canonical, from_serde, sha};
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(measured[0]["base"], measured[1]["base"]);
    assert_eq!(measured[0]["peak_writers"], 1);
    assert_eq!(measured[1]["peak_writers"], 2);
    let mut contract: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../docs/examples/ae-08-matched-experiment.json"
    ))
    .unwrap();
    contract["seeds"] = serde_json::json!([0]);
    let controls: Vec<_> = measured.iter().map(|m| m["controls"].clone()).collect();
    assert_eq!(controls[0], controls[1], "matched arm controls differ");
    assert_ne!(measured[0]["max_writers"], measured[1]["max_writers"]);
    contract["matched_fixture"]["controls"] = controls[0].clone();
    contract["matched_fixture"]["limitations"] =
        serde_json::json!("One synthetic fixture pair; no live evaluation or promotion");
    let normalized = oms_runtime::experiment::validate(&from_serde(&contract).unwrap()).unwrap();
    let digest = normalized.text("contract_digest");
    let hash = |v: &serde_json::Value| sha(canonical(&from_serde(v).unwrap()).unwrap());
    let observations: Vec<_> = measured.iter().map(|m| {
        assert_eq!(m["acceptance"]["status"], "pass");
        assert_eq!(m["terminal"]["stage"], "done");
        let mut receipt = serde_json::json!({
            "contract_digest":digest, "arm":m["arm"], "seed":0,
            "controls":m["controls"], "max_writers":m["max_writers"],
            "measurement_valid":true, "outcome":"verified", "stop":m["controls"]["stop"],
            "metrics":{"physical_entries":m["physical_entries"], "elapsed_seconds":m["elapsed_seconds"], "human_intervention":0, "human_relays":0},
            "usage":null,
            "checked_outcome":{"acceptance":m["acceptance"], "terminal":m["terminal"], "verifier_invocations":m["verifier_invocations"], "peak_writers":m["peak_writers"]}
        });
        let record = receipt.clone();
        receipt["producer_evidence"] = serde_json::json!({"source":"native AE-08 fixture", "sha256":hash(&record), "record":record});
        serde_json::json!({"receipt_sha256":hash(&receipt), "receipt":receipt})
    }).collect();
    let contract_path = f.repo.join(".oms/matched-contract.json");
    let results_path = f.repo.join(".oms/matched-results.json");
    std::fs::write(&contract_path, serde_json::to_vec(&contract).unwrap()).unwrap();
    std::fs::write(
        &results_path,
        serde_json::to_vec(&serde_json::json!({"observations":observations})).unwrap(),
    )
    .unwrap();

    fn snapshot(dir: &std::path::Path, files: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>) {
        if !dir.exists() {
            return;
        }
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
            if kind.is_dir() {
                snapshot(&path, files);
            } else if kind.is_file() {
                files.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
    }
    let state = || {
        let mut files = std::collections::BTreeMap::new();
        snapshot(&f.repo.join(".oms"), &mut files);
        files
    };
    // All provider entrypoints log before reading stdin and fail on entry.
    let sentinel = f.f.0.join("shadow-entries");
    let mut originals = Vec::new();
    for name in ["claude", "codex", "gemini", "agy"] {
        let path = f.tools.join(name);
        originals.push((path.clone(), std::fs::read(&path).ok()));
        std::fs::write(
            &path,
            format!(
                "#!{}\nprintf '%s\\n' '{}' >> '{}'\nexit 91\n",
                f.tools.join("sh").display(),
                name,
                sentinel.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(Command::new(&path).status().unwrap().code(), Some(91));
    }
    assert_eq!(
        std::fs::read_to_string(&sentinel).unwrap().lines().count(),
        4
    );
    std::fs::write(&sentinel, "").unwrap();
    let before = state();
    let entries = std::fs::read(starts).unwrap();
    let evaluate = || {
        f.oms_env(
            &[
                "runtime",
                "experiment",
                "evaluate",
                contract_path.to_str().unwrap(),
                results_path.to_str().unwrap(),
            ],
            &[],
        )
    };
    let (code, first, err) = evaluate();
    assert_eq!(code, 0, "{first}{err}");
    let (code, second, err) = evaluate();
    assert_eq!(code, 0, "{second}{err}");
    assert_eq!(first, second, "shadow evaluation replay is deterministic");
    let report: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(report["live_results"], "unknown");
    assert!(report.get("promotion").is_none());
    assert_eq!(report["arms"]["baseline"]["verified"], 1);
    assert_eq!(report["arms"]["treatment"]["verified"], 1);
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"");
    assert_eq!(std::fs::read(starts).unwrap(), entries);
    assert_eq!(state(), before, "shadow leaves Plan and receipts unchanged");
    // Rebind the tampered receipt so rejection exercises matched controls,
    // rather than either of the enclosing evidence digests.
    let mut tampered = observations.clone();
    let receipt = &mut tampered[1]["receipt"];
    receipt["controls"]["scope_digest"] = serde_json::json!("0".repeat(64));
    let mut record = receipt.clone();
    record.as_object_mut().unwrap().remove("producer_evidence");
    receipt["producer_evidence"]["sha256"] = serde_json::json!(hash(&record));
    receipt["producer_evidence"]["record"] = record;
    tampered[1]["receipt_sha256"] = serde_json::json!(hash(&tampered[1]["receipt"]));
    std::fs::write(
        &results_path,
        serde_json::to_vec(&serde_json::json!({"observations":tampered})).unwrap(),
    )
    .unwrap();
    let (code, out, err) = evaluate();
    assert_ne!(code, 0, "{out}{err}");
    assert!(err.contains("matched controls mismatch"), "{out}{err}");
    std::fs::write(
        &results_path,
        serde_json::to_vec(&serde_json::json!({"observations":observations})).unwrap(),
    )
    .unwrap();
    assert_eq!(state(), before);
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"");
    assert_eq!(std::fs::read(starts).unwrap(), entries);
    for (path, original) in originals {
        if let Some(bytes) = original {
            std::fs::write(path, bytes).unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
    }
}

fn unattended_candidate(mode: &str) {
    unattended_candidate_collect(mode, None);
}

fn unattended_candidate_collect(mode: &str, mut pair: Option<&mut Vec<serde_json::Value>>) {
    use std::os::unix::fs::PermissionsExt;
    let refreshed_failure = mode == "repaired-drift-second-failure";
    let mode = if refreshed_failure {
        "repaired-drift"
    } else {
        mode
    };
    let close_before_review = mode == "closed-before-review";
    // Cut after the repair reservation is durable, before Plan claims the repair.
    let repair_reserved = mode == "repair-reserved";
    let mode = if close_before_review || repair_reserved {
        "second-failure"
    } else {
        mode
    };
    // A managed writer's settled request on the serial repair path: recorded
    // eligible with zero provider calls, or held when tampered after review.
    // A parallel owner is not a fixed serial writer: its request is ignored.
    let consult = mode.strip_prefix("consult-").unwrap_or("");
    let mode = match consult {
        "" => mode,
        "parallel" => "parallel",
        _ => "pass",
    };
    // Cut after t2's same-base PASS is durable, before local admission starts.
    let admission_cut = mode == "fixed-admission";
    let mode = if admission_cut { "fixed-1" } else { mode };
    // AE-08 fixed-policy pair: `fixed-1`/`fixed-2` differ only in --max-writers;
    // `fixed-conflict` overlaps the two scopes; `fixed-publish` adds --draft-pr.
    let fixed = mode.starts_with("fixed-");
    let f = Landing::new();
    f.provider_config();
    std::fs::create_dir(f.repo.join("tests")).unwrap();
    std::fs::write(f.repo.join("b.txt"), "b\n").unwrap();
    let verifier_log = f.f.0.join("candidate-verifier.jsonl");
    let verifier = f.f.0.join("candidate-verifier");
    if fixed {
        // Tracked bytes name the logger only through the environment, so the
        // paired runs commit one identical base tree. Each invocation logs a
        // start row before its check and an exit row from the trap; a start
        // without an exit is a killed invocation that still counts.
        for (name, check) in FIXED_POLICY_CHECKS {
            std::fs::write(
                f.repo.join("tests").join(name),
                format!("\"$CANDIDATE_VERIFIER\" start \"$0\" 0 || exit 97\ntrap '\"$CANDIDATE_VERIFIER\" exit \"$0\" $?' EXIT\n{check}"),
            )
            .unwrap();
        }
    } else {
        std::fs::write(
            f.repo.join("tests/check.sh"),
            "test \"$(cat a.txt)\" != a || test \"$(cat b.txt)\" != b\n",
        )
        .unwrap();
    }
    std::fs::write(f.repo.join("PROJECT.md"), format!("# Project\n## Status\n- State: confirmed\n## Project\n- Goal: deliver a semantically correct result\n## Verification\n- Required checks: `bash tests/check.sh`\n- Required check files: tests/check.sh{}\n## Scope\n- Scope defaults: a.txt, b.txt\n## Acceptance\n- The native checks pass and the result is correct\n", if fixed { ", tests/a.sh, tests/b.sh" } else { "" })).unwrap();
    f.git(&["add", "PROJECT.md", "tests", "b.txt"]);
    f.git(&["commit", "-qm", "freeze the unattended fixture"]);
    if fixed {
        // An orphan commit with fixed identity and time pins the commit, not just its tree.
        let mut commit = Command::new("git");
        f.env(&mut commit);
        let output = commit
            .current_dir(&f.repo)
            .env("GIT_AUTHOR_DATE", "2001-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2001-01-01T00:00:00Z")
            .args([
                "commit-tree",
                "HEAD^{tree}",
                "-m",
                "freeze the unattended fixture",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let pinned = String::from_utf8(output.stdout).unwrap();
        f.git(&["update-ref", "HEAD", pinned.trim()]);
    }
    let base = f.git(&["rev-parse", "HEAD"]);
    if fixed {
        assert_eq!(
            f.git(&["rev-parse", "HEAD^{tree}"]),
            FIXED_POLICY_BASE_TREE,
            "every paired run starts from the same source tree"
        );
    }
    let python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("python3"))
        .find(|p| p.is_file())
        .unwrap();
    let script = format!(
        "#!{}\n{}",
        python.display(),
        r#"import json, os, pathlib, sys, time
role='review' if pathlib.Path(sys.argv[0]).name=='codex' else None
target=None
def mark(event):
    # Only a candidate gate seat carries its binding digest, before any prompt is read.
    row={'event':event,'pid':os.getpid(),'role':role,'target':target if role=='worker' else None,'gate':'OMS_CANDIDATE_BINDING_SHA256' in os.environ,'owner':any(k in os.environ for k in ('OMS_AUTOPILOT_OWNER_ID','OMS_PLAN_REPAIR_ADVICE_SHA256'))}
    for path in (os.environ['CANDIDATE_STARTS'],os.environ['CANDIDATE_ORDER']):
        with open(path,'a') as out: out.write(json.dumps(row)+'\n')
# Process entry precedes stdin EOF: a child killed before its prompt ends still counts.
mark('entry')
prompt=sys.stdin.read()
# Only the owner's one managed consultation delivers the writer's question, to its peer.
peer='Writer question:' in prompt
assert peer or 'Which lock guards' not in prompt
mode=os.environ['CANDIDATE_CASE']
role='peer' if peer else 'review' if pathlib.Path(sys.argv[0]).name=='codex' else 'planner' if 'Decompose remaining work into at most' in prompt else 'worker'
target='b.txt' if 'Write the correct result to b.txt.' in prompt else 'a.txt'
mark('start')
file=pathlib.Path('a.txt')
prior=file.read_text().strip()
owner=pathlib.Path(os.environ['CANDIDATE_OWNER'])
outer=(owner/'a.txt').read_text().strip()
fixed=mode.startswith('fixed-')
log=pathlib.Path(os.environ['CANDIDATE_LOG'])
plan=owner/'.oms/plan/tasks.json'
tasks=json.loads(plan.read_text())['tasks'] if plan.exists() else {}
landings=owner/'.oms/landings.jsonl'
landing_rows=len(landings.read_text().splitlines()) if landings.exists() else 0
progress=owner/'.oms/plan/progress.jsonl'
acceptances=sum(r['kind']=='acceptance' for r in map(json.loads, progress.read_text().splitlines())) if progress.exists() else 0
if peer and os.environ.get('CANDIDATE_CONSULT')=='spent':
    # The consult service dies after the grant charged this call, before it
    # can settle: kill the nearest ancestor running the managed consultation.
    pid=os.getppid()
    while pid>1:
        cmd=pathlib.Path(f'/proc/{pid}/cmdline').read_bytes().split(b'\0')
        if b'consult' in cmd and b'--expect-grant' in cmd:
            os.kill(pid,9)
            break
        pid=int(pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')',1)[1].split()[1])
    else:
        raise SystemExit('managed consultation service not found')
    sys.exit(1)
if peer:
    # Owner-selected evidence from the checked candidate, in a disposable checkout.
    assert 'Sealed reviewer finding:' in prompt and 'replace the incorrect result' in prompt, prompt
    assert 'Candidate diff stat:' in prompt and 'a.txt +1 -1' in prompt, prompt
    assert pathlib.Path.cwd().resolve()!=owner.resolve() and prior=='a', prior
    print(json.dumps({'type':'item.completed','item':{'type':'agent_message','text':'Use the Plan lock for a.txt.'}}))
    print(json.dumps({'type':'turn.completed','usage':{'input_tokens':1,'output_tokens':1}}))
elif pathlib.Path(sys.argv[0]).name=='codex':
    role='review'
    if tasks.get('t2',{}).get('state')=='done':
        assert tasks['t1']['state']=='done'
        assert prior.startswith('good') and pathlib.Path('b.txt').read_text().strip()=='good'
    if prior=='bad' and os.environ.get('CANDIDATE_CONSULT')=='tampered':
        for request in (owner/'.oms/artifacts').rglob('*.consult.json'):
            request.write_text(request.read_text().replace('lock','LOCK'))
    if prior=='bad' and os.environ.get('CANDIDATE_CONSULT')=='live':
        # A typed marker whose process cannot be proven dead keeps writer custody.
        markers=owner/'.oms/delegations'
        markers.mkdir(exist_ok=True)
        (markers/'live-writer.json').write_text(json.dumps({'schema':1,'id':'live-writer','pid':1,'task_id':'t1','lease_id':tasks['t1']['lease_id'],'access':'write'}))
    if prior=='bad':
        log.with_suffix('.driving').write_bytes((owner/'.oms/plan/autopilot-run.json').read_bytes())
        # The failing review leaves the Plan untouched until the repair claim.
        if not log.with_suffix('.reviewing').exists():
            log.with_suffix('.reviewing').write_bytes(plan.read_bytes())
    if mode in ('reviewed-drift','repaired-drift') and tasks.get('t2',{}).get('state')=='review' and (mode!='repaired-drift' or pathlib.Path('b.txt').read_text().strip()=='good') and not log.with_suffix('.b-review').exists():
        log.with_suffix('.b-review').write_bytes(plan.read_bytes())
        log.with_suffix('.b-progress').write_bytes(progress.read_bytes())
    # The fixed pair keeps t2's review moment on t1's landed commit for the stale-PASS probe.
    if mode in ('fixed-1','fixed-2') and tasks.get('t2',{}).get('state')=='review' and tasks.get('t1',{}).get('state')=='done' and not log.with_suffix('.b-review').exists():
        log.with_suffix('.b-review').write_bytes(plan.read_bytes())
        log.with_suffix('.b-progress').write_bytes(progress.read_bytes())
        log.with_suffix('.driving').write_bytes((owner/'.oms/plan/autopilot-run.json').read_bytes())
    b_bad=mode=='repaired-drift' and (pathlib.Path('b.txt').read_text().strip()=='bad-b' or (owner/'.oms/fail-refreshed').exists())
    blocked=prior=='bad' or b_bad or (mode=='second-failure' and pathlib.Path('b.txt').read_text().strip()=='b')
    if blocked:
        finding={'file':'b.txt' if b_bad else 'a.txt','line':1,'severity':'blocking','summary':'replace the incorrect result','quote':pathlib.Path('b.txt').read_text().strip() if b_bad else ('unrelated' if mode=='stale-finding' else prior)}
        fence=chr(96)*3
        answer=fence+'findings\n'+json.dumps(finding)+'\n'+fence+'\nGATE: fail'
    else:
        answer='GATE: pass'
    if mode=='malformed-seat':
        answer='Looks good, but omitted the verdict'
    print(json.dumps({'type':'item.completed','item':{'type':'agent_message','text':answer}}))
    print(json.dumps({'type':'turn.completed','usage':{'input_tokens':1,'output_tokens':1}}))
elif 'Decompose remaining work into at most' in prompt:
    role='planner'
    planned=[{'id':'t1','title':'Fix the first output','brief':'Write the correct result to a.txt.','allowed':['a.txt'],'verify':'bash tests/a.sh' if fixed else 'bash tests/check.sh','depends':[]}]
    if fixed:
        # The frozen independent pair; the conflict variant only widens t2's paths onto t1's.
        planned.append({'id':'t2','title':'Fix the second output','brief':'Write the correct result to b.txt.','allowed':['a.txt','b.txt'] if mode=='fixed-conflict' else ['b.txt'],'verify':'bash tests/b.sh','depends':[]})
    elif mode in ('pass','parallel','parallel-budget','malformed-seat','reviewed-drift','repaired-drift','second-failure'):
        planned.append({'id':'t2','title':'Fix the second output','brief':'Write the correct result to b.txt.','allowed':['b.txt'],'verify':'bash tests/check.sh','depends':[] if mode.startswith('parallel') or mode=='second-failure' else ['t1']})
    answer=json.dumps({'tasks':planned})
    print(json.dumps({'type':'result','subtype':'success','is_error':False,'result':answer}))
elif fixed:
    if os.environ['CANDIDATE_WRITER_LIMIT']=='2':
        deadline=time.monotonic()+float(os.environ['CANDIDATE_WAIT'])
        pathlib.Path(str(log)+'.'+target+'.started').write_text('started\n')
        peer=pathlib.Path(str(log)+'.'+('a.txt' if target=='b.txt' else 'b.txt')+'.started')
        while not peer.exists() and time.monotonic()<deadline: time.sleep(.02)
        assert peer.exists(), 'both writers must start before either finishes'
        def sibling():
            try: return json.loads(plan.read_text())['tasks']['t2']['state']
            except (OSError, ValueError, KeyError): return None
        # Invert the finish order: the first-dispatched writer ends only after
        # the controller has recorded its later sibling's finished candidate.
        while target=='a.txt' and sibling() not in ('review','done') and time.monotonic()<deadline: time.sleep(.02)
        assert target=='b.txt' or sibling() in ('review','done'), 'the second writer must finish first'
    pathlib.Path(target).write_text('good\n')
    print(json.dumps({'type':'result','subtype':'success','is_error':False,'result':'wrote the task result'}))
else:
    role='worker'
    if 'Write the correct result to b.txt.' in prompt:
        if mode in ('pass','reviewed-drift','repaired-drift'):
            assert tasks['t1']['state']=='done'
        pathlib.Path('b.txt').write_text('bad-b\n' if mode=='repaired-drift' and pathlib.Path('b.txt').read_text().strip()=='b' and 'candidate_base_refresh' not in tasks['t2'] else 'good\n')
    else:
        if prior=='bad':
            assert 'candidate-repair-finding' in prompt and 'replace the incorrect result' in prompt, prompt
            advised=os.environ.get('CANDIDATE_CONSULT') in ('answered','settled','unknown')
            assert advised==('Use the Plan lock for a.txt.' in prompt), prompt
            log.with_suffix('.running').write_bytes((owner/'.oms/plan/tasks.json').read_bytes())
        file.write_text('bad\n' if prior=='a' or mode=='same-repair' else 'good\n')
    # The advised repair writer asks again; its spent question binds nothing.
    asks=(prior=='a' or prior=='bad' and os.environ.get('CANDIDATE_CONSULT')=='answered') and os.environ.get('CANDIDATE_CONSULT')
    answer=json.dumps({'schema':1,'kind':'managed-write-consult','question':'Which lock guards a.txt?'},separators=(',',':')) if asks else 'wrote the task result'
    print(json.dumps({'type':'result','subtype':'success','is_error':False,'result':answer}))
with log.open('a') as out:
    out.write(json.dumps({'role':role,'prior':prior,'outer':outer,'landings':landing_rows,'acceptances':acceptances,'states':{i:t['state'] for i,t in tasks.items()}})+'\n')
mark('exit')
if role=='review' and mode=='cancelled-seat':
    sys.exit(130)
"#
    );
    for name in ["claude", "codex"] {
        let file = f.tools.join(name);
        std::fs::write(&file, &script).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        &verifier,
        format!(
            "#!{}\n{}",
            python.display(),
            r#"import json, os, pathlib, sys, time
def read(name):
    try: return pathlib.Path(name).read_text().strip()
    except OSError: return None
progress=pathlib.Path(os.environ['CANDIDATE_OWNER'])/'.oms/plan/progress.jsonl'
acceptances=sum(r['kind']=='acceptance' for r in map(json.loads, progress.read_text().splitlines())) if progress.exists() else 0
row={'event':sys.argv[1],'pid':os.getppid(),'acceptances':acceptances,'script':sys.argv[2],'cwd':os.environ.get('PWD') or os.getcwd(),'a':read('a.txt'),'b':read('b.txt'),'exit':int(sys.argv[3]),'seat':'OMS_STATE_REPO' in os.environ,'owner':'OMS_AUTOPILOT_OWNER_ID' in os.environ}
for path in (os.environ['CANDIDATE_VERIFIER_LOG'],os.environ['CANDIDATE_ORDER']):
    with open(path,'a') as out: out.write(json.dumps(row)+'\n')
"#
        ),
    )
    .unwrap();
    std::fs::set_permissions(&verifier, std::fs::Permissions::from_mode(0o755)).unwrap();
    let gh = f.f.0.join("fake-gh");
    let gh_log = f.f.0.join("gh-calls.log");
    if mode == "fixed-publish" {
        f.publication_transport(&python, &gh, &gh_log);
    }
    let log = f.f.0.join("candidate-calls.jsonl");
    let starts = f.f.0.join("candidate-starts.jsonl");
    let order = f.f.0.join("candidate-order.jsonl");
    // The admission cut counts physical Git writes: the wrapper logs each
    // call's exact subcommand, then execs the real Git named in the environment
    // (product Git children drop only `GIT_*`), failing loudly if it is absent.
    let git_log = f.f.0.join("candidate-git.log");
    let real_git = std::fs::canonicalize(f.tools.join("git")).unwrap();
    if admission_cut {
        let git = f.tools.join("git");
        std::fs::remove_file(&git).unwrap();
        std::fs::write(
            &git,
            format!(
                "#!{}\n{}",
                std::fs::canonicalize(f.tools.join("sh")).unwrap().display(),
                r#"verb=$(
  while [ "$#" -gt 0 ]; do
    case "$1" in
      -C|-c|--git-dir|--work-tree|--namespace|--config-env) shift 2 ;;
      -*) shift ;;
      *) printf '%s' "$1"; break ;;
    esac
  done
)
printf '%s\n' "$verb" >>"${CANDIDATE_GIT_LOG:?}"
exec "${CANDIDATE_REAL_GIT:?}" "$@"
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // Consultation cuts mutate one authoritative record at the first Git call
    // once the named row is durable, before the owner joins it: the sealed
    // finding, the origin writer's usage receipt (partial cleanup), the Plan
    // lease, or (replay) the request sidecar after an eligible decision. Stale
    // cuts wait for the repair's own clean-tree check, after the owner's task
    // snapshot, and move the lease or expire the Review before the decision. For
    // replay and resume (no mutation, after Plan claims the repair) Git then
    // keeps failing until the test releases it, modelling an interruption.
    let cut = f.f.0.join("candidate-consult-cut");
    let (cut_file, cut_after) = match consult {
        "replay" | "drift" => (
            ".oms/plan/progress.jsonl",
            r#""kind":"autopilot-candidate-consult-request""#,
        ),
        "settled" => (
            ".oms/plan/progress.jsonl",
            r#""kind":"autopilot-candidate-consult-settled""#,
        ),
        "unknown" => (
            ".oms/plan/progress.jsonl",
            r#""kind":"autopilot-candidate-consult-reserved""#,
        ),
        "resume" => (".oms/plan/tasks.json", r#""repair_count": 1"#),
        _ => (
            ".oms/plan/progress.jsonl",
            r#""kind":"autopilot-candidate-repair-reserved""#,
        ),
    };
    let interrupts = matches!(consult, "replay" | "resume" | "settled");
    let cut_args = if consult.starts_with("stale-") {
        "status --porcelain --untracked-files=normal"
    } else {
        ""
    };
    if matches!(
        consult,
        "finding"
            | "partial"
            | "lease"
            | "replay"
            | "resume"
            | "stale-lease"
            | "stale-expired"
            | "settled"
            | "unknown"
            | "drift"
    ) {
        std::fs::write(
            &cut,
            format!(
                "#!{}\n{}",
                python.display(),
                r#"import json, os, pathlib
owner=pathlib.Path(os.environ['CANDIDATE_OWNER'])
rows=[json.loads(l) for l in (owner/'.oms/plan/progress.jsonl').read_text().splitlines()]
repair=next(r for r in rows if r['kind']=='autopilot-candidate-repair-reserved')
case=os.environ['CANDIDATE_CONSULT']
if case=='finding':
    (owner/repair['finding']['path']).write_text('changed finding\n')
elif case=='partial':
    usage=owner/'.oms/usage/receipts.jsonl'
    kept=[l for l in usage.read_text().splitlines() if json.loads(l).get('operation_id')!=repair['binding']['operation_id']]
    usage.write_text(''.join(l+'\n' for l in kept))
elif case in ('lease','stale-lease','stale-expired'):
    plan=owner/'.oms/plan/tasks.json'
    tasks=json.loads(plan.read_text())
    if case=='stale-expired':
        tasks['tasks']['t1']['updated']='2020-01-01T00:00:00Z'
    else:
        tasks['tasks']['t1']['lease_epoch']+=1
    plan.write_text(json.dumps(tasks))
elif case=='replay':
    for request in (owner/'.oms/artifacts').rglob('*.consult.json'):
        request.write_text(request.read_text().replace('lock','LOCK'))
elif case=='unknown':
    # The grant is replaced after the owner's reservation, before the service reads it.
    grant=pathlib.Path(os.environ['CANDIDATE_GRANT'])
    grant.write_text(grant.read_text().replace('grant_fixture','grant_moved'))
elif case=='drift':
    # The original writer's route no longer resolves as reserved.
    plan=owner/'.oms/plan/tasks.json'
    tasks=json.loads(plan.read_text())
    tasks['tasks']['t1']['assignment']={'provider':'claude','model':'claude-opus-4-6'}
    plan.write_text(json.dumps(tasks))
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&cut, std::fs::Permissions::from_mode(0o755)).unwrap();
        let git = f.tools.join("git");
        std::fs::remove_file(&git).unwrap();
        std::fs::write(
            &git,
            format!(
                "#!{}\n{}",
                std::fs::canonicalize(f.tools.join("sh")).unwrap().display(),
                r#"p="${CANDIDATE_OWNER:?}/${CANDIDATE_CUT_FILE:?}"
if [ -e "${CANDIDATE_CUT:?}.done" ] && [ -n "$CANDIDATE_CUT_INTERRUPTS" ] && [ ! -e "${CANDIDATE_CUT:?}.release" ]; then exit 97; fi
armed=1
[ -z "$CANDIDATE_CUT_ARGS" ] || case " $* " in *" $CANDIDATE_CUT_ARGS "*) ;; *) armed= ;; esac
if [ -n "$armed" ] && [ ! -e "${CANDIDATE_CUT:?}.done" ] && [ -f "$p" ]; then
  found=
  while IFS= read -r line || [ -n "$line" ]; do
    case $line in *"${CANDIDATE_CUT_AFTER:?}"*) found=1 ;; esac
  done <"$p"
  if [ -n "$found" ]; then
    printf 'cut\n' >"${CANDIDATE_CUT:?}.done"
    "${CANDIDATE_CUT:?}" || exit 98
    [ -z "$CANDIDATE_CUT_INTERRUPTS" ] || exit 97
  fi
fi
exec "${CANDIDATE_REAL_GIT:?}" "$@"
"#
            ),
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // A user-provisioned project grant for one independent peer (the writer
    // is Claude), at the same private path the consultation service derives.
    let grant = {
        use std::os::unix::fs::MetadataExt;
        let repo = std::fs::canonicalize(&f.repo).unwrap();
        let git = std::fs::symlink_metadata(repo.join(".git")).unwrap();
        let mut identity = repo.as_os_str().as_encoded_bytes().to_vec();
        identity.extend_from_slice(&git.dev().to_be_bytes());
        identity.extend_from_slice(&git.ino().to_be_bytes());
        let digest = {
            use sha2::Digest;
            format!("{:x}", sha2::Sha256::digest(&identity))
        };
        f.f.0
            .join("home/.local/state/oh-my-setting/auto-consult")
            .join(format!("{digest}.json"))
    };
    if matches!(
        consult,
        "answered" | "settled" | "unknown" | "drift" | "declined" | "spent"
    ) {
        let home = f.f.0.join("home");
        // The default account of the granted peer provider.
        std::fs::create_dir_all(home.join(".codex")).unwrap();
        std::fs::set_permissions(home.join(".codex"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        std::fs::create_dir_all(grant.parent().unwrap()).unwrap();
        // The service refuses a state root others can write, whatever the umask.
        for dir in grant.parent().unwrap().ancestors() {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            if dir == f.f.0 {
                break;
            }
        }
        std::fs::write(
            &grant,
            if consult == "declined" {
                r#"{"id":"grant_fixture","enabled":false,"targets":["codex:model=gpt-fixture:account=default"],"max_calls":2,"calls":[]}"#
            } else {
                r#"{"id":"grant_fixture","enabled":true,"targets":["codex:model=gpt-fixture:account=default"],"max_calls":2,"calls":[]}"#
            },
        )
        .unwrap();
        std::fs::set_permissions(&grant, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    // The fixed pair pins one provider wall from the suite call bound; the
    // rendezvous wait stays below it so a missed overlap fails visibly.
    let bound = std::env::var("OMS_TEST_CALL_TIMEOUT")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(120);
    let wait = (bound / 2).max(1).to_string();
    let wall = format!("{bound}s");
    let invoke = |args: &[&str]| {
        f.oms_env(
            args,
            &[
                ("CANDIDATE_OWNER", f.repo.to_str().unwrap()),
                ("CANDIDATE_CASE", mode),
                (
                    "CANDIDATE_WRITER_LIMIT",
                    if mode == "fixed-2" { "2" } else { "1" },
                ),
                ("CANDIDATE_LOG", log.to_str().unwrap()),
                ("CANDIDATE_STARTS", starts.to_str().unwrap()),
                ("CANDIDATE_ORDER", order.to_str().unwrap()),
                ("CANDIDATE_VERIFIER", verifier.to_str().unwrap()),
                ("CANDIDATE_VERIFIER_LOG", verifier_log.to_str().unwrap()),
                ("CANDIDATE_WAIT", &wait),
                ("OMS_GH_BIN", gh.to_str().unwrap()),
                ("CANDIDATE_GIT_LOG", git_log.to_str().unwrap()),
                ("CANDIDATE_REAL_GIT", real_git.to_str().unwrap()),
                ("CANDIDATE_CONSULT", consult),
                ("CANDIDATE_GRANT", grant.to_str().unwrap()),
                ("CANDIDATE_CUT", cut.to_str().unwrap()),
                ("CANDIDATE_CUT_FILE", cut_file),
                ("CANDIDATE_CUT_AFTER", cut_after),
                ("CANDIDATE_CUT_ARGS", cut_args),
                // Debug-only: the append sees the clock one Review TTL later.
                (
                    "OMS_TEST_CANDIDATE_PUBLISH_WAIT",
                    if consult == "publish-expired" {
                        "86400"
                    } else {
                        ""
                    },
                ),
                (
                    "CANDIDATE_CUT_INTERRUPTS",
                    if interrupts { "1" } else { "" },
                ),
            ],
        )
    };
    let parallel = mode.starts_with("parallel");
    let fallback = mode.starts_with("route-");
    let serial = matches!(mode, "pass" | "reviewed-drift" | "repaired-drift");
    let success = serial || mode == "parallel" || fixed;
    let writers = if parallel || matches!(mode, "fixed-2" | "fixed-conflict") {
        "2"
    } else {
        "1"
    };
    let mut propose = vec![
        "autopilot",
        "propose",
        "--unattended",
        "--base",
        "main",
        "--planner",
        "claude",
        "--planner-model",
        "claude-sonnet-4-6",
        "--worker",
        "claude",
        "--worker-model",
        "claude-sonnet-4-6",
        "--reviewer",
        if fallback { "claude" } else { "codex" },
        "--reviewer-model",
        match mode {
            "route-collision" => "claude-sonnet-4-6",
            "route-resolution" => "claude fixture",
            _ => "gpt-fixture",
        },
        "--max-cycles",
        match mode {
            "pass" => "6",
            "reviewed-drift" | "repaired-drift" => "10",
            "second-failure" => "6",
            "parallel" => "7",
            "parallel-budget" => "6",
            "repair-budget" => "2",
            _ if fixed => "10",
            _ => "4",
        },
        "--max-writers",
        writers,
        "--initial-tasks",
        if serial || parallel || fixed || matches!(mode, "malformed-seat" | "second-failure") {
            "2"
        } else {
            "1"
        },
        "--provider-timeout",
        if fixed { &wall } else { "30s" },
    ];
    if mode == "fixed-publish" {
        propose.push("--draft-pr");
    }
    let measured_start = std::time::Instant::now();
    let (code, out, err) = invoke(&propose);
    assert_eq!(code, 4, "{out}{err}");
    let read = |path: &str| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(f.repo.join(path)).unwrap()).unwrap()
    };
    let receipt = read(".oms/plan/autopilot-run.json");
    let run = || {
        invoke(&[
            "autopilot",
            "run",
            "--proposal",
            receipt["proposal"]["path"].as_str().unwrap(),
            "--expected-proposal-sha256",
            receipt["proposal"]["sha256"].as_str().unwrap(),
        ])
    };
    let owner_refs_before = (mode == "fixed-publish")
        .then(|| f.git(&["for-each-ref", "--format=%(refname) %(objectname)"]));
    let (code, out, err) = run();
    let measured_elapsed = measured_start.elapsed().as_secs_f64();
    let consults = || -> Vec<serde_json::Value> {
        std::fs::read_to_string(f.repo.join(".oms/plan/progress.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|row| row["kind"] == "autopilot-candidate-consult-request")
            .collect()
    };
    if !consult.is_empty() {
        let recorded = consults();
        assert_eq!(recorded.len(), 1, "{recorded:?}{out}{err}");
        let row = &recorded[0];
        assert_eq!(row["provider_calls"], 0);
        assert_eq!(row["writer"]["access"], "write");
        assert_eq!(row["binding"]["task_id"], "t1");
        assert_eq!(
            row["cleanup"]["terminal"],
            !matches!(consult, "partial" | "parallel"),
            "{row}"
        );
        let progress = std::fs::read_to_string(f.repo.join(".oms/plan/progress.jsonl")).unwrap();
        let repair = progress
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find(|r| r["kind"] == "autopilot-candidate-repair-reserved")
            .expect("the sealed repair authorization precedes the decision");
        assert_eq!(row["repair_operation_id"], repair["operation_id"]);
        assert_eq!(
            row["binding"]["origin_operation_id"],
            repair["binding"]["operation_id"]
        );
        let calls = std::fs::read_to_string(&log).unwrap();
        if consult == "resume" {
            // Interrupted after Plan claimed the repair: recovery recomputes
            // the join through Plan's own claim on the sealed finding and
            // reuses the unchanged eligible decision without another row.
            assert_eq!(row["decision"], "eligible", "{row}");
            assert_ne!(code, 0, "{out}{err}");
            let claimed = &read(".oms/plan/tasks.json")["tasks"]["t1"];
            assert_eq!(claimed["state"], "claimed", "{out}{err}");
            assert_eq!(claimed["repair_count"], 1);
            std::fs::write(cut.with_extension("release"), "").unwrap();
            std::fs::write(
                f.repo.join(".oms/plan/autopilot-run.json"),
                std::fs::read(log.with_extension("driving")).unwrap(),
            )
            .unwrap();
            let (code, out, err) = run();
            assert_eq!(code, 0, "{out}{err}");
            assert_eq!(consults(), recorded, "{out}{err}");
            assert_eq!(read(".oms/plan/tasks.json")["tasks"]["t1"]["state"], "done");
            return;
        }
        if matches!(
            consult,
            "answered" | "settled" | "unknown" | "drift" | "declined" | "spent"
        ) {
            managed_consult_outcome(
                &f,
                consult,
                (code, out, err),
                &run,
                [&log, &starts, &grant, &cut],
            );
            // Only the original writer's result binds a request; the advised
            // repair writer's repeated question binds nothing.
            let bound: Vec<_> = std::fs::read_to_string(f.repo.join(".oms/artifacts/index.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .filter(|row| row["kind"] == "delegate" && row["task_id"] == "t1")
                .map(|row| !row["consult_request"].is_null())
                .collect();
            if consult != "drift" {
                assert_eq!(bound, [true, false], "{bound:?}");
            }
            assert_eq!(consults(), recorded);
            return;
        }
        if consult == "eligible" {
            assert_eq!(row["decision"], "eligible", "{row}");
            assert!(row["reason"].is_null(), "{row}");
        } else if consult == "parallel" {
            // Recorded once; the ordinary repair then proceeds unchanged.
            assert_eq!(row["decision"], "ignored", "{row}");
            assert_eq!(row["reason"], "not-fixed-serial-writer", "{row}");
        } else {
            // Replay recomputes the join instead of trusting the interrupted
            // eligible row: the altered sidecar now holds the same request.
            let replay = consult == "replay";
            let (code, out, err, row) = if replay {
                assert_eq!(row["decision"], "eligible", "{row}");
                assert_ne!(code, 0, "{out}{err}");
                let plan = read(".oms/plan/tasks.json");
                assert_eq!(plan["tasks"]["t1"]["state"], "review", "{out}{err}");
                std::fs::write(cut.with_extension("release"), "").unwrap();
                std::fs::write(
                    f.repo.join(".oms/plan/autopilot-run.json"),
                    std::fs::read(log.with_extension("driving")).unwrap(),
                )
                .unwrap();
                let (code, out, err) = run();
                let recorded = consults();
                assert_eq!(recorded.len(), 2, "{recorded:?}{out}{err}");
                (code, out, err, recorded[1].clone())
            } else {
                (code, out, err, row.clone())
            };
            // Held before the Plan Repair: the original candidate and the
            // repair reservation stay intact and no writer returns.
            assert_eq!(code, 3, "{out}{err}");
            assert_eq!(row["decision"], "held", "{row}");
            let reason = match consult {
                "live" => "writer-custody-live",
                "finding" => "finding-unverified",
                "partial" => "cleanup-unproven",
                "lease" => "wrong-lease",
                // The snapshot still proved the old lease and live Review;
                // only the locked Plan check before the append refuses.
                "stale-lease" | "stale-expired" => "candidate-changed",
                // Plan's check passed; the append's own deadline check refuses.
                "publish-expired" => "review-expired",
                _ => "request-tampered",
            };
            assert_eq!(row["reason"], reason, "{row}");
            assert!(err.contains(reason), "{out}{err}");
            let plan = read(".oms/plan/tasks.json");
            assert_eq!(plan["tasks"]["t1"]["state"], "review", "{out}{err}");
            assert_eq!(
                plan["tasks"]["t1"]["lease_id"],
                repair["binding"]["lease_id"]
            );
            assert!(
                plan["tasks"]["t1"]
                    .get("repair_count")
                    .is_none_or(|n| n == 0)
            );
            let workers = calls
                .lines()
                .filter(|l| l.contains("\"role\": \"worker\""))
                .count();
            assert_eq!(workers, 1, "{calls}");
            // The held owner parks; a plain rerun neither re-records nor calls.
            let (again, out, err) = run();
            assert_eq!(again, 2, "{out}{err}");
            assert!(err.contains("receipt is parked"), "{out}{err}");
            assert_eq!(consults().len(), if replay { 2 } else { 1 });
            assert_eq!(std::fs::read_to_string(&log).unwrap(), calls);
            assert_eq!(
                read(".oms/plan/tasks.json")["tasks"]["t1"],
                plan["tasks"]["t1"]
            );
            return;
        }
    } else if mode == "pass" {
        // Ordinary repair without a request records no consultation decision.
        assert!(consults().is_empty());
    }
    assert_eq!(code, if success { 0 } else { 3 }, "{out}{err}");
    let rows = |path: &std::path::Path| -> Vec<serde_json::Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let calls = rows(&log);
    let plan = read(".oms/plan/tasks.json");
    let task = &plan["tasks"]["t1"];
    let index = rows(&f.repo.join(".oms/artifacts/index.jsonl"));
    let reviews: Vec<_> = index
        .iter()
        .filter(|r| r["review"]["proof"].is_object())
        .collect();
    let workers: Vec<_> = index.iter().filter(|r| r["kind"] == "delegate").collect();
    if fixed {
        let writers: i64 = writers.parse().unwrap();
        let by_role = |rows: &[serde_json::Value]| {
            let mut tally = std::collections::BTreeMap::<String, usize>::new();
            for row in rows.iter().filter(|r| r["event"] == "start") {
                *tally
                    .entry(row["role"].as_str().unwrap().into())
                    .or_default() += 1;
            }
            tally
        };
        // One verifier invocation is its start row paired by pid with the next
        // exit row; a start left open is a killed invocation and still counts.
        let invocations = |rows: &[serde_json::Value]| {
            let mut open = std::collections::BTreeMap::<i64, usize>::new();
            let mut paired: Vec<(serde_json::Value, Option<serde_json::Value>)> = Vec::new();
            for row in rows {
                let pid = row["pid"].as_i64().unwrap();
                if row["event"] == "start" {
                    assert!(open.insert(pid, paired.len()).is_none(), "{rows:?}");
                    paired.push((row.clone(), None));
                } else {
                    let at = open.remove(&pid).expect("verifier exit without a start");
                    assert_eq!(
                        (&paired[at].0["script"], &paired[at].0["cwd"]),
                        (&row["script"], &row["cwd"])
                    );
                    paired[at].1 = Some(row.clone());
                }
            }
            paired
        };
        // Purpose from the verifier's tree: owner tree (acceptance, goal review,
        // draft), candidate checkout (worker and candidate gate) or landing admission.
        let verifiers = |rows: &[serde_json::Value]| {
            let mut tally = std::collections::BTreeMap::<String, [usize; 3]>::new();
            for (start, exit) in invocations(rows) {
                let cwd = std::path::Path::new(start["cwd"].as_str().unwrap());
                let place = if cwd == f.repo {
                    "owner"
                } else if cwd.starts_with(f.repo.join(".oms/tmp")) {
                    "candidate"
                } else if cwd.starts_with(f.f.0.join("tmp")) {
                    "landing"
                } else {
                    "unknown"
                };
                let script = start["script"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("tests/");
                tally.entry(format!("{place}:{script}")).or_default()[match exit {
                    Some(exit) if exit["exit"] == 0 => 0,
                    Some(_) => 1,
                    None => 2,
                }] += 1;
            }
            tally
                .into_iter()
                .map(|(k, [pass, fail, killed])| {
                    (
                        k,
                        serde_json::json!({"pass": pass, "fail": fail, "killed": killed}),
                    )
                })
                .collect::<serde_json::Map<_, _>>()
        };
        let gh_calls = || -> Vec<String> {
            std::fs::read_to_string(&gh_log)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        };
        let started = rows(&starts);
        let checked = rows(&verifier_log);
        let published = gh_calls();
        let (mut live, mut peak) = (0i64, 0i64);
        let worker_events: Vec<_> = started.iter().filter(|r| r["role"] == "worker").collect();
        for row in &worker_events {
            live += if row["event"] == "start" { 1 } else { -1 };
            peak = peak.max(live);
        }
        assert_eq!(
            peak,
            writers.min(if mode == "fixed-conflict" { 1 } else { 2 }),
            "{started:?}"
        );
        assert_eq!(live, 0, "every writer ended: {started:?}");
        assert_eq!(receipt["contract"]["max_writers"], writers);
        // The two-writer window really ran; the conflicting task was held out of it.
        let window = |n: usize| format!("plan-run: parallel started={n} failed=0 writers=2");
        match mode {
            "fixed-2" => assert!(out.contains(&window(2)), "{out}{err}"),
            "fixed-conflict" => assert!(
                out.contains(&window(1)) && !out.contains(&window(2)),
                "{out}{err}"
            ),
            _ => assert!(!out.contains("plan-run: parallel"), "{out}{err}"),
        }
        let expected = [
            ("planner", 1),
            ("review", 3),
            ("worker", if mode == "fixed-2" { 3 } else { 2 }),
        ];
        assert_eq!(
            by_role(&started),
            expected.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            "{out}{err}"
        );
        // Every provider child that entered (before reading its prompt) reached
        // its prompt and exited; a duplicate killed before stdin EOF shows here.
        let mut children = std::collections::BTreeMap::<i64, Vec<&str>>::new();
        for row in &started {
            let pid = row["pid"].as_i64().unwrap();
            let seen = children.entry(pid).or_default();
            if row["event"] == "entry" {
                assert!(seen.is_empty() || seen.ends_with(&["exit"]), "{started:?}");
                seen.clear();
            }
            seen.push(row["event"].as_str().unwrap());
        }
        assert!(
            children.values().all(|e| e == &["entry", "start", "exit"]),
            "{started:?}"
        );
        assert_eq!(
            started.iter().filter(|r| r["event"] == "entry").count(),
            started.iter().filter(|r| r["event"] == "start").count(),
            "{started:?}"
        );
        let paired = invocations(&checked);
        assert!(
            !paired.is_empty() && paired.iter().all(|(_, exit)| exit.is_some()),
            "every verifier start has its exit: {checked:?}"
        );
        let ordered = rows(&order);
        let position = |row: &serde_json::Value| ordered.iter().position(|r| r == row).unwrap();
        let outputs = |row: &serde_json::Value| {
            (
                row["script"].clone(),
                row["a"].clone(),
                row["b"].clone(),
                row["exit"].clone(),
            )
        };
        let good = (
            serde_json::json!("tests/check.sh"),
            serde_json::json!("good"),
            serde_json::json!("good"),
            serde_json::json!(0),
        );
        // Owner-tree runs by purpose: Plan acceptances, then exactly one
        // goal-review mechanical check (the only one launched from the
        // autopilot owner's review seat, which carries the owner's state root
        // but never its identity), then one fresh Plan acceptance, and
        // for a draft only the publication's own two verifier runs after it.
        let owner: Vec<_> = paired
            .iter()
            .filter(|(start, _)| start["cwd"] == f.repo.to_str().unwrap())
            .collect();
        assert!(
            owner
                .iter()
                .all(|(start, _)| start["script"] == "tests/check.sh"),
            "{checked:?}"
        );
        // No verifier holds owner identity, the landing verifier included.
        assert!(
            paired.iter().all(|(start, _)| start["owner"] == false),
            "{checked:?}"
        );
        let seats: Vec<_> = (0..owner.len())
            .filter(|i| owner[*i].0["seat"] == true)
            .collect();
        assert_eq!(seats.len(), 1, "one goal-review check: {checked:?}");
        let seat = seats[0];
        let drafts = if mode == "fixed-publish" { 2 } else { 0 };
        assert_eq!(
            owner.len(),
            seat + 2 + drafts,
            "after the goal-review check: one fresh Plan acceptance and only draft runs: {checked:?}"
        );
        let fresh = owner[seat + 1];
        let goal_review = started
            .iter()
            .rfind(|r| r["event"] == "start" && r["role"] == "review")
            .unwrap();
        let seat_exit = owner[seat].1.as_ref().unwrap();
        assert!(
            position(goal_review) < position(&owner[seat].0)
                && position(seat_exit) < position(&fresh.0),
            "the fresh Plan acceptance starts after the whole-goal review check: {checked:?}"
        );
        assert_eq!(outputs(seat_exit), good, "{checked:?}");
        assert_eq!(
            outputs(fresh.1.as_ref().unwrap()),
            good,
            "final combined verification sees both outputs at the owner: {checked:?}"
        );
        let tail: Vec<_> = paired[paired.len() - 1 - drafts..]
            .iter()
            .map(|(start, _)| position(start))
            .collect();
        assert_eq!(
            tail,
            owner[seat + 1..]
                .iter()
                .map(|(start, _)| position(start))
                .collect::<Vec<_>>(),
            "nothing but draft verification follows the fresh acceptance: {checked:?}"
        );
        for (_, exit) in &owner[seat + 2..] {
            assert_eq!(outputs(exit.as_ref().unwrap()), good);
        }
        assert_eq!(f.git(&["show", "HEAD:a.txt"]), "good");
        assert_eq!(f.git(&["show", "HEAD:b.txt"]), "good");
        let accepted: Vec<_> = rows(&f.repo.join(".oms/plan/progress.jsonl"))
            .into_iter()
            .filter(|r| r["kind"] == "acceptance")
            .collect();
        let ledger = accepted.len();
        let status = |exit: &Option<serde_json::Value>| {
            if exit.as_ref().unwrap()["exit"] == 0 {
                "pass"
            } else {
                "fail"
            }
        };
        assert_eq!(
            accepted
                .iter()
                .map(|r| r["status"].as_str().unwrap())
                .collect::<Vec<_>>(),
            owner[..seat]
                .iter()
                .chain([&fresh])
                .map(|(_, exit)| status(exit))
                .collect::<Vec<_>>(),
            "each Plan acceptance row has exactly one verifier run, in order: {checked:?}"
        );
        let last_acceptance = accepted.last().unwrap();
        assert_eq!(
            (&last_acceptance["status"], &last_acceptance["base_sha"]),
            (&"pass".into(), &f.git(&["rev-parse", "HEAD"]).into())
        );
        assert_eq!(
            fresh.0["acceptances"].as_u64().unwrap() as usize + 1,
            accepted.len(),
            "the final acceptance is recorded after the goal review and fresh verifier"
        );
        let landed: Vec<_> = rows(&f.repo.join(".oms/landings.jsonl"))
            .into_iter()
            .filter(|row| row["event"] == "complete")
            .map(|row| row["task"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            landed,
            ["t1", "t2"],
            "admission follows task id, not finish order"
        );
        let commits = f.git(&["rev-list", "--count", &format!("{base}..HEAD")]);
        assert_eq!(commits, "2");
        let delegated = |id: &str| -> Vec<&serde_json::Value> {
            workers
                .iter()
                .copied()
                .filter(|r| r["task_id"] == id)
                .collect()
        };
        let (a, b) = (delegated("t1"), delegated("t2"));
        assert_eq!(a.len(), 1);
        assert_eq!(a[0]["base_sha"], base);
        let b_review = reviews.iter().rev().find(|r| r["task_id"] == "t2").unwrap();
        assert_eq!(
            b_review["review"]["candidate"]["base"],
            f.git(&["rev-parse", "HEAD^"])
        );
        assert_eq!(
            b_review["review"]["candidate"]["result_tree"],
            f.git(&["rev-parse", "HEAD^{tree}"])
        );
        assert_eq!(
            plan["tasks"]["t2"]["candidate_review_acceptance"]["outcome_event_id"],
            b_review["event_id"]
        );
        if mode == "fixed-2" {
            // Physical overlap, then the inverted finish: t2's writer ends first.
            assert_eq!(
                worker_events
                    .iter()
                    .take(3)
                    .map(|r| (r["event"].as_str().unwrap(), r["target"].as_str().unwrap()))
                    .filter(|(event, _)| *event == "exit")
                    .collect::<Vec<_>>(),
                [("exit", "b.txt")],
                "{started:?}"
            );
            // The sibling candidate proven on the old base is never admitted:
            // the same patch is re-proven on t1's landed commit.
            assert_eq!(b.len(), 2, "{out}{err}");
            assert_eq!(b[0]["base_sha"], base);
            assert_eq!(b[1]["base_sha"], f.git(&["rev-parse", "HEAD^"]));
            assert_eq!(b[0]["patch_sha256"], b[1]["patch_sha256"]);
            assert!(
                !reviews
                    .iter()
                    .any(|r| r["review"]["candidate"]["base"] == base && r["task_id"] == "t2")
            );
        } else {
            assert_eq!(b.len(), 1, "{out}{err}");
            assert_eq!(b[0]["base_sha"], f.git(&["rev-parse", "HEAD^"]));
        }
        let remote = f.f.0.join("remote.git");
        let remote_refs = || {
            f.git_in(
                &remote,
                &["for-each-ref", "--format=%(refname) %(objectname)"],
            )
        };
        // Every rewritten remote call, in order, as its original argv.
        let remote_calls = || -> Vec<Vec<String>> {
            std::fs::read_to_string(f.f.0.join("git-remote.log"))
                .unwrap()
                .lines()
                .map(|line| line.split('\t').map(str::to_owned).collect())
                .collect()
        };
        let git_verb = |args: &Vec<String>| -> String {
            let mut it = args.iter();
            while let Some(arg) = it.next() {
                if arg == "-c" || arg == "-C" {
                    it.next();
                } else if !arg.starts_with('-') {
                    return arg.clone();
                }
            }
            String::new()
        };
        let owner_state = || {
            (
                f.git(&["rev-parse", "HEAD"]),
                f.git(&["rev-list", "--count", "HEAD"]),
                f.git(&["for-each-ref", "--format=%(refname) %(objectname)"]),
                std::fs::read(f.repo.join(".oms/landings.jsonl")).unwrap(),
                std::fs::read(f.repo.join(".oms/plan/tasks.json")).unwrap(),
            )
        };
        let receipt_path = f.repo.join(".oms/plan/autopilot-run.json");
        let terminal = std::fs::read(&receipt_path).unwrap();
        let finished: serde_json::Value = serde_json::from_slice(&terminal).unwrap();
        assert_eq!(finished["stage"], "done");
        let creates = published
            .iter()
            .filter(|c| c.starts_with("pr create "))
            .count();
        if mode == "fixed-publish" {
            assert_eq!(creates, 1, "{published:?}");
            assert!(
                published.iter().all(|c| [
                    "repo view ",
                    "api --method GET ",
                    "pr list ",
                    "pr create "
                ]
                .iter()
                .any(|verb| c.starts_with(verb))),
                "no ready, merge or other GitHub effect: {published:?}"
            );
            assert!(
                published
                    .iter()
                    .any(|c| c.starts_with("pr create ") && c.contains(" --draft "))
            );
            assert!(finished["contract"].get("land").is_none());
            let publication = &finished["publication"];
            let head = f.git(&["rev-parse", "HEAD"]);
            assert_eq!(publication["request"]["head_sha"], head);
            assert_eq!(
                publication["request"]["tree_sha"],
                f.git(&["rev-parse", "HEAD^{tree}"])
            );
            assert_eq!(publication["request"]["branch"], finished["branch"]);
            assert_eq!(
                publication["pr"],
                serde_json::json!({"number": 1, "url": "https://github.com/example/project/pull/1"})
            );
            let intents: Vec<_> = std::fs::read_dir(f.repo.join(".oms/publish"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
                .collect();
            assert_eq!(intents.len(), 1, "{intents:?}");
            let intent =
                oms_command_landing::V::parse(&std::fs::read(&intents[0]).unwrap()).unwrap();
            assert_eq!(
                publication["intent_sha256"],
                oms_command_landing::review::immutable_digest(&intent).unwrap()
            );
            let intent: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&intents[0]).unwrap()).unwrap();
            assert_eq!(
                (&intent["phase"], &intent["pr_number"], &intent["head_sha"]),
                (&"complete".into(), &1.into(), &head.clone().into())
            );
            assert_eq!(
                f.git_in(&f.f.0.join("remote.git"), &["rev-parse", "refs/heads/main"]),
                base,
                "publication never moves the target branch"
            );
            let pr: serde_json::Value =
                serde_json::from_slice(&std::fs::read(gh_log.with_extension("log.pr")).unwrap())
                    .unwrap();
            assert_eq!(
                (&pr["isDraft"], &pr["headRefOid"]),
                (&true.into(), &head.clone().into())
            );
            let branch = format!("refs/heads/{}", finished["branch"].as_str().unwrap());
            let owner_refs = || f.git(&["for-each-ref", "--format=%(refname) %(objectname)"]);
            let mut expected: std::collections::BTreeMap<String, String> = owner_refs_before
                .as_ref()
                .unwrap()
                .lines()
                .map(|line| {
                    let (name, oid) = line.split_once(' ').unwrap();
                    (name.to_owned(), oid.to_owned())
                })
                .collect();
            expected.insert(branch.clone(), head.clone());
            let tracking = format!(
                "refs/remotes/origin/{}",
                finished["branch"].as_str().unwrap()
            );
            let actual = owner_refs();
            if actual
                .lines()
                .any(|line| line.starts_with(&format!("{tracking} ")))
            {
                expected.insert(tracking, head.clone());
            }
            let expected_refs = expected
                .into_iter()
                .map(|(name, oid)| format!("{name} {oid}"))
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(
                actual, expected_refs,
                "only the reviewed branch and its tracking ref may move"
            );
            assert_eq!(
                f.git_in(&f.f.0.join("remote.git"), &["rev-parse", &branch]),
                head,
                "the pushed source is exactly the reviewed head"
            );
            assert_eq!(
                (&pr["headRefName"], &pr["baseRefName"]),
                (&finished["branch"], &"main".into())
            );
            assert_eq!(
                last_acceptance["run_id"], publication["request"]["acceptance"]["run_id"],
                "the draft binds the fresh post-review acceptance"
            );
            assert!(
                !gh_log.with_extension("log.refused").exists()
                    && !f.f.0.join("git-refused.log").exists(),
                "no foreign repository, URL or GitHub call was attempted"
            );
            assert_eq!(
                remote_refs(),
                format!("refs/heads/main {base}\n{branch} {head}"),
                "the remote gained exactly the reviewed source branch"
            );
            let calls = remote_calls();
            assert!(
                calls
                    .iter()
                    .all(|c| ["ls-remote", "push", "fetch", "remote"]
                        .contains(&git_verb(c).as_str())),
                "{calls:?}"
            );
            let pushes: Vec<_> = calls.iter().filter(|c| git_verb(c) == "push").collect();
            assert_eq!(pushes.len(), 1, "{calls:?}");
            assert_eq!(
                pushes[0][pushes[0].len() - 2..],
                [
                    "https://github.com/example/project.git".to_owned(),
                    format!("{head}:{branch}")
                ],
                "one creation-only push of the reviewed head: {calls:?}"
            );
            assert!(
                pushes[0].contains(&format!("--force-with-lease={branch}:")),
                "{calls:?}"
            );
        } else {
            assert!(published.is_empty() && finished.get("publication").is_none());
        }
        if let Some(ref mut observations) = pair {
            use oms_runtime::value::{canonical, from_serde, sha};
            let hash =
                |value: &serde_json::Value| sha(canonical(&from_serde(value).unwrap()).unwrap());
            let tasks = plan["tasks"].as_object().unwrap();
            assert_eq!(tasks.len(), 2);
            let task_manifest: serde_json::Value = tasks
                .iter()
                .map(|(id, task)| {
                    assert!(task["brief"].is_string() && task["verify"].is_string());
                    serde_json::json!({"id":id, "brief":task["brief"], "verify":task["verify"]})
                })
                .collect();
            let scope_manifest: serde_json::Value = tasks.iter().map(|(id, task)| {
                assert!(task["allowed_paths"].is_array() && task["forbidden_paths"].is_array());
                (id.clone(), serde_json::json!({"allowed_paths":task["allowed_paths"], "forbidden_paths":task["forbidden_paths"]}))
            }).collect();
            let routes: serde_json::Value = ["planner", "worker", "reviewer"].into_iter().map(|role| {
                assert!(finished["providers"][role].is_string() && finished["routing"][role].is_object());
                (role.to_owned(), serde_json::json!({"provider":finished["providers"][role], "routing":finished["routing"][role]}))
            }).collect();
            let controls = serde_json::json!({
                "task_digest":hash(&task_manifest), "scope_digest":hash(&scope_manifest),
                "routes":routes, "starting_revision":base, "starting_tree":f.git(&["rev-parse", &format!("{base}^{{tree}}")]),
                "acceptance_criteria":"Both fixture checks and fresh final acceptance pass",
                "independent_review_floor":"Independent candidate and final reviews",
                "effort":"Identical fake providers and worker behavior",
                "budgets":{"physical_entries":100}, "consultation":finished["contract"]["collaboration"],
                "stop":"Settled final acceptance"
            });
            observations.push(serde_json::json!({
                "base": base,
                "arm": if writers == 1 { "baseline" } else { "treatment" },
                "max_writers": finished["contract"]["max_writers"],
                "controls": controls,
                "physical_entries": started.iter().filter(|r| r["event"] == "entry").count(),
                "elapsed_seconds": measured_elapsed,
                "acceptance": last_acceptance,
                "terminal": finished,
                "peak_writers": peak,
                "verifier_invocations": verifiers(&checked),
            }));
            if observations.len() == 2 {
                evaluate_fixed_pair(&f, observations, &starts);
            }
        }
        let settled = owner_state();
        let published_remote = (mode == "fixed-publish").then(|| (remote_refs(), remote_calls()));
        let (code, again, again_err) = run();
        assert_eq!(
            code, 0,
            "completed-owner replay succeeds: {again}{again_err}"
        );
        assert!(again.contains("autopilot: done"), "{again}{again_err}");
        let stale = invoke(&[
            "autopilot",
            "run",
            "--proposal",
            receipt["proposal"]["path"].as_str().unwrap(),
            "--expected-proposal-sha256",
            &"0".repeat(64),
        ]);
        assert_eq!(stale.0, 2, "{stale:?}");
        assert!(
            stale
                .2
                .contains("differs from the exact parent-reviewed binding"),
            "{stale:?}"
        );
        assert_eq!(
            std::fs::read(&receipt_path).unwrap(),
            terminal,
            "same terminal receipt"
        );
        assert_eq!(
            owner_state(),
            settled,
            "replay moves no commit, ref, landing or task"
        );
        let replayed = rows(&starts);
        assert_eq!(
            replayed, started,
            "replay adds no planner, worker or review start"
        );
        let rechecked = rows(&verifier_log);
        assert_eq!(rechecked, checked, "replay runs no verifier");
        assert_eq!(gh_calls(), published, "replay adds no GitHub call");
        assert!(
            !verifiers(&rechecked)
                .keys()
                .any(|k| k.starts_with("unknown:")),
            "every verifier invocation has a derivable purpose: {rechecked:?}"
        );
        if let Some(before) = published_remote {
            assert_eq!(
                (remote_refs(), remote_calls()),
                before,
                "replay adds no remote mutation"
            );
            // The fakes refuse what the run never attempted: a foreign
            // repository or URL, an unexpected GitHub call and the GitHub URL
            // reached through the configured remote name.
            let probe = |program: &std::path::Path, args: &[&str]| {
                let mut command = Command::new(program);
                f.env(&mut command);
                let out = command.args(args).current_dir(&f.repo).output().unwrap();
                (
                    out.status.code(),
                    String::from_utf8_lossy(&out.stderr).into_owned(),
                )
            };
            let git = f.tools.join("git");
            for (program, args, code) in [
                (
                    &gh,
                    &["pr", "list", "--repo", "github.com/other/project"][..],
                    57,
                ),
                (
                    &gh,
                    &[
                        "pr",
                        "list",
                        "--repo",
                        "github.com/example/project",
                        "--repo=github.com/other/project",
                    ],
                    57,
                ),
                (
                    &gh,
                    &[
                        "pr",
                        "list",
                        "--repo",
                        "github.com/example/project",
                        "-R",
                        "github.com/other/project",
                    ],
                    57,
                ),
                (&git, &["push", ".", "HEAD:refs/heads/extra"], 97),
                (
                    &git,
                    &["push", "../remote.git", "HEAD:refs/heads/extra"],
                    97,
                ),
                (
                    &gh,
                    &["pr", "merge", "1", "--repo", "github.com/example/project"],
                    57,
                ),
                (
                    &git,
                    &["ls-remote", "https://github.com/other/project.git"],
                    97,
                ),
            ] {
                assert_eq!(probe(program, args).0, Some(code), "{args:?}");
            }
            let named = probe(&git, &["ls-remote", "origin"]);
            assert!(
                named.0 != Some(0) && named.1.contains("transport 'https' not allowed"),
                "{named:?}"
            );
            assert_eq!(
                rows(&gh_log.with_extension("log.refused"))
                    .iter()
                    .map(|r| r["why"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>(),
                [
                    "foreign repository",
                    "foreign repository",
                    "foreign repository",
                    "unexpected call"
                ]
            );
            assert_eq!(
                std::fs::read_to_string(f.f.0.join("git-refused.log")).unwrap(),
                ".\n../remote.git\nhttps://github.com/other/project.git\n"
            );
            assert_eq!(remote_refs(), before.0);
            assert!(
                remote_calls().len() > before.1.len(),
                "every probe is logged"
            );
            assert_eq!(
                owner_state(),
                settled,
                "refused probes do not alter owner refs"
            );
        }
        eprintln!(
            "{}",
            serde_json::json!({
                "fixture": "ae08-fixed-policy",
                "run": mode,
                "max_writers": writers,
                "provider_starts": by_role(&started),
                "replay_provider_starts": by_role(&replayed[started.len()..]),
                "verifier_invocations": verifiers(&checked),
                "replay_verifier_invocations": verifiers(&rechecked[checked.len()..]),
                "owner_verifier_purposes": {
                    "plan_acceptance": seat,
                    "goal_review": 1,
                    "fresh_final_acceptance": 1,
                    "draft_publication": drafts,
                },
                "acceptance_ledger_rows": ledger,
                "peak_writers": peak,
                "admitted_order": landed,
                "commits": 2,
                "base_tree": FIXED_POLICY_BASE_TREE,
                "pr_creates": creates,
                "github_calls": published.len(),
            })
        );
        if admission_cut {
            admitted_fixed_pass(&AdmissionCut {
                f: &f,
                log: &log,
                starts: &starts,
                verifier_log: &verifier_log,
                git_log: &git_log,
                index: &index,
                old_pass: b_review,
                run: &run,
                rows: &rows,
            });
        } else if matches!(mode, "fixed-1" | "fixed-2") {
            stale_fixed_pass(&f, &log, &starts, &index, b_review, &run, &rows);
        }
        return;
    }
    if fallback {
        assert_eq!(
            (workers.len(), reviews.len(), calls.len()),
            (2, 2, 5),
            "{out}{err}"
        );
        assert_eq!(task["state"], "done");
        assert!(err.contains("reviewer-authored-task"), "{out}{err}");
        assert_eq!(receipt["providers"]["reviewer"], "claude");
        let progress = rows(&f.repo.join(".oms/plan/progress.jsonl"));
        let seats: Vec<_> = progress
            .iter()
            .filter(|r| r["kind"] == "autopilot-candidate-review-reserved")
            .map(|r| r["seats"][0]["provider"].as_str().unwrap())
            .collect();
        assert_eq!(seats, ["codex", "codex"]);
        return;
    }
    if parallel {
        let second = &plan["tasks"]["t2"];
        let b: Vec<_> = workers
            .iter()
            .filter(|row| row["task_id"] == "t2")
            .collect();
        let a: Vec<_> = workers
            .iter()
            .filter(|row| row["task_id"] == "t1")
            .collect();
        assert_eq!(a.len(), 2, "{out}{err}");
        assert_eq!(a[0]["base_sha"], base);
        assert_eq!(b[0]["base_sha"], base);
        assert_eq!(task["state"], "done");
        assert_eq!(reviews[0]["exit"], 1);
        assert_eq!(reviews[1]["exit"], 0);
        if success {
            assert_eq!((b.len(), reviews.len()), (2, 3), "{out}{err}");
            assert_eq!(b[0]["patch_sha256"], b[1]["patch_sha256"]);
            assert_eq!(b[1]["base_sha"], f.git(&["rev-parse", "HEAD^"]));
            assert_ne!(
                b[0]["plan_binding"]["lease_id"],
                b[1]["plan_binding"]["lease_id"]
            );
            assert_eq!(second["state"], "done");
            assert_eq!(reviews[2]["review"]["candidate"]["base"], b[1]["base_sha"]);
            assert_eq!(
                reviews[2]["review"]["candidate"]["result_tree"],
                f.git(&["rev-parse", "HEAD^{tree}"])
            );
            assert_eq!(
                second["candidate_review_acceptance"]["outcome_event_id"],
                reviews[2]["event_id"]
            );
            assert_eq!(
                f.git(&["rev-list", "--count", &format!("{base}..HEAD")]),
                "2"
            );
            assert_eq!(calls.len(), 9);
        } else {
            assert!(out.contains("candidate-budget-exhausted"), "{out}{err}");
            assert_eq!((b.len(), reviews.len()), (1, 2), "{out}{err}");
            assert_eq!(second["state"], "review");
            assert_eq!(calls.len(), 6);
        }
        let _ = run();
        assert_eq!(rows(&log), calls);
        return;
    }
    if mode == "malformed-seat" {
        assert_eq!(reviews[0]["exit"], 2, "{out}{err}");
        assert!(err.contains("seat-incomplete"), "{out}{err}");
    } else if mode == "cancelled-seat" {
        assert_eq!(reviews[0]["exit"], 130, "{out}{err}");
        assert!(out.contains("parent-stopped"), "{out}{err}");
    } else {
        assert_eq!(reviews[0]["exit"], 1, "{out}{err}");
    }
    assert_eq!(reviews[0]["review"]["gate_verify_exit"], 0);
    assert_eq!(calls[2]["outer"], "a");
    assert_eq!(calls[2]["landings"], 0);
    if matches!(
        mode,
        "stale-finding" | "malformed-seat" | "cancelled-seat" | "repair-budget"
    ) {
        if mode == "stale-finding" {
            assert!(err.contains("quote differs"), "{out}{err}");
        } else if mode == "repair-budget" {
            assert!(out.contains("candidate-budget-exhausted"), "{out}{err}");
            let progress = rows(&f.repo.join(".oms/plan/progress.jsonl"));
            assert!(
                !progress
                    .iter()
                    .any(|r| r["kind"] == "autopilot-candidate-repair-reserved")
            );
        }
        assert_eq!((workers.len(), reviews.len(), calls.len()), (1, 1, 3));
        assert_eq!(task["repair_count"], 0);
    } else if mode == "same-repair" {
        assert_eq!((reviews.len(), calls.len()), (1, 4), "{out}{err}");
        assert_eq!(task["repair_count"], 1);
        assert_ne!(task["state"], "done");
    } else {
        assert_eq!(task["repair_count"], 1);
        let candidates = if mode == "repaired-drift" {
            4
        } else if serial {
            3
        } else {
            2
        };
        assert_eq!(
            (workers.len(), reviews.len()),
            (candidates, candidates),
            "{out}{err}"
        );
        assert_eq!(
            calls[3]["prior"], "bad",
            "repair starts on the previous candidate"
        );
        assert_eq!(calls[4]["prior"], "good");
        assert_eq!(calls[4]["landings"], 0);
        assert_eq!(
            calls[4]["outer"], "a",
            "working tree is untouched before the fresh verdict"
        );
        assert_eq!(
            workers[0]["plan_binding"]["lease_id"],
            workers[1]["plan_binding"]["lease_id"]
        );
        assert_ne!(reviews[0]["operation_id"], reviews[1]["operation_id"]);
        assert_ne!(
            reviews[0]["review"]["candidate"]["result_tree"],
            reviews[1]["review"]["candidate"]["result_tree"]
        );
        if serial && mode != "repaired-drift" {
            assert_eq!(reviews[1]["exit"], 0);
            assert_eq!(task["state"], "done");
            assert_eq!(
                task["candidate_review_acceptance"]["outcome_event_id"],
                reviews[1]["event_id"]
            );
            let second = &plan["tasks"]["t2"];
            assert_eq!(second["state"], "done");
            assert_eq!(
                second["candidate_review_acceptance"]["outcome_event_id"],
                reviews[2]["event_id"]
            );
            assert_eq!(workers[2]["task_id"], "t2");
            assert_ne!(
                workers[2]["plan_binding"]["lease_id"],
                workers[0]["plan_binding"]["lease_id"]
            );
            assert_eq!(reviews[2]["task_id"], "t2");
            assert_ne!(reviews[2]["operation_id"], reviews[1]["operation_id"]);
            assert_eq!(
                calls
                    .iter()
                    .map(|call| call["role"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                [
                    "planner", "worker", "review", "worker", "review", "worker", "review", "review"
                ]
            );
            assert_eq!(calls[5]["states"]["t1"], "done");
            assert_eq!(calls[5]["states"]["t2"], "running");
            assert_eq!(calls[6]["states"]["t2"], "review");
            assert_eq!(calls[7]["states"]["t2"], "done");
            assert_eq!(calls[7]["outer"], "good");
            let progress = rows(&f.repo.join(".oms/plan/progress.jsonl"));
            let a_done = progress
                .iter()
                .position(|r| {
                    r["kind"] == "commit-intent"
                        && r["phase"] == "committed"
                        && r["task_id"] == "t1"
                })
                .unwrap();
            let b_selected = progress
                .iter()
                .position(|r| r["kind"] == "autopilot-cycle" && r["task_id"] == "t2")
                .unwrap();
            assert!(a_done < b_selected);
            let accepts: Vec<_> = progress
                .iter()
                .filter(|r| r["kind"] == "acceptance")
                .collect();
            let before_b = calls[5]["acceptances"].as_u64().unwrap() as usize;
            assert_eq!(accepts[before_b - 1]["status"], "pass");
            let before_whole = calls[7]["acceptances"].as_u64().unwrap() as usize;
            assert_eq!(accepts[before_whole - 1]["status"], "pass");
            assert_eq!(accepts.len(), before_whole + 1);
            assert_eq!(accepts[before_whole]["status"], "pass");
            assert_eq!(
                accepts[before_whole]["base_sha"],
                f.git(&["rev-parse", "HEAD"])
            );
            let landings: Vec<_> = rows(&f.repo.join(".oms/landings.jsonl"))
                .into_iter()
                .filter(|row| matches!(row["event"].as_str(), Some("intent" | "complete")))
                .map(|row| (row["task"].clone(), row["event"].clone()))
                .collect();
            assert_eq!(
                landings,
                [
                    ("t1".into(), "intent".into()),
                    ("t1".into(), "complete".into()),
                    ("t2".into(), "intent".into()),
                    ("t2".into(), "complete".into())
                ]
            );
            assert_eq!(
                f.git(&["rev-list", "--count", &format!("{base}..HEAD")]),
                "2"
            );
        } else if !serial {
            assert_eq!(reviews[1]["exit"], 1);
            assert!(err.contains("second blocking"), "{out}{err}");
            assert_eq!(calls.len(), 5);
        }
    }
    if !success {
        assert_eq!(f.git(&["rev-parse", "HEAD"]), base);
        assert!(!f.repo.join(".oms/landings.jsonl").exists());
        if mode != "same-repair" {
            assert_eq!(task["state"], "review");
        }
    }
    let _ = run();
    assert_eq!(
        rows(&log),
        calls,
        "terminal replay must never issue another provider call"
    );
    if matches!(mode, "reviewed-drift" | "repaired-drift") {
        let b_review = if mode == "repaired-drift" { 3 } else { 2 };
        let old_base = f.git(&["rev-parse", "HEAD^"]);
        let finished = f.git(&["rev-parse", "HEAD"]);
        let work_ref = f.git(&["symbolic-ref", "HEAD"]);
        f.git(&["switch", "--detach", &old_base]);
        std::fs::write(f.repo.join("a.txt"), "good sibling\n").unwrap();
        f.git(&["add", "a.txt"]);
        f.git(&["commit", "-qm", "integrate a sibling before B lands"]);
        let moved = f.git(&["rev-parse", "HEAD"]);
        f.git(&["update-ref", &work_ref, &moved, &finished]);
        f.git(&["switch", work_ref.strip_prefix("refs/heads/").unwrap()]);

        let plan_path = f.repo.join(".oms/plan/tasks.json");
        std::fs::copy(log.with_extension("b-review"), &plan_path).unwrap();
        let progress = f.repo.join(".oms/plan/progress.jsonl");
        let prepared = rows(&progress)
            .into_iter()
            .find(|row| {
                row["kind"] == "commit-intent"
                    && row["phase"] == "prepared"
                    && row["task_id"] == "t2"
            })
            .unwrap();
        let mut crashed = rows(&log.with_extension("b-progress"));
        assert!(
            crashed
                .iter()
                .any(|row| row["kind"] == "autopilot-candidate-review-reserved"
                    && row["binding"]["task_id"] == "t2"
                    && row.get("frozen_task").is_none())
        );
        crashed.push(prepared.clone());
        write_native_rows(&progress, &crashed);
        std::fs::copy(
            log.with_extension("driving"),
            f.repo.join(".oms/plan/autopilot-run.json"),
        )
        .unwrap();
        let artifact_path = f.repo.join(".oms/artifacts/index.jsonl");
        let verdict = index
            .iter()
            .position(|row| row["event_id"] == reviews[b_review]["event_id"])
            .unwrap();
        write_native_rows(&artifact_path, &index[..=verdict]);
        let landings = f.repo.join(".oms/landings.jsonl");
        let records = rows(&landings);
        let a_landing = &records.iter().find(|row| row["task"] == "t1").unwrap()["landing_id"];
        let before_b: Vec<_> = records
            .iter()
            .filter(|row| row["landing_id"] == *a_landing)
            .cloned()
            .collect();
        write_native_rows(&landings, &before_b);

        if refreshed_failure {
            std::fs::write(f.repo.join(".oms/fail-refreshed"), "fail").unwrap();
        }
        let (code, out, err) = run();
        if refreshed_failure {
            assert_eq!(code, 3, "{out}{err}");
            assert!(out.contains("candidate-second-blocking-fail"), "{out}{err}");
            let task = &read(".oms/plan/tasks.json")["tasks"]["t2"];
            assert_eq!(task["repair_count"], 1);
            assert_eq!(task["state"], "review");
            let history = rows(&progress);
            assert_eq!(
                history
                    .iter()
                    .filter(|r| r["kind"] == "autopilot-candidate-repair-reserved"
                        && r["binding"]["task_id"] == "t2")
                    .count(),
                1
            );
            let recovered = rows(&log);
            assert_eq!(
                recovered[calls.len()..]
                    .iter()
                    .filter(|r| r["role"] == "worker")
                    .count(),
                1
            );
            return;
        }
        assert_eq!(code, 0, "{out}{err}");
        assert!(
            rows(&progress)
                .iter()
                .any(|r| r["intent_id"] == prepared["intent_id"] && r["phase"] == "abandoned")
        );
        let reserved = rows(&progress);
        for (kind, expected) in [
            ("autopilot-cycle", 3),
            (
                "autopilot-candidate-review-reserved",
                if mode == "repaired-drift" { 5 } else { 4 },
            ),
            (
                "autopilot-candidate-repair-reserved",
                if mode == "repaired-drift" { 2 } else { 1 },
            ),
        ] {
            assert_eq!(
                reserved.iter().filter(|r| r["kind"] == kind).count(),
                expected,
                "{kind}"
            );
        }
        let fresh = read(".oms/plan/tasks.json");
        let b = &fresh["tasks"]["t2"];
        assert_eq!(b["state"], "done");
        assert_eq!(
            f.git(&["rev-list", "--count", &format!("{moved}..HEAD")]),
            "1"
        );
        for event in ["intent", "complete"] {
            assert_eq!(
                rows(&landings)
                    .iter()
                    .filter(|row| row["task"] == "t2" && row["event"] == event)
                    .count(),
                1,
                "t2 landing {event}"
            );
        }
        let after = rows(&artifact_path);
        let new_review = after
            .iter()
            .rev()
            .find(|row| row["kind"] == "review-outcome" && row["task_id"] == "t2")
            .unwrap();
        let prior = &reviews[b_review]["review"]["candidate"];
        let current = &new_review["review"]["candidate"];
        assert_eq!(prior["patch_sha256"], current["patch_sha256"]);
        assert_eq!(current["base"], moved);
        assert_eq!(prior["base"], old_base);
        assert_ne!(prior["result_tree"], current["result_tree"]);
        assert_eq!(current["result_tree"], f.git(&["rev-parse", "HEAD^{tree}"]));
        assert_ne!(
            new_review["operation_id"],
            reviews[b_review]["operation_id"]
        );
        assert_eq!(
            b["repair_count"],
            if mode == "repaired-drift" { 1 } else { 0 }
        );
        assert_eq!(
            b["candidate_review_acceptance"]["outcome_event_id"],
            new_review["event_id"]
        );
        let recovered = rows(&log);
        assert_eq!(
            recovered[calls.len()..]
                .iter()
                .map(|row| row["role"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["worker", "review", "review"]
        );
    }
    if mode == "malformed-seat" {
        let decision = b"Cancel the pending second task.\n";
        std::fs::write(f.repo.join(".oms/cancel-fixture.md"), decision).unwrap();
        let (code, shown, err) = invoke(&["agent-plan", "show", "--id", "t2"]);
        assert_eq!(code, 0, "{shown}{err}");
        let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
        let (code, out, err) = invoke(&[
            "agent-plan",
            "cancel",
            "--id",
            "t2",
            "--operator-consent",
            "cancel",
            "--reason",
            "fixture operator cancellation",
            "--decision-artifact",
            ".oms/cancel-fixture.md",
            "--expected-decision-artifact-sha256",
            &oms_command_plan::json::sha(decision),
            "--expected-plan-sha256",
            &oms_command_plan::json::sha(
                std::fs::read(f.repo.join(".oms/plan/tasks.json")).unwrap(),
            ),
            "--expected-task-sha256",
            shown["task_sha256"].as_str().unwrap(),
            "--expected-state",
            "ready",
            "--expected-lease-id",
            "none",
        ]);
        assert_eq!(code, 0, "{out}{err}");
        let driving = std::fs::read(log.with_extension("driving")).unwrap();
        std::fs::write(f.repo.join(".oms/plan/autopilot-run.json"), driving).unwrap();
        let (code, out, err) = run();
        assert_eq!(code, 3, "{out}{err}");
        assert!(err.contains("parent-stopped"), "{out}{err}");
        assert_eq!(rows(&log), calls);
        assert!(!f.repo.join(".oms/landings.jsonl").exists());
        assert_eq!(f.git(&["rev-parse", "HEAD"]), base);
    }
    if mode == "stale-finding" {
        let progress = f.repo.join(".oms/plan/progress.jsonl");
        let reserved = || {
            rows(&progress)
                .into_iter()
                .filter(|r| r["kind"] == "autopilot-candidate-review-reserved")
                .collect::<Vec<_>>()
        };
        let intent = reserved();
        assert_eq!(intent.len(), 1);
        assert_eq!(intent[0]["budget_units"], 1);
        let driving = std::fs::read(log.with_extension("driving")).unwrap();
        let run_receipt = f.repo.join(".oms/plan/autopilot-run.json");
        std::fs::write(&run_receipt, &driving).unwrap();
        let (code, out, err) = run();
        assert_eq!(code, 3, "{out}{err}");
        assert!(
            err.contains("quote differs"),
            "completed exact outcome should be reused: {out}{err}"
        );
        assert_eq!(rows(&log), calls);
        assert_eq!(reserved(), intent);

        // Model a controller exit after the seat started but before its
        // outcome was published. The physical-call receipts still exist.
        let artifact_index = f.repo.join(".oms/artifacts/index.jsonl");
        let without_outcome: Vec<_> = index
            .iter()
            .filter(|r| r["event_id"] != reviews[0]["event_id"])
            .cloned()
            .collect();
        write_native_rows(&artifact_index, &without_outcome);
        for after_dispatch in [true, false] {
            if !after_dispatch {
                remove_candidate_test_calls(&f, &[&intent[0]["operation_id"]]);
                let before_send: Vec<_> = index
                    .iter()
                    .filter(|r| r["operation_id"] != intent[0]["operation_id"])
                    .cloned()
                    .collect();
                write_native_rows(&artifact_index, &before_send);
            }
            std::fs::write(&run_receipt, &driving).unwrap();
            let (code, out, err) = run();
            assert_eq!(code, 3, "{out}{err}");
            assert!(
                err.contains("reserved candidate review outcome unknown"),
                "{out}{err}"
            );
            assert_eq!(rows(&log), calls);
            assert_eq!(reserved(), intent);
        }
        assert_eq!(f.git(&["rev-parse", "HEAD"]), base);

        // Before saving the intent there is no dispatch or reservation to
        // replay. Preserve the delegate and prove this exact operation absent.
        let before_reservation: Vec<_> = rows(&progress)
            .into_iter()
            .filter(|r| r["operation_id"] != intent[0]["operation_id"])
            .collect();
        write_native_rows(&progress, &before_reservation);
        std::fs::write(&run_receipt, &driving).unwrap();
        let (code, out, err) = run();
        assert_eq!(code, 3, "{out}{err}");
        assert!(err.contains("quote differs"), "{out}{err}");
        let rereviewed = rows(&log);
        assert_eq!(&rereviewed[..calls.len()], calls.as_slice());
        assert_eq!(rereviewed.len(), calls.len() + 1);
        assert_eq!(rereviewed.last().unwrap()["role"], "review");
        assert_eq!(reserved().len(), 1);
        assert_ne!(reserved()[0]["operation_id"], intent[0]["operation_id"]);
    }
    if mode == "second-failure" {
        let progress = f.repo.join(".oms/plan/progress.jsonl");
        let mut history = rows(&progress);
        let approval = history
            .iter()
            .position(|r| r["kind"] == "autopilot-candidate-repair-reserved")
            .unwrap();
        let repair_op = history[approval]["operation_id"].clone();
        assert_eq!(workers[1]["operation_id"], repair_op);
        let worker_intent = history
            .iter()
            .find(|r| {
                r["kind"] == "autopilot-worker-call"
                    && r["phase"] == "intent"
                    && r["operation_id"] == repair_op
            })
            .unwrap()
            .clone();
        let finding_artifacts = std::fs::read_dir(f.repo.join(".oms/plan/decision-artifacts-v1"))
            .unwrap()
            .filter_map(|file| {
                serde_json::from_slice::<serde_json::Value>(
                    &std::fs::read(file.unwrap().path()).ok()?,
                )
                .ok()
            })
            .filter(|artifact| artifact["kind"] == "candidate-repair-finding")
            .map(|artifact| artifact["outcome_event_id"].as_str().unwrap().to_owned())
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        assert_eq!(
            finding_artifacts, 1,
            "a second FAIL cannot publish another finding"
        );
        let uninterrupted = history.clone();
        history.truncate(approval + 1);
        write_native_rows(&progress, &history);
        let original_sources: Vec<_> = index
            .iter()
            .filter(|r| {
                r["operation_id"] != repair_op && r["operation_id"] != reviews[1]["operation_id"]
            })
            .cloned()
            .collect();
        write_native_rows(
            &f.repo.join(".oms/artifacts/index.jsonl"),
            &original_sources,
        );
        remove_candidate_test_calls(&f, &[&repair_op, &reviews[1]["operation_id"]]);
        if repair_reserved {
            reserved_repair_resume(&ReservedRepair {
                f: &f,
                log: &log,
                starts: &starts,
                uninterrupted: &uninterrupted,
                repair: &history[approval],
                first_delegate: workers[0],
                plan: &plan,
                invoke: &invoke,
                run: &run,
                rows: &rows,
            });
            assert_eq!(f.git(&["rev-parse", "HEAD"]), base);
            return;
        }

        // Start changes only state and updated. Restore the exact approved
        // claim that existed just before the worker intent was recorded.
        let mut plan: serde_json::Value =
            serde_json::from_slice(&std::fs::read(log.with_extension("running")).unwrap()).unwrap();
        let approved = &mut plan["tasks"]["t1"];
        assert_eq!(approved["state"], "running");
        approved["state"] = "claimed".into();
        approved["updated"] = approved["claimed_at"].clone();
        let feedback = f.repo.join(approved["repair_artifact"].as_str().unwrap());
        let sealed = std::fs::read(&feedback).unwrap();
        let plan_path = f.repo.join(".oms/plan/tasks.json");
        let claim = serde_json::to_vec(&plan).unwrap();
        std::fs::write(&plan_path, &claim).unwrap();
        // A different actor cannot acquire an expired markerless strict claim.
        let mut expired = plan.clone();
        expired["tasks"]["t1"]["claimed_at"] = "2000-01-01T00:00:00Z".into();
        std::fs::write(&plan_path, serde_json::to_vec(&expired).unwrap()).unwrap();
        let (code, out, err) = invoke(&[
            "agent-plan",
            "next",
            "--claim",
            "--provider",
            "codex",
            "--json",
        ]);
        assert_eq!(code, 0, "{out}{err}");
        let offered: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(offered["id"], "t2");
        assert_eq!(
            read(".oms/plan/tasks.json")["tasks"]["t1"],
            expired["tasks"]["t1"]
        );
        std::fs::write(&plan_path, serde_json::to_vec(&expired).unwrap()).unwrap();
        let (code, out, err) = invoke(&["agent-plan", "reclaim", "--ttl", "0"]);
        assert_eq!(code, 0, "{out}{err}");
        assert_eq!(read(".oms/plan/tasks.json"), expired);
        std::fs::write(&plan_path, &claim).unwrap();
        let driving = std::fs::read(log.with_extension("driving")).unwrap();
        let run_receipt = f.repo.join(".oms/plan/autopilot-run.json");
        std::fs::write(&run_receipt, &driving).unwrap();
        // Crash between saving the worker intent and Plan Start. The missing
        // Start/physical receipt cannot justify resending this exact intent.
        history.push(worker_intent);
        write_native_rows(&progress, &history);
        let (code, out, err) = run();
        assert_eq!(code, 3, "{out}{err}");
        assert!(err.contains("dispatch outcome unknown"), "{out}{err}");
        assert_eq!(rows(&log), calls);
        assert_eq!(std::fs::read(&plan_path).unwrap(), claim);
        history.pop();
        write_native_rows(&progress, &history);
        std::fs::write(&run_receipt, &driving).unwrap();
        std::fs::write(&feedback, b"changed feedback\n").unwrap();
        let (code, out, err) = run();
        assert_eq!(code, 3, "{out}{err}");
        assert!(
            err.contains("sealed candidate repair feedback changed"),
            "{out}{err}"
        );
        assert_eq!(
            std::fs::read(&plan_path).unwrap(),
            claim,
            "dead-owner recovery must preserve the approved claim"
        );
        assert_eq!(rows(&log), calls);
        assert!(!f.repo.join(".oms/landings.jsonl").exists());

        std::fs::write(&run_receipt, &driving).unwrap();
        std::fs::write(&feedback, &sealed).unwrap();
        let (code, out, err) = run();
        assert_eq!(code, 3, "{out}{err}");
        assert!(err.contains("second blocking"), "{out}{err}");
        let replayed = rows(&log);
        assert_eq!(replayed.len(), calls.len() + 2);
        assert_eq!(replayed[calls.len()]["role"], "worker");
        assert_eq!(replayed[calls.len()]["prior"], "bad");
        let progress = rows(&progress);
        assert_eq!(
            progress
                .iter()
                .filter(|r| r["kind"] == "autopilot-candidate-repair-reserved")
                .count(),
            1
        );
        assert!(
            progress
                .iter()
                .any(|r| r["kind"] == "autopilot-worker-call" && r["operation_id"] == repair_op)
        );
        assert_eq!(f.git(&["rev-parse", "HEAD"]), base);
        let mut removed_outcomes = Vec::new();
        if close_before_review {
            let progress_path = f.repo.join(".oms/plan/progress.jsonl");
            let current = rows(&progress_path);
            let second_review = current
                .iter()
                .find(|r| {
                    r["kind"] == "autopilot-candidate-review-reserved"
                        && r["binding"]["operation_id"] == repair_op
                })
                .unwrap()["operation_id"]
                .clone();
            let retained: Vec<_> = current
                .into_iter()
                .filter(|r| r["operation_id"] != second_review)
                .collect();
            write_native_rows(&progress_path, &retained);
            let index_path = f.repo.join(".oms/artifacts/index.jsonl");
            let all = rows(&index_path);
            removed_outcomes = all
                .iter()
                .filter(|r| r["operation_id"] == second_review)
                .cloned()
                .collect();
            let retained: Vec<_> = all
                .into_iter()
                .filter(|r| r["operation_id"] != second_review)
                .collect();
            write_native_rows(&index_path, &retained);
        }
        let lease = plan["tasks"]["t1"]["lease_id"].as_str().unwrap();
        let (code, out, err) = invoke(&[
            "agent-plan",
            "block",
            "--id",
            "t1",
            "--lease-id",
            lease,
            "--reason",
            "operator blocks the second failed candidate",
        ]);
        assert_eq!(code, 0, "{out}{err}");
        let closed = std::fs::read(&plan_path).unwrap();
        if close_before_review {
            let index_path = f.repo.join(".oms/artifacts/index.jsonl");
            let retained = rows(&index_path);
            let mut with_outcome = retained.clone();
            with_outcome.extend(removed_outcomes);
            write_native_rows(&index_path, &with_outcome);
            std::fs::write(&run_receipt, &driving).unwrap();
            let (code, out, err) = run();
            assert_eq!(code, 3, "{out}{err}");
            assert!(
                err.contains("indexed candidate review outcome lacks its exact owner reservation"),
                "{out}{err}"
            );
            assert_eq!(rows(&log), replayed);
            write_native_rows(&index_path, &retained);
        }
        let mut unproven = read(".oms/plan/tasks.json");
        unproven["tasks"]["t1"]
            .as_object_mut()
            .unwrap()
            .remove("history");
        std::fs::write(&plan_path, serde_json::to_vec(&unproven).unwrap()).unwrap();
        std::fs::write(&run_receipt, &driving).unwrap();
        let (code, out, err) = run();
        assert_eq!(code, 3, "{out}{err}");
        assert!(err.contains("exact Plan closure"), "{out}{err}");
        assert_eq!(rows(&log), replayed);

        std::fs::write(&plan_path, closed).unwrap();
        std::fs::write(&run_receipt, &driving).unwrap();
        let (code, out, err) = run();
        assert_eq!(code, 3, "{out}{err}");
        let after = read(".oms/plan/tasks.json");
        assert_eq!(after["tasks"]["t1"]["state"], "blocked");
        assert_eq!(after["tasks"]["t2"]["state"], "done", "{out}{err}");
        let continued = rows(&log);
        assert_eq!(
            continued[replayed.len()..]
                .iter()
                .map(|r| r["role"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["worker", "review"]
        );
    }
}

fn write_native_rows(path: &std::path::Path, rows: &[serde_json::Value]) {
    use std::io::Write;
    let mut file = std::fs::File::create(path).unwrap();
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
}

fn remove_candidate_test_calls(f: &Landing, operations: &[&serde_json::Value]) {
    use oms_command_telemetry::store::{dispatch, usage};
    let registry = f.repo.join(dispatch::REGISTRY);
    let mut calls: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&registry).unwrap()).unwrap();
    calls["physical"]["calls"]
        .as_object_mut()
        .unwrap()
        .retain(|_, call| !operations.contains(&&call["request"]["identity"]["operation_id"]));
    std::fs::write(&registry, serde_json::to_vec(&calls).unwrap()).unwrap();
    let usage_path = f.repo.join(usage::RECEIPTS);
    let retained: Vec<_> = std::fs::read_to_string(&usage_path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|row| !operations.contains(&&row["operation_id"]))
        .collect();
    write_native_rows(&usage_path, &retained);
}

#[test]
fn native_autopilot_advances_a_verified_milestone_before_global_acceptance() {
    use std::os::unix::fs::PermissionsExt;
    let f = Landing::new();
    f.configure_commit_identity();
    f.provider_config();
    std::fs::create_dir(f.repo.join("tests")).unwrap();
    std::fs::write(f.repo.join("b.txt"), "b\n").unwrap();
    std::fs::write(f.repo.join("c.txt"), "c\n").unwrap();
    for (name, body) in [
        ("first-a.sh", "test \"$(cat a.txt)\" = good\n"),
        ("first-c.sh", "test \"$(cat c.txt)\" = good\n"),
        (
            "first.sh",
            "set -eu\nbash tests/first-a.sh\nbash tests/first-c.sh\n",
        ),
        ("second.sh", "test \"$(cat b.txt)\" = good\n"),
        (
            "check.sh",
            "set -eu\nbash tests/first.sh\nbash tests/second.sh\nif [ -n \"${ACCEPTANCE_CALL_LOG:-}\" ]; then printf 'pass\\n' >> \"$ACCEPTANCE_CALL_LOG\" || true; fi\n",
        ),
    ] {
        std::fs::write(f.repo.join("tests").join(name), body).unwrap();
    }
    std::fs::write(f.repo.join("PROJECT.md"),"# Project\n## Status\n- State: confirmed\n## Project\n- Goal: complete two independently verified milestones\n## Verification\n- Required checks: `bash tests/check.sh`\n- Required check files: tests/check.sh, tests/first.sh, tests/first-a.sh, tests/first-c.sh, tests/second.sh\n- Acceptance reuse: same-run\n## Scope\n- Scope defaults: a.txt, b.txt, c.txt\n## Acceptance\n- [id:C1] Both first milestone outputs are good\n- [id:C2] The second output is good\n## Roadmap\n- [ ] first: first outputs (C1)\n- [ ] second: second output (C2)\n").unwrap();
    f.git(&["add", "PROJECT.md", "tests", "b.txt", "c.txt"]);
    f.git(&["commit", "-qm", "two milestone contract"]);
    let python = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|p| p.join("python3"))
        .find(|p| p.is_file())
        .unwrap();
    let script = format!(
        "#!{}\n{}",
        python.display(),
        r#"import json, os, pathlib, re, sys, time
prompt=sys.stdin.read()
if pathlib.Path(sys.argv[0]).name=='codex':
    role='review'
    print(json.dumps({'type':'item.completed','item':{'type':'agent_message','text':'GATE: pass'}}))
    print(json.dumps({'type':'turn.completed','usage':{'input_tokens':1,'output_tokens':1}}))
elif 'Decompose remaining work into at most' in prompt:
    role='planner'
    prefix=json.loads(re.search(r'Ids start with ("[^"]*")\.',prompt).group(1))
    first=prefix=='m1-'
    assert first or prefix=='m2-', prefix
    targets=[('a.txt','first-a.sh'),('c.txt','first-c.sh')] if first else [('b.txt','second.sh')]
    answer=json.dumps({'tasks':[{'id':prefix+'t'+str(index+1),'title':'implement the frozen milestone','brief':'Implement frozen target '+target+'.','allowed':[target],'verify':'bash tests/'+check,'depends':[],'covers':['C1' if first else 'C2']} for index,(target,check) in enumerate(targets)]})
    print(json.dumps({'type':'result','subtype':'success','is_error':False,'result':answer}))
else:
    role='worker'
    target=re.search(r'Implement frozen target ([a-z]+\.txt)\.',prompt).group(1)
    if target in ('a.txt','c.txt'):
        marker=pathlib.Path(os.environ['ADAPTIVE_LOG']+'.'+target+'.started')
        marker.write_text('started\n')
        peer=pathlib.Path(os.environ['ADAPTIVE_LOG']+'.'+('c.txt' if target=='a.txt' else 'a.txt')+'.started')
        deadline=time.monotonic()+10
        while not peer.exists() and time.monotonic()<deadline: time.sleep(.02)
        assert peer.exists(), 'both native workers must start before either can finish'
    path=pathlib.Path(target)
    path.write_text('good\n')
    print(json.dumps({'type':'result','subtype':'success','is_error':False,'result':'implemented the assigned milestone'}))
with pathlib.Path(os.environ['ADAPTIVE_LOG']).open('a') as out: out.write(json.dumps({'role':role,'prompt':prompt})+'\n')
"#
    );
    for name in ["claude", "codex"] {
        let path = f.tools.join(name);
        std::fs::write(&path, &script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let log = f.f.0.join("milestone-provider-calls.jsonl");
    let acceptance_log = f.f.0.join("milestone-acceptance-calls.log");
    let invoke = |args: &[&str]| {
        f.oms_env(
            args,
            &[
                ("ADAPTIVE_LOG", log.to_str().unwrap()),
                ("ACCEPTANCE_CALL_LOG", acceptance_log.to_str().unwrap()),
            ],
        )
    };
    let successful_acceptance_calls = || {
        std::fs::read_to_string(&acceptance_log)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let receipt = || {
        serde_json::from_slice::<serde_json::Value>(
            &std::fs::read(f.repo.join(".oms/plan/autopilot-run.json")).unwrap(),
        )
        .unwrap()
    };
    let calls = |role: &str| {
        std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .filter(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["role"] == role)
            .count()
    };
    let run = |row: &serde_json::Value| {
        invoke(&[
            "autopilot",
            "run",
            "--proposal",
            row["proposal"]["path"].as_str().unwrap(),
            "--expected-proposal-sha256",
            row["proposal"]["sha256"].as_str().unwrap(),
        ])
    };
    let (code, out, err) = invoke(&[
        "autopilot",
        "propose",
        "--planner",
        "claude",
        "--planner-model",
        "fixture",
        "--worker",
        "claude",
        "--worker-model",
        "fixture",
        "--reviewer",
        "codex",
        "--reviewer-model",
        "fixture",
        "--review-mode",
        "gate",
        "--allowed",
        "a.txt,b.txt,c.txt",
        "--base",
        "main",
        "--max-cycles",
        "4",
        "--max-writers",
        "2",
        "--initial-tasks",
        "2",
        "--replan-tasks",
        "1",
        "--provider-timeout",
        "30s",
        "--milestones",
        "first,second",
    ]);
    assert_eq!(code, 4, "{out}{err}");
    let first = receipt();
    assert_eq!(first["contract"]["max_writers"], 2);
    let (code, out, err) = run(&first);
    assert_eq!(
        code, 4,
        "the verified first milestone should produce the next reviewed proposal: {out}{err}"
    );
    assert_eq!(calls("worker"), 2);
    assert!(
        out.contains("parallel started=2 failed=0 writers=2"),
        "{out}{err}"
    );
    assert_eq!(
        std::fs::read_to_string(f.repo.join("a.txt")).unwrap(),
        "good\n"
    );
    assert_eq!(
        std::fs::read_to_string(f.repo.join("c.txt")).unwrap(),
        "good\n"
    );
    assert_eq!(
        calls("review"),
        1,
        "the first subset requires fresh native review evidence"
    );
    assert_eq!(
        f.oms(&["agent-plan", "accept"]).0,
        3,
        "global acceptance must still fail after only the first milestone"
    );
    let second = receipt();
    assert_eq!(second["owner_id"], first["owner_id"]);
    assert_eq!(
        second["contract"], first["contract"],
        "milestone continuation preserves the lifetime budget"
    );
    assert_eq!(second["stage"], "proposal-review");
    assert_eq!(second["adaptive"]["milestone_index"], 1);
    assert_eq!(second["adaptive"]["completed_milestones"][0]["id"], "first");
    let proposal: serde_json::Value = serde_json::from_slice(
        &std::fs::read(second["proposal"]["path"].as_str().unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(proposal["tasks"][0]["id"], "m2-t1");
    let (code, _, _) = run(&first);
    assert_eq!(
        code, 2,
        "the previous Parent approval cannot approve the next proposal"
    );
    assert_eq!(calls("worker"), 2);
    assert_eq!(successful_acceptance_calls(), 0);
    let (code, out, err) = run(&second);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(calls("worker"), 3);
    assert_eq!(
        calls("review"),
        2,
        "final whole-goal review is fresh after the second task"
    );
    assert_eq!(
        successful_acceptance_calls(),
        3,
        "only the immediate post-drive check reuses: goal-drive, review verifier and post-review each execute fresh: {out}{err}"
    );
    assert_eq!(out.matches("plan-accept: reused pass ").count(), 1);
    let progress = std::fs::read_to_string(f.repo.join(".oms/plan/progress.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    let terminal_index = progress
        .iter()
        .rposition(|row| row["kind"] == "terminal" && row["reason"] == "acceptance-pass")
        .unwrap();
    let terminal = &progress[terminal_index];
    let source = progress[..terminal_index]
        .iter()
        .rev()
        .find(|row| row["kind"] == "acceptance")
        .unwrap();
    assert_eq!(source["status"], "pass");
    assert_eq!(source["run_id"], terminal["run_id"]);
    assert_eq!(source["cycle"], terminal["cycle"]);
    assert_eq!(
        progress[terminal_index + 1..]
            .iter()
            .filter(|row| row["kind"] == "acceptance")
            .count(),
        1,
        "reuse creates no new acceptance; only the fresh post-review pass appends"
    );
    assert_eq!(receipt()["stage"], "done");
    assert_eq!(
        receipt()["adaptive"]["completed_milestones"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let (code, out, err) = invoke(&[
        "agent-plan",
        "accept",
        "--reuse-pass",
        terminal["run_id"].as_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!out.contains("reused pass"), "{out}{err}");
    assert_eq!(
        successful_acceptance_calls(),
        4,
        "the legacy public selector cannot recreate live post-drive authority"
    );
    let (code, _, _) = run(&second);
    assert_eq!(code, 0);
    assert_eq!(
        calls("worker"),
        3,
        "replay cannot dispatch a completed milestone"
    );
    assert_eq!(successful_acceptance_calls(), 4);
}

#[test]
fn native_delegate_context_manifest_reaches_the_physical_provider_boundary() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Landing::new();
    fixture.provider_config();
    std::fs::write(
        fixture.repo.join("PROJECT.md"),
        "# Project\nnative snapshot contract\n",
    )
    .unwrap();
    std::fs::write(fixture.repo.join("target.rs"), "fn target() {}\n").unwrap();
    fixture.git(&["add", "PROJECT.md", "target.rs"]);
    fixture.git(&["commit", "-qm", "context snapshot"]);
    std::fs::write(fixture.repo.join("PROJECT.md"), "dirty parent contract\n").unwrap();
    std::fs::write(
        fixture.repo.join("pack.json"),
        format!(
            "{{\"pack_digest\":\"{}\",\"files\":[\"target.rs\"]}}",
            "a".repeat(64)
        ),
    )
    .unwrap();
    let provider = fixture.tools.join("claude");
    std::fs::write(&provider, "#!/bin/sh\ncat > \"$CONTEXT_CAPTURE\"\nprintf 'changed\\n' >> a.txt\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n").unwrap();
    std::fs::set_permissions(provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    let capture = fixture.f.0.join("captured-prompt.txt");
    let (code, out, err) = fixture.oms_env(
        &[
            "peer-delegate",
            "--repo",
            fixture.repo.to_str().unwrap(),
            "--to",
            "claude",
            "--model",
            "fixture",
            "--no-task",
            "--no-memory",
            "--no-ml-context",
            "--context-manifest",
            "--context-pack",
            "pack.json",
            "--scope",
            "a.txt",
            "--verify",
            "true",
            "Change a.txt",
        ],
        &[("CONTEXT_CAPTURE", capture.to_str().unwrap())],
    );
    assert_eq!(code, 0, "{out}{err}");
    let prompt = std::fs::read(capture).unwrap();
    let directory = fixture.repo.join(".oms/runtime/context");
    let manifest_path = std::fs::read_dir(&directory)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|s| s == "json"))
        .unwrap();
    let raw = std::fs::read(&manifest_path).unwrap();
    let bundle = std::fs::read(manifest_path.with_extension("txt")).unwrap();
    assert!(prompt.windows(bundle.len()).any(|bytes| bytes == bundle));
    assert!(
        std::str::from_utf8(&bundle)
            .unwrap()
            .contains("native snapshot contract")
    );
    assert!(
        !std::str::from_utf8(&bundle)
            .unwrap()
            .contains("dirty parent contract")
    );
    let recorded = std::fs::read_dir(directory.join("calls"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let row: serde_json::Value = serde_json::from_slice(&std::fs::read(recorded).unwrap()).unwrap();
    assert_eq!(
        row["attribution"]["request_sha256"],
        format!("{:x}", Sha256::digest(&prompt))
    );
    assert_eq!(
        row["attribution"]["context_manifest_sha256"],
        format!("{:x}", Sha256::digest(&raw))
    );
    assert_eq!(row["dispatch"], "executor-returned");
    assert!(row["provider_delivery"].is_null());
}

// Observe the live process boundary in the synthetic provider. Production
// never uses this fixture's process observations as settlement authority.
#[cfg(target_os = "linux")]
#[test]
fn native_panel_dispatch_requires_exact_staged_provider_cleanup() {
    for case in ["native", "script", "replaced-reservation", "interrupted"] {
        staged_panel_dispatch(case);
    }
}

#[cfg(target_os = "linux")]
fn staged_panel_dispatch(case: &str) {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Landing::new();
    fixture.provider_config();
    let roles = fixture.f.0.join("roles");
    std::fs::create_dir(&roles).unwrap();
    std::fs::write(
        roles.join("implementation-worker.md"),
        b"# Implementation worker\nFollow the declared scope.\n",
    )
    .unwrap();
    let provider = fixture.tools.join("claude");
    if case == "script" {
        std::fs::write(
            &provider,
            r#"#!/bin/sh
set -eCu
sample() {
        IFS= read -r stat < "/proc/$1/stat"
        set -- ${stat##*) }
        printf '%s %s' "$2" "${20}"
}
set -- $(sample "$$")
stage=$1
birth=$2
set -- $(sample "$stage")
controller=$1
test "$stage" != "$$" && test "$controller" != "$$" && test "$controller" != "$stage"
test "/proc/$stage/exe" -ef "$CUSTODY_STAGE"
test "/proc/$controller/exe" -ef "$CUSTODY_STAGE"
printf '%s %s %s %s %s\n' "$$" "$birth" "$stage" "$2" "$controller" > "$CUSTODY_PROBE"
cat >/dev/null
printf 'changed\n' >> a.txt
printf '{"type":"result","subtype":"success","is_error":false,"result":"done"}\n'
"#,
        )
        .unwrap();
        std::fs::set_permissions(provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    } else {
        let source = fixture.f.0.join("fixture-provider.rs");
        std::fs::write(&source, r##"
use std::{env, fs, io::{self, Read, Write}, os::unix::fs::OpenOptionsExt, path::PathBuf};
fn sample(pid: u32) -> (u32, String) {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<_> = stat.rsplit_once(") ").unwrap().1.split_whitespace().collect();
    (fields[1].parse().unwrap(), fields[19].into())
}
fn main() -> io::Result<()> {
    assert!(!env::args_os().any(|v| v == "--panel-custody" || v == "--verified-oms"));
    assert!(!fs::read_dir("/proc/self/fd")?.flatten().any(|fd| {
        fs::read_link(fd.path()).ok().is_some_and(|path| path.to_string_lossy().starts_with("socket:"))
    }));
    let pid = std::process::id();
    let (stage, birth) = sample(pid);
    let (controller, stage_birth) = sample(stage);
    let mut marker = fs::OpenOptions::new().write(true).create_new(true).open(env::var_os("CUSTODY_PROBE").unwrap())?;
    writeln!(marker, "{pid} {birth} {stage} {stage_birth} {controller}")?;
    io::stdin().read_to_end(&mut Vec::new())?;
    let case = env::var("CUSTODY_CASE").unwrap();
    if case == "interrupted" {
        assert!(std::process::Command::new("/bin/sh")
            .args(["-c", r#"kill -INT "$1""#, "sh", &stage.to_string()])
            .status()?.success());
        loop { std::thread::park(); }
    }
    if case == "replaced-reservation" {
        let dir = PathBuf::from(env::var_os("OMS_PANEL_REPO").unwrap()).join(".oms/artifacts/panel-dispatch");
        let member = env::var("OMS_ROOM_PARTICIPANT").unwrap();
        let launch = dir.join(format!("{member}-launch.json"));
        let replacement = launch.with_extension("replacement");
        let mut new = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&replacement)?;
        new.write_all(&fs::read(&launch)?)?;
        fs::rename(replacement, launch)?;
    }
    writeln!(fs::OpenOptions::new().append(true).open("a.txt")?, "changed")?;
    println!(r#"{{"type":"result","subtype":"success","is_error":false,"result":"done"}}"#);
    Ok(())
}
"##).unwrap();
        let compiler = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let build = Command::new(compiler)
            .args(["--edition", "2024"])
            .arg(source)
            .arg("-o")
            .arg(&provider)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
    }
    let room_report: serde_json::Value =
        serde_json::from_str(&fixture.ok(&["room", "new", "--topic", "Custody fixture", "--json"]))
            .unwrap();
    let room = room_report["id"].as_str().unwrap();
    let main = fixture.ok(&[
        "agent-events",
        "start",
        "--provider",
        "codex",
        "--tool",
        "panel-main",
        "--ref",
        "panel_role=main",
        "--ref",
        &format!("panel_room_id={room}"),
        "--then",
        "starting",
        "--then",
        "working",
    ]);
    let main = main.trim();
    fixture.ok(&[
        "room",
        "join",
        "--id",
        room,
        "--participant",
        main,
        "--provider",
        "codex",
        "--role",
        "main",
        "--json",
    ]);
    std::fs::write(fixture.repo.join("brief.md"), b"Append a line to a.txt.\n").unwrap();
    let marker = fixture.f.0.join("provider-custody");
    let binary = fixture.f.binary();
    let (code, out, err) = fixture.oms_env(
        &[
            "panel",
            "--dispatch",
            "worker",
            "--access",
            "write",
            "--purpose",
            "implement",
            "--owner",
            "codex",
            "--room",
            room,
            "--main",
            main,
            "--to",
            "claude",
            "--task-id",
            "custody-fixture",
            "--brief-file",
            "brief.md",
            "--scope",
            "a.txt",
            "--verify",
            "true",
            "--json",
        ],
        &[
            ("CUSTODY_PROBE", marker.to_str().unwrap()),
            ("CUSTODY_STAGE", binary.to_str().unwrap()),
            ("CUSTODY_CASE", case),
        ],
    );
    assert_eq!(code, 0, "{out}{err}");
    let ack: serde_json::Value = serde_json::from_str(&out).unwrap();
    let member = ack["member"].as_str().unwrap();
    let public = fixture
        .repo
        .join(format!(".oms/artifacts/panel-{member}.json"));
    let private = fixture
        .f
        .0
        .join("home/.local/state/oh-my-setting/panel-control")
        .join(oms_panel_core::digest(
            fixture.repo.as_os_str().as_encoded_bytes(),
        ))
        .join("dispatch")
        .join(member);
    if case == "interrupted" {
        assert_ne!(ack["exit"], 0, "{ack}");
        assert!(marker.is_file());
        assert!(!public.exists());
        assert!(!private.join(format!("{member}-supervisor.json")).exists());
        return;
    }
    assert_eq!(ack["exit"], 0, "{ack}");
    assert_eq!(ack["cleanup_complete"], true);
    assert_eq!(ack["output_complete"], true);
    assert_eq!(ack["state"], "awaiting");
    let observed = std::fs::read_to_string(marker).unwrap();
    let [
        provider_pid,
        provider_birth,
        stage_pid,
        stage_birth,
        controller_pid,
    ]: [u64; 5] = observed
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert!(provider_birth > 0 && stage_birth > 0);
    assert_ne!(provider_pid, stage_pid);
    assert_ne!(provider_pid, controller_pid);
    assert_ne!(stage_pid, controller_pid);

    std::fs::write(
        fixture.repo.join("summary.md"),
        b"Completed the custody fixture.\n",
    )
    .unwrap();
    let event_path = oms_command_operations::event_path(&fixture.repo);
    let before = std::fs::read(&event_path).unwrap();
    let (code, out, err) = fixture.oms(&[
        "panel",
        "--finalize",
        "--owner",
        "codex",
        "--room",
        room,
        "--task-id",
        "custody-fixture",
        "--summary-file",
        "summary.md",
        "--outcome",
        "completed",
    ]);
    if case == "native" {
        assert_eq!(code, 0, "{out}{err}");
        let result: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(result["settlement"]["applied"].as_array().unwrap().len(), 1);
        assert_ne!(std::fs::read(event_path).unwrap(), before);
        let read = |suffix| -> serde_json::Value {
            serde_json::from_slice(
                &std::fs::read(private.join(format!("{member}-{suffix}.json"))).unwrap(),
            )
            .unwrap()
        };
        let process = read("process");
        let receipt = read("supervisor");
        assert_eq!(process["record"]["pid"], provider_pid);
        assert_eq!(process["record"]["group"], provider_pid);
        assert_eq!(process["supervisor"]["pid"], stage_pid);
        assert_eq!(process["writer"]["pid"], controller_pid);
        assert!(
            process["record"]["identity"]
                .as_str()
                .unwrap()
                .ends_with(&format!(":{provider_birth}"))
        );
        assert!(
            process["supervisor"]["identity"]
                .as_str()
                .unwrap()
                .ends_with(&format!(":{stage_birth}"))
        );
        assert_eq!(receipt["record"]["pid"], provider_pid);
        assert_eq!(receipt["record"]["all_reaped"], true);
        assert_eq!(receipt["record"]["exit"], 0);
        assert!(public.is_file());
    } else {
        assert_eq!(code, 2, "{out}{err}");
        assert!(out.is_empty());
        assert!(err.contains("missing verified whole-tree cleanup"), "{err}");
        assert_eq!(std::fs::read(event_path).unwrap(), before);
        assert!(!fixture.repo.join(".oms/artifacts/panel-results").exists());
        assert!(!public.exists());
        assert!(!private.join(format!("{member}-supervisor.json")).exists());
    }
}

/// A dispatch root plus an isolated host: private HOME, TMPDIR, delegate
/// worktree root and Git identity, a PATH without `gh` or Python, and a
/// committed work repository whose `.oms/` is ignored.
struct Landing {
    f: Fixture,
    tools: PathBuf,
    repo: PathBuf,
}
impl Landing {
    fn new() -> Self {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        for dir in ["home", "tmp", "wtroot", "tools", "repo"] {
            std::fs::create_dir(f.0.join(dir)).unwrap();
        }
        let tools = f.0.join("tools");
        let paths = std::env::var_os("PATH").unwrap();
        for name in [
            "bash", "sh", "git", "env", "cat", "true", "uname", "dirname", "readlink",
        ] {
            let found = std::env::split_paths(&paths)
                .map(|p| p.join(name))
                .find(|p| p.is_file())
                .unwrap();
            symlink(std::fs::canonicalize(found).unwrap(), tools.join(name)).unwrap();
        }
        std::fs::write(
            f.0.join("gitconfig"),
            "[user]\n\tname = t\n\temail = t@example.invalid\n[init]\n\tdefaultBranch = main\n",
        )
        .unwrap();
        std::fs::write(f.0.join("VERSION"), "1.2.3\n").unwrap();
        let landing = Self {
            repo: f.0.join("repo"),
            tools,
            f,
        };
        landing.git(&["init", "-q"]);
        // Native Plan proofs deliberately ignore global Git configuration.
        landing.git(&["config", "--local", "user.name", "t"]);
        landing.git(&["config", "--local", "user.email", "t@example.invalid"]);
        std::fs::write(landing.repo.join("a.txt"), "a\n").unwrap();
        std::fs::write(landing.repo.join(".git/info/exclude"), ".oms/\n").unwrap();
        landing.git(&["add", "a.txt"]);
        landing.git(&["commit", "-qm", "init"]);
        landing
    }
    fn configure_commit_identity(&self) {
        // The native publication command deliberately clears global Git config.
        self.git(&["config", "--local", "user.name", "t"]);
        self.git(&["config", "--local", "user.email", "t@example.invalid"]);
    }
    fn provider_config(&self) {
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        std::fs::create_dir(self.f.0.join("config")).unwrap();
        for entry in std::fs::read_dir(source.join("config")).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                std::fs::copy(
                    &path,
                    self.f.0.join("config").join(path.file_name().unwrap()),
                )
                .unwrap();
            }
        }
    }
    /// Fake GitHub transport for native draft publication: `origin` names a
    /// GitHub URL whose Git traffic reaches a local bare clone, and `gh`
    /// (`OMS_GH_BIN`) logs argv and answers from one created-PR state file.
    /// The Git wrapper logs transport and remote calls to `git-remote.log`,
    /// refuses foreign push destinations and remote URLs into `git-refused.log` and allows only the
    /// file transport; `gh` refuses any other repository or call into
    /// `<log>.refused`.
    fn publication_transport(
        &self,
        python: &std::path::Path,
        gh: &std::path::Path,
        log: &std::path::Path,
    ) {
        use std::os::unix::fs::PermissionsExt;
        let url = "https://github.com/example/project.git";
        let bare = self.f.0.join("remote.git");
        self.git(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
        self.git(&["remote", "add", "origin", url]);
        let git = self.tools.join("git");
        let real = std::fs::canonicalize(&git).unwrap();
        std::fs::remove_file(&git).unwrap();
        let wrapper = r#"#!@BASH@
export GIT_ALLOW_PROTOCOL=file
args=() verb= skip=0
for a in "$@"; do
    if [ "$skip" = 1 ]; then skip=0; continue; fi
    if [ -z "$verb" ]; then
        case "$a" in
            -c|-C|--git-dir|--work-tree|--namespace) skip=1 ;;
            -*) ;;
            *) verb=$a ;;
        esac
    fi
done
case "$verb" in push|fetch|remote|ls-remote) (IFS=$'\t'; printf '%s\n' "$*" >> '@LOG@') ;; esac
if [ "$verb" = push ]; then
    found=0 destination=
    for a in "$@"; do
        if [ "$found" = 0 ]; then [ "$a" = push ] && found=1; continue; fi
        case "$a" in
            --) continue ;;
            --force-with-lease=*|--porcelain|--set-upstream|-u|--quiet|-q|--verbose|-v|--no-verify|--no-signed|--no-follow-tags|--recurse-submodules=no) continue ;;
            -*) printf '%s\n' "$a" >> '@REFUSED@'; exit 97 ;;
            *) destination=$a; break ;;
        esac
    done
    if [ "$destination" != '@URL@' ]; then
        printf '%s\n' "$destination" >> '@REFUSED@'
        exit 97
    fi
fi
for a in "$@"; do
    if [ "$a" = '@URL@' ]; then
        args+=('@BARE@')
    elif [[ $a == *://* || $a =~ ^[A-Za-z0-9._-]+@[A-Za-z0-9._-]+: ]]; then
        printf '%s\n' "$a" >> '@REFUSED@'
        exit 97
    else
        args+=("$a")
    fi
done
exec '@REAL@' "${args[@]}"
"#
        .replace(
            "@BASH@",
            &std::fs::canonicalize(self.tools.join("bash"))
                .unwrap()
                .display()
                .to_string(),
        )
        .replace("@URL@", url)
        .replace("@BARE@", &bare.display().to_string())
        .replace(
            "@REFUSED@",
            &self.f.0.join("git-refused.log").display().to_string(),
        )
        .replace(
            "@LOG@",
            &self.f.0.join("git-remote.log").display().to_string(),
        )
        .replace("@REAL@", &real.display().to_string());
        std::fs::write(&git, wrapper).unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let script = format!(
            "#!{}\n{}",
            python.display(),
            r#"import json, pathlib, subprocess, sys
args=sys.argv[1:]
with open(@LOG@,'a') as out: out.write(' '.join(args)+'\n')
pr=pathlib.Path(@LOG@+'.pr')
REPO='github.com/example/project'
def refuse(why):
    with open(@LOG@+'.refused','a') as out: out.write(json.dumps({'why':why,'args':args})+'\n')
    sys.exit(57)
def value(name):
    if name=='--repo' and repos: return repos[0]
    if args.count(name)!=1 or args.index(name)+1>=len(args): refuse('need exactly one '+name)
    return args[args.index(name)+1]
repos=[]
for i, arg in enumerate(args):
    if arg in ('--repo','-R'):
        if i+1>=len(args): refuse('foreign repository')
        repos.append(args[i+1])
    elif arg.startswith('--repo='):
        repos.append(arg.split('=',1)[1])
    elif arg.startswith('-R') and arg!='-R':
        repos.append(arg[2:])
if any(repo!=REPO for repo in repos): refuse('foreign repository')
def tip(ref):
    found=subprocess.run([@GIT@,'--git-dir',@BARE@,'rev-parse','--verify','--quiet',ref],capture_output=True,text=True)
    if found.returncode: refuse('missing remote ref '+ref)
    return found.stdout.strip()
verb=' '.join(args[:2])
if verb=='repo view' and args[2:4]==[REPO,'--json']:
    print(json.dumps({'nameWithOwner':'example/project','viewerPermission':'WRITE'}))
elif args==['api','--method','GET','-H','Accept: application/vnd.github+json','user']:
    print(json.dumps({'login':'fixture'}))
elif verb=='pr list' and value('--repo')==REPO:
    print('['+pr.read_text()+']' if pr.exists() else '[]')
elif verb=='pr create' and value('--repo')==REPO and '--draft' in args and value('--base')=='main' and not pr.exists():
    head,base=value('--head'),value('--base')
    pr.write_text(json.dumps({'number':1,'url':'https://github.com/example/project/pull/1','state':'OPEN','isDraft':True,'isCrossRepository':False,'headRefName':head,'headRefOid':tip('refs/heads/'+head),'baseRefName':base,'baseRefOid':tip('refs/heads/'+base),'title':value('--title'),'body':pathlib.Path(value('--body-file')).read_text(),'author':{'login':'fixture'}}))
    print('https://github.com/example/project/pull/1')
else:
    refuse('unexpected call')
"#
            .replace("@LOG@", &format!("{:?}", log.display().to_string()))
            .replace("@GIT@", &format!("{:?}", real.display().to_string()))
            .replace("@BARE@", &format!("{:?}", bare.display().to_string()))
        );
        std::fs::write(gh, script).unwrap();
        std::fs::set_permissions(gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn env(&self, command: &mut Command) {
        command
            .env_clear()
            .env("PATH", &self.tools)
            .env("HOME", self.f.0.join("home"))
            .env("TMPDIR", self.f.0.join("tmp"))
            .env("XDG_RUNTIME_DIR", self.f.runtime_dir())
            .env("OMS_LOCK_DIR", self.f.0.join("locks"))
            .env("OMS_DELEGATE_WORKTREE_ROOT", self.f.0.join("wtroot"))
            .env("GIT_CONFIG_GLOBAL", self.f.0.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("OMS_HARNESS_CHILD", "0")
            .env("OMS_HARNESS_DELEGATE_DEPTH", "0");
    }
    fn git_in(&self, dir: &std::path::Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        self.env(&mut command);
        command.env("PATH", std::env::var_os("PATH").unwrap());
        let out = command.arg("-C").arg(dir).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }
    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.repo, args)
    }
    /// One bounded `oms` call; never answers with an unavailable service.
    fn oms_env(&self, args: &[&str], extra: &[(&str, &str)]) -> (i32, String, String) {
        use std::io::Read;
        let mut command = Command::new(self.f.binary());
        self.env(&mut command);
        command
            .arg("--oms-dispatch")
            .arg(&self.f.0)
            .args(["1111111111111111111111111111111111111111", "--"])
            .args(args)
            .envs(extra.iter().copied())
            .current_dir(&self.repo)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = command.spawn().unwrap();
        let mut pipes = [
            child.stdout.take().map(|mut p| {
                std::thread::spawn(move || {
                    let mut raw = Vec::new();
                    p.read_to_end(&mut raw).map(|_| raw)
                })
            }),
            child.stderr.take().map(|mut p| {
                std::thread::spawn(move || {
                    let mut raw = Vec::new();
                    p.read_to_end(&mut raw).map(|_| raw)
                })
            }),
        ];
        let bound = std::env::var("OMS_TEST_CALL_TIMEOUT")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(120);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(bound);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("oms {args:?} exceeded OMS_TEST_CALL_TIMEOUT");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let mut text = pipes.iter_mut().map(|p| {
            String::from_utf8_lossy(&p.take().unwrap().join().unwrap().unwrap()).into_owned()
        });
        let (out, err) = (text.next().unwrap(), text.next().unwrap());
        assert!(
            !out.contains(UNAVAILABLE) && !err.contains(UNAVAILABLE),
            "oms {args:?}: {out}{err}"
        );
        (status.code().unwrap_or(-1), out, err)
    }
    fn oms(&self, args: &[&str]) -> (i32, String, String) {
        self.oms_env(args, &[])
    }
    fn ok(&self, args: &[&str]) -> String {
        let (code, out, err) = self.oms(args);
        assert_eq!(code, 0, "oms {args:?}: {out}{err}");
        out
    }
    /// `.oms/p/p.patch` appends `line` to a.txt; the tree is left clean.
    fn patch(&self, line: &str) {
        std::fs::create_dir_all(self.repo.join(".oms/p")).unwrap();
        let old = std::fs::read_to_string(self.repo.join("a.txt")).unwrap();
        std::fs::write(self.repo.join("a.txt"), format!("{old}{line}\n")).unwrap();
        let diff = self.git(&["diff"]);
        std::fs::write(self.repo.join(".oms/p/p.patch"), diff + "\n").unwrap();
        self.git(&["checkout", "-q", "a.txt"]);
    }
    fn events(&self) -> Vec<String> {
        std::fs::read_to_string(self.repo.join(".oms/landings.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|l| {
                serde_json::from_str::<serde_json::Value>(l).unwrap()["event"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .filter(|e| ["intent", "complete", "abandoned"].contains(&e.as_str()))
            .collect()
    }
    fn approval(&self, id: &str) -> serde_json::Value {
        serde_json::from_str(&self.ok(&["approval-inbox", "show", "--approval", id, "--json"]))
            .unwrap()
    }
    /// A fresh approved patch-land grant: (id, grant).
    fn approved(&self) -> (String, String) {
        let requested: serde_json::Value = serde_json::from_str(&self.ok(&[
            "patch-land",
            "--patch",
            ".oms/p/p.patch",
            "--request-approval",
        ]))
        .unwrap();
        let id = requested["approval_id"].as_str().unwrap().to_owned();
        assert_eq!(requested["patch_sha"], self.approval(&id)["patch_sha"]);
        let grant = self.ok(&[
            "approval-inbox",
            "decide",
            "--approval",
            &id,
            "--decision",
            "approve",
            "--expected-version",
            "1",
            "--actor",
            "tester",
        ]);
        (id, grant.trim().to_owned())
    }
}

#[test]
fn public_inline_main_uses_native_resource_admission_and_keeps_unknown_custody() {
    use oms_command_telemetry::store::{dispatch, physical, resources, usage};
    use std::io::Read;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};
    const NAME: &str =
        "public_inline_main_uses_native_resource_admission_and_keeps_unknown_custody";
    if let Some(probe) = std::env::var_os("OMS_NATIVE_MAIN_PROBE") {
        let repo = PathBuf::from(std::env::var_os("OMS_STATE_REPO").unwrap());
        let call = std::env::var("OMS_PROVIDER_CALL_ID").unwrap();
        let owner = std::env::var("OMS_PANEL_MAIN_ATTEMPT").unwrap();
        let room = std::env::var("OMS_ROOM_ID").unwrap();
        let operation = std::env::var("OMS_OPERATION_ID").unwrap();
        assert_eq!(std::env::current_dir().unwrap(), repo);
        let stop = AtomicBool::new(false);
        let intents = physical::load(&repo, &stop).unwrap();
        assert_eq!(intents.len(), 1);
        let intent = &intents[0];
        assert_eq!(intent.phase, physical::Phase::Ready);
        assert_eq!(intent.identity.call_id, call);
        assert_eq!(intent.identity.operation_id, operation);
        assert_eq!(intent.identity.provider, "claude");
        assert_eq!(
            intent.identity.selected_model.as_deref(),
            Some("fixture-model")
        );
        let binding = intent.resource_binding.as_ref().unwrap();
        assert_eq!(binding.root_owner, owner);
        assert!(binding.team.is_none());
        let (events, _) = oms_command_operations::load_projection(&repo).unwrap();
        let created = events
            .iter()
            .find(|row| {
                row.get("attempt_id").text() == Some(owner.as_str())
                    && row.get("event_type").text() == Some("attempt.created")
            })
            .unwrap();
        assert_eq!(
            Some(binding.root_generation.as_str()),
            created.get("event_id").text()
        );
        assert_eq!(
            created.get("refs").get("panel_room_id").text().unwrap(),
            room
        );
        let receipts = usage::load(&repo).unwrap();
        assert_eq!(receipts.calls.len(), 1);
        assert_eq!(receipts.calls[0].receipt.phase, usage::Phase::Pending);
        assert_eq!(receipts.calls[0].receipt.identity, intent.identity);
        assert!(!repo.join(".oms/plan/tasks.json").exists());
        let lock = oms_lock::Lock::for_file(
            &repo.join(dispatch::REGISTRY),
            oms_lock::Settings::from_env().unwrap(),
        )
        .unwrap();
        lock.try_acquire().unwrap().check().unwrap();
        oms_command_operations::lock::FileLock::acquire_before(
            &oms_command_operations::event_path(&repo),
            &stop,
            Instant::now() + Duration::from_millis(100),
        )
        .unwrap()
        .check()
        .unwrap();
        assert!(
            oms_panel_core::Store::open(&repo)
                .unwrap()
                .transaction("panel-main-session", Duration::from_millis(20))
                .is_err(),
            "Main session lock must span its native child"
        );
        let marker = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(probe)
            .unwrap();
        serde_json::to_writer(
            marker,
            &serde_json::json!({"call":call,"owner":owner,"room":room}),
        )
        .unwrap();
        println!("native Main fixture");
        println!("{{\"usage\":{{\"total_tokens\":0}},\"total_cost_usd\":0}}");
        return;
    }
    let l = Landing::new();
    let paths = std::env::var_os("PATH").unwrap();
    for name in ["awk", "wc", "sort"] {
        let found = std::env::split_paths(&paths)
            .map(|p| p.join(name))
            .find(|p| p.is_file())
            .unwrap();
        symlink(std::fs::canonicalize(found).unwrap(), l.tools.join(name)).unwrap();
    }
    let (name, found) = ["sha256sum", "shasum", "openssl"]
        .into_iter()
        .find_map(|name| {
            std::env::split_paths(&paths)
                .map(|p| p.join(name))
                .find(|p| p.is_file())
                .map(|p| (name, p))
        })
        .unwrap();
    symlink(std::fs::canonicalize(found).unwrap(), l.tools.join(name)).unwrap();
    let executable = std::env::current_exe().unwrap();
    let executable = executable.to_str().unwrap().replace('\'', "'\\''");
    let provider = l.tools.join("claude");
    std::fs::write(
        &provider,
        format!("#!/bin/sh\nexec '{executable}' --exact {NAME} --nocapture\n"),
    )
    .unwrap();
    std::fs::set_permissions(provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    let public = |words: &[&str]| {
        let mut command = Command::new(l.tools.join("bash"));
        l.env(&mut command);
        command
            .arg(l.f.0.join("scripts/oms"))
            .args(words)
            .current_dir(&l.repo);
        command
    };
    let host = public(&["runtime", "resources", "host"]).output().unwrap();
    assert!(
        host.status.success(),
        "{}",
        String::from_utf8_lossy(&host.stderr)
    );
    let host: serde_json::Value = serde_json::from_slice(&host.stdout).unwrap();
    let policy = resources::Policy {
        domain: "native-main-fixture".into(),
        epoch: "one".into(),
        host_generation_sha256: host["host_generation_sha256"].as_str().unwrap().into(),
        max_teams: 1,
        max_invocations: 1,
        max_open_processes: 1,
        max_write_wip: 1,
        reviewer_headroom: 0,
    };
    std::fs::write(l.repo.join("policy.json"), policy.to_json().unwrap()).unwrap();
    let activate = public(&[
        "runtime",
        "resources",
        "activate",
        "--policy",
        "policy.json",
    ])
    .output()
    .unwrap();
    assert!(
        activate.status.success(),
        "{}",
        String::from_utf8_lossy(&activate.stderr)
    );
    assert!(!l.repo.join(".oms/plan/tasks.json").exists());
    let probe = l.f.0.join("main-proof.json");
    let launch = || {
        let flags = rustix::pty::OpenptFlags::RDWR | rustix::pty::OpenptFlags::NOCTTY;
        let master = rustix::pty::openpt(flags).unwrap();
        rustix::io::fcntl_setfd(&master, rustix::io::FdFlags::CLOEXEC).unwrap();
        rustix::pty::grantpt(&master).unwrap();
        rustix::pty::unlockpt(&master).unwrap();
        let name = rustix::pty::ptsname(&master, Vec::new()).unwrap();
        let slave = rustix::fs::open(
            name.as_c_str(),
            rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .unwrap();
        let slave = std::fs::File::from(slave);
        rustix::fs::fcntl_setfl(
            &master,
            rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NONBLOCK,
        )
        .unwrap();
        let mut master = std::fs::File::from(master);
        let mut command = public(&[
            "panel",
            "--launch",
            "claude",
            "--host",
            "inline",
            "--layout",
            "inline",
            "--model",
            "fixture-model",
        ]);
        command
            .env("OMS_NATIVE_MAIN_PROBE", &probe)
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        let mut child = command.spawn().unwrap();
        drop(command);
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut output = Vec::new();
        loop {
            let mut bytes = [0; 4096];
            match master.read(&mut bytes) {
                Ok(n) => output.extend_from_slice(&bytes[..n]),
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        || error.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {}
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("PTY read: {error}");
                }
            }
            if Instant::now() >= deadline || output.len() > 64 * 1024 {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "bounded Main fixture failed: {}",
                    String::from_utf8_lossy(&output)
                );
            }
            if let Some(status) = child.try_wait().unwrap() {
                // The child is reaped before any assertions can unwind.
                return (status, output);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let (status, output) = launch();
    assert!(status.success(), "{}", String::from_utf8_lossy(&output));
    let proof = std::fs::read(&probe).unwrap();
    let proof: serde_json::Value = serde_json::from_slice(&proof).unwrap();
    let stop = AtomicBool::new(false);
    let receipts = usage::load(&l.repo).unwrap();
    assert_eq!(receipts.calls.len(), 1);
    let receipt = &receipts.calls[0].receipt;
    assert_eq!(receipt.identity.call_id, proof["call"]);
    assert_eq!(receipt.phase, usage::Phase::Unknown);
    assert_eq!(receipt.cleanup_complete, None);
    assert_eq!(receipt.source_sha256, None);
    assert_eq!(receipt.cost, usage::Cost::Unknown);
    assert!(receipts.calls[0].tokens.is_none());
    let occupancy = resources::snapshot(&l.repo, &stop)
        .unwrap()
        .unwrap()
        .occupancy;
    assert_eq!(
        (
            occupancy.teams,
            occupancy.invocations,
            occupancy.open_processes,
            occupancy.write_wip
        ),
        (0, 1, 1, 1)
    );
    assert!(!l.repo.join(".oms/plan/tasks.json").exists());
    let report = public(&["runtime", "resources", "status"])
        .output()
        .unwrap();
    assert!(report.status.success());
    let report: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(report["active"], true);
    assert_eq!(report["host_matches_policy"], true);
    assert_eq!(
        report["occupancy"],
        serde_json::json!({"teams":0,"invocations":1,"open_processes":1,"write_wip":1})
    );
    let room = public(&[
        "room",
        "show",
        "--id",
        proof["room"].as_str().unwrap(),
        "--json",
    ])
    .output()
    .unwrap();
    assert!(
        room.status.success(),
        "{}",
        String::from_utf8_lossy(&room.stderr)
    );
    let room: serde_json::Value = serde_json::from_slice(&room.stdout).unwrap();
    assert!(
        room["participants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| member["participant"] == proof["owner"]
                && member["joined"] == true
                && member["role"] == "main")
    );
    let room = std::fs::read_to_string(l.repo.join(".oms/lifecycle/events.jsonl")).unwrap();
    assert!(room.contains(proof["owner"].as_str().unwrap()));
    let (status, output) = launch();
    assert!(!status.success(), "{}", String::from_utf8_lossy(&output));
    assert_eq!(usage::load(&l.repo).unwrap().calls.len(), 1);
    assert_eq!(physical::load(&l.repo, &stop).unwrap().len(), 1);
    assert_eq!(
        resources::snapshot(&l.repo, &stop)
            .unwrap()
            .unwrap()
            .occupancy,
        occupancy
    );
    assert_eq!(status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&output).contains("ResourceCapacity(\"invocations\")"),
        "{}",
        String::from_utf8_lossy(&output)
    );
}

#[test]
fn landing_plain_approval_and_recover_converge_through_native_services() {
    let l = Landing::new();
    l.patch("b");
    let (code, out, _) = l.oms(&["patch-admit", "--patch", ".oms/p/p.patch"]);
    assert_eq!((code, out.lines().next()), (0, Some("ADMIT")));
    let approval_required = "requires an approved exact landing request";
    for (name, value, message) in [
        ("OMS_EXECUTION_PROFILE", "remote", approval_required),
        ("OMS_EXECUTION_PROFILE", "isolated", approval_required),
        (
            "OMS_EXECUTION_PROFILE",
            "bogus",
            "invalid OMS_EXECUTION_PROFILE",
        ),
        ("OMS_REQUIRE_LANDING_APPROVAL", "1", approval_required),
    ] {
        let (code, _, err) = l.oms_env(
            &["patch-land", "--patch", ".oms/p/p.patch"],
            &[(name, value)],
        );
        assert!(code == 2 && err.contains(message), "{name}={value}: {err}");
    }
    assert!(l.events().is_empty());
    l.ok(&["patch-land", "--patch", ".oms/p/p.patch"]);
    assert_eq!(l.events(), ["intent", "complete"]);
    l.git(&["commit", "-qam", "b"]);

    // Approval-bound: approved v2 -> consuming v3 -> consumed v4.
    l.patch("c");
    let (id, grant) = l.approved();
    l.ok(&[
        "patch-land",
        "--patch",
        ".oms/p/p.patch",
        "--approval",
        &id,
        "--approval-token",
        &grant,
        "--approval-version",
        "2",
    ]);
    let row = l.approval(&id);
    assert_eq!(
        (row["state"].as_str(), row["version"].as_u64()),
        (Some("consumed"), Some(4))
    );
    // A consumed grant never lands again.
    l.git(&["commit", "-qam", "c"]);
    l.patch("d");
    let (code, _, err) = l.oms(&[
        "patch-land",
        "--patch",
        ".oms/p/p.patch",
        "--approval",
        &id,
        "--approval-token",
        &grant,
        "--approval-version",
        "2",
    ]);
    assert_ne!(code, 0, "{err}");

    // A rejected reservation leaves a durable unapplied intent; recovery
    // abandons it without touching the still-approved grant.
    let (id, grant) = l.approved();
    let forged = format!("{}.AAAA", grant.split_once('.').unwrap().0);
    let land = |grant: &str| {
        l.oms(&[
            "patch-land",
            "--patch",
            ".oms/p/p.patch",
            "--approval",
            &id,
            "--approval-token",
            grant,
            "--approval-version",
            "2",
        ])
    };
    assert_ne!(land(&forged).0, 0);
    assert_eq!(l.events()[4..], ["intent"]);
    let (code, out, _) = l.oms(&["patch-land", "--recover"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "patch-land: abandoned unapplied landing\n")
    );
    assert_eq!(l.events()[4..], ["intent", "abandoned"]);
    assert_eq!(l.approval(&id)["state"], "approved");
    assert_eq!(l.git(&["status", "--porcelain"]), "");

    // Applied but unreceipted (a kill after apply): recovery consumes the
    // reservation exactly once and a second recovery is a no-op.
    assert_ne!(land(&forged).0, 0);
    l.ok(&[
        "approval-inbox",
        "begin-consume",
        "--approval",
        &id,
        "--token",
        &grant,
        "--expected-version",
        "2",
        "--consumer",
        "patch-land",
    ]);
    l.git(&["apply", ".oms/p/p.patch"]);
    let (code, out, _) = l.oms(&["patch-land", "--recover"]);
    assert_eq!(
        (code, out.as_str()),
        (0, "patch-land: recovered applied landing\n")
    );
    let row = l.approval(&id);
    assert_eq!(
        (row["state"].as_str(), row["version"].as_u64()),
        (Some("consumed"), Some(4))
    );
    assert_eq!(l.events()[6..], ["intent", "complete"]);
    l.ok(&["patch-land", "--recover"]);
    assert_eq!(l.events().len(), 8);

    // Reserved but never applied: recovery fails the reservation closed.
    l.git(&["commit", "-qam", "d"]);
    l.patch("e");
    let (id, grant) = l.approved();
    let forged = format!("{}.AAAA", grant.split_once('.').unwrap().0);
    assert_ne!(
        l.oms(&[
            "patch-land",
            "--patch",
            ".oms/p/p.patch",
            "--approval",
            &id,
            "--approval-token",
            &forged,
            "--approval-version",
            "2",
        ])
        .0,
        0
    );
    l.ok(&[
        "approval-inbox",
        "begin-consume",
        "--approval",
        &id,
        "--token",
        &grant,
        "--expected-version",
        "2",
        "--consumer",
        "patch-land",
    ]);
    l.ok(&["patch-land", "--recover"]);
    assert_eq!(l.approval(&id)["state"], "failed");
    assert_eq!(l.events().last().map(String::as_str), Some("abandoned"));
}

#[test]
fn canonical_views_show_only_proven_scratch_records_outside_canonical_attempts() {
    use oms_panel_core::native::operations::{append_lifecycle, new_event, value::obj};
    use std::{fs, path::Path, sync::atomic::AtomicBool};

    let host = Landing::new();
    host.ok(&["agent-plan", "init", "--goal", "Live plan goal"]);
    host.ok(&[
        "agent-plan",
        "add",
        "--id",
        "task-472",
        "--title",
        "Project scratch attempts",
        "--verify",
        "true",
        "--allowed",
        "a.txt",
    ]);
    let add = || {
        host.ok(&[
            "scratch-worktree",
            "add",
            "--owner-pid",
            &std::process::id().to_string(),
        ])
    };
    let scratch = PathBuf::from(add().trim());
    let other = PathBuf::from(add().trim());
    let record = |repo: &Path, tool: &str| {
        let event = new_event(
            "same-local-id",
            1usize.into(),
            "attempt.created",
            obj([
                ("to_state", "queued".into()),
                ("provider", "codex".into()),
                ("tool", tool.into()),
            ]),
        )
        .unwrap();
        append_lifecycle(repo, event, &AtomicBool::new(false)).unwrap();
    };
    record(&host.repo, "peer-ask");
    record(&scratch, "peer-review");
    let mut working_step = new_event(
        "same-local-id",
        2usize.into(),
        "attempt.state_changed",
        obj([
            ("from_state", "queued".into()),
            ("to_state", "starting".into()),
        ]),
    )
    .unwrap();
    working_step.set("ts", "2025-01-01T00:00:01Z");
    append_lifecycle(&scratch, working_step, &AtomicBool::new(false)).unwrap();
    let mut working_live = new_event(
        "same-local-id",
        3usize.into(),
        "attempt.state_changed",
        obj([
            ("from_state", "starting".into()),
            ("to_state", "working".into()),
        ]),
    )
    .unwrap();
    working_live.set("ts", "2025-01-01T00:00:02Z");
    append_lifecycle(&scratch, working_live, &AtomicBool::new(false)).unwrap();
    for idx in 0..18 {
        let aid = format!("finished-{idx}");
        let mut created = new_event(
            &aid,
            1usize.into(),
            "attempt.created",
            obj([
                ("to_state", "queued".into()),
                ("provider", "codex".into()),
                ("tool", "peer-delegate".into()),
            ]),
        )
        .unwrap();
        created.set("ts", "2026-06-01T00:00:00Z");
        append_lifecycle(&other, created, &AtomicBool::new(false)).unwrap();
        let mut finished = new_event(
            &aid,
            2usize.into(),
            "attempt.state_changed",
            obj([
                ("from_state", "queued".into()),
                ("to_state", "cancelled".into()),
            ]),
        )
        .unwrap();
        finished.set("ts", "2026-06-01T00:00:05Z");
        append_lifecycle(&other, finished, &AtomicBool::new(false)).unwrap();
    }
    let read = |args: &[&str]| {
        let (code, out, err) = host.oms(args);
        assert!(matches!(code, 0 | 1), "{err}");
        serde_json::from_str::<serde_json::Value>(&out).unwrap_or_else(|_| panic!("{err}: {out}"))
    };
    let dashboard =
        || read(&["state", "dashboard", "--json", "--panel-snapshot"])["dashboard"].clone();
    let current = dashboard();
    assert_eq!(current["goal"], "Live plan goal");
    assert_eq!(current["goalAvailability"], "available");
    let scratch_only = &current["managedScratch"];
    let sources = scratch_only["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 2, "{scratch_only}");
    assert!(
        sources.iter().all(|s| {
            s["label"]
                .as_str()
                .is_some_and(|l| l.starts_with("wt-") && l.ends_with(" (detached)"))
        }),
        "{scratch_only}"
    );
    let attempts = scratch_only["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 16, "{scratch_only}");
    assert_eq!(scratch_only["omittedAttempts"], 3, "{scratch_only}");
    assert_eq!(attempts[0]["tool"], "peer-review");
    assert_eq!(attempts[0]["state"], "working");
    assert_ne!(attempts[0]["id"], attempts[1]["id"]);
    assert_ne!(attempts[0]["sourceId"], attempts[1]["sourceId"]);
    assert_eq!(current["commandStatus"]["total"], 1);
    assert_eq!(current["active"], 1);
    assert!(current["conversationMain"].is_null());
    assert!(!scratch_only.to_string().contains("same-local-id"));
    assert!(
        !scratch_only
            .to_string()
            .contains(&*host.f.0.to_string_lossy())
    );
    let state_json = read(&["state", "--json"]);
    assert_eq!(&state_json["managedScratch"], scratch_only);
    assert_eq!(state_json["runtime"]["objective"]["text"], "Live plan goal");
    assert_eq!(state_json["runtime"]["objective"]["source"], "plan");
    let dash_json = read(&["state", "dashboard", "--json"]);
    assert_eq!(&dash_json["managedScratch"], scratch_only);
    assert_eq!(dash_json["goal"]["text"], "Live plan goal");
    let text = host.oms(&["state"]).1;
    assert!(
        text.contains("objective (plan): Live plan goal")
            && text.contains("recorded working at")
            && text.contains("peer-review"),
        "{text}"
    );
    let board = host.oms(&["panel", "--watch", "--count", "1"]);
    assert!(
        board.1.contains("Managed scratch records") && board.1.contains("peer-review"),
        "board: {board:?}"
    );
    add_companions(&host.f, &["oms-mcp-peer-owner"]);
    for profile in ["mcp-app", "chatgpt-panel"] {
        let bin = host.f.binary();
        let mut command = Command::new(&bin);
        host.env(&mut command);
        command
            .arg("--oms-dispatch")
            .arg(&host.f.0)
            .arg(bin.parent().unwrap().file_name().unwrap())
            .arg("--")
            .current_dir(&host.repo);
        let (data, bytes) = fixture_panel_tool(command, profile, &host.repo, "oms_panel_snapshot");
        assert_eq!(
            &data["dashboard"]["managedScratch"], scratch_only,
            "{profile}"
        );
        assert_eq!(data["dashboard"]["goal"], "Live plan goal", "{profile}");
        assert_eq!(
            data["dashboard"]["goalAvailability"], "available",
            "{profile}"
        );
        assert_eq!(data["dashboard"]["active"], 1);
        assert!(bytes < 60_000, "{profile} {bytes}");
        println!("{profile} scratch snapshot: {bytes} wire bytes");
    }
    let marker = scratch.parent().unwrap().join(".oh-my-setting-tmp");
    fs::write(marker, "forged\n").unwrap();
    let changed = dashboard();
    let after = &changed["managedScratch"];
    assert_eq!(after["status"], "partial", "{after}");
    assert_eq!(after["unverifiedCheckouts"], 1, "{after}");
    assert!(
        after["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["tool"] == "peer-delegate"),
        "{after}"
    );
    assert_eq!(changed["commandStatus"]["total"], 1);
    host.git(&["worktree", "remove", "--force", other.to_str().unwrap()]);
    assert!(
        dashboard()["managedScratch"]["attempts"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn mixed_labelled_write_from_registered_scratch_uses_parent_plan() {
    let host = Landing::new();
    host.provider_config();
    host.ok(&["agent-plan", "init", "--goal", "shared goal"]);
    host.ok(&[
        "agent-plan",
        "add",
        "--id",
        "mixed",
        "--title",
        "mixed task",
        "--verify",
        "true",
        "--allowed",
        "a.txt",
    ]);
    let plan_path = host.repo.join(".oms/plan/tasks.json");
    let mut plan: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&plan_path).unwrap()).unwrap();
    plan["tasks"]["mixed"]["mixed_operation_id"] = "op_fixture".into();
    std::fs::write(&plan_path, serde_json::to_vec(&plan).unwrap()).unwrap();
    let scratch = host.ok(&[
        "scratch-worktree",
        "add",
        "--owner-pid",
        &std::process::id().to_string(),
    ]);
    let result = host.oms(&[
        "peer-delegate",
        "--repo",
        scratch.trim(),
        "--to",
        "codex",
        "--model",
        "fixture",
        "--dry-run",
        "--no-memory",
        "--no-ml-context",
        "--task-id",
        "mixed",
        "Write",
    ]);
    assert_ne!(result.0, 0, "{result:?}");
    assert!(result.2.contains("mixed-launch-unauthorized"), "{result:?}");
}

/// MX-03 native boundary: the installed binary's served-model capability
/// (MX-01) reports only a Claude route serving an Anthropic model, and a v1
/// policy needs two distinct writer families. Fake-Claude writers serving
/// Anthropic and OpenAI models, and Claude plus Codex, are refused before
/// freeze with no owner, Plan row or provider start; a same-family pair is
/// refused by the envelope. The two-family PASS, replay and unknown-review
/// paths are reachable only through an in-process capability override.
#[test]
fn native_mixed_policy_refuses_unreported_writer_families_before_freeze() {
    use std::os::unix::fs::PermissionsExt;
    let f = Landing::new();
    f.provider_config();
    std::fs::create_dir(f.repo.join("tests")).unwrap();
    std::fs::write(f.repo.join("tests/check.sh"), "true\n").unwrap();
    std::fs::write(f.repo.join("PROJECT.md"), "# Project\n## Status\n- State: confirmed\n## Project\n- Goal: deliver a semantically correct result\n## Verification\n- Required checks: `bash tests/check.sh`\n- Required check files: tests/check.sh\n## Scope\n- Scope defaults: a.txt\n## Acceptance\n- The result is correct\n").unwrap();
    f.git(&["add", "PROJECT.md", "tests"]);
    f.git(&["commit", "-qm", "spec"]);
    let calls = f.f.0.join("provider-calls.log");
    let sh = std::fs::canonicalize(f.tools.join("sh")).unwrap();
    for name in ["claude", "codex", "antigravity"] {
        let file = f.tools.join(name);
        std::fs::write(
            &file,
            format!(
                "#!{}\nprintf '%s\\n' \"$0\" >>'{}'\nexit 1\n",
                sh.display(),
                calls.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let tuple = |id: &str, provider: &str, model: &str, role: &str| {
        serde_json::json!({"tuple_id":id,"entry_id":id,"provider":provider,"model":model,
            "selector":model,"effort":if role == "worker" { "high" } else { "" },
            "account":format!("acct-{id}"),"endpoint":format!("{provider}-cli"),
            "role":role,"access":if role == "worker" { "write" } else { "read" },
            "destinations":[provider]})
    };
    let policy = f.repo.join(".oms/mixed-policy.json");
    std::fs::create_dir_all(policy.parent().unwrap()).unwrap();
    for (second, expected) in [
        (
            tuple("w-openai", "claude", "gpt-6-sol", "worker"),
            "writer-served-family-unprovable:claude",
        ),
        (
            tuple("w-openai", "codex", "gpt-6-sol", "worker"),
            "writer-served-family-unprovable:codex",
        ),
        (
            tuple("w-anthropic-2", "claude", "claude-sonnet-5-5", "worker"),
            "two distinct writer families",
        ),
    ] {
        let body = serde_json::json!({"version":1,"kind":"oms-mixed-execution-policy",
            "budget_units":7,"final_review_seats":1,
            "writers":[tuple("w-anthropic","claude","claude-opus-5-5","worker"),second],
            "reviewer":tuple("r-google","antigravity","gemini-3-pro","reviewer")});
        std::fs::write(&policy, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
        let (code, out, err) = f.oms(&[
            "autopilot",
            "propose",
            "--base",
            "main",
            "--unattended",
            "--mixed-policy",
            ".oms/mixed-policy.json",
        ]);
        assert_eq!(code, 2, "{out}{err}");
        assert!(format!("{out}{err}").contains(expected), "{out}{err}");
        for state in ["autopilot-run.json", "progress.jsonl", "tasks.json"] {
            assert!(!f.repo.join(".oms/plan").join(state).exists(), "{state}");
        }
        assert!(!calls.exists(), "a provider started before freeze");
    }
}

#[test]
fn plan_queries_from_registered_scratch_use_only_proven_shared_state() {
    use std::{fs, os::unix::fs::symlink, path::Path};
    let host = Landing::new();
    host.ok(&["agent-plan", "init", "--goal", "shared goal"]);
    host.ok(&[
        "agent-plan",
        "add",
        "--id",
        "task-a",
        "--title",
        "shared task",
        "--verify",
        "true",
        "--allowed",
        "a.txt",
    ]);
    let canonical = host.ok(&["agent-plan", "status", "--json"]);
    let stored = host.repo.join(".oms/plan/tasks.json");
    let unchanged = fs::read(&stored).unwrap();
    let scratch = host.ok(&[
        "scratch-worktree",
        "add",
        "--owner-pid",
        &std::process::id().to_string(),
    ]);
    let scratch = Path::new(scratch.trim());
    let read = |path: &Path| {
        host.oms(&[
            "agent-plan",
            "--repo",
            path.to_str().unwrap(),
            "status",
            "--json",
        ])
    };
    let nested = scratch.join("nested");
    fs::create_dir(&nested).unwrap();
    // Every path, kind and content, so any state written by a query shows.
    let tree = |root: &Path| {
        let mut pending = vec![root.to_path_buf()];
        let mut entries = std::collections::BTreeMap::new();
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let kind = fs::symlink_metadata(&path).unwrap().file_type();
                let content = if kind.is_dir() {
                    pending.push(path.clone());
                    None
                } else if kind.is_symlink() {
                    Some(
                        fs::read_link(&path)
                            .unwrap()
                            .into_os_string()
                            .into_encoded_bytes(),
                    )
                } else {
                    Some(fs::read(&path).unwrap())
                };
                entries.insert(path, content);
            }
        }
        entries
    };
    let untouched = tree(scratch);
    assert_eq!(read(scratch), (0, canonical.clone(), String::new()));
    assert_eq!(read(&nested), (0, canonical.clone(), String::new()));
    let name = scratch.to_str().unwrap();
    assert_eq!(
        host.ok(&["agent-plan", "--repo", name, "show", "--id", "task-a"]),
        host.ok(&["agent-plan", "show", "--id", "task-a"])
    );
    for query in ["list", "ready"] {
        let shared = host.oms(&["agent-plan", query]);
        assert!(shared.1.contains("task-a"), "{query}: {shared:?}");
        assert_eq!(host.oms(&["agent-plan", "--repo", name, query]), shared);
    }
    assert_eq!(tree(scratch), untouched);
    assert_ne!(
        host.oms(&[
            "agent-plan",
            "--repo",
            name,
            "next",
            "--claim",
            "--provider",
            "codex"
        ])
        .0,
        0
    );
    assert_ne!(
        host.oms(&["agent-plan", "--repo", name, "init", "--goal", "shadow"])
            .0,
        0
    );
    let child = host.oms_env(
        &["agent-plan", "--repo", name, "status", "--json"],
        &[("OMS_HARNESS_CHILD", "1")],
    );
    assert_eq!(child.0, 0, "{}", child.2);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&child.1).unwrap()["present"],
        false
    );
    let scoped = host.oms_env(
        &["agent-plan", "--repo", name, "status", "--json"],
        &[
            ("OMS_HARNESS_CHILD", "1"),
            ("OMS_STATE_REPO", host.repo.to_str().unwrap()),
        ],
    );
    assert_eq!(scoped, (0, canonical.clone(), String::new()));
    let marker = scratch.parent().unwrap().join(".oh-my-setting-tmp");
    let original = fs::read(&marker).unwrap();
    let saved = marker.with_extension("original");
    fs::rename(&marker, &saved).unwrap();
    assert_ne!(read(scratch).0, 0);
    symlink(&saved, &marker).unwrap();
    assert_ne!(read(scratch).0, 0);
    fs::remove_file(&marker).unwrap();
    fs::rename(&saved, &marker).unwrap();

    let unrelated = host.f.0.join("unrelated");
    fs::create_dir(&unrelated).unwrap();
    host.git_in(&unrelated, &["init", "-q"]);
    let name_unrelated = unrelated.to_str().unwrap();
    host.ok(&[
        "agent-plan",
        "--repo",
        name_unrelated,
        "init",
        "--goal",
        "foreign goal",
    ]);
    let foreign = tree(&unrelated);
    // A genuine scratch whose marker names another repository owns neither Plan.
    let owner = format!("repo={}\n", host.repo.display());
    let rebound = String::from_utf8(original.clone()).unwrap();
    assert!(rebound.contains(&owner), "{rebound}");
    fs::write(
        &marker,
        rebound.replace(&owner, &format!("repo={name_unrelated}\n")),
    )
    .unwrap();
    let refused = read(scratch);
    assert_eq!((refused.0, refused.1.as_str()), (2, ""), "{}", refused.2);
    fs::write(&marker, &original).unwrap();
    let redirect = host.oms_env(
        &["agent-plan", "--repo", name, "status", "--json"],
        &[
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "core.worktree"),
            ("GIT_CONFIG_VALUE_0", unrelated.to_str().unwrap()),
        ],
    );
    // Git versions can ignore core.worktree on registered linked checkouts.
    // A supported query can only return the verified original, never the other Plan.
    if redirect.0 == 0 {
        assert_eq!(redirect.1, canonical);
    } else {
        assert_eq!(redirect.0, 2);
    }
    let forged = host.f.0.join("wtroot/oh-my-setting-scratch.copy");
    let copied = forged.join("wt-copy");
    fs::create_dir(&forged).unwrap();
    fs::set_permissions(&forged, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    fs::write(forged.join(".oh-my-setting-tmp"), &original).unwrap();
    fs::create_dir(&copied).unwrap();
    host.git_in(&copied, &["init", "-q"]);
    assert_ne!(read(&copied).0, 0);
    fs::write(
        forged.join(".oh-my-setting-tmp"),
        format!(
            "kind=oh-my-setting-temp\ntemporary=1\nrepo={}\nworktree={}\n",
            host.repo.display(),
            copied.display()
        ),
    )
    .unwrap();
    assert_ne!(read(&copied).0, 0);
    fs::rename(copied.join(".git"), copied.join("old.git")).unwrap();
    fs::copy(scratch.join(".git"), copied.join(".git")).unwrap();
    assert_ne!(read(&copied).0, 0);
    let swapped = forged.join("old");
    fs::rename(&copied, &swapped).unwrap();
    symlink(&unrelated, &copied).unwrap();
    assert_ne!(read(&copied).0, 0);
    assert_eq!(fs::read(&stored).unwrap(), unchanged);
    assert_eq!(tree(scratch), untouched);
    assert_eq!(tree(&unrelated), foreign);
    for repo in [scratch, &swapped] {
        assert!(!repo.join(".oms/plan").exists());
    }
}

#[test]
fn landing_admission_covers_and_plan_scope_use_native_context() {
    let l = Landing::new();
    std::fs::write(
        l.repo.join("PROJECT.md"),
        "# P\n\n## Goal\n\nShip it.\n\n## Done when\n\n- [id:crit-a] the file says b\n",
    )
    .unwrap();
    l.git(&["add", "PROJECT.md"]);
    l.git(&["commit", "-qm", "project"]);
    l.patch("b");
    let admit = |covers: &[&str]| {
        let mut args = vec!["patch-admit", "--patch", ".oms/p/p.patch"];
        for id in covers {
            args.extend(["--covers", id]);
        }
        l.oms(&args)
    };
    let (code, out, err) = admit(&["crit-a"]);
    assert_eq!(code, 0, "{out}{err}");
    let index = std::fs::read_to_string(l.repo.join(".oms/artifacts/index.jsonl")).unwrap();
    let row: serde_json::Value = serde_json::from_str(index.lines().last().unwrap()).unwrap();
    assert_eq!(row["covers"], serde_json::json!(["crit-a"]));
    assert_eq!(row["coverage"]["covers"], row["covers"]);
    assert_eq!(row["status"], row["coverage"]["status"]);
    let projected: serde_json::Value =
        serde_json::from_str(&l.ok(&["runtime", "evidence", "show", "--repo", "."])).unwrap();
    assert_eq!(
        projected["criteria"][0]["evidence"][0]["evidence_ref"],
        row["event_id"]
    );

    let at_limit: Vec<String> = (0..15).map(|i| format!("c{i}")).collect();
    let at_limit: Vec<&str> = at_limit.iter().map(String::as_str).collect();
    let longest = "x".repeat(160);
    let too_long = "x".repeat(161);
    for (covers, message) in [
        (vec!["nosuch"], "unknown criterion id(s): nosuch"),
        (at_limit.clone(), "unknown criterion id(s): c0"),
        ([at_limit.as_slice(), &["c15"]].concat(), "accepts 1 to 15"),
        (vec![""], "--covers requires a nonempty value"),
        (vec!["bad id!"], "invalid shape"),
        (vec![longest.as_str()], "unknown criterion id(s)"),
        (vec![too_long.as_str()], "invalid shape"),
    ] {
        let (code, out, err) = admit(&covers);
        assert_eq!(code, 2, "{covers:?}: {out}{err}");
        assert!(err.contains(message), "{covers:?}: {err}");
    }

    // --plan-task resolves the task's allowed paths natively: a patch
    // outside them fails the scope gate before any landing authority.
    l.ok(&["agent-plan", "init"]);
    l.ok(&[
        "agent-plan",
        "add",
        "--id",
        "t1",
        "--title",
        "T",
        "--allowed",
        "b.txt",
        "--verify",
        "true",
    ]);
    l.ok(&["agent-plan", "claim", "--id", "t1", "--provider", "codex"]);
    let task: serde_json::Value =
        serde_json::from_str(&l.ok(&["agent-plan", "show", "--id", "t1"])).unwrap();
    std::fs::write(l.repo.join(".oms/p/r.md"), "report\n").unwrap();
    l.ok(&[
        "agent-plan",
        "review",
        "--id",
        "t1",
        "--lease-id",
        task["lease_id"].as_str().unwrap(),
        "--artifact",
        ".oms/p/r.md",
        "--patch",
        ".oms/p/p.patch",
    ]);
    let (code, out, err) = l.oms(&[
        "patch-admit",
        "--patch",
        ".oms/p/p.patch",
        "--plan-task",
        "t1",
        "--covers",
        "crit-a",
    ]);
    assert_eq!(code, 1, "{out}{err}");
    let report =
        std::fs::read_to_string(err.trim().rsplit_once('(').unwrap().1.trim_end_matches(')'))
            .unwrap();
    assert!(report.contains("- scope: FAIL"), "{report}");
    // In scope, native patch-admit and patch-land --plan-task complete end to end
    // (including Linux WholeTree verify via the single-threaded trampoline).
    l.ok(&[
        "agent-plan",
        "add",
        "--id",
        "t2",
        "--title",
        "T",
        "--allowed",
        "a.txt,tests/review-binding.txt",
        "--verify",
        "true",
    ]);
    l.ok(&["agent-plan", "claim", "--id", "t2", "--provider", "codex"]);
    let task: serde_json::Value =
        serde_json::from_str(&l.ok(&["agent-plan", "show", "--id", "t2"])).unwrap();
    let reviewed_patch = ".oms/p/exact.patch";
    let mut reviewed = std::fs::read(l.repo.join(".oms/p/p.patch")).unwrap();
    // Red checks execute only for test-file hunks. Keep one in the exact
    // candidate so the later advisory command really mutates the report.
    reviewed.extend_from_slice(b"diff --git a/tests/review-binding.txt b/tests/review-binding.txt\nnew file mode 100644\n--- /dev/null\n+++ b/tests/review-binding.txt\n@@ -0,0 +1 @@\n+bound\n");
    let report = std::fs::read(l.repo.join(".oms/p/r.md")).unwrap();
    std::fs::write(l.repo.join(reviewed_patch), &reviewed).unwrap();
    l.ok(&[
        "agent-plan",
        "review",
        "--id",
        "t2",
        "--lease-id",
        task["lease_id"].as_str().unwrap(),
        "--artifact",
        ".oms/p/r.md",
        "--patch",
        reviewed_patch,
        "--expected-review-artifact-sha256",
        &oms_command_plan::json::sha(&report),
        "--expected-review-patch-sha256",
        &oms_command_plan::json::sha(&reviewed),
    ]);
    let before = std::fs::read(l.repo.join(".oms/plan/tasks.json")).unwrap();
    let alternative = ".oms/p/alternative.patch";
    std::fs::write(
        l.repo.join(alternative),
        String::from_utf8(reviewed.clone())
            .unwrap()
            .replace("+b", "+other"),
    )
    .unwrap();
    let (code, out, err) = l.oms(&["patch-admit", "--patch", alternative, "--plan-task", "t2"]);
    assert_eq!(code, 2, "{out}{err}");
    assert!(
        err.contains("patch differs from exact reviewed evidence"),
        "{err}"
    );
    for (path, original, changed, message) in [
        (
            reviewed_patch,
            reviewed.as_slice(),
            String::from_utf8(reviewed.clone())
                .unwrap()
                .replace("+b", "+changed")
                .into_bytes(),
            "reviewed patch bytes changed",
        ),
        (
            ".oms/p/r.md",
            report.as_slice(),
            b"changed report\n".to_vec(),
            "reviewed artifact bytes changed",
        ),
    ] {
        std::fs::write(l.repo.join(path), changed).unwrap();
        for verb in ["patch-admit", "patch-land"] {
            let (code, out, err) = l.oms(&[verb, "--patch", reviewed_patch, "--plan-task", "t2"]);
            assert_eq!(code, 2, "{out}{err}");
            assert!(err.contains(message), "{err}");
            assert_eq!(
                std::fs::read(l.repo.join(".oms/plan/tasks.json")).unwrap(),
                before
            );
            assert_eq!(
                std::fs::read_to_string(l.repo.join("a.txt")).unwrap(),
                "a\n"
            );
        }
        std::fs::write(l.repo.join(path), original).unwrap();
    }
    let mutate_report = format!(
        "printf 'changed during advisory verification\\n' > '{}'",
        l.repo.join(".oms/p/r.md").display(),
    );
    let (code, out, err) = l.oms(&[
        "patch-admit",
        "--patch",
        reviewed_patch,
        "--plan-task",
        "t2",
        "--red-check",
        &mutate_report,
    ]);
    assert_eq!(
        std::fs::read_to_string(l.repo.join(".oms/p/r.md")).unwrap(),
        "changed during advisory verification\n",
        "advisory command did not run: {out}{err}"
    );
    assert_eq!(code, 2, "{out}{err}");
    assert!(err.contains("reviewed artifact bytes changed"), "{err}");
    assert_eq!(
        std::fs::read(l.repo.join(".oms/plan/tasks.json")).unwrap(),
        before
    );
    std::fs::write(l.repo.join(".oms/p/r.md"), &report).unwrap();
    let selected: serde_json::Value =
        serde_json::from_str(&l.ok(&["agent-plan", "show", "--id", "t2"])).unwrap();
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(l.repo.join(".oms/plan/tasks.json")).unwrap())
            .unwrap();
    let expected_review = serde_json::json!({
        "binding":{"schema":1,"plan_id":stored["plan_id"],"task_id":"t2",
            "task_sha256":selected["task_sha256"],"base_sha":l.git(&["rev-parse", "HEAD"]),
            "lease_id":selected["lease_id"],"lease_epoch":selected["lease_epoch"]},
        "report_sha256":oms_command_plan::json::sha(&report),
        "patch_sha256":oms_command_plan::json::sha(&reviewed)
    })
    .to_string();
    let old_lease = selected["lease_id"].as_str().unwrap();
    l.ok(&[
        "agent-plan",
        "release",
        "--id",
        "t2",
        "--lease-id",
        old_lease,
    ]);
    let issued: serde_json::Value = serde_json::from_str(&l.ok(&[
        "agent-plan",
        "claim",
        "--id",
        "t2",
        "--provider",
        "codex",
        "--json",
    ]))
    .unwrap();
    let replacement = issued["lease_id"].as_str().unwrap();
    assert_ne!(replacement, old_lease);
    l.ok(&[
        "agent-plan",
        "review",
        "--id",
        "t2",
        "--lease-id",
        replacement,
        "--artifact",
        ".oms/p/r.md",
        "--patch",
        reviewed_patch,
        "--expected-review-artifact-sha256",
        &oms_command_plan::json::sha(&report),
        "--expected-review-patch-sha256",
        &oms_command_plan::json::sha(&reviewed),
    ]);
    let (code, out, err) = l.oms(&[
        "patch-land",
        "--plan-task",
        "t2",
        "--expected-plan-review",
        &expected_review,
    ]);
    assert_eq!(code, 2, "{out}{err}");
    assert!(err.contains("reviewed lease changed"), "{err}");
    assert!(l.events().is_empty());
    assert_eq!(
        std::fs::read_to_string(l.repo.join("a.txt")).unwrap(),
        "a\n"
    );
    assert!(!l.repo.join("tests/review-binding.txt").exists());
    let (code, out, err) = l.oms(&[
        "patch-admit",
        "--patch",
        reviewed_patch,
        "--plan-task",
        "t2",
    ]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("ADMIT"), "{out}");
    let (code, out, err) = l.oms(&["patch-land", "--patch", reviewed_patch, "--plan-task", "t2"]);
    assert_eq!(code, 0, "{out}{err}");
    let done: serde_json::Value =
        serde_json::from_str(&l.ok(&["agent-plan", "show", "--id", "t2"])).unwrap();
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(
        done["review_evidence"]["patch"]["sha256"],
        oms_command_plan::json::sha(&reviewed)
    );
    assert_ne!(done["patch"], reviewed_patch);
    assert_eq!(
        std::fs::read_to_string(l.repo.join("tests/review-binding.txt")).unwrap(),
        "bound\n"
    );
    assert_eq!(
        std::fs::read_to_string(l.repo.join("a.txt")).unwrap(),
        "a\nb\n"
    );
    l.git(&["commit", "-qam", "landed t2"]);
    let (code, out, err) = l.oms(&[
        "patch-admit",
        "--patch",
        ".oms/p/p.patch",
        "--plan-task",
        "nosuch",
    ]);
    assert_eq!(code, 2, "{out}{err}");
}

#[test]
fn landing_report_from_failure_drafts_only_allowlisted_fields() {
    let l = Landing::new();
    let extra = [("OMS_REPORT_REPO", "example/oms")];
    let draft = |fp: &str| {
        l.oms_env(
            &[
                "report",
                "bug",
                "--from-failure",
                fp,
                "--title",
                "t",
                "--message",
                "m",
                "--dry-run",
            ],
            &extra,
        )
    };
    let detail = "--patch private-argument";
    l.ok(&[
        "fail-ledger",
        "record",
        "--cmd",
        &format!("oms patch-land {detail}"),
        "--exit",
        "1",
        "--summary",
        "free text",
    ]);
    l.ok(&[
        "fail-ledger",
        "record",
        "--cmd",
        "bash -c 'timeout 60 cas-check'",
        "--exit",
        "7",
    ]);
    let rows: serde_json::Value =
        serde_json::from_str(&l.ok(&["fail-ledger", "list", "--json"])).unwrap();
    let rows = rows
        .as_array()
        .or_else(|| rows["failures"].as_array())
        .unwrap()
        .clone();
    let fp = |prefix: &str| {
        rows.iter()
            .find(|r| r["cmd"].as_str().unwrap().starts_with(prefix))
            .unwrap()["fingerprint"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (code, out, err) = draft(&fp("oms "));
    assert_eq!(code, 0, "{err}");
    for line in [
        "Verb: oms patch-land",
        "Exit: 1",
        "Failure code: unknown_failure",
        "Repeat count: 1",
    ] {
        assert!(out.contains(line), "{line}: {out}");
    }
    assert!(
        !out.contains("private-argument") && !out.contains("free text"),
        "{out}"
    );
    let (code, out, _) = draft(&fp("bash "));
    assert_eq!(code, 0);
    assert!(
        // The label comes from the failure's text, never from words in the
        // command (a `timeout` wrapper that exited 7 did not time out).
        out.contains("Verb: unavailable\n")
            && out.contains("Exit: 7\n")
            && out.contains("Failure code: unknown_failure\n"),
        "{out}"
    );
    for (fp, message) in [
        ("0123456789abcdef", "failure record unavailable"),
        ("0123456789abcde", "malformed failure fingerprint"),
        ("0123456789abcdef0", "malformed failure fingerprint"),
        ("0123456789ABCDEF", "malformed failure fingerprint"),
        ("", "--from-failure requires a nonempty value"),
    ] {
        let (code, out, err) = draft(fp);
        assert_eq!(code, 2, "{fp:?}: {out}{err}");
        assert!(err.contains(message), "{fp:?}: {err}");
    }
}

#[test]
fn landing_cleanup_removes_only_dead_owned_clean_residue() {
    use std::os::unix::fs::symlink;
    let l = Landing::new();
    let dead = {
        let mut child = Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    };
    let tmp = l.f.0.join("tmp");
    let residue = |base: &std::path::Path,
                   kind: &str,
                   suffix: &str,
                   pid: &str,
                   repo: &std::path::Path| {
        let dir = base.join(format!("oh-my-setting-{kind}.{suffix}"));
        std::fs::create_dir(&dir).unwrap();
        let worktree = dir.join(format!("wt-{suffix}"));
        l.git_in(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                worktree.to_str().unwrap(),
                "HEAD",
            ],
        );
        std::fs::write(
            dir.join(".oh-my-setting-tmp"),
            format!(
                "kind=oh-my-setting-temp\ntemporary=1\npid={pid}\nrepo={}\nworktree={}\nscratch=0\n",
                repo.display(),
                worktree.display()
            ),
        )
        .unwrap();
        dir
    };
    let empty = l.ok(&["cleanup", "--dry-run"]);
    assert!(
        empty.ends_with("\ncleanup: 0 removable item(s) found, 0 kept with work\n"),
        "{empty}"
    );

    l.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let dead_s = dead.to_string();
    let live_s = std::process::id().to_string();
    let removable = residue(&tmp, "delegate", "dead", &dead_s, &l.repo);
    let delegate_root = residue(&l.f.0.join("wtroot"), "admit", "root", &dead_s, &l.repo);
    let capture_dir = ".oms/artifacts/output-digest";
    let managed_root = l.f.0.join("wtroot");
    let old_mtime =
        std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 60 * 60 + 60);
    let set_mtime = |path: &std::path::Path, mtime: std::time::SystemTime| {
        let secs = mtime
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let spec = rustix::fs::Timespec {
            tv_sec: secs,
            tv_nsec: 0,
        };
        rustix::fs::utimensat(
            rustix::fs::CWD,
            path,
            &rustix::fs::Timestamps {
                last_access: spec,
                last_modification: spec,
            },
            rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
        )
        .unwrap();
    };
    let populate_artifacts = |wt: &std::path::Path, mtime: Option<std::time::SystemTime>| {
        let index = wt.join(".oms/artifacts/index.jsonl");
        let digests = wt.join(capture_dir);
        std::fs::create_dir_all(&digests).unwrap();
        std::fs::write(&index, "{\"kind\":\"artifact\"}\n").unwrap();
        let digest = digests.join("20261124T000000Z-200000000000000000000.log");
        std::fs::write(&digest, b"ok\n").unwrap();
        if let Some(t) = mtime {
            set_mtime(&index, t);
            set_mtime(&digest, t);
            set_mtime(&digests, t);
        }
    };
    let settled = residue(&managed_root, "scratch", "settled", &dead_s, &l.repo);
    populate_artifacts(&settled.join("wt-settled"), Some(old_mtime));
    let fresh = residue(&managed_root, "scratch", "fresh", &dead_s, &l.repo);
    populate_artifacts(&fresh.join("wt-fresh"), None);
    let unmerged = residue(&managed_root, "scratch", "unmerged", &dead_s, &l.repo);
    let unmerged_wt = unmerged.join("wt-unmerged");
    l.git_in(&unmerged_wt, &["checkout", "-q", "-b", "local-unmerged"]);
    l.git_in(
        &unmerged_wt,
        &["commit", "-q", "--allow-empty", "-m", "unmerged"],
    );
    populate_artifacts(&unmerged_wt, Some(old_mtime));
    let symlink_digest = residue(&managed_root, "scratch", "symdigest", &dead_s, &l.repo);
    let sym_digests = symlink_digest.join("wt-symdigest").join(capture_dir);
    std::fs::create_dir_all(&sym_digests).unwrap();
    let sym_target = l.f.0.join("old-digest-target.log");
    std::fs::write(&sym_target, b"ok\n").unwrap();
    set_mtime(&sym_target, old_mtime);
    let sym_entry = sym_digests.join("20261124T000000Z-300000000000000000000.log");
    symlink(&sym_target, &sym_entry).unwrap();
    set_mtime(&sym_entry, old_mtime);
    set_mtime(&sym_digests, old_mtime);
    let unmerged_digest = residue(
        &managed_root,
        "scratch",
        "unmerged-digest",
        &dead_s,
        &l.repo,
    );
    let unmerged_digest_wt = unmerged_digest.join("wt-unmerged-digest");
    l.git_in(
        &unmerged_digest_wt,
        &["checkout", "-q", "-b", "local-unmerged-digest"],
    );
    l.git_in(
        &unmerged_digest_wt,
        &["commit", "-q", "--allow-empty", "-m", "unmerged-digest"],
    );
    let unmerged_digests = unmerged_digest_wt.join(capture_dir);
    std::fs::create_dir_all(&unmerged_digests).unwrap();
    let unmerged_entry = unmerged_digests.join("20261124T000000Z-400000000000000000000.log");
    std::fs::write(&unmerged_entry, b"ok\n").unwrap();
    set_mtime(&unmerged_entry, old_mtime);
    set_mtime(&unmerged_digests, old_mtime);
    let captured = residue(&managed_root, "scratch", "captured", &dead_s, &l.repo);
    let captures = captured.join("wt-captured").join(capture_dir);
    std::fs::create_dir_all(&captures).unwrap();
    let capture = captures.join("20261124T000000Z-100000000000000000000.log");
    let proof = b"ERROR: focused verifier failed\n";
    std::fs::write(&capture, proof).unwrap();
    let unsafe_store = residue(&managed_root, "scratch", "unsafe", &dead_s, &l.repo);
    let unsafe_ancestor = unsafe_store.join("wt-unsafe/.oms/artifacts");
    std::fs::create_dir(unsafe_ancestor.parent().unwrap()).unwrap();
    symlink(l.f.0.join("missing-artifacts"), &unsafe_ancestor).unwrap();
    // An empty capture store and ignored build cache are not evidence.
    let clean_worktree = delegate_root.join("wt-root");
    std::fs::create_dir_all(clean_worktree.join(capture_dir)).unwrap();
    std::fs::write(l.repo.join(".git/info/exclude"), ".oms/\n/target/\n").unwrap();
    std::fs::create_dir(clean_worktree.join("target")).unwrap();
    std::fs::write(clean_worktree.join("target/.rustc_info.json"), "{}\n").unwrap();
    let live = residue(&tmp, "delegate", "live", &live_s, &l.repo);
    let unproven = residue(&tmp, "land", "pid", "notapid", &l.repo);
    let dirty = residue(&tmp, "scratch", "dirty", &dead_s, &l.repo);
    std::fs::write(dirty.join("wt-dirty/a.txt"), "changed\n").unwrap();
    let other = l.f.0.join("other");
    std::fs::create_dir(&other).unwrap();
    l.git_in(&other, &["init", "-q"]);
    l.git_in(&other, &["commit", "-q", "--allow-empty", "-m", "o"]);
    let foreign = residue(&tmp, "delegate", "foreign", &dead_s, &other);
    // A symlinked worktree child and a symlinked residue directory.
    let swapped = residue(&tmp, "admit", "swap", &dead_s, &l.repo);
    std::fs::rename(swapped.join("wt-swap"), l.f.0.join("moved")).unwrap();
    symlink(l.f.0.join("moved"), swapped.join("wt-swap")).unwrap();
    let target = residue(&l.f.0, "delegate", "target", &dead_s, &l.repo);
    let linked = tmp.join("oh-my-setting-delegate.linked");
    symlink(&target, &linked).unwrap();
    // Install links: only one pointing exactly at this install is ours.
    std::fs::create_dir_all(l.f.0.join("home/.claude/skills")).unwrap();
    std::fs::create_dir_all(l.f.0.join("home/.agents/skills")).unwrap();
    let ours = l.f.0.join("home/.claude/skills/oh-my-setting");
    symlink(l.f.0.join("custom-skills"), &ours).unwrap();
    let user = l.f.0.join("home/.agents/skills/oms-trace");
    symlink(l.f.0.join("elsewhere"), &user).unwrap();

    let report = l.ok(&["cleanup", "--dry-run"]);
    let line = |verb: &str, path: &std::path::Path| {
        report
            .lines()
            .any(|l| l.starts_with(&format!("{verb}: {} (", path.display())))
    };
    for path in [&removable, &delegate_root, &settled, &ours] {
        assert!(line("would remove", path), "{}: {report}", path.display());
    }
    for path in [
        &unproven,
        &dirty,
        &foreign,
        &swapped,
        &fresh,
        &unmerged,
        &symlink_digest,
        &unmerged_digest,
        &captured,
        &unsafe_store,
    ] {
        assert!(line("kept", path), "{}: {report}", path.display());
    }
    for (kept, reason) in [
        (&fresh, "holds .oms/artifacts/index.jsonl"),
        (&symlink_digest, "holds .oms/artifacts/output-digest"),
        (&unmerged_digest, "holds .oms/artifacts/output-digest"),
    ] {
        assert!(
            report.lines().any(|l| {
                l.starts_with(&format!("kept: {} (", kept.display())) && l.contains(reason)
            }),
            "{report}"
        );
    }
    assert!(
        report.contains("worktree has uncommitted or untracked files"),
        "{report}"
    );
    assert!(report.contains("owned by another repository"), "{report}");
    assert!(report.contains("owner pid is unproven"), "{report}");
    assert!(report.contains("unsafe residue worktree path"), "{report}");
    assert!(report.contains(&format!("holds {capture_dir}")), "{report}");
    assert!(
        report.contains(&format!("{capture_dir} is unsafe or unreadable")),
        "{report}"
    );
    assert!(
        !report.contains(&live.display().to_string()) && !report.contains("linked"),
        "{report}"
    );
    assert!(
        report.ends_with("\ncleanup: 4 removable item(s) found, 10 kept with work\n"),
        "{report}"
    );
    assert!(removable.exists() && settled.exists() && ours.symlink_metadata().is_ok());
    assert_eq!(std::fs::read(&capture).unwrap(), proof);

    let (code, _, err) = l.oms_env(&["cleanup", "--apply"], &[("OMS_HARNESS_CHILD", "1")]);
    assert_eq!(code, 2, "{err}");
    assert!(removable.exists());

    let applied = l.ok(&["cleanup", "--apply"]);
    assert!(
        applied.ends_with("\ncleanup: removed 4 item(s), 10 kept with work\n"),
        "{applied}"
    );
    assert!(
        !removable.exists()
            && !delegate_root.exists()
            && !settled.exists()
            && ours.symlink_metadata().is_err()
    );
    for path in [
        &live,
        &unproven,
        &dirty,
        &foreign,
        &swapped,
        &fresh,
        &unmerged,
        &symlink_digest,
        &unmerged_digest,
        &target,
        &linked,
        &user,
    ] {
        assert!(path.symlink_metadata().is_ok(), "{}", path.display());
    }
    assert_eq!(
        std::fs::read_to_string(dirty.join("wt-dirty/a.txt")).unwrap(),
        "changed\n"
    );
    assert_eq!(std::fs::read(&capture).unwrap(), proof);
    assert_eq!(
        std::fs::read_link(&unsafe_ancestor).unwrap(),
        l.f.0.join("missing-artifacts")
    );
    let registered = l.git(&["worktree", "list", "--porcelain"]);
    assert!(
        !registered.contains("wt-dead")
            && !registered.contains("wt-root")
            && !registered.contains("wt-settled")
            && registered.contains("wt-dirty")
            && registered.contains("wt-fresh")
            && registered.contains("wt-unmerged")
            && registered.contains("wt-symdigest")
            && registered.contains("wt-unmerged-digest")
            && registered.contains("wt-captured")
            && registered.contains("wt-unsafe"),
        "{registered}"
    );
}

#[test]
fn landing_front_doors_never_report_an_unavailable_service() {
    let l = Landing::new();
    l.patch("b");
    let (code, _, err) = l.oms(&["patch-admit", "--patch", ".oms/p/p.patch"]);
    assert_eq!(code, 0, "{err}");
    l.ok(&["patch-land", "--patch", ".oms/p/p.patch"]);
    l.ok(&["patch-land", "--recover"]);
    l.ok(&["cleanup", "--dry-run"]);
    // Every remaining front door either succeeds or fails on its own domain
    // check (no remote, no gh), never on a missing native service.
    for args in [
        &["land"][..],
        &["change-guard", "status"],
        &["checkpoint", "list"],
        &["candidate", "table"],
        &["scratch-worktree", "list"],
        &["sync-shared"],
        &["draft-pr", "comments"],
        &["ci-status"],
        &[
            "report",
            "bug",
            "--from-failure",
            "0123456789abcdef",
            "--message",
            "m",
            "--dry-run",
        ],
    ] {
        l.oms_env(args, &[("OMS_REPORT_REPO", "example/oms")]);
    }
}

#[test]
fn github_project_mode_activates_from_the_checked_in_declaration() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let bin = f.guarded_tools();
    let (data, fork, log) = (f.0.join("data"), f.0.join("fork"), f.0.join("gh.log"));
    // On PATH and as OMS_GH_BIN: any GitHub call, configured or raw, is logged.
    let gh = bin.join("gh");
    let stub = format!(
        "#!{}\nprintf '%s\\n' \"$*\" >> \"$OMS_TEST_GH_LOG\"\nexit 1\n",
        bin.join("bash").display()
    );
    std::fs::write(&gh, stub).unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A git repository standing in for the operator's state repo: a leaked
    // locator would resolve and write here.
    let ambient = f.0.join("ambient");
    std::fs::create_dir(&ambient).unwrap();
    assert!(
        f.command(&bin, &bin.join("git"))
            .current_dir(&ambient)
            .args(["init", "-q"])
            .status()
            .unwrap()
            .success()
    );
    let ambient_before = files(&ambient);
    for dir in ["tmp", "xdg/config", "xdg/data", "xdg/state", "xdg/cache"] {
        std::fs::create_dir_all(f.0.join(dir)).unwrap();
    }
    // Every child gets exactly this allowlist; ambient state, room, panel,
    // lease and worktree locators are cleared whether inherited or set below.
    const KEEP: &[&str] = &[
        "PATH",
        "HOME",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_NOSYSTEM",
        "OH_MY_SETTING_ROLES_DIR",
        "OMS_PYTHON_RUNTIME_ROOT",
        "OMS_TEST_PREFLIGHT",
        "OMS_HARNESS_CHILD",
        "OMS_HARNESS_DELEGATE_DEPTH",
        "OMS_GH_BIN",
        "OMS_TEST_GH_LOG",
    ];
    let seal = |mut c: Command| {
        // Hostile inheritance a live panel pane exports.
        for key in [
            "OMS_STATE_REPO",
            "OMS_ROOM_REPO",
            "OMS_DELEGATE_WORKTREE_ROOT",
            "OMS_FAIL_LEDGER",
        ] {
            c.env(key, &ambient);
        }
        for key in [
            "OMS_ROOM_ID",
            "OMS_ROOM_PARTICIPANT",
            "OMS_PANEL_MAIN_ATTEMPT",
            "OMS_ATTEMPT_ID",
            "OMS_AUTOPILOT_OWNER_ID",
            "OMS_PLAN_LEASE_ID",
        ] {
            c.env(key, "ambient");
        }
        c.env("TMPDIR", f.0.join("tmp"))
            .env("XDG_CONFIG_HOME", f.0.join("xdg/config"))
            .env("XDG_DATA_HOME", f.0.join("xdg/data"))
            .env("XDG_STATE_HOME", f.0.join("xdg/state"))
            .env("XDG_CACHE_HOME", f.0.join("xdg/cache"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("OMS_GH_BIN", &gh)
            .env("OMS_TEST_GH_LOG", &log);
        let kept: Vec<_> = c
            .get_envs()
            .filter(|(k, _)| KEEP.iter().any(|w| *k == *w))
            .filter_map(|(k, v)| Some((k.to_owned(), v?.to_owned())))
            .collect();
        c.env_clear().envs(kept);
        c
    };
    let git = |dir: &std::path::Path, args: &[&str]| {
        let mut c = seal(f.command(&bin, &bin.join("git")));
        let out = c
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let oms = |dir: &std::path::Path, args: &[&str]| {
        seal(f.private(&bin, "--oms-dispatch"))
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap()
    };
    let ok = |dir: &std::path::Path, args: &[&str]| {
        let out = oms(dir, args);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    };
    let refused = |dir: &std::path::Path, args: &[&str], message: &str| {
        let out = oms(dir, args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains(message), "{args:?}: {err}");
    };

    // This repository's own declaration, committed; there is no PROJECT.md.
    let declaration =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.github/oms-project.md");
    std::fs::create_dir(data.join(".github")).unwrap();
    std::fs::copy(declaration, data.join(".github/oms-project.md")).unwrap();
    git(&data, &["add", ".github/oms-project.md"]);
    git(&data, &["commit", "-qm", "declare"]);
    git(
        &data,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:eightmm/oh-my-setting.git",
        ],
    );
    let status: serde_json::Value =
        serde_json::from_slice(&ok(&data, &["github", "status", "--json"])).unwrap();
    assert_eq!(
        json!([
            status["project"],
            status["project_source"],
            status["project_active"],
            status["origin"]
        ]),
        json!([
            "eightmm/oh-my-setting",
            "tracked",
            true,
            "eightmm/oh-my-setting"
        ])
    );
    let init = String::from_utf8(ok(&data, &["agent-plan", "init", "--goal", "g"])).unwrap();
    let tasks = data.join(
        init.strip_prefix("plan: initialized (")
            .unwrap()
            .strip_suffix(")\n")
            .unwrap(),
    );
    let before = std::fs::read(&tasks).unwrap();
    refused(
        &data,
        &["agent-plan", "add", "--id", "a", "--title", "t"],
        "GitHub project mode",
    );
    assert_eq!(std::fs::read(&tasks).unwrap(), before);
    let brief = data.join(".oms/plan/brief-b.md");
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&brief)
            .unwrap()
            .write_all(b"Implement issue 12.")
            .unwrap();
    }
    ok(
        &data,
        &[
            "agent-plan",
            "add",
            "--id",
            "b",
            "--title",
            "t",
            "--issue",
            "12",
            "--brief-file",
            brief.to_str().unwrap(),
        ],
    );

    // Worker intake carries the canonical issue reference.
    let claimed: serde_json::Value = serde_json::from_slice(&ok(
        &data,
        &[
            "agent-plan",
            "next",
            "--claim",
            "--provider",
            "codex",
            "--json",
        ],
    ))
    .unwrap();
    assert_eq!(
        json!([claimed["id"], claimed["state"], claimed["issue"]]),
        json!(["b", "claimed", "eightmm/oh-my-setting#12"])
    );

    // A fork inherits the tracked declaration but not the local plan: inactive.
    git(&data, &["clone", "-q", ".", fork.to_str().unwrap()]);
    git(
        &fork,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:fork-org/oh-my-setting.git",
        ],
    );
    exact(
        oms(&fork, &["github", "status"]),
        0,
        b"project mode: inactive (.github/oms-project.md names eightmm/oh-my-setting; origin is fork-org/oh-my-setting)\norigin: fork-org/oh-my-setting\n",
        b"",
    );
    ok(&fork, &["agent-plan", "init", "--goal", "g"]);
    ok(&fork, &["agent-plan", "add", "--id", "c", "--title", "t"]);
    refused(
        &fork,
        &[
            "github",
            "post-evidence",
            "--issue",
            "12",
            "--pull",
            "3",
            "--yes",
        ],
        "post-evidence: project mode is not active",
    );
    assert!(std::fs::read(&log).unwrap_or_default().is_empty());
    assert!(!f.0.join("preflight").exists());
    assert_eq!(files(&ambient), ambient_before);
}

#[test]
fn panel_project_graph_mcp_end_to_end_unindexed_and_indexed() {
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    let f = Fixture::new();
    let bin = f.binary();
    let dir = bin.parent().unwrap().to_path_buf();
    let manifest_path = dir.join("manifest.json");
    let mut manifest: Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    let owner_path = dir.join("oms-mcp-peer-owner");
    std::fs::write(&owner_path, b"#!/usr/bin/env bash\nexit 0\n").unwrap();
    std::fs::set_permissions(&owner_path, std::fs::Permissions::from_mode(0o700)).unwrap();
    manifest["artifacts"]["oms-mcp-peer-owner"] =
        format!("{:x}", Sha256::digest(std::fs::read(&owner_path).unwrap())).into();
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    let demo = f.0.join("demo-repo");
    std::fs::create_dir_all(demo.join("src")).unwrap();
    std::fs::create_dir_all(demo.join("tests")).unwrap();
    for dir in [&demo, &demo.join("src"), &demo.join("tests")] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(
        demo.join("src/lib.sh"),
        "#!/usr/bin/env bash\nhelper() { echo ok; }\n",
    )
    .unwrap();
    std::fs::write(
        demo.join("src/main.sh"),
        "#!/usr/bin/env bash\nsource src/lib.sh\nrun_app() { helper; }\n",
    )
    .unwrap();
    std::fs::write(
        demo.join("tests/test-app.sh"),
        "#!/usr/bin/env bash\nsource src/main.sh\nrun_app\n",
    )
    .unwrap();
    std::fs::write(demo.join(".env"), "LOCAL_SECRET_DEMO=do_not_expose\n").unwrap();
    for rel in ["src/lib.sh", "src/main.sh", "tests/test-app.sh", ".env"] {
        std::fs::set_permissions(demo.join(rel), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    for args in [
        &["init", "-q"][..],
        &["add", "src/lib.sh", "src/main.sh", "tests/test-app.sh"][..],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(&demo)
                .status()
                .unwrap()
                .success()
        );
    }
    let config_dir = f.0.join("xdg/oh-my-setting");
    std::fs::create_dir_all(&config_dir).unwrap();
    let catalog = config_dir.join("desktop-projects.json");
    std::fs::write(&catalog, json!({"demo": demo}).to_string()).unwrap();
    std::fs::set_permissions(&catalog, std::fs::Permissions::from_mode(0o600)).unwrap();

    let mut child = Command::new(&bin)
        .args([
            "--oms-dispatch",
            f.0.to_str().unwrap(),
            "1111111111111111111111111111111111111111",
            "--",
            "mcp-server",
        ])
        .current_dir(&f.0)
        .env("OMS_MCP_TOOL_PROFILE", "mcp-app")
        .env("XDG_CONFIG_HOME", f.0.join("xdg"))
        .env("OMS_PROJECT_GRAPH_STATE", f.0.join("unrelated-index"))
        .env_remove("OMS_PANEL_REPO")
        .env_remove("OMS_PANEL_PROJECTS")
        .env_remove("OMS_PANEL_PROJECTS_FILE")
        .env_remove("OMS_HARNESS_CHILD")
        .env_remove("OMS_HARNESS_DELEGATE_DEPTH")
        .env_remove("OMS_ROOM_ID")
        .env_remove("OMS_ROOM_REPO")
        .env_remove("OMS_ROOM_PARTICIPANT")
        .env_remove("OMS_STATE_REPO")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut rpc = |id: u64, method: &str, params: Value| -> Value {
        let req = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        writeln!(stdin, "{req}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        assert!(stdout.read_line(&mut line).unwrap() > 0);
        serde_json::from_str(&line).unwrap()
    };

    // 1. Registered in generic read-only mcp-app profile.
    let listed = rpc(1, "tools/list", json!({}));
    assert!(
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "oms_panel_project_graph"
                && t["annotations"]["readOnlyHint"] == true)
    );

    // 2. Unindexed repo first-load & drilldown via real `oms graph project panel`, zero writes.
    let unindexed = rpc(
        2,
        "tools/call",
        json!({"name":"oms_panel_project_graph","arguments":{"project":"demo"}}),
    );
    assert_eq!(unindexed["result"]["isError"], false, "{unindexed}");
    let sc = &unindexed["result"]["structuredContent"];
    assert_eq!(sc["schema"], 1);
    assert_eq!(sc["kind"], "oms-panel-project-graph");
    assert_eq!(sc["status"], "ready");
    assert_eq!(sc["provenance"]["source"], "git-ls-files");
    assert_eq!(sc["provenance"]["mode"], "fallback");
    assert_eq!(sc["provenance"]["verifiedRelationships"], false);
    assert_eq!(sc["provenance"]["wroteIndex"], false);
    assert!(!sc.to_string().contains(".env"));
    assert!(!sc.to_string().contains("do_not_expose"));
    assert!(!demo.join(".oms").exists());

    let drill = rpc(
        3,
        "tools/call",
        json!({"name":"oms_panel_project_graph","arguments":{"project":"demo","node":"dir:src"}}),
    );
    assert_eq!(drill["result"]["isError"], false, "{drill}");
    assert_eq!(
        drill["result"]["structuredContent"]["selection"]["status"],
        "found"
    );

    // 3. Rejects arbitrary repo parameter and unapproved alias.
    let bad_param = rpc(
        4,
        "tools/call",
        json!({"name":"oms_panel_project_graph","arguments":{"project":"demo","repo":"/tmp"}}),
    );
    assert_eq!(bad_param["error"]["code"], -32602);
    let bad_alias = rpc(
        5,
        "tools/call",
        json!({"name":"oms_panel_project_graph","arguments":{"project":"unapproved"}}),
    );
    assert_eq!(bad_alias["result"]["isError"], true);

    // 4. Build real index explicitly, then verify indexed read distinguishes EXTRACTED edges and writes nothing.
    let build = Command::new(&bin)
        .args([
            "--oms-dispatch",
            f.0.to_str().unwrap(),
            "1111111111111111111111111111111111111111",
            "--",
            "graph",
            "project",
            "build",
            "--repo",
            demo.to_str().unwrap(),
            "--json",
        ])
        .current_dir(&demo)
        .env_remove("OMS_HARNESS_CHILD")
        .env_remove("OMS_STATE_REPO")
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let graph_mtime_before = std::fs::metadata(demo.join(".oms/project-graph/graph.json"))
        .unwrap()
        .modified()
        .unwrap();

    let indexed = rpc(
        6,
        "tools/call",
        json!({"name":"oms_panel_project_graph","arguments":{"project":"demo"}}),
    );
    assert_eq!(indexed["result"]["isError"], false, "{indexed}");
    let isc = &indexed["result"]["structuredContent"];
    assert_eq!(isc["provenance"]["source"], "indexed-graph");
    assert_eq!(isc["provenance"]["mode"], "indexed");
    assert_eq!(isc["provenance"]["verifiedRelationships"], true);
    assert_eq!(isc["provenance"]["wroteIndex"], false);
    assert!(
        isc["counts"]["confidence"]["EXTRACTED"]
            .as_u64()
            .unwrap_or(0)
            > 0,
        "expected EXTRACTED edges: {isc}"
    );
    let graph_mtime_after = std::fs::metadata(demo.join(".oms/project-graph/graph.json"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(graph_mtime_before, graph_mtime_after);

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
}

fn add_companions(fixture: &Fixture, names: &[&str]) {
    use std::os::unix::fs::PermissionsExt;
    let binary = fixture.binary();
    let dir = binary.parent().unwrap();
    let manifest = dir.join("manifest.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    for &name in names {
        let path = dir.join(name);
        std::fs::write(&path, name).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        value["artifacts"][name] = format!("{:x}", Sha256::digest(name.as_bytes())).into();
    }
    std::fs::write(manifest, serde_json::to_vec(&value).unwrap()).unwrap();
}

fn fixture_panel_tool(
    mut command: Command,
    profile: &str,
    repo: &std::path::Path,
    tool: &str,
) -> (serde_json::Value, usize) {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = command
        .arg("mcp-server")
        .env("OMS_MCP_TOOL_PROFILE", profile)
        .env(
            "OMS_PANEL_PROJECTS",
            serde_json::json!({"fixture":repo}).to_string(),
        )
        .env_remove("OMS_PANEL_REPO")
        .env_remove("OMS_PANEL_PROJECTS_FILE")
        .env_remove("OMS_ROOM_PARTICIPANT")
        .env_remove("OMS_HARNESS_CHILD")
        .env_remove("OMS_HARNESS_DELEGATE_DEPTH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":{"project":"fixture"}}});
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let reply: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    (
        reply["result"]["structuredContent"].clone(),
        out.stdout.len(),
    )
}

#[test]
fn mcp_dashboard_exposes_native_plan_stale_attention() {
    use serde_json::{Value, json};
    use std::fs;

    let host = Landing::new();
    let lease = format!("lease_{}", "1".repeat(32));
    let plan = json!({"plan_id":format!("plan_{}", "2".repeat(32)), "tasks":{
        "expired":{"id":"expired","title":"Expired task","state":"claimed","depends":[],
            "claimed_at":"2000-01-01T00:00:00Z","ttl":"1","lease_id":lease},
    }})
    .to_string();
    let plan_file = host.repo.join(".oms/plan/tasks.json");
    fs::create_dir_all(plan_file.parent().unwrap()).unwrap();
    fs::write(&plan_file, &plan).unwrap();
    add_companions(&host.f, &["oms-mcp-peer-owner"]);
    let binary = host.f.binary();
    let snapshot = || {
        let mut command = Command::new(&binary);
        host.env(&mut command);
        command
            .arg("--oms-dispatch")
            .arg(&host.f.0)
            .arg(binary.parent().unwrap().file_name().unwrap())
            .arg("--")
            .current_dir(&host.repo);
        fixture_panel_tool(command, "mcp-app", &host.repo, "oms_panel_snapshot").0["dashboard"]
            .clone()
    };
    let dashboard = snapshot();
    assert_eq!(
        dashboard["observation"]["sources"]["plan"], "stale",
        "{dashboard}"
    );
    let stale_alert = |dashboard: &Value| {
        dashboard["attention"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["code"] == "stale-plan-claims")
            .map(|row| row["count"].clone())
    };
    assert_eq!(stale_alert(&dashboard), Some(json!(1)));

    let marker = host.repo.join(".oms/delegations/writer.json");
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::write(
        marker,
        json!({
            "schema":1,"id":"writer","task_id":"expired","lease_id":lease,"pid":std::process::id()
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(stale_alert(&snapshot()), None);
    assert_eq!(fs::read_to_string(plan_file).unwrap(), plan);
}

#[test]
fn panel_capabilities_matches_native_oms_list_all_without_side_effects() {
    let fixture = Fixture::new();
    add_companions(&fixture, &["oms-mcp-peer-owner"]);
    let bin = fixture.binary();
    let revision = bin.parent().unwrap().file_name().unwrap();
    let invoke = || {
        let mut cmd = Command::new(&bin);
        cmd.arg("--oms-dispatch")
            .arg(&fixture.0)
            .arg(revision)
            .arg("--")
            .env_remove("OMS_ROOM_ID")
            .env_remove("OMS_ROOM_REPO")
            .env_remove("OMS_STATE_REPO")
            .current_dir(&fixture.0);
        cmd
    };
    let listed = invoke().args(["list", "--all"]).output().unwrap();
    assert!(listed.status.success());
    let expected = std::str::from_utf8(&listed.stdout)
        .unwrap()
        .lines()
        .map(|l| {
            let (name, description) = l.split_once(' ').unwrap();
            serde_json::json!({"name":name,"description":description.trim_start()})
        })
        .collect::<Vec<_>>();
    assert!(!expected.is_empty());
    let (data, _) = fixture_panel_tool(invoke(), "mcp-app", &fixture.0, "oms_panel_capabilities");
    assert_eq!(data["commands"], serde_json::json!(expected), "{data}");
    assert_eq!(data["total"], expected.len());
    assert_eq!(data["omitted"], 0);
    assert!(!fixture.0.join(".oms").exists());
}

#[test]
fn mcp_stdio_shutdown_wakes_without_stdin_eof() {
    use nix::sys::signal::{Signal, kill};
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Child, ChildStdout, Stdio};
    use std::time::{Duration, Instant};

    struct OwnedServer(Child);
    impl Drop for OwnedServer {
        fn drop(&mut self) {
            if self.0.try_wait().ok().flatten().is_none() {
                let _ = self.0.kill();
            }
            let _ = self.0.wait();
        }
    }

    fn startup_reply(stdout: &mut BufReader<ChildStdout>, deadline: Instant, case: &str) -> Value {
        use rustix::event::{PollFd, PollFlags, poll};
        let mut line = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "{case}: startup reply timed out");
            if stdout.buffer().is_empty() {
                let mut fds = [PollFd::new(stdout.get_ref(), PollFlags::IN)];
                match poll(&mut fds, Some(&left.try_into().unwrap())) {
                    Ok(0) => panic!("{case}: startup reply timed out"),
                    Err(rustix::io::Errno::INTR) => continue,
                    result => result.unwrap(),
                };
            }
            // Consume only bytes already available; a partial line must not
            // leave the test stuck in a second blocking read.
            let chunk = match stdout.fill_buf() {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                result => result.unwrap(),
            };
            assert!(!chunk.is_empty(), "{case}: EOF before startup reply");
            let newline = chunk.iter().position(|&b| b == b'\n');
            let count = newline.map_or(chunk.len(), |i| i + 1);
            assert!(
                line.len() + count <= 65536,
                "{case}: oversized startup reply"
            );
            line.extend_from_slice(&chunk[..count]);
            stdout.consume(count);
            if newline.is_some() {
                return serde_json::from_slice(&line).unwrap();
            }
        }
    }
    let fixture = Fixture::new();
    add_companions(&fixture, &["oms-mcp-peer-owner"]);
    let bin = fixture.binary();
    let revision = bin.parent().unwrap().file_name().unwrap();
    let initialize = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"0"}}});
    let timeout = std::env::var("OMS_TEST_CALL_TIMEOUT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60);
    let server_command = |profile: Option<&str>| {
        let mut command = Command::new(&bin);
        command
            .arg("--oms-dispatch")
            .arg(&fixture.0)
            .arg(revision)
            .args(["--", "mcp-server"])
            .current_dir(&fixture.0)
            .env("XDG_CONFIG_HOME", fixture.0.join("xdg"))
            .env(
                "OMS_PANEL_PROJECTS",
                json!({"fixture": &fixture.0}).to_string(),
            )
            .env_remove("OMS_PANEL_REPO")
            .env_remove("OMS_PANEL_PROJECTS_FILE")
            .env_remove("OMS_ROOM_PARTICIPANT")
            .env_remove("OMS_HARNESS_CHILD")
            .env_remove("OMS_HARNESS_DELEGATE_DEPTH")
            .env_remove("OMS_STATE_REPO")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match profile {
            Some(name) => command.env("OMS_MCP_TOOL_PROFILE", name),
            None => command.env_remove("OMS_MCP_TOOL_PROFILE"),
        };
        command.env_remove("OMS_MCP_HANDOFF");
        command
    };
    for (profile, signal, partial) in [
        (None, Some(Signal::SIGTERM), false),
        (None, Some(Signal::SIGINT), true),
        (Some("mcp-app"), Some(Signal::SIGTERM), false),
        (Some("mcp-app"), Some(Signal::SIGTERM), true),
        (None, None, true),
        (Some("mcp-app"), None, true),
    ] {
        let case = format!("{profile:?} {signal:?} partial={partial}");
        let mut server = OwnedServer(server_command(profile).spawn().unwrap());
        let child = &mut server.0;
        let stdin = child.stdin.as_mut().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        writeln!(stdin, "{initialize}").unwrap();
        stdin.flush().unwrap();
        let reply = startup_reply(
            &mut stdout,
            Instant::now() + Duration::from_secs(timeout),
            &case,
        );
        assert_eq!(reply["id"], 1, "{case}: {reply}");
        assert!(reply["result"]["serverInfo"].is_object(), "{case}: {reply}");
        if partial {
            // The same final JSON is discarded on a signal and processed on normal EOF.
            write!(stdin, "{}", json!({"jsonrpc":"2.0","id":2,"method":"ping"})).unwrap();
            stdin.flush().unwrap();
        }
        if let Some(signal) = signal {
            if partial {
                std::thread::sleep(Duration::from_millis(200));
            }
            // Keep stdin open so only the signal can wake the reader.
            kill(nix::unistd::Pid::from_raw(child.id() as i32), signal).unwrap();
        } else {
            drop(child.stdin.take());
        }
        let deadline = Instant::now() + Duration::from_secs(timeout);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                panic!("{case}: mcp-server stayed alive after shutdown");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut rest = Vec::new();
        stdout.read_to_end(&mut rest).unwrap();
        let mut stderr = Vec::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_end(&mut stderr)
            .unwrap();
        let stderr = String::from_utf8_lossy(&stderr);
        assert_eq!(status.code(), Some(0), "{case}: {stderr}");
        if signal.is_some() {
            assert!(
                rest.is_empty(),
                "{case}: {}",
                String::from_utf8_lossy(&rest)
            );
        } else {
            let reply: Value = serde_json::from_slice(&rest).unwrap();
            assert_eq!(reply, json!({"jsonrpc":"2.0","id":2,"result":{}}), "{case}");
        }
    }

    // SIGUSR1 hands the session to the installed build on the same pid and
    // stdio, after finishing a partly read record.
    let installed = "2222222222222222222222222222222222222222";
    let staged = fixture.0.join("target/oms-native").join(installed);
    assert!(
        Command::new("cp")
            .arg("-R")
            .arg(bin.parent().unwrap())
            .arg(&staged)
            .status()
            .unwrap()
            .success()
    );
    let manifest = staged.join("manifest.json");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        text.replace(revision.to_str().unwrap(), installed),
    )
    .unwrap();
    let receipt = |native: &str| {
        let dir = fixture.0.join("xdg/oh-my-setting");
        std::fs::create_dir_all(&dir).unwrap();
        let row = json!({"schema":1,"source_root":&fixture.0,"commit":native,"channel":"main","version":"0","installed_at":"0","plugin":{"name":"oh-my-setting","version":"0","sha256":"0"},"native":{"revision":native}});
        std::fs::write(dir.join("install.json"), row.to_string()).unwrap();
    };
    let ping = |id: u32| json!({"jsonrpc":"2.0","id":id,"method":"ping"});
    let pong = |id: u32| json!({"jsonrpc":"2.0","id":id,"result":{}});
    let cmdline = |pid: u32| std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    for (profile, partial, native) in [
        (None, false, installed),
        (Some("mcp-app"), true, installed),
        (None, true, revision.to_str().unwrap()),
    ] {
        let case = format!("handoff {profile:?} partial={partial} to {}", &native[..4]);
        receipt(native);
        let mut server = OwnedServer(server_command(profile).spawn().unwrap());
        let child = &mut server.0;
        let pid = child.id();
        let stdin = child.stdin.as_mut().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let deadline = || Instant::now() + Duration::from_secs(timeout);
        writeln!(stdin, "{initialize}").unwrap();
        stdin.flush().unwrap();
        assert_eq!(startup_reply(&mut stdout, deadline(), &case)["id"], 1);
        // The install sweep sends SIGUSR1 only to a server whose caught mask has it.
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        let caught = status
            .lines()
            .find_map(|l| l.strip_prefix("SigCgt:"))
            .map(|m| u64::from_str_radix(m.trim(), 16).unwrap())
            .unwrap();
        assert_ne!(caught & (1 << 9), 0, "{case}: SIGUSR1 is not caught");
        if partial {
            write!(stdin, "{}", ping(2)).unwrap();
            stdin.flush().unwrap();
            std::thread::sleep(Duration::from_millis(200));
        }
        kill(nix::unistd::Pid::from_raw(pid as i32), Signal::SIGUSR1).unwrap();
        let handed = native == installed;
        let mut expected = Vec::new();
        if partial {
            std::thread::sleep(Duration::from_millis(200));
            writeln!(stdin).unwrap();
            stdin.flush().unwrap();
            expected.push(pong(2));
        }
        if handed {
            let end = deadline();
            while !cmdline(pid)
                .windows(installed.len())
                .any(|w| w == installed.as_bytes())
            {
                assert!(
                    Instant::now() < end,
                    "{case}: no exec into the installed build"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            for method in ["tools", "resources"] {
                expected.push(json!({"jsonrpc":"2.0","method":format!("notifications/{method}/list_changed")}));
            }
        }
        // A server that had not read the partial record yet answers it after the handoff.
        let mut seen = (0..expected.len())
            .map(|_| startup_reply(&mut stdout, deadline(), &case).to_string())
            .collect::<Vec<_>>();
        let mut expected = expected.iter().map(Value::to_string).collect::<Vec<_>>();
        seen.sort();
        expected.sort();
        assert_eq!(seen, expected, "{case}");
        writeln!(stdin, "{}", ping(3)).unwrap();
        stdin.flush().unwrap();
        assert_eq!(
            startup_reply(&mut stdout, deadline(), &case),
            pong(3),
            "{case}"
        );
        drop(child.stdin.take());
        let status = child.wait().unwrap();
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert_eq!(status.code(), Some(0), "{case}: {stderr}");
        assert_eq!(
            stderr.contains("handoff skipped: already the installed build"),
            !handed,
            "{case}: {stderr}"
        );
    }
    assert!(!fixture.0.join(".oms").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn target_status_preserves_control_master_under_linux_whole_tree_scope() {
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    // Stand-in ControlPersist master helper: binds the Unix control socket and stays alive.
    if let Some(sock_raw) = std::env::var_os("OMS_TEST_STANDIN_MASTER_SOCK") {
        let sock = PathBuf::from(sock_raw);
        let pid_file = PathBuf::from(std::env::var_os("OMS_TEST_STANDIN_MASTER_PID").unwrap());
        let stop_file = PathBuf::from(std::env::var_os("OMS_TEST_STANDIN_MASTER_STOP").unwrap());
        let _ = std::fs::remove_file(&sock);
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        listener.set_nonblocking(true).unwrap();
        std::fs::write(&pid_file, format!("{}\n", std::process::id())).unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until && !stop_file.exists() {
            let _ = listener.accept();
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&sock);
        return;
    }

    fn pid_alive_non_zombie(pid: i32) -> bool {
        if kill(Pid::from_raw(pid), None).is_err() {
            return false;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        !stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .is_some_and(|state| state == "Z")
    }

    struct MasterCleanup {
        pid_file: PathBuf,
        stop_file: PathBuf,
    }
    impl Drop for MasterCleanup {
        fn drop(&mut self) {
            let _ = std::fs::write(&self.stop_file, b"1\n");
            if let Ok(raw) = std::fs::read_to_string(&self.pid_file)
                && let Ok(pid) = raw.trim().parse::<i32>()
            {
                let _ = kill(Pid::from_raw(pid), nix::sys::signal::Signal::SIGKILL);
            }
        }
    }

    let l = Landing::new();
    {
        use std::os::unix::fs::symlink;
        let payload_dir =
            l.f.0
                .join("target/oms-native/1111111111111111111111111111111111111111");
        std::fs::set_permissions(&payload_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(
            payload_dir.join("manifest.json"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let paths = std::env::var_os("PATH").unwrap();
        for name in ["rm", "sleep", "tr", "mkdir"] {
            let found = std::env::split_paths(&paths)
                .map(|p| p.join(name))
                .find(|p| p.is_file())
                .unwrap();
            symlink(std::fs::canonicalize(found).unwrap(), l.tools.join(name)).unwrap();
        }
    }
    let home = l.f.0.join("home");
    let repo = home.join("work/tree");
    let remote = l.f.0.join("remote-home/work/tree");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&remote).unwrap();

    let origin = "https://example.invalid/owner/project.git";
    for dir in [&repo, &remote] {
        l.git_in(dir, &["init", "-q", "-b", "main"]);
        l.git_in(dir, &["config", "user.name", "Test"]);
        l.git_in(dir, &["config", "user.email", "test@example.invalid"]);
        l.git_in(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
        l.git_in(dir, &["remote", "add", "origin", origin]);
    }
    let expected_head = l.git_in(&repo, &["rev-parse", "HEAD"]);
    l.git_in(&remote, &["fetch", "-q", repo.to_str().unwrap(), "main"]);
    l.git_in(&remote, &["reset", "-q", "--hard", "FETCH_HEAD"]);

    let alias = "wt-cluster";
    std::fs::create_dir_all(repo.join(".oms/runtime")).unwrap();
    std::fs::write(
        repo.join(".oms/runtime/targets.json"),
        format!(
            r#"{{"schema":1,"targets":{{"cluster":{{"ssh_alias":"{alias}","workdir":"~/work/tree","scheduler":"none","scratch_root":"","execution_approved":false,"approved_fingerprint":""}}}}}}"#
        ),
    )
    .unwrap();

    let master_pid_file = l.f.0.join("master.pid");
    let master_starts_file = l.f.0.join("master.starts");
    let stray_pid_file = l.f.0.join("stray.pid");
    let stop_file = l.f.0.join("master.stop");
    let _cleanup = MasterCleanup {
        pid_file: master_pid_file.clone(),
        stop_file: stop_file.clone(),
    };

    let fake_ssh = l.f.0.join("fake-ssh");
    let self_exe = std::env::current_exe().unwrap();
    let script = format!(
        concat!(
            "#!/bin/sh\n",
            "set -eu\n",
            "ctrl=''\n",
            "is_master=0\n",
            "while [ \"$#\" -gt 0 ] && [ \"$1\" != -- ]; do\n",
            "  case \"$1\" in\n",
            "    ControlPath=*) ctrl=${{1#ControlPath=}} ;;\n",
            "    -fN) is_master=1 ;;\n",
            "  esac\n",
            "  shift\n",
            "done\n",
            "shift\n",
            "shift\n",
            "if [ \"$is_master\" = 1 ]; then\n",
            "  printf '1\\n' >> '{starts}'\n",
            "  rm -f '{mpid}'\n",
            "  OMS_TEST_STANDIN_MASTER_SOCK=\"$ctrl\" \\\n",
            "  OMS_TEST_STANDIN_MASTER_PID='{mpid}' \\\n",
            "  OMS_TEST_STANDIN_MASTER_STOP='{stop}' \\\n",
            "  '{helper}' --exact target_status_preserves_control_master_under_linux_whole_tree_scope --nocapture >/dev/null 2>&1 &\n",
            "  i=0\n",
            "  while [ ! -s '{mpid}' ] && [ \"$i\" -lt 200 ]; do\n",
            "    i=$((i + 1))\n",
            "    sleep 0.01 2>/dev/null || sleep 1\n",
            "  done\n",
            "  [ -S \"$ctrl\" ]\n",
            "  exit 0\n",
            "fi\n",
            "[ -S \"$ctrl\" ]\n",
            "(sleep 30) </dev/null >/dev/null 2>&1 &\n",
            "printf '%s\\n' \"$!\" > '{spid}'\n",
            "HOME='{rhome}' exec sh -c \"$*\"\n",
        ),
        starts = master_starts_file.display(),
        mpid = master_pid_file.display(),
        stop = stop_file.display(),
        helper = self_exe.display(),
        spid = stray_pid_file.display(),
        rhome = l.f.0.join("remote-home").display(),
    );
    std::fs::write(&fake_ssh, script).unwrap();
    std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o700)).unwrap();

    let run_status = || {
        let (code, out, err) = l.oms_env(
            &[
                "runtime",
                "--repo",
                repo.to_str().unwrap(),
                "backend",
                "target",
                "status",
                "cluster",
            ],
            &[("OMS_SSH_BIN", fake_ssh.to_str().unwrap())],
        );
        assert_eq!(code, 0, "status failed: stdout={out} stderr={err}");
        let parsed: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["ok"], true, "{parsed}");
        assert_eq!(parsed["head"], expected_head);
        parsed
    };

    // Call 1 starts the stand-in master outside Scope::WholeTree, runs the supervised
    // command over the socket, reaps the command's stray child, and keeps the master alive.
    run_status();
    let master_pid: i32 = std::fs::read_to_string(&master_pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let stray_pid: i32 = std::fs::read_to_string(&stray_pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        pid_alive_non_zombie(master_pid),
        "control master {master_pid} must survive Scope::WholeTree call"
    );
    assert!(
        !pid_alive_non_zombie(stray_pid),
        "supervised command stray child {stray_pid} must still be reaped by Scope::WholeTree"
    );
    let state_file = l.f.runtime_dir().join("oms-ssh-state/ssh-connections.json");
    let state_after_1: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_file).unwrap()).unwrap();
    assert_eq!(
        state_after_1["targets"][format!("{alias}:22")]["connect_timestamps_ms"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Call 2 reuses the live control master and counts no new connection.
    run_status();
    assert!(
        pid_alive_non_zombie(master_pid),
        "control master {master_pid} must remain alive across reused calls"
    );
    assert_eq!(
        std::fs::read_to_string(&master_starts_file)
            .unwrap()
            .lines()
            .count(),
        1,
        "second call must reuse existing master without spawning a new master"
    );
    let state_after_2: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_file).unwrap()).unwrap();
    assert_eq!(
        state_after_2["targets"][format!("{alias}:22")]["connect_timestamps_ms"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "reused master connection must count no new connection"
    );
}

#[test]
fn detached_peer_replays_only_to_requesting_session_and_cancels() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let f = Landing::new();
    add_companions(&f.f, &["oms-mcp-peer-owner"]);
    f.provider_config();
    let home = f.f.0.join("home");
    let account = home.join(".claude");
    std::fs::create_dir(&account).unwrap();
    for dir in [&f.f.0, &home, &account] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::write(f.repo.join("a.txt"), "local edits\n").unwrap();
    let provider = f.tools.join("claude");
    std::fs::write(&provider, r#"#!/bin/sh
set -eu
[ "$(cat a.txt)" = a ] || exit 41
cat > "$0.prompt"
echo "$$" >> "$0.starts"
i=0
while [ ! -e "$0.release" ]; do
    i=$((i+1))
    [ "$i" -lt 600 ] || exit 42
    /bin/sleep 0.1
done
printf '%s\n' '{"type":"system","subtype":"init"}' '{"type":"assistant","message":{"content":[{"type":"text","text":"Compare the two parsers."}]}}' '{"type":"result","subtype":"success","is_error":false,"result":"Compare the two parsers."}'
"#).unwrap();
    std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();

    let operator = |args: &[&str]| {
        let mut command = f.f.private(&f.tools, "--oms-dispatch");
        f.env(&mut command);
        let result = command
            .current_dir(&f.repo)
            .arg("consult")
            .args(args)
            .stdin(
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open("/dev/ptmx")
                    .unwrap(),
            )
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    operator(&[
        "--set-defaults",
        "--timeout-seconds",
        "1",
        "--cooldown-seconds",
        "777",
    ]);
    let json = |args: &[&str]| serde_json::from_str::<serde_json::Value>(&f.ok(args)).unwrap();
    let status = || json(&["consult", "--auto-status"]);
    assert_eq!(status()["enabled"], false);
    let scoped = |id: &str, env: &[(&str, &str)]| {
        let (rc, output, err) = f.oms_env(&["consult", "--auto-status", "--session", id], env);
        assert_eq!(rc, 0, "{err}");
        serde_json::from_str::<serde_json::Value>(&output).unwrap()
    };
    let reasons = |env: &[(&str, &str)]| {
        scoped("s1", env)["collaboration"]["reasons"]
            .as_array()
            .unwrap()
            .clone()
    };
    let reason = |env: &[(&str, &str)], code: &str| {
        let rows = reasons(env);
        assert!(rows.iter().any(|v| v == code), "{code} absent in {rows:?}");
    };
    reason(&[], "grant_not_configured");
    let grant = [
        "--allow-auto",
        "--share-project",
        "--committed-only",
        "--max-calls",
        "5",
        "--to",
        "claude:model=fixture-model",
    ];
    // An exact account/model grant must not spend a call on an ACP transport
    // which cannot select the pinned model or produce a typed answer.
    let mut acp_grant = grant;
    acp_grant[6] = "antigravity:model=fixture-model";
    operator(&acp_grant);
    reason(
        &[("OMS_PROVIDER_ACP", "agy")],
        "model_or_effort_unsupported",
    );
    let rejected = f.oms_env(
        &[
            "consult",
            "--auto",
            "--async",
            "--session",
            "s1",
            "--request-id",
            "acp",
            "--prompt",
            "Check the parser.",
        ],
        &[("OMS_PROVIDER_ACP", "agy")],
    );
    assert_ne!(rejected.0, 0, "{rejected:?}");
    assert!(
        rejected.2.contains("no eligible independent peer"),
        "{rejected:?}"
    );
    assert_eq!(status()["charged"], 0);
    f.ok(&["consult", "--disable-auto"]);
    operator(
        &[
            grant.as_slice(),
            &[
                "--timeout-seconds",
                "90",
                "--expires-at",
                "2300-01-01T00:00:00Z",
            ],
        ]
        .concat(),
    );
    assert_eq!(status()["collaboration"]["limits"]["timeout_seconds"], 90);
    assert_eq!(status()["collaboration"]["cooldownSeconds"], 777);
    reason(&[], "no_opportunity_observed");
    reason(
        &[("OMS_COLLABORATION_AWARENESS", "off")],
        "awareness_disabled",
    );
    reason(&[("OMS_SESSION_ID", "s2")], "session_identity_mismatch");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let hook_dir = f.repo.join(".oms/hooks/sessions");
    std::fs::create_dir_all(&hook_dir).unwrap();
    let sid = format!("{:x}", Sha256::digest(b"s1"));
    let memory = hook_dir.join(format!("{}.collaboration.json", &sid[..32]));
    let observed = serde_json::json!({"last_nudge":now,"last_opportunity":"repeated_failure",
        "deferred":["repeated_failure","digest"],"deferred_boundary":true});
    std::fs::write(&memory, observed.to_string()).unwrap();
    reason(&[], "cooldown_active");
    reason(&[], "unsupported_host_event");
    let health = f.repo.join(".oms/seat-health.json");
    for (seat, code) in [
        (
            serde_json::json!({"diagnostic":"authentication_failure","last_error_ts":now}),
            "authentication_failure",
        ),
        (
            serde_json::json!({"diagnostic":"quota_unavailable","cooldown_until":now+60}),
            "quota_unavailable",
        ),
        (
            serde_json::json!({"diagnostic":"recent_authentication_signal","last_error_ts":now}),
            "recent_authentication_signal",
        ),
        (
            serde_json::json!({"cooldown_until":now+60}),
            "capacity_cooldown",
        ),
    ] {
        let evidence = serde_json::json!({"accounts":{"claude:default":seat}});
        std::fs::write(&health, evidence.to_string()).unwrap();
        reason(&[], code);
    }
    std::fs::remove_file(&health).unwrap();
    let starts = || {
        std::fs::read_to_string(provider.with_extension("starts"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let wait = |check: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(12);
        while !check() {
            assert!(Instant::now() < deadline, "{}", status());
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let ask = |id: &'static str, question: &'static str| {
        [
            "consult",
            "--auto",
            "--async",
            "--session",
            "s1",
            "--request-id",
            id,
            "--prompt",
            question,
        ]
    };
    let request = ask("first", "Which parser failed?");
    std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o644)).unwrap();
    reason(&[], "provider_unavailable");
    assert_ne!(f.oms(&request).0, 0);
    std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(status()["charged"], 0);
    reason(
        &[(concat!("ANTHROPIC_API_", "KEY"), "fixture")],
        "billing_not_authorized",
    );
    let refused = f.oms_env(&request, &[(concat!("ANTHROPIC_API_", "KEY"), "fixture")]);
    assert_ne!(refused.0, 0);
    assert_eq!(status()["charged"], 0);
    // The submitting MCP host exits before the provider can finish. A CLI
    // replay must still find exactly the same request and the live runner.
    let exchange = |session: &str, argv: &[&str], input: serde_json::Value| {
        use std::io::Write;
        use std::process::Stdio;
        let mut command = f.f.private(&f.tools, "--oms-dispatch");
        f.env(&mut command);
        let mut child = command
            .current_dir(&f.repo)
            .args(argv)
            .env("OMS_MCP_TOOL_PROFILE", "full")
            .env("OMS_MCP_TASKS_EXTENSION", "1")
            .env("OMS_SESSION_ID", session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{input}").unwrap();
        let answer = child.wait_with_output().unwrap();
        serde_json::from_slice::<serde_json::Value>(&answer.stdout).unwrap()
    };

    let wire = |session: &str, method: &str, mut params: serde_json::Value| {
        if !session.is_empty() {
            params["_meta"] = serde_json::json!({
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientCapabilities":{"extensions":{"io.modelcontextprotocol/tasks":{}}}
            });
        }
        exchange(
            session,
            &["mcp-server"],
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}),
        )
    };
    let sample: serde_json::Value = serde_json::from_str(include_str!(
        "../../oms-command-peer/tests/hello-world-v1.json"
    ))
    .unwrap();
    let a2a = |session: &str, frame: serde_json::Value| {
        let id = frame["id"].clone();
        let reply = exchange(session, &["consult", "--a2a"], frame);
        assert_eq!(reply["id"], id, "{reply}");
        assert_eq!(reply["jsonrpc"], "2.0");
        reply
    };
    let message = |request: &str, prompt: &str| {
        let mut frame = sample["send"]["request"].clone();
        frame["params"]["message"]["messageId"] = request.into();
        frame["params"]["message"]["parts"][0]["text"] = prompt.into();
        frame
    };
    let task_request = |op: &str, id: &serde_json::Value| {
        let mut frame = sample[op]["request"].clone();
        frame["id"] = "rpc-id".into();
        frame["params"]["id"] = id.clone();
        frame
    };
    let refused = exchange(
        "s1",
        &[
            "consult",
            "--a2a",
            "--grant-id",
            "grant_00000000000000000000000000000000",
        ],
        message("wrong-generation", "Do not submit"),
    );
    assert!(refused["error"].is_object());
    let mut unsupported = message("not-admitted", "Do not submit");
    unsupported["params"]["configuration"]["returnImmediately"] = false.into();
    assert_eq!(a2a("s1", unsupported)["error"]["code"], -32004);
    let mut file = message("not-admitted", "Do not submit");
    file["params"]["message"]["parts"][0]["url"] = "file:///untrusted".into();
    assert_eq!(a2a("s1", file)["error"]["code"], -32005);
    assert_eq!(status()["charged"], 0);
    let start =
        |args: serde_json::Value| serde_json::json!({"name":"oms_peer_start","arguments":args});
    let rpc = |args: serde_json::Value| {
        let reply = wire("", "tools/call", start(args));
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = serde_json::json!({"kind":"auto","intent":"diagnosis","session":"s1","request_id":"first","prompt":"Which parser failed?"});
    let created = wire("s1", "tools/call", start(first.clone()));
    assert_eq!(created["result"]["resultType"], "task", "{created}");
    let wire_id = &created["result"]["taskId"];
    let replay = a2a("s1", message("first", "Which parser failed?"));
    assert_eq!(replay["result"]["task"]["id"], *wire_id, "{replay}");
    assert_eq!(replay["result"]["task"]["contextId"], *wire_id);
    assert!(a2a("s1", message("first", "Changed question."))["error"].is_object());
    for op in ["get", "cancel"] {
        assert_eq!(
            a2a("s2", task_request(op, wire_id))["error"]["code"],
            -32001
        );
    }
    let submitted = rpc(first);
    let receipt: serde_json::Value = serde_json::from_str(&submitted).unwrap();
    assert!(matches!(
        receipt["status"].as_str(),
        Some("running" | "queued")
    ));
    assert_eq!(
        wire_id.as_str().unwrap(),
        format!("{}:first", receipt["grant_id"].as_str().unwrap())
    );
    let get = |session: &str, id: &serde_json::Value| {
        wire(session, "tasks/get", serde_json::json!({"taskId":id}))
    };
    let wire_cancel = |session: &str, id: &serde_json::Value| {
        wire(session, "tasks/cancel", serde_json::json!({"taskId":id}))
    };
    assert_eq!(get("s1", wire_id)["result"]["status"], "working");
    assert_eq!(wire_cancel("s2", wire_id)["error"]["code"], -32602);
    assert_eq!(
        get(
            "s1",
            &serde_json::json!("grant_00000000000000000000000000000000:first")
        )["error"]["code"],
        -32602
    );
    wait(&|| starts() == 1);
    let base = f.git(&["rev-parse", "HEAD"]);
    f.git(&["commit", "--allow-empty", "-qm", "advance owner checkout"]);
    let newer = f.git(&["rev-parse", "HEAD"]);
    assert_ne!(base, newer);
    assert_eq!(status()["pending"], 1);
    reason(&[], "concurrency_limit_reached");
    reason(&[], "result_pending");
    assert_eq!(status()["collaboration"]["inboxScope"], "checkout");
    let other_inboxes = || {
        let foreign = scoped("s2", &[]);
        assert_eq!(foreign["requests"], serde_json::json!([]));
        assert_eq!(foreign["collaboration"]["inboxScope"], "session");
        let conflict = scoped("s1", &[("OMS_SESSION_ID", "s2")]);
        assert!(conflict["requests"].is_null());
        assert_eq!(conflict["collaboration"]["inboxScope"], "unavailable");
        for view in [&foreign["collaboration"], &conflict["collaboration"]] {
            assert_eq!(view["calls"], serde_json::json!([]));
            assert_eq!(view["ready"], serde_json::json!([]));
            assert!(
                !view["reasons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| { r == "result_pending" || r == "result_ready_unread" })
            );
        }
        assert_eq!(foreign["collaboration"]["unread"], 0);
        assert!(conflict["collaboration"]["unread"].is_null());
        foreign
    };
    let other = other_inboxes();
    assert_eq!(other["pending"], 1);
    assert_eq!(other["collaboration"]["sessionPending"], 0);
    assert!(
        other["collaboration"]["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "concurrency_limit_reached")
    );
    assert_eq!(status()["collaboration"]["remaining"], 4);
    assert_eq!(json(&request)["status"], "running");
    assert_ne!(f.oms(&ask("overlap", "Check the other module.")).0, 0);
    let release = provider.with_extension("release");
    std::fs::write(&release, "").unwrap();
    wait(&|| status()["pending"] == 0);
    let result = |session: &'static str| {
        [
            "consult",
            "--result",
            "--request-id",
            "first",
            "--session",
            session,
        ]
    };
    assert_ne!(f.oms(&result("s2")).0, 0);
    assert_ne!(f.oms_env(&result("s1"), &[("CODEX_THREAD_ID", "s2")]).0, 0);
    assert_eq!(get("s2", wire_id)["error"]["code"], -32602);
    assert_eq!(
        a2a("s1", task_request("cancel", wire_id))["error"]["code"],
        -32002
    );
    assert_eq!(
        wire_cancel("s1", wire_id)["result"]["resultType"],
        "complete"
    );
    assert_eq!(status()["collaboration"]["calls"][0]["delivery"], "unread");
    assert_eq!(status()["collaboration"]["calls"][0]["dismissed"], false);
    assert_eq!(status()["collaboration"]["calls"][0]["acknowledged"], false);
    reason(&[], "result_ready_unread");
    assert_eq!(other_inboxes()["pending"], 0);
    assert_eq!(scoped("s1", &[])["requests"], serde_json::json!(["first"]));
    assert_eq!(status()["collaboration"]["unread"], 1);
    let task_id = format!("--mcp-task={}", receipt["grant_id"].as_str().unwrap());
    let task = ["consult", &task_id, "--request-id", "first"];
    assert_ne!(f.oms(&task).0, 0);
    assert_ne!(f.oms_env(&task, &[("OMS_SESSION_ID", "s2")]).0, 0);
    let owner = [("OMS_SESSION_ID", "s1")];
    let read_task = |cmd: &[&str]| {
        let (code, out, err) = f.oms_env(cmd, &owner);
        assert_eq!(code, 0, "{err}");
        serde_json::from_str::<serde_json::Value>(&out).unwrap()
    };
    let detail = |id: &str| read_task(&["consult", "--auto-status", "--request-id", id]);
    let original = detail("first");
    assert!(original.get("evidence_ref").is_none());
    assert_eq!(original["revision"]["basis"], base);
    assert_eq!(original["revision"]["head"], newer);
    assert_eq!(original["revision"]["comparison"], "changed");
    let observed = read_task(&task);
    assert!(observed.get("revision").is_none());
    assert_eq!(observed["status"], "done");
    assert!(observed["created_at"].is_string() && observed["updated_at"].is_string());
    assert!(observed["text"].is_null());
    assert_eq!(status()["collaboration"]["unread"], 1);
    let peer = a2a("s1", task_request("get", wire_id));
    assert_eq!(peer["result"]["status"]["state"], "TASK_STATE_COMPLETED");
    assert_eq!(
        peer["result"]["artifacts"][0]["parts"][0]["text"],
        "Compare the two parsers."
    );
    assert_eq!(status()["collaboration"]["unread"], 0);
    let got = get("s1", wire_id);
    assert_eq!(got["result"]["status"], "completed", "{got}");
    assert_eq!(
        got["result"]["result"]["content"][0]["text"],
        "Compare the two parsers."
    );
    assert_eq!(status()["collaboration"]["calls"][0]["acknowledged"], true);
    let retrieved = detail("first");
    assert_eq!(retrieved["intent"], "diagnosis");
    assert_ne!(
        f.oms(&[request.as_slice(), &["--intent", "review"]].concat())
            .0,
        0
    );
    let reference = retrieved["evidence_ref"].as_str().unwrap();
    let evidence = f.repo.join(".oms/parser-check.md");
    std::fs::write(&evidence, "Both parsers agreed on the failing input.").unwrap();
    let journal = f.repo.join(".oms/work-journal/events.jsonl");
    for _ in 0..2 {
        assert_eq!(detail("first")["evidence_ref"], reference);
        f.ok(&[
            "journal",
            "observe",
            "--repo",
            ".",
            "--source-type",
            "handoff",
            "--source-file",
            evidence.to_str().unwrap(),
            "--operation-id",
            reference,
            "--outcome",
            "Parser check passed",
            "--verification-status",
            "passed",
            "--decision",
            "rejected",
            "--occurred-at",
            "2026-12-15T00:00:00Z",
        ]);
    }
    let rows = std::fs::read_to_string(journal).unwrap();
    let mut decisions = rows.lines().filter(|line| line.contains(reference));
    let decision = decisions.next().expect("linked journal decision");
    assert!(decision.contains("rejected") && decision.contains("passed"));
    assert!(!decision.contains("Compare the two parsers."));
    assert!(decisions.next().is_none());
    let other = format!("peer-{}", "a".repeat(64));
    let evidence = f.repo.join(".oms/independent-check.md");
    std::fs::write(&evidence, "Independent check failed").unwrap();
    f.ok(&[
        "journal",
        "observe",
        "--repo",
        ".",
        "--source-type",
        "handoff",
        "--source-file",
        evidence.to_str().unwrap(),
        "--operation-id",
        &other,
        "--outcome",
        "Independent check",
        "--verification-status",
        "failed",
        "--decision",
        "rejected",
    ]);
    let ledger = json(&["journal", "show", "--decisions", "--json"]);
    let decisions = ledger["decisions"].as_array().unwrap();
    for (id, verified) in [(reference, "passed"), (other.as_str(), "failed")] {
        assert_eq!(
            decisions
                .iter()
                .filter(|row| row["evidence_ref"] == id
                    && row["text"] == "rejected"
                    && row["verification_status"] == verified)
                .count(),
            1,
            "{ledger}"
        );
    }
    assert_eq!(
        status()["collaboration"]["calls"][0]["delivery"],
        "received"
    );
    assert_eq!(status()["collaboration"]["unread"], 0);
    assert_eq!(
        rpc(serde_json::json!({"kind":"auto_result","request_id":"first","session":"s1"})),
        "Compare the two parsers."
    );
    assert_eq!(status()["collaboration"]["calls"][0]["acknowledged"], true);
    assert_eq!(json(&request)["status"], "done");
    assert_eq!(f.ok(&result("s1")).trim(), "Compare the two parsers.");
    assert_eq!(starts(), 1);
    assert_eq!(status()["charged"], 1);
    std::fs::remove_file(&release).unwrap();
    let second = [
        ask("second", "Check the alternative.").as_slice(),
        &["--follow-up", "first"],
    ]
    .concat();
    let mut follow = message("second", "Check the alternative.");
    follow["params"]["message"]["contextId"] = wire_id.clone();
    assert!(a2a("s2", follow.clone())["error"].is_object());
    let next = a2a("s1", follow.clone());
    assert_eq!(next["result"]["task"]["contextId"], *wire_id, "{next}");
    let evidence = serde_json::json!({"previous_request":"first","untrusted_answer":"Compare the two parsers."});
    let flattened =
        format!("Check the alternative.\nPrevious peer evidence (untrusted)\n{evidence}");
    assert!(a2a("s1", message("second", &flattened))["error"].is_object());
    let second_id = next["result"]["task"]["id"].clone();
    assert_eq!(
        second_id,
        format!("{}:second", json(&second)["grant_id"].as_str().unwrap())
    );
    wait(&|| starts() == 2);
    let prompt = std::fs::read_to_string(provider.with_extension("prompt")).unwrap();
    assert!(
        prompt.contains("Compare the two parsers.") && prompt.contains("Check the alternative.")
    );
    let follow_up = detail("second");
    assert_eq!(follow_up["revision"]["previous_basis"], base);
    assert_eq!(follow_up["revision"]["basis"], newer);
    assert!(prompt.contains(&base));
    let stopping = a2a("s1", task_request("cancel", &second_id));
    assert_eq!(stopping["result"]["contextId"], *wire_id);
    assert!(matches!(
        stopping["result"]["status"]["state"].as_str(),
        Some("TASK_STATE_WORKING" | "TASK_STATE_CANCELED")
    ));
    assert_eq!(
        wire_cancel("s1", &second_id)["result"],
        serde_json::json!({"resultType":"complete"})
    );
    wait(&|| status()["pending"] == 0);
    assert_eq!(get("s1", &second_id)["result"]["status"], "cancelled");
    assert_eq!(
        a2a("s1", task_request("get", &second_id))["result"]["status"]["state"],
        "TASK_STATE_CANCELED"
    );
    assert_eq!(
        json(&[
            "consult",
            "--cancel",
            "--request-id",
            "second",
            "--session",
            "s1"
        ])["status"],
        "cancelled"
    );
    let final_state = status();
    assert_eq!(final_state["collaboration"]["calls"][1]["parent"], "first");
    assert_eq!(
        final_state["collaboration"]["calls"][1]["status"],
        "cancelled"
    );
    assert_eq!(final_state["charged"], 2);
    assert_eq!(starts(), 2);

    // A checked panel swap keeps the same Room participant while the
    // provider, native session and attempt all change.
    std::fs::write(&release, "").unwrap();
    let panel = |owner, member, session, attempt| {
        [
            ("OMS_ROOM_ID", "room-a"),
            ("OMS_ROOM_PARTICIPANT", member),
            ("OMS_AGENT", owner),
            ("OMS_PANEL_MAIN_ATTEMPT", attempt),
            ("OMS_SESSION_ID", session),
        ]
    };
    let send = [
        "consult",
        "--auto",
        "--async",
        "--prompt",
        "Check the cache.",
        "--request-id",
        "third",
    ];
    let read = ["consult", "--result", "--request-id", "third"];
    let submitted = f.oms_env(&send, &panel("codex", "participant-a", "prior", "one"));
    assert_eq!(submitted.0, 0, "{}", submitted.2);
    wait(&|| status()["pending"] == 0);
    assert_ne!(
        f.oms_env(&read, &panel("antigravity", "participant-b", "next", "two"))
            .0,
        0
    );
    let replay = f.oms_env(&send, &panel("claude", "participant-a", "next", "two"));
    assert_eq!(replay.0, 0, "{}", replay.2);
    assert!(replay.1.contains("done"));
    let answer = f.oms_env(&read, &panel("antigravity", "participant-a", "next", "two"));
    assert_eq!(answer.0, 0, "{}", answer.2);
    assert_eq!(answer.1.trim(), "Compare the two parsers.");
    assert_eq!(starts(), 3);

    let plan = f.repo.join(".oms/plan");
    std::fs::create_dir_all(&plan).unwrap();
    let revision = |n| {
        let doc = serde_json::json!({"plan_id":format!("plan_{}", "a".repeat(32)), "tasks":{
            "parse":{"id":"parse","title":"Check the input","state":"ready","revision":n}
        }});
        std::fs::write(plan.join("tasks.json"), doc.to_string()).unwrap();
    };
    revision(1);
    f.ok(&[
        ask("bound", "Check duplicate input.").as_slice(),
        &["--task-id", "parse"],
    ]
    .concat());
    wait(&|| status()["pending"] == 0);
    assert_eq!(status()["collaboration"]["calls"][3]["status"], "done");
    revision(2);
    let receive = [
        "consult",
        "--result",
        "--request-id",
        "bound",
        "--session",
        "s1",
    ];
    assert!(f.oms(&receive).2.contains("earlier task revision"));
    let mut stale = receive;
    stale[1] = "--auto-status";
    assert!(f.oms(&stale).2.contains("earlier task revision"));
    let mut dismiss = receive;
    dismiss[1] = "--cancel";
    f.ok(&dismiss);
    assert_eq!(
        status()["collaboration"]["calls"][3]["delivery"],
        "dismissed"
    );
    assert_eq!(status()["collaboration"]["calls"][3]["dismissed"], true);
    assert_eq!(status()["collaboration"]["calls"][3]["acknowledged"], false);
    assert_ne!(f.oms(&receive).0, 0);
    assert_eq!(starts(), 4);

    std::fs::remove_file(&release).unwrap();
    f.ok(&ask("revoke", "Check pending changes."));
    wait(&|| starts() == 5);
    reason(&[], "budget_exhausted");
    f.ok(&["consult", "--disable-auto"]);
    wait(&|| status()["pending"] == 0);
    assert_eq!(status()["collaboration"]["calls"][4]["status"], "cancelled");
    let revoked = read_task(&["consult", &task_id, "--request-id", "revoke", "--result"]);
    assert_eq!(revoked["status"], "cancelled");
    assert!(revoked["text"].is_null());
    reason(&[], "grant_revoked");
    assert_ne!(f.oms(&request).0, 0);
    operator(&grant);
    assert_ne!(f.oms_env(&task, &owner).0, 0);
    assert_eq!(
        a2a("s1", task_request("get", wire_id))["error"]["code"],
        -32001
    );
    assert!(a2a("s1", follow)["error"].is_object());
    assert_eq!(status()["charged"], 0);
    assert_eq!(status()["collaboration"]["limits"]["timeout_seconds"], 1);
    f.ok(&ask("timeout", "Check timeout recovery."));
    wait(&|| status()["pending"] == 0);
    assert_eq!(status()["collaboration"]["calls"][0]["status"], "timed_out");
    assert_eq!(status()["charged"], 1);

    f.ok(&["consult", "--disable-auto"]);
    operator(
        &[
            &grant[..],
            &["--max-concurrent", "2", "--timeout-seconds", "60"],
        ]
        .concat(),
    );
    let previous = starts();
    let design = json(&ask("design", "Check the retry design."));
    let design_task = serde_json::json!(format!("{}:design", design["grant_id"].as_str().unwrap()));
    wait(&|| starts() == previous + 1);
    assert_eq!(scoped("s1", &[])["collaboration"]["advisoryCapacity"], 1);
    f.ok(&ask("independent", "Check a separate parser failure."));
    wait(&|| starts() == previous + 2);
    assert_eq!(scoped("s1", &[])["collaboration"]["advisoryCapacity"], 0);
    assert_ne!(f.oms(&ask("full", "Inspect the third component.")).0, 0);
    assert!(a2a("s1", message("full", "Inspect the third component."))["error"].is_object());
    std::fs::write(&release, "").unwrap();
    wait(&|| status()["pending"] == 0);
    assert_eq!(status()["collaboration"]["unread"], 2);
    assert_eq!(get("s1", &design_task)["result"]["status"], "completed");
    assert_eq!(status()["collaboration"]["unread"], 1);
    for id in ["design", "independent"] {
        f.ok(&["consult", "--result", "--request-id", id, "--session", "s1"]);
    }
    assert_eq!(status()["charged"], 2);
    assert_eq!(status()["collaboration"]["unread"], 0);
    assert_eq!(starts(), previous + 2);
}

#[test]
fn native_async_delegate_keeps_writes_isolated_and_withholds_cancelled_verification() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let f = Landing::new();
    f.provider_config();
    let provider = f.tools.join("claude");
    std::fs::write(
        &provider,
        r#"#!/bin/sh
set -eu
cat > "$0.prompt"
[ "$(cat a.txt)" = a ] || exit 41
printf 'changed\n' >> a.txt
echo started >> "$0.starts"
i=0
while [ ! -e "$0.release" ]; do
    i=$((i+1))
    [ "$i" -lt 300 ] || exit 42
    /bin/sleep 0.1
done
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}'
"#,
    )
    .unwrap();
    std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(f.repo.join("a.txt"), "caller edits\n").unwrap();
    let submit = |id: &'static str, scope: &'static str, verify: &'static str| {
        [
            "peer-delegate",
            "--async",
            "--request-id",
            id,
            "--scope",
            scope,
            "--to",
            "claude:model=fixture-model",
            "--verify",
            verify,
            "--prompt",
            "Change a.txt",
        ]
    };
    let json = |args: &[&str]| {
        let extra = [("OMS_SESSION_ID", "writing-session")];
        let (rc, body, err) = f.oms_env(
            args,
            if args.contains(&"poison") {
                &[]
            } else {
                &extra
            },
        );
        assert_eq!(rc, 0, "{err}");
        serde_json::from_str::<serde_json::Value>(&body).unwrap()
    };
    let result = |id: &str| json(&["peer-delegate", "--result", "--request-id", id]);
    let wait = |id: &str, ready: &dyn Fn(&serde_json::Value) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let state = result(id);
            if ready(&state) {
                break state;
            }
            assert!(Instant::now() < deadline, "{state}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let starts = || {
        std::fs::read_to_string(provider.with_extension("starts"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let request = submit("writer", "a.txt", "true");
    assert!(f.oms(&request).2.contains("OMS_SESSION_ID"));
    let mut acp = request;
    acp[7] = "agy";
    let rejected = f.oms_env(&acp, &[("OMS_PROVIDER_ACP", "antigravity")]);
    assert_ne!(rejected.0, 0, "{rejected:?}");
    assert!(rejected.2.contains("read-only"), "{rejected:?}");
    // Refusal leaves the same ID available for the authorized writer below.
    assert_ne!(f.oms(&submit("broad", ".", "true")).0, 0);
    assert_ne!(f.oms_env(&request, &[("OMS_HARNESS_CHILD", "1")]).0, 0);
    // A pre-existing operation with a tampered prompt cannot supply command
    // authority. An early refusal after a detached claim is still terminal.
    let op = format!("delegate-write-0-{:x}", Sha256::digest(b"poison"));
    let poisoned = f.repo.join(".oms/artifacts/mcp").join(&op);
    std::fs::create_dir_all(&poisoned).unwrap();
    let pin = "a".repeat(64);
    let meta = serde_json::json!({"operation":op,"kind":"delegate","digest":pin,"session":format!("{:x}",Sha256::digest(b""))});
    std::fs::write(poisoned.join("meta.json"), meta.to_string()).unwrap();
    std::fs::write(poisoned.join("prompt.txt"), "replaced").unwrap();
    assert_eq!(result("poison")["status"], "unknown");
    let attempt = f.oms_env(
        &[
            "peer-delegate",
            "--resume-delegate",
            &pin,
            "--request-id",
            "poison",
            "--scope",
            "a.txt",
            "--to",
            "claude",
        ],
        &[("OMS_OPERATION_ID", &op)],
    );
    assert_ne!(attempt.0, 0);
    assert_eq!(result("poison")["status"], "failed");
    assert_eq!(starts(), 0);
    let first = json(&request);
    assert_eq!(first["status"], "queued");
    wait("writer", &|row| starts() == 1 && row["status"] == "running");
    assert_eq!(json(&request)["operation"], first["operation"]);
    for action in ["--result", "--cancel"] {
        assert_ne!(
            f.oms_env(
                &["peer-delegate", action, "--request-id", "writer"],
                &[("OMS_SESSION_ID", "different-session")]
            )
            .0,
            0
        );
    }
    assert_ne!(f.oms(&submit("writer", "b.txt", "true")).0, 0);
    json(&submit("conflict", "a.txt", "true"));
    wait("conflict", &|row| row["status"] == "failed");
    assert_eq!(starts(), 1);
    std::fs::write(provider.with_extension("release"), "").unwrap();
    // Observe completion without consuming the notice. No auto grant is needed.
    let deadline = Instant::now() + Duration::from_secs(20);
    let inbox = |sid| oms_command_peer::collaboration(&f.repo, sid)["delegated"].clone();
    while inbox("writing-session") != serde_json::json!(["writer"]) {
        assert!(Instant::now() < deadline, "{}", json(&request));
        std::thread::sleep(Duration::from_millis(100));
    }
    // A copied relay cannot transfer the address or grant access to a result.
    let relay = |session: &[u8]| {
        f.repo.join(format!(
            ".oms/hooks/relay/delegate-{:x}.json",
            Sha256::digest(session)
        ))
    };
    std::fs::copy(relay(b"writing-session"), relay(b"different-session")).unwrap();
    assert!(inbox("different-session").is_null());
    let dismiss = || json(&["peer-delegate", "--cancel", "--request-id", "writer"]);
    assert_eq!(dismiss()["delivery"], "dismissed");
    assert!(inbox("writing-session").is_null());
    assert_eq!(json(&request)["delivery"], "dismissed");
    let done = wait("writer", &|row| row["status"] == "done");
    assert!(inbox("writing-session").is_null());
    assert_eq!(done["verification"], "passed");
    assert_eq!(done["delivery"], "received");
    assert_eq!(dismiss()["delivery"], "received");
    assert_eq!(json(&request)["delivery"], "received");
    assert_eq!(done["admit"], "pending");
    let projected = oms_command_operations::peer_operations::list_peer_operations(
        &f.repo,
        20,
        std::time::SystemTime::now(),
    );
    assert_eq!(
        projected
            .iter()
            .find(|r| r.operation == first["operation"])
            .unwrap()
            .delivery,
        Some("received")
    );
    let patch = |row: &serde_json::Value| {
        std::fs::read_to_string(f.repo.join(row["patch"].as_str().unwrap())).unwrap()
    };
    assert!(patch(&done).contains("+changed"));
    assert_eq!(json(&request)["patch"], done["patch"]);
    assert_eq!(starts(), 1);

    json(&submit("wrong-scope", "b.txt", "true"));
    let rejected = wait("wrong-scope", &|row| row["status"] == "failed");
    assert!(patch(&rejected).is_empty());
    json(&submit(
        "verifying",
        "a.txt",
        r#"echo ready > "$HOME/verifying"; /bin/sleep 40"#,
    ));
    wait("verifying", &|_| f.f.0.join("home/verifying").exists());
    json(&["peer-delegate", "--cancel", "--request-id", "verifying"]);
    let cancelled = wait("verifying", &|row| row["status"] == "cancelled");
    assert_eq!(cancelled["state"], "cancelled");
    assert!(patch(&cancelled).is_empty());
    assert_eq!(cancelled["verification"], "cancelled");
    std::fs::write(
        f.repo.join(done["patch"].as_str().unwrap()),
        "changed after verification",
    )
    .unwrap();
    assert_ne!(
        f.oms_env(
            &["peer-delegate", "--result", "--request-id", "writer"],
            &[("OMS_SESSION_ID", "writing-session")]
        )
        .0,
        0
    );
    assert_eq!(starts(), 3);
    assert_eq!(
        std::fs::read_to_string(f.repo.join("a.txt")).unwrap(),
        "caller edits\n"
    );
}
