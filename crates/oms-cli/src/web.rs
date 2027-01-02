//! `oms web`: what the core knows, in this user's browser. It only reads, unless it was
//! started with `--control`: then a login that was given for it can act (see `act`). The one
//! run it owns is the question of `today`, for a press. All it writes by itself are its own files under `<state>/web`, and which projects it
//! found, as every other command that lists them does.
use crate::stop_signal;
use clap::{
    Args, Subcommand,
    builder::{PossibleValuesParser, TypedValueParser},
};
use oms_core::{
    config::{Config, Paths, Tailscale},
    machines, process, remote,
    runs::Manager,
    store::write_atomic,
    types::{Failure, FailureKind, ProcessId, Result},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    fs,
    io::{ErrorKind, Read},
    net::Ipv4Addr,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{ExitCode, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    net::{TcpListener, UnixListener},
    sync::Semaphore,
};

mod act;
mod api;
mod console;
mod direct;
mod files;
mod front;
mod http;
mod login;
mod pi;
mod picture;
mod project;
mod shown;
mod snapshot;
mod studio;
mod tail;
mod talk;
mod today;

pub use console::apps::args as app_args;
use login::{Door, Logins};

/// How long `stop` waits for the server to end, which itself waits for an action.
const STOP_WAIT: Duration = Duration::from_secs(20);
/// More would only wait for the same disk.
const READS: usize = 8;
const STREAMS: usize = 24;
const DOWNLOADS: usize = 4;

/// What else a login may do that was given for it.
const WRITES: &str = "It can also write to your Pi sessions, which is as good as a shell of yours.";
/// What a terminal login additionally grants.
const TERMINAL: &str = "Warning: this grants a real shell as your user for up to 8 hours, and ends when the server restarts.";
const OWNER: &str = "Warning: through Tailscale Serve, this computer's Tailscale owner gets a real shell with any control login, including existing ones, for as long as that login lasts.";

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Web {
    #[command(subcommand)]
    what: Option<Verb>,
    /// On 127.0.0.1; 0 takes a free one.
    #[arg(long, default_value_t = 7717)]
    port: u16,
    /// Also open it in the browser of this computer.
    #[arg(long)]
    open: bool,
    /// Also let your other devices in, through Tailscale Serve, for as long as the server runs.
    /// It takes no port that serves something else. PORT is that of the address there; without
    /// one the first free one is taken.
    #[arg(long, value_name = "PORT", num_args = 0..=1, require_equals = true,
        value_parser = PossibleValuesParser::new(["443", "8443", "10000"])
            .map(|p| p.parse::<u16>().expect("one of these")))]
    tailscale: Option<Option<u16>>,
    /// Logins given for it may also write to your Pi sessions, which is as good as a shell of
    /// yours, stop runs, judge results, apply patches and look at machines. Without it the page
    /// only reads.
    #[arg(long)]
    control: bool,
    /// Also allow logins given for it to open a real shell as your user (up to 8 hours; ends when
    /// the server restarts). Requires --control.
    #[arg(long, requires = "control", conflicts_with = "open")]
    terminal: bool,
    /// Let this computer's Tailscale owner use a real shell with any control login, including
    /// existing ones. Only through Tailscale Serve, for the lifetime of the login.
    #[arg(long, requires_all = ["control", "tailscale"], conflicts_with_all = ["terminal", "open"])]
    owner_terminal: bool,
}

#[derive(Clone, Copy, Subcommand)]
enum Verb {
    /// Whether it runs, and where. Ends with 1 if not.
    Status,
    /// Print a new address to log in with, once, within 10 minutes.
    Link {
        /// Whoever logs in with it may also write to your Pi sessions, which is as good as a
        /// shell of yours, stop runs, judge results, apply patches and look at machines.
        #[arg(long)]
        control: bool,
        /// Whoever logs in with it also gets a real shell as your user (up to 8 hours; ends when
        /// the server restarts). Requires --control.
        #[arg(long, requires = "control")]
        terminal: bool,
    },
    /// End it. Agents and commands go on.
    Stop,
}

/// The server that runs, for the other commands: `<state>/web/server.json`.
#[derive(Clone, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    process: ProcessId,
    port: u16,
    since: i64,
    revision: String,
    /// This computer's name in Tailscale, if the server is for that too.
    tailscale: Option<String>,
    #[serde(default = "https")]
    tailnet_port: u16,
    /// How a shell calls the Tailscale that was asked.
    #[serde(default = "usual")]
    client: String,
    /// Whether logins that were given for it may act.
    #[serde(default)]
    control: bool,
    /// The client of Tailscale that serves for this server alone.
    #[serde(default)]
    front: Option<ProcessId>,
    /// Whether logins that were given for it may open a real shell.
    #[serde(default)]
    terminal: bool,
    /// A distinct policy, not an invitation to issue shell codes.
    #[serde(default)]
    owner_terminal: bool,
}

fn https() -> u16 {
    443
}

fn usual() -> String {
    client(&Tailscale::default())
}

fn client(tailscale: &Tailscale) -> String {
    let program = tailscale.binary.as_deref().unwrap_or("tailscale".as_ref());
    let mut line = remote::sh(&program.to_string_lossy());
    if let Some(socket) = &tailscale.socket {
        line += &format!(" {}", remote::sh(&format!("--socket={}", socket.display())));
    }
    line
}

/// As a browser writes it, which leaves out the usual port.
fn address(name: &str, port: u16) -> String {
    match port {
        443 => format!("https://{name}"),
        _ => format!("https://{name}:{port}"),
    }
}

impl Record {
    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
    }
    fn tailnet(&self) -> Option<String> {
        Some(address(self.tailscale.as_ref()?, self.tailnet_port) + "/")
    }
    fn off(&self) -> String {
        format!(
            "to end the forwarding by Tailscale, run `{} serve --https={} off`",
            self.client, self.tailnet_port
        )
    }
}

pub struct Server {
    logins: Logins,
    port: u16,
    tailscale: Option<String>,
    tailnet_port: u16,
    pi: Option<pi::Served>,
    control: bool,
    terminal: bool,
    /// Only compared with Serve's identity for this request; never in the server record.
    owner: Option<String>,
    acts: act::Acts,
    consoles: console::Panes,
    manager: Arc<Manager>,
    board: snapshot::Board,
    tail: Arc<tail::Tail>,
    talk: talk::Talk,
    shown: shown::Shown,
    today: today::Today,
    /// Places to read files at once, and for open pages.
    reads: Arc<Semaphore>,
    streams: Arc<Semaphore>,
    downloads: Arc<Semaphore>,
    /// One, for the GPUs of this computer: a card that hangs holds up only who asks for it.
    gpu: Arc<Semaphore>,
}

impl Server {
    /// The origin of the page that is asked for as `host`, if that is a name of this server.
    fn origin(&self, door: Door, host: &str) -> Option<String> {
        match door {
            Door::Local => {
                // Not `localhost`: a browser may ask [::1] for that, where another account can listen.
                let ours = host == format!("127.0.0.1:{}", self.port);
                ours.then(|| format!("http://{host}"))
            }
            Door::Tailnet => {
                let name = self.tailscale.as_deref()?;
                let port = host.strip_prefix(name)?;
                let ours = ["", ":443", &format!(":{}", self.tailnet_port)].contains(&port);
                ours.then(|| address(name, self.tailnet_port))
            }
        }
    }
}

pub async fn run(web: Web, json: bool) -> Result<ExitCode> {
    match web.what {
        None => serve(web, json).await,
        Some(Verb::Status) => status(json),
        Some(Verb::Link { control, terminal }) => link(control, terminal, json),
        Some(Verb::Stop) => stop().await,
    }
}

fn place() -> Result<PathBuf> {
    Ok(Paths::from_env()?.state.join("web"))
}

/// The server that `server.json` names, if it still runs.
fn running(dir: &Path) -> Option<Record> {
    let record: Record = serde_json::from_slice(&fs::read(dir.join("server.json")).ok()?).ok()?;
    process::is_alive(&record.process).then_some(record)
}

fn needed(dir: &Path) -> Result<Record> {
    running(dir).ok_or_else(|| Failure::invalid("the web does not run; start it with `oms web`"))
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

async fn serve(web: Web, json: bool) -> Result<ExitCode> {
    if web.control && web.tailscale.is_none() && !login::acts(Door::Local) {
        return Err(Failure::invalid(
            "--control needs --tailscale on this system: nothing here tells whose a connection \
             to 127.0.0.1 is",
        ));
    }
    if (web.terminal || web.owner_terminal) && !cfg!(target_os = "linux") {
        return Err(Failure::invalid("web terminals need Linux and tmux"));
    }
    let manager = Manager::open(None)?;
    let dir = place()?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let _lock = claim(&dir)?;
    let paths = Paths::from_env()?;
    let cfg = Config::load(&paths)?;
    let absent = |name: &&String| std::env::var_os(name).is_none_or(|v| v.is_empty());
    let keys = cfg.accounts.values().filter_map(|a| a.key_env.as_ref());
    for name in keys.filter(absent) {
        eprintln!(
            "oms web: {name} is not set here, so that key is left out of what is shown only if \
             its form is known"
        );
    }
    let asked = cfg.network.tailscale;
    let clean = leftover(&dir);
    let (mut tailscale, mut pi, mut way, mut owner) = (None, None, None, None);
    if let Some(port) = web.tailscale {
        let (name, login) = own_name(&manager, &asked, web.owner_terminal).await?;
        tailscale = Some(name);
        owner = login;
        let status = front::status(&asked).await;
        pi = status.as_ref().and_then(pi::served);
        // Where that is unknown it is not touched.
        way = match status.as_ref().map(front::taken) {
            Some(taken) => Some(front::choose(&taken, port, &dir)?),
            None => None,
        };
    }
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, web.port)).await;
    let tcp = tcp.map_err(|e| match e.kind() {
        ErrorKind::AddrInUse => Failure::invalid(format!(
            "port {} is taken by another program; name another with --port",
            web.port
        )),
        _ => Failure::from(e),
    })?;
    let unix = tailscale.is_some().then(|| socket(&dir)).transpose()?;
    // Elsewhere nobody tells whose a connection to 127.0.0.1 is.
    let front = match way {
        Some(front::Way::Free(port)) if cfg!(target_os = "linux") => {
            Some(front::Front::new(&asked, port)?)
        }
        _ => None,
    };
    let forwarded = front.as_ref().map(|f| f.listener()).transpose()?;
    let terminal = web.control && web.terminal;
    let mut record = Record {
        process: process::identify(std::process::id() as i32)
            .ok_or_else(|| Failure::invalid("this process cannot be told from others"))?,
        port: tcp.local_addr()?.port(),
        since: oms_core::now(),
        revision: oms_core::build().1.into(),
        tailscale: tailscale.clone(),
        tailnet_port: match way {
            Some(front::Way::Stands(port) | front::Way::Free(port)) => port,
            None => web.tailscale.flatten().unwrap_or(https()),
        },
        client: client(&asked),
        control: web.control,
        front: None,
        terminal,
        owner_terminal: owner.is_some(),
    };
    let generation = Arc::default();
    let tail = Arc::new(tail::Tail::new(Arc::clone(&generation))?);
    let pages = tail.clone();
    let server = Arc::new(Server {
        logins: Logins::open(&dir, clean)?,
        port: record.port,
        tailscale,
        tailnet_port: record.tailnet_port,
        pi,
        control: web.control,
        terminal: terminal || owner.is_some(),
        owner,
        acts: act::Acts::new(&dir),
        consoles: console::Panes::default(),
        board: snapshot::Board::start(manager.store.clone(), generation, move || pages.again()),
        tail,
        talk: talk::Talk::new(&paths.state),
        shown: shown::Shown::new(&dir),
        today: today::Today::open(&dir),
        reads: Arc::new(Semaphore::new(READS)),
        streams: Arc::new(Semaphore::new(STREAMS)),
        downloads: Arc::new(Semaphore::new(DOWNLOADS)),
        gpu: Arc::new(Semaphore::new(1)),
        manager,
    });
    if server.terminal {
        server.consoles.adopt(&server.manager.store).await;
    }
    let off = record.off();
    let work = async {
        // Other accounts can read what the browser is started with. Only on Linux the code
        // in it is of no use to them.
        let told = web.open && cfg!(target_os = "linux");
        let code = login::new_code(&dir, told, web.control, terminal)?;
        let write = |record: &Record| {
            let text = json!(record).to_string();
            write_atomic(&dir.join("server.json"), text.as_bytes())
        };
        let mut client = None;
        let mut why = None;
        if web.tailscale.is_some() && way.is_none() {
            why = Some("`serve status --json` gave no answer that OMS can read".into());
        }
        if let Some(front) = &front {
            let mut running = front.start();
            record.front = front.client();
            write(&record)?;
            match &mut running {
                Ok(c) => why = front.ready(c).await.err(),
                Err(e) => why = Some(e.message.clone()),
            }
            client = running.ok().filter(|_| why.is_none());
            // One that does not serve is not waited for.
            record.front = client.as_ref().and_then(|_| front.client());
        }
        write(&record)?;
        let served = client.is_some() || matches!(way, Some(front::Way::Stands(_)));
        announce(
            &record,
            &code,
            told,
            web.control,
            terminal,
            Some(served),
            json,
        );
        if record.tailscale.is_some() && !json {
            match client.is_some() {
                true => say!("\nTailscale leads your devices to it for as long as it runs."),
                false if served => {
                    let port = record.tailnet_port;
                    say!(
                        "\nTailscale leads port {port} to it already.\n{}",
                        record.off()
                    );
                }
                false => explain(&dir, &record, why.as_deref()),
            }
        }
        if web.open {
            let url = record.url();
            open(&if told { login_at(&url, &code) } else { url });
        }
        let changed = || {
            let front = front.as_ref().and_then(front::Front::client);
            write(&Record {
                front,
                ..record.clone()
            })
        };
        let kept = async {
            if let (Some(front), Some(client)) = (&front, client) {
                front.keep(client, changed).await;
            }
        };
        tokio::join!(
            server.tail.work(server.clone()),
            http::serve(server.clone(), tcp, unix, forwarded),
            kept,
            apps(&server),
        );
        Ok(())
    };
    // The signal first: it is listened for before anyone can know of this server.
    let ended = tokio::select! {
        biased;
        () = stop_signal() => Ok(ExitCode::SUCCESS),
        ended = work => ended.map(|()| ExitCode::FAILURE),
    };
    // The first lets nothing begin before the other waits.
    tokio::join!(server.acts.stop(), server.today.stop());
    let stays = stays(&dir);
    if let Some(front) = front {
        front.end().await;
    }
    for name in ["server.json", "code", "serve.sock"] {
        let _ = fs::remove_file(dir.join(name));
    }
    if stays {
        eprintln!("oms web: {off}");
    }
    ended
}

/// Has the pages told of what the apps in the terminals do, while one is open to hear it.
async fn apps(server: &Server) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let heard = server.terminal && server.streams.available_permits() < STREAMS;
        if heard && server.consoles.look(&server.manager.store).await {
            server.tail.apps();
        }
    }
}

/// Whether Tailscale goes on leading to the server that `server.json` names once that is over.
fn stays(dir: &Path) -> bool {
    let record = fs::read(dir.join("server.json")).ok();
    let record = record.and_then(|text| serde_json::from_slice::<Record>(&text).ok());
    record.is_some_and(|r| r.tailscale.is_some() && r.front.is_none())
}

/// Ends the client of a server that was killed. False where Tailscale led to a port that another
/// account could have had since: a login may have been shown to it.
fn leftover(dir: &Path) -> bool {
    let record = fs::read(dir.join("server.json")).ok();
    let record = record.and_then(|text| serde_json::from_slice::<Record>(&text).ok());
    let front = record.and_then(|r| r.front);
    if let Some(client) = &front {
        front::end(client);
    }
    front.is_none()
}

/// Held for as long as the server lives, also one that is killed.
fn claim(dir: &Path) -> Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    let options = options.write(true).create(true).truncate(false).mode(0o600);
    let lock = options.open(dir.join("lock"))?;
    // A killed server's last child has the lock too until it becomes another program.
    for _ in 0..100 {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
            Err(fs::TryLockError::WouldBlock) => {}
        }
        if let Some(r) = running(dir) {
            return Err(Failure::invalid(format!(
                "the web runs already, as PID {} on port {}; `oms web link` prints an address",
                r.process.pid, r.port
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err(Failure::invalid(
        "another `oms web` is just starting or ending",
    ))
}

/// What this computer is called in Tailscale, asked once.
async fn own_name(
    manager: &Manager,
    tailscale: &Tailscale,
    owner: bool,
) -> Result<(String, Option<String>)> {
    let (heard, login) = if owner {
        machines::web_network(&manager.store, tailscale).await?
    } else {
        (
            machines::network(&manager.store, tailscale, true).await?,
            None,
        )
    };
    let why = |what: String| Failure::invalid(format!("--tailscale needs Tailscale here: {what}"));
    if let Some(e) = heard.error {
        return Err(why(e));
    }
    let net = heard.net.unwrap_or_default();
    if net.backend != "Running" {
        return Err(why(format!("it is {}", net.backend)));
    }
    let own = net.devices.into_iter().find(|d| d.local);
    let name = own.and_then(|d| d.dns_name).map(|n| n.to_ascii_lowercase());
    let name =
        name.ok_or_else(|| why("it gives this computer no name; switch MagicDNS on".into()))?;
    if owner && login.is_none() {
        return Err(Failure::invalid(
            "--owner-terminal needs a verified personal owner of this Tailscale device",
        ));
    }
    Ok((name, login))
}

fn socket(dir: &Path) -> Result<UnixListener> {
    let path = dir.join("serve.sock");
    // Of a server that was killed: this one holds the lock.
    let _ = fs::remove_file(&path);
    UnixListener::bind(&path).map_err(|e| Failure::invalid(format!("{}: {e}", path.display())))
}

fn login_at(url: &str, code: &str) -> String {
    format!("{url}#login={code}")
}

fn announce(
    record: &Record,
    code: &str,
    local: bool,
    control: bool,
    terminal: bool,
    served: Option<bool>,
    json: bool,
) {
    let here = login_at(&record.url(), code);
    // A code whose address a browser got as an argument is not for other devices.
    let there = record.tailnet().filter(|_| !local);
    let there = there.map(|url| login_at(&url, code));
    if json {
        say!(
            "{}",
            json!({"pid": record.process.pid, "url": here, "tailnet_url": there,
                "tailnet_served": served, "code": code, "control": control,
                "terminal": terminal, "owner_terminal": control && record.owner_terminal})
        );
        return;
    }
    say!("Open this within 10 minutes. It works once:\n  {here}");
    if control && !login::acts(Door::Local) {
        say!("This one only reads.");
    }
    if let Some(there) = there {
        say!("or, on another device of yours in Tailscale:\n  {there}");
    } else if let Some(url) = record.tailnet() {
        say!("For {url} on another device `oms web link` prints a code.");
    }
    say!("The code alone, to type it: {code}");
    if control {
        say!("This login may also stop runs, judge results, apply patches and look at machines.");
        say!("{WRITES}");
        if record.owner_terminal {
            say!("{OWNER}");
        } else if terminal {
            say!("{TERMINAL}");
        }
    } else {
        say!("It reads all that OMS shows, also what is said in your open Pi sessions.");
    }
}

/// Where the client does not serve: the way that needs root, which OMS names and never takes.
fn explain(dir: &Path, record: &Record, why: Option<&str>) {
    if let Some(why) = why {
        say!("\nTailscale does not lead to it yet:\n  {why}");
    }
    let to = remote::sh(&format!("unix:{}", dir.join("serve.sock").display()));
    let (client, port) = (&record.client, record.tailnet_port);
    say!(
        "\nRun one of these once with sudo. The first lets your user serve, and OMS does the rest \
         at its next start; the second leads your devices here for good. Tailscale takes a socket \
         only from root, also where it runs as you.\n  \
         {client} set --operator=$USER\n  {client} serve --bg --https={port} {to}"
    );
    say!("{}", record.off());
}

/// Best effort: the address was printed as well.
fn open(url: &str) {
    let program = match cfg!(target_os = "macos") {
        true => "open",
        false => "xdg-open",
    };
    let started = tokio::process::Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Ctrl-C ends the server and not the browser.
        .process_group(0)
        .spawn();
    if let Err(e) = started {
        eprintln!("oms web: {program}: {e}");
    }
}

fn status(json: bool) -> Result<ExitCode> {
    let record = running(&place()?);
    if json {
        say!("{}", json!({"running": record.is_some(), "server": record}));
    } else if let Some(r) = &record {
        let age = oms_core::projects::ago(oms_core::now() - r.since);
        say!(
            "{} runs since {age}, as PID {}, revision {}",
            r.url(),
            r.process.pid,
            r.revision
        );
        if let Some(url) = r.tailnet() {
            say!("{url} too, while Tailscale Serve passes it on");
        }
        if r.control {
            say!(
                "Logins given for it may stop runs, judge results, apply patches and look at machines."
            );
            say!("{WRITES}");
            if r.owner_terminal {
                say!("{OWNER}");
            } else if r.terminal {
                say!("{TERMINAL}");
            }
        }
        if r.revision != oms_core::build().1 {
            say!("This command is of another revision; start `oms web` anew to use it there.");
        }
    } else {
        say!("the web does not run");
    }
    Ok(match record {
        Some(_) => ExitCode::SUCCESS,
        None => ExitCode::FAILURE,
    })
}

fn link(control: bool, terminal: bool, json: bool) -> Result<ExitCode> {
    let dir = place()?;
    let record = needed(&dir)?;
    if terminal && !control {
        return Err(Failure::invalid("--terminal requires --control"));
    }
    if control && !record.control {
        return Err(Failure::invalid(
            "this server only reads; start it with `oms web --control`",
        ));
    }
    if terminal && record.owner_terminal {
        return Err(Failure::invalid(
            "this server only allows terminals for its Tailscale owner; use `oms web link --control` through Tailscale Serve",
        ));
    }
    if terminal && !record.terminal {
        return Err(Failure::invalid(
            "this server does not allow a terminal; start it with `oms web --control --terminal`",
        ));
    }
    let code = login::new_code(&dir, false, control, terminal)?;
    announce(&record, &code, false, control, terminal, None, json);
    Ok(ExitCode::SUCCESS)
}

async fn stop() -> Result<ExitCode> {
    let Some(record) = running(&place()?) else {
        say!("the web does not run");
        return Ok(ExitCode::SUCCESS);
    };
    terminate(&record.process);
    let until = Instant::now() + STOP_WAIT;
    while process::is_alive(&record.process) {
        if Instant::now() > until {
            let text = format!("PID {} was asked to end and still runs", record.process.pid);
            return Err(Failure::new(FailureKind::Timeout, text));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    say!("The web has ended. Agents and commands go on.");
    if record.tailscale.is_some() && record.front.is_none() {
        say!("{}", record.off());
    }
    Ok(ExitCode::SUCCESS)
}

/// Asks exactly this process to end: its number may be another's by now.
fn terminate(id: &ProcessId) {
    use rustix::process::{Pid, Signal};
    let Some(pid) = Pid::from_raw(id.pid) else {
        return;
    };
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{PidfdFlags, pidfd_open, pidfd_send_signal};
        // Opened before the check, so that it stays with the process that was checked.
        if let Ok(handle) = pidfd_open(pid, PidfdFlags::empty())
            && process::is_alive(id)
        {
            let _ = pidfd_send_signal(&handle, Signal::TERM);
        }
    }
    #[cfg(not(target_os = "linux"))]
    if process::is_alive(id) {
        let _ = rustix::process::kill_process(pid, Signal::TERM);
    }
}
