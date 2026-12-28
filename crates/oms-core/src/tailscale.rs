//! The one way to the Tailscale of this computer: every question to it goes to the same
//! program and the same daemon. Nothing here changes, starts or stops one.
use crate::{
    config::Tailscale,
    process::{self, Spec},
    types::{Failure, Result},
};
use std::{
    ffi::OsString,
    os::unix::{fs::MetadataExt, net::UnixStream},
    path::{Path, PathBuf},
    time::Duration,
};

/// Where a daemon that the user runs without root is looked for. Tailscale names no such
/// place, so `docs/machines.md` does.
const OWN_SOCKET: &str = ".local/run/tailscale/tailscaled.sock";

/// That socket, if this user made it.
fn own_socket() -> Option<PathBuf> {
    use std::os::unix::fs::FileTypeExt;
    let socket = PathBuf::from(std::env::var_os("HOME")?).join(OWN_SOCKET);
    // The link itself, not what it points to.
    let found = std::fs::symlink_metadata(&socket).ok()?;
    let mine = found.uid() == rustix::process::getuid().as_raw();
    (socket.is_absolute() && found.file_type().is_socket() && mine).then_some(socket)
}

/// Whether something listens there. The client itself tries for five seconds, as if the
/// daemon were about to start.
fn listens(socket: &Path) -> std::io::Result<()> {
    UnixStream::connect(socket).map(|_| ())
}

impl Tailscale {
    /// The daemon that is asked: what the configuration says, and only that. Without it the
    /// system's, or the user's own where that answers and nothing listens for the system's.
    pub async fn chosen(&self) -> Self {
        let Some(socket) = own_socket().filter(|_| *self == Self::default()) else {
            return self.clone();
        };
        let own = Self {
            socket: Some(socket),
            ..Self::default()
        };
        let usual = self.usual_socket().await;
        let gone = usual.is_some_and(|usual| listens(&usual).is_err());
        match gone && own.answers().await {
            true => own,
            false => self.clone(),
        }
    }

    /// Where the client looks by itself, which differs between systems, as its help says.
    async fn usual_socket(&self) -> Option<PathBuf> {
        let (_, out, err) = self.ask(&["--help"], Duration::from_secs(5)).await.ok()?;
        let help = out + &err;
        let (_, rest) = help.split_once("path to tailscaled socket (default ")?;
        Some(rest.split_once(')')?.0.into())
    }

    async fn answers(&self) -> bool {
        let said = self.status::<serde_json::Value>(false).await;
        said.is_ok_and(|v| v["BackendState"].is_string())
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
}
