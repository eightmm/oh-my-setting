//! The one way to the Tailscale of this computer: every question to it goes to the same
//! program and the same daemon. Nothing here changes, starts or stops one.
use crate::{
    config::Tailscale,
    process::{self, Spec},
    provider::find_program,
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

    /// How it is called, where its daemon answers: the program and its arguments.
    pub fn call(&self, args: &[&str]) -> Result<(PathBuf, Vec<OsString>)> {
        let mut words = Vec::new();
        if let Some(socket) = &self.socket {
            listens(socket).map_err(|e| self.blame(e.into()))?;
            let mut word = OsString::from("--socket=");
            word.push(socket);
            words.push(word);
        }
        words.extend(args.iter().map(OsString::from));
        Ok((self.binary.clone().unwrap_or("tailscale".into()), words))
    }

    /// Runs one command of it: the exit code and both outputs.
    pub async fn ask(&self, args: &[&str], limit: Duration) -> Result<(i32, String, String)> {
        let (program, args) = self.call(args)?;
        process::capture(Spec {
            program,
            args,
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

    /// Whether a `ProxyCommand` of `ssh` is `tailscale nc` by this same program and daemon.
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
        let path = |word: &str| PathBuf::from(word.replacen("$HOME", &home, 1));
        let program = match program.strip_prefix("~/") {
            Some(rest) => Some(Path::new(&home).join(rest)),
            None if program.contains('/') => Some(path(program)),
            None => find_program(None, program),
        };
        // Another one with that name may talk to another daemon.
        program.is_some_and(|p| Some(p) == find_program(self.binary.clone(), "tailscale"))
            && socket.map(path) == self.socket
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_its_own_nc_carries_a_connection_of_ssh() {
        // Any program will do: only which one it is counts.
        let me = std::env::current_exe().unwrap();
        let by = |socket: Option<&str>| Tailscale {
            binary: Some(me.clone()),
            socket: socket.map(Into::into),
        };
        let (system, own, me) = (by(None), by(Some("/run/me/t.sock")), me.display());
        let through = format!("{me} --socket=/run/me/t.sock nc %h %p");
        assert!(own.carries(&through) && !system.carries(&through));
        let home = std::env::var("HOME").unwrap();
        let home = by(Some(&format!("{home}/t.sock")));
        assert!(home.carries(&format!("{me} --socket=$HOME/t.sock nc %h %p")));
        let plain = format!("exec {me} nc %h %p");
        assert!(system.carries(&plain) && !own.carries(&plain));
        for other in [
            "",
            "ssh -W %h:%p jump",
            "nc %h %p",
            "/none/tailscale nc %h %p",
            &format!("{me} nc other %p"),
            &format!("{me} nc %h %p; true"),
        ] {
            assert!(!system.carries(other), "{other}");
        }
    }
}
