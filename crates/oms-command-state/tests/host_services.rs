#![forbid(unsafe_code)]

use oms_command_state::{HostServices, NoHostServices, json, run_with_host, run_with_runtime_host};
use std::ffi::OsString;
use std::fs::{self, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct TempRepo(PathBuf);
impl TempRepo {
    fn empty() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "oms-host-services-{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
    fn new() -> Self {
        let repo = Self::empty();
        fs::set_permissions(repo.path(), Permissions::from_mode(0o750)).unwrap();
        let ok = Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success();
        assert!(ok);
        repo
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Context::new resolves ambient state even for commands with an explicit --repo.
// Only redirect synthetic fixtures. Never change process globals or child authority.
const REDIRECTS: &[&str] = &[
    "OMS_STATE_REPO",
    "OMS_FAIL_LEDGER",
    "OMS_RUN_INDEX",
    "OMS_RUNS_DIR",
    "OMS_LOCK_DIR",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

fn exact(command: &mut Command) {
    let thread = std::thread::current();
    let name = thread.name().unwrap();
    // Legacy locks fall back to both locations when OMS_LOCK_DIR is absent.
    let scratch = TempRepo::empty();
    let output = command
        .env("HOME", scratch.path())
        .env("TMPDIR", scratch.path())
        .args(["--exact", name, "--format", "pretty", "--color", "never"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success()
            && stdout
                .lines()
                .any(|line| line == format!("test {name} ... ok"))
            && stdout.contains("test result: ok. 1 passed;"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fixture() -> Option<TempRepo> {
    fixture_with_ledger(None)
}

fn contention_fixture() -> Option<TempRepo> {
    if std::env::var_os("OMS_LOCK_TIMEOUT").as_deref() != Some("1".as_ref()) {
        exact(Command::new(std::env::current_exe().unwrap()).env("OMS_LOCK_TIMEOUT", "1"));
        return None;
    }
    fixture()
}

fn fixture_with_ledger(ledger: Option<&str>) -> Option<TempRepo> {
    if REDIRECTS.iter().any(|&key| {
        let expected = if key == "OMS_FAIL_LEDGER" {
            ledger
        } else {
            None
        };
        std::env::var_os(key).as_deref() != expected.map(std::ffi::OsStr::new)
    }) {
        let mut command = Command::new(std::env::current_exe().unwrap());
        for key in REDIRECTS {
            command.env_remove(key);
        }
        if let Some(path) = ledger {
            command.env("OMS_FAIL_LEDGER", path);
        }
        exact(&mut command);
        return None;
    }
    Some(TempRepo::new())
}

fn own_group(uid: u32) -> oms_command_plan::Result<oms_command_plan::services::GroupMembership> {
    Ok(oms_command_plan::services::GroupMembership {
        gid: rustix::process::getgid().as_raw(),
        explicit_member_uids: vec![uid],
        primary_member_uids: vec![uid],
    })
}
fn resolve(gid: u32) -> oms_command_plan::Result<oms_command_plan::services::GroupMembership> {
    let uid = rustix::process::getuid().as_raw();
    let mut membership = own_group(uid)?;
    membership.gid = gid;
    Ok(membership)
}

struct GroupPlan;
impl oms_command_plan::Services for GroupPlan {
    fn group_membership_resolver(&self) -> Option<oms_command_plan::services::GroupResolver> {
        Some(resolve)
    }
}

struct CustomHost {
    plan: GroupPlan,
}
impl HostServices for CustomHost {
    fn plan_services(&self) -> &(dyn oms_command_plan::Services + Sync) {
        &self.plan
    }
    fn task_status(
        &self,
        _repo: &Path,
        _interrupted: &AtomicBool,
    ) -> Option<oms_command_state::Output> {
        Some((
            0,
            br#"{"schema":1,"lifecycle":"pursuing","marker":"host-task"}"#.to_vec(),
            Vec::new(),
        ))
    }
}

fn args(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

fn seed(repo: &Path) {
    let plan = repo.join(".oms/plan");
    fs::create_dir_all(&plan).unwrap();
    fs::set_permissions(repo.join(".oms"), Permissions::from_mode(0o770)).unwrap();
    fs::set_permissions(&plan, Permissions::from_mode(0o770)).unwrap();
    fs::write(plan.join("tasks.json"), br#"{"schema":1,"tasks":{}}"#).unwrap();
    fs::set_permissions(plan.join("tasks.json"), Permissions::from_mode(0o664)).unwrap();
}

fn state(repo: &Path, host: &dyn HostServices) -> json::Value {
    let flag = AtomicBool::new(false);
    let mut services = Dummy;
    let (code, out, err) = run_with_host(
        "state",
        &args(&["--json", "--repo", &repo.to_string_lossy()]),
        repo,
        &flag,
        &mut services,
        host,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    json::parse(&out).unwrap()
}
struct Dummy;
impl oms_command_runs::Services for Dummy {}

#[test]
fn queue_list_reuses_the_availability_query() {
    let repo = TempRepo::empty();
    const CHILD: &str = "oms-state-queue-child";
    if std::env::args_os().next().as_deref() != Some(CHILD.as_ref()) {
        put(
            repo.path(),
            "tsp",
            "#!/bin/sh\necho call >> calls\necho '7 running'\n",
            0o700,
        );
        exact(
            Command::new(std::env::current_exe().unwrap())
                .arg0(CHILD)
                .env("PATH", repo.path())
                .env_remove("OMS_STATE_REPO")
                .env("OMS_TSP_STATE_DIR", repo.path())
                .env_remove("OMS_TSP_FORCE_FALLBACK"),
        );
        return;
    }
    let (code, out, err) = oms_command_state::run(
        "tsp-queue",
        &args(&["list"]),
        repo.path(),
        &AtomicBool::new(false),
    );
    assert_eq!((code, out, err), (0, b"7 running\n".to_vec(), vec![]));
    assert_eq!(fs::read(repo.path().join("calls")).unwrap(), b"call\n");
}

#[test]
fn unbounded_execution_does_not_resolve_rlimit_helper() {
    struct UnexpectedHelper;
    impl oms_command_runs::Services for UnexpectedHelper {
        fn rlimit_helper(&self) -> oms_command_runs::Result<Option<PathBuf>> {
            panic!("unbounded execution must not resolve the helper")
        }
    }
    let Some(repo) = fixture() else { return };
    let interrupted = AtomicBool::new(false);
    let result = oms_command_state::helpers::bounded(
        &["/bin/true".into()],
        repo.path(),
        &interrupted,
        std::time::Duration::from_secs(5),
        &oms_command_runs::process::ProcessPolicy::default(),
        &UnexpectedHelper,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(result.code, 0);
}

#[test]
fn view_collections_enter_and_release_host_scope() {
    struct CountingHost(AtomicU64, AtomicU64);
    struct Scope<'a>(&'a AtomicU64);
    impl oms_command_state::PanelSnapshotScope for Scope<'_> {}
    impl Drop for Scope<'_> {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    impl HostServices for CountingHost {
        fn begin_panel_snapshot(
            &self,
        ) -> Option<Box<dyn oms_command_state::PanelSnapshotScope + '_>> {
            assert_eq!(self.0.fetch_add(1, Ordering::SeqCst), 0);
            self.1.fetch_add(1, Ordering::SeqCst);
            Some(Box::new(Scope(&self.0)))
        }
        fn task_status(&self, _: &Path, _: &AtomicBool) -> Option<oms_command_state::Output> {
            assert_eq!(self.0.load(Ordering::SeqCst), 1);
            None
        }
    }
    let Some(repo) = fixture() else { return };
    let host = CountingHost(AtomicU64::new(0), AtomicU64::new(0));
    for (tool, extra, expected) in [
        ("state", vec!["--json"], 1),
        ("inbox", vec!["--json"], 1),
        ("inbox", vec!["--json", "--fix-safe"], 1),
        ("dashboard", vec!["--json"], 1),
        ("dashboard", vec!["--json", "--panel-snapshot"], 1),
        (
            "dashboard",
            vec!["--watch", "--count", "2", "--interval", "2"],
            2,
        ),
    ] {
        let mut arguments = vec!["--repo", repo.path().to_str().unwrap()];
        arguments.extend(extra);
        let before = host.1.load(Ordering::SeqCst);
        let (code, _, err) = run_with_host(
            tool,
            &args(&arguments),
            repo.path(),
            &AtomicBool::new(false),
            &mut Dummy,
            &host,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        assert_eq!(host.0.load(Ordering::SeqCst), 0);
        assert_eq!(host.1.load(Ordering::SeqCst) - before, expected, "{tool}");
    }
}

fn verify_findings(repo: &Path, host: &dyn HostServices) -> Vec<String> {
    let flag = AtomicBool::new(false);
    let (_, out, err) = run_with_host(
        "state-verify",
        &args(&["--json", "--repo", &repo.to_string_lossy()]),
        repo,
        &flag,
        &mut Dummy,
        host,
    );
    assert!(!out.is_empty(), "{}", String::from_utf8_lossy(&err));
    let report = json::parse(&out).unwrap();
    report
        .get("findings")
        .array()
        .unwrap()
        .iter()
        .map(|f| format!("{}: {}", f.text("family"), f.text("message")))
        .collect()
}

#[test]
fn state_uses_host_plan_services_and_task_status() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let default = state(repo.path(), &NoHostServices);
    assert!(!default.get("plan").get("healthy").truth());
    assert_eq!(default.get("task").text("marker"), "");

    let custom = state(repo.path(), &CustomHost { plan: GroupPlan });
    assert!(custom.get("plan").get("healthy").truth());
    assert_eq!(custom.get("plan").get("task_count").int().unwrap(), 0);
    assert_eq!(custom.get("task").text("marker"), "host-task");
    assert_eq!(custom.get("task").text("lifecycle"), "pursuing");
}

#[test]
fn state_and_run_list_project_spine_in_first_seen_order() {
    let Some(repo) = fixture() else { return };
    let spine = repo.path().join(".oms/runs/spine.jsonl");
    fs::create_dir_all(spine.parent().unwrap()).unwrap();
    let rows = br#"{"run_id":"run-z","ts":"2026-01-03T00:00:00Z","tool":"oms-run","event":"new"}
{"run_id":"run-a","ts":"2026-01-05T00:00:00Z","tool":"zeta","event":"note"}
{"run_id":"run-m","ts":"2026-01-06T00:00:00Z","tool":"oms-run","event":"new"}
{"run_id":"run-z","ts":"2026-01-04T00:00:00Z","tool":"alpha","event":"close"}
{"run_id":"run-m","ts":"2026-01-07T00:00:00Z","tool":"oms-run","event":"close"}
{"invalid"
{"run_id":"run-m","ts":"2026-01-01T00:00:00Z","tool":"alpha","event":"note"}
{"run_id":"run-a","tool":"zeta","event":"note"}
{"tool":"oms-run","event":"close"}
"#;
    fs::write(&spine, rows).unwrap();

    let snapshot = state(repo.path(), &NoHostServices);
    let runs = snapshot.get("runs");
    let recent = json::parse(
        br#"[
            {"run_id":"run-z","closed":false,"last":"2026-01-04T00:00:00Z"},
            {"run_id":"run-a","closed":false,"last":null},
            {"run_id":"run-m","closed":true,"last":"2026-01-01T00:00:00Z"}
        ]"#,
    )
    .unwrap();
    assert_eq!(runs.get("healthy"), &json::Value::Bool(false));
    assert_eq!(runs.get("recent"), &recent);
    assert_eq!(
        runs.get("open").array().unwrap(),
        &recent.array().unwrap()[..2]
    );

    let list = |options: &[&str]| {
        let mut argv = args(&["ls", "--json"]);
        argv.extend(args(options));
        let (code, out, err) = run_with_host(
            "run",
            &argv,
            repo.path(),
            &AtomicBool::new(false),
            &mut Dummy,
            &NoHostServices,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        json::parse(&out).unwrap()
    };
    let all = json::parse(
        br#"[
            {"run_id":"run-z","first":"2026-01-03T00:00:00Z","last":"2026-01-04T00:00:00Z",
                "closed":false,"events":2,"tools":["alpha","oms-run"]},
            {"run_id":"run-a","first":"2026-01-05T00:00:00Z","last":null,
                "closed":false,"events":2,"tools":["zeta"]},
            {"run_id":"run-m","first":"2026-01-06T00:00:00Z","last":"2026-01-01T00:00:00Z",
                "closed":true,"events":3,"tools":["alpha","oms-run"]}
        ]"#,
    )
    .unwrap();
    assert_eq!(list(&["0"]), all);
    let all = all.array().unwrap();
    assert_eq!(list(&["2"]).array().unwrap(), &all[1..]);
    assert_eq!(list(&["1", "--open"]).array().unwrap(), &all[1..2]);
    assert_eq!(fs::read(spine).unwrap(), rows);
}

#[test]
fn state_verify_retirement_check_uses_host_plan_services() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    fs::write(repo.path().join(".oms/plan/retirements.jsonl"), b"").unwrap();
    let default = verify_findings(repo.path(), &NoHostServices);
    assert!(
        default
            .iter()
            .any(|f| f.contains("retirement integrity error")),
        "{default:?}"
    );
    let custom = verify_findings(repo.path(), &CustomHost { plan: GroupPlan });
    assert!(
        !custom
            .iter()
            .any(|f| f.contains("retirement integrity error")),
        "{custom:?}"
    );

    // Valid `plan-replacement` rows written by `oms-command-plan` must not be flagged unsupported.
    let plan_id = format!("plan_{}", "a".repeat(32));
    let archive_body = format!(
        "{{\"schema\":1,\"plan_id\":\"{plan_id}\",\"tasks\":{{\"t1\":{{\"state\":\"ready\"}}}}}}"
    );
    let archive_bytes = archive_body.as_bytes();
    let hash = json::sha(archive_bytes);
    let archive_rel = format!(".oms/plan/tasks.{hash}.archive.json");
    fs::write(repo.path().join(&archive_rel), archive_bytes).unwrap();
    let replacement = format!(
        "{{\"schema\":1,\"kind\":\"plan-replacement\",\"ts\":\"2026-11-17T00:00:00Z\",\"replacement_id\":\"replace_{hash}\",\"plan_sha256\":\"{hash}\",\"plan_id\":\"{plan_id}\",\"disposition\":\"replaced\",\"archive\":\"{archive_rel}\",\"non_terminal_task_ids\":[\"t1\"]}}\n"
    );
    fs::write(
        repo.path().join(".oms/plan/retirements.jsonl"),
        replacement.as_bytes(),
    )
    .unwrap();
    let replacement_findings = verify_findings(repo.path(), &CustomHost { plan: GroupPlan });
    assert!(
        !replacement_findings
            .iter()
            .any(|f| f.contains("plan-retirement")),
        "{replacement_findings:?}"
    );
    // Bounded parser accepts >4 MiB valid JSON while default `json::parse` stays capped at 4 MiB.
    let oversized = format!("[\"{}\"]", "a".repeat(4 * 1024 * 1024 + 64));
    assert!(json::parse(oversized.as_bytes()).is_err());
    assert!(json::parse_bounded(oversized.as_bytes(), 8 * 1024 * 1024).is_ok());
}

fn seed_gc(repo: &Path) {
    seed(repo);
    let plan = repo.join(".oms/plan");
    fs::write(
        plan.join("tasks.json"),
        br#"{"schema":1,"tasks":{"t1":{"state":"claimed","lease_id":"lease-1"}}}"#,
    )
    .unwrap();
    fs::set_permissions(plan.join("tasks.json"), Permissions::from_mode(0o664)).unwrap();
    fs::create_dir_all(plan.join("completions")).unwrap();
    fs::set_permissions(plan.join("completions"), Permissions::from_mode(0o770)).unwrap();
    let marks = repo.join(".oms/delegations");
    fs::create_dir_all(&marks).unwrap();
    fs::set_permissions(&marks, Permissions::from_mode(0o770)).unwrap();
    fs::write(
        marks.join("m1.json"),
        br#"{"schema":1,"id":"m1","pid":2147483646,"task_id":"t1","lease_id":"lease-1"}"#,
    )
    .unwrap();
    fs::write(repo.join(".oms/landings.jsonl"), b"").unwrap();
}

fn gc(repo: &Path, host: &dyn HostServices) -> (i32, String, String) {
    let flag = AtomicBool::new(false);
    let (code, out, err) = run_with_host(
        "gc",
        &args(&["--dry-run", "--json", "--repo", &repo.to_string_lossy()]),
        repo,
        &flag,
        &mut Dummy,
        host,
    );
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

#[test]
fn gc_bridges_plan_services_group_resolver_to_completion_and_orphan_paths() {
    let Some(repo) = fixture() else { return };
    seed_gc(repo.path());
    let (code, out, err) = gc(repo.path(), &NoHostServices);
    assert_eq!(code, 2, "{out}");
    assert!(err.contains("private-group account proof"), "{err}");

    // CustomHost overrides plan_services only; group_resolver must follow it.
    let (code, out, err) = gc(repo.path(), &CustomHost { plan: GroupPlan });
    assert_eq!(code, 0, "{err}");
    let report = json::parse(out.as_bytes()).unwrap();
    let kinds: Vec<_> = report
        .get("items")
        .array()
        .unwrap()
        .iter()
        .map(|i| i.text("path").to_string())
        .collect();
    assert_eq!(kinds, [".oms/delegations/m1.json"]);
}

#[test]
fn runtime_host_entry_threads_host_services() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let runtime = json::parse(br#"{"schema":2}"#).unwrap();
    let flag = AtomicBool::new(false);
    let call = |host: &dyn HostServices| {
        let (code, out, err) = run_with_runtime_host(
            "state",
            &args(&["--json", "--repo", &repo.path().to_string_lossy()]),
            repo.path(),
            &flag,
            &runtime,
            host,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        json::parse(&out).unwrap()
    };
    let custom = call(&CustomHost { plan: GroupPlan });
    assert!(custom.get("plan").get("healthy").truth());
    assert_eq!(custom.get("task").text("marker"), "host-task");
    assert!(custom.get("runtime").get("healthy").truth());
    assert!(!call(&NoHostServices).get("plan").get("healthy").truth());

    struct FreshRuntime {
        repo: PathBuf,
        calls: AtomicU64,
        unavailable: bool,
    }
    impl HostServices for FreshRuntime {
        fn runtime_envelope(
            &self,
            repo: &Path,
            _: &AtomicBool,
        ) -> Option<oms_command_state::Result<json::Value>> {
            assert_eq!(repo, self.repo);
            let generation = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
            Some(if self.unavailable {
                Err(oms_command_state::Error {
                    code: 2,
                    message: "unavailable fixture".into(),
                })
            } else {
                json::parse(format!("{{\"schema\":2,\"generation\":{generation},\"criteria\":[{{\"id\":\"C1\"}}],\"next_actions\":[{{\"action\":\"collect evidence\"}}]}}").as_bytes())
            })
        }
    }
    let host = FreshRuntime {
        repo: repo.path().to_owned(),
        calls: AtomicU64::new(0),
        unavailable: false,
    };
    for generation in 1..=2 {
        let snapshot = state(repo.path(), &host);
        let runtime = snapshot.get("runtime");
        assert_eq!(runtime.get("generation").int().unwrap(), generation);
        assert_eq!(runtime.get("criteria").array().unwrap().len(), 1);
        assert_eq!(runtime.get("next_actions").array().unwrap().len(), 1);
        assert!(runtime.get("healthy").truth());
    }
    // Explicit snapshots retain their API semantics and do not invoke a fresh producer.
    assert!(call(&host).get("runtime").get("healthy").truth());
    assert_eq!(host.calls.load(Ordering::Relaxed), 2);
    let unavailable = FreshRuntime {
        unavailable: true,
        ..host
    };
    let failed = state(repo.path(), &unavailable);
    assert!(!failed.get("runtime").get("healthy").truth());
    assert_eq!(
        failed.get("runtime").text("error"),
        "canonical-runtime-unavailable"
    );
}

#[test]
fn read_only_views_and_zero_repair_snapshot() {
    struct CountingHost(AtomicU64);
    impl HostServices for CountingHost {
        fn plan_services(&self) -> &(dyn oms_command_plan::Services + Sync) {
            &GroupPlan
        }
        fn task_status(&self, _: &Path, _: &AtomicBool) -> Option<oms_command_state::Output> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Some((0, br#"{"schema":1,"present":false}"#.to_vec(), vec![]))
        }
    }
    let Some(repo) = fixture() else { return };
    let stop = AtomicBool::new(false);
    let host = CountingHost(AtomicU64::new(0));
    for tool in ["state", "inbox", "dashboard"] {
        let (code, _, err) = run_with_host(
            tool,
            &args(&["--json", "--repo", &repo.path().to_string_lossy()]),
            repo.path(),
            &stop,
            &mut Dummy,
            &host,
        );
        assert!(code <= 1, "{}", String::from_utf8_lossy(&err));
        assert!(!repo.path().join(".oms").exists(), "{tool} created state");
    }
    host.0.store(0, Ordering::Relaxed);
    let (code, _, err) = run_with_host(
        "inbox",
        &args(&[
            "--json",
            "--fix-safe",
            "--repo",
            &repo.path().to_string_lossy(),
        ]),
        repo.path(),
        &stop,
        &mut Dummy,
        &host,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    assert_eq!(host.0.load(Ordering::Relaxed), 1);
}

#[test]
fn lease_append_preserves_descriptor_bytes_and_concurrent_batches() {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let Some(repo) = fixture() else { return };
    let call = |words: &[&str]| {
        let (code, _, err) = run_with_host(
            "lease",
            &args(words),
            repo.path(),
            &AtomicBool::new(false),
            &mut Dummy,
            &NoHostServices,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    };
    call(&["add", "first"]);
    let path = repo.path().join(".oms/leases.jsonl");
    let mut first = fs::read(&path).unwrap();
    assert_eq!(first.pop(), Some(b'\n'));
    fs::write(&path, &first).unwrap();
    let mut descriptor = fs::File::open(&path).unwrap();
    let inode = descriptor.metadata().unwrap().ino();
    std::thread::scope(|scope| {
        for i in 0..4 {
            let call = &call;
            scope.spawn(move || call(&["add", &format!("path-{i}")]));
        }
    });
    call(&["release", "--mine"]);
    call(&["release", "--mine"]);
    assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    let mut observed = Vec::new();
    descriptor.read_to_end(&mut observed).unwrap();
    assert_eq!(observed, fs::read(&path).unwrap());
    assert!(observed.starts_with(&first));
    let lines = observed
        .split(|b| *b == b'\n')
        .filter(|b| !b.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), 10);
    for line in lines {
        json::parse(line).unwrap();
    }
}

#[test]
fn state_git_projection_uses_one_status() {
    const TRACE_CHILD: &str = "oms-state-git-trace-child";
    let Some(repo) = fixture() else { return };
    if std::env::args_os().next().as_deref() == Some(TRACE_CHILD.as_ref()) {
        let _ = state(repo.path(), &CustomHost { plan: GroupPlan });
        return;
    }
    let original = std::env::var_os("PATH").unwrap();
    let git = std::env::split_paths(&original)
        .map(|p| p.join("git"))
        .find(|p| p.is_file())
        .unwrap();
    let bin = repo.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("git"), b"#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$OMS_GIT_TRACE_FILE\"\nexec \"$OMS_GIT_REAL\" \"$@\"\n").unwrap();
    fs::set_permissions(bin.join("git"), Permissions::from_mode(0o700)).unwrap();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&original))).unwrap();
    exact(
        Command::new(std::env::current_exe().unwrap())
            .arg0(TRACE_CHILD)
            .env("PATH", path)
            .env("OMS_GIT_REAL", git)
            .env("OMS_GIT_TRACE_FILE", repo.path().join("git-calls")),
    );
    let trace = fs::read_to_string(repo.path().join("git-calls")).unwrap();
    assert_eq!(
        trace
            .lines()
            .filter(|l| l.contains("status --porcelain=v2 --branch"))
            .count(),
        1,
        "{trace}"
    );
    assert!(!trace.contains("rev-list --count"), "{trace}");
    assert!(!trace.contains("--abbrev-ref @{upstream}"), "{trace}");
}

#[test]
fn artifact_resolution_projection_preserves_invalid_row_accounting() {
    use serde_json::{Value, json};
    let Some(repo) = fixture() else { return };
    let path = repo.path().join(".oms/artifacts/index.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let target = json!({
        "schema":1, "event_id":"failed", "operation_id":"op", "artifact_id":"art",
        "ts":"2026-01-01T00:00:00Z", "kind":"delegate", "provider":"codex", "exit":1
    });
    let resolver = json!({
        "schema":1, "event_id":"settled", "operation_id":"op", "artifact_id":"art",
        "ts":"2026-01-01T00:00:01Z", "kind":"artifact-resolution", "provider":"codex",
        "resolves_event_id":"failed", "parent_event_id":"failed",
        "resolution":"resolved", "exit":0
    });
    let changed = |key: &str, value: Value| {
        let mut row = resolver.clone();
        row[key] = value;
        vec![target.clone(), row]
    };
    let mut bad_target = target.clone();
    bad_target.as_object_mut().unwrap().remove("provider");
    let cases = [
        ("valid", vec![target.clone(), resolver.clone()], 0, 1, 0),
        ("schema", changed("schema", json!(true)), 1, 0, 1),
        ("provider", changed("provider", Value::Null), 1, 0, 1),
        ("foreign", changed("operation_id", json!("other")), 1, 0, 1),
        (
            "invalid-target",
            vec![bad_target, resolver.clone()],
            2,
            0,
            1,
        ),
        (
            "out-of-order",
            vec![resolver.clone(), target.clone()],
            1,
            0,
            1,
        ),
        (
            "duplicate-target",
            vec![target.clone(), resolver.clone(), target.clone()],
            3,
            0,
            2,
        ),
        (
            "duplicate-resolver",
            vec![target.clone(), resolver.clone(), resolver.clone()],
            2,
            0,
            1,
        ),
        // A legacy non-resolution row remains admissible, but its duplicate ID
        // still invalidates the otherwise well-formed resolution row.
        (
            "legacy-duplicate",
            vec![
                target.clone(),
                resolver.clone(),
                json!({"event_id":"settled"}),
            ],
            1,
            0,
            2,
        ),
    ];
    for (name, rows, invalid, resolved, unresolved) in cases {
        let bytes = rows
            .iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>();
        fs::write(&path, &bytes).unwrap();
        let snapshot = state(repo.path(), &CustomHost { plan: GroupPlan });
        let artifacts = snapshot.get("artifacts");
        assert_eq!(
            artifacts.get("invalid_rows").int().unwrap(),
            invalid,
            "{name}"
        );
        assert_eq!(
            artifacts.get("counts").get("resolved").int().unwrap(),
            resolved,
            "{name}"
        );
        assert_eq!(
            artifacts.get("counts").get("unresolved").int().unwrap(),
            unresolved,
            "{name}"
        );
        assert_eq!(fs::read(&path).unwrap(), bytes.as_bytes(), "{name}");
    }
    fs::write(&path, format!("{target}\nnot-json\n{resolver}\n")).unwrap();
    let snapshot = state(repo.path(), &CustomHost { plan: GroupPlan });
    let artifacts = snapshot.get("artifacts");
    assert_eq!(artifacts.get("invalid_rows").int().unwrap(), 1);
    assert_eq!(artifacts.get("counts").get("resolved").int().unwrap(), 1);
}

#[test]
fn dashboard_artifacts_share_the_state_observation_for_one_request() {
    use std::io::Write as _;

    struct AppendDuringRuntime;
    impl HostServices for AppendDuringRuntime {
        fn runtime_envelope(
            &self,
            repo: &Path,
            _: &AtomicBool,
        ) -> Option<oms_command_state::Result<json::Value>> {
            let mut log = fs::OpenOptions::new()
                .append(true)
                .open(repo.join(".oms/artifacts/index.jsonl"))
                .unwrap();
            log.write_all(b"{\"event_id\":\"during\",\"kind\":\"review\",\"exit\":0}\n")
                .unwrap();
            None
        }
    }

    let Some(repo) = fixture() else { return };
    let path = repo.path().join(".oms/artifacts/index.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut rows = (0..10)
        .map(|i| serde_json::json!({"event_id":format!("row-{i}"), "kind":"delegate", "exit":0}))
        .collect::<Vec<_>>();
    rows[1]["kind"] = "review".into();
    for row in &mut rows[2..5] {
        row["kind"] = "review-outcome".into();
    }
    rows[3]["exit"] = 1.into();
    rows[4]["exit"] = serde_json::Value::Null;
    let bytes = rows.iter().map(|r| format!("{r}\n")).collect::<String>() + "malformed\n";
    fs::write(&path, bytes).unwrap();

    let observed = state(repo.path(), &NoHostServices);
    let artifacts = observed.get("artifacts");
    assert_eq!(artifacts.get("invalid_rows").int().unwrap(), 1);
    let state_recent = artifacts.get("latest").array().unwrap();
    assert_eq!(
        state_recent
            .iter()
            .map(|r| r.text("event_id"))
            .collect::<Vec<_>>(),
        ["row-9", "row-8", "row-7", "row-6", "row-5"]
    );
    assert!(state_recent.iter().all(|r| r.text("status") == "success"));

    let (code, out, err) = run_with_host(
        "dashboard",
        &args(&["--json", "--repo", &repo.path().to_string_lossy()]),
        repo.path(),
        &AtomicBool::new(false),
        &mut Dummy,
        &AppendDuringRuntime,
    );
    assert_eq!(code, 1, "{}", String::from_utf8_lossy(&err));
    let dashboard = json::parse(&out).unwrap();
    let operations = dashboard.get("operations");
    assert_eq!(operations.get("available"), &json::Value::Bool(false));
    assert_eq!(operations.get("omitted").int().unwrap(), 2);
    let dashboard_recent = operations.get("recent").array().unwrap();
    assert_eq!(
        dashboard_recent
            .iter()
            .map(|r| r.text("event_id"))
            .collect::<Vec<_>>(),
        [
            "row-9", "row-8", "row-7", "row-6", "row-5", "row-4", "row-3", "row-2"
        ]
    );
    assert!(dashboard_recent.iter().all(|r| r.opt("status").is_none()));
    assert_eq!(
        dashboard.get("reviews"),
        &json::parse(br#"{"outcomes":3,"passed":1,"failed":1,"unknown":1,"seat_answers":1}"#)
            .unwrap()
    );

    let next = view_json("dashboard", repo.path());
    let operations = next.get("operations");
    assert_eq!(
        operations.get("recent").array().unwrap()[0].text("event_id"),
        "during"
    );
    assert_eq!(operations.get("omitted").int().unwrap(), 3);
    assert_eq!(next.get("reviews").get("seat_answers").int().unwrap(), 2);
}

#[test]
fn artifact_repairs_preserve_inode_and_first_later_success() {
    use std::os::unix::fs::MetadataExt;
    let Some(repo) = fixture() else { return };
    let path = repo.path().join(".oms/artifacts/index.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut bytes = Vec::new();
    let count = 256;
    for i in 0..count + 2 {
        let row = json::object([
            ("schema", json::number(1)),
            ("event_id", json::string(format!("event-{i}"))),
            ("operation_id", json::string(format!("op-{i}"))),
            ("artifact_id", json::string(format!("artifact-{i}"))),
            ("ts", json::string("2026-01-01T00:00:00Z")),
            (
                "kind",
                json::string(if i < count { "delegate" } else { "patch-admit" }),
            ),
            ("provider", json::string("fixture")),
            ("exit", json::number(if i < count { 1 } else { 0 })),
            ("patch_sha256", json::string("a".repeat(64))),
        ]);
        bytes.extend_from_slice(&json::default_bytes(&row, false).unwrap());
        bytes.push(b'\n');
    }
    fs::write(&path, &bytes).unwrap();
    let inode = fs::metadata(&path).unwrap().ino();
    let invoke = || {
        let result = run_with_host(
            "inbox",
            &args(&[
                "--repo",
                &repo.path().to_string_lossy(),
                "--json",
                "--fix-safe",
            ]),
            repo.path(),
            &AtomicBool::new(false),
            &mut Dummy,
            &CustomHost { plan: GroupPlan },
        );
        assert_eq!(result.0, 0, "{}", String::from_utf8_lossy(&result.2));
    };
    invoke();
    let repaired = fs::read(&path).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    assert!(repaired.starts_with(&bytes));
    let rows = repaired
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| json::parse(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), count * 2 + 2);
    for (i, row) in rows.iter().skip(count + 2).enumerate() {
        assert_eq!(row.text("resolves_event_id"), format!("event-{i}"));
        assert!(
            row.text("reason")
                .starts_with(&format!("superseded by event-{count} "))
        );
    }
    invoke();
    assert_eq!(fs::read(&path).unwrap(), repaired);
}

// ---- Stage G: multi-host/parallel projections ----

fn view(tool: &str, repo: &Path, extra: &[&str]) -> (i32, String, String) {
    let mut argv = vec!["--repo"];
    let repo_text = repo.to_string_lossy().into_owned();
    argv.push(&repo_text);
    argv.extend_from_slice(extra);
    let (code, out, err) = run_with_host(
        tool,
        &args(&argv),
        repo,
        &AtomicBool::new(false),
        &mut Dummy,
        &CustomHost { plan: GroupPlan },
    );
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}
fn view_json(tool: &str, repo: &Path) -> json::Value {
    let (_, out, err) = view(tool, repo, &["--json"]);
    json::parse(out.as_bytes()).unwrap_or_else(|_| panic!("{tool}: {out} {err}"))
}
fn inbox_codes(repo: &Path) -> Vec<String> {
    view_json("inbox", repo)
        .get("items")
        .array()
        .unwrap()
        .iter()
        .map(|i| i.text("code").to_owned())
        .collect()
}

fn blocked_attempt(id: &str, provider: &str, tool: &str, reason: &str, ts: &str) -> String {
    let att = format!("att_{id:0>32}");
    let event = |seq: u32, extra: &str| {
        format!(
            r#"{{"schema":1,"attempt_id":"{att}","event_id":"aevt_{id:0>28}{seq:04}","seq":{seq},"ts":"{ts}","actor":{{"kind":"owner","name":"agent-events"}},{extra}}}"#
        )
    };
    [
        event(1, &format!(r#""event_type":"attempt.created","from_state":null,"to_state":"queued","provider":"{provider}","tool":"{tool}","run_id":"run_{id}","task_id":"t-{id}","refs":{{}}"#)),
        event(2, r#""event_type":"attempt.state_changed","from_state":"queued","to_state":"starting""#),
        event(3, r#""event_type":"attempt.state_changed","from_state":"starting","to_state":"working""#),
        event(4, &format!(r#""event_type":"attempt.state_changed","from_state":"working","to_state":"blocked","reason_code":"{reason}""#)),
    ]
    .join("\n")
}

#[test]
fn inbox_defers_week_old_expired_agent_attempts_and_counts_only_p1_p2() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let day = |days: i64| {
        (oms_command_journal::tz::current_utc_now() - chrono::Duration::days(days))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string()
    };
    let rows = [
        blocked_attempt("a1", "codex", "peer-delegate", "heartbeat_expired", &day(8)),
        blocked_attempt(
            "a2",
            "claude",
            "peer-delegate",
            "heartbeat_expired",
            &day(6),
        ),
        blocked_attempt("a3", "local", "patch-admit", "heartbeat_expired", &day(30)),
        blocked_attempt("a4", "claude", "peer-delegate", "provider-failed", &day(30)),
        blocked_attempt(
            "a5",
            "codex",
            "peer-delegate",
            "heartbeat_expired",
            "2999-01-01T00:00:00Z",
        ),
        blocked_attempt("a6", "", "peer-delegate", "heartbeat_expired", &day(30)),
    ];
    let ledger = repo.path().join(".oms/lifecycle/events.jsonl");
    fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    fs::write(&ledger, rows.join("\n") + "\n").unwrap();

    let inbox = view_json("inbox", repo.path());
    let items = inbox.get("items").array().unwrap();
    let item = |code: &str| items.iter().find(|i| i.text("code") == code).cloned();
    let live = item("attempts-needing-attention").expect("live attempts stay P1");
    assert_eq!(live.text("priority"), "P1");
    // Fresh, local, other-reason, unnamed-provider and future-stamped attempts never age out.
    assert_eq!(live.get("count").int().unwrap(), 5, "{items:?}");
    let expired = item("expired-attempts").expect("aged agent attempt is P3");
    assert_eq!(expired.text("priority"), "P3");
    assert_eq!(expired.get("count").int().unwrap(), 1);
    // The unfiltered list returns every attempt ever recorded.
    for row in [&live, &expired] {
        assert!(
            row.text("command")
                .ends_with(" list --state blocked --json"),
            "{row:?}"
        );
    }
    let urgent = items
        .iter()
        .filter(|i| ["P1", "P2"].contains(&i.text("priority")))
        .count();
    assert_eq!(inbox.get("actionable").int().unwrap() as usize, urgent);
    assert!(urgent < items.len(), "{items:?}");
    let (_, text, _) = view("inbox", repo.path(), &[]);
    assert!(
        text.starts_with(&format!(
            "oms inbox: {urgent} item(s) (+{} deferred P3)\n",
            items.len() - urgent
        )),
        "{text}"
    );
}

#[test]
fn inbox_recommends_sealing_only_eligible_live_journal_rows() {
    use oms_command_journal::store::JournalStore;
    use oms_command_journal::tz::current_utc_now;

    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let now = current_utc_now();
    let store = JournalStore::open_for_write(repo.path(), None).unwrap();
    // Leave room for state and inbox to sample their clocks across a local month rollover.
    let retained_at = (now + chrono::Duration::days(2)).to_rfc3339();
    for (id, occurred_at) in [
        ("past", "2020-01-15T12:00:00Z"),
        ("retained", retained_at.as_str()),
    ] {
        let raw = format!(
            r#"{{"event_type":"run","occurred_at":"{occurred_at}","source":{{"type":"run-ledger","id":"{id}"}},"verification_status":"not_verified"}}"#
        );
        let event = oms_json::parse_python_ordered(raw.as_bytes()).unwrap();
        assert!(store.record_event(&event, now).unwrap().1);
    }
    let observed = || {
        let unsealed = view_json("state", repo.path())
            .get("work_journal")
            .get("unsealed")
            .int()
            .unwrap();
        let recommended = inbox_codes(repo.path()).contains(&"unsealed-journal".to_owned());
        (unsealed, recommended)
    };
    assert_eq!(observed(), (1, true));
    assert_eq!(store.seal(true, now).unwrap(), 1);
    assert_eq!(observed(), (0, false));
}

#[test]
fn inbox_defers_week_old_automatic_memory_proposals() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let flag = AtomicBool::new(false);
    let shared = repo.path().join(".oms/memory/shared.md");
    // Rewrite the newest note's header stamp; the event id keeps its identity.
    let note = |body: &str, stamp: Option<&str>| {
        let (code, _, error) = oms_command_memory::append_project_note(
            repo.path(),
            "agent",
            "task_close",
            body,
            &flag,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&error));
        if let Some(stamp) = stamp {
            let mut text = fs::read_to_string(&shared).unwrap();
            let at = text.rfind("\n## ").unwrap() + 4;
            text.replace_range(at..at + stamp.len(), stamp);
            fs::write(&shared, text).unwrap();
        }
    };
    note("old-close", Some("2026-01-01T00:00:00Z"));
    note("older-close", Some("2025-06-01T00:00:00Z"));
    note("future-close", Some("2999-01-01T00:00:00Z"));
    note("fresh-close", None);
    let memory = view_json("state", repo.path()).get("memory_review").clone();
    assert!(memory.get("pending").is_int(4), "{memory:?}");
    assert!(memory.get("aged").is_int(2), "{memory:?}");
    let inbox = view_json("inbox", repo.path());
    let items = inbox.get("items").array().unwrap();
    let item = |code: &str| items.iter().find(|i| i.text("code") == code).unwrap();
    assert_eq!(item("pending-memory-review").text("priority"), "P2");
    assert!(item("pending-memory-review").get("count").is_int(2));
    assert_eq!(item("aged-memory-review").text("priority"), "P3");
    assert!(item("aged-memory-review").get("count").is_int(2));
}

#[test]
fn inbox_projects_pending_memory_review_without_accepting_or_copying_notes() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let flag = AtomicBool::new(false);
    let (code, id, error) = oms_command_memory::append_project_note(
        repo.path(),
        "agent",
        "task_close",
        "private-review-fixture body stays in its owner",
        &flag,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&error));
    let id = String::from_utf8(id).unwrap().trim().to_owned();
    let shared = repo.path().join(".oms/memory/shared.md");
    let before = fs::read(&shared).unwrap();
    let snapshot = view_json("state", repo.path());
    assert!(snapshot.get("memory_review").get("healthy").truth());
    assert!(snapshot.get("memory_review").get("pending").is_int(1));
    assert!(!serde_like(&snapshot).contains("private-review-fixture"));
    let inbox = view_json("inbox", repo.path());
    let item = inbox
        .get("items")
        .array()
        .unwrap()
        .iter()
        .find(|r| r.text("code") == "pending-memory-review")
        .unwrap();
    assert!(item.get("count").is_int(1));
    assert!(item.text("command").starts_with("oms agent-memory --repo "));
    assert!(item.text("command").ends_with(" review"));
    assert!(!item.text("command").contains("--accept"));
    let (_, _, _) = view("inbox", repo.path(), &["--fix-safe", "--json"]);
    assert_eq!(fs::read(&shared).unwrap(), before);
    assert!(!repo.path().join(".oms/memory/reviews.jsonl").exists());
    assert!(
        inbox_codes(repo.path())
            .iter()
            .any(|c| c == "pending-memory-review")
    );
    let (code, _, error) = oms_command_memory::run_with_source(
        &args(&["review", "--accept", &id]),
        repo.path(),
        repo.path(),
        &flag,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&error));
    assert_eq!(fs::read(&shared).unwrap(), before);
    assert!(
        !inbox_codes(repo.path())
            .iter()
            .any(|c| c == "pending-memory-review")
    );

    let (code, second_id, error) = oms_command_memory::append_project_note(
        repo.path(),
        "agent",
        "task_close",
        "second-private-fixture remains visible beside a bad receipt row",
        &flag,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&error));
    let _second_id = String::from_utf8(second_id).unwrap().trim().to_owned();
    let mut receipts = fs::read(repo.path().join(".oms/memory/reviews.jsonl")).unwrap();
    receipts.extend_from_slice(b"{malformed receipt}\n");
    fs::write(repo.path().join(".oms/memory/reviews.jsonl"), receipts).unwrap();
    let snapshot = view_json("state", repo.path());
    assert!(!snapshot.get("memory_review").get("healthy").truth());
    assert_eq!(snapshot.get("memory_review").text("status"), "partial");
    assert!(snapshot.get("memory_review").get("pending").is_int(1));
    assert!(snapshot.get("memory_review").get("skipped").is_int(1));
    let (_, rendered_state, _) = view("state", repo.path(), &[]);
    assert!(
        rendered_state.contains(
            "1 proposal(s) await explicit review (partial: 1 invalid row(s) skipped); unverified"
        ),
        "{rendered_state}"
    );
    let partial_codes = inbox_codes(repo.path());
    assert!(partial_codes.iter().any(|c| c == "pending-memory-review"));
    assert!(partial_codes.iter().any(|c| c == "memory-review-partial"));
    assert!(
        !partial_codes
            .iter()
            .any(|c| c == "memory-review-unavailable")
    );

    fs::remove_file(repo.path().join(".oms/memory/reviews.jsonl")).unwrap();
    fs::File::options()
        .write(true)
        .open(&shared)
        .unwrap()
        .set_len(4 * 1024 * 1024 + 1)
        .unwrap();
    assert!(oms_command_memory::pending_review(repo.path(), &flag).is_err());
    let unavailable = view_json("state", repo.path());
    assert!(!unavailable.get("memory_review").get("healthy").truth());
    assert_eq!(
        unavailable.get("memory_review").get("pending"),
        &json::Value::Null
    );
    assert_eq!(
        unavailable.get("memory_review").get("skipped"),
        &json::Value::Null
    );
    assert!(
        inbox_codes(repo.path())
            .iter()
            .any(|c| c == "memory-review-unavailable")
    );
    fs::remove_file(&shared).unwrap();
    let target = repo.path().join("untrusted-memory.md");
    fs::write(&target, &before).unwrap();
    std::os::unix::fs::symlink(&target, &shared).unwrap();
    assert!(oms_command_memory::pending_review(repo.path(), &flag).is_err());
}

fn put(repo: &Path, rel: &str, body: &str, mode: u32) {
    let path = repo.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
}
fn tree(repo: &Path) -> Vec<(String, u64, u32)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, u64, u32)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if rel == ".git" {
                continue;
            }
            out.push((rel, meta.len(), meta.permissions().mode()));
            if meta.is_dir() {
                walk(&path, root, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(repo, repo, &mut out);
    out.sort();
    out
}
const SECTIONS: [&str; 6] = [
    "remote_targets",
    "exec_snapshots",
    "remote_operations",
    "slurm_submissions",
    "plan_contracts",
    "late_results",
];
fn digest(value: &json::Value, drop: &[&str]) -> String {
    let mut payload = value.clone();
    for key in drop {
        payload.remove(key);
    }
    json::hash(&payload).unwrap()
}

fn seed_fleet(repo: &Path) {
    seed(repo);
    let fp = "a".repeat(64);
    put(
        repo,
        ".oms/runtime/targets.json",
        &format!(
            r#"{{"schema":1,"targets":{{"gpu":{{"ssh_alias":"gpu1","workdir":"~/r","scheduler":"slurm","execution_approved":true,"approved_fingerprint":"{fp}"}},"lab":{{"ssh_alias":"lab1","workdir":"~/r","execution_approved":true,"approved_fingerprint":""}}}}}}"#
        ),
        0o600,
    );
    let mut snap = json::parse(
        br#"{"schema":1,"head_sha":"0000000000000000000000000000000000000000","tree_sha":"1111111111111111111111111111111111111111","lockfiles":{}}"#,
    )
    .unwrap();
    let d = digest(&snap, &[]);
    snap.set("snapshot_sha256", json::string(&d)).unwrap();
    put(
        repo,
        &format!(".oms/runtime/snapshots/{d}.json"),
        &String::from_utf8(json::canonical(&snap).unwrap()).unwrap(),
        0o644,
    );
    for (id, state) in [
        ("op-run", "running"),
        ("op-unk", "unknown"),
        ("op-bad", "failed"),
    ] {
        put(
            repo,
            &format!(".oms/runtime/remote-ops/{id}.json"),
            &format!(
                r#"{{"schema":1,"op_id":"{id}","action":"exec","state":"{state}","target":"gpu","remote_dir":"~/hidden/dir","stdout":"TOPSECRET-OUT","stderr":"TOPSECRET-ERR","started_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:0{}Z","exit_code":1}}"#,
                id.len() % 10
            ),
            0o600,
        );
    }
    let rows = [
        r#"{"schema":1,"type":"intent","key":"k1","attempt":"a1","task_id":"t1","attempt_id":"att-1","exec_snapshot_sha256":"abc"}"#,
        r#"{"schema":1,"type":"submitted","key":"k1","attempt":"a1","job_id":"77","cluster_name":"c1"}"#,
        r#"{"schema":1,"type":"intent","key":"k2","attempt":"a2"}"#,
        r#"{"schema":1,"type":"intent","key":"k3","attempt":"a3"}"#,
        r#"{"schema":1,"type":"failed","key":"k3","attempt":"a3","exit":1}"#,
        r#"{"schema":1,"type":"intent","key":"k4","attempt":"a4"}"#,
        r#"{"schema":1,"type":"submitted","key":"k4","attempt":"a4","job_id":"88"}"#,
        r#"{"schema":1,"type":"reconciled","key":"k4","attempt":"a4","job_id":"88","state":"succeeded"}"#,
    ];
    put(
        repo,
        ".oms/slurm-submits.jsonl",
        &(rows.join("\n") + "\n"),
        0o600,
    );
    let mut version = json::parse(br#"{"version":1,"summary":"v1"}"#).unwrap();
    let d = digest(&version, &[]);
    version.set("status", json::string("proposed")).unwrap();
    version.set("sha256", json::string(d)).unwrap();
    let contract = json::object([
        ("id", json::string("api")),
        ("accepted_version", json::number(0)),
        ("accepted_sha256", json::string("")),
        ("versions", json::object([("1", version)])),
    ]);
    let registry = json::object([
        ("schema", json::number(1)),
        ("contracts", json::object([("api", contract)])),
    ]);
    put(
        repo,
        ".oms/plan/contracts.json",
        &String::from_utf8(json::canonical(&registry).unwrap()).unwrap(),
        0o600,
    );
    put(
        repo,
        ".oms/plan/tasks.json",
        r#"{"schema":1,"tasks":{"t1":{"id":"t1","title":"t","state":"ready","depends":[],"allowed_paths":["a"],"forbidden_paths":[],"verify":"true","role":"builder","assignment":{},"provider":"","ttl":"","artifact":"","patch":"","reason":"","executor_id":"","executor_soul_sha256":"","autopilot_owner_id":"","lease_epoch":0,"lease_id":"","review_lease_id":"","repair_count":0,"repair_artifact":"","created":"2026-01-01T00:00:00Z","updated":"2026-01-01T00:00:00Z","contracts":["api@v1"]}}}"#,
        0o664,
    );
    put(
        repo,
        ".oms/plan/late-results.jsonl",
        "{\"schema\":1,\"ts\":\"2026-01-01T00:00:00Z\",\"task_id\":\"t1\",\"supplied_lease_id\":\"old\",\"current_lease_id\":\"new\",\"reason\":\"stale_lease\",\"patch\":\"SECRET-PATCH.diff\"}\n",
        0o600,
    );
}

#[test]
fn fleet_sections_default_clean_and_reads_write_nothing() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let before = tree(repo.path());
    let state = view_json("state", repo.path());
    for key in SECTIONS {
        let s = state.get(key);
        assert!(
            s.get("healthy").truth() && !s.get("present").truth(),
            "{key}"
        );
        assert_eq!(s.get("total").int().unwrap(), 0, "{key}");
    }
    let codes = inbox_codes(repo.path());
    for code in [
        "unknown-remote-operations",
        "unknown-slurm-submissions",
        "stale-plan-contracts",
        "quarantined-late-results",
    ] {
        assert!(!codes.iter().any(|c| c == code), "{codes:?}");
    }
    let verify = verify_findings(repo.path(), &CustomHost { plan: GroupPlan });
    assert!(
        !SECTIONS
            .iter()
            .any(|s| verify.iter().any(|f| f.starts_with(s))),
        "{verify:?}"
    );
    assert!(
        view("dashboard", repo.path(), &[])
            .1
            .contains("OMS dashboard")
    );
    assert!(
        view_json("dashboard", repo.path())
            .get("fleet")
            .object()
            .is_ok()
    );
    assert_eq!(tree(repo.path()), before, "read views must not write");
    assert!(!repo.path().join(".oms/runtime").exists());
}

#[test]
fn fleet_valid_records_project_across_every_view_without_leaking() {
    let Some(repo) = fixture() else { return };
    seed_fleet(repo.path());
    let before = tree(repo.path());
    let state = view_json("state", repo.path());
    for key in SECTIONS {
        assert!(state.get(key).get("healthy").truth(), "{key}: {state:?}");
        assert!(state.get(key).get("present").truth(), "{key}");
    }
    let t = state.get("remote_targets");
    assert_eq!(
        [
            t.get("total"),
            t.get("approved"),
            t.get("unapproved"),
            t.get("slurm_targets")
        ]
        .map(|v| v.int().unwrap()),
        [2, 1, 1, 1]
    );
    assert_eq!(state.get("exec_snapshots").get("total").int().unwrap(), 1);
    let ops = state.get("remote_operations");
    assert_eq!(
        [
            ops.get("total"),
            ops.get("running"),
            ops.get("unknown"),
            ops.get("failed")
        ]
        .map(|v| v.int().unwrap()),
        [3, 1, 1, 1]
    );
    let slurm = state.get("slurm_submissions");
    assert_eq!(
        [
            slurm.get("total_keys"),
            slurm.get("active_submitted"),
            slurm.get("unknown"),
            slurm.get("failed"),
            slurm.get("reconciled"),
        ]
        .map(|v| v.int().unwrap()),
        [4, 1, 1, 1, 1]
    );
    assert!(
        slurm
            .get("recent")
            .array()
            .unwrap()
            .iter()
            .any(|r| r.text("job_id") == "77"
                && r.text("task_id") == "t1"
                && r.text("cluster") == "c1")
    );
    let contracts = state.get("plan_contracts");
    assert_eq!(contracts.get("total").int().unwrap(), 1);
    assert_eq!(contracts.get("proposed_unaccepted").int().unwrap(), 1);
    assert_eq!(contracts.get("stale_task_count").int().unwrap(), 1);
    assert_eq!(state.get("late_results").get("total").int().unwrap(), 1);
    assert_eq!(state.get("plan").get("contract_count").int().unwrap(), 1);

    let codes = inbox_codes(repo.path());
    for code in [
        "unknown-remote-operations",
        "unknown-slurm-submissions",
        "stale-plan-contracts",
        "quarantined-late-results",
    ] {
        assert!(codes.iter().any(|c| c == code), "{code} in {codes:?}");
    }
    let inbox = view_json("inbox", repo.path());
    assert!(inbox.get("safe_actions").array().unwrap().is_empty());
    let unknown = inbox
        .get("items")
        .array()
        .unwrap()
        .iter()
        .find(|i| i.text("code") == "unknown-remote-operations")
        .unwrap();
    assert!(
        unknown.text("command").contains("reconcile") && unknown.text("command").contains("op-unk")
    );
    assert_eq!(unknown.text("priority"), "P1");
    let late = inbox
        .get("items")
        .array()
        .unwrap()
        .iter()
        .find(|i| i.text("code") == "quarantined-late-results")
        .unwrap();
    assert_eq!(late.text("priority"), "P3");
    // The hint must name a view that shows the quarantined task, not plan status.
    assert!(
        late.text("command").starts_with("oms state --repo "),
        "{late:?}"
    );
    let (code, rendered, err) = view("state", repo.path(), &[]);
    assert_eq!(code, 0, "{err}");
    assert!(
        rendered.contains("late results: 1 total, latest: t1 (stale_lease)")
            && !rendered.contains("SECRET-PATCH"),
        "{rendered}"
    );
    // Newest first, three shown; the overflow counts every other record.
    let rows: String = (1..=6)
        .map(|i| format!("{{\"schema\":1,\"task_id\":\"t{i}\",\"reason\":\"stale_lease\"}}\n"))
        .collect();
    let late_path = repo.path().join(".oms/plan/late-results.jsonl");
    let original = fs::read(&late_path).unwrap();
    put(repo.path(), ".oms/plan/late-results.jsonl", &rows, 0o600);
    let (code, rendered, err) = view("state", repo.path(), &[]);
    assert_eq!(code, 0, "{err}");
    assert!(
        rendered.contains("late results: 6 total, latest: t6 (stale_lease), t5 (stale_lease), t4 (stale_lease) +3 more"),
        "{rendered}"
    );
    fs::write(&late_path, original).unwrap();

    let verify = verify_findings(repo.path(), &CustomHost { plan: GroupPlan });
    assert!(
        !SECTIONS
            .iter()
            .any(|s| verify.iter().any(|f| f.starts_with(s))),
        "{verify:?}"
    );

    let dashboard = view_json("dashboard", repo.path());
    assert_eq!(
        dashboard
            .get("fleet")
            .get("remote_operations")
            .get("unknown")
            .int()
            .unwrap(),
        1
    );
    let mut text = view("dashboard", repo.path(), &[]).1;
    text.push_str(&view("state", repo.path(), &[]).1);
    for needle in ["fleet remote ops:", "## Fleet", "1 unknown"] {
        assert!(text.contains(needle), "{needle}\n{text}");
    }
    let everything = [
        serde_like(&state),
        serde_like(&dashboard),
        serde_like(&inbox),
        text,
    ]
    .join("\n");
    for secret in ["TOPSECRET", "hidden/dir", "SECRET-PATCH"] {
        assert!(!everything.contains(secret), "{secret} leaked");
    }
    assert_eq!(tree(repo.path()), before, "read views must not write");
}
fn serde_like(value: &json::Value) -> String {
    String::from_utf8(json::canonical(value).unwrap()).unwrap()
}

#[test]
fn fleet_corruption_is_isolated_into_degraded_sections_and_findings() {
    let Some(repo) = fixture() else { return };
    seed_fleet(repo.path());
    let root = repo.path();
    put(
        root,
        ".oms/runtime/remote-ops/loose.json",
        r#"{"schema":1,"op_id":"loose","state":"failed"}"#,
        0o644,
    );
    put(
        root,
        ".oms/runtime/remote-ops/mismatch.json",
        r#"{"schema":1,"op_id":"other","state":"failed"}"#,
        0o600,
    );
    std::os::unix::fs::symlink(
        "op-run.json",
        root.join(".oms/runtime/remote-ops/link.json"),
    )
    .unwrap();
    put(
        root,
        &format!(".oms/runtime/snapshots/{}.json", "b".repeat(64)),
        r#"{"schema":1,"snapshot_sha256":"x"}"#,
        0o644,
    );
    put(
        root,
        ".oms/runtime/snapshots/garbage.json",
        "not json",
        0o644,
    );
    fs::write(
        root.join(".oms/slurm-submits.jsonl"),
        fs::read_to_string(root.join(".oms/slurm-submits.jsonl")).unwrap()
            + "not-json\n{\"schema\":1,\"type\":\"bogus\",\"key\":\"k\",\"attempt\":\"a\"}\n",
    )
    .unwrap();
    fs::set_permissions(
        root.join(".oms/plan/contracts.json"),
        Permissions::from_mode(0o644),
    )
    .unwrap();
    put(
        root,
        ".oms/plan/late-results.jsonl",
        "{\"schema\":2,\"task_id\":\"t1\"}\n",
        0o600,
    );
    put(root, ".oms/runtime/targets.json", "[1]", 0o600);
    let before = tree(root);

    let (code, _, err) = view("state", root, &["--json"]);
    assert_eq!(code, 0, "{err}");
    let state = view_json("state", root);
    for key in SECTIONS {
        assert!(
            !state.get(key).get("healthy").truth(),
            "{key} should degrade"
        );
        assert!(state.get(key).get("invalid").int().unwrap() > 0, "{key}");
    }
    // Healthy records beside corrupt siblings still count.
    assert_eq!(
        state.get("remote_operations").get("unknown").int().unwrap(),
        1
    );
    let (code, out, _) = view("state-verify", root, &["--json"]);
    assert_eq!(code, 1);
    let report = json::parse(out.as_bytes()).unwrap();
    let findings = report.get("findings").array().unwrap();
    for key in SECTIONS {
        assert!(findings.iter().any(|f| f.text("family") == key), "{key}");
    }
    let all: String = findings
        .iter()
        .map(|f| f.text("message"))
        .collect::<Vec<_>>()
        .join("\n");
    for needle in [
        "mode 0600",
        "symlink",
        "mismatched op_id",
        "digest verification",
        "malformed ledger row",
    ] {
        assert!(all.contains(needle), "{needle}\n{all}");
    }
    assert!(view("dashboard", root, &[]).1.contains("DEGRADED"));
    assert_eq!(tree(root), before, "read views must not write");
}

#[test]
fn fleet_scan_bound_degrades_one_section_without_failing_views() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let dir = repo.path().join(".oms/runtime/snapshots");
    fs::create_dir_all(&dir).unwrap();
    for i in 0..=10_000 {
        fs::write(dir.join(format!("{i}.json")), b"").unwrap();
    }
    let state = view_json("state", repo.path());
    let s = state.get("exec_snapshots");
    assert!(!s.get("healthy").truth());
    assert!(
        s.get("problems").array().unwrap()[0]
            .str()
            .unwrap()
            .contains("cannot be scanned")
    );
    assert!(state.get("remote_operations").get("healthy").truth());
}

#[test]
fn state_verify_survives_more_than_fifty_thousand_nonjsonl_artifacts() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let dir = repo.path().join(".oms/artifacts/blobs");
    fs::create_dir_all(&dir).unwrap();
    for i in 0..50_001 {
        fs::write(dir.join(format!("{i}.out")), b"").unwrap();
    }
    let (code, out, err) = view("state-verify", repo.path(), &["--json"]);
    assert!(!err.contains("scan entry limit"), "{err}");
    assert!(code == 0 || code == 1, "{code}: {out} {err}");
    assert!(
        json::parse(out.as_bytes())
            .unwrap()
            .get("findings")
            .array()
            .is_ok()
    );
}

#[test]
fn failure_ledger_list_warns_when_invalid_rows_are_skipped() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let valid = "{\"schema\":2,\"event\":\"fail\",\"ts\":\"2026-01-01T00:00:00Z\",\"agent\":\"a\",\"fingerprint\":\"okfp\",\"kind\":\"cmd\",\"cmd\":\"run-it\",\"exit\":1}\n";
    let bad = "not json\n";
    let warning = "fail-ledger: skipped 1 invalid ledger row(s)\n";
    let list = |json: bool| {
        let extra: &[&str] = if json { &["list", "--json"] } else { &["list"] };
        view("fail-ledger", repo.path(), extra)
    };
    let seed_rows = |rows: &str| put(repo.path(), ".oms/failures.jsonl", rows, 0o600);

    seed_rows(valid);
    let (code, out, err) = list(false);
    assert_eq!((code, err.as_str()), (0, ""));
    assert!(out.contains("okfp"), "{out}");
    let other = fixture_with_ledger(None).unwrap();
    let (code, bytes, _) = run_with_host(
        "fail-ledger",
        &args(&["--repo", other.path().to_str().unwrap(), "list"]),
        repo.path(),
        &AtomicBool::new(false),
        &mut Dummy,
        &CustomHost { plan: GroupPlan },
    );
    assert_eq!(code, 0);
    assert!(!String::from_utf8_lossy(&bytes).contains("okfp"));

    seed_rows(bad);
    let (code, out, err) = list(false);
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (0, "no failures\n", warning)
    );
    let (code, out, err) = list(true);
    assert_eq!((code, err.as_str()), (0, ""));
    let report = json::parse(out.as_bytes()).unwrap();
    assert_eq!(report.get("invalid_rows").int().unwrap(), 1);

    seed_rows(&format!("{bad}{valid}"));
    let (code, out, err) = list(false);
    assert_eq!((code, err.as_str()), (0, warning));
    assert!(out.contains("okfp") && !out.contains("not json"), "{out}");
    let (_, out, err) = list(true);
    assert_eq!(err, "");
    let report = json::parse(out.as_bytes()).unwrap();
    assert_eq!(report.get("invalid_rows").int().unwrap(), 1);
    assert_eq!(report.get("failures").array().unwrap().len(), 1);

    // Fingerprints are listed in first-seen order, with the latest failure for each.
    let mut rows = (0..1024)
        .rev()
        .map(|i| valid.replace("okfp", &i.to_string()))
        .collect::<String>();
    rows.push_str(&valid.replace("okfp", "1023").replace("run-it", "latest"));
    seed_rows(&rows);
    let (code, out, err) = list(true);
    assert_eq!((code, err.as_str()), (0, ""));
    let report = json::parse(out.as_bytes()).unwrap();
    let failures = report.get("failures").array().unwrap();
    assert_eq!(failures.len(), 1024);
    assert_eq!(failures[0].text("fingerprint"), "1023");
    assert_eq!(failures[0].text("cmd"), "latest");
    assert_eq!(failures[0].get("count").int().unwrap(), 2);
    assert_eq!(failures[1023].text("fingerprint"), "0");
    let (code, out, err) = view(
        "fail-ledger",
        repo.path(),
        &["list", "--json", "--limit", "1"],
    );
    assert_eq!((code, err.as_str()), (0, ""));
    let limited = json::parse(out.as_bytes()).unwrap();
    assert_eq!(limited.get("omitted").int().unwrap(), 1023);
    assert_eq!(limited.get("failures").array().unwrap(), &failures[..1]);
}

#[test]
fn applying_gc_does_not_create_an_absent_failure_store() {
    const LEDGER: &str = "foreign/.oms/failures.jsonl";
    let Some(repo) = fixture_with_ledger(Some(LEDGER)) else {
        return;
    };
    let root = repo.path();
    fs::create_dir(root.join(".oms")).unwrap();
    let apply = || view("gc", root, &["--apply", "--json"]);
    let foreign = root.join("foreign");
    for parent in [&foreign, &foreign.join(".oms")] {
        let (code, _, err) = apply();
        assert_eq!(code, 0, "{err}");
        assert!(
            fs::symlink_metadata(parent).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        );
        fs::create_dir(parent).unwrap();
    }
    let (code, _, err) = apply();
    assert_eq!(code, 0, "{err}");
    assert!(tree(&foreign.join(".oms")).is_empty());

    put(root, LEDGER, "malformed\n", 0o600);
    let (code, _, err) = apply();
    assert_ne!(code, 0);
    assert!(err.contains("malformed failure ledger"), "{err}");
    assert_eq!(fs::read(root.join(LEDGER)).unwrap(), b"malformed\n");

    fs::rename(&foreign, root.join("saved")).unwrap();
    fs::create_dir(root.join("empty")).unwrap();
    std::os::unix::fs::symlink("empty", &foreign).unwrap();
    assert_ne!(apply().0, 0);
    assert!(tree(&root.join("empty")).is_empty());
}

#[test]
fn failure_writers_share_peer_store_lock_across_launch_environments() {
    let record = [
        "record",
        "--cmd",
        "synthetic",
        "--exit",
        "1",
        "--fingerprint",
        "a",
    ];
    let resolve = ["resolve", "--fingerprint", "a"];
    let Some(fixture) = contention_fixture() else {
        return;
    };
    let repo = fixture.path();
    let dir = repo.join(".oms");
    let path = dir.join("failures.jsonl");
    assert_ne!(view("fail-ledger", repo, &resolve).0, 0);
    assert!(!dir.exists());
    assert_eq!(
        view("fail-ledger", repo, &["record", "--cmd", "synthetic"]).0,
        2
    );
    assert!(!dir.exists());
    let (code, _, err) = view("fail-ledger", repo, &record);
    assert_eq!(code, 0, "{err}");
    let original = fs::read(&path).unwrap();
    let key = format!("file-{}", json::sha(b"failures.jsonl"));
    assert!(dir.join(".oms-locks").join(&key).is_file());
    let other = repo.join("other-locks");
    let settings = oms_lock::Settings::from_env().unwrap();
    let current = oms_lock::Lock::for_file(&path, settings.clone()).unwrap();
    let peer = oms_lock::Lock::for_file(
        &path,
        oms_lock::Settings {
            lock_dir: Some(other.clone()),
            ..settings
        },
    )
    .unwrap();
    assert_ne!(current.path(), peer.path());
    let legacy = peer.try_acquire().unwrap();
    let store = oms_lock::Lock::for_store(&dir, &key, oms_lock::Mode::Flock)
        .unwrap()
        .try_acquire()
        .unwrap();
    for (tool, args) in [
        ("fail-ledger", &record[..]),
        ("fail-ledger", &resolve[..]),
        ("gc", &["--apply", "--json"][..]),
    ] {
        let (code, _, err) = view(tool, repo, args);
        assert_eq!(code, 75, "{tool}: {err}");
        assert!(err.contains("Busy"), "{err}");
    }
    assert!(other.is_dir());
    assert_eq!(fs::read(&path).unwrap(), original);
    drop((store, legacy));
    assert_eq!(view("fail-ledger", repo, &resolve).0, 0);
    let moved = repo.join("moved");
    fs::rename(&dir, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &dir).unwrap();
    let saved = fs::read(&path).unwrap();
    assert_ne!(view("fail-ledger", repo, &record).0, 0);
    assert_eq!(fs::read(&path).unwrap(), saved);
}

#[test]
fn quarantine_rejects_foreign_state_and_child_authority() {
    use std::os::unix::ffi::OsStringExt;
    if let Ok(key) = std::env::var("OMS_TEST_RECOVERY_AUTHORITY") {
        assert!(matches!(
            key.as_str(),
            "OMS_STATE_REPO"
                | "OMS_FAIL_LEDGER"
                | "OMS_HARNESS_CHILD"
                | "OMS_HARNESS_DELEGATE_DEPTH"
        ));
        // No test flag may introduce a path outside the new fixture.
        for &name in REDIRECTS {
            if name == key && matches!(name, "OMS_STATE_REPO" | "OMS_FAIL_LEDGER") {
                assert_eq!(std::env::var_os(name).unwrap(), "foreign");
            } else {
                assert!(std::env::var_os(name).is_none());
            }
        }
        let repo = TempRepo::new();
        if key == "OMS_STATE_REPO" {
            assert!(
                Command::new("git")
                    .args(["init", "-q", "foreign"])
                    .current_dir(repo.path())
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let before = tree(repo.path());
        let hash = json::sha(b"synthetic");
        let (code, out, err) = view(
            "fail-ledger",
            repo.path(),
            &[
                "quarantine",
                "--line",
                "2",
                "--json",
                "--apply",
                "--expected-ledger-sha256",
                &hash,
                "--expected-row-sha256",
                &hash,
            ],
        );
        assert_eq!(code, 2);
        assert!(
            out.is_empty() && err.contains("requires parent authority"),
            "{err}"
        );
        assert!(!repo.path().join(".oms").exists());
        assert_eq!(tree(repo.path()), before);
        return;
    }
    let Some(repo) = fixture() else { return };
    for (key, value) in [
        ("OMS_HARNESS_CHILD", OsString::from_vec(vec![0xff])),
        ("OMS_HARNESS_DELEGATE_DEPTH", OsString::from_vec(vec![0xff])),
        ("OMS_HARNESS_CHILD", "1".into()),
        ("OMS_HARNESS_DELEGATE_DEPTH", "1".into()),
        ("OMS_STATE_REPO", "foreign".into()),
        ("OMS_FAIL_LEDGER", "foreign".into()),
    ] {
        exact(
            Command::new(std::env::current_exe().unwrap())
                .env("OMS_TEST_RECOVERY_AUTHORITY", key)
                .env(key, value),
        );
    }
    assert!(!repo.path().join(".oms").exists());
}

#[test]
fn quarantine_replaces_only_the_bound_row_and_remains_open() {
    use std::os::unix::fs::MetadataExt;
    let Some(repo) = contention_fixture() else {
        return;
    };
    let dir = repo.path().join(".oms");
    let path = dir.join("failures.jsonl");
    let prefix = " { \"event\":\"fail\",\"fingerprint\":\"old\",\"cmd\":\"private-command\" }\r\n";
    let bad = "{\"summary\":\"private-fragment\n";
    let suffix = "{\"event\":\"resolved\",\"fingerprint\":\"old\",\"how\":\"private-note\"}\n";
    let original = format!("{prefix}{bad}{suffix}");
    put(repo.path(), ".gitignore", ".oms/\n", 0o600);
    put(repo.path(), ".oms/failures.jsonl", &original, 0o600);
    fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
    let call = |extra: &[&str]| {
        let mut argv = vec!["quarantine", "--line", "2", "--json"];
        argv.extend_from_slice(extra);
        let (code, out, err) = view("fail-ledger", repo.path(), &argv);
        assert!(!out.contains("private-") && !err.contains("private-"));
        (code, out, err)
    };
    let before = tree(repo.path());
    for extra in [
        &["--json"][..],
        &["--line=2"],
        &["--repo", "."],
        &["--apply"],
        &["--expected-row-sha256", &json::sha(bad)],
        &["--restore"],
        &["--limit=0"],
        &["--cmd", "private-command"],
        &["--private-option"],
        &["--"],
        &["--help"],
    ] {
        let (code, _, err) = call(extra);
        assert_eq!(code, 2);
        assert!(
            err.contains("invalid fail-ledger quarantine controls"),
            "{err}"
        );
    }
    let (_, _, err) = view("fail-ledger", repo.path(), &["quarantine", "--line", "2"]);
    assert!(err.contains("invalid fail-ledger quarantine controls"));
    let ledger = json::sha(&original);
    let row_hash = json::sha(bad);
    let apply = [
        "--apply",
        "--expected-ledger-sha256",
        &ledger,
        "--expected-row-sha256",
        &row_hash,
    ];
    for i in [2, 4] {
        let mut duplicate = apply.to_vec();
        duplicate.extend_from_slice(&apply[i - 1..=i]);
        assert!(
            call(&duplicate)
                .2
                .contains("invalid fail-ledger quarantine controls")
        );
    }
    assert_ne!(call(&[&apply[..], &["--apply"]].concat()).0, 0);
    let (code, out, err) = call(&[]);
    if ["OMS_HARNESS_CHILD", "OMS_HARNESS_DELEGATE_DEPTH"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty() && v != "0"))
    {
        assert_eq!(code, 2);
        assert!(err.contains("requires parent authority"));
        assert!(call(&apply).2.contains("requires parent authority"));
        assert_eq!(tree(repo.path()), before);
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        return;
    }
    if ![0, rustix::process::getuid().as_raw()].contains(&fs::metadata("/").unwrap().uid()) {
        assert_eq!(code, 2);
        assert!(err.contains("unsafe or changed quarantine workspace"));
        assert_eq!(tree(repo.path()), before);
        eprintln!("Unmapped root owner. Verified refusal instead of publication.");
        return;
    }
    assert_eq!(code, 0, "{err}");
    let preview = json::parse(out.as_bytes()).unwrap();
    assert_eq!(preview.text("outcome"), "preview");
    assert_eq!(preview.text("ledger_sha256"), json::sha(&original));
    assert_eq!(preview.text("row_sha256"), json::sha(bad));
    assert_eq!(tree(repo.path()), before);
    let backup = repo.path().join(preview.text("backup"));
    assert!(!backup.exists());
    let key = format!("file-{}", json::sha(b"failures.jsonl"));
    let writer = oms_lock::Lock::for_store(&dir, &key, oms_lock::Mode::Flock)
        .unwrap()
        .try_acquire()
        .unwrap();
    let (code, out, err) = call(&apply);
    assert_eq!(code, 75, "{err}");
    assert!(out.is_empty() && err.contains("Busy"), "{err}");
    assert!(fs::symlink_metadata(&backup).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    drop(writer);
    for i in [2, 4] {
        let mut mismatch = apply;
        mismatch[i] = if i == 2 { &row_hash } else { &ledger };
        assert!(call(&mismatch).2.contains("proof mismatch"));
    }
    let appended = format!("{original}{suffix}");
    fs::write(&path, &appended).unwrap();
    assert!(call(&apply).2.contains("proof mismatch"));
    assert_eq!(fs::read_to_string(&path).unwrap(), appended);
    fs::write(&path, &original).unwrap();
    fs::write(repo.path().join(".gitignore"), "").unwrap();
    assert!(call(&apply).2.contains("ignored by Git"));
    fs::write(repo.path().join(".gitignore"), ".oms/\n").unwrap();
    assert!(!backup.exists());
    for tracked in [&path, &backup] {
        if tracked == &backup {
            put(repo.path(), preview.text("backup"), &original, 0o600);
        }
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(repo.path())
                    .args(args)
                    .arg(tracked)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["add", "-f", "-N", "--"]);
        assert!(call(&[]).2.contains("ignored by Git"));
        assert!(call(&apply).2.contains("ignored by Git"));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        git(&["update-index", "--force-remove", "--"]);
        if tracked == &backup {
            assert_eq!(fs::read_to_string(&backup).unwrap(), original);
            fs::remove_file(&backup).unwrap();
        } else {
            assert!(!backup.exists());
        }
    }
    for file in [&path, &backup] {
        let saved = dir.join("saved");
        fs::rename(&path, &saved).unwrap();
        if file == &backup {
            put(repo.path(), ".oms/failures.jsonl", &original, 0o600);
        }
        std::os::unix::fs::symlink(&saved, file).unwrap();
        assert_ne!(call(&apply).0, 0);
        fs::remove_file(file).unwrap();
        fs::hard_link(&saved, file).unwrap();
        assert_ne!(call(&apply).0, 0);
        fs::remove_file(file).unwrap();
        fs::write(file, &original).unwrap();
        fs::set_permissions(file, Permissions::from_mode(0o640)).unwrap();
        assert_ne!(call(&apply).0, 0);
        fs::remove_file(file).unwrap();
        fs::rename(&saved, &path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
    fs::set_permissions(&dir, Permissions::from_mode(0o750)).unwrap();
    assert_ne!(call(&apply).0, 0);
    fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
    put(repo.path(), preview.text("backup"), "private-stale", 0o600);
    assert!(call(&apply).2.contains("conflicting quarantine snapshot"));
    assert_eq!(fs::read_to_string(&backup).unwrap(), "private-stale");
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    fs::remove_file(&backup).unwrap();
    let (code, out, err) = call(&apply);
    assert_eq!(code, 0, "{err}");
    let result = json::parse(out.as_bytes()).unwrap();
    assert_eq!(result.text("outcome"), "applied");
    let after = fs::read_to_string(&path).unwrap();
    assert_eq!(result.text("published_sha256"), json::sha(&after));
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);
    for file in [&path, &backup] {
        let meta = file.metadata().unwrap();
        assert_eq!((meta.mode() & 0o7777, meta.nlink()), (0o600, 1));
    }
    let marker = after
        .strip_prefix(prefix)
        .unwrap()
        .strip_suffix(suffix)
        .unwrap();
    assert_eq!(marker.lines().count(), 1);
    assert!(marker.ends_with('\n') && !marker.contains("private-"));
    let row = json::parse(marker.as_bytes()).unwrap();
    assert_eq!(row.get("schema").int().unwrap(), 2);
    assert_eq!(row.text("event"), "fail");
    assert_eq!(row.text("kind"), "recovery");
    assert_eq!(row.get("resolved"), &json::Value::Bool(false));
    assert_eq!(row.get("line").int().unwrap(), 2);
    for key in ["ledger_sha256", "row_sha256", "fingerprint"] {
        assert_eq!(row.text(key), preview.text(key));
    }
    let (code, out, err) = view(
        "fail-ledger",
        repo.path(),
        &["list", "--unresolved", "--json"],
    );
    assert_eq!((code, err.as_str()), (0, ""));
    let report = json::parse(out.as_bytes()).unwrap();
    assert_eq!(report.get("invalid_rows").int().unwrap(), 0);
    let open = report.get("failures").array().unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].text("fingerprint"), row.text("fingerprint"));
    assert_eq!(open[0].text("attention"), "actionable");
    assert_eq!(
        view_json("state", repo.path())
            .get("failures")
            .get("open_total")
            .int()
            .unwrap(),
        1
    );
    let inode = path.metadata().unwrap().ino();
    assert_ne!(call(&apply).0, 0);
    assert_eq!(path.metadata().unwrap().ino(), inode);
    assert_eq!(fs::read_to_string(&path).unwrap(), after);
    assert_eq!(fs::read_to_string(&backup).unwrap(), original);

    // Reuse a durable, identical snapshot left by an interrupted staging step.
    let retry = TempRepo::new();
    put(retry.path(), ".gitignore", ".oms/\n", 0o600);
    put(retry.path(), ".oms/failures.jsonl", &original, 0o600);
    put(retry.path(), preview.text("backup"), &original, 0o600);
    let retry_dir = retry.path().join(".oms");
    fs::set_permissions(&retry_dir, Permissions::from_mode(0o700)).unwrap();
    let staged = retry.path().join(preview.text("backup"));
    let inode = staged.metadata().unwrap().ino();
    fs::set_permissions(retry.path(), Permissions::from_mode(0o775)).unwrap();
    let mut argv = vec!["quarantine", "--line", "2", "--json"];
    argv.extend_from_slice(&apply);
    let invoke = |host: &dyn HostServices| {
        run_with_host(
            "fail-ledger",
            &args(&argv),
            retry.path(),
            &AtomicBool::new(false),
            &mut Dummy,
            host,
        )
    };
    assert_ne!(invoke(&NoHostServices).0, 0);
    let fixture_gid = retry.path().metadata().unwrap().gid();
    if oms_safe_fs::Root::open_private_workspace(&retry_dir, |gid| gid == fixture_gid).is_err() {
        // Filesystems without mode-only group proof must fail closed.
        assert_ne!(invoke(&CustomHost { plan: GroupPlan }).0, 0);
        fs::set_permissions(retry.path(), Permissions::from_mode(0o750)).unwrap();
    }
    let (code, _, err) = invoke(&CustomHost { plan: GroupPlan });
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    assert_eq!(staged.metadata().unwrap().ino(), inode);
    assert_eq!(fs::read_to_string(&staged).unwrap(), original);
}

#[test]
fn inbox_warns_on_recent_failure_repeat_without_command_text() {
    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let fail = |fp: &str| {
        format!(
            "{{\"schema\":2,\"event\":\"fail\",\"ts\":\"2026-01-01T00:00:00Z\",\"agent\":\"a\",\"fingerprint\":\"{fp}\",\"kind\":\"cmd\",\"cmd\":\"SECRET-CMD\",\"exit\":1}}\n"
        )
    };
    let code = "recent-failure-repeat";
    let seed_rows = |rows: String| put(repo.path(), ".oms/failures.jsonl", &rows, 0o600);
    seed_rows(fail("a").repeat(2));
    assert!(!inbox_codes(repo.path()).iter().any(|c| c == code));
    seed_rows(fail("a").repeat(3));
    let inbox = view_json("inbox", repo.path());
    let item = inbox
        .get("items")
        .array()
        .unwrap()
        .iter()
        .find(|i| i.text("code") == code)
        .expect("repeat warning");
    assert_eq!(item.get("count").int().unwrap(), 3);
    assert_eq!(item.text("priority"), "P1");
    assert!(item.text("command").contains("list --stalls"));
    let state = view_json("state", repo.path());
    assert_eq!(
        state
            .get("failures")
            .get("recent_repeat")
            .get("count")
            .int()
            .unwrap(),
        3
    );
    let dashboard = view_json("dashboard", repo.path());
    let surfaces = [
        serde_like(&inbox),
        serde_like(state.get("failures").get("recent_repeat")),
        serde_like(dashboard.get("attention")),
    ];
    assert!(surfaces[2].contains(code), "dashboard attention carries it");
    for text in &surfaces {
        assert!(!text.contains("SECRET-CMD"), "command text leaked: {text}");
    }
    assert!(
        inbox_codes(repo.path())
            .iter()
            .any(|c| c == "open-failures")
    );
    seed_rows(fail("a").repeat(3) + &fail("b"));
    assert!(!inbox_codes(repo.path()).iter().any(|c| c == code));
    let resolved = "{\"schema\":2,\"event\":\"resolved\",\"ts\":\"2026-01-01T00:00:00Z\",\"agent\":\"a\",\"fingerprint\":\"a\",\"how\":\"fixed\"}\n";
    seed_rows(fail("a").repeat(3) + resolved);
    assert!(!inbox_codes(repo.path()).iter().any(|c| c == code));
    seed_rows(fail("a").repeat(3) + "not json\n");
    let codes = inbox_codes(repo.path());
    assert!(
        codes.iter().any(|c| c == "failure-ledger-corrupt"),
        "{codes:?}"
    );
    assert!(
        codes.iter().any(|c| c == code),
        "valid rows keep the same stalls evidence: {codes:?}"
    );

    // Current-HEAD single-commit failures stay actionable in state/inbox (never misclassified as
    // stale), while aged non-current multi-head failures and legacy read_guard_changed become stale.
    let git_repo = TempRepo::new();
    seed(git_repo.path());
    let commit = |msg: &str| {
        fs::write(git_repo.path().join("f.txt"), msg).unwrap();
        assert!(
            Command::new("git")
                .args(["-C", &git_repo.path().to_string_lossy(), "add", "f.txt"])
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("git")
                .args([
                    "-C",
                    &git_repo.path().to_string_lossy(),
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "commit",
                    "-qm",
                    msg,
                ])
                .status()
                .unwrap()
                .success()
        );
        let out = Command::new("git")
            .args([
                "-C",
                &git_repo.path().to_string_lossy(),
                "rev-parse",
                "HEAD",
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let head_a = commit("a");
    let head_b = commit("b");
    let head_c = commit("c");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let stamp = |offset: i64| {
        chrono::DateTime::<chrono::Utc>::from_timestamp((now - offset).max(0), 0)
            .unwrap()
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string()
    };
    let recent_ts = stamp(3600);
    let old_ts = stamp(20 * 86400);
    let stamped_row = |fp: &str, head: &str, ts: &str, extra: &str| {
        format!(
            "{{\"schema\":2,\"event\":\"fail\",\"ts\":\"{ts}\",\"agent\":\"a\",\"fingerprint\":\"{fp}\",\"kind\":\"cmd\",\"cmd\":\"cmd-{fp}\",\"exit\":1,\"state_fingerprint\":\"{head}:tree:untracked\"{extra}}}\n"
        )
    };
    // 1) Current-HEAD single-commit failure stays actionable in state + inbox.
    put(
        git_repo.path(),
        ".oms/failures.jsonl",
        &stamped_row("curr1", &head_c, &recent_ts, ""),
        0o600,
    );
    let curr_failures = view_json("state", git_repo.path()).get("failures").clone();
    assert_eq!(curr_failures.get("actionable_total").int().unwrap(), 1);
    assert_eq!(curr_failures.get("stale_total").int().unwrap(), 0);
    assert!(
        inbox_codes(git_repo.path())
            .iter()
            .any(|c| c == "open-failures")
    );

    // 2) Aged non-current multi-head and legacy read_guard_changed become stale; recent
    // non-current multi-head and current-HEAD multi-head remain actionable.
    let mixed_rows = [
        stamped_row("aged_multi", &head_a, &old_ts, ""),
        stamped_row("aged_multi", &head_b, &old_ts, ""),
        stamped_row(
            "read_guard",
            &head_a,
            &recent_ts,
            ",\"failure_code\":\"read_guard_changed\"",
        ),
        stamped_row(
            "read_guard",
            &head_b,
            &recent_ts,
            ",\"failure_code\":\"read_guard_changed\"",
        ),
        stamped_row("recent_multi", &head_a, &recent_ts, ""),
        stamped_row("recent_multi", &head_b, &recent_ts, ""),
        stamped_row("curr_multi", &head_a, &old_ts, ""),
        stamped_row("curr_multi", &head_c, &recent_ts, ""),
    ]
    .concat();
    put(git_repo.path(), ".oms/failures.jsonl", &mixed_rows, 0o600);
    let mixed_failures = view_json("state", git_repo.path()).get("failures").clone();
    assert_eq!(mixed_failures.get("actionable_total").int().unwrap(), 2);
    assert_eq!(mixed_failures.get("stale_total").int().unwrap(), 2);
}

#[test]
fn conversation_snapshot_binds_exact_native_harness_without_changing_owner() {
    use oms_command_operations::{append_lifecycle, new_event, value::obj};
    use sha2::{Digest, Sha256};
    let Some(repo) = fixture() else { return };
    // Lifecycle locks use HOME even for repositories under TMPDIR.
    const CHILD: &str = "oms-state-lifecycle-child";
    if std::env::args_os().next().as_deref() != Some(CHILD.as_ref()) {
        exact(Command::new(std::env::current_exe().unwrap()).arg0(CHILD));
        return;
    }
    let stop = AtomicBool::new(false);
    let room = oms_command_room::Room::open(
        repo.path(),
        Default::default(),
        &oms_command_room::LocalServices,
        &stop,
        true,
        false,
    )
    .unwrap();
    let join = |id: &str, member: &str, provider: &str| {
        room.create(Some(id), "fixture", None, None, None).unwrap();
        let mut j = oms_command_room::Join::new(member, provider);
        j.native_session = Some(id.to_owned());
        room.join(id, j).unwrap();
        format!("{:x}", Sha256::digest(id.as_bytes()))[..32].to_owned()
    };
    let main = |digest: &str| {
        let (_, out, err) = view(
            "dashboard",
            repo.path(),
            &[
                "--json",
                "--panel-snapshot",
                "--conversation-digest",
                digest,
            ],
        );
        let doc = json::parse(out.as_bytes()).unwrap_or_else(|_| panic!("dashboard failed: {err}"));
        doc.get("dashboard").get("conversationMain").clone()
    };
    let event = |id: &str, room: &str, provider: &str, with: &[(&str, &str)]| {
        let mut refs = obj([
            ("panel_role", "main".into()),
            ("panel_owner", "codex".into()),
            ("panel_room_id", room.into()),
        ]);
        for (key, val) in with {
            refs.set(key, *val);
        }
        let row = new_event(
            id,
            1usize.into(),
            "attempt.created",
            obj([
                ("to_state", "queued".into()),
                ("provider", provider.into()),
                ("tool", "panel-main".into()),
                ("refs", refs),
            ]),
        )
        .unwrap();
        append_lifecycle(repo.path(), row, &stop).unwrap();
    };
    let digest = join("room-target", "owner", "codex");
    assert!(matches!(main(&digest).get("harness"), json::Value::Null));
    event(
        "foreign",
        "room-other",
        "codex",
        &[
            ("panel_harness", "codex"),
            ("panel_room_participant", "owner"),
        ],
    );
    assert!(matches!(main(&digest).get("harness"), json::Value::Null));
    event(
        "owner",
        "room-target",
        "codex",
        &[("panel_harness", "pi"), ("panel_session_digest", &digest)],
    );
    let pi = main(&digest);
    assert_eq!((pi.text("provider"), pi.text("harness")), ("codex", "pi"));
    assert!(matches!(main(&"0".repeat(32)), json::Value::Null));
    event(
        "swap",
        "room-target",
        "codex",
        &[
            ("panel_harness", "codex"),
            ("panel_room_participant", "owner"),
        ],
    );
    assert!(matches!(main(&digest).get("harness"), json::Value::Null));
    let cancel = new_event(
        "swap",
        2usize.into(),
        "attempt.state_changed",
        obj([
            ("from_state", "queued".into()),
            ("to_state", "cancelled".into()),
        ]),
    )
    .unwrap();
    append_lifecycle(repo.path(), cancel, &stop).unwrap();
    assert!(matches!(main(&digest), json::Value::Null));
    for (id, provider, refs, expected) in [
        (
            "bound-swap",
            "codex",
            vec![
                ("panel_harness", "codex"),
                ("panel_room_participant", "member"),
            ],
            Some("codex"),
        ),
        (
            "wrong-provider",
            "claude",
            vec![
                ("panel_harness", "codex"),
                ("panel_room_participant", "member"),
            ],
            None,
        ),
        (
            "foreign-owner",
            "codex",
            vec![
                ("panel_harness", "pi"),
                ("panel_owner", "claude"),
                ("panel_room_participant", "member"),
            ],
            None,
        ),
        (
            "foreign-chat",
            "codex",
            vec![
                ("panel_harness", "pi"),
                ("panel_session_digest", "incorrect"),
                ("panel_room_participant", "member"),
            ],
            None,
        ),
        (
            "wrong-member",
            "codex",
            vec![("panel_harness", "pi"), ("panel_room_participant", "other")],
            None,
        ),
        (
            "missing-harness",
            "codex",
            vec![("panel_room_participant", "member")],
            None,
        ),
        (
            "foreign-harness",
            "codex",
            vec![
                ("panel_harness", "agy"),
                ("panel_room_participant", "member"),
            ],
            None,
        ),
        (
            "wrong-role",
            "codex",
            vec![
                ("panel_harness", "pi"),
                ("panel_room_participant", "member"),
                ("panel_role", "lead"),
            ],
            None,
        ),
    ] {
        let digest = join(id, "member", "codex");
        event(id, id, provider, &refs);
        let result = main(&digest);
        assert_eq!(result.text("provider"), "codex", "{id}");
        assert_eq!(result.get("harness").str().ok(), expected, "{id}");
    }
    for (provider, harness) in [("claude", "claude"), ("antigravity", "agy")] {
        let digest = join(provider, "member", provider);
        event(
            provider,
            provider,
            provider,
            &[
                ("panel_harness", harness),
                ("panel_owner", provider),
                ("panel_room_participant", "member"),
            ],
        );
        assert!(matches!(main(&digest), json::Value::Null));
    }
}

#[test]
fn dashboard_and_panel_snapshot_share_observation_revision_across_cli_json_and_foreign_scopes() {
    let Some(repo_a) = fixture() else { return };
    let repo_b = TempRepo::new();
    seed(repo_a.path());
    seed(repo_b.path());
    let before_a = tree(repo_a.path());
    let panel_json = |repo: &Path| {
        let (_, out, err) = view("dashboard", repo, &["--json", "--panel-snapshot"]);
        json::parse(out.as_bytes()).unwrap_or_else(|_| panic!("panel-snapshot: {out} {err}"))
    };

    let cli_json_1 = view_json("dashboard", repo_a.path());
    let panel_1 = panel_json(repo_a.path());
    let text_1 = view("dashboard", repo_a.path(), &[]).1;
    assert!(text_1.lines().any(|line| line == "goal: none recorded"));
    assert_eq!(panel_1.get("dashboard").text("goalAvailability"), "absent");
    assert!(
        panel_1
            .get("dashboard")
            .get("planProgress")
            .get("total")
            .is_int(0)
    );

    let rev_cli_1 = cli_json_1.get("observation").text("revision").to_owned();
    let rev_panel_1 = panel_1
        .get("dashboard")
        .get("observation")
        .text("revision")
        .to_owned();
    assert!(rev_cli_1.starts_with("obs-v1:"), "{rev_cli_1}");
    assert_eq!(rev_cli_1, rev_panel_1);
    assert_eq!(
        panel_1.get("dashboard").get("observation").get("atomic"),
        &json::Value::Bool(false)
    );
    assert_eq!(
        panel_1
            .get("dashboard")
            .get("observation")
            .text("completeness"),
        "complete"
    );
    assert!(
        text_1.contains(&format!(
            "observation: {rev_cli_1} (multi-source, non-atomic, complete)"
        )),
        "{text_1}"
    );
    assert!(
        !serde_like(&panel_1).contains(repo_a.path().to_string_lossy().as_ref()),
        "panel snapshot must not leak host path"
    );

    // Repeated equivalent read of unchanged scope keeps identical observation revision.
    let panel_2 = panel_json(repo_a.path());
    assert_eq!(
        panel_2.get("dashboard").get("observation").text("revision"),
        rev_panel_1
    );
    assert_eq!(tree(repo_a.path()), before_a, "read views must not write");

    // Foreign scope has a distinct revision and mutating it does not alter repo_a.
    let foreign = panel_json(repo_b.path());
    let rev_foreign = foreign
        .get("dashboard")
        .get("observation")
        .text("revision")
        .to_owned();
    assert_ne!(rev_foreign, rev_panel_1);
    let valid_task = |id: &str| {
        format!(
            r#"{{"schema":1,"tasks":{{"{id}":{{"id":"{id}","title":"t","state":"ready","depends":[],"allowed_paths":["a"],"forbidden_paths":[],"verify":"true","role":"builder","assignment":{{}},"provider":"","ttl":"","artifact":"","patch":"","reason":"","executor_id":"","executor_soul_sha256":"","autopilot_owner_id":"","lease_epoch":0,"lease_id":"","review_lease_id":"","repair_count":0,"repair_artifact":"","created":"2026-01-01T00:00:00Z","updated":"2026-01-01T00:00:00Z"}}}}}}"#
        )
    };
    put(
        repo_b.path(),
        ".oms/plan/tasks.json",
        &valid_task("t_foreign"),
        0o664,
    );
    assert_eq!(
        panel_json(repo_a.path())
            .get("dashboard")
            .get("observation")
            .text("revision"),
        rev_panel_1
    );

    // Changing state in the selected scope changes revision across CLI and panel snapshot.
    put(
        repo_a.path(),
        ".oms/plan/tasks.json",
        &valid_task("t1"),
        0o664,
    );
    let cli_json_changed = view_json("dashboard", repo_a.path());
    let panel_changed = panel_json(repo_a.path());
    let rev_changed = panel_changed
        .get("dashboard")
        .get("observation")
        .text("revision")
        .to_owned();
    assert_ne!(rev_changed, rev_panel_1);
    assert_eq!(
        cli_json_changed.get("observation").text("revision"),
        rev_changed
    );

    // Partial/corrupt source marks completeness partial, names unavailable source, and changes revision.
    put(
        repo_a.path(),
        ".oms/artifacts/index.jsonl",
        "not valid json\n",
        0o600,
    );
    let (code, out, _) = view("dashboard", repo_a.path(), &["--json", "--panel-snapshot"]);
    assert_eq!(code, 1);
    let degraded = json::parse(out.as_bytes()).unwrap();
    let degraded_obs = degraded.get("dashboard").get("observation");
    assert_eq!(degraded_obs.text("completeness"), "partial");
    assert_eq!(degraded_obs.get("sources").text("artifacts"), "unavailable");
    assert!(degraded_obs.text("revision").starts_with("obs-v1:"));
    assert_ne!(degraded_obs.text("revision"), rev_changed);
    assert_eq!(degraded.get("dashboard").text("goalAvailability"), "absent");
    fs::write(repo_b.path().join("PROJECT.md"), [0xff]).unwrap();
    assert_eq!(
        panel_json(repo_b.path())
            .get("dashboard")
            .text("goalAvailability"),
        "unavailable"
    );
    let unreadable_text = view("dashboard", repo_b.path(), &[]).1;
    assert!(
        unreadable_text
            .lines()
            .any(|line| line == "goal: unavailable")
    );
    let degraded_text = view("dashboard", repo_a.path(), &[]).1;
    assert!(
        degraded_text.contains("observation source gaps: artifacts"),
        "{degraded_text}"
    );
}

#[test]
fn state_projects_stale_task_packet_and_bounded_dated_plan() {
    struct PlanOnlyHost(GroupPlan);
    impl HostServices for PlanOnlyHost {
        fn plan_services(&self) -> &(dyn oms_command_plan::Services + Sync) {
            &self.0
        }
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let stamp = |offset_secs: i64| {
        chrono::DateTime::<chrono::Utc>::from_timestamp((now - offset_secs).max(0), 0)
            .unwrap()
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string()
    };

    let Some(repo) = fixture() else { return };
    seed(repo.path());
    let plan_updated = stamp(1800);
    let mut task_entries = Vec::new();
    for i in 1..=7 {
        let created = stamp(7200 - i * 60);
        task_entries.push(format!(
            "\"t{i}\":{{\"id\":\"t{i}\",\"title\":\"Task {i}\",\"state\":\"ready\",\"depends\":[],\"created\":\"{created}\",\"updated\":\"{plan_updated}\"}}"
        ));
    }
    let plan_json = format!(
        "{{\"schema\":3,\"goal\":\"Live plan goal\",\"tasks\":{{{}}}}}",
        task_entries.join(",")
    );
    fs::write(repo.path().join(".oms/plan/tasks.json"), &plan_json).unwrap();
    fs::set_permissions(
        repo.path().join(".oms/plan/tasks.json"),
        Permissions::from_mode(0o664),
    )
    .unwrap();

    let six_days_ago = stamp(6 * 86400 + 60);
    let packet_path = repo.path().join(".oms/task/current.md");
    fs::create_dir_all(packet_path.parent().unwrap()).unwrap();
    let dormant_packet = format!(
        "# Active Task\n\
         - task_id: task-dormant-state\n\
         - status: active\n\
         - updated: {six_days_ago}\n\
         - last_activity: {six_days_ago}\n\
         - closed_at:\n\n\
         ## Goal\n\nOld 6-day handoff goal\n\n\
         ## Verify\n\ncargo test --dormant-state-verify\n\n\
         ## Next Step\n\nDormant instruction kept in JSON only\n"
    );
    fs::write(&packet_path, &dormant_packet).unwrap();

    let host = PlanOnlyHost(GroupPlan);
    let snapshot = state(repo.path(), &host);
    assert!(!snapshot.get("task").get("stale").truth(), "{snapshot:?}");
    assert_eq!(
        snapshot.get("runtime").get("objective").text("source"),
        "plan"
    );
    assert_eq!(
        snapshot.get("runtime").get("objective").text("text"),
        "Live plan goal"
    );
    let panel_snapshot_with = |host: &dyn HostServices| {
        let flag = AtomicBool::new(false);
        let (code, out, err) = run_with_host(
            "dashboard",
            &args(&[
                "--repo",
                &repo.path().to_string_lossy(),
                "--json",
                "--panel-snapshot",
            ]),
            repo.path(),
            &flag,
            &mut Dummy,
            host,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        json::parse(&out).unwrap()
    };
    let dormant_panel = panel_snapshot_with(&host);
    assert_eq!(
        dormant_panel.get("dashboard").text("goal"),
        "Live plan goal"
    );
    assert_eq!(
        dormant_panel.get("dashboard").text("goalAvailability"),
        "available"
    );
    assert_eq!(snapshot.get("task").text("goal"), "Old 6-day handoff goal");
    assert!(snapshot.get("task").get("dormant").truth(), "{snapshot:?}");
    assert_eq!(
        snapshot.get("task").text("next"),
        "Dormant instruction kept in JSON only"
    );
    assert_eq!(snapshot.get("plan").text("updated_at"), plan_updated);

    let flag = AtomicBool::new(false);
    let (code, out, err) = run_with_host(
        "state",
        &args(&["--repo", &repo.path().to_string_lossy()]),
        repo.path(),
        &flag,
        &mut Dummy,
        &host,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let rendered = String::from_utf8(out).unwrap();
    assert!(rendered.contains("dormant (idle 6d)"), "{rendered}");
    assert!(!rendered.contains("stale (idle"), "{rendered}");
    assert!(
        rendered.contains("oms agent-task close --reason"),
        "{rendered}"
    );
    for line in rendered.lines() {
        if line.trim_start().starts_with("hint:") {
            assert!(
                line.chars().count() <= 80,
                "hint line exceeds 80 columns ({}): {line}",
                line.chars().count()
            );
        }
    }
    assert!(
        !rendered.contains("Dormant instruction kept in JSON only"),
        "{rendered}"
    );
    assert!(
        !rendered.contains("cargo test --dormant-state-verify"),
        "{rendered}"
    );
    assert!(rendered.contains("goal: Live plan goal"), "{rendered}");
    assert!(
        rendered.contains(&format!("updated: {plan_updated}")),
        "{rendered}"
    );
    assert!(
        rendered.contains("actionable now: 7 (t1, t2, t3, t4, t5 +2 more)"),
        "{rendered}"
    );
    assert!(!rendered.contains("t6"), "{rendered}");
    // The same plan untouched for 72h is dormant: no actionable ids, and the
    // runtime next action is a read, not a landing or dispatch.
    let mut idle_json = plan_json.replace(&plan_updated, &stamp(4 * 86400 + 60));
    for i in 1..=7 {
        idle_json = idle_json.replace(&stamp(7200 - i * 60), &stamp(4 * 86400 + 7200 - i * 60));
    }
    fs::write(repo.path().join(".oms/plan/tasks.json"), &idle_json).unwrap();
    let idle_state = state(repo.path(), &host);
    assert_eq!(
        idle_state.get("plan").get("dormant"),
        &json::Value::Bool(true)
    );
    let (code, out, err) = run_with_host(
        "state",
        &args(&["--repo", &repo.path().to_string_lossy()]),
        repo.path(),
        &flag,
        &mut Dummy,
        &host,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let idle_rendered = String::from_utf8(out).unwrap();
    assert!(
        idle_rendered.contains("dormant: no activity for 4d;")
            && !idle_rendered.contains("actionable now:")
            && !idle_rendered.contains("next: oms plan-run"),
        "{idle_rendered}"
    );
    let (code, out, err) = run_with_host(
        "dashboard",
        &args(&["--repo", &repo.path().to_string_lossy()]),
        repo.path(),
        &flag,
        &mut Dummy,
        &host,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let idle_dashboard = String::from_utf8(out).unwrap();
    assert!(
        idle_dashboard.contains("ready=7  DORMANT") && !idle_dashboard.contains("actionable="),
        "{idle_dashboard}"
    );
    fs::write(repo.path().join(".oms/plan/tasks.json"), &plan_json).unwrap();
    assert_eq!(
        fs::read_to_string(&packet_path).unwrap(),
        dormant_packet,
        "oms state must never edit or close the handoff packet"
    );

    // 8 days idle (past default 7d TTL): stale (not dormant), JSON keeps task.next,
    // text hides next and keeps hint within 80 columns.
    let eight_days_ago = stamp(8 * 86400 + 60);
    let stale_packet = format!(
        "# Active Task\n\
         - task_id: task-stale-state\n\
         - status: active\n\
         - updated: {eight_days_ago}\n\
         - last_activity: {eight_days_ago}\n\
         - closed_at:\n\n\
         ## Goal\n\nOld 8-day handoff goal\n\n\
         ## Next Step\n\nStale instruction kept in JSON only\n"
    );
    fs::write(&packet_path, &stale_packet).unwrap();
    let stale_json = state(repo.path(), &host);
    assert_eq!(
        stale_json.get("runtime").get("objective").text("source"),
        "plan"
    );
    let stale_panel = panel_snapshot_with(&host);
    assert_eq!(stale_panel.get("dashboard").text("goal"), "Live plan goal");
    assert_eq!(
        stale_panel.get("dashboard").text("goalAvailability"),
        "available"
    );
    assert!(
        stale_json.get("task").get("stale").truth(),
        "{stale_json:?}"
    );
    assert!(
        !stale_json.get("task").get("dormant").truth(),
        "{stale_json:?}"
    );
    assert_eq!(
        stale_json.get("task").text("next"),
        "Stale instruction kept in JSON only"
    );
    let (code, out, err) = run_with_host(
        "state",
        &args(&["--repo", &repo.path().to_string_lossy()]),
        repo.path(),
        &flag,
        &mut Dummy,
        &host,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let stale_rendered = String::from_utf8(out).unwrap();
    assert!(
        stale_rendered.contains("stale (idle 8d)"),
        "{stale_rendered}"
    );
    assert!(
        !stale_rendered.contains("dormant (idle"),
        "{stale_rendered}"
    );
    assert!(
        !stale_rendered.contains("Stale instruction kept in JSON only"),
        "{stale_rendered}"
    );
    for line in stale_rendered.lines() {
        if line.trim_start().starts_with("hint:") {
            assert!(
                line.chars().count() <= 80,
                "hint line exceeds 80 columns ({}): {line}",
                line.chars().count()
            );
        }
    }

    // Fresh packet remains active and keeps its next step.
    let one_hour_ago = stamp(3600);
    let fresh_packet = format!(
        "# Active Task\n\
         - task_id: task-fresh-state\n\
         - status: active\n\
         - updated: {one_hour_ago}\n\
         - last_activity: {one_hour_ago}\n\
         - closed_at:\n\n\
         ## Goal\n\nFresh handoff goal\n\n\
         ## Next Step\n\nFresh next step\n"
    );
    fs::write(&packet_path, &fresh_packet).unwrap();
    let fresh_json = state(repo.path(), &host);
    assert!(!fresh_json.get("task").get("stale").truth());
    assert!(!fresh_json.get("task").get("dormant").truth());
    assert_eq!(fresh_json.get("task").text("next"), "Fresh next step");
    assert_eq!(
        fresh_json.get("runtime").get("objective").text("source"),
        "task"
    );
    assert_eq!(
        fresh_json.get("runtime").get("objective").text("text"),
        "Fresh handoff goal"
    );
    let (code, out, err) = run_with_host(
        "state",
        &args(&["--repo", &repo.path().to_string_lossy()]),
        repo.path(),
        &flag,
        &mut Dummy,
        &host,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let fresh_rendered = String::from_utf8(out).unwrap();
    assert!(
        fresh_rendered.contains("goal: Fresh handoff goal"),
        "{fresh_rendered}"
    );
    assert!(
        fresh_rendered.contains("next: Fresh next step"),
        "{fresh_rendered}"
    );
    assert!(!fresh_rendered.contains("stale (idle"), "{fresh_rendered}");
    assert!(
        !fresh_rendered.contains("dormant (idle"),
        "{fresh_rendered}"
    );
    assert!(
        !fresh_rendered.contains("oms agent-task close --reason"),
        "{fresh_rendered}"
    );
    let fresh_panel = panel_snapshot_with(&host);
    assert_eq!(
        fresh_panel.get("dashboard").text("goal"),
        "Fresh handoff goal"
    );
    assert_eq!(
        fresh_panel.get("dashboard").text("goalAvailability"),
        "available"
    );

    // Default OMS_THREAD_STALE_TTL (259200s / 3d) matches `oms thread list --stale`.
    let threads_dir = repo.path().join(".oms/threads");
    fs::create_dir_all(&threads_dir).unwrap();
    let two_days_ago = stamp(2 * 86400);
    fs::write(
        threads_dir.join("th-two-days.jsonl"),
        format!(
            "{{\"schema\":1,\"ts\":\"{two_days_ago}\",\"thread\":\"th-two-days\",\"seq\":1,\"role\":\"topic\",\"agent\":\"agent\",\"text\":\"recent\"}}\n"
        ),
    )
    .unwrap();
    fs::set_permissions(
        threads_dir.join("th-two-days.jsonl"),
        Permissions::from_mode(0o600),
    )
    .unwrap();
    let two_day_state = state(repo.path(), &host);
    assert_eq!(
        two_day_state
            .get("threads")
            .get("stale_open")
            .int()
            .unwrap(),
        0,
        "2-day thread must not be stale under 3d default TTL"
    );
    assert!(
        !inbox_codes(repo.path())
            .iter()
            .any(|c| c == "stale-threads")
    );
    let four_days_ago = stamp(4 * 86400);
    fs::write(
        threads_dir.join("th-four-days.jsonl"),
        format!(
            "{{\"schema\":1,\"ts\":\"{four_days_ago}\",\"thread\":\"th-four-days\",\"seq\":1,\"role\":\"topic\",\"agent\":\"agent\",\"text\":\"old\"}}\n"
        ),
    )
    .unwrap();
    fs::set_permissions(
        threads_dir.join("th-four-days.jsonl"),
        Permissions::from_mode(0o600),
    )
    .unwrap();
    let four_day_state = state(repo.path(), &host);
    assert_eq!(
        four_day_state
            .get("threads")
            .get("stale_open")
            .int()
            .unwrap(),
        1
    );
    assert!(
        inbox_codes(repo.path())
            .iter()
            .any(|c| c == "stale-threads")
    );
    let rendered = view("state", repo.path(), &[]).1;
    assert!(
        rendered.contains("oms tick closes idle non-room threads; rooms stay open")
            && !rendered.contains("nothing auto-closes"),
        "{rendered}"
    );

    // Unreadable, symlinked, oversized, or concurrently removed packets must fail closed
    // for current_goal_eligible even if an earlier task-status observation reported eligible.
    {
        struct PreReadEligibleHost(GroupPlan, Vec<u8>);
        impl HostServices for PreReadEligibleHost {
            fn plan_services(&self) -> &(dyn oms_command_plan::Services + Sync) {
                &self.0
            }
            fn task_status(&self, _: &Path, _: &AtomicBool) -> Option<oms_command_state::Output> {
                Some((0, self.1.clone(), Vec::new()))
            }
        }
        let assert_not_eligible = |label: &str, snap: &json::Value| {
            assert_ne!(
                snap.get("task").get("current_goal_eligible"),
                &json::Value::Bool(true),
                "{label}: {snap:?}"
            );
            assert_eq!(
                snap.get("runtime").get("objective").text("source"),
                "plan",
                "{label}: {snap:?}"
            );
            assert_eq!(
                snap.get("runtime").get("objective").text("text"),
                "Live plan goal",
                "{label}: {snap:?}"
            );
        };
        for task_id in ["task-fresh-state", "legacy"] {
            let pre_read_host = PreReadEligibleHost(
                GroupPlan,
                format!(
                    r#"{{"schema":1,"present":true,"task_id":"{task_id}","status":"active","last_activity":"{one_hour_ago}","stale":false,"dormant":false,"current_goal_eligible":true}}"#
                )
                .into_bytes(),
            );

            // 1. Unreadable packet (mode 0000 for non-root; non-regular directory under root).
            if !rustix::process::geteuid().is_root() {
                fs::write(&packet_path, &fresh_packet).unwrap();
                fs::set_permissions(&packet_path, Permissions::from_mode(0o000)).unwrap();
                let raced = state(repo.path(), &pre_read_host);
                let direct = state(repo.path(), &host);
                fs::set_permissions(&packet_path, Permissions::from_mode(0o600)).unwrap();
                assert_eq!(
                    raced.get("task").get("current_goal_eligible"),
                    &json::Value::Bool(false),
                    "unreadablechmod/{task_id}: {raced:?}"
                );
                assert_not_eligible("unreadable-raced", &raced);
                assert_not_eligible("unreadable-direct", &direct);
            } else {
                fs::remove_file(&packet_path).unwrap();
                fs::create_dir(&packet_path).unwrap();
                let raced = state(repo.path(), &pre_read_host);
                let direct = state(repo.path(), &host);
                fs::remove_dir(&packet_path).unwrap();
                assert_eq!(
                    raced.get("task").get("current_goal_eligible"),
                    &json::Value::Bool(false),
                    "unreadabledir/{task_id}: {raced:?}"
                );
                assert_not_eligible("unreadable-dir-raced", &raced);
                assert_not_eligible("unreadable-dir-direct", &direct);
            }

            // 2. Symlinked packet.
            let symlink_target = repo.path().join("outside-packet.md");
            fs::write(&symlink_target, &fresh_packet).unwrap();
            let _ = fs::remove_file(&packet_path);
            std::os::unix::fs::symlink(&symlink_target, &packet_path).unwrap();
            let symlink_raced = state(repo.path(), &pre_read_host);
            let symlink_direct = state(repo.path(), &host);
            fs::remove_file(&packet_path).unwrap();
            fs::remove_file(&symlink_target).unwrap();
            assert_eq!(
                symlink_raced.get("task").get("current_goal_eligible"),
                &json::Value::Bool(false),
                "symlink/{task_id}: {symlink_raced:?}"
            );
            assert_not_eligible("symlink-raced", &symlink_raced);
            assert_not_eligible("symlink-direct", &symlink_direct);

            // 3. Oversized packet (> 8 MiB state MAX_FILE, within 32 MiB task MAX_PACKET).
            let mut oversized = fresh_packet.clone();
            oversized.push_str(&"x".repeat(8 * 1024 * 1024 + 64));
            oversized.push('\n');
            fs::write(&packet_path, &oversized).unwrap();
            let oversized_raced = state(repo.path(), &pre_read_host);
            let oversized_direct = state(repo.path(), &host);
            assert_eq!(
                oversized_raced.get("task").get("current_goal_eligible"),
                &json::Value::Bool(false),
                "oversized-raced/{task_id}: {oversized_raced:?}"
            );
            assert_eq!(
                oversized_direct.get("task").get("current_goal_eligible"),
                &json::Value::Bool(false),
                "oversized-direct/{task_id}: {oversized_direct:?}"
            );
            assert_not_eligible("oversized-raced", &oversized_raced);
            assert_not_eligible("oversized-direct", &oversized_direct);

            // 4. Concurrently removed packet.
            fs::remove_file(&packet_path).unwrap();
            let removed_raced = state(repo.path(), &pre_read_host);
            assert_eq!(
                removed_raced.get("task").get("current_goal_eligible"),
                &json::Value::Bool(false),
                "removed-raced/{task_id}: {removed_raced:?}"
            );
            assert_not_eligible("removed-raced", &removed_raced);
        }
        fs::write(&packet_path, &fresh_packet).unwrap();
    }

    // Active attempts outrank newer review attempts in active_latest and activeAttempts,
    // and HostServices::scratch_activity projects worktree-labeled scratch attempts into
    // both `oms state` and `oms state dashboard --json --panel-snapshot`.
    {
        use oms_command_operations::{new_event, value::obj};
        let mut raw_events = Vec::new();
        let mut push_ev = |mut ev: oms_command_operations::value::V, ts: &str| {
            ev.set("ts", ts);
            raw_events.extend_from_slice(&ev.json(false).unwrap());
            raw_events.push(b'\n');
        };
        push_ev(
            new_event(
                "att-working-old",
                1usize.into(),
                "attempt.created",
                obj([
                    ("to_state", "queued".into()),
                    ("provider", "codex".into()),
                    ("tool", "peer-delegate".into()),
                ]),
            )
            .unwrap(),
            "2025-01-01T00:00:00Z",
        );
        for (seq, (from, to)) in [
            (2usize, ("queued", "starting")),
            (3usize, ("starting", "working")),
        ] {
            push_ev(
                new_event(
                    "att-working-old",
                    seq.into(),
                    "attempt.state_changed",
                    obj([("from_state", from.into()), ("to_state", to.into())]),
                )
                .unwrap(),
                &format!("2025-01-01T00:00:0{seq}Z"),
            );
        }
        for n in 0..9usize {
            let aid = format!("att-review-{n}");
            push_ev(
                new_event(
                    &aid,
                    1usize.into(),
                    "attempt.created",
                    obj([
                        ("to_state", "queued".into()),
                        ("provider", "claude".into()),
                        ("tool", "peer-review".into()),
                    ]),
                )
                .unwrap(),
                "2026-06-01T00:00:00Z",
            );
            for (seq, (from, to)) in [
                (2usize, ("queued", "starting")),
                (3usize, ("starting", "working")),
                (4usize, ("working", "review")),
            ] {
                push_ev(
                    new_event(
                        &aid,
                        seq.into(),
                        "attempt.state_changed",
                        obj([("from_state", from.into()), ("to_state", to.into())]),
                    )
                    .unwrap(),
                    &format!("2026-06-01T00:00:0{seq}Z"),
                );
            }
        }
        let events_path = repo.path().join(".oms/lifecycle/events.jsonl");
        fs::create_dir_all(events_path.parent().unwrap()).unwrap();
        fs::write(&events_path, &raw_events).unwrap();
    }
    struct ScratchAndPlanHost(GroupPlan, json::Value);
    impl HostServices for ScratchAndPlanHost {
        fn plan_services(&self) -> &(dyn oms_command_plan::Services + Sync) {
            &self.0
        }
        fn scratch_activity(&self, _: &Path, _: &AtomicBool) -> Option<json::Value> {
            Some(self.1.clone())
        }
    }
    let scratch_payload = json::parse(
        br#"{"status":"ready","reason":null,"sources":[{"id":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","label":"wt-0123456789ab (main)","head":"branch","branch":"main","status":"ready"}],"attempts":[{"id":"abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789","sourceId":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","provider":"codex","tool":"peer-delegate","state":"working","updatedAt":"2026-06-02T00:00:00Z"},{"id":"1111111111111111111111111111111111111111111111111111111111111111","sourceId":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","provider":"claude","tool":"peer-review","state":"done","updatedAt":"2026-06-05T00:00:00Z"}],"unverifiedCheckouts":0,"unexaminedCheckouts":0,"omittedAttempts":0}"#,
    )
    .unwrap();
    let scratch_host = ScratchAndPlanHost(GroupPlan, scratch_payload);
    let state_with_scratch = state(repo.path(), &scratch_host);
    let state_scratch = state_with_scratch.get("managedScratch");
    let state_scratch_attempts = state_scratch.get("attempts").array().unwrap();
    assert_eq!(state_scratch_attempts.len(), 2);
    assert_eq!(state_scratch_attempts[0].text("state"), "working");
    assert_eq!(state_scratch_attempts[1].text("state"), "done");
    let active_latest = state_with_scratch
        .get("agent_operations")
        .get("active_latest")
        .array()
        .unwrap();
    assert_eq!(active_latest.len(), 8);
    assert_eq!(active_latest[0].text("attempt_id"), "att-working-old");
    assert_eq!(active_latest[0].text("state"), "working");
    let (_, state_text_out, _) = run_with_host(
        "state",
        &args(&["--repo", &repo.path().to_string_lossy()]),
        repo.path(),
        &flag,
        &mut Dummy,
        &scratch_host,
    );
    let state_text_str = String::from_utf8(state_text_out).unwrap();
    assert!(
        state_text_str.contains(
            "wt-0123456789ab (main) · codex peer-delegate · recorded working at 2026-06-02T00:00:00Z"
        ),
        "{state_text_str}"
    );
    let panel_with_scratch = panel_snapshot_with(&scratch_host);
    let dash = panel_with_scratch.get("dashboard");
    assert_eq!(dash.get("managedScratch"), state_scratch);
    assert_eq!(
        dash.get("observation")
            .get("sources")
            .text("managedScratch"),
        "ok"
    );
    assert_eq!(
        dash.get("activeAttempts").array().unwrap()[0].text("id"),
        "att-working-old"
    );
}

#[test]
fn state_honors_task_ttl_above_72h_as_dormant_not_stale() {
    if std::env::var_os("OMS_AGENT_TASK_TTL").as_deref() != Some("864000".as_ref()) {
        exact(Command::new(std::env::current_exe().unwrap()).env("OMS_AGENT_TASK_TTL", "864000"));
        return;
    }

    struct PlanOnlyHost(GroupPlan);
    impl HostServices for PlanOnlyHost {
        fn plan_services(&self) -> &(dyn oms_command_plan::Services + Sync) {
            &self.0
        }
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let eight_days_ago = chrono::DateTime::<chrono::Utc>::from_timestamp(now - 8 * 86400 - 60, 0)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    let Some(repo) = fixture() else { return };
    let packet_path = repo.path().join(".oms/task/current.md");
    fs::create_dir_all(packet_path.parent().unwrap()).unwrap();
    fs::write(
        &packet_path,
        format!(
            "# Active Task\n\
             - task_id: task-8d-ttl\n\
             - status: active\n\
             - updated: {eight_days_ago}\n\
             - last_activity: {eight_days_ago}\n\
             - closed_at:\n\n\
             ## Goal\n\nPacket under 10d TTL\n\n\
             ## Next Step\n\nKeep in JSON\n"
        ),
    )
    .unwrap();

    let host = PlanOnlyHost(GroupPlan);
    let snapshot = state(repo.path(), &host);
    assert!(!snapshot.get("task").get("stale").truth(), "{snapshot:?}");
    assert!(snapshot.get("task").get("dormant").truth(), "{snapshot:?}");
    assert_eq!(snapshot.get("task").text("next"), "Keep in JSON");

    let flag = AtomicBool::new(false);
    let (code, out, err) = run_with_host(
        "state",
        &args(&["--repo", &repo.path().to_string_lossy()]),
        repo.path(),
        &flag,
        &mut Dummy,
        &host,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let rendered = String::from_utf8(out).unwrap();
    assert!(rendered.contains("dormant (idle 8d)"), "{rendered}");
    assert!(!rendered.contains("stale (idle"), "{rendered}");
    assert!(!rendered.contains("Keep in JSON"), "{rendered}");
}

#[test]
fn partial_receipts_survive_compaction_until_the_fingerprint_retires() {
    let Some(repo) = fixture() else { return };
    put(repo.path(), ".oms/failures.jsonl", "", 0o600);
    let before = tree(repo.path());
    for flags in [&["--json"][..], &["--dry-run", "--json"]] {
        let (code, _, err) = view("gc", repo.path(), flags);
        assert_eq!(code, 0, "{err}");
        assert_eq!(tree(repo.path()), before);
    }
    seed_gc(repo.path());
    let digest = "a".repeat(64);
    let evidence = |result: &str| {
        let state = if result == "accepted" {
            ",\"verified_state\":\"tree\""
        } else {
            ""
        };
        format!(
            "\"verification\":{{\"scope\":\"agent-task-reference-v1\",\"active_task_id\":\"task\",\"action\":\"verification-rerun\",\"snapshot_attempt_id\":\"s\",\"snapshot_sha256\":\"{digest}\",\"outcome_attempt_id\":\"o\",\"outcome_sha256\":\"{digest}\",\"command_sha256\":\"{digest}\",\"result\":\"{result}\",\"prior_failures\":[\"{digest}\"]{state}}}"
        )
    };
    let ledger = [
        // Retired legacy pair: the only rows bounded compaction may drop.
        "{\"event\":\"fail\",\"ts\":\"2020-01-01T00:00:00Z\",\"fingerprint\":\"old\",\"kind\":\"cmd\",\"cmd\":\"x\",\"exit\":1}".to_owned(),
        "{\"event\":\"resolved\",\"ts\":\"2020-01-01T00:00:01Z\",\"fingerprint\":\"old\"}".to_owned(),
        format!("{{\"schema\":2,\"event\":\"fail\",\"ts\":\"2020-01-01T00:00:02Z\",\"agent\":\"a\",\"fingerprint\":\"open\",\"kind\":\"verify\",\"cmd\":\"y\",\"exit\":1,{}}}", evidence("failed")),
        // Accept the previously written shape and the observation-only owner key.
        format!("{{\"schema\":2,\"event\":\"verified\",\"ts\":\"2020-01-01T00:00:03Z\",\"agent\":\"a\",\"fingerprint\":\"open\",{}}}", evidence("accepted")),
        format!("{{\"schema\":2,\"event\":\"verified\",\"ts\":\"2020-01-01T00:00:04Z\",\"agent\":\"a\",\"observed_fingerprint\":\"open\",{}}}", evidence("accepted")),
    ]
    .join("\n")
        + "\n";
    put(repo.path(), ".oms/failures.jsonl", &ledger, 0o600);
    let open = |repo: &Path| {
        let failures = view_json("state", repo).get("failures").clone();
        assert_eq!(failures.get("invalid_rows").int().unwrap(), 0);
        failures.get("open_total").int().unwrap()
    };
    // An ambiguous owner must not clear either fingerprint or permit compaction.
    let collision = ledger.replace(
        "\"observed_fingerprint\":\"open\"",
        "\"observed_fingerprint\":\"open\",\"fingerprint\":\"old\"",
    );
    put(repo.path(), ".oms/failures.jsonl", &collision, 0o600);
    let malformed = view_json("state", repo.path());
    assert_eq!(
        malformed.get("failures").get("invalid_rows").int().unwrap(),
        1
    );
    assert_ne!(gc(repo.path(), &CustomHost { plan: GroupPlan }).0, 0);
    assert!(!repo.path().join(".oms/.oms-locks").exists());
    put(repo.path(), ".oms/failures.jsonl", &ledger, 0o600);
    assert_eq!(open(repo.path()), 1);
    let (code, out, err) = gc(repo.path(), &CustomHost { plan: GroupPlan });
    assert!(!repo.path().join(".oms/.oms-locks").exists());
    assert_eq!(code, 0, "{err}");
    let report = json::parse(out.as_bytes()).unwrap();
    let dropped: Vec<_> = report
        .get("items")
        .array()
        .unwrap()
        .iter()
        .filter(|i| i.text("kind") == "failures")
        .map(|i| i.get("rows").int().unwrap())
        .collect();
    assert_eq!(dropped, [2]);
    assert_eq!(
        fs::read_to_string(repo.path().join(".oms/failures.jsonl")).unwrap(),
        ledger
    );
    let apply = || {
        let (code, _, err) = run_with_host(
            "gc",
            &args(&[
                "--apply",
                "--json",
                "--repo",
                &repo.path().to_string_lossy(),
            ]),
            repo.path(),
            &AtomicBool::new(false),
            &mut Dummy,
            &CustomHost { plan: GroupPlan },
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        fs::read_to_string(repo.path().join(".oms/failures.jsonl")).unwrap()
    };
    let remaining = apply();
    assert_eq!(remaining.lines().count(), 3);
    assert_eq!(open(repo.path()), 1);
    assert!(remaining.contains("observed_fingerprint"));
    let closed = remaining
        + "{\"event\":\"resolved\",\"ts\":\"2020-01-02T00:00:00Z\",\"fingerprint\":\"open\"}\n";
    put(repo.path(), ".oms/failures.jsonl", &closed, 0o600);
    assert_eq!(open(repo.path()), 0);
    assert!(apply().is_empty());
}

#[test]
fn bounded_execution_propagates_helper_verification_error() {
    struct Rejected;
    impl oms_command_runs::Services for Rejected {
        fn rlimit_helper(&self) -> oms_command_runs::Result<Option<PathBuf>> {
            Err(oms_command_runs::Error::usage("helper verification failed"))
        }
    }
    let Some(repo) = fixture() else { return };
    let stop = AtomicBool::new(false);
    let policy = oms_command_runs::process::ProcessPolicy {
        rlimit_as: Some(1024),
        ..Default::default()
    };
    let err = oms_command_state::helpers::bounded(
        &["/bin/true".into()],
        repo.path(),
        &stop,
        std::time::Duration::from_secs(5),
        &policy,
        &Rejected,
        &mut Vec::new(),
        &mut Vec::new(),
    )
    .err()
    .expect("verification must fail");
    assert!(err.message.contains("helper verification failed"));
}
