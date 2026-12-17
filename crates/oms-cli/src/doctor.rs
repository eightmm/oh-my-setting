//! The `Tools` part of `doctor`: what runs beside OMS. Local probes only, with
//! no model and no network; a missing optional tool is normal, never an error.
use oms_core::{
    PROTOCOL_VERSION, VERSION,
    config::Paths,
    process::{self, Spec},
    provider::find_program,
    scrub,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// The packages `scripts/install.sh --with` installs; a test keeps both in step.
const PACKAGES: [(&str, &str, &str); 2] = [
    ("Pi lsp", "@ian-pascoe/pi-lsp", "0.15.6"),
    ("Pi mobile", "pi-mobile", "0.4.0"),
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

pub struct Tool {
    name: &'static str,
    state: &'static str,
    version: Option<String>,
    note: String,
}

impl Tool {
    fn new(name: &'static str, state: &'static str, note: impl Into<String>) -> Self {
        Self {
            name,
            state,
            version: None,
            note: note.into(),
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
            "note": self.note})
    }
}

pub async fn tools(paths: &Paths) -> Vec<Tool> {
    let (mut all, tmux, git, ssh, gh, tailscale, slurm) = tokio::join!(
        pi(),
        program(
            "tmux",
            "tmux",
            "-V",
            "install it to keep sessions across disconnects"
        ),
        program("git", "git", "--version", "install it; workers use git"),
        program("ssh", "ssh", "-V", ""),
        github(),
        tailscale(),
        program("Slurm", "squeue", "--version", ""),
    );
    let agent = agent_dir();
    if let Some(listed) = settings(&agent) {
        all.push(oms_extension(paths, &agent, &listed));
        all.extend(packages(paths, &agent, &listed));
    } else {
        let note = "Pi cannot read settings.json, so it loads no packages";
        all.push(Tool::new("Pi settings", NOT_CONFIGURED, note));
    }
    all.extend([tmux, git, ssh, gh, tailscale, slurm, language_servers()]);
    all
}

/// Runs a probe for a few seconds. `None` is a program that is not there; a
/// program that hangs or fails to start answers with exit code -1.
async fn probe(program: &str, args: &[&str], secs: u64) -> Option<(i32, String, String)> {
    let spec = Spec {
        program: find_program(None, program)?,
        args: args.iter().map(Into::into).collect(),
        env: process::own_env(),
        merged: false,
        cwd: std::env::temp_dir(),
        stdin: Vec::new(),
        hold_stdin: false,
        timeout: Duration::from_secs(secs),
    };
    let answer = process::capture(spec).await;
    Some(answer.unwrap_or_else(|e| (-1, String::new(), e.to_string())))
}

/// A program by its version; `missing` is the note when it is not there.
async fn program(name: &'static str, program: &str, arg: &str, missing: &str) -> Tool {
    match probe(program, &[arg], 5).await {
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

async fn pi() -> Vec<Tool> {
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
fn agent_dir() -> PathBuf {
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
fn settings(agent: &Path) -> Option<Vec<(String, bool)>> {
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

fn oms_extension(paths: &Paths, agent: &Path, listed: &[(String, bool)]) -> Tool {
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
            "protocol {protocol}; oms-v2 is {VERSION}, protocol {PROTOCOL_VERSION}; \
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
    Tool::new(NAME, state, note).version(version)
}

/// The name in `npm:NAME[@VERSION]`, where a version may be an address.
fn npm_name(source: &str) -> Option<&str> {
    let rest = source.strip_prefix("npm:")?.trim();
    let scope = usize::from(rest.starts_with('@'));
    let end = rest[scope..].find('@').map_or(rest.len(), |at| at + scope);
    Some(&rest[..end])
}

fn packages(paths: &Paths, agent: &Path, listed: &[(String, bool)]) -> Vec<Tool> {
    let ours = std::fs::read_to_string(paths.state.join("packages")).unwrap_or_default();
    let one = |(display, name, tested): (&'static str, &str, &str)| {
        let install = format!("scripts/install.sh --with {}", &display["Pi ".len()..]);
        let Some((source, on)) = listed.iter().find(|(s, _)| npm_name(s) == Some(name)) else {
            return Tool::new(display, "available", format!("install it: {install}"));
        };
        let manifest = agent
            .join("npm/node_modules")
            .join(name)
            .join("package.json");
        let manifest = file_json(&manifest).unwrap_or_default();
        let Some(version) = manifest["version"].as_str() else {
            let note = format!("{source} is in Pi's settings but its files are missing");
            return Tool::new(display, NOT_INSTALLED, note);
        };
        let ours = ours.lines().any(|l| l == source);
        let owner = if ours { "installed by OMS" } else { "yours" };
        let (state, note) = if !on {
            ("disabled", owner.into())
        } else if version == tested {
            (READY, owner.into())
        } else if ours {
            (UNSUPPORTED, format!("tested with {tested}; run {install}"))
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

async fn tailscale() -> Tool {
    let missing = "needed only for reaching this machine from the phone";
    let tool = program("tailscale", "tailscale", "version", missing).await;
    if tool.state != READY {
        return tool;
    }
    // Only the state is kept: the rest of the answer holds a login link, an e-mail and names.
    let status = probe("tailscale", &["status", "--json", "--peers=false"], 5).await;
    let status = status.and_then(|(_, out, _)| serde_json::from_str::<Value>(&out).ok());
    match status.as_ref().and_then(|v| v["BackendState"].as_str()) {
        Some("Running") => tool,
        Some("NeedsLogin") => tool.turn(LOGIN, "run: tailscale up"),
        Some("NeedsMachineAuth") => tool.turn(LOGIN, "an admin of the tailnet must approve it"),
        Some("Stopped") => tool.turn("disabled", "run: tailscale up"),
        Some(other) => tool.turn(NOT_CONFIGURED, format!("it reports {other}")),
        None => tool.turn(NOT_CONFIGURED, "its daemon does not answer"),
    }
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
