//! Programs for the user's own terminal: Pi with the extension, or a provider's
//! CLI on one account. Inside tmux, so that closing the terminal ends nothing and
//! every device that logs in here reaches the same one.
use clap::{Args, CommandFactory};
use oms_core::{
    billing,
    config::{Config, Paths},
    provider::Kind,
    types::{Failure, FailureKind, Result},
};
use std::{
    ffi::{OsStr, OsString},
    io::IsTerminal,
    os::unix::{ffi::OsStrExt, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
};

/// Which session to open. Without any of these: the one of this directory, also
/// while another terminal shows it, or a new one if there is none.
#[derive(Args, Default)]
pub struct Open {
    /// Start another session beside the one of this directory.
    #[arg(long, conflicts_with_all = ["session", "view", "takeover"])]
    new: bool,
    /// Open this session, wherever you are; `oms-v2 sessions` lists them.
    #[arg(long, value_name = "NAME")]
    session: Option<String>,
    /// Only look: keys do nothing there, and the size of this terminal changes nothing.
    #[arg(long, conflicts_with = "takeover")]
    view: bool,
    /// Detach every other terminal from it.
    #[arg(long)]
    takeover: bool,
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
        let mut pi = Command::new("pi");
        pi.arg("-e").arg(extension(&paths)?);
        // A broken config must not keep Pi closed; the first agent reports it.
        let wanted = Config::load(&paths).map_or(true, |cfg| cfg.tmux);
        Ok(become_kept(wanted, open, "", &["--new"], pi))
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
        let login = cfg.login(id)?;
        let program = login.kind.find(&cfg);
        let program = program.ok_or_else(|| Failure::invalid(format!("{id} is not installed")))?;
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
                format!("{id} is paid per use, so its CLI opens only on the user's own terminal"),
            ));
        }
        cli.envs(billing::login_env(&login, |name| std::env::var(name).ok()));
        cli.args(args);
        if !args.is_empty() || !on_terminal() {
            return Ok(failed(&mut cli));
        }
        if login.kind == Kind::Pi {
            cli.arg("-e").arg(extension(&paths)?);
        }
        Ok(become_kept(cfg.tmux, open, id, &["cli", "--new", id], cli))
    };
    start().unwrap_or_else(|e| e)
}

fn failed(command: &mut Command) -> Failure {
    let e = command.exec();
    let name = command.get_program().display();
    Failure::invalid(format!("cannot start {name}: {e}"))
}

/// Becomes `direct`, or a tmux session in which this binary, started with
/// `args`, does the same; `--new` keeps that from finding the session it is in. One per directory and account: a second program on the
/// same files is never what opening it again means.
fn become_kept(
    wanted: bool,
    open: &Open,
    label: &str,
    args: &[&str],
    mut direct: Command,
) -> Failure {
    let (Ok(cwd), Ok(me)) = (std::env::current_dir(), std::env::current_exe()) else {
        return failed(&mut direct);
    };
    // Its error would vanish together with the session.
    if !wanted || !has_tmux() || !on_path(direct.get_program()) {
        if open.existing() {
            return Failure::invalid("sessions need tmux, and `tmux = false` turns them off");
        }
        return failed(&mut direct);
    }
    let name = name(&cwd, label);
    let sessions = sessions();
    let found = match &open.session {
        Some(wanted) => sessions.iter().find(|s| s.name == *wanted),
        None if open.new => None,
        None => pick(&sessions, &name, &cwd),
    };
    if let Some(session) = found {
        return failed(&mut enter(session, open));
    }
    if open.existing() {
        let what = open.session.as_deref().unwrap_or("for this directory");
        return Failure::invalid(format!("no session {what}; `oms-v2 sessions` lists them"));
    }
    if in_our_tmux() {
        return failed(&mut apart(direct));
    }
    if std::env::var_os("TMUX").is_some() {
        return failed(&mut direct);
    }
    let name = (1..)
        .map(|n| {
            if n == 1 {
                name.clone()
            } else {
                format!("{name}+{n}")
            }
        })
        .find(|n| !sessions.iter().any(|s| s.name == *n))
        .expect("a free number exists");
    // A running server would hand out the environment it was started with. Only
    // names are given here; tmux takes the values from this process.
    let env: Vec<_> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|n| n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .filter(|n| !matches!(n.as_str(), "_" | "PWD" | "OLDPWD" | "SHLVL" | "TERM"))
        .collect();
    let shell: Vec<_> = std::iter::once(me.as_os_str())
        .chain(args.iter().map(OsStr::new))
        .map(quoted)
        .collect();
    let mut new = tmux();
    new.args(["start-server", ";", "set-option", "-g"])
        .args(["update-environment", &env.join(" "), ";"])
        // For keys such as Shift+Enter; older versions do not know these.
        .args(["set-option", "-gq", "extended-keys", "on", ";"])
        .args(["set-option", "-gq", "extended-keys-format", "csi-u", ";"])
        .args(["new-session", "-s", &name, "-c"])
        .arg(&cwd)
        // Another terminal may be doing the same right now.
        .args((!open.new).then_some("-A"))
        .arg(shell.join(OsStr::new(" ")));
    failed(&mut new)
}

/// A server of its own: options set here do not reach the user's sessions.
fn tmux() -> Command {
    let mut tmux = Command::new("tmux");
    tmux.args(["-L", "oms-v2"]);
    tmux
}

fn in_our_tmux() -> bool {
    std::env::var("TMUX").is_ok_and(|t| t.contains("/oms-v2,"))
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

pub struct Session {
    pub name: String,
    pub directory: String,
    /// Terminals that show it now.
    pub terminals: u32,
    /// When somebody last typed there.
    pub used_at: i64,
}

/// All sessions of this user, the last used first.
pub fn sessions() -> Vec<Session> {
    let format = "#{session_attached} #{session_activity} #{session_name} #{session_path}";
    let listed = tmux().args(["list-sessions", "-F", format]).output();
    parse(&String::from_utf8_lossy(
        &listed.map(|o| o.stdout).unwrap_or_default(),
    ))
}

fn parse(list: &str) -> Vec<Session> {
    let row = |line: &str| {
        let mut parts = line.splitn(4, ' ');
        Some(Session {
            terminals: parts.next()?.parse().ok()?,
            used_at: parts.next()?.parse().ok()?,
            name: parts.next()?.into(),
            directory: parts.next()?.into(),
        })
    };
    let mut all: Vec<_> = list.lines().filter_map(row).collect();
    all.sort_by_key(|s| std::cmp::Reverse(s.used_at));
    all
}

/// The last used session of this name and directory.
fn pick<'a>(sessions: &'a [Session], name: &str, cwd: &Path) -> Option<&'a Session> {
    let numbered = |rest: &str| rest.is_empty() || rest.starts_with('+');
    sessions
        .iter()
        .find(|s| s.name.strip_prefix(name).is_some_and(numbered) && Path::new(&s.directory) == cwd)
}

/// tmux gives a window the size of the terminal that was typed in last, and hands
/// the keys of all terminals to the one program, in order.
fn enter(session: &Session, open: &Open) -> Command {
    let target = format!("={}", session.name);
    let mut tmux = tmux();
    if in_our_tmux() {
        tmux.args(["switch-client", "-t", &target]);
    } else {
        // In the user's own tmux this is one inside the other, rather than a second Pi.
        tmux.env_remove("TMUX");
        tmux.args(["attach-session", "-t", &target]);
        tmux.args(open.takeover.then_some("-d"));
    }
    tmux.args(open.view.then_some("-r"));
    tmux
}

fn quoted(word: &OsStr) -> OsString {
    let mut out = vec![b'\''];
    for &b in word.as_bytes() {
        match b {
            b'\'' => out.extend(b"'\\''"),
            b => out.push(b),
        }
    }
    out.push(b'\'');
    OsStr::from_bytes(&out).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_used_session_of_this_directory_and_account_is_the_one() {
        let list = "1 50 app /w/app\n0 70 app+2 /w/app\n0 90 app@codex-work /w/app\n\
                    0 60 app+3 /w/app\n0 99 app /other/app\nnonsense\n";
        let all = parse(list);
        let at = |name: &str, dir: &str| pick(&all, name, Path::new(dir)).map(|s| s.used_at);
        assert_eq!(at("app", "/w/app"), Some(70));
        assert_eq!(at("app@codex-work", "/w/app"), Some(90));
        // Another project with the same name, and one nobody started.
        assert_eq!(at("app", "/other/app"), Some(99));
        assert_eq!(at("app", "/third/app"), None);
        assert_eq!(at("ap", "/w/app"), None);
        assert_eq!(name(Path::new("/w/my.app:1"), "x"), "my-app-1@x");
        assert_eq!(quoted(OsStr::new("a 'b'")), "'a '\\''b'\\'''");
    }
}
