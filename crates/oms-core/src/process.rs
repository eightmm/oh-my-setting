//! Supervision of one child process group: bounded output, timeout,
//! cancellation, and cleanup of whatever the leader leaves behind.
use crate::types::{Failure, FailureKind, ProcessId, Result};
use rustix::process::{Pid, Signal, WaitIdOptions, getpgid, kill_process_group, waitid};
use std::{ffi::OsString, os::fd::OwnedFd, path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{ChildStdout, Command},
    signal::unix::{SignalKind, signal},
    sync::{mpsc, watch},
    time::{Instant, sleep, timeout},
};

/// A longer line is dropped and counted; no provider event needs this much.
const MAX_LINE: usize = 4 * 1024 * 1024;
const STDERR_TAIL: usize = 16 * 1024;
const GRACE: Duration = Duration::from_secs(3);
/// More for what outlives the leader: an inner core gives its own workers `GRACE`.
const REST: Duration = Duration::from_secs(2);

/// Names the run in a worker's environment. Agent CLIs start their tools in new
/// sessions, which a signal to the process group does not reach.
pub const RUN_ENV: &str = "OMS_RUN";
/// The same for a helper of a command that has the mark: it ends with the run, but
/// its own end does not end the run.
pub const PART_ENV: &str = "OMS_PART_OF";

/// What this process got, as far as it is text.
pub fn own_env() -> Vec<(String, String)> {
    let text = |(name, value): (OsString, OsString)| {
        Some((name.into_string().ok()?, value.into_string().ok()?))
    };
    std::env::vars_os().filter_map(text).collect()
}

/// `PATH` without its empty and relative entries, which name folders by where a
/// program starts: a program in a worker's copy would run outside its boundary.
/// Other variables are left as they are.
pub fn absolute_path((name, value): (String, String)) -> (String, String) {
    if name != "PATH" {
        return (name, value);
    }
    let dirs = value.split(':').filter(|dir| dir.starts_with('/'));
    (name, dirs.collect::<Vec<_>>().join(":"))
}

/// The same for a program that only helps. The run's mark itself would end the
/// command that asks together with this one.
pub fn helper_env(also: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut env = own_env();
    for (name, _) in &mut env {
        if name == RUN_ENV {
            *name = PART_ENV.into();
        }
    }
    env.extend(also.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    env
}

pub struct Spec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// The whole environment.
    pub env: Vec<(String, String)>,
    /// No input, and one pipe for both outputs, which keeps their order.
    pub merged: bool,
    pub cwd: PathBuf,
    pub stdin: Vec<u8>,
    /// Keep stdin open until the run ends, for servers that exit on EOF.
    pub hold_stdin: bool,
    pub timeout: Duration,
}

impl Spec {
    /// A program that only helps: `helper_env`, no input, and no project's directory.
    pub fn helper(
        program: impl Into<PathBuf>,
        args: impl IntoIterator<Item = impl Into<OsString>>,
        timeout: Duration,
    ) -> Self {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            env: helper_env(&[]),
            merged: false,
            cwd: "/".into(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Exited(i32),
    TimedOut,
    Cancelled,
    /// The line handler asked to stop.
    Stopped,
}

#[derive(Debug)]
pub struct Exit {
    pub end: End,
    pub stderr: String,
    pub dropped_lines: usize,
}

/// Runs to completion. `started` sees the child's identity once; `line` sees
/// each stdout line and returns false to stop the run.
pub async fn run(
    spec: Spec,
    cancel: watch::Receiver<bool>,
    started: impl FnOnce(ProcessId),
    line: impl FnMut(&str) -> bool,
) -> Result<Exit> {
    run_fed(spec, None, cancel, started, line).await
}

/// As [`run`], with more input on the way: stdin stays open until the sender
/// of `more` is dropped.
pub async fn run_fed(
    spec: Spec,
    more: Option<mpsc::Receiver<Vec<u8>>>,
    cancel: watch::Receiver<bool>,
    started: impl FnOnce(ProcessId),
    mut line: impl FnMut(&str) -> bool,
) -> Result<Exit> {
    let mut lines = Lines::default();
    let push = |bytes: &[u8]| lines.push(bytes, &mut line);
    let mut exit = stream(spec, more, cancel, started, push).await?;
    lines.finish(&mut line);
    exit.dropped_lines = lines.dropped;
    Ok(exit)
}

/// The same for output that is not made of lines: `sink` sees the bytes as they
/// come.
pub async fn stream(
    spec: Spec,
    more: Option<mpsc::Receiver<Vec<u8>>>,
    mut cancel: watch::Receiver<bool>,
    started: impl FnOnce(ProcessId),
    mut sink: impl FnMut(&[u8]) -> bool,
) -> Result<Exit> {
    let mut exits = signal(SignalKind::child())?;
    let marker = spec.env.iter().find(|(name, _)| name == RUN_ENV).cloned();
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .env_clear()
        .envs(spec.env.into_iter().map(absolute_path))
        .current_dir(&spec.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let mut merged = None;
    if spec.merged {
        let (reader, writer) = std::io::pipe()?;
        command
            .stdin(Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer);
        merged = Some(ChildStdout::from_std(OwnedFd::from(reader).into())?);
    }
    let mut child = command.spawn().map_err(|e| {
        let kind = match e.kind() {
            std::io::ErrorKind::NotFound => FailureKind::NotInstalled,
            std::io::ErrorKind::PermissionDenied => FailureKind::PermissionDenied,
            _ => FailureKind::ProviderCrashed,
        };
        Failure::new(kind, format!("{}: {e}", spec.program.display()))
    })?;
    // With it go our own ends of the pipe, which would keep it open.
    drop(command);
    let pid = child
        .id()
        .and_then(|id| Pid::from_raw(id as i32))
        .ok_or_else(|| Failure::new(FailureKind::ProviderCrashed, "child has no PID"))?;
    // The group dies with this future even if the caller drops it midway.
    let group = Group(pid);
    started(identify(pid.as_raw_nonzero().get()).unwrap_or(ProcessId {
        pid: pid.as_raw_nonzero().get(),
        started: String::new(),
    }));

    let stdin = child.stdin.take();
    let (input, hold) = (spec.stdin, spec.hold_stdin);
    let feed = tokio::spawn(async move {
        let Some(mut stdin) = stdin else { return };
        // A worker may exit without reading; its exit status tells the story.
        let _ = stdin.write_all(&input).await;
        let _ = stdin.flush().await;
        if let Some(mut more) = more {
            while let Some(input) = more.recv().await {
                let _ = stdin.write_all(&input).await;
                let _ = stdin.flush().await;
            }
        }
        if hold {
            std::future::pending::<()>().await;
        }
    });
    let stderr = child.stderr.take();
    let errors = tokio::spawn(async move {
        match stderr {
            Some(mut stderr) => read_tail(&mut stderr).await,
            None => String::new(),
        }
    });

    let mut stdout = merged.or(child.stdout.take()).expect("piped");
    let mut chunk = vec![0u8; 32 * 1024];
    let mut open = true;
    let deadline = sleep(spec.timeout);
    tokio::pin!(deadline);
    let end = loop {
        if exited(pid)? {
            break None;
        }
        tokio::select! {
            read = stdout.read(&mut chunk), if open => match read {
                Ok(0) | Err(_) => open = false,
                Ok(n) => if !sink(&chunk[..n]) {
                    break Some(End::Stopped);
                },
            },
            _ = exits.recv() => {}
            _ = &mut deadline => break Some(End::TimedOut),
            changed = cancel.wait_for(|c| *c) => {
                // A dropped sender means the owner is gone.
                let _ = changed;
                break Some(End::Cancelled);
            }
        }
        // A flood of output must not hold up everything else.
        tokio::task::yield_now().await;
    };
    if end.is_some() {
        group.signal(Signal::TERM);
        let mut until = Instant::now() + GRACE;
        let mut asked = false;
        while Instant::now() < until {
            if exited(pid)? {
                let Some((_, run)) = &marker else { break };
                // The group has had its signal; to Pi a second one means now.
                let others = |p| getpgid(Some(p)) != Ok(pid);
                let ask = |p| (!asked && others(p)).then_some(Signal::TERM);
                if !marked(run, ask) {
                    break;
                }
                if !asked {
                    (asked, until) = (true, until + REST);
                }
            }
            // Read on: a child that says much while it cleans up must not block on the pipe.
            let pause = Duration::from_millis(25);
            if timeout(pause, drain(&mut stdout, &mut chunk, &mut open, &mut sink))
                .await
                .is_ok()
            {
                sleep(pause).await;
            }
        }
    }
    // The leader is still unreaped here, so its PID and group cannot have been
    // reused: only our own descendants can receive this signal.
    group.signal(Signal::KILL);
    let status = child.wait().await?;
    std::mem::forget(group);
    if let Some((_, run)) = &marker {
        sweep(run);
    }
    feed.abort();
    // Where `sweep` does nothing, a descendant could hold the pipe open forever.
    let rest = drain(&mut stdout, &mut chunk, &mut open, &mut sink);
    let _ = timeout(Duration::from_secs(1), rest).await;
    let stderr = match timeout(Duration::from_secs(1), errors).await {
        Ok(Ok(text)) => text,
        _ => String::new(),
    };
    let code = || {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
    };
    Ok(Exit {
        end: end.unwrap_or_else(|| End::Exited(code())),
        stderr,
        dropped_lines: 0,
    })
}

/// Hands over what is still written until the pipe closes.
async fn drain(
    pipe: &mut (impl AsyncRead + Unpin),
    chunk: &mut [u8],
    open: &mut bool,
    sink: &mut impl FnMut(&[u8]) -> bool,
) {
    while *open {
        match pipe.read(chunk).await {
            Ok(0) | Err(_) => *open = false,
            Ok(n) => {
                sink(&chunk[..n]);
            }
        }
    }
}

/// Runs a short helper command and returns exit code, stdout and stderr.
pub async fn capture(spec: Spec) -> Result<(i32, String, String)> {
    let (_keep, cancel) = watch::channel(false);
    let mut out = String::new();
    let mut helper = None;
    let exit = run(
        spec,
        cancel,
        |id| helper = Some(Helper::new(&id)),
        |line| {
            out.push_str(line);
            out.push('\n');
            out.len() < 32 * 1024 * 1024
        },
    )
    .await?;
    drop(helper);
    match exit.end {
        // A caller would take what is left for all of it.
        End::Exited(_) if exit.dropped_lines > 0 => Err(Failure::new(
            FailureKind::MalformedOutput,
            "helper output has a line over 4 MiB",
        )),
        End::Exited(code) => Ok((code, out, exit.stderr)),
        End::TimedOut => Err(Failure::new(
            FailureKind::Timeout,
            "helper command timed out",
        )),
        _ => Err(Failure::new(
            FailureKind::MalformedOutput,
            "helper output too large",
        )),
    }
}

/// The same for output of any size, which `sink` sees as it comes: exit code and stderr.
pub async fn pour(spec: Spec, mut sink: impl FnMut(&[u8])) -> Result<(i32, String)> {
    let (_keep, cancel) = watch::channel(false);
    let mut helper = None;
    let started = |id: ProcessId| helper = Some(Helper::new(&id));
    let all = |bytes: &[u8]| {
        sink(bytes);
        true
    };
    let exit = stream(spec, None, cancel, started, all).await?;
    drop(helper);
    match exit.end {
        End::Exited(code) => Ok((code, exit.stderr)),
        _ => Err(Failure::new(
            FailureKind::Timeout,
            "helper command timed out",
        )),
    }
}

/// Process groups of the probes and short helpers that run now. Each has a group of
/// its own, which a signal to this process does not reach, so a stop signal ends them
/// here first. Runs and jobs are not listed: they end their own way, or outlive us.
static HELPERS: std::sync::Mutex<Vec<ProcessId>> = std::sync::Mutex::new(Vec::new());

/// Lists a helper's group while it lives.
pub struct Helper(ProcessId);

impl Helper {
    pub fn new(id: &ProcessId) -> Self {
        HELPERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(id.clone());
        Self(id.clone())
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let mut all = HELPERS.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|id| *id != self.0);
    }
}

/// Kills the groups of the helpers that still run, before this process ends on a
/// signal. A leader that is gone was reaped after its group was killed, and its
/// number may be someone else's by now.
pub fn end_helpers() {
    let all = HELPERS.lock().unwrap_or_else(|e| e.into_inner());
    let ours = all
        .iter()
        .filter(|id| id.started.is_empty() || is_alive(id));
    for pid in ours.filter_map(|id| Pid::from_raw(id.pid)) {
        let _ = kill_process_group(pid, Signal::KILL);
    }
}

struct Group(Pid);

impl Group {
    fn signal(&self, signal: Signal) {
        let _ = kill_process_group(self.0, signal);
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(Signal::KILL);
    }
}

/// True once the leader has exited, without reaping it.
fn exited(pid: Pid) -> Result<bool> {
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    match waitid(rustix::process::WaitId::Pid(pid), options) {
        Ok(status) => Ok(status.is_some()),
        Err(rustix::io::Errno::INTR) => Ok(false),
        Err(e) => Err(std::io::Error::from(e).into()),
    }
}

/// Splits a byte stream into lines without ever holding more than one limit.
#[derive(Default)]
pub struct Lines {
    partial: Vec<u8>,
    skipping: bool,
    pub dropped: usize,
}

impl Lines {
    pub fn push(&mut self, mut bytes: &[u8], line: &mut impl FnMut(&str) -> bool) -> bool {
        while !bytes.is_empty() {
            if !self.one(&mut bytes, line) {
                return false;
            }
        }
        true
    }
    /// Leave later frames in the reader when dispatch can block.
    pub(crate) fn one(&mut self, bytes: &mut &[u8], line: &mut impl FnMut(&str) -> bool) -> bool {
        let Some(at) = bytes.iter().position(|b| *b == b'\n') else {
            self.extend(bytes);
            *bytes = &[];
            return true;
        };
        let (head, rest) = bytes.split_at(at);
        *bytes = &rest[1..];
        if self.partial.is_empty() && !self.skipping && head.len() <= MAX_LINE {
            return line(String::from_utf8_lossy(head).trim_end_matches('\r'));
        }
        self.extend(head);
        self.emit(line)
    }
    fn extend(&mut self, bytes: &[u8]) {
        if self.skipping {
            return;
        }
        if self.partial.len() + bytes.len() > MAX_LINE {
            self.partial = Vec::new();
            self.skipping = true;
            self.dropped += 1;
        } else {
            self.partial.extend_from_slice(bytes);
        }
    }
    fn emit(&mut self, line: &mut impl FnMut(&str) -> bool) -> bool {
        let go =
            self.skipping || line(String::from_utf8_lossy(&self.partial).trim_end_matches('\r'));
        self.partial.clear();
        self.skipping = false;
        go
    }
    fn finish(&mut self, line: &mut impl FnMut(&str) -> bool) {
        if !self.partial.is_empty() {
            self.emit(line);
        }
    }
}

async fn read_tail(reader: &mut (impl AsyncRead + Unpin)) -> String {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 8192];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        kept.extend_from_slice(&chunk[..n]);
        if kept.len() > 2 * STDERR_TAIL {
            kept.drain(..kept.len() - STDERR_TAIL);
        }
    }
    let text = String::from_utf8_lossy(&kept);
    crate::scrub::tail(&text, STDERR_TAIL).to_string()
}

/// Start time from the kernel, or None when the process is gone.
pub fn identify(pid: i32) -> Option<ProcessId> {
    #[cfg(target_os = "linux")]
    let started = {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // Field 22; the command name before it may contain spaces and ')'.
        let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
        if matches!(fields.next()?, "Z" | "X") {
            return None;
        }
        fields.nth(18)?.to_string()
    };
    #[cfg(not(target_os = "linux"))]
    let started = {
        let out = std::process::Command::new("ps")
            .args(["-o", "lstart=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!text.is_empty()).then_some(text)?
    };
    Some(ProcessId { pid, started })
}

pub fn is_alive(id: &ProcessId) -> bool {
    !id.started.is_empty() && identify(id.pid).as_ref() == Some(id)
}

/// Stops a worker this process does not supervise. Only an exact identity match
/// counts; a reused PID is left alone. The owner may have died before it could
/// record an identity, so the marker is looked for in any case.
pub fn stop_orphan(id: Option<&ProcessId>, run: &str) {
    let leader = id.filter(|id| is_alive(id));
    if let Some(pid) = leader.and_then(|id| Pid::from_raw(id.pid)) {
        let _ = kill_process_group(pid, Signal::KILL);
    }
    sweep(run);
}

/// Stops workers whose owner is another live process: each group is asked first, and all
/// have `GRACE` to clean up. The rest is the owner's, which sees its worker end: it sweeps
/// by the run's marker, which its own Git carries too while it collects the changes.
pub fn stop_others(workers: &[ProcessId]) {
    let signal = |signal| {
        let alive = workers.iter().filter(|id| is_alive(id));
        for pid in alive.filter_map(|id| Pid::from_raw(id.pid)) {
            let _ = kill_process_group(pid, signal);
        }
    };
    signal(Signal::TERM);
    let until = Instant::now() + GRACE;
    while workers.iter().any(is_alive) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(25));
    }
    signal(Signal::KILL);
}

/// Kills every process that carries the run's marker, until none is left.
fn sweep(run: &str) {
    for _ in 0..50 {
        if !marked(run, |_| Some(Signal::KILL)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Whether a process carries the run's marker. Each one gets the signal for it.
#[cfg(target_os = "linux")]
fn marked(run: &str, signal: impl Fn(Pid) -> Option<Signal>) -> bool {
    use rustix::process::{PidfdFlags, pidfd_open, pidfd_send_signal};
    let markers = [RUN_ENV, PART_ENV].map(|name| format!("{name}={run}"));
    let mut found = false;
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let name = entry.file_name();
        let pid = name.to_str().and_then(|n| n.parse().ok());
        let Some(pid) = pid.and_then(Pid::from_raw) else {
            continue;
        };
        // Opened before the check, so a reused PID cannot be hit.
        let Ok(handle) = pidfd_open(pid, PidfdFlags::empty()) else {
            continue;
        };
        let env = std::fs::read(entry.path().join("environ")).unwrap_or_default();
        let mine = |var: &[u8]| markers.iter().any(|m| var == m.as_bytes());
        if env.split(|b| *b == 0).any(mine) {
            found |= signal(pid).is_none_or(|signal| pidfd_send_signal(&handle, signal).is_ok());
        }
    }
    found
}

#[cfg(not(target_os = "linux"))]
fn marked(_run: &str, _signal: impl Fn(Pid) -> Option<Signal>) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str, limit: Duration) -> Spec {
        Spec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            merged: false,
            cwd: std::env::temp_dir(),
            stdin: b"input\n".to_vec(),
            hold_stdin: false,
            timeout: limit,
        }
    }
    const LONG: Duration = Duration::from_secs(20);

    async fn go(spec: Spec, cancel: watch::Receiver<bool>) -> (Exit, Vec<String>) {
        let mut seen = Vec::new();
        let exit = run(
            spec,
            cancel,
            |_| {},
            |l| {
                seen.push(l.to_string());
                l != "stop"
            },
        )
        .await
        .unwrap();
        (exit, seen)
    }

    #[tokio::test]
    async fn passes_input_and_reports_exit_code_and_stderr() {
        let (_tx, rx) = watch::channel(false);
        let (exit, seen) = go(sh("cat; printf tail; echo why >&2; exit 7", LONG), rx).await;
        assert_eq!(exit.end, End::Exited(7));
        assert_eq!(seen, ["input", "tail"]);
        assert_eq!(exit.stderr, "why\n");
    }

    #[tokio::test]
    async fn timeout_and_cancel_are_distinct_and_keep_partial_output() {
        let (_tx, rx) = watch::channel(false);
        let (exit, seen) = go(sh("echo part; sleep 30", Duration::from_millis(300)), rx).await;
        assert_eq!((exit.end, seen), (End::TimedOut, vec!["part".to_string()]));

        let (tx, rx) = watch::channel(false);
        tokio::spawn(async move {
            sleep(Duration::from_millis(200)).await;
            tx.send(true).unwrap();
            sleep(LONG).await;
        });
        // The shell ignores TERM, so this also covers the KILL escalation.
        let began = Instant::now();
        let (exit, _) = go(
            sh("trap '' TERM; echo x; while :; do sleep 1; done", LONG),
            rx,
        )
        .await;
        assert_eq!(exit.end, End::Cancelled);
        assert!(began.elapsed() < Duration::from_secs(6));
    }

    #[tokio::test]
    async fn output_of_a_child_that_cleans_up_is_still_read() {
        let (_tx, rx) = watch::channel(false);
        // More than a pipe holds, written once it is asked to end.
        let script =
            "trap 'yes | head -n 200000; echo cleaned; exit 0' TERM; while :; do sleep 0.1; done";
        let (exit, seen) = go(sh(script, Duration::from_millis(300)), rx).await;
        assert_eq!(exit.end, End::TimedOut);
        assert_eq!(seen.last().map(String::as_str), Some("cleaned"));
    }

    #[tokio::test]
    async fn descendants_left_by_a_finished_leader_are_killed() {
        let (_tx, rx) = watch::channel(false);
        let (exit, seen) = go(sh("sleep 300 & echo $!", LONG), rx).await;
        assert_eq!(exit.end, End::Exited(0));
        let pid: i32 = seen[0].parse().unwrap();
        for _ in 0..100 {
            if identify(pid).is_none() {
                return;
            }
            sleep(Duration::from_millis(20)).await;
        }
        panic!("descendant {pid} survived");
    }

    #[tokio::test]
    async fn an_oversized_line_is_dropped_without_growing_memory() {
        let (_tx, rx) = watch::channel(false);
        let script = "head -c 9000000 /dev/zero | tr '\\0' a; echo; echo after";
        let (exit, seen) = go(sh(script, LONG), rx).await;
        assert_eq!((exit.dropped_lines, seen), (1, vec!["after".to_string()]));
    }

    #[tokio::test]
    async fn the_line_handler_can_stop_a_run() {
        let (_tx, rx) = watch::channel(false);
        let (exit, _) = go(sh("echo stop; sleep 30", LONG), rx).await;
        assert_eq!(exit.end, End::Stopped);
    }

    #[test]
    fn a_stale_identity_is_never_signalled() {
        let mut me = identify(std::process::id() as i32).unwrap();
        assert!(is_alive(&me));
        me.started.push('0');
        assert!(!is_alive(&me));
    }
}
