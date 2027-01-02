//! Terminals that a web server of this user opened, each a single pane, and no other one.
//! No browser-supplied paths, tmux addresses, command names or arguments. A line is stdin,
//! never an argument or a format. They belong to the user, as everything here does: each
//! login that may use terminals has all of them, and the next server takes them over.
pub mod apps;
mod frame;

use super::{
    Server,
    act::{self, Done},
    hex,
    http::Refusal,
    login::Known,
    random, talk,
};
use crate::session;
use hyper::StatusCode;
use oms_core::{
    billing,
    process::{self, End, Spec},
    projects::registry::{self, Presence},
    resources,
    runs::together,
    scrub,
    store::Store,
    types::ProcessId,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, MutexGuard, PoisonError,
        atomic::{AtomicI64, AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex, Semaphore, watch},
    time::timeout,
};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Open {
        program: String,
        #[serde(default)]
        check_plan: bool,
        /// Another one of a CLI, also while one runs.
        #[serde(default)]
        fresh: bool,
        /// Which of the shells, 1 to 48; none is the first. A `null` is not none.
        #[serde(default, deserialize_with = "given")]
        slot: Option<u8>,
    },
    /// Reconnect to an existing terminal, never create one from a URL.
    Attach {
        program: String,
        reference: String,
        #[serde(default)]
        check_plan: bool,
    },
    /// The shells that are open in the project.
    Shells {},
    Close {
        pane: String,
        seq: u32,
    },
    /// Ends an app and its terminal. The page asks the user first.
    End {
        program: String,
        reference: String,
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
    /// Of two devices on one terminal the one that types has the size. It is no input, so it
    /// takes no number from the other.
    Resize {
        pane: String,
        cols: u16,
        rows: u16,
    },
    /// What a terminal has shown, also what has left the screen, as plain text.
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

fn referred(reference: &str) -> bool {
    reference.len() == 24 && reference.bytes().all(|c| c.is_ascii_hexdigit())
}

impl Action {
    pub fn check(&self) -> Result<(), Refusal> {
        match self {
            Self::Open {
                program,
                slot,
                check_plan,
                fresh,
            } if match program.as_str() {
                "shell" => {
                    !check_plan && !fresh && slot.is_none_or(|n| (1..=MOST).contains(&n.into()))
                }
                "claude" | "codex" | "agy" => slot.is_none(),
                _ => false,
            } =>
            {
                Ok(())
            }
            Self::Attach {
                program,
                reference,
                check_plan,
            } if (apps::known(program).is_some() || program == "shell" && !check_plan)
                && referred(reference) =>
            {
                Ok(())
            }
            Self::End { program, reference }
                if apps::known(program).is_some() && referred(reference) =>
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
                "choose a program (only a shell has a slot, 1 to 48)",
            )),
        }
    }
}

/// Terminals at a time, those of an earlier server included.
const MOST: usize = 48;

pub struct Panes {
    /// Held to look one up, add or drop it, never while tmux is asked.
    all: std::sync::Mutex<Vec<Arc<Pane>>>,
    /// One opens at a time, so that no slot gets two and their number stays bounded.
    opening: Semaphore,
    /// The apps as the pages were last told of them.
    told: std::sync::Mutex<Value>,
}

impl Default for Panes {
    fn default() -> Self {
        Self {
            all: Default::default(),
            opening: Semaphore::new(1),
            told: Default::default(),
        }
    }
}

struct Pane {
    id: String,
    project: String,
    program: String,
    slot: u8,
    server: ProcessId,
    /// The process that the terminal was opened with.
    root: i32,
    /// The app in it, its own or one that somebody started in the shell.
    app: std::sync::Mutex<Option<apps::App>>,
    /// What an app was first asked here, for the title of one that gives itself none.
    asked: std::sync::OnceLock<String>,
    key_flags: &'static str,
    directory: (u64, u64),
    root_dir: PathBuf,
    board_seen: AtomicI64,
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

    /// Takes over the terminals of an earlier server that still run, so that a restart loses
    /// none. Each is asked what it is; nothing was written down for it.
    pub async fn adopt(&self, store: &Store) {
        let Ok(known) = registry::load(store) else {
            return;
        };
        let projects: Vec<_> = known
            .entries()
            .filter(|p| !p.archived && known.presence(p) == (Presence::Here, false))
            .filter_map(|p| {
                let root = p.root.as_deref()?;
                Some((directory(root).ok()?, p.id.clone(), root.to_path_buf()))
            })
            .collect();
        let sockets = std::fs::read_dir(session::sockets());
        let ids: Vec<_> = sockets
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|s| {
                let id = s
                    .file_name()
                    .to_str()?
                    .strip_prefix("oms-web-")?
                    .to_string();
                (id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())).then_some(id)
            })
            .take(1024)
            .collect();
        let mut found = Vec::new();
        for some in ids.chunks(8) {
            let asked = together(some.iter().map(|id| Pane::running(id, &projects))).await;
            found.extend(asked.into_iter().flatten());
        }
        found.sort_by_key(|(created, _)| *created);
        let beyond = found.len().saturating_sub(MOST);
        if !found.is_empty() {
            let shown = found.len() - beyond;
            eprintln!(
                "oms web: {shown} terminals that still ran are shown again, {beyond} older ones are not"
            );
        }
        {
            let mut all = self.live();
            for (_, mut pane) in found.into_iter().skip(beyond) {
                if pane.program == "shell" {
                    let shells = |p: &&Arc<Pane>| p.project == pane.project && p.program == "shell";
                    pane.slot = all.iter().filter(shells).count() as u8 + 1;
                }
                all.push(Arc::new(pane));
            }
        }
        self.look(store).await;
        let all = self.live().clone();
        for some in all.chunks(8) {
            together(some.iter().map(|p| p.sync_board(store, true))).await;
        }
    }

    /// The apps, for the sidebar. These references are not terminal input handles.
    pub(super) fn programs(&self) -> Vec<Value> {
        let all = self.live();
        let rows = all.iter().filter_map(|p| {
            let app = p.app();
            let program = match &app {
                Some(app) => app.program,
                None if p.program == "shell" => "shell",
                None => apps::known(&p.program)?,
            };
            let (mut title, state) = app.map_or_else(Default::default, |a| (a.title, a.state));
            if title.is_empty() && p.program != "shell" {
                title = p.asked.get().cloned().unwrap_or_default();
            }
            let mut row = json!({
                "project": p.project,
                "program": program,
                "reference": &p.id[..24],
                "title": title,
                "state": state.unwrap_or("unknown"),
                "shell": p.program == "shell",
            });
            if p.program == "shell" {
                row["slot"] = p.slot.into();
            }
            Some(row)
        });
        rows.collect()
    }

    /// Asks every terminal what runs in it, and says whether that is other than before.
    pub async fn look(&self, store: &Store) -> bool {
        let all = self.live().clone();
        for some in all.chunks(8) {
            let titles: Vec<_> = together(some.iter().map(|p| async move {
                let before = p.board_label();
                p.look().await;
                let after = p.board_label();
                (p, before != after)
            }))
            .await;
            for (p, title_changed) in titles {
                p.sync_board(store, title_changed).await;
            }
        }
        let now = json!(self.programs());
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        let other = *told != now;
        *told = now;
        other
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
        let here = |p: &Pane| p.project == project;
        if matches!(action, Action::Shells {}) {
            let all = self.live();
            let mut shells: Vec<_> = all
                .iter()
                .filter(|p| here(p) && p.program == "shell")
                .collect();
            shells.sort_by_key(|p| p.slot);
            let shells: Vec<_> = shells
                .iter()
                .map(|p| json!({"pane": p.id, "slot": p.slot, "seq": p.seq.load(Relaxed)}))
                .collect();
            return Ok((StatusCode::OK, json!({"result": "ok", "shells": shells})));
        }
        let ours = |p: &&Arc<Pane>| {
            here(p)
                && match action {
                    Action::Open { program, slot, .. } => {
                        p.program == *program && p.slot == slot.unwrap_or(1)
                    }
                    Action::Attach {
                        program, reference, ..
                    }
                    | Action::End { program, reference } => {
                        p.program == *program && p.id.starts_with(reference)
                    }
                    Action::Shells {} => false,
                    Action::Close { pane, .. } => p.program == "shell" && p.id == *pane,
                    Action::View { pane }
                    | Action::History { pane }
                    | Action::Scroll { pane, .. }
                    | Action::Paste { pane, .. }
                    | Action::Type { pane, .. }
                    | Action::Resize { pane, .. } => p.id == *pane,
                }
        };
        // Of several of one CLI, the last.
        let found = || self.live().iter().rev().find(ours).cloned();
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
        let another = matches!(action, Action::Open { fresh: true, .. });
        let (pane, fresh) = match (found().filter(|_| !another), action) {
            (Some(pane), _) => (pane, false),
            (None, Action::Open { program, slot, .. }) => {
                let _one = self
                    .opening
                    .try_acquire()
                    .map_err(|_| Refusal::busy("another terminal is being opened"))?;
                // It may have been the same one.
                if let Some(pane) = found().filter(|_| !another) {
                    (pane, false)
                } else {
                    if self.live().len() >= MOST {
                        return Err(Refusal::busy(
                            "48 terminals are open; exit one of them first",
                        ));
                    }
                    let slot = slot.unwrap_or(1);
                    let pane = Pane::open(server, login, project, program, slot).await?;
                    let pane = Arc::new(pane);
                    self.live().push(pane.clone());
                    pane.sync_board(&server.manager.store, true).await;
                    server.tail.board();
                    (pane, true)
                }
            }
            _ => return Err(Refusal::missing("terminal not open here")),
        };
        // Two devices look at one terminal: each waits for a look of the other, but no
        // keystrokes wait behind a stalled disk. Other terminals go on.
        let _turn = timeout(Duration::from_millis(300), pane.turn.lock())
            .await
            .map_err(|_| Refusal::busy("another request to this terminal is under way"))?;
        // Do not send input meant for a replacement checkout into the old process.
        if !fresh && !matches!(action, Action::View { .. } | Action::History { .. }) {
            let root = act::root(server, project)?;
            let cfg = act::settings()?;
            // Limits are for what is opened anew, as with Pi.
            if directory(&root)? != pane.directory || !cfg.tmux {
                return Err(conflict(
                    "the project or its settings changed; check the terminal on the host",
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
        if let Action::Close { .. } | Action::End { .. } = action {
            // Only a pane that a web server created. Check the recorded process again, and check the
            // server on the socket in the very same tmux command that closes the pane.
            authorised(server, login)?;
            if !process::is_alive(&pane.server) {
                return Err(Refusal::missing("terminal not open here"));
            }
            if let Action::Close { seq, .. } = action {
                pane.consume(*seq)?;
            }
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
            self.live().retain(|p| p.id != pane.id);
            let _ = oms_core::board::release(
                &server.manager.store,
                &pane.root_dir,
                &pane.board_owner(),
                None,
            )
            .await;
            server.tail.board();
            authorised(server, login)?;
            return Ok((StatusCode::OK, json!({"result":"closed", "pane":pane.id})));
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
                let words = data.trim();
                let whole = matches!(action, Action::Paste { .. }) || data.ends_with('\r');
                // Only for the one that names no session. What it asks for at a sign-in is no title.
                let asks = || pane.app().is_some_and(|a| a.state == Some("asking"));
                let nameless = pane.program == "agy";
                if nameless
                    && whole
                    && words.len() > 1
                    && !words.starts_with(['/', '\x1b'])
                    && !asks()
                {
                    let line = words.lines().next().unwrap_or_default();
                    pane.asked.get_or_init(|| apps::short(line));
                }
                args.extend(["load-buffer", "-b", &buffer, "-", ";"]);
                // -p makes tmux add the delimiters only if the application requested them,
                // even on releases too old to expose bracket_paste_flag to the browser.
                let clipboard = matches!(action, Action::Paste { .. });
                let flags = if clipboard { "-dpr" } else { pane.key_flags };
                let alone = pane.program != "shell" && clipboard;
                if !alone
                    && (data.contains("\x1b[200~") || clipboard && data.contains(['\n', '\t']))
                {
                    // The foreground program may have changed since the browser's last frame.
                    // Never deliver a wrapped paste as ordinary keystrokes (possibly Enter).
                    // An app has the terminal to itself, and takes a line feed as a new line.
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
            Action::Resize { cols, rows, .. } => {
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
    fn board_owner(&self) -> String {
        format!("web-pane-{}", &self.id[..24])
    }

    fn board_label(&self) -> Option<String> {
        let raw = self
            .app()
            .map(|a| a.title)
            .filter(|t| !t.is_empty())
            .or_else(|| self.asked.get().cloned())
            .or_else(|| (self.program == "shell").then(|| format!("Shell {}", self.slot)))?;
        let redacted = scrub::redact(&raw);
        let cleaned: String = redacted.chars().filter(|c| !c.is_control()).collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            return None;
        }
        let capped = scrub::head(trimmed, oms_core::board::MAX_LABEL_BYTES).trim();
        if capped.is_empty() || scrub::redact(capped) != capped {
            return None;
        }
        Some(capped.to_owned())
    }

    async fn sync_board(&self, store: &Store, force: bool) {
        let now = oms_core::now();
        let last = self.board_seen.load(Relaxed);
        if !force && last > 0 && now - last < 600 {
            return;
        }
        let res = oms_core::board::join(
            store,
            &self.root_dir,
            oms_core::board::ParticipantInput {
                owner: self.board_owner(),
                program: self.program.clone(),
                label: self.board_label(),
                process: Some(self.server.clone()),
            },
        )
        .await;
        if res.is_ok() {
            self.board_seen.store(now, Relaxed);
        }
    }

    fn app(&self) -> Option<apps::App> {
        let app = self.app.lock().unwrap_or_else(PoisonError::into_inner);
        app.clone()
    }

    async fn look(&self) {
        let found = match apps::known(&self.program) {
            Some(program) => Some((program, self.root)),
            None => apps::front(self.root),
        };
        let mut app = None;
        if let Some((program, pid)) = found {
            let args = vec!["display-message", "-p", "-t", "%0", "#{pane_title}"];
            let title = tmux(&self.id, Path::new("/"), args, Vec::new(), None).await;
            // One that does not answer now is what it was.
            let Ok(title) = title else { return };
            app = Some(apps::App::read(program, pid, title.trim()));
        }
        *self.app.lock().unwrap_or_else(PoisonError::into_inner) = app;
    }

    /// Takes the number before anything is sent, so that a lost reply cannot type twice.
    fn consume(&self, seq: u32) -> Result<(), Refusal> {
        if seq != self.seq.load(Relaxed) {
            // Another device was first. Nothing was sent, which no other refusal here says.
            let why = "the terminal has changed; read it again";
            return Err(Refusal::new(StatusCode::CONFLICT, "moved", why));
        }
        let next = seq
            .checked_add(1)
            .ok_or_else(|| conflict("too many inputs"))?;
        self.seq.store(next, Relaxed);
        Ok(())
    }

    /// One that still runs, and when it was opened. Its server says by its own arguments that
    /// a web server opened it, and with what; its folder must be that of a project.
    async fn running(id: &str, projects: &[((u64, u64), String, PathBuf)]) -> Option<(u64, Self)> {
        let format = "#{pid} #{session_created} #{pane_pid} #{pane_id}";
        let mut args = vec!["list-panes", "-a", "-F", format, ";"];
        args.extend(USAGE);
        let said = tmux(id, Path::new("/"), args, Vec::new(), None)
            .await
            .ok()?;
        let (one, usage) = said.split_once('\n')?;
        let [pid, created, root, "%0"] = one.split(' ').collect::<Vec<_>>()[..] else {
            return None;
        };
        // A second pane would be somebody's own doing.
        if usage.starts_with(pid) {
            return None;
        }
        let server = process::identify(pid.parse().ok().filter(|n| *n > 0)?)?;
        let line = std::fs::read_to_string(format!("/proc/{pid}/cmdline")).ok()?;
        let socket = format!("oms-web-{id}");
        line.split('\0').find(|a| *a == socket)?;
        let mut rest = line.split('\0').skip_while(|a| *a != "--web-pane").skip(1);
        let mut program = rest.next()?;
        if program == "--expected-limits" {
            program = rest.nth(1)?;
        }
        if program != "shell" {
            apps::known(program)?;
        }
        let directory = directory(Path::new(&format!("/proc/{pid}/cwd"))).ok()?;
        let (_, project, root_dir) = projects.iter().find(|(at, _, _)| *at == directory)?;
        let pane = Self {
            id: id.to_string(),
            project: project.clone(),
            program: program.to_string(),
            slot: 1,
            root: root.parse().ok()?,
            app: Default::default(),
            asked: Default::default(),
            key_flags: key_flags(usage),
            directory,
            root_dir: root_dir.clone(),
            board_seen: AtomicI64::new(0),
            seq: AtomicU32::new(0),
            turn: Mutex::default(),
            // It may have ended meanwhile, and its number be that of another.
            server: Some(server).filter(process::is_alive)?,
        };
        Some((created.parse().ok()?, pane))
    }

    async fn open(
        server: &Server,
        login: &Known,
        project: &str,
        program: &str,
        slot: u8,
    ) -> Result<Self, Refusal> {
        let root_dir = act::root(server, project)?;
        let root = root_dir.as_path();
        let directory = directory(root)?;
        let cfg = act::settings()?;
        if !cfg.tmux {
            return Err(conflict("terminals need tmux; tmux = false turns them off"));
        }
        resources::preflight(root, cfg.resources).map_err(act::refused)?;
        let home = if program == "shell" {
            None
        } else {
            let account = cfg.login(program)?;
            server.manager.check_interactive(program, root).map_err(|_| {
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
            "#{pid} #{pane_pid} #{pane_id}",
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
        let expected = cfg.resources.map(session::policy_id);
        if let Some(expected) = &expected {
            args.extend(["--expected-limits", expected])
        }
        args.extend([program, ";"]);
        args.extend(USAGE);
        authorised(server, login)?;
        let started = tmux(&id, root, args, Vec::new(), home).await?;
        let (identity, usage) = started.split_once('\n').unwrap_or((&started, ""));
        let (server, root) = identity
            .trim()
            .strip_suffix(" %0")
            .and_then(|s| s.split_once(' '))
            .and_then(|(server, root)| Some((server.parse().ok()?, root.parse().ok()?)))
            .filter(|(server, _)| *server > 0)
            .and_then(|(server, root)| Some((process::identify(server)?, root)))
            .ok_or_else(|| conflict("the terminal did not stay open"))?;
        Ok(Self {
            id,
            project: project.to_string(),
            program: program.to_string(),
            slot,
            server,
            root,
            app: Default::default(),
            asked: Default::default(),
            key_flags: key_flags(usage),
            directory,
            root_dir,
            board_seen: AtomicI64::new(0),
            seq: AtomicU32::new(0),
            turn: Mutex::default(),
        })
    }
}

/// Newer tmux renders keyboard control bytes as printable text unless -S is set. Ask the
/// private server once, without a version guess or another process. Clipboard text stays on
/// its guarded -p path.
const USAGE: [&str; 4] = [
    "list-commands",
    "-F",
    "#{command_list_usage}",
    "paste-buffer",
];

fn key_flags(usage: &str) -> &'static str {
    let flags = usage.strip_prefix("[-").and_then(|s| s.split_once(']'));
    if flags.is_some_and(|(flags, _)| flags.contains('S')) {
        "-drS"
    } else {
        "-dr"
    }
}

// A private server per terminal: even its paste buffer and environment are not
// shared with the next terminal or with an existing Pi or personal tmux server.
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
