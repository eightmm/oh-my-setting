//! A private HOME with fake provider CLIs, and clients for the real binary.
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Output, Stdio},
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc::{Receiver, channel},
    },
    time::{Duration, Instant},
};

pub struct Rig {
    pub home: PathBuf,
    pub repo: PathBuf,
    pub env: Vec<(String, String)>,
    /// Held while the rig lives: a sweep leaves alone a rig whose lock it cannot take.
    _lock: fs::File,
}

/// Where the Pi worker extension is installed in the private HOME.
pub const WORKER: &str = ".local/share/oms/pi/src/worker.ts";

/// Whether this host's bwrap can make a boundary, which Pi's write runs need. Where
/// `OMS_REQUIRE_BWRAP` is set it must; elsewhere a test without it skips that part.
pub fn boundary() -> bool {
    let works = Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "true"])
        .status()
        .is_ok_and(|s| s.success());
    assert!(
        works || std::env::var_os("OMS_REQUIRE_BWRAP").is_none(),
        "bwrap is required"
    );
    works
}

impl Rig {
    pub fn new() -> Self {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        static SWEPT: std::sync::Once = std::sync::Once::new();
        // A hook and `git rebase --exec` set it, and then every `git` here is about the real one.
        let real = std::env::var_os("GIT_DIR");
        assert!(real.is_none(), "GIT_DIR is set: unset it to run the tests");
        SWEPT.call_once(sweep_stale);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let (pid, ns) = (std::process::id(), namespace());
        let home = std::env::temp_dir().join(format!("{PREFIX}{pid}-{ns}-{serial}"));
        let _ = fs::remove_dir_all(&home);
        let repo = home.join("repo");
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        // Locked before it has its name: a sweep never sees it free.
        let lock = fs::File::create(home.join("lock.new")).unwrap();
        lock.lock().unwrap();
        fs::rename(home.join("lock.new"), home.join(LOCK)).unwrap();
        let home = fs::canonicalize(home).unwrap();
        let repo = fs::canonicalize(repo).unwrap();
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/provider.sh");
        let fake = fs::canonicalize(fake).unwrap();
        for name in ["codex", "claude", "agy", "kiro-cli", "pi"] {
            symlink(&fake, home.join("bin").join(name)).unwrap();
        }
        // `doctor` asks this one's daemon: no test may find the real one.
        symlink("/usr/bin/false", home.join("bin/tailscale")).unwrap();
        // Nor the user's own GitHub login.
        symlink("/usr/bin/false", home.join("bin/gh")).unwrap();
        // Nor arm a real timer.
        let systemd = fake.with_file_name("systemd.sh");
        for name in ["systemd-run", "systemctl"] {
            symlink(&systemd, home.join("bin").join(name)).unwrap();
        }
        fs::write(home.join("oms"), env!("CARGO_BIN_EXE_oms")).unwrap();
        fs::write(repo.join("a.txt"), "hello\n").unwrap();
        let rig = Self {
            home,
            repo,
            env: Vec::new(),
            _lock: lock,
        };
        rig.git(&["init", "-q"]);
        rig.git(&["add", "."]);
        rig.git(&["commit", "-qm", "i"]);
        // Pi runs only with the extension that keeps its tools in their place.
        rig.put(WORKER, "");
        rig
    }

    pub fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            // Later commits and recreated repositories need an identity too.
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    /// Makes bwrap fail to start, as where user namespaces are refused.
    pub fn break_bwrap(&self) {
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/bwrap.sh");
        symlink(fs::canonicalize(fake).unwrap(), self.home.join("bin/bwrap")).unwrap();
    }

    /// Replaces a file in the private HOME, such as a probe answer.
    pub fn put(&self, name: &str, text: &str) {
        let path = self.home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    /// Puts a program in the private HOME. Another process writes it: while a file is
    /// open for writing, here or in a child forked by a test running beside this one,
    /// every start of it fails with "Text file busy". It replaces the file rather than
    /// writing into one that may be running.
    pub fn program(&self, name: &str, text: &str) -> PathBuf {
        let path = self.home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let script = r#"cat >"$1.new" && chmod 755 "$1.new" && mv -f "$1.new" "$1""#;
        let mut sh = Command::new("sh")
            .args(["-c", script, "sh"])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        sh.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
        assert!(sh.wait().unwrap().success(), "{name}");
        path
    }
    /// The same for a copy of the real binary.
    pub fn copy_of_oms(&self, name: &str) -> PathBuf {
        let path = self.home.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let cp = Command::new("cp")
            .arg(env!("CARGO_BIN_EXE_oms"))
            .arg(&path)
            .status();
        assert!(cp.unwrap().success());
        path
    }
    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.home.join(name)).unwrap_or_default()
    }
    pub fn config(&self, text: &str) {
        self.put(".config/oms/config.toml", text);
    }
    /// What the store holds of the schedules.
    pub fn schedules(&self) -> Vec<Value> {
        let book = self.read(".local/state/oms/schedules/book.json");
        let book: Value = serde_json::from_str(&book).unwrap_or(json!({"schedules": []}));
        book["schedules"].as_array().cloned().unwrap_or_default()
    }
    /// Makes every schedule with a time due `ago` seconds ago, as the clock would,
    /// under the lock the core takes.
    pub fn due(&self, ago: i64) {
        let dir = self.home.join(".local/state/oms/schedules");
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("lock"))
            .unwrap();
        lock.lock().unwrap();
        let path = dir.join("book.json");
        let mut book: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        for s in book["schedules"].as_array_mut().unwrap() {
            if !s["next_due"].is_null() {
                s["next_due"] = json!(now - ago);
            }
        }
        fs::write(&path, book.to_string()).unwrap();
    }
    pub fn uninstall(&self, name: &str) {
        fs::remove_file(self.home.join("bin").join(name)).unwrap();
    }
    /// Whether nothing runs in it any more, nor on its other machines.
    pub fn quiet(&self) -> bool {
        leftovers(|at| at.starts_with(&self.home)).is_empty()
    }
    /// Model calls so far, without probes.
    pub fn model_calls(&self) -> Vec<String> {
        let calls = self.read("calls");
        let runs = [
            "codex exec",
            "claude -p",
            "agy --input-format",
            "kiro-cli chat --v3",
            "pi --mode rpc --no-approve --no-session",
        ];
        calls
            .lines()
            .filter(|l| runs.iter().any(|r| l.starts_with(r)))
            .map(Into::into)
            .collect()
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_oms"));
        cmd.env_clear()
            .env("HOME", &self.home)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.home.join("bin").display()),
            )
            // Never the sessions of whoever runs this.
            .env("TMUX_TMPDIR", &self.home)
            .envs(self.env.iter().cloned())
            .current_dir(&self.repo);
        cmd
    }
    /// Makes the kept reading of a provider `secs` older, as if read that much earlier.
    pub fn age(&self, provider: &str, secs: i64) {
        let dir = self.home.join(".local/state/oms/cache");
        for file in fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            let Ok(mut kept) = serde_json::from_slice::<Value>(&fs::read(&file).unwrap()) else {
                continue;
            };
            if !name.starts_with("provider-") || kept["value"]["id"] != provider {
                continue;
            }
            let older = |v: &Value| json!(v.as_i64().unwrap() - secs);
            kept["observed_at"] = older(&kept["observed_at"]);
            if !kept["value"]["quota"].is_null() {
                let quota = &mut kept["value"]["quota"];
                quota["observed_at"] = older(&quota["observed_at"]);
            }
            fs::write(&file, kept.to_string()).unwrap();
        }
    }
    pub fn cli(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
    pub fn json(&self, args: &[&str]) -> Value {
        let out = self.cli(&[&["--json"], args].concat());
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {out:?}"))
    }

    pub fn serve(&self) -> Client {
        let mut client = self.serve_raw();
        client
            .call(
                "initialize",
                json!({"protocol_version": oms_core::PROTOCOL_VERSION}),
            )
            .unwrap();
        client
    }
    pub fn serve_raw(&self) -> Client {
        let mut child = self
            .command()
            .arg("serve")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let (tx, rows) = channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                // Anything that is not protocol on stdout is a defect.
                let row = serde_json::from_str(&line).unwrap_or_else(|_| panic!("stdout: {line}"));
                if tx.send(row).is_err() {
                    return;
                }
            }
        });
        Client {
            stdin: child.stdin.take(),
            child,
            rows,
            notices: Vec::new(),
            replies: Vec::new(),
            next: 1,
            cwd: self.repo.display().to_string(),
        }
    }
}

impl Drop for Rig {
    /// Also after a failed test: a kept rig was never looked at, and they piled up.
    fn drop(&mut self) {
        remove(&self.home);
    }
}

const PREFIX: &str = "oms-it-";

/// Ends what still runs in a rig, a worker or a stub that hangs, then removes the rig.
/// What still runs may write into it while it goes.
fn remove(home: &Path) {
    for _ in 0..50 {
        let left = leftovers(|at| at.starts_with(home));
        if left.is_empty() {
            break;
        }
        for pid in left {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    for _ in 0..3 {
        if fs::remove_dir_all(home).is_ok() || !home.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

const LOCK: &str = ".rig.lock";

/// Which PID namespace this process is in: the same PID in another one is another
/// process, and `kill` there finds nothing of ours.
fn namespace() -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata("/proc/self/ns/pid").map_or(0, |m| m.ino())
}

/// A place in a rig whose test process is gone: that was killed, or exited before its
/// rigs were dropped. A rig with its lock is judged by that alone; one without (a rig
/// already removed, where something still runs) by its maker's PID, but only in this
/// namespace.
fn stale(home: &Path) -> bool {
    let tmp = std::env::temp_dir();
    let real = fs::canonicalize(&tmp).unwrap_or_else(|_| tmp.clone());
    // The other machines of a rig are folders in it.
    let at = [&tmp, &real].map(|tmp| Some(tmp.as_path()));
    let Some(home) = home.ancestors().find(|p| at.contains(&p.parent())) else {
        return false;
    };
    let name = home
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let Some(rest) = name.strip_prefix(PREFIX) else {
        return false;
    };
    if let Ok(lock) = fs::File::open(home.join(LOCK)) {
        return lock.try_lock().is_ok();
    }
    let mut parts = rest.split('-');
    let (maker, ns) = (parts.next(), parts.next());
    let here = ns.and_then(|ns| ns.parse::<u64>().ok()) == Some(namespace());
    let maker = maker
        .and_then(|pid| pid.parse().ok())
        .and_then(rustix::process::Pid::from_raw);
    let gone = maker.is_some_and(|pid| {
        pid.as_raw_nonzero().get() != std::process::id() as i32
            && rustix::process::test_kill_process(pid) == Err(rustix::io::Errno::SRCH)
    });
    here && parts.next().is_some() && gone
}

/// Rigs, and what still runs in them, of this user's test processes that are gone.
pub fn sweep_stale() {
    for pid in leftovers(stale) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
    let me = rustix::process::getuid().as_raw();
    let all = fs::read_dir(std::env::temp_dir())
        .into_iter()
        .flatten()
        .flatten();
    for entry in all {
        let path = entry.path();
        let named = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(PREFIX));
        let mine = fs::symlink_metadata(&path).is_ok_and(|m| {
            use std::os::unix::fs::MetadataExt;
            m.is_dir() && m.uid() == me
        });
        if named && mine && stale(&path) {
            remove(&path);
        }
    }
}

/// This user's processes whose HOME passes, other than this one. Every command of a
/// rig gets its HOME or, on another machine, a folder in it, and so does whatever that
/// starts.
#[cfg(target_os = "linux")]
pub fn leftovers(home: impl Fn(&Path) -> bool) -> Vec<rustix::process::Pid> {
    let me = std::process::id().to_string();
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    let pids = all.filter_map(|e| e.file_name().into_string().ok());
    let pids = pids.filter(|p| *p != me && p.bytes().all(|b| b.is_ascii_digit()));
    let ours = pids.filter(|pid| {
        let env = fs::read(format!("/proc/{pid}/environ")).unwrap_or_default();
        let at = env
            .split(|b| *b == 0)
            .find_map(|v| v.strip_prefix(b"HOME="));
        at.is_some_and(|at| home(Path::new(&*String::from_utf8_lossy(at))))
    });
    ours.filter_map(|pid| rustix::process::Pid::from_raw(pid.parse().ok()?))
        .collect()
}

#[cfg(not(target_os = "linux"))]
pub fn leftovers(_: impl Fn(&Path) -> bool) -> Vec<rustix::process::Pid> {
    Vec::new()
}

pub struct Client {
    pub child: Child,
    pub stdin: Option<ChildStdin>,
    rows: Receiver<Value>,
    pub notices: Vec<Value>,
    replies: Vec<Value>,
    next: i64,
    cwd: String,
}

impl Client {
    pub fn send_line(&mut self, line: &str) {
        writeln!(self.stdin.as_mut().unwrap(), "{line}").unwrap();
    }
    pub fn send(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next;
        self.next += 1;
        let row = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send_line(&row.to_string());
        id
    }
    fn pump(&mut self, until: Instant) -> bool {
        let left = until.saturating_duration_since(Instant::now());
        match self.rows.recv_timeout(left) {
            Ok(row) if row.get("method").is_some() => self.notices.push(row),
            Ok(row) => self.replies.push(row),
            Err(_) => return false,
        }
        true
    }
    pub fn reply(&mut self, id: Value) -> Value {
        let until = Instant::now() + Duration::from_secs(40);
        loop {
            if let Some(at) = self.replies.iter().position(|r| r["id"] == id) {
                return self.replies.remove(at);
            }
            assert!(
                self.pump(until),
                "no reply to {id}; notices {:?}",
                self.notices
            );
        }
    }
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.send(method, params);
        let mut row = self.reply(id.into());
        match row.get_mut("result") {
            Some(result) => Ok(result.take()),
            None => Err(row["error"].take()),
        }
    }
    /// Starts a run and returns its id.
    pub fn run(&mut self, task: &str, extra: Value) -> String {
        let reply = self.try_run(task, extra).unwrap();
        reply["run"]["id"].as_str().unwrap().into()
    }
    pub fn try_run(&mut self, task: &str, extra: Value) -> Result<Value, Value> {
        let mut params = json!({"action": "ask", "task": task, "cwd": self.cwd});
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        self.call("agent.run", params)
    }
    /// A schedule as Pi stores it after the user's yes: with the preview's digest.
    pub fn approved(&mut self, ask: &Value) -> Value {
        let mut preview = ask.clone();
        preview["dry_run"] = json!(true);
        let shown = self.call("schedule.set", preview).unwrap();
        // The end as it was shown, which a later call would put a moment later.
        let mut yes = ask.clone();
        yes["until"] = shown["schedule"]["until"].clone();
        (yes["approved"], yes["digest"]) = (json!(true), shown["digest"].clone());
        self.call("schedule.set", yes).unwrap()["schedule"].clone()
    }

    pub fn wait(&mut self, id: &str) -> Value {
        self.call("agent.wait", json!({"id": id})).unwrap()["run"].take()
    }
    pub fn finish(&mut self, task: &str, extra: Value) -> Value {
        let id = self.run(task, extra);
        self.wait(&id)
    }
    /// Collects notifications until one matches.
    pub fn until(&mut self, what: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + Duration::from_secs(30);
        let mut seen = 0;
        loop {
            if let Some(hit) = self.notices[seen..].iter().find(|n| what(n)) {
                return hit.clone();
            }
            seen = self.notices.len();
            assert!(self.pump(until), "no such notice in {:?}", self.notices);
        }
    }
    pub fn drain(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while self.pump(until) {}
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let until = Instant::now() + Duration::from_secs(15);
        while Instant::now() < until && matches!(self.child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Takes the right to write from files and directories until it is dropped, also by a
/// test that fails: the rig could not be removed otherwise. It does not stop root.
pub struct ReadOnly(Vec<(PathBuf, fs::Permissions)>);

impl ReadOnly {
    pub fn new(paths: &[&Path]) -> Self {
        let mut held = Self(Vec::new());
        for path in paths {
            let before = fs::metadata(path).unwrap().permissions();
            let mut mode = before.clone();
            mode.set_readonly(true);
            fs::set_permissions(path, mode).unwrap();
            held.0.push((path.to_path_buf(), before));
        }
        held
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        for (path, before) in self.0.drain(..) {
            let _ = fs::set_permissions(path, before);
        }
    }
}

/// Waits for `test`; the deadline only ends a wait that failed, so it leaves room for a
/// busy two-CPU CI runner.
pub fn eventually(what: &str, mut test: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !test() {
        assert!(Instant::now() < until, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// False for a missing process and for a zombie nobody reaped yet.
pub fn alive(pid: &str) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    !stat.trim().is_empty() && !stat.starts_with('Z')
}

#[test]
fn a_failed_test_leaves_no_rig_and_nothing_running_in_it() {
    let (tell, told) = channel();
    let failed = std::thread::spawn(move || {
        let rig = Rig::new();
        let hung = [rig.home.clone(), rig.home.join("far")].map(|home| {
            let mut sleep = Command::new("sleep");
            sleep.arg("300").env_clear().env("HOME", home);
            sleep.spawn().unwrap()
        });
        tell.send((rig.home.clone(), hung)).unwrap();
        panic!("a test that fails");
    });
    assert!(failed.join().is_err());
    let (home, hung) = told.recv().unwrap();
    assert!(!home.exists(), "{}", home.display());
    for mut hung in hung {
        #[cfg(target_os = "linux")]
        assert!(hung.try_wait().unwrap().is_some(), "still running");
        let _ = hung.kill();
        let _ = hung.wait();
    }
}

#[test]
fn a_sweep_removes_only_rigs_nobody_holds() {
    let mut gone = Command::new("true").spawn().unwrap();
    gone.wait().unwrap();
    let tmp = std::env::temp_dir();
    let ns = namespace();
    let dir = |name: String| {
        let dir = tmp.join(format!("{PREFIX}{name}"));
        fs::create_dir_all(dir.join("repo")).unwrap();
        dir
    };
    // Its maker is gone, or so it looks from here: as from another PID namespace.
    let held = dir(format!("{}-{ns}-0", gone.id()));
    let lock = fs::File::create(held.join(LOCK)).unwrap();
    lock.lock().unwrap();
    let free = dir(format!("{}-{ns}-1", gone.id()));
    fs::File::create(free.join(LOCK)).unwrap();
    // Without a lock: of another namespace, or of this one.
    let elsewhere = dir(format!("{}-{}-2", gone.id(), ns + 1));
    let here = dir(format!("{}-{ns}-3", gone.id()));
    // What still runs on the other machine of a rig that is held, and of one that is gone.
    let past = tmp.join(format!("{PREFIX}{}-{ns}-4", gone.id()));
    let mut runs = [&held, &past].map(|rig| {
        let mut sleep = Command::new("sleep");
        sleep.arg("300").env_clear().env("HOME", rig.join("far"));
        sleep.spawn().unwrap()
    });
    // Another sweep at the same moment may have the lock, and is still removing the rig.
    eventually("those that nobody holds go", || {
        sweep_stale();
        !free.exists() && !here.exists()
    });
    assert!(held.exists() && elsewhere.exists());
    #[cfg(target_os = "linux")]
    {
        assert!(runs[0].try_wait().unwrap().is_none(), "of a rig in use");
        assert!(!runs[1].wait().unwrap().success());
    }
    for run in &mut runs {
        let _ = run.kill();
        let _ = run.wait();
    }
    // A concurrent spawn can retain the same open file description between
    // fork and exec. Model that window without depending on thread timing.
    let inherited = lock.try_clone().unwrap();
    drop(lock);
    sweep_stale();
    assert!(held.exists() && elsewhere.exists());
    inherited.unlock().unwrap();
    sweep_stale();
    assert!(!held.exists());
    drop(inherited);
    fs::remove_dir_all(&elsewhere).unwrap();
}
