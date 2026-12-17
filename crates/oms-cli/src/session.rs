//! Programs for the user's own terminal: Pi with the extension, or a provider's
//! CLI on one account. Inside tmux, so that closing the terminal ends nothing.
use clap::CommandFactory;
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

fn on_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Whether a question reaches a person, as far as that can be seen.
pub fn can_ask() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

/// Becomes Pi, so it returns only when that fails.
pub fn pi() -> Failure {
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
        Ok(become_kept(wanted, "", &[], pi))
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

/// Joins one existing local OMS session, leaving other clients connected.
pub fn attach(account: Option<&str>) -> Failure {
    let join = || {
        if !on_terminal() || std::env::var_os("TMUX").is_some() {
            return Err(Failure::invalid(
                "attach needs an interactive terminal outside tmux on the original OMS host",
            ));
        }
        let cwd = std::env::current_dir()?;
        let base = name(&cwd, account.unwrap_or_default());
        let listing = tmux()
            .args([
                "list-sessions",
                "-F",
                "#{session_id} #{session_name} #{session_path}",
            ])
            .output()?;
        if !listing.status.success() {
            return Err(Failure::invalid(format!(
                "cannot list OMS tmux sessions: {}",
                String::from_utf8_lossy(&listing.stderr).trim()
            )));
        }
        let list = std::str::from_utf8(&listing.stdout)
            .map_err(|_| Failure::invalid("OMS tmux session list is not valid UTF-8"))?;
        let target = existing(list, &base, &cwd)?;
        // The tmux ID cannot accidentally attach by name to a later replacement.
        // Do not detach other clients or update the existing session environment.
        Ok(failed(tmux().args(["attach-session", "-E", "-t", target])))
    };
    join().unwrap_or_else(|e| e)
}

fn existing<'a>(list: &'a str, base: &str, cwd: &Path) -> Result<&'a str> {
    let mut found = None;
    for row in list.lines() {
        let mut fields = row.splitn(3, ' ');
        let (Some(id), Some(session), Some(path)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let numbered = session
            .strip_prefix(base)
            .and_then(|suffix| suffix.strip_prefix('+'))
            .and_then(|n| n.parse::<usize>().ok())
            .is_some_and(|n| n >= 2);
        let valid_id = id
            .strip_prefix('$')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit()));
        if valid_id && Path::new(path) == cwd && (session == base || numbered) {
            if found.is_some() {
                return Err(Failure::invalid(
                    "multiple matching OMS sessions; use tmux -L oms-v2 list-sessions to choose one",
                ));
            }
            found = Some(id);
        }
    }
    found.ok_or_else(|| Failure::invalid("no matching OMS session in this directory on this host"))
}

/// Becomes the CLI of an account, logged in as that account.
pub fn account(id: &str, args: &[OsString]) -> Failure {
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
        Ok(become_kept(cfg.tmux, id, &["cli", id], cli))
    };
    start().unwrap_or_else(|e| e)
}

fn failed(command: &mut Command) -> Failure {
    let e = command.exec();
    let name = command.get_program().display();
    Failure::invalid(format!("cannot start {name}: {e}"))
}

/// Becomes `direct`, or a tmux session in which this binary, started with
/// `args`, does the same. One session per directory and account is picked up
/// again if no terminal shows it.
fn become_kept(wanted: bool, label: &str, args: &[&str], mut direct: Command) -> Failure {
    let inside = std::env::var_os("TMUX").is_some();
    let found = || {
        let mut look = Command::new("tmux");
        look.arg("-V").stdout(Stdio::null()).stderr(Stdio::null());
        look.status().is_ok_and(|s| s.success())
    };
    let (Ok(cwd), Ok(me)) = (std::env::current_dir(), std::env::current_exe()) else {
        return failed(&mut direct);
    };
    // Its error would vanish together with the session.
    if !wanted || inside || !on_path(direct.get_program()) || !found() {
        return failed(&mut direct);
    }
    let name = name(&cwd, label);
    let sessions = tmux()
        .args(["list-sessions", "-F"])
        .arg("#{session_attached} #{session_name} #{session_path}")
        .output();
    let sessions = sessions.map(|o| o.stdout).unwrap_or_default();
    let (free, taken) = pick(&String::from_utf8_lossy(&sessions), &name, &cwd);
    if let Some(session) = free {
        return failed(tmux().args(["attach-session", "-t", &format!("={session}")]));
    }
    let name = (1..)
        .map(|n| {
            if n == 1 {
                name.clone()
            } else {
                format!("{name}+{n}")
            }
        })
        .find(|n| !taken.contains(n))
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
        .arg(shell.join(OsStr::new(" ")));
    failed(&mut new)
}

/// A server of its own: options set here do not reach the user's sessions.
fn tmux() -> Command {
    let mut tmux = Command::new("tmux");
    tmux.args(["-L", "oms-v2"]);
    tmux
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

/// From tmux's list: a session of this name and directory that no terminal
/// shows, and all names in use.
fn pick(list: &str, name: &str, cwd: &Path) -> (Option<String>, Vec<String>) {
    let (mut free, mut taken) = (None, Vec::new());
    for line in list.lines() {
        let mut parts = line.splitn(3, ' ');
        let (Some(attached), Some(session), Some(path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        taken.push(session.to_string());
        let same = session == name
            || session
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('+'));
        if same && attached == "0" && Path::new(path) == cwd && free.is_none() {
            free = Some(session.into());
        }
    }
    (free, taken)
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
    fn attach_requires_a_unique_local_directory_and_account() {
        let list = "$0 app /w/app\n$1 app+archive /w/app\n$2 app@codex-work /w/app\n";
        let here = Path::new("/w/app");
        assert_eq!(existing(list, "app", here).unwrap(), "$0");
        assert_eq!(existing(list, "app@codex-work", here).unwrap(), "$2");
        assert!(existing(list, "app", Path::new("/other/app")).is_err());
        assert!(existing(&format!("{list}$3 app+2 /w/app\n"), "app", here).is_err());
        assert!(existing("not-id app /w/app\n", "app", here).is_err());
    }

    #[test]
    fn a_hidden_session_of_this_directory_and_account_is_picked_up() {
        let list = "1 app /w/app\n0 app+2 /w/app\n0 app@codex-work /w/app\n0 app+3 /w/app\n";
        let at = |name: &str, dir: &str| pick(list, name, Path::new(dir)).0;
        assert_eq!(at("app", "/w/app").as_deref(), Some("app+2"));
        assert_eq!(
            at("app@codex-work", "/w/app").as_deref(),
            Some("app@codex-work")
        );
        // Another project with the same name, and one nobody started.
        assert_eq!(at("app", "/other/app"), None);
        assert_eq!(at("ap", "/w/app"), None);
        assert_eq!(name(Path::new("/w/my.app:1"), "x"), "my-app-1@x");
        assert_eq!(quoted(OsStr::new("a 'b'")), "'a '\\''b'\\'''");
    }
}
