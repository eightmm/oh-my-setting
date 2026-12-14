//! Contract tests for the landing command surface. Behavioural cases run in a
//! re-executed copy of this test binary with a scrubbed environment and a PATH
//! that holds only `git` and `bash`, so no `python3`, `OMS_*` or `GIT_*` state leaks in.
#![forbid(unsafe_code)]

use oms_command_landing::services::{Execution, PublicationGuard, Services};
use oms_command_landing::{TOOLS, V, obj, owns, run, run_with_services, usage};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
const SEP: char = '\u{1f}';

struct TempDir(PathBuf);
impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("oms-landing-{prefix}-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).expect("create temp dir");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("chmod temp dir");
        Self(path.canonicalize().expect("canonicalize temp dir"))
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Strip group/world write recursively so results do not depend on the umask.
fn strip_group_world_write(root: &Path) {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    let mode = meta.permissions().mode();
    if mode & 0o022 != 0 {
        let _ = fs::set_permissions(root, fs::Permissions::from_mode(mode & !0o022));
    }
    if meta.is_dir()
        && let Ok(entries) = fs::read_dir(root)
    {
        for entry in entries.flatten() {
            strip_group_world_write(&entry.path());
        }
    }
}

fn which(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{name} on PATH"))
}

/// Retry `Command::output` briefly on `ETXTBSY`: a sibling test thread forking
/// while another thread has just written or copied an executable briefly holds
/// the write descriptor open until its own `exec`.
fn command_output(command: &mut Command) -> std::io::Result<std::process::Output> {
    let mut busy = 0;
    loop {
        match command.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && busy < 100 => {
                busy += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

/// Scrubbed sandbox: private home and TMPDIR, PATH linking only `git` and `bash`.
struct Isolated {
    home: TempDir,
    bin: PathBuf,
    tmp: PathBuf,
    /// Private copy of this test binary: the controller refuses an executing
    /// image that is group/world writable, which depends on the build umask.
    exe: PathBuf,
}
impl Isolated {
    fn new() -> Self {
        let home = TempDir::new("home");
        let bin = home.path().join("bin");
        fs::create_dir_all(&bin).expect("bin dir");
        for tool in ["git", "bash"] {
            std::os::unix::fs::symlink(which(tool), bin.join(tool)).expect("link tool");
        }
        let tmp = home.path().join("tmp");
        fs::create_dir_all(&tmp).expect("tmp dir");
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o700)).expect("chmod tmp");
        strip_group_world_write(&bin);
        let exe = home.path().join("landing-contract-exe");
        fs::copy(std::env::current_exe().expect("current_exe"), &exe).expect("copy test binary");
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).expect("chmod exe");
        Self {
            home,
            bin,
            tmp,
            exe,
        }
    }
    fn repo(&self, name: &str) -> PathBuf {
        let dir = self.home.path().join(name);
        fs::create_dir_all(&dir).expect("repo dir");
        let dir = dir.canonicalize().expect("canonicalize repo");
        self.git(&dir, &["init", "-q", "-b", "main"]);
        self.git(&dir, &["config", "user.name", "T"]);
        self.git(&dir, &["config", "user.email", "t@example.invalid"]);
        fs::write(dir.join("a.txt"), "one\n").expect("write");
        self.git(&dir, &["add", "."]);
        self.git(&dir, &["commit", "-q", "-m", "init"]);
        strip_group_world_write(&dir);
        dir
    }
    fn git(&self, dir: &Path, args: &[&str]) {
        let out = command_output(self.command(dir).args(args)).expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    fn command(&self, cwd: &Path) -> Command {
        let mut c = Command::new(self.bin.join("git"));
        c.env_clear()
            .env("PATH", &self.bin)
            .env("HOME", self.home.path())
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(cwd);
        c
    }
    /// Run `tool` in a clean child; returns (code, stdout, stderr).
    fn run(&self, tool: &str, cwd: &Path, args: &[&str]) -> (i32, String, String) {
        self.run_env(tool, cwd, args, &[])
    }
    /// Like `run`, with `extra` environment and local-process services (`TestServices`).
    fn run_with_services(
        &self,
        tool: &str,
        cwd: &Path,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> (i32, String, String) {
        let mut env = vec![("OMS_CT_SERVICES", "1")];
        env.extend_from_slice(extra);
        self.run_env(tool, cwd, args, &env)
    }
    fn run_env(
        &self,
        tool: &str,
        cwd: &Path,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> (i32, String, String) {
        let out = command_output(
            Command::new(&self.exe)
                .args(["--exact", "child_entry", "--nocapture", "--test-threads=1"])
                .env_clear()
                .env("PATH", &self.bin)
                .env("HOME", self.home.path())
                .env("TMPDIR", &self.tmp)
                .env("LC_ALL", "C")
                .env("OMS_CT_TOOL", tool)
                .env("OMS_CT_CWD", cwd)
                .env("OMS_CT_ARGS", args.join(&SEP.to_string()))
                .envs(extra.iter().copied())
                .current_dir(cwd),
        )
        .expect("spawn child");
        let text = String::from_utf8_lossy(&out.stdout);
        let field = |k: &str| {
            text.lines()
                .find_map(|l| l.find(k).map(|i| &l[i + k.len()..]))
                .unwrap_or_else(|| {
                    panic!(
                        "child missing {k}: {text}\n{}",
                        String::from_utf8_lossy(&out.stderr)
                    )
                })
                .to_owned()
        };
        let unescape = |s: String| {
            let mut out = String::new();
            let mut it = s.chars();
            while let Some(c) = it.next() {
                match (c, it.clone().next()) {
                    ('\\', Some('n')) => {
                        out.push('\n');
                        it.next();
                    }
                    ('\\', Some('\\')) => {
                        out.push('\\');
                        it.next();
                    }
                    _ => out.push(c),
                }
            }
            out
        };
        (
            field("CT_CODE=").parse().expect("code"),
            unescape(field("CT_OUT=")),
            unescape(field("CT_ERR=")),
        )
    }
}

/// Entry point for re-executed children; a no-op in the normal test run.
#[test]
fn child_entry() {
    let Some(tool) = std::env::var_os("OMS_CT_TOOL") else {
        return;
    };
    let cwd = PathBuf::from(std::env::var_os("OMS_CT_CWD").expect("cwd"));
    let raw = std::env::var("OMS_CT_ARGS").unwrap_or_default();
    let args: Vec<OsString> = if raw.is_empty() {
        vec![]
    } else {
        raw.split(SEP).map(OsString::from).collect()
    };
    let flag = std::sync::Arc::new(AtomicBool::new(false));
    if let Some(marker) = std::env::var_os("OMS_CT_INTERRUPT_AT") {
        let marker = PathBuf::from(marker);
        let cancelled = flag.clone();
        std::thread::spawn(move || {
            while !marker.is_file() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            cancelled.store(true, Ordering::Release);
            // Lets a fixture wait for the observed cancellation, not a delay.
            let _ = fs::write(marker.with_extension("ack"), "");
        });
    }
    let (code, out, err) = if tool == "lock-probe" {
        let lock =
            oms_lock::Lock::for_file(Path::new(&args[0]), oms_lock::Settings::from_env().unwrap())
                .unwrap();
        let state = match lock.try_acquire() {
            Ok(_) => "free",
            Err(oms_lock::Error::Busy) => "busy",
            Err(e) => panic!("{e}"),
        };
        (0, state.as_bytes().to_vec(), vec![])
    } else if tool == "retry-install" {
        match oms_command_landing::delivery::retry_pending_install(&cwd, &cwd, &flag, &TestServices)
        {
            Ok(()) => (0, vec![], vec![]),
            Err(e) => (e.code, vec![], e.message.into_bytes()),
        }
    } else if tool == "exact-ci-observation" {
        let identity = V::parse(args[0].to_str().unwrap().as_bytes()).unwrap();
        match oms_command_landing::ci::observe_attempt(&cwd, &cwd, &identity, &flag)
            .and_then(|v| v.json(false).map_err(oms_command_landing::Error::from))
        {
            Ok(raw) => (0, raw, vec![]),
            Err(e) => (e.code, vec![], e.message.into_bytes()),
        }
    } else if tool == "autopilot-publication-fixture" {
        use oms_command_landing::review::{self, AutopilotPublication, DraftAction};
        let request = V::parse(&fs::read(&args[1]).unwrap()).unwrap();
        let action = match args[0].to_str().unwrap() {
            "observe" => DraftAction::Observe,
            "prepare" => DraftAction::Prepare,
            "publish" => DraftAction::Publish,
            _ => panic!("unknown fixture action"),
        };
        let result = review::autopilot_publication(
            AutopilotPublication {
                repo: &cwd,
                state: &cwd,
                request: &request,
                verify: args[2].to_str().unwrap(),
                intent_sha256: args.get(3).map(|sha| sha.to_str().unwrap()),
                action,
                fence: &|| {
                    if std::env::var("OMS_CT_DRAFT_FAULT").as_deref() == Ok("stopped") {
                        return Err(oms_command_landing::Error::new(
                            130,
                            "fixture owner stopped",
                        ));
                    }
                    Ok(())
                },
            },
            &TestServices,
            &flag,
        );
        match result {
            Ok(observation) => (0, format!("{observation:?}").into_bytes(), vec![]),
            Err(e) => (e.code, vec![], e.message.into_bytes()),
        }
    } else if tool == "pinned-land" {
        use oms_command_landing::delivery::{PinnedLandInput, pinned_land};
        let text = |i: usize| args[i].to_str().unwrap();
        let result = pinned_land(
            &PinnedLandInput {
                repo: &cwd,
                repository: text(6),
                destination: text(7),
                base: text(8),
                remote: text(0),
                target: text(1),
                gate: text(2),
                head_branch: text(3),
                reviewed_head: text(4),
                pr_number: text(5).parse().unwrap(),
            },
            &flag,
        );
        match result {
            Ok(pinned) => (
                0,
                [vec![pinned.request], pinned.args]
                    .concat()
                    .join("\n")
                    .into_bytes(),
                vec![],
            ),
            Err(e) => (e.code, vec![], e.message.into_bytes()),
        }
    } else if tool == "delivery-observation" {
        use oms_command_landing::reconcile::{DeliveryRequest, observe_delivery};
        let text = |i: usize| args[i].to_str().unwrap();
        let result = observe_delivery(
            &DeliveryRequest {
                repo: &cwd,
                repository: text(0),
                remote: text(1),
                target: text(2),
                head_branch: text(3),
                reviewed_head: text(4),
                pr_number: text(5).parse().unwrap(),
                publication_intent_sha256: text(6),
                request: args.get(7).map(|_| text(7)),
            },
            &TestServices,
            &flag,
        );
        match result {
            Ok(observation) => (0, format!("{observation:?}").into_bytes(), vec![]),
            Err(e) => (e.code, vec![], e.message.into_bytes()),
        }
    } else if tool == "feedback-candidate" {
        let result = oms_command_landing::feedback::repair_candidate(
            &cwd,
            &cwd,
            args[0].to_str().unwrap(),
            args[1].to_str().unwrap(),
            &flag,
        )
        .and_then(|row| {
            oms_command_landing::feedback::revalidate_repair(&cwd, &row, &flag)?;
            row.json(false).map_err(oms_command_landing::Error::from)
        });
        match result {
            Ok(bytes) => (0, bytes, vec![]),
            Err(e) => (e.code, vec![], e.message.into_bytes()),
        }
    } else if let Some(log) = std::env::var_os("OMS_CT_LOG") {
        run_with_services(
            tool.to_str().unwrap(),
            &args,
            &cwd,
            &cwd,
            &flag,
            &RecordingServices(PathBuf::from(log)),
        )
    } else if std::env::var_os("OMS_CT_SERVICES").is_some() {
        run_with_services(
            tool.to_str().unwrap(),
            &args,
            &cwd,
            &cwd,
            &flag,
            &TestServices,
        )
    } else {
        run(tool.to_str().unwrap(), &args, &cwd, &flag)
    };
    let esc = |b: Vec<u8>| {
        String::from_utf8_lossy(&b)
            .replace('\\', "\\\\")
            .replace('\n', "\\n")
    };
    println!("CT_CODE={code}");
    println!("CT_OUT={}", esc(out));
    println!("CT_ERR={}", esc(err));
}

/// Local stand-ins for the parent CLI's authorities: the gate really runs.
struct TestServices;
struct TestPlanServices;
struct NoGuard;
impl PublicationGuard for NoGuard {}

#[cfg(target_os = "linux")]
const ADMISSION_STARTUP_FAULT: &str = "OMS_CT_ADMISSION_STARTUP_FAULT";

#[cfg(target_os = "linux")]
struct AdmissionStartupFault {
    native: oms_reference::controller::Controller,
    foreground: std::thread::ThreadId,
    event_path: PathBuf,
    retained_lock: Option<std::sync::Mutex<Option<oms_command_operations::lock::FileLock>>>,
}

#[cfg(target_os = "linux")]
impl oms_reference::controller::ExecutingImage for AdmissionStartupFault {
    fn verify_current(&self, image: &fs::File) -> oms_reference::Result<()> {
        use std::os::unix::fs::MetadataExt;
        self.native.check()?;
        let bound = image.metadata().map_err(|e| e.to_string())?;
        let live = fs::metadata("/proc/self/exe").map_err(|e| e.to_string())?;
        assert_eq!((bound.dev(), bound.ino()), (live.dev(), live.ino()));
        if std::thread::current().id() == self.foreground {
            return Ok(());
        }
        if let Some(retained) = &self.retained_lock {
            // Scope registration has finished. Keep a real competing lock alive
            // until the foreground returns and releases its last controller clone.
            let mut retained = retained.lock().unwrap();
            if retained.is_none() {
                *retained = Some(oms_command_operations::lock::FileLock::acquire(
                    &self.event_path,
                    &AtomicBool::new(false),
                )?);
            }
        } else if oms_command_operations::lock::runtime_lock_dir(&self.event_path)?.is_dir() {
            // The native producer acquired the lock and projected the ledger.
            return Err("fixture stops the initial heartbeat before append".into());
        }
        Ok(())
    }
}

fn test_group_resolver(
    gid: u32,
) -> oms_command_plan::Result<oms_command_plan::services::GroupMembership> {
    let uid = rustix::process::getuid().as_raw();
    let explicit_member_uids = if std::env::var_os("OMS_CT_SHARED_GROUP").is_some() {
        vec![uid.wrapping_add(1)]
    } else {
        vec![]
    };
    Ok(oms_command_plan::services::GroupMembership {
        gid,
        explicit_member_uids,
        primary_member_uids: vec![uid],
    })
}
impl oms_command_plan::Services for TestPlanServices {
    fn group_membership_resolver(&self) -> Option<oms_command_plan::services::GroupResolver> {
        Some(test_group_resolver)
    }
}
impl Services for TestServices {
    fn plan(&self) -> Option<&dyn oms_command_plan::Services> {
        Some(&TestPlanServices)
    }
    /// A fake table names this child, which only it knows, under
    /// `OMS_CT_PROC_SELF`, as procfs would.
    fn proc_root(&self) -> PathBuf {
        let Some(table) = std::env::var_os("OMS_CT_PROC_ROOT").map(PathBuf::from) else {
            return "/proc".into();
        };
        if std::env::var_os("OMS_CT_PROC_SELF").is_some()
            && table.is_dir()
            && table != Path::new("/proc")
        {
            let pid = std::process::id().to_string();
            let uid = rustix::process::getuid().as_raw();
            fs::create_dir_all(table.join(&pid)).unwrap();
            fs::write(
                table.join(&pid).join("status"),
                format!("Name:\toms\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
            )
            .unwrap();
            let _ = fs::remove_file(table.join("self"));
            std::os::unix::fs::symlink(&pid, table.join("self")).unwrap();
        }
        table
    }
    #[cfg(target_os = "linux")]
    fn controller(&self) -> oms_command_landing::Result<oms_reference::controller::Controller> {
        use oms_reference::controller::Controller;
        let native = Controller::capture_current()?;
        let Ok(mode) = std::env::var(ADMISSION_STARTUP_FAULT) else {
            return Ok(native);
        };
        assert!(matches!(mode.as_str(), "lock" | "projection"));
        Ok(Controller::from_authenticated_descriptor(
            fs::File::open("/proc/self/exe")?,
            std::sync::Arc::new(AdmissionStartupFault {
                native,
                foreground: std::thread::current().id(),
                event_path: oms_command_operations::event_path(&std::env::current_dir()?),
                retained_lock: (mode == "lock").then(|| std::sync::Mutex::new(None)),
            }),
        )?)
    }
    fn supervise(
        &self,
        request: &oms_command_landing::services::VerifyRequest,
        _: &AtomicBool,
    ) -> oms_command_landing::Result<Execution> {
        #[cfg(target_os = "linux")]
        assert!(
            std::env::var_os(ADMISSION_STARTUP_FAULT).is_none(),
            "an unready reference monitor must block the admission verifier"
        );
        let started = std::time::Instant::now();
        let out = command_output(
            Command::new(&request.argv[0])
                .args(&request.argv[1..])
                .current_dir(&request.cwd),
        )
        .expect("gate");
        Ok(Execution {
            code: out.status.code().unwrap_or(2),
            stdout: out.stdout,
            stderr: out.stderr,
            elapsed: started.elapsed(),
        })
    }
    #[cfg(target_os = "linux")]
    fn supervise_batch(
        &self,
        request: &oms_command_landing::services::VerifyRequest,
        interrupted: &AtomicBool,
    ) -> oms_command_landing::Result<oms_command_landing::services::BatchVerification> {
        use oms_command_landing::services::{BatchVerification, VerificationOutcome::*};
        use oms_supervisor::process::{Progress, Reactor, Request, StopReason};
        use std::time::{Duration, Instant};
        let mode = std::env::var("OMS_CT_BATCH_MODE").unwrap_or_default();
        assert_ne!(
            mode, "never",
            "stale or invalid preview launched a verifier"
        );
        assert!(!request.cwd.starts_with(std::env::current_dir().unwrap()));
        assert_eq!(request.wall, Duration::from_secs(1800));
        if mode == "setup-unavailable" {
            return Ok(BatchVerification {
                outcome: Unavailable,
                verifier_exit: None,
                elapsed: Duration::ZERO,
            });
        }
        let mut command = Request::new(request.argv.clone());
        command.cwd = Some(request.cwd.clone());
        command.capture.max_bytes = 512;
        command.capture.on_limit = oms_supervisor::capture::LimitAction::Terminate;
        command.deadline = Some(Instant::now() + Duration::from_secs(5));
        let mut reactor = Reactor::new();
        let job = reactor.start(command).unwrap();
        if mode == "cancel" {
            interrupted.store(true, Ordering::Release);
            reactor.stop(job, StopReason::Cancelled).unwrap();
        }
        if let (Ok(branch), Ok(new), Ok(old)) = (
            std::env::var("OMS_CT_BATCH_MOVE_REF"),
            std::env::var("OMS_CT_BATCH_MOVE_TO"),
            std::env::var("OMS_CT_BATCH_MOVE_FROM"),
        ) {
            assert!(
                command_output(Command::new("git").args(["update-ref", &branch, &new, &old]))
                    .unwrap()
                    .status
                    .success()
            );
        }
        loop {
            if let Progress::Complete(done) = reactor.poll(job, Duration::from_millis(10)).unwrap()
            {
                assert!(done.cleanup_complete());
                let exit = done.exit.map(|exit| exit.shell_code());
                let outcome = match (done.stop, exit) {
                    (Some(StopReason::Cancelled), _) => Cancelled,
                    (Some(StopReason::OutputLimit), _) => OutputLimited,
                    (None, Some(0)) => Passed,
                    (None, Some(1)) => Failed,
                    _ => panic!("unexpected verifier completion: {:?}", done.stop),
                };
                return Ok(BatchVerification {
                    outcome,
                    verifier_exit: if done.stop.is_none() { exit } else { None },
                    elapsed: done.duration,
                });
            }
        }
    }

    fn publication_scan(
        &self,
        _: &oms_command_landing::services::PublicationScan,
        _: &AtomicBool,
    ) -> oms_command_landing::Result<()> {
        assert_eq!(
            std::env::var("OMS_CT_TOOL").as_deref(),
            Ok("autopilot-publication-fixture")
        );
        Ok(())
    }

    fn publication_guard(
        &self,
        _: &Path,
        _: &AtomicBool,
    ) -> oms_command_landing::Result<Box<dyn PublicationGuard + '_>> {
        Ok(Box::new(NoGuard))
    }
    fn wait_siblings(
        &self,
        repo: &Path,
        budget: std::time::Duration,
        _: &AtomicBool,
    ) -> oms_command_landing::Result<()> {
        if !budget.is_zero()
            && let Some(marker) = std::env::var_os("OMS_CT_WAIT_BUSY")
        {
            let marker = PathBuf::from(marker);
            if marker.exists() {
                return Err(oms_command_landing::Error::new(
                    75,
                    "fixture sibling timeout",
                ));
            }
            fs::write(marker, b"seen").unwrap();
        }
        if budget.is_zero()
            && let Some(log) = std::env::var_os("OMS_CT_SIBLING_CHECKS")
        {
            RecordingServices(log.into()).log(repo.display().to_string());
            if std::env::var_os("OMS_CT_LATE_SIBLING").as_deref() == Some(repo.as_os_str()) {
                return Err(oms_command_landing::Error::new(
                    75,
                    "fixture sibling active",
                ));
            }
        }
        Ok(())
    }
    /// `OMS_CT_INSTALL_LOG` records each installed commit and checkout,
    /// `OMS_CT_INSTALL_RC` sets the installer's rc, and `OMS_CT_INSTALL_CANCEL`
    /// cancels it with an error, with success when set to `ok`, or with exit
    /// 130 when set to `130`.
    fn after_land(
        &self,
        repo: &Path,
        row: &V,
        interrupted: &AtomicBool,
    ) -> oms_command_landing::Result<V> {
        if let Some(log) = std::env::var_os("OMS_CT_INSTALL_LOG") {
            let commit = row.get("merge").get("commit").py();
            RecordingServices(log.into()).log(format!("{commit} {}", repo.display()));
        }
        if let Some(cancel) = std::env::var_os("OMS_CT_INSTALL_CANCEL") {
            interrupted.store(true, Ordering::Release);
            if cancel == "ok" || cancel == "130" {
                let rc = if cancel == "ok" { 0usize } else { 130 };
                return Ok(obj([("rc", rc.into())]));
            }
            return Err(oms_command_landing::Error::new(
                2,
                "fixture installer cancelled",
            ));
        }
        if std::env::var_os("OMS_CT_INSTALL_ERROR").is_some() {
            return Err(oms_command_landing::Error::new(
                2,
                "fixture supervision error",
            ));
        }
        let rc = std::env::var("OMS_CT_INSTALL_RC").map_or(0, |rc| rc.parse::<usize>().unwrap());
        Ok(obj([("rc", rc.into())]))
    }
    /// `OMS_CT_INSTALL_NA` makes the checkout one the installer does not apply to.
    fn installs(&self, _: &Path) -> bool {
        std::env::var_os("OMS_CT_INSTALL_NA").is_none()
    }
}

/// `TestServices` plus landing authorities that accept and append each call
/// (with the request fields under test) to a log, one line per call.
struct RecordingServices(PathBuf);
impl RecordingServices {
    fn log(&self, line: String) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.0)
            .unwrap();
        writeln!(file, "{line}").unwrap();
    }
}
impl Services for RecordingServices {
    fn plan(&self) -> Option<&dyn oms_command_plan::Services> {
        Some(&TestPlanServices)
    }
    fn supervise(
        &self,
        request: &oms_command_landing::services::VerifyRequest,
        interrupted: &AtomicBool,
    ) -> oms_command_landing::Result<Execution> {
        TestServices.supervise(request, interrupted)
    }
    fn publication_guard(
        &self,
        _: &Path,
        _: &AtomicBool,
    ) -> oms_command_landing::Result<Box<dyn PublicationGuard + '_>> {
        Ok(Box::new(NoGuard))
    }
    fn coverage(
        &self,
        _: &Path,
        ids: &[String],
        evidence: Option<&V>,
    ) -> oms_command_landing::Result<V> {
        let record = evidence.map_or(String::new(), |row| {
            format!(
                " covers={} status={}",
                row.get("covers").py(),
                row.get("status").py()
            )
        });
        self.log(format!("coverage {}{record}", ids.join(",")));
        Ok(obj([]))
    }
    fn landing_review(
        &self,
        request: &oms_command_landing::services::LandingRequest<'_>,
    ) -> oms_command_landing::Result<V> {
        self.log(format!("review frozen={}", request.frozen_patch.display()));
        Ok(obj([]))
    }
    fn panel_accept(
        &self,
        request: &oms_command_landing::services::LandingRequest<'_>,
        fence: &V,
    ) -> oms_command_landing::Result<()> {
        if fence.get("schema").py() != "1"
            || fence.get("patch_sha256").text() != Some(request.patch_sha256)
            || fence.get("base").text() != Some(request.base)
        {
            return Err(oms_command_landing::Error::new(2, "changed panel fence"));
        }
        self.log(format!("panel frozen={}", request.frozen_patch.display()));
        Ok(())
    }
    fn fence_landing(
        &self,
        request: &oms_command_landing::services::LandingRequest<'_>,
        intent: &V,
    ) -> oms_command_landing::Result<()> {
        self.log(format!(
            "fence frozen={} patch={} consent={}",
            request.frozen_patch.display(),
            intent.get("patch").py(),
            intent.get("verifier_change_consent").truth()
        ));
        Ok(())
    }
}

fn inproc(tool: &str, args: &[&str]) -> (i32, String, String) {
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    let flag = AtomicBool::new(false);
    let (c, o, e) = run(tool, &args, Path::new("."), &flag);
    (
        c,
        String::from_utf8_lossy(&o).into(),
        String::from_utf8_lossy(&e).into(),
    )
}

#[test]
fn owns_exactly_the_thirteen_tools() {
    assert_eq!(TOOLS.len(), 13);
    for t in TOOLS {
        assert!(owns(t, &[]), "{t}");
        assert!(
            usage(t).is_some_and(|u| u.starts_with("Usage: oms ")),
            "{t}"
        );
    }
    for t in ["", "graph", "plan", "Land", "land "] {
        assert!(!owns(t, &[]), "{t:?}");
        assert!(usage(t).is_none());
    }
    let (code, out, err) = inproc("graph", &[]);
    assert_eq!((code, out.as_str()), (2, ""));
    assert!(err.contains("unknown command: graph"), "{err}");
}

#[test]
fn help_prints_usage_for_every_tool() {
    for t in TOOLS {
        for flag in ["--help", "-h"] {
            let (code, out, err) = inproc(t, &[flag]);
            assert_eq!(code, 0, "{t} {flag}: {err}");
            assert_eq!(out, usage(t).unwrap());
        }
    }
    // help short-circuits before later (even invalid) arguments
    let (code, out, _) = inproc("land", &["--help", "--bogus"]);
    assert_eq!(code, 0);
    assert!(out.contains("oms land status"));
}

#[test]
fn parse_errors_exit_two() {
    for (tool, args, needle) in [
        ("land", vec!["--bogus"], "unknown argument: --bogus"),
        ("land", vec!["-x"], "unknown argument: -x"),
        ("land", vec!["--repo"], "--repo requires a value"),
        (
            "land",
            vec!["--repo", ""],
            "--repo requires a nonempty value",
        ),
        ("cleanup", vec!["--repo", "x"], "unknown argument: --repo"),
        (
            "report",
            vec!["--from-failure"],
            "--from-failure requires a value",
        ),
        ("ci-status", vec!["--limit"], "--limit requires a value"),
        (
            "land",
            vec!["--local-merge"],
            "--local-merge requires --from REF",
        ),
        (
            "land",
            vec!["--pr", "--local-merge", "--from", "x"],
            "--pr, --direct and --local-merge are mutually exclusive",
        ),
        (
            "land",
            vec!["--pr", "--direct"],
            "--pr, --direct and --local-merge are mutually exclusive",
        ),
        (
            "land",
            vec!["--pr", "--merge-method", "merge"],
            "--merge-method requires --merge",
        ),
        (
            "land",
            vec!["--pr", "--merge-method", "octopus"],
            "--merge-method must be squash, merge or rebase",
        ),
    ] {
        let (code, out, err) = inproc(tool, &args);
        assert_eq!(code, 2, "{tool} {args:?}: {err}");
        assert!(out.is_empty());
        assert!(
            err.starts_with("error: ") && err.contains(needle),
            "{tool} {args:?}: {err}"
        );
    }
}

#[test]
fn interrupted_flag_exits_130() {
    let flag = AtomicBool::new(true);
    let (code, out, err) = run("land", &[], Path::new("."), &flag);
    assert_eq!(code, 130);
    assert!(out.is_empty());
    assert!(String::from_utf8_lossy(&err).contains("interrupted"));
}

const NO_SERVICE: &str = "service unavailable";
const NO_PROOF: &str = "private-group account proof service unavailable";

fn assert_refused(r: &(i32, String, String), needle: &str) {
    assert_eq!(r.0, 2, "{r:?}");
    assert!(r.1.is_empty(), "{r:?}");
    assert!(r.2.starts_with("error: ") && r.2.contains(needle), "{r:?}");
}

#[test]
fn read_only_commands_run_without_python_or_services() {
    let iso = Isolated::new();
    let repo = iso.repo("ro");
    for (tool, args) in [
        ("scratch-worktree", vec!["list"]),
        ("checkpoint", vec!["list"]),
        ("candidate", vec!["table"]),
        ("change-guard", vec!["status"]),
    ] {
        let (code, _, err) = iso.run(tool, &repo, &args);
        assert_eq!((code, err.as_str()), (0, ""), "{tool}");
    }
    let (code, out, _) = iso.run("change-guard", &repo, &["status"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("change-guard: inactive"), "{out}");
    let (code, out, _) = iso.run("candidate", &repo, &["table"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("no candidates"), "{out}");
}

#[test]
fn land_status_reports_free_lock_with_exit_one() {
    let iso = Isolated::new();
    let repo = iso.repo("land");
    let (code, out, _) = iso.run("land", &repo, &["status"]);
    assert_eq!(code, 1);
    assert!(out.starts_with("land lock: free"), "{out}");
    let (code, out, _) = iso.run("land", &repo, &["status", "--json"]);
    assert_eq!(code, 1);
    assert!(out.contains("\"active\": false"), "{out}");
    assert_refused(&iso.run("land", &repo, &["bogus"]), "unknown land action");
}

/// A tracked change as a patch file inside the repo, so admission gets past
/// "missing" and "empty" validation and reaches the `Services` boundary.
fn real_patch(iso: &Isolated, repo: &Path) -> &'static str {
    fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
    let out = command_output(iso.command(repo).args(["diff", "--binary"])).unwrap();
    assert!(out.status.success());
    assert!(!out.stdout.is_empty());
    fs::write(repo.join("change.patch"), &out.stdout).unwrap();
    iso.git(repo, &["checkout", "-q", "--", "a.txt"]);
    strip_group_world_write(repo);
    "change.patch"
}

#[test]
fn services_gated_commands_fail_closed() {
    let iso = Isolated::new();
    let repo = iso.repo("auth");
    assert_refused(
        &iso.run("draft-pr", &repo, &["prepare"]),
        "publication fence",
    );
    for tool in ["cleanup", "patch-land", "sync-shared"] {
        assert_refused(&iso.run(tool, &repo, &[]), NO_SERVICE);
    }
    assert_refused(&iso.run("cleanup", &repo, &["--dry-run"]), NO_SERVICE);
    // patch-admit validates the patch before it needs an admission context
    assert_refused(
        &iso.run("patch-admit", &repo, &["--patch", "missing.patch"]),
        "No such file",
    );
    fs::write(repo.join("empty.patch"), "").unwrap();
    strip_group_world_write(&repo);
    assert_refused(
        &iso.run("patch-admit", &repo, &["--patch", "empty.patch"]),
        "patch is empty",
    );
    let patch = real_patch(&iso, &repo);
    // each Services boundary is reached only after the patch itself is admitted
    assert_refused(
        &iso.run(
            "patch-admit",
            &repo,
            &["--patch", patch, "--plan-task", "t1"],
        ),
        "native plan service unavailable",
    );
    assert_refused(
        &iso.run("patch-admit", &repo, &["--patch", patch, "--covers", "c1"]),
        "native runtime criterion coverage service unavailable",
    );
    // a verifier that cannot be supervised is a rejection, not an error
    let (code, out, _) = iso.run(
        "patch-admit",
        &repo,
        &["--patch", patch, "--verify", "true"],
    );
    assert_eq!(code, 1, "{out}");
    assert!(out.starts_with("REJECT"), "{out}");
    let rep = iso.repo("report-failure");
    fs::write(rep.join("VERSION"), "1.2.3\n").unwrap();
    strip_group_world_write(&rep);
    iso.git(
        &rep,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/name.git",
        ],
    );
    assert_refused(
        &iso.run(
            "report",
            &rep,
            &["bug", "--from-failure", "0123456789abcdef", "--dry-run"],
        ),
        "allowlisted failure report service unavailable",
    );
    // no origin remote: land stops at its first Git observation
    assert_refused(&iso.run("land", &repo, &[]), "No such remote 'origin'");
}

#[test]
fn landing_authorities_see_the_frozen_patch_and_recorded_coverage() {
    let iso = Isolated::new();
    let repo = iso.repo("frozen");
    fs::write(
        repo.join("verify-product.sh"),
        b"test \"$(<a.txt)\" = $'one\\ntwo'\n",
    )
    .unwrap();
    iso.git(&repo, &["add", "verify-product.sh"]);
    iso.git(&repo, &["commit", "-qm", "fixture verifier"]);
    let patch = real_patch(&iso, &repo);
    fs::write(repo.join(".git/info/exclude"), "change.patch\n.oms/\n").unwrap();
    let log = iso.tmp.join("services.log");
    let log_env = [("OMS_CT_LOG", log.to_str().unwrap())];
    let (code, _, err) = iso.run_env(
        "patch-admit",
        &repo,
        &["--patch", patch, "--covers", "c1"],
        &log_env,
    );
    assert_eq!(code, 0, "{err}");
    let base = command_output(iso.command(&repo).args(["rev-parse", "HEAD"])).unwrap();
    let base = String::from_utf8(base.stdout).unwrap();
    let verify = "bash verify-product.sh";
    iso.git(&repo, &["apply", "--cached", patch]);
    let tree = command_output(iso.command(&repo).arg("write-tree")).unwrap();
    assert!(tree.status.success());
    let tree = String::from_utf8(tree.stdout).unwrap();
    iso.git(&repo, &["reset", "-q", "HEAD", "--", "a.txt"]);
    let patch_sha = oms_command_plan::json::sha(fs::read(repo.join(patch)).unwrap());
    let verify_sha = oms_command_plan::json::sha(verify.as_bytes());
    let manifest = obj([
        ("base_sha", base.trim().into()),
        ("patch_sha256", patch_sha.as_str().into()),
        ("tree", tree.trim().into()),
        ("verify_sha256", verify_sha.into()),
    ]);
    let manifest_raw = manifest.json(false).unwrap();
    let manifest_sha = oms_command_plan::json::sha(&manifest_raw);
    let panel = obj([
        ("schema", 1usize.into()),
        ("base", base.trim().into()),
        ("patch_sha256", patch_sha.into()),
        (
            "snapshot",
            obj([
                ("composition", manifest),
                (
                    "candidate",
                    obj([("artifact_sha256", manifest_sha.as_str().into())]),
                ),
                (
                    "task",
                    obj([("claimed_by_participant", "fixture-main".into())]),
                ),
            ]),
        ),
    ]);
    let mut stale = panel.clone();
    stale.set("base", "changed");
    let stale = String::from_utf8(stale.json(false).unwrap()).unwrap();
    let (code, _, err) = iso.run_env(
        "patch-land",
        &repo,
        &["--patch", patch, "--panel-accept", &stale],
        &log_env,
    );
    assert_ne!(code, 0);
    assert!(err.contains("changed panel fence"), "{err}");
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "one\n");
    let panel = String::from_utf8(panel.json(false).unwrap()).unwrap();
    let (code, _, err) = iso.run_env(
        "patch-land",
        &repo,
        &[
            "--patch",
            patch,
            "--allow-verifier-change",
            "--panel-accept",
            &panel,
            "--verify",
            verify,
        ],
        &log_env,
    );
    assert_eq!(code, 0, "{err}");
    let calls = fs::read_to_string(&log).unwrap();
    let calls: Vec<&str> = calls.lines().collect();
    assert_eq!(calls[0], "coverage c1");
    assert!(
        calls[1].starts_with("coverage c1 covers=['c1'] status="),
        "{calls:?}"
    );
    let landings = fs::read_to_string(repo.join(".oms/landings.jsonl")).unwrap();
    let intent = landings
        .lines()
        .map(|l| V::parse(l.as_bytes()).unwrap())
        .find(|r| r.get("event").text() == Some("intent"))
        .unwrap();
    let frozen = intent.get("patch").py();
    assert!(
        frozen.starts_with(&format!("{}/.oms/landing-patches/land-", repo.display())),
        "{frozen}"
    );
    // Review sees the path the intent records; the fence gets the consent.
    assert_eq!(calls[2], "panel frozen=");
    assert_eq!(calls[3], format!("review frozen={frozen}"));
    assert_eq!(
        calls[4],
        format!("fence frozen={frozen} patch={frozen} consent=true")
    );
    assert_eq!(calls[5], format!("panel frozen={frozen}"));
    assert_eq!(calls.len(), 6, "{calls:?}");
    assert!(Path::new(&frozen).is_file());
    assert!(intent.get("verifier_change_consent").truth());
    let rows = fs::read(repo.join(".oms/artifacts/index.jsonl")).unwrap();
    let rows = oms_command_plan::storage::rows(&rows).unwrap();
    // Index readers drop rows without these lineage fields (#589).
    let owned: Vec<_> = rows
        .iter()
        .filter(|r| ["patch-admit", "patch-land"].contains(&r.text("kind")))
        .collect();
    assert_eq!(owned.len(), 3, "two admissions and one landing");
    for row in owned {
        for key in ["event_id", "operation_id", "artifact_id"] {
            assert!(!row.text(key).is_empty(), "{} {key}", row.text("kind"));
        }
        assert_eq!(row.text("provider"), "local");
    }
    let land = rows
        .iter()
        .find(|r| r.text("kind") == "patch-land")
        .unwrap();
    assert_eq!(land.text("operation_id"), land.text("landing_id"));
    assert_eq!(
        land.text("artifact_id"),
        format!("sha256:{}", land.text("patch_sha256"))
    );
    let proof = oms_command_plan::panel_composition::verify_landing(
        &rows,
        &oms_command_plan::json::parse(&manifest_raw).unwrap(),
        &manifest_sha,
        "fixture-main",
    )
    .unwrap();
    let report = fs::read(repo.join(proof.text("artifact"))).unwrap();
    assert_eq!(
        oms_command_plan::json::sha(report),
        proof.text("artifact_sha256")
    );
}

#[test]
fn patch_admit_runs_locally_without_services() {
    let iso = Isolated::new();
    let repo = iso.repo("admit");
    let patch = real_patch(&iso, &repo);
    // the private capture lives outside the repository and must be readable
    let (code, out, err) = iso.run("patch-admit", &repo, &["--patch", patch]);
    assert_eq!((code, out.as_str()), (0, "ADMIT\n"), "{err}");
    // A report outside the state root is named by digest, never by a path,
    // even when the given path only leaves the root through `..`.
    let report = repo.join("../outside-admission.md");
    let (code, _, err) = iso.run(
        "patch-admit",
        &repo,
        &["--patch", patch, "--report", report.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{err}");
    let rows = fs::read(repo.join(".oms/artifacts/index.jsonl")).unwrap();
    let rows = oms_command_plan::storage::rows(&rows).unwrap();
    let (local, external) = (&rows[0], &rows[1]);
    let local_report = fs::read(repo.join(local.text("artifact"))).unwrap();
    assert_eq!(
        local.text("artifact_id"),
        format!("sha256:{}", oms_command_plan::json::sha(local_report))
    );
    let sha = oms_command_plan::json::sha(fs::read(&report).unwrap());
    assert!(external.opt("artifact").is_none());
    assert_eq!(external.get("artifact_external").text("sha256"), sha);
    assert_eq!(
        external.get("artifact_external").text("name"),
        "outside-admission.md"
    );
    assert_eq!(external.text("artifact_id"), format!("sha256:{sha}"));
    for row in [local, external] {
        assert_eq!(row.text("provider"), "local");
        assert!(row.text("operation_id").starts_with("att_"));
    }
}

#[test]
fn scratch_worktree_delegate_patch_admits_and_lands_while_escapes_refuse() {
    let iso = Isolated::new();
    let repo = iso.repo("scratch-patch");
    fs::write(repo.join(".git/info/exclude"), ".oms/\n").unwrap();
    let patch_name = real_patch(&iso, &repo);
    let patch_bytes = fs::read(repo.join(patch_name)).unwrap();
    fs::remove_file(repo.join(patch_name)).unwrap();

    let pid = std::process::id().to_string();
    let (code, out, err) = iso.run("scratch-worktree", &repo, &["add", "--owner-pid", &pid]);
    assert_eq!(code, 0, "{err}");
    let worktree = PathBuf::from(out.trim()).canonicalize().unwrap();
    assert_ne!(worktree, repo);

    let rel_patch = ".oms/artifacts/delegate/codex-delegate-test.patch";
    let wt_patch = worktree.join(rel_patch);
    fs::create_dir_all(wt_patch.parent().unwrap()).unwrap();
    fs::write(&wt_patch, &patch_bytes).unwrap();
    strip_group_world_write(&worktree);

    let outside_dir = iso.home.path().join("outside-patch");
    fs::create_dir_all(&outside_dir).unwrap();
    let outside_patch = outside_dir.join("escape.patch");
    fs::write(&outside_patch, &patch_bytes).unwrap();
    let main_patch = repo.join(".oms/artifacts/delegate/main-only.patch");
    fs::create_dir_all(main_patch.parent().unwrap()).unwrap();
    fs::write(&main_patch, &patch_bytes).unwrap();
    strip_group_world_write(&outside_dir);
    strip_group_world_write(&repo);

    let log = iso.tmp.join("scratch-services.log");
    let log_env = [("OMS_CT_LOG", log.to_str().unwrap())];
    let wt_str = worktree.to_str().unwrap();
    for bad in [
        "../outside.patch",
        outside_patch.to_str().unwrap(),
        main_patch.to_str().unwrap(),
    ] {
        assert_refused(
            &iso.run("patch-admit", &repo, &["--repo", wt_str, "--patch", bad]),
            "patch evidence leaves repository",
        );
        assert_refused(
            &iso.run_env(
                "patch-land",
                &repo,
                &["--repo", wt_str, "--patch", bad],
                &log_env,
            ),
            "patch evidence leaves repository",
        );
    }

    let link_patch = worktree.join(".oms/artifacts/delegate/link.patch");
    std::os::unix::fs::symlink(&outside_patch, &link_patch).unwrap();
    for rejected in [
        iso.run(
            "patch-admit",
            &repo,
            &[
                "--repo",
                wt_str,
                "--patch",
                ".oms/artifacts/delegate/link.patch",
            ],
        ),
        iso.run_env(
            "patch-land",
            &repo,
            &[
                "--repo",
                wt_str,
                "--patch",
                ".oms/artifacts/delegate/link.patch",
            ],
            &log_env,
        ),
    ] {
        assert_refused(&rejected, "unsafe or foreign repository input");
    }
    fs::remove_file(&link_patch).unwrap();

    let link_dir = worktree.join(".oms/artifacts/linked");
    std::os::unix::fs::symlink(&outside_dir, &link_dir).unwrap();
    for rejected in [
        iso.run(
            "patch-admit",
            &repo,
            &[
                "--repo",
                wt_str,
                "--patch",
                ".oms/artifacts/linked/escape.patch",
            ],
        ),
        iso.run_env(
            "patch-land",
            &repo,
            &[
                "--repo",
                wt_str,
                "--patch",
                ".oms/artifacts/linked/escape.patch",
            ],
            &log_env,
        ),
    ] {
        assert_refused(&rejected, "unsafe or foreign reference namespace");
    }
    fs::remove_file(&link_dir).unwrap();

    // Admit works both via `--repo W --patch <rel>` from main repo and from cwd=W.
    let (code, out, err) = iso.run(
        "patch-admit",
        &repo,
        &["--repo", wt_str, "--patch", rel_patch],
    );
    assert_eq!((code, out.as_str()), (0, "ADMIT\n"), "{err}");
    let (code, out, err) = iso.run("patch-admit", &worktree, &["--patch", rel_patch]);
    assert_eq!((code, out.as_str()), (0, "ADMIT\n"), "{err}");
    assert_eq!(fs::read_to_string(worktree.join("a.txt")).unwrap(), "one\n");
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "one\n");

    // Land from main repo onto scratch worktree W using the exact next-step form.
    let (code, out, err) = iso.run_env(
        "patch-land",
        &repo,
        &["--repo", wt_str, "--patch", rel_patch],
        &log_env,
    );
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.starts_with("patch-land: applied "), "{out}");
    assert_eq!(
        fs::read_to_string(worktree.join("a.txt")).unwrap(),
        "one\ntwo\n"
    );
    assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "one\n");

    let landings = fs::read_to_string(repo.join(".oms/landings.jsonl")).unwrap();
    let rows: Vec<V> = landings
        .lines()
        .map(|l| V::parse(l.as_bytes()).unwrap())
        .collect();
    let intent = rows
        .iter()
        .find(|r| r.get("event").text() == Some("intent"))
        .expect("landing intent recorded in canonical state repo");
    assert_eq!(intent.get("worktree").text(), Some(wt_str));
    let frozen = PathBuf::from(intent.get("patch").py());
    assert!(
        frozen.starts_with(repo.join(".oms/landing-patches")),
        "{frozen:?}"
    );
    assert!(frozen.is_file());
    assert!(
        rows.iter()
            .any(|r| r.get("event").text() == Some("complete"))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn patch_admit_timeout_stops_before_verification_and_publication() {
    use std::time::{Duration, Instant};
    let iso = Isolated::new();
    for (fault, last_phase, state, events_expected) in [
        ("projection", "lifecycle-projection-ready", "blocked", 4),
        ("lock", "initial-heartbeat-started", "working", 3),
    ] {
        let repo = iso.repo(fault);
        let patch = real_patch(&iso, &repo);
        let patch_bytes = fs::read(repo.join(patch)).unwrap();
        let report = iso.tmp.join("admission.md");
        let started = Instant::now();
        let (code, out, err) = iso.run_with_services(
            "patch-admit",
            &repo,
            &[
                "--patch",
                patch,
                "--report",
                report.to_str().unwrap(),
                "--verify",
                "true",
            ],
            &[(ADMISSION_STARTUP_FAULT, fault), ("OMS_LOCK_TIMEOUT", "8")],
        );
        let elapsed = started.elapsed();
        assert_eq!(code, 2, "{out}{err}");
        assert!(out.is_empty(), "{out}");
        assert!(
            (Duration::from_millis(1500)..Duration::from_secs(7)).contains(&elapsed),
            "{fault}: unexpected startup timeout and cleanup duration: {elapsed:?} ({err})"
        );
        let phase = format!(
            "error: reference monitor did not become ready (last_phase={last_phase}, phase_elapsed_ms="
        );
        let (reported, disposition) = err
            .trim_end()
            .strip_prefix(&phase)
            .and_then(|detail| detail.split_once(')'))
            .unwrap_or_else(|| panic!("{err}"));
        assert!(reported.parse::<u64>().is_ok_and(|ms| ms <= 1500), "{err}");
        if fault == "lock" {
            assert!(disposition.contains("lifecycle attempt remains"), "{err}");
        } else {
            assert_eq!(disposition, "", "{err}");
        }
        assert!(!report.exists());
        assert!(!repo.join(".oms/artifacts/index.jsonl").exists());
        assert_eq!(fs::read_dir(&iso.tmp).unwrap().count(), 0);
        assert_eq!(fs::read(repo.join(patch)).unwrap(), patch_bytes);
        iso.git(&repo, &["diff", "--exit-code", "HEAD", "--"]);

        let (events, attempts) = oms_command_operations::load_projection(&repo).unwrap();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].get("tool").text(), Some("patch-admit"));
        assert_eq!(attempts[0].get("state").text(), Some(state));
        assert_eq!(events.len(), events_expected);
        assert!(events.iter().all(|event| {
            matches!(
                event.get("event_type").text(),
                Some("attempt.created" | "attempt.state_changed")
            )
        }));
    }
}

#[test]
fn checkpoint_and_scratch_worktree_are_local() {
    let iso = Isolated::new();
    let repo = iso.repo("local");
    let (code, out, err) = iso.run("checkpoint", &repo, &["create"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("checkpoint: created cp-"), "{out}");
    let id = out.trim().rsplit(' ').next().unwrap().to_owned();
    let (code, out, _) = iso.run("checkpoint", &repo, &["list"]);
    assert_eq!(code, 0);
    assert!(out.contains(&id), "{out}");
    // a live owner pid avoids the `ps` session-owner probe
    let pid = std::process::id().to_string();
    let (code, out, err) = iso.run("scratch-worktree", &repo, &["add", "--owner-pid", &pid]);
    assert_eq!(code, 0, "{err}");
    let worktree = PathBuf::from(out.trim());
    assert!(worktree.join("a.txt").is_file(), "{out}");
    let (code, out, _) = iso.run("scratch-worktree", &repo, &["list"]);
    assert_eq!(code, 0);
    assert!(out.contains(worktree.to_str().unwrap()), "{out}");

    let slot_key = |path: &Path| -> String {
        format!("{:x}", Sha256::digest(path.to_string_lossy().as_bytes()))[..16].to_owned()
    };
    let wt_key = slot_key(&worktree);
    let repo_key = slot_key(&repo);
    assert_ne!(wt_key, repo_key);
    let cache_root = iso.home.path().join(".cache/oh-my-setting/cargo-slots-v2");
    let codex_root = iso.tmp.join(format!(
        "oms-cargo-slots-v2-{}/cargo-slots",
        rustix::process::geteuid().as_raw()
    ));
    let legacy_cache_root = iso.home.path().join(".cache/oh-my-setting/cargo-slots");
    let legacy_codex_root = iso.tmp.join(format!(
        "oms-cargo-slots-{}/cargo-slots",
        rustix::process::geteuid().as_raw()
    ));
    for root in [&cache_root, &codex_root] {
        let wt_target = root.join(&wt_key).join("slot-0/target");
        let repo_target = root.join(&repo_key).join("slot-0/target");
        fs::create_dir_all(&wt_target).unwrap();
        fs::create_dir_all(&repo_target).unwrap();
        fs::write(wt_target.join("artifact.txt"), b"wt").unwrap();
        fs::write(repo_target.join("artifact.txt"), b"repo").unwrap();
    }
    for root in [&legacy_cache_root, &legacy_codex_root] {
        let wt_target = root.join(&wt_key).join("slot-0/target");
        fs::create_dir_all(&wt_target).unwrap();
        fs::write(wt_target.join("legacy.txt"), b"legacy").unwrap();
    }

    let (code, out, err) = iso.run(
        "scratch-worktree",
        &repo,
        &["remove", worktree.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("removed: "), "{out}");
    assert!(err.is_empty(), "{err}");
    assert!(!worktree.exists());
    assert!(!cache_root.join(&wt_key).exists());
    assert!(!codex_root.join(&wt_key).exists());
    assert!(cache_root.join(&repo_key).is_dir());
    assert!(codex_root.join(&repo_key).is_dir());
    assert!(
        legacy_cache_root
            .join(&wt_key)
            .join("slot-0/target/legacy.txt")
            .is_file()
    );
    assert!(
        legacy_codex_root
            .join(&wt_key)
            .join("slot-0/target/legacy.txt")
            .is_file()
    );

    // without --owner-pid the owner probe needs `ps`, absent from the PATH
    let (code, _, err) = iso.run("scratch-worktree", &repo, &["add"]);
    assert_eq!(code, 2);
    assert!(err.contains("launch failed"), "{err}");
}

#[test]
fn scratch_worktree_list_resolves_each_repository_once() {
    let iso = Isolated::new();
    let (good, gone, invalid) = (iso.repo("good"), iso.repo("gone"), iso.repo("invalid"));
    let pid = std::process::id().to_string();
    let add = |repo: &Path| {
        let (code, out, err) = iso.run("scratch-worktree", repo, &["add", "--owner-pid", &pid]);
        assert_eq!(code, 0, "{err}");
        out.trim().to_owned()
    };
    let listed: Vec<_> = (0..3).map(|_| add(&good)).collect();
    let skipped: Vec<_> = (0..2).map(|_| add(&gone)).collect();
    let invalid_worktree = add(&invalid);
    let marker = Path::new(&invalid_worktree)
        .parent()
        .unwrap()
        .join(".oh-my-setting-tmp");
    let contents = fs::read_to_string(&marker).unwrap();
    fs::write(
        &marker,
        contents.replace(&format!("worktree={invalid_worktree}"), "worktree=/invalid"),
    )
    .unwrap();
    fs::remove_dir_all(gone.join(".git")).unwrap();
    let shim = iso.home.path().join("shim");
    fs::create_dir_all(&shim).unwrap();
    let log = iso.home.path().join("git.log");
    fs::write(
        shim.join("git"),
        format!(
            "#!/bin/sh\nprintf '%s %s\\n' \"$PWD\" \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            which("git").display()
        ),
    )
    .unwrap();
    fs::set_permissions(shim.join("git"), fs::Permissions::from_mode(0o700)).unwrap();
    strip_group_world_write(&shim);
    let path = format!("{}:{}", shim.display(), iso.bin.display());
    let (code, out, err) = iso.run_env("scratch-worktree", &good, &["list"], &[("PATH", &path)]);
    assert_eq!(code, 0, "{err}");
    assert!(listed.iter().all(|w| out.contains(w.as_str())), "{out}");
    assert!(!skipped.iter().any(|w| out.contains(w.as_str())), "{out}");
    let calls = fs::read_to_string(&log).unwrap();
    assert!(
        !calls
            .lines()
            .any(|line| line.contains(&invalid.display().to_string())
                && line.contains("--show-toplevel")),
        "{calls}"
    );
    let count = |needle: &str| calls.lines().filter(|l| l.contains(needle)).count();
    // one resolution per repository, including the one that fails
    assert_eq!(count("worktree list --porcelain"), 1, "{calls}");
    assert_eq!(count("--show-toplevel"), 2, "{calls}");
}

#[test]
fn scratch_worktree_prune_removes_only_provably_safe_trees() {
    use std::os::unix::fs::{MetadataExt, symlink};
    let iso = Isolated::new();
    let (repo, other) = (iso.repo("prune"), iso.repo("prune-other"));
    for r in [&repo, &other] {
        fs::write(r.join(".git/info/exclude"), ".oms/\ntarget/\n").unwrap();
        iso.git(r, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }
    let live = std::process::id().to_string();
    let mut reaped = Command::new("true").spawn().unwrap();
    let dead = reaped.id().to_string();
    reaped.wait().unwrap();
    let add = |r: &Path| {
        let (code, out, err) = iso.run("scratch-worktree", r, &["add", "--owner-pid", &live]);
        assert_eq!(code, 0, "{err}");
        PathBuf::from(out.trim())
    };
    let orphan = |wt: &Path| {
        let marker = wt.parent().unwrap().join(".oh-my-setting-tmp");
        let body: String = fs::read_to_string(&marker)
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with("process-start="))
            .map(|l| match l.strip_prefix("pid=") {
                Some(_) => format!("pid={dead}\n"),
                None => format!("{l}\n"),
            })
            .collect();
        fs::write(&marker, body).unwrap();
    };
    let commit = |wt: &Path, file: &str, message: &str| {
        fs::write(wt.join(file), "change\n").unwrap();
        iso.git(wt, &["add", file]);
        iso.git(wt, &["commit", "-q", "-m", message]);
    };
    let trees: [PathBuf; 15] = std::array::from_fn(|_| add(&repo));
    let [
        merged,
        spare,
        held_cwd,
        held_fd,
        equivalent,
        merging,
        dirty,
        unique,
        nested,
        tmp_entry,
        record,
        unreadable,
        late,
        corrupt,
        owned,
    ] = &trees;
    for wt in &trees[..14] {
        orphan(wt);
    }
    // Never this repository's: another repository's removable scratch tree and
    // a plain linked worktree of this one.
    let foreign = add(&other);
    orphan(&foreign);
    let plain = iso.home.path().join("plain");
    iso.git(
        &repo,
        &["worktree", "add", "-q", "--detach", plain.to_str().unwrap()],
    );
    fs::create_dir_all(merged.join("target")).unwrap();
    fs::write(merged.join("target/build.o"), "ignored\n").unwrap();
    // Patch-equivalent to a squash landing, but the commit itself is unpublished.
    commit(equivalent, "c.txt", "worker");
    commit(&repo, "c.txt", "landed by squash");
    iso.git(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    iso.git(
        merging,
        &[
            "merge",
            "-q",
            "--no-ff",
            "--no-edit",
            "refs/remotes/origin/main",
        ],
    );
    // Age every timestamp the idle rule reads for `merged` past the default 7 days.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 86_400);
    let registry = fs::read_to_string(merged.join(".git")).unwrap();
    let registry = PathBuf::from(registry.trim().strip_prefix("gitdir: ").unwrap());
    for path in [
        merged.parent().unwrap().join(".oh-my-setting-tmp"),
        merged.clone(),
        registry.join("HEAD"),
        registry.join("index"),
        registry.join("logs/HEAD"),
    ] {
        fs::File::open(&path).unwrap().set_modified(old).unwrap();
    }
    fs::write(dirty.join("new.txt"), "untracked\n").unwrap();
    commit(unique, "b.txt", "unpublished");
    // A replace ref makes `unique` look like an ancestor of origin/main; only
    // physical ancestry proves publication.
    let sha = |dir: &Path, rev: &str| {
        let out = iso.command(dir).args(["rev-parse", rev]).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let (tip, head) = (sha(&repo, "refs/remotes/origin/main"), sha(unique, "HEAD"));
    iso.git(&repo, &["replace", "--graft", &tip, &head]);
    let inner = nested.join(".oms/tmp/peer-x/tree");
    fs::create_dir_all(inner.parent().unwrap()).unwrap();
    iso.git(
        &repo,
        &["worktree", "add", "-q", "--detach", inner.to_str().unwrap()],
    );
    fs::create_dir_all(tmp_entry.join(".oms/tmp/peer-y")).unwrap();
    fs::write(tmp_entry.join(".oms/tmp/peer-y/owner.json"), "{}\n").unwrap();
    fs::create_dir_all(record.join(".oms")).unwrap();
    fs::write(record.join(".oms/failures.jsonl"), "{}\n").unwrap();
    // `.oms/plan` as a file: the task record cannot be inspected.
    fs::create_dir_all(unreadable.join(".oms")).unwrap();
    fs::write(unreadable.join(".oms/plan"), "").unwrap();
    fs::write(corrupt.parent().unwrap().join(".oh-my-setting-tmp"), "x\n").unwrap();

    // A fake process table: holders by cwd and by a deleted open file, an
    // unreadable process of another account and a harmless one of this account.
    let uid = fs::metadata(&repo).unwrap().uid();
    let process = |table: &Path, pid: u32, uid: u32| {
        let dir = table.join(pid.to_string());
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("status"),
            format!("Name:\tx\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
        )
        .unwrap();
        dir
    };
    let table = iso.home.path().join("proc");
    symlink(held_cwd, process(&table, 100, uid).join("cwd")).unwrap();
    let fds = process(&table, 101, uid).join("fd");
    fs::create_dir(&fds).unwrap();
    symlink(
        format!("{}/a.txt (deleted)", held_fd.display()),
        fds.join("7"),
    )
    .unwrap();
    fs::write(process(&table, 102, uid + 1).join("fd"), "").unwrap();
    process(&table, 103, uid);
    let blind = iso.home.path().join("proc-blind");
    fs::write(process(&blind, 200, uid).join("fd"), "").unwrap();

    // The shim adds an `.oms/tmp` entry to `late` during its last Git proof
    // call and probes the registry lock from every `git worktree remove`.
    let shim = iso.home.path().join("shim");
    fs::create_dir_all(&shim).unwrap();
    let log = iso.home.path().join("lock.log");
    let common = repo.join(".git/worktrees");
    fs::write(
        shim.join("git"),
        format!(
            "#!/bin/sh\ncase \"$*\" in\n*' --is-ancestor '*) if [ \"$(pwd -P)\" = '{late}' ]; then '{mkdir}' -p '{late}/.oms/tmp' && : > '{late}/.oms/tmp/late'; fi ;;\n*'worktree remove'*) OMS_CT_TOOL=lock-probe OMS_CT_ARGS='{common}' '{exe}' --exact child_entry --nocapture --test-threads=1 >> '{log}' 2>&1 ;;\nesac\nexec '{git}' \"$@\"\n",
            late = late.display(),
            mkdir = which("mkdir").display(),
            common = common.display(),
            exe = iso.exe.display(),
            log = log.display(),
            git = which("git").display(),
        ),
    )
    .unwrap();
    fs::set_permissions(shim.join("git"), fs::Permissions::from_mode(0o700)).unwrap();
    strip_group_world_write(&shim);
    let path = format!("{}:{}", shim.display(), iso.bin.display());
    let untouched = [foreign.display().to_string(), plain.display().to_string()];
    let prune_in = |cwd: &Path, table: &Path, args: &[&str]| {
        let mut argv = vec!["prune"];
        argv.extend_from_slice(args);
        let (code, out, err) = iso.run_env(
            "scratch-worktree",
            cwd,
            &argv,
            &[
                ("OMS_CT_SERVICES", "1"),
                ("OMS_CT_PROC_ROOT", table.to_str().unwrap()),
                ("OMS_CT_PROC_SELF", "1"),
                ("PATH", &path),
            ],
        );
        assert_eq!(code, 0, "{err}");
        assert!(!untouched.iter().any(|p| out.contains(p.as_str())), "{out}");
        out
    };
    let prune = |args: &[&str]| prune_in(&repo, &table, args);
    let expect = |out: &str, path: &Path, action: &str, reason: &str| {
        let needle = format!("\"path\":\"{}\"", path.display());
        let row = out
            .lines()
            .find(|l| l.contains(&needle))
            .unwrap_or_else(|| panic!("{needle} missing: {out}"));
        assert!(
            row.contains(&format!("\"action\":\"{action}\"")) && row.contains(reason),
            "{row}"
        );
    };
    let summary = |out: &str, field: &str| {
        assert!(out.lines().last().unwrap().contains(field), "{out}");
    };
    let published = "HEAD is on refs/remotes/origin/main";
    let unpublished = "HEAD is not on any remote-tracking ref";
    let corrupt_dir = corrupt.parent().unwrap();
    let survivors = || {
        trees[4..].iter().all(|wt| wt.is_dir())
            && inner.is_dir()
            && foreign.is_dir()
            && plain.is_dir()
    };

    // Default threshold: only the aged tree qualifies, and a dry-run proof
    // neither deletes nor refreshes it; every tree of this repository has a line.
    for _ in 0..2 {
        let out = prune(&[]);
        expect(&out, merged, "would-remove", published);
        for wt in &trees[1..13] {
            expect(&out, wt, "keep", "active within the --older-than threshold");
        }
        expect(
            &out,
            corrupt_dir,
            "keep",
            "unprovable: not a scratch marker",
        );
        expect(&out, owned, "keep", "owner process");
        assert_eq!(out.lines().count(), 16, "{out}");
        assert!(trees.iter().all(|wt| wt.is_dir()) && survivors());
    }
    assert!(!late.join(".oms/tmp").exists());
    let out = prune(&["--older-than", "0", "--dry-run"]);
    for wt in [merged, spare] {
        expect(&out, wt, "would-remove", published);
    }
    expect(&out, held_cwd, "keep", "process 100 uses the tree (cwd)");
    expect(&out, held_fd, "keep", "process 101 uses the tree (fd 7)");
    for wt in [equivalent, merging, unique] {
        expect(&out, wt, "keep", unpublished);
    }
    expect(&out, dirty, "keep", "has uncommitted or untracked changes");
    expect(
        &out,
        nested,
        "keep",
        "contains a nested registered worktree",
    );
    for wt in [tmp_entry, late] {
        expect(&out, wt, "keep", "holds .oms/tmp entries");
    }
    expect(&out, record, "keep", "holds .oms/failures.jsonl");
    expect(&out, unreadable, "keep", "unprovable: ");
    expect(
        &out,
        corrupt_dir,
        "keep",
        "unprovable: not a scratch marker",
    );
    expect(&out, owned, "keep", "owner process");
    summary(&out, "\"removable\":2");
    assert!(late.join(".oms/tmp/late").is_file());
    // From a linked worktree the same trees are this repository's.
    let out = prune_in(&plain, &table, &["--older-than", "0"]);
    expect(&out, merged, "would-remove", published);
    // The live process table never names prune itself as a holder.
    let out = prune_in(&repo, Path::new("/proc"), &["--older-than", "0"]);
    let row = out
        .lines()
        .find(|l| l.contains(&merged.display().to_string()));
    assert!(row.is_some_and(|r| !r.contains("uses the tree")), "{out}");
    // An unreadable process of this account, or no process table, keeps everything.
    let out = prune_in(&repo, &blind, &["--older-than", "0"]);
    expect(
        &out,
        merged,
        "keep",
        "unprovable: process 200 cannot be inspected",
    );
    summary(&out, "\"removable\":0");
    let out = prune_in(
        &repo,
        &iso.home.path().join("no-proc"),
        &["--older-than", "0"],
    );
    expect(&out, spare, "keep", "unprovable: cannot scan processes");
    summary(&out, "\"removable\":0");
    // A readable table that never shows prune itself is not this namespace's procfs.
    let unseen = iso.home.path().join("proc-unseen");
    process(&unseen, 103, uid);
    let (code, out, err) = iso.run_env(
        "scratch-worktree",
        &repo,
        &["prune", "--older-than", "0"],
        &[
            ("OMS_CT_SERVICES", "1"),
            ("OMS_CT_PROC_ROOT", unseen.to_str().unwrap()),
            ("PATH", &path),
        ],
    );
    assert_eq!(code, 0, "{err}");
    expect(
        &out,
        spare,
        "keep",
        "unprovable: the process table does not show prune",
    );
    summary(&out, "\"removable\":0");
    assert!(trees.iter().all(|wt| wt.is_dir()) && survivors());
    assert!(!log.exists());

    // A default --apply removes the aged tree, ignored build output included,
    // while holding the worktree-registry lock.
    let out = prune(&["--apply"]);
    expect(&out, merged, "removed", published);
    assert!(!merged.exists() && !merged.parent().unwrap().exists());
    let probes = fs::read_to_string(&log).unwrap();
    assert!(
        probes.contains("CT_OUT=busy") && !probes.contains("CT_OUT=free"),
        "{probes}"
    );
    // Holders gone: --max bounds one apply pass, the rest is deferred, then removed later.
    for pid in ["100", "101"] {
        fs::remove_dir_all(table.join(pid)).unwrap();
    }
    // An ignored nested `.git`, unregistered here, would be deleted with the tree.
    let embedded = held_fd.join("target/dep/.git");
    fs::create_dir_all(&embedded).unwrap();
    let out = prune(&["--older-than", "0"]);
    expect(
        &out,
        held_fd,
        "keep",
        "contains a nested .git at target/dep/.git",
    );
    fs::remove_dir(&embedded).unwrap();
    let out = prune(&["--older-than", "0", "--apply", "--max", "1"]);
    assert_eq!(out.matches("\"action\":\"removed\"").count(), 1, "{out}");
    assert!(out.contains("\"action\":\"defer\""), "{out}");
    let out = prune(&["--older-than", "0", "--apply"]);
    assert_eq!(out.matches("\"action\":\"removed\"").count(), 2, "{out}");
    for wt in [spare, held_cwd, held_fd] {
        assert!(!wt.exists() && !wt.parent().unwrap().exists());
    }
    assert!(survivors() && dirty.join("new.txt").is_file());
    let probes = fs::read_to_string(&log).unwrap();
    assert_eq!(probes.matches("CT_OUT=busy").count(), 4, "{probes}");

    for (args, message) in [
        (&["prune", "--apply", "--dry-run"][..], "mutually exclusive"),
        (&["list", "--max", "1"][..], "--max applies to prune"),
        (
            &["prune", "--older-than", "soon"][..],
            "--older-than must be",
        ),
    ] {
        let (code, _, err) = iso.run("scratch-worktree", &repo, args);
        assert_eq!(code, 2, "{args:?}");
        assert!(err.contains(message), "{err}");
    }
}

#[test]
fn group_writable_git_dir_requires_account_proof() {
    let iso = Isolated::new();
    let repo = iso.repo("proof");
    fs::write(repo.join("e.patch"), "").unwrap();
    strip_group_world_write(&repo);
    // explicit mode, independent of the ambient umask
    fs::set_permissions(repo.join(".git"), fs::Permissions::from_mode(0o775)).unwrap();
    for (tool, args) in [
        ("land", vec![]),
        ("checkpoint", vec!["create"]),
        ("draft-pr", vec!["prepare"]),
        ("patch-admit", vec!["--patch", "e.patch"]),
    ] {
        assert_refused(&iso.run(tool, &repo, &args), NO_PROOF);
    }
    fs::set_permissions(&repo, fs::Permissions::from_mode(0o775)).unwrap();
    assert_refused(
        &iso.run_with_services(
            "checkpoint",
            &repo,
            &["create"],
            &[("OMS_CT_SHARED_GROUP", "1")],
        ),
        "unsafe",
    );
    let proven = iso.run_with_services("checkpoint", &repo, &["create"], &[]);
    assert_eq!(proven.0, 0, "{proven:?}");
    fs::set_permissions(&repo, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(repo.join(".git"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(iso.run("checkpoint", &repo, &["create"]).0, 0);
}

#[test]
fn ci_status_fails_closed_without_gh() {
    let iso = Isolated::new();
    let repo = iso.repo("ci");
    for args in [vec!["status"], vec!["history"], vec![]] {
        let (code, out, err) = iso.run("ci-status", &repo, &args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(out.is_empty());
        assert!(err.contains("launch failed"), "{err}");
    }
    fs::create_dir(repo.join(".oms")).unwrap();
    let gh = iso.bin.join("gh");
    fs::write(
        &gh,
        format!(
            "#!{}\n{}",
            which("bash").display(),
            r#"if [[ -n "$OMS_CT_INTERRUPT_AT" ]]; then
    printf x > "$OMS_CT_INTERRUPT_AT"
    while :; do :; done
fi
[[ "$OMS_CT_PROBE_CODE" != 0 ]] || echo '[]'
exit "$OMS_CT_PROBE_CODE"
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
    for action in ["status", "record", "tick"] {
        for code in ["2", "130"] {
            let result = iso.run_env(
                "ci-status",
                &repo,
                &[action],
                &[("OMS_CT_PROBE_CODE", code), ("OMS_CI_TICK_INTERVAL", "0")],
            );
            let expected = if code == "130" {
                130
            } else if action == "tick" {
                0
            } else {
                2
            };
            assert_eq!(result.0, expected, "{action}/{code}: {result:?}");
            assert!(result.1.is_empty(), "{result:?}");
            assert!(!repo.join(".oms/ci.jsonl").exists());
        }
    }
    let marker = iso.home.path().join("interrupt-ci-tick");
    let result = iso.run_env(
        "ci-status",
        &repo,
        &["tick"],
        &[
            ("OMS_CT_PROBE_CODE", "0"),
            ("OMS_CT_INTERRUPT_AT", marker.to_str().unwrap()),
            ("OMS_CI_TICK_INTERVAL", "0"),
        ],
    );
    assert_eq!(result.0, 130, "{result:?}");
    assert!(!repo.join(".oms/ci.jsonl").exists());
    // Optional branch, head and upstream facts fall back on ordinary Git
    // failure, but a Git exit 130 stops tick even when CI lists no runs. Only
    // the first matching call fails, so each lookup site is isolated.
    let git = iso.bin.join("git");
    fs::remove_file(&git).unwrap();
    fs::write(
        &git,
        format!(
            "#!{}\n{}\nexec '{}' \"$@\"\n",
            which("bash").display(),
            r#"if [[ " $* " == *" $OMS_CT_GIT_FAIL "* && ! -e "$OMS_CT_GIT_ONCE" ]]; then
    : > "$OMS_CT_GIT_ONCE"
    exit "$OMS_CT_GIT_CODE"
fi"#,
            which("git").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
    let once = iso.home.path().join("git-failed-once");
    for (lookup, branch) in [
        ("rev-parse --abbrev-ref HEAD", None),
        ("rev-parse --verify --quiet", None),
        ("rev-list --count @{upstream}..HEAD", None),
        ("rev-parse --abbrev-ref HEAD", Some("main")),
    ] {
        for code in ["1", "130"] {
            let args: Vec<&str> = ["tick"].into_iter().chain(branch).collect();
            let result = iso.run_env(
                "ci-status",
                &repo,
                &args,
                &[
                    ("OMS_CT_PROBE_CODE", "0"),
                    ("OMS_CT_GIT_FAIL", lookup),
                    ("OMS_CT_GIT_CODE", code),
                    ("OMS_CT_GIT_ONCE", once.to_str().unwrap()),
                    ("OMS_CI_TICK_INTERVAL", "0"),
                ],
            );
            fs::remove_file(&once).expect("the selected Git lookup ran");
            let expected = if code == "130" { 130 } else { 0 };
            assert_eq!(result.0, expected, "{lookup}/{branch:?}/{code}: {result:?}");
            assert!(result.1.is_empty(), "{result:?}");
            assert!(!repo.join(".oms/ci.jsonl").exists());
        }
    }
}

#[test]
fn exact_ci_observation_binds_repo_head_run_attempt_and_rechecks_after_gets() {
    let f = FeedbackFixture::new();
    let head = String::from_utf8(
        command_output(f.isolated.command(&f.repo).args(["rev-parse", "HEAD"]))
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    fs::write(&f.gh,r#"#!/bin/bash
[[ "$1 $2 $3" == 'api --method GET' ]] || exit 93
n=0
if [[ -f "$OMS_CT_CALLS" ]]; then read -r n < "$OMS_CT_CALLS"; fi
n=$((n+1)); printf '%s\n' "$n" > "$OMS_CT_CALLS"
if [[ "$OMS_CT_MODE" == interrupt ]]; then exit 130; fi
case "${@: -1}" in
'repos/example/project/actions/runs/9/attempts/1/jobs?per_page=100') printf '%s\n' "$OMS_CT_JOBS";;
'repos/example/project/actions/runs/9')
  if [[ "$n" == 3 && "$OMS_CT_MODE" == moved ]]; then git commit --allow-empty -qm changed || exit 91; fi
  if [[ "$n" == 3 && "$OMS_CT_MODE" == rerun ]]; then printf '%s\n' "$OMS_CT_RERUN"; else printf '%s\n' "$OMS_CT_RUN"; fi;;
*) exit 94;;
esac
"#).unwrap();
    let identity = obj([
        ("repository", "example/project".into()),
        ("head_sha", head.clone().into()),
        ("workflow_id", 7usize.into()),
        ("run_id", 9usize.into()),
        ("run_attempt", 1usize.into()),
    ]);
    let run = obj([
        ("id", 9usize.into()),
        ("workflow_id", 7usize.into()),
        ("run_attempt", 1usize.into()),
        ("head_sha", head.clone().into()),
        ("repository", obj([("full_name", "EXAMPLE/Project".into())])),
        ("status", "completed".into()),
        ("conclusion", "success".into()),
        ("updated_at", "2026-11-23T10:00:00Z".into()),
    ]);
    let job = obj([
        ("id", 11usize.into()),
        ("run_id", 9usize.into()),
        ("run_attempt", 1usize.into()),
        ("head_sha", head.into()),
        (
            "run_url",
            "https://api.github.com/repos/example/project/actions/runs/9".into(),
        ),
        ("name", "rust".into()),
        ("status", "completed".into()),
        ("conclusion", "success".into()),
        ("steps", V::Arr(vec!["not retained".into()])),
    ]);
    let calls = f.isolated.home.path().join("exact-ci-calls");
    let query = |run: &V, job: &V, mode: &str| {
        let _ = fs::remove_file(&calls);
        let encode = |v: &V| String::from_utf8(v.json(false).unwrap()).unwrap();
        let mut rerun = run.clone();
        rerun.set("run_attempt", 2usize);
        f.isolated.run_env(
            "exact-ci-observation",
            &f.repo,
            &[&encode(&identity)],
            &[
                ("OMS_GH_BIN", f.gh.to_str().unwrap()),
                ("OMS_CT_CALLS", calls.to_str().unwrap()),
                ("OMS_CT_MODE", mode),
                ("OMS_CT_RUN", &encode(run)),
                ("OMS_CT_RERUN", &encode(&rerun)),
                (
                    "OMS_CT_JOBS",
                    &encode(&obj([
                        ("total_count", 1usize.into()),
                        ("jobs", V::Arr(vec![job.clone()])),
                    ])),
                ),
            ],
        )
    };
    let ok = query(&run, &job, "");
    assert_eq!(ok.0, 0, "{ok:?}");
    let ledger = f.repo.join(".oms/ci.jsonl");
    let first = fs::read(&ledger).unwrap();
    assert!(!String::from_utf8_lossy(&first).contains("not retained"));
    assert_eq!(query(&run, &job, "").0, 0);
    assert_eq!(
        fs::read(&ledger).unwrap(),
        first,
        "repeated observation does not grow source stream"
    );
    for field in ["run_id", "run_attempt", "head_sha", "run_url"] {
        let mut wrong = job.clone();
        wrong.set(
            field,
            match field {
                "head_sha" => "b".repeat(40).into(),
                "run_url" => "https://api.github.com/repos/foreign/project/actions/runs/9".into(),
                _ => V::from(99usize),
            },
        );
        assert_eq!(query(&run, &wrong, "").0, 2, "{field}");
        assert_eq!(fs::read(&ledger).unwrap(), first);
    }
    let mut foreign = run.clone();
    foreign.set("repository", obj([("full_name", "foreign/project".into())]));
    assert_eq!(query(&foreign, &job, "").0, 2);
    assert_eq!(
        query(&run, &job, "rerun").0,
        2,
        "a rerun during observation is not the old successful attempt"
    );
    assert_eq!(query(&run, &job, "interrupt").0, 130);
    assert_eq!(
        query(&run, &job, "moved").0,
        2,
        "local HEAD is rechecked after network observations"
    );
    assert_eq!(
        fs::read(&ledger).unwrap(),
        first,
        "refused observations do not mutate retained evidence"
    );
}

#[test]
fn ci_attention_observes_maintenance_without_certifying_head_or_writing_state() {
    let fixture = FeedbackFixture::new();
    fs::write(&fixture.gh, r#"#!/bin/bash
[[ "$1 $2 $3" == 'api --method GET' ]] || exit 93
case "$OMS_CT_INTERRUPT:${@: -1}" in
  'default:repos/example/project'|'schedule:repos/example/project/actions/runs?event=schedule&branch=main&per_page=20'|'manual:repos/example/project/actions/runs?event=workflow_dispatch&branch=main&per_page=20') exit 130;;
esac
case "${@: -1}" in
  'repos/example/project') printf '%s\n' '{"default_branch":"main"}';;
  'repos/example/project/actions/runs?event=schedule&branch=main&per_page=20'|'repos/example/project/actions/runs?event=schedule&branch=release%2Fnightly&per_page=20') printf '%s\n' "$OMS_CT_SCHEDULE";;
  'repos/example/project/actions/runs?event=workflow_dispatch&branch=main&per_page=20'|'repos/example/project/actions/runs?event=workflow_dispatch&branch=release%2Fnightly&per_page=20')
    [[ "$OMS_CT_MANUAL" != null ]] || { printf 'private transport detail' >&2; exit 2; }
    printf '%s\n' "$OMS_CT_MANUAL";;
  *) exit 94;;
esac
"#).unwrap();
    let row = |event: &str,
               id: usize,
               workflow: usize,
               number: usize,
               attempt: usize,
               status: &str,
               conclusion: &str| {
        obj([
            ("id", id.into()),
            ("workflow_id", workflow.into()),
            ("run_number", number.into()),
            ("run_attempt", attempt.into()),
            ("event", event.into()),
            ("head_branch", "main".into()),
            ("head_sha", "a".repeat(40).into()),
            ("updated_at", "2026-11-23T03:23:00Z".into()),
            ("status", status.into()),
            ("conclusion", conclusion.into()),
            (
                "html_url",
                format!("https://github.com/example/project/actions/runs/{id}").into(),
            ),
        ])
    };
    let envelope = |rows: Vec<V>, total: usize| {
        obj([
            ("total_count", total.into()),
            ("workflow_runs", V::Arr(rows)),
        ])
    };
    let query = |schedule: &V, manual: &V, args: &[&str]| {
        let encode = |v: &V| String::from_utf8(v.json(false).unwrap()).unwrap();
        fixture.isolated.run_env(
            "ci-status",
            &fixture.repo,
            args,
            &[
                ("OMS_GH_BIN", fixture.gh.to_str().unwrap()),
                ("OMS_CT_SCHEDULE", &encode(schedule)),
                ("OMS_CT_MANUAL", &encode(manual)),
            ],
        )
    };
    let failed = row("schedule", 71, 7, 1, 1, "completed", "failure");
    let passed = row("schedule", 72, 7, 2, 1, "completed", "success");
    let manual = envelope(
        vec![row(
            "workflow_dispatch",
            81,
            8,
            1,
            1,
            "completed",
            "failure",
        )],
        1,
    );
    // Select by run order, not input ordering or the local checkout's unrelated SHA.
    let schedule = envelope(vec![failed.clone(), passed.clone()], 2);
    let output = query(&schedule, &manual, &["attention", "--json"]);
    assert_eq!(output.0, 1, "{output:?}");
    let report = V::parse(output.1.as_bytes()).unwrap();
    assert_eq!(report.get("kind").text(), Some("oms-ci-attention"));
    assert_eq!(report.get("branch").text(), Some("main"));
    assert_eq!(report.get("observations").array().len(), 2);
    assert_eq!(
        report.get("observations").array()[0].get("state").text(),
        Some("clear")
    );
    assert_eq!(
        report.get("observations").array()[1].get("state").text(),
        Some("failed")
    );
    let output = query(&schedule, &manual, &["attention", "main"]);
    assert!(
        output
            .1
            .contains("workflow_dispatch workflow 8 failed failure"),
        "{output:?}"
    );
    assert!(!output.1.contains("actions/runs/71"));
    assert!(output.1.contains("updated 2026-11-23T03:23:00Z"));

    let mut selected = passed.clone();
    selected.set("head_branch", "release/nightly");
    let mut selected_manual = row("workflow_dispatch", 81, 8, 1, 1, "completed", "success");
    selected_manual.set("head_branch", "release/nightly");
    let output = query(
        &envelope(vec![selected], 1),
        &envelope(vec![selected_manual], 1),
        &["attention", "release/nightly", "--json"],
    );
    assert_eq!(output.0, 0, "percent-encoded branch: {output:?}");
    assert_eq!(
        V::parse(output.1.as_bytes()).unwrap().get("branch").text(),
        Some("release/nightly")
    );

    let another_workflow = envelope(
        vec![
            passed.clone(),
            row("schedule", 91, 9, 1, 1, "completed", "failure"),
        ],
        2,
    );
    let output = query(&another_workflow, &manual, &["attention"]);
    assert_eq!(output.0, 1, "{output:?}");
    assert!(
        output.1.contains("schedule workflow 9 failed failure"),
        "{output:?}"
    );

    // A successful later attempt resolves the observation; queued work never counts as green.
    let retry = envelope(
        vec![failed, row("schedule", 71, 7, 1, 2, "completed", "success")],
        2,
    );
    let green = envelope(
        vec![row(
            "workflow_dispatch",
            81,
            8,
            1,
            2,
            "completed",
            "success",
        )],
        1,
    );
    assert_eq!(query(&retry, &green, &["attention"]).0, 0);
    let pending = envelope(
        vec![passed.clone(), row("schedule", 73, 7, 3, 1, "queued", "")],
        2,
    );
    let output = query(&pending, &green, &["attention"]);
    assert_eq!(output.0, 2, "{output:?}");
    assert!(output.1.contains("pending queued"), "{output:?}");

    for bad in [
        V::Null,
        envelope(vec![], 0),
        obj([("workflow_runs", V::Arr(vec![]))]),
        envelope(
            vec![row("schedule", 72, 7, 2, 1, "completed", "skipped")],
            1,
        ),
    ] {
        let output = query(&bad, &green, &["attention"]);
        assert_eq!(output.0, 2, "{output:?}");
        assert!(output.1.contains("unknown"), "{output:?}");
    }
    let output = query(&schedule, &V::Null, &["attention"]);
    assert_eq!(output.0, 2, "{output:?}");
    assert!(!format!("{}{}", output.1, output.2).contains("private transport detail"));
    for (key, value) in [
        ("event", "push"),
        ("head_branch", "other"),
        ("head_sha", "short"),
        ("html_url", "https://example.invalid/foreign"),
        (
            "html_url",
            "https://github.com/example/project/actions/runs/73",
        ),
        (
            "html_url",
            "https://github.com/example/project/Actions/runs/72",
        ),
        ("updated_at", "not-a-date"),
    ] {
        let mut foreign = passed.clone();
        foreign.set(key, value);
        let output = query(&envelope(vec![foreign], 1), &green, &["attention"]);
        assert_eq!(output.0, 2, "{key}: {output:?}");
        assert!(output.1.contains("unknown"));
    }
    let bounded = envelope(vec![passed], 100);
    let output = query(&bounded, &green, &["attention"]);
    assert_eq!(output.0, 0, "{output:?}");
    assert!(output.1.contains("bounded window"), "{output:?}");
    assert_eq!(
        query(&bounded, &green, &["attention", "--limit", "101"]).0,
        2
    );
    for phase in ["default", "schedule", "manual"] {
        let output = fixture.isolated.run_env(
            "ci-status",
            &fixture.repo,
            &["attention", "--json"],
            &[
                ("OMS_GH_BIN", fixture.gh.to_str().unwrap()),
                ("OMS_CT_INTERRUPT", phase),
                (
                    "OMS_CT_SCHEDULE",
                    &String::from_utf8(bounded.json(false).unwrap()).unwrap(),
                ),
                (
                    "OMS_CT_MANUAL",
                    &String::from_utf8(green.json(false).unwrap()).unwrap(),
                ),
            ],
        );
        assert_eq!(output.0, 130, "interrupted {phase}: {output:?}");
        assert!(
            output.1.is_empty(),
            "interruption must not publish an observation"
        );
    }
    fixture.isolated.git(
        &fixture.repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/EXAMPLE/Project.git",
        ],
    );
    let script = fs::read_to_string(&fixture.gh)
        .unwrap()
        .replace("repos/example/project", "repos/EXAMPLE/Project");
    fs::write(&fixture.gh, script).unwrap();
    let output = query(&bounded, &green, &["attention", "--json"]);
    assert_eq!(output.0, 0, "GitHub repository casing: {output:?}");
    assert!(
        !fixture.repo.join(".oms").exists(),
        "read-only attention created state"
    );
    assert!(
        !fixture.repo.join(".gitignore").exists(),
        "read-only attention changed ignores"
    );
}

struct FeedbackFixture {
    isolated: Isolated,
    repo: PathBuf,
    gh: PathBuf,
    head: String,
}
impl FeedbackFixture {
    fn new() -> Self {
        let isolated = Isolated::new();
        let repo = isolated.repo("feedback");
        isolated.git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/project.git",
            ],
        );
        let head = String::from_utf8(
            command_output(isolated.command(&repo).args(["rev-parse", "HEAD"]))
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_owned();
        let gh = isolated.bin.join("gh");
        fs::write(
            &gh,
            r#"#!/bin/bash
case "$1 $2" in
  'run list') printf '%s\n' "$OMS_CT_FEEDBACK_RUNS";;
  'pr list')
    [[ "$OMS_CT_FEEDBACK_PULLS" != null ]] || { printf '%s\n' 'private feedback transport detail' >&2; exit 2; }
    printf '%s\n' "$OMS_CT_FEEDBACK_PULLS";;
  'api --hostname')
    [[ "${@: -1}" == *'/comments?sort=updated&direction=desc&per_page=50' ]] || exit 2
    [[ "$OMS_CT_FEEDBACK_COMMENTS" != null ]] || { printf '%s\n' 'private feedback transport detail' >&2; exit 2; }
    printf '%s\n' "$OMS_CT_FEEDBACK_COMMENTS";;
  'api --method')
    case "${@: -1}" in
      'repos/example/project/pulls/19') printf '{"head":{"sha":"%s"}}\n' "$OMS_CT_FEEDBACK_HEAD";;
      'repos/example/project/pulls/19/comments?sort=updated&direction=desc&per_page=100') printf '%s\n' "$OMS_CT_FEEDBACK_COMMENTS";;
      *) exit 2;;
    esac;;
  *) exit 2;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            isolated,
            repo,
            gh,
            head,
        }
    }
    fn run(&self, action: &str, attempt: usize, head: &str, comments: &V, conclusion: &str) {
        let result = self.observe(action, attempt, head, comments, conclusion, "CI");
        assert!(result.0 <= 1 && result.2.is_empty(), "{result:?}");
    }
    fn runs(&self, attempt: usize, conclusion: &str, workflow: &str) -> V {
        V::Arr(vec![obj([
            ("databaseId", 73usize.into()),
            ("attempt", attempt.into()),
            ("headSha", self.head.clone().into()),
            ("status", "completed".into()),
            ("conclusion", conclusion.into()),
            ("workflowName", workflow.into()),
        ])])
    }
    fn observe(
        &self,
        action: &str,
        attempt: usize,
        head: &str,
        comments: &V,
        conclusion: &str,
        workflow: &str,
    ) -> (i32, String, String) {
        let runs = self.runs(attempt, conclusion, workflow);
        let pulls = V::Arr(vec![obj([
            ("number", 19usize.into()),
            ("headRefOid", head.into()),
        ])]);
        self.poll(action, &runs, &pulls, comments)
    }
    fn poll(&self, action: &str, runs: &V, pulls: &V, comments: &V) -> (i32, String, String) {
        let encode = |v: &V| String::from_utf8(v.json(false).unwrap()).unwrap();
        self.isolated.run_env(
            "ci-status",
            &self.repo,
            &[action],
            &[
                ("OMS_GH_BIN", self.gh.to_str().unwrap()),
                ("OMS_CI_TICK_INTERVAL", "0"),
                ("OMS_CT_FEEDBACK_RUNS", &encode(runs)),
                ("OMS_CT_FEEDBACK_PULLS", &encode(pulls)),
                ("OMS_CT_FEEDBACK_COMMENTS", &encode(comments)),
            ],
        )
    }
    fn comments(&self, body: &str, updated: &str) -> V {
        V::Arr(vec![obj([
            ("id", 42usize.into()),
            ("commit_id", self.head.clone().into()),
            ("updated_at", updated.into()),
            ("body", body.into()),
            ("path", "src/lib.rs".into()),
            ("line", 5usize.into()),
            ("user", obj([("login", "reviewer".into())])),
        ])])
    }
    fn candidate(&self, event: &str, payloads: &[(&str, V)]) -> (i32, String, String) {
        fs::write(&self.gh, r#"#!/bin/bash
case "${@: -1}" in
  'repos/example/project/pulls/19') printf '%s\n' "$OMS_CT_PULL";;
  'repos/example/project/pulls/comments/42') printf '%s\n' "$OMS_CT_COMMENT";;
  'repos/example/project/actions/runs/73') printf '%s\n' "$OMS_CT_RUN";;
  'repos/example/project/actions/runs/73/attempts/1/jobs?per_page=100') printf '%s\n' "$OMS_CT_JOBS";;
  'repos/example/project/actions/workflows/7/runs?'*) printf '%s\n' "$OMS_CT_BASE_RUNS";;
  'repos/example/project/actions/runs/74/attempts/1/jobs?per_page=100') printf '%s\n' "$OMS_CT_BASE_JOBS";;
  *) exit 2;;
esac
"#).unwrap();
        let mut env = payloads
            .iter()
            .map(|(name, row)| {
                (
                    (*name).to_owned(),
                    String::from_utf8(row.json(false).unwrap()).unwrap(),
                )
            })
            .collect::<Vec<_>>();
        env.push(("OMS_GH_BIN".into(), self.gh.to_str().unwrap().into()));
        self.isolated.run_env(
            "feedback-candidate",
            &self.repo,
            &[event, &self.head],
            &env.iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
                .collect::<Vec<_>>(),
        )
    }
    fn draft_comments(&self, comments: &V, json: bool) -> (i32, String, String) {
        let path = self.repo.join(".oms/publish/feedback.json");
        if !path.exists() {
            let tree = String::from_utf8(
                command_output(
                    self.isolated
                        .command(&self.repo)
                        .args(["rev-parse", "HEAD^{tree}"]),
                )
                .unwrap()
                .stdout,
            )
            .unwrap();
            let mut intent = obj([
                ("schema", 1usize.into()),
                ("kind", "draft-pr-intent".into()),
                ("phase", "complete".into()),
                ("created_at", "2026-01-01T00:00:00Z".into()),
                ("updated_at", "2026-01-01T00:00:00Z".into()),
                (
                    "repo_id",
                    oms_reference::digest(self.repo.as_os_str().as_encoded_bytes()).into(),
                ),
                ("head_sha", self.head.clone().into()),
                ("tree_sha", tree.trim().into()),
                ("base_sha", self.head.clone().into()),
                ("branch", "main".into()),
                ("base", "main".into()),
                ("remote", "origin".into()),
                ("repo_slug", "example/project".into()),
                ("fetch_url", "https://github.com/example/project.git".into()),
                ("push_url", "https://github.com/example/project.git".into()),
                ("viewer_login", "reviewer".into()),
                ("spec_sha256", "".into()),
                ("draft", true.into()),
                ("create_only", true.into()),
                ("merge", false.into()),
                ("release", false.into()),
                (
                    "pr_url",
                    "https://github.com/example/project/pull/19".into(),
                ),
                ("pr_number", 19usize.into()),
                ("push_attempted", true.into()),
            ]);
            for key in ["verify", "title", "body"] {
                intent.set(key, "fixture");
                intent.set(&format!("{key}_sha256"), oms_reference::digest(b"fixture"));
            }
            oms_command_landing::review::validate_intent(&intent, &self.repo).unwrap();
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, intent.json(false).unwrap()).unwrap();
            strip_group_world_write(path.parent().unwrap());
        }
        let mut args = vec!["comments", "--intent", path.to_str().unwrap()];
        if json {
            args.push("--json");
        }
        self.isolated.run_with_services(
            "draft-pr",
            &self.repo,
            &args,
            &[
                ("OMS_GH_BIN", self.gh.to_str().unwrap()),
                ("OMS_CT_FEEDBACK_HEAD", &self.head),
                (
                    "OMS_CT_FEEDBACK_COMMENTS",
                    &String::from_utf8(comments.json(false).unwrap()).unwrap(),
                ),
            ],
        )
    }
}

#[test]
fn bound_draft_recovers_prepare_push_and_create_exactly_once() {
    use oms_command_landing::review::immutable_digest;

    let iso = Isolated::new();
    let repo = iso.repo("draft-repo");
    let home = iso.home.path();
    let git_text = |args: &[&str]| {
        let result = command_output(iso.command(&repo).args(args)).unwrap();
        assert!(result.status.success(), "{args:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    fs::write(repo.join(".git/info/exclude"), ".oms/\n").unwrap();
    fs::write(repo.join("PROJECT.md"), "# Project\n").unwrap();
    iso.git(&repo, &["add", "PROJECT.md"]);
    iso.git(&repo, &["commit", "-qm", "spec"]);
    let base = git_text(&["rev-parse", "HEAD"]);
    iso.git(&repo, &["switch", "-qc", "oms/autopilot-draft"]);
    iso.git(&repo, &["commit", "--allow-empty", "-qm", "candidate"]);
    let head = git_text(&["rev-parse", "HEAD"]);
    let tree = git_text(&["rev-parse", "HEAD^{tree}"]);
    let remote = "https://github.com/example/project.git";
    iso.git(&repo, &["remote", "add", "origin", remote]);
    fs::write(home.join("base-tip"), &base).unwrap();

    let git = iso.bin.join("git");
    fs::remove_file(&git).unwrap();
    fs::write(
        &git,
        format!(
            "#!/bin/bash\n{}\nexec '{}' \"$@\"\n",
            r#"case " $* " in
  *' ls-remote '*)
    [[ " $* " == *' https://github.com/example/project.git '* ]] || exit 51
    ref="${@: -1}"
    if [[ "$ref" == refs/heads/main ]]; then
      printf '%s\t%s\n' "$(< "$HOME/base-tip")" "$ref"
    elif [[ -f "$HOME/push" ]]; then
      [[ "$OMS_CT_DRAFT_FAULT" != after-push ]] || exit 52
      printf '%s\t%s\n' "$(< "$HOME/push")" "$ref"
    fi
    exit 0;;
  *' push '*)
    printf 'push\n' >> "$HOME/push-calls"
    [[ ! -e "$HOME/push" && " $* " == *' --force-with-lease=refs/heads/oms/autopilot-draft: '* ]] || exit 53
    ref="${@: -1}"; printf '%s' "${ref%%:*}" > "$HOME/push"; exit 0;;
esac"#,
            which("git").display(),
        ),
    ).unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
    let gh = home.join("draft-gh");
    fs::write(
        &gh,
        r#"#!/bin/bash
case "$1 $2" in
  'repo view') printf '%s\n' '{"nameWithOwner":"example/project","viewerPermission":"WRITE"}';;
  'api --method') [[ "${@: -1}" == user ]] || exit 54; printf '%s\n' '{"login":"fixture"}';;
  'pr list')
    if [[ "$OMS_CT_DRAFT_FAULT" == unarmed-pr || ( -f "$HOME/pr-created" && "$OMS_CT_DRAFT_FAULT" != hidden-pr ) ]]; then
      printf '%s\n' "$(< "$HOME/pr-response")"
    else
      printf '[]\n'
    fi;;
  'pr create')
    printf 'create\n' >> "$HOME/pr-create-calls"
    [[ ! -e "$HOME/pr-created" && " $* " == *' --draft '* ]] || exit 55
    printf '1\n' > "$HOME/pr-created"
    exit 56;;
  *) printf '%s\n' "$1 $2" >> "$HOME/unexpected-effect"; exit 57;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();

    let verify = "printf 'verified\\n' >> .oms/verify-count";
    let sha = |s: &str| oms_reference::digest(s.as_bytes());
    let request = obj([
        ("schema", 1usize.into()),
        ("repo", repo.to_str().unwrap().into()),
        ("state", repo.to_str().unwrap().into()),
        ("owner_id", format!("owner_{}", "a".repeat(32)).into()),
        ("proposal_sha256", sha("proposal").into()),
        ("contract_sha256", sha("contract").into()),
        ("spec_sha256", oms_reference::digest(b"# Project\n").into()),
        ("branch", "oms/autopilot-draft".into()),
        ("base", "main".into()),
        ("base_sha", base.clone().into()),
        ("head_sha", head.clone().into()),
        ("tree_sha", tree.clone().into()),
        ("remote", "origin".into()),
        (
            "destination",
            obj([
                ("repo_slug", "example/project".into()),
                ("fetch_url", remote.into()),
                ("push_url", remote.into()),
                ("viewer_login", "fixture".into()),
            ]),
        ),
        ("plan_sha256", sha("plan").into()),
        ("verify_sha256", sha(verify).into()),
        ("acceptance", obj([("sha256", sha("acceptance").into())])),
        ("review", V::Null),
    ]);
    let request_path = home.join("publication-request");
    let run = |action: &str, request: &V, fault: &str, intent: Option<&str>| {
        fs::write(&request_path, request.json(false).unwrap()).unwrap();
        let args: Vec<_> = [action, request_path.to_str().unwrap(), verify]
            .into_iter()
            .chain(intent)
            .collect();
        iso.run_env(
            "autopilot-publication-fixture",
            &repo,
            &args,
            &[
                ("OMS_GH_BIN", gh.to_str().unwrap()),
                ("OMS_CT_DRAFT_FAULT", fault),
            ],
        )
    };

    assert_eq!(
        run("observe", &request, "", None),
        (0, "NotStarted".into(), String::new())
    );
    assert_eq!(run("prepare", &request, "stopped", None).0, 130);
    assert_eq!(run("observe", &request, "", None).1, "NotStarted");
    let prepared = run("prepare", &request, "", None);
    assert_eq!(prepared.0, 0, "{prepared:?}");
    let intent_path = fs::read_dir(repo.join(".oms/publish"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let load_intent = || V::parse(&fs::read(&intent_path).unwrap()).unwrap();
    let intent = load_intent();
    let intent_sha = immutable_digest(&intent).unwrap();
    // The producer has persisted its intent, but the owner has not yet saved
    // its digest. Observation must recover the same intent without verification.
    let verifies_after_prepare = fs::read(repo.join(".oms/verify-count")).unwrap();
    assert_eq!(run("observe", &request, "", None), prepared);
    assert_eq!(load_intent(), intent);
    assert_eq!(
        fs::read(repo.join(".oms/verify-count")).unwrap(),
        verifies_after_prepare
    );
    assert!(!home.join("push-calls").exists());
    assert!(!home.join("pr-create-calls").exists());
    assert_eq!(run("prepare", &request, "", None), prepared);
    assert_eq!(
        fs::read_to_string(repo.join(".oms/verify-count"))
            .unwrap()
            .lines()
            .count(),
        2
    );

    for (field, tampered) in [
        ("owner_id", format!("owner_{}", "b".repeat(32))),
        ("proposal_sha256", sha("wrong proposal")),
        ("spec_sha256", sha("wrong spec")),
        ("head_sha", base.clone()),
        ("tree_sha", "a".repeat(40)),
        ("base_sha", head.clone()),
        ("remote", "wrong-remote".into()),
        ("branch", "oms/other".into()),
        ("verify_sha256", sha("different check")),
    ] {
        let mut wrong = request.clone();
        wrong.set(field, tampered);
        assert_ne!(
            run("observe", &wrong, "", Some(&intent_sha)).0,
            0,
            "{field}"
        );
    }
    let mut wrong = request.clone();
    let mut destination = wrong.get("destination").clone();
    destination.set("push_url", "git@github.com:elsewhere/project");
    wrong.set("destination", destination);
    assert_ne!(run("observe", &wrong, "", Some(&intent_sha)).0, 0);
    assert_ne!(run("publish", &request, "", None).0, 0);
    assert_ne!(
        run("observe", &request, "", Some(&sha("wrong intent"))).0,
        0
    );
    assert!(!home.join("push").exists());

    let after_push = run("publish", &request, "after-push", Some(&intent_sha));
    assert_ne!(after_push.0, 0, "{after_push:?}");
    let verified_push = fs::read(repo.join(".oms/verify-count")).unwrap();
    assert_eq!(load_intent().get("phase").text(), Some("pushing"));
    assert_eq!(fs::read_to_string(home.join("push")).unwrap(), head);
    assert!(!home.join("pr-created").exists());
    // The remote push effect landed before producer completion.
    assert_eq!(run("observe", &request, "", Some(&intent_sha)), prepared);
    assert_eq!(load_intent().get("phase").text(), Some("pushing"));
    assert_eq!(
        fs::read_to_string(home.join("push-calls")).unwrap(),
        "push\n"
    );
    assert!(!home.join("pr-create-calls").exists());
    assert_eq!(
        fs::read(repo.join(".oms/verify-count")).unwrap(),
        verified_push
    );
    fs::write(home.join("base-tip"), &head).unwrap();
    let drift = run("publish", &request, "", Some(&intent_sha));
    assert_ne!(drift.0, 0, "{drift:?}");
    assert!(!home.join("pr-created").exists());
    fs::write(home.join("base-tip"), &base).unwrap();

    let pr = obj([
        ("number", 19usize.into()),
        ("url", "https://github.com/example/project/pull/19".into()),
        ("state", "OPEN".into()),
        ("isDraft", true.into()),
        ("isCrossRepository", false.into()),
        ("headRefName", "oms/autopilot-draft".into()),
        ("headRefOid", head.as_str().into()),
        ("baseRefName", "main".into()),
        ("baseRefOid", base.as_str().into()),
        ("title", intent.get("title").clone()),
        ("body", intent.get("body").clone()),
        ("author", obj([("login", "fixture".into())])),
    ]);
    let response = |row: &V| {
        fs::write(
            home.join("pr-response"),
            V::Arr(vec![row.clone()]).json(false).unwrap(),
        )
        .unwrap()
    };
    response(&pr);
    assert_ne!(
        run("publish", &request, "unarmed-pr", Some(&intent_sha)).0,
        0
    );
    assert!(!home.join("pr-created").exists());
    // Refused retries after the push effect never verify.
    assert_eq!(
        fs::read(repo.join(".oms/verify-count")).unwrap(),
        verified_push
    );
    let after_create = run("publish", &request, "", Some(&intent_sha));
    assert_ne!(after_create.0, 0, "{after_create:?}");
    assert_eq!(load_intent().get("phase").text(), Some("creating"));
    assert!(home.join("pr-created").exists());
    assert_eq!(
        fs::read_to_string(home.join("pr-create-calls")).unwrap(),
        "create\n"
    );
    // The PR exists remotely, but the producer never completed its intent:
    // later recovery replays it without another verification or effect.
    assert_eq!(
        fs::read_to_string(home.join("push-calls")).unwrap(),
        "push\n"
    );
    // The armed retry verified once more, before its create effect only.
    let verified_intent = fs::read(repo.join(".oms/verify-count")).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&verified_intent).lines().count(),
        String::from_utf8_lossy(&verified_push).lines().count() + 1
    );
    assert_ne!(
        run("publish", &request, "hidden-pr", Some(&intent_sha)).0,
        0
    );
    assert_eq!(load_intent().get("phase").text(), Some("creating"));
    let attempt_path = PathBuf::from(format!("{}.pr-attempted", intent_path.display()));
    let held_attempt = home.join("held-pr-attempt");
    fs::rename(&attempt_path, &held_attempt).unwrap();
    assert_ne!(
        run("publish", &request, "hidden-pr", Some(&intent_sha)).0,
        0
    );
    fs::rename(&held_attempt, &attempt_path).unwrap();
    let mut wrong_pr = pr.clone();
    wrong_pr.set("body", "unbound PR");
    response(&wrong_pr);
    assert_ne!(run("observe", &request, "", Some(&intent_sha)).0, 0);

    let mut advanced = pr.clone();
    advanced.set("baseRefOid", head.as_str());
    response(&advanced);
    fs::write(home.join("base-tip"), &head).unwrap();
    let verifies_before = fs::read(repo.join(".oms/verify-count")).unwrap();
    let result = run("observe", &request, "", Some(&intent_sha));
    assert_eq!(result.0, 0, "{result:?}");
    assert!(result.1.contains("number: 19"), "{result:?}");
    assert_eq!(load_intent().get("phase").text(), Some("complete"));
    assert_eq!(run("observe", &request, "", Some(&intent_sha)), result);
    assert_eq!(run("publish", &request, "", Some(&intent_sha)), result);
    assert_eq!(
        fs::read(repo.join(".oms/verify-count")).unwrap(),
        verifies_before
    );
    assert_eq!(verifies_before, verified_intent);
    advanced.set("number", 20usize);
    advanced.set("url", "https://github.com/example/project/pull/20");
    response(&advanced);
    assert_ne!(run("observe", &request, "", Some(&intent_sha)).0, 0);
    assert!(!home.join("unexpected-effect").exists());
    assert_eq!(
        fs::read_to_string(home.join("push-calls")).unwrap(),
        "push\n"
    );
    assert_eq!(
        fs::read_to_string(home.join("pr-create-calls")).unwrap(),
        "create\n"
    );
}

#[test]
fn ci_feedback_deduplicates_polls_and_observes_same_head_reruns() {
    let f = FeedbackFixture::new();
    let empty = V::Arr(vec![]);
    f.run("record", 1, &f.head, &empty, "failure");
    f.run("tick", 1, &f.head, &empty, "failure");
    let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("classification").text(), Some("unknown"));
    let first = rows[0].get("event_id").clone();
    f.run("tick", 2, &f.head, &empty, "failure");
    let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows.iter().filter(|r| r.get("event_id") == &first).count(),
        1
    );
    let history = fs::read_to_string(f.repo.join(".oms/ci.jsonl")).unwrap();
    assert_eq!(history.lines().count(), 2);
    let (code, out, err) = f
        .isolated
        .run("ci-status", &f.repo, &["feedback", "--json"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(V::parse(out.as_bytes()).unwrap().array().len(), 2);
    let (code, out, err) = f.isolated.run(
        "ci-status",
        &f.repo,
        &["feedback", "--json", "--limit", "1"],
    );
    assert_eq!(code, 0, "{err}");
    let recent = V::parse(out.as_bytes()).unwrap();
    assert_eq!(recent.array().len(), 1);
    assert_eq!(recent.array()[0].get("source_revision"), &2usize.into());
}

#[test]
fn pr_feedback_tracks_edits_beyond_the_excerpt_and_stale_heads() {
    let f = FeedbackFixture::new();
    let original = format!("{} original", "x".repeat(700));
    let edited = format!("{} revised", "x".repeat(700));
    f.run(
        "record",
        1,
        &f.head,
        &f.comments(&original, "2026-01-01T00:00:00Z"),
        "success",
    );
    f.run(
        "tick",
        1,
        &f.head,
        &f.comments(&original, "2026-01-01T00:00:00Z"),
        "success",
    );
    let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
    assert_eq!(rows.len(), 2);
    f.run(
        "tick",
        1,
        &f.head,
        &f.comments(&edited, "2026-01-01T00:01:00Z"),
        "success",
    );
    let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
    let comments: Vec<_> = rows
        .iter()
        .filter(|r| r.get("source").text() == Some("pr-review-comment"))
        .collect();
    assert_eq!(comments.len(), 2);
    assert_ne!(comments[0].get("event_id"), comments[1].get("event_id"));
    assert_eq!(
        comments[0].get("evidence").get("body"),
        comments[1].get("evidence").get("body")
    );
    let moved = "a".repeat(40);
    f.run(
        "tick",
        1,
        &moved,
        &f.comments(&edited, "2026-01-01T00:01:00Z"),
        "success",
    );
    let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
    assert!(
        rows.iter()
            .any(|r| r.get("source").text() == Some("pr-review-comment")
                && r.get("classification").text() == Some("stale_head"))
    );
    assert!(
        rows.iter()
            .all(|r| r.get("trust").text() == Some("untrusted"))
    );
}

#[test]
fn ci_feedback_preserves_nonrepairable_conclusions_and_unknown_identity() {
    let f = FeedbackFixture::new();
    for (attempt, conclusion, classification) in [
        (1, "cancelled", "cancelled"),
        (2, "startup_failure", "environment_failure"),
        (3, "timed_out", "unknown"),
        (0, "failure", "unknown"),
    ] {
        f.run("record", attempt, &f.head, &V::Arr(vec![]), conclusion);
        let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
        assert!(
            rows.iter().any(
                |r| r.get("evidence").get("conclusion").text() == Some(conclusion)
                    && r.get("classification").text() == Some(classification)
            ),
            "{rows:?}"
        );
    }
}

#[test]
fn feedback_refusal_preserves_ci_and_comment_views() {
    let f = FeedbackFixture::new();
    f.run("record", 1, &f.head, &V::Arr(vec![]), "failure");
    let path = f.repo.join(oms_command_landing::feedback::EVENTS);
    let original = fs::read_to_string(&path).unwrap();
    let original_row = V::parse(original.trim().as_bytes()).unwrap();
    let mut ledgers = vec![];
    for (field, changed) in [
        ("schema", V::from(99usize)),
        ("event_id", "a".repeat(64).into()),
        ("classification", "success".into()),
    ] {
        let mut row = original_row.clone();
        row.set(field, changed);
        let mut corrupt = row.json(false).unwrap();
        corrupt.push(b'\n');
        ledgers.push((corrupt, true));
    }
    // Whitespace fills the byte bound without making the existing record invalid.
    let mut full = original.as_bytes().to_vec();
    full.resize(16 * 1024 * 1024 - 1, b' ');
    full.push(b'\n');
    ledgers.push((full, false));
    let comments = f.comments("check this source", "2026-01-01T00:00:00Z");
    let warning = "warning: feedback observation unavailable (code 2); durable feedback may be incomplete or stale\n";
    let mut attempt = 1;
    let mut packet_path = None;
    for (ledger, corrupt) in ledgers {
        fs::write(&path, &ledger).unwrap();
        assert_eq!(
            oms_command_landing::feedback::observations(&f.repo).is_err(),
            corrupt
        );
        let read = f
            .isolated
            .run("ci-status", &f.repo, &["feedback", "--json"]);
        assert_eq!(read.0, if corrupt { 2 } else { 0 }, "{read:?}");
        if corrupt {
            assert!(read.1.is_empty(), "{read:?}");
        }
        for (action, conclusion, code) in [("record", "success", 0), ("tick", "failure", 1)] {
            attempt += 1;
            let result = f.observe(action, attempt, &f.head, &V::Arr(vec![]), conclusion, "CI");
            assert_eq!(result.0, code, "{result:?}");
            assert_eq!(result.2, warning);
            if action == "tick" {
                assert!(result.1.is_empty(), "{result:?}");
            } else {
                assert!(result.1.contains("completed success"), "{result:?}");
            }
            let history = fs::read_to_string(f.repo.join(".oms/ci.jsonl")).unwrap();
            let current = V::parse(history.lines().last().unwrap().as_bytes()).unwrap();
            assert_eq!(current.get("attempt"), &attempt.into());
            assert_eq!(current.get("conclusion").text(), Some(conclusion));
            assert_eq!(fs::read(&path).unwrap(), ledger);
        }
        let result = f.draft_comments(&comments, true);
        assert_eq!(result.0, 0, "{result:?}");
        assert_eq!(result.2, warning);
        let view = V::parse(result.1.as_bytes()).unwrap();
        assert_eq!(
            view.get("feedback_observation").get("status").text(),
            Some("unavailable")
        );
        assert_eq!(
            view.get("feedback_observation").get("error_code"),
            &2usize.into()
        );
        assert_eq!(
            view.get("comments").array()[0].get("body").text(),
            Some("check this source")
        );
        let packet = view.get("packet").text().unwrap();
        let saved = V::parse(&fs::read(f.repo.join(packet)).unwrap()).unwrap();
        assert_eq!(saved.get("comments"), view.get("comments"));
        assert!(!saved.has("feedback_observation"));
        if let Some(previous) = &packet_path {
            assert_eq!(packet, previous);
        }
        packet_path = Some(packet.to_owned());
        let text = f.draft_comments(&comments, false);
        assert_eq!(text.0, 0, "{text:?}");
        assert!(text.1.contains("1 untrusted review comment(s)"), "{text:?}");
        assert_eq!(text.2, warning);
        assert_eq!(fs::read(&path).unwrap(), ledger);
    }
    fs::write(&path, original).unwrap();
    for added in [1usize, 0] {
        let result = f.draft_comments(&comments, true);
        assert_eq!(result.0, 0, "{result:?}");
        assert!(result.2.is_empty(), "{result:?}");
        let view = V::parse(result.1.as_bytes()).unwrap();
        assert_eq!(
            view.get("feedback_observation").get("status").text(),
            Some("recorded")
        );
        assert_eq!(view.get("feedback_observation").get("added"), &added.into());
        assert_eq!(view.get("packet").text(), packet_path.as_deref());
    }
}

#[test]
fn feedback_poll_errors_are_explicit_and_preserve_available_ci_evidence() {
    let f = FeedbackFixture::new();
    let pull = V::Arr(vec![obj([
        ("number", 19usize.into()),
        ("headRefOid", f.head.clone().into()),
    ])]);
    for (index, (pulls, comments)) in [
        (V::Null, V::Arr(vec![])),
        (obj([]), V::Arr(vec![])),
        (pull, V::Null),
    ]
    .into_iter()
    .enumerate()
    {
        let result = f.poll(
            "record",
            &f.runs(index + 1, "success", "CI"),
            &pulls,
            &comments,
        );
        assert_eq!(result.0, 0, "{result:?}");
        assert!(result.1.contains("completed success"), "{result:?}");
        assert_eq!(
            result.2,
            "warning: feedback observation unavailable (code 2); durable feedback may be incomplete or stale\n"
        );
        let history = fs::read_to_string(f.repo.join(".oms/ci.jsonl")).unwrap();
        assert_eq!(history.lines().count(), index + 1);
        let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
        assert_eq!(rows.len(), index + 1);
        assert!(
            rows.iter()
                .all(|row| row.get("source").text() == Some("ci-run"))
        );
    }
}

#[test]
fn feedback_withholds_sensitive_workflow_metadata() {
    let f = FeedbackFixture::new();
    let sensitive = ["gh", "p_", &"a".repeat(36)].concat();
    let result = f.observe("record", 1, &f.head, &V::Arr(vec![]), "failure", &sensitive);
    assert_eq!(result.0, 1, "{result:?}");
    let raw = fs::read_to_string(f.repo.join(oms_command_landing::feedback::EVENTS)).unwrap();
    assert!(!raw.contains(&sensitive));
    let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
    assert_eq!(rows[0].get("classification").text(), Some("unknown"));
    assert_eq!(rows[0].get("evidence").get("withheld"), &true.into());
    f.isolated.git(&f.repo, &["branch", "-m", &sensitive]);
    f.run("record", 2, &f.head, &V::Arr(vec![]), "failure");
    let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
    assert_eq!(rows[0].get("branch").text(), Some(""));
    let raw = fs::read_to_string(f.repo.join(oms_command_landing::feedback::EVENTS)).unwrap();
    assert!(!raw.contains(&sensitive));
}

#[test]
fn feedback_candidate_revalidates_exact_pr_run_attempt_and_base_jobs() {
    let f = FeedbackFixture::new();
    f.run("record", 1, &f.head, &V::Arr(vec![]), "failure");
    let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
    let event = rows[0].get("event_id").text().unwrap();
    let base = "b".repeat(40);
    let remote_run = |id: usize, sha: &str, conclusion: &str, attempt: usize| {
        obj([
            ("id", id.into()),
            ("run_attempt", attempt.into()),
            ("head_sha", sha.into()),
            ("head_branch", "main".into()),
            ("repository", obj([("full_name", "example/project".into())])),
            ("workflow_id", 7usize.into()),
            ("status", "completed".into()),
            ("conclusion", conclusion.into()),
        ])
    };
    let jobs = |id: usize, sha: &str, result: &str, name: &str| {
        obj([
            ("total_count", 1usize.into()),
            (
                "jobs",
                V::Arr(vec![obj([
                    ("run_id", id.into()),
                    ("head_sha", sha.into()),
                    ("status", "completed".into()),
                    ("conclusion", result.into()),
                    ("name", name.into()),
                    (
                        "steps",
                        V::Arr(vec![obj([
                            ("name", "verify".into()),
                            ("conclusion", result.into()),
                        ])]),
                    ),
                ])]),
            ),
        ])
    };
    for (conclusion, baseline, name, moved, attempt, expected) in [
        ("failure", "success", "test", false, 1, "actionable_failure"),
        ("failure", "failure", "test", false, 1, "base_failure"),
        ("failure", "success", "other", false, 1, "unknown"),
        ("cancelled", "success", "test", false, 1, "cancelled"),
        (
            "startup_failure",
            "success",
            "test",
            false,
            1,
            "environment_failure",
        ),
        ("failure", "success", "test", true, 1, "head moved"),
        (
            "failure",
            "success",
            "test",
            false,
            2,
            "identity is unknown",
        ),
    ] {
        let pull = obj([
            ("number", 19usize.into()),
            ("state", "open".into()),
            (
                "head",
                obj([
                    (
                        "sha",
                        if moved { base.clone() } else { f.head.clone() }.into(),
                    ),
                    ("ref", "main".into()),
                ]),
            ),
            (
                "base",
                obj([
                    ("sha", base.clone().into()),
                    ("repo", obj([("full_name", "example/project".into())])),
                ]),
            ),
        ]);
        let result = f.candidate(
            event,
            &[
                ("OMS_CT_PULL", pull),
                ("OMS_CT_RUN", remote_run(73, &f.head, conclusion, attempt)),
                ("OMS_CT_JOBS", jobs(73, &f.head, "failure", "test")),
                (
                    "OMS_CT_BASE_RUNS",
                    obj([(
                        "workflow_runs",
                        V::Arr(vec![remote_run(74, &base, baseline, 1)]),
                    )]),
                ),
                ("OMS_CT_BASE_JOBS", jobs(74, &base, baseline, name)),
            ],
        );
        if expected == "actionable_failure" {
            assert_eq!(result.0, 0, "{result:?}");
            assert_eq!(
                V::parse(result.1.as_bytes())
                    .unwrap()
                    .get("classification")
                    .text(),
                Some(expected)
            );
        } else {
            assert_eq!(result.0, 2, "{expected}: {result:?}");
            assert!(result.2.contains(expected), "{expected}: {result:?}");
        }
    }
}

#[test]
fn feedback_candidate_revalidates_comment_revision() {
    let f = FeedbackFixture::new();
    let comments = f.comments("Review this condition", "2026-01-01T00:00:00Z");
    f.run("record", 1, &f.head, &comments, "success");
    let rows = oms_command_landing::feedback::observations(&f.repo).unwrap();
    let event = rows
        .iter()
        .find(|r| r.get("source").text() == Some("pr-review-comment"))
        .unwrap()
        .get("event_id")
        .text()
        .unwrap();
    let pull = obj([
        ("number", 19usize.into()),
        ("state", "open".into()),
        ("head", obj([("sha", f.head.clone().into())])),
        (
            "base",
            obj([("repo", obj([("full_name", "example/project".into())]))]),
        ),
    ]);
    let mut comment = comments.array()[0].clone();
    comment.set(
        "pull_request_url",
        "https://api.github.com/repos/example/project/pulls/19",
    );
    let result = f.candidate(
        event,
        &[
            ("OMS_CT_PULL", pull.clone()),
            ("OMS_CT_COMMENT", comment.clone()),
        ],
    );
    assert_eq!(result.0, 0, "{result:?}");
    comment.set("body", "Edited after the task was reviewed");
    let result = f.candidate(event, &[("OMS_CT_PULL", pull), ("OMS_CT_COMMENT", comment)]);
    assert_eq!(result.0, 2, "{result:?}");
    assert!(result.2.contains("edited or moved"), "{result:?}");
}

#[test]
fn report_dry_run_degrades_without_python() {
    let iso = Isolated::new();
    let repo = iso.repo("report");
    fs::write(repo.join("VERSION"), "1.2.3\n").unwrap();
    strip_group_world_write(&repo);
    iso.git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/name.git",
        ],
    );
    let base = ["bug", "--title", "t", "--message", "m"];
    let (code, out, err) = iso.run("report", &repo, &[&base[..], &["--dry-run"]].concat());
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("Title: t\n"), "{out}");
    assert!(out.contains("Python: retired\n"), "{out}");
    assert!(
        !out.contains("issues/new"),
        "dry run must not build a URL: {out}"
    );
    // without --yes: nothing is published, URL is printed, exit 1
    let (code, out, _) = iso.run("report", &repo, &base);
    assert_eq!(code, 1);
    assert!(out.contains("Not published: explicit --yes"), "{out}");
    assert!(
        out.contains("https://github.com/owner/name/issues/new?"),
        "{out}"
    );
    // --yes without gh: degrades to the URL, publishes nothing
    let (code, out, _) = iso.run("report", &repo, &[&base[..], &["--yes"]].concat());
    assert_eq!(code, 0);
    assert!(out.contains("gh unavailable or unauthenticated"), "{out}");
}

#[test]
fn report_rejects_malformed_input() {
    let iso = Isolated::new();
    let repo = iso.repo("report-bad");
    assert_refused(
        &iso.run("report", &repo, &[]),
        "report requires bug or feature",
    );
    assert_refused(
        &iso.run("report", &repo, &["bogus"]),
        "report requires bug or feature",
    );
    assert_refused(
        &iso.run("report", &repo, &["feature"]),
        "feature requires --title",
    );
    assert_refused(
        &iso.run(
            "report",
            &repo,
            &["bug", "--from-failure", "zzz", "--dry-run"],
        ),
        "malformed failure fingerprint",
    );
    assert_refused(
        &iso.run(
            "report",
            &repo,
            &["bug", "--from-failure", "0123456789abcde", "--dry-run"],
        ),
        "malformed failure fingerprint",
    );
    assert_refused(
        &iso.run(
            "report",
            &repo,
            &[
                "feature",
                "--from-failure",
                "0123456789abcdef",
                "--title",
                "t",
            ],
        ),
        "--from-failure requires bug",
    );
    assert_refused(
        &iso.run("report", &repo, &["bug", "--title", "a\nb", "--dry-run"]),
        "title must be a nonempty single line",
    );
    assert_refused(
        &iso.run(
            "report",
            &repo,
            &["bug", "--message", "see /var/log/x", "--dry-run"],
        ),
        "absolute path in user text",
    );
    // no origin remote: refused, not guessed
    let (code, _, err) = iso.run("report", &repo, &["bug", "--dry-run", "--message", "m"]);
    assert_eq!(code, 2);
    assert!(err.contains("origin"), "{err}");
}

#[test]
fn change_guard_lifecycle() {
    let iso = Isolated::new();
    let repo = iso.repo("guard");
    let (code, out, err) = iso.run("change-guard", &repo, &["--allow", "a.txt", "begin"]);
    assert_eq!(code, 0, "{err}");
    let (code, out2, _) = iso.run("change-guard", &repo, &["status"]);
    assert_eq!(code, 0);
    assert!(
        !out2.starts_with("change-guard: inactive"),
        "{out} / {out2}"
    );
    let (code, _, err) = iso.run("change-guard", &repo, &["end"]);
    assert_eq!(code, 0, "{err}");
    let (_, out3, _) = iso.run("change-guard", &repo, &["status"]);
    assert!(out3.starts_with("change-guard: inactive"), "{out3}");

    let legacy = repo.join(".oms/agent-task.md");
    let current = repo.join(".oms/task/current.md");
    fs::create_dir_all(current.parent().unwrap()).unwrap();
    let stamped = oms_command_task::packet::append(
        b"",
        "Constraints",
        b"agent",
        b"forbidden_paths: a.txt",
        "2026-12-14T00:00:00Z",
        300,
        100,
    );
    let plain = b"## Constraints\n- forbidden_paths: a.txt\n";
    for path in [&legacy, &current] {
        for body in [plain.as_slice(), &stamped] {
            fs::write(path, body).unwrap();
            let (code, _, err) = iso.run(
                "change-guard",
                &repo,
                &["--from-task", "--allow", "a.txt", "begin"],
            );
            assert_eq!(code, 0, "{err}");
            fs::write(repo.join("a.txt"), "two\n").unwrap();
            let (code, out, err) = iso.run("change-guard", &repo, &["--strict", "check"]);
            assert_eq!(code, 1, "{path:?} {out} {err}");
            assert!(out.contains("in forbidden scope: a.txt"), "{out}");
            fs::write(repo.join("a.txt"), "one\n").unwrap();
            assert_eq!(iso.run("change-guard", &repo, &["end"]).0, 0);
        }
    }
    // The current packet wins, and malformed annotations are not scope declarations.
    fs::write(&legacy, plain).unwrap();
    fs::write(
        &current,
        "## Constraints\n- 2026-13-14T00:00:00Z [agent] forbidden_paths: a.txt\n",
    )
    .unwrap();
    assert_eq!(
        iso.run("change-guard", &repo, &["--from-task", "begin"]).0,
        0
    );
    fs::write(repo.join("a.txt"), "two\n").unwrap();
    assert_eq!(iso.run("change-guard", &repo, &["--strict", "check"]).0, 0);
    assert_eq!(iso.run("change-guard", &repo, &["end"]).0, 0);
    fs::remove_file(&current).unwrap();
    std::os::unix::fs::symlink(&legacy, &current).unwrap();
    assert_eq!(
        iso.run("change-guard", &repo, &["--from-task", "begin"]).0,
        2
    );
}

impl Isolated {
    fn git_out(&self, dir: &Path, args: &[&str]) -> String {
        let out = command_output(self.command(dir).args(args)).expect("git");
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }
    /// Work repo whose `origin` is a local bare repository holding `main`.
    fn with_remote(&self, name: &str) -> (PathBuf, PathBuf) {
        let repo = self.repo(name);
        let bare = self.home.path().join(format!("{name}-remote.git"));
        self.git(
            self.home.path(),
            &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
        );
        self.git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
        self.git(&repo, &["push", "-q", "origin", "main"]);
        (repo, bare)
    }
    /// Like `with_remote`, but the push destination reads as GitHub: a bare
    /// repository inside the work tree at the relative path `github.com/owner/NAME.git`.
    fn with_github_remote(&self, name: &str) -> (PathBuf, PathBuf) {
        let repo = self.repo(name);
        let bare = repo.join(format!("github.com/owner/{name}.git"));
        fs::create_dir_all(&bare).expect("bare dir");
        self.git(&bare, &["init", "-q", "--bare", "-b", "main"]);
        fs::create_dir_all(repo.join(".git/info")).expect("info dir");
        fs::write(repo.join(".git/info/exclude"), "/github.com/\n").expect("exclude");
        let url = format!("github.com/owner/{name}.git");
        self.git(&repo, &["remote", "add", "origin", &url]);
        self.git(&repo, &["push", "-q", "origin", "main"]);
        strip_group_world_write(&repo);
        (repo, bare)
    }
    fn use_canonical_github_transport(&self, repo: &Path, bare: &Path, public: &str) {
        // Only transport goes to the isolated bare repo. Identity queries see
        // the configured GitHub destination.
        self.git(repo, &["remote", "set-url", "origin", public]);
        let git = self.bin.join("git");
        fs::remove_file(&git).unwrap();
        fs::write(
            &git,
            format!(
                r#"#!{bash}
for a in "$@"; do
    case "$a" in ls-remote|push|fetch)
        exec '{real_git}' -c 'url.{bare}.insteadOf={public}' "$@";;
    esac
done
exec '{real_git}' "$@"
"#,
                bash = which("bash").display(),
                real_git = which("git").display(),
                bare = bare.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fn commit_file(&self, repo: &Path, file: &str) -> String {
        self.commit_as(repo, file, &format!("{file}\n"), &[&format!("add {file}")])
    }
    /// Commit `text` as `file`; each message is one `-m` paragraph (subject, body...).
    fn commit_as(&self, repo: &Path, file: &str, text: &str, message: &[&str]) -> String {
        let path = repo.join(file);
        fs::create_dir_all(path.parent().unwrap()).expect("parent");
        fs::write(path, text).expect("write");
        self.git(repo, &["add", file]);
        let mut args = vec!["commit", "-q"];
        for m in message {
            args.extend(["-m", m]);
        }
        self.git(repo, &args);
        strip_group_world_write(repo);
        self.git_out(repo, &["rev-parse", "HEAD"])
    }
    /// Fake `gh`: logs argv, answers JSON queries from the bare remote, and
    /// reports CI as `ci` for the exact `--commit` it is asked about. It keeps
    /// the created PR body in `gh.pr.body`. With `gh.pr.squash` present, `pr
    /// merge` squashes the head tree onto main; `gh.pr.moved` first moves main
    /// by one empty commit, as a concurrent merge would.
    fn fake_gh(&self, bare: &Path, ci: &str) -> (PathBuf, PathBuf) {
        let log = self.home.path().join("gh.log");
        let state = self.home.path().join("gh.pr");
        let script = self.home.path().join("fake-gh");
        let body = format!(
            r#"#!{bash}
printf '%s\n' "$*" >> '{log}'
head=; commit=; event=; body=; match=; base=
args=("$@")
for ((i = 0; i < ${{#args[@]}}; i++)); do
  case "${{args[i]}}" in
    --base) base=${{args[i+1]}} ;;
    --head) head=${{args[i+1]}} ;;
    --commit) commit=${{args[i+1]}} ;;
    --event) event=${{args[i+1]}} ;;
    --body-file) body=${{args[i+1]}} ;;
    --match-head-commit) match=${{args[i+1]}} ;;
  esac
done
squash() {{
  git --git-dir='{bare}' -c user.name=T -c user.email=t@example.invalid commit-tree "$@" -p refs/heads/main -m squash
}}
case "$1 $2" in
  "pr list")
    if [ -f '{state}.list-fail' ]; then exit 1; fi
    if [ -z "$head" ]; then
      if [ -f '{state}.dependents' ]; then
        IFS= read -rd '' text < '{state}.dependents'; printf '%s' "$text"
      else echo '[]'; fi
    elif [ -f '{state}' ]; then
      tip=$(git --git-dir='{bare}' rev-parse "refs/heads/$head")
      draft=false
      if [ -f '{state}.draft' ]; then IFS= read -r draft < '{state}.draft'; fi
      if [ -f '{state}.retargeted' ]; then base=other; fi
      printf '[{{"number":7,"url":"https://example.invalid/pull/7","headRefOid":"%s","baseRefName":"%s","headRefName":"%s","isCrossRepository":false,"isDraft":%s}}]\n' "$tip" "$base" "$head" "$draft"
    else echo '[]'; fi ;;
  "pr create")
    if [ -f '{state}.create-err' ]; then
      IFS= read -rd '' err < '{state}.create-err'; printf '%b' "$err" >&2
      if [ ! -f '{state}.create-succeeds' ]; then exit 1; fi
    fi
    : > '{state}'; IFS= read -rd '' text < "$body"; printf '%s' "$text" > '{state}.body'
    if [ -f '{state}.create-err' ]; then exit 1; fi
    echo https://example.invalid/pull/7 ;;
  "pr ready")
    mode=
    if [ -f '{state}.ready-mode' ]; then IFS= read -r mode < '{state}.ready-mode'; fi
    case "$mode" in refused) exit 1 ;; unchanged) exit 0 ;; esac
    printf 'false\n' > '{state}.draft'
    if [ -f '{state}.ready-ref' ]; then
      IFS= read -r ref < '{state}.ready-ref'
      IFS= read -r oid < '{state}.ready-oid'
      git --git-dir='{bare}' update-ref "$ref" "$oid" || exit 1
    fi
    case "$mode" in
      applied-unknown) exit 1 ;;
      unavailable) : > '{state}.list-fail' ;;
      retargeted) : > '{state}.retargeted' ;;
      rerun) : > '{state}.ready-pending' ;;
    esac ;;
  "pr merge")
    draft=false
    if [ -f '{state}.draft' ]; then IFS= read -r draft < '{state}.draft'; fi
    [ "$draft" = false ] || exit 1
    if [ -f '{state}.moved' ]; then
      git --git-dir='{bare}' update-ref refs/heads/main "$(squash 'refs/heads/main^{{tree}}')"
    fi
    if [ -f '{state}.squash' ]; then
      git --git-dir='{bare}' update-ref refs/heads/main "$(squash "$match^{{tree}}")"
    fi ;;
  "pr view")
    if [[ "$*" == *'--json number,url,state,headRefOid,headRefName,baseRefName,isCrossRepository,isDraft' ]]; then
      number=7; status=OPEN; base=main; draft=false
      [ -f '{state}.closed' ] && status=CLOSED
      [ -f '{state}.replaced' ] && number=8
      [ -f '{state}.retargeted' ] && base=other
      if [ -f '{state}.draft' ]; then IFS= read -r draft < '{state}.draft'; fi
      tip=$(git --git-dir='{bare}' rev-parse refs/heads/feature) || exit 1
      printf '{{"number":%s,"url":"https://example.invalid/pull/7","state":"%s","headRefOid":"%s","baseRefName":"%s","headRefName":"feature","isCrossRepository":false,"isDraft":%s}}\n' "$number" "$status" "$tip" "$base" "$draft"
    elif [[ "$*" == *'--json state' ]]; then echo '{{"state":"OPEN"}}'
    elif [ -f '{state}.view' ]; then
      IFS= read -rd '' text < '{state}.view'; printf '%s' "$text"
    else printf '{{"state":"MERGED","mergeCommit":{{"oid":"%s"}}}}\n' "$(git --git-dir='{bare}' rev-parse refs/heads/main)"; fi ;;
  "run view")
    if [ -f "{state}.jobs$3" ]; then
      IFS= read -rd '' text < "{state}.jobs$3"; printf '%s\n' "$text"
      if [ -s "{state}.jobs$3.next" ]; then
        IFS= read -rd '' next < "{state}.jobs$3.next"
        printf '%s\n' "$next" > "{state}.jobs$3"
        : > "{state}.jobs$3.next"
      fi
    elif IFS= read -r oid < '{state}.ci-head'; then
      printf '{{"status":"completed","conclusion":"{ci}","headSha":"%s","jobs":[{{"name":"project tests","status":"completed","conclusion":"{ci}"}}]}}\n' "$oid"
    else exit 1; fi ;;
  "api --method")
    [ -f '{state}.empty-filter' ] || exit 1
    [ ! -f '{state}.cancel-recovery' ] || exit 130
    ep=${{args[${{#args[@]}}-1]}}
    IFS= read -r sha < '{state}.ci-head' || exit 1
    br=oms/feat/add-feature-x-now
    base_oid=$(git --git-dir='{bare}' rev-parse refs/heads/main) || exit 1
    if [ -f '{state}.stale-ci-base' ]; then
      IFS= read -r base_oid < '{state}.stale-ci-base' || exit 1
    fi
    row() {{
      printf '{{"id":%s,"workflow_id":17,"run_number":%s,"run_attempt":1,"head_sha":"%s","head_branch":"%s","event":"%s","path":".github/workflows/test.yml","status":"%s","conclusion":"%s","repository":{{"id":3,"full_name":"owner/pr"}},"head_repository":{{"id":3,"full_name":"owner/pr"}},"pull_requests":[{{"number":7,"head":{{"ref":"%s","sha":"%s","repo":{{"id":3}}}},"base":{{"ref":"main","sha":"%s","repo":{{"id":3}}}}}}]}}' "$1" "$2" "$3" "$4" "$5" "${{6:-completed}}" "${{7-success}}" "$4" "$3" "$base_oid"
    }}
    case "$ep" in
      repos/owner/pr/actions/workflows/test.yml/runs\?per_page=30)
        newer=
        if [ -f '{state}.newer-ci-run' ] && [ -f '{state}.ci-jobs-observed' ]; then
          newer=",$(row 100 3 "$sha" "$br" pull_request queued "")"
        fi
        printf '{{"workflow_runs":[%s,%s,%s,%s,%s%s]}}\n' "$(row 50 9 "$(printf 'f%.0s' {{1..40}})" "$br" pull_request)" "$(row 51 9 "$sha" other pull_request)" "$(row 91 10 "$sha" "$br" push)" "$(row 90 1 "$sha" "$br" pull_request)" "$(row 99 2 "$sha" "$br" pull_request)" "$newer" ;;
      repos/owner/pr/pulls/7)
        printf '{{"number":7,"state":"open","head":{{"sha":"%s","ref":"%s","repo":{{"id":3,"full_name":"owner/pr"}}}},"base":{{"ref":"main","sha":"%s","repo":{{"id":3,"full_name":"owner/pr"}}}}}}\n' "$sha" "$br" "$base_oid" ;;
      repos/owner/pr/actions/runs/99/attempts/1/jobs\?per_page=100)
        : > '{state}.ci-jobs-observed'
        status=',"status":"completed"'
        if [ -f '{state}.missing-ci-job-status' ]; then status=; fi
        printf '{{"total_count":1,"jobs":[{{"run_id":99,"run_attempt":1,"name":"project tests"%s,"conclusion":"success","head_sha":"%s"}}]}}\n' "$status" "$sha" ;;
      repos/owner/pr/actions/runs/99)
        row 99 2 "$sha" "$br" pull_request ;;
      *) exit 1 ;;
    esac ;;
  "run list")
    printf '%s\n' "$commit" > '{state}.ci-head'
    if [ "$event" = pull_request ] && [ -f '{state}.empty-filter' ]; then echo '[]'; exit 0; fi
    if [ -f '{state}.ready-pending' ]; then
      printf '[{{"databaseId":100,"status":"in_progress","conclusion":"","headSha":"%s"}}]\n' "$commit"
      exit 0
    fi
    if [ "$event" = pull_request ]; then
      printf '[{{"databaseId":99,"status":"completed","conclusion":"{ci}","headSha":"%s"}}]\n' "$commit"
    elif [ "$event" = push ] && [ -f '{state}.pushci' ]; then
      if [ -f '{state}.first-push-empty' ] && [ ! -f '{state}.first-push-observed' ]; then
        : > '{state}.first-push-observed'; echo '[]'; exit 0
      fi
      printf '[{{"databaseId":98,"status":"completed","conclusion":"{ci}","headSha":"%s"}}]\n' "$commit"
    else echo '[]'; fi ;;
  *) exit 1 ;;
esac
"#,
            bash = which("bash").display(),
            log = log.display(),
            state = state.display(),
            bare = bare.display(),
        );
        fs::write(&script, body).expect("fake gh");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).expect("chmod");
        (script, log)
    }
}

struct TargetMoveFixture {
    iso: Isolated,
    repo: PathBuf,
    bare: PathBuf,
    gh: PathBuf,
    log: PathBuf,
    head: String,
    base: String,
    tips: Vec<String>,
}

impl TargetMoveFixture {
    fn new(moves: usize, conflict: bool) -> Self {
        let iso = Isolated::new();
        let (repo, bare) = iso.with_github_remote("moving");
        let base = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
        let other = iso.home.path().join("target-writer");
        iso.git(
            &repo,
            &[
                "clone",
                "-q",
                bare.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        iso.git(&other, &["config", "user.name", "T"]);
        iso.git(&other, &["config", "user.email", "t@example.invalid"]);
        let target_file = if conflict { "a.txt" } else { "target.txt" };
        let tips = (1..=moves)
            .map(|i| {
                iso.commit_as(
                    &other,
                    target_file,
                    &format!("target {i}\n"),
                    &["Advance target"],
                )
            })
            .collect();
        iso.git(
            &other,
            &["push", "-q", "origin", "HEAD:refs/heads/fixture-target"],
        );
        iso.git(&repo, &["checkout", "-qb", "feature"]);
        let head = iso.commit_as(
            &repo,
            if conflict { "a.txt" } else { "feature.txt" },
            "from the feature\n",
            &["feat: fixture", "Explain the feature."],
        );
        iso.use_canonical_github_transport(&repo, &bare, "https://github.com/owner/moving.git");
        let (gh, log) = iso.fake_gh(&bare, "success");
        fs::write(iso.home.path().join("gh.pr.squash"), "").unwrap();
        let hook = repo.join(".git/hooks/pre-merge-commit");
        fs::write(
            &hook,
            format!(
                "#!{}\n[ \"$OMS_LAND_ACTIVE\" = 1 ] || exit 1\nprintf 'merge hook ran\\n' >> \"$HOME/merge-hooks\"\n",
                which("bash").display()
            ),
        )
        .unwrap();
        fs::set_permissions(hook, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            iso,
            repo,
            bare,
            gh,
            log,
            head,
            base,
            tips,
        }
    }

    fn advance_target(&self) {
        self.iso.git(
            &self.bare,
            &["update-ref", "refs/heads/main", &self.tips[0]],
        );
    }

    fn advance_during_ci(&self, first_sample: usize) {
        fs::write(
            self.iso.home.path().join("target-tips"),
            format!("{}\n", self.tips.join("\n")),
        )
        .unwrap();
        let script = fs::read_to_string(&self.gh).unwrap().replace(
            "\"run list\")",
            &format!(
                r#""run list")
    sample=0
    if [ -f "$HOME/ci-sample" ]; then IFS= read -r sample < "$HOME/ci-sample"; fi
    sample=$((sample + 1))
    printf '%s\n' "$sample" > "$HOME/ci-sample"
    readarray -t tips < "$HOME/target-tips"
    if (( sample >= {first_sample} && sample < {first_sample} + ${{#tips[@]}} )); then
      git --git-dir='{bare}' update-ref refs/heads/main "${{tips[sample - {first_sample}]}}" || exit 1
    fi"#,
                bare = self.bare.display()
            ),
        );
        fs::write(&self.gh, script).unwrap();
    }

    fn land(&self, extra: &[&str]) -> (i32, String, String) {
        let mut args = vec![
            "--gate",
            r#"git rev-parse HEAD refs/remotes/origin/main >> "$HOME/land-gates""#,
            "--ignore-siblings",
            "--no-update",
            "--ci-wait",
            "2",
        ];
        args.extend(extra);
        self.iso.run_with_services(
            "land",
            &self.repo,
            &args,
            &[
                ("OMS_GH_BIN", self.gh.to_str().unwrap()),
                ("OMS_LOCK_TIMEOUT", "2"),
                (
                    "OMS_CT_INTERRUPT_AT",
                    self.iso
                        .home
                        .path()
                        .join("interrupt-update")
                        .to_str()
                        .unwrap(),
                ),
            ],
        )
    }

    fn receipt(&self, head: &str) -> V {
        let directory = fs::read_dir(self.iso.home.path().join(".local/state/oh-my-setting/land"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let path = fs::read_dir(directory)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|path| {
                path.extension().is_some_and(|ext| ext == "json")
                    && path
                        .file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .starts_with(head)
            })
            .expect("receipt for head");
        V::parse(&fs::read(path).unwrap()).unwrap()
    }

    fn checkout_head(&self) -> String {
        self.iso.git_out(&self.repo, &["rev-parse", "HEAD"])
    }

    fn assert_parents(&self, merge: &str, first: &str, second: &str) {
        assert_eq!(
            self.iso
                .git_out(&self.repo, &["rev-list", "--parents", "-1", merge]),
            format!("{merge} {first} {second}")
        );
    }

    fn assert_gates(&self, expected: &[&str]) {
        let log = fs::read_to_string(self.iso.home.path().join("land-gates")).unwrap();
        assert_eq!(log.lines().collect::<Vec<_>>(), expected);
    }

    fn assert_ci_and_merge(&self, expected: &[&str], merged: Option<&str>) {
        let calls = fs::read_to_string(&self.log).unwrap();
        let ci_heads = calls
            .lines()
            .filter(|l| l.starts_with("run list "))
            .map(|l| {
                l.split_once(" --commit ")
                    .unwrap()
                    .1
                    .split_ascii_whitespace()
                    .next()
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(ci_heads, expected, "{calls}");
        let merges: Vec<_> = calls
            .lines()
            .filter(|l| l.starts_with("pr merge "))
            .collect();
        if let Some(head) = merged {
            assert_eq!(merges.len(), 1, "{calls}");
            assert!(
                merges[0].ends_with(&format!("--match-head-commit {head}")),
                "{calls}"
            );
            assert_eq!(
                self.iso.git_out(&self.bare, &["rev-parse", "main^{tree}"]),
                self.iso
                    .git_out(&self.repo, &["rev-parse", &format!("{head}^{{tree}}")])
            );
        } else {
            assert!(merges.is_empty(), "{calls}");
        }
        assert_eq!(
            calls
                .lines()
                .filter(|l| l.starts_with("pr create "))
                .count(),
            1,
            "{calls}"
        );
    }
}

#[test]
fn existing_pr_refuses_multiple_push_destinations_before_effects() {
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(
        &f.repo,
        &[
            "remote",
            "set-url",
            "--push",
            "origin",
            "https://github.com/owner/moving.git",
        ],
    );
    f.iso.git(
        &f.repo,
        &[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            "https://github.com/other/moving.git",
        ],
    );
    let before = f.iso.git_out(&f.bare, &["rev-parse", "main"]);
    let result = f.land(&[
        "--pr",
        "--head-branch",
        "feature",
        "--existing-pr",
        "7",
        "--ci-wait",
        "0",
    ]);
    assert_ne!(result.0, 0, "{result:?}");
    assert!(
        result.2.contains("one exact push destination"),
        "{result:?}"
    );
    assert!(!f.iso.home.path().join("land-gates").exists());
    assert!(!f.log.exists() || fs::read_to_string(&f.log).unwrap().is_empty());
    assert_eq!(f.iso.git_out(&f.bare, &["rev-parse", "main"]), before);
    assert_ne!(
        std::process::Command::new("git")
            .args([
                "--git-dir",
                f.bare.to_str().unwrap(),
                "show-ref",
                "--verify",
                "--quiet",
                "refs/heads/feature"
            ])
            .status()
            .unwrap()
            .code(),
        Some(0)
    );
}

#[test]
fn existing_pr_refuses_destination_changed_during_gate() {
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(
        &f.repo,
        &["push", "-q", "origin", "HEAD:refs/heads/feature"],
    );
    fs::write(f.iso.home.path().join("gh.pr"), "").unwrap();
    let result = f.iso.run_with_services(
        "land",
        &f.repo,
        &[
            "--gate",
            "git -C \"$HOME/moving\" remote set-url --add --push origin https://github.com/other/moving.git",
            "--ignore-siblings",
            "--no-update",
            "--ci-wait",
            "0",
            "--pr",
            "--head-branch",
            "feature",
            "--existing-pr",
            "7",
        ],
        &[("OMS_GH_BIN", f.gh.to_str().unwrap())],
    );
    assert_ne!(result.0, 0, "{result:?}");
    assert!(
        result.2.contains("push destination changed before push"),
        "{result:?}"
    );
    assert_eq!(
        f.iso.git_out(&f.bare, &["rev-parse", "refs/heads/feature"]),
        f.head
    );
    let calls = fs::read_to_string(&f.log).unwrap_or_default();
    assert!(
        !calls.contains("pr create ") && !calls.contains("pr merge "),
        "{calls}"
    );
}

#[test]
fn existing_pr_replays_own_squash_without_gate_or_github() {
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(
        &f.repo,
        &["push", "-q", "origin", "HEAD:refs/heads/feature"],
    );
    fs::write(f.iso.home.path().join("gh.pr"), "").unwrap();
    let args = [
        "--pr",
        "--head-branch",
        "feature",
        "--existing-pr",
        "7",
        "--merge",
    ];
    let first = f.land(&args);
    assert_eq!(first.0, 0, "{first:?}");
    fs::remove_file(f.iso.home.path().join("gh.pr")).unwrap();
    let calls = fs::read_to_string(&f.log).unwrap();
    let gates = fs::read_to_string(f.iso.home.path().join("land-gates")).unwrap();
    let receipt = f.receipt(&f.head).json(false).unwrap();
    let replay = f.land(&args);
    assert_eq!(replay.0, 0, "{replay:?}");
    assert!(
        replay.1.contains("already recorded: merged PR #7"),
        "{replay:?}"
    );
    assert_eq!(fs::read_to_string(&f.log).unwrap(), calls);
    assert_eq!(
        fs::read_to_string(f.iso.home.path().join("land-gates")).unwrap(),
        gates
    );
    assert_eq!(f.receipt(&f.head).json(false).unwrap(), receipt);
    let wrong = f.land(&[
        "--pr",
        "--head-branch",
        "feature",
        "--existing-pr",
        "8",
        "--merge",
    ]);
    assert_ne!(wrong.0, 0, "{wrong:?}");
}

#[test]
fn existing_pr_pins_successor_and_keeps_branch() {
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(
        &f.repo,
        &["push", "-q", "origin", "HEAD:refs/heads/feature"],
    );
    fs::write(f.iso.home.path().join("gh.pr"), "").unwrap();
    f.advance_target();
    let result = f.land(&[
        "--pr",
        "--head-branch",
        "feature",
        "--existing-pr",
        "7",
        "--merge",
    ]);
    assert_eq!(result.0, 0, "{result:?}");
    let successor = f.checkout_head();
    f.assert_parents(&successor, &f.head, &f.tips[0]);
    assert_eq!(
        f.iso.git_out(&f.bare, &["rev-parse", "refs/heads/feature"]),
        successor
    );
    let calls = fs::read_to_string(&f.log).unwrap();
    assert!(calls.contains("pr merge 7 "), "{calls}");
    assert!(
        calls.contains(&format!("--match-head-commit {successor}")),
        "{calls}"
    );
    assert!(
        !calls.contains("--delete-branch") && !calls.contains("pr create "),
        "{calls}"
    );
    assert_eq!(
        f.receipt(&successor).get("merge").get("delete_branch"),
        &V::Bool(false)
    );
}

#[test]
fn existing_pr_refuses_identity_changes_before_mutation_and_at_ci_reentry() {
    for (condition, late) in [
        ("closed", false),
        ("replaced", false),
        ("closed", true),
        ("replaced", true),
        ("retargeted", true),
    ] {
        let f = TargetMoveFixture::new(1, false);
        f.iso.git(
            &f.repo,
            &["push", "-q", "origin", "HEAD:refs/heads/feature"],
        );
        fs::write(f.iso.home.path().join("gh.pr"), "").unwrap();
        if late {
            let script = fs::read_to_string(&f.gh).unwrap().replace(
                "\"run list\")",
                &format!("\"run list\")\n    : > \"$HOME/gh.pr.{condition}\""),
            );
            fs::write(&f.gh, script).unwrap();
        } else {
            fs::write(f.iso.home.path().join(format!("gh.pr.{condition}")), "").unwrap();
            f.advance_target();
        }
        let result = f.land(&[
            "--pr",
            "--head-branch",
            "feature",
            "--existing-pr",
            "7",
            "--merge",
        ]);
        assert_ne!(result.0, 0, "{condition} {late}: {result:?}");
        assert_eq!(f.checkout_head(), f.head);
        assert_eq!(
            f.iso.git_out(&f.bare, &["rev-parse", "refs/heads/feature"]),
            f.head
        );
        if !late {
            assert!(!f.iso.home.path().join("land-gates").exists());
        }
        let calls = fs::read_to_string(&f.log).unwrap();
        assert!(
            !calls.contains("pr merge ") && !calls.contains("pr create "),
            "{calls}"
        );
        if condition == "retargeted" {
            assert!(
                result
                    .2
                    .contains("existing PR is not the requested open source and target"),
                "{result:?}"
            );
            let mut reentry = calls.lines();
            assert!(reentry.any(|call| call.starts_with("run list ")), "{calls}");
            assert!(
                reentry.any(|call| call.starts_with("pr view 7 ")),
                "{calls}"
            );
            assert!(!calls.contains("pr ready "), "{calls}");
            assert_eq!(
                f.iso.git_out(&f.bare, &["rev-parse", "refs/heads/main"]),
                f.base
            );
            let receipt = f.receipt(&f.head);
            assert_eq!(receipt.get("pr_number"), &7usize.into());
            assert_eq!(receipt.get("gate").get("rc"), &0usize.into());
            assert_eq!(receipt.get("push").get("moved"), &V::Null);
            assert_eq!(receipt.get("merge"), &V::Null);
            assert_eq!(receipt.get("pr_ready"), &V::Null);
        }
    }
}

#[test]
fn existing_pr_has_separate_receipt_from_unflagged_request() {
    let f = TargetMoveFixture::new(1, false);
    let plain = f.land(&["--pr", "--head-branch", "feature"]);
    assert_eq!(plain.0, 0, "{plain:?}");
    let original = f.receipt(&f.head).get("request").text().unwrap().to_owned();
    let pinned = f.land(&["--pr", "--head-branch", "feature", "--existing-pr", "7"]);
    assert_eq!(pinned.0, 0, "{pinned:?}");
    let root = f.iso.home.path().join(".local/state/oh-my-setting/land");
    let directory = fs::read_dir(root).unwrap().next().unwrap().unwrap().path();
    let rows: Vec<_> = fs::read_dir(directory)
        .unwrap()
        .filter_map(|e| {
            let path = e.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "json") {
                Some(V::parse(&fs::read(path).unwrap()).unwrap())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .any(|row| row.get("request").text() == Some(&original))
    );
    assert!(rows.iter().any(|row| {
        row.get("request")
            .text()
            .is_some_and(|request| request != original)
    }));
    let calls = fs::read_to_string(&f.log).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.starts_with("pr create "))
            .count(),
        1
    );
}

#[test]
fn existing_pr_requires_explicit_canonical_number_and_pr_mode() {
    let f = TargetMoveFixture::new(1, false);
    for args in [
        vec!["--existing-pr", "0", "--pr", "--head-branch", "feature"],
        vec!["--existing-pr", "07", "--pr", "--head-branch", "feature"],
        vec!["--existing-pr", "7", "--head-branch", "feature"],
        vec!["--existing-pr", "7", "--pr"],
    ] {
        assert_ne!(f.land(&args).0, 0, "{args:?}");
    }
}

#[test]
fn target_moved_while_waiting_for_active_refuses_before_gate() {
    let f = TargetMoveFixture::new(1, false);
    gh_land_receipt(&f.iso, &f.repo, "fixture", "", "");
    let root = f.iso.home.path().join(".local/state/oh-my-setting/land");
    let directory = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
    fs::remove_file(directory.join("fixture")).unwrap();
    let mut settings = oms_lock::Settings::from_env().unwrap();
    settings.home = f.iso.home.path().into();
    settings.temp_dir = f.iso.tmp.clone();
    settings.cwd = f.repo.clone();
    settings.search_path = f.iso.bin.clone().into_os_string();
    settings.lock_dir = None;
    settings.mode = oms_lock::Mode::Mkdir;
    let guard = oms_lock::Lock::for_file(&directory.join("active"), settings)
        .unwrap()
        .try_acquire()
        .unwrap();
    let git = f.iso.bin.join("git");
    let script = fs::read_to_string(&git).unwrap().replace(
        "case \"$a\" in ls-remote|push|fetch)",
        &format!(
            r#"case "$a" in
    ls-remote)
        if [ ! -f "$HOME/captured-target" ]; then
            result=$('{real_git}' -c 'url.{bare}.insteadOf=https://github.com/owner/moving.git' "$@") || exit $?
            : > "$HOME/captured-target"
            while [ ! -f "$HOME/return-target" ]; do read -r -t 0.01 _ || :; done
            printf '%s\n' "$result"
            : > "$HOME/returned-target"
            exit 0
        fi ;;
    push) : > "$HOME/push-called" ;;
    esac
    case "$a" in ls-remote|push|fetch)"#,
            real_git = which("git").display(),
            bare = f.bare.display(),
        ),
    );
    fs::write(&git, script).unwrap();
    let wait = |name: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !f.iso.home.path().join(name).exists() {
            assert!(std::time::Instant::now() < deadline, "missing {name}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let result = std::thread::scope(|scope| {
        let running = scope.spawn(|| f.land(&["--ci-wait", "0"]));
        wait("captured-target");
        f.advance_target();
        fs::write(f.iso.home.path().join("return-target"), "").unwrap();
        wait("returned-target");
        guard.release().unwrap();
        running.join().unwrap()
    });
    assert_eq!(result.0, 2, "{result:?}");
    assert!(
        result.2.contains("remote target changed before push"),
        "{result:?}"
    );
    assert!(!f.iso.home.path().join("land-gates").exists());
    assert!(!f.iso.home.path().join("push-called").exists());
    assert!(!f.log.exists());
    assert_eq!(f.checkout_head(), f.head);
    assert_eq!(f.iso.git_out(&f.repo, &["status", "--porcelain"]), "");
    assert_eq!(
        fs::read_dir(&directory)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
            .count(),
        0
    );
}

#[test]
fn target_moved_during_ci_gates_and_merges_the_successor() {
    let f = TargetMoveFixture::new(1, false);
    // Move the target in the final CI sample, after the writer reacquires its lock.
    f.advance_during_ci(2);
    let result = f.land(&["--merge"]);
    assert_eq!(result.0, 0, "{result:?}");
    let head = f.checkout_head();
    let tip = &f.tips[0];
    f.assert_parents(&head, &f.head, tip);
    f.assert_gates(&[&f.head, &f.base, &head, tip]);
    f.assert_ci_and_merge(&[&f.head, &f.head, &head, &head], Some(&head));
    assert_eq!(
        fs::read_to_string(f.iso.home.path().join("merge-hooks")).unwrap(),
        "merge hook ran\n"
    );
    assert!(
        result.1.starts_with(&format!(
            "land: target moved; merged {tip} into feature as {head} (update 1 of 2)\n"
        )),
        "{result:?}"
    );
    assert!(result.1.contains("merged PR #7"), "{result:?}");

    let old = f.receipt(&f.head);
    let new = f.receipt(&head);
    assert_eq!(old.get("state").text(), Some("superseded"));
    assert_eq!(new.get("state").text(), Some("passed"));
    let stamp = old.get("request").text().unwrap();
    let successor = new.get("request");
    assert_eq!(old.get("successor_request"), successor);
    let evidence = new.get("target_update");
    assert_eq!(old.get("superseding_update"), evidence);
    assert_eq!(evidence.get("commit").text(), Some(head.as_str()));
    assert_eq!(
        evidence.get("parents").array(),
        [f.head.clone().into(), tip.clone().into()]
    );
    assert_eq!(evidence.get("predecessor_request").text(), Some(stamp));
    let request = ["--reviewed-head", &f.head, "--request", stamp, "--json"];
    let waited = f
        .iso
        .run("land", &f.repo, &[&["wait"][..], &request].concat());
    assert_eq!(waited.0, 0, "{waited:?}");
    let observed = V::parse(waited.1.as_bytes()).unwrap();
    assert_eq!(observed.get("event").text(), Some("terminal"));
    assert_eq!(observed.get("receipt_state").text(), Some("superseded"));
    assert_eq!(observed.get("successor_request"), successor);
    let reconciled = f
        .iso
        .run("land", &f.repo, &[&["reconcile"][..], &request].concat());
    assert_eq!(reconciled.0, 1, "{reconciled:?}");
    let observed = V::parse(reconciled.1.as_bytes()).unwrap();
    assert_eq!(observed.get("verdict").text(), Some("superseded"));
    assert_eq!(observed.get("successor_request"), successor);
    f.iso.git(&f.repo, &["checkout", "-q", "--detach", &f.head]);
    let status = f.iso.run("land", &f.repo, &["status"]);
    assert_eq!(status.0, 1, "{status:?}");
    assert!(
        status.1.contains("superseded") && status.1.contains(successor.text().unwrap()),
        "{status:?}"
    );
}

#[test]
fn target_moved_before_push_updates_before_the_only_ci_round() {
    let f = TargetMoveFixture::new(1, false);
    f.advance_target();
    let result = f.land(&["--merge"]);
    assert_eq!(result.0, 0, "{result:?}");
    let head = f.checkout_head();
    let tip = &f.tips[0];
    f.assert_parents(&head, &f.head, tip);
    f.assert_gates(&[&head, tip]);
    f.assert_ci_and_merge(&[&head, &head], Some(&head));
    let calls = fs::read_to_string(&f.log).unwrap();
    assert!(
        calls
            .lines()
            .any(|line| line.starts_with("pr create ") && line.contains("--title feat: fixture")),
        "{calls}"
    );
    let old = f.receipt(&f.head);
    assert_eq!(old.get("state").text(), Some("superseded"));
    assert_eq!(old.get("gate").get("rc").text(), Some("pending"));
    assert_eq!(
        old.get("successor_request"),
        f.receipt(&head).get("request")
    );
}

#[test]
fn target_update_after_publish_only_merges_successor() {
    let f = TargetMoveFixture::new(1, false);
    let published = f.land(&[]);
    assert_eq!(published.0, 0, "{published:?}");
    let old = f.receipt(&f.head);
    assert_eq!(old.get("state").text(), Some("awaiting-merge"));
    assert_eq!(old.get("merge").get("state").text(), Some("not-requested"));
    f.advance_target();
    let result = f.land(&["--merge"]);
    assert_eq!(result.0, 0, "{result:?}");
    let head = f.checkout_head();
    let tip = &f.tips[0];
    f.assert_parents(&head, &f.head, tip);
    f.assert_gates(&[&f.head, &f.base, &head, tip]);
    f.assert_ci_and_merge(&[&f.head, &head, &head], Some(&head));
    let old = f.receipt(&f.head);
    let successor = f.receipt(&head);
    assert_eq!(old.get("state").text(), Some("superseded"));
    assert_eq!(old.get("successor_request"), successor.get("request"));
    assert_eq!(successor.get("state").text(), Some("passed"));
}

#[test]
fn externally_merged_pr_preserves_awaiting_receipt() {
    let f = TargetMoveFixture::new(1, false);
    let published = f.land(&[]);
    assert_eq!(published.0, 0, "{published:?}");
    let directory = fs::read_dir(f.iso.home.path().join(".local/state/oh-my-setting/land"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let receipt = fs::read_dir(directory)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let script = fs::read_to_string(&f.gh).unwrap().replace(
        "\"pr view\")",
        "\"pr view\")\n    if [[ \"$*\" == *'--json state' ]]; then echo '{\"state\":\"MERGED\"}'; exit 0; fi",
    );
    fs::write(&f.gh, script).unwrap();
    f.advance_target();
    // Any receipt that recorded the PR, not only awaiting-merge, belongs to reconcile.
    for state in ["awaiting-merge", "running", "failed"] {
        let mut row = V::parse(&fs::read(&receipt).unwrap()).unwrap();
        row.set("state", state);
        row.set("pr_number", 7usize);
        row.set("merge", obj([("state", "not-requested".into())]));
        let original = row.json(false).unwrap();
        fs::write(&receipt, &original).unwrap();
        let result = f.land(&["--pr", "--merge"]);
        assert_refused(&result, "use land reconcile");
        assert_eq!(fs::read(&receipt).unwrap(), original, "{state}");
        assert_eq!(f.checkout_head(), f.head, "{state}");
    }
}

#[test]
fn target_update_interruption_preserves_exit_code() {
    let f = TargetMoveFixture::new(1, false);
    f.advance_target();
    let hook = f.repo.join(".git/hooks/pre-merge-commit");
    fs::write(
        &hook,
        format!(
            "#!{}\nprintf x > \"$HOME/interrupt-update\"\nwhile :; do :; done\n",
            which("bash").display()
        ),
    )
    .unwrap();
    let result = f.land(&["--pr", "--merge"]);
    assert_eq!(result.0, 130, "{result:?}");
    assert_eq!(f.checkout_head(), f.head);
}

#[test]
fn retry_gate_sees_observed_target_in_tracking_ref() {
    let f = TargetMoveFixture::new(1, false);
    f.advance_target();
    fs::remove_file(f.repo.join(".git/hooks/pre-merge-commit")).unwrap();
    f.iso.git(
        &f.repo,
        &["fetch", "-q", f.bare.to_str().unwrap(), &f.tips[0]],
    );
    f.iso
        .git(&f.repo, &["merge", "--no-edit", "--no-ff", &f.tips[0]]);
    let head = f.checkout_head();
    let _ = f.land(&["--merge"]);
    f.assert_gates(&[&head, &f.tips[0]]);
}

#[test]
fn target_update_preserves_completed_receipt() {
    let f = TargetMoveFixture::new(1, false);
    let first = f.land(&["--merge"]);
    assert_eq!(first.0, 0, "{first:?}");
    let receipt = f.receipt(&f.head);
    let calls = fs::read(&f.log).unwrap();
    // The retry returns the recorded merge instead of updating the target.
    let retry = f.land(&["--merge"]);
    assert_eq!(retry.0, 0, "{retry:?}");
    assert!(
        retry.1.contains("land: already recorded: merged PR"),
        "{retry:?}"
    );
    assert_eq!(f.checkout_head(), f.head);
    assert_eq!(f.receipt(&f.head), receipt);
    assert_eq!(fs::read(&f.log).unwrap(), calls);
    // A completed merge that is not replayed still refuses the target update.
    let path = fs::read_dir(f.iso.home.path().join(".local/state/oh-my-setting/land"))
        .unwrap()
        .flat_map(|d| fs::read_dir(d.unwrap().path()).unwrap())
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.extension().is_some_and(|e| e == "json")
                && p.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with(&f.head)
        })
        .unwrap();
    let mut failed = receipt.clone();
    failed.set("state", "failed");
    fs::write(&path, failed.json(false).unwrap()).unwrap();
    let declined = f.land(&["--merge"]);
    assert_ne!(declined.0, 0, "{declined:?}");
    assert!(
        declined
            .2
            .contains("existing receipt records a completed or requested merge"),
        "{declined:?}"
    );
    assert_eq!(f.checkout_head(), f.head);
    assert_eq!(f.receipt(&f.head), failed);
    assert_eq!(fs::read(&f.log).unwrap(), calls);
}

#[test]
fn target_update_refuses_ignored_collision() {
    let f = TargetMoveFixture::new(1, false);
    f.advance_target();
    fs::write(f.repo.join(".git/info/exclude"), "target.txt\n").unwrap();
    fs::write(f.repo.join("target.txt"), "local data\n").unwrap();
    let result = f.land(&["--pr", "--merge"]);
    assert_ne!(result.0, 0, "{result:?}");
    assert_eq!(f.checkout_head(), f.head);
    assert_eq!(
        fs::read(f.repo.join("target.txt")).unwrap(),
        b"local data\n"
    );
    assert!(!f.log.exists());
    let directory = f.iso.home.path().join(".local/state/oh-my-setting/land");
    let rows = fs::read_dir(directory)
        .unwrap()
        .flat_map(|d| fs::read_dir(d.unwrap().path()).unwrap())
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .count();
    assert_eq!(rows, 0, "refusal left a receipt");
}

#[test]
fn default_pr_mode_attempts_target_update() {
    let f = TargetMoveFixture::new(1, false);
    f.advance_target();
    fs::write(f.repo.join(".git/info/exclude"), "target.txt\n").unwrap();
    fs::write(f.repo.join("target.txt"), "local data\n").unwrap();
    let result = f.land(&["--merge"]);
    assert_refused(
        &result,
        "target update would overwrite an untracked or ignored path",
    );
    assert_eq!(f.checkout_head(), f.head);
}

#[test]
fn target_update_on_target_branch_requires_explicit_head_branch() {
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(&f.repo, &["checkout", "-q", "-B", "main"]);
    f.advance_target();
    let result = f.land(&["--merge"]);
    assert_ne!(result.0, 0, "{result:?}");
    assert_eq!(f.checkout_head(), f.head);
    assert!(!f.log.exists());
}

#[test]
fn target_moved_with_conflicts_aborts_and_restores_the_checkout() {
    let f = TargetMoveFixture::new(1, true);
    f.advance_target();
    let tree = f.iso.git_out(&f.repo, &["write-tree"]);
    let index = f.repo.join(".git/index");
    let index_before = fs::read(&index).unwrap();
    let file = f.repo.join("a.txt");
    let file_before = fs::read(&file).unwrap();
    let result = f.land(&["--merge"]);
    assert_refused(
        &result,
        "remote target is not an ancestor. Fetch the target",
    );
    assert!(
        !result.2.contains("rollback could not be verified"),
        "{result:?}"
    );
    assert_eq!(f.checkout_head(), f.head);
    assert_eq!(fs::read(&index).unwrap(), index_before);
    assert_eq!(f.iso.git_out(&f.repo, &["write-tree"]), tree);
    assert_eq!(fs::read(&file).unwrap(), file_before);
    let merge_head = f.repo.join(".git/MERGE_HEAD");
    assert!(!merge_head.exists());
    assert!(!f.log.exists());
    assert!(!f.iso.home.path().join("land-gates").exists());

    let leftover = command_output(
        f.iso
            .command(&f.repo)
            .args(["merge", "--no-ff", &f.tips[0]]),
    )
    .unwrap();
    assert!(!leftover.status.success());
    let saved = fs::read(&merge_head).unwrap();
    let result = f.land(&["--merge"]);
    assert_refused(&result, "run git merge --abort");
    assert_eq!(fs::read(merge_head).unwrap(), saved);
}

#[test]
fn target_moved_three_times_stops_after_two_updates() {
    let f = TargetMoveFixture::new(3, false);
    f.advance_during_ci(1);
    let result = f.land(&["--merge", "--merge-method", "merge"]);
    assert_eq!(result.0, 2, "{result:?}");
    assert!(
        result
            .2
            .contains("target moved during CI; final observation withheld")
            && result.2.contains("target kept moving"),
        "{result:?}"
    );
    let head = f.checkout_head();
    let first = f.iso.git_out(&f.repo, &["rev-parse", "HEAD^1"]);
    f.assert_parents(&first, &f.head, &f.tips[0]);
    f.assert_parents(&head, &first, &f.tips[1]);
    f.assert_gates(&[&f.head, &f.base, &first, &f.tips[0], &head, &f.tips[1]]);
    f.assert_ci_and_merge(&[&f.head, &first, &head], None);
    assert_eq!(
        result.1.matches("land: target moved; merged ").count(),
        2,
        "{result:?}"
    );
    assert!(result.1.contains("(update 2 of 2)"), "{result:?}");
    assert_eq!(
        f.iso.git_out(&f.bare, &["rev-parse", "refs/heads/main"]),
        f.tips[2]
    );
    let original = f.receipt(&f.head);
    let middle = f.receipt(&first);
    let last = f.receipt(&head);
    assert_eq!(original.get("state").text(), Some("superseded"));
    assert_eq!(original.get("successor_request"), middle.get("request"));
    assert_eq!(middle.get("state").text(), Some("superseded"));
    assert_eq!(middle.get("successor_request"), last.get("request"));
    assert_ne!(last.get("state").text(), Some("passed"));
    assert!(!last.has("successor_request"));
}

#[test]
fn target_moved_keeps_rebase_and_publish_only_refusals() {
    for options in [&[][..], &["--merge", "--merge-method", "rebase"]] {
        let f = TargetMoveFixture::new(1, false);
        f.advance_during_ci(1);
        let result = f.land(options);
        assert_eq!(
            result,
            (2, String::new(), "error: target moved during CI; final observation withheld. Fetch the target, merge it into the PR branch and rerun land with the same head branch so CI checks the combined tree\n".into())
        );
        f.assert_ci_and_merge(&[&f.head], None);
        assert_eq!(f.checkout_head(), f.head);
        let result = f.land(options);
        assert_eq!(
            result,
            (2, String::new(), "error: remote target is not an ancestor. Fetch the target and merge it into your PR branch, then rerun land with the same head branch.\n".into())
        );
        assert_eq!(f.receipt(&f.head).get("state").text(), Some("running"));
    }
}

#[test]
fn land_to_github_opens_a_pr_and_merges_only_with_merge() {
    check_publish_then_merge(false, false);
    check_publish_then_merge(false, true);
    check_same_head_recovery_keeps_the_original_gate_base();
    check_existing_head_uses_filtered_push_without_push_record();
}

#[cfg(target_os = "linux")]
#[test]
fn released_flock_allows_the_same_published_request_to_merge() {
    check_publish_then_merge(true, false);
}

fn check_existing_head_uses_filtered_push_without_push_record() {
    let iso = Isolated::new();
    let (repo, bare) = iso.with_github_remote("pr");
    let head = iso.commit_as(
        &repo,
        "feat.txt",
        "feat\n",
        &[
            "feat: Add Feature X, now!",
            "Test CI for an already published head.",
        ],
    );
    let base = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
    let branch = "refs/heads/oms/feat/add-feature-x-now";
    iso.git(
        &repo,
        &["push", bare.to_str().unwrap(), &format!("HEAD:{branch}")],
    );
    let (gh, log) = iso.fake_gh(&bare, "success");
    for marker in [
        "gh.pr.empty-filter",
        "gh.pr.pushci",
        "gh.pr.first-push-empty",
    ] {
        fs::write(iso.home.path().join(marker), "").unwrap();
    }
    let env = [("OMS_GH_BIN", gh.to_str().unwrap())];
    let r = iso.run_with_services(
        "land",
        &repo,
        &[
            "--gate",
            "true",
            "--ignore-siblings",
            "--no-update",
            "--ci-wait",
            "30",
        ],
        &env,
    );
    assert_eq!(r.0, 0, "{r:?}");
    assert!(r.1.contains("CI success; not merged"), "{r:?}");
    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    let receipt = V::parse(status.as_bytes()).unwrap();
    assert_eq!(receipt.get("sha").text(), Some(head.as_str()));
    assert!(!receipt.get("push").has("base"));
    assert_eq!(receipt.get("ci").get("run_id"), &98usize.into());
    let calls = fs::read_to_string(log).unwrap();
    assert!(iso.home.path().join("gh.pr.first-push-observed").is_file());
    let observed = calls
        .lines()
        .filter_map(|line| {
            if line.starts_with("run list ") {
                if line.contains("--event pull_request") {
                    return Some("pull_request");
                }
                if line.contains("--event push") {
                    return Some("push");
                }
            }
            line.starts_with("run view 98 ").then_some("view")
        })
        .collect::<Vec<_>>();
    assert_eq!(
        observed,
        ["pull_request", "push", "pull_request", "push", "view"],
        "{calls}"
    );
    assert!(
        !calls.contains("actions/workflows/test.yml/runs?per_page=30"),
        "{calls}"
    );
    assert_eq!(iso.git_out(&bare, &["rev-parse", "refs/heads/main"]), base);
}

fn check_same_head_recovery_keeps_the_original_gate_base() {
    let iso = Isolated::new();
    let (repo, bare) = iso.with_github_remote("pr");
    let gate_base = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
    let later_base = iso.commit_file(&repo, "later-base.txt");
    let head = iso.commit_as(
        &repo,
        "feat.txt",
        "feat\n",
        &[
            "feat: Add Feature X, now!",
            "Exercise a retry of this fixed PR head.",
        ],
    );
    assert_ne!(gate_base, later_base);
    assert_eq!(iso.git_out(&repo, &["rev-parse", "HEAD^"]), later_base);
    let (gh, log) = iso.fake_gh(&bare, "success");
    let env = [("OMS_GH_BIN", gh.to_str().unwrap())];
    let gate = r#"bash -c '! test -e "$HOME/gate-ran" && git rev-parse refs/remotes/origin/main > "$HOME/gate-ran"'"#;
    let args = [
        "--gate",
        gate,
        "--ignore-siblings",
        "--no-update",
        "--ci-wait",
        "1",
    ];
    let receipt = || {
        let (code, out, err) = iso.run("land", &repo, &["status", "--json"]);
        assert_eq!(code, 0, "{err}");
        V::parse(out.as_bytes()).unwrap()
    };
    let first = iso.run_with_services("land", &repo, &args, &env);
    assert_eq!(first.0, 0, "{first:?}");
    let original = receipt();
    assert_eq!(original.get("sha").text(), Some(head.as_str()));
    assert_eq!(
        original.get("gate").get("base").text(),
        Some(gate_base.as_str())
    );
    assert_eq!(
        original.get("push").get("base").text(),
        Some(gate_base.as_str())
    );

    // The already tested feature head contains the new target. Rewinding the
    // published branch to that target forces an ordinary re-push of the same head.
    let branch = "refs/heads/oms/feat/add-feature-x-now";
    let target_ref = format!("{later_base}:refs/heads/main");
    iso.git(&repo, &["push", bare.to_str().unwrap(), &target_ref]);
    iso.git(&bare, &["update-ref", branch, &later_base]);
    fs::write(iso.home.path().join("gh.pr.empty-filter"), "").unwrap();

    // The fake API now supplies an exact success against the new target, and
    // the push receipt is replaced with that base. Neither retry can use it.
    for _ in 0..2 {
        let before = fs::read_to_string(&log).unwrap().len();
        let retry = iso.run_with_services("land", &repo, &args, &env);
        let calls = fs::read_to_string(&log).unwrap();
        let retry_calls = &calls[before..];
        assert!(
            retry_calls.contains("--event pull_request"),
            "{retry_calls}"
        );
        assert!(retry_calls.contains("--event push"), "{retry_calls}");
        assert_ne!(retry.0, 0, "{retry:?}");
        assert!(
            format!("{}{}", retry.1, retry.2)
                .contains("CI pending; pull request left open and unmerged"),
            "{retry:?}"
        );
        let current = receipt();
        assert_eq!(current.get("request"), original.get("request"));
        assert_eq!(current.get("gate"), original.get("gate"));
        assert_eq!(
            current.get("push").get("base").text(),
            Some(later_base.as_str())
        );
        assert_eq!(current.get("ci").get("conclusion").text(), Some("pending"));
        assert_eq!(iso.git_out(&bare, &["rev-parse", branch]), head);
        assert_eq!(
            iso.git_out(&bare, &["rev-parse", "refs/heads/main"]),
            later_base
        );
    }
    assert_eq!(
        fs::read_to_string(iso.home.path().join("gate-ran"))
            .unwrap()
            .trim(),
        gate_base
    );
    let calls = fs::read_to_string(log).expect("same-head replay gh log");
    assert_eq!(calls.matches("pr create").count(), 1, "{calls}");
    assert!(!calls.contains("pr merge"), "{calls}");
    assert!(
        !calls.contains("actions/workflows/test.yml/runs?per_page=30"),
        "{calls}"
    );
}

fn check_publish_then_merge(flock: bool, recover_ci: bool) {
    let iso = Isolated::new();
    if flock {
        std::os::unix::fs::symlink(which("flock"), iso.bin.join("flock")).unwrap();
    }
    let (repo, bare) = iso.with_github_remote("pr");
    let stale_base = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
    if recover_ci {
        let new_base = iso.commit_file(&repo, "new-base.txt");
        iso.git(
            &repo,
            &["push", bare.to_str().unwrap(), "HEAD:refs/heads/main"],
        );
        assert_ne!(new_base, stale_base);
    }
    let head = iso.commit_as(
        &repo,
        "feat.txt",
        "feat\n",
        &["feat: Add Feature X, now!", "Users asked for X."],
    );
    let main_before = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
    let (gh, log) = iso.fake_gh(&bare, "success");
    let env = [("OMS_GH_BIN", gh.to_str().unwrap())];
    // the gate passes once only, so a resumed land must reuse its result
    let gate = r#"bash -c '! test -e "$HOME/gate-ran" && : > "$HOME/gate-ran"'"#;
    let args = ["--gate", gate, "--ignore-siblings", "--no-update"];
    if recover_ci {
        fs::write(iso.home.path().join("gh.pr.empty-filter"), "").unwrap();
        // Both REST responses agree on an older real base; the already
        // admitted target is newer. No successful attempt may be inspected.
        let stale = iso.home.path().join("gh.pr.stale-ci-base");
        fs::write(&stale, format!("{stale_base}\n")).unwrap();
        let r = iso.run_with_services("land", &repo, &args, &env);
        assert_ne!(r.0, 0, "{r:?}");
        assert!(
            format!("{}{}", r.1, r.2)
                .contains("recovered CI base differs from the admitted target"),
            "{r:?}"
        );
        let calls = fs::read_to_string(&log).expect("gh log for stale base");
        assert!(calls.contains("actions/workflows/test.yml/runs?per_page=30"));
        assert!(calls.contains("pulls/7"));
        assert!(!calls.contains("/attempts/"), "{calls}");
        assert!(!calls.contains("pr merge"), "{calls}");
        assert_eq!(
            iso.git_out(&bare, &["rev-parse", "refs/heads/main"]),
            main_before
        );
        fs::remove_file(stale).unwrap();
        for (flag, refusal) in [
            (
                "missing-ci-job-status",
                "unbound or incomplete recovered CI jobs",
            ),
            (
                "newer-ci-run",
                "recovered workflow winner changed during observation",
            ),
        ] {
            let marker = iso.home.path().join(format!("gh.pr.{flag}"));
            let jobs_observed = iso.home.path().join("gh.pr.ci-jobs-observed");
            if jobs_observed.exists() {
                fs::remove_file(&jobs_observed).unwrap();
            }
            fs::write(&marker, "").unwrap();
            let r = iso.run_with_services("land", &repo, &args, &env);
            assert_ne!(r.0, 0, "{r:?}");
            assert!(format!("{}{}", r.1, r.2).contains(refusal), "{r:?}");
            assert!(jobs_observed.exists(), "{r:?}");
            let calls = fs::read_to_string(&log).expect("gh log for refused recovery");
            assert!(!calls.contains("pr merge"), "{calls}");
            assert_eq!(
                iso.git_out(&bare, &["rev-parse", "refs/heads/main"]),
                main_before
            );
            fs::remove_file(marker).unwrap();
        }
        // Cancellation during exact-PR recovery is not an unknown CI result.
        let cancel = iso.home.path().join("gh.pr.cancel-recovery");
        fs::write(&cancel, "").unwrap();
        let r = iso.run_with_services("land", &repo, &args, &env);
        assert_eq!(r.0, 130, "{r:?}");
        assert!(!format!("{}{}", r.1, r.2).contains("CI unknown"), "{r:?}");
        let calls = fs::read_to_string(&log).expect("gh log for cancelled recovery");
        assert!(!calls.contains("pr merge"), "{calls}");
        assert_eq!(
            iso.git_out(&bare, &["rev-parse", "refs/heads/main"]),
            main_before
        );
        fs::remove_file(cancel).unwrap();
    }
    // the default on a GitHub destination opens a PR and never merges
    let r = iso.run_with_services("land", &repo, &args, &env);
    assert_eq!(r.0, 0, "{r:?}");
    assert!(
        r.1.contains("pull request #7 open: https://example.invalid/pull/7; CI success; not merged \u{2014} pass --merge only when the user asked to merge"),
        "{r:?}"
    );
    assert_eq!(
        iso.git_out(&bare, &["rev-parse", "refs/heads/main"]),
        main_before
    );
    let branch = "refs/heads/oms/feat/add-feature-x-now";
    assert_eq!(iso.git_out(&bare, &["rev-parse", branch]), head);
    let calls = fs::read_to_string(&log).expect("gh log");
    assert!(
        calls.contains("pr create") && !calls.contains("pr merge"),
        "{calls}"
    );
    assert_eq!(
        calls.contains("actions/workflows/test.yml/runs?per_page=30"),
        recover_ci,
        "{calls}"
    );
    assert_eq!(
        calls.contains("actions/runs/99/attempts/1/jobs?per_page=100"),
        recover_ci,
        "{calls}"
    );
    assert_eq!(calls.contains("run view 99 "), !recover_ci, "{calls}");
    let body = fs::read_to_string(iso.home.path().join("gh.pr.body")).expect("PR body");
    let short = iso.git_out(&repo, &["rev-parse", "--short", "HEAD"]);
    assert_eq!(
        body,
        format!(
            "## Summary\n- {short} feat: Add Feature X, now!\n\n## Motivation\nUsers asked for X.\n\n## Verification\n- Local gate `{gate}` passed (scope unknown) on exact head {head}\n- `oms land` checks CI on this exact head; merge only with explicit `--merge`\n"
        )
    );
    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    for needle in [
        "\"state\": \"awaiting-merge\"",
        "\"reason\": \"awaiting-merge\"",
    ] {
        assert!(status.contains(needle), "{needle}: {status}");
    }
    if recover_ci {
        let receipt = V::parse(status.as_bytes()).unwrap();
        assert_eq!(
            receipt.get("gate").get("base").text(),
            Some(main_before.as_str())
        );
        assert_eq!(
            receipt.get("push").get("base").text(),
            Some(main_before.as_str())
        );
        fs::write(iso.home.path().join("gh.pr.draft"), "true\n").unwrap();
    }
    // --merge (any method) resumes the same receipt and merges after exact-SHA CI.
    // A shared checkout with a tracked edit is not synced; the land still passes
    // and reports the refusal.
    let shared = iso.home.path().join("shared");
    iso.git(
        iso.home.path(),
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            shared.to_str().unwrap(),
        ],
    );
    let tracked = iso.git_out(&shared, &["ls-files"]);
    let tracked = shared.join(tracked.lines().next().expect("tracked file"));
    let original = fs::read(&tracked).unwrap();
    fs::write(&tracked, b"local edit\n").unwrap();
    fs::write(shared.join("untracked-note"), b"other tool\n").unwrap();
    let mut merge = vec!["--merge", "--merge-method", "merge"];
    if !flock {
        merge.extend(["--sync-shared", shared.to_str().unwrap()]);
    }
    let r = iso.run_with_services("land", &repo, &[&args[..], &merge].concat(), &env);
    assert_eq!(r.0, 0, "{r:?}");
    assert!(r.1.contains("merged PR #7 (merge)"), "{r:?}");
    if recover_ci {
        let calls = fs::read_to_string(&log).expect("gh log after merge");
        let ready = calls.find("pr ready ").unwrap();
        let after_ready = &calls[ready..];
        let ready_observation = after_ready
            .find("actions/runs/99/attempts/1/jobs?per_page=100")
            .unwrap();
        assert!(
            ready_observation < after_ready.find("pr merge ").unwrap(),
            "{calls}"
        );
    }
    if !flock {
        assert!(
            r.2.contains("land: sync refused: tracked worktree"),
            "{r:?}"
        );
        // A staged change is refused even when the worktree matches HEAD;
        // untracked files alone do not block the fast-forward.
        iso.git(&shared, &["add", "--", tracked.to_str().unwrap()]);
        fs::write(&tracked, original).unwrap();
        iso.git(&repo, &["push", "-q", "origin", "HEAD:main"]);
        let staged = iso.run_with_services("sync-shared", &shared, &[], &[]);
        assert_ne!(staged.0, 0, "{staged:?}");
        assert!(staged.2.contains("index changed"), "{staged:?}");
        iso.git(&shared, &["reset", "-q"]);
        let synced = iso.run_with_services("sync-shared", &shared, &[], &[]);
        assert_eq!(synced.0, 0, "{synced:?}");
        assert_eq!(iso.git_out(&shared, &["rev-parse", "HEAD"]), head);
        assert!(shared.join("untracked-note").exists());
    }
    let calls = fs::read_to_string(log).expect("gh log");
    let ci = calls
        .rfind(&format!("--commit {head} --event pull_request"))
        .expect("exact-SHA CI query");
    let merge = calls
        .find(&format!(
            "pr merge 7 --repo github.com/owner/pr --merge --delete-branch --match-head-commit {head}"
        ))
        .expect("pr merge");
    assert!(
        ci < merge && calls.matches("pr create").count() == 1,
        "{calls}"
    );
    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    for needle in [
        "\"mode\": \"pr\"",
        "\"head_branch\": \"oms/feat/add-feature-x-now\"",
        "\"pr_number\": 7",
        "\"state\": \"passed\"",
        "\"state\": \"MERGED\"",
    ] {
        assert!(status.contains(needle), "{needle}: {status}");
    }
    // the resumed merge keeps the first run's push row, which plan completion
    // reads as the landed range
    let row = V::parse(status.as_bytes()).expect("status json");
    assert_eq!(row.get("push").get("rc"), &0usize.into(), "{status}");
    assert_eq!(row.get("push").get("moved"), &1usize.into(), "{status}");
    assert_eq!(
        row.get("push").get("base").text(),
        Some(main_before.as_str())
    );
    let merged = row.get("merge").get("commit").text().unwrap_or_default();
    assert!(
        merged.len() == 40 && merged.bytes().all(|b| b.is_ascii_hexdigit()),
        "{status}"
    );
}

#[test]
fn pr_ci_yields_to_an_independent_land_and_fences_its_receipt() {
    use std::time::{Duration, Instant};
    let scenarios = [
        "unchanged",
        "receipt-changed",
        "head-moved",
        "target-moved",
        "interrupted",
        "legacy-writer",
        "pr-gone",
        #[cfg(target_os = "linux")]
        "flock-interrupted",
    ];
    // A rerun after the observed green only matters when a merge would follow.
    let cases = scenarios
        .map(|s| (false, s))
        .into_iter()
        .chain(scenarios.map(|s| (true, s)))
        .chain(
            [
                "rerun-pending",
                "rerun-failed",
                "detail-pending",
                "detail-failed",
                "detail-unavailable",
                "detail-malformed",
                "late-target",
                "late-sibling",
                "wait-busy",
                "late-receipt",
            ]
            .map(|s| (true, s)),
        );
    for (merge, scenario) in cases {
        let iso = Isolated::new();
        let flock = scenario == "flock-interrupted";
        let interrupted = flock || scenario == "interrupted";
        if flock {
            std::os::unix::fs::symlink(which("flock"), iso.bin.join("flock")).unwrap();
        }
        let (state, bare) = iso.with_remote("ci-concurrent");
        let a = if matches!(scenario, "late-sibling" | "wait-busy") {
            let pid = std::process::id().to_string();
            let (code, out, err) =
                iso.run("scratch-worktree", &state, &["add", "--owner-pid", &pid]);
            assert_eq!(code, 0, "{err}");
            PathBuf::from(out.trim())
        } else {
            state.clone()
        };
        let b = iso.home.path().join("checkout-b");
        iso.git(
            &a,
            &["worktree", "add", "-q", "-b", "b", b.to_str().unwrap()],
        );
        iso.git(&a, &["checkout", "-qb", "a"]);
        let head = iso.commit_file(&a, "a.txt");
        let independent = iso.commit_file(&b, "b.txt");
        let (gh_a, log) = iso.fake_gh(&bare, "success");
        let original = fs::read_to_string(&gh_a).unwrap();
        let gh_b = iso.home.path().join("gh-b");
        fs::write(
            &gh_b,
            original
                .replace("gh.pr", "gh.pr-b")
                .replace("\"number\":7", "\"number\":8")
                .replace("pull/7", "pull/8"),
        )
        .unwrap();
        fs::set_permissions(&gh_b, fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(which("sleep"), iso.bin.join("sleep")).unwrap();
        let gh_a_script = original
            .replace(
                "\"pr list\")",
                r#""pr list")
    if [ -f "$HOME/pr-gone" ]; then echo '[]'; exit 0; fi
"#,
            )
            .replace(
                "\"run view\")",
                r#""run view")
    if [ -f "$HOME/detail-observed" ] && [ -f "$HOME/detail" ]; then
        IFS= read -r detail < "$HOME/detail"
        if [ "$detail" = unavailable ]; then exit 1; fi
        if [ "$detail" = move ]; then
            IFS= read -r oid < "$HOME/independent-oid"
            IFS= read -r remote < "$HOME/fixture-remote"
            git --git-dir="$remote" update-ref refs/heads/main "$oid" || exit 1
        else
            printf '%s\n' "$detail"
            exit 0
        fi
    fi
    : > "$HOME/detail-observed"
"#,
            );
        fs::write(
            &gh_a,
            gh_a_script.replace(
                "\"run list\")",
                r#""run list")
    if [ -f "$HOME/observed" ] && [ -f "$HOME/rerun" ]; then
        IFS= read -r verdict < "$HOME/rerun"
        printf '[{"databaseId":99,%s,"headSha":"%s"}]\n' "$verdict" "$commit"
        exit 0
    fi
    if [ -f "$HOME/observed" ] && [ -f "$HOME/tamper" ]; then
        # Changed after writer reentry: only the merge-request CAS can see it.
        IFS= read -r target < "$HOME/tamper"
        printf ' ' >> "$target"
        printf '[{"databaseId":99,"status":"completed","conclusion":"success","headSha":"%s"}]\n' "$commit"
        exit 0
    fi
    : > "$HOME/observing"
    for ((tick=0; tick < 500; tick++)); do
        [ ! -f "$HOME/release-ci" ] || break
        sleep 0.025
    done
    [ -f "$HOME/release-ci" ] || exit 1
    : > "$HOME/observed"
"#,
            ),
        )
        .unwrap();
        let publish = [
            "--pr",
            "--why",
            "fixture",
            "--gate",
            "true",
            "--no-update",
            "--ignore-siblings",
        ];
        let merging = [publish.as_slice(), &["--merge"]].concat();
        let guarded = merging
            .iter()
            .copied()
            .filter(|s| *s != "--ignore-siblings")
            .collect::<Vec<_>>();
        let args = if matches!(scenario, "late-sibling" | "wait-busy" | "late-receipt") {
            guarded.as_slice()
        } else if merge {
            merging.as_slice()
        } else {
            publish.as_slice()
        };
        let main_before = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
        if merge && scenario == "unchanged" {
            fs::write(iso.home.path().join("gh.pr.squash"), b"").unwrap();
        }
        let cancel = iso.home.path().join("interrupt");
        let mut env = vec![
            ("OMS_GH_BIN", gh_a.to_str().unwrap()),
            ("OMS_LOCK_TIMEOUT", "2"),
        ];
        let checks = iso.home.path().join("final-sibling-checks");
        if merge && matches!(scenario, "late-sibling" | "late-receipt" | "unchanged") {
            env.push(("OMS_CT_SIBLING_CHECKS", checks.to_str().unwrap()));
            if scenario != "late-receipt" {
                env.push(("OMS_CT_LATE_SIBLING", state.to_str().unwrap()));
            }
        }
        let wait_marker = iso.home.path().join("sibling-wait-marker");
        if scenario == "wait-busy" {
            env.push(("OMS_CT_WAIT_BUSY", wait_marker.to_str().unwrap()));
        }
        if interrupted {
            env.push(("OMS_CT_INTERRUPT_AT", cancel.to_str().unwrap()));
        }
        std::thread::scope(|scope| {
            let running = scope.spawn(|| iso.run_with_services("land", &a, args, &env));
            let start = Instant::now();
            while !iso.home.path().join("observing").exists() {
                assert!(
                    start.elapsed() < Duration::from_secs(10) && !running.is_finished(),
                    "publisher did not enter CI observation"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            let status = iso.run("land", &a, &["status", "--json", "--active-exit"]);
            assert_eq!(status.0, if flock { 4 } else { 0 }, "{status:?}");
            let row = V::parse(status.1.as_bytes()).unwrap();
            assert_eq!(row.get("pr_number"), &7usize.into());
            let stamp = row.get("request").text().unwrap();
            let directory = fs::read_dir(iso.home.path().join(".local/state/oh-my-setting/land"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let receipt = directory.join(format!("{stamp}.json"));
            let mut expected = fs::read(&receipt).unwrap();
            let observed = iso.run(
                "land",
                &a,
                &[
                    "wait",
                    "--reviewed-head",
                    &head,
                    "--request",
                    stamp,
                    "--json",
                ],
            );
            let result = V::parse(observed.1.as_bytes()).unwrap();
            assert_eq!(result.get("activity").text(), Some("held"));
            assert_eq!(result.get("phase").text(), Some("pr-recorded"));
            let duplicate = iso.run_with_services("land", &a, &merging, &env);
            assert_eq!(duplicate.0, 75, "{duplicate:?}");
            assert_eq!(fs::read(&receipt).unwrap(), expected);
            let mut legacy_guard = None;
            if scenario == "unchanged" {
                let other = iso.run_with_services(
                    "land",
                    &b,
                    &publish,
                    &[
                        ("OMS_GH_BIN", gh_b.to_str().unwrap()),
                        ("OMS_LOCK_TIMEOUT", "2"),
                    ],
                );
                assert_eq!(other.0, 0, "{other:?}");
                assert!(other.1.contains("pull request #8 open"));
                assert_eq!(fs::read(&receipt).unwrap(), expected);
            } else if scenario == "receipt-changed" {
                expected.push(b' ');
                fs::write(&receipt, &expected).unwrap();
            } else if interrupted {
                fs::write(&cancel, b"").unwrap();
            } else if scenario == "pr-gone" {
                fs::write(iso.home.path().join("pr-gone"), b"").unwrap();
            } else if scenario == "late-receipt" {
                let path = format!("{}\n", receipt.display());
                fs::write(iso.home.path().join("tamper"), path).unwrap();
                expected.push(b' ');
            } else if let Some(kind) = scenario.strip_prefix("rerun-") {
                let verdict = if kind == "pending" {
                    "\"status\":\"in_progress\",\"conclusion\":\"\""
                } else {
                    "\"status\":\"completed\",\"conclusion\":\"failure\""
                };
                fs::write(iso.home.path().join("rerun"), format!("{verdict}\n")).unwrap();
            } else if let Some(kind) = scenario.strip_prefix("detail-") {
                let response = match kind {
                    "pending" => {
                        format!(r#"{{"headSha":"{head}","status":"in_progress","conclusion":""}}"#)
                    }
                    "failed" => format!(
                        r#"{{"headSha":"{head}","status":"completed","conclusion":"failure"}}"#
                    ),
                    "malformed" => format!(
                        r#"{{"headSha":"{head}","status":"completed","conclusion":"success","jobs":[{{}}]}}"#
                    ),
                    _ => "unavailable".to_owned(),
                };
                fs::write(iso.home.path().join("detail"), format!("{response}\n")).unwrap();
            } else if matches!(scenario, "target-moved" | "late-target") {
                // The independent commit exists in B but is not on the bare mirror yet.
                iso.git(&b, &["push", "-q", "origin", "HEAD:refs/heads/b"]);
                if scenario == "target-moved" {
                    iso.git(&bare, &["update-ref", "refs/heads/main", &independent]);
                } else {
                    fs::write(iso.home.path().join("detail"), b"move\n").unwrap();
                    fs::write(
                        iso.home.path().join("independent-oid"),
                        format!("{independent}\n"),
                    )
                    .unwrap();
                    fs::write(
                        iso.home.path().join("fixture-remote"),
                        format!("{}\n", bare.display()),
                    )
                    .unwrap();
                }
            } else if scenario == "head-moved" {
                iso.git(&bare, &["update-ref", "refs/heads/a", "refs/heads/main"]);
            } else if scenario == "legacy-writer" {
                // Previous versions take active first, publish their holder, then
                // must take the receipt lock before gate/push/PR/merge.
                let mut settings = oms_lock::Settings::from_env().unwrap();
                settings.home = iso.home.path().into();
                settings.temp_dir = iso.tmp.clone();
                settings.cwd = a.clone();
                settings.search_path = iso.bin.clone().into_os_string();
                settings.lock_dir = None;
                settings.mode = oms_lock::Mode::Mkdir;
                let global =
                    oms_lock::Lock::for_file(&directory.join("active"), settings.clone()).unwrap();
                legacy_guard = Some(global.try_acquire().unwrap());
                fs::write(
                    directory.join("active-holder"),
                    fs::read(directory.join(format!("{stamp}.ci-holder"))).unwrap(),
                )
                .unwrap();
                let legacy_write = oms_lock::Lock::for_file(&receipt, settings)
                    .unwrap()
                    .try_acquire();
                assert!(matches!(legacy_write, Err(oms_lock::Error::Busy)));
            }
            if !interrupted {
                fs::write(iso.home.path().join("release-ci"), b"").unwrap();
            }
            let final_result = running.join().unwrap();
            let context = format!("merge={merge} {scenario}: {final_result:?}");
            let merges = || {
                fs::read_to_string(&log)
                    .unwrap()
                    .lines()
                    .filter(|l| l.starts_with("pr merge"))
                    .count()
            };
            if merge {
                match scenario {
                    "late-sibling" => {
                        assert_ne!(a, state);
                        assert_eq!(
                            fs::read_to_string(&checks).unwrap(),
                            format!("{}\n{}\n", a.display(), state.display())
                        );
                        assert_eq!(final_result.0, 75, "{context}");
                    }
                    "late-receipt" => assert_eq!(
                        fs::read_to_string(&checks).unwrap(),
                        format!("{}\n", a.display())
                    ),
                    "unchanged" => assert!(!checks.exists(), "--ignore-siblings scanned a root"),
                    _ => {}
                }
            }
            if scenario == "unchanged" {
                assert_eq!(final_result.0, 0, "{context}");
                let done = if merge {
                    "merged PR #7"
                } else {
                    "CI success; not merged"
                };
                assert!(final_result.1.contains(done), "{context}");
                let row = V::parse(&fs::read(&receipt).unwrap()).unwrap();
                assert_eq!(
                    row.get("ci").get("scope").text(),
                    Some("unknown"),
                    "{context}"
                );

                assert_eq!(merges(), usize::from(merge), "{context}");
            } else if matches!(scenario, "late-sibling" | "wait-busy") {
                assert_eq!(final_result.0, 75, "{context}");
                let before = V::parse(&expected).unwrap();
                let row = V::parse(&fs::read(&receipt).unwrap()).unwrap();
                assert_eq!(row.get("request").text(), Some(stamp), "{context}");
                assert_eq!(row.get("pr_number"), &7usize.into(), "{context}");
                assert_eq!(row.get("head_branch").text(), Some("a"), "{context}");
                assert_eq!(row.get("sha").text(), Some(head.as_str()), "{context}");
                for field in ["pr_url", "gate", "push"] {
                    assert!(before.has(field), "missing {field} in {context}");
                    assert_eq!(row.get(field), before.get(field), "{field} {context}");
                }
                assert_eq!(row.get("state").text(), Some("awaiting-merge"), "{context}");
                let ci = row.get("ci");
                assert_eq!(ci.get("conclusion").text(), Some("success"), "{context}");
                assert_eq!(ci.get("run_id"), &99usize.into(), "{context}");
                assert_eq!(
                    row.get("merge").get("state").text(),
                    Some("not-requested"),
                    "{context}"
                );
                let update = row.get("update");
                assert_eq!(update.get("rc").text(), Some("skipped"), "{context}");
                assert_eq!(
                    update.get("reason").text(),
                    Some("sibling-busy"),
                    "{context}"
                );
                assert!(final_result.1.contains("merge deferred"), "{context}");
                assert_eq!(merges(), 0, "{context}");
                assert_eq!(
                    iso.git_out(&bare, &["rev-parse", "refs/heads/a"]),
                    head,
                    "{context}"
                );
            } else if scenario.starts_with("rerun-") || scenario.starts_with("detail-") {
                assert_eq!(final_result.0, 1, "{context}");
                let row = V::parse(&fs::read(&receipt).unwrap()).unwrap();
                assert_eq!(row.get("state").text(), Some("failed"), "{context}");
                let conclusion = match scenario.split_once('-').unwrap().1 {
                    "failed" => "failure",
                    "pending" => "pending",
                    _ => "unknown",
                };
                assert_eq!(row.get("ci").get("conclusion").text(), Some(conclusion));
                assert!(!row.has("merge"), "{context}");
                assert_eq!(row.get("update").get("reason").text(), Some("not-reached"));
                assert_eq!(merges(), 0, "{context}");
            } else {
                assert_ne!(final_result.0, 0, "{context}");
                assert_eq!(fs::read(&receipt).unwrap(), expected, "{context}");
                assert_eq!(merges(), 0, "{context}");
                if interrupted {
                    assert_eq!(final_result.0, 130, "{context}");
                    fs::write(iso.home.path().join("release-ci"), b"").unwrap();
                    let resume = iso.run_with_services("land", &a, args, &env[..2]);
                    assert_eq!(resume.0, 0, "{resume:?}");
                    let resumed = V::parse(&fs::read(&receipt).unwrap()).unwrap();
                    assert_eq!(resumed.get("request").text(), Some(stamp));
                    let state = if merge { "passed" } else { "awaiting-merge" };
                    assert_eq!(resumed.get("state").text(), Some(state));
                    assert_eq!(merges(), usize::from(merge), "{context}");
                }
                if legacy_guard.is_some() {
                    assert_eq!(final_result.0, 75, "{context}");
                }
            }
            let target = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
            if merge && scenario == "unchanged" {
                assert_ne!(target, main_before);
                assert_eq!(iso.git_out(&bare, &["rev-parse", "main^"]), main_before);
                assert_eq!(
                    iso.git_out(&bare, &["rev-parse", "main^{tree}"]),
                    iso.git_out(&a, &["rev-parse", "HEAD^{tree}"])
                );
            } else if matches!(scenario, "target-moved" | "late-target") {
                assert!(
                    final_result.2.contains("merge it into the PR branch"),
                    "{context}"
                );
                assert_eq!(target, independent);
                assert_eq!(iso.git_out(&bare, &["rev-parse", "refs/heads/a"]), head);
            } else {
                assert_eq!(target, main_before);
            }
            let calls = fs::read_to_string(&log).unwrap();
            assert_eq!(
                calls.lines().filter(|l| l.starts_with("pr create")).count(),
                if scenario == "unchanged" { 2 } else { 1 }
            );
            if merge && scenario == "unchanged" {
                // B published while A was still observing, before A merged.
                assert!(calls.rfind("pr create").unwrap() < calls.find("pr merge 7").unwrap());
            }
        });
    }
}

#[test]
fn land_pr_refuses_to_merge_after_failed_ci_or_onto_the_target() {
    let iso = Isolated::new();
    let (repo, bare) = iso.with_remote("prfail");
    iso.git(&repo, &["checkout", "-q", "-b", "feat"]);
    iso.commit_file(&repo, "feat.txt");
    let (gh, log) = iso.fake_gh(&bare, "failure");
    let env = [("OMS_GH_BIN", gh.to_str().unwrap())];
    let args = ["--pr", "--gate", "true", "--ignore-siblings", "--no-update"];
    // a subject-only commit carries no motivation; refused before the gate
    let r = iso.run_with_services("land", &repo, &args, &env);
    assert_refused(
        &r,
        "a pull request needs a motivation: pass --why TEXT or write a commit body",
    );
    let args = [&args[..], &["--why", "fixture"]].concat();
    let create_err = iso.home.path().join("gh.pr.create-err");
    fs::write(
        &create_err,
        format!(
            "\\x1b[31mGraphQL: pull request create failed\\x1b[0m\\n{}\n",
            "detail ".repeat(90)
        ),
    )
    .unwrap();
    let r = iso.run_with_services("land", &repo, &args, &env);
    assert_eq!(r.0, 1, "{r:?}");
    assert!(
        r.1.contains(
            "branch pushed; pull request creation failed (gh exit 1); see receipt pr_create"
        ),
        "{r:?}"
    );
    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    let row = V::parse(status.as_bytes()).expect("status json");
    assert_eq!(row.get("state").text(), Some("failed"), "{status}");
    assert_eq!(
        row.get("pr_create").get("rc"),
        &V::Num("1".into()),
        "{status}"
    );
    assert_eq!(row.get("pr_create").get("rc").py(), "1", "{status}");
    let pr_err = row
        .get("pr_create")
        .get("error")
        .text()
        .expect("pr_create.error");
    assert!(
        pr_err.starts_with("[31mGraphQL: pull request create failed[0m detail"),
        "{pr_err}"
    );
    assert!(
        !pr_err.is_empty() && pr_err.len() <= 500 && !pr_err.chars().any(char::is_control),
        "{pr_err}"
    );
    let create_calls = fs::read_to_string(&log).expect("gh log");
    assert_eq!(
        create_calls
            .lines()
            .filter(|l| l.starts_with("pr list "))
            .count(),
        2,
        "{create_calls}"
    );
    fs::write(
        &create_err,
        format!("auth={}67890abcdef1234567890\n", concat!("gh", "p_12345")),
    )
    .unwrap();
    let r = iso.run_with_services("land", &repo, &args, &env);
    assert_eq!(r.0, 1, "{r:?}");
    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    let row = V::parse(status.as_bytes()).expect("status json");
    assert_eq!(
        row.get("pr_create").get("error").text(),
        Some("[redacted]"),
        "{status}"
    );
    fs::remove_file(&create_err).unwrap();
    let r = iso.run_with_services("land", &repo, &[&args[..], &["--merge"]].concat(), &env);
    assert_eq!(r.0, 1, "{r:?}");
    assert!(r.1.contains("CI failure"), "{r:?}");
    let calls = fs::read_to_string(log).expect("gh log");
    assert!(
        calls.contains("pr create") && !calls.contains("pr merge"),
        "{calls}"
    );
    // the target is never a PR head, explicitly or by environment default
    let r = iso.run_with_services(
        "land",
        &repo,
        &[&args[..], &["--head-branch", "main"]].concat(),
        &env,
    );
    assert_refused(&r, "PR head branch must differ from the target branch");
    let r = iso.run_with_services(
        "land",
        &repo,
        &[&args[..], &["--merge", "--ci-wait", "0"]].concat(),
        &env,
    );
    assert_refused(&r, "--merge needs --ci-wait above zero");
    // shared sync and receipt handoff act only after a real merge
    let r = iso.run_with_services(
        "land",
        &repo,
        &[&args[..], &["--sync-shared", "shared"]].concat(),
        &env,
    );
    assert_refused(&r, "need --merge in pull-request mode");
    let r = iso.run_env(
        "land",
        &repo,
        &["--gate", "true"],
        &[("OMS_LAND_MODE", "auto")],
    );
    assert_refused(&r, "OMS_LAND_MODE must be pr or direct");
}

#[test]
fn land_rejects_a_foreign_or_mismatched_pr_before_binding_its_receipt() {
    let iso = Isolated::new();
    let (repo, bare) = iso.with_remote("pr-identity");
    iso.git(&repo, &["checkout", "-qb", "candidate"]);
    iso.commit_file(&repo, "candidate.txt");
    let (gh, log) = iso.fake_gh(&bare, "success");
    let original = fs::read_to_string(&gh).unwrap();
    fs::write(iso.home.path().join("gh.pr"), b"").unwrap();
    for (field, replacement) in [
        (
            r#""isCrossRepository":false"#,
            r#""isCrossRepository":true"#,
        ),
        (r#""headRefName":"%s""#, r#""headRefName":"other-%s""#),
        (r#""baseRefName":"%s""#, r#""baseRefName":"other-%s""#),
    ] {
        assert!(original.contains(field));
        fs::write(&gh, original.replace(field, replacement)).unwrap();
        let result = iso.run_with_services(
            "land",
            &repo,
            &[
                "--pr",
                "--merge",
                "--why",
                "fixture",
                "--gate",
                "true",
                "--ignore-siblings",
                "--no-update",
            ],
            &[("OMS_GH_BIN", gh.to_str().unwrap())],
        );
        assert_refused(&result, "open PR does not match");
        let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
        let row = V::parse(status.as_bytes()).unwrap();
        assert!(!row.has("pr_number") && !row.has("pr_url") && !row.has("merge"));
    }
    let calls = fs::read_to_string(log).unwrap();
    assert!(
        !calls.contains("pr merge") && !calls.contains("run list") && !calls.contains("pr create")
    );
}

#[test]
fn land_pr_refuses_diverged_remote_branch_and_ci_wait_zero_leaves_pr_open() {
    let iso = Isolated::new();
    let (repo, bare) = iso.with_remote("prdiv");
    iso.git(&repo, &["checkout", "-q", "-b", "other"]);
    iso.commit_file(&repo, "other.txt");
    iso.git(&repo, &["push", "-q", "origin", "other:refs/heads/feat"]);
    iso.git(&repo, &["checkout", "-q", "main"]);
    iso.git(&repo, &["checkout", "-q", "-b", "feat"]);
    let head = iso.commit_file(&repo, "feat.txt");
    let (gh, log) = iso.fake_gh(&bare, "success");
    let env = [("OMS_GH_BIN", gh.to_str().unwrap())];
    let args = [
        "--pr",
        "--why",
        "fixture",
        "--gate",
        r#"bash -c 'git rev-parse HEAD >> "$HOME/gated-pr-heads"'"#,
        "--ignore-siblings",
        "--no-update",
    ];
    let r = iso.run_with_services("land", &repo, &[&args[..], &["--merge"]].concat(), &env);
    assert_eq!(r.0, 1, "{r:?}");
    assert!(
        r.1.contains("diverged") && r.1.contains("merge the existing remote PR head"),
        "{r:?}"
    );
    assert_ne!(iso.git_out(&bare, &["rev-parse", "refs/heads/feat"]), head);
    iso.git(&bare, &["update-ref", "-d", "refs/heads/feat"]);
    let create_err = iso.home.path().join("gh.pr.create-err");
    let create_succeeds = iso.home.path().join("gh.pr.create-succeeds");
    fs::write(&create_err, "post-create timeout\n").unwrap();
    fs::write(&create_succeeds, "").unwrap();
    let r = iso.run_with_services(
        "land",
        &repo,
        &[&args[..], &["--ci-wait", "0"]].concat(),
        &env,
    );
    fs::remove_file(&create_err).unwrap();
    fs::remove_file(&create_succeeds).unwrap();
    assert_eq!(r.0, 0, "{r:?}");
    assert!(r.1.contains("CI skipped; not merged"), "{r:?}");
    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    let row = V::parse(status.as_bytes()).expect("status json");
    assert_eq!(row.get("pr_number"), &7usize.into(), "{status}");
    assert!(!row.has("pr_create"), "{status}");
    let calls = fs::read_to_string(&log).expect("gh log");
    assert!(
        calls.contains("pr create --repo")
            && calls.contains("--head feat --title")
            && !calls.contains("pr merge"),
        "{calls}"
    );

    iso.git(&repo, &["checkout", "-q", "main"]);
    let target = iso.commit_file(&repo, "upstream.txt");
    iso.git(&repo, &["push", "-q", "origin", "main"]);
    iso.git(&repo, &["checkout", "-q", "feat"]);
    iso.commit_file(&repo, "pr-fix.txt");
    let gated = iso.home.path().join("gated-pr-heads");
    let original_gates = fs::read_to_string(&gated).unwrap();
    assert_eq!(original_gates.lines().collect::<Vec<_>>(), [head.as_str()]);
    let stale = iso.run_with_services("land", &repo, &args, &env);
    assert_refused(&stale, "merge it into your PR branch");
    assert_eq!(fs::read_to_string(&gated).unwrap(), original_gates);
    assert_eq!(fs::read_to_string(&log).unwrap(), calls);
    assert_eq!(iso.git_out(&bare, &["rev-parse", "refs/heads/feat"]), head);

    iso.git(&repo, &["fetch", "-q", "origin"]);
    iso.git(&repo, &["merge", "--no-edit", "origin/main"]);
    let updated = iso.git_out(&repo, &["rev-parse", "HEAD"]);
    let r = iso.run_with_services("land", &repo, &args, &env);
    assert_eq!(r.0, 0, "{r:?}");
    assert!(
        r.1.contains("pull request #7 open") && r.1.contains("CI success"),
        "{r:?}"
    );
    assert_eq!(
        iso.git_out(&bare, &["rev-parse", "refs/heads/main"]),
        target
    );
    assert_eq!(
        iso.git_out(&bare, &["rev-parse", "refs/heads/feat"]),
        updated
    );
    iso.git(&bare, &["merge-base", "--is-ancestor", &head, &updated]);
    assert_eq!(
        fs::read_to_string(&gated)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [head.as_str(), updated.as_str()]
    );
    let calls = fs::read_to_string(log).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|l| l.starts_with("pr create "))
            .count(),
        1
    );
    assert!(!calls.contains("pr merge"));
}

#[test]
fn land_reconcile_observes_a_merged_pr_after_the_target_moved_and_writes_nothing() {
    check_read_only_reconciliation(false);
}

#[test]
fn land_reconcile_observes_a_squash_during_publish_only_ci_without_finishing_its_receipt() {
    check_read_only_reconciliation(true);
}

fn check_read_only_reconciliation(squash_during_ci: bool) {
    let iso = Isolated::new();
    let (repo, bare) = iso.with_github_remote("recon");
    let head = iso.commit_as(&repo, "feat.txt", "feat\n", &["feat: recover", "Reason."]);
    let main_before = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
    let (gh, log) = iso.fake_gh(&bare, "success");
    let public = "https://github.com/owner/recon.git";
    iso.use_canonical_github_transport(&repo, &bare, public);
    std::os::unix::fs::symlink(which("cat"), iso.bin.join("cat")).unwrap();
    let fake = fs::read_to_string(&gh)
        .unwrap()
        .replace(
            "https://example.invalid/pull/7",
            "https://github.com/owner/recon/pull/7",
        )
        .replace(
            "case \"$1 $2\" in",
            r#"case "$1 $2" in
  "api --method")
     case "${!#}" in
       repos/owner/recon/actions/workflows/test.yml/runs*event=pull_request*) cat "$HOME/gh.run";;
       repos/owner/recon/actions/runs/99/attempts/1/jobs*) cat "$HOME/gh.jobs";;
       repos/owner/recon/pulls*) cat "$HOME/gh.pulls";;
       *) exit 1;;
     esac ;;"#,
        );
    let fake = if squash_during_ci {
        fake.replace(
            "\"run list\")",
            &format!(r#""run list")
                if [ ! -f "$HOME/squashed" ]; then
                    git --git-dir='{bare}' update-ref refs/heads/main "$(squash "$commit^{{tree}}")" || exit 1
                    : > "$HOME/squashed"
                fi"#, bare = bare.display()),
        )
    } else {
        fake
    };
    fs::write(&gh, fake).unwrap();
    let env = [("OMS_GH_BIN", gh.to_str().unwrap())];
    let args = ["--gate", "true", "--ignore-siblings", "--no-update"];
    let r = iso.run_with_services("land", &repo, &args, &env);
    if squash_during_ci {
        assert_refused(&r, "target moved during CI");
    } else {
        assert_eq!(r.0, 0, "{r:?}");
    }
    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    let receipt = V::parse(status.as_bytes()).expect("status json");
    let (code, observed, err) = iso.run(
        "land",
        &repo,
        &[
            "wait",
            "--reviewed-head",
            &head,
            "--request",
            receipt.get("request").text().unwrap(),
            "--json",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let observed = V::parse(observed.as_bytes()).unwrap();
    assert_eq!(
        observed.get("receipt_state").text(),
        Some(if squash_during_ci {
            "running"
        } else {
            "awaiting-merge"
        })
    );
    assert_eq!(observed.get("phase").text(), Some("pr-recorded"));
    let branch = receipt.get("head_branch").text().unwrap().to_owned();
    // main moved, then the PR merged with exactly the reviewed tree (PR 469 pattern)
    let commit = |tree: &str, parent: &str, msg: &str| {
        iso.git_out(
            &bare,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.invalid",
                "commit-tree",
                tree,
                "-p",
                parent,
                "-m",
                msg,
            ],
        )
    };
    let moved = commit(&format!("{main_before}^{{tree}}"), &main_before, "moved");
    let merge = if squash_during_ci {
        iso.git_out(&bare, &["rev-parse", "refs/heads/main"])
    } else {
        let merge = commit(&format!("{head}^{{tree}}"), &moved, "squash");
        iso.git(&bare, &["update-ref", "refs/heads/main", &merge]);
        merge
    };
    iso.git(&repo, &["fetch", "-q", "origin", "main"]);
    strip_group_world_write(&repo);
    let home = iso.home.path();
    let view = |state: &str, head: &str, cross: bool, merge: &str| {
        fs::write(
            home.join("gh.pr.view"),
            format!(
                r#"{{"number":7,"state":"{state}","url":"https://github.com/owner/recon/pull/7","statusCheckRollup":[{{"__typename":"CheckRun","name":"gate","conclusion":"SUCCESS","detailsUrl":"https://github.com/owner/recon/actions/runs/99/job/101"}}],"headRefOid":"{head}","headRefName":"{branch}","baseRefName":"main","isCrossRepository":{cross},"mergeCommit":{{"oid":"{merge}"}}}}"#
            ),
        )
        .expect("view");
    };
    let job_id = 101;
    let prefix = "https://github.com/owner/recon/actions/runs/99/job";
    let run = format!(
        r#"{{"workflow_runs":[{{"id":99,"run_attempt":1,"head_sha":"{head}","head_branch":"{branch}","status":"completed","conclusion":"success","event":"pull_request","path":".github/workflows/test.yml","repository":{{"full_name":"owner/recon","id":11}},"head_repository":{{"full_name":"owner/recon","id":11}},"pull_requests":[]}}]}}"#
    );
    let pulls = format!(
        r#"[{{"number":7,"head":{{"sha":"{head}","ref":"{branch}","repo":{{"full_name":"owner/recon"}}}},"base":{{"ref":"main","repo":{{"full_name":"owner/recon"}}}}}}]"#
    );
    let jobs = ["gate","lint","focused","native (ubuntu-latest, copy)"].iter().enumerate().map(|(n,name)| {
        let id=job_id+n;
        format!(r#"{{"id":{id},"run_id":99,"run_attempt":1,"head_sha":"{head}","status":"completed","name":"{name}","conclusion":"success","html_url":"{prefix}/{id}"}}"#)
    }).collect::<Vec<_>>().join(",");
    let jobs = format!(r#"{{"total_count":4,"jobs":[{jobs}]}}"#);
    fs::write(home.join("gh.run"), &run).unwrap();
    fs::write(home.join("gh.jobs"), &jobs).unwrap();
    fs::write(home.join("gh.pulls"), &pulls).unwrap();
    view("MERGED", &head, false, &merge);
    let reconcile = |extra: &[&str]| {
        let mut a = vec!["reconcile", "--reviewed-head", head.as_str(), "--json"];
        a.extend(extra);
        let r = iso.run_with_services("land", &repo, &a, &env);
        (r.0, V::parse(r.1.as_bytes()).unwrap_or(V::Null), r)
    };
    let observed = || {
        (
            iso.run("land", &repo, &["status", "--json"]).1,
            iso.git_out(&repo, &["for-each-ref"]),
            iso.git_out(&bare, &["for-each-ref"]),
            iso.git_out(&repo, &["status", "--porcelain"]),
        )
    };
    let before = observed();
    // the existing delivery path still refuses the moved target
    let r = iso.run_with_services("land", &repo, &args, &env);
    assert_ne!(r.0, 0, "{r:?}");
    assert!(r.2.contains("remote target is not an ancestor"), "{r:?}");
    let (code, row, r) = reconcile(&[]);
    assert_eq!(code, 0, "{r:?}");
    assert_eq!(row.get("verdict").text(), Some("verified"), "{r:?}");
    assert_eq!(row.get("reason").text(), Some("same-tree"), "{r:?}");
    assert_eq!(row.get("writes").text(), Some("none"), "{r:?}");
    assert_eq!(
        row.get("merge_commit").text(),
        Some(merge.as_str()),
        "{r:?}"
    );
    assert_eq!(observed(), before);
    if squash_during_ci {
        let stamp = receipt.get("request").text().unwrap();
        let directory = fs::read_dir(home.join(".local/state/oh-my-setting/land"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let path = directory.join(format!("{stamp}.json"));
        let raw = fs::read(&path).unwrap();
        assert_eq!(reconcile(&["--request", stamp]).0, 0);
        assert_eq!(fs::read(&path).unwrap(), raw);
        let mut partial = V::parse(&raw).unwrap();
        partial.set("push", obj([("rc", "pending".into())]));
        fs::write(&path, partial.json(false).unwrap()).unwrap();
        assert_eq!(
            reconcile(&[]).1.get("reason").text(),
            Some("receipt-identity-mismatch")
        );
        assert!(!fs::read_to_string(&log).unwrap().contains("pr merge"));
        return;
    }
    for (what, reason, setup) in [
        ("foreign", "pr-foreign-repository", 0),
        ("moved head", "pr-head-moved", 1),
        ("open", "pr-not-merged", 2),
    ] {
        match setup {
            0 => view("MERGED", &head, true, &merge),
            1 => view("MERGED", &merge, false, &merge),
            _ => view("OPEN", &head, false, &merge),
        }
        let (code, row, r) = reconcile(&[]);
        assert_eq!(code, 1, "{what}: {r:?}");
        assert_eq!(row.get("verdict").text(), Some("refused"), "{what}: {r:?}");
        assert_eq!(row.get("reason").text(), Some(reason), "{what}: {r:?}");
    }
    view("MERGED", &head, false, &merge);
    // a conflicting or stale request selection and extra authority are refused
    let stale = format!("{head}-{}", "0".repeat(24));
    let (code, row, r) = reconcile(&["--request", &stale]);
    assert_eq!(
        (code, row.get("verdict").text()),
        (1, Some("refused")),
        "{r:?}"
    );
    let r = iso.run_with_services(
        "land",
        &repo,
        &["reconcile", "--reviewed-head", &head, "--merge"],
        &env,
    );
    assert_eq!(r.0, 2, "{r:?}");
    let association = format!(
        r#"[{{"number":7,"head":{{"sha":"{head}","ref":"{branch}","repo":{{"id":11}}}},"base":{{"ref":"main","repo":{{"id":11}}}}}}]"#
    );
    let linked = run.replace("[]", &association);
    fs::write(home.join("gh.run"), &linked).unwrap();
    fs::remove_file(home.join("gh.pulls")).unwrap();
    assert_eq!(reconcile(&[]).1.get("reason").text(), Some("same-tree"));
    fs::write(
        home.join("gh.run"),
        linked.replace("\"number\":7", "\"number\":8"),
    )
    .unwrap();
    assert_eq!(
        reconcile(&[]).1.get("reason").text(),
        Some("pr-ci-unverified")
    );
    fs::write(home.join("gh.pulls"), &pulls).unwrap();
    fs::write(home.join("gh.run"), &run).unwrap();
    for (name, original, altered) in [
        ("gh.run", &run, run.replace("pull_request\"", "push\"")),
        ("gh.run", &run, run.replace("test.yml", "other.yml")),
        ("gh.run", &run, run.replace("owner/recon", "outside/recon")),
        ("gh.jobs", &jobs, jobs.replace("job/101", "job/999")),
        (
            "gh.jobs",
            &jobs,
            jobs.replace("run_attempt\":1", "run_attempt\":2"),
        ),
        (
            "gh.pulls",
            &pulls,
            format!("[{0},{0}]", &pulls[1..pulls.len() - 1]),
        ),
    ] {
        fs::write(home.join(name), altered).unwrap();
        let (code, row, r) = reconcile(&[]);
        assert_eq!(
            (code, row.get("reason").text()),
            (1, Some("pr-ci-unverified")),
            "{r:?}"
        );
        fs::write(home.join(name), original).unwrap();
    }
    fs::write(home.join("gh.run"), run.replace("success", "cancelled")).unwrap();
    assert_eq!(
        reconcile(&[]).1.get("reason").text(),
        Some("pr-ci-not-successful")
    );
    fs::write(home.join("gh.run"), run.replace("completed", "queued")).unwrap();
    assert_eq!(reconcile(&[]).1.get("reason").text(), Some("pr-ci-pending"));
    fs::write(home.join("gh.run"), &run).unwrap();
    assert_eq!(reconcile(&[]).1.get("verdict").text(), Some("verified"));
    assert_eq!(observed(), before);
    iso.git(&repo, &["remote", "set-url", "--push", "origin", public]);
    iso.git(
        &repo,
        &[
            "remote",
            "set-url",
            "--add",
            "--push",
            "origin",
            "https://github.com/other/recon.git",
        ],
    );
    assert_eq!(
        reconcile(&[]).1.get("reason").text(),
        Some("destination-ambiguous")
    );
    iso.git(&repo, &["config", "--unset-all", "remote.origin.pushurl"]);
    let manifest_path = home.join("never-created-receipt");
    let refused = iso.run_with_services(
        "land",
        &repo,
        &[
            "reconcile",
            "--check-manifest",
            "missing",
            "--manifest-receipt",
            manifest_path.to_str().unwrap(),
            "--execute-manifest",
            "--reviewed-head",
            &head,
        ],
        &env,
    );
    assert_eq!(refused.0, 2);
    assert!(!manifest_path.exists());
    // a different merged tree on a moved base cannot be proven by name
    let other = commit(&format!("{main_before}^{{tree}}"), &moved, "other");
    iso.git(&bare, &["update-ref", "refs/heads/main", &other]);
    iso.git(&repo, &["fetch", "-q", "origin", "main"]);
    view("MERGED", &head, false, &other);
    let (code, row, r) = reconcile(&[]);
    assert_eq!(code, 1, "{r:?}");
    assert_eq!(row.get("verdict").text(), Some("unverified"), "{r:?}");
    assert_eq!(
        row.get("reason").text(),
        Some("merged-tree-differs"),
        "{r:?}"
    );
    // An observer cannot substitute a local replacement tree for the GitHub merge.
    iso.git(&repo, &["replace", &other, &head]);
    assert_eq!(
        reconcile(&[]).1.get("reason").text(),
        Some("merged-tree-differs")
    );
    iso.git(&repo, &["replace", "-d", &other]);
    // Matching first parent + a green run cannot certify an unrelated tree.
    let direct = commit(
        &format!("{main_before}^{{tree}}"),
        &main_before,
        "unrelated",
    );
    iso.git(&bare, &["update-ref", "refs/heads/main", &direct]);
    iso.git(&repo, &["fetch", "-q", "origin", "main"]);
    view("MERGED", &head, false, &direct);
    assert_eq!(
        reconcile(&[]).1.get("reason").text(),
        Some("merged-tree-differs")
    );
    // an untrusted receipt is never read
    let found = Command::new("find")
        .args([home.to_str().unwrap(), "-name", &format!("{head}-*.json")])
        .output()
        .expect("find");
    let path = String::from_utf8_lossy(&found.stdout).trim().to_owned();
    assert!(!path.is_empty() && !path.contains('\n'), "{path}");
    let saved = fs::read(&path).unwrap();
    for (field, value) in [("state", "running"), ("repo", "elsewhere")] {
        let mut wrong = V::parse(&saved).unwrap();
        wrong.set(field, value);
        fs::write(&path, wrong.json(false).unwrap()).unwrap();
        assert_eq!(
            reconcile(&[]).1.get("reason").text(),
            Some("receipt-identity-mismatch")
        );
    }
    fs::write(&path, &saved).unwrap();
    let stamp = receipt.get("request").text().unwrap();
    for index in 0..2048 {
        fs::write(
            Path::new(&path)
                .parent()
                .unwrap()
                .join(format!("scan-{index}")),
            [],
        )
        .unwrap();
    }
    assert_eq!(
        reconcile(&[]).1.get("reason").text(),
        Some("receipt-scan-limit-use-request")
    );
    assert_eq!(
        reconcile(&["--request", stamp]).1.get("reason").text(),
        Some("merged-tree-differs")
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).expect("chmod");
    let (code, row, r) = reconcile(&["--request", stamp]);
    assert_eq!(code, 1, "{r:?}");
    assert_eq!(row.get("reason").text(), Some("receipt-untrusted"), "{r:?}");
    let calls = fs::read_to_string(log).expect("gh log");
    assert!(
        !calls.contains("pr merge") && calls.matches("pr create").count() == 1,
        "{calls}"
    );
}

#[test]
fn land_reconcile_verifies_existing_pr_receipt_and_refuses_wrong_or_malformed_pin() {
    let iso = Isolated::new();
    let (repo, bare) = iso.with_github_remote("recon");
    let main_before = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
    iso.git(&repo, &["checkout", "-qb", "feature"]);
    iso.git(&repo, &["push", "-q", "origin", "HEAD:refs/heads/feature"]);
    let head = iso.commit_as(&repo, "feat.txt", "feat\n", &["feat: recover", "Reason."]);
    let (gh, log) = iso.fake_gh(&bare, "success");
    let public = "https://github.com/owner/recon.git";
    iso.use_canonical_github_transport(&repo, &bare, public);
    std::os::unix::fs::symlink(which("cat"), iso.bin.join("cat")).unwrap();
    let fake = fs::read_to_string(&gh)
        .unwrap()
        .replace(
            "https://example.invalid/pull/7",
            "https://github.com/owner/recon/pull/7",
        )
        .replace(
            "case \"$1 $2\" in",
            r#"case "$1 $2" in
  "api --method")
     case "${!#}" in
       repos/owner/recon/actions/workflows/test.yml/runs*event=pull_request*) cat "$HOME/gh.run";;
       repos/owner/recon/actions/runs/99/attempts/1/jobs*) cat "$HOME/gh.jobs";;
       repos/owner/recon/pulls*) cat "$HOME/gh.pulls";;
       *) exit 1;;
     esac ;;"#,
        );
    fs::write(&gh, fake).unwrap();
    let home = iso.home.path();
    fs::write(home.join("gh.pr"), "").unwrap();
    fs::write(home.join("gh.pr.squash"), "").unwrap();
    let env = [("OMS_GH_BIN", gh.to_str().unwrap())];
    let land = iso.run_with_services(
        "land",
        &repo,
        &[
            "--pr",
            "--head-branch",
            "feature",
            "--existing-pr",
            "7",
            "--merge",
            "--gate",
            "true",
            "--ignore-siblings",
            "--no-update",
        ],
        &env,
    );
    assert_eq!(land.0, 0, "{land:?}");

    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    let receipt = V::parse(status.as_bytes()).expect("status json");
    assert_eq!(receipt.get("state").text(), Some("passed"));
    assert_eq!(receipt.get("pr_number"), &7usize.into());
    assert!(!receipt.has("existing_pr"));
    let stamp = receipt.get("request").text().unwrap();

    let merge = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
    iso.git(&repo, &["fetch", "-q", "origin", "main"]);
    strip_group_world_write(&repo);

    let view = |state: &str, view_head: &str, cross: bool, view_merge: &str| {
        fs::write(
            home.join("gh.pr.view"),
            format!(
                r#"{{"number":7,"state":"{state}","url":"https://github.com/owner/recon/pull/7","statusCheckRollup":[{{"__typename":"CheckRun","name":"gate","conclusion":"SUCCESS","detailsUrl":"https://github.com/owner/recon/actions/runs/99/job/101"}}],"headRefOid":"{view_head}","headRefName":"feature","baseRefName":"main","isCrossRepository":{cross},"mergeCommit":{{"oid":"{view_merge}"}}}}"#
            ),
        )
        .expect("view");
    };
    let prefix = "https://github.com/owner/recon/actions/runs/99/job";
    let run = format!(
        r#"{{"workflow_runs":[{{"id":99,"run_attempt":1,"head_sha":"{head}","head_branch":"feature","status":"completed","conclusion":"success","event":"pull_request","path":".github/workflows/test.yml","repository":{{"full_name":"owner/recon","id":11}},"head_repository":{{"full_name":"owner/recon","id":11}},"pull_requests":[]}}]}}"#
    );
    let pulls = format!(
        r#"[{{"number":7,"head":{{"sha":"{head}","ref":"feature","repo":{{"full_name":"owner/recon"}}}},"base":{{"ref":"main","repo":{{"full_name":"owner/recon"}}}}}}]"#
    );
    let jobs = ["gate", "lint", "focused", "native (ubuntu-latest, copy)"]
        .iter()
        .enumerate()
        .map(|(n, name)| {
            let id = 101 + n;
            format!(
                r#"{{"id":{id},"run_id":99,"run_attempt":1,"head_sha":"{head}","status":"completed","name":"{name}","conclusion":"success","html_url":"{prefix}/{id}"}}"#
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let jobs = format!(r#"{{"total_count":4,"jobs":[{jobs}]}}"#);
    fs::write(home.join("gh.run"), &run).unwrap();
    fs::write(home.join("gh.jobs"), &jobs).unwrap();
    fs::write(home.join("gh.pulls"), &pulls).unwrap();
    view("MERGED", &head, false, &merge);

    let reconcile = |extra: &[&str]| {
        let mut a = vec!["reconcile", "--reviewed-head", head.as_str(), "--json"];
        a.extend(extra);
        let r = iso.run_with_services("land", &repo, &a, &env);
        (r.0, V::parse(r.1.as_bytes()).unwrap_or(V::Null), r)
    };
    let observed = || {
        (
            iso.run("land", &repo, &["status", "--json"]).1,
            iso.git_out(&repo, &["for-each-ref"]),
            iso.git_out(&bare, &["for-each-ref"]),
            iso.git_out(&repo, &["status", "--porcelain"]),
        )
    };
    let before = observed();
    let directory = fs::read_dir(home.join(".local/state/oh-my-setting/land"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let path = directory.join(format!("{stamp}.json"));
    let saved = fs::read(&path).unwrap();

    for extra in [&[][..], &["--request", stamp][..]] {
        let (code, row, r) = reconcile(extra);
        assert_eq!(code, 0, "{r:?}");
        assert_eq!(row.get("verdict").text(), Some("verified"), "{r:?}");
        assert_eq!(row.get("reason").text(), Some("same-tree"), "{r:?}");
        assert_eq!(row.get("writes").text(), Some("none"), "{r:?}");
        assert_eq!(
            row.get("merge_commit").text(),
            Some(merge.as_str()),
            "{r:?}"
        );
        assert_eq!(row.get("pr").get("number"), &7usize.into(), "{r:?}");
        assert_eq!(observed(), before);
        assert_eq!(fs::read(&path).unwrap(), saved);
    }

    // Closed and CI-unverified behavior remain preserved on pinned receipts.
    view("CLOSED", &head, false, &merge);
    let (code, row, r) = reconcile(&[]);
    assert_eq!(
        (code, row.get("verdict").text(), row.get("reason").text()),
        (1, Some("refused"), Some("pr-not-merged")),
        "{r:?}"
    );
    view("MERGED", &head, false, &merge);
    fs::write(home.join("gh.run"), run.replace("pull_request\"", "push\"")).unwrap();
    let (code, row, r) = reconcile(&[]);
    assert_eq!(
        (code, row.get("verdict").text(), row.get("reason").text()),
        (1, Some("unverified"), Some("pr-ci-unverified")),
        "{r:?}"
    );
    fs::write(home.join("gh.run"), &run).unwrap();
    assert_eq!(reconcile(&[]).1.get("verdict").text(), Some("verified"));

    // Wrong, missing, or malformed pr_number must refuse before forge proof.
    let log_before = fs::read_to_string(&log).unwrap();
    let mut wrong_pin = V::parse(&saved).unwrap();
    wrong_pin.set("pr_number", 8usize);
    wrong_pin.set("pr_url", "https://github.com/owner/recon/pull/8");
    fs::write(&path, wrong_pin.json(false).unwrap()).unwrap();
    let (code, row, r) = reconcile(&["--request", stamp]);
    assert_eq!(
        (code, row.get("verdict").text(), row.get("reason").text()),
        (1, Some("refused"), Some("request-identity-mismatch")),
        "{r:?}"
    );
    assert_eq!(fs::read_to_string(&log).unwrap(), log_before);

    let mut missing_pin = V::parse(&saved).unwrap();
    if let V::Obj(fields) = &mut missing_pin {
        fields.remove(b"pr_number".as_slice());
    }
    fs::write(&path, missing_pin.json(false).unwrap()).unwrap();
    let (code, row, r) = reconcile(&["--request", stamp]);
    assert_eq!(
        (code, row.get("verdict").text(), row.get("reason").text()),
        (1, Some("refused"), Some("request-identity-mismatch")),
        "{r:?}"
    );
    assert_eq!(fs::read_to_string(&log).unwrap(), log_before);

    for bad_pin in [
        V::from("7"),
        0usize.into(),
        V::Num("-7".into()),
        V::Num("7.0".into()),
        V::Bool(true),
    ] {
        let mut malformed = V::parse(&saved).unwrap();
        malformed.set("pr_number", bad_pin.clone());
        fs::write(&path, malformed.json(false).unwrap()).unwrap();
        let (code, row, r) = reconcile(&["--request", stamp]);
        assert_eq!(
            (code, row.get("verdict").text(), row.get("reason").text()),
            (1, Some("refused"), Some("request-identity-mismatch")),
            "{bad_pin:?}: {r:?}"
        );
        assert_eq!(fs::read_to_string(&log).unwrap(), log_before);
    }

    fs::write(&path, &saved).unwrap();
    assert_eq!(
        reconcile(&["--request", stamp]).1.get("reason").text(),
        Some("same-tree")
    );
    // A pinned push followed by a crash after `merge.requested` is observed,
    // not replayed; GitHub's merged state still has to prove it.
    let mut dispatched = V::parse(&saved).unwrap();
    if let V::Obj(fields) = &mut dispatched {
        fields.remove(b"finished_at".as_slice());
    }
    dispatched.set("state", "running");
    dispatched.set(
        "merge",
        obj([("method", "squash".into()), ("state", "requested".into())]),
    );
    fs::write(&path, dispatched.json(false).unwrap()).unwrap();
    assert_eq!(
        reconcile(&["--request", stamp]).1.get("reason").text(),
        Some("same-tree")
    );
    // A recorded `expected_head` must name the reviewed head, pushed or not.
    let upper = head.to_uppercase();
    for (expected, reason) in [
        (head.as_str(), "same-tree"),
        (upper.as_str(), "same-tree"),
        (main_before.as_str(), "receipt-identity-mismatch"),
    ] {
        let mut row = V::parse(&saved).unwrap();
        row.set("expected_head", expected);
        fs::write(&path, row.json(false).unwrap()).unwrap();
        assert_eq!(
            reconcile(&["--request", stamp]).1.get("reason").text(),
            Some(reason),
            "{expected}"
        );
    }
    fs::write(&path, &saved).unwrap();
    assert_eq!(main_before.len(), head.len());
}

#[test]
fn land_reconcile_superseded_existing_pr_preserves_variant_rules() {
    // Part A: post-open_pr superseded pinned receipt records pr_number and reconciles via same pin.
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(
        &f.repo,
        &[
            "push",
            "-q",
            "origin",
            &format!("{}:refs/heads/feature", f.base),
        ],
    );
    fs::write(f.iso.home.path().join("gh.pr"), "").unwrap();
    f.advance_during_ci(2);
    let landed = f.land(&[
        "--pr",
        "--head-branch",
        "feature",
        "--existing-pr",
        "7",
        "--merge",
    ]);
    assert_eq!(landed.0, 0, "{landed:?}");
    let successor_head = f.checkout_head();
    let old = f.receipt(&f.head);
    let new = f.receipt(&successor_head);
    assert_eq!(old.get("state").text(), Some("superseded"));
    assert_eq!(old.get("pr_number"), &7usize.into());
    assert_eq!(old.get("successor_request"), new.get("request"));

    let stamp = old.get("request").text().unwrap();
    let reconcile_req = [
        "reconcile",
        "--reviewed-head",
        &f.head,
        "--request",
        stamp,
        "--json",
    ];
    let reconciled = f.iso.run("land", &f.repo, &reconcile_req);
    assert_eq!(reconciled.0, 1, "{reconciled:?}");
    let observed = V::parse(reconciled.1.as_bytes()).unwrap();
    assert_eq!(observed.get("verdict").text(), Some("superseded"));
    assert_eq!(observed.get("reason").text(), Some("target-updated"));
    assert_eq!(observed.get("successor_request"), new.get("request"));

    let directory = fs::read_dir(f.iso.home.path().join(".local/state/oh-my-setting/land"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let path = directory.join(format!("{stamp}.json"));
    let saved = fs::read(&path).unwrap();

    let mut wrong_successor = V::parse(&saved).unwrap();
    wrong_successor.set(
        "successor_request",
        format!("{successor_head}-{}", "0".repeat(24)),
    );
    fs::write(&path, wrong_successor.json(false).unwrap()).unwrap();
    let bad_succ = f.iso.run("land", &f.repo, &reconcile_req);
    assert_eq!(bad_succ.0, 1, "{bad_succ:?}");
    assert_eq!(
        V::parse(bad_succ.1.as_bytes())
            .unwrap()
            .get("reason")
            .text(),
        Some("receipt-successor-invalid")
    );

    let mut wrong_pin = V::parse(&saved).unwrap();
    wrong_pin.set("pr_number", 8usize);
    fs::write(&path, wrong_pin.json(false).unwrap()).unwrap();
    let bad_pin = f.iso.run("land", &f.repo, &reconcile_req);
    assert_eq!(bad_pin.0, 1, "{bad_pin:?}");
    assert_eq!(
        V::parse(bad_pin.1.as_bytes()).unwrap().get("reason").text(),
        Some("request-identity-mismatch")
    );

    // Part B: pre-open_pr superseded pinned receipt has no recorded pr_number and refuses fail-closed.
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(
        &f.repo,
        &["push", "-q", "origin", "HEAD:refs/heads/feature"],
    );
    fs::write(f.iso.home.path().join("gh.pr"), "").unwrap();
    f.advance_target();
    let landed = f.land(&[
        "--pr",
        "--head-branch",
        "feature",
        "--existing-pr",
        "7",
        "--merge",
    ]);
    assert_eq!(landed.0, 0, "{landed:?}");
    let old = f.receipt(&f.head);
    assert_eq!(old.get("state").text(), Some("superseded"));
    assert!(!old.has("pr_number"));
    let stamp = old.get("request").text().unwrap();
    let refused = f.iso.run(
        "land",
        &f.repo,
        &[
            "reconcile",
            "--reviewed-head",
            &f.head,
            "--request",
            stamp,
            "--json",
        ],
    );
    assert_eq!(refused.0, 1, "{refused:?}");
    let row = V::parse(refused.1.as_bytes()).unwrap();
    assert_eq!(row.get("verdict").text(), Some("refused"));
    assert_eq!(row.get("reason").text(), Some("request-identity-mismatch"));
}

/// Crash `land --expected-head` right after `gh pr merge` (DL-01 fixture).
/// The branch was already published at the exact head, so land skips the push.
struct ExactHeadCrash {
    iso: Isolated,
    repo: PathBuf,
    bare: PathBuf,
    gh: PathBuf,
    log: PathBuf,
    head: String,
    main_before: String,
    /// Immutable digest of the completed DL-00 draft intent.
    intent: String,
}

impl ExactHeadCrash {
    fn new(pinned: bool) -> Self {
        Self::landed(pinned, "true", None)
    }
    /// Land with `gate`; `exit` is its status, or `None` when land dies.
    fn landed(pinned: bool, gate: &str, exit: Option<i32>) -> Self {
        let mut f = Self::prepared();
        let mut args = vec!["--pr", "--head-branch", "feature"];
        let dispatch;
        if pinned {
            // DL-02 dispatches exactly the argv `pinned_land` derives.
            dispatch = f.pinned(gate);
            args = dispatch[1..].iter().map(String::as_str).collect();
        } else {
            args.extend([
                "--expected-head",
                f.head.as_str(),
                "--merge",
                "--gate",
                gate,
                "--no-update",
            ]);
        }
        let landed = f.land(&args);
        match exit {
            None => assert!(landed.is_err(), "land was expected to die: {landed:?}"),
            Some(code) => assert_eq!(landed.as_ref().map(|r| r.0).ok(), Some(code), "{landed:?}"),
        }
        f.bind_intent();
        f
    }
    /// Run land with `args` (plus `--ignore-siblings`); `Err` when it dies.
    fn land(&self, args: &[&str]) -> std::thread::Result<(i32, String, String)> {
        let mut args = args.to_vec();
        args.push("--ignore-siblings");
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.iso
                .run_with_services("land", &self.repo, &args, &self.env())
        }))
    }
    /// Exclude `.oms/` and write the completed DL-00 intent.
    fn bind_intent(&mut self) {
        let mut exclude =
            fs::read_to_string(self.repo.join(".git/info/exclude")).unwrap_or_default();
        exclude.push_str(".oms/\n");
        fs::write(self.repo.join(".git/info/exclude"), exclude).unwrap();
        self.intent = self.write_intent(|_| {});
    }
    /// The published PR 7 at the reviewed head before any land.
    fn prepared() -> Self {
        let iso = Isolated::new();
        let (repo, bare) = iso.with_github_remote("recon");
        let main_before = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
        iso.git(&repo, &["checkout", "-qb", "feature"]);
        let head = iso.commit_as(&repo, "feat.txt", "feat\n", &["feat: recover", "Reason."]);
        iso.git(&repo, &["push", "-q", "origin", "HEAD:refs/heads/feature"]);
        let (gh, log) = iso.fake_gh(&bare, "success");
        iso.use_canonical_github_transport(&repo, &bare, "https://github.com/owner/recon.git");
        let wrapper = iso.bin.join("git");
        let text = fs::read_to_string(&wrapper).unwrap().replace(
            "for a in \"$@\"; do",
            "if [ \"$1\" = push ]; then : > \"$HOME/land-push\"; fi\n\
             if [ -f \"$HOME/git-130\" ]; then for a in \"$@\"; do \
             [ \"$a\" = \"$(< \"$HOME/git-130\")\" ] && exit 130; done; fi\n\
             if [ -f \"$HOME/git-fail\" ]; then for a in \"$@\"; do \
             [ \"$a\" = \"$(< \"$HOME/git-fail\")\" ] && exit 1; done; fi\n\
             for a in \"$@\"; do",
        );
        fs::write(&wrapper, text).unwrap();
        for tool in ["cat", "sleep"] {
            std::os::unix::fs::symlink(which(tool), iso.bin.join(tool)).unwrap();
        }
        let fake = fs::read_to_string(&gh)
            .unwrap()
            .replace(
                "https://example.invalid/pull/7",
                "https://github.com/owner/recon/pull/7",
            )
            .replace(
                "case \"$1 $2\" in",
                r#"if [ -f "$HOME/interrupt-on-view" ] && [ "$1 $2" = "pr view" ]; then
  : > "$HOME/interrupt"
  for ((n = 0; n < 2000; n++)); do
    [ -f "$HOME/interrupt.ack" ] && break
    sleep 0.01
  done
fi
if [ -f "$HOME/view-fails" ] && [ "$1 $2" = "pr view" ]; then exit 1; fi
if [ -f "$HOME/view-130" ] && [ "$1 $2" = "pr view" ]; then exit 130; fi
if [ -f "$HOME/ready-130" ] && [ "$1 $2" = "pr ready" ]; then exit 130; fi
if [ -f "$HOME/merge-view-fails" ] && [ "$1 $2" = "pr view" ] && [ "${!#}" = state,mergeCommit ]; then exit 1; fi
if [ -f "$HOME/race-view" ] && [ "$1 $2" = "pr view" ] && [ "${!#}" = "$(< "$HOME/race-fields")" ]; then
  n=$(( $(< "$HOME/race-view") - 1 )); printf '%s\n' "$n" > "$HOME/race-view"
  if [ "$n" = 0 ]; then git --git-dir='@BARE@' update-ref refs/heads/main "$(< "$HOME/race-to")"; fi
fi
if [ -f "$HOME/merge-view" ] && [ "$1 $2" = "pr view" ] && [ "${!#}" = state,mergeCommit ]; then
  printf '{"state":"MERGED","mergeCommit":{"oid":"%s"}}\n' "$(git --git-dir='@BARE@' rev-parse refs/heads/main)"
  exit 0
fi
case "$1 $2" in
  "api --method")
     case "${!#}" in
       repos/owner/recon/actions/workflows/test.yml/runs*event=pull_request*) cat "$HOME/gh.run";;
       repos/owner/recon/actions/runs/99/attempts/1/jobs*) cat "$HOME/gh.jobs";;
       repos/owner/recon/pulls*) cat "$HOME/gh.pulls";;
       *) exit 1;;
     esac ;;"#,
            )
            .replace("@BARE@", bare.to_str().unwrap())
            // The merge applies, then the landing process dies before recording it.
            // `merge-130`: interrupted before any effect; `merge-exit`: the
            // merge applies, then gh exits with that status and land continues.
            .replace(
                "  \"pr merge\")\n",
                "  \"pr merge\")\n    [ -f \"$HOME/merge-130\" ] && exit 130\n    \
                 if [ -f \"$HOME/merge-exit\" ]; then trap \"exit $(< \"$HOME/merge-exit\")\" EXIT; \
                 else trap 'kill -KILL $PPID' EXIT; fi\n",
            );
        fs::write(&gh, fake).unwrap();
        let home = iso.home.path();
        fs::write(home.join("gh.pr"), "").unwrap();
        fs::write(home.join("gh.pr.squash"), "").unwrap();
        let f = Self {
            iso,
            repo,
            bare,
            gh,
            log,
            head,
            main_before,
            intent: String::new(),
        };
        f.forge(&f.head.clone(), "OPEN", &f.main_before.clone(), true);
        f
    }
    /// `pinned_land` for PR 7: the request stamp, then the land argv.
    fn pinned(&self, gate: &str) -> Vec<String> {
        let r = self
            .iso
            .run_env("pinned-land", &self.repo, &self.pin_args(gate), &self.env());
        assert_eq!(r.0, 0, "{r:?}");
        r.1.lines().map(str::to_owned).collect()
    }
    fn intent_path(&self) -> PathBuf {
        let digest = oms_reference::digest(b"feature");
        self.repo.join(format!(
            ".oms/publish/feature-{}-{}.json",
            &digest[..12],
            &self.head[..12]
        ))
    }
    /// Write the completed DL-00 draft intent (after `tamper`); returns its digest.
    fn write_intent(&self, tamper: impl Fn(&mut V)) -> String {
        let tree = self.iso.git_out(
            &self.repo,
            &["rev-parse", &format!("{}^{{tree}}", self.head)],
        );
        let url = "https://github.com/owner/recon";
        let mut intent = obj([
            ("schema", 1usize.into()),
            ("kind", "draft-pr-intent".into()),
            ("phase", "complete".into()),
            ("created_at", "2026-01-01T00:00:00Z".into()),
            ("updated_at", "2026-01-01T00:00:00Z".into()),
            (
                "repo_id",
                oms_reference::digest(self.repo.as_os_str().as_encoded_bytes()).into(),
            ),
            ("head_sha", self.head.clone().into()),
            ("tree_sha", tree.into()),
            ("base_sha", self.main_before.clone().into()),
            ("branch", "feature".into()),
            ("base", "main".into()),
            ("remote", "origin".into()),
            ("repo_slug", "owner/recon".into()),
            ("fetch_url", format!("{url}.git").into()),
            ("push_url", format!("{url}.git").into()),
            ("viewer_login", "reviewer".into()),
            ("spec_sha256", "".into()),
            ("draft", true.into()),
            ("create_only", true.into()),
            ("merge", false.into()),
            ("release", false.into()),
            ("pr_url", format!("{url}/pull/7").into()),
            ("pr_number", 7usize.into()),
            ("push_attempted", true.into()),
        ]);
        for key in ["verify", "title", "body"] {
            intent.set(key, "fixture");
            intent.set(&format!("{key}_sha256"), oms_reference::digest(b"fixture"));
        }
        tamper(&mut intent);
        oms_command_landing::review::validate_intent(&intent, &self.repo).unwrap();
        let path = self.intent_path();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, intent.json(false).unwrap()).unwrap();
        strip_group_world_write(&self.repo.join(".oms"));
        oms_command_landing::review::immutable_digest(&intent).unwrap()
    }
    /// An intent completed for PR 8 instead (the same immutable digest).
    fn pr8(intent: &mut V) {
        intent.set("pr_number", 8usize);
        intent.set("pr_url", "https://github.com/owner/recon/pull/8");
    }
    fn env(&self) -> [(&str, &str); 2] {
        [
            ("OMS_GH_BIN", self.gh.to_str().unwrap()),
            ("OMS_CT_INTERRUPT_AT", "/nonexistent/interrupt"),
        ]
    }
    /// GitHub PR view and Actions evidence for the reviewed head.
    fn forge(&self, view_head: &str, state: &str, merge: &str, full: bool) {
        let (home, head) = (self.iso.home.path(), &self.head);
        fs::write(
            home.join("gh.pr.view"),
            format!(
                r#"{{"number":7,"state":"{state}","url":"https://github.com/owner/recon/pull/7","statusCheckRollup":[{{"__typename":"CheckRun","name":"gate","conclusion":"SUCCESS","detailsUrl":"https://github.com/owner/recon/actions/runs/99/job/101"}}],"headRefOid":"{view_head}","headRefName":"feature","baseRefName":"main","isCrossRepository":false,"mergeCommit":{{"oid":"{merge}"}}}}"#
            ),
        )
        .unwrap();
        fs::write(
            home.join("gh.run"),
            format!(
                r#"{{"workflow_runs":[{{"id":99,"run_attempt":1,"head_sha":"{head}","head_branch":"feature","status":"completed","conclusion":"success","event":"pull_request","path":".github/workflows/test.yml","repository":{{"full_name":"owner/recon","id":11}},"head_repository":{{"full_name":"owner/recon","id":11}},"pull_requests":[]}}]}}"#
            ),
        )
        .unwrap();
        fs::write(
            home.join("gh.pulls"),
            format!(
                r#"[{{"number":7,"head":{{"sha":"{head}","ref":"feature","repo":{{"full_name":"owner/recon"}}}},"base":{{"ref":"main","repo":{{"full_name":"owner/recon"}}}}}}]"#
            ),
        )
        .unwrap();
        let names: &[(&str, &str)] = if full {
            &[
                ("gate", "success"),
                ("lint", "success"),
                ("focused", "success"),
                ("native (ubuntu-latest, copy)", "success"),
            ]
        } else {
            &[
                ("gate", "success"),
                ("lint", "skipped"),
                ("affected_plan", "success"),
            ]
        };
        let prefix = "https://github.com/owner/recon/actions/runs/99/job";
        let jobs = names
            .iter()
            .enumerate()
            .map(|(n, (name, conclusion))| {
                let id = 101 + n;
                format!(
                    r#"{{"id":{id},"run_id":99,"run_attempt":1,"head_sha":"{head}","status":"completed","name":"{name}","conclusion":"{conclusion}","html_url":"{prefix}/{id}"}}"#
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        fs::write(
            home.join("gh.jobs"),
            format!(r#"{{"total_count":{},"jobs":[{jobs}]}}"#, names.len()),
        )
        .unwrap();
    }
    fn receipt_path(&self) -> PathBuf {
        let directory = fs::read_dir(self.iso.home.path().join(".local/state/oh-my-setting/land"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::read_dir(directory)
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| {
                p.extension().is_some_and(|e| e == "json")
                    && p.file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .starts_with(&self.head)
            })
            .unwrap()
    }
    fn reconcile(&self) -> (i32, Option<String>, Option<String>) {
        let r = self.iso.run_with_services(
            "land",
            &self.repo,
            &["reconcile", "--reviewed-head", &self.head, "--json"],
            &self.env(),
        );
        let row = V::parse(r.1.as_bytes()).unwrap_or(V::Null);
        assert_eq!(row.get("writes").text(), Some("none"), "{r:?}");
        let field = |k: &str| row.get(k).text().map(str::to_owned);
        (r.0, field("verdict"), field("reason"))
    }
    /// Typed observation for the frozen `(branch, PR, head, intent, request)`.
    fn observe(&self, branch: &str, pr: &str, request: Option<&str>) -> (i32, String) {
        self.observe_in("owner/recon", branch, pr, &self.intent, request)
    }
    fn observe_in(
        &self,
        repository: &str,
        branch: &str,
        pr: &str,
        intent: &str,
        request: Option<&str>,
    ) -> (i32, String) {
        let mut args = vec![repository, "origin", "main", branch, &self.head, pr, intent];
        args.extend(request);
        let r = self
            .iso
            .run_env("delivery-observation", &self.repo, &args, &self.env());
        (r.0, if r.0 == 0 { r.1 } else { r.2 })
    }
}

#[test]
fn land_reconcile_observes_a_pinned_exact_head_merge_crash_read_only() {
    let f = ExactHeadCrash::new(true);
    let home = f.iso.home.path();
    let path = f.receipt_path();
    let saved = fs::read(&path).unwrap();
    let row = V::parse(&saved).unwrap();
    // The crash left the dispatch record, not a merge result, and no push.
    assert_eq!(row.get("state").text(), Some("running"));
    assert_eq!(row.get("push"), &obj([("rc", "pending".into())]));
    assert_eq!(row.get("merge").get("state").text(), Some("requested"));
    assert_eq!(row.get("expected_head").text(), Some(f.head.as_str()));
    assert!(!home.join("land-push").exists());
    let stamp = row.get("request").text().unwrap().to_owned();
    // The pre-dispatch stamp is the one the real land recorded.
    let pinned = f.pinned("true");
    assert_eq!(pinned[0], stamp);
    for flag in ["--existing-pr", "--expected-head", "--no-update", "--merge"] {
        assert!(pinned.iter().any(|a| a == flag), "{pinned:?}");
    }
    assert_ne!(f.pinned("false")[0], stamp);
    let merges = || {
        fs::read_to_string(&f.log)
            .unwrap()
            .matches("pr merge")
            .count()
    };
    assert_eq!(merges(), 1);
    let merge = f.iso.git_out(&f.bare, &["rev-parse", "refs/heads/main"]);
    assert_ne!(merge, f.main_before);

    // Observation does not fetch: the merge commit is not yet local.
    f.forge(&f.head, "MERGED", &merge, true);
    assert_eq!(
        f.reconcile(),
        (
            1,
            Some("unverified".into()),
            Some("objects-not-local".into())
        )
    );
    // Pinned before the fetch so DL-02 can tell this apart from a terminal unknown.
    assert_eq!(
        f.observe("feature", "7", Some(&stamp)).1,
        r#"Unknown { reason: "objects-not-local" }"#
    );
    f.iso.git(&f.repo, &["fetch", "-q", "origin", "main"]);
    strip_group_world_write(&f.repo);
    // A private-group checkout (umask 002) needs the owner's group proof.
    fs::set_permissions(f.repo.join(".git"), fs::Permissions::from_mode(0o775)).unwrap();
    let refs = || {
        (
            f.iso.git_out(&f.repo, &["for-each-ref"]),
            f.iso.git_out(&f.bare, &["for-each-ref"]),
            f.iso.git_out(&f.repo, &["status", "--porcelain"]),
        )
    };
    let before = refs();
    let intent = fs::read(f.intent_path()).unwrap();

    // (a) merged with full PR CI: verified, and typed merged-verified.
    assert_eq!(
        f.reconcile(),
        (0, Some("verified".into()), Some("same-tree".into()))
    );
    let tree = f
        .iso
        .git_out(&f.repo, &["rev-parse", &format!("{}^{{tree}}", f.head)]);
    assert_eq!(
        f.observe("feature", "7", Some(&stamp)),
        (
            0,
            format!(
                r#"MergedVerified {{ request: "{stamp}", merge_commit: "{merge}", reviewed_tree: "{tree}", target_tip: "{merge}", run_id: "99", attempt: "1" }}"#
            )
        )
    );
    // (b) affected-only CI is never verified.
    f.forge(&f.head, "MERGED", &merge, false);
    assert_eq!(
        f.reconcile(),
        (
            1,
            Some("unverified".into()),
            Some("pr-ci-unverified".into())
        )
    );
    assert_eq!(
        f.observe("feature", "7", Some(&stamp)).1,
        r#"Unknown { reason: "merged-ci-unverified" }"#
    );
    // (c) PR still open after the dispatch: pending, never a new dispatch.
    f.forge(&f.head, "OPEN", "", true);
    assert_eq!(
        f.reconcile(),
        (1, Some("refused".into()), Some("pr-not-merged".into()))
    );
    assert_eq!(
        f.observe("feature", "7", Some(&stamp)).1,
        r#"Pending { reason: "merge-dispatched" }"#
    );
    f.forge(&f.main_before, "OPEN", "", true);
    assert_eq!(
        f.observe("feature", "7", Some(&stamp)).1,
        r#"IdentityChanged { reason: "pr-head-moved" }"#
    );
    // A different frozen PR or branch never adopts this receipt: the intent
    // names neither, and an intent naming PR 8 still differs from the receipt.
    f.forge(&f.head, "MERGED", &merge, true);
    for (branch, pr, observed) in [
        (
            "feature",
            "8",
            "IdentityChanged { reason: \"intent-mismatch\" }",
        ),
        ("other", "7", "Unknown { reason: \"intent-unreadable\" }"),
    ] {
        assert_eq!(f.observe(branch, pr, Some(&stamp)).1, observed);
    }
    assert_eq!(f.write_intent(ExactHeadCrash::pr8), f.intent);
    assert_eq!(
        f.observe("feature", "8", Some(&stamp)).1,
        r#"IdentityChanged { reason: "frozen-identity-mismatch" }"#
    );
    f.write_intent(|_| {});
    // (d) Tampered receipts are refused before GitHub. A changed frozen field
    // is an identity change; an intact identity with an unaccepted state,
    // push or gate shape (including a failed dispatch) is a named unknown.
    let calls = fs::read_to_string(&f.log).unwrap();
    let pin = |row: &mut V| {
        row.set("pr_number", 8usize);
        row.set("pr_url", "https://github.com/owner/recon/pull/8");
    };
    let expected = |row: &mut V| row.set("expected_head", f.main_before.as_str());
    let remote = |row: &mut V| row.set("remote", "upstream");
    let moved = |row: &mut V| {
        row.set(
            "push",
            obj([("rc", "pending".into()), ("moved", 1usize.into())]),
        )
    };
    let unrequested = |row: &mut V| row.set("merge", obj([("state", "not-requested".into())]));
    let recorded = |row: &mut V| {
        let mut merge = row.get("merge").clone();
        merge.set("state", "MERGED");
        row.set("merge", merge);
    };
    let finished = |row: &mut V| row.set("finished_at", "2026-01-01T00:00:00Z");
    let failed = |row: &mut V| {
        row.set("state", "failed");
        row.set("finished_at", "2026-01-01T00:00:00Z");
    };
    let no_gate_base = |row: &mut V| {
        let mut gate = row.get("gate").clone();
        gate.set("base", "main");
        row.set("gate", gate);
    };
    type Tamper<'a> = &'a dyn Fn(&mut V);
    let changed = "IdentityChanged { reason: \"frozen-identity-mismatch\" }";
    let shape = "Unknown { reason: \"receipt-state-unaccepted\" }";
    for (what, tamper, reason, observed) in [
        (
            "pin",
            &pin as Tamper,
            "request-identity-mismatch",
            "IdentityChanged { reason: \"request-identity-mismatch\" }",
        ),
        (
            "expected head",
            &expected,
            "receipt-identity-mismatch",
            changed,
        ),
        (
            "remote",
            &remote,
            "receipt-identity-mismatch",
            "IdentityChanged { reason: \"receipt-identity-mismatch\" }",
        ),
        ("push moved", &moved, "receipt-identity-mismatch", shape),
        (
            "merge not requested",
            &unrequested,
            "receipt-identity-mismatch",
            "Unknown { reason: \"merge-not-requested\" }",
        ),
        (
            "merge recorded",
            &recorded,
            "receipt-identity-mismatch",
            shape,
        ),
        (
            "finished running",
            &finished,
            "receipt-identity-mismatch",
            shape,
        ),
        (
            "gate base",
            &no_gate_base,
            "receipt-identity-mismatch",
            shape,
        ),
    ] {
        let mut row = V::parse(&saved).unwrap();
        tamper(&mut row);
        fs::write(&path, row.json(false).unwrap()).unwrap();
        assert_eq!(
            f.reconcile(),
            (1, Some("refused".into()), Some(reason.into())),
            "{what}"
        );
        assert_eq!(
            f.observe("feature", "7", Some(&stamp)),
            (0, observed.into()),
            "{what}"
        );
    }
    assert_eq!(fs::read_to_string(&f.log).unwrap(), calls);
    // A failed dispatch is a lost merge response: the CLI still refuses it,
    // and only the frozen owner proves the merged PR, read-only.
    let mut row = V::parse(&saved).unwrap();
    failed(&mut row);
    fs::write(&path, row.json(false).unwrap()).unwrap();
    assert_eq!(
        f.reconcile(),
        (
            1,
            Some("refused".into()),
            Some("receipt-identity-mismatch".into())
        )
    );
    assert!(
        f.observe("feature", "7", Some(&stamp))
            .1
            .starts_with("MergedVerified {"),
    );
    fs::write(&path, &saved).unwrap();
    // Land accepts `--expected-head` in any case and skips the push; the CLI
    // accepts that receipt too, while a frozen owner requires the exact head.
    let mut row = V::parse(&saved).unwrap();
    row.set("expected_head", f.head.to_ascii_uppercase());
    fs::write(&path, row.json(false).unwrap()).unwrap();
    assert_eq!(
        f.reconcile(),
        (0, Some("verified".into()), Some("same-tree".into()))
    );
    assert_eq!(f.observe("feature", "7", Some(&stamp)).1, changed);
    fs::write(&path, &saved).unwrap();
    // A merged PR without a workflow run stays unverified.
    let run = fs::read_to_string(home.join("gh.run")).unwrap();
    fs::write(home.join("gh.run"), r#"{"workflow_runs":[]}"#).unwrap();
    assert_eq!(
        f.reconcile(),
        (
            1,
            Some("unverified".into()),
            Some("pr-ci-unverified".into())
        )
    );
    assert_eq!(
        f.observe("feature", "7", Some(&stamp)).1,
        r#"Unknown { reason: "pr-ci-unverified" }"#
    );
    fs::write(home.join("gh.run"), run).unwrap();
    // A re-pointed destination is never the frozen repository.
    assert_eq!(
        f.observe_in("owner/other", "feature", "7", &f.intent, Some(&stamp))
            .1,
        r#"IdentityChanged { reason: "destination-changed" }"#
    );
    // An unreadable GitHub without cancellation is a named unknown.
    fs::write(home.join("view-fails"), "").unwrap();
    assert_eq!(
        f.observe("feature", "7", Some(&stamp)),
        (0, r#"Unknown { reason: "github-unreadable" }"#.into())
    );
    fs::remove_file(home.join("view-fails")).unwrap();

    // A sibling-busy rerun finishes `awaiting-merge` and keeps an unconfirmed
    // dispatch (synthesized here). An open PR then still waits for it; any
    // other recorded merge contradicts the open PR.
    f.forge(&f.head, "OPEN", "", true);
    let requested = obj([("method", "squash".into()), ("state", "requested".into())]);
    for (state, recorded, observed) in [
        (
            "awaiting-merge",
            requested.clone(),
            r#"Pending { reason: "merge-dispatched" }"#,
        ),
        (
            "passed",
            requested,
            r#"Unknown { reason: "receipt-contradicts-pr" }"#,
        ),
        (
            "awaiting-merge",
            obj([("method", "squash".into()), ("state", "MERGED".into())]),
            r#"Unknown { reason: "receipt-contradicts-pr" }"#,
        ),
        (
            "awaiting-merge",
            obj([("method", "squash".into()), ("state", "UNKNOWN".into())]),
            r#"Unknown { reason: "receipt-contradicts-pr" }"#,
        ),
        (
            "awaiting-merge",
            obj([("state", "requested".into())]),
            r#"Unknown { reason: "receipt-contradicts-pr" }"#,
        ),
        (
            "awaiting-merge",
            obj([("state", "not-requested".into())]),
            r#"OpenAtReviewedHead { run_id: "99", attempt: "1" }"#,
        ),
    ] {
        let mut row = V::parse(&saved).unwrap();
        row.set("state", state);
        row.set("finished_at", "2026-01-01T00:00:00Z");
        row.set("merge", recorded);
        fs::write(&path, row.json(false).unwrap()).unwrap();
        assert_eq!(
            f.observe("feature", "7", Some(&stamp)),
            (0, observed.into()),
            "{state}"
        );
    }
    // That deferred receipt shares the pre-dispatch checkout binding.
    fs::write(f.repo.join("feat.txt"), "dirty\n").unwrap();
    assert_eq!(
        f.observe("feature", "7", Some(&stamp)).1,
        r#"IdentityChanged { reason: "local-tree-changed" }"#
    );
    f.iso.git(&f.repo, &["checkout", "-q", "--", "feat.txt"]);
    fs::write(&path, &saved).unwrap();
    f.forge(&f.head, "MERGED", &merge, true);

    // A child exiting 130 is cancellation even before the flag is observed.
    let cancelled = |marker: &str, content: &str| {
        fs::write(home.join(marker), content).unwrap();
        let cli = f.iso.run_with_services(
            "land",
            &f.repo,
            &["reconcile", "--reviewed-head", &f.head, "--json"],
            &f.env(),
        );
        let typed = f.observe("feature", "7", Some(&stamp));
        fs::remove_file(home.join(marker)).unwrap();
        (cli.0, typed.0)
    };
    assert_eq!(cancelled("view-130", ""), (130, 130));
    assert_eq!(cancelled("git-130", "cat-file"), (130, 130));
    // Repository guard and intent reads too; the CLI never reads the intent.
    assert_eq!(cancelled("git-130", "--git-common-dir"), (130, 130));
    // The guard pipes this config to `git config --file -`: past the pipe
    // buffer, a child exiting 130 before reading always breaks that write.
    // 640 KiB exceeds enlarged pipe buffers yet stays under the 1 MiB read cap.
    let config = f.repo.join(".git/config");
    let original = fs::read(&config).unwrap();
    fs::write(
        &config,
        [&original[..], "# padding\n".repeat(1 << 16).as_bytes()].concat(),
    )
    .unwrap();
    assert_eq!(cancelled("git-130", "--name-only"), (130, 130));
    fs::write(&config, original).unwrap();
    assert_eq!(cancelled("git-130", "check-ignore"), (0, 130));
    assert_eq!(
        f.reconcile(),
        (0, Some("verified".into()), Some("same-tree".into()))
    );

    // A cancelled read is 130, never an unknown observation.
    fs::write(home.join("interrupt-on-view"), "").unwrap();
    let cancelled = f.iso.run_env(
        "delivery-observation",
        &f.repo,
        &[
            "owner/recon",
            "origin",
            "main",
            "feature",
            &f.head,
            "7",
            &f.intent,
            &stamp,
        ],
        &[
            ("OMS_GH_BIN", f.gh.to_str().unwrap()),
            (
                "OMS_CT_INTERRUPT_AT",
                home.join("interrupt").to_str().unwrap(),
            ),
        ],
    );
    assert_eq!(cancelled.0, 130, "{cancelled:?}");
    assert!(home.join("interrupt.ack").exists());
    for name in ["interrupt-on-view", "interrupt", "interrupt.ack"] {
        fs::remove_file(home.join(name)).unwrap();
    }

    // Every observation above was read-only: one merge, no push, same bytes.
    assert_eq!(merges(), 1);
    assert!(!home.join("land-push").exists());
    assert_eq!(fs::read(&path).unwrap(), saved);
    assert_eq!(fs::read(f.intent_path()).unwrap(), intent);
    assert_eq!(refs(), before);
}

impl ExactHeadCrash {
    /// Point `origin` at another GitHub repository served by the same bare
    /// repository: the same PR number, branches and head.
    fn retarget(&self, url: &str) {
        self.iso
            .git(&self.repo, &["remote", "set-url", "origin", url]);
        let wrapper = self.iso.bin.join("git");
        let text = fs::read_to_string(&wrapper).unwrap().replace(
            " \"$@\";;",
            &format!(" -c 'url.{}.insteadOf={url}' \"$@\";;", self.bare.display()),
        );
        fs::write(&wrapper, text).unwrap();
    }
    /// `pinned_land` output, or `None` when it refuses.
    fn try_pinned(&self, gate: &str) -> Option<Vec<String>> {
        let r = self
            .iso
            .run_env("pinned-land", &self.repo, &self.pin_args(gate), &self.env());
        (r.0 == 0).then(|| r.1.lines().map(str::to_owned).collect())
    }
    /// The frozen publication: remote, target, gate, branch, head, PR,
    /// repository, push URL and authorized base.
    fn pin_args<'a>(&'a self, gate: &'a str) -> [&'a str; 9] {
        [
            "origin",
            "main",
            gate,
            "feature",
            &self.head,
            "7",
            "owner/recon",
            "https://github.com/owner/recon.git",
            &self.main_before,
        ]
    }
    fn land_pinned(&self, pinned: &[String]) -> std::thread::Result<(i32, String, String)> {
        self.land(&pinned[1..].iter().map(String::as_str).collect::<Vec<_>>())
    }
    fn gh_calls(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
    fn target(&self) -> String {
        self.iso
            .git_out(&self.bare, &["rev-parse", "refs/heads/main"])
    }
}

#[test]
fn pinned_land_refuses_a_redirected_destination_before_github() {
    // `origin` moves to another repository with the same PR, branches and
    // head, before `pinned_land` or between it and the land child.
    for before_pinning in [true, false] {
        let f = ExactHeadCrash::prepared();
        let other = "https://github.com/owner/other.git";
        if before_pinning {
            f.retarget(other);
        }
        let pinned = f.try_pinned("true");
        if !before_pinning {
            f.retarget(other);
        }
        if let Some(pinned) = pinned {
            let landed = f.land_pinned(&pinned);
            assert!(
                matches!(&landed, Ok((2, _, _))),
                "{before_pinning}: {landed:?}"
            );
        }
        assert_eq!(f.gh_calls(), "", "{before_pinning}");
        assert_eq!(f.target(), f.main_before, "{before_pinning}");
    }
}

#[test]
fn pinned_land_refuses_a_target_moved_to_a_contained_commit() {
    let mut f = ExactHeadCrash::prepared();
    let first = f.head.clone();
    f.head = f
        .iso
        .commit_as(&f.repo, "more.txt", "more\n", &["feat: more", "Reason."]);
    f.iso.git(
        &f.repo,
        &["push", "-q", "origin", "HEAD:refs/heads/feature"],
    );
    f.forge(&f.head.clone(), "OPEN", &f.main_before.clone(), true);
    let pinned = f.pinned("true");
    // The target advances to a commit the candidate already contains; the
    // local tracking ref stays at the reviewed base.
    f.iso
        .git(&f.bare, &["update-ref", "refs/heads/main", &first]);
    let landed = f.land_pinned(&pinned);
    assert!(matches!(&landed, Ok((2, _, _))), "{landed:?}");
    assert_eq!(f.gh_calls(), "");
    assert_eq!(f.target(), first);
}

impl ExactHeadCrash {
    /// The reviewed head one commit past `first`, which the target may
    /// later reach; the frozen base stays `main_before`.
    fn contained() -> (Self, String) {
        let mut f = Self::prepared();
        let first = f.head.clone();
        f.head = f
            .iso
            .commit_as(&f.repo, "more.txt", "more\n", &["feat: more", "Reason."]);
        f.iso.git(
            &f.repo,
            &["push", "-q", "origin", "HEAD:refs/heads/feature"],
        );
        f.forge(&f.head.clone(), "OPEN", &f.main_before.clone(), true);
        let home = f.iso.home.path();
        fs::write(home.join("merge-exit"), "0").unwrap();
        fs::write(home.join("merge-view"), "").unwrap();
        (f, first)
    }
}

#[test]
fn pinned_land_rereads_the_target_before_the_merge_request() {
    // The target reaches a commit the reviewed head contains right after the
    // last PR read before `gh pr merge`. GitHub's merge pins only the head.
    let fields = "number,url,state,headRefOid,headRefName,baseRefName,isCrossRepository,isDraft";
    let (baseline, _) = ExactHeadCrash::contained();
    let landed = baseline.land_pinned(&baseline.pinned("true"));
    assert!(matches!(&landed, Ok((0, _, _))), "{landed:?}");
    let calls = baseline.gh_calls();
    let before_merge = calls.split("pr merge").next().unwrap();
    let reads = before_merge
        .lines()
        .filter(|l| l.starts_with("pr view") && l.ends_with(fields))
        .count();
    assert!(reads > 0 && calls.contains("pr merge"), "{calls}");

    let (mut f, first) = ExactHeadCrash::contained();
    let home = f.iso.home.path();
    fs::write(home.join("race-view"), reads.to_string()).unwrap();
    fs::write(home.join("race-fields"), fields).unwrap();
    fs::write(home.join("race-to"), &first).unwrap();
    let pinned = f.pinned("true");
    let landed = f.land_pinned(&pinned).expect("land returns");
    assert_eq!(landed.0, 1, "{landed:?}");
    assert_eq!(f.target(), first, "the race fired");
    assert!(!f.gh_calls().contains("pr merge"), "{}", f.gh_calls());
    let row = V::parse(&fs::read(f.receipt_path()).unwrap()).unwrap();
    assert_eq!(row.get("state").text(), Some("failed"));
    assert_eq!(row.get("merge").get("state").text(), Some("not-requested"));
    // Nothing was requested, so the frozen owner parks rather than waits.
    f.bind_intent();
    assert_eq!(
        f.observe("feature", "7", Some(&pinned[0])).1,
        r#"Unknown { reason: "receipt-state-unaccepted" }"#
    );
}

#[test]
fn pinned_merge_onto_another_base_is_never_verified() {
    // The target moves inside `gh pr merge`, after every check land can make:
    // GitHub merges the same tree onto a base other than the frozen one.
    let mut f = ExactHeadCrash::prepared();
    let home = f.iso.home.path().to_owned();
    fs::write(home.join("merge-exit"), "0").unwrap();
    fs::write(home.join("merge-view"), "").unwrap();
    fs::write(home.join("gh.pr.moved"), "").unwrap();
    // A local graft names the frozen base as the merge's first parent; only
    // the commit object holds the physical parent.
    f.graft_merge_onto(&f.main_before.clone());
    let pinned = f.pinned("true");
    let landed = f.land_pinned(&pinned).expect("land returns");
    assert_eq!(landed.0, 1, "{landed:?}");
    assert!(landed.1.contains("--expected-base"), "{landed:?}");
    let merge = f.target();
    let parent = f
        .iso
        .git_out(&f.bare, &["rev-parse", &format!("{merge}^1")]);
    assert_ne!(parent, f.main_before);
    f.bind_intent();
    let path = f.receipt_path();
    let saved = fs::read(&path).unwrap();
    let row = V::parse(&saved).unwrap();
    assert_eq!(row.get("state").text(), Some("failed"));
    assert_eq!(row.get("merge").get("commit").text(), Some(merge.as_str()));
    let stamp = row.get("request").text().unwrap().to_owned();
    f.forge(&f.head, "MERGED", &merge, true);
    f.iso.git(&f.repo, &["fetch", "-q", "origin", "main"]);
    strip_group_world_write(&f.repo);
    fs::set_permissions(f.repo.join(".git"), fs::Permissions::from_mode(0o775)).unwrap();
    let unknown = r#"Unknown { reason: "merged-onto-other-base" }"#;
    assert_eq!(f.observe("feature", "7", Some(&stamp)).1, unknown);
    // A receipt claiming success gets the same parent proof from the owner;
    // the CLI verdict, which has no frozen base, is unchanged.
    let mut passed = row.clone();
    passed.set("state", "passed");
    passed.set(
        "update",
        obj([("rc", "skipped".into()), ("reason", "disabled".into())]),
    );
    fs::write(&path, passed.json(false).unwrap()).unwrap();
    assert_eq!(f.observe("feature", "7", Some(&stamp)).1, unknown);
    assert_eq!(f.reconcile().1.as_deref(), Some("verified"));
    assert_eq!(f.gh_calls().matches("pr merge").count(), 1);
}

#[test]
fn pinned_owner_never_adopts_a_same_stamp_receipt_from_another_base() {
    // The owner froze its intent at `main_before` and died before dispatch.
    // The target then reached `first`, and a manual land of the same PR and
    // head (same stamp, no base pin) lost its merge response.
    let (mut f, first) = ExactHeadCrash::contained();
    let home = f.iso.home.path().to_owned();
    fs::write(home.join("merge-exit"), "1").unwrap();
    let pinned = f.pinned("true");
    f.iso
        .git(&f.bare, &["update-ref", "refs/heads/main", &first]);
    let at = pinned.iter().position(|a| a == "--expected-base").unwrap();
    let manual: Vec<&str> = pinned[1..]
        .iter()
        .enumerate()
        .filter(|(i, _)| *i + 1 != at && *i + 1 != at + 1)
        .map(|(_, a)| a.as_str())
        .collect();
    let landed = f.land(&manual).expect("land returns");
    assert_eq!(landed.0, 1, "{landed:?}");
    f.bind_intent();
    let path = f.receipt_path();
    let saved = fs::read(&path).unwrap();
    let row = V::parse(&saved).unwrap();
    assert_eq!(row.get("request").text(), Some(pinned[0].as_str()));
    assert_eq!(row.get("gate").get("base").text(), Some(first.as_str()));
    assert_eq!(row.get("state").text(), Some("failed"));
    assert_eq!(row.get("merge").get("state").text(), Some("requested"));
    let merge = f.target();
    f.forge(&f.head, "MERGED", &merge, true);
    f.iso.git(&f.repo, &["fetch", "-q", "origin", "main"]);
    strip_group_world_write(&f.repo);
    fs::set_permissions(f.repo.join(".git"), fs::Permissions::from_mode(0o775)).unwrap();
    assert_eq!(
        f.observe("feature", "7", Some(&pinned[0])).1,
        r#"Unknown { reason: "receipt-base-differs" }"#
    );
    // Even a receipt naming the frozen base needs the merge on that base.
    let mut renamed = row.clone();
    let mut gate = renamed.get("gate").clone();
    gate.set("base", f.main_before.as_str());
    renamed.set("gate", gate);
    fs::write(&path, renamed.json(false).unwrap()).unwrap();
    assert_eq!(
        f.observe("feature", "7", Some(&pinned[0])).1,
        r#"Unknown { reason: "merged-onto-other-base" }"#
    );
    assert_eq!(f.gh_calls().matches("pr merge").count(), 1);
}

impl ExactHeadCrash {
    /// When GitHub reports the merge, write a local graft that names `parent`
    /// as its only parent.
    fn graft_merge_onto(&self, parent: &str) {
        let graft = self.repo.join(".git/info/grafts");
        let text = fs::read_to_string(&self.gh).unwrap().replacen(
            "  printf '{\"state\":\"MERGED\"",
            &format!(
                "  printf '%s %s\\n' \"$(git --git-dir='{}' rev-parse refs/heads/main)\" '{parent}' > '{}'\n  printf '{{\"state\":\"MERGED\"",
                self.bare.display(),
                graft.display()
            ),
            1,
        );
        assert!(text.contains(&graft.display().to_string()));
        fs::write(&self.gh, text).unwrap();
    }
    /// The pinned argv without `--merge` or the `--expected-base` pin.
    fn unpinned(pinned: &[String], merge: bool) -> Vec<&str> {
        let at = pinned.iter().position(|a| a == "--expected-base").unwrap();
        pinned[1..]
            .iter()
            .enumerate()
            .filter(|(i, a)| *i + 1 != at && *i + 1 != at + 1 && (merge || *a != "--merge"))
            .map(|(_, a)| a.as_str())
            .collect()
    }
}

#[test]
fn pinned_land_replays_only_a_recorded_merge_onto_its_base() {
    // A merge recorded onto the pinned base replays as success.
    let (baseline, _) = ExactHeadCrash::contained();
    let pinned = baseline.pinned("true");
    let landed = baseline.land_pinned(&pinned).expect("land returns");
    assert_eq!(landed.0, 0, "{landed:?}");
    let replay = baseline.land_pinned(&pinned).expect("land returns");
    assert_eq!(replay.0, 0, "{replay:?}");
    assert!(replay.1.contains("already recorded"), "{replay:?}");
    assert_eq!(baseline.gh_calls().matches("pr merge").count(), 1);

    // A manual land of the same PR and head (same stamp, no base pin)
    // merged onto `first`; the pinned rerun must not report that success.
    let (f, first) = ExactHeadCrash::contained();
    let pinned = f.pinned("true");
    f.iso
        .git(&f.bare, &["update-ref", "refs/heads/main", &first]);
    let landed = f
        .land(&ExactHeadCrash::unpinned(&pinned, true))
        .expect("land returns");
    assert_eq!(landed.0, 0, "{landed:?}");
    let path = f.receipt_path();
    let saved = fs::read(&path).unwrap();
    let row = V::parse(&saved).unwrap();
    assert_eq!(row.get("request").text(), Some(pinned[0].as_str()));
    assert_eq!(row.get("state").text(), Some("passed"));
    let calls = f.gh_calls();
    let replay = f.land_pinned(&pinned).expect("land returns");
    assert_eq!(replay.0, 1, "{replay:?}");
    assert!(replay.2.contains("--expected-base"), "{replay:?}");
    assert_eq!(f.gh_calls(), calls);
    assert_eq!(fs::read(&path).unwrap(), saved);
}

#[test]
fn pinned_land_reruns_a_gate_recorded_at_another_base() {
    // A publish-only land of the same PR and head (same stamp) gated while
    // the target was at `first`; the target is then back at the frozen base.
    let (mut f, first) = ExactHeadCrash::contained();
    let pinned = f.pinned("true");
    f.iso
        .git(&f.bare, &["update-ref", "refs/heads/main", &first]);
    let published = f
        .land(&ExactHeadCrash::unpinned(&pinned, false))
        .expect("land returns");
    assert_eq!(published.0, 0, "{published:?}");
    let path = f.receipt_path();
    let row = V::parse(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(row.get("request").text(), Some(pinned[0].as_str()));
    assert_eq!(row.get("gate").get("base").text(), Some(first.as_str()));
    assert!(!f.gh_calls().contains("pr merge"));
    f.iso.git(
        &f.bare,
        &["update-ref", "refs/heads/main", &f.main_before.clone()],
    );
    let landed = f.land_pinned(&pinned).expect("land returns");
    assert_eq!(landed.0, 0, "{landed:?}");
    let row = V::parse(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(
        row.get("gate").get("base").text(),
        Some(f.main_before.as_str())
    );
    // The frozen owner then adopts the merge instead of parking.
    let merge = f.target();
    f.bind_intent();
    f.forge(&f.head, "MERGED", &merge, true);
    f.iso.git(&f.repo, &["fetch", "-q", "origin", "main"]);
    strip_group_world_write(&f.repo);
    fs::set_permissions(f.repo.join(".git"), fs::Permissions::from_mode(0o775)).unwrap();
    let observed = f.observe("feature", "7", Some(&pinned[0]));
    assert_eq!(observed.0, 0, "{observed:?}");
    assert!(observed.1.starts_with("MergedVerified"), "{observed:?}");
    assert_eq!(f.gh_calls().matches("pr merge").count(), 1);
}

#[test]
fn pinned_land_lost_merge_response_is_reconciled_read_only() {
    // (a) GitHub applies the merge and gh exits 1; (b) the merge is
    // confirmed, then the target fetch fails; (c) gh exits 0 and the
    // following PR read fails, which leaves the dispatch checkpoint.
    for case in ["gh-exit", "fetch-fails", "view-lost"] {
        let fetch_fails = case == "fetch-fails";
        let mut f = ExactHeadCrash::prepared();
        let home = f.iso.home.path().to_owned();
        fs::write(
            home.join("merge-exit"),
            if case == "gh-exit" { "1" } else { "0" },
        )
        .unwrap();
        if case == "view-lost" {
            fs::write(home.join("merge-view-fails"), "").unwrap();
        }
        if fetch_fails {
            fs::write(home.join("merge-view"), "").unwrap();
            fs::write(home.join("git-fail"), "fetch.writeCommitGraph=false").unwrap();
        }
        let pinned = f.pinned("true");
        let landed = f.land_pinned(&pinned).expect("land returns");
        assert_eq!(landed.0, 1, "{landed:?}");
        f.bind_intent();
        let _ = fs::remove_file(home.join("git-fail"));
        let path = f.receipt_path();
        let saved = fs::read(&path).unwrap();
        let row = V::parse(&saved).unwrap();
        let merge = f.target();
        assert_ne!(merge, f.main_before);
        assert_eq!(row.get("state").text(), Some("failed"));
        if fetch_fails {
            assert_eq!(row.get("merge").get("state").text(), Some("MERGED"));
            assert_eq!(row.get("merge").get("commit").text(), Some(merge.as_str()));
            assert_eq!(row.get("update").get("reason").text(), Some("not-reached"));
        } else {
            assert_eq!(
                row.get("merge").get("state").text(),
                Some("requested"),
                "{case}"
            );
        }
        let stamp = row.get("request").text().unwrap().to_owned();
        assert_eq!(pinned[0], stamp);
        // A failed dispatch beside an open PR stays a named unknown, never pending.
        f.forge(&f.head, "OPEN", "", true);
        assert_eq!(
            f.observe("feature", "7", Some(&stamp)).1,
            r#"Unknown { reason: "receipt-state-unaccepted" }"#,
            "{case}"
        );
        f.forge(&f.head, "MERGED", &merge, true);
        f.iso.git(&f.repo, &["fetch", "-q", "origin", "main"]);
        strip_group_world_write(&f.repo);
        fs::set_permissions(f.repo.join(".git"), fs::Permissions::from_mode(0o775)).unwrap();
        let tree = f
            .iso
            .git_out(&f.repo, &["rev-parse", &format!("{}^{{tree}}", f.head)]);
        assert_eq!(
            f.observe("feature", "7", Some(&stamp)),
            (
                0,
                format!(
                    r#"MergedVerified {{ request: "{stamp}", merge_commit: "{merge}", reviewed_tree: "{tree}", target_tip: "{merge}", run_id: "99", attempt: "1" }}"#
                )
            ),
            "{case}"
        );
        // Only the frozen typed owner adopts these shapes; the CLI verdict is unchanged.
        assert_eq!(
            f.reconcile(),
            (
                1,
                Some("refused".into()),
                Some("receipt-identity-mismatch".into())
            )
        );
        if fetch_fails {
            // A recorded merge commit must be the one GitHub reports.
            let mut row = row.clone();
            let mut recorded = row.get("merge").clone();
            recorded.set("commit", f.main_before.as_str());
            row.set("merge", recorded);
            fs::write(&path, row.json(false).unwrap()).unwrap();
            assert_eq!(
                f.observe("feature", "7", Some(&stamp)).1,
                r#"Unknown { reason: "receipt-contradicts-pr" }"#
            );
            fs::write(&path, &saved).unwrap();
        }
        let merges = f.gh_calls().matches("pr merge").count();
        assert_eq!(merges, 1);
        assert_eq!(fs::read(&path).unwrap(), saved);
    }
}

#[test]
fn pinned_land_propagates_a_github_child_interrupt_without_reading_the_pr() {
    for (marker, draft, last) in [
        ("merge-130", false, "pr merge"),
        ("ready-130", true, "pr ready"),
    ] {
        let f = ExactHeadCrash::prepared();
        let home = f.iso.home.path();
        fs::write(home.join(marker), "").unwrap();
        if draft {
            fs::write(home.join("gh.pr.draft"), "true\n").unwrap();
        }
        let pinned = f.pinned("true");
        let landed = f.land_pinned(&pinned).expect("land returns");
        assert_eq!(landed.0, 130, "{marker}: {landed:?}");
        let calls = f.gh_calls();
        assert!(
            calls.lines().last().is_some_and(|l| l.starts_with(last)),
            "{marker}: {calls}"
        );
        assert_eq!(f.target(), f.main_before);
    }
}

#[test]
fn land_delivery_observation_classifies_the_open_pr_before_dispatch() {
    let f = ExactHeadCrash::new(true);
    let observe = || f.observe("feature", "7", None).1;
    // The GitHub fixture still presents the PR as open at the frozen head.
    f.forge(&f.head, "OPEN", "", true);
    assert_eq!(
        observe(),
        r#"OpenAtReviewedHead { run_id: "99", attempt: "1" }"#
    );
    f.forge(&f.head, "OPEN", "", false);
    assert_eq!(observe(), r#"Unknown { reason: "ci-not-full" }"#);
    f.forge(&f.head, "OPEN", "", true);
    let run = fs::read_to_string(f.iso.home.path().join("gh.run")).unwrap();
    fs::write(
        f.iso.home.path().join("gh.run"),
        run.replace("completed", "in_progress"),
    )
    .unwrap();
    assert_eq!(observe(), r#"Pending { reason: "pr-ci-pending" }"#);
    // Actions has not yet created the run for a freshly published PR.
    fs::write(f.iso.home.path().join("gh.run"), r#"{"workflow_runs":[]}"#).unwrap();
    assert_eq!(observe(), r#"Pending { reason: "pr-ci-pending" }"#);
    for malformed in [r#"{}"#, r#"{"workflow_runs":{}}"#] {
        fs::write(f.iso.home.path().join("gh.run"), malformed).unwrap();
        assert_eq!(observe(), r#"Unknown { reason: "pr-ci-unverified" }"#);
    }
    fs::write(
        f.iso.home.path().join("gh.run"),
        run.replace("success", "failure"),
    )
    .unwrap();
    assert_eq!(observe(), r#"Unknown { reason: "pr-ci-not-successful" }"#);
    f.forge(&f.head, "MERGED", &f.main_before, true);
    // GitHub's merged state without a dispatch receipt proves nothing.
    assert_eq!(observe(), r#"Unknown { reason: "merge-not-recorded" }"#);
    f.forge(&f.head, "OPEN", "", true);
    f.iso.git(
        &f.bare,
        &["update-ref", "refs/heads/feature", &f.main_before],
    );
    assert_eq!(
        observe(),
        r#"IdentityChanged { reason: "remote-head-moved" }"#
    );
    let (code, err) = f.observe("feature", "0", None);
    assert_eq!(code, 2, "{err}");
    // Malformed or option-like frozen branches are invalid requests.
    for branch in ["-feature", "a..b", "feature.lock"] {
        let (code, err) = f.observe(branch, "7", None);
        assert_eq!(code, 2, "{branch}: {err}");
    }
    // The DL-00 intent and the local checkout are bound before any GitHub call.
    f.iso
        .git(&f.bare, &["update-ref", "refs/heads/feature", &f.head]);
    let calls = fs::read_to_string(&f.log).unwrap();
    fs::write(f.iso.home.path().join("view-fails"), "").unwrap();
    let changed = |reason: &str| format!("IdentityChanged {{ reason: \"{reason}\" }}");
    let other = "0".repeat(64);
    let with = |intent: &str| f.observe_in("owner/recon", "feature", "7", intent, None).1;
    assert_eq!(with(&other), changed("intent-mismatch"));
    let main_before = f.main_before.clone();
    type Tamper<'a> = &'a dyn Fn(&mut V);
    let cases: [(&str, Tamper, String); 5] = [
        (
            "pr",
            &|i| i.set("pr_number", 8usize),
            changed("intent-mismatch"),
        ),
        (
            "base",
            &|i| i.set("base", "release"),
            changed("intent-mismatch"),
        ),
        (
            "tree",
            &|i| i.set("tree_sha", main_before.as_str()),
            changed("reviewed-tree-mismatch"),
        ),
        (
            "base sha",
            &|i| i.set("base_sha", f.head.as_str()),
            changed("base-not-ancestor"),
        ),
        (
            "phase",
            &|i| {
                i.set("phase", "pushed");
                i.set("pr_number", V::Null);
                i.set("pr_url", "");
            },
            r#"Unknown { reason: "intent-not-published" }"#.into(),
        ),
    ];
    for (what, tamper, observed) in cases {
        let digest = f.write_intent(tamper);
        assert_eq!(with(&digest), observed, "{what}");
    }
    fs::remove_file(f.intent_path()).unwrap();
    assert_eq!(observe(), r#"Unknown { reason: "intent-unreadable" }"#);
    // The PR URL is outside the immutable digest but still bound.
    let evil = |i: &mut V| i.set("pr_url", "https://evil.example/pull/999");
    assert_eq!(f.write_intent(evil), f.intent);
    assert_eq!(observe(), changed("intent-mismatch"));
    assert_eq!(f.write_intent(|_| {}), f.intent);
    // The remote's fetch and push URLs must be the intent's exact URLs.
    let url = |args: &[&str]| f.iso.git(&f.repo, args);
    for (fetch, push) in [
        (
            "https://github.com/attacker/other.git",
            "https://github.com/owner/recon.git",
        ),
        (
            "git@github.com:owner/recon.git",
            "git@github.com:owner/recon.git",
        ),
        (
            "https://github.com/owner/recon.git",
            "https://github.com/owner/recon",
        ),
    ] {
        url(&["remote", "set-url", "origin", fetch]);
        url(&["config", "remote.origin.pushurl", push]);
        assert_eq!(observe(), changed("destination-changed"), "{fetch} {push}");
    }
    url(&["config", "--unset", "remote.origin.pushurl"]);
    url(&[
        "remote",
        "set-url",
        "origin",
        "https://github.com/owner/recon.git",
    ]);
    fs::write(f.repo.join("feat.txt"), "dirty\n").unwrap();
    assert_eq!(
        observe(),
        r#"IdentityChanged { reason: "local-tree-changed" }"#
    );
    f.iso.git(&f.repo, &["checkout", "-q", "--", "feat.txt"]);
    // A staged change is dirty even when the worktree matches HEAD.
    fs::write(f.repo.join("staged.txt"), "staged\n").unwrap();
    f.iso.git(&f.repo, &["add", "staged.txt"]);
    fs::remove_file(f.repo.join("staged.txt")).unwrap();
    assert_eq!(
        observe(),
        r#"IdentityChanged { reason: "local-tree-changed" }"#
    );
    f.iso.git(&f.repo, &["reset", "-q"]);
    f.iso
        .git(&f.repo, &["checkout", "-q", "--detach", "HEAD~1"]);
    assert_eq!(
        observe(),
        r#"IdentityChanged { reason: "local-head-moved" }"#
    );
    assert_eq!(fs::read_to_string(&f.log).unwrap(), calls);
    f.iso.git(&f.repo, &["checkout", "-q", "feature"]);
    fs::remove_file(f.iso.home.path().join("view-fails")).unwrap();
    assert_eq!(
        observe(),
        r#"OpenAtReviewedHead { run_id: "99", attempt: "1" }"#
    );
    assert_eq!(
        fs::read_to_string(&f.log)
            .unwrap()
            .matches("pr merge")
            .count(),
        1
    );
}

#[test]
fn land_delivery_observation_parks_a_land_stopped_before_its_pr_binding() {
    // Before `land_pr`, a real receipt names neither the head branch nor the
    // PR; only the request stamp binds them, so the frozen fields decide it.
    for (gate, exit, observed) in [
        ("kill -KILL $PPID", None, "merge-not-requested"),
        ("exit 1", Some(1), "receipt-state-unaccepted"),
    ] {
        let f = ExactHeadCrash::landed(true, gate, exit);
        let row = V::parse(&fs::read(f.receipt_path()).unwrap()).unwrap();
        assert!(
            !row.has("head_branch") && !row.has("pr_number") && !row.has("merge"),
            "{gate}: {row:?}"
        );
        assert_eq!(row.get("expected_head").text(), Some(f.head.as_str()));
        let stamp = row.get("request").text().unwrap();
        let calls = fs::read_to_string(&f.log).unwrap();
        assert_eq!(
            f.observe("feature", "7", Some(stamp)),
            (0, format!("Unknown {{ reason: \"{observed}\" }}")),
            "{gate}"
        );
        // Another frozen PR still differs from the stamp.
        assert_eq!(f.write_intent(ExactHeadCrash::pr8), f.intent);
        assert_eq!(
            f.observe("feature", "8", Some(stamp)).1,
            r#"IdentityChanged { reason: "request-identity-mismatch" }"#,
            "{gate}"
        );
        // A recorded head branch must still be the frozen one.
        f.write_intent(|_| {});
        let mut moved = row.clone();
        moved.set("head_branch", "other");
        fs::write(f.receipt_path(), moved.json(false).unwrap()).unwrap();
        assert_eq!(
            f.observe("feature", "7", Some(stamp)).1,
            r#"IdentityChanged { reason: "request-identity-mismatch" }"#,
            "{gate}"
        );
        assert_eq!(fs::read_to_string(&f.log).unwrap(), calls, "{gate}");
    }
}

#[test]
fn land_reconcile_refuses_an_unpinned_exact_head_merge_crash() {
    let f = ExactHeadCrash::new(false);
    let row = V::parse(&fs::read(f.receipt_path()).unwrap()).unwrap();
    assert_eq!(row.get("push"), &obj([("rc", "pending".into())]));
    assert_eq!(row.get("merge").get("state").text(), Some("requested"));
    let merge = f.iso.git_out(&f.bare, &["rev-parse", "refs/heads/main"]);
    f.iso.git(&f.repo, &["fetch", "-q", "origin", "main"]);
    strip_group_world_write(&f.repo);
    f.forge(&f.head, "MERGED", &merge, true);
    // Without a pinned PR, neither the dispatch record nor the skipped push counts.
    assert_eq!(
        f.reconcile(),
        (
            1,
            Some("refused".into()),
            Some("receipt-identity-mismatch".into())
        )
    );
    let stamp = row.get("request").text().unwrap();
    assert!(
        f.observe("feature", "7", Some(stamp))
            .1
            .starts_with("IdentityChanged")
    );
}

#[test]
fn land_wait_follows_only_the_exact_private_receipt_and_holder() {
    let iso = Isolated::new();
    let (repo, _) = iso.with_remote("observe");
    let head = iso.commit_file(&repo, "next.txt");
    let result = iso.run_with_services(
        "land",
        &repo,
        &["--gate", "exit 1", "--ignore-siblings"],
        &[],
    );
    assert_eq!(result.0, 1, "{result:?}");
    let row = V::parse(iso.run("land", &repo, &["status", "--json"]).1.as_bytes()).unwrap();
    let stamp = row.get("request").text().unwrap();
    let directory = fs::read_dir(iso.home.path().join(".local/state/oh-my-setting/land"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let path = directory.join(format!("{stamp}.json"));
    let holder_path = directory.join("active-holder");
    let saved = fs::read(&path).unwrap();
    let saved_holder = fs::read(&holder_path).unwrap();
    let wait = |request: &str, extra: &[&str]| {
        let mut args = vec![
            "wait",
            "--reviewed-head",
            &head,
            "--request",
            request,
            "--json",
        ];
        args.extend(extra);
        iso.run("land", &repo, &args)
    };
    let json = |r: (i32, String, String)| {
        assert_eq!(r.0, 0, "{r:?}");
        V::parse(r.1.as_bytes()).unwrap()
    };
    let first = json(wait(stamp, &[]));
    assert_eq!(first.get("event").text(), Some("terminal"));
    assert_eq!(first.get("receipt_state").text(), Some("failed"));
    let cursor = first.get("cursor").text().unwrap();
    assert_eq!(
        json(wait(stamp, &["--after", cursor, "--wait-seconds", "50"])),
        first
    );
    let foreign = format!("{head}-{}", "a".repeat(24));
    assert_ne!(wait(&foreign, &[]).0, 0);
    assert!(
        wait(&foreign, &["--after", cursor])
            .2
            .contains("cursor does not match")
    );
    for args in [
        vec!["--wait-seconds", "51"],
        vec!["--merge"],
        vec!["--request", stamp],
    ] {
        assert_ne!(wait(stamp, &args).0, 0);
    }
    assert_eq!(fs::read(&path).unwrap(), saved);
    assert_eq!(fs::read(&holder_path).unwrap(), saved_holder);

    // If the remote head already existed, the PR writer records the exact PR
    // and publication state without recording a successful push of its own.
    let mut preexisting = V::parse(&saved).unwrap();
    preexisting.set("state", "awaiting-merge");
    preexisting.set("mode", "pr");
    preexisting.set("gate", obj([("rc", 0usize.into())]));
    preexisting.set("pr_number", 7usize);
    preexisting.set("pr_url", "https://example.invalid/pull/7");
    fs::write(&path, preexisting.json(false).unwrap()).unwrap();
    assert_eq!(
        json(wait(stamp, &[])).get("phase").text(),
        Some("pr-recorded")
    );

    let mut running = V::parse(&saved).unwrap();
    running.set("state", "running");
    running.set(
        "gate",
        obj([
            ("rc", "pending".into()),
            ("command", "private fixture text".into()),
        ]),
    );
    fs::write(&path, running.json(false).unwrap()).unwrap();
    let orphan = json(wait(stamp, &[]));
    assert_eq!(orphan.get("event").text(), Some("holder-unconfirmed"));
    assert_eq!(orphan.get("activity").text(), Some("not-held"));

    let mut settings = oms_lock::Settings::from_env().unwrap();
    settings.home = iso.home.path().to_owned();
    settings.cwd = repo.clone();
    settings.temp_dir = iso.tmp.clone();
    settings.lock_dir = None;
    settings.mode = oms_lock::Mode::Mkdir;
    let lock = oms_lock::Lock::for_file(&directory.join("active"), settings.clone()).unwrap();
    let guard = lock.try_acquire().unwrap();
    let pid = std::process::id();
    let birth = oms_command_operations::lock::process_start(pid).unwrap();
    let mut holder = obj([
        ("receipt", format!("{stamp}.json").into()),
        ("sha", head.clone().into()),
        ("pid", (pid as usize).into()),
        ("start", birth.into()),
    ]);
    fs::write(&holder_path, holder.json(false).unwrap()).unwrap();
    let live = json(wait(stamp, &["--after", cursor]));
    assert_eq!(live.get("event").text(), Some("changed"));
    assert_eq!(live.get("activity").text(), Some("held"));
    let cursor = live.get("cursor").text().unwrap();
    let before = (fs::read(&path).unwrap(), fs::read(&holder_path).unwrap());
    let end = std::thread::scope(|s| {
        let observe = || json(wait(stamp, &["--after", cursor, "--wait-seconds", "1"]));
        let second = s.spawn(observe);
        let first = observe();
        assert_eq!(second.join().unwrap(), first);
        first
    });
    assert_eq!(end.get("event").text(), Some("timeout"));
    assert_eq!(end.get("cursor").text(), Some(cursor));
    assert_eq!(
        before,
        (fs::read(&path).unwrap(), fs::read(&holder_path).unwrap())
    );
    let output = end.json(false).unwrap();
    let output = std::str::from_utf8(&output).unwrap();
    for private in [
        "private fixture text",
        "command",
        "pid",
        repo.to_str().unwrap(),
        stamp,
    ] {
        assert!(!output.contains(private), "{output}");
    }
    holder.set("start", "not-this-process");
    fs::write(&holder_path, holder.json(false).unwrap()).unwrap();
    assert_eq!(
        json(wait(stamp, &["--after", cursor]))
            .get("activity")
            .text(),
        Some("process-ended")
    );
    holder.set("receipt", format!("{foreign}.json"));
    fs::write(&holder_path, holder.json(false).unwrap()).unwrap();
    assert_eq!(
        json(wait(stamp, &[])).get("activity").text(),
        Some("unmatched")
    );
    drop(guard);
    #[cfg(target_os = "linux")]
    {
        // A released flock inode alone cannot identify a holder. Only a live
        // global writer with this exact checkout request is a positive match.
        std::os::unix::fs::symlink(which("flock"), iso.bin.join("flock")).unwrap();
        settings.mode = oms_lock::Mode::Flock;
        let owner = oms_lock::Lock::for_file(
            &directory.join(format!("{stamp}.ci-owner")),
            settings.clone(),
        )
        .unwrap();
        owner.try_acquire().unwrap().release().unwrap();
        let global = oms_lock::Lock::for_file(&directory.join("active"), settings).unwrap();
        let live = global.try_acquire().unwrap();
        assert_eq!(
            json(wait(stamp, &[])).get("activity").text(),
            Some("unverified")
        );
        holder.set("receipt", format!("{stamp}.json"));
        holder.set(
            "start",
            oms_command_operations::lock::process_start(pid).unwrap(),
        );
        let bytes = holder.json(false).unwrap();
        fs::write(&holder_path, &bytes).unwrap();
        assert_eq!(json(wait(stamp, &[])).get("activity").text(), Some("held"));
        assert_eq!(fs::read(&holder_path).unwrap(), bytes);
        live.release().unwrap();
        assert_eq!(
            json(wait(stamp, &[])).get("activity").text(),
            Some("unverified")
        );
    }
    running.set("repo", "unrelated");
    fs::write(&path, running.json(false).unwrap()).unwrap();
    assert_ne!(wait(stamp, &[]).0, 0);
    fs::write(&path, &saved).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    assert_ne!(wait(stamp, &[]).0, 0);
}

#[test]
fn land_pr_installs_a_tree_equal_squash_and_defers_when_the_base_moved() {
    // A moved base defers installation; `na` and `no-update` variants owe none.
    for (moved, draft, variant, supervision_error) in [
        (false, false, "", false),
        (true, false, "", false),
        (false, true, "", false),
        (false, true, "", true),
        (true, false, "na", false),
        (true, false, "no-update", false),
    ] {
        let iso = Isolated::new();
        let (repo, bare) = iso.with_github_remote("prsquash");
        let head = iso.commit_as(
            &repo,
            "scripts/check.sh",
            "exit 0\n",
            &["fix: add gate", "Fixture gate."],
        );
        let (gh, log) = iso.fake_gh(&bare, "success");
        if draft {
            fs::write(iso.home.path().join("gh.pr"), "").expect("existing PR");
            fs::write(iso.home.path().join("gh.pr.draft"), "true\n").expect("draft");
        }
        fs::write(iso.home.path().join("gh.pr.squash"), "").expect("squash flag");
        let mut args = vec![
            "--merge",
            "--ci-wait",
            "1",
            "--gate",
            "bash scripts/check.sh --parallel",
            "--ignore-siblings",
        ];
        if variant == "no-update" {
            args.push("--no-update");
        }
        let shared = iso.home.path().join("shared");
        iso.git(
            iso.home.path(),
            &[
                "clone",
                "-q",
                bare.to_str().unwrap(),
                shared.to_str().unwrap(),
            ],
        );
        fs::write(shared.join("untracked-note"), b"other tool\n").unwrap();
        args.extend(["--sync-shared", shared.to_str().unwrap()]);
        let installs = iso.home.path().join("installs.log");
        // The draft run's installer fails, so its merge owes an installation.
        let mut env = vec![
            ("OMS_GH_BIN", gh.to_str().unwrap()),
            ("OMS_CT_INSTALL_RC", if draft { "2" } else { "0" }),
        ];
        if supervision_error {
            env.push(("OMS_CT_INSTALL_ERROR", "1"));
        }
        if variant == "na" {
            env.push(("OMS_CT_INSTALL_NA", "1"));
        }
        // The land store exists once a land has run in this isolated home.
        let store = iso.home.path().join(".local/state/oh-my-setting/land");
        let record = || {
            let store = fs::read_dir(&store)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            store.join("pending-install.record")
        };
        let plant = |bytes: &[u8], mode: u32| {
            let record = record();
            fs::write(&record, bytes).unwrap();
            fs::set_permissions(&record, fs::Permissions::from_mode(mode)).unwrap();
        };
        if moved {
            fs::write(iso.home.path().join("gh.pr.moved"), "").expect("moved flag");
        } else {
            let jobs = iso.home.path().join("gh.pr.jobs99");
            let settling = format!(
                r#"{{"status":"completed","conclusion":"success","headSha":"{head}","jobs":[{{"name":"lint","status":"completed","conclusion":"success"}},{{"name":"project tests","status":"in_progress","conclusion":""}}]}}"#
            );
            let settled = format!(
                r#"{{"status":"completed","conclusion":"success","headSha":"{head}","jobs":[{{"name":"lint","status":"completed","conclusion":"success"}},{{"name":"project tests","status":"completed","conclusion":"success"}}]}}"#
            );
            fs::write(&jobs, &settling).expect("settling jobs");
            let unmerged = iso.run_with_services("land", &repo, &args, &env);
            assert_eq!(unmerged.0, 1, "{unmerged:?}");
            assert!(
                unmerged.1.contains(
                    "CI detail unavailable: CI detail contains incomplete or inconsistent jobs; pull request left open"
                ),
                "{unmerged:?}"
            );
            let first_calls = fs::read_to_string(&log).expect("gh log");
            assert!(
                first_calls
                    .lines()
                    .filter(|l| l.starts_with("run view 99 "))
                    .count()
                    >= 2
                    && !first_calls.contains("pr merge")
                    && !first_calls.contains("pr ready"),
                "{first_calls}"
            );
            let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
            let failed = V::parse(status.as_bytes()).expect("status json");
            assert_eq!(failed.get("state").text(), Some("failed"), "{status}");
            assert_eq!(
                failed.get("ci").get("conclusion").text(),
                Some("unknown"),
                "{status}"
            );
            fs::write(&jobs, &settling).expect("settling jobs");
            fs::write(iso.home.path().join("gh.pr.jobs99.next"), &settled).expect("settled jobs");
            // An installing land never writes or removes an earlier record; a
            // failed one replaces it, even our own record with a shared mode.
            plant(b"earlier", if draft { 0o644 } else { 0o600 });
        }
        let r = iso.run_with_services("land", &repo, &args, &env);
        assert_eq!(r.0, i32::from(draft), "{r:?}");
        assert!(!format!("{r:?}").contains("will not be retried"), "{r:?}");
        let calls = fs::read_to_string(&log).expect("gh log");
        assert!(calls.contains("--squash --delete-branch"), "{calls}");
        assert_eq!(calls.contains("pr ready"), draft, "{calls}");
        if draft {
            assert!(!calls.contains("pr create"), "{calls}");
            let ready = calls
                .find("pr ready 7 --repo github.com/owner/prsquash")
                .unwrap();
            let merge = calls.find("pr merge 7 ").unwrap();
            assert!(ready < merge, "{calls}");
            assert!(
                calls[ready..merge].contains(&format!("--commit {head}")),
                "{calls}"
            );
            assert!(calls[ready..merge].contains("pr list "), "{calls}");
        }
        let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
        let row = V::parse(status.as_bytes()).expect("status json");
        let merged = row.get("merge").get("commit").text().unwrap();
        assert_eq!(row.get("merge").get("state").text(), Some("MERGED"));
        assert_eq!(iso.git_out(&shared, &["rev-parse", "HEAD"]), merged);
        assert_eq!(
            fs::read(shared.join("untracked-note")).unwrap(),
            b"other tool\n"
        );
        assert_eq!(row.get("sync").get("state").text(), Some("ok"), "{status}");
        if draft {
            assert_eq!(row.get("pr_ready").get("state").text(), Some("confirmed"));
            assert_eq!(row.get("pr_ready").get("head").text(), Some(head.as_str()));
        }
        assert_eq!(
            row.get("merge").get("tree_equal"),
            &V::Bool(true),
            "{status}"
        );
        if moved {
            assert_eq!(
                row.get("update").get("reason").text(),
                Some(if variant == "no-update" {
                    "disabled"
                } else {
                    "merge-commit-pending-ci"
                }),
                "{status}"
            );
        } else {
            let (rc, state) = if supervision_error {
                (1usize, "failed")
            } else if draft {
                (2usize, "failed")
            } else {
                (0, "passed")
            };
            assert_eq!(row.get("update").get("rc"), &rc.into(), "{status}");
            assert_eq!(row.get("state").text(), Some(state), "{status}");
            assert_eq!(row.get("push").get("moved"), &1usize.into(), "{status}");
            let merged = row.get("merge").get("commit").text().unwrap_or_default();
            assert_eq!(row.get("merge").get("state").text(), Some("MERGED"));
            assert_eq!(
                iso.git_out(&repo, &["rev-parse", &format!("{merged}^")]),
                row.get("push").get("base").text().unwrap_or_default()
            );
        }
        // The owed installation is one private record in the land store, never a receipt.
        let record = record();
        if !moved && !draft {
            assert_eq!(fs::read(&record).unwrap(), b"earlier");
            continue;
        }
        if !variant.is_empty() {
            assert!(!record.exists(), "{variant}: no installation owed");
            continue;
        }
        let sha = row.get("merge").get("commit").text().unwrap().to_owned();
        let saved = fs::read(&record).expect("owed installation recorded");
        assert_eq!(
            fs::metadata(&record).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let pending = V::parse(&saved).unwrap();
        assert_eq!(pending.get("sha").text(), Some(sha.as_str()));
        assert_eq!(pending.get("attempts"), &0usize.into());
        let retry = |cwd: &Path, extra: &[(&str, &str)]| {
            let mut env = vec![
                ("OMS_GH_BIN", gh.to_str().unwrap()),
                ("OMS_CT_INSTALL_LOG", installs.to_str().unwrap()),
            ];
            env.extend_from_slice(extra);
            iso.run_env("retry-install", cwd, &[], &env)
        };
        let installed = || fs::read_to_string(&installs).unwrap_or_default();
        if draft {
            // A tip that moved past the merge drops the record without installing.
            let tree = iso.git_out(&bare, &["rev-parse", &format!("{sha}^{{tree}}")]);
            let next = iso.git_out(
                &bare,
                &[
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.invalid",
                    "commit-tree",
                    &tree,
                    "-p",
                    &sha,
                    "-m",
                    "advance",
                ],
            );
            iso.git(&bare, &["update-ref", "refs/heads/main", &next]);
            assert_eq!(retry(&repo, &[]).0, 0);
            assert!(!record.exists() && installed().is_empty());
            continue;
        }
        // Without full CI for the exact merge commit the record waits unchanged.
        let subdirectory = repo.join("scripts");
        let r = retry(&subdirectory, &[]);
        assert_eq!(r.0, 0, "{r:?}");
        assert_eq!(fs::read(&record).unwrap(), saved);
        assert!(installed().is_empty());
        fs::write(iso.home.path().join("gh.pr.pushci"), "").unwrap();
        let jobs = ["lint", "focused", "gate", "native (ubuntu-latest, copy)"]
            .map(|name| {
                format!(r#"{{"name":"{name}","status":"completed","conclusion":"success"}}"#)
            })
            .join(",");
        fs::write(
            iso.home.path().join("gh.pr.jobs98"),
            format!(r#"{{"status":"completed","conclusion":"success","headSha":"{sha}","jobs":[{jobs}]}}"#),
        )
        .unwrap();
        // Cancellation during the installer keeps the record byte-identical,
        // whether the installer then fails, reports success or exits 130.
        for cancel in ["error", "ok", "130"] {
            let r = retry(&repo, &[("OMS_CT_INSTALL_CANCEL", cancel)]);
            assert_eq!(r.0, 130, "{r:?}");
            assert_eq!(fs::read(&record).unwrap(), saved);
        }
        // A linked worktree reaches the same record; a failure counts an attempt.
        let linked = iso.home.path().join("linked");
        iso.git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                linked.to_str().unwrap(),
            ],
        );
        std::os::unix::fs::symlink(repo.join("github.com"), linked.join("github.com")).unwrap();
        let r = retry(&linked, &[("OMS_CT_INSTALL_RC", "2")]);
        assert_eq!(r.0, 0, "{r:?}");
        assert_eq!(
            V::parse(&fs::read(&record).unwrap())
                .unwrap()
                .get("attempts"),
            &1usize.into()
        );
        // An installer exit 130 without the parent flag interrupted only the
        // child: reported, not cancellation, the record kept with no attempt.
        let counted = fs::read(&record).unwrap();
        let r = retry(&repo, &[("OMS_CT_INSTALL_RC", "130")]);
        assert_eq!(r.0, 2, "{r:?}");
        assert!(r.2.contains("no attempt counted"), "{r:?}");
        assert_eq!(fs::read(&record).unwrap(), counted);
        // A cancelled destination lookup is 130, never a changed destination.
        let shim = iso.home.path().join("shim");
        fs::create_dir_all(&shim).unwrap();
        fs::write(
            shim.join("git"),
            format!(
                "#!/bin/sh\ncase \" $* \" in *' remote get-url '*) exit 130;; esac\nexec '{}' \"$@\"\n",
                iso.bin.join("git").display()
            ),
        )
        .unwrap();
        fs::set_permissions(shim.join("git"), fs::Permissions::from_mode(0o700)).unwrap();
        strip_group_world_write(&shim);
        let path = format!("{}:{}", shim.display(), iso.bin.display());
        let before = installed();
        let r = retry(&repo, &[("PATH", &path)]);
        assert_eq!(r.0, 130, "{r:?}");
        assert_eq!(fs::read(&record).unwrap(), counted);
        assert_eq!(installed(), before);
        // Our own single-link record with a shared mode or oversize fails
        // custody: deleted without installing.
        for (bytes, mode) in [(counted.clone(), 0o644), (vec![b' '; 64 * 1024 + 1], 0o600)] {
            plant(&bytes, mode);
            let r = retry(&repo, &[("OMS_CT_INSTALL_RC", "2")]);
            assert_eq!(r.0, 0, "{r:?}");
            assert!(!record.exists());
        }
        // An extra link is kept like a foreign record: reported, never
        // trusted, both links untouched. (A record owned by another user
        // needs root to plant, so that keep case is not exercised here.)
        plant(&counted, 0o600);
        let other = iso.home.path().join("other-link");
        fs::hard_link(&record, &other).unwrap();
        let r = retry(&repo, &[("OMS_CT_INSTALL_RC", "2")]);
        assert_eq!(r.0, 2, "{r:?}");
        assert!(r.2.contains("extra link; kept, never trusted"), "{r:?}");
        assert_eq!(fs::read(&record).unwrap(), counted);
        assert_eq!(fs::read(&other).unwrap(), counted);
        fs::remove_file(&other).unwrap();
        fs::remove_file(&record).unwrap();
        assert_eq!(installed(), before);
        // A foreign field, a removed remote, a changed destination or an age
        // past seven days is deleted without installing; a third failed
        // attempt deletes after installing.
        let variant = |key: &str, value: V| {
            let mut v = pending.clone();
            v.set(key, value);
            v.json(false).unwrap()
        };
        let aged = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            - 8 * 86_400;
        for (bytes, mode) in [
            (variant("extra", 1usize.into()), 0o600),
            (variant("remote", "gone".into()), 0o600),
            (variant("destination", "file:///changed.git".into()), 0o600),
            (variant("recorded", V::Num(aged.to_string())), 0o600),
            (variant("attempts", 2usize.into()), 0o600),
        ] {
            plant(&bytes, mode);
            let r = retry(&repo, &[("OMS_CT_INSTALL_RC", "2")]);
            assert_eq!(r.0, 0, "{r:?}");
            assert!(!record.exists());
        }
        plant(&saved, 0o600);
        // Full CI at the live tip installs that commit once from a subdirectory.
        let r = retry(&subdirectory, &[]);
        assert_eq!(r.0, 0, "{r:?}");
        assert!(!record.exists());
        // Every attempt installs that commit into the resolved root, never a subdirectory.
        let linked = linked.canonicalize().unwrap();
        let (repo, linked) = (repo.display(), linked.display());
        assert_eq!(
            installed(),
            format!(
                "{sha} {repo}\n{sha} {repo}\n{sha} {repo}\n{sha} {linked}\n{sha} {repo}\n{sha} {repo}\n{sha} {repo}\n"
            )
        );
    }
}

#[test]
fn land_pr_draft_readiness_refuses_uncertainty_and_resumes_by_observation() {
    for mode in [
        "publish-only",
        "refused",
        "unchanged",
        "applied-unknown",
        "head-moved",
        "target-moved",
        "unavailable",
        "retargeted",
        "rerun",
        "missing",
        "malformed",
    ] {
        let iso = Isolated::new();
        let (repo, bare) = iso.with_github_remote("prdraft");
        let base = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
        iso.git(&repo, &["checkout", "-qb", "oms/candidate"]);
        let head = iso.commit_as(
            &repo,
            "change.txt",
            "candidate\n",
            &["fix: candidate", "Fixture request."],
        );
        let (gh, log) = iso.fake_gh(&bare, "success");
        let state = |suffix: &str| iso.home.path().join(format!("gh.pr{suffix}"));
        fs::write(state(""), "").unwrap();
        fs::write(state(".draft"), "true\n").unwrap();
        fs::write(state(".squash"), "").unwrap();
        fs::write(state(".ready-mode"), format!("{mode}\n")).unwrap();
        if matches!(mode, "head-moved" | "target-moved") {
            let moved = iso.git_out(
                &bare,
                &[
                    "-c",
                    "user.name=T",
                    "-c",
                    "user.email=t@example.invalid",
                    "commit-tree",
                    "refs/heads/main^{tree}",
                    "-p",
                    "refs/heads/main",
                    "-m",
                    "independent",
                ],
            );
            let name = if mode == "head-moved" {
                "oms/candidate"
            } else {
                "main"
            };
            fs::write(state(".ready-ref"), format!("refs/heads/{name}\n")).unwrap();
            fs::write(state(".ready-oid"), format!("{moved}\n")).unwrap();
        } else if mode == "missing" {
            let script = fs::read_to_string(&gh).unwrap();
            fs::write(
                &gh,
                script.replace("\"isDraft\":%s", "\"unrelatedDraft\":%s"),
            )
            .unwrap();
        } else if mode == "malformed" {
            fs::write(state(".draft"), "\"true\"\n").unwrap();
        }
        let mut args = vec![
            "--ci-wait",
            "1",
            "--gate",
            "true",
            "--ignore-siblings",
            "--no-update",
            "--head-branch",
            "oms/candidate",
            "--why",
            "fixture",
        ];
        if mode != "publish-only" {
            args.push("--merge");
        }
        if mode == "target-moved" {
            // Rebase mode leaves target movement to the caller instead of
            // merging the new target locally and starting a new gated pass.
            args.extend(["--merge-method", "rebase"]);
        }
        let env = [("OMS_GH_BIN", gh.to_str().unwrap())];
        let result = iso.run_with_services("land", &repo, &args, &env);
        let calls = fs::read_to_string(&log).unwrap();
        assert!(!calls.contains("pr merge"), "{mode}: {result:?}\n{calls}");
        assert!(!calls.contains("pr create"), "{mode}: {calls}");
        let requested = !matches!(mode, "publish-only" | "missing" | "malformed");
        assert_eq!(
            calls.contains("pr ready"),
            requested,
            "{mode}: {result:?}\n{calls}"
        );
        if requested {
            let ready = calls
                .find("pr ready 7 --repo github.com/owner/prdraft")
                .unwrap();
            assert!(
                calls[..ready].contains(&format!("--commit {head}")),
                "{mode}: {calls}"
            );
            assert!(calls[ready..].contains("pr list "), "{mode}: {calls}");
        }
        if mode != "target-moved" {
            assert_eq!(
                iso.git_out(&bare, &["rev-parse", "refs/heads/main"]),
                base,
                "{mode}"
            );
        }
        let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
        let row = V::parse(status.as_bytes()).unwrap();
        if mode == "publish-only" {
            assert_eq!(result.0, 0, "{result:?}");
            assert_eq!(row.get("state").text(), Some("awaiting-merge"));
            assert_eq!(fs::read_to_string(state(".draft")).unwrap(), "true\n");
            assert_eq!(row.get("pr_ready"), &V::Null);
        } else {
            assert_ne!(result.0, 0, "{mode}: {result:?}");
        }
        if matches!(
            mode,
            "refused"
                | "unchanged"
                | "applied-unknown"
                | "unavailable"
                | "retargeted"
                | "head-moved"
        ) {
            assert_eq!(
                row.get("pr_ready").get("state").text(),
                Some("unconfirmed"),
                "{mode}: {status}"
            );
        }
        if mode == "rerun" {
            assert_eq!(row.get("pr_ready").get("state").text(), Some("confirmed"));
        }
        if mode == "applied-unknown" {
            assert_eq!(fs::read_to_string(state(".draft")).unwrap(), "false\n");
            assert_eq!(row.get("pr_ready").get("rc"), &1usize.into());
            // An uncertain command is never merge authority. Even after its
            // transition is visible, a retry must reprove the exact head's CI.
            fs::remove_file(state(".ready-mode")).unwrap();
            let failed_ci = format!(
                r#"{{"status":"completed","conclusion":"failure","headSha":"{head}","jobs":[{{"name":"project tests","status":"completed","conclusion":"failure"}}]}}"#
            );
            fs::write(state(".jobs99"), failed_ci).unwrap();
            let blocked = iso.run_with_services("land", &repo, &args, &env);
            assert_ne!(blocked.0, 0, "{blocked:?}");
            let before_resume = fs::read_to_string(&log).unwrap();
            assert!(!before_resume.contains("pr merge"), "{before_resume}");
            assert_eq!(
                before_resume.matches("pr ready ").count(),
                1,
                "{before_resume}"
            );
            fs::remove_file(state(".jobs99")).unwrap();
            let resumed = iso.run_with_services("land", &repo, &args, &env);
            assert_eq!(resumed.0, 0, "{resumed:?}");
            let calls = fs::read_to_string(&log).unwrap();
            assert_eq!(calls.matches("pr ready ").count(), 1, "{calls}");
            let resumed_calls = &calls[before_resume.len()..];
            let merge = resumed_calls.find("pr merge ").unwrap();
            assert!(
                resumed_calls[..merge].contains(&format!("--commit {head}")),
                "{resumed_calls}"
            );
            assert!(
                resumed_calls[..merge].contains("pr list "),
                "{resumed_calls}"
            );
            assert!(
                resumed_calls[merge..].contains(&format!("--match-head-commit {head}")),
                "{resumed_calls}"
            );
            let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
            let row = V::parse(status.as_bytes()).unwrap();
            assert_eq!(
                row.get("pr_ready").get("state").text(),
                Some("observed-ready"),
                "{status}"
            );
            assert_eq!(row.get("pr_ready").get("head").text(), Some(head.as_str()));
            assert_eq!(row.get("pr_ready").get("rc"), &1usize.into());
        }
    }
}

#[test]
fn land_local_merge_runs_gate_before_the_hooked_merge() {
    let iso = Isolated::new();
    let repo = iso.repo("local");
    iso.git(&repo, &["checkout", "-q", "-b", "feat"]);
    let feat = iso.commit_file(&repo, "feat.txt");
    iso.git(&repo, &["checkout", "-q", "main"]);
    iso.commit_file(&repo, "main.txt");
    let marker = iso.home.path().join("hook.log");
    let hook = repo.join(".git/hooks/pre-merge-commit");
    fs::create_dir_all(hook.parent().unwrap()).expect("hooks");
    fs::write(
        &hook,
        format!(
            "#!{}\n[ \"$OMS_LAND_ACTIVE\" = 1 ] || exit 1\nprintf 'ran %s\\n' \"$OMS_LAND_ACTIVE\" >> '{}'\n",
            which("bash").display(),
            marker.display()
        ),
    )
    .expect("hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).expect("chmod");
    let before = iso.git_out(&repo, &["rev-parse", "main"]);
    let base = ["--local-merge", "--from", "feat", "--ignore-siblings"];
    let failed = iso.run_with_services(
        "land",
        &repo,
        &[&base[..], &["--gate", "exit 1"]].concat(),
        &[],
    );
    assert_eq!(failed.0, 1, "{failed:?}");
    assert_eq!(iso.git_out(&repo, &["rev-parse", "main"]), before);
    assert!(!marker.exists());
    let passed = iso.run_with_services(
        "land",
        &repo,
        &[&base[..], &["--gate", "true"]].concat(),
        &[],
    );
    assert_eq!(passed.0, 0, "{passed:?}");
    assert_eq!(iso.git_out(&repo, &["rev-parse", "main^2"]), feat);
    assert_eq!(fs::read_to_string(&marker).expect("hook ran"), "ran 1\n");
    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    assert!(status.contains("\"mode\": \"local-merge\""), "{status}");
    assert!(
        status.contains(&format!("\"merged_from\": \"{feat}\"")),
        "{status}"
    );
    // a branch already merged is refused instead of reported as landed
    let again = iso.run_with_services(
        "land",
        &repo,
        &["--local-merge", "--from", "feat", "--gate", "true"],
        &[],
    );
    assert_refused(&again, "already contained in HEAD");
}

#[test]
fn land_does_not_create_relay_in_unadopted_repo() {
    let iso = Isolated::new();
    let (repo, _) = iso.with_remote("unadopted-relay");
    iso.commit_file(&repo, "next.txt");
    let result = iso.run_with_services(
        "land",
        &repo,
        &["--gate", "exit 1", "--ignore-siblings", "--ci-wait", "0"],
        &[],
    );
    assert_eq!(result.0, 1, "{result:?}");
    assert!(!repo.join(".oms").exists());
}

#[test]
fn land_direct_still_gates_then_pushes_the_target() {
    let iso = Isolated::new();
    let (repo, bare) = iso.with_remote("direct");
    let head = iso.commit_file(&repo, "next.txt");
    fs::create_dir(repo.join(".oms")).unwrap();
    let args = ["--gate", "exit 1", "--ignore-siblings", "--ci-wait", "0"];
    let failed = iso.run_with_services("land", &repo, &args, &[]);
    assert_eq!(failed.0, 1, "{failed:?}");
    let card = repo.join(".oms/hooks/relay/land.json");
    let failed_card = fs::read(&card).unwrap();
    assert!(failed_card.len() < 4096);
    assert_eq!(
        V::parse(&failed_card).unwrap().get("state").text(),
        Some("failed")
    );
    assert_eq!(V::parse(&failed_card).unwrap().get("exit").py(), "1");
    iso.git(&repo, &["checkout", "-b", "invalid@branch"]);
    let failed = iso.run_with_services("land", &repo, &args, &[]);
    assert_eq!(failed.0, 1, "{failed:?}");
    assert_eq!(
        V::parse(&fs::read(&card).unwrap())
            .unwrap()
            .get("branch")
            .text(),
        Some("")
    );
    fs::remove_file(&card).unwrap();
    let failed = iso.run_with_services("land", &repo, &args, &[("OMS_RELAY", "0")]);
    assert_eq!(failed.0, 1, "{failed:?}");
    assert!(!card.exists());
    iso.git(&repo, &["checkout", "main"]);
    assert_ne!(iso.git_out(&bare, &["rev-parse", "refs/heads/main"]), head);
    let args = ["--gate", "true", "--ignore-siblings", "--ci-wait", "0"];
    let pushed = iso.run_with_services("land", &repo, &args, &[]);
    assert_eq!(pushed.0, 0, "{pushed:?}");
    let passed_card = fs::read(&card).unwrap();
    assert!(passed_card.len() < 4096);
    assert_eq!(
        V::parse(&passed_card).unwrap().get("state").text(),
        Some("passed")
    );
    assert_eq!(iso.git_out(&bare, &["rev-parse", "refs/heads/main"]), head);
    let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
    assert!(status.contains("\"mode\": \"direct\""), "{status}");
    assert_eq!(fs::read(&card).unwrap(), passed_card);
    let early = iso.run_with_services("land", &repo, &["--ci-wait", "invalid"], &[]);
    assert_ne!(early.0, 0, "{early:?}");
    let early_card = V::parse(&fs::read(&card).unwrap()).unwrap();
    assert_eq!(early_card.get("state").text(), Some("failed"));
    assert_eq!(early_card.get("exit").py(), early.0.to_string());
    // a GitHub target takes a direct push only for a docs-only change of at most 2 lines
    let (repo, bare) = iso.with_github_remote("directgh");
    let main = iso.git_out(&bare, &["rev-parse", "refs/heads/main"]);
    let refusal = "direct land to main is limited to a docs-only change of at most 2 lines; land without --direct to open a pull request";
    iso.commit_file(&repo, "code.rs");
    let r = iso.run_with_services("land", &repo, &args, &[("OMS_LAND_MODE", "direct")]);
    assert_refused(&r, refusal);
    assert_eq!(iso.git_out(&bare, &["rev-parse", "refs/heads/main"]), main);
    iso.git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
    iso.commit_as(&repo, "README.md", "one\ntwo\nthree\n", &["docs: grow"]);
    let r = iso.run_with_services("land", &repo, &[&args[..], &["--direct"]].concat(), &[]);
    assert_refused(&r, refusal);
    iso.git(&repo, &["reset", "-q", "--hard", "HEAD~1"]);
    let head = iso.commit_as(&repo, "README.md", "one\ntwo\n", &["docs: note"]);
    let r = iso.run_with_services("land", &repo, &[&args[..], &["--direct"]].concat(), &[]);
    assert_eq!(r.0, 0, "{r:?}");
    assert_eq!(iso.git_out(&bare, &["rev-parse", "refs/heads/main"]), head);
}

#[test]
fn land_transport_inspection_preserves_cancellation() {
    for (kind, code, signal, expected) in [
        ("--local", "130", false, 130),
        ("--worktree", "130", false, 130),
        ("--local", "2", false, 2),
        ("--worktree", "2", false, 1),
        ("--worktree", "0", true, 130),
    ] {
        let iso = Isolated::new();
        let (repo, bare) = iso.with_remote("cancel-transport");
        let base = iso.git_out(&bare, &["rev-parse", "main"]);
        iso.commit_file(&repo, "next.txt");
        let git = iso.bin.join("git");
        fs::remove_file(&git).unwrap();
        fs::write(
            &git,
            format!(
                "#!{}\n{}\nexec '{}' \"$@\"\n",
                which("bash").display(),
                r#"if [[ " $*" == *" config $OMS_CT_CONFIG_KIND --no-includes --null --name-only --list" ]]; then
    if [[ -n "$OMS_CT_INTERRUPT_AT" ]]; then
        printf x > "$OMS_CT_INTERRUPT_AT"
        while :; do :; done
    fi
    exit "$OMS_CT_PROBE_CODE"
fi"#,
                which("git").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
        let marker = iso.home.path().join("interrupt-transport");
        let mut env = vec![("OMS_CT_CONFIG_KIND", kind), ("OMS_CT_PROBE_CODE", code)];
        if signal {
            env.push(("OMS_CT_INTERRUPT_AT", marker.to_str().unwrap()));
        }
        let result = iso.run_with_services(
            "land",
            &repo,
            &[
                "--gate",
                "printf x > \"$HOME/probe-gate\"; exit 1",
                "--ignore-siblings",
                "--ci-wait",
                "0",
            ],
            &env,
        );
        assert_eq!(result.0, expected, "{kind}/{code}/{signal}: {result:?}");
        assert_eq!(
            iso.home.path().join("probe-gate").exists(),
            kind == "--worktree" && code == "2",
            "only the ordinary optional-config failure reaches the gate"
        );
        assert_eq!(iso.git_out(&bare, &["rev-parse", "main"]), base);
    }
}

#[test]
fn land_ci_lookup_cancellation_never_falls_back_or_becomes_failure() {
    for phase in [
        "gh-list",
        "gh-detail",
        "curl-list",
        "curl-detail",
        "fallback",
    ] {
        let iso = Isolated::new();
        let (repo, bare) = iso.with_remote("cancel-ci");
        let head = iso.commit_as(&repo, "README.md", "note\n", &["docs: note"]);
        iso.use_canonical_github_transport(
            &repo,
            &bare,
            "https://github.com/eightmm/oh-my-setting.git",
        );
        let gh = iso.bin.join("gh");
        fs::write(
            &gh,
            format!(
                "#!{}\n{}",
                which("bash").display(),
                r#"case "$1 $2" in
"run list")
    [[ "$OMS_CT_PHASE" != gh-list ]] || exit 130
    [[ "$OMS_CT_PHASE" != curl-list && "$OMS_CT_PHASE" != fallback ]] || exit 2
    printf '[{"databaseId":7,"headSha":"%s","status":"completed","conclusion":"success"}]\n' "$OMS_CT_HEAD";;
"run view")
    [[ "$OMS_CT_PHASE" != gh-detail ]] || exit 130
    [[ "$OMS_CT_PHASE" != curl-detail ]] || exit 2
    exit 94;;
*) exit 95;;
esac
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        let curl = iso.bin.join("curl");
        fs::write(
            &curl,
            format!(
                "#!{}\n{}",
                which("bash").display(),
                r#"printf '%s\n' "$*" >> "$HOME/curl.calls"
[[ "$OMS_CT_PHASE" == fallback ]] || exit 130
printf '{"workflow_runs":[]}\n'
"#
            ),
        )
        .unwrap();
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
        let result = iso.run_with_services(
            "land",
            &repo,
            &[
                "--direct",
                "--gate",
                "true",
                "--ignore-siblings",
                "--no-update",
                "--ci-wait",
                "1",
            ],
            &[("OMS_CT_PHASE", phase), ("OMS_CT_HEAD", &head)],
        );
        assert_eq!(
            result.0,
            if phase == "fallback" { 1 } else { 130 },
            "{phase}: {result:?}"
        );
        let calls = iso.home.path().join("curl.calls");
        if phase.starts_with("gh-") {
            assert!(!calls.exists(), "cancelled gh must not start public lookup");
        } else {
            assert_eq!(fs::read_to_string(calls).unwrap().lines().count(), 1);
        }
        assert_eq!(iso.git_out(&bare, &["rev-parse", "main"]), head);
    }
}

/// Multi-repo manifest fixture: repo-app depends on repo-core, repo-docs is
/// independent. Each repo has a candidate branch one commit ahead of main.
struct Manifest {
    path: PathBuf,
    receipt: PathBuf,
    repos: Vec<(&'static str, PathBuf, String)>,
}
impl Manifest {
    fn new(iso: &Isolated, verify: bool) -> Self {
        let dir = iso.home.path();
        let mut repos = Vec::new();
        let mut entries = Vec::new();
        for (id, deps) in [
            ("repo-core", ""),
            ("repo-app", "\"repo-core\""),
            ("repo-docs", ""),
        ] {
            let repo = iso.repo(id);
            iso.git(&repo, &["checkout", "-q", "-b", "cand"]);
            let sha = iso.commit_file(&repo, "cand.txt");
            iso.git(&repo, &["checkout", "-q", "main"]);
            let counter = dir.join(format!("{id}.count"));
            // Builtins only: the sandbox PATH holds nothing but git and bash.
            let check = if id == "repo-core" {
                format!(
                    "test -e {} && echo run >> {}",
                    dir.join("core.fixed").display(),
                    counter.display()
                )
            } else {
                format!("echo run >> {}", counter.display())
            };
            let cmd = if verify {
                format!(", \"verify_cmd\": [\"bash\", \"-c\", \"{check}\"]")
            } else {
                String::new()
            };
            entries.push(format!(
                "{{\"id\": \"{id}\", \"path\": \"{}\", \"target_ref\": \"main\", \"candidate_sha\": \"{sha}\", \"depends_on\": [{deps}]{cmd}}}",
                repo.display()
            ));
            repos.push((id, repo, sha));
        }
        let path = dir.join("manifest.json");
        fs::write(
            &path,
            format!("{{\"schema\": 1, \"repos\": [{}]}}", entries.join(", ")),
        )
        .unwrap();
        Self {
            path,
            receipt: dir.join("manifest-receipt.json"),
            repos,
        }
    }
    fn args<'a>(&'a self, extra: &[&'a str]) -> Vec<&'a str> {
        let mut args = vec![
            "--check-manifest",
            self.path.to_str().unwrap(),
            "--manifest-receipt",
            self.receipt.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        args
    }
    fn main_of(&self, iso: &Isolated, id: &str) -> String {
        let repo = &self.repos.iter().find(|r| r.0 == id).unwrap().1;
        iso.git_out(repo, &["rev-parse", "main"])
    }
    fn candidate(&self, id: &str) -> &str {
        &self.repos.iter().find(|r| r.0 == id).unwrap().2
    }
    fn count(&self, iso: &Isolated, id: &str) -> usize {
        fs::read_to_string(iso.home.path().join(format!("{id}.count")))
            .map_or(0, |t| t.lines().count())
    }
}

#[test]
fn manifest_failure_holds_dependents_keeps_integrated_repos_and_resumes_idempotently() {
    let iso = Isolated::new();
    let m = Manifest::new(&iso, true);
    let before: Vec<String> = ["repo-core", "repo-app", "repo-docs"]
        .iter()
        .map(|id| m.main_of(&iso, id))
        .collect();
    let args = m.args(&["--execute-manifest"]);
    let held = iso.run_with_services("land", iso.home.path(), &args, &[]);
    assert_eq!(held.0, 3, "{held:?}");
    assert!(
        held.1.contains("\"status\": \"partial-hold\""),
        "{}",
        held.1
    );
    assert!(held.1.contains("\"mode\": \"execute\""));
    assert!(held.1.contains("\"manifest_sha256\":"));
    let receipt = fs::read_to_string(&m.receipt).unwrap();
    assert_eq!(receipt, held.1);
    assert_eq!(
        fs::metadata(&m.receipt).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let v = V::parse(receipt.as_bytes()).unwrap();
    assert_eq!(
        v.get("failed").array()[0].get("id").text(),
        Some("repo-core")
    );
    assert_eq!(
        v.get("blocked_dependents").array()[0].get("id").text(),
        Some("repo-app")
    );
    assert_eq!(v.get("integrated").array()[0].text(), Some("repo-docs"));
    // The independent repo moved; the failed one and its dependent did not.
    assert_eq!(m.main_of(&iso, "repo-docs"), m.candidate("repo-docs"));
    assert_eq!(m.main_of(&iso, "repo-core"), before[0]);
    assert_eq!(m.main_of(&iso, "repo-app"), before[1]);
    assert_eq!(m.count(&iso, "repo-docs"), 1);
    assert_eq!(m.count(&iso, "repo-app"), 0);

    // Fix lives outside the manifest, so the same manifest bytes resume.
    fs::write(iso.home.path().join("core.fixed"), "").unwrap();
    let resumed = iso.run_with_services("land", iso.home.path(), &args, &[]);
    assert_eq!(resumed.0, 0, "{resumed:?}");
    assert!(
        resumed.1.contains("\"status\": \"integrated\""),
        "{}",
        resumed.1
    );
    assert!(
        resumed.1.contains("already integrated (earlier receipt"),
        "{}",
        resumed.1
    );
    for id in ["repo-core", "repo-app", "repo-docs"] {
        assert_eq!(m.main_of(&iso, id), m.candidate(id), "{id}");
    }
    // Integrated repos were not re-verified; the others ran once each.
    assert_eq!(m.count(&iso, "repo-docs"), 1);
    assert_eq!(m.count(&iso, "repo-core"), 1);
    assert_eq!(m.count(&iso, "repo-app"), 1);
    // A third run is a no-op.
    let again = iso.run_with_services("land", iso.home.path(), &args, &[]);
    assert_eq!(again.0, 0, "{again:?}");
    assert_eq!(m.count(&iso, "repo-app"), 1);
}

#[test]
fn batch_preview_pins_the_order_and_leaves_source_unchanged() {
    let iso = Isolated::new();
    let repo = iso.repo("ordered-preview");
    let version = iso.git_out(&repo, &["version"]);
    let mut version = version.split_whitespace().nth(2).unwrap().split('.');
    let major = version.next().unwrap().parse::<u32>().unwrap();
    let minor = version.next().unwrap().parse::<u32>().unwrap();
    if (major, minor) < (2, 38) {
        let branch = "refs/heads/main";
        let (code, out, err) = iso.run("land", &repo, &["batch-preview", "--base", branch, branch]);
        assert_eq!(code, 2, "{out}{err}");
        assert!(err.contains("requires Git 2.38"), "{err}");
        return;
    }
    let base = iso.git_out(&repo, &["rev-parse", "HEAD"]);
    let branch = |name: &str, from: &str, file: &str, content: &str| {
        iso.git(&repo, &["checkout", "-qb", name, from]);
        fs::write(repo.join(file), content).unwrap();
        iso.git(&repo, &["add", "--", file]);
        iso.git(&repo, &["commit", "-qm", name]);
        iso.git_out(&repo, &["rev-parse", "HEAD"])
    };
    let first = "refs/heads/oms/first";
    let first_alias = "refs/remotes/origin/first";
    let stacked = "refs/heads/oms/stacked";
    let independent = "refs/remotes/origin/independent";
    let conflicting = "refs/heads/oms/conflicting";
    let target = "refs/remotes/origin/main";
    let first_oid = branch("oms/first", &base, "a.txt", "first\n");
    let stacked_oid = branch("oms/stacked", &first_oid, "stacked.txt", "stacked\n");
    let independent_oid = branch("oms/independent", &base, "independent.txt", "solo\n");
    let conflicting_oid = branch("oms/conflicting", &base, "a.txt", "other\n");
    iso.git(&repo, &["checkout", "-q", "main"]);
    iso.git(&repo, &["update-ref", target, &base]);
    iso.git(&repo, &["update-ref", first_alias, &first_oid]);
    iso.git(&repo, &["update-ref", independent, &independent_oid]);
    fs::write(repo.join("local.txt"), "user work\n").unwrap();
    let source = || {
        (
            iso.git_out(
                &repo,
                &["for-each-ref", "--format=%(refname) %(objectname)"],
            ),
            iso.git_out(&repo, &["rev-parse", "HEAD"]),
            iso.git_out(&repo, &["worktree", "list", "--porcelain"]),
            iso.git_out(&repo, &["cat-file", "--batch-all-objects", "--batch-check"]),
            fs::read(repo.join(".git/index")).unwrap(),
            fs::read_to_string(repo.join("local.txt")).unwrap(),
        )
    };
    let before = source();
    let preview = |candidates: &[&str], code: i32| {
        let mut args = vec!["batch-preview", "--base", target, "--json"];
        args.extend_from_slice(candidates);
        let (actual, out, err) = iso.run("land", &repo, &args);
        assert_eq!(actual, code, "{out}{err}");
        V::parse(out.as_bytes()).unwrap()
    };
    let clean = preview(&[first, independent, stacked, first_alias], 0);
    assert_eq!(clean.get("status").text(), Some("clean"));
    assert_eq!(clean.get("base").get("oid").text(), Some(base.as_str()));
    let rows = clean.get("steps").array();
    assert_eq!(rows[0].get("oid").text(), Some(first_oid.as_str()));
    assert_eq!(rows[1].get("oid").text(), Some(independent_oid.as_str()));
    assert_eq!(rows[2].get("oid").text(), Some(stacked_oid.as_str()));
    assert_eq!(rows[2].get("depends_on").array().len(), 1);
    assert_eq!(rows[2].get("depends_on").array()[0].text(), Some(first));
    assert_eq!(rows[3].get("ref").text(), Some(first_alias));
    assert_eq!(rows[3].get("oid").text(), Some(first_oid.as_str()));
    assert_eq!(rows[3].get("status").text(), Some("already_present"));

    assert_eq!(
        preview(&[conflicting], 0).get("status").text(),
        Some("clean")
    );
    let user_git_config = iso.home.path().join(".config/git");
    fs::create_dir_all(&user_git_config).unwrap();
    let user_attributes = user_git_config.join("attributes");
    fs::write(&user_attributes, "a.txt merge=union\n").unwrap();
    let blocked = preview(
        &[first, independent, stacked, conflicting, "refs/heads/main"],
        1,
    );
    assert_eq!(blocked.get("status").text(), Some("conflict"));
    assert!(matches!(blocked.get("tree_oid"), V::Null));
    assert_eq!(
        blocked.get("conflict_paths").array()[0].text(),
        Some("a.txt")
    );
    let rows = blocked.get("steps").array();
    assert_eq!(rows[3].get("oid").text(), Some(conflicting_oid.as_str()));
    assert_eq!(rows[3].get("status").text(), Some("conflict"));
    assert_eq!(rows[4].get("status").text(), Some("blocked"));
    fs::remove_file(user_attributes).unwrap();

    let wrong_order = preview(&[stacked, first_alias, first], 3);
    let rows = wrong_order.get("steps").array();
    assert_eq!(rows[0].get("status").text(), Some("out_of_order"));
    assert_eq!(rows[0].get("depends_on").array().len(), 1);
    assert_eq!(
        rows[0].get("depends_on").array()[0].text(),
        Some(first_alias)
    );
    assert_eq!(rows[1].get("status").text(), Some("blocked"));
    assert_eq!(rows[2].get("status").text(), Some("blocked"));
    assert!(matches!(wrong_order.get("tree_oid"), V::Null));
    for extra in ["--pr", "--merge", "--local-merge", "--execute-manifest"] {
        let (code, out, err) = iso.run(
            "land",
            &repo,
            &["batch-preview", "--base", target, first, extra],
        );
        assert_eq!(code, 2, "{out}{err}");
        assert!(err.contains("accepts only"), "{err}");
    }
    assert_eq!(source(), before);
    assert!(!repo.join(".oms").exists());
    assert!(fs::read_dir(&iso.tmp).unwrap().next().is_none());

    // Simulate an independent ref update after pinning, during merge-tree.
    let git = iso.bin.join("git");
    let real_git = fs::read_link(&git).unwrap();
    fs::remove_file(&git).unwrap();
    fs::write(
        &git,
        r#"#!/bin/bash
for arg in "$@"; do
    if [[ "$arg" == merge-tree ]]; then
        "$PREVIEW_TEST_GIT" -C "$PREVIEW_TEST_REPO" update-ref "$PREVIEW_TEST_REF" "$PREVIEW_TEST_OID" || exit $?
        break
    fi
done
exec "$PREVIEW_TEST_GIT" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
    let (code, out, err) = iso.run_env(
        "land",
        &repo,
        &["batch-preview", "--base", target, first, "--json"],
        &[
            ("PREVIEW_TEST_GIT", real_git.to_str().unwrap()),
            ("PREVIEW_TEST_REPO", repo.to_str().unwrap()),
            ("PREVIEW_TEST_REF", first),
            ("PREVIEW_TEST_OID", &conflicting_oid),
        ],
    );
    assert_eq!(code, 3, "{out}{err}");
    let stale = V::parse(out.as_bytes()).unwrap();
    assert_eq!(stale.get("status").text(), Some("stale"));
    assert_eq!(stale.get("moved_refs").array()[0].text(), Some(first));
    assert!(matches!(stale.get("tree_oid"), V::Null));
    fs::remove_file(&git).unwrap();
    std::os::unix::fs::symlink(real_git, git).unwrap();
    iso.git(&repo, &["update-ref", first, &first_oid]);
    assert_eq!(source(), before);
    assert!(fs::read_dir(&iso.tmp).unwrap().next().is_none());

    iso.git(&repo, &["checkout", "-qb", "expected", &base]);
    for head in [first, independent, stacked] {
        iso.git(&repo, &["merge", "-q", "--no-ff", "--no-edit", head]);
    }
    let expected = iso.git_out(&repo, &["rev-parse", "HEAD^{tree}"]);
    assert_eq!(clean.get("tree_oid").text(), Some(expected.as_str()));
}

#[cfg(target_os = "linux")]
#[test]
fn batch_check_copied_candidates_are_bounded_and_cannot_supply_hosted_ci() {
    let iso = Isolated::new();
    let repo = iso.repo("ordered-check");
    let version = iso.git_out(&repo, &["version"]);
    let mut parts = version.split_whitespace().nth(2).unwrap().split('.');
    if (
        parts.next().unwrap().parse::<u32>().unwrap(),
        parts.next().unwrap().parse::<u32>().unwrap(),
    ) < (2, 38)
    {
        return;
    }
    fs::create_dir(repo.join("scripts")).unwrap();
    fs::write(
        repo.join("scripts/check.sh"),
        r#"#!/bin/bash
set -eu
[[ "$1 $2 $3 $5 $6" == "--affected --ci-parity --changed-from --changed-to HEAD" ]]
git merge-base --is-ancestor "$4" HEAD
[[ -z "$(git remote)" && ! -e .git/objects/info/alternates && ! -e user-untracked ]]
if [[ ${OMS_CT_BATCH_MODE:-} == output ]]; then
    for ((i = 0; i < 1024; i++)); do
        printf 'private-verifier-output\n'
    done
fi
[[ ! -e first-flag || ! -e final-flag ]]
"#,
    )
    .unwrap();
    fs::write(
        repo.join(".gitattributes"),
        "final-flag filter=fixture-smudge\n",
    )
    .unwrap();
    iso.git(&repo, &["add", "scripts/check.sh", ".gitattributes"]);
    iso.git(&repo, &["commit", "-qm", "verifier"]);
    let base = iso.git_out(&repo, &["rev-parse", "HEAD"]);
    let pin = |name: &str, from: &str, file: &str| {
        iso.git(&repo, &["checkout", "-qb", name, from]);
        fs::write(repo.join(file), "fixture\n").unwrap();
        iso.git(&repo, &["add", file]);
        iso.git(&repo, &["commit", "-qm", name]);
        iso.git_out(&repo, &["rev-parse", "HEAD"])
    };
    let first_oid = pin("oms/first", &base, "first-flag");
    let stacked_oid = pin("oms/stacked", &first_oid, "stacked-flag");
    let side_oid = pin("oms/side", &base, "final-flag");
    iso.git(&repo, &["checkout", "-q", "main"]);
    fs::write(
        repo.join("user-untracked"),
        "untouched
",
    )
    .unwrap();
    let base_ref = "refs/heads/main";
    let first = "refs/heads/oms/first";
    let stacked = "refs/heads/oms/stacked";
    let side = "refs/heads/oms/side";
    let names = [first, stacked, side];
    let state = || {
        (
            iso.git_out(&repo, &["rev-parse", "HEAD"]),
            iso.git_out(
                &repo,
                &["for-each-ref", "--format=%(refname) %(objectname)"],
            ),
            iso.git_out(&repo, &["worktree", "list", "--porcelain"]),
            iso.git_out(&repo, &["cat-file", "--batch-all-objects", "--batch-check"]),
            fs::read(repo.join(".git/index")).unwrap(),
            fs::read(repo.join("user-untracked")).unwrap(),
        )
    };
    let before = state();
    let preview = |refs: &[&str]| {
        let mut args = vec!["batch-preview", "--base", base_ref, "--json"];
        args.extend(refs);
        let (code, out, err) =
            iso.run_with_services("land", &repo, &args, &[("OMS_CT_BATCH_MODE", "never")]);
        assert_eq!(code, 0, "{out}{err}");
        V::parse(out.as_bytes()).unwrap()
    };
    let checked = |refs: &[&str], digest: &str, mode: &str, expected_code| {
        let mut args = vec![
            "batch-check",
            "--base",
            base_ref,
            "--expected-preview-sha256",
            digest,
            "--json",
        ];
        args.extend(refs);
        let (code, out, err) =
            iso.run_with_services("land", &repo, &args, &[("OMS_CT_BATCH_MODE", mode)]);
        assert_eq!(code, expected_code, "{out}{err}");
        assert!(!out.contains("private-verifier-output"), "{out}");
        assert!(out.len() < 8192, "unexpected diagnostic size");
        (out.clone(), V::parse(out.as_bytes()).unwrap())
    };
    let full = preview(&names);
    let digest = full.get("preview_sha256").text().unwrap();
    assert_eq!(digest.len(), 64);
    assert_eq!(
        full.get("steps").array()[1].get("depends_on").array(),
        &[V::from(first)]
    );
    let (_, stale) = checked(&[first, side, stacked], digest, "never", 3);
    assert_eq!(stale.get("status").text(), Some("stale"));
    assert!(stale.get("checks").array().is_empty());
    iso.git(&repo, &["update-ref", side, &stacked_oid, &side_oid]);
    let (_, stale) = checked(&names, digest, "never", 3);
    assert_eq!(stale.get("status").text(), Some("stale"));
    assert!(stale.get("checks").array().is_empty());
    iso.git(&repo, &["update-ref", side, &side_oid, &stacked_oid]);
    assert_eq!(state(), before);

    let mut race = vec![
        "batch-check",
        "--base",
        base_ref,
        "--expected-preview-sha256",
        digest,
        "--json",
    ];
    race.extend(names);
    let (code, out, err) = iso.run_with_services(
        "land",
        &repo,
        &race,
        &[
            ("OMS_CT_BATCH_MOVE_REF", side),
            ("OMS_CT_BATCH_MOVE_TO", &stacked_oid),
            ("OMS_CT_BATCH_MOVE_FROM", &side_oid),
        ],
    );
    assert_eq!(code, 3, "{out}{err}");
    let stale = V::parse(out.as_bytes()).unwrap();
    assert_eq!(stale.get("moved_refs").array(), &[V::from(side)]);
    assert_eq!(
        stale.get("checks").array().len(),
        1,
        "stale run cannot launch a prefix"
    );
    assert_eq!(
        stale.get("checks").array()[0].get("tree_oid"),
        full.get("tree_oid")
    );
    iso.git(&repo, &["update-ref", side, &side_oid, &stacked_oid]);
    assert_eq!(state(), before);

    let (_, outcome) = checked(&names, digest, "", 1);
    assert_eq!(outcome.get("status").text(), Some("failed"));
    assert_eq!(outcome.get("hosted_ci_evidence"), &V::Bool(false));
    let rows = outcome.get("checks").array();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get("tree_oid"), full.get("tree_oid"));
    assert_eq!(rows[0].get("candidate_count").py(), "3");
    assert_eq!(rows[0].get("outcome").text(), Some("failed"));
    assert_eq!(
        rows[1].get("tree_oid"),
        full.get("steps").array()[1].get("tree_oid")
    );
    assert_eq!(rows[1].get("candidate_count").py(), "2");
    assert_eq!(rows[1].get("outcome").text(), Some("passed"));
    assert!(
        rows.iter()
            .all(|row| row.get("scope").text() == Some("affected-ci-parity")
                && row.get("duration_ms").integer(false))
    );

    for (mode, code, status) in [
        ("cancel", 130, "cancelled"),
        ("output", 125, "output_limited"),
        ("setup-unavailable", 2, "unavailable"),
    ] {
        let (_, result) = checked(&names, digest, mode, code);
        assert_eq!(result.get("status").text(), Some(status));
        assert_eq!(result.get("checks").array().len(), 1);
    }
    let alone = preview(&[side]);
    let sentinel = iso.home.path().join("checkout-filter-ran");
    let global_config = iso.home.path().join(".gitconfig");
    let filter = format!(
        "[filter \"fixture-smudge\"]\n    smudge = \"printf fixture > '{}'; /bin/cat\"\n",
        sentinel.display(),
    );
    fs::write(&global_config, filter).unwrap();
    let (code, local_success, error) = iso.run_with_services(
        "land",
        &repo,
        &[
            "batch-check",
            "--base",
            base_ref,
            "--expected-preview-sha256",
            alone.get("preview_sha256").text().unwrap(),
            side,
            "--json",
        ],
        &[
            ("GIT_CONFIG_GLOBAL", global_config.to_str().unwrap()),
            ("GIT_CONFIG_NOSYSTEM", "0"),
        ],
    );
    assert!(
        !sentinel.exists(),
        "private Git copy ran an ambient smudge filter"
    );
    assert_eq!(code, 0, "{local_success}{error}");
    let parsed = V::parse(local_success.as_bytes()).unwrap();
    assert_eq!(parsed.get("status").text(), Some("passed"));
    assert_eq!(parsed.get("hosted_ci_evidence"), &V::Bool(false));
    let gh = iso.bin.join("gh");
    fs::write(
        &gh,
        b"#!/bin/bash\nprintf '%s' \"$OMS_CT_BATCH_DIAGNOSTIC\"\n",
    )
    .unwrap();
    fs::set_permissions(gh, fs::Permissions::from_mode(0o700)).unwrap();
    let (code, output, error) = iso.run_env(
        "ci-status",
        &repo,
        &[],
        &[("OMS_CT_BATCH_DIAGNOSTIC", &local_success)],
    );
    assert_eq!(code, 2, "{output}{error}");
    assert!(error.contains("unreadable run list"), "{output}{error}");

    assert_eq!(state(), before);
    assert!(!repo.join(".oms").exists());
    assert!(fs::read_dir(&iso.tmp).unwrap().next().is_none());
}

#[test]
fn manifest_check_publishes_nothing_and_execution_needs_the_publication_fence() {
    let iso = Isolated::new();
    let m = Manifest::new(&iso, false);
    let before = m.main_of(&iso, "repo-core");
    // Verification alone needs no services and moves no branch.
    let checked = iso.run("land", iso.home.path(), &m.args(&[]));
    assert_eq!(checked.0, 0, "{checked:?}");
    assert!(
        checked.1.contains("\"status\": \"verified\""),
        "{}",
        checked.1
    );
    assert_eq!(m.main_of(&iso, "repo-core"), before);
    // Publication fails closed without a native fence.
    let refused = iso.run("land", iso.home.path(), &m.args(&["--execute-manifest"]));
    assert_eq!(refused.0, 2, "{refused:?}");
    assert_eq!(m.main_of(&iso, "repo-core"), before);
}

#[test]
fn manifest_rejects_malformed_graphs_and_missing_receipts_with_exit_two() {
    let iso = Isolated::new();
    let m = Manifest::new(&iso, false);
    let text = fs::read_to_string(&m.path).unwrap();
    let write = |t: &str| fs::write(&m.path, t).unwrap();
    for (broken, needle) in [
        (
            text.replace(
                "\"depends_on\": [\"repo-core\"]",
                "\"depends_on\": [\"ghost\"]",
            ),
            "unknown depends_on",
        ),
        (
            text.replace("\"id\": \"repo-docs\"", "\"id\": \"repo-core\""),
            "duplicate repo id",
        ),
        (
            text.replace("\"depends_on\": []", "\"depends_on\": [\"repo-app\"]"),
            "cycle",
        ),
        (
            text.replace(
                "\"depends_on\": [\"repo-core\"]",
                "\"depends_on\": \"repo-core\"",
            ),
            "depends_on must be an array",
        ),
        (text.replacen(&m.repos[0].2, "abc", 1), "40 hex"),
    ] {
        write(&broken);
        let r = iso.run("land", iso.home.path(), &m.args(&[]));
        assert_eq!(r.0, 2, "{needle}: {r:?}");
        assert!(r.2.contains(needle), "{needle}: {r:?}");
        assert!(!m.receipt.exists());
    }
    write(&text);
    let (code, _, err) = iso.run(
        "land",
        iso.home.path(),
        &["--check-manifest", m.path.to_str().unwrap()],
    );
    assert_eq!(code, 2);
    assert!(err.contains("required together"), "{err}");
}

#[test]
fn manifest_publish_refuses_checked_out_target_drift() {
    let iso = Isolated::new();
    let repo = iso.repo("drift");
    iso.git(&repo, &["checkout", "-q", "-b", "cand"]);
    let inter_sha = iso.commit_file(&repo, "inter.txt");
    let cand_sha = iso.commit_file(&repo, "cand.txt");
    iso.git(&repo, &["checkout", "-q", "main"]);

    let manifest_path = iso.home.path().join("drift-manifest.json");
    let receipt_path = iso.home.path().join("drift-receipt.json");
    let verify = format!("git -C {} merge -q --ff-only {inter_sha}", repo.display());
    fs::write(
        &manifest_path,
        format!(
            "{{\"schema\": 1, \"repos\": [{{\"id\": \"drift\", \"path\": \"{}\", \"target_ref\": \"main\", \"candidate_sha\": \"{cand_sha}\", \"depends_on\": [], \"verify_cmd\": [\"bash\", \"-c\", \"{verify}\"]}}]}}",
            repo.display()
        ),
    )
    .unwrap();

    let (code, out, err) = iso.run_with_services(
        "land",
        iso.home.path(),
        &[
            "--check-manifest",
            manifest_path.to_str().unwrap(),
            "--manifest-receipt",
            receipt_path.to_str().unwrap(),
            "--execute-manifest",
        ],
        &[],
    );
    assert_eq!(code, 3, "out={out} err={err}");
    assert!(
        out.contains("target branch moved during verification"),
        "{out}"
    );
    let receipt = fs::read_to_string(&receipt_path).unwrap();
    assert!(
        receipt.contains("target branch moved during verification"),
        "{receipt}"
    );
    assert_eq!(iso.git_out(&repo, &["rev-parse", "main"]), inter_sha);
}

const GH_PROJECT: &str = "# P\n\n## Collaboration\n\n- GitHub project: example-org/example-repo\n";
const GH_COMMENTS: &str = "repos/example-org/example-repo/issues/3/comments?per_page=100&page=1";
const GH_PULL: &str = "repos/example-org/example-repo/pulls/7";
const GH_MERGED: &str = r#""state":"closed","merged_at":"2026-11-01T00:00:00Z","merged":true"#;
const GH_POST: [&str; 6] = ["post-evidence", "--issue", "3", "--pull", "7", "--yes"];
const GH_USER_GET: &str = "api --method GET -H Accept: application/vnd.github+json user";

/// `oms github` sandbox: a repo with a github.com origin and a bash-builtin
/// fake `gh` that logs argv, answers GETs from `GET-<endpoint>` files, and
/// turns a POST into the stored comment GitHub would list, answering with
/// that comment. Switch files in `dir` alter the answer: `post.fail` exits 1,
/// `post.interrupt` dies of SIGINT, and `post.issue`, `post.login`,
/// `post.htmlseg`, `post.htmlissue`, `post.frag` and `post.body` replace the
/// echoed issue_url number, author, html_url segment, number and fragment id,
/// and JSON-escaped body. Endpoints match case-insensitively, as on GitHub.
struct GhRepo {
    repo: PathBuf,
    gh: PathBuf,
    log: PathBuf,
    dir: PathBuf,
}
impl GhRepo {
    fn new(iso: &Isolated, name: &str, project: bool) -> Self {
        let repo = iso.repo(name);
        iso.git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "git@github.com:example-org/example-repo.git",
            ],
        );
        if project {
            fs::write(repo.join("PROJECT.md"), GH_PROJECT).unwrap();
        }
        let dir = iso.home.path().join(format!("{name}-gh"));
        fs::create_dir_all(&dir).unwrap();
        let (gh, log) = (dir.join("fake-gh"), dir.join("gh.log"));
        let script = format!(
            r#"#!{bash}
printf '%s\n' "$*" >> '{log}'
dir='{dir}' method=GET endpoint= body=
args=("$@")
after=
for ((i = 0; i < ${{#args[@]}}; i++)); do
  case "${{args[i]}}" in
    after=*) after=${{args[i]#after=}} ;;
  esac
done
after_key=${{after//[^a-zA-Z0-9]/_}}
case "$1 $2" in
  "pr list") panel=panel-prs ;;
  "issue list") panel=panel-issues ;;
  "issue view"|"pr view") panel=panel-lookup ;;
  "api graphql")
    case "$*" in
      *'projectV2(number'*)
        panel=panel-board
        if [ -n "$after_key" ] && {{ [ -f "$dir/panel-board-after-$after_key" ] || [ -f "$dir/panel-board-after-$after_key-timeout" ]; }}; then
          panel="panel-board-after-$after_key"
        fi ;;
      *'work:issues('*)
        panel=panel-inventory
        if [ -n "$after_key" ] && {{ [ -f "$dir/panel-inventory-issues-after-$after_key" ] || [ -f "$dir/panel-inventory-issues-after-$after_key-timeout" ]; }}; then
          panel="panel-inventory-issues-after-$after_key"
        elif [ -f "$dir/panel-inventory-issues" ] || [ -f "$dir/panel-inventory-issues-timeout" ]; then
          panel=panel-inventory-issues
        fi ;;
      *'work:pullRequests('*)
        panel=panel-inventory
        if [ -n "$after_key" ] && {{ [ -f "$dir/panel-inventory-pulls-after-$after_key" ] || [ -f "$dir/panel-inventory-pulls-after-$after_key-timeout" ]; }}; then
          panel="panel-inventory-pulls-after-$after_key"
        elif [ -f "$dir/panel-inventory-pulls" ] || [ -f "$dir/panel-inventory-pulls-timeout" ]; then
          panel=panel-inventory-pulls
        fi ;;
      *) panel=panel-projects ;;
    esac ;;
  *) panel= ;;
esac
if [ -n "$panel" ]; then
  if [ -f "$dir/$panel-timeout" ]; then exit 124; fi
  [ -f "$dir/$panel" ] || exit 1
  printf '%s\n' "$(<"$dir/$panel")"
  if [ -f "$dir/$panel-failed" ]; then exit 1; fi
  exit 0
fi
for ((i = 0; i < ${{#args[@]}}; i++)); do
  case "${{args[i]}}" in
    --method) method=${{args[i+1]}} ;;
    repos/*|user) endpoint=${{args[i]}} ;;
    body=*) body=${{args[i]#body=}} ;;
  esac
done
key=${{endpoint,,}}; key=${{key//[^a-z0-9]/_}}
if [ "$method" = POST ]; then
  e=${{body//\\/\\\\}}; e=${{e//\"/\\\"}}; e=${{e//$'\t'/\\t}}; e=${{e//$'\r'/\\r}}; e=${{e//$'\n'/\\n}}
  api=https://api.github.com/repos/example-org/example-repo/issues
  web=https://github.com/example-org/example-repo
  printf '[{{"id":4242,"user":{{"login":"oms-bot"}},"body":"%s","issue_url":"%s/3","html_url":"%s/issues/3#issuecomment-4242"}}]\n' "$e" "$api" "$web" > "$dir/GET-${{key}}_per_page_100_page_1"
  [ -f "$dir/post.fail" ] && exit 1
  [ -f "$dir/post.interrupt" ] && {{ kill -INT $$; exit 130; }}
  issue=3 login=oms-bot seg=issues hissue=3 frag=4242
  [ -f "$dir/post.issue" ] && issue=$(<"$dir/post.issue")
  [ -f "$dir/post.htmlseg" ] && seg=$(<"$dir/post.htmlseg")
  [ -f "$dir/post.htmlissue" ] && hissue=$(<"$dir/post.htmlissue")
  [ -f "$dir/post.login" ] && login=$(<"$dir/post.login")
  [ -f "$dir/post.frag" ] && frag=$(<"$dir/post.frag")
  [ -f "$dir/post.body" ] && e=$(<"$dir/post.body")
  printf '{{"id":4242,"user":{{"login":"%s"}},"body":"%s","issue_url":"%s/%s","html_url":"%s/%s/%s#issuecomment-%s"}}\n' "$login" "$e" "$api" "$issue" "$web" "$seg" "$hissue" "$frag"
  exit 0
fi
[ -f "$dir/GET-$key" ] || exit 1
printf '%s\n' "$(<"$dir/GET-$key")"
"#,
            bash = which("bash").display(),
            log = log.display(),
            dir = dir.display(),
        );
        fs::write(&gh, script).unwrap();
        fs::set_permissions(&gh, fs::Permissions::from_mode(0o700)).unwrap();
        Self { repo, gh, log, dir }
    }
    fn respond(&self, endpoint: &str, body: &str) {
        let key: String = endpoint
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        fs::write(self.dir.join(format!("GET-{key}")), body).unwrap();
    }
    /// A declared repo whose pull #7 is cached as merged, authenticated as
    /// `oms-bot`, with an empty comment list on issue #3.
    fn ready(iso: &Isolated, name: &str) -> Self {
        let r = Self::new(iso, name, true);
        r.respond(
            GH_PULL,
            &gh_item("pull", 7, "example-org/example-repo", GH_MERGED),
        );
        let (code, _, err) = r.run(iso, &["refresh", "--pull", "7", "--ttl-s", "600"]);
        assert_eq!(code, 0, "{err}");
        r.respond(GH_COMMENTS, "[]");
        r.respond("user", r#"{"login":"oms-bot"}"#);
        r
    }
    fn run(&self, iso: &Isolated, args: &[&str]) -> (i32, String, String) {
        self.run_in(iso, &self.repo, args)
    }
    fn run_in(&self, iso: &Isolated, cwd: &Path, args: &[&str]) -> (i32, String, String) {
        iso.run_env(
            "github",
            cwd,
            args,
            &[("OMS_GH_BIN", self.gh.to_str().unwrap())],
        )
    }
    fn calls(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }
    fn posts(&self) -> usize {
        self.calls().matches("--method POST").count()
    }
    fn user_gets(&self) -> usize {
        self.calls().lines().filter(|l| *l == GH_USER_GET).count()
    }
    fn cache(&self) -> Option<String> {
        fs::read_to_string(self.repo.join(".oms/github/cache.jsonl")).ok()
    }
    fn ledger_path(&self) -> PathBuf {
        self.repo.join(".oms/github/writes.jsonl")
    }
    fn ledger(&self) -> String {
        fs::read_to_string(self.ledger_path()).unwrap_or_default()
    }
    fn phases(&self) -> Vec<String> {
        self.ledger()
            .lines()
            .map(|l| {
                let tail = l.split("\"phase\":\"").nth(1).expect("phase field");
                tail.split('"').next().unwrap().to_owned()
            })
            .collect()
    }
}

/// The evidence marker for issue #3 and pull #7 of the sandbox origin.
fn gh_marker() -> String {
    let key =
        Sha256::digest(b"post-evidence|example-org/example-repo#3|example-org/example-repo#7");
    format!("<!-- oms-evidence:{key:x} -->")
}

/// A one-comment list page as GitHub returns it for `issue`; `body` must
/// already be JSON-escaped.
fn gh_comment(id: u32, login: &str, body: &str, issue: u32) -> String {
    format!(
        r#"[{{"id":{id},"user":{{"login":"{login}"}},"body":"{body}","issue_url":"https://api.github.com/repos/example-org/example-repo/issues/{issue}","html_url":"https://github.com/example-org/example-repo/issues/{issue}#issuecomment-{id}"}}]"#
    )
}

/// The JSON-escaped comment post-evidence sends for issue #3 and pull #7.
fn gh_evidence(receipt: &str) -> String {
    format!(
        "OMS merge evidence for example-org/example-repo#3\\n\\n- Pull request: \
         example-org/example-repo#7\\n- Merge state: merged\\n- Land receipt: {receipt}\\n\\n{}\\n",
        gh_marker()
    )
}

/// Write a land receipt into `repo`'s `delivery::state_directory`, whose
/// name ends in the POSIX cksum of the repository path.
fn gh_land_receipt(iso: &Isolated, repo: &Path, file: &str, url: &str, sha: &str) {
    let raw = repo.as_os_str().as_encoded_bytes();
    let mut crc = 0u32;
    let mut add = |b: u8| {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04c1_1db7
            } else {
                crc << 1
            };
        }
    };
    raw.iter().for_each(|b| add(*b));
    let mut size = raw.len();
    while size != 0 {
        add((size & 255) as u8);
        size >>= 8;
    }
    let name = repo.file_name().unwrap().to_str().unwrap();
    let state = iso.home.path().join(".local/state");
    let dir = state
        .join("oh-my-setting/land")
        .join(format!("{name}-{}-{}", !crc, raw.len()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(file),
        format!(r#"{{"pr_number":7,"pr_url":"{url}","sha":"{sha}"}}"#),
    )
    .unwrap();
    strip_group_world_write(&state);
}

fn gh_item(kind: &str, number: u32, slug: &str, extra: &str) -> String {
    let (html, api) = if kind == "issue" {
        ("issues", "issues")
    } else {
        ("pull", "pulls")
    };
    format!(
        r#"{{"number":{number},"html_url":"https://github.com/{slug}/{html}/{number}","url":"https://api.github.com/repos/{slug}/{api}/{number}","title":"Fix\u0007 LEAK-title","labels":[{{"name":"bug"}}],"body":"LEAK-body",{extra}}}"#
    )
}

#[test]
fn github_status_is_offline_and_refresh_caches_only_validated_rows() {
    let iso = Isolated::new();
    let r = GhRepo::new(&iso, "ghstatus", true);
    fs::create_dir_all(r.repo.join(".oms/task")).unwrap();
    fs::write(
        r.repo.join(".oms/task/current.md"),
        "# Task\n\n- github_issue: example-org/example-repo#3\n\n## Goal\n\nx\n",
    )
    .unwrap();
    fs::create_dir_all(r.repo.join(".oms/plan")).unwrap();
    fs::write(
        r.repo.join(".oms/plan/tasks.json"),
        r#"{"tasks":{"T1":{"issue":"example-org/example-repo#3"}}}"#,
    )
    .unwrap();
    let (code, out, err) = r.run(&iso, &["status", "--json"]);
    assert_eq!(code, 0, "{err}");
    for needle in [
        "\"project\": \"example-org/example-repo\"",
        "\"origin\": \"example-org/example-repo\"",
        "\"freshness\": \"unavailable\"",
        "\"task\": \"T1\"",
    ] {
        assert!(out.contains(needle), "{needle}: {out}");
    }
    let report = V::parse(out.as_bytes()).unwrap();
    let navigation = report.get("navigation");
    for (key, url) in [
        ("repository", "https://github.com/example-org/example-repo"),
        (
            "issues",
            "https://github.com/example-org/example-repo/issues",
        ),
        (
            "pull_requests",
            "https://github.com/example-org/example-repo/pulls",
        ),
        (
            "actions",
            "https://github.com/example-org/example-repo/actions",
        ),
        ("wiki", "https://github.com/example-org/example-repo/wiki"),
    ] {
        assert_eq!(navigation.get(key).text(), Some(url), "{key}: {out}");
    }
    let links = report.get("linked").array();
    assert_eq!(links.len(), 2);
    for (row, source) in links.iter().zip(["task", "plan"]) {
        assert_eq!(row.get("source").text(), Some(source));
        assert_eq!(
            row.get("url").text(),
            Some("https://github.com/example-org/example-repo/issues/3")
        );
    }
    assert!(r.calls().is_empty() && r.cache().is_none());
    let issue = "repos/example-org/example-repo/issues/3";
    let open = r#""state":"open""#;
    for (case, body) in [
        (
            "wrong repo",
            gh_item("issue", 3, "other-org/example-repo", open),
        ),
        (
            "number",
            gh_item("issue", 4, "example-org/example-repo", open),
        ),
        (
            "state",
            gh_item("issue", 3, "example-org/example-repo", r#""state":"x""#),
        ),
        (
            "pull as issue",
            gh_item(
                "issue",
                3,
                "example-org/example-repo",
                r#""state":"open","pull_request":{}"#,
            ),
        ),
        ("malformed", r#"{"number":3,"#.to_owned()),
        (
            "duplicate key",
            format!(
                "{{\"number\":4,{}",
                &gh_item("issue", 3, "example-org/example-repo", open)[1..]
            ),
        ),
    ] {
        r.respond(issue, &body);
        let (code, out, err) = r.run(&iso, &["refresh", "--issue", "3"]);
        assert_ne!(code, 0, "{case}: {out}");
        assert!(!err.contains("LEAK"), "{case}: {err}");
        assert!(r.cache().is_none(), "{case}");
    }
    fs::remove_file(
        r.dir
            .join(format!("GET-{}", issue.replace(['/', '-'], "_"))),
    )
    .unwrap();
    let (code, _, err) = r.run(&iso, &["refresh", "--issue", "3"]);
    assert_ne!(code, 0);
    assert!(err.contains("gh not authenticated"), "{err}");
    assert!(r.cache().is_none());
    let (code, _, err) = r.run(&iso, &["refresh", "--issue", "other-org/example-repo#3"]);
    assert_eq!(code, 2);
    assert!(err.contains("same-repository"), "{err}");

    r.respond(
        issue,
        &gh_item("issue", 3, "example-org/example-repo", open),
    );
    let (code, out, err) = r.run(&iso, &["refresh", "--linked", "--ttl-s", "600"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "refreshed example-org/example-repo#3 (issue, open)\n");
    let cache = r.cache().unwrap();
    assert_eq!(cache.lines().count(), 1, "{cache}");
    assert!(cache.contains("\"Fix  LEAK-title\"") && cache.contains("\"ttl_s\":600"));
    assert!(!cache.contains("LEAK-body") && cache.contains("\"body_sha256\":"));
    let before = r.calls();
    let (code, out, _) = r.run(&iso, &["status"]);
    assert_eq!(code, 0);
    assert!(
        out.contains("task: example-org/example-repo#3 [fresh] open Fix  LEAK-title")
            && out.contains("plan T1: example-org/example-repo#3 [fresh]"),
        "{out}"
    );
    for line in [
        "repository: https://github.com/example-org/example-repo",
        "issues: https://github.com/example-org/example-repo/issues",
        "pull requests: https://github.com/example-org/example-repo/pulls",
        "actions: https://github.com/example-org/example-repo/actions",
        "wiki: https://github.com/example-org/example-repo/wiki",
    ] {
        assert!(out.lines().any(|actual| actual == line), "{out}");
    }
    assert_eq!(
        out.matches("https://github.com/example-org/example-repo/issues/3")
            .count(),
        2
    );
    assert_eq!(r.calls(), before, "status must never invoke gh");

    fs::write(
        r.repo.join("PROJECT.md"),
        GH_PROJECT.replace("example-org/", "other-org/"),
    )
    .unwrap();
    let (code, out, _) = r.run(&iso, &["status"]);
    assert_eq!(code, 1);
    assert!(
        out.contains("error: PROJECT.md declares a different GitHub project"),
        "{out}"
    );
    assert!(!out.contains("https://github.com/"), "{out}");
    let (code, out, _) = r.run(&iso, &["status", "--json"]);
    assert_eq!(code, 1, "{out}");
    let report = V::parse(out.as_bytes()).unwrap();
    assert_eq!(report.get("navigation"), &V::Null);
    assert!(
        report
            .get("linked")
            .array()
            .iter()
            .all(|row| row.get("url") == &V::Null)
    );
    let (code, _, err) = r.run(&iso, &["refresh", "--issue", "3"]);
    assert_eq!(code, 2);
    assert!(err.contains("different GitHub project"), "{err}");
    assert_eq!(r.calls(), before);

    // A clean checkout has no PROJECT.md: the committed declaration alone
    // turns the mode on, and only its HEAD blob counts.
    let plain = GhRepo::new(&iso, "ghplain", false);
    let (code, out, err) = plain.run(&iso, &["status"]);
    assert_eq!(
        (code, out.lines().next()),
        (0, Some("project mode: off")),
        "{err}"
    );
    let t = GhRepo::new(&iso, "ghtracked", false);
    let tracked = t.repo.join(".github/oms-project.md");
    fs::create_dir_all(tracked.parent().unwrap()).unwrap();
    fs::write(&tracked, GH_PROJECT).unwrap();
    iso.git(&t.repo, &["add", ".github/oms-project.md"]);
    iso.git(&t.repo, &["commit", "-q", "-m", "declare"]);
    strip_group_world_write(&t.repo);
    fs::write(&tracked, GH_PROJECT.replace("example-org/", "other-org/")).unwrap();
    let (code, out, err) = t.run(&iso, &["status", "--json"]);
    assert_eq!(code, 0, "{err}");
    for needle in [
        "\"project\": \"example-org/example-repo\"",
        "\"project_source\": \"tracked\"",
        "\"project_active\": true",
    ] {
        assert!(out.contains(needle), "{needle}: {out}");
    }
    assert_eq!(
        V::parse(out.as_bytes())
            .unwrap()
            .get("navigation")
            .get("repository")
            .text(),
        Some("https://github.com/example-org/example-repo")
    );
    fs::write(t.repo.join("PROJECT.md"), GH_PROJECT).unwrap();
    let (code, out, _) = t.run(&iso, &["status"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.starts_with("project mode: on (example-org/example-repo, both)\n"),
        "{out}"
    );
    // A fork inherits the upstream's committed declaration without opting in.
    fs::remove_file(t.repo.join("PROJECT.md")).unwrap();
    iso.git(
        &t.repo,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:fork-org/example-repo.git",
        ],
    );
    fs::create_dir_all(t.repo.join(".oms/task")).unwrap();
    fs::write(
        t.repo.join(".oms/task/current.md"),
        "# Task\n\n- github_issue: #3\n",
    )
    .unwrap();
    let (code, out, err) = t.run(&iso, &["status"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.starts_with(
            "project mode: inactive (.github/oms-project.md names example-org/example-repo; \
             origin is fork-org/example-repo)\n"
        ),
        "{out}"
    );
    assert!(
        out.contains("task: fork-org/example-repo#3 [unavailable]"),
        "{out}"
    );
    assert!(!out.contains("https://github.com/"), "{out}");
    let (code, out, _) = t.run(&iso, &["status", "--json"]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("\"project_active\": false")
            && out.contains("\"project_inactive_reason\": \"fork\""),
        "{out}"
    );
    let report = V::parse(out.as_bytes()).unwrap();
    assert_eq!(report.get("navigation"), &V::Null);
    let links = report.get("linked").array();
    assert_eq!(links.len(), 1, "{out}");
    assert_eq!(
        links[0].get("reference").text(),
        Some("fork-org/example-repo#3")
    );
    assert_eq!(links[0].get("url"), &V::Null);
    for args in [
        &["refresh", "--linked"][..],
        &["post-evidence", "--issue", "3", "--pull", "7", "--yes"],
    ] {
        let (code, _, err) = t.run(&iso, args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(
            err.contains("project mode is not active"),
            "{args:?}: {err}"
        );
    }
    iso.git(&t.repo, &["remote", "remove", "origin"]);
    let (code, out, err) = t.run(&iso, &["status"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.starts_with(
            "project mode: inactive (.github/oms-project.md names example-org/example-repo; \
             origin is missing or not a github.com remote)\n"
        ),
        "{out}"
    );
    let (_, out, _) = t.run(&iso, &["status", "--json"]);
    assert!(
        out.contains("\"project_inactive_reason\": \"origin\""),
        "{out}"
    );
    assert_eq!(
        plain.calls() + &t.calls(),
        "",
        "status must never invoke gh"
    );
}

#[test]
fn github_adopt_merged_applies_only_the_previewed_selection() {
    let iso = Isolated::new();
    let r = GhRepo::new(&iso, "ghadopt", true);
    let list =
        "repos/example-org/example-repo/pulls?state=closed&sort=updated&direction=desc&per_page=5";
    let merged = r#""state":"closed","merged_at":"2026-11-01T00:00:00Z""#;
    let unmerged = r#""state":"closed","merged_at":null"#;
    let listing = format!(
        "[{},{}]",
        gh_item("pull", 7, "example-org/example-repo", merged),
        gh_item("pull", 8, "example-org/example-repo", unmerged)
    );
    r.respond(list, &listing);
    let preview = |r: &GhRepo| {
        let (code, out, err) = r.run(&iso, &["adopt-merged", "--limit", "5"]);
        assert_eq!(code, 0, "{err}");
        let sha = out
            .lines()
            .find_map(|l| l.strip_prefix("selection-sha256: "))
            .expect("selection sha")
            .to_owned();
        (out, sha)
    };
    let (out, sha) = preview(&r);
    assert!(
        out.contains("example-org/example-repo#7  Fix  LEAK-title") && !out.contains("#8"),
        "{out}"
    );
    assert!(r.cache().is_none(), "the preview writes nothing");
    for args in [
        vec!["adopt-merged", "--limit", "5", "--apply"],
        vec![
            "adopt-merged",
            "--limit",
            "5",
            "--apply",
            "--expected-sha256",
            &"0".repeat(64),
        ],
        vec!["adopt-merged", "--limit", "51"],
        vec!["adopt-merged", "--limit", "5", "--expected-sha256", &sha],
    ] {
        let (code, _, err) = r.run(&iso, &args);
        assert_eq!(code, 2, "{args:?}: {err}");
        assert!(r.cache().is_none(), "{args:?}");
    }
    let apply: [&str; 6] = [
        "adopt-merged",
        "--limit",
        "5",
        "--apply",
        "--expected-sha256",
        &sha,
    ];
    // A title edit between the preview and --apply changes the selection.
    r.respond(list, &listing.replace("LEAK-title", "LEAK-edited"));
    let (code, _, err) = r.run(&iso, &apply);
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("rerun the preview") && r.cache().is_none(),
        "{err}"
    );
    // '|' survives title and label sanitizing, so field boundaries must be
    // part of the digest: moving it from the title into a label is an edit.
    let fields = r#""title":"Fix\u0007 LEAK-title","labels":[{"name":"bug"}]"#;
    let split = |title: &str, label: &str| {
        listing.replace(
            fields,
            &format!(r#""title":"{title}","labels":[{{"name":"{label}"}}]"#),
        )
    };
    r.respond(list, &split("Fix|LEAK", "title"));
    let (_, moved) = preview(&r);
    assert_ne!(moved, sha);
    r.respond(list, &split("Fix", "LEAK|title"));
    let (code, _, err) = r.run(
        &iso,
        &[
            "adopt-merged",
            "--limit",
            "5",
            "--apply",
            "--expected-sha256",
            &moved,
        ],
    );
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("rerun the preview") && r.cache().is_none(),
        "{err}"
    );
    r.respond(list, &listing);
    let (code, out, err) = r.run(&iso, &apply);
    assert_eq!(code, 0, "{err}");
    assert!(out.starts_with("adopted 1 merged pull request(s)"), "{out}");
    let cache = r.cache().unwrap();
    assert_eq!(cache.lines().count(), 1);
    assert!(
        cache.contains("\"reference\":\"example-org/example-repo#7\"")
            && cache.contains("\"state\":\"merged\"")
    );
}

#[test]
fn github_post_evidence_is_gated_and_never_reposts() {
    let iso = Isolated::new();
    let off = GhRepo::new(&iso, "ghoff", false);
    let (code, _, err) = off.run(&iso, &["post-evidence", "--issue", "3", "--pull", "7"]);
    assert_eq!(code, 2);
    assert!(err.contains("pass --yes"), "{err}");
    let args = GH_POST;
    let (code, _, err) = off.run(&iso, &args);
    assert_eq!(code, 2);
    assert!(err.contains("requires PROJECT.md"), "{err}");
    assert_eq!(off.calls(), "");

    for (name, fail) in [("ghpost", false), ("ghunknown", true)] {
        let r = GhRepo::new(&iso, name, true);
        let (code, _, err) = r.run(&iso, &args);
        assert_eq!(code, 2);
        assert!(err.contains("run `oms github refresh --pull REF`"), "{err}");
        assert_eq!(r.calls(), "", "no cache row, no network");
        r.respond(
            GH_PULL,
            &gh_item("pull", 7, "example-org/example-repo", GH_MERGED),
        );
        assert_eq!(
            r.run(&iso, &["refresh", "--pull", "7", "--ttl-s", "600"]).0,
            0
        );
        // A forged marker by another author must not suppress the post.
        r.respond(GH_COMMENTS, &gh_comment(1, "intruder", &gh_marker(), 3));
        r.respond("user", r#"{"login":"OMS-bot"}"#);
        // The same pull number on another remote is not this pull's receipt.
        let foreign = "f".repeat(40);
        gh_land_receipt(
            &iso,
            &r.repo,
            "other.json",
            "https://github.com/other-org/other-repo/pull/7",
            &foreign,
        );
        if fail {
            fs::write(r.dir.join("post.fail"), "").unwrap();
        }
        let (code, out, err) = r.run(&iso, &args);
        if fail {
            assert_eq!(code, 1, "{out}");
            assert!(err.contains("outcome is unknown"), "{err}");
            assert_eq!(r.phases(), ["prepared", "unknown"], "{}", r.ledger());
        } else {
            assert_eq!(code, 0, "{err}");
            assert_eq!(
                out,
                "posted evidence comment 4242 on example-org/example-repo#3\n"
            );
            assert_eq!(r.phases(), ["prepared", "complete"], "{}", r.ledger());
        }
        let text = r.ledger();
        assert!(text.contains("Merge state: merged") && !text.contains("oms-evidence"));
        assert!(
            text.contains("Land receipt: not recorded locally")
                && !text.contains(&foreign)
                && !r.calls().contains(&foreign),
            "{text}"
        );
        if fail {
            // A retry resends only the prepared body, as the prepared account.
            let (head, newest) = text.trim_end().rsplit_once('\n').unwrap();
            let sha = format!("`{}`", "a".repeat(40));
            let marker = gh_marker();
            let key = marker
                .strip_prefix("<!-- oms-evidence:")
                .and_then(|m| m.strip_suffix(" -->"))
                .unwrap();
            for (n, tampered) in [
                text.replace(key, &"0".repeat(64)),
                text.replace(
                    r#""target":"example-org/example-repo#3""#,
                    r##""target":"#3""##,
                ),
                text.replace(
                    "Pull request: example-org/example-repo#7",
                    "Pull request: example-org/example-repo#8",
                ),
                text.replace("not recorded locally", "not recorded locally (edited)"),
                // A renderable body on the newest row alone still disagrees.
                format!("{head}\n{}\n", newest.replace("not recorded locally", &sha)),
            ]
            .into_iter()
            .enumerate()
            {
                assert_ne!(tampered, text, "edit {n}");
                fs::write(r.ledger_path(), &tampered).unwrap();
                let (code, _, err) = r.run(&iso, &args);
                assert_eq!(code, 2, "edit {n}: {err}");
                assert!(
                    err.contains(
                        "evidence receipt is inconsistent; repair .oms/github/writes.jsonl"
                    ),
                    "edit {n}: {err}"
                );
                assert_eq!(r.ledger(), tampered, "edit {n}: no receipt row is added");
            }
            fs::write(r.ledger_path(), &text).unwrap();
            r.respond("user", r#"{"login":"other-bot"}"#);
            let before = r.user_gets();
            let (code, _, err) = r.run(&iso, &args);
            assert_eq!(code, 2, "{err}");
            assert!(
                err.contains(
                    "authenticated GitHub account differs from the one that prepared this \
                     evidence; nothing was posted"
                ),
                "{err}"
            );
            assert_eq!(r.user_gets(), before + 1, "a retry re-reads the account");
            assert_eq!(r.ledger(), text);
            r.respond("user", r#"{"login":"OMS-bot"}"#);
            // An own marker comment reconciles only with the prepared body.
            let exact = gh_evidence("not recorded locally");
            let edited = exact.replace("Merge state: merged", "Merge state: open");
            r.respond(GH_COMMENTS, &gh_comment(4242, "oms-bot", &edited, 3));
            let (code, _, err) = r.run(&iso, &args);
            assert_eq!(code, 2, "{err}");
            assert!(
                err.contains(
                    "evidence marker comment 4242 does not carry the prepared receipt body; \
                     nothing was posted"
                ),
                "{err}"
            );
            assert_eq!((r.posts(), r.ledger()), (1, text.clone()));
            // The prepared body without its final newline still reconciles.
            let listed = exact.strip_suffix("\\n").unwrap();
            r.respond(GH_COMMENTS, &gh_comment(4242, "oms-bot", listed, 3));
        }
        // Another spelling of the same origin maps to the same receipt, and a
        // retry under it keeps the receipt's own spellings.
        let respell = || {
            iso.git(
                &r.repo,
                &[
                    "remote",
                    "set-url",
                    "origin",
                    "https://github.com/Example-Org/Example-Repo",
                ],
            )
        };
        if fail {
            respell();
        }
        let users = r.user_gets();
        let (code, out, err) = r.run(&iso, &args);
        assert_eq!(code, 0, "{err}");
        if fail {
            assert!(
                out.contains("already present on example-org/example-repo#3 (comment 4242)"),
                "{out}"
            );
            assert_eq!(r.phases(), ["prepared", "unknown", "complete"]);
            assert_eq!(r.user_gets(), users + 1, "a retry re-reads the account");
            let ledger = r.ledger();
            let complete = ledger.lines().last().unwrap();
            assert!(
                complete.contains(r#""target":"example-org/example-repo#3""#)
                    && complete.contains(r#""pull":"example-org/example-repo#7""#),
                "{complete}"
            );
        } else {
            assert!(out.contains("already posted"), "{out}");
            assert_eq!(r.phases(), ["prepared", "complete"]);
            assert_eq!(r.user_gets(), users, "a completed receipt is offline");
            // A complete row must still name a real comment id.
            let text = r.ledger();
            let tampered = text.replace(r#""comment_id":"4242""#, r#""comment_id":"x""#);
            assert_ne!(tampered, text);
            fs::write(r.ledger_path(), &tampered).unwrap();
            let (code, _, err) = r.run(&iso, &args);
            assert_eq!(code, 2, "{err}");
            assert!(
                err.contains("evidence receipt is inconsistent; repair .oms/github/writes.jsonl"),
                "{err}"
            );
            assert_eq!(r.ledger(), tampered);
            fs::write(r.ledger_path(), &text).unwrap();
        }
        respell();
        let (code, out, err) = r.run(&iso, &args);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("already posted"), "{out}");
        assert_eq!(r.posts(), 1, "{}", r.calls());
    }
}

/// Only a POST answer naming the target issue, the exact sent body and the
/// authenticated author completes a receipt; any other answer, or an
/// interrupt, leaves it unknown for a marker-checked rerun.
#[test]
fn github_post_evidence_completes_only_on_a_confirmed_answer() {
    let iso = Isolated::new();
    let marker = gh_marker();
    let foreign = GhRepo::ready(&iso, "ghforeign");
    foreign.respond(GH_COMMENTS, &gh_comment(9, "oms-bot", &marker, 4));
    let (code, _, err) = foreign.run(&iso, &GH_POST);
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("GitHub comment list does not belong to the target issue; nothing was posted"),
        "{err}"
    );
    assert_eq!(foreign.posts(), 0);
    assert!(
        !foreign.phases().iter().any(|p| p == "complete"),
        "{}",
        foreign.ledger()
    );

    let r = GhRepo::ready(&iso, "ghconfirm");
    let edited = format!("Edited\\n{marker}\\n");
    for (n, (switch, value)) in [
        ("post.issue", "4"),
        ("post.login", "intruder"),
        (
            "post.body",
            "OMS merge evidence for example-org/example-repo#3",
        ),
        ("post.body", edited.as_str()),
        ("post.frag", "4243"),
        ("post.htmlissue", "4"),
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(r.dir.join(switch), value).unwrap();
        let (code, out, err) = r.run(&iso, &GH_POST);
        assert_eq!(code, 1, "{switch}={value}: {out}{err}");
        assert!(
            err.contains("comment POST response did not confirm the target issue, body and author"),
            "{switch}={value}: {err}"
        );
        let phases = r.phases();
        assert!(
            phases.first().is_some_and(|p| p == "prepared")
                && phases.last().is_some_and(|p| p == "unknown")
                && !phases.iter().any(|p| p == "complete"),
            "{switch}={value}: {}",
            r.ledger()
        );
        assert_eq!(r.posts(), n + 1, "{switch}={value}");
        if value == edited {
            // That answer's own marker comment is not the prepared one either.
            r.respond(GH_COMMENTS, &gh_comment(4242, "oms-bot", value, 3));
            let ledger = r.ledger();
            let (code, _, err) = r.run(&iso, &GH_POST);
            assert_eq!(code, 2, "{err}");
            assert!(
                err.contains(
                    "evidence marker comment 4242 does not carry the prepared receipt body"
                ),
                "{err}"
            );
            assert_eq!((r.posts(), r.ledger()), (n + 1, ledger));
        }
        fs::remove_file(r.dir.join(switch)).unwrap();
        // Hide the stored comment so the next variant posts again.
        r.respond(GH_COMMENTS, "[]");
    }
    // GitHub may link an issue comment through the pull web path.
    fs::write(r.dir.join("post.htmlseg"), "pull").unwrap();
    let (code, out, err) = r.run(&iso, &GH_POST);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        "posted evidence comment 4242 on example-org/example-repo#3\n"
    );
    assert_eq!(r.phases().last().map(String::as_str), Some("complete"));

    let r = GhRepo::ready(&iso, "ghcancel");
    fs::write(r.dir.join("post.interrupt"), "").unwrap();
    let (code, _, err) = r.run(&iso, &GH_POST);
    assert_eq!(code, 130, "{err}");
    assert!(
        err.contains("interrupted") && err.contains("outcome is unknown"),
        "{err}"
    );
    assert_eq!(r.phases(), ["prepared", "unknown"], "{}", r.ledger());
    fs::remove_file(r.dir.join("post.interrupt")).unwrap();
    let (code, out, err) = r.run(&iso, &GH_POST);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("already present on example-org/example-repo#3 (comment 4242)"),
        "{out}"
    );
    assert_eq!(r.phases(), ["prepared", "unknown", "complete"]);
    assert_eq!(r.posts(), 1, "{}", r.calls());
}

/// A registered scratch checkout resolves to the primary checkout's state
/// repository, so every checkout shares one cache and one write ledger.
#[test]
fn github_state_is_shared_by_scratch_checkouts() {
    let iso = Isolated::new();
    // Only the execution checkout declares the project; state still goes
    // to the primary.
    let r = GhRepo::new(&iso, "ghshared", false);
    let scratch = iso
        .home
        .path()
        .join(".cache/oh-my-setting/worktrees/oh-my-setting-scratch.gh1");
    fs::create_dir_all(&scratch).unwrap();
    let wt = scratch.join("wt");
    iso.git(
        &r.repo,
        &["worktree", "add", "-q", "--detach", wt.to_str().unwrap()],
    );
    strip_group_world_write(&r.repo);
    fs::write(
        scratch.join(".oh-my-setting-tmp"),
        format!(
            "kind=oh-my-setting-temp\ntemporary=1\nrepo={}\nworktree={}\n",
            r.repo.display(),
            wt.display()
        ),
    )
    .unwrap();
    fs::write(wt.join("PROJECT.md"), GH_PROJECT).unwrap();
    strip_group_world_write(&iso.home.path().join(".cache"));
    r.respond(
        GH_PULL,
        &gh_item("pull", 7, "example-org/example-repo", GH_MERGED),
    );
    let (code, _, err) = r.run_in(&iso, &wt, &["refresh", "--pull", "7", "--ttl-s", "600"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        r.cache().is_some(),
        "the cache lives in the primary checkout"
    );
    r.respond(GH_COMMENTS, "[]");
    r.respond("user", r#"{"login":"oms-bot"}"#);
    // Only a receipt naming this origin's pull exactly is cited.
    let landed = "b".repeat(40);
    gh_land_receipt(
        &iso,
        &r.repo,
        "land.json",
        "https://github.com/example-org/example-repo/pull/7",
        &landed,
    );
    let (code, out, err) = r.run_in(&iso, &wt, &GH_POST);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        "posted evidence comment 4242 on example-org/example-repo#3\n"
    );
    assert_eq!(r.phases(), ["prepared", "complete"], "{}", r.ledger());
    assert!(
        r.ledger().contains(&format!("- Land receipt: `{landed}`")),
        "{}",
        r.ledger()
    );
    assert!(
        !wt.join(".oms/github").exists(),
        "the scratch checkout keeps no GitHub state"
    );
    fs::write(r.repo.join("PROJECT.md"), GH_PROJECT).unwrap();
    let (code, out, err) = r.run(&iso, &GH_POST);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("already posted"), "{out}");
    assert_eq!(r.posts(), 1, "{}", r.calls());
}

#[test]
fn land_pr_merge_preserves_head_branch_when_dependent_pr_is_open_or_unverified() {
    for (dependents_payload, expected_reason, expected_notice) in [
        (
            "[{\"number\":345}]\n",
            "open-dependent-pr",
            "branch kept: open dependent PR targets head branch",
        ),
        (
            "not-json\n",
            "dependent-pr-check-unverified",
            "branch kept: dependent PR check unverified",
        ),
    ] {
        let iso = Isolated::new();
        let (repo, bare) = iso.with_github_remote("prstack");
        let head = iso.commit_as(
            &repo,
            "stack.txt",
            "base slice\n",
            &["feat: base slice", "Stacked base PR."],
        );
        let (gh, log) = iso.fake_gh(&bare, "success");
        fs::write(iso.home.path().join("gh.pr.dependents"), dependents_payload)
            .expect("dependents payload");
        let r = iso.run_with_services(
            "land",
            &repo,
            &[
                "--merge",
                "--gate",
                "true",
                "--ignore-siblings",
                "--no-update",
            ],
            &[("OMS_GH_BIN", gh.to_str().unwrap())],
        );
        assert_eq!(r.0, 0, "{r:?}");
        assert!(r.1.contains(expected_notice), "{r:?}");
        let calls = fs::read_to_string(&log).expect("gh log");
        assert!(
            calls.contains(
                "pr list --repo github.com/owner/prstack --state open --base oms/feat/base-slice --json number --limit 1"
            ),
            "{calls}"
        );
        assert!(
            calls.contains(&format!(
                "pr merge 7 --repo github.com/owner/prstack --squash --match-head-commit {head}"
            )),
            "{calls}"
        );
        assert!(!calls.contains("--delete-branch"), "{calls}");
        let (_, status, _) = iso.run("land", &repo, &["status", "--json"]);
        let row = V::parse(status.as_bytes()).expect("status json");
        assert_eq!(
            row.get("merge").get("delete_branch"),
            &V::Bool(false),
            "{status}"
        );
        assert_eq!(
            row.get("merge").get("delete_branch_skipped").text(),
            Some(expected_reason),
            "{status}"
        );
    }
}

/// Plan and task state are private; explicit modes keep them so under a
/// group-writable umask, as the native writers do.
fn write_state(path: &Path, body: impl AsRef<[u8]>) {
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().unwrap())
        .unwrap();
    std::io::Write::write_all(
        &mut fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .unwrap(),
        body.as_ref(),
    )
    .unwrap();
}

#[test]
fn github_panel_reads_one_explicit_project_board_without_guessing() {
    let iso = Isolated::new();
    let r = GhRepo::new(&iso, "desktop-board", false);
    let url = "https://github.com/orgs/example-org/projects/3";
    let field = |id: &str, name: &str, opts: &str| {
        format!(
            r#"{{"__typename":"ProjectV2SingleSelectField","id":"{id}","name":"{name}","options":[{opts}]}}"#
        )
    };
    let fields = [
        field("F_status", "Status", r#"{"id":"o1","name":"Ready"}"#),
        field("F_prio", "Priority", r#"{"id":"o2","name":"P1"}"#),
        field("F_prio2", "Priority", r#"{"id":"o3","name":"P2"}"#),
    ]
    .join(",");
    let value = |field: &str, option: &str, name: &str| {
        format!(
            r#"{{"__typename":"ProjectV2ItemFieldSingleSelectValue","optionId":"{option}","name":"{name}","field":{{"id":"{field}"}}}}"#
        )
    };
    let issue = |n: u32, state: &str, repo: &str, labels: &str, extra: &str| {
        format!(
            r#"{{"type":"ISSUE","isArchived":false,"content":{{"__typename":"Issue","number":{n},"title":"Work {n}","state":"{state}","url":"https://github.com/{repo}/issues/{n}","repository":{{"nameWithOwner":"{repo}"}},"issueType":null,"blockedBy":{{"pageInfo":{{"hasNextPage":false}},"nodes":[]}},"labels":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{labels}]}}}},"fieldValues":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{extra}]}}}}"#
        )
    };
    let mine = "example-org/example-repo";
    let plan = r.repo.join(".oms/plan");
    write_state(
        &plan.join("tasks.json"),
        r##"{"tasks":{"existing":{"issue":"#7","state":"in_progress"}}}"##,
    );
    let items = [
        issue(1, "OPEN", mine, "", &value("F_status", "o1", "Ready")),
        issue(1, "OPEN", mine, "", ""),
        issue(2, "OPEN", mine, r#"{"name":"Epic"}"#, ""),
        issue(3, "CLOSED", mine, "", ""),
        issue(4, "OPEN", "elsewhere/project", "", ""),
        r#"{"type":"DRAFT_ISSUE","isArchived":false,"content":null,"fieldValues":{"pageInfo":{"hasNextPage":false},"nodes":[]}}"#.to_string(),
        issue(5, "OPEN", mine, "", "").replace(r#""isArchived":false"#, r#""isArchived":true"#),
        issue(6, "OPEN", mine, "", &value("F_status", "zz", "Odd <b>name</b>")),
        issue(7, "OPEN", mine, "", ""),
        issue(8, "OPEN", mine, "", "").replace(r#""blockedBy":{"pageInfo":{"hasNextPage":false},"nodes":[]}"#,r#""blockedBy":{"pageInfo":{"hasNextPage":false},"nodes":[{"state":"OPEN"}]}"#),
        issue(9, "OPEN", mine, "", "").replace(r#""blockedBy":{"pageInfo":{"hasNextPage":false},"nodes":[]}"#,r#""blockedBy":null"#),
        issue(10, "OPEN", mine, "", "").replace(r#""issueType":null"#,r#""issueType":{"name":"Epic"}"#),
        issue(11, "OPEN", mine, "", "").replace(r#""labels":{"pageInfo":{"hasNextPage":false}"#,r#""labels":{"pageInfo":{"hasNextPage":true}"#),
    ]
    .join(",");
    let board_reply = |more: bool, id: &str, fields: &str, items: &str| {
        format!(
            r#"{{"data":{{"organization":{{"login":"example-org","projectV2":{{"id":"{id}","number":3,"title":"Board","url":"{url}","closed":false,"fields":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{fields}]}},"items":{{"pageInfo":{{"hasNextPage":{more},"endCursor":"cGFnZTE="}},"nodes":[{items}]}}}}}}}}}}"#
        )
    };
    let reply = |more, id: &str| board_reply(more, id, &fields, &items);
    fs::write(r.dir.join("panel-board"), reply(true, "PVT_abc")).unwrap();
    fs::write(r.dir.join("panel-projects"),r#"{"data":{"repository":{"nameWithOwner":"example-org/example-repo","projectsV2":{"pageInfo":{"hasNextPage":false},"nodes":[{"id":"PVT_abc","url":"https://github.com/orgs/example-org/projects/3","number":3,"title":"Board","closed":false,"owner":{"__typename":"Organization","login":"example-org"},"items":{"pageInfo":{"hasNextPage":false},"nodes":[]}}]}}}}"#).unwrap();
    let run = |args: &[&str]| {
        let mut a = vec!["panel-status", "--json"];
        a.extend(args);
        let (code, out, err) = r.run(&iso, &a);
        (code, V::parse(out.as_bytes()).ok(), err)
    };
    let (code, out, err) = run(&["--project-id", "PVT_abc"]);
    assert_eq!(code, 0, "{err}");
    let b = out.unwrap();
    let b = b.get("github").get("board");
    assert_eq!(b.get("status").text(), Some("available"));
    assert_eq!(b.get("incomplete"), &V::Bool(true));
    assert!(b.get("nextCursor").text().is_some());
    assert_eq!(b.get("board").get("id").text(), Some("PVT_abc"));
    let missing: Vec<_> = b
        .get("board")
        .get("fields")
        .get("missing")
        .array()
        .iter()
        .filter_map(|v| v.text())
        .collect();
    assert_eq!(
        missing,
        ["Priority", "Area", "Phase"],
        "duplicate Priority is ambiguous, not guessed"
    );
    let class: Vec<_> = b
        .get("items")
        .array()
        .iter()
        .map(|i| i.get("class").text().unwrap())
        .collect();
    assert_eq!(
        class,
        [
            "candidate",
            "duplicate",
            "epic",
            "closed",
            "foreign",
            "draft",
            "archived",
            "unverified",
            "plan_linked",
            "blocked",
            "unverified",
            "epic",
            "unknown"
        ]
    );
    let rows = b.get("items").array();
    assert_eq!(
        rows[0].get("url").text(),
        Some("https://github.com/example-org/example-repo/issues/1")
    );
    assert_eq!(
        rows[0].get("fields").get("Status").get("optionId").text(),
        Some("o1")
    );
    assert_eq!(rows[7].get("fields").get("Status"), &V::Null);
    assert!(
        rows[4].get("url").text().is_none(),
        "foreign item exposes no detail"
    );
    // A wrong node id, wrong cursor, or a different board never silently substitutes.
    let (_, out, _) = run(&["--project-id", "PVT_other"]);
    assert_eq!(
        out.unwrap().get("github").get("board").get("reason").text(),
        Some("board_not_in_catalog")
    );
    assert_ne!(
        run(&["--project-id", "PVT_abc", "--cursor", "bogus.cGFnZTE="]).0,
        0
    );
    assert_ne!(
        r.run(
            &iso,
            &[
                "panel-status",
                "--project",
                "https://github.com/orgs/example-org/repo"
            ]
        )
        .0,
        0
    );
    fs::write(r.dir.join("panel-board"), reply(false, "PVT_replaced")).unwrap();
    assert_eq!(
        run(&["--project-id", "PVT_abc"])
            .1
            .unwrap()
            .get("github")
            .get("board")
            .get("reason")
            .text(),
        Some("identity_mismatch")
    );
    // Cursor continuation completes the board.
    let cursor = b.get("nextCursor").text().unwrap().to_string();
    fs::write(r.dir.join("panel-board"), reply(false, "PVT_abc")).unwrap();
    let (code, out, err) = run(&["--project-id", "PVT_abc", "--cursor", &cursor]);
    assert_eq!(code, 0, "{err}");
    let done = out.unwrap();
    assert!(matches!(
        done.get("github").get("board").get("nextCursor"),
        V::Null
    ));
    assert!(r.calls().contains("-f after=cGFnZTE="));
    // Page-local advice uses the exact four single-select identities. Browsing
    // keeps its previous classifications even when stricter evidence is absent.
    let assert_advice = |row: &V, state: &str, reason: &str| {
        let sidecar = row.get("recommendation");
        assert_eq!(sidecar.get("state").text(), Some(state));
        assert_eq!(sidecar.get("reason").text(), Some(reason));
    };
    assert_advice(&rows[0], "excluded", "duplicate");
    assert_advice(&rows[1], "excluded", "duplicate");
    assert_advice(&rows[8], "excluded", "plan_linked");
    assert_advice(&rows[9], "excluded", "blocked");
    let fields = [
        field(
            "F_status",
            "Status",
            r#"{"id":"s1","name":"Ready"},{"id":"s2","name":"Backlog"}"#,
        ),
        field(
            "F_prio",
            "Priority",
            r#"{"id":"p0","name":"P0"},{"id":"p1","name":"P1"},{"id":"p2","name":"P2"},{"id":"p3","name":"P3"}"#,
        ),
        field("F_area", "Area", r#"{"id":"a1","name":"Runtime"}"#),
        field("F_phase", "Phase", r#"{"id":"f1","name":"Foundation"}"#),
    ]
    .join(",");
    let ready = [
        value("F_status", "s1", "Ready"),
        value("F_prio", "p1", "P1"),
        value("F_area", "a1", "Runtime"),
        value("F_phase", "f1", "Foundation"),
    ]
    .join(",");
    let cards = |field_values: &str| issue(20, "OPEN", mine, "", field_values);
    let query_board = |schema: &str, contents: &str| {
        fs::write(
            r.dir.join("panel-board"),
            board_reply(true, "PVT_abc", schema, contents),
        )
        .unwrap();
        let (code, reply, err) = run(&["--project-id", "PVT_abc"]);
        assert_eq!(code, 0, "{err}");
        reply.unwrap().get("github").get("board").clone()
    };
    let examples = [
        (cards(&ready), "recommended", "ready_with_priority"),
        (
            cards(&ready.replace("p1", "p0").replace("P1", "P0")),
            "recommended",
            "ready_with_priority",
        ),
        (
            cards(&ready.replace("p1", "p2").replace("P1", "P2")),
            "recommended",
            "ready_with_priority",
        ),
        (
            cards(&format!("{ready},{}", value("F_status", "s1", "Ready"))),
            "unverified",
            "item_evidence_incomplete",
        ),
        (
            cards(&ready.replace("s1", "s2").replace("Ready", "Backlog")),
            "excluded",
            "status_not_ready",
        ),
        (
            cards(&ready.replace("p1", "p3").replace("P1", "P3")),
            "unverified",
            "priority_unrecognized",
        ),
        (
            cards(&ready.replace("Runtime", "Other")),
            "unverified",
            "field_selection_unverified",
        ),
        (
            cards(&ready.replace("F_phase", "F_removed")),
            "unverified",
            "field_selection_unverified",
        ),
        (
            cards(&ready).replace(
                r#""blockedBy":{"pageInfo":{"hasNextPage":false}"#,
                r#""blockedBy":{"pageInfo":{"hasNextPage":true}"#,
            ),
            "unverified",
            "dependencies_unknown",
        ),
    ];
    for (item, state, reason) in examples {
        let page = query_board(&fields, &item);
        assert_advice(&page.get("items").array()[0], state, reason);
        assert_eq!(
            page.get("incomplete"),
            &V::Bool(true),
            "a recommendation does not exhaust later pages"
        );
    }
    let item = cards(&ready);
    for malformed in [
        fields.replace(r#""name":"P3""#, r#""name":"P1""#),
        fields.replace("F_area", "F_phase"),
        fields.replace(r#""name":"Phase""#, r#""name":"Renamed phase""#),
    ] {
        assert_advice(
            &query_board(&malformed, &item).get("items").array()[0],
            "unverified",
            "field_schema_unverified",
        );
    }
    let archived = item.replace(r#""isArchived":false"#, r#""isArchived":true"#);
    let page = query_board(&fields, &format!("{item},{archived}"));
    assert_advice(&page.get("items").array()[0], "excluded", "duplicate");
    let foreign = issue(20, "OPEN", "elsewhere/project", "", &ready);
    let page = query_board(&fields, &format!("{item},{foreign}"));
    assert_advice(
        &page.get("items").array()[0],
        "recommended",
        "ready_with_priority",
    );
    for errors in [r#"[{"type":"NOT_FOUND"}]"#, "null"] {
        let partial = board_reply(false, "PVT_abc", &fields, &item).replacen(
            '{',
            &format!(r#"{{"errors":{errors},"#),
            1,
        );
        fs::write(r.dir.join("panel-board"), partial).unwrap();
        let page = run(&["--project-id", "PVT_abc"]).1.unwrap();
        assert_advice(
            &page.get("github").get("board").get("items").array()[0],
            "unverified",
            "partial_response",
        );
    }
    let plan_file = plan.join("tasks.json");
    for raw in [
        "",
        r#"{"tasks":[]}"#,
        r#"{"tasks":{"broken":null}}"#,
        r##"{"tasks":{"duplicate":{"issue":"#20"},"duplicate":{}}}"##,
    ] {
        write_state(&plan_file, raw);
        let page = query_board(&fields, &item);
        assert_eq!(
            page.get("items").array()[0].get("class").text(),
            Some("candidate")
        );
        assert_advice(
            &page.get("items").array()[0],
            "unverified",
            "plan_unverified",
        );
    }
    fs::remove_file(&plan_file).unwrap();
    assert_advice(
        &query_board(&fields, &item).get("items").array()[0],
        "recommended",
        "ready_with_priority",
    );

    let packet_dir = r.repo.join(".oms/task");
    write_state(
        &packet_dir.join("current.md"),
        "# Task\n- github_issue: #19\n- github_issue: #20\n",
    );
    assert_advice(
        &query_board(&fields, &item).get("items").array()[0],
        "unverified",
        "plan_unverified",
    );

    // Missing scope reports the reason only for read:project; other scopes and FORBIDDEN
    // never leak drift-only or misleading panel reasons to the shared board panel.
    fs::write(r.dir.join("panel-board"), r#"{"data":null,"errors":[{"type":"INSUFFICIENT_SCOPES","message":"requires read:project"}]}"#).unwrap();
    fs::write(r.dir.join("panel-board-failed"), "").unwrap();
    let (_, out, _) = run(&["--project-id", "PVT_abc"]);
    let denied = out.unwrap();
    assert_eq!(
        denied.get("github").get("board").get("reason").text(),
        Some("insufficient_scope")
    );
    fs::write(
        r.dir.join("panel-board"),
        r#"{"data":null,"errors":[{"type":"INSUFFICIENT_SCOPES","message":"requires repo"}]}"#,
    )
    .unwrap();
    let (_, out, _) = run(&["--project-id", "PVT_abc"]);
    assert_eq!(
        out.unwrap().get("github").get("board").get("reason"),
        &V::Null
    );
    fs::write(
        r.dir.join("panel-board"),
        r#"{"data":null,"errors":[{"type":"FORBIDDEN","message":"forbidden"}]}"#,
    )
    .unwrap();
    let (_, out, _) = run(&["--project-id", "PVT_abc"]);
    assert_eq!(
        out.unwrap().get("github").get("board").get("reason"),
        &V::Null
    );
    fs::remove_file(r.dir.join("panel-board-failed")).unwrap();

    // Whole-board deterministic candidate ranking (--project-id NODE_ID --candidates).
    let (help_code, help_text, help_err) = inproc("github", &["--help"]);
    assert_eq!(help_code, 0, "{help_err}");
    assert!(help_text.contains("--candidates"), "{help_text}");
    assert_refused(
        &r.run(&iso, &["panel-status", "--candidates"]),
        "--candidates requires --project-id NODE_ID",
    );
    assert_refused(
        &r.run(
            &iso,
            &[
                "panel-status",
                "--project-id",
                "PVT_abc",
                "--candidates",
                "--cursor",
                "abc.123",
            ],
        ),
        "--candidates cannot combine with --cursor",
    );
    assert_refused(
        &r.run(
            &iso,
            &[
                "panel-status",
                "--project-id",
                "PVT_abc",
                "--candidates",
                "--drift",
            ],
        ),
        "--drift cannot combine with --candidates",
    );
    assert_refused(
        &r.run(
            &iso,
            &[
                "panel-status",
                "--project-id",
                "PVT_abc",
                "--candidates",
                "--issue",
                "447",
            ],
        ),
        "project cannot combine with issue, pull or inventory",
    );

    // Phase options are intentionally non-alphabetical ("Slice 1" before "Foundation" before "Polish")
    // so ranking proves option-order precedence rather than alphabetical label guessing.
    let rank_fields = [
        field(
            "F_status",
            "Status",
            r#"{"id":"s1","name":"Ready"},{"id":"s_prog","name":"In Progress"},{"id":"s2","name":"Backlog"}"#,
        ),
        field(
            "F_prio",
            "Priority",
            r#"{"id":"p0","name":"P0"},{"id":"p1","name":"P1"},{"id":"p2","name":"P2"},{"id":"p3","name":"P3"}"#,
        ),
        field("F_area", "Area", r#"{"id":"a1","name":"Runtime"}"#),
        field(
            "F_phase",
            "Phase",
            r#"{"id":"ph_s1","name":"Slice 1"},{"id":"ph_fnd","name":"Foundation"},{"id":"ph_pol","name":"Polish"}"#,
        ),
    ]
    .join(",");
    let card_vals = |st_id: &str, st: &str, pr_id: &str, pr: &str, ph_id: &str, ph: &str| {
        [
            value("F_status", st_id, st),
            value("F_prio", pr_id, pr),
            value("F_area", "a1", "Runtime"),
            value("F_phase", ph_id, ph),
        ]
        .join(",")
    };
    let board_page = |more: bool, cur: &str, contents: &str| {
        format!(
            r#"{{"data":{{"organization":{{"login":"example-org","projectV2":{{"id":"PVT_abc","number":3,"title":"Board","url":"{url}","closed":false,"fields":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{rank_fields}]}},"items":{{"pageInfo":{{"hasNextPage":{more},"endCursor":"{cur}"}},"nodes":[{contents}]}}}}}}}}}}"#
        )
    };
    write_state(
        &plan_file,
        r##"{"tasks":{"planned":{"issue":"#7","state":"pending"}}}"##,
    );
    write_state(
        &packet_dir.join("current.md"),
        "# Task\n- github_issue: #19\n",
    );

    let untrusted_marker = iso.home.path().join("never-run-marker");
    let c30 = issue(
        30,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p1", "P1", "ph_fnd", "Foundation"),
    );
    let c12 = issue(
        12,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p1", "P1", "ph_s1", "Slice 1"),
    );
    let c45 = issue(
        45,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p0", "P0", "ph_pol", "Polish"),
    )
    .replace(
        r#""title":"Work 45""#,
        &format!(
            r#""title":"Work 45 `touch {}`","body":"$(touch {})""#,
            untrusted_marker.display(),
            untrusted_marker.display()
        ),
    );
    let c5 = issue(
        5,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p1", "P1", "ph_s1", "Slice 1"),
    );
    let c18 = issue(
        18,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p2", "P2", "ph_s1", "Slice 1"),
    );
    let dup21_active = issue(
        21,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p0", "P0", "ph_s1", "Slice 1"),
    );
    let dup21_archived =
        issue(21, "OPEN", mine, "", "").replace(r#""isArchived":false"#, r#""isArchived":true"#);
    let linked7 = issue(
        7,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p0", "P0", "ph_s1", "Slice 1"),
    );
    let packet19 = issue(
        19,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p0", "P0", "ph_s1", "Slice 1"),
    );
    let inprog14 = issue(
        14,
        "OPEN",
        mine,
        "",
        &card_vals("s_prog", "In Progress", "p0", "P0", "ph_s1", "Slice 1"),
    );
    let backlog15 = issue(
        15,
        "OPEN",
        mine,
        "",
        &card_vals("s2", "Backlog", "p0", "P0", "ph_s1", "Slice 1"),
    );
    let unrec16 = issue(
        16,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p3", "P3", "ph_s1", "Slice 1"),
    );
    let foreign99 = issue(
        99,
        "OPEN",
        "elsewhere/secret-repo",
        "",
        &card_vals("s1", "Ready", "p0", "P0", "ph_s1", "Slice 1"),
    );
    let draft_card = r#"{"type":"DRAFT_ISSUE","isArchived":false,"content":null,"fieldValues":{"pageInfo":{"hasNextPage":false},"nodes":[]}}"#;

    let run_candidates = || {
        let (code, raw, err) = r.run(
            &iso,
            &[
                "panel-status",
                "--project-id",
                "PVT_abc",
                "--candidates",
                "--json",
            ],
        );
        assert_eq!(code, 0, "{err}");
        assert!(
            !raw.contains("elsewhere/secret-repo"),
            "foreign details must not leak: {raw}"
        );
        assert!(!untrusted_marker.exists(), "card text must never execute");
        V::parse(raw.as_bytes()).expect("candidates json")
    };

    // Order A across 3 pages.
    fs::write(
        r.dir.join("panel-board"),
        board_page(
            true,
            "c_p1",
            &[
                c30.as_str(),
                dup21_active.as_str(),
                linked7.as_str(),
                foreign99.as_str(),
                draft_card,
            ]
            .join(","),
        ),
    )
    .unwrap();
    fs::write(
        r.dir.join("panel-board-after-c_p1"),
        board_page(
            true,
            "c_p2",
            &[
                c18.as_str(),
                inprog14.as_str(),
                c12.as_str(),
                packet19.as_str(),
            ]
            .join(","),
        ),
    )
    .unwrap();
    fs::write(
        r.dir.join("panel-board-after-c_p2"),
        board_page(
            false,
            "c_p3",
            &[
                c5.as_str(),
                dup21_archived.as_str(),
                backlog15.as_str(),
                unrec16.as_str(),
                c45.as_str(),
            ]
            .join(","),
        ),
    )
    .unwrap();
    let doc_a = run_candidates();
    let cand_a = doc_a.get("github").get("candidates");
    assert_eq!(cand_a.get("status").text(), Some("available"));
    assert_eq!(cand_a.get("source").text(), Some("explicit_project"));
    assert_eq!(
        cand_a.get("observed_at").text(),
        doc_a.get("github").get("observedAt").text()
    );
    assert!(
        cand_a
            .get("observed_at")
            .text()
            .is_some_and(|t| t.contains('T') && t.ends_with('Z'))
    );
    assert_eq!(cand_a.get("incomplete"), &V::Bool(false));
    assert_eq!(cand_a.get("reason"), &V::Null);
    assert_eq!(cand_a.get("pages"), &V::Num("3".into()));
    assert_eq!(cand_a.get("total"), &V::Num("5".into()));
    assert_eq!(cand_a.get("omitted"), &V::Num("0".into()));

    let ranked_issues: Vec<_> = cand_a
        .get("items")
        .array()
        .iter()
        .map(|i| {
            (
                i.get("rank").py(),
                i.get("issue").text().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        ranked_issues,
        [
            ("1".into(), "example-org/example-repo#45".into()),
            ("2".into(), "example-org/example-repo#5".into()),
            ("3".into(), "example-org/example-repo#12".into()),
            ("4".into(), "example-org/example-repo#30".into()),
            ("5".into(), "example-org/example-repo#18".into()),
        ]
    );

    let recs_a: Vec<_> = cand_a
        .get("recommendations")
        .array()
        .iter()
        .map(|rec| {
            (
                rec.get("issue").text().unwrap().to_owned(),
                rec.get("state").text().unwrap().to_owned(),
                rec.get("reason").text().unwrap().to_owned(),
            )
        })
        .collect();
    // Canonical Issue recommendations appear at most once per Issue, including cross-page duplicates.
    let unique_issues: std::collections::BTreeSet<_> = recs_a
        .iter()
        .map(|(issue_id, _, _)| issue_id.as_str())
        .collect();
    assert_eq!(unique_issues.len(), recs_a.len());
    assert_eq!(
        recs_a
            .iter()
            .filter(|(id, _, _)| id == "example-org/example-repo#21")
            .collect::<Vec<_>>(),
        [&(
            "example-org/example-repo#21".into(),
            "excluded".into(),
            "duplicate".into()
        )]
    );
    for (expected_issue, expected_state, expected_reason) in [
        ("example-org/example-repo#7", "excluded", "plan_linked"),
        ("example-org/example-repo#19", "excluded", "plan_linked"),
        (
            "example-org/example-repo#14",
            "excluded",
            "board_in_progress",
        ),
        (
            "example-org/example-repo#15",
            "excluded",
            "status_not_ready",
        ),
        (
            "example-org/example-repo#16",
            "unverified",
            "priority_unrecognized",
        ),
    ] {
        assert!(
            recs_a.contains(&(
                expected_issue.into(),
                expected_state.into(),
                expected_reason.into()
            )),
            "missing ({expected_issue}, {expected_state}, {expected_reason}) in {recs_a:?}"
        );
    }

    // Order B: shuffled saved-view order across pages (including swapping archived/active duplicate order)
    // yields the exact same candidate ranking and per-Issue recommendations.
    fs::write(
        r.dir.join("panel-board"),
        board_page(
            true,
            "c_p1",
            &[
                c45.as_str(),
                dup21_archived.as_str(),
                packet19.as_str(),
                c18.as_str(),
                backlog15.as_str(),
            ]
            .join(","),
        ),
    )
    .unwrap();
    fs::write(
        r.dir.join("panel-board-after-c_p1"),
        board_page(
            true,
            "c_p2",
            &[
                unrec16.as_str(),
                c5.as_str(),
                draft_card,
                linked7.as_str(),
                c30.as_str(),
            ]
            .join(","),
        ),
    )
    .unwrap();
    fs::write(
        r.dir.join("panel-board-after-c_p2"),
        board_page(
            false,
            "c_p3",
            &[
                dup21_active.as_str(),
                c12.as_str(),
                foreign99.as_str(),
                inprog14.as_str(),
            ]
            .join(","),
        ),
    )
    .unwrap();
    let doc_b = run_candidates();
    let cand_b = doc_b.get("github").get("candidates");
    assert_eq!(cand_b.get("items"), cand_a.get("items"));
    assert_eq!(cand_b.get("recommendations"), cand_a.get("recommendations"));

    // Candidate links distinguish reusable ready work from in-flight and terminal work.
    fs::write(r.dir.join("panel-board"), board_page(false, "", &linked7)).unwrap();
    for (prerequisite, writer_scope, runnable) in [
        ("ready", "docs/", false),
        ("done", "crates/", false),
        ("done", "docs/", true),
    ] {
        fs::write(
            &plan_file,
            format!(
                r##"{{"tasks":{{
                    "prerequisite":{{"id":"prerequisite","state":"{prerequisite}","depends":[],"allowed_paths":["misc/"]}},
                    "a-waiting":{{"id":"a-waiting","issue":"#7","state":"ready","depends":["writer"],"allowed_paths":["examples/"]}},
                    "follow-up":{{"id":"follow-up","issue":"#7","state":"ready","depends":["prerequisite"],"allowed_paths":["crates/"],"brief":"Apply the selected change"}},
                    "writer":{{"id":"writer","state":"running","allowed_paths":["{writer_scope}"]}}
                }}}}"##
            ),
        )
        .unwrap();
        let doc = run_candidates();
        let candidates = doc.get("github").get("candidates");
        let rec = &candidates.get("recommendations").array()[0];
        assert_eq!(
            rec.get("state").text(),
            Some(if runnable { "recommended" } else { "excluded" }),
            "prerequisite {prerequisite}, writer scope {writer_scope}"
        );
        if runnable {
            assert_eq!(rec.get("plan_task").text(), Some("follow-up"));
            assert_eq!(
                candidates.get("items").array()[0].get("plan_task").text(),
                Some("follow-up")
            );
        } else {
            assert_eq!(rec.get("reason").text(), Some("plan_linked"));
            assert_eq!(rec.get("plan_task"), &V::Null);
            assert!(candidates.get("items").array().is_empty());
        }
    }
    for (state, excluded, reusable) in [
        ("ready", false, true),
        ("claimed", true, false),
        ("running", true, false),
        ("review", true, false),
        ("blocked", true, false),
        ("done", false, false),
        ("cancelled", false, false),
        ("failed", false, false),
        ("unknown", true, false),
    ] {
        fs::write(&plan_file, format!(r##"{{"tasks":{{
            "z_task":{{"id":"z_task","issue":"#7","state":"{state}","depends":[],"allowed_paths":["z/"]}},
            "a_task":{{"id":"a_task","issue":"#7","state":"{state}","depends":[],"allowed_paths":["a/"]}}
        }}}}"##)).unwrap();
        let doc = run_candidates();
        let candidates = doc.get("github").get("candidates");
        let rec = &candidates.get("recommendations").array()[0];
        assert_eq!(
            rec.get("state").text(),
            Some(if excluded { "excluded" } else { "recommended" }),
            "{state}"
        );
        if excluded {
            assert_eq!(rec.get("reason").text(), Some("plan_linked"), "{state}");
            assert!(candidates.get("items").array().is_empty(), "{state}");
        } else {
            let item = &candidates.get("items").array()[0];
            let expected = if reusable { Some("a_task") } else { None };
            assert_eq!(rec.get("plan_task").text(), expected, "{state}");
            assert_eq!(item.get("plan_task").text(), expected, "{state}");
        }
    }
    // A long valid task ID is emitted verbatim; a key outside Plan's grammar
    // leaves the plan unverified instead of yielding a mutated task.
    let long_id = "t".repeat(150);
    write_state(
        &plan_file,
        format!(
            r##"{{"tasks":{{"{long_id}":{{"id":"{long_id}","issue":"#7","state":"ready","depends":[],"allowed_paths":["docs/"]}}}}}}"##
        ),
    );
    let long = run_candidates();
    assert_eq!(
        long.get("github").get("candidates").get("items").array()[0]
            .get("plan_task")
            .text(),
        Some(long_id.as_str())
    );
    for bad in ["   ", "a\\nb", "\\u200b"] {
        fs::write(
            &plan_file,
            format!(r##"{{"tasks":{{"{bad}":{{"issue":"#7","state":"ready"}}}}}}"##),
        )
        .unwrap();
        let doc = run_candidates();
        let candidates = doc.get("github").get("candidates");
        assert!(candidates.get("items").array().is_empty(), "{bad}");
        assert_eq!(
            candidates.get("reason").text(),
            Some("plan_unverified"),
            "{bad}"
        );
        assert!(
            candidates.get("recommendations").array()[0]
                .get("plan_task")
                .text()
                .is_none(),
            "{bad}"
        );
    }
    for unverified in [
        r##"{"tasks":{"linked":{"issue":"#7"},"linked":{"id":"linked","issue":"#7","state":"ready","depends":[],"allowed_paths":["src/"]}}}"##,
        r##"{"tasks":{"linked":{"id":"linked","issue":"foreign/repository#7","state":"ready","depends":[],"allowed_paths":["src/"]}}}"##,
        r##"{"tasks":{"linked":{"id":"linked","issue":7,"state":"ready","depends":[],"allowed_paths":["src/"]}}}"##,
        r##"{"tasks":{"linked":{"id":"different","issue":"#7","state":"ready","depends":[],"allowed_paths":["src/"]}}}"##,
    ] {
        fs::write(&plan_file, unverified).unwrap();
        let doc = run_candidates();
        let candidates = doc.get("github").get("candidates");
        assert_eq!(candidates.get("reason").text(), Some("plan_unverified"));
        assert!(candidates.get("items").array().is_empty());
        let rec = &candidates.get("recommendations").array()[0];
        assert_eq!(rec.get("state").text(), Some("unverified"));
        assert_eq!(rec.get("plan_task"), &V::Null);
    }
    fs::write(&plan_file, r##"{"tasks":{"missing":{"issue":"#7"}}}"##).unwrap();
    let missing = run_candidates();
    assert_eq!(
        missing
            .get("github")
            .get("candidates")
            .get("recommendations")
            .array()[0]
            .get("reason")
            .text(),
        Some("plan_linked")
    );

    // Option ID mismatch is never guessed by option name.
    let mismatched_id_card = issue(
        50,
        "OPEN",
        mine,
        "",
        &card_vals("s1", "Ready", "p_spoof", "P0", "ph_s1", "Slice 1"),
    );
    fs::write(
        r.dir.join("panel-board"),
        board_page(false, "", &mismatched_id_card),
    )
    .unwrap();
    let mismatch_doc = run_candidates();
    let mismatch_cand = mismatch_doc.get("github").get("candidates");
    assert!(mismatch_cand.get("items").array().is_empty());
    assert_eq!(mismatch_cand.get("incomplete"), &V::Bool(true));
    assert_eq!(mismatch_cand.get("reason").text(), Some("partial_response"));

    // Partial page (hasNextPage=true with missing cursor), rate limit, and timeout stop the walk
    // and report incomplete=true with a typed reason.
    fs::write(r.dir.join("panel-board"), board_page(true, "", &c5)).unwrap();
    let partial_cand = run_candidates().get("github").get("candidates").clone();
    assert_eq!(partial_cand.get("incomplete"), &V::Bool(true));
    assert_eq!(partial_cand.get("reason").text(), Some("partial_response"));

    fs::write(r.dir.join("panel-board"), board_page(true, "c_rl", &c5)).unwrap();
    fs::write(
        r.dir.join("panel-board-after-c_rl"),
        r#"{"data":null,"errors":[{"type":"RATE_LIMITED","message":"rate limit"}]}"#,
    )
    .unwrap();
    fs::write(r.dir.join("panel-board-after-c_rl-failed"), "").unwrap();
    let rl_cand = run_candidates().get("github").get("candidates").clone();
    assert_eq!(rl_cand.get("incomplete"), &V::Bool(true));
    assert_eq!(rl_cand.get("reason").text(), Some("rate_limited"));
    assert_eq!(rl_cand.get("items").array().len(), 1);
    fs::remove_file(r.dir.join("panel-board-after-c_rl-failed")).unwrap();

    fs::write(r.dir.join("panel-board-after-c_rl-timeout"), "").unwrap();
    let to_cand = run_candidates().get("github").get("candidates").clone();
    assert_eq!(to_cand.get("incomplete"), &V::Bool(true));
    assert_eq!(to_cand.get("reason").text(), Some("timeout"));
    assert_eq!(to_cand.get("items").array().len(), 1);
    fs::remove_file(r.dir.join("panel-board-after-c_rl-timeout")).unwrap();

    // Page bound (MAX_BOARD_PAGES = 25) stops the walk and reports incomplete=true with page_limit.
    for idx in 1..=25u32 {
        let cur = format!("c_b{idx}");
        let card = issue(
            100 + idx,
            "OPEN",
            mine,
            "",
            &card_vals("s1", "Ready", "p1", "P1", "ph_s1", "Slice 1"),
        );
        let target_file = if idx == 1 {
            r.dir.join("panel-board")
        } else {
            r.dir.join(format!("panel-board-after-c_b{}", idx - 1))
        };
        fs::write(target_file, board_page(true, &cur, &card)).unwrap();
    }
    let bound_cand = run_candidates().get("github").get("candidates").clone();
    assert_eq!(bound_cand.get("incomplete"), &V::Bool(true));
    assert_eq!(bound_cand.get("reason").text(), Some("page_limit"));
    assert_eq!(bound_cand.get("pages"), &V::Num("25".into()));
    assert_eq!(bound_cand.get("total"), &V::Num("25".into()));

    // Permission error reports typed project_error reason while keeping explicit --issue working.
    fs::write(
        r.dir.join("panel-lookup"),
        r#"{"number":447,"title":"Direct issue lookup","url":"https://github.com/example-org/example-repo/issues/447","state":"OPEN"}"#,
    )
    .unwrap();
    fs::write(
        r.dir.join("panel-board"),
        r#"{"data":null,"errors":[{"type":"INSUFFICIENT_SCOPES","message":"requires read:project"}]}"#,
    )
    .unwrap();
    fs::write(r.dir.join("panel-board-failed"), "").unwrap();
    let denied_cand = run_candidates().get("github").get("candidates").clone();
    assert_eq!(denied_cand.get("status").text(), Some("unavailable"));
    assert_eq!(denied_cand.get("incomplete"), &V::Bool(true));
    assert_eq!(denied_cand.get("reason").text(), Some("insufficient_scope"));
    let (issue_code, issue_out, issue_err) =
        r.run(&iso, &["panel-status", "--json", "--issue", "447"]);
    assert_eq!(issue_code, 0, "{issue_err}");
    let issue_doc = V::parse(issue_out.as_bytes()).unwrap();
    assert_eq!(
        issue_doc.get("github").get("lookup").get("status").text(),
        Some("available")
    );
    assert_eq!(
        issue_doc
            .get("github")
            .get("lookup")
            .get("item")
            .get("title")
            .text(),
        Some("Direct issue lookup")
    );

    assert_eq!(r.posts(), 0);
    for call in r.calls().lines() {
        assert!(
            !call.contains("--method POST")
                && !call.contains("--method PATCH")
                && !call.contains("--method PUT")
                && !call.contains("--method DELETE")
                && !call.contains("mutation"),
            "unexpected mutating gh call: {call}"
        );
    }
}

#[test]
fn github_panel_matches_current_and_verified_linked_worktrees() {
    let iso = Isolated::new();
    let r = GhRepo::new(&iso, "desktop-git", false);
    let linked = iso.home.path().join("worktree");
    iso.git(
        &r.repo,
        &[
            "worktree",
            "add",
            "-qb",
            "feature",
            linked.to_str().unwrap(),
        ],
    );
    let head = iso.git_out(&r.repo, &["rev-parse", "HEAD"]);
    let old = "a".repeat(40);
    let row = |n: i32, branch: &str, oid: &str, fork: bool| {
        format!(
            r#"{{"number":{n},"title":"Team PR","state":"OPEN","isDraft":false,"headRefName":"{branch}","baseRefName":"main","headRefOid":"{oid}","isCrossRepository":{fork},"statusCheckRollup":[{{"__typename":"CheckRun","status":"COMPLETED","conclusion":"SUCCESS"}},{{"__typename":"StatusContext","state":"PENDING"}},{{"__typename":"StatusContext","context":"lint","state":"FAILURE"}},{{"__typename":"CheckRun","status":"COMPLETED","conclusion":"SKIPPED"}}],"url":"https://github.com/example-org/example-repo/pull/{n}"}}"#
        )
    };
    let prs = [
        row(1, "main", &old, false),
        row(2, "feature", &head, false),
        row(3, "feature", &head, true),
        row(4, "feature", &old, false),
        row(5, "unrelated", &head, false),
    ];
    fs::write(r.dir.join("panel-prs"), format!("[{}]", prs.join(","))).unwrap();
    fs::write(r.dir.join("panel-issues"), r#"[{"number":3,"title":"Open issue","state":"OPEN","url":"https://github.com/example-org/example-repo/issues/3","body":"private text"},{"number":4,"title":"Foreign issue","state":"OPEN","url":"https://github.com/elsewhere/project/issues/4"}]"#).unwrap();
    let board_reply = r#"{"data":{"repository":{"nameWithOwner":"EXAMPLE-org/example-repo","projectsV2":{"pageInfo":{"hasNextPage":false},"nodes":[{"number":4,"title":"Board","url":"https://github.com/orgs/example-org/projects/4","closed":false,"owner":{"__typename":"Organization","login":"example-org"},"items":{"pageInfo":{"hasNextPage":true},"nodes":[{"type":"PULL_REQUEST","content":{"__typename":"PullRequest","number":2,"state":"OPEN","title":"Linked work","url":"https://github.com/example-org/example-repo/pull/2","repository":{"nameWithOwner":"example-org/example-repo"}}},{"type":"ISSUE","content":{"__typename":"Issue","number":1,"state":"OPEN","title":"Foreign issue","url":"https://github.com/elsewhere/project/issues/1","repository":{"nameWithOwner":"elsewhere/project"}}},{"type":"REDACTED","content":null}]}}]}}}}"#;
    fs::write(r.dir.join("panel-projects"), board_reply).unwrap();
    let get = |path: &Path| {
        let (code, out, err) = r.run_in(&iso, path, &["panel-status", "--json"]);
        assert_eq!(code, 0, "{err}");
        assert!(
            !["Foreign issue", "private text", "secret-filename"]
                .iter()
                .any(|text| out.contains(text))
        );
        V::parse(out.as_bytes()).unwrap()
    };
    fs::write(r.repo.join("secret-filename"), "private").unwrap();
    let data = get(&r.repo);
    assert!(matches!(data.get("git").get("dirty"), V::Bool(true)));
    assert_eq!(data.get("git").get("head").text(), Some(head.as_str()));
    assert!(matches!(data.get("git").get("ahead"), V::Null));
    let github = data.get("github");
    assert_eq!(github.get("status").text(), Some("available"));
    let work = github.get("work");
    let issues = work.get("issues");
    assert_eq!(issues.get("status").text(), Some("available"));
    assert_eq!(issues.get("items").array().len(), 1);
    assert_eq!(issues.get("incomplete"), &V::Bool(true));
    let picker = work.get("pullRequests");
    assert_eq!(picker.get("status").text(), Some("available"));
    assert_eq!(
        picker.get("items").array().len(),
        5,
        "includes fork and other-branch PRs"
    );
    assert_eq!(picker.get("incomplete"), &V::Bool(false));
    let projects = work.get("projects");
    assert_eq!(projects.get("status").text(), Some("available"));
    let boards = projects.get("items").array();
    assert_eq!(boards.len(), 1);
    assert_eq!(
        boards[0].get("url").text(),
        Some("https://github.com/orgs/example-org/projects/4")
    );
    assert_eq!(boards[0].get("incomplete"), &V::Bool(true));
    let contents = boards[0].get("items").array();
    assert_eq!(contents.len(), 1);
    assert_eq!(
        contents[0].get("url").text(),
        Some("https://github.com/example-org/example-repo/pull/2")
    );
    let rows = github.get("pullRequests").array();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get("scope").text(), Some("checkout"));
    assert!(matches!(rows[0].get("matchesLocalHead"), V::Bool(false)));
    assert_eq!(
        rows[1].get("url").text(),
        Some("https://github.com/example-org/example-repo/pull/2")
    );
    assert_eq!(rows[1].get("scope").text(), Some("linkedWorktree"));
    assert_eq!(rows[1].get("title").text(), Some("Team PR"));
    assert_eq!(
        rows[1].get("checks").get("items").array()[0]
            .get("name")
            .text(),
        Some("lint")
    );
    for key in ["passed", "failed", "pending", "other"] {
        assert!(matches!(rows[1].get("checks").get(key),V::Num(n) if n=="1"));
    }
    let issue_page = r#"{"data":{"repository":{"nameWithOwner":"example-org/example-repo","work":{"pageInfo":{"hasNextPage":true,"endCursor":"cGFnZTE="},"nodes":[{"number":3,"title":"Scoped issue","url":"https://github.com/example-org/example-repo/issues/3","state":"OPEN"}]}}}}"#;
    fs::write(r.dir.join("panel-inventory"), issue_page).unwrap();
    let inventory = |collection: &str, after: Option<&str>| {
        let mut args = vec!["panel-status", "--inventory", collection];
        if let Some(s) = after {
            args.extend(["--cursor", s]);
        }
        r.run(&iso, &args)
    };
    let (code, page, err) = inventory("issues", None);
    assert_eq!(code, 0, "{err}");
    let first = V::parse(page.as_bytes())
        .unwrap()
        .get("github")
        .get("inventory")
        .clone();
    assert_eq!(first.get("items").array().len(), 1);
    let cursor = first.get("nextCursor").text().unwrap();
    assert_ne!(inventory("pullRequests", Some(cursor)).0, 0);
    assert_ne!(inventory("issues", Some("--help")).0, 0);
    let repeated = V::parse(inventory("issues", Some(cursor)).1.as_bytes()).unwrap();
    let repeated = repeated.get("github").get("inventory");
    assert_eq!(repeated.get("nextCursor"), &V::Null);
    assert_eq!(repeated.get("incomplete"), &V::Bool(true));
    let last = issue_page
        .replace("true", "false")
        .replace("/issues/3", "/issues/8")
        .replace(r#""number":3"#, r#""number":8"#);
    fs::write(r.dir.join("panel-inventory"), &last).unwrap();
    let (code, page, err) = inventory("issues", Some(cursor));
    assert_eq!(code, 0, "{err}");
    let page = V::parse(page.as_bytes()).unwrap();
    let page = page.get("github").get("inventory");
    assert_eq!(
        page.get("items").array()[0].get("number"),
        &V::Num("8".into())
    );
    assert_eq!(page.get("incomplete"), &V::Bool(false));
    assert_eq!(page.get("nextCursor"), &V::Null);
    fs::write(
        r.dir.join("panel-inventory"),
        last.replace("/issues/8", "/pull/8"),
    )
    .unwrap();
    let page = V::parse(inventory("pullRequests", None).1.as_bytes()).unwrap();
    assert_eq!(
        page.get("github").get("inventory").get("items").array()[0]
            .get("kind")
            .text(),
        Some("pull")
    );
    let lookup = |kind: &str, no: &str| {
        let (code, out, err) = r.run(&iso, &["panel-status", "--json", kind, no]);
        assert_eq!(code, 0, "{err}");
        assert!(!out.contains("extra body"));
        V::parse(out.as_bytes())
            .unwrap()
            .get("github")
            .get("lookup")
            .clone()
    };
    let issue = r#"{"number":447,"title":"Older task","url":"https://github.com/example-org/example-repo/issues/447","state":"OPEN","body":"extra body"}"#;
    fs::write(r.dir.join("panel-lookup"), issue).unwrap();
    assert_eq!(
        lookup("--issue", "447").get("item").get("title").text(),
        Some("Older task")
    );
    assert_eq!(
        lookup("--issue", "446").get("status").text(),
        Some("unavailable")
    );
    assert_eq!(
        lookup("--pull", "447").get("status").text(),
        Some("unavailable")
    );
    for (payload, status) in [
        (issue.replace("OPEN", "CLOSED"), "closed"),
        (issue.replace("example-org", "foreign"), "unavailable"),
    ] {
        fs::write(r.dir.join("panel-lookup"), payload).unwrap();
        let data = lookup("--issue", "447");
        assert_eq!(data.get("status").text(), Some(status));
        assert_eq!(data.get("item"), &V::Null);
    }
    let pr = issue.replace("/issues/", "/pull/");
    fs::write(r.dir.join("panel-lookup"), pr).unwrap();
    assert_eq!(
        lookup("--pull", "447").get("status").text(),
        Some("available")
    );
    for args in [
        vec!["panel-status", "--issue", "0"],
        vec!["panel-status", "--issue", "2", "--pull", "3"],
    ] {
        assert_ne!(r.run(&iso, &args).0, 0);
    }
    let data = get(&linked);
    assert_eq!(data.get("git").get("branch").text(), Some("feature"));
    assert!(matches!(data.get("git").get("dirty"), V::Bool(false)));
    assert_eq!(
        data.get("github").get("pullRequests").array()[0]
            .get("scope")
            .text(),
        Some("checkout")
    );
    fs::write(
        r.dir.join("panel-projects"),
        board_reply.replace("EXAMPLE-org/example-repo", "other/project"),
    )
    .unwrap();
    assert_eq!(
        get(&r.repo)
            .get("github")
            .get("work")
            .get("projects")
            .get("status")
            .text(),
        Some("unavailable")
    );
    fs::write(r.dir.join("panel-projects"), r#"{"data":null,"errors":[{"type":"INSUFFICIENT_SCOPES","message":"requires read:project"}]}"#).unwrap();
    fs::write(r.dir.join("panel-projects-failed"), "").unwrap();
    let denied = get(&r.repo);
    let denied = denied.get("github").get("work").get("projects");
    assert_eq!(denied.get("status").text(), Some("unavailable"));
    assert_eq!(denied.get("reason").text(), Some("insufficient_scope"));
    fs::remove_file(r.dir.join("panel-projects")).unwrap();
    let data = get(&r.repo);
    let work = data.get("github").get("work");
    assert_eq!(
        work.get("projects").get("status").text(),
        Some("unavailable")
    );
    assert_eq!(work.get("issues").get("status").text(), Some("available"));
    assert_eq!(
        work.get("pullRequests").get("status").text(),
        Some("available")
    );
    // Several large Unicode titles and check names share one MCP response budget.
    let long_label = "🧪".repeat(160);
    let check =
        format!(r#"{{"__typename":"StatusContext","state":"PENDING","context":"{long_label}"}}"#);
    let wide = (1..=9).map(|id| format!(r#"{{"number":{id},"title":"{long_label}","state":"OPEN","isDraft":false,"headRefName":"main","baseRefName":"main","headRefOid":"{head}","isCrossRepository":false,"statusCheckRollup":[{}],"url":"https://github.com/example-org/example-repo/pull/{id}"}}"#, [check.as_str();6].join(","))).collect::<Vec<_>>();
    fs::write(r.dir.join("panel-prs"), format!("[{}]", wide.join(","))).unwrap();
    let bounded = get(&r.repo);
    let github = bounded.get("github");
    assert!(bounded.json(false).unwrap().len() < 52_000);
    assert_eq!(github.get("incomplete"), &V::Bool(true));
    assert!(
        !github.get("pullRequests").array().is_empty()
            && github.get("pullRequests").array().len() < 8
    );
    fs::write(r.dir.join("panel-prs"), "[]").unwrap();
    assert!(
        get(&r.repo)
            .get("github")
            .get("pullRequests")
            .array()
            .is_empty()
    );
    fs::remove_file(r.dir.join("panel-prs")).unwrap();
    assert_eq!(
        get(&r.repo).get("github").get("status").text(),
        Some("unavailable")
    );
    let calls = r.calls();
    for call in calls.lines() {
        assert!(
            call.starts_with(
                "pr list --repo github.com/example-org/example-repo --state open --limit 51 --json "
            ) || ["issue view 447", "issue view 446", "pr view 447"].iter().any(|s|
                call == format!("{s} --repo github.com/example-org/example-repo --json number,title,url,state"))
              || call
                == "issue list --repo github.com/example-org/example-repo --state open --limit 13 --json number,title,url,state"
                || (call.starts_with("api graphql --hostname github.com -f query=query(")
                    && ((call.contains("projectsV2(first:6)") && call.contains("items(first:8)")
                         && call.ends_with("-f owner=example-org -f name=example-repo"))
                       || ((call.contains("work:issues(first:12") || call.contains("work:pullRequests(first:12"))
                         && call.contains("orderBy:{field:CREATED_AT,direction:ASC}")
                         && (call.ends_with("-f owner=example-org -f name=example-repo") || call.ends_with("-f name=example-repo -f after=cGFnZTE="))))),
            "{call}"
        );
    }
    let nested = r.repo.join("nested-project");
    fs::create_dir_all(nested.join(".oms")).unwrap();
    let (code, out, err) = r.run(
        &iso,
        &["panel-status", "--repo", nested.to_str().unwrap(), "--json"],
    );
    assert_eq!(code, 0, "{err}");
    let nested = V::parse(out.as_bytes()).unwrap();
    assert!(matches!(nested.get("git").get("available"), V::Bool(false)));
    assert!(matches!(nested.get("github").get("repository"), V::Null));
    iso.git(&r.repo, &["remote", "remove", "origin"]);
    assert_eq!(
        get(&r.repo).get("github").get("status").text(),
        Some("unsupported")
    );
    assert_eq!(r.calls(), calls);
}

#[test]
fn github_board_drift_reports_status_mismatches_missing_exclusions_and_completeness() {
    let iso = Isolated::new();
    let r = GhRepo::new(&iso, "board-drift", false);
    let url = "https://github.com/orgs/example-org/projects/3";
    let mine = "example-org/example-repo";

    // Help documents the new --drift flag, and invalid combinations fail with exit 2.
    let (code, help, err) = inproc("github", &["--help"]);
    assert_eq!(code, 0, "{err}");
    assert!(help.contains("--drift"), "{help}");
    assert_refused(
        &r.run(&iso, &["panel-status", "--drift"]),
        "--drift requires --project-id NODE_ID",
    );
    assert_refused(
        &r.run(
            &iso,
            &[
                "panel-status",
                "--project-id",
                "PVT_abc",
                "--drift",
                "--cursor",
                "abc.123",
            ],
        ),
        "--drift cannot combine with --cursor",
    );

    let status_field = |opts: &str| {
        format!(
            r#"{{"__typename":"ProjectV2SingleSelectField","id":"F_status","name":"Status","options":[{opts}]}}"#
        )
    };
    let value = |option: &str, name: &str| {
        format!(
            r#"{{"__typename":"ProjectV2ItemFieldSingleSelectValue","optionId":"{option}","name":"{name}","field":{{"id":"F_status"}}}}"#
        )
    };
    let issue_card = |n: u32, state: &str, repo: &str, archived: bool, extra: &str| {
        format!(
            r#"{{"type":"ISSUE","isArchived":{archived},"content":{{"__typename":"Issue","number":{n},"title":"Issue {n}","state":"{state}","url":"https://github.com/{repo}/issues/{n}","repository":{{"nameWithOwner":"{repo}"}},"issueType":null,"blockedBy":{{"pageInfo":{{"hasNextPage":false}},"nodes":[]}},"labels":{{"pageInfo":{{"hasNextPage":false}},"nodes":[]}}}},"fieldValues":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{extra}]}}}}"#
        )
    };
    let pr_card = |n: u32, state: &str, repo: &str, archived: bool, extra: &str| {
        format!(
            r#"{{"type":"PULL_REQUEST","isArchived":{archived},"content":{{"__typename":"PullRequest","number":{n},"title":"PR {n}","state":"{state}","url":"https://github.com/{repo}/pull/{n}","repository":{{"nameWithOwner":"{repo}"}}}},"fieldValues":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{extra}]}}}}"#
        )
    };
    let board_reply = |fields_json: &str, more: bool, cursor: &str, items_json: &str| {
        format!(
            r#"{{"data":{{"organization":{{"login":"example-org","projectV2":{{"id":"PVT_abc","number":3,"title":"Roadmap","url":"{url}","closed":false,"fields":{{"pageInfo":{{"hasNextPage":false}},"nodes":[{fields_json}]}},"items":{{"pageInfo":{{"hasNextPage":{more},"endCursor":"{cursor}"}},"nodes":[{items_json}]}}}}}}}}}}"#
        )
    };
    let work_page = |nodes: &str, more: bool, cursor: &str| {
        format!(
            r#"{{"data":{{"repository":{{"nameWithOwner":"{mine}","work":{{"pageInfo":{{"hasNextPage":{more},"endCursor":"{cursor}"}},"nodes":[{nodes}]}}}}}}}}"#
        )
    };
    let open_node = |n: u32, seg: &str, title: &str| {
        format!(
            r#"{{"number":{n},"title":"{title}","state":"OPEN","url":"https://github.com/{mine}/{seg}/{n}"}}"#
        )
    };

    fs::write(
        r.dir.join("panel-projects"),
        r#"{"data":{"repository":{"nameWithOwner":"example-org/example-repo","projectsV2":{"pageInfo":{"hasNextPage":false},"nodes":[{"id":"PVT_abc","url":"https://github.com/orgs/example-org/projects/3","number":3,"title":"Roadmap","closed":false,"owner":{"__typename":"Organization","login":"example-org"},"items":{"pageInfo":{"hasNextPage":false},"nodes":[]}}]}}}}"#,
    )
    .unwrap();

    // Multi-page board: page 1 -> page 2 (complete pagination).
    let std_fields = status_field(
        r#"{"id":"o_back","name":"Backlog"},{"id":"o_prog","name":"In Progress"},{"id":"o_done","name":"Done"}"#,
    );
    let page1_items = [
        // Closed issue still in Backlog -> closed_not_done
        issue_card(392, "CLOSED", mine, false, &value("o_back", "Backlog")),
        // Merged PR still in In Progress -> merged_not_done
        pr_card(448, "MERGED", mine, false, &value("o_prog", "In Progress")),
        // Open issue marked Done -> open_in_done
        issue_card(401, "OPEN", mine, false, &value("o_done", "Done")),
        // Healthy open issue in Backlog -> no drift, present on board
        issue_card(300, "OPEN", mine, false, &value("o_back", "Backlog")),
        // Healthy closed issue in Done -> no drift
        issue_card(299, "CLOSED", mine, false, &value("o_done", "Done")),
        // Foreign repository item -> excluded (not drift, no details leaked)
        issue_card(900, "CLOSED", "other-org/secret-repo", false, &value("o_back", "Backlog")),
        // Archived foreign repository item -> excluded as foreignRepository, not archived
        issue_card(901, "OPEN", "other-org/secret-repo", true, &value("o_back", "Backlog")),
        // Archived local item -> excluded (not drift, even though open)
        issue_card(350, "OPEN", mine, true, &value("o_back", "Backlog")),
        // Draft item -> excluded
        r#"{"type":"DRAFT_ISSUE","isArchived":false,"content":null,"fieldValues":{"pageInfo":{"hasNextPage":false},"nodes":[]}}"#.to_string(),
    ]
    .join(",");
    let page2_items = [
        // Closed PR with unset Status -> closed_not_done (status: null)
        pr_card(410, "CLOSED", mine, false, ""),
        // Open PR on board -> not missing
        pr_card(420, "OPEN", mine, false, &value("o_prog", "In Progress")),
    ]
    .join(",");
    fs::write(
        r.dir.join("panel-board"),
        board_reply(&std_fields, true, "page1cur", &page1_items),
    )
    .unwrap();
    fs::write(
        r.dir.join("panel-board-after-page1cur"),
        board_reply(&std_fields, false, "page2cur", &page2_items),
    )
    .unwrap();

    // Open issues: #300 and #401 (on board), #350 (archived on board), plus 21 missing open issues (#450..#470) to test bounding + omitted count!
    let mut open_issue_nodes = vec![
        open_node(300, "issues", "On board open"),
        open_node(401, "issues", "Issue 401"),
        open_node(350, "issues", "Archived open"),
    ];
    for n in 450..=470 {
        open_issue_nodes.push(open_node(n, "issues", &format!("Missing issue {n}")));
    }
    fs::write(
        r.dir.join("panel-inventory-issues"),
        work_page(&open_issue_nodes.join(","), false, ""),
    )
    .unwrap();
    let open_pr_nodes = [
        open_node(420, "pull", "On board PR"),
        open_node(461, "pull", "Missing PR 461"),
    ]
    .join(",");
    fs::write(
        r.dir.join("panel-inventory-pulls"),
        work_page(&open_pr_nodes, false, ""),
    )
    .unwrap();

    // 1. Complete JSON readout.
    let (code, out, err) = r.run(
        &iso,
        &[
            "panel-status",
            "--project-id",
            "PVT_abc",
            "--drift",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        !out.contains("other-org/secret-repo")
            && !out.contains("Issue 900")
            && !out.contains("Issue 901"),
        "foreign repo details must not leak: {out}"
    );
    let doc = V::parse(out.as_bytes()).expect("drift json");
    let observed = doc.get("github").get("observedAt").text().unwrap();
    assert!(
        observed.ends_with('Z') && observed.contains('T'),
        "{observed}"
    );
    let d = doc.get("github").get("drift");
    assert_eq!(d.get("status").text(), Some("available"));
    assert_eq!(d.get("observedAt").text(), Some(observed));
    assert_eq!(d.get("partial"), &V::Bool(false));
    assert_eq!(d.get("incomplete"), &V::Bool(false));
    assert_eq!(d.get("completeness").get("complete"), &V::Bool(true));
    assert_eq!(
        d.get("completeness").get("board").get("pages"),
        &V::Num("2".into())
    );
    let opts: Vec<_> = d
        .get("statusField")
        .get("options")
        .array()
        .iter()
        .filter_map(|v| v.text())
        .collect();
    assert_eq!(opts, ["Backlog", "In Progress", "Done"]);
    assert_eq!(
        d.get("statusField").get("doneMatchRule").text(),
        Some("exact_configured_names")
    );
    assert_eq!(d.get("statusField").get("hasDoneOption"), &V::Bool(true));
    let matched: Vec<_> = d
        .get("statusField")
        .get("doneMatchedOptions")
        .array()
        .iter()
        .filter_map(|v| v.text())
        .collect();
    assert_eq!(matched, ["Done"]);

    // Status drift assertions: closed issue #392, merged PR #448, open issue #401, closed PR #410.
    let sd = d.get("statusDrift");
    assert_eq!(sd.get("total"), &V::Num("4".into()));
    assert_eq!(sd.get("closedNotDone"), &V::Num("2".into()));
    assert_eq!(sd.get("mergedNotDone"), &V::Num("1".into()));
    assert_eq!(sd.get("openInDone"), &V::Num("1".into()));
    let sd_summary: Vec<_> = sd
        .get("items")
        .array()
        .iter()
        .map(|i| {
            (
                i.get("kind").text().unwrap(),
                i.get("number").py(),
                i.get("state").text().unwrap(),
                i.get("status").text(),
                i.get("drift").text().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        sd_summary,
        [
            (
                "pull",
                "448".into(),
                "MERGED",
                Some("In Progress"),
                "merged_not_done"
            ),
            ("pull", "410".into(), "CLOSED", None, "closed_not_done"),
            ("issue", "401".into(), "OPEN", Some("Done"), "open_in_done"),
            (
                "issue",
                "392".into(),
                "CLOSED",
                Some("Backlog"),
                "closed_not_done"
            ),
        ]
    );

    // Missing from board: 21 open issues + 1 open PR = 22 total, bounded to 20 shown + 2 omitted.
    let missing = d.get("missingFromBoard");
    assert_eq!(missing.get("unverified"), &V::Bool(false));
    assert_eq!(missing.get("total"), &V::Num("22".into()));
    assert_eq!(missing.get("issuesTotal"), &V::Num("21".into()));
    assert_eq!(missing.get("pullRequestsTotal"), &V::Num("1".into()));
    assert_eq!(missing.get("items").array().len(), 20);
    assert_eq!(missing.get("omitted"), &V::Num("2".into()));
    assert!(
        !missing
            .get("items")
            .array()
            .iter()
            .any(|i| i.get("number").py() == "350"),
        "archived item is excluded, not missing-from-board drift"
    );
    let unverified_missing = d.get("unverifiedMissing");
    assert_eq!(unverified_missing.get("total"), &V::Num("0".into()));
    assert!(unverified_missing.get("items").array().is_empty());

    // Excluded (not drift): 2 foreign (including 1 archived foreign), 1 archived local, 1 draft.
    let ex = d.get("excluded");
    assert_eq!(ex.get("foreignRepository"), &V::Num("2".into()));
    assert_eq!(ex.get("archived"), &V::Num("1".into()));
    assert_eq!(ex.get("draft"), &V::Num("1".into()));
    assert_eq!(ex.get("total"), &V::Num("4".into()));

    // 2. Short human text readout.
    let (code, text, err) = r.run(
        &iso,
        &["panel-status", "--project-id", "PVT_abc", "--drift"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        text.contains("Board drift: Roadmap (#3, PVT_abc)"),
        "{text}"
    );
    assert!(text.contains("Observed at: "), "{text}");
    assert!(
        text.contains(
            "Completeness: complete\n  board: complete (11 items / 2 pages)\n  open issues: complete (24 items / 1 pages)\n  open PRs: complete (2 items / 1 pages)\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("Status options: Backlog, In Progress, Done"),
        "{text}"
    );
    assert!(
        text.contains("Done-like options: Done\n  rule: exact configured names only ("),
        "{text}"
    );
    assert!(
        text.contains("pull #448 [MERGED] status=\"In Progress\" (merged_not_done)"),
        "{text}"
    );
    assert!(
        text.contains("issue #392 [CLOSED] status=\"Backlog\" (closed_not_done)"),
        "{text}"
    );
    assert!(
        text.contains("issue #401 [OPEN] status=\"Done\" (open_in_done)"),
        "{text}"
    );
    assert!(
        text.contains(
            "Missing from board (open in repo): 22 (21 issues, 1 PRs; showing 20, 2 more omitted)"
        ),
        "{text}"
    );
    assert!(text.contains("2 more not shown"), "{text}");
    assert!(
        text.contains("Excluded (not drift): 4 (foreign repository: 2, archived: 1, draft: 1)"),
        "{text}"
    );
    for line in text.lines() {
        assert!(
            line.chars().count() <= 120,
            "drift line exceeds 120 columns ({} chars): {line}",
            line.chars().count()
        );
    }

    // 3. Board with NO configured done-like option (exact names only, no fuzzy guess for "Shipped" / "done").
    let no_done_fields = status_field(
        r#"{"id":"o_back","name":"Backlog"},{"id":"o_ship","name":"Shipped"},{"id":"o_lower","name":"done"}"#,
    );
    let no_done_items = [
        issue_card(392, "CLOSED", mine, false, &value("o_ship", "Shipped")),
        issue_card(393, "OPEN", mine, false, &value("o_lower", "done")),
    ]
    .join(",");
    fs::write(
        r.dir.join("panel-board"),
        board_reply(&no_done_fields, false, "", &no_done_items),
    )
    .unwrap();
    let (code, text, err) = r.run(
        &iso,
        &["panel-status", "--project-id", "PVT_abc", "--drift"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        text.contains("Status options: Backlog, Shipped, done"),
        "{text}"
    );
    assert!(
        text.contains("Done-like options: none on board\n  rule: exact configured names only ("),
        "{text}"
    );
    assert!(
        text.contains("issue #392 [CLOSED] status=\"Shipped\" (closed_not_done)"),
        "{text}"
    );
    assert!(
        !text.contains("open_in_done"),
        "lowercase 'done' must not fuzzy-match configured 'Done': {text}"
    );

    let read_drift = || {
        let (code, out, err) = r.run(
            &iso,
            &[
                "panel-status",
                "--project-id",
                "PVT_abc",
                "--drift",
                "--json",
            ],
        );
        assert_eq!(code, 0, "{err}");
        V::parse(out.as_bytes())
            .unwrap()
            .get("github")
            .get("drift")
            .clone()
    };
    let archived = issue_card(470, "OPEN", mine, true, "");
    let complete_board = board_reply(&std_fields, false, "", &archived);
    for incomplete_board in [
        complete_board.replacen('{', r#"{"errors":null,"#, 1),
        complete_board.replace(r#""__typename":"Issue""#, r#""__typename":null"#),
        complete_board.replace(
            &format!(r#""nameWithOwner":"{mine}""#),
            r#""nameWithOwner":null"#,
        ),
        complete_board.replace(r#""number":470"#, r#""number":null"#),
    ] {
        fs::write(r.dir.join("panel-board"), incomplete_board).unwrap();
        let drift = read_drift();
        assert_eq!(
            drift.get("completeness").get("board").get("complete"),
            &V::Bool(false)
        );
        assert_eq!(
            drift.get("missingFromBoard").get("unverified"),
            &V::Bool(true)
        );
        assert!(
            drift
                .get("missingFromBoard")
                .get("items")
                .array()
                .is_empty()
        );
        assert!(
            !drift
                .get("unverifiedMissing")
                .get("items")
                .array()
                .is_empty()
        );
    }
    // A partial inventory limits the total. An item actually observed there can
    // still be compared with a complete board, including local archived members.
    let issues_page = work_page(&open_issue_nodes.join(","), false, "");
    fs::write(r.dir.join("panel-board"), &complete_board).unwrap();
    fs::write(
        r.dir.join("panel-inventory-issues"),
        issues_page.replacen('{', r#"{"errors":{},"#, 1),
    )
    .unwrap();
    let drift = read_drift();
    assert_eq!(
        drift.get("completeness").get("board").get("complete"),
        &V::Bool(true)
    );
    assert_eq!(
        drift.get("completeness").get("openIssues").get("complete"),
        &V::Bool(false)
    );
    assert_eq!(drift.get("partial"), &V::Bool(true));
    assert_eq!(
        drift.get("missingFromBoard").get("unverified"),
        &V::Bool(false)
    );
    assert!(
        drift
            .get("missingFromBoard")
            .get("items")
            .array()
            .iter()
            .all(|v| v.get("number") != &V::Num("470".into()))
    );
    fs::write(r.dir.join("panel-inventory-issues"), issues_page).unwrap();

    // 4. Partial page: hasNextPage=true with missing cursor -> reported as partial.
    fs::write(
        r.dir.join("panel-board"),
        board_reply(&std_fields, true, "", &page1_items),
    )
    .unwrap();
    let (code, out, err) = r.run(
        &iso,
        &[
            "panel-status",
            "--project-id",
            "PVT_abc",
            "--drift",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let partial_doc = V::parse(out.as_bytes()).unwrap();
    let pd = partial_doc.get("github").get("drift");
    assert_eq!(pd.get("partial"), &V::Bool(true));
    assert_eq!(pd.get("reason").text(), Some("partial_response"));
    assert_eq!(
        pd.get("completeness").get("board").get("complete"),
        &V::Bool(false)
    );
    assert_eq!(pd.get("missingFromBoard").get("unverified"), &V::Bool(true));
    assert_eq!(pd.get("missingFromBoard").get("total"), &V::Num("0".into()));
    assert!(pd.get("missingFromBoard").get("items").array().is_empty());
    assert_eq!(
        pd.get("unverifiedMissing").get("total"),
        &V::Num("23".into())
    );

    // 5. Rate limit on page 2 -> reported as partial with rate_limited reason.
    fs::write(
        r.dir.join("panel-board"),
        board_reply(&std_fields, true, "page1cur", &page1_items),
    )
    .unwrap();
    fs::write(
        r.dir.join("panel-board-after-page1cur"),
        r#"{"data":null,"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#,
    )
    .unwrap();
    fs::write(r.dir.join("panel-board-after-page1cur-failed"), "").unwrap();
    let (code, out, err) = r.run(
        &iso,
        &[
            "panel-status",
            "--project-id",
            "PVT_abc",
            "--drift",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let rl_doc = V::parse(out.as_bytes()).unwrap();
    let rld = rl_doc.get("github").get("drift");
    assert_eq!(rld.get("partial"), &V::Bool(true));
    assert_eq!(rld.get("reason").text(), Some("rate_limited"));
    assert_eq!(
        rld.get("missingFromBoard").get("unverified"),
        &V::Bool(true)
    );
    let (_, rl_text, _) = r.run(
        &iso,
        &["panel-status", "--project-id", "PVT_abc", "--drift"],
    );
    assert!(
        rl_text.contains(
            "Completeness: partial - rate limit (rate_limited)\n  board: partial (rate_limited;"
        ),
        "{rl_text}"
    );
    assert!(
        rl_text.contains("Missing from board (open in repo): unverified (board read partial)"),
        "{rl_text}"
    );
    for line in rl_text.lines() {
        assert!(
            line.chars().count() <= 120,
            "partial drift line exceeds 120 columns ({} chars): {line}",
            line.chars().count()
        );
    }
    fs::remove_file(r.dir.join("panel-board-after-page1cur-failed")).unwrap();

    // 6. Timeout on page 2 -> reported as partial with timeout reason; PR #420 from page 2
    // must NOT be reported missing, and unseen items go under unverifiedMissing.
    fs::write(r.dir.join("panel-board-after-page1cur-timeout"), "").unwrap();
    let (code, out, err) = r.run(
        &iso,
        &[
            "panel-status",
            "--project-id",
            "PVT_abc",
            "--drift",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let to_doc = V::parse(out.as_bytes()).unwrap();
    let tod = to_doc.get("github").get("drift");
    assert_eq!(tod.get("partial"), &V::Bool(true));
    assert_eq!(tod.get("reason").text(), Some("timeout"));
    let to_missing = tod.get("missingFromBoard");
    assert_eq!(to_missing.get("unverified"), &V::Bool(true));
    assert_eq!(to_missing.get("total"), &V::Num("0".into()));
    assert_eq!(to_missing.get("issuesTotal"), &V::Num("0".into()));
    assert_eq!(to_missing.get("pullRequestsTotal"), &V::Num("0".into()));
    assert!(
        to_missing.get("items").array().is_empty(),
        "PR #420 must not be reported missing when board walk timed out: {out}"
    );
    let to_unverified = tod.get("unverifiedMissing");
    assert_eq!(to_unverified.get("total"), &V::Num("23".into()));
    assert_eq!(to_unverified.get("issuesTotal"), &V::Num("21".into()));
    assert_eq!(to_unverified.get("pullRequestsTotal"), &V::Num("2".into()));
    assert_eq!(to_unverified.get("items").array().len(), 20);
    assert_eq!(to_unverified.get("omitted"), &V::Num("3".into()));
    let (code, to_text, err) = r.run(
        &iso,
        &["panel-status", "--project-id", "PVT_abc", "--drift"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        to_text.contains("Missing from board (open in repo): unverified (board read partial)"),
        "{to_text}"
    );
    assert!(
        to_text.contains(
            "Not seen on read pages (board read partial): 23 (21 issues, 2 PRs; showing 20, 3 more omitted)"
        ),
        "{to_text}"
    );
    assert!(
        !to_text.contains("Missing from board (open in repo): 23"),
        "{to_text}"
    );
    for line in to_text.lines() {
        assert!(
            line.chars().count() <= 120,
            "timeout drift line exceeds 120 columns ({} chars): {line}",
            line.chars().count()
        );
    }
    fs::remove_file(r.dir.join("panel-board-after-page1cur-timeout")).unwrap();

    // 7. Missing permission (INSUFFICIENT_SCOPES and drift-only FORBIDDEN) reported with reason in JSON and text.
    fs::write(
        r.dir.join("panel-board"),
        r#"{"data":null,"errors":[{"type":"INSUFFICIENT_SCOPES","message":"requires read:project"}]}"#,
    )
    .unwrap();
    fs::write(r.dir.join("panel-board-failed"), "").unwrap();
    let (code, out, err) = r.run(
        &iso,
        &[
            "panel-status",
            "--project-id",
            "PVT_abc",
            "--drift",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let denied = V::parse(out.as_bytes()).unwrap();
    let dd = denied.get("github").get("drift");
    assert_eq!(dd.get("status").text(), Some("unavailable"));
    assert_eq!(dd.get("partial"), &V::Bool(true));
    assert_eq!(dd.get("reason").text(), Some("insufficient_scope"));
    assert_eq!(dd.get("missingFromBoard").get("unverified"), &V::Bool(true));
    let (_, denied_text, _) = r.run(
        &iso,
        &["panel-status", "--project-id", "PVT_abc", "--drift"],
    );
    assert!(
        denied_text.contains("Completeness: partial - permission missing (insufficient_scope)"),
        "{denied_text}"
    );
    fs::write(
        r.dir.join("panel-board"),
        r#"{"data":null,"errors":[{"type":"FORBIDDEN","message":"resource forbidden"}]}"#,
    )
    .unwrap();
    let (code, out, err) = r.run(
        &iso,
        &[
            "panel-status",
            "--project-id",
            "PVT_abc",
            "--drift",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let forbidden = V::parse(out.as_bytes()).unwrap();
    assert_eq!(
        forbidden.get("github").get("drift").get("reason").text(),
        Some("forbidden")
    );
    fs::remove_file(r.dir.join("panel-board-failed")).unwrap();

    // 8. Unlinked board is never guessed.
    let (code, out, err) = r.run(
        &iso,
        &[
            "panel-status",
            "--project-id",
            "PVT_other",
            "--drift",
            "--json",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let unlinked = V::parse(out.as_bytes()).unwrap();
    assert_eq!(
        unlinked.get("github").get("drift").get("reason").text(),
        Some("board_not_in_catalog")
    );

    // Strictly read-only: zero POST requests across all cases.
    assert_eq!(r.posts(), 0);
}

fn check_expected_head(scenarios: &[&str]) {
    for &scenario in scenarios {
        let f = TargetMoveFixture::new(1, false);
        f.iso.git(
            &f.repo,
            &["push", "-q", "origin", "HEAD:refs/heads/feature"],
        );
        let git_wrapper = f.iso.bin.join("git");
        let wrapper = fs::read_to_string(&git_wrapper).unwrap().replace(
            "for a in \"$@\"; do",
            "if [ \"$1\" = push ]; then : > \"$HOME/expected-push\"; fi\nfor a in \"$@\"; do",
        );
        fs::write(git_wrapper, wrapper).unwrap();
        if scenario != "missing" {
            fs::write(f.iso.home.path().join("gh.pr"), "").unwrap();
        }
        if scenario == "cross" {
            let script = fs::read_to_string(&f.gh).unwrap().replace(
                r#""isCrossRepository":false"#,
                r#""isCrossRepository":true"#,
            );
            fs::write(&f.gh, script).unwrap();
        }
        if scenario == "base" {
            fs::write(f.iso.home.path().join("gh.pr.retargeted"), "").unwrap();
        }
        if scenario == "target" {
            f.advance_target();
        }
        if scenario == "remote" {
            f.iso
                .git(&f.bare, &["update-ref", "refs/heads/feature", &f.base]);
        }
        if scenario == "during-ci" {
            f.advance_during_ci(1);
        }
        if scenario == "pr" {
            let script = fs::read_to_string(&f.gh).unwrap();
            let script = script.replace(
                "draft=false\n      if",
                &format!("tip={}\n      draft=false\n      if", f.base),
            );
            fs::write(&f.gh, script).unwrap();
        }
        let expected = if scenario == "local" {
            &f.base
        } else {
            &f.head
        };
        let result = f.land(&[
            "--pr",
            "--head-branch",
            "feature",
            "--expected-head",
            expected,
            "--merge",
            "--merge-method",
            "squash",
        ]);
        let calls = fs::read_to_string(&f.log).unwrap_or_default();
        if scenario == "success" {
            assert_eq!(result.0, 0, "{scenario}: {result:?}");
            assert!(
                calls.contains(&format!("--match-head-commit {}", f.head)),
                "{calls}"
            );
            assert_eq!(
                f.receipt(&f.head).get("expected_head").text(),
                Some(f.head.as_str())
            );
            assert!(!calls.contains("--delete-branch"), "{calls}");
        } else {
            assert_ne!(result.0, 0, "{scenario}: {result:?}");
            assert!(!calls.contains("pr merge"), "{scenario}: {calls}");
            if scenario == "during-ci" {
                assert!(result.2.contains("target moved during CI"), "{result:?}");
            } else {
                assert!(!f.iso.home.path().join("land-gates").exists(), "{scenario}");
            }
        }
        assert!(!calls.contains("pr create"), "{scenario}: {calls}");
        assert!(
            !f.iso.home.path().join("expected-push").exists(),
            "{scenario}"
        );
        assert_eq!(f.checkout_head(), f.head, "{scenario}");
        assert_eq!(
            f.iso.git_out(&f.bare, &["rev-parse", "refs/heads/feature"]),
            if scenario == "remote" {
                f.base.as_str()
            } else {
                f.head.as_str()
            },
            "{scenario}"
        );
    }
}

#[test]
fn expected_head_fences_before_gate() {
    check_expected_head(&[
        "target", "pr", "local", "remote", "missing", "cross", "base",
    ]);
}

#[test]
fn expected_head_fences_during_ci() {
    check_expected_head(&["during-ci"]);
}

#[test]
fn expected_head_merge_uses_reviewed_sha() {
    check_expected_head(&["success"]);
}

#[test]
fn expected_head_requires_pr_branch_and_full_sha() {
    let iso = Isolated::new();
    let repo = iso.repo("expected-usage");
    let sha = "0123456789012345678901234567890123456789";
    for args in [
        vec!["--expected-head", sha, "--head-branch", "feature"],
        vec!["--pr", "--expected-head", sha],
        vec![
            "--pr",
            "--head-branch",
            "feature",
            "--expected-head",
            "1234",
        ],
        vec![
            "--pr",
            "--head-branch",
            "feature",
            "--expected-head",
            "ABCDEF0123456789012345678901234567890123",
        ],
    ] {
        assert_refused(&iso.run("land", &repo, &args), "--expected-head requires");
    }
    // Pinned-dispatch fences need the exact PR and head, and exact values.
    let pinned = [
        "--pr",
        "--head-branch",
        "feature",
        "--existing-pr",
        "7",
        "--expected-head",
        sha,
    ];
    let stamp = format!("{sha}-{}", "a".repeat(24));
    for (key, value, with_pin) in [
        ("expected-request", stamp.as_str(), false),
        ("expected-request", "0123-aaaaaaaaaaaaaaaaaaaaaaaa", true),
        ("expected-repository", "owner/recon", false),
        ("expected-repository", "owner/recon/extra", true),
        ("expected-repository", "-owner/recon", true),
        ("expected-base", sha, false),
        (
            "expected-base",
            "ABCDEF0123456789012345678901234567890123",
            true,
        ),
    ] {
        let flag = format!("--{key}");
        let mut args = vec!["--pr", "--head-branch", "feature", &flag, value];
        if with_pin {
            args = [&pinned[..], &[flag.as_str(), value]].concat();
        }
        assert_refused(&iso.run("land", &repo, &args), &format!("{flag} requires"));
    }
}

#[test]
fn expected_head_rerun_after_squash_returns_the_recorded_merge() {
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(
        &f.repo,
        &["push", "-q", "origin", "HEAD:refs/heads/feature"],
    );
    fs::write(f.iso.home.path().join("gh.pr"), "").unwrap();
    fs::write(f.iso.home.path().join("gh.pr.squash"), "").unwrap();
    let args = [
        "--pr",
        "--head-branch",
        "feature",
        "--expected-head",
        f.head.as_str(),
        "--merge",
        "--merge-method",
        "squash",
    ];
    let first = f.land(&args);
    assert_eq!(first.0, 0, "{first:?}");
    // The squash moved the target and closed the PR.
    fs::remove_file(f.iso.home.path().join("gh.pr")).unwrap();
    let calls = fs::read_to_string(&f.log).unwrap_or_default();
    let before = f.receipt(&f.head).json(false).unwrap();
    // An adopted repository receives a relay card for the replay.
    fs::create_dir(f.repo.join(".oms")).unwrap();
    let rerun = f.land(&args);
    assert_eq!(rerun.0, 0, "{rerun:?}");
    assert!(
        rerun.1.contains("already recorded: merged PR #7"),
        "{rerun:?}"
    );
    assert_eq!(fs::read_to_string(&f.log).unwrap_or_default(), calls);
    assert_eq!(f.receipt(&f.head).json(false).unwrap(), before);
    let card = V::parse(&fs::read(f.repo.join(".oms/hooks/relay/land.json")).unwrap()).unwrap();
    assert_eq!(card.get("state").text(), Some("passed"), "{card:?}");
    assert_eq!(card.get("exit"), &V::from(0i64), "{card:?}");
    let directory = fs::read_dir(f.iso.home.path().join(".local/state/oh-my-setting/land"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let refused = |result: (i32, String, String)| {
        assert_ne!(result.0, 0, "{result:?}");
        assert!(
            result.2.contains("remote target is not an ancestor"),
            "{result:?}"
        );
    };
    // An explicit shared sync is not replayed silently.
    refused(f.land(&[&args[..], &["--sync-shared", f.repo.to_str().unwrap()]].concat()));
    let stamp = fs::read_dir(&directory)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .find(|n| n.starts_with(&f.head) && n.ends_with(".json"))
        .unwrap()
        .trim_end_matches(".json")
        .to_owned();
    // A held landing or observer lock means the request may still be changing.
    for name in ["active".to_owned(), format!("{stamp}.ci-owner")] {
        let lock = oms_lock::Lock::for_file(
            &directory.join(name),
            // The child's isolated environment decides the lock path.
            oms_lock::Settings {
                mode: oms_lock::Mode::LegacyAuto,
                timeout: std::time::Duration::from_secs(2),
                poll_max: std::time::Duration::from_secs(1),
                lock_dir: None,
                home: f.iso.home.path().to_path_buf(),
                temp_dir: f.iso.tmp.clone(),
                cwd: f.repo.clone(),
                search_path: f.iso.bin.clone().into_os_string(),
                force_mkdir: false,
            },
        )
        .unwrap();
        let _held = lock.try_acquire().unwrap();
        let busy = f.land(&args);
        assert_eq!(busy.0, 75, "{busy:?}");
        assert!(busy.2.contains("landing is busy"), "{busy:?}");
    }
    // A receipt others can write is not trusted as proof.
    let path = fs::read_dir(&directory)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            p.extension().is_some_and(|e| e == "json")
                && p.file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with(&f.head)
        })
        .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    refused(f.land(&args));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(f.land(&args).0, 0);
    let gate = r#"git rev-parse HEAD refs/remotes/origin/main >> "$HOME/land-gates""#;
    let env = [("OMS_GH_BIN", f.gh.to_str().unwrap())];
    // The original run disabled the update, so a rerun that wants one is new work.
    refused(
        f.iso.run_with_services(
            "land",
            &f.repo,
            &[
                &["--gate", gate, "--ignore-siblings", "--ci-wait", "2"][..],
                &args[..],
            ]
            .concat(),
            &env,
        ),
    );
    // Only a passed receipt is replayed.
    let saved = fs::read(&path).unwrap();
    let mut failed = V::parse(&saved).unwrap();
    failed.set("state", "failed");
    fs::write(&path, failed.json(false).unwrap()).unwrap();
    refused(f.land(&args));
    fs::write(&path, saved).unwrap();
    // A different gate is a different request and still meets the guard.
    let other = f.iso.run_with_services(
        "land",
        &f.repo,
        &[
            &[
                "--gate",
                "true",
                "--ignore-siblings",
                "--no-update",
                "--ci-wait",
                "2",
            ][..],
            &args[..],
        ]
        .concat(),
        &[("OMS_GH_BIN", f.gh.to_str().unwrap())],
    );
    assert_ne!(other.0, 0, "{other:?}");
    assert!(
        other.2.contains("remote target is not an ancestor"),
        "{other:?}"
    );
}

#[test]
fn expected_head_refusal_preserves_existing_receipt() {
    let f = TargetMoveFixture::new(1, false);
    let published = f.land(&["--pr", "--head-branch", "feature"]);
    assert_eq!(published.0, 0, "{published:?}");
    let directory = fs::read_dir(f.iso.home.path().join(".local/state/oh-my-setting/land"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let path = fs::read_dir(directory)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    let before = fs::read(&path).unwrap();
    f.iso
        .git(&f.bare, &["update-ref", "refs/heads/feature", &f.base]);
    let refused = f.land(&[
        "--pr",
        "--head-branch",
        "feature",
        "--expected-head",
        &f.head,
        "--merge",
    ]);
    assert_ne!(refused.0, 0, "{refused:?}");
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn expected_head_pre_merge_refusal_does_not_record_request() {
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(
        &f.repo,
        &["push", "-q", "origin", "HEAD:refs/heads/feature"],
    );
    fs::write(f.iso.home.path().join("gh.pr"), "").unwrap();
    let script = fs::read_to_string(&f.gh).unwrap().replace(
        "\"pr list\")",
        &format!(
            r#""pr list")
    count=0
    if [ -f "$HOME/list-count" ]; then IFS= read -r count < "$HOME/list-count"; fi
    count=$((count + 1))
    printf '%s\n' "$count" > "$HOME/list-count"
    if [ "$count" -ge 6 ]; then git --git-dir='{}' update-ref refs/heads/feature {}; fi"#,
            f.bare.display(),
            f.base
        ),
    );
    fs::write(&f.gh, script).unwrap();
    let refused = f.land(&[
        "--pr",
        "--head-branch",
        "feature",
        "--expected-head",
        &f.head,
        "--merge",
    ]);
    assert_ne!(refused.0, 0, "{refused:?}");
    assert!(
        refused
            .2
            .contains("no open pull request at --expected-head"),
        "{refused:?}"
    );
    assert_ne!(
        f.receipt(&f.head).get("merge").get("state").text(),
        Some("requested")
    );
    assert!(
        !fs::read_to_string(&f.log)
            .unwrap_or_default()
            .contains("pr merge")
    );
}

#[test]
fn pr_nothing_to_land_replays_without_pr_effects() {
    let f = TargetMoveFixture::new(1, false);
    f.iso.git(&f.repo, &["reset", "--hard", &f.base]);
    let args = ["--pr", "--head-branch", "feature"];
    let first = f.land(&args);
    assert_eq!(first.0, 0, "{first:?}");
    let gates = fs::read(f.iso.home.path().join("land-gates")).unwrap();
    let before = fs::read_to_string(&f.log).unwrap_or_default();
    let second = f.land(&args);
    assert_eq!(second.0, 0, "{second:?}");
    assert_eq!(
        fs::read(f.iso.home.path().join("land-gates")).unwrap(),
        gates
    );
    let after = fs::read_to_string(&f.log).unwrap_or_default();
    for command in ["pr create", "pr merge"] {
        assert_eq!(before.matches(command).count(), 0);
        assert_eq!(after.matches(command).count(), 0);
    }
}

#[test]
fn pr_replacement_cannot_inherit_requested_merge() {
    let f = TargetMoveFixture::new(1, false);
    let script = fs::read_to_string(&f.gh)
        .unwrap()
        .replace("\"pr merge\")", "\"pr merge\")\n    exit 1");
    fs::write(&f.gh, script).unwrap();
    let first = f.land(&["--pr", "--head-branch", "feature", "--merge"]);
    assert_ne!(first.0, 0, "{first:?}");
    let original = f.receipt(&f.head);
    assert_eq!(original.get("merge").get("state").text(), Some("requested"));
    let gates = fs::read(f.iso.home.path().join("land-gates")).unwrap();
    let before = fs::read_to_string(&f.log).unwrap();
    let script = fs::read_to_string(&f.gh)
        .unwrap()
        .replace("number\":7", "number\":8")
        .replace("pull/7", "pull/8");
    fs::write(&f.gh, script).unwrap();
    let retry = f.land(&[
        "--pr",
        "--merge",
        "--head-branch",
        "feature",
        "--expected-head",
        &f.head,
    ]);
    assert_ne!(retry.0, 0, "{retry:?}");
    assert_eq!(f.receipt(&f.head), original);
    assert_eq!(
        fs::read(f.iso.home.path().join("land-gates")).unwrap(),
        gates
    );
    let after = fs::read_to_string(&f.log).unwrap();
    for command in ["pr create", "pr merge"] {
        assert_eq!(
            after.matches(command).count(),
            before.matches(command).count(),
            "{after}"
        );
    }
}

#[test]
fn pr_busy_retry_preserves_requested_merge_and_resumes_exact_head() {
    let f = TargetMoveFixture::new(1, false);
    let script = fs::read_to_string(&f.gh).unwrap().replace(
        "\"pr merge\")",
        "\"pr merge\")\n    if [ -f \"$HOME/merge-unknown\" ]; then exit 1; fi",
    );
    fs::write(&f.gh, script).unwrap();
    let unknown = f.iso.home.path().join("merge-unknown");
    fs::write(&unknown, "").unwrap();
    let first = f.land(&["--pr", "--head-branch", "feature", "--merge"]);
    assert_ne!(first.0, 0, "{first:?}");
    let original_row = f.receipt(&f.head);
    let original = original_row.get("merge").clone();
    let push = original_row.get("push").clone();
    assert_eq!(original.get("state").text(), Some("requested"));
    let gates = fs::read(f.iso.home.path().join("land-gates")).unwrap();
    let before = fs::read_to_string(&f.log).unwrap();
    let marker = f.iso.home.path().join("busy-marker");
    let args = [
        "--gate",
        r#"git rev-parse HEAD refs/remotes/origin/main >> "$HOME/land-gates""#,
        "--no-update",
        "--ci-wait",
        "2",
        "--pr",
        "--merge",
        "--head-branch",
        "feature",
        "--expected-head",
        &f.head,
    ];
    let env = [
        ("OMS_GH_BIN", f.gh.to_str().unwrap()),
        ("OMS_CT_WAIT_BUSY", marker.to_str().unwrap()),
    ];
    let busy = f.iso.run_with_services("land", &f.repo, &args, &env);
    assert_eq!(busy.0, 75, "{busy:?}");
    let row = f.receipt(&f.head);
    assert_eq!(row.get("merge"), &original);
    assert_eq!(row.get("push"), &push);
    assert_eq!(row.get("ci").get("conclusion").text(), Some("success"));
    assert_eq!(row.get("state").text(), Some("awaiting-merge"));
    assert_eq!(row.get("update").get("reason").text(), Some("sibling-busy"));
    let after = fs::read_to_string(&f.log).unwrap();
    assert_eq!(
        before.matches("pr merge").count(),
        after.matches("pr merge").count()
    );
    assert_eq!(
        before.matches("pr create").count(),
        after.matches("pr create").count()
    );
    fs::remove_file(unknown).unwrap();
    let resumed = f.iso.run_with_services(
        "land",
        &f.repo,
        &args,
        &[("OMS_GH_BIN", f.gh.to_str().unwrap())],
    );
    assert_eq!(resumed.0, 0, "{resumed:?}");
    assert_eq!(f.receipt(&f.head).get("push"), &push);
    let calls = fs::read_to_string(&f.log).unwrap();
    assert_eq!(
        calls.matches("pr create").count(),
        before.matches("pr create").count()
    );
    assert_eq!(
        calls.matches("pr merge").count(),
        before.matches("pr merge").count() + 1
    );
    assert_eq!(
        fs::read(f.iso.home.path().join("land-gates")).unwrap(),
        gates
    );
}
