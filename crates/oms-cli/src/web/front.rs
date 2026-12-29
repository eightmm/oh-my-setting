//! What Tailscale Serve passes on to the server. A mapping to its socket, which took root to set
//! up, is only recognised. Where there is none, the user's own client serves a port of 127.0.0.1
//! for as long as the server lives: without root, and without a setting that stays behind.
use oms_core::{
    config::Tailscale,
    process, scrub,
    types::{Failure, ProcessId, Result},
};
use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::Value;
use std::{
    fs,
    net::{Ipv4Addr, TcpListener},
    os::fd::OwnedFd,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    time::{sleep, timeout},
};

/// Those that Tailscale takes for HTTPS from outside too, so that an address stays the same.
pub const PORTS: [u16; 3] = [443, 8443, 10000];
/// For a mapping to come or to go.
const READY: Duration = Duration::from_secs(15);
/// A client that ends is started again this often in a row.
const TRIES: u32 = 10;
/// One that served as long as this begins a new row.
const STEADY: Duration = Duration::from_secs(600);
/// Of what the client says.
const SAID: u64 = 4096;

/// A port of this computer's name that Serve or Funnel has, by whichever way.
pub struct Taken {
    port: u16,
    /// Where its `/` goes, if that is a server.
    to: String,
    /// Open to the whole internet.
    funnel: bool,
}

/// Ends a client, with all that a script in its place started.
pub fn end(client: &ProcessId) {
    if let Some(leader) = Pid::from_raw(client.pid).filter(|_| process::is_alive(client)) {
        let _ = kill_process_group(leader, Signal::TERM);
    }
}

/// What Serve passes on now; None where that cannot be read.
pub async fn status(tailscale: &Tailscale) -> Option<Value> {
    let args = ["serve", "status", "--json"];
    let (code, out, _) = tailscale.ask(&args, Duration::from_secs(5)).await.ok()?;
    let status: Value = serde_json::from_str(&out).ok()?;
    (code == 0 && status.is_object()).then_some(status)
}

pub fn taken(status: &Value) -> Vec<Taken> {
    let port = |at: &str| at.rsplit(':').next()?.parse().ok();
    // What a client serves only while it runs stands apart.
    let running = status["Foreground"].as_object();
    let all = std::iter::once(status).chain(running.into_iter().flat_map(|all| all.values()));
    let mut found = Vec::new();
    for one in all {
        let keys = ["TCP", "Web", "AllowFunnel"].map(|k| one[k].as_object());
        for at in keys.into_iter().flatten().flat_map(|all| all.keys()) {
            let Some(port) = port(at) else { continue };
            let to = one["Web"][at]["Handlers"]["/"]["Proxy"].as_str();
            found.push(Taken {
                port,
                to: to.unwrap_or_default().into(),
                funnel: one["AllowFunnel"][at] == true,
            });
        }
    }
    found
}

/// The way in from Tailscale, and the port of its address.
pub enum Way {
    /// It stands already.
    Stands(u16),
    Free(u16),
}

/// Takes no port from anybody. `asked`: the one that the user named.
pub fn choose(taken: &[Taken], asked: Option<u16>, dir: &Path) -> Result<Way> {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let ours = |t: &Taken| {
        let socket = t.to.strip_prefix("unix:").map(Path::new);
        socket.is_some_and(|s| s.file_name() == Some("serve.sock".as_ref()))
            && socket.and_then(Path::parent).map(real) == Some(real(dir))
    };
    let ports = || PORTS.into_iter().filter(|p| asked.is_none_or(|a| a == *p));
    let on = |port: u16| taken.iter().filter(move |t| t.port == port);
    // Whichever port is asked for: all of them lead to the one socket.
    let mut led = taken.iter().filter(|t| ours(t));
    if let Some(open) = led.find(|led| on(led.port).any(|t| t.funnel)) {
        return Err(Failure::invalid(format!(
            "Tailscale Funnel opens port {} of this computer, and with it the login of the web, \
             to the whole internet; end that first",
            open.port
        )));
    }
    if let Some(port) = ports().find(|p| on(*p).any(ours)) {
        return Ok(Way::Stands(port));
    }
    let free = ports().find(|p| on(*p).next().is_none());
    free.map(Way::Free).ok_or_else(|| {
        Failure::invalid(match asked {
            Some(port) => format!(
                "Tailscale Serve passes something else on at port {port}, which OMS leaves alone; \
                 --tailscale without a port takes a free one"
            ),
            None => "Tailscale Serve passes something else on at each of the ports 443, 8443 and \
                     10000, which OMS leaves alone"
                .into(),
        })
    })
}

/// A client that serves, and the port that it leads to.
pub struct Front {
    tailscale: Tailscale,
    port: u16,
    /// Held to the end, and by the client too, whoever ends first: no other program can ever
    /// take the port while Tailscale leads there.
    listener: TcpListener,
    to: String,
    client: Mutex<Option<ProcessId>>,
}

/// A client with the pipe that it talks into.
pub struct Running {
    child: Child,
    said: Arc<Mutex<Vec<u8>>>,
    since: Instant,
}

impl Drop for Running {
    /// `child` alone would end only a script in its place, and not what that started.
    fn drop(&mut self) {
        // None once its end was seen: the number can be another's then.
        let leader = self.child.id().and_then(|id| Pid::from_raw(id as i32));
        if let Some(leader) = leader {
            let _ = kill_process_group(leader, Signal::TERM);
        }
    }
}

impl Running {
    fn said(&self) -> String {
        let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        let said = scrub::foreign(&String::from_utf8_lossy(&said), true);
        let lines = said.lines().map(str::trim).filter(|l| !l.is_empty());
        scrub::head(&lines.take(4).collect::<Vec<_>>().join("\n  "), 600).into()
    }
}

impl Front {
    pub fn new(tailscale: &Tailscale, port: u16) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            tailscale: tailscale.clone(),
            port,
            to: format!("http://127.0.0.1:{}", listener.local_addr()?.port()),
            listener,
            client: Mutex::default(),
        })
    }

    pub fn listener(&self) -> Result<tokio::net::TcpListener> {
        Ok(tokio::net::TcpListener::from_std(
            self.listener.try_clone()?,
        )?)
    }

    pub fn client(&self) -> Option<ProcessId> {
        let client = self.client.lock().unwrap_or_else(PoisonError::into_inner);
        client.clone()
    }

    pub fn start(&self) -> Result<Running> {
        let at = format!("--https={}", self.port);
        let (program, args) = self.tailscale.call(&["serve", &at, &self.to])?;
        let mut child = Command::new(program)
            .args(args)
            .env_clear()
            .envs(process::helper_env(&[]))
            .current_dir("/")
            .stdin(Stdio::from(OwnedFd::from(self.listener.try_clone()?)))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()?;
        let id = child.id().and_then(|pid| process::identify(pid as i32));
        *self.client.lock().unwrap_or_else(PoisonError::into_inner) = id;
        let said: Arc<Mutex<Vec<u8>>> = Arc::default();
        fn read(
            from: Option<impl AsyncReadExt + Unpin + Send + 'static>,
            to: &Arc<Mutex<Vec<u8>>>,
        ) {
            let (Some(mut from), to) = (from, to.clone()) else {
                return;
            };
            tokio::spawn(async move {
                let mut part = [0; 1024];
                // To the end, or the client would stand still at a full pipe.
                while let Ok(n @ 1..) = from.read(&mut part).await {
                    let mut to = to.lock().unwrap_or_else(PoisonError::into_inner);
                    let room = (SAID as usize).saturating_sub(to.len());
                    to.extend(&part[..n.min(room)]);
                }
            });
        }
        read(child.stdout.take(), &said);
        read(child.stderr.take(), &said);
        Ok(Running {
            child,
            said,
            since: Instant::now(),
        })
    }

    /// Whether Tailscale leads here, as it says itself.
    async fn stands(&self) -> Option<bool> {
        let status = status(&self.tailscale).await?;
        let mine = |t: &Taken| t.port == self.port && t.to.trim_end_matches('/') == self.to;
        Some(taken(&status).iter().any(mine))
    }

    /// Until Tailscale leads here, or why it does not.
    pub async fn ready(&self, client: &mut Running) -> std::result::Result<(), String> {
        let until = Instant::now() + READY;
        loop {
            if self.stands().await == Some(true) {
                return Ok(());
            }
            let ended = client.child.try_wait().ok().flatten().is_some();
            if ended || Instant::now() > until {
                // What it said last may still be on its way.
                sleep(Duration::from_millis(100)).await;
                let said = client.said();
                return Err(match (ended, said.is_empty()) {
                    (_, false) => said,
                    (true, true) => "its client ended without a word".into(),
                    (false, true) => format!("nothing within {} s", READY.as_secs()),
                });
            }
            sleep(Duration::from_millis(300)).await;
        }
    }

    /// Starts the client again when it ends, as with its daemon. `changed` keeps the new one.
    pub async fn keep(&self, mut client: Running, changed: impl Fn() -> Result<()>) {
        let mut tries = 0;
        loop {
            let _ = client.child.wait().await;
            if client.since.elapsed() > STEADY {
                tries = 0;
            }
            tries += 1;
            if tries > TRIES {
                eprintln!(
                    "oms web: Tailscale's client ended {TRIES} times in a row; the web is reached \
                     only on this computer until `oms web` starts anew:\n  {}",
                    client.said()
                );
                return std::future::pending().await;
            }
            sleep(Duration::from_secs(1 << tries.min(6))).await;
            match self.start().and_then(|next| changed().map(|()| next)) {
                Ok(next) => client = next,
                Err(e) => eprintln!("oms web: {}", e.message),
            }
        }
    }

    /// Lets go of the port only once the client has ended, as it does with its [`Running`].
    pub async fn end(self) {
        if let Some(id) = self.client() {
            let gone = async {
                while process::is_alive(&id) || self.stands().await == Some(true) {
                    sleep(Duration::from_millis(100)).await;
                }
            };
            if timeout(Duration::from_secs(5), gone).await.is_err() {
                eprintln!("oms web: Tailscale may still lead to it");
            }
        }
    }
}
