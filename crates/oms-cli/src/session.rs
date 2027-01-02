//! Programs for the user's own terminal: Pi with the extension, or a provider's
//! CLI on one account. Inside tmux, so that closing the terminal ends nothing and
//! every device that logs in here reaches the same one.
use clap::{Args, CommandFactory};
use oms_core::{
    billing,
    config::{Config, Paths, Resources},
    provider::Kind,
    remote,
    types::{Failure, FailureKind, Result},
};
use std::{
    ffi::{OsStr, OsString},
    io::IsTerminal,
    os::unix::{ffi::OsStrExt, fs::MetadataExt, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
};

/// Which session to open. Without any of these: the one of this directory, also
/// while another terminal shows it, or a new one if there is none. Inside a Git
/// worktree the directory is its top, wherever in it you are.
#[derive(Args, Default)]
pub struct Open {
    /// Start another session beside the one of this directory.
    #[arg(long, conflicts_with_all = ["session", "view", "takeover"])]
    new: bool,
    /// Open this session, wherever you are; `oms sessions` lists them.
    #[arg(long, value_name = "NAME")]
    session: Option<String>,
    /// Only look: keys do nothing there, and the size of this terminal changes nothing
    /// (except with tmux 3.0).
    #[arg(long, conflicts_with = "takeover")]
    view: bool,
    /// Detach every other terminal from it.
    #[arg(long)]
    takeover: bool,
    /// How OMS starts itself in the session it made.
    #[arg(long, hide = true)]
    inside: bool,
    /// Refuse a different or missing policy when the pane reloads config.
    #[arg(long, hide = true, requires = "inside")]
    expected_limits: Option<String>,
    #[cfg(feature = "web")]
    #[arg(long, hide = true, requires = "inside")]
    web_pane: bool,
    #[cfg(feature = "web")]
    #[arg(long, hide = true, requires = "inside")]
    console_api: Option<String>,
}

impl Open {
    /// Whether it has to exist already.
    fn existing(&self) -> bool {
        self.session.is_some() || self.view || self.takeover
    }
    pub fn given(&self) -> bool {
        self.new || self.existing()
    }
}

fn on_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Whether a question reaches a person, as far as that can be seen.
pub fn can_ask() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// Becomes Pi, so it returns only when that fails.
pub fn pi(open: &Open) -> Failure {
    // Off a terminal Pi would take its input as a prompt and call a model.
    if !on_terminal() {
        return Failure::invalid(crate::Cli::command().render_help().to_string());
    }
    let start = || {
        let paths = Paths::from_env()?;
        // A broken config must not keep a session from being opened again. It does
        // stop a new one, which before started anyway: it may ask for limits.
        let cfg = Config::load(&paths);
        let wanted = cfg.as_ref().map_or(true, |cfg| cfg.tmux);
        become_kept(wanted, open, "", &["--inside"], || {
            let limits = cfg.as_ref().map_err(Clone::clone)?.resources;
            let mut pi = Command::new("pi");
            #[cfg(feature = "web")]
            if let Some(provider) = open.console_api.as_deref() {
                let cfg = cfg.as_ref().map_err(Clone::clone)?;
                let login = oms_core::provider::pi::console_session(
                    cfg,
                    &paths,
                    &std::env::current_dir()?,
                    provider,
                )?;
                pi = Command::new(
                    Kind::Pi
                        .find(cfg)
                        .ok_or_else(|| Failure::invalid("Pi unavailable"))?,
                );
                for (name, _) in std::env::vars_os() {
                    if name
                        .to_str()
                        .is_some_and(|name| billing::overrides_login(cfg, &login, name))
                    {
                        pi.env_remove(name);
                    }
                }
                pi.envs(billing::login_env(&login, |_| None));
                let id = login
                    .account
                    .pi_provider
                    .as_deref()
                    .ok_or_else(|| Failure::invalid("missing Pi provider"))?;
                pi.args(["--provider", id, "--no-extensions"]);
            }
            pi.arg("-e").arg(extension(&paths)?);
            Ok((pi, limits))
        })
    };
    start().unwrap_or_else(|e| e)
}

fn extension(paths: &Paths) -> Result<std::path::PathBuf> {
    let at = paths.data.join("pi");
    if at.is_dir() {
        Ok(at)
    } else {
        Err(Failure::invalid(
            "the Pi extension is not installed; run scripts/install.sh",
        ))
    }
}

/// Becomes the CLI of an account, logged in as that account.
pub fn account(id: &str, open: &Open, args: &[OsString]) -> Failure {
    let start = || {
        let paths = Paths::from_env()?;
        let cfg = Config::load(&paths)?;
        #[cfg(feature = "web")]
        if open.web_pane {
            if !args.is_empty()
                || !on_terminal()
                || !cfg.tmux
                || open.expected_limits != cfg.resources.map(policy_id)
            {
                return Err(Failure::invalid(
                    "terminal or resource policy changed; open the terminal again",
                ));
            }
            if id == "shell" {
                let mut shell = Command::new("/bin/bash");
                // Let the user's login profile load .bashrc once. Without a
                // profile, use normal interactive startup rather than skipping it.
                if let Some(home) = std::env::var_os("HOME")
                    && [".bash_profile", ".bash_login", ".profile"]
                        .iter()
                        .any(|file| Path::new(&home).join(file).is_file())
                {
                    shell.arg("--login");
                }
                shell.arg("-i").env("HISTFILE", "/dev/null");
                return launch((shell, cfg.resources));
            }
            oms_core::runs::Manager::open(None)?
                .check_interactive(id, &std::env::current_dir()?)?;
        }
        let login = cfg.login(id)?;
        let alone = args.is_empty() && on_terminal();
        let cli = || {
            let program = login.kind.find(&cfg);
            let program =
                program.ok_or_else(|| Failure::invalid(format!("{id} is not installed")))?;
            let mut cli = Command::new(program);
            for (name, _) in std::env::vars_os() {
                if name
                    .to_str()
                    .is_some_and(|n| billing::overrides_login(&cfg, &login, n))
                {
                    cli.env_remove(name);
                }
            }
            if let Some(key) = &login.account.key_env
                && std::env::var_os(key).is_none_or(|v| v.is_empty())
            {
                return Err(Failure::invalid(format!("{id}: {key} is not set")));
            }
            if (login.account.key_env.is_some() || login.account.metered)
                && cfg.billing.require_paid_confirmation
                && !can_ask()
            {
                return Err(Failure::new(
                    FailureKind::BillingBlocked,
                    format!(
                        "{id} is paid per use, so its CLI opens only on the user's own terminal"
                    ),
                ));
            }
            cli.envs(billing::login_env(&login, |name| std::env::var(name).ok()));
            cli.args(args);
            // AGY reports disabled overage on the assumption that the run passes this setting.
            #[cfg(feature = "web")]
            if open.web_pane && login.kind == Kind::Agy {
                cli.args(["--settings", r#"{"useG1Credits":false}"#]);
            }
            if alone && login.kind == Kind::Pi {
                cli.arg("-e").arg(extension(&paths)?);
            }
            Ok((cli, cfg.resources))
        };
        #[cfg(feature = "web")]
        if open.web_pane {
            return launch(cli()?);
        }
        become_kept(cfg.tmux && alone, open, id, &["cli", "--inside", id], cli)
    };
    start().unwrap_or_else(|e| e)
}

/// Becomes the shell that reserves what the command needs and then runs it.
pub fn reserve(require: &[String], command: &[String]) -> Failure {
    match remote::reserved(require, command) {
        Ok(mut command) => failed(&mut command),
        Err(e) => e,
    }
}

fn failed(command: &mut Command) -> Failure {
    let e = command.exec();
    let name = command.get_program().display();
    Failure::invalid(format!("cannot start {name}: {e}"))
}

/// Moving ourselves into a scope is the final step before exec, never attach.
fn launch((mut command, limits): (Command, Option<Resources>)) -> Result<Failure> {
    command.envs(oms_core::projects::output_paths(&std::env::current_dir()?));
    if let Some(limits) = limits {
        oms_core::resources::enter(&mut command, limits)?;
    }
    Ok(failed(&mut command))
}

/// Becomes the program, or a terminal of the tmux session in which this binary, started
/// with `args`, does that. One per directory and account: a second program on the same
/// files is never what opening it again means. `program` also checks what only a start
/// needs, and here, because inside its error would vanish together with the session.
fn become_kept(
    wanted: bool,
    open: &Open,
    label: &str,
    args: &[&str],
    program: impl Fn() -> Result<(Command, Option<Resources>)>,
) -> Result<Failure> {
    let refuse = |text: &str| Err(Failure::invalid(text));
    if open.inside {
        let (command, limits) = program()?;
        if open.expected_limits.is_some() && open.expected_limits != limits.map(policy_id) {
            return refuse("resource limits changed while starting the session; try again");
        }
        if limits.is_none() {
            return Ok(failed(&mut apart(command)));
        }
        // Wait for tmux to place the pane, but don't add a second scope.
        ask(&["list-sessions"]);
        return launch((command, limits));
    }
    if !wanted || !has_tmux() {
        if open.existing() {
            return refuse("sessions need a terminal and tmux, and `tmux = false` turns them off");
        }
        return launch(program()?);
    }
    if open.view && in_our_tmux() {
        return refuse(
            "--view would make this terminal read-only for every session; use it on one outside",
        );
    }
    let here = std::env::current_dir().ok();
    let here = here.and_then(|cwd| Here::find(cwd, label));
    if here.is_none() && open.session.is_none() {
        return refuse("this directory does not exist any more; `oms --session NAME` needs none");
    }
    // Another terminal may be doing the same right now; the name decides who was first.
    for _ in 0..10 {
        let sessions = list();
        let found = match (&open.session, &here) {
            (Some(name), _) => sessions.iter().find(|s| s.info.name == *name),
            (None, Some(here)) if !open.new => here.pick(&sessions, open.existing()),
            _ => None,
        };
        if let Some(session) = found {
            let mut enter = enter(&session.id, open);
            let cwd = here.as_ref().map(|h| h.cwd.as_path());
            let info = &session.info;
            if open.session.is_none() && cwd.is_some_and(|c| Path::new(&info.directory) != c) {
                let line = format!(
                    "joined session {}, which runs in {}",
                    info.name, info.directory
                );
                eprintln!("oms: {line}");
                // Also where the terminal shows tmux, which the line above may be hidden by.
                enter.args([";", "display-message", &line.replace('#', "##")]);
            }
            return Ok(failed(&mut enter));
        }
        let (Some(here), false) = (&here, open.existing()) else {
            let what = open.session.as_deref().unwrap_or("for this directory");
            return refuse(&format!("no session {what}; `oms sessions` lists them"));
        };
        let start = program()?;
        if !on_path(start.0.get_program()) {
            if start.1.is_some() {
                return refuse(&format!(
                    "cannot start {}: not found on PATH",
                    start.0.get_program().display()
                ));
            }
            return launch(start);
        }
        let name = here.free(&sessions);
        match here.create(&name, args, start.1) {
            Ok(id) => return Ok(failed(&mut enter(&id, open))),
            Err(_) if list().iter().any(|s| s.info.name == name) => {}
            Err(e) => return Err(e),
        }
    }
    refuse("other terminals keep opening sessions of this name; try again")
}

/// More open sessions than a person has on purpose; a page opens no further one.
#[cfg(feature = "web")]
const OPENED: usize = 20;

/// Opens Pi in a directory for nobody's terminal yet, unless it is open there and no `fresh`
/// one is asked for: whether it was opened now, and the name of the session.
#[cfg(feature = "web")]
pub fn open_at(dir: &Path, fresh: bool, console_api: Option<&str>) -> Result<(bool, String)> {
    let refuse = |text: &str| Err(Failure::invalid(text));
    let paths = Paths::from_env()?;
    let cfg = Config::load(&paths);
    if !cfg.as_ref().map_or(true, |cfg| cfg.tmux) || !has_tmux() {
        return refuse("sessions need tmux, and `tmux = false` turns them off");
    }
    extension(&paths)?;
    if !on_path(OsStr::new("pi")) {
        return refuse("`pi` is not in the PATH that `oms web` was started with");
    }
    if !std::env::current_exe().is_ok_and(|me| me.is_file()) {
        return refuse("OMS was updated; start `oms web` anew");
    }
    let label = if let Some(provider) = console_api {
        oms_core::provider::pi::console_session(
            cfg.as_ref().map_err(Clone::clone)?,
            &paths,
            dir,
            provider,
        )?
        .id
    } else {
        String::new()
    };
    let Some(here) = Here::find(dir.into(), &label) else {
        return refuse("this directory does not exist any more");
    };
    let open = |sessions: &[Session]| here.pick(sessions, false).map(|s| s.info.name.clone());
    let sessions = list();
    if !fresh && let Some(name) = open(&sessions) {
        return Ok((false, name));
    }
    if sessions.len() >= OPENED {
        return Err(Failure::invalid(format!(
            "{OPENED} sessions are open already; close one, `oms sessions` lists them"
        )));
    }
    let name = here.free(&sessions);
    let args: &[&str] = if let Some(provider) = console_api {
        &["--inside", "--console-api", provider]
    } else {
        &["--inside"]
    };
    match here.create(&name, args, cfg?.resources) {
        Ok(_) => Ok((true, name)),
        // No other one stands in for a new one.
        Err(e) if fresh => Err(e),
        // A terminal may have been first.
        Err(e) => open(&list()).map(|name| (false, name)).ok_or(e),
    }
}

/// A server of its own: options set here do not reach the user's sessions.
fn tmux() -> Command {
    let mut tmux = Command::new("tmux");
    tmux.args(["-L", "oms"]);
    tmux
}

/// What it answers. `-u` because it writes `_` for letters a plain locale does not know.
fn ask(args: &[&str]) -> String {
    let out = tmux().arg("-u").args(args).output();
    out.map(|o| text(&o.stdout)).unwrap_or_default()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Where tmux has the sockets of this user.
pub fn sockets() -> std::path::PathBuf {
    let dir = std::env::var_os("TMUX_TMPDIR").filter(|d| !d.is_empty());
    let dir = Path::new(dir.as_deref().unwrap_or(OsStr::new("/tmp")));
    dir.join(format!("tmux-{}", rustix::process::getuid().as_raw()))
}

/// Whether a tmux socket is that of our server, as `tmux()` reaches it.
pub fn is_ours(socket: &Path) -> bool {
    let real = |p: &Path| std::fs::canonicalize(p).ok();
    real(&sockets().join("oms")).is_some_and(|o| real(socket) == Some(o))
}

fn in_our_tmux() -> bool {
    let socket = std::env::var("TMUX").unwrap_or_default();
    is_ours(Path::new(socket.split(',').next().unwrap_or_default()))
}

/// tmux gives each pane a systemd scope, and systemd ends a whole scope when the
/// kernel kills one process in it for lack of memory: one greedy build or training
/// would take Pi and every agent along. In a scope that goes on only that one ends.
/// Where systemd is missing, or too old to do that, this changes nothing.
fn apart(direct: Command) -> Command {
    let scope = || {
        let mut scope = Command::new("systemd-run");
        scope.args(["--user", "--scope", "--quiet", "--collect"]);
        scope.args(["--property=OOMPolicy=continue", "--"]);
        scope
    };
    // tmux starts a program first and moves it into that scope after, which would take it
    // back out of this one. It answers nothing until it has done that.
    ask(&["list-sessions"]);
    let mut probe = scope();
    probe.arg("true").stdin(Stdio::null());
    probe.stdout(Stdio::null()).stderr(Stdio::null());
    if !probe.status().is_ok_and(|s| s.success()) {
        return direct;
    }
    let mut kept = scope();
    kept.arg(direct.get_program()).args(direct.get_args());
    for (name, value) in direct.get_envs() {
        match value {
            Some(value) => kept.env(name, value),
            None => kept.env_remove(name),
        };
    }
    kept
}

fn has_tmux() -> bool {
    let mut look = Command::new("tmux");
    look.arg("-V").stdout(Stdio::null()).stderr(Stdio::null());
    look.status().is_ok_and(|s| s.success())
}

fn on_path(program: &OsStr) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    Path::new(program).is_absolute()
        || std::env::split_paths(&path).any(|dir| dir.join(program).is_file())
}

pub(crate) fn policy_id(limits: Resources) -> String {
    oms_core::cache::name("limits", &[&format!("{limits:?}")])
}

/// Where a session belongs.
struct Here {
    cwd: std::path::PathBuf,
    /// The directory and the account: the top of the Git worktree, else this directory.
    /// Its number stays with it when it is renamed, and no other gets that while a
    /// program works in it.
    place: String,
    name: String,
    /// This directory itself, as sessions were keyed before they belonged to a worktree.
    own: String,
    own_name: String,
}

impl Here {
    fn find(cwd: std::path::PathBuf, label: &str) -> Option<Self> {
        let key = |dir: &Path| -> Option<String> {
            let at = std::fs::metadata(dir).ok()?;
            Some(format!("{}:{}:{label}", at.dev(), at.ino()))
        };
        let own = key(&cwd)?;
        // A repository of the home directory, such as one of dotfiles, is no project.
        let home = std::env::var_os("HOME").and_then(|h| key(Path::new(&h)));
        let top = worktree(&cwd).and_then(|top| Some((key(&top)?, name(&top, label))));
        let top = top.filter(|(place, _)| Some(place) != home.as_ref());
        let (place, top_name) = top.unwrap_or_else(|| (own.clone(), name(&cwd, label)));
        Some(Self {
            place,
            name: top_name,
            own,
            own_name: name(&cwd, label),
            cwd,
        })
    }

    /// The last used session of this place, and one with nothing but the user's shells left
    /// only if `ended`. One of the worktree comes before one of only this directory.
    /// Versions before places stored none: there name and path count.
    fn pick<'a>(&self, sessions: &'a [Session], ended: bool) -> Option<&'a Session> {
        let numbered = |rest: &str| rest.is_empty() || rest.starts_with('+');
        let rank = |s: &Session| {
            if s.place.is_empty() {
                let named = s.info.name.strip_prefix(&*self.own_name);
                let named = named.is_some_and(numbered);
                (named && Path::new(&s.info.directory) == self.cwd).then_some(2)
            } else if s.place == self.place {
                Some(0)
            } else {
                (s.place == self.own).then_some(1)
            }
        };
        let mine = sessions.iter().filter_map(|s| Some((rank(s)?, s)));
        let mine = mine.filter(|(_, s)| ended || !s.ended);
        mine.min_by_key(|(rank, s)| (s.ended, *rank))
            .map(|(_, s)| s)
    }

    /// A name that no session has, this one's if possible.
    fn free(&self, sessions: &[Session]) -> String {
        let taken = |name: &String| sessions.iter().any(|s| s.info.name == *name);
        let more = (2..).map(|n| format!("{}+{n}", self.name));
        let mut names = std::iter::once(self.name.clone()).chain(more);
        names.find(|n| !taken(n)).expect("a free number exists")
    }

    /// Starts this binary with `args` in a new session and returns tmux's id of it.
    fn create(&self, name: &str, args: &[&str], limits: Option<Resources>) -> Result<String> {
        oms_core::resources::preflight(&self.cwd, limits)?;
        let wrong = |e: String| Failure::invalid(format!("cannot start a session: {e}"));
        let me = std::env::current_exe().map_err(|e| wrong(e.to_string()))?;
        // Only for the list. A `;` at the end of an argument would end the command.
        let mut directory = self.cwd.clone().into_os_string().into_encoded_bytes();
        if directory.last() == Some(&b';') {
            directory.insert(directory.len() - 1, b'\\');
        }
        let target = format!("={name}:");
        let mut new = tmux();
        new.args(["start-server", ";", "set-option", "-g"])
            .args(["update-environment", &environment(), ";"])
            // For keys such as Shift+Enter; older versions do not know these.
            .args(["set-option", "-gq", "extended-keys", "on", ";"])
            .args(["set-option", "-gq", "extended-keys-format", "csi-u", ";"])
            // The directory is that of tmux itself: `-c` would expand a `#` in it.
            .args(["new-session", "-dP", "-F", "#{session_id}", "-s", name]);
        // Some terminals do not tell it.
        if let Ok(size) = rustix::termios::tcgetwinsize(std::io::stdout())
            && size.ws_col > 0
            && size.ws_row > 0
        {
            new.args(["-x", &size.ws_col.to_string()]);
            new.args(["-y", &size.ws_row.to_string()]);
        }
        new.arg(me).args(args);
        if let Some(r) = limits {
            new.arg("--expected-limits").arg(policy_id(r));
        }
        new.args([";", "set-option", "-t", &target, "@oms-place", &self.place]);
        new.args([";", "set-option", "-t", &target, "@oms-dir"]);
        new.arg(OsStr::from_bytes(&directory));
        new.args([";", "set-option", "-Ft", &target, "@oms-pane", "#{pane_id}"]);
        let out = new.current_dir(&self.cwd).output();
        let out = out.map_err(|e| wrong(e.to_string()))?;
        let (id, said) = (text(&out.stdout), text(&out.stderr));
        // With an id the program runs, so it must be seen whatever went wrong after that.
        if id.is_empty() {
            Err(wrong(said.trim().into()))
        } else {
            Ok(id.trim().into())
        }
    }
}

/// The top of the Git worktree this directory is in. A submodule is a repository of its own.
fn worktree(cwd: &Path) -> Option<std::path::PathBuf> {
    let mut git = Command::new("git");
    git.args(["rev-parse", "--show-toplevel"]).current_dir(cwd);
    let out = git
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let top = out.stdout.strip_suffix(b"\n")?;
    (out.status.success() && !top.is_empty()).then(|| OsStr::from_bytes(top).into())
}

/// The names tmux takes over from this process. The server would hand out those it was
/// started with, so they are named too: what is not set here is then unset there.
fn environment() -> String {
    let server = ask(&["show-environment", "-g"]);
    let server = server.lines().filter_map(|l| Some(l.split_once('=')?.0));
    let mut names: Vec<_> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .chain(server.map(Into::into))
        .filter(|n| n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .filter(|n| !matches!(n.as_str(), "_" | "PWD" | "OLDPWD" | "SHLVL" | "TERM"))
        .collect();
    // tmux refuses a command of 16 KiB. The longest names are those that programs make up.
    names.sort_by_key(|n| (n.len(), n.clone()));
    names.dedup();
    let mut size = 0;
    names.retain(|n| {
        size += n.len() + 1;
        size < 10_000
    });
    names.join(" ")
}

/// tmux reads `.` and `:` in a target as separators.
fn name(cwd: &Path, label: &str) -> String {
    let dir = cwd.file_name().unwrap_or(OsStr::new("root"));
    let keep = |c: char| {
        if c.is_alphanumeric() || "-_".contains(c) {
            c
        } else {
            '-'
        }
    };
    let mut name: String = dir.to_string_lossy().chars().map(keep).collect();
    if !label.is_empty() {
        name = format!("{name}@{label}");
    }
    name
}

struct Session {
    /// tmux's own, which a new name does not change.
    id: String,
    place: String,
    /// The program is gone, and only what the user opened beside it is left.
    ended: bool,
    /// Where the program was started; versions before did not note it.
    #[cfg(feature = "web")]
    pane: String,
    /// What others see of it: `terminals` show it now, and somebody last typed
    /// there at `used_at`.
    info: oms_core::projects::Session,
}

/// All sessions of this user, the last used first.
pub fn sessions() -> Vec<oms_core::projects::Session> {
    list().into_iter().map(|s| s.info).collect()
}

/// A session in which a program still runs, as the web tells it.
#[cfg(feature = "web")]
pub struct Terminal {
    pub name: String,
    pub directory: String,
    /// tmux's id of the pane that the program was started in.
    pub pane: String,
    /// Opened for Pi and not for the CLI of an account.
    pub pi: bool,
}

#[cfg(feature = "web")]
pub fn terminals() -> Vec<Terminal> {
    let one = |s: Session| Terminal {
        name: s.info.name,
        directory: s.info.directory,
        pane: s.pane,
        pi: s.place.is_empty() || s.place.ends_with(':'),
    };
    list().into_iter().filter(|s| !s.ended).map(one).collect()
}

fn list() -> Vec<Session> {
    // Free text comes last: a name may hold spaces, but no colon.
    parse(&ask(&[
        "list-sessions",
        "-F",
        "#{session_id} #{session_attached} #{session_activity} #{@oms-place} #{@oms-pane} \
         #{W:#{P:[#{pane_id}]}} #{session_name}:#{?@oms-dir,#{@oms-dir},#{session_path}}",
    ]))
}

fn parse(list: &str) -> Vec<Session> {
    let row = |line: &str| {
        let mut parts = line.splitn(7, ' ');
        let mut next = || parts.next();
        let (id, terminals, used_at) = (next()?, next()?, next()?);
        let (place, pane, panes) = (next()?, next()?, next()?);
        let (name, directory) = next()?.split_once(':')?;
        Some(Session {
            id: id.into(),
            place: place.into(),
            ended: !pane.is_empty() && !panes.contains(&format!("[{pane}]")),
            #[cfg(feature = "web")]
            pane: pane.into(),
            info: oms_core::projects::Session {
                name: name.into(),
                directory: directory.into(),
                terminals: terminals.parse().ok()?,
                used_at: used_at.parse().ok()?,
            },
        })
    };
    let mut all: Vec<_> = list.lines().filter_map(row).collect();
    all.sort_by_key(|s| std::cmp::Reverse(s.info.used_at));
    all
}

/// tmux gives a window the size of the terminal that was typed in last, and hands
/// the keys of all terminals to the one program, in order.
fn enter(id: &str, open: &Open) -> Command {
    let mut tmux = tmux();
    if in_our_tmux() {
        if open.takeover {
            let this = ask(&["display-message", "-p", "#{client_name}"]);
            let all = ask(&["list-clients", "-t", id, "-F", "#{client_name}"]);
            for other in all.lines().filter(|c| *c != this.trim()) {
                tmux.args(["detach-client", "-t", other, ";"]);
            }
        }
        tmux.args(["switch-client", "-t", id]);
    } else {
        // In the user's own tmux this is one inside the other, rather than a second Pi.
        tmux.env_remove("TMUX");
        tmux.args(["attach-session", "-t", id]);
        tmux.args(open.takeover.then_some("-d"));
        tmux.args(open.view.then_some("-r"));
    }
    tmux
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_used_session_of_this_directory_and_account_is_the_one() {
        // Two without a place, as the version before this one made them, one of which a
        // directory of the same name has, and one where only a shell is left.
        let list = "$0 1 50   [%0] app:/w/app\n$1 0 99   [%1] app:/other/app\n\
                    $2 0 70 1:5: %2 [%2][%9] my own name:/w/a b: c\n$3 0 60 1:5: %3 [%3] x:/w\n\
                    $4 0 90 1:5: %4 [%7] app+2:/w/app\n$5 0 80 1:5:work %5 [%5] app@work:/w/app\n\
                    $6 0 95 1:6: %6 [%6] app+3:/w/app\nnonsense\n";
        let all = parse(list);
        let at = |cwd: &str, place: &str, label: &str| {
            let cwd = Path::new(cwd);
            let (place, name): (String, _) = (place.into(), name(cwd, label));
            let cwd = cwd.into();
            let (own, own_name) = (place.clone(), name.clone());
            let here = Here {
                cwd,
                place,
                name,
                own,
                own_name,
            };
            here.pick(&all, true).map(|s| &*s.id)
        };
        assert_eq!(at("/w/renamed", "1:5:", ""), Some("$2"));
        assert_eq!(at("/w/app", "1:5:work", "work"), Some("$5"));
        assert_eq!(at("/w/app", "1:7:", ""), Some("$0"));
        assert_eq!(at("/other/app", "1:8:", ""), Some("$1"));
        assert_eq!(at("/w/ap", "1:9:", ""), None);

        // In a subdirectory of a worktree: one of the top first, then one of the directory.
        let list = "$7 0 90 1:11: %7 [%7] sub:/w/app/sub\n$8 0 30 1:10: %8 [%8] app:/w/app/sub\n";
        let all = parse(list);
        let here = Here {
            cwd: "/w/app/sub".into(),
            place: "1:10:".into(),
            name: "app".into(),
            own: "1:11:".into(),
            own_name: "sub".into(),
        };
        assert_eq!(here.pick(&all, false).map(|s| &*s.id), Some("$8"));
        assert_eq!(here.pick(&all[..1], false).map(|s| &*s.id), Some("$7"));
        assert_eq!(name(Path::new("/w/my.app:1"), "x"), "my-app-1@x");
    }
}
