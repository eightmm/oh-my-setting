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
    ("Pi lsp", "lsp", "npm:@ian-pascoe/pi-lsp@0.15.6"),
    ("Pi mobile", "mobile", "npm:pi-mobile@0.4.0"),
];
const MIN_PI: [u32; 3] = [1, 10, 0];
const LANGUAGE_SERVERS: [&str; 4] = [
    "rust-analyzer",
    "clangd",
    "pyright-langserver",
    "typescript-language-server",
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Ready,
    Available,
    NotInstalled,
    NotConfigured,
    UnsupportedVersion,
    LoginRequired,
    Disabled,
    Conflict,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Available => "available",
            Self::NotInstalled => "not installed",
            Self::NotConfigured => "not configured",
            Self::UnsupportedVersion => "unsupported version",
            Self::LoginRequired => "login required",
            Self::Disabled => "disabled",
            Self::Conflict => "conflict",
        }
    }
}

#[derive(Clone)]
pub struct Tool {
    name: &'static str,
    state: State,
    version: Option<String>,
    note: String,
}

impl Tool {
    fn new(name: &'static str, state: State, version: Option<&str>, note: &str) -> Self {
        Self {
            name,
            state,
            version: version.map(Into::into),
            note: note.into(),
        }
    }
    pub fn line(&self) -> String {
        let version = self.version.as_deref().unwrap_or("");
        format!(
            "{:<17} {:<19} {version:<9}{}",
            self.name,
            self.state.word(),
            self.note
        )
        .trim_end()
        .into()
    }
    pub fn json(&self) -> Value {
        json!({"name": self.name, "state": self.state.word(), "version": self.version,
            "note": self.note})
    }
}

pub async fn tools(paths: &Paths) -> Vec<Tool> {
    let agent = agent_dir();
    let (pi, tmux, git, ssh, gh, tailscale, slurm) = tokio::join!(
        pi(),
        simple(
            "tmux",
            "tmux",
            &["-V"],
            "install it to keep sessions across disconnects"
        ),
        simple("git", "git", &["--version"], "install it; workers use git"),
        simple("ssh", "ssh", &["-V"], ""),
        github(),
        tailscale(),
        simple("Slurm", "squeue", &["--version"], ""),
    );
    let extension = oms_extension(paths, &agent);
    let packages = packages(paths, &agent);
    [
        pi,
        extension,
        packages,
        tmux,
        git,
        ssh,
        gh,
        tailscale,
        slurm,
        language_servers(),
    ]
    .concat()
}

/// Runs a probe for a few seconds. `None` is a program that is not there; a
/// program that hangs or fails to start answers with exit code -1.
async fn probe(program: &str, args: &[&str], secs: u64) -> Option<(i32, String, String)> {
    let path = find_program(None, program)?;
    let spec = Spec {
        program: path,
        args: args.iter().map(Into::into).collect(),
        env: process::own_env(),
        merged: false,
        cwd: std::env::temp_dir(),
        stdin: Vec::new(),
        hold_stdin: false,
        timeout: Duration::from_secs(secs),
    };
    Some(match process::capture(spec).await {
        Ok(answer) => answer,
        Err(e) => (-1, String::new(), e.to_string()),
    })
}

/// The first dotted number in a text, such as `9.6` in `OpenSSH_9.6p1`.
fn version_in(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_digit() && c != '.')
        .map(|w| w.trim_matches('.'))
        .find(|w| w.contains('.') && w.starts_with(|c: char| c.is_ascii_digit()))
        .map(Into::into)
}

fn numbers(version: &str) -> [u32; 3] {
    let mut parts = version.split('.').map(|p| p.parse().unwrap_or(0));
    [(); 3].map(|()| parts.next().unwrap_or(0))
}

async fn simple(name: &'static str, program: &str, args: &[&str], hint: &str) -> Vec<Tool> {
    let tool = match probe(program, args, 4).await {
        None => Tool::new(name, State::NotInstalled, None, hint),
        Some((0, out, err)) => Tool::new(
            name,
            State::Ready,
            version_in(&format!("{out} {err}")).as_deref(),
            "",
        ),
        Some(_) => Tool::new(
            name,
            State::NotConfigured,
            None,
            "it is there but does not answer",
        ),
    };
    vec![tool]
}

fn agent_dir() -> PathBuf {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".pi/agent")))
        .unwrap_or_default()
}

async fn pi() -> Vec<Tool> {
    let Some((code, out, err)) = probe("pi", &["--version"], 5).await else {
        let how = "install it: npm install -g @earendil-works/pi-coding-agent";
        return vec![Tool::new("Pi", State::NotInstalled, None, how)];
    };
    let version = version_in(&format!("{out} {err}"));
    let min = MIN_PI.map(|n| n.to_string()).join(".");
    let Some(version) = version.filter(|_| code == 0) else {
        return vec![Tool::new(
            "Pi",
            State::NotConfigured,
            None,
            "it does not report a version",
        )];
    };
    if numbers(&version) < MIN_PI {
        let note = format!("OMS needs Pi {min} or newer");
        return vec![Tool::new(
            "Pi",
            State::UnsupportedVersion,
            Some(&version),
            &note,
        )];
    }
    let ready = Tool::new("Pi", State::Ready, Some(&version), "");
    // One extension that fails to load stops all of Pi at its start.
    let (_, _, out) = probe("pi", &["--help", "--offline"], 10)
        .await
        .unwrap_or_default();
    let failed: Vec<_> = out
        .lines()
        .filter(|l| l.contains("Failed to load extension"))
        .collect();
    let load = match failed.first() {
        None => Tool::new("Pi extensions", State::Ready, None, "all load"),
        Some(first) => {
            let first = scrub::head(&scrub::redact(first), 200).to_string();
            let note = format!(
                "{} fail to load and stop Pi at its start: {first}",
                failed.len()
            );
            Tool::new("Pi extensions", State::Conflict, None, &note)
        }
    };
    vec![ready, load]
}

/// The entries of `packages` in Pi's settings: source, and false when switched off.
fn settings(agent: &Path) -> Vec<(String, bool)> {
    let text = std::fs::read_to_string(agent.join("settings.json")).unwrap_or_default();
    let json: Value = serde_json::from_str(&text).unwrap_or_default();
    let entries = json["packages"].as_array().into_iter().flatten();
    entries
        .filter_map(|e| match e {
            Value::String(s) => Some((s.clone(), true)),
            Value::Object(_) => {
                let off = e["extensions"].as_array().is_some_and(Vec::is_empty);
                Some((e["source"].as_str()?.into(), !off))
            }
            _ => None,
        })
        .collect()
}

fn file_json(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or_default()
}

fn oms_extension(paths: &Paths, agent: &Path) -> Vec<Tool> {
    let dir = paths.data.join("pi");
    let manifest = file_json(&dir.join("package.json"));
    let Some(version) = manifest["version"].as_str() else {
        let how = "run scripts/install.sh --pi";
        return vec![Tool::new("OMS extension", State::NotInstalled, None, how)];
    };
    let theirs = std::fs::read_to_string(dir.join("src/protocol.ts"))
        .ok()
        .and_then(|t| {
            let rest = t.split("PROTOCOL_VERSION =").nth(1)?;
            rest.trim()
                .split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u32>()
                .ok()
        });
    let here = std::fs::canonicalize(&dir).ok();
    let registered = settings(agent)
        .iter()
        .any(|(s, _)| here.is_some() && std::fs::canonicalize(agent.join(s)).ok() == here);
    let extension = if version != VERSION {
        let note = format!("oms-v2 is {VERSION}; run scripts/install.sh --pi");
        Tool::new(
            "OMS extension",
            State::UnsupportedVersion,
            Some(version),
            &note,
        )
    } else if !registered {
        let note = format!("not in Pi's packages; run: pi install {}", dir.display());
        Tool::new("OMS extension", State::NotConfigured, Some(version), &note)
    } else {
        Tool::new("OMS extension", State::Ready, Some(version), "")
    };
    let protocol = PROTOCOL_VERSION.to_string();
    let protocol = match theirs {
        Some(n) if n != PROTOCOL_VERSION => {
            let note = format!("the extension speaks {n}; run scripts/install.sh --pi");
            Tool::new(
                "OMS protocol",
                State::UnsupportedVersion,
                Some(&protocol),
                &note,
            )
        }
        _ => Tool::new("OMS protocol", State::Ready, Some(&protocol), ""),
    };
    vec![extension, protocol]
}

fn npm_name(source: &str) -> Option<&str> {
    let rest = source.strip_prefix("npm:")?;
    Some(
        rest.rsplit_once('@')
            .filter(|(n, _)| !n.is_empty())
            .map_or(rest, |(n, _)| n),
    )
}

fn packages(paths: &Paths, agent: &Path) -> Vec<Tool> {
    let listed = settings(agent);
    let ours = std::fs::read_to_string(paths.state.join("packages")).unwrap_or_default();
    PACKAGES
        .map(|(display, label, pinned)| {
            let name = npm_name(pinned).unwrap_or_default();
            let tested = pinned.rsplit('@').next();
            let Some((source, on)) = listed.iter().find(|(s, _)| npm_name(s) == Some(name)) else {
                let how = format!("install it: scripts/install.sh --with {label}");
                return Tool::new(display, State::Available, None, &how);
            };
            let manifest = file_json(
                &agent
                    .join("npm/node_modules")
                    .join(name)
                    .join("package.json"),
            );
            let version = manifest["version"].as_str();
            let owner = if ours.lines().any(|l| l == source) {
                "installed by OMS"
            } else {
                "yours"
            };
            if version.is_none() {
                let note = format!("{source} is in Pi's settings but its files are missing");
                Tool::new(display, State::NotInstalled, None, &note)
            } else if !on {
                Tool::new(display, State::Disabled, version, owner)
            } else if version == tested {
                Tool::new(display, State::Ready, version, owner)
            } else {
                let note = format!(
                    "tested with {}; {owner}, left as it is",
                    tested.unwrap_or("?")
                );
                Tool::new(display, State::UnsupportedVersion, version, &note)
            }
        })
        .into()
}

async fn github() -> Vec<Tool> {
    let Some((code, out, err)) = probe("gh", &["--version"], 4).await else {
        return vec![Tool::new(
            "gh",
            State::NotInstalled,
            None,
            "install it to follow pull requests",
        )];
    };
    let version = version_in(&format!("{out} {err}"));
    // Whether it is logged in; the token itself is dropped unread.
    let login = probe("gh", &["auth", "token"], 4)
        .await
        .is_some_and(|(code, ..)| code == 0);
    let (state, note) = match (code, login) {
        (0, true) => (State::Ready, ""),
        (0, false) => (State::LoginRequired, "run: gh auth login"),
        _ => (State::NotConfigured, "it is there but does not answer"),
    };
    vec![Tool::new("gh", state, version.as_deref(), note)]
}

async fn tailscale() -> Vec<Tool> {
    let Some((_, out, err)) = probe("tailscale", &["version"], 4).await else {
        return vec![Tool::new(
            "tailscale",
            State::NotInstalled,
            None,
            "needed only for reaching this machine from the phone",
        )];
    };
    let version = version_in(&format!("{out} {err}"));
    // Only the state is kept: the rest of the answer holds a login link, an e-mail and names.
    let status = probe("tailscale", &["status", "--json", "--peers=false"], 5).await;
    let backend = status
        .filter(|(code, ..)| *code == 0)
        .and_then(|(_, out, _)| serde_json::from_str::<Value>(&out).ok())
        .and_then(|v| v["BackendState"].as_str().map(String::from));
    let (state, note) = match backend.as_deref() {
        Some("Running") => (State::Ready, String::new()),
        Some("NeedsLogin" | "NeedsMachineAuth") => {
            (State::LoginRequired, "run: tailscale up".into())
        }
        Some("Stopped") => (State::Disabled, "run: tailscale up".into()),
        Some(other) => (State::NotConfigured, format!("it reports {other}")),
        None => (State::NotConfigured, "its daemon does not answer".into()),
    };
    vec![Tool::new("tailscale", state, version.as_deref(), &note)]
}

fn language_servers() -> Vec<Tool> {
    let found: Vec<_> = LANGUAGE_SERVERS
        .into_iter()
        .filter(|p| find_program(None, p).is_some())
        .collect();
    if found.is_empty() {
        let note = "none of rust-analyzer, clangd, pyright-langserver, typescript-language-server; \
                    only the lsp package uses them";
        return vec![Tool::new(
            "language servers",
            State::NotInstalled,
            None,
            note,
        )];
    }
    vec![Tool::new(
        "language servers",
        State::Ready,
        None,
        &found.join(", "),
    )]
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_pins_are_the_ones_the_installer_installs() {
        let script = include_str!("../../../scripts/install.sh");
        for (_, label, pinned) in super::PACKAGES {
            assert!(
                script.contains(&format!("{label}) echo {pinned} ;;")),
                "{label}"
            );
        }
    }
}
