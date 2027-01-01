//! Connections and what holds for every request: who may connect, for how long, under
//! which name, and what each reply says to the browser. Ends in `api`.
use super::{
    Server, api,
    login::{Door, Known},
    tail::Stream,
};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::{Body, Bytes, Frame, Incoming, SizeHint},
    header::{self, HeaderName, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use oms_core::types::{Failure, FailureKind};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    convert::Infallible,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, OnceLock},
    task::{Context, Poll, Waker, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, UnixListener},
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::AbortHandle,
    time::{Instant, Sleep, sleep_until},
};

/// Every request with its headers, at most.
const HEAD: usize = 16 * 1024;
const WAITS: Waits = Waits {
    head: Duration::from_secs(5),
    idle: Duration::from_secs(30),
    write: Duration::from_secs(10),
};
/// Connections with a login, and at each door those that have shown none, which every one is
/// until its first request is read. Tailscale takes one for each of the 30 files of the page at
/// once, for each tab that a browser brings back, and nobody asks again for a file that was cut off.
const KNOWN: usize = 128;
const STRANGERS: usize = 192;

macro_rules! font {
    ($name:literal) => {
        (
            concat!("/katex/fonts/KaTeX_", $name, ".woff2"),
            "font/woff2",
            include_bytes!(concat!("ui/katex/fonts/KaTeX_", $name, ".woff2")),
        )
    };
}

/// The page, which is in the binary. It holds nothing of the user's.
const FILES: &[(&str, &str, &[u8])] = &[
    ("/", HTML, include_bytes!("ui/index.html")),
    ("/act.js", JS, include_bytes!("ui/act.js")),
    ("/app.css", CSS, include_bytes!("ui/app.css")),
    ("/api.js", JS, include_bytes!("ui/api.js")),
    ("/app.js", JS, include_bytes!("ui/app.js")),
    ("/box.js", JS, include_bytes!("ui/box.js")),
    ("/code.js", JS, include_bytes!("ui/code.js")),
    ("/computers.js", JS, include_bytes!("ui/computers.js")),
    ("/files.js", JS, include_bytes!("ui/files.js")),
    ("/flow.js", JS, include_bytes!("ui/flow.js")),
    ("/shown.js", JS, include_bytes!("ui/shown.js")),
    ("/desk.js", JS, include_bytes!("ui/desk.js")),
    ("/diff.js", JS, include_bytes!("ui/diff.js")),
    ("/dom.js", JS, include_bytes!("ui/dom.js")),
    ("/lines.js", JS, include_bytes!("ui/lines.js")),
    ("/live.js", JS, include_bytes!("ui/live.js")),
    ("/machine.js", JS, include_bytes!("ui/machine.js")),
    ("/math.js", JS, include_bytes!("ui/math.js")),
    ("/md.js", JS, include_bytes!("ui/md.js")),
    ("/notices.js", JS, include_bytes!("ui/notices.js")),
    ("/push-worker.js", JS, include_bytes!("ui/push-worker.js")),
    ("/parts.js", JS, include_bytes!("ui/parts.js")),
    ("/project.js", JS, include_bytes!("ui/project.js")),
    ("/report.js", JS, include_bytes!("ui/report.js")),
    ("/structure.js", JS, include_bytes!("ui/structure.js")),
    ("/coordinates.js", JS, include_bytes!("ui/coordinates.js")),
    ("/molecule.js", JS, include_bytes!("ui/molecule.js")),
    (
        "/3dmol/viewer.mjs",
        JS,
        include_bytes!("ui/3dmol/viewer.mjs"),
    ),
    (
        "/3dmol/LICENSE.txt",
        TEXT,
        include_bytes!("ui/3dmol/LICENSE.txt"),
    ),
    (
        "/3dmol/NOTICES.txt",
        TEXT,
        include_bytes!("ui/3dmol/NOTICES.txt"),
    ),
    ("/plot.js", JS, include_bytes!("ui/plot.js")),
    ("/run.js", JS, include_bytes!("ui/run.js")),
    ("/talk.js", JS, include_bytes!("ui/talk.js")),
    ("/today.js", JS, include_bytes!("ui/today.js")),
    ("/views.js", JS, include_bytes!("ui/views.js")),
    ("/voice.js", JS, include_bytes!("ui/voice.js")),
    ("/workspace.js", JS, include_bytes!("ui/workspace.js")),
    ("/studio.js", JS, include_bytes!("ui/studio.js")),
    ("/console.js", JS, include_bytes!("ui/console.js")),
    ("/terminal.js", JS, include_bytes!("ui/terminal.js")),
    ("/xterm/xterm.mjs", JS, include_bytes!("ui/xterm/xterm.mjs")),
    (
        "/xterm/xterm.css",
        CSS,
        include_bytes!("ui/xterm/xterm.css"),
    ),
    ("/xterm/LICENSE", TEXT, include_bytes!("ui/xterm/LICENSE")),
    (
        "/manifest.webmanifest",
        MANIFEST,
        include_bytes!("ui/manifest.webmanifest"),
    ),
    ("/icon-192.png", PNG, include_bytes!("ui/icon-192.png")),
    ("/icon-512.png", PNG, include_bytes!("ui/icon-512.png")),
    // Draws formulas; not ours, see ui/katex/README.md.
    (
        "/katex/LICENSES.txt",
        TEXT,
        include_bytes!("ui/katex/LICENSES.txt"),
    ),
    (
        "/katex/katex.min.css",
        CSS,
        include_bytes!("ui/katex/katex.min.css"),
    ),
    (
        "/katex/katex.min.js",
        JS,
        include_bytes!("ui/katex/katex.min.js"),
    ),
    (
        "/katex/mhchem.min.js",
        JS,
        include_bytes!("ui/katex/mhchem.min.js"),
    ),
    font!("AMS-Regular"),
    font!("Caligraphic-Bold"),
    font!("Caligraphic-Regular"),
    font!("Fraktur-Bold"),
    font!("Fraktur-Regular"),
    font!("Main-Bold"),
    font!("Main-BoldItalic"),
    font!("Main-Italic"),
    font!("Main-Regular"),
    font!("Math-BoldItalic"),
    font!("Math-Italic"),
    font!("SansSerif-Bold"),
    font!("SansSerif-Italic"),
    font!("SansSerif-Regular"),
    font!("Script-Regular"),
    font!("Size1-Regular"),
    font!("Size2-Regular"),
    font!("Size3-Regular"),
    font!("Size4-Regular"),
    font!("Typewriter-Regular"),
];
const HTML: &str = "text/html; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "text/javascript; charset=utf-8";
const MANIFEST: &str = "application/manifest+json";
const PNG: &str = "image/png";
const TEXT: &str = "text/plain; charset=utf-8";

const HEADERS: &[(&str, &str)] = &[
    (
        "content-security-policy",
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
         font-src 'self'; connect-src 'self'; manifest-src 'self'; base-uri 'none'; \
         form-action 'none'; frame-ancestors 'none'",
    ),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "no-referrer"),
    ("cache-control", "no-store"),
    ("cross-origin-resource-policy", "same-origin"),
    // Whoever opened the page could go on to send its window wrong codes in our name.
    ("cross-origin-opener-policy", "same-origin"),
];

/// Why a request gets no answer.
pub struct Refusal {
    pub status: StatusCode,
    pub kind: Value,
    pub message: String,
}

impl Refusal {
    pub fn new(status: StatusCode, kind: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            kind: kind.into(),
            message: message.into(),
        }
    }
    pub fn busy(message: &str) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "busy", message)
    }
    pub fn missing(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
    pub fn method(message: &str) -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            message,
        )
    }
    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }
}

impl From<Failure> for Refusal {
    fn from(e: Failure) -> Self {
        Self {
            status: match e.kind {
                FailureKind::InvalidRequest => StatusCode::BAD_REQUEST,
                FailureKind::Timeout | FailureKind::LimitReached => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::INTERNAL_SERVER_ERROR,
            },
            kind: json!(e.kind),
            message: e.message,
        }
    }
}

/// A reply's body.
pub enum Out {
    Text(Bytes),
    Events(Box<Stream>),
    /// Bytes of which so many are still to come.
    File {
        left: u64,
        more: mpsc::Receiver<io::Result<Bytes>>,
    },
}

pub type Reply = Response<Out>;

/// Every body of the API says when it was made.
pub fn told(status: StatusCode, mut body: Value) -> Reply {
    body["now"] = oms_core::now().into();
    let mut reply = Response::new(Out::Text(body.to_string().into()));
    *reply.status_mut() = status;
    let json = HeaderValue::from_static("application/json");
    reply.headers_mut().insert(header::CONTENT_TYPE, json);
    reply
}

impl From<Refusal> for Reply {
    fn from(e: Refusal) -> Self {
        let error = json!({"kind": e.kind, "message": e.message});
        let mut reply = told(e.status, json!({ "error": error }));
        if e.status == StatusCode::SERVICE_UNAVAILABLE {
            let soon = HeaderValue::from_static("5");
            reply.headers_mut().insert(header::RETRY_AFTER, soon);
        }
        reply
    }
}

/// Accepts until the server stops.
pub async fn serve(
    server: Arc<Server>,
    tcp: TcpListener,
    unix: Option<UnixListener>,
    forwarded: Option<TcpListener>,
) {
    let known = Arc::new(Semaphore::new(KNOWN));
    let gate = |door| {
        Arc::new(Gate {
            door,
            known: known.clone(),
            strangers: Mutex::default(),
        })
    };
    let (local, tailnet) = (gate(Door::Local), gate(Door::Tailnet));
    loop {
        let accepted = tokio::select! {
            got = tcp.accept() => got.and_then(|(io, peer)| {
                if ours(&io, peer, false)? {
                    admit(io, &local, &server);
                }
                Ok(())
            }),
            got = passed(forwarded.as_ref()) => got.and_then(|(io, peer)| {
                if ours(&io, peer, true)? {
                    admit(io, &tailnet, &server);
                }
                Ok(())
            }),
            got = accept(unix.as_ref()) => got.map(|io| {
                let me = rustix::process::getuid().as_raw();
                if io.peer_cred().is_ok_and(|c| c.uid() == 0 || c.uid() == me) {
                    admit(io, &tailnet, &server);
                }
            }),
        };
        if let Err(e) = accepted {
            // Such as no more files: it may pass, and must not spin.
            eprintln!("oms web: {e}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        // However many come at once, each is read before the next ones push it out.
        tokio::task::yield_now().await;
    }
}

async fn accept(unix: Option<&UnixListener>) -> io::Result<tokio::net::UnixStream> {
    match unix {
        Some(unix) => Ok(unix.accept().await?.0),
        None => std::future::pending().await,
    }
}

async fn passed(tcp: Option<&TcpListener>) -> io::Result<(tokio::net::TcpStream, SocketAddr)> {
    match tcp {
        Some(tcp) => tcp.accept().await,
        None => std::future::pending().await,
    }
}

/// Whether the other end of a loopback connection is a process of this user, or of root where
/// a daemon may be. Anyone with an account here can connect; elsewhere than on Linux nobody
/// tells who did.
#[cfg(target_os = "linux")]
fn ours(io: &tokio::net::TcpStream, peer: SocketAddr, daemon: bool) -> io::Result<bool> {
    let me = rustix::process::getuid().as_raw();
    let who = owner(peer, io.local_addr()?)?;
    Ok(who == Some(me) || (daemon && who == Some(0)))
}

#[cfg(not(target_os = "linux"))]
fn ours(_: &tokio::net::TcpStream, _: SocketAddr, _: bool) -> io::Result<bool> {
    Ok(true)
}

/// The user of the open connection that is at `peer` on its own end, and goes to `here`. The
/// kernel is asked for this one alone (sock_diag(7)): its table in /proc has those of
/// everybody, and whoever is to be kept out could make it long.
#[cfg(target_os = "linux")]
fn owner(peer: SocketAddr, here: SocketAddr) -> io::Result<Option<u32>> {
    use rustix::{
        io::Errno,
        net::{
            AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType, netlink::SOCK_DIAG, recv,
            send, socket_with,
        },
    };
    use std::net::IpAddr;
    const HEAD: usize = 16; // nlmsghdr
    const ASKED: usize = HEAD + 56; // and inet_diag_req_v2
    const TOLD: usize = HEAD + 72; // and inet_diag_msg
    const BY_FAMILY: u16 = 20;
    const ERROR: u16 = 2;
    const TCP: u8 = 6;
    const OPEN: u8 = 1;
    let (IpAddr::V4(from), IpAddr::V4(to)) = (peer.ip(), here.ip()) else {
        return Ok(None);
    };
    let mut ask = [0; ASKED];
    let mut put = |at: usize, bytes: &[u8]| ask[at..at + bytes.len()].copy_from_slice(bytes);
    put(0, &(ASKED as u32).to_ne_bytes());
    put(4, &BY_FAMILY.to_ne_bytes());
    put(6, &1_u16.to_ne_bytes()); // a request
    put(HEAD, &[AddressFamily::INET.as_raw() as u8, TCP]);
    put(HEAD + 4, &(1_u32 << OPEN).to_ne_bytes());
    put(HEAD + 8, &peer.port().to_be_bytes());
    put(HEAD + 10, &here.port().to_be_bytes());
    put(HEAD + 12, &from.octets());
    put(HEAD + 28, &to.octets());
    put(HEAD + 48, &[0xff; 8]); // whichever socket is there

    let (family, kind) = (AddressFamily::NETLINK, SocketType::DGRAM);
    let kernel = socket_with(family, kind, SocketFlags::CLOEXEC, Some(SOCK_DIAG))?;
    send(&kernel, &ask, SendFlags::empty())?;
    let mut told = [0; 1024];
    // It answered while it was asked.
    let (_, n) = recv(&kernel, &mut told[..], RecvFlags::DONTWAIT)?;
    let word = |at: usize| u32::from_ne_bytes([told[at], told[at + 1], told[at + 2], told[at + 3]]);
    let kind = u16::from_ne_bytes([told[4], told[5]]);
    if kind == ERROR && n >= HEAD + 4 {
        let e = io::Error::from_raw_os_error((word(HEAD) as i32).wrapping_neg());
        return match e.raw_os_error() == Some(Errno::NOENT.raw_os_error()) {
            true => Ok(None),
            false => Err(e),
        };
    }
    if kind != BY_FAMILY || n < TOLD {
        return Err(io::Error::other(
            "the kernel does not say whose a connection is",
        ));
    }
    // One that was closed belongs to nobody, which reads as root.
    Ok((told[HEAD + 1] == OPEN).then(|| word(HEAD + 64)))
}

/// How long a client may take.
#[derive(Clone, Copy)]
struct Waits {
    head: Duration,
    /// Between two requests.
    idle: Duration,
    /// Until it takes some more of a reply.
    write: Duration,
}

/// What of a connection is waited for now, and since when.
#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Head,
    Idle,
    /// An answer is made or sent; a stream stays here.
    Busy,
}

/// Shared by a connection and the reply it sends.
#[derive(Clone)]
struct Pace(Arc<Mutex<Waited>>);

struct Waited {
    phase: Phase,
    since: Instant,
    /// Of a read without a limit, which gets one when the reply is done: hyper does not
    /// ask to read again by itself.
    reader: Option<Waker>,
}

impl Pace {
    fn now(&self) -> MutexGuard<'_, Waited> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn enter(&self, phase: Phase) {
        let mut now = self.now();
        (now.phase, now.since) = (phase, Instant::now());
        if let Some(reader) = now.reader.take() {
            reader.wake();
        }
    }
}

/// The connections of one door. One that has shown no login makes room for a newer one:
/// however many come without, whoever has one gets in.
struct Gate {
    door: Door,
    known: Arc<Semaphore>,
    strangers: Mutex<VecDeque<AbortHandle>>,
}

impl Gate {
    fn strangers(&self) -> MutexGuard<'_, VecDeque<AbortHandle>> {
        self.strangers.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn enter(&self, connection: AbortHandle) {
        let mut all = self.strangers();
        all.retain(|c| !c.is_finished());
        if all.len() == STRANGERS
            && let Some(oldest) = all.pop_front()
        {
            oldest.abort();
        }
        all.push_back(connection);
    }
    /// The connection that this is called in is that of somebody with a login.
    fn know(&self) -> Result<OwnedSemaphorePermit, Refusal> {
        let place = self.known.clone().try_acquire_owned();
        let place = place.map_err(|_| Refusal::busy("too many connections are open"))?;
        self.strangers().retain(|c| c.id() != tokio::task::id());
        Ok(place)
    }
}

fn admit<T>(io: T, gate: &Arc<Gate>, server: &Arc<Server>)
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (io, pace) = Paced::new(io, WAITS);
    let (mine, server) = (gate.clone(), server.clone());
    let connection = tokio::spawn(async move {
        let place = OnceLock::new();
        let service = service_fn(|request| {
            pace.enter(Phase::Busy);
            let turn = Turn(pace.clone());
            let (server, gate, place) = (&server, &mine, &place);
            async move { Ok::<_, Infallible>(answer(server, gate, place, turn, request).await) }
        });
        // A client that breaks off or keeps us waiting is no failure of ours.
        let _ = http().serve_connection(TokioIo::new(io), service).await;
    });
    gate.enter(connection.abort_handle());
}

fn http() -> http1::Builder {
    let mut http = http1::Builder::new();
    // Its own limit for heads would also end a connection that waits between two.
    http.header_read_timeout(None).max_buf_size(HEAD);
    http
}

/// Lasts from a request to the end of its reply, also of one that breaks off.
struct Turn(Pace);

impl Drop for Turn {
    fn drop(&mut self) {
        self.0.enter(Phase::Idle);
    }
}

/// A body that knows when it was handed over.
struct Sent {
    out: Out,
    _turn: Turn,
}

impl Body for Sent {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let next = match &mut self.out {
            Out::Text(text) => Some(std::mem::take(text)).filter(|t| !t.is_empty()),
            Out::Events(stream) => ready!(stream.poll_next(cx)),
            Out::File { left: 0, .. } => None,
            Out::File { left, more } => match ready!(more.poll_recv(cx)) {
                Some(Ok(piece)) => {
                    *left -= piece.len() as u64;
                    Some(piece)
                }
                // Then the connection breaks, and the client knows that something is missing.
                Some(Err(e)) => return Poll::Ready(Some(Err(e))),
                None => return Poll::Ready(Some(Err(io::ErrorKind::UnexpectedEof.into()))),
            },
        };
        Poll::Ready(next.map(|text| Ok(Frame::data(text))))
    }
    fn is_end_stream(&self) -> bool {
        matches!(&self.out, Out::Text(text) if text.is_empty())
    }
    fn size_hint(&self) -> SizeHint {
        match &self.out {
            Out::Text(text) => SizeHint::with_exact(text.len() as u64),
            Out::Events(_) => SizeHint::default(),
            Out::File { left, .. } => SizeHint::with_exact(*left),
        }
    }
}

/// The session that a request brings, if it is one, and what it may do.
fn session(server: &Server, door: Door, headers: &HeaderMap) -> Option<(String, Known)> {
    let cookies = headers.get_all(header::COOKIE).into_iter();
    let cookies = cookies.filter_map(|c| c.to_str().ok());
    let mut tokens = cookies
        .flat_map(|c| c.split(';'))
        .filter_map(|c| c.trim().strip_prefix("oms_web="));
    let now = oms_core::now();
    let (token, mut known) =
        tokens.find_map(|t| Some((t.to_string(), server.logins.knows(t, door, now)?)))?;
    if let Some(owner) = &server.owner {
        // Serve replaces the identity header. Trust it only at its own door and never
        // remember a match for a later request, even on the same HTTP connection.
        let mut names = headers.get_all("tailscale-user-login").iter();
        known.terminal = known.control
            && door == Door::Tailnet
            && names
                .next()
                .is_some_and(|v| v.as_bytes() == owner.as_bytes())
            && names.next().is_none();
    }
    Some((token, known))
}

async fn answer(
    server: &Arc<Server>,
    gate: &Gate,
    place: &OnceLock<OwnedSemaphorePermit>,
    turn: Turn,
    request: Request<Incoming>,
) -> Response<Sent> {
    let door = gate.door;
    let session = session(server, door, request.headers());
    let known = session.is_some();
    let posts = api::posts(request.uri().path());
    let reply = async {
        if known && place.get().is_none() {
            let _ = place.set(gate.know()?);
        }
        guard(server, door, request.headers(), request.uri())?;
        api::route(server, door, session, request).await
    };
    let mut reply = reply.await.unwrap_or_else(Reply::from);
    for (name, value) in HEADERS {
        if *name == "cache-control" && reply.headers().contains_key(*name) {
            continue;
        }
        reply.headers_mut().insert(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    if reply.status() == StatusCode::METHOD_NOT_ALLOWED {
        let allowed = HeaderValue::from_static(if posts { "POST" } else { "GET, HEAD" });
        reply.headers_mut().insert(header::ALLOW, allowed);
    }
    if place.get().is_none() || !known {
        // It would keep a place from others.
        let close = HeaderValue::from_static("close");
        reply.headers_mut().insert(header::CONNECTION, close);
    }
    reply.map(|out| Sent { out, _turn: turn })
}

pub fn no_place(_: tokio::sync::AcquireError) -> Refusal {
    Refusal::busy("the server stops")
}

/// Refuses what another page of the browser could send, or a name that somebody else let
/// point here.
fn guard(
    server: &Server,
    door: Door,
    headers: &HeaderMap,
    uri: &hyper::Uri,
) -> Result<(), Refusal> {
    let one = |name: &HeaderName| {
        let mut all = headers.get_all(name).into_iter();
        let first = all.next().map(|v| v.to_str().unwrap_or("?"));
        // Which of two is meant, nobody can tell.
        all.next().map_or(first, |_| Some("?"))
    };
    let forwarded = HeaderName::from_static("x-forwarded-host");
    let said = one(&header::HOST);
    let said = match door {
        Door::Local => said,
        // Serve puts there what the browser asked for.
        Door::Tailnet => one(&forwarded).or(said),
    };
    let host = said.unwrap_or_default().to_ascii_lowercase();
    let origin = server.origin(door, &host).filter(|_| uri.host().is_none());
    let Some(origin) = origin else {
        return Err(Refusal::new(
            StatusCode::MISDIRECTED_REQUEST,
            "wrong_host",
            "OMS is not served under this name",
        ));
    };
    let foreign = |what: &str| {
        let message = format!("{what} is not this page");
        Err(Refusal::new(StatusCode::FORBIDDEN, "wrong_origin", message))
    };
    if one(&header::ORIGIN).is_some_and(|o| !o.eq_ignore_ascii_case(&origin)) {
        return foreign("the origin of the request");
    }
    let site = one(&HeaderName::from_static("sec-fetch-site"));
    if uri.path().starts_with("/api/") && site.is_some_and(|s| s != "same-origin" && s != "none") {
        return foreign("the site that sent the request");
    }
    Ok(())
}

/// Whether the browser unpacks deflate. `deflate;q=0` says that it does not.
fn unpacks(headers: &HeaderMap) -> bool {
    let all = headers.get_all(header::ACCEPT_ENCODING).iter();
    let mut named = all
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','));
    named.any(|one| {
        let (name, weight) = one.split_once(';').unwrap_or((one, ""));
        let weight = weight.split_once('=').map(|(_, q)| q.trim().parse());
        name.trim().eq_ignore_ascii_case("deflate") && weight != Some(Ok(0.0))
    })
}

/// A file of the page with deflate, which is made once.
fn packed(at: usize) -> Bytes {
    static PACKED: [OnceLock<Bytes>; FILES.len()] = [const { OnceLock::new() }; FILES.len()];
    let pack = || miniz_oxide::deflate::compress_to_vec_zlib(FILES[at].2, 6).into();
    PACKED[at].get_or_init(pack).clone()
}

/// The page itself, which needs no login. Its parts are the same for everybody, so a browser
/// keeps them and asks each time only whether they changed.
pub fn file(method: &Method, path: &str, headers: &HeaderMap) -> Result<Reply, Refusal> {
    let at = FILES.iter().position(|(at, ..)| *at == path);
    let at = at.ok_or_else(|| Refusal::missing("there is no such page"))?;
    let (_, kind, bytes) = FILES[at];
    reads(method)?;
    // Tailscale passes on what it gets, and a phone loads all of it after an update. Only what is
    // the same for everybody is packed: the size of an answer with secrets would tell of them.
    let packs = [HTML, CSS, JS].contains(&kind);
    let deflate = packs && unpacks(headers);
    let body = if deflate {
        packed(at)
    } else {
        Bytes::from_static(bytes)
    };
    let mut reply = Response::new(Out::Text(body));
    let mut say = |name, value| {
        reply
            .headers_mut()
            .insert(name, HeaderValue::from_static(value))
    };
    say(header::CONTENT_TYPE, kind);
    if packs {
        say(header::VARY, "accept-encoding");
    }
    if deflate {
        // What zlib writes has this name. Gzip would need nine crates or a header of our own.
        say(header::CONTENT_ENCODING, "deflate");
    }
    if path != "/" {
        let mut hash = DefaultHasher::new();
        bytes.hash(&mut hash);
        let form = if deflate { "-deflate" } else { "" };
        let tag = format!("\"{:016x}{form}\"", hash.finish());
        let known = headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(',')
                    .any(|t| t.trim().trim_start_matches("W/") == tag)
            });
        if known {
            *reply.status_mut() = StatusCode::NOT_MODIFIED;
            *reply.body_mut() = Out::Text(Bytes::new());
        }
        let tag = HeaderValue::from_str(&tag).expect("hex digits");
        reply.headers_mut().insert(header::ETAG, tag);
        let ask = HeaderValue::from_static("no-cache");
        reply.headers_mut().insert(header::CACHE_CONTROL, ask);
    }
    Ok(reply)
}

/// Everything here but what [`api::posts`] names is only read.
pub fn reads(method: &Method) -> Result<(), Refusal> {
    if matches!(*method, Method::GET | Method::HEAD) {
        return Ok(());
    }
    Err(Refusal::method("this can only be read"))
}

/// A connection that ends when it keeps us waiting, which hyper leaves to us.
struct Paced<T> {
    io: T,
    waits: Waits,
    pace: Pace,
    read_by: Pin<Box<Sleep>>,
    write_by: Option<Pin<Box<Sleep>>>,
}

impl<T> Paced<T> {
    fn new(io: T, waits: Waits) -> (Self, Pace) {
        let since = Instant::now();
        let pace = Pace(Arc::new(Mutex::new(Waited {
            phase: Phase::Head,
            since,
            reader: None,
        })));
        let paced = Self {
            io,
            waits,
            pace: pace.clone(),
            read_by: Box::pin(sleep_until(since)),
            write_by: None,
        };
        (paced, pace)
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Paced<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        let had = buf.filled().len();
        let read = Pin::new(&mut this.io).poll_read(cx, buf);
        let mut now = this.pace.now();
        if read.is_ready() {
            // The first bytes of the next request.
            if now.phase == Phase::Idle && buf.filled().len() > had {
                (now.phase, now.since) = (Phase::Head, Instant::now());
            }
            return read;
        }
        let limit = match now.phase {
            Phase::Head => this.waits.head,
            Phase::Idle => this.waits.idle,
            Phase::Busy => {
                now.reader = Some(cx.waker().clone());
                return Poll::Pending;
            }
        };
        let by = now.since + limit;
        drop(now);
        if this.read_by.deadline() != by {
            this.read_by.as_mut().reset(by);
        }
        ready!(this.read_by.as_mut().poll(cx));
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl<T: AsyncWrite + Unpin> Paced<T> {
    fn stalls<V>(
        &mut self,
        cx: &mut Context<'_>,
        done: Poll<io::Result<V>>,
    ) -> Poll<io::Result<V>> {
        if done.is_ready() {
            self.write_by = None;
            return done;
        }
        let by = Instant::now() + self.waits.write;
        let by = || Box::pin(sleep_until(by));
        ready!(self.write_by.get_or_insert_with(by).as_mut().poll(cx));
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Paced<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let done = Pin::new(&mut self.io).poll_write(cx, buf);
        self.stalls(cx, done)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let done = Pin::new(&mut self.io).poll_write_vectored(cx, bufs);
        self.stalls(cx, done)
    }
    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, duplex},
        time::timeout,
    };

    /// A connection that answers every request with `size` bytes, and its client.
    fn client(waits: Waits, size: usize) -> tokio::io::DuplexStream {
        let (client, io) = duplex(256);
        let (io, pace) = Paced::new(io, waits);
        tokio::spawn(async move {
            let service = service_fn(|_: Request<Incoming>| {
                pace.enter(Phase::Busy);
                let turn = Turn(pace.clone());
                let out = Out::Text(vec![b'x'; size].into());
                async { Ok::<_, Infallible>(Response::new(Sent { out, _turn: turn })) }
            });
            http().serve_connection(TokioIo::new(io), service).await
        });
        client
    }
    const LONG: Duration = Duration::from_secs(60);
    const SHORT: Duration = Duration::from_millis(100);
    const ASK: &[u8] = b"GET / HTTP/1.1\r\n\r\n";

    #[tokio::test]
    async fn a_connection_that_waits_between_two_requests_ends() {
        let waits = Waits {
            head: LONG,
            idle: SHORT,
            write: LONG,
        };
        let mut client = client(waits, 1);
        client.write_all(ASK).await.unwrap();
        let mut got = Vec::new();
        let all = timeout(LONG / 2, client.read_to_end(&mut got)).await;
        assert!(all.expect("it never ends").is_ok() && got.ends_with(b"\r\nx"));
    }

    #[tokio::test]
    async fn a_client_that_takes_nothing_loses_the_connection() {
        let waits = Waits {
            head: LONG,
            idle: LONG,
            write: SHORT,
        };
        let mut client = client(waits, 100_000);
        client.write_all(ASK).await.unwrap();
        tokio::time::sleep(SHORT * 10).await;
        let mut got = Vec::new();
        let all = timeout(LONG / 2, client.read_to_end(&mut got)).await;
        assert!(all.expect("it never ends").is_ok() && got.len() < 1000);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_connection_belongs_to_whoever_holds_its_other_end() {
        use std::net::{TcpListener, TcpStream};
        let me = rustix::process::getuid().as_raw();
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let here = server.local_addr().unwrap();
        // A client with an IPv6 socket is the same.
        for name in ["127.0.0.1", "::ffff:127.0.0.1"] {
            let client = TcpStream::connect((name, here.port())).unwrap();
            let (io, peer) = server.accept().unwrap();
            assert_eq!(owner(peer, here).unwrap(), Some(me), "{name}");
            let other = (peer.ip(), if peer.port() == 1 { 2 } else { 1 }).into();
            assert_eq!(owner(other, here).unwrap(), None);
            drop(client);
            let _ = std::io::Read::read(&mut &io, &mut [0]);
            assert_eq!(owner(peer, here).unwrap(), None, "{name}");
        }
    }
}
