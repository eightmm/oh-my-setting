//! Only new terminals, each a single pane. No browser-supplied paths, tmux addresses,
//! command names or arguments. A line is stdin, never an argument or a format.
mod frame;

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
use serde::{Deserialize, Deserializer};
use serde_json::json;
use std::{
    ffi::OsString,
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{
        Arc, MutexGuard, PoisonError,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::sync::{Mutex, Semaphore, watch};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Open {
        program: String,
        #[serde(default)]
        check_plan: bool,
        /// Which of the shells, 1 to 12; none is the first. A `null` is not none.
        #[serde(default, deserialize_with = "given")]
        slot: Option<u8>,
    },
    /// Reconnect to an existing interactive CLI, never create one from a URL.
    Attach {
        program: String,
        reference: String,
        #[serde(default)]
        check_plan: bool,
    },
    /// The shells that this login has open in the project.
    Shells {},
    Close {
        pane: String,
        seq: u32,
    },
    View {
        pane: String,
    },
    /// Plain clipboard text, never keystrokes or escape sequences.
    Paste {
        pane: String,
        seq: u32,
        data: String,
    },
    /// What a browser terminal sends for keys and legacy pastes, byte for byte.
    Type {
        pane: String,
        seq: u32,
        data: String,
    },
    Resize {
        pane: String,
        seq: u32,
        cols: u16,
        rows: u16,
    },
    /// What a shell has shown, also what has left the screen, as plain text.
    History {
        pane: String,
    },
    /// The wheel over a cell, both counted from 0. Negative lines go up.
    Scroll {
        pane: String,
        seq: u32,
        lines: i16,
        x: u16,
        y: u16,
    },
}

fn given<'de, D: Deserializer<'de>>(from: D) -> Result<Option<u8>, D::Error> {
    u8::deserialize(from).map(Some)
}

impl Action {
    pub fn check(&self) -> Result<(), Refusal> {
        match self {
            Self::Open {
                program,
                slot,
                check_plan,
            } if match program.as_str() {
                "shell" => !check_plan && slot.is_none_or(|n| (1..=12).contains(&n)),
                "claude" | "codex" | "agy" => slot.is_none(),
                _ => false,
            } =>
            {
                Ok(())
            }
            Self::Attach {
                program, reference, ..
            } if matches!(program.as_str(), "claude" | "codex" | "agy")
                && reference.len() == 24
                && reference.bytes().all(|c| c.is_ascii_hexdigit()) =>
            {
                Ok(())
            }
            Self::Shells {} | Self::View { .. } | Self::History { .. } | Self::Close { .. } => {
                Ok(())
            }
            Self::Scroll { lines, x, y, .. }
                if (-12..=12).contains(lines) && *lines != 0 && *x < 300 && *y < 100 =>
            {
                Ok(())
            }
            Self::Scroll { .. } => Err(Refusal::bad(
                "scroll -12 to 12 lines but not 0, at x 0 to 299 and y 0 to 99",
            )),
            Self::Paste { data, .. }
                if (1..=talk::MESSAGE).contains(&data.len())
                    && !data.ends_with('\n')
                    && !data
                        .chars()
                        .any(|c| c.is_control() && !matches!(c, '\n' | '\t')) =>
            {
                Ok(())
            }
            Self::Paste { .. } => Err(Refusal::bad(
                "paste up to 256 KiB of plain text without trailing Enter",
            )),
            Self::Type { data, .. } if (1..=4096).contains(&data.len()) && !data.contains('\0') => {
                Ok(())
            }
            Self::Type { .. } => Err(Refusal::bad("type 1 to 4096 bytes without NUL")),
            Self::Resize { cols, rows, .. }
                if (20..=300).contains(cols) && (4..=100).contains(rows) =>
            {
                Ok(())
            }
            Self::Resize { .. } => Err(Refusal::bad("20 to 300 columns and 4 to 100 rows")),
            _ => Err(Refusal::bad(
                "choose a program (only a shell has a slot, 1 to 12)",
            )),
        }
    }
}

pub struct Panes {
    /// Held to look one up, add or drop it, never while tmux is asked.
    all: std::sync::Mutex<Vec<Arc<Pane>>>,
    /// One opens at a time, so that no slot gets two and their number stays bounded.
    opening: Semaphore,
}

impl Default for Panes {
    fn default() -> Self {
        Self {
            all: Default::default(),
            opening: Semaphore::new(1),
        }
    }
}

struct Pane {
    id: String,
    login: Arc<()>,
    project: String,
    program: String,
    slot: u8,
    server: ProcessId,
    key_flags: &'static str,
    directory: (u64, u64),
    limits: Option<String>,
    /// Changed only by whoever has the turn.
    seq: AtomicU32,
    turn: Mutex<()>,
}

fn conflict(why: &str) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, "terminal", why)
}

pub(super) fn directory(root: &Path) -> Result<(u64, u64), Refusal> {
    let meta = root
        .metadata()
        .map_err(|_| conflict("project directory unavailable"))?;
    Ok((meta.dev(), meta.ino()))
}

pub(super) fn authorised(server: &Server, login: &Known) -> Result<(), Refusal> {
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
    /// Those that still run.
    fn live(&self) -> MutexGuard<'_, Vec<Arc<Pane>>> {
        let mut all = self.all.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|p| process::is_alive(&p.server));
        all
    }

    /// Sidebar references belong to this login. They are not terminal input handles.
    pub(super) fn programs(&self, login: &Known) -> Vec<serde_json::Value> {
        self.live()
            .iter()
            .filter(|p| p.program != "shell" && Arc::ptr_eq(&p.login, &login.id))
            .map(|p| json!({"project":p.project,"program":p.program,"reference":&p.id[..24]}))
            .collect()
    }

    /// Whether one runs in the project, or is being opened, which may be there.
    pub fn active(&self, project: &str) -> bool {
        // In this order: one that has just opened is in the list by then.
        self.opening.available_permits() == 0 || self.live().iter().any(|p| p.project == project)
    }

    pub async fn run(
        &self,
        server: &Server,
        login: &Known,
        project: &str,
        action: &Action,
    ) -> Done {
        authorised(server, login)?;
        let mine = |p: &Pane| Arc::ptr_eq(&p.login, &login.id) && p.project == project;
        if matches!(action, Action::Shells {}) {
            let all = self.live();
            let mut shells: Vec<_> = all
                .iter()
                .filter(|p| mine(p) && p.program == "shell")
                .collect();
            shells.sort_by_key(|p| p.slot);
            let shells: Vec<_> = shells
                .iter()
                .map(|p| json!({"pane": p.id, "slot": p.slot, "seq": p.seq.load(Relaxed)}))
                .collect();
            return Ok((StatusCode::OK, json!({"result": "ok", "shells": shells})));
        }
        let ours = |p: &&Arc<Pane>| {
            mine(p)
                && match action {
                    Action::Open { program, slot, .. } => {
                        p.program == *program && p.slot == slot.unwrap_or(1)
                    }
                    Action::Attach {
                        program, reference, ..
                    } => p.program == *program && p.id.starts_with(reference),
                    Action::Shells {} => false,
                    Action::Close { pane, .. }
                    | Action::History { pane }
                    | Action::Scroll { pane, .. } => p.program == "shell" && p.id == *pane,
                    Action::View { pane }
                    | Action::Paste { pane, .. }
                    | Action::Type { pane, .. }
                    | Action::Resize { pane, .. } => p.id == *pane,
                }
        };
        let found = || self.live().iter().find(ours).cloned();
        // Only a deliberate Start/Reconnect may probe the selected login. Page
        // restoration uses a saved reading and never launches a provider.
        if let Action::Open {
            program,
            check_plan: true,
            ..
        }
        | Action::Attach {
            program,
            check_plan: true,
            ..
        } = action
        {
            let root = act::root(server, project)?;
            if matches!(action, Action::Attach { .. }) && found().is_none() {
                return Err(Refusal::missing("terminal not open here"));
            }
            if server.manager.check_interactive(program, &root).is_err() {
                server.manager.statuses(&[program], false).await;
                authorised(server, login)?;
                server
                    .manager
                    .check_interactive(program, &root)
                    .map_err(|e| conflict(&e.message))?;
            }
        }
        let (pane, fresh) = match (found(), action) {
            (Some(pane), _) => (pane, false),
            (None, Action::Open { program, slot, .. }) => {
                let _one = self
                    .opening
                    .try_acquire()
                    .map_err(|_| Refusal::busy("another terminal is being opened"))?;
                // It may have been the same one.
                if let Some(pane) = found() {
                    (pane, false)
                } else {
                    if self.live().len() >= 12 {
                        return Err(Refusal::busy(
                            "12 terminals are open; exit one of them first",
                        ));
                    }
                    let slot = slot.unwrap_or(1);
                    let pane = Pane::open(server, login, project, program, slot).await?;
                    let pane = Arc::new(pane);
                    self.live().push(pane.clone());
                    (pane, true)
                }
            }
            _ => return Err(Refusal::missing("terminal not open here")),
        };
        // Never queue old keystrokes behind a stalled disk. Other terminals go on.
        let _turn = pane
            .turn
            .try_lock()
            .map_err(|_| Refusal::busy("another request to this terminal is under way"))?;
        // Do not send input meant for a replacement checkout into the old process.
        if !fresh && !matches!(action, Action::View { .. } | Action::History { .. }) {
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
            if matches!(action, Action::Open { .. } | Action::Attach { .. })
                && pane.program != "shell"
            {
                server
                    .manager
                    .check_interactive(&pane.program, &root)
                    .map_err(act::refused)?;
            }
        }
        if let Action::Close { pane: id, seq } = action {
            // Only the pane we created. Check the recorded process again, and check the
            // server on the socket in the very same tmux command that closes the pane.
            authorised(server, login)?;
            if !process::is_alive(&pane.server) {
                return Err(Refusal::missing("terminal not open here"));
            }
            pane.consume(*seq)?;
            let check = format!("#{{==:#{{pid}},{}}}", pane.server.pid);
            let args = vec![
                "if-shell",
                "-F",
                "-t",
                "%0",
                &check,
                "kill-pane -t %0",
                "display-message -p refused",
            ];
            if !tmux(&pane.id, Path::new("/"), args, vec![], None)
                .await?
                .is_empty()
            {
                return Err(conflict("terminal server changed; nothing closed"));
            }
            self.live().retain(|p| p.id != *id);
            authorised(server, login)?;
            return Ok((StatusCode::OK, json!({"result":"closed", "pane":id})));
        }
        if matches!(action, Action::History { .. }) {
            authorised(server, login)?;
            let history = history(&pane.id).await?;
            authorised(server, login)?;
            let said = json!({"result": "ok", "pane": pane.id, "history": history});
            return Ok((StatusCode::OK, said));
        }
        let mut args = vec![];
        let mut bytes = vec![];
        let buffer = hex(&random::<16>()?);
        let size;
        let paste;
        let refuse;
        let page;
        match action {
            // The data is only ever stdin. `-r` leaves line feeds as they are.
            Action::Type { seq, data, .. } | Action::Paste { seq, data, .. } => {
                pane.consume(*seq)?;
                bytes.extend_from_slice(data.as_bytes());
                args.extend(["load-buffer", "-b", &buffer, "-", ";"]);
                // -p makes tmux add the delimiters only if the application requested them,
                // even on releases too old to expose bracket_paste_flag to the browser.
                let clipboard = matches!(action, Action::Paste { .. });
                let flags = if clipboard { "-dpr" } else { pane.key_flags };
                if data.contains("\x1b[200~") || (clipboard && data.contains(['\n', '\t'])) {
                    // The foreground program may have changed since the browser's last frame.
                    // Never deliver a wrapped paste as ordinary keystrokes (possibly Enter).
                    paste = format!("paste-buffer {flags} -b {buffer} -t %0");
                    refuse =
                        format!("delete-buffer -b {buffer} ; display-message -p paste-refused");
                    args.extend([
                        "if-shell",
                        "-F",
                        "-t",
                        "%0",
                        "#{bracket_paste_flag}",
                        &paste,
                        &refuse,
                        ";",
                    ]);
                } else {
                    args.extend(["paste-buffer", flags, "-b", &buffer, "-t", "%0", ";"]);
                }
            }
            Action::Resize {
                seq, cols, rows, ..
            } => {
                pane.consume(*seq)?;
                size = [cols.to_string(), rows.to_string()];
                args.extend(["resize-window", "-t", "%0", "-x", &size[0]]);
                args.extend(["-y", &size[1], ";"]);
            }
            Action::Scroll {
                seq, lines, x, y, ..
            } => {
                pane.consume(*seq)?;
                let up = *lines < 0;
                let button = if up { 64 } else { 65 };
                let wheel = format!("\x1b[<{button};{};{}M", x + 1, y + 1);
                bytes = wheel.repeat(lines.unsigned_abs().into()).into_bytes();
                // tmux looks at the modes as it delivers: the browser's frame may be old.
                paste = format!("paste-buffer {} -b {buffer} -t %0", pane.key_flags);
                refuse = format!("delete-buffer -b {buffer}");
                let key = if up { "PageUp" } else { "PageDown" };
                page = format!("send-keys -t %0 {key}");
                args.extend(["load-buffer", "-b", &buffer, "-", ";"]);
                args.extend(["if-shell", "-F", "-t", "%0", WHEEL, &paste, &refuse, ";"]);
                args.extend(["if-shell", "-F", "-t", "%0", PAGE, &page, ";"]);
            }
            _ => {}
        }
        let framed = matches!(
            action,
            Action::View { .. }
                | Action::Type { .. }
                | Action::Paste { .. }
                | Action::Resize { .. }
                | Action::Scroll { .. }
        );
        if framed {
            args.extend(["display-message", "-p", "-t", "%0", frame::META, ";"]);
            args.extend(["capture-pane", "-ep", "-t", "%0", ";"]);
        }
        args.extend(["capture-pane", "-pJ", "-t", "%0"]);
        authorised(server, login)?;
        let output = tmux(&pane.id, Path::new("/"), args, bytes, None).await?;
        authorised(server, login)?;
        let mut said = if framed {
            if output.starts_with("paste-refused\n") {
                return Err(conflict("paste mode changed; nothing pasted"));
            }
            frame::frame(&output).ok_or_else(|| conflict("could not read the terminal"))?
        } else {
            json!({"screen": scrub::foreign(output.trim_end(), true)})
        };
        said["result"] = "ok".into();
        said["pane"] = pane.id.as_str().into();
        said["program"] = pane.program.as_str().into();
        said["seq"] = pane.seq.load(Relaxed).into();
        Ok((StatusCode::OK, said))
    }
}

/// A program that follows the mouse and reads SGR reports, and no tmux mode over it.
const WHEEL: &str = "#{&&:#{==:#{pane_in_mode},0},#{&&:#{mouse_any_flag},#{mouse_sgr_flag}}}";
/// A full screen program without the mouse. A flag that tmux does not know allows nothing.
const PAGE: &str = concat!(
    "#{&&:#{==:#{pane_in_mode},0},",
    "#{&&:#{alternate_on},#{==:#{mouse_any_flag},0}}}",
);
const HISTORY: usize = 1024 * 1024;

/// Up to 1000 lines above the screen, and the screen, wrapped lines joined so that a
/// credential in one is seen whole.
async fn history(id: &str) -> Result<String, Refusal> {
    let args = vec![
        "display-message",
        "-p",
        "-t",
        "%0",
        "#{alternate_on}",
        ";",
        "capture-pane",
        "-pJ",
        "-S",
        "-1000",
        "-t",
        "%0",
    ];
    let output = tmux(id, Path::new("/"), args, vec![], None).await?;
    let text = output
        .strip_prefix("0\n")
        .ok_or_else(|| conflict("a full screen program has no history here"))?;
    let history = scrub::foreign(text.trim_end(), true);
    if history.len() > HISTORY {
        return Err(conflict("the history is too large to show"));
    }
    Ok(history)
}

impl Pane {
    /// Takes the number before anything is sent, so that a lost reply cannot type twice.
    fn consume(&self, seq: u32) -> Result<(), Refusal> {
        if seq != self.seq.load(Relaxed) {
            return Err(conflict("the terminal has changed; read it again"));
        }
        let next = seq
            .checked_add(1)
            .ok_or_else(|| conflict("too many inputs"))?;
        self.seq.store(next, Relaxed);
        Ok(())
    }

    async fn open(
        server: &Server,
        login: &Known,
        project: &str,
        program: &str,
        slot: u8,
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
            "start-server",
            ";",
            "set-option",
            "-g",
            "default-terminal",
            "tmux-256color",
            ";",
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
        // Newer tmux renders keyboard control bytes as printable text unless
        // -S is set. Ask the private server once, without a version guess or
        // another process. Clipboard text stays on its guarded -p path.
        args.extend([
            program,
            ";",
            "list-commands",
            "-F",
            "#{command_list_usage}",
            "paste-buffer",
        ]);
        authorised(server, login)?;
        let started = tmux(&id, &root, args, Vec::new(), home).await?;
        let (identity, usage) = started.split_once('\n').unwrap_or((&started, ""));
        let raw = usage
            .strip_prefix("[-")
            .and_then(|s| s.split_once(']'))
            .is_some_and(|(flags, _)| flags.contains('S'));
        let server = identity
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
            slot,
            server,
            key_flags: if raw { "-drS" } else { "-dr" },
            directory,
            limits: expected,
            seq: AtomicU32::new(0),
            turn: Mutex::default(),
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
            // More than the largest viewport with a colour in every cell.
            if bytes.len() + part.len() > 4 * 1024 * 1024 {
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
