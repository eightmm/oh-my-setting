//! The `Tools` part of `doctor`: what runs beside OMS. Local probes only, with
//! no model and no network; a missing optional tool is normal, never an error.
use oms_core::{
    PROTOCOL_VERSION, VERSION,
    cluster::span,
    config::{Paths, Tailscale},
    machines,
    process::{self, Spec},
    provider::{Status, find_program},
    routing::{Candidate, Outcome},
    runs::Manager,
    scrub,
    types::{Failure, FailureKind, RunRecord, RunRequest, RunStatus},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The packages `scripts/install.sh --with` installs in Pi; a test keeps both in step.
const PACKAGES: [(&str, &str, &str); 3] = [
    ("Pi lsp", "@ian-pascoe/pi-lsp", "0.15.6"),
    ("Pi mobile", "pi-mobile", "0.4.0"),
    ("Pi charts", "@howaboua/pi-unicode-charts", "0.1.7"),
];
const LANGUAGE_SERVERS: [&str; 4] = [
    "rust-analyzer",
    "clangd",
    "pyright-langserver",
    "typescript-language-server",
];
const READY: &str = "ready";
const NOT_INSTALLED: &str = "not installed";
const NOT_CONFIGURED: &str = "not configured";
const UNSUPPORTED: &str = "unsupported version";
const LOGIN: &str = "login required";
const OUTDATED: &str = "outdated";
const MISMATCH: &str = "mismatch";
const TIMED_OUT: &str = "timed out";
/// How long the default waits for each check. They run at once, so this bounds them all.
pub const QUICK: Duration = Duration::from_millis(700);
/// With `--deep`, which also asks the providers' CLIs and loads Pi's extensions.
pub const DEEP: Duration = Duration::from_secs(20);

pub struct Tool {
    name: String,
    state: &'static str,
    version: Option<String>,
    note: String,
    /// How long the check took.
    ms: Option<u128>,
}

impl Tool {
    fn new(name: impl Into<String>, state: &'static str, note: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            state,
            version: None,
            note: note.into(),
            ms: None,
        }
    }
    fn version(mut self, version: &str) -> Self {
        self.version = Some(version.into());
        self
    }
    fn turn(mut self, state: &'static str, note: impl Into<String>) -> Self {
        (self.state, self.note) = (state, note.into());
        self
    }
    pub fn line(&self) -> String {
        let version = self.version.as_deref().unwrap_or("");
        let line = format!(
            "{:<17} {:<19} {version:<13} {}",
            self.name, self.state, self.note
        );
        line.trim_end().into()
    }
    pub fn json(&self) -> Value {
        json!({"name": self.name, "state": self.state, "version": self.version,
            "note": self.note, "ms": self.ms})
    }
}

/// The checks of `names`, or as many lines that say it took longer than `limit`.
/// A probe that is dropped ends its process group.
pub async fn timed(
    names: &[&str],
    limit: Duration,
    check: impl Future<Output = Vec<Tool>>,
) -> Vec<Tool> {
    let start = Instant::now();
    let Ok(mut all) = tokio::time::timeout(limit, check).await else {
        let more = if limit < DEEP {
            "; `oms doctor --deep` waits longer"
        } else {
            ""
        };
        let note = format!("no answer within {:.1} s{more}", limit.as_secs_f64());
        let late = |name: &&str| Tool {
            ms: Some(limit.as_millis()),
            ..Tool::new(*name, TIMED_OUT, &note)
        };
        return names.iter().map(late).collect();
    };
    let ms = start.elapsed().as_millis();
    all.iter_mut().for_each(|t| t.ms = Some(ms));
    all
}

pub async fn tools(paths: &Paths, network: &Tailscale, deep: bool) -> Vec<Tool> {
    let limit = if deep { DEEP } else { QUICK };
    let agent = agent_dir();
    let listed = settings(&agent);
    let (mut all, oms, tmux, git, ssh, gh, tailscale, slurm, mcp) = tokio::join!(
        timed(&["Pi"], limit, pi(deep)),
        oms(paths, &agent, listed.as_deref(), limit),
        timed(
            &["tmux"],
            limit,
            one(program(
                "tmux",
                "tmux",
                "-V",
                "install it to keep sessions across disconnects"
            ))
        ),
        timed(
            &["git"],
            limit,
            one(program(
                "git",
                "git",
                "--version",
                "install it; workers use git"
            ))
        ),
        timed(&["ssh"], limit, one(program("ssh", "ssh", "-V", ""))),
        timed(&["gh"], limit, one(github())),
        timed(&["tailscale"], limit, one(tailscale(network))),
        timed(
            &["Slurm"],
            limit,
            one(program("Slurm", "squeue", "--version", ""))
        ),
        timed(&["MCP clients"], limit, mcp_clients(limit)),
    );
    all.extend(oms);
    if let Some(listed) = &listed {
        all.extend(packages(paths, &agent, listed));
    }
    all.extend(
        [tmux, git, ssh, gh, tailscale, slurm, mcp]
            .into_iter()
            .flatten(),
    );
    all.push(language_servers());
    all
}

async fn mcp_clients(limit: Duration) -> Vec<Tool> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let Some(clients) = blocking(limit, move || oms_core::provider::mcp_clients(&home)).await
    else {
        return vec![Tool::new(
            "MCP clients",
            TIMED_OUT,
            "MCP configs were not read in time",
        )];
    };
    let connected: Vec<&str> = clients
        .iter()
        .filter(|c| c.configured)
        .map(|c| c.id)
        .collect();
    let missing: Vec<&str> = clients
        .iter()
        .filter(|c| c.installed && !c.configured)
        .map(|c| c.id)
        .collect();
    let tool = match (connected.is_empty(), missing.is_empty()) {
        (false, true) => Tool::new(
            "MCP clients",
            READY,
            format!("{} connected", connected.join(", ")),
        ),
        (false, false) => Tool::new(
            "MCP clients",
            READY,
            format!(
                "connected: {}; not configured: {} (add `oms mcp`, see docs/mcp.md)",
                connected.join(", "),
                missing.join(", ")
            ),
        ),
        (true, false) => Tool::new(
            "MCP clients",
            NOT_CONFIGURED,
            format!("add `oms mcp` to {} (see docs/mcp.md)", missing.join(", ")),
        ),
        (true, true) => Tool::new(
            "MCP clients",
            NOT_CONFIGURED,
            "no claude, codex, or agy CLI found; add `oms mcp` in any MCP client",
        ),
    };
    vec![tool]
}

async fn one(tool: impl Future<Output = Tool>) -> Vec<Tool> {
    vec![tool.await]
}

/// Runs a probe for a few seconds. `None` is a program that is not there; a
/// program that hangs or fails to start answers with exit code -1.
async fn probe(program: &str, args: &[&str], secs: u64) -> Option<(i32, String, String)> {
    run(find_program(None, program)?, args, secs).await
}

async fn run(program: PathBuf, args: &[&str], secs: u64) -> Option<(i32, String, String)> {
    let spec = Spec {
        env: process::own_env(),
        cwd: std::env::temp_dir(),
        ..Spec::helper(program, args, Duration::from_secs(secs))
    };
    let answer = process::capture(spec).await;
    Some(answer.unwrap_or_else(|e| (-1, String::new(), e.to_string())))
}

/// A program by its version; `missing` is the note when it is not there.
async fn program(name: &'static str, program: &str, arg: &str, missing: &str) -> Tool {
    version(name, find_program(None, program), arg, missing).await
}

async fn version(name: &str, program: Option<PathBuf>, arg: &str, missing: &str) -> Tool {
    let answer = match program {
        Some(program) => run(program, &[arg], 5).await,
        None => None,
    };
    match answer {
        None => Tool::new(name, NOT_INSTALLED, missing),
        Some((0, out, err)) => Tool {
            version: version_in(&format!("{out} {err}")),
            ..Tool::new(name, READY, "")
        },
        Some(_) => Tool::new(name, NOT_CONFIGURED, "it is there but does not answer"),
    }
}

/// The first dotted number in a text, such as `9.6` in `OpenSSH_9.6p1`.
fn version_in(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .map(|w| w.trim_matches('.'))
        .find(|w| w.contains('.'))
        .map(Into::into)
}

async fn pi(deep: bool) -> Vec<Tool> {
    let how = "install it: npm install -g @earendil-works/pi-coding-agent";
    let pi = program("Pi", "pi", "--version", how).await;
    if pi.state != READY {
        return vec![pi];
    }
    let version = pi.version.as_deref().unwrap_or("0");
    let mut parts = version.split('.').map(|p| p.parse().unwrap_or(0_u32));
    if (parts.next(), parts.next()) < (Some(1), Some(10)) {
        return vec![pi.turn(UNSUPPORTED, "OMS needs Pi 1.10 or newer")];
    }
    if !deep {
        let note = "not loaded; `oms doctor --deep` loads them";
        return vec![pi, Tool::new("Pi extensions", "not checked", note)];
    }
    // One extension that fails to load stops all of Pi at its start.
    let (code, _, err) = probe("pi", &["--help", "--offline"], 10)
        .await
        .unwrap_or_default();
    let failed = err.lines().find(|l| l.contains("Failed to load extension"));
    let load = match failed {
        Some(line) => {
            let line = scrub::redact(line);
            let line = scrub::head(line.trim_start_matches("Error: "), 400);
            Tool::new(
                "Pi extensions",
                "conflict",
                format!("Pi does not start: {line}"),
            )
        }
        None if code == 0 => Tool::new("Pi extensions", READY, "all load"),
        None => Tool::new(
            "Pi extensions",
            NOT_CONFIGURED,
            "`pi --help` does not answer",
        ),
    };
    vec![pi, load]
}

/// Where Pi looks, read as Pi reads it.
pub(crate) fn agent_dir() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    match std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from) {
        Some(dir) if !dir.as_os_str().is_empty() => match dir.strip_prefix("~") {
            Ok(rest) => home.join(rest),
            Err(_) => dir,
        },
        _ => home.join(".pi/agent"),
    }
}

fn file_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The entries of `packages` in Pi's settings: source, and false when switched
/// off. `None` is a file that is there but cannot be read.
pub(crate) fn settings(agent: &Path) -> Option<Vec<(String, bool)>> {
    let file = agent.join("settings.json");
    if !file.exists() {
        return Some(Vec::new());
    }
    let json = file_json(&file)?;
    let entries = json["packages"].as_array().into_iter().flatten();
    let entry = |e: &Value| {
        let off = e["extensions"].as_array().is_some_and(Vec::is_empty);
        let source = e.as_str().or_else(|| e["source"].as_str())?;
        Some((source.to_string(), !off))
    };
    Some(entries.filter_map(entry).collect())
}

/// The installed binary, the installed extension, and every running core of this user's
/// HOME. Nothing found is run: a revision is read from the file.
async fn oms(
    paths: &Paths,
    agent: &Path,
    listed: Option<&[(String, bool)]>,
    limit: Duration,
) -> Vec<Tool> {
    let home = std::env::var_os("HOME").unwrap_or_default();
    // Where the installer puts it, and the extension looks first.
    let bin = Path::new(&home).join(".local/bin/oms");
    let at = std::fs::metadata(&bin).ok().map(|m| (m.dev(), m.ino()));
    let me = std::env::current_exe().and_then(std::fs::metadata);
    let own = oms_core::build();
    let read = async {
        match at {
            None => None,
            Some(at) if me.is_ok_and(|m| (m.dev(), m.ino()) == at) => Some(Some(Some(own))),
            Some(at) => {
                let bin = bin.clone();
                Some(blocking(limit, move || read_build(&bin, at)).await)
            }
        }
    };
    let scan = blocking(limit, move || serving(&home));
    let (installed, scan) = tokio::join!(read, scan);
    let installed = installed.map(|i| i.map(|b| b.unwrap_or(("unknown", "unknown"))));
    let (version, revision) = own;
    let mut all = vec![match installed {
        None => {
            let note = format!("this command is {revision}; run scripts/install.sh --pi");
            Tool::new("oms", NOT_INSTALLED, note)
        }
        Some(None) => Tool::new("oms", TIMED_OUT, "its file was not read in time"),
        Some(Some((v, r))) => {
            let mut note = format!("revision {r}, {}", bin.display());
            if (v, r) != own {
                note += &format!("; this command is {version} {revision}");
            }
            Tool::new("oms", READY, note).version(v)
        }
    }];
    let installed = installed.flatten();
    all.push(match listed {
        Some(listed) => oms_extension(paths, agent, listed, installed.map(|(_, r)| r)),
        None => {
            let note = "Pi cannot read settings.json, so it loads no packages";
            Tool::new("Pi settings", NOT_CONFIGURED, note)
        }
    });
    let Some(cores) = scan else {
        all.push(Tool::new(
            "OMS cores",
            TIMED_OUT,
            "/proc was not read in time",
        ));
        return all;
    };
    let panes = sessions(&cores, limit).await;
    let installed = at.zip(installed);
    let one = |c: Serving| {
        let session = c.pane.as_ref().and_then(|p| panes.get(p)).cloned();
        async move {
            let name = format!("core {}", c.pid);
            let row = async { vec![core(c, session, installed, limit).await] };
            timed(&[&name], limit, row).await
        }
    };
    let rows = oms_core::runs::together(cores.into_iter().map(one)).await;
    all.extend(rows.into_iter().flatten());
    all
}

/// Work that may block, such as reading `/proc` or a large file, for at most `limit`.
async fn blocking<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let task = tokio::task::spawn_blocking(work);
    tokio::time::timeout(limit, task).await.ok()?.ok()
}

type Build = (&'static str, &'static str);

/// Version and revision as `oms_core::BUILD` put them into a binary, if this file is
/// still the one of `file`. A binary of before that has none.
fn read_build(path: &Path, file: (u64, u64)) -> Option<Build> {
    use std::io::Read;
    let mut handle = std::fs::File::open(path).ok()?;
    let at = handle.metadata().ok()?;
    if (at.dev(), at.ino()) != file || at.len() > 1 << 30 {
        return None;
    }
    let mark = oms_core::BUILD_MARK.as_bytes();
    let mut buffer = vec![0; 1 << 20];
    let mut kept = 0;
    loop {
        let n = handle.read(&mut buffer[kept..]).ok()?;
        let end = kept + n;
        let mut from = 0;
        while let Some(at) = find(&buffer[from..end], mark) {
            let start = from + at + mark.len();
            if let Some(found) = parse_build(&buffer[start..end]) {
                return Some(found);
            }
            from = start;
        }
        if n == 0 {
            return None;
        }
        // Keep the tail, in case the text is cut there.
        let tail = 128.min(end);
        buffer.copy_within(end - tail..end, 0);
        kept = tail;
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// `VERSION REVISION` ended by a zero byte, as `BUILD` has it.
fn parse_build(bytes: &[u8]) -> Option<Build> {
    let end = bytes.iter().take(100).position(|b| *b == 0)?;
    let text = std::str::from_utf8(&bytes[..end]).ok()?;
    let (version, revision) = text.split_once(' ')?;
    let word = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_graphic());
    if !version.starts_with(|c: char| c.is_ascii_digit()) || !word(version) || !word(revision) {
        return None;
    }
    Some((leak(version), leak(revision)))
}

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_string().into_boxed_str())
}

/// An `oms serve` of this user, which a Pi started.
struct Serving {
    pid: u32,
    /// Device and inode of its binary, also when that was replaced since.
    file: Option<(u64, u64)>,
    replaced: bool,
    secs: Option<u64>,
    cwd: Option<PathBuf>,
    /// Its pane, when that is one of our tmux server.
    pane: Option<String>,
}

/// The cores of this HOME: one of another HOME belongs to another installation.
#[cfg(target_os = "linux")]
fn serving(home: &std::ffi::OsStr) -> Vec<Serving> {
    use std::os::unix::ffi::OsStrExt;
    let uid = rustix::process::getuid().as_raw();
    let all = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    let pids = all.filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok());
    let pids = pids.filter(|pid| *pid != std::process::id());
    let one = |pid: u32| {
        let dir = PathBuf::from(format!("/proc/{pid}"));
        if std::fs::metadata(&dir).ok()?.uid() != uid {
            return None;
        }
        let cmdline = std::fs::read(dir.join("cmdline")).ok()?;
        let args: Vec<_> = cmdline.split(|b| *b == 0).collect();
        let binary = args.first().and_then(|a| a.rsplit(|b| *b == b'/').next());
        if binary != Some(b"oms") || args.get(1) != Some(&&b"serve"[..]) {
            return None;
        }
        let env = std::fs::read(dir.join("environ")).unwrap_or_default();
        let var = |name: &str| {
            let prefix = format!("{name}=");
            let found = env
                .split(|b| *b == 0)
                .find_map(|v| v.strip_prefix(prefix.as_bytes()));
            found.map(|v| String::from_utf8_lossy(v).into_owned())
        };
        if var("HOME").as_deref().map(str::as_bytes) != Some(home.as_bytes()) {
            return None;
        }
        let exe = std::fs::read_link(dir.join("exe")).ok()?;
        let file = std::fs::metadata(dir.join("exe")).ok();
        // Only our own server is asked, and only about a pane of it.
        let socket = var("TMUX").and_then(|t| Some(PathBuf::from(t.rsplitn(3, ',').nth(2)?)));
        let in_ours = socket.is_some_and(|s| crate::session::is_ours(&s));
        Some(Serving {
            pid,
            file: file.map(|m| (m.dev(), m.ino())),
            replaced: exe.to_string_lossy().ends_with(" (deleted)"),
            secs: age(pid),
            cwd: std::fs::read_link(dir.join("cwd")).ok(),
            pane: var("TMUX_PANE").filter(|_| in_ours),
        })
    };
    pids.filter_map(one).collect()
}

#[cfg(not(target_os = "linux"))]
fn serving(_home: &std::ffi::OsStr) -> Vec<Serving> {
    Vec::new()
}

/// The session of each pane of our tmux server, asked once for all cores.
async fn sessions(cores: &[Serving], limit: Duration) -> std::collections::HashMap<String, String> {
    if cores.iter().all(|c| c.pane.is_none()) {
        return Default::default();
    }
    let format = "#{pane_id} #{session_name}";
    let args = ["-u", "-L", "oms", "list-panes", "-a", "-F", format];
    let ask = probe("tmux", &args, 2);
    let answer = tokio::time::timeout(limit, ask).await.ok().flatten();
    let list = answer.filter(|(code, ..)| *code == 0).unwrap_or_default().1;
    let row = |l: &str| {
        l.split_once(' ')
            .map(|(p, s)| (p.to_string(), s.to_string()))
    };
    list.lines().filter_map(row).collect()
}

/// Seconds since the process started. The kernel counts that in USER_HZ, 100 on Linux.
fn age(pid: u32) -> Option<u64> {
    let started: u64 = process::identify(pid as i32)?.started.parse().ok()?;
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    let uptime: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    Some((uptime - started as f64 / 100.0).max(0.0) as u64)
}

async fn core(
    c: Serving,
    session: Option<String>,
    installed: Option<((u64, u64), Build)>,
    limit: Duration,
) -> Tool {
    let same = c.file.is_some() && c.file == installed.map(|(at, _)| at);
    let (version, its) = match (installed, c.file) {
        (Some((_, build)), _) if same => build,
        (_, Some(file)) => {
            let exe = PathBuf::from(format!("/proc/{}/exe", c.pid));
            let read = blocking(limit, move || read_build(&exe, file)).await;
            read.flatten().unwrap_or(("unknown", "unknown"))
        }
        _ => ("unknown", "unknown"),
    };
    let mut note = format!("revision {its}");
    if let Some(secs) = c.secs {
        note += &format!(", started {} ago", span(secs as i64));
    }
    if let Some(cwd) = &c.cwd {
        note += &format!(" in {}", cwd.display());
    }
    if let Some(session) = &session {
        note += &format!(", session {session}");
    }
    let known = |r: &str| r != "unknown";
    let older = match installed {
        None => false,
        // A file replaced since it started is older, also when it was built from the same commit.
        Some(_) if c.replaced => true,
        Some((_, (_, r))) if known(its) && known(r) => its != r,
        // Built before binaries said their commit: only the file tells.
        Some(_) => !same,
    };
    let state = if older {
        note += "; type /reload in that Pi to use the installed one";
        OUTDATED
    } else {
        READY
    };
    Tool::new(format!("core {}", c.pid), state, note).version(version)
}

fn oms_extension(
    paths: &Paths,
    agent: &Path,
    listed: &[(String, bool)],
    binary: Option<&str>,
) -> Tool {
    const NAME: &str = "OMS extension";
    let dir = paths.data.join("pi");
    let manifest = file_json(&dir.join("package.json")).unwrap_or_default();
    let Some(version) = manifest["version"].as_str() else {
        return Tool::new(NAME, NOT_INSTALLED, "run scripts/install.sh --pi");
    };
    let source = std::fs::read_to_string(dir.join("src/protocol.ts")).unwrap_or_default();
    let protocol = source
        .split_once("PROTOCOL_VERSION = ")
        .and_then(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next())
        .unwrap_or("?");
    let here = std::fs::canonicalize(&dir).ok();
    let entry = listed
        .iter()
        .find(|(s, _)| here.is_some() && std::fs::canonicalize(agent.join(s)).ok() == here);
    let (state, note) = if version != VERSION || protocol != PROTOCOL_VERSION.to_string() {
        let note = format!(
            "protocol {protocol}; oms is {VERSION}, protocol {PROTOCOL_VERSION}; \
             run scripts/install.sh --pi"
        );
        (UNSUPPORTED, note)
    } else {
        match entry {
            None => {
                let note = format!("not in Pi's packages; run: pi install {}", dir.display());
                (NOT_CONFIGURED, note)
            }
            Some((_, on)) => {
                let state = if *on { READY } else { "disabled" };
                (state, format!("protocol {protocol}"))
            }
        }
    };
    // Before the installer recorded it, the extension has no revision of its own.
    let revision = std::fs::read_to_string(dir.join("revision"));
    let revision = revision.as_deref().map_or("unknown", str::trim);
    let note = format!("{note}, revision {revision}");
    let differs = binary.is_some_and(|b| b != revision && b != "unknown" && revision != "unknown");
    if differs && state != UNSUPPORTED {
        let note = format!(
            "{note}; oms is {}: run scripts/install.sh --pi",
            binary.unwrap_or("")
        );
        return Tool::new(NAME, MISMATCH, note).version(version);
    }
    Tool::new(NAME, state, note).version(version)
}

/// The name in `npm:NAME[@VERSION]`, where a version may be an address.
pub(crate) fn npm_name(source: &str) -> Option<&str> {
    let rest = source.strip_prefix("npm:")?.trim();
    let scope = usize::from(rest.starts_with('@'));
    let end = rest[scope..].find('@').map_or(rest.len(), |at| at + scope);
    Some(&rest[..end])
}

/// The text of a file of less than `most` bytes, or None where there is none. What was opened
/// is checked, not an earlier look at it: never a link, and no pipe keeps us waiting.
pub(crate) fn read(path: &Path, most: u64) -> Result<Option<String>, String> {
    use rustix::fs::{Mode, OFlags};
    let flags =
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::NOCTTY;
    let text = || -> io::Result<String> {
        let file = fs::File::from(rustix::fs::open(path, flags, Mode::empty())?);
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let mut text = String::new();
        if file.take(most).read_to_string(&mut text)? as u64 == most {
            return Err(io::Error::other("it is too long"));
        }
        Ok(text)
    };
    match text() {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

fn packages(paths: &Paths, agent: &Path, listed: &[(String, bool)]) -> Vec<Tool> {
    let ours = read(&paths.state.join("packages"), 65536);
    let one = |(display, name, tested): (&'static str, &str, &str)| {
        let label = &display["Pi ".len()..];
        let install = format!("scripts/install.sh --with {label}");
        let mut entries = listed.iter().filter(|(s, _)| npm_name(s) == Some(name));
        let Some((source, on)) = entries.next() else {
            return Tool::new(display, "available", format!("install it: {install}"));
        };
        let ours = match &ours {
            Ok(record) => record
                .as_deref()
                .unwrap_or_default()
                .lines()
                .any(|l| l == source),
            Err(e) => return Tool::new(display, NOT_CONFIGURED, e.clone()),
        };
        // The installer refuses its own pin over other files until they are removed. It
        // removes by name, so also a second entry, which may be the user's.
        let fix = if entries.next().is_some() {
            "Pi's settings name it more than once".into()
        } else if *source == format!("npm:{name}@{tested}") {
            format!("run scripts/install.sh --without {label}, then --with {label}")
        } else {
            format!("run {install}")
        };
        let file = agent
            .join("npm/node_modules")
            .join(name)
            .join("package.json");
        let manifest: Value = match read(&file, 65536) {
            Err(e) => return Tool::new(display, NOT_CONFIGURED, e),
            Ok(text) => {
                serde_json::from_str(text.as_deref().unwrap_or_default()).unwrap_or_default()
            }
        };
        // Only ours, and not where it is switched off: a new copy would be on.
        let mend = ours && *on;
        // To the installer, a manifest of another package is damage too.
        let other = manifest["name"].as_str() != Some(name);
        let Some(version) = manifest["version"].as_str().filter(|_| !other) else {
            let mut note =
                format!("{source} is in Pi's settings but its files are missing or damaged");
            if mend {
                note += &format!("; {fix}");
            }
            return Tool::new(display, NOT_INSTALLED, note);
        };
        let owner = if ours { "installed by OMS" } else { "yours" };
        let (state, note) = if !on {
            ("disabled", owner.into())
        } else if version == tested {
            (READY, owner.into())
        } else if ours {
            (UNSUPPORTED, format!("tested with {tested}; {fix}"))
        } else {
            (UNSUPPORTED, format!("{owner}; tested with {tested}"))
        };
        Tool::new(display, state, note).version(version)
    };
    PACKAGES.map(one).into()
}

async fn github() -> Tool {
    let gh = program(
        "gh",
        "gh",
        "--version",
        "install it to follow pull requests",
    )
    .await;
    if gh.state != READY {
        return gh;
    }
    // Whether it is logged in. The shell drops the token: it never reaches OMS.
    let ask = "exec gh auth token >/dev/null 2>&1";
    match probe("sh", &["-c", ask], 5).await {
        Some((0, ..)) => gh,
        Some((-1, ..)) | None => gh.turn(NOT_CONFIGURED, "its login does not answer"),
        Some(_) => gh.turn(LOGIN, "run: gh auth login"),
    }
}

/// The daemon that `oms machines` asks, in its words.
async fn tailscale(daemon: &Tailscale) -> Tool {
    let missing = "needed only to reach this computer from other devices and to see your machines";
    let program = find_program(daemon.binary.clone(), "tailscale");
    let tool = version("tailscale", program.clone(), "version", missing).await;
    // One that the user named and that is not there is trouble, not a missing extra.
    if tool.state != READY && *daemon == Tailscale::default() {
        return tool;
    }
    let net = match machines::own_status(daemon).await {
        Ok(net) => net,
        Err(e) => {
            let mut why = machines::silent(&e.message);
            if let Some(own) = daemon.unasked() {
                let own = own.display();
                why += &format!("; yours at {own} is asked when network.tailscale.socket names it");
            }
            return tool.turn(NOT_CONFIGURED, why);
        }
    };
    // Only the state and the id are told: the answer holds a login link, an e-mail and names.
    let program = program.unwrap_or_default().display().to_string();
    let mut up = daemon
        .binary
        .as_ref()
        .map_or("tailscale".into(), |b| b.display().to_string());
    let socket = match &daemon.socket {
        Some(socket) => {
            up += &format!(" --socket={}", socket.display());
            format!("socket {}", socket.display())
        }
        None => "its default socket".into(),
    };
    let id = net.devices.iter().find(|d| d.local);
    let id = id.and_then(|d| d.id.as_deref()).unwrap_or("unknown");
    let whose = format!("{program}, {socket}, this device is {id}");
    let Err(why) = net.connected() else {
        return tool.turn(READY, format!("{}; {whose}", net.backend));
    };
    let (state, fix) = match net.backend.as_str() {
        "NeedsLogin" => (LOGIN, format!("; run: {up} up")),
        "NeedsMachineAuth" => (LOGIN, "; an admin of the tailnet must approve it".into()),
        "Stopped" => ("disabled", format!("; run: {up} up")),
        _ => (NOT_CONFIGURED, String::new()),
    };
    tool.turn(state, format!("{why}{fix}; {whose}"))
}

fn language_servers() -> Tool {
    let found = LANGUAGE_SERVERS.map(|p| find_program(None, p).map(|_| p));
    let found: Vec<_> = found.into_iter().flatten().collect();
    let (state, note) = if found.is_empty() {
        let note = format!(
            "none of {}; only lsp uses them",
            LANGUAGE_SERVERS.join(", ")
        );
        (NOT_INSTALLED, note)
    } else {
        (READY, found.join(", "))
    };
    Tool::new("language servers", state, note)
}

/// What `doctor` adds to each provider's status, from records only: the version a
/// run last worked on, when a run last succeeded and why one last failed, and
/// where a read-only ask goes when this one fails. Nothing is started.
pub struct Compat {
    id: String,
    version: Option<String>,
    /// The version of the CLI whose output a run last parsed; empty when withdrawn.
    verified: Option<String>,
    models: usize,
    limits: bool,
    last_success: Option<i64>,
    last_failure: Option<(i64, Failure)>,
    /// Never read, and in `order`: what routing would say rests on nothing.
    unread: bool,
    routing: std::result::Result<(Candidate, Vec<String>), String>,
}

pub fn compat(manager: &Manager, providers: &[Status], runs: &[RunRecord]) -> Vec<Compat> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let ask = json!({"action": "ask", "task": "", "cwd": cwd.display().to_string()});
    let plan = serde_json::from_value::<RunRequest>(ask)
        .map_err(|e| Failure::invalid(e.to_string()))
        .and_then(|req| manager.route_on(&req, providers));
    let candidates = plan.as_ref().map(|p| p.candidates(0, &[]));
    let order: Vec<&str> = plan
        .iter()
        .flat_map(|p| &p.choices)
        .map(|c| c.provider.as_str())
        .collect();
    // Records are pruned; the ledger tells of more successes, but no failure's message.
    let ledger = oms_core::usage::last_success(&manager.store);
    providers
        .iter()
        .map(|p| {
            let ran = |r: &&RunRecord| r.provider.as_deref() == Some(p.id.as_str());
            let last_success = runs.iter().filter(ran);
            let last_success = last_success
                .filter(|r| r.status == RunStatus::Succeeded)
                .filter_map(|r| r.finished_at)
                .chain(ledger.get(&p.id).copied())
                .max();
            // A provider that failed and passed the run on failed too; a stop by the
            // user or an ended OMS says nothing of it.
            let failed = runs.iter().flat_map(|r| {
                let at = r.finished_at.unwrap_or(r.created_at);
                let passed = r.attempts.iter().filter(|a| a.provider == p.id);
                // Nor does it when only collecting the changes failed: Git did that.
                let own = r.error.as_ref().filter(|e| {
                    ran(&r) && !e.message.starts_with(oms_core::runs::changes::UNCOLLECTED)
                });
                passed.map(|a| &a.error).chain(own).map(move |e| (at, e))
            });
            let failed = failed.filter(|(_, e)| {
                !matches!(e.kind, FailureKind::Cancelled | FailureKind::Interrupted)
            });
            let last_failure = failed
                .max_by_key(|(at, _)| *at)
                .map(|(at, e)| (at, e.clone()));
            let routing = match &candidates {
                Err(e) => Err(e.message.clone()),
                Ok(all) => all
                    .iter()
                    .find(|c| c.provider == p.id)
                    .map(|c| {
                        let after = order.iter().skip_while(|id| **id != p.id).skip(1);
                        (c.clone(), after.map(|id| id.to_string()).collect())
                    })
                    .ok_or_else(|| "not looked at".to_string()),
            };
            Compat {
                id: p.id.clone(),
                version: p.version.clone(),
                verified: manager
                    .store
                    .recall("verified", &[&p.provider, "streaming"]),
                models: p.models.len(),
                limits: p.quota.is_some(),
                last_success,
                last_failure,
                // Outside `order` it is skipped whatever a reading would say.
                unread: p.checked_at == 0 && manager.cfg.order.contains(&p.id),
                routing,
            }
        })
        .collect()
}

impl Compat {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn lines(&self) -> Vec<String> {
        let now = oms_core::now();
        let ago = |at: i64| format!("{} ago", span((now - at).max(0)));
        let mut out = Vec::new();
        if let Some(version) = &self.version {
            out.push(match self.verified.as_deref() {
                Some(v) if v == version => format!("version {version}: runs seen working on it"),
                Some(v) if !v.is_empty() => {
                    format!("version {version}: runs last seen working on {v}. Recheck this version with oms models --try")
                }
                _ => format!("version {version}: no run seen working on it yet"),
            });
        }
        let limits = if self.limits {
            "readable"
        } else {
            "not readable"
        };
        out.push(match self.version {
            None if self.models == 0 => {
                "models and limits not read yet for this program and these settings".into()
            }
            _ => format!("{} models; limits {limits}", self.models),
        });
        let success = self
            .last_success
            .map_or("no success recorded".into(), |at| {
                format!("last success {}", ago(at))
            });
        let failure = match &self.last_failure {
            None => "no failure among the runs kept".into(),
            Some((at, e)) => {
                let text = scrub::head(&scrub::redact(&e.to_string()), 160).to_string();
                format!("last failure {}: {text}", ago(*at))
            }
        };
        out.push(format!("{success}; {failure}"));
        out.push(match &self.routing {
            _ if self.unread => "a read-only ask: not read yet, so not known".into(),
            Err(e) => format!("a read-only ask: {e}"),
            Ok((c, after)) => {
                let next = match after.as_slice() {
                    [] => "nothing else is tried".into(),
                    more => more.join(", then "),
                };
                match c.outcome {
                    Outcome::Skipped => {
                        format!("a read-only ask skips it: {}", c.reasons.join("; "))
                    }
                    Outcome::Chosen => format!("a read-only ask goes here; on trouble with its login, limits, model or connection: {next}"),
                    _ => format!("a read-only ask comes here as a fallback; on trouble with its login, limits, model or connection: {next}"),
                }
            }
        });
        out
    }

    pub fn json(&self) -> Value {
        let routing = match &self.routing {
            _ if self.unread => json!({"error": "not read yet"}),
            Ok((c, after)) => json!({"candidate": c, "if_it_fails": after}),
            Err(e) => json!({"error": e}),
        };
        let failure = self
            .last_failure
            .as_ref()
            .map(|(at, e)| json!({"at": at, "error": e}));
        json!({"id": self.id, "version": self.version,
            "verified_version": self.verified.as_deref().filter(|v| !v.is_empty()),
            "models": self.models, "limits_readable": self.limits,
            "last_success_at": self.last_success, "last_failure": failure, "routing": routing})
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_pins_are_the_ones_the_installer_installs() {
        let script = include_str!("../../../scripts/install.sh");
        for (display, name, version) in super::PACKAGES {
            let line = format!("{}) echo npm:{name}@{version} ;;", &display[3..]);
            assert!(script.contains(&line), "{line}");
        }
    }
}
