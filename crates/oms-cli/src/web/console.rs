//! Only new, single-pane terminals. No browser-supplied paths, tmux addresses,
//! command names or arguments. A line is stdin, never an argument or a format.
use super::{
    Server,
    act::{self, Done},
    hex,
    http::Refusal,
    login::Known,
    random, talk,
};
use hyper::StatusCode;
use oms_core::{
    billing,
    process::{self, End, Spec},
    resources, scrub,
    types::ProcessId,
};
use serde::Deserialize;
use serde_json::json;
use std::{ffi::OsString, os::unix::fs::MetadataExt, path::Path, sync::Arc, time::Duration};
use tokio::sync::{Mutex, watch};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Open {
        program: String,
    },
    Screen {
        pane: String,
    },
    Input {
        pane: String,
        seq: u32,
        text: Option<String>,
        key: Option<String>,
    },
}

impl Action {
    pub fn check(&self) -> Result<(), Refusal> {
        match self {
            Self::Open { program }
                if matches!(program.as_str(), "shell" | "claude" | "codex" | "agy") =>
            {
                Ok(())
            }
            Self::Screen { .. } => Ok(()),
            Self::Input {
                text: Some(line),
                key: None,
                ..
            } if line.len() <= 4000 && !line.chars().any(char::is_control) => {
                talk::words(line).map(drop)
            }
            Self::Input {
                text: None,
                key: Some(key),
                ..
            } if matches!(
                key.as_str(),
                "Enter" | "Escape" | "Up" | "Down" | "Left" | "Right" | "Tab" | "C-c"
            ) =>
            {
                Ok(())
            }
            _ => Err(Refusal::bad(
                "choose a program, one visible line up to 4000 bytes, or one terminal key",
            )),
        }
    }
}

#[derive(Default)]
pub struct Panes(Mutex<Vec<Pane>>);

struct Pane {
    id: String,
    login: Arc<()>,
    project: String,
    program: String,
    server: ProcessId,
    directory: (u64, u64),
    limits: Option<String>,
    seq: u32,
}

fn conflict(why: &str) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, "terminal", why)
}

fn directory(root: &Path) -> Result<(u64, u64), Refusal> {
    let meta = root
        .metadata()
        .map_err(|_| conflict("project directory unavailable"))?;
    Ok((meta.dev(), meta.ino()))
}

fn authorised(server: &Server, login: &Known) -> Result<(), Refusal> {
    if server.terminal && server.logins.terminal(login, server.owner.is_some()) {
        Ok(())
    } else {
        Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "terminal_required",
            "this terminal login has ended",
        ))
    }
}

impl Panes {
    pub fn active(&self, project: &str) -> Result<bool, Refusal> {
        let panes = self
            .0
            .try_lock()
            .map_err(|_| Refusal::busy("a terminal request is under way"))?;
        Ok(panes
            .iter()
            .any(|p| p.project == project && process::is_alive(&p.server)))
    }

    pub async fn run(
        &self,
        server: &Server,
        login: &Known,
        project: &str,
        action: &Action,
    ) -> Done {
        // Serialize open, check and send. Never queue old keystrokes behind a stalled disk.
        let mut panes = self
            .0
            .try_lock()
            .map_err(|_| Refusal::busy("another terminal request is under way"))?;
        authorised(server, login)?;
        panes.retain(|p| process::is_alive(&p.server));
        let ours = |p: &&mut Pane| {
            Arc::ptr_eq(&p.login, &login.id)
                && p.project == project
                && match action {
                    Action::Open { program } => p.program == *program,
                    Action::Screen { pane } | Action::Input { pane, .. } => p.id == *pane,
                }
        };
        let pane = if let Some(pane) = panes.iter_mut().find(ours) {
            // Do not send input meant for a replacement checkout into the old process.
            if !matches!(action, Action::Screen { .. }) {
                let root = act::root(server, project)?;
                let cfg = act::settings()?;
                if directory(&root)? != pane.directory
                    || !cfg.tmux
                    || cfg.resources.map(crate::session::policy_id) != pane.limits
                {
                    return Err(conflict(
                        "project or resource settings changed; check the terminal on the host",
                    ));
                }
                if matches!(action, Action::Open { .. }) && pane.program != "shell" {
                    server
                        .manager
                        .check_interactive(&pane.program, &root)
                        .map_err(act::refused)?;
                }
            }
            pane
        } else {
            let Action::Open { program } = action else {
                return Err(Refusal::missing("terminal not open here"));
            };
            if panes.len() >= 12 {
                return Err(Refusal::busy(
                    "12 terminals are open; exit one of them first",
                ));
            }
            let pane = Pane::open(server, login, project, program).await?;
            panes.push(pane);
            panes.last_mut().unwrap()
        };
        let mut args = vec![];
        let mut bytes = vec![];
        let buffer;
        if let Action::Input { seq, text, key, .. } = action {
            if *seq != pane.seq {
                return Err(conflict("the terminal has changed; read it again"));
            }
            // Consume even on a lost reply: resubmitting must not type twice.
            pane.seq = seq
                .checked_add(1)
                .ok_or_else(|| conflict("too many inputs"))?;
            if let Some(line) = text {
                bytes.extend_from_slice(line.as_bytes());
                buffer = hex(&random::<16>()?);
                args.extend([
                    "load-buffer",
                    "-b",
                    &buffer,
                    "-",
                    ";",
                    "paste-buffer",
                    "-dp",
                    "-b",
                    &buffer,
                    "-t",
                    "%0",
                    ";",
                ]);
            }
            args.extend([
                "send-keys",
                "-t",
                "%0",
                key.as_deref().unwrap_or("Enter"),
                ";",
            ]);
        }
        args.extend(["capture-pane", "-pJ", "-t", "%0"]);
        authorised(server, login)?;
        let output = tmux(&pane.id, Path::new("/"), args, bytes, None).await?;
        authorised(server, login)?;
        let screen = scrub::visible(&scrub::redact(output.trim_end()), true);
        Ok((
            StatusCode::OK,
            json!({"result":"ok", "pane":pane.id,"program":pane.program,"seq":pane.seq,"screen":screen}),
        ))
    }
}

impl Pane {
    async fn open(
        server: &Server,
        login: &Known,
        project: &str,
        program: &str,
    ) -> Result<Self, Refusal> {
        let root = act::root(server, project)?;
        let directory = directory(&root)?;
        let cfg = act::settings()?;
        if !cfg.tmux {
            return Err(conflict("terminals need tmux; tmux = false turns them off"));
        }
        resources::preflight(&root, cfg.resources).map_err(act::refused)?;
        let home = if program == "shell" {
            None
        } else {
            let account = cfg.login(program)?;
            server.manager.check_interactive(program, &root).map_err(|_| {
                conflict("check project permissions and `oms status` on the host; a recent subscription with overage off is required")
            })?;
            Some(account.kind.home_env())
        };
        let me = std::env::current_exe()
            .ok()
            .filter(|p| p.is_file())
            .ok_or_else(|| conflict("OMS changed; restart the web server"))?;
        let me = me
            .to_str()
            .ok_or_else(|| conflict("the OMS executable needs a UTF-8 path"))?;
        let id = hex(&random::<16>()?);
        let mut args = vec![
            "new-session",
            "-dP",
            "-F",
            "#{pid} #{pane_id}",
            "-x",
            "88",
            "-y",
            "28",
            "-s",
            "web",
            me,
            "cli",
            "--inside",
            "--web-pane",
        ];
        let expected = cfg.resources.map(crate::session::policy_id);
        if let Some(expected) = &expected {
            args.extend(["--expected-limits", expected])
        }
        args.push(program);
        authorised(server, login)?;
        let started = tmux(&id, &root, args, Vec::new(), home).await?;
        let server = started
            .trim()
            .strip_suffix(" %0")
            .and_then(|s| s.parse().ok())
            .filter(|n| *n > 0)
            .and_then(process::identify)
            .ok_or_else(|| conflict("the terminal did not stay open"))?;
        Ok(Self {
            id,
            login: login.id.clone(),
            project: project.to_string(),
            program: program.to_string(),
            server,
            directory,
            limits: expected,
            seq: 0,
        })
    }
}

// A private server per terminal: even its paste buffer and environment are not
// shared with the next login or with an existing Pi or personal tmux server.
async fn tmux(
    id: &str,
    root: &Path,
    args: Vec<&str>,
    stdin: Vec<u8>,
    home: Option<&str>,
) -> Result<String, Refusal> {
    let socket = format!("oms-web-{id}");
    let mut env = billing::unit_env(process::own_env().into_iter());
    env.retain(|(name, _)| !name.to_ascii_lowercase().ends_with("_proxy"));
    for name in [Some("TMUX_TMPDIR"), home].into_iter().flatten() {
        if let Ok(value) = std::env::var(name) {
            env.push((name.to_string(), value));
        }
    }
    let spec = Spec {
        program: "tmux".into(),
        args: ["-u", "-f", "/dev/null", "-L", &socket]
            .into_iter()
            .chain(args)
            .map(OsString::from)
            .collect(),
        env,
        cwd: root.into(),
        stdin,
        merged: false,
        hold_stdin: false,
        timeout: Duration::from_secs(3),
    };
    let (_tx, rx) = watch::channel(false);
    let mut bytes = Vec::new();
    let done = process::stream(
        spec,
        None,
        rx,
        |_| {},
        |part| {
            if bytes.len() + part.len() > 64 * 1024 {
                return false;
            }
            bytes.extend_from_slice(part);
            true
        },
    )
    .await
    .map_err(|_| conflict("could not run tmux on this host"))?;
    match done.end {
        End::Exited(0) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        End::TimedOut => Err(Refusal::new(
            StatusCode::GATEWAY_TIMEOUT,
            "timeout",
            "tmux did not answer; check the terminal before trying again",
        )),
        _ => Err(conflict("the terminal ended or tmux could not reach it")),
    }
}
