//! Detached worker handoff and the transient user timer.

use super::{State, load};
use crate::{
    billing,
    config::Paths,
    process, remote, scrub,
    store::Store,
    types::{Failure, Result},
};
use serde::Serialize;
use std::{
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::Duration,
};

/// Starts `oms schedule tick` apart from this process, where no timer does:
/// in a process group of its own, which Pi's end does not reach.
pub(crate) fn hand_over() -> std::io::Result<()> {
    let exe = program().ok_or_else(|| std::io::Error::other("cannot locate oms"))?;
    let mut tick = tokio::process::Command::new(exe);
    tick.args(["schedule", "tick"]).env_clear().envs(tick_env());
    tick.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    let mut child = tick.spawn()?;
    tokio::spawn(async move { child.wait().await });
    Ok(())
}

/// What a tick gets: also where `ssh` asks for its keys, to look at a remote run. No worker
/// inherits that.
fn tick_env() -> Vec<(String, String)> {
    let own = process::own_env();
    let agent = own.iter().find(|(name, _)| name == "SSH_AUTH_SOCK");
    let agent = agent.cloned();
    let mut env = billing::unit_env(own.into_iter());
    env.extend(agent);
    env
}

/// The transient systemd timer of this state directory, as systemd says now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Timer {
    pub unit: String,
    pub armed: bool,
    pub startup: bool,
    pub survival: &'static str,
    /// Why agent work and remote runs wait for an open Pi, when they do.
    pub note: Option<String>,
}

/// A name for the timer of this state directory, the same with every build.
fn unit(store: &Store) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in store.schedules().as_os_str().as_encoded_bytes() {
        hash = (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193);
    }
    format!("oms-v2-schedule-{hash:08x}")
}

fn systemctl(args: &[&str]) -> bool {
    let mut cmd = Command::new("systemctl");
    cmd.arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.status().is_ok_and(|s| s.success())
}

/// Whether the timer runs now. A logout, a reboot or a stop by hand ends it.
pub fn armed(store: &Store) -> bool {
    systemctl(&["is-active", "--quiet", &format!("{}.timer", unit(store))])
}

pub fn timer(store: &Store) -> Timer {
    let (unit, armed) = (unit(store), armed(store));
    let note = (!armed)
        .then(|| "no systemd user timer runs; agent schedules fire and remote runs are looked at only while a Pi is open".into());
    let startup = service(store).is_ok_and(|(file, link, contents)| {
        std::fs::read_link(link)
            .as_ref()
            .is_ok_and(|target| target == &file)
            && same_service(&file, &contents)
    });
    Timer {
        unit,
        armed,
        note,
        startup,
        survival: SURVIVAL,
    }
}

/// An observation of lifetimes, never evidence that any particular job survived.
const SURVIVAL: &str = "Pi foreground and background commands depend on Pi. Closing the terminal can end both. Reattach a running tmux session with tmux attach. Detached schedule workers can outlive Pi while logged in. None survives a workstation reboot. User startup can rearm pending schedules and remote runs at login or at boot with linger. SSH work may continue remotely after a disconnect. Slurm owns accepted jobs even across local reboots. Check oms attach ID before any resubmission.";

/// The user manager reads this once when starting its default target. Never
/// persist the invoking environment or restore a session's paid approval.
fn service(store: &Store) -> Result<(PathBuf, PathBuf, String)> {
    let dir = Paths::from_env()?
        .config
        .parent()
        .ok_or_else(|| Failure::invalid("missing XDG config root"))?
        .join("systemd/user");
    let identity = unit(store);
    let name = format!("{identity}-restore.service");
    let exe = program().ok_or_else(|| Failure::invalid("cannot locate oms"))?;
    let exe = exe
        .to_str()
        .filter(|p| {
            p.starts_with('/')
                && !p.contains(['"', '\\', '%', '$'])
                && !p.chars().any(char::is_control)
        })
        .ok_or_else(|| Failure::invalid("the OMS executable path cannot be used in a user unit"))?;
    let contents = format!(
        "[Unit]\nDescription=Restore pending OMS schedules\n[Service]\nType=oneshot\nExecStart=\"{exe}\" schedule restore {identity}\nTimeoutStartSec=45s\n"
    );
    Ok((
        dir.join(&name),
        dir.join("default.target.wants").join(name),
        contents,
    ))
}

fn same_service(file: &std::path::Path, contents: &str) -> bool {
    file.symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() == contents.len() as u64)
        && std::fs::read(file).is_ok_and(|b| b == contents.as_bytes())
}

/// Install or remove just this store's oneshot. An existing, edited unit
/// or a link to another file belongs to the user. Leave both untouched.
pub fn startup(store: &Store, remove: bool) -> Result<PathBuf> {
    use std::{
        fs,
        io::Write,
        os::unix::fs::{OpenOptionsExt, symlink},
    };
    let _held = store.hold("schedules/lock", "the schedules are busy")?;
    let (file, link, contents) = service(store)?;
    let exists = fs::symlink_metadata(&file).is_ok();
    let linked = fs::symlink_metadata(&link).is_ok();
    if (exists && !same_service(&file, &contents))
        || (linked && fs::read_link(&link).ok().as_ref() != Some(&file))
    {
        return Err(Failure::invalid(format!(
            "a different unit or link already exists for {}. Nothing was changed",
            file.display()
        )));
    }
    if remove {
        if linked {
            fs::remove_file(link)?;
        }
        if exists {
            fs::remove_file(&file)?;
        }
    } else {
        fs::create_dir_all(link.parent().unwrap())?;
        if !exists {
            let mut out = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&file)?;
            if let Err(e) = out
                .write_all(contents.as_bytes())
                .and_then(|_| out.sync_all())
            {
                let _ = fs::remove_file(&file);
                return Err(e.into());
            }
        }
        if !linked && let Err(e) = symlink(&file, &link) {
            if !exists {
                let _ = fs::remove_file(&file);
            }
            return Err(e.into());
        }
    }
    Ok(file)
}

pub fn restore(store: &Store, identity: &str) -> Result<()> {
    if identity != unit(store) {
        return Err(Failure::invalid(
            "this user manager selected a different OMS state directory",
        ));
    }
    load(store)?;
    if work(store)
        && let Some(reason) = arm(store)
    {
        return Err(Failure::invalid(reason));
    }
    Ok(())
}

/// This program, as installed: one replaced since it started is named anew.
fn program() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let name = exe.to_string_lossy();
    Some(
        name.strip_suffix(" (deleted)")
            .map_or(exe.clone(), PathBuf::from),
    )
}

/// Makes sure the timer that runs `oms schedule tick` runs, while agent work is
/// scheduled or a remote run is followed. It is no installed unit: systemd forgets it at a reboot, and at logout
/// unless the user lingers; the next core arms it again. Blocks for a moment.
/// Returns why it could not.
pub fn arm(store: &Store) -> Option<String> {
    let unit = unit(store);
    if armed(store) {
        return None;
    }
    let exe = program()?;
    let mut env = tick_env();
    // Proxy URLs can contain credentials. Unlike a direct handover, systemd
    // retains the values of --setenv names in the transient unit.
    env.retain(|(name, _)| !name.ends_with("_PROXY") && !name.ends_with("_proxy"));
    let start = || {
        let mut run = Command::new("systemd-run");
        run.env_clear().envs(env.iter().cloned());
        run.args(["--user", &format!("--unit={unit}"), "--collect", "--quiet"]);
        run.args([
            "--on-active=30s",
            "--on-unit-inactive=30s",
            "--timer-property=AccuracySec=5s",
        ]);
        // The values stay in this process's environment, not on a command line.
        for (name, _) in &env {
            run.arg(format!("--setenv={name}"));
        }
        run.arg("--").arg(&exe).args(["schedule", "tick"]);
        run.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
    };
    let mut out = start();
    if let Some(why) = refusal(&out) {
        // The tick that stopped the timer may just be ending, and has the name until then.
        if why.contains("already loaded") {
            std::thread::sleep(Duration::from_secs(1));
        }
        // What an earlier one left behind holds the name.
        systemctl(&[
            "reset-failed",
            &format!("{unit}.timer"),
            &format!("{unit}.service"),
        ]);
        out = start();
    }
    // Another process may have armed it at the same time.
    refusal(&out).filter(|_| !armed(store))
}

fn refusal(out: &std::io::Result<Output>) -> Option<String> {
    match out {
        Ok(o) if o.status.success() => None,
        Ok(o) => {
            let said = String::from_utf8_lossy(&o.stderr);
            Some(scrub::head(&scrub::redact(said.trim()), 300).to_string())
        }
        Err(e) => Some(format!("systemd-run: {e}")),
    }
}

fn agent_work(store: &Store) -> bool {
    load(store).is_ok_and(|all| all.iter().any(|s| s.state == State::Active && s.agent()))
}

/// What needs somebody while no Pi is open.
fn work(store: &Store) -> bool {
    agent_work(store) || remote::next(store).is_some()
}

/// Stops the timer once there is no such work, under the book's lock, so that none is added
/// meanwhile; a core arms it again for work added after.
pub fn settled(store: &Store) {
    let Ok(_held) = store.hold("schedules/lock", "the schedules are busy") else {
        return;
    };
    if !work(store) && armed(store) {
        systemctl(&["stop", &format!("{}.timer", unit(store))]);
    }
}

/// Arms the timer while there is such work. Says why it could not.
pub fn rearm(store: &Store) -> Option<String> {
    // Not between the look and the stop of a tick that ends, which would stop it for this too.
    let held = store.hold("schedules/lock", "the schedules are busy");
    let idle = !work(store) || armed(store);
    drop(held);
    if idle { None } else { arm(store) }
}
