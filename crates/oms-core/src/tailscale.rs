//! The one way to the Tailscale of this computer: every question to it goes to the same
//! program and the same daemon. Nothing here changes, starts or stops one.
use crate::{
    config::Tailscale,
    process::{self, Spec},
    types::{Failure, Result},
};
use std::{
    ffi::OsString,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

/// Where `docs/machines.md` puts the socket of a daemon that the user runs without root.
/// Tailscale names no such place.
const OWN_SOCKET: &str = ".local/run/tailscale/tailscaled.sock";

/// Whether something listens there. The client itself tries for five seconds, as if the
/// daemon were about to start.
fn listens(socket: &Path) -> std::io::Result<()> {
    UnixStream::connect(socket).map(|_| ())
}

impl Tailscale {
    /// A daemon of the user's own that listens and is not asked, as nothing is configured.
    /// OMS never chooses it by itself: in another tailnet a name is another device.
    pub fn unasked(&self) -> Option<PathBuf> {
        let own = PathBuf::from(std::env::var_os("HOME")?).join(OWN_SOCKET);
        (*self == Self::default() && listens(&own).is_ok()).then_some(own)
    }

    /// Runs one command of it: the exit code and both outputs.
    pub async fn ask(&self, args: &[&str], limit: Duration) -> Result<(i32, String, String)> {
        let mut words = Vec::new();
        if let Some(socket) = &self.socket {
            listens(socket).map_err(|e| self.blame(e.into()))?;
            let mut word = OsString::from("--socket=");
            word.push(socket);
            words.push(word);
        }
        words.extend(args.iter().map(OsString::from));
        process::capture(Spec {
            program: self.binary.clone().unwrap_or("tailscale".into()),
            args: words,
            env: process::helper_env(&[]),
            merged: false,
            cwd: "/".into(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: limit,
        })
        .await
        .map_err(|e| self.blame(e))
    }

    /// `status --json`, about the other devices too or only about this computer.
    pub(crate) async fn status<T: serde::de::DeserializeOwned>(&self, peers: bool) -> Result<T> {
        use crate::types::FailureKind::{MalformedOutput, TransportError};
        let args = ["status", "--json", "--peers=false"];
        let args = &args[..if peers { 2 } else { 3 }];
        let (code, out, err) = self.ask(args, Duration::from_secs(5)).await?;
        if code != 0 {
            let line = err.lines().next().unwrap_or("it does not answer");
            return Err(self.blame(Failure::new(TransportError, line)));
        }
        serde_json::from_str(&out)
            .map_err(|_| self.blame(Failure::new(MalformedOutput, "unknown answer")))
    }

    /// Names the daemon or program that failed, unless it is the usual one.
    fn blame(&self, mut e: Failure) -> Failure {
        if let Some(socket) = &self.socket {
            e.message = format!("socket {}: {}", socket.display(), e.message);
        } else if let Some(binary) = &self.binary
            && !e.message.contains(&*binary.to_string_lossy())
        {
            e.message = format!("{}: {}", binary.display(), e.message);
        }
        e
    }

    /// A name for what is kept of its answers: two daemons never share one.
    pub(crate) fn key(&self) -> String {
        let text = |path: &Option<PathBuf>| {
            let path = path.as_ref().map(|p| p.to_string_lossy().into_owned());
            path.unwrap_or_default()
        };
        match *self == Self::default() {
            true => "tailnet".into(),
            false => crate::cache::name("tailnet", &[&text(&self.binary), &text(&self.socket)]),
        }
    }

    /// Whether a `ProxyCommand` of `ssh` is `tailscale nc` through this same daemon.
    pub(crate) fn carries(&self, command: &str) -> bool {
        let words: Vec<_> = command.split_whitespace().collect();
        let words = words.strip_prefix(&["exec"]).unwrap_or(&words);
        let Some((program, args)) = words.split_first() else {
            return false;
        };
        let socket = match args {
            ["nc", "%h", "%p"] => None,
            [one, "nc", "%h", "%p"] => match one.strip_prefix("--socket=") {
                Some(path) => Some(path),
                None => return false,
            },
            _ => return false,
        };
        // `ssh` hands the line to a shell, which knows `$HOME` but no `~` after a `=`.
        let home = std::env::var("HOME").unwrap_or_default();
        let socket = socket.map(|path| PathBuf::from(path.replacen("$HOME", &home, 1)));
        program.rsplit('/').next() == Some("tailscale") && socket == self.socket
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_its_own_nc_carries_a_connection_of_ssh() {
        let system = Tailscale::default();
        let own = Tailscale {
            socket: Some("/run/me/t.sock".into()),
            ..Tailscale::default()
        };
        let through = "~/.local/bin/tailscale --socket=/run/me/t.sock nc %h %p";
        assert!(own.carries(through) && !system.carries(through));
        let home = Tailscale {
            socket: Some(PathBuf::from(std::env::var_os("HOME").unwrap()).join("t.sock")),
            ..Tailscale::default()
        };
        assert!(home.carries("tailscale --socket=$HOME/t.sock nc %h %p"));
        assert!(system.carries("exec tailscale nc %h %p") && !own.carries("tailscale nc %h %p"));
        for other in [
            "",
            "ssh -W %h:%p jump",
            "nc %h %p",
            "tailscale nc other %p",
            "tailscale nc %h %p; true",
        ] {
            assert!(!system.carries(other), "{other}");
        }
    }
}
