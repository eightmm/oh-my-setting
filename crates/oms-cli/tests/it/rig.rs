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
}

impl Rig {
    pub fn new() -> Self {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("oms-v2-it-{}-{serial}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let repo = home.join("repo");
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::create_dir_all(&repo).unwrap();
        let home = fs::canonicalize(home).unwrap();
        let repo = fs::canonicalize(repo).unwrap();
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/provider.sh");
        let fake = fs::canonicalize(fake).unwrap();
        for name in ["codex", "claude", "agy", "kiro-cli", "pi"] {
            symlink(&fake, home.join("bin").join(name)).unwrap();
        }
        // `doctor` asks this one's daemon: no test may find the real one.
        symlink("/usr/bin/false", home.join("bin/tailscale")).unwrap();
        fs::write(home.join("oms"), env!("CARGO_BIN_EXE_oms-v2")).unwrap();
        fs::write(repo.join("a.txt"), "hello\n").unwrap();
        let rig = Self {
            home,
            repo,
            env: Vec::new(),
        };
        rig.git(&["init", "-q"]);
        rig.git(&["add", "."]);
        let id = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        rig.git(&[&id[..], &["commit", "-qm", "i"]].concat());
        rig
    }

    pub fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(&self.repo)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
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
            .arg(env!("CARGO_BIN_EXE_oms-v2"))
            .arg(&path)
            .status();
        assert!(cp.unwrap().success());
        path
    }
    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.home.join(name)).unwrap_or_default()
    }
    pub fn config(&self, text: &str) {
        self.put(".config/oms-v2/config.toml", text);
    }
    pub fn uninstall(&self, name: &str) {
        fs::remove_file(self.home.join("bin").join(name)).unwrap();
    }
    /// Model calls so far, without probes.
    pub fn model_calls(&self) -> Vec<String> {
        let calls = self.read("calls");
        let runs = [
            "codex exec",
            "claude -p",
            "agy --input-format",
            "kiro-cli chat --v3",
            "pi --mode json",
        ];
        calls
            .lines()
            .filter(|l| runs.iter().any(|r| l.starts_with(r)))
            .map(Into::into)
            .collect()
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_oms-v2"));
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
            .call("initialize", json!({"protocol_version": 2}))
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
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.home);
        }
    }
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

pub fn eventually(what: &str, mut test: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(15);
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
