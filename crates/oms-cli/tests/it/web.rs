//! `oms web`: the real server, asked over plain sockets.
use crate::remote;
use crate::rig::*;
use oms_core::{
    store::Store,
    types::{Action, Mode, ProcessId, RunRecord, RunStatus, Verdict},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Output, Stdio},
    time::{Duration, Instant},
};

mod archive;
mod console;
mod talk;
#[cfg(target_os = "linux")]
mod today;

const STATE: &str = ".local/state/oms";
const WAIT: Duration = Duration::from_secs(30);
#[cfg(target_os = "linux")]
const ACTIONS: &str = ".local/state/oms/web/actions.jsonl";
const ACTS: &str = "Content-Type: application/json\r\nX-OMS-Act: 1\r\n";

/// A server of a rig, and a browser that may have logged in.
struct Web {
    child: Child,
    port: u16,
    /// Asked here, as Tailscale does, and not at its port.
    door: Option<PathBuf>,
    code: String,
    cookie: String,
}

/// What a browser would get.
struct Got {
    status: u16,
    head: String,
    body: String,
    bytes: Vec<u8>,
}

impl Got {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("{e}: {}", self.body))
    }
    fn kind(&self) -> String {
        let kind = &self.json()["error"]["kind"];
        kind.as_str().unwrap_or_default().to_string()
    }
    /// Why it was refused: the status, the kind and the words.
    fn refused(&self) -> (u16, String, String) {
        let why = self.json()["error"]["message"].clone();
        (
            self.status,
            self.kind(),
            why.as_str().unwrap_or_default().into(),
        )
    }
}

/// One request over any connection, to the end of its reply.
fn exchange(mut io: impl Read + Write, request: &str) -> Got {
    io.write_all(request.as_bytes()).unwrap();
    read(&mut BufReader::new(io), request.starts_with("HEAD "))
}

fn read(io: &mut impl BufRead, empty: bool) -> Got {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        let n = io.read_line(&mut head).unwrap();
        assert!(n > 0, "cut short: {head}");
    }
    let head = head.to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "));
    let length = length.map_or(0, |n| n.parse().unwrap());
    let mut body = vec![0; if empty { 0 } else { length }];
    io.read_exact(&mut body).unwrap();
    Got {
        status: head.split(' ').nth(1).unwrap().parse().unwrap(),
        head,
        body: String::from_utf8_lossy(&body).into(),
        bytes: body,
    }
}

impl Web {
    fn start(rig: &Rig) -> Self {
        Self::with(rig, &[])
    }
    fn with(rig: &Rig, args: &[&str]) -> Self {
        let mut child = rig
            .command()
            .args(["--json", "web", "--port", "0"])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        out.read_line(&mut line).unwrap();
        let said: Value = serde_json::from_str(&line).unwrap_or_default();
        let url = said["url"].as_str().unwrap_or_default();
        let port = url.split(['/', ':']).find_map(|p| p.parse().ok());
        let Some(port) = port else {
            let _ = child.kill();
            panic!("no address: {line:?} {:?}", child.wait());
        };
        Self {
            child,
            port,
            door: None,
            code: said["code"].as_str().unwrap().into(),
            cookie: String::new(),
        }
    }
    /// With a session.
    fn known(rig: &Rig) -> Self {
        let mut web = Self::start(rig);
        web.log_in();
        web
    }
    /// With a session that may act.
    #[cfg(target_os = "linux")]
    fn acting(rig: &Rig) -> Self {
        let mut web = Self::with(rig, &["--control"]);
        web.log_in();
        web
    }
    fn log_in(&mut self) {
        let got = self.log_in_with(&self.code.clone());
        assert_eq!(got.status, 200, "{}", got.body);
        self.cookie = cookie(&got);
    }
    fn log_in_with(&self, code: &str) -> Got {
        let body = json!({"code": code}).to_string();
        let kind = "Content-Type: application/json\r\n";
        self.send("POST", "/api/v1/login", kind, &body)
    }
    fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }
    fn connect(&self) -> TcpStream {
        let io = TcpStream::connect(self.host()).unwrap();
        io.set_read_timeout(Some(WAIT)).unwrap();
        io
    }
    fn request(&self, method: &str, path: &str, headers: &str, body: &str) -> String {
        let host = match headers.starts_with("Host: ") {
            true => String::new(),
            false => format!("Host: {}\r\n", self.host()),
        };
        let cookie = match self.cookie.is_empty() {
            true => String::new(),
            false => format!("Cookie: {}\r\n", self.cookie),
        };
        let length = body.len();
        format!(
            "{method} {path} HTTP/1.1\r\n{host}{cookie}{headers}Content-Length: {length}\r\n\r\n{body}"
        )
    }
    fn send(&self, method: &str, path: &str, headers: &str, body: &str) -> Got {
        if let Some(door) = &self.door {
            return through(door, self, method, path, headers, body);
        }
        exchange(self.connect(), &self.request(method, path, headers, body))
    }
    fn get(&self, path: &str) -> Got {
        self.send("GET", path, "", "")
    }
    /// What the page sends with every action.
    fn ours(&self) -> String {
        match self.door {
            Some(_) => format!("Origin: https://desk.t.example\r\n{ACTS}"),
            None => format!("Origin: http://{}\r\n{ACTS}", self.host()),
        }
    }
    /// An action as the page asks for it: `r1/cancel`.
    fn act(&self, what: &str, body: &Value) -> Got {
        let path = format!("/api/v1/runs/{what}");
        self.send("POST", &path, &self.ours(), &body.to_string())
    }
    fn read(&self, path: &str) -> Value {
        let got = self.get(&format!("/api/v1{path}"));
        assert_eq!(got.status, 200, "{path}: {}", got.body);
        let body = got.json();
        assert!(body["now"].is_i64(), "{path}: {body}");
        body
    }
    fn pid(&self) -> i32 {
        self.child.id() as i32
    }
}

fn cookie(got: &Got) -> String {
    let set = got
        .head
        .lines()
        .find_map(|l| l.strip_prefix("set-cookie: "));
    let set = set.unwrap_or_else(|| panic!("no cookie: {}", got.head));
    set.split(';').next().unwrap().to_string()
}

impl Drop for Web {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A server that must not start. One that does would run for ever.
fn refused(rig: &Rig, args: &[&str]) -> Output {
    let mut child = rig
        .command()
        .arg("web")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let until = Instant::now() + WAIT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > until {
            let _ = child.kill();
            panic!("it started: {}", text(&child.wait_with_output().unwrap()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

fn text(out: &Output) -> String {
    let (out, err) = (&out.stdout, &out.stderr);
    format!(
        "{}{}",
        String::from_utf8_lossy(out),
        String::from_utf8_lossy(err)
    )
}

/// Changes a file of `<state>/web` as time or another program would.
fn edit(rig: &Rig, name: &str, change: impl FnOnce(&mut Value)) {
    let name = format!("{STATE}/web/{name}");
    let mut kept: Value = serde_json::from_str(&rig.read(&name)).unwrap();
    change(&mut kept);
    rig.put(&name, &kept.to_string());
}

#[test]
fn a_code_logs_in_once_and_the_page_needs_none() {
    let rig = Rig::new();
    let mut web = Web::start(&rig);
    let page = web.get("/");
    assert_eq!(page.status, 200);
    assert!(
        page.head.contains("content-type: text/html"),
        "{}",
        page.head
    );
    for header in [
        "content-security-policy: default-src 'none'; script-src 'self';",
        "x-content-type-options: nosniff",
        "referrer-policy: no-referrer",
        "cache-control: no-store",
        "cross-origin-resource-policy: same-origin",
        "cross-origin-opener-policy: same-origin",
    ] {
        assert!(page.head.contains(header), "{header}: {}", page.head);
        assert!(web.get("/nowhere").head.contains(header), "{header}");
    }
    // Letters for formulas come from here too, and from nowhere else.
    assert!(
        page.head.contains("; font-src 'self';") && !page.head.contains("unsafe"),
        "{}",
        page.head
    );
    // Every file of the page, and as the browser needs it to run one.
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/web/ui");
    let mut dirs = vec![ui.clone()];
    let mut fonts = 0;
    while let Some(dir) = dirs.pop() {
        for file in fs::read_dir(dir).unwrap().flatten() {
            let file = file.path();
            if file.is_dir() {
                dirs.push(file);
                continue;
            }
            let name = file.strip_prefix(&ui).unwrap().to_str().unwrap();
            let kind = match name.rsplit('.').next().unwrap() {
                "html" => "text/html; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "js" | "mjs" => "text/javascript; charset=utf-8",
                "txt" | "xterm/LICENSE" => "text/plain; charset=utf-8",
                "webmanifest" => "application/manifest+json",
                "png" => "image/png",
                "woff2" => "font/woff2",
                "md" => continue,
                other => panic!("the page has a file of a kind that is not served: {other}"),
            };
            fonts += usize::from(kind == "font/woff2");
            let path = match name {
                "index.html" => "/".to_string(),
                name => format!("/{name}"),
            };
            let got = web.get(&path);
            assert_eq!(got.status, 200, "{name}");
            assert!(
                got.head.contains(&format!("content-type: {kind}\r\n")),
                "{name}"
            );
            assert!(got.bytes == fs::read(&file).unwrap(), "{name}");
            // A browser keeps the parts of the page, and hears in one line that nothing changed.
            let tag = got.head.split("etag: ").nth(1);
            assert_eq!(tag.is_some(), path != "/", "{name}");
            if let Some(tag) = tag.and_then(|t| t.split("\r\n").next()) {
                assert!(got.head.contains("cache-control: no-cache\r\n"), "{name}");
                let again = |tag: &str| {
                    let got = web.send("GET", &path, &format!("If-None-Match: {tag}\r\n"), "");
                    (got.status, got.bytes.is_empty())
                };
                assert_eq!(again(&format!("\"old\", W/{tag}")), (304, true), "{name}");
                assert_eq!(again("\"old\"").0, 200, "{name}");
            }
            // Text goes packed to who takes that, with a tag of its own.
            let plain = got;
            let ask = |method: &str, takes: &str, more: &str| {
                web.send(
                    method,
                    &path,
                    &format!("Accept-Encoding: {takes}\r\n{more}"),
                    "",
                )
            };
            let got = ask("GET", "gzip, DEFLATE;q=0.5", "");
            let packs = ["html", "css", "js", "mjs"].contains(&name.rsplit('.').next().unwrap());
            for got in [&plain, &got] {
                let varies = got.head.contains("vary: accept-encoding\r\n");
                assert_eq!(varies, packs, "{name}");
            }
            assert!(!plain.head.contains("content-encoding"), "{name}");
            let told = got.head.contains("content-encoding: deflate\r\n");
            assert_eq!(told, packs, "{name}");
            if !packs {
                assert!(got.bytes == plain.bytes, "{name}");
                continue;
            }
            assert_eq!(got.bytes[0], 0x78, "zlib and not raw: {name}");
            let text = miniz_oxide::inflate::decompress_to_vec_zlib(&got.bytes).unwrap();
            assert!(text == plain.bytes, "{name}");
            assert!(got.bytes.len() < text.len(), "{name}");
            for refuses in ["gzip", "deflate;q=0", "deflate; q=0.000, gzip", "identity"] {
                assert!(ask("GET", refuses, "").bytes == plain.bytes, "{name}");
            }
            let lines = |got: &Got| -> Vec<String> {
                let all = got.head.lines().filter(|l| !l.starts_with("date:"));
                all.map(Into::into).collect()
            };
            let only = ask("HEAD", "deflate", "");
            assert_eq!(lines(&only), lines(&got), "{name}");
            assert!(only.bytes.is_empty(), "{name}");
            let tag = |got: &Got| {
                let tag = got.head.lines().find_map(|l| l.strip_prefix("etag: "));
                tag.map(String::from)
            };
            if let (Some(whole), Some(packed)) = (tag(&plain), tag(&got)) {
                let known = |takes: &str, tag: &str| {
                    ask("GET", takes, &format!("If-None-Match: {tag}\r\n")).status
                };
                assert_eq!(
                    (known("deflate", &packed), known("gzip", &whole)),
                    (304, 304),
                    "{name}"
                );
                assert_eq!(
                    (known("deflate", &whole), known("gzip", &packed)),
                    (200, 200),
                    "{name}"
                );
            }
        }
    }
    // Its style sheet asks for the fonts that are here, once each, and for nothing else.
    let sheet = web.get("/katex/katex.min.css").body;
    let asked: Vec<_> = sheet.split("url(").skip(1).collect();
    assert_eq!(asked.len(), fonts);
    for at in asked {
        let name = at.split(')').next().unwrap();
        assert!(ui.join("katex").join(name).is_file(), "{name}");
    }
    let refused = web.get("/api/v1/overview");
    assert_eq!(
        (refused.status, refused.kind().as_str()),
        (401, "login_required")
    );
    assert!(refused.json()["now"].is_i64());

    let code = web.code.clone();
    assert_eq!(code.len(), 10);
    // As a person types it.
    let got = web.log_in_with(&format!(" {} {}", code[..5].to_lowercase(), &code[5..]));
    assert_eq!(got.status, 200, "{}", got.body);
    let set = "httponly; samesite=strict; path=/; max-age=2592000\r\n";
    assert!(got.head.contains(set), "{}", got.head);
    // What somebody else served here before ends with it.
    let clear = "clear-site-data: \"cache\", \"storage\"\r\n";
    assert!(got.head.contains(clear), "{}", got.head);
    let again = web.log_in_with(&code);
    assert_eq!((again.status, again.kind().as_str()), (401, "wrong_code"));

    web.cookie = cookie(&got);
    assert_eq!(web.get("/api/v1/nowhere").status, 404);
    let mode = |name: &str| {
        let file = rig.home.join(STATE).join("web").join(name);
        fs::metadata(file).unwrap().permissions().mode() & 0o777
    };
    assert_eq!(mode(""), 0o700);
    for name in ["logins.json", "server.json", "lock"] {
        assert_eq!(mode(name), 0o600, "{name}");
    }
    let out = web.send("POST", "/api/v1/logout", "", "");
    assert_eq!(out.status, 200, "{}", out.body);
    assert!(out.head.contains("oms_web=; ") && out.head.contains("max-age=0"));
    // Also what was not sent yet.
    let clear = "clear-site-data: \"storage\"\r\n";
    assert!(out.head.contains(clear), "{}", out.head);
    assert_eq!(web.get("/api/v1/nowhere").status, 401);
    // While nobody serves here, others can take the port and are sent the cookie.
    let code = rig.json(&["web", "link"])["code"].take();
    web.cookie = cookie(&web.log_in_with(code.as_str().unwrap()));
    let kept = web.cookie.clone();
    drop(web);
    let mut web = Web::start(&rig);
    web.cookie = kept;
    assert_eq!(web.get("/api/v1/nowhere").status, 401);
}

/// What Chrome asks of a page before it offers to install it, and what iOS puts on the home
/// screen; none of it needs a login, nor keeps anything of the user's.
#[test]
fn the_page_can_be_installed() {
    let rig = Rig::new();
    let web = Web::start(&rig);
    let page = web.get("/").body;
    let link = |rel: &str| {
        let (_, rest) = page.split_once(&format!("rel=\"{rel}\" href=\"")).unwrap();
        format!("/{}", rest.split_once('"').unwrap().0)
    };
    let said = web.get(&link("manifest")).json();
    let facts = ["name", "start_url", "display"].map(|k| said[k].as_str().unwrap());
    assert_eq!(facts, ["OMS", "/", "standalone"]);
    let mut sizes = Vec::new();
    for icon in said["icons"].as_array().unwrap() {
        let got = web.get(icon["src"].as_str().unwrap());
        assert!(got.head.contains("content-type: image/png"), "{}", got.head);
        assert!(got.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let side = |at: usize| u32::from_be_bytes(got.bytes[at..at + 4].try_into().unwrap());
        let size = format!("{}x{}", side(16), side(20));
        assert_eq!(icon["sizes"], size);
        sizes.push(size);
    }
    assert_eq!(sizes, ["192x192", "512x512"]);
    assert!(
        web.get(&link("apple-touch-icon"))
            .bytes
            .starts_with(b"\x89PNG")
    );
}

#[test]
fn a_code_expires_is_replaced_and_burns_after_ten_wrong_tries() {
    let rig = Rig::new();
    let web = Web::start(&rig);
    let link = || {
        let said = rig.json(&["web", "link"]);
        assert_eq!(said["pid"], web.pid());
        said["code"].as_str().unwrap().to_string()
    };
    let second = link();
    assert_ne!(second, web.code);
    assert_eq!(web.log_in_with(&web.code).status, 401, "replaced");
    assert_eq!(web.log_in_with(&second).status, 200);

    let late = link();
    edit(&rig, "code", |code| {
        let left = code["until"].as_i64().unwrap() - oms_core::now();
        assert!((595..=600).contains(&left), "{left}");
        code["until"] = json!(oms_core::now());
    });
    assert_eq!(web.log_in_with(&late).status, 401, "expired");

    let kept = link();
    for _ in 0..9 {
        assert_eq!(web.log_in_with("0000000000").status, 401);
    }
    assert_eq!(web.log_in_with(&kept).status, 200, "the tenth try");
    let burnt = link();
    for _ in 0..10 {
        assert_eq!(web.log_in_with("0000000000").status, 401);
    }
    assert_eq!(web.log_in_with(&burnt).status, 401, "burnt");

    // Two at once: one of them gets it.
    let code = link();
    let won = std::thread::scope(|s| {
        let all: Vec<_> = (0..6)
            .map(|_| s.spawn(|| web.log_in_with(&code).status))
            .collect();
        all.into_iter()
            .filter(|_| true)
            .map(|t| t.join().unwrap())
            .filter(|s| *s == 200)
            .count()
    });
    assert_eq!(won, 1);
}

#[test]
fn foreign_requests_are_refused() {
    let rig = Rig::new();
    let web = Web::known(&rig);
    let port = web.port;
    let ask = |headers: &str| {
        let got = web.send("GET", "/api/v1/nowhere", headers, "");
        (got.status, got.kind())
    };
    let fine = (404, "not_found".to_string());
    let host = (421, "wrong_host".to_string());
    let origin = (403, "wrong_origin".to_string());
    for wrong in [
        format!("Host: localhost:{port}\r\n"),
        "Host: evil.example\r\n".to_string(),
        "Host: 127.0.0.1\r\n".into(),
        format!("Host: 127.0.0.1:{port}\r\nHost: 127.0.0.1:{port}\r\n"),
        format!("Host: evil.example:{port}\r\nX-Forwarded-Host: 127.0.0.1:{port}\r\n"),
    ] {
        assert_eq!(ask(&wrong), host, "{wrong}");
    }
    assert_eq!(ask(&format!("Origin: http://127.0.0.1:{port}\r\n")), fine);
    for wrong in [
        "null",
        "http://127.0.0.1:1",
        &format!("http://localhost:{port}"),
    ] {
        assert_eq!(ask(&format!("Origin: {wrong}\r\n")), origin, "{wrong}");
    }
    assert_eq!(ask("Sec-Fetch-Site: same-origin\r\n"), fine);
    assert_eq!(ask("Sec-Fetch-Site: none\r\n"), fine);
    assert_eq!(ask("Sec-Fetch-Site: cross-site\r\n"), origin);
    assert_eq!(ask("Sec-Fetch-Site: same-site\r\n"), origin);
    // A link from elsewhere may open the page; what it then asks for is its own.
    assert_eq!(
        web.send("GET", "/", "Sec-Fetch-Site: cross-site\r\n", "")
            .status,
        200
    );

    for method in ["POST", "PUT", "DELETE", "PATCH", "OPTIONS"] {
        let got = web.send(method, "/api/v1/nowhere", "", "");
        assert_eq!(got.status, 405, "{method}");
        assert!(got.head.contains("allow: get, head\r\n"), "{}", got.head);
        assert_eq!(web.send(method, "/", "", "").status, 405, "{method}");
    }
    assert_eq!(web.get("/api/v1/login").status, 405);
    let head = web.send("HEAD", "/", "", "");
    assert_eq!(head.status, 200);
    assert!(
        !head.head.contains("content-length: 0\r\n"),
        "{}",
        head.head
    );

    let login = |kind: &str, body: &str| web.send("POST", "/api/v1/login", kind, body).status;
    let json = "Content-Type: application/json; charset=utf-8\r\n";
    assert_eq!(login("Content-Type: text/plain\r\n", "{}"), 415);
    assert_eq!(login("", "{}"), 415);
    assert_eq!(login(json, "{}"), 400);
    let long = format!("{{\"code\":\"{}\"}}", "A".repeat(1024));
    assert_eq!(login(json, &long), 413);
    let big = format!("X-Big: {}\r\n", "a".repeat(20_000));
    assert_eq!(web.send("GET", "/", &big, "").status, 431);
}

/// Gives a rig a Tailscale that answers as desk.t.example, and returns where its server
/// listens for it.
fn in_tailnet(rig: &mut Rig) -> PathBuf {
    // The path of a socket must be short.
    let state = rig.home.join("s");
    rig.env
        .push(("XDG_STATE_HOME".into(), state.display().to_string()));
    rig.program(
        "bin/tailscale",
        "echo \"$@\" >>$HOME/asked; cat $HOME/net.json",
    );
    rig.put("net.json", &net("Running"));
    state.join("oms/web/serve.sock")
}

fn net(backend: &str) -> String {
    let me = json!({"ID": "nMe", "DNSName": "Desk.t.example.", "Online": true, "UserID": 1});
    json!({"BackendState": backend, "Self": me, "Peer": {}}).to_string()
}

#[test]
fn tailscale_passes_on_only_what_is_asked_under_this_computers_name() {
    let mut rig = Rig::new();
    let socket = in_tailnet(&mut rig);
    rig.put("net.json", &net("Stopped"));
    let refused = refused(&rig, &["--port", "0", "--tailscale"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        text(&refused).contains("it is Stopped"),
        "{}",
        text(&refused)
    );

    rig.put("net.json", &net("Running"));
    let mut web = Web::with(&rig, &["--tailscale"]);
    let link = rig.json(&["web", "link"]);
    let code = link["code"].as_str().unwrap();
    let there = format!("https://desk.t.example/#login={code}");
    assert_eq!(link["tailnet_url"], there);
    let ask = |web: &Web, method: &str, path: &str, headers: &str, body: &str| {
        through(&socket, web, method, path, headers, body)
    };
    let ours = "X-Forwarded-Host: desk.t.example\r\n";
    assert_eq!(ask(&web, "GET", "/", ours, "").status, 200);
    assert_eq!(ask(&web, "GET", "/", "", "").status, 200);
    let local = format!("X-Forwarded-Host: 127.0.0.1:{}\r\n", web.port);
    for wrong in ["X-Forwarded-Host: evil.example\r\n", &local] {
        let got = ask(&web, "GET", "/", wrong, "");
        assert_eq!((got.status, got.kind().as_str()), (421, "wrong_host"));
    }
    // And that name is none of the port on this computer.
    let got = web.send("GET", "/", "Host: desk.t.example\r\n", "");
    assert_eq!(got.status, 421);

    // Who Tailscale says it is does not log in: any account here can be told that.
    let named = format!("{ours}Tailscale-User-Login: me@example.invalid\r\n");
    let overview = "/api/v1/overview";
    assert_eq!(ask(&web, "GET", overview, &named, "").status, 401);
    let login =
        format!("{ours}Content-Type: application/json\r\nOrigin: https://desk.t.example\r\n");
    let body = json!({"code": code}).to_string();
    let got = ask(&web, "POST", "/api/v1/login", &login, &body);
    assert_eq!(got.status, 200, "{}", got.body);
    assert!(got.head.contains("; secure"), "{}", got.head);
    // Chromium would hold the reply until the whole cache of the phone is looked through.
    let clear = "clear-site-data: \"storage\"\r\n";
    assert!(got.head.contains(clear), "{}", got.head);
    // The session is for this way in only.
    web.cookie = cookie(&got);
    assert_eq!(ask(&web, "GET", overview, ours, "").status, 200);
    assert_eq!(web.get(overview).status, 401);

    // Asked for the name and for what Serve has. A client that ends at once is not begged.
    let asked = rig.read("asked");
    let serves = asked.lines().filter(|l| l.starts_with("serve --https"));
    assert_eq!(
        serves.count(),
        usize::from(cfg!(target_os = "linux")),
        "{asked}"
    );
    let stopped = rig.cli(&["web", "stop"]);
    assert!(text(&stopped).contains("tailscale serve --https=443 off"));
    assert!(!socket.exists());

    // Other accounts can read what a browser is started with: that code is no use to them.
    rig.program(
        "bin/xdg-open",
        "#!/bin/sh\necho \"$1\" >$HOME/opened.new; mv $HOME/opened.new $HOME/opened",
    );
    let kept = web.cookie.clone();
    let mut web = Web::with(&rig, &["--tailscale", "--open"]);
    // Nobody else can have this way in while OMS is off, so the login goes on.
    web.cookie = kept;
    assert_eq!(ask(&web, "GET", overview, ours, "").status, 200);
    let body = json!({"code": web.code}).to_string();
    assert_eq!(
        ask(&web, "POST", "/api/v1/login", &login, &body).status,
        401
    );
    assert_eq!(web.log_in_with(&web.code).status, 200);
    let url = format!("http://{}/#login={}", web.host(), web.code);
    eventually("the browser is started", || {
        rig.home.join("opened").exists()
    });
    assert_eq!(rig.read("opened").trim(), url);
}

/// A client that serves for as long as it runs, as `tailscale serve` does without `--bg`: the
/// daemon ends a mapping with the connection of its client.
#[cfg(target_os = "linux")]
const SERVES: &str = r#"#!/bin/sh
echo "$@" >>$HOME/asked
case "$*" in
status*) cat $HOME/net.json ;;
"serve status"*)
  if kill -0 "$(cat $HOME/client)" 2>/dev/null; then cat $HOME/front.json; else cat $HOME/serve.json; fi ;;
serve*)
  [ ! -e $HOME/denied ] || { echo 'Access denied: serve config denied' >&2; exit 1; }
  port=${2#--https=}
  printf '{"Foreground":{"a":{"TCP":{"%s":{"HTTPS":true}},"Web":{"desk.t.example:%s":{"Handlers":{"/":{"Proxy":"%s"}}}}}}}' \
    "$port" "$port" "$3" >$HOME/front.new
  mv $HOME/front.new $HOME/front.json
  echo $$ >$HOME/client.new
  mv $HOME/client.new $HOME/client
  while :; do sleep 0.1; done ;;
esac
"#;

#[cfg(target_os = "linux")]
#[test]
fn without_root_the_users_own_client_serves_for_as_long_as_the_web_runs() {
    let mut rig = Rig::new();
    let socket = in_tailnet(&mut rig);
    // The user's Tailscale can be a script that starts the real one: both have to end.
    rig.program("bin/tailscale", "#!/bin/sh\n$HOME/bin/real \"$@\"\n");
    rig.program("bin/real", SERVES);
    rig.put("serve.json", "{}");
    let alive = |pid: &str| Path::new("/proc").join(pid.trim()).join("exe").exists();
    let port = || {
        let front: Value = serde_json::from_str(&rig.read("front.json")).unwrap();
        let web = front["Foreground"]["a"]["Web"].as_object().unwrap().clone();
        let to = web.values().next().unwrap()["Handlers"]["/"]["Proxy"].clone();
        let to = to.as_str().unwrap().rsplit(':').next().unwrap();
        to.parse::<u16>().unwrap()
    };
    let ask = |web: &Web, method: &str, path: &str, more: &str, body: &str| {
        let io = std::net::TcpStream::connect(("127.0.0.1", port())).unwrap();
        let headers = format!("Host: desk.t.example\r\nX-Forwarded-Host: desk.t.example\r\n{more}");
        exchange(io, &web.request(method, path, &headers, body))
    };
    let mut web = Web::with(&rig, &["--tailscale"]);
    assert_eq!(
        rig.read("asked")
            .matches("serve --https=443 http://127.0.0.1:")
            .count(),
        1
    );
    let record: Value = serde_json::from_str(&rig.read("s/oms/web/server.json")).unwrap();
    assert_ne!(
        record["front"]["pid"].to_string(),
        rig.read("client").trim()
    );
    assert_eq!(ask(&web, "GET", "/", "", "").status, 200);
    let wrong = web.request("GET", "/", &format!("Host: {}\r\n", web.host()), "");
    let io = std::net::TcpStream::connect(("127.0.0.1", port())).unwrap();
    assert_eq!(
        exchange(io, &wrong).status,
        421,
        "it is no way in for this computer"
    );
    let login = "Content-Type: application/json\r\nOrigin: https://desk.t.example\r\n";
    let body = json!({"code": web.code}).to_string();
    let got = ask(&web, "POST", "/api/v1/login", login, &body);
    assert_eq!(got.status, 200, "{}", got.body);
    web.cookie = cookie(&got);
    let overview = "/api/v1/overview";
    assert_eq!(ask(&web, "GET", overview, "", "").status, 200);
    assert_eq!(web.get(overview).status, 401);

    // One that ends, as with its daemon, is started again.
    let first = rig.read("client");
    let kill = |how: &str, pid: &str| {
        let done = std::process::Command::new("kill")
            .args([how, pid.trim()])
            .status();
        assert!(done.unwrap().success());
    };
    kill("-TERM", &first);
    eventually("another client serves", || rig.read("client") != first);
    assert_eq!(ask(&web, "GET", overview, "", "").status, 200);

    // An end in order takes the client along, and the login goes on.
    let last = rig.read("client");
    let stopped = rig.cli(&["web", "stop"]);
    assert!(!text(&stopped).contains("off"), "{}", text(&stopped));
    assert!(!alive(&last));
    let kept = web.cookie.clone();
    let mut web = Web::with(&rig, &["--tailscale"]);
    web.cookie = kept;
    assert_eq!(ask(&web, "GET", overview, "", "").status, 200);

    // Where OMS is killed its client holds the port, so nobody else can answer there.
    let (left, held) = (rig.read("client"), port());
    web.child.kill().unwrap();
    web.child.wait().unwrap();
    assert!(alive(&left) && std::net::TcpListener::bind(("127.0.0.1", held)).is_err());
    let kept = web.cookie.clone();
    let had = fs::read(rig.home.join("s/oms/web/logins.json")).unwrap();

    // It starts only once the logins are gone for good, and they do not come back later.
    let logins = rig.home.join("s/oms/web/logins.json");
    fs::remove_file(&logins).unwrap();
    fs::create_dir(&logins).unwrap();
    assert!(
        !refused(&rig, &["--port", "0", "--tailscale"])
            .status
            .success()
    );
    eventually("the one left over has ended", || !alive(&left));
    fs::remove_dir(&logins).unwrap();
    fs::write(&logins, &had).unwrap();
    for _ in 0..2 {
        let mut web = Web::with(&rig, &["--tailscale"]);
        web.cookie = kept.clone();
        assert_eq!(ask(&web, "GET", overview, "", "").status, 401);
        let last = rig.read("client");
        rig.cli(&["web", "stop"]);
        assert!(!alive(&last));
    }

    // What leads to the socket already is known, also by a linked path, unless all can get in.
    std::os::unix::fs::symlink(rig.home.join("s"), rig.home.join("link")).unwrap();
    let to = format!(
        "unix:{}",
        rig.home.join("link/oms/web/serve.sock").display()
    );
    let mut serve = json!({"TCP": {"443": {}, "8443": {"HTTPS": true}},
        "Web": {"desk.t.example:8443": {"Handlers": {"/": {"Proxy": to}}}}});
    rig.put("serve.json", &serve.to_string());
    rig.put("asked", "");
    let web = Web::with(&rig, &["--tailscale"]);
    assert!(
        !rig.read("asked").contains("serve --https"),
        "{}",
        rig.read("asked")
    );
    let link = rig.json(&["web", "link"]);
    assert!(
        link["tailnet_url"]
            .as_str()
            .unwrap()
            .starts_with("https://desk.t.example:8443/")
    );
    let headers = "X-Forwarded-Host: desk.t.example:8443\r\n";
    assert_eq!(through(&socket, &web, "GET", "/", headers, "").status, 200);
    let stopped = rig.cli(&["web", "stop"]);
    assert!(text(&stopped).contains("tailscale serve --https=8443 off"));
    serve["AllowFunnel"] = json!({"desk.t.example:8443": true});
    rig.put("serve.json", &serve.to_string());
    // By another port it would be as open.
    for port in ["--tailscale", "--tailscale=10000"] {
        let open = text(&refused(&rig, &["--port", "0", port]));
        assert!(open.contains("to the whole internet"), "{open}");
    }

    // Its client may not: the web runs, and says why and what else there is.
    rig.put("serve.json", "{}");
    rig.put("denied", "");
    let mut child = rig.command();
    child.args(["web", "--port", "0", "--tailscale"]);
    let mut child = child.stdout(Stdio::piped()).spawn().unwrap();
    let mut said = String::new();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    while !said.contains("443 off") && out.read_line(&mut said).unwrap() > 0 {}
    assert!(
        said.contains("yet:\n  Access denied: serve config denied"),
        "{said}"
    );
    assert!(
        said.contains("tailscale serve --bg --https=443 unix:"),
        "{said}"
    );
    rig.cli(&["web", "stop"]);
    child.wait().unwrap();
}

/// Adds pi-mobile to the Pi of a rig, on this port.
fn with_mobile(rig: &Rig, agent: &str, port: u16, more: &str) {
    let settings = r#"{"packages":["npm:pi-mobile@0.4.0"]}"#;
    rig.put(&format!("{agent}/settings.json"), settings);
    let config = format!("{agent}/pi-mobile/config.json");
    rig.put(&config, &format!("{{\"port\":{port}{more}}}"));
}

#[test]
fn a_port_of_its_own_leaves_443_to_pi_mobile() {
    let mut rig = Rig::new();
    let socket = in_tailnet(&mut rig);
    // The Tailscale that the user names is asked, and no other one is.
    rig.program("bin/tailscale", "#!/bin/sh\necho \"$@\" >>$HOME/wrong");
    rig.program(
        "own/ts",
        "#!/bin/sh\necho \"$@\" >>$HOME/asked; case \"$*\" in *serve*) cat $HOME/serve.json;; \
         *) cat $HOME/net.json;; esac",
    );
    let daemon = rig.home.join("own/t.sock");
    let _daemon = std::os::unix::net::UnixListener::bind(&daemon).unwrap();
    rig.config("[network.tailscale]\nbinary = \"~/own/ts\"\nsocket = \"~/own/t.sock\"\n");
    let pi = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = pi.local_addr().unwrap().port();
    with_mobile(&rig, ".pi/agent", port, "");
    let to = |port| json!({"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{port}")}}});
    let serve = json!({"TCP": {"443": {"HTTPS": true}, "10000": {"HTTPS": true}},
        "Web": {"desk.t.example:10000": to(1), "desk.t.example:443": to(port)}});
    rig.put("serve.json", &serve.to_string());

    let client = format!(
        "{} --socket={}",
        rig.home.join("own/ts").display(),
        daemon.display()
    );
    let said = |arg: &str, end: &str| {
        let mut child = rig
            .command()
            .args(["web", "--port", "0", arg])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut said = String::new();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        while !said.contains(end) && out.read_line(&mut said).unwrap() > 0 {}
        child.kill().unwrap();
        child.wait().unwrap();
        said
    };
    // Without a port it takes the first free one, and never one of somebody else.
    let off = format!("run `{client} serve --https=8443 off`");
    assert!(said("--tailscale", &off).contains(&off));
    for taken in ["443", "10000"] {
        let taken = refused(&rig, &["--port", "0", &format!("--tailscale={taken}")]);
        assert!(
            text(&taken).contains("passes something else on"),
            "{}",
            text(&taken)
        );
    }
    let off = format!("run `{client} serve --https=8443 off`");
    let other = said("--tailscale=8443", &off);
    let to = format!("{client} serve --bg --https=8443 unix:{}", socket.display());
    let root = "only from root, also where it runs as you";
    for part in [&to, &off, "\n  https://desk.t.example:8443/#login=", root] {
        assert!(other.contains(part), "{part}: {other}");
    }
    assert!(!other.contains("pi-mobile"), "{other}");
    let wrong = refused(&rig, &["--port", "0", "--tailscale=444"]);
    assert_eq!(wrong.status.code(), Some(2));

    rig.put("asked", "");
    let mut web = Web::with(&rig, &["--tailscale=8443"]);
    let at_start = rig.read("asked");
    let get = |web: &Web, path: &str, host: &str| {
        let host = format!("X-Forwarded-Host: {host}\r\n");
        through(&socket, web, "GET", path, &host, "")
    };
    for (host, status) in [("", 200), (":443", 200), (":8443", 200), (":10000", 421)] {
        let got = get(&web, "/", &format!("desk.t.example{host}"));
        assert_eq!(got.status, status, "{host}");
    }
    assert_eq!(get(&web, "/", "desk.t.example.evil").status, 421);
    let body = json!({"code": web.code}).to_string();
    let login = |web: &Web, origin: &str| {
        let headers = format!("Content-Type: application/json\r\nOrigin: {origin}\r\n");
        through(&socket, web, "POST", "/api/v1/login", &headers, &body)
    };
    assert_eq!(login(&web, "https://desk.t.example").status, 403);
    let got = login(&web, "https://desk.t.example:8443");
    assert_eq!(got.status, 200, "{}", got.body);
    web.cookie = cookie(&got);
    let state = |web: &Web| get(web, "/api/v1/pi", "desk.t.example:8443").json();
    for _ in 0..3 {
        let said = state(&web);
        assert_eq!(said["url"], "https://desk.t.example/", "{said}");
        assert_eq!(said["answers"], true);
    }
    // It was asked about another port than this one.
    let pi = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    with_mobile(&rig, ".pi/agent", pi.local_addr().unwrap().port(), "");
    let said = state(&web);
    assert_eq!(
        (&said["answers"], &said["url"]),
        (&json!(true), &json!(null))
    );

    let asked = rig.read("asked");
    assert_eq!(asked, at_start, "no page asks Tailscale");
    let stopped = rig.cli(&["web", "stop"]);
    assert!(text(&stopped).contains(&off), "{}", text(&stopped));
    let through = format!("--socket={} ", daemon.display());
    assert!(asked.lines().all(|l| l.starts_with(&through)), "{asked}");
    assert!(!rig.home.join("wrong").exists());
}

#[test]
fn the_page_is_told_whether_pi_mobile_is_there() {
    let mut rig = Rig::new();
    rig.env
        .push(("PI_CODING_AGENT_DIR".into(), "~/agent".into()));
    let web = Web::known(&rig);
    let state = || {
        let said = web.read("/pi");
        (
            said["installed"] == true,
            said["answers"] == true,
            said["url"].clone(),
        )
    };
    assert_eq!(state(), (false, false, json!(null)));
    let off = r#"{"packages":[{"source":"npm:pi-mobile","extensions":[]},"npm:pi-mobile-x"]}"#;
    rig.put("agent/settings.json", off);
    assert_eq!(state(), (false, false, json!(null)));

    let pi = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = pi.local_addr().unwrap().port();
    let here = json!(format!("http://127.0.0.1:{port}/"));
    // `pi --remote` shares its session while this says no.
    with_mobile(&rig, "agent", port, r#","enabled":false"#);
    // Its secret is not touched.
    rig.put("agent/pi-mobile/link.secret", "x");
    let secret = rig.home.join("agent/pi-mobile/link.secret");
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(state(), (true, true, here.clone()));
    for (own, url) in [
        ("https://pi.example/", json!("https://pi.example/")),
        ("http://pi.example/", here.clone()),
        ("https://me@pi.example/", here.clone()),
        ("javascript:alert(1)", here.clone()),
    ] {
        with_mobile(&rig, "agent", port, &format!(r#","publicUrl":"{own}""#));
        assert_eq!(state(), (true, true, url), "{own}");
    }
    with_mobile(&rig, "agent", port, "");
    drop(pi);
    assert_eq!(state(), (true, false, here));

    rig.put("agent/pi-mobile/config.json", "{\"port\":\"many\"}");
    let got = web.get("/api/v1/pi");
    assert_eq!(got.status, 500);
    assert!(
        got.refused().2.ends_with("its form is unknown"),
        "{}",
        got.body
    );
}

/// As Serve sends it: the name of the socket is no address.
fn through(socket: &Path, web: &Web, method: &str, path: &str, headers: &str, body: &str) -> Got {
    let headers = format!("Host: desk.t.example\r\n{headers}");
    let io = std::os::unix::net::UnixStream::connect(socket).unwrap();
    exchange(io, &web.request(method, path, &headers, body))
}

#[test]
fn a_connection_that_says_nothing_is_ended_and_one_in_use_is_not() {
    let rig = Rig::new();
    let web = Web::known(&rig);
    let began = Instant::now();
    let mut slow = web.connect();
    slow.write_all(b"GET / HTTP/1.1\r\nHost: ").unwrap();
    let mut kept = BufReader::new(web.connect());
    let again = web.request("GET", "/", "", "");
    kept.get_mut().write_all(again.as_bytes()).unwrap();
    assert_eq!(read(&mut kept, false).status, 200);
    let mut rest = Vec::new();
    assert_eq!(slow.read_to_end(&mut rest).unwrap_or(0), 0);
    let took = began.elapsed();
    assert!((4..15).contains(&took.as_secs()), "{took:?}");
    // The same time between two requests ends nothing.
    kept.get_mut().write_all(again.as_bytes()).unwrap();
    assert_eq!(read(&mut kept, false).status, 200);
}

#[test]
fn whoever_has_a_login_gets_in_however_many_come_without() {
    let rig = Rig::new();
    let web = Web::known(&rig);
    let ask = web.request("GET", "/", "", "");
    let keep = || {
        let mut io = BufReader::new(web.connect());
        io.get_mut().write_all(ask.as_bytes()).unwrap();
        let got = read(&mut io, false);
        (io, got)
    };
    // Some tabs that open the page at the same time through a proxy, each on 30 connections: a
    // page of which one file was cut off would never start.
    let stranger = web
        .request("GET", "/dom.js", "", "")
        .replace("Cookie: ", "X-None: ");
    let mut pages: Vec<_> = (0..150).map(|_| BufReader::new(web.connect())).collect();
    // Each is taken in the order in which it came.
    assert_eq!(web.get("/api/v1/nowhere").status, 404);
    for io in &mut pages {
        io.get_mut().write_all(stranger.as_bytes()).unwrap();
        assert_eq!(read(io, false).status, 200);
    }
    drop(pages);
    let (mut kept, _) = keep();
    // They say nothing, or begin a login that never ends.
    let login = "POST /api/v1/login HTTP/1.1\r\nHost: x\r\nContent-Length: 9\r\n\r\n{";
    let strangers: Vec<_> = (0..250)
        .map(|n| {
            let mut io = web.connect();
            io.write_all(&login.as_bytes()[..if n % 2 == 0 { 0 } else { login.len() }])
                .unwrap();
            io
        })
        .collect();
    let began = Instant::now();
    for _ in 0..20 {
        assert_eq!(web.get("/api/v1/nowhere").status, 404);
    }
    assert!(began.elapsed() < Duration::from_secs(2));
    kept.get_mut().write_all(ask.as_bytes()).unwrap();
    assert_eq!(read(&mut kept, false).status, 200);
    let mut first = &strangers[0];
    assert_eq!(first.read(&mut [0]).unwrap_or(0), 0, "it made room");

    // Those with one are bounded as well.
    let mut all: Vec<_> = (0..127).map(|_| keep()).collect();
    assert!(all.iter().all(|(_, got)| got.status == 200));
    let (_, refused) = keep();
    assert_eq!((refused.status, refused.kind().as_str()), (503, "busy"));
    assert!(refused.head.contains("retry-after: "), "{}", refused.head);
    all.pop();
    eventually("the place is free again", || keep().1.status == 200);
}

#[test]
fn a_second_server_or_a_taken_port_is_refused() {
    let rig = Rig::new();
    let web = Web::start(&rig);
    let out = refused(&rig, &["--port", "0"]);
    assert_eq!(out.status.code(), Some(1));
    let said = text(&out);
    assert!(
        said.contains(&format!("PID {} on port {}", web.pid(), web.port)),
        "{said}"
    );
    let status = rig.json(&["web", "status"]);
    assert_eq!(status["server"]["port"], web.port);

    let other = Rig::new();
    let taken = web.port.to_string();
    let out = refused(&other, &["--port", &taken]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out).contains(&format!("port {taken} is taken")),
        "{}",
        text(&out)
    );
    assert_eq!(other.cli(&["web", "status"]).status.code(), Some(1));
    let out = other.cli(&["web", "link"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out).contains("does not run"), "{}", text(&out));

    // One that was killed leaves the lock to its last child for a moment.
    drop(web);
    let lock = fs::File::open(rig.home.join(STATE).join("web/lock")).unwrap();
    lock.lock().unwrap();
    let freed = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(lock);
    });
    let _web = Web::start(&rig);
    freed.join().unwrap();
}

#[test]
fn stop_ends_this_server_and_nothing_else() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let run = client.run("FAKE=hang", json!({}));
    let worker =
        client.until(|n| n["params"]["status"] == "running" || n["method"] == "agent.started");
    assert!(worker.is_object());
    let mut web = Web::known(&rig);
    let out = rig.cli(&["web", "stop"]);
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(web.child.wait().unwrap().code(), Some(0));
    assert!(!rig.home.join(STATE).join("web/server.json").exists());
    let kept = client.call("agent.get", json!({"id": run})).unwrap();
    assert!(
        ["starting", "running"].contains(&kept["run"]["status"].as_str().unwrap()),
        "{kept}"
    );

    // The number of a server that was killed is another program's now.
    let mut other = std::process::Command::new("sleep")
        .arg("300")
        .env("HOME", &rig.home)
        .spawn()
        .unwrap();
    let record = json!({"pid": other.id(), "started": "1", "port": 1, "since": 1, "revision": "x",
        "tailscale": null});
    rig.put(&format!("{STATE}/web/server.json"), &record.to_string());
    let out = rig.cli(&["web", "stop"]);
    assert!(
        out.status.success() && text(&out).contains("does not run"),
        "{}",
        text(&out)
    );
    assert!(other.try_wait().unwrap().is_none(), "signalled");
    // And a new server takes its place.
    let web = Web::start(&rig);
    assert_eq!(rig.json(&["web", "status"])["server"]["pid"], web.pid());
    other.kill().unwrap();
    other.wait().unwrap();
}

fn store(rig: &Rig) -> Store {
    Store::open(&rig.home.join(STATE)).unwrap()
}

/// A run as a core would have left it `ago` seconds ago.
fn record(rig: &Rig, id: &str, ago: i64, status: RunStatus) -> RunRecord {
    let cwd = rig.repo.display().to_string();
    let mut run = RunRecord::new(id.into(), Action::Ask, Mode::ReadOnly, "look".into(), cwd);
    run.created_at = oms_core::now() - ago;
    run.status = status;
    if !status.is_live() {
        run.finished_at = Some(run.created_at);
    }
    run
}

fn save(store: &Store, run: &RunRecord) {
    fs::create_dir_all(store.dir(&run.id)).unwrap();
    store.save(run).unwrap();
}

/// Every file below, with what it holds and when it was written.
fn files(dir: &Path, skip: &[&str]) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let (path, meta) = (entry.path(), entry.metadata().unwrap());
        if skip.iter().any(|s| entry.file_name() == *s) {
            continue;
        }
        if meta.is_dir() {
            all.extend(files(&path, &[]));
        }
        let holds = fs::read(&path).unwrap_or_default();
        all.insert(path, (holds, meta.modified().unwrap()));
    }
    all
}

/// Programs that only note that they were asked.
fn listen_for(rig: &Rig, programs: &[&str]) {
    for name in programs {
        let text = format!("#!/bin/sh\necho {name} \"$@\" >>\"$HOME/asked\"\nexit 1\n");
        rig.program(&format!("bin/{name}"), &text);
    }
}

/// The project of a rig's repository.
fn project(web: &Web, rig: &Rig) -> String {
    let all = web.read("/projects?all=1");
    let root = json!(rig.repo.display().to_string());
    let mut all = all["projects"].as_array().unwrap().iter();
    let ours = all.find(|p| p["root"] == root).unwrap();
    ours["id"].as_str().unwrap().into()
}

#[test]
fn studio_requires_terminal_and_checks_history_marks_and_replacements() {
    let rig = Rig::new();
    rig.git(&["config", "user.name", "Studio test"]);
    rig.git(&["config", "user.email", "studio@example.invalid"]);
    save(&store(&rig), &record(&rig, "r1", 50, RunStatus::Succeeded));
    let plain = Web::acting(&rig);
    let id = project(&plain, &rig);
    let path = format!("/api/v1/projects/{id}/studio");
    let request = |w: &Web, b: Value| w.send("POST", &path, &w.ours(), &b.to_string());
    assert_eq!(request(&plain, json!({"op":"marks"})).status, 403);
    drop(plain);
    let mut web = Web::with(&rig, &["--control", "--terminal"]);
    web.log_in();
    let ask = |b| request(&web, b);
    let get = |b| {
        let res = ask(b);
        assert_eq!(res.status, 200, "{}", res.body);
        res.json()
    };
    let row = json!({"id":"s1","stars":["e1"],"pin":true,"seen":12});
    let save = json!({"op":"marks","revision":0,"rows":[row]});
    assert_eq!(get(save.clone())["revision"], 1);
    assert_eq!(ask(save).status, 409);
    assert_eq!(get(json!({"op":"marks"}))["rows"][0], row);
    let dir = rig.home.join(".pi/agent/sessions").join(format!(
        "--{}--",
        rig.repo.display().to_string()[1..].replace('/', "-")
    ));
    fs::create_dir_all(&dir).unwrap();
    for (file, cwd) in [("one", &rig.repo), ("other", &rig.home)] {
        let head = json!({"type":"session","id":file,"cwd":cwd});
        let msg = json!({"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"a saved answer"},{"type":"thinking","text":"saved"}]}});
        fs::write(
            dir.join(format!("{file}.jsonl")),
            format!("{head}\n{msg}\n"),
        )
        .unwrap();
    }
    let history = get(json!({"op":"history","query":"Saved","offset":0}));
    assert_eq!(history["hits"].as_array().unwrap().len(), 1, "{history}");
    assert_eq!(history["hits"][0]["session"], "one");
    let message = json!({"type":"message","message":{"role":"user","content":format!("{} needle", "İ".repeat(800))}});
    let header = json!({"type":"session","id":"long","cwd":rig.repo});
    fs::write(
        dir.join("zzz.jsonl"),
        format!("{header}\n{}", format!("{message}\n").repeat(101)),
    )
    .unwrap();
    let first = get(json!({"op":"history","query":"needle","offset":0}));
    assert_eq!(first["hits"].as_array().unwrap().len(), 100);
    assert!(
        first["hits"][0]["text"]
            .as_str()
            .unwrap()
            .contains("needle")
    );
    let last = get(
        json!({"op":"history","query":"needle","offset":first["next"],"position":first["position"]}),
    );
    assert_eq!(last["hits"].as_array().unwrap().len(), 1);
    let files = get(json!({"op":"files","offset":0,"filter":"a.txt"}));
    assert_eq!(files["paths"], json!(["a.txt"]));
    std::os::unix::fs::symlink(rig.home.join("oms"), rig.repo.join("escape.txt")).unwrap();
    for path in ["../oms", "escape.txt", ".git/config"] {
        assert_ne!(ask(json!({"op":"read","path":path})).status, 200);
    }
    let open = get(json!({"op":"read","path":"a.txt"}));
    assert_eq!(open["text"], "hello\n");
    let edit = json!({"op":"save","path":"a.txt","stamp":open["stamp"],"text":"edited\n"});
    let saved = get(edit.clone());
    let again = get(json!({"op":"read","path":"a.txt"}));
    assert!(saved["stamp"].is_string());
    assert_eq!(
        saved["stamp"], again["stamp"],
        "what is saved can be staged at once"
    );
    assert_eq!(ask(edit).status, 409);
    assert_eq!(
        fs::read_to_string(rig.repo.join("a.txt")).unwrap(),
        "edited\n"
    );
    fs::write(rig.repo.join("새 글.txt"), "하나\n").unwrap();
    let review = get(json!({"op":"review"}));
    assert!(review["work"].as_str().unwrap().contains("+edited"));
    let status = review["status"].as_str().unwrap();
    assert!(status.contains("?? \"새 글.txt\""), "{status}");
    assert_ne!(
        ask(json!({"op":"branch","head":"stale","name":"oms/test"})).status,
        200
    );
    get(json!({"op":"branch","head":review["head"],"name":"oms/test"}));
    let changed = get(json!({"op":"read","path":"a.txt"}));
    get(json!({"op":"stage","path":"a.txt","stamp":changed["stamp"]}));
    let named = get(json!({"op":"read","path":"새 글.txt"}));
    get(json!({"op":"stage","path":"새 글.txt","stamp":named["stamp"]}));
    let review = get(json!({"op":"review"}));
    assert!(review["tree"].is_string());
    assert!(review["diff"].as_str().unwrap().contains("b/새 글.txt"));
    let commit = json!({"op":"commit","branch":review["branch"],"head":review["head"],"tree":review["tree"],"subject":"test: saved"});
    get(commit.clone());
    assert_ne!(ask(commit).status, 200);
}

#[test]
fn a_run_is_shown_with_its_project_events_output_and_a_patch_without_keys() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let run = client.finish("FAKE=edit", json!({"action": "delegate", "mode": "write"}));
    let id = run["id"].as_str().unwrap();
    assert_eq!(run["status"], "succeeded", "{run}");
    // A worker wrote one into a file: the patch keeps it, to be applied as it is.
    let key = format!("ghp_{}", "a1B2".repeat(9));
    let change = rig
        .home
        .join(STATE)
        .join("runs")
        .join(id)
        .join("change.patch");
    let text = fs::read_to_string(&change)
        .unwrap()
        .replace("+changed", &format!("+{key}"));
    assert!(text.contains(&key), "{text}");
    fs::write(&change, &text).unwrap();

    let web = Web::known(&rig);
    let all = web.read("/overview");
    assert_eq!(all["read_only"], true);
    assert_eq!(all["counts"]["patches"], 1);
    assert_eq!(all["counts"]["done"], 1);
    assert_eq!(all["counts"]["projects"], 1);
    let project = project(&web, &rig);
    let one = web.read(&format!("/projects/{project}"));
    assert_eq!(one["project"]["root"], rig.repo.display().to_string());
    assert_eq!(web.get("/api/v1/projects/p00000000").status, 404);
    let runs = web.read(&format!("/projects/{project}/runs"));
    assert_eq!(
        (&runs["runs"][0]["id"], &runs["next"]),
        (&json!(id), &Value::Null)
    );

    let shown = web.read(&format!("/runs/{id}"));
    assert_eq!(shown["project_id"], project);
    assert_eq!(shown["run"]["status"], "succeeded");
    assert!(shown["run"].get("owner").is_none(), "{shown}");
    assert_eq!(
        (shown["report"].as_str(), &shown["report_cut"]),
        (Some("edited"), &json!(0))
    );
    let events = web.read(&format!("/runs/{id}/events?after=1&limit=1"));
    assert_eq!(events["events"].as_array().unwrap().len(), 1);
    assert_eq!(events["events"][0]["seq"], 2);
    let end = web.read(&format!("/runs/{id}/output?tail=1"))["next"]
        .as_u64()
        .unwrap();
    assert!(end > 0);
    let from = web.read(&format!("/runs/{id}/output?offset=0"));
    assert_eq!(from["next"], end);
    let rest = web.read(&format!("/runs/{id}/output?offset={end}"));
    assert_eq!((&rest["text"], &rest["next"]), (&json!(""), &json!(end)));

    let patch = web.read(&format!("/runs/{id}/patch"));
    let said = patch["text"].as_str().unwrap();
    assert!(
        said.contains("+[redacted]") && !said.contains(&key),
        "{said}"
    );
    assert_eq!(patch["files"][0]["path"], "a.txt");
    assert_eq!(patch["redacted"], true);
    assert_eq!(patch["tree"].as_str().unwrap().len(), 40);
    let inbox = web.read("/inbox");
    assert_eq!(
        (&inbox["total"], &inbox["items"][0]["run"]),
        (&json!(1), &json!(id))
    );
    assert_eq!(inbox["items"][0]["task"], "FAKE=edit");
    assert_eq!(all["live"], json!([]), "nothing is at work");
    let usage = web.read("/usage?days=1&by=action");
    assert_eq!(usage["summary"]["groups"][0]["key"], "delegate");

    for (path, status) in [
        ("/runs/r0".to_string(), 404),
        ("/runs/..".into(), 404),
        ("/runs/r0/patch".into(), 404),
        (format!("/runs/{id}/output?offset=x"), 400),
        (format!("/runs/{id}/output?offset=1&tail=1"), 400),
        (format!("/runs/{id}/events?since=1"), 400),
        (format!("/projects/{project}/runs?before=x"), 400),
        ("/usage?days=91".into(), 400),
        ("/usage?by=mood".into(), 400),
    ] {
        let got = web.get(&format!("/api/v1{path}"));
        assert_eq!(got.status, status, "{path}: {}", got.body);
        assert!(got.json()["error"]["message"].is_string(), "{path}");
    }
}

#[test]
fn the_agents_of_a_session_are_listed_alone_and_without_what_they_were_told_or_made() {
    let rig = Rig::new();
    let store = store(&rig);
    let other = rig.home.join("other");
    rig.git(&["clone", "-q", ".", other.to_str().unwrap()]);
    let of = |session: Option<&str>, mut run: RunRecord| {
        run.session = session.map(Into::into);
        save(&store, &run);
    };
    // All ages are relative to one instant. Crossing a second between saves
    // otherwise ties adjacent timestamps, changing the order under test.
    let now = oms_core::now();
    let record = |rig: &Rig, id: &str, age: i64, status| {
        let mut run = record(rig, id, 0, status);
        run.created_at = now - age;
        run.finished_at = Some(run.created_at);
        run
    };
    let s1 = Some("s-1.a_b");
    // Waiting for its turn, and one that ended before any provider was asked.
    let mut queued = at_work(&rig, "r10");
    queued.status = RunStatus::Queued;
    queued.created_at = now - 10;
    of(s1, queued);
    let mut failed = record(&rig, "r20", 20, RunStatus::Failed);
    failed.error = Some(oms_core::types::Failure::invalid("SECRET-error"));
    failed.endpoint = Some("http://localhost/SECRET-address".into());
    of(s1, failed);
    let git = rig.repo.join(".git").display().to_string();
    let mut done = record(&rig, "r60", 60, RunStatus::Succeeded);
    done.provider = Some("codex-work".into());
    done.model = Some("selected-model".into());
    done.served_model = Some("served-model".into());
    done.served_mismatch = true;
    done.effort = Some("high".into());
    done.endpoint = Some("http://127.0.0.1:8000/SECRET-endpoint".into());
    done.provider_session = Some("SECRET-session-id".into());
    done.remote = remote_job(&rig, "r60", 60).remote;
    if let Some(remote) = done.remote.as_mut() {
        remote.machine = "gpu-1".into();
        remote.command = "SECRET-remote-args".into();
        remote.directory = Some("/SECRET/path".into());
        remote.computer = Some("SECRET-host".into());
        remote.device = Some("SECRET-device".into());
        remote.repository = Some(git.clone());
    }
    done.task = "the gist\nSECRET-instructions".into();
    done.summary = "SECRET-report".into();
    done.evidence = vec!["SECRET-evidence".into()];
    done.patch = Some("SECRET-patch".into());
    done.verified = serde_json::from_value(json!({
        "command": "SECRET-command", "passed": true, "exit_code": 0, "tail": "SECRET-tail",
    }))
    .unwrap();
    of(s1, done);
    // All newer than the oldest of them: none of these may take a place on a page.
    let mut job = record(&rig, "r1", 1, RunStatus::Succeeded);
    job.action = Action::Job;
    of(s1, job);
    let mut there = remote_job(&rig, "m1", 2);
    there.created_at = now - 2;
    there.status = RunStatus::Succeeded;
    // By this it is a job of this project.
    there.remote.as_mut().unwrap().repository = Some(git);
    of(s1, there);
    of(
        Some("s-1.a_b2"),
        record(&rig, "r7", 7, RunStatus::Succeeded),
    );
    of(Some("S-1.a_b"), record(&rig, "r8", 8, RunStatus::Succeeded));
    of(None, record(&rig, "r9", 9, RunStatus::Succeeded));
    let mut away = record(&rig, "r11", 11, RunStatus::Succeeded);
    away.cwd = other.display().to_string();
    of(s1, away);

    let web = Web::known(&rig);
    let project = project(&web, &rig);
    let path = format!("/projects/{project}/runs");
    let ids = |page: &Value| -> Vec<String> {
        let runs = page["runs"].as_array().unwrap().iter();
        runs.map(|r| r["id"].as_str().unwrap().into()).collect()
    };
    let all = web.read(&format!("{path}?session=s-1.a_b"));
    assert_eq!(ids(&all), ["r10", "r20", "r60"], "{all}");
    assert_eq!(all["next"], Value::Null);
    let (mut seen, mut before) = (Vec::new(), String::new());
    for _ in 0..3 {
        let page = web.read(&format!("{path}?session=s-1.a_b&limit=1{before}"));
        seen.extend(ids(&page));
        before = format!("&before={}", page["next"].as_str().unwrap_or_default());
    }
    assert_eq!(seen, ["r10", "r20", "r60"]);
    assert_eq!(before, "&before=");

    assert!(!all.to_string().contains("SECRET"), "{all}");
    let (queued, done) = (&all["runs"][0], &all["runs"][2]);
    assert_eq!(
        (&queued["status"], &queued["provider"]),
        (&json!("queued"), &Value::Null)
    );
    assert_eq!(queued.as_object().unwrap().len(), 13, "{queued}");
    for key in ["served_model", "served_mismatch", "effort", "remote"] {
        assert!(queued.get(key).is_none(), "{key} in {queued}");
    }
    assert_eq!(all["runs"][1]["status"], "failed");
    assert_eq!(all["runs"][1]["local_endpoint"], true);
    assert_eq!(done["undecided"], true);
    assert!(done.get("patch").is_none());
    assert_eq!(
        (
            &done["task"],
            &done["verified"]["passed"],
            &done["session"],
            &done["provider"],
            &done["model"],
            &done["served_model"],
            &done["served_mismatch"],
            &done["effort"],
            &done["remote"],
        ),
        (
            &json!("the gist"),
            &json!(true),
            &json!("s-1.a_b"),
            &json!("codex-work"),
            &json!("selected-model"),
            &json!("served-model"),
            &json!(true),
            &json!("high"),
            &json!({"machine": "gpu-1"}),
        )
    );
    assert_eq!(done.as_object().unwrap().len(), 18, "{done}");

    // Without it the list is as ever: commands too, and all of a record.
    let every = web.read(&path);
    assert_eq!(
        ids(&every),
        ["r1", "m1", "r7", "r8", "r9", "r10", "r20", "r60"]
    );
    assert_eq!(every["runs"][7]["summary"], "SECRET-report");

    let live = web.read("/overview")["live"].take();
    assert_eq!(
        (&live[0]["id"], &live[0]["session"]),
        (&json!("r10"), &json!("s-1.a_b")),
        "{live}"
    );
    for bad in ["", "a%20b", "..%2Fx", &"a".repeat(1000)] {
        let got = web.get(&format!("/api/v1{path}?session={bad}"));
        assert_eq!(
            (got.status, got.kind()),
            (400, "invalid_request".into()),
            "{bad}"
        );
    }
}

#[test]
fn a_project_is_shown_as_the_user_left_it_and_keeps_its_runs_when_it_moves() {
    let rig = Rig::new();
    let store = store(&rig);
    let other = rig.home.join("other");
    rig.git(&["clone", "-q", ".", other.to_str().unwrap()]);
    save(&store, &record(&rig, "r1", 50, RunStatus::Succeeded));
    let mut run = record(&rig, "r2", 40, RunStatus::Failed);
    run.cwd = other.display().to_string();
    save(&store, &run);
    let mut client = rig.serve();
    let goal = json!({"op": "start", "session": "s1", "cwd": other, "objective": "it is done",
        "check": "make", "approved": true});
    client.call("goal.update", goal).unwrap();
    let web = Web::known(&rig);
    let ours = project(&web, &rig);
    let run = web.read("/runs/r2");
    let theirs = run["project_id"].as_str().unwrap();
    // The ids are those of the other commands.
    let said = rig.cli(&["projects", "pin", theirs]);
    assert!(said.status.success(), "{}", text(&said));
    rig.json(&["projects", "name", theirs, "Second"]);
    rig.json(&["projects", "archive", &ours]);
    let names = |path: &str| -> Vec<String> {
        let all = web.read(path)["projects"].take();
        let all = all.as_array().unwrap().iter();
        all.map(|p| p["name"].as_str().unwrap().to_string())
            .collect()
    };
    eventually("the archived one is left out", || {
        names("/overview") == ["Second"]
    });
    assert!(web.read("/overview")["projects"][0]["idle_temporary"].is_null());
    assert_eq!(names("/projects"), ["Second"]);
    assert_eq!(names("/projects?all=1"), ["Second", "repo"]);
    let one = web.read(&format!("/projects/{ours}"));
    assert_eq!(one["project"]["archived"], true);
    // What waits there is not lost with it, nor are its runs.
    assert_eq!(web.read("/runs/r1")["project_id"], ours);

    let moved = rig.home.join("moved");
    fs::rename(&other, &moved).unwrap();
    let at = |presence: &str, root: &Path| {
        let one = web.read(&format!("/projects/{theirs}"))["project"].take();
        one["presence"] == presence && one["root"] == json!(root)
    };
    eventually("its directory is gone", || at("gone", &other));
    rig.json(&["projects", "relink", theirs, moved.to_str().unwrap()]);
    eventually("it is found again", || at("here", &moved));
    let runs = web.read(&format!("/projects/{theirs}/runs"));
    assert_eq!(runs["runs"][0]["id"], "r2", "{runs}");
    assert_eq!(web.read("/runs/r2")["project_id"], theirs);
    // A goal keeps the path it was set in, also when it is written after the move.
    let pause = json!({"op": "pause", "session": "s1", "reason": "wait"});
    client.call("goal.update", pause).unwrap();
    eventually("it waits", || web.read("/inbox")["total"] == 2);
    // Of the two only the goal is to be decided, wherever that is counted; the other failed.
    let (all, inbox) = (web.read("/overview"), web.read("/inbox"));
    assert_eq!(
        (&all["inbox_total"], &inbox["decisions"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(all["projects"][0]["waiting"], 1, "{all}");
    let waits = inbox["items"][0].clone();
    assert_eq!(
        (&waits["kind"], &waits["project_id"], &waits["project"]),
        (&json!("goal_paused"), &json!(theirs), &json!("Second"))
    );
    let goals = web.read(&format!("/projects/{theirs}/goals"));
    assert_eq!(goals["goals"][0]["state"], "paused", "{goals}");
    // A new one does not wait for the next look at everything, a minute later.
    let new = rig.home.join("new");
    rig.git(&["clone", "-q", ".", new.to_str().unwrap()]);
    let mut run = record(&rig, "r3", 0, RunStatus::Succeeded);
    run.cwd = new.display().to_string();
    save(&store, &run);
    let began = Instant::now();
    eventually("the new one is there", || {
        names("/projects") == ["Second", "new"]
    });
    // Nor does one that sent its first work to another machine.
    let away = rig.home.join("away");
    rig.git(&["clone", "-q", ".", away.to_str().unwrap()]);
    let mut run = remote_job(&rig, "m4", 0);
    run.cwd = away.display().to_string();
    let job = run.remote.as_mut().unwrap();
    (job.project, job.place) = ("away".into(), "away-0".into());
    save(&store, &run);
    eventually("the one with a job is there", || {
        names("/projects").contains(&"away".to_string())
    });
    assert!(began.elapsed() < Duration::from_secs(30));
}

#[test]
fn projects_that_cannot_be_read_now_are_not_unknown_ones() {
    let rig = Rig::new();
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 50, RunStatus::Succeeded));
    // As another process that saves them.
    let lock = fs::File::create(rig.home.join(STATE).join("projects.lock")).unwrap();
    lock.lock().unwrap();
    let web = Web::known(&rig);
    let ask = || web.get("/api/v1/projects/p00000000");
    eventually("it says why", || {
        let got = ask();
        assert_eq!(got.status, 503, "{}", got.body);
        got.body.contains("saving the projects")
    });
    drop(lock);
    eventually("they are read", || ask().status == 404);
}

#[test]
fn jobs_keep_older_live_work_ahead_of_recent_history_and_report_the_cut() {
    let rig = Rig::new();
    rig.config("[machines.lab]\nhost = \"lab\"\n");
    let store = store(&rig);
    save(&store, &remote_job(&rig, "m1", 1000));
    for n in 0..100 {
        let mut ended = remote_job(&rig, &format!("m{:x}", 0x100 + n), 10 + n);
        ended.status = RunStatus::Failed;
        let remote = ended.remote.as_mut().unwrap();
        remote.progress = serde_json::from_value(json!({"state": "never"})).unwrap();
        if n == 99 {
            remote.seen_at = oms_core::now();
        }
        save(&store, &ended);
    }
    let web = Web::known(&rig);
    for path in ["/jobs", "/machines/lab"] {
        let page = web.read(path);
        let jobs = page["jobs"].as_array().unwrap();
        assert_eq!(jobs.len(), 100);
        assert_eq!(jobs[0]["id"], "m1", "{path}");
        assert_eq!(jobs[1]["id"], "m163", "{path}");
        assert_eq!(page["jobs_total"], 101);
        assert_eq!(page["jobs_live"], 1);
    }
}

#[test]
fn reads_change_nothing_settle_nothing_and_ask_no_other_machine() {
    let rig = Rig::new();
    rig.config(
        "[machines.lab]\nhost = \"lab\"\nnotes = \"big\"\n[machines.away]\ntailscale = \"away\"\n",
    );
    listen_for(&rig, &["ssh", "tailscale", "tmux", "nvidia-smi"]);
    let store = store(&rig);
    // More than a core keeps, one whose core died, and a job on another machine.
    for n in 0..300 {
        save(
            &store,
            &record(
                &rig,
                &format!("r{:x}", 0x100 + n),
                3000 - n,
                RunStatus::Succeeded,
            ),
        );
    }
    let mut lost = record(&rig, "r999", 5, RunStatus::Running);
    lost.owner = Some(ProcessId {
        pid: 1,
        started: "0".into(),
    });
    save(&store, &lost);
    let job = remote_job(&rig, "m1", 60);
    save(&store, &job);
    let mut never = remote_job(&rig, "m2", 90);
    never.status = RunStatus::Failed;
    let kept = never.remote.as_mut().unwrap();
    kept.progress = serde_json::from_value(json!({"state": "never"})).unwrap();
    kept.why = Some(format!("no partition, sk-{}", "a1".repeat(12)));
    save(&store, &never);
    for (name, state) in [("lab", "available"), ("away", "available")] {
        let last = json!({"at": 1000, "state": state, "detail": null});
        rig.put(&format!("{STATE}/machines/{name}"), &last.to_string());
    }
    let state = rig.home.join(STATE);
    let skip = ["web", "projects.json", "projects.lock"];
    let before = files(&state, &skip);

    let web = Web::known(&rig);
    let project = project(&web, &rig);
    let first = web.read(&format!("/projects/{project}/runs"));
    assert_eq!(first["runs"].as_array().unwrap().len(), 50);
    assert_eq!(first["runs"][0]["id"], "r999");
    assert_eq!(first["runs"][0]["status"], "orphaned");
    // Every page once, and nothing twice.
    let (mut seen, mut next) = (Vec::new(), Some(String::new()));
    while let Some(before) = next {
        let before = if before.is_empty() {
            before
        } else {
            format!("&before={before}")
        };
        let page = web.read(&format!("/projects/{project}/runs?limit=70{before}"));
        let runs = page["runs"].as_array().unwrap();
        seen.extend(runs.iter().map(|r| r["id"].as_str().unwrap().to_string()));
        next = page["next"].as_str().map(Into::into);
    }
    assert_eq!(seen.iter().filter(|id| id.starts_with('r')).count(), 301);
    seen.sort();
    seen.dedup();
    assert!(seen.len() >= 301, "{}", seen.len());
    let one = web.read("/runs/r999");
    assert_eq!(one["run"]["status"], "orphaned");
    assert_eq!(one["project_id"], project);

    let machines = web.read("/machines");
    let lab = |name: &str| {
        let all = machines["machines"].as_array().unwrap();
        all.iter().find(|m| m["name"] == name).unwrap().clone()
    };
    assert_eq!(
        (&lab("lab")["state"], &lab("lab")["note"]),
        (&json!("available"), &json!("big"))
    );
    assert_eq!(lab("away")["state"], "unknown");
    assert_eq!(lab("away")["last"]["at"], 1000);
    let jobs = web.read("/jobs");
    assert_eq!(jobs["jobs"][0]["id"], "m1", "{jobs}");
    assert_eq!(
        (&jobs["jobs"][0]["live"], &jobs["jobs"][0]["machine"]),
        (&json!(true), &json!("lab"))
    );
    assert!(jobs["jobs"][0]["task"].is_string(), "{jobs}");
    // One that runs needs no reason; of one that never started it comes without a key.
    let why = [&jobs["jobs"][0]["why"], &jobs["jobs"][1]["why"]];
    let said = json!("never started: no partition, [redacted]");
    assert_eq!(why, [&Value::Null, &said], "{jobs}");
    for path in [
        "/overview",
        "/inbox",
        "/usage",
        "/today",
        "/runs/r999/events",
        "/runs/r999/output",
        &format!("/projects/{project}/goals"),
        &format!("/projects/{project}/checkout"),
        &format!("/projects/{project}/changes"),
        "/machines/lab",
        "/machines/away",
        "/runs/m1/files",
    ] {
        web.read(path);
    }

    let after = files(&state, &skip);
    for (path, was) in &before {
        assert!(after.get(path) == Some(was), "changed: {}", path.display());
    }
    assert_eq!(after.len(), before.len());
    let asked = rig.read("asked");
    assert!(asked.lines().all(|l| l.starts_with("tmux ")), "{asked}");
}

#[test]
fn pi_login_only_starts_a_fixed_private_terminal() {
    let rig = Rig::new();
    rig.program(
        "bin/tmux",
        "#!/bin/sh\ncase $4 in */pi-auth.sock) ;; *) exit 1;; esac\necho \"$@\" >>\"$HOME/login-call\"\necho PRIVATE\n",
    );
    let send = |web: &Web, id: &str| {
        web.send(
            "POST",
            "/api/v1/pi/login",
            &web.ours(),
            &json!({"provider":id}).to_string(),
        )
    };
    let plain = Web::acting(&rig);
    assert_eq!(send(&plain, "anthropic").status, 403);
    drop(plain);
    let mut web = Web::with(&rig, &["--control", "--terminal"]);
    web.log_in();
    assert_eq!(send(&web, "anthropic --api-key").status, 400);
    assert!(!rig.home.join("login-call").exists());
    let got = send(&web, "google-ai-ultra");
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(got.json()["pending"], true);
    assert!(!got.body.contains("PRIVATE"));
    assert!(
        rig.read("login-call")
            .contains("auth login google-ai-ultra --no-browser")
    );
    assert_eq!(send(&web, "pending").status, 200);
    assert!(rig.read("login-call").contains("has-session -t =pi-auth"));
    let key = web.send(
        "POST",
        "/api/v1/pi/login",
        &web.ours(),
        r#"{"provider":"anthropic-console","key":"never-accepted"}"#,
    );
    assert_eq!(key.status, 400);
    assert_eq!(send(&web, "anthropic-console").status, 200);
    assert!(
        rig.read("login-call")
            .contains("auth login anthropic --api-key")
    );
    rig.program(
        "bin/pi",
        r#"#!/bin/sh
[ "$1 $2 $3 $4" = 'auth check --provider anthropic' ] || exit 1
case "$PI_CODING_AGENT_DIR" in
 */oms/pi-console) echo '{"status":"ready","provider":"anthropic","authType":"api_key","detail":"never-exposed"}' ;;
 '') echo '{"status":"ready","authType":"oauth"}' ;;
 *) exit 1 ;;
esac
"#,
    );
    let checked = web.send("POST", "/api/v1/pi/sign-ins", &web.ours(), "{}");
    assert_eq!(checked.json()["console"], "api_key");
    assert_eq!(checked.json()["console_allowed"], false);
    assert_eq!(checked.json()["states"]["anthropic"], "oauth");
    assert!(!checked.body.contains("never-exposed"));
    let providers = checked.json()["key_providers"].as_array().unwrap().clone();
    assert!(providers.iter().any(|p| p[0] == "openai"));
    for bad in [
        "../pi-console",
        "openai-codex-console",
        "openai --help-console",
        "unknown-console",
    ] {
        assert_eq!(send(&web, bad).status, 400);
    }
    let check = |id: &str| {
        web.send(
            "POST",
            "/api/v1/pi/sign-ins",
            &web.ours(),
            &json!({"api_provider":id}).to_string(),
        )
    };
    assert_eq!(check("../pi").status, 400);
    assert_eq!(check("openai").json()["console"], "not_ready");
    assert_eq!(send(&web, "openai-console").status, 200);
    assert!(
        rig.read("login-call")
            .contains("auth login openai --api-key")
    );
    rig.program(
        "bin/pi",
        r#"#!/bin/sh
[ "$1 $2 $3 $4" = 'auth check --provider openai' ] || exit 1
case "$PI_CODING_AGENT_DIR" in
 */oms/pi-key-openai) echo '{"status":"ready","provider":"openai","authType":"api_key"}' ;;
 *) exit 1 ;;
esac
"#,
    );
    let selected = check("openai").json();
    assert_eq!(selected["console"], "api_key");
    assert!(selected.get("states").is_none());
    assert!(check("anthropic").json()["console"].is_null());
    for bad in [
        "openai~0-console",
        "openai~1-console",
        "openai~5-console",
        "openai~2~3-console",
        "openai~../x-console",
    ] {
        assert_eq!(send(&web, bad).status, 400);
    }
    assert_eq!(send(&web, "openai~2-console").status, 200);
    rig.program("bin/pi", r#"#!/bin/sh
[ "$1 $2 $3 $4" = 'auth check --provider openai' ] || exit 1
case "$PI_CODING_AGENT_DIR" in
 */oms/pi-key-openai|*/oms/pi-key-openai~2) echo '{"status":"ready","provider":"openai","authType":"api_key"}' ;;
 *) exit 1 ;;
esac
"#);
    assert_eq!(
        check("openai").json()["key_slots"]["openai"],
        json!(["api_key", "api_key", "not_ready", "not_ready"])
    );
    assert!(!rig.read("login-call").contains("auth login openai~"));
    assert_eq!(send(&web, "openai~2-shared").status, 400);
    assert_eq!(send(&web, "openai-shared").status, 400);
    rig.program("bin/pi", r#"#!/bin/sh
[ -z "$PI_CODING_AGENT_DIR" ] || exit 1
case "$4" in
anthropic) echo '{"provider":"anthropic","status":"ready","authType":"oauth"}' ;;
openai) echo '{"provider":"openai","status":"not_ready","reason":"credentials_not_configured"}'; exit 1 ;;
google) echo '{"provider":"google","status":"ready","authType":"api_key"}' ;;
esac
"#);
    assert_eq!(send(&web, "anthropic-shared").status, 400);
    assert_eq!(send(&web, "google-shared").status, 400);
    assert_eq!(check("openai").json()["shared"], "empty");
    assert_eq!(send(&web, "openai-shared").status, 200);
    assert!(
        rig.read("login-call")
            .lines()
            .last()
            .unwrap()
            .ends_with("auth login openai --api-key")
    );
}

#[test]
fn pi_sign_ins_are_explicit_and_return_only_known_states() {
    let rig = Rig::new();
    let path = "/api/v1/pi/sign-ins";
    let read = Web::known(&rig);
    assert_eq!(read.send("POST", path, &read.ours(), "{}").status, 403);
    drop(read);
    let web = Web::acting(&rig);
    rig.put(
        "pi.auth.anthropic",
        r#"{"status":"ready","authType":"api_key","email":"hidden@example.org"}"#,
    );
    rig.put("calls", "");
    assert_ne!(web.get(path).status, 200);
    assert_eq!(
        web.send("POST", path, &web.ours(), r#"{"provider":"other"}"#)
            .status,
        400
    );
    assert_eq!(rig.read("calls"), "");
    let got = web.send("POST", path, &web.ours(), "{}");
    assert_eq!(got.status, 200, "{}", got.body);
    assert_eq!(
        got.json()["states"],
        json!({"openai-codex":"oauth", "anthropic":"configured", "google-ai-ultra":"not_ready"})
    );
    assert!(!got.body.contains("hidden"));
}

#[test]
fn the_home_page_reads_saved_limits_without_calling_a_provider() {
    let rig = Rig::new();
    // What the user allows to be paid is part of what a reading is kept for.
    rig.config("[billing]\nallow_credit_overage = true\n[accounts.work]\nprovider = \"claude\"\n");
    rig.json(&["status", "--json"]);
    let web = Web::known(&rig);
    let path = "/usage?days=7&by=provider&plans=1";
    let file = rig.home.join(STATE).join("usage/quota.jsonl");
    fs::remove_file(&file).unwrap();
    rig.put("calls", "");
    let snapshot = web.read(path);
    assert_eq!(snapshot["summary"]["quota"], json!([]));
    let plans = snapshot["plans"].as_array().unwrap();
    for (login, name, used) in [
        ("codex", "weekly", 10.0),
        ("work", "weekly", 20.0),
        ("agy", "gemini-weekly", 50.0),
    ] {
        let found = plans
            .iter()
            .find(|q| q["login"] == login && q["window"] == name)
            .unwrap();
        assert_eq!(found["last_used"], used);
        assert_eq!(found["kept"], false);
        assert!(found.get("source").is_none() && found.get("account").is_none());
    }
    assert!(
        snapshot["unreported"]
            .as_array()
            .unwrap()
            .contains(&json!("pi"))
    );
    assert!(!file.exists());
    assert!(web.read("/usage").get("plans").is_none());
    rig.age("codex", 5000);
    let old = web.read(path);
    assert_eq!(old["plans"][0]["kept"], true);
    // A later mid-run reading replaces, rather than supplements, an older snapshot.
    let newer =
        json!({"login":"codex","window":"5h","used":91.5,"resets_at":null,"at":oms_core::now()});
    fs::write(&file, format!("{newer}\n")).unwrap();
    let latest = web.read(path);
    let codex: Vec<_> = latest["plans"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|q| q["login"] == "codex")
        .collect();
    assert_eq!(codex.len(), 1);
    assert_eq!(codex[0]["last_used"], 91.5);
    assert_eq!(
        codex[0]["valid_until"],
        newer["at"].as_i64().unwrap() + 3600
    );
    assert_eq!(rig.read("calls"), "");
}

#[test]
fn machines_show_cached_tailscale_metadata_without_asking_tailscale() {
    let rig = Rig::new();
    listen_for(&rig, &["ssh", "tmux", "nvidia-smi"]);
    rig.program(
        "bin/tailscale",
        "#!/bin/sh\necho tailscale \"$@\" >>\"$HOME/asked\"\ncat \"$HOME/net.json\"\n",
    );
    let me = json!({"ID": "nMe", "DNSName": "desk.t.example.", "OS": "linux", "Online": true, "UserID": 1});
    let peer = json!({
        "ID": "nOff", "DNSName": "off.t.example.", "OS": "linux", "Online": true,
        "UserID": 1, "TailscaleIPs": ["100.64.0.9"], "CurAddr": "192.0.2.7:41641"
    });
    let net = json!({"BackendState": "Running", "Self": me, "Peer": {"a": peer}});
    rig.put("net.json", &net.to_string());
    let web = Web::known(&rig);
    assert_eq!(web.read("/machines")["machines"], json!([]));

    let observed = rig.json(&["machines", "--discover"])["observed_at"]
        .as_i64()
        .unwrap();
    assert!(
        rig.read("asked")
            .lines()
            .any(|l| l == "tailscale status --json")
    );
    let settings = "[machines.off]\ntailscale = \"nOff\"\nenabled = false\n\
                    [machines.plain]\nhost = \"plain.invalid\"\n\
                    [accounts.work]\nprovider = \"codex\"\n";
    rig.config(settings);
    rig.put("asked", "");

    let list = web.read("/machines");
    let all = list["machines"].as_array().unwrap();
    let off = all.iter().find(|m| m["name"] == "off").unwrap();
    let plain = all.iter().find(|m| m["name"] == "plain").unwrap();
    assert_eq!(off["state"], "disabled");
    let meta = &off["tailscale"];
    assert_eq!(
        (&meta["state"], &meta["os"], &meta["stale"]),
        (&json!("online"), &json!("linux"), &json!(false)),
        "{meta}"
    );
    assert_eq!(meta["at"], observed);
    let shown = meta.to_string();
    for secret in ["nOff", "100.64.0.9", "192.0.2.7"] {
        assert!(!shown.contains(secret), "{meta}");
    }
    assert!(meta.get("id").is_none() && meta.get("addresses").is_none());
    let detail = web.read("/machines/off");
    assert_eq!(
        (&detail["state"], &detail["tailscale"]),
        (&json!("disabled"), meta)
    );
    assert!(plain.get("tailscale").is_none(), "{plain}");
    assert!(web.read("/machines/plain").get("tailscale").is_none());
    let state = rig.home.join(STATE);
    assert!(!state.join("accounts/work").exists());
    let pin = state.join("machines/off.device");
    assert!(!pin.exists());

    // An old answer, a reassigned name, a failed reading and a different daemon.
    let file = state.join("cache/tailnet.json");
    let mut cache: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let save = |cache: &Value| fs::write(&file, cache.to_string()).unwrap();
    cache["value"]["at"] = json!(observed - 100);
    save(&cache);
    let ad = || web.read("/machines/off")["tailscale"].take();
    assert_eq!(ad()["stale"], true);
    rig.config(&settings.replace("nOff", "off"));
    fs::create_dir_all(pin.parent().unwrap()).unwrap();
    fs::write(&pin, r#"{"wanted":"off","id":"nOld"}"#).unwrap();
    let replaced = ad();
    assert_eq!(replaced["state"], "replaced");
    assert!(replaced["os"].is_null());
    cache["value"]["error"] = json!("private daemon failure");
    save(&cache);
    assert_eq!(
        ad(),
        json!({"state":"unavailable", "os":null, "at":null, "stale":true})
    );
    rig.config(&format!(
        "[network.tailscale]\nsocket = \"~/other.sock\"\n{settings}"
    ));
    assert_eq!(ad()["state"], "unknown");
    let asked = rig.read("asked");
    assert!(asked.lines().all(|l| l.starts_with("tmux ")), "{asked}");
}

#[test]
fn the_goals_of_a_project_are_shown_as_they_are_kept() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let other = rig.home.join("other");
    rig.git(&["clone", "-q", ".", other.to_str().unwrap()]);
    let mut set = |session: &str, cwd: &Path, more: Value| {
        let mut how = json!({
            "op": "start", "session": session, "cwd": cwd, "objective": format!("goal {session}"),
            "approved": true,
        });
        for (key, value) in more.as_object().unwrap() {
            how[key] = value.clone();
        }
        client.call("goal.update", how).unwrap()
    };
    let criteria = json!([
        {"text": "it builds", "command": "make"}, {"text": "it is fast"}, {"text": "it is small"},
    ]);
    set(
        "s1",
        &rig.repo,
        json!({"criteria": criteria, "turns": 7, "workers": 2}),
    );
    set("s2", &other, json!({"check": "make"}));
    let pause = json!({"op": "pause", "session": "s1", "reason": "it needs a decision"});
    client.call("goal.update", pause).unwrap();
    // As the core leaves it after a check, and with a key where nobody looked for one.
    let key = format!("ghp_{}", "a1B2".repeat(9));
    let cache = rig.home.join(STATE).join("cache");
    let kept = cache.join(oms_core::cache::name("goal", &["s1"]));
    let mut goal: Value = serde_json::from_slice(&fs::read(&kept).unwrap()).unwrap();
    for n in 0..2 {
        goal["items"][n]["done"] = true.into();
    }
    goal["items"][0]["verified"] = true.into();
    goal["items"][0]["run"] = "r7".into();
    let deadline = oms_core::now() + 3600;
    goal["deadline"] = deadline.into();
    goal["until"] = (deadline + 120).into();
    goal["progress"] = json!(format!("half with {key}"));
    goal["checks"] = json!([
        {"at": 5, "said": "old", "passed": true}, {"at": 9, "said": "exit 2", "passed": false},
    ]);
    fs::write(&kept, goal.to_string()).unwrap();
    // Neither one that is being saved nor one that is no goal is in the way.
    fs::write(kept.with_extension("tmp"), goal.to_string()).unwrap();
    fs::write(cache.join("goal-0000000000000000"), "{").unwrap();

    let store = store(&rig);
    save(&store, &record(&rig, "r1", 5, RunStatus::Succeeded));
    let mut run = record(&rig, "r2", 5, RunStatus::Succeeded);
    run.cwd = other.display().to_string();
    save(&store, &run);
    let web = Web::known(&rig);
    let id = project(&web, &rig);
    let runs = format!("/projects/{id}/runs");
    let page = web.read(&format!("{runs}?session=s1"));
    let _own = talk::Pi::talks(&rig, talk::greeting(&rig, 4242, json!({"session":"s1"})));
    let _foreign = talk::Pi::talks(&rig, talk::greeting(&rig, 4243, json!({"session":"s2"})));
    assert_eq!(web.read("/sessions/s1")["session"]["goal"], page["goal"]);
    assert!(web.read("/sessions/s2")["session"].get("goal").is_none());
    assert_eq!(
        page["goal"],
        json!({
            "objective": "goal s1", "state": "paused", "turns": 0, "max_turns": 7,
            "verified": 1, "total": 3, "max_workers": 2,
            "deadline": deadline, "until": deadline + 120,
        })
    );
    for query in [
        "",
        "?session=s2",
        "?session=s1&before=5.r1",
        "?session=unknown",
    ] {
        assert!(web.read(&format!("{runs}{query}")).get("goal").is_none());
    }
    let got = web.read(&format!("/projects/{id}/goals"));
    assert_eq!(got["total"], 1, "{got:#}");
    let goal = &got["goals"][0];
    for (name, is) in [
        ("objective", json!("goal s1")),
        ("state", json!("paused")),
        ("reason", json!("it needs a decision")),
        ("deadline", json!(deadline)),
        ("until", json!(deadline + 120)),
        ("turns", json!(0)),
        ("max_turns", json!(7)),
        ("progress", json!("half with [redacted]")),
        ("directory", json!(rig.repo)),
        (
            "last",
            json!({"at": 9, "said": "exit 2", "passed": false, "run": null}),
        ),
    ] {
        assert_eq!(goal[name], is, "{name}: {goal:#}");
    }
    let criteria = goal["criteria"].as_array().unwrap().iter();
    let criteria: Vec<_> = criteria
        .map(|c| (&c["done"], &c["verified"], &c["run"]))
        .collect();
    let (yes, no) = (&json!(true), &json!(false));
    assert_eq!(
        criteria,
        [
            (yes, yes, &json!("r7")),
            (yes, no, &Value::Null),
            (no, no, &Value::Null)
        ]
    );
    let theirs = web.read("/runs/r2")["project_id"].take();
    let theirs = web.read(&format!("/projects/{}/goals", theirs.as_str().unwrap()));
    assert_eq!(theirs["goals"][0]["check"], "make", "{theirs:#}");
    assert_eq!(web.get("/api/v1/projects/p00000000/goals").status, 404);
}

/// A command on another machine that went on when it was last looked at.
fn remote_job(rig: &Rig, id: &str, ago: i64) -> RunRecord {
    let mut run = record(rig, id, ago, RunStatus::Running);
    run.action = Action::Remote;
    let job = json!({
        "id": id, "machine": "lab", "project": "repo", "place": "repo-0", "command": "make",
        "started_at": run.created_at, "seen_at": run.created_at, "progress": {"state": "running"},
        "head": null, "changed": 0, "commit": null, "changed_there": 0, "directory": null,
        "computer": null, "slurm": null,
    });
    run.remote = Some(serde_json::from_value(job).unwrap());
    run
}

#[test]
fn files_that_do_not_answer_hold_up_only_who_asks_for_them() {
    let rig = Rig::new();
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 5, RunStatus::Succeeded));
    let web = Web::known(&rig);
    let first = web.read("/overview")["snapshot_at"].clone();
    // Whoever opens it waits for a writer that never comes.
    fs::create_dir(store.dir("r2")).unwrap();
    let hung = store.dir("r2").join("run.json");
    let made = std::process::Command::new("mkfifo").arg(hung).status();
    assert!(made.unwrap().success());
    std::thread::sleep(Duration::from_millis(2100));
    let began = Instant::now();
    assert_eq!(web.read("/overview")["snapshot_at"], first);
    let took = began.elapsed().as_secs_f32();
    assert!((2.5..10.0).contains(&took), "{took}");
    // Nobody waits for the same again, and other files are read as ever.
    let began = Instant::now();
    assert_eq!(web.read("/inbox")["snapshot_at"], first);
    assert_eq!(web.read("/runs/r1")["run"]["id"], "r1");
    let took = began.elapsed().as_secs_f32();
    assert!(took < 2.0, "{took}");
}

/// An open page: its events as they come.
struct Page(BufReader<TcpStream>);

impl Page {
    fn open(web: &Web, query: &str, last: Option<&str>) -> Self {
        let last = last.map_or(String::new(), |id| format!("Last-Event-ID: {id}\r\n"));
        let mut io = BufReader::new(web.connect());
        let path = format!("/api/v1/stream{query}");
        let ask = web.request("GET", &path, &last, "");
        io.get_mut().write_all(ask.as_bytes()).unwrap();
        let got = read(&mut io, true);
        assert_eq!(got.status, 200, "{}", got.head);
        assert!(got.head.contains("content-type: text/event-stream"));
        Self(io)
    }
    /// The next piece as it was sent; none at the end.
    fn piece(&mut self) -> Option<String> {
        let mut size = String::new();
        self.0.read_line(&mut size).unwrap();
        let size = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        let mut text = vec![0; size + 2];
        self.0.read_exact(&mut text).ok()?;
        text.truncate(size);
        (size > 0).then(|| String::from_utf8(text).unwrap())
    }
    /// The id, name and data of the next event; a page's first piece has only an id.
    fn next(&mut self) -> (String, String, Value) {
        let text = self.piece().expect("the stream ended");
        let line = |name: &str| {
            let line = text.lines().find_map(|l| l.strip_prefix(name));
            line.unwrap_or_default().to_string()
        };
        let data = serde_json::from_str(&line("data: ")).unwrap_or_default();
        (line("id: "), line("event: "), data)
    }
}

/// The first page of a server, which has yet to look at the runs.
fn first_page(web: &Web, query: &str) -> Page {
    let mut page = Page::open(web, query, None);
    page.next();
    assert_eq!(page.next().1, "reset");
    page
}

/// Owned by this process, so that it counts as at work.
fn at_work(rig: &Rig, id: &str) -> RunRecord {
    let mut run = record(rig, id, 5, RunStatus::Running);
    run.owner = oms_core::process::identify(std::process::id() as i32);
    run
}

#[test]
fn a_page_hears_of_changes_and_goes_on_where_it_broke_off() {
    let rig = Rig::new();
    let store = store(&rig);
    let mut old = record(&rig, "r1", 50, RunStatus::Succeeded);
    save(&store, &old);
    let web = Web::known(&rig);
    let project = project(&web, &rig);
    let mut page = Page::open(&web, "", None);
    let (_, name, _) = page.next();
    assert_eq!(name, "", "nothing has happened");
    let (start, name, _) = page.next();
    assert_eq!(name, "reset", "it had not looked before");
    let mut new = at_work(&rig, "r2");
    new.seq = 7;
    // As when a run starts: first its directory, then its record.
    fs::create_dir(store.dir("r2")).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    save(&store, &new);
    let (_, name, data) = page.next();
    assert_eq!(name, "run");
    let said = json!({"id": "r2", "project_id": project, "status": "running", "seq": 7});
    assert_eq!(data, said);
    let all = web.read("/overview");
    assert_eq!(all["counts"]["running"], 1);
    let live = &all["live"][0];
    assert_eq!(
        (&live["id"], &live["project_id"], &live["task"]),
        (&json!("r2"), &json!(project), &json!(new.task))
    );
    // What is shown after an event is not older than the event, however new it is.
    new.status = RunStatus::Succeeded;
    new.finished_at = Some(oms_core::now());
    save(&store, &new);
    let (_, _, data) = page.next();
    assert_eq!(data["status"], "succeeded");
    assert_eq!(web.read("/overview")["counts"]["running"], 0);

    // A patch is judged in a terminal, long after its run has ended.
    std::thread::sleep(Duration::from_millis(1500));
    new.verdict = Some(Verdict::Rejected);
    save(&store, &new);
    let began = Instant::now();
    let (id, _, data) = page.next();
    assert_eq!(
        (&data["id"], began.elapsed().as_secs() < 4),
        (&json!("r2"), true)
    );

    // While nobody looks: a verdict from another process, and a run that is dropped.
    drop(page);
    std::thread::sleep(Duration::from_millis(2500));
    old.verdict = Some(Verdict::Accepted);
    save(&store, &old);
    fs::remove_dir_all(store.dir("r2")).unwrap();
    let mut page = Page::open(&web, "", Some(&id));
    let began = Instant::now();
    let mut missed = [page.next(), page.next()];
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "not looked for at once"
    );
    missed.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        (missed[0].1.as_str(), &missed[0].2),
        ("gone", &json!({"id": "r2"}))
    );
    assert_eq!(
        (missed[1].1.as_str(), &missed[1].2["id"]),
        ("run", &json!("r1"))
    );
    // All of it once more for one that saw none of it, and then nothing old.
    let mut from = Page::open(&web, "", Some(&start));
    let names: Vec<_> = (0..4).map(|_| from.next().1).collect();
    assert_eq!(names[0], "run");
    assert_eq!(names.iter().filter(|n| *n == "gone").count(), 1);

    let (boot, number) = start.split_once('.').unwrap();
    for unknown in [
        format!("0{boot}.{number}"),
        format!("{boot}.99"),
        "x".into(),
    ] {
        let (_, name, data) = Page::open(&web, "", Some(&unknown)).next();
        assert_eq!((name.as_str(), data), ("reset", json!({})), "{unknown}");
    }
}

#[test]
fn of_very_many_runs_a_page_hears_soon_of_those_that_changed_last() {
    let rig = Rig::new();
    let store = store(&rig);
    for n in 0..2005 {
        let id = format!("r{n:04}");
        fs::create_dir_all(store.dir(&id)).unwrap();
        let run = record(&rig, &id, 50, RunStatus::Succeeded);
        let text = serde_json::to_string(&run).unwrap();
        fs::write(store.dir(&id).join("run.json"), text).unwrap();
    }
    let web = Web::known(&rig);
    let mut page = first_page(&web, "");
    // Every ten seconds it looks at all of them; one of these is far from that.
    for (n, verdict) in [Verdict::Rejected, Verdict::Accepted, Verdict::Rejected]
        .into_iter()
        .enumerate()
    {
        std::thread::sleep(Duration::from_millis(2500));
        let mut run = store.load(&format!("r200{n}")).unwrap();
        run.verdict = Some(verdict);
        store.save(&run).unwrap();
        let began = Instant::now();
        assert_eq!(page.next().2["id"], run.id);
        let took = began.elapsed();
        assert!(took < Duration::from_millis(2500), "{took:?}");
    }
}

#[test]
fn a_page_hears_of_a_change_that_it_was_not_shown_in_time() {
    let rig = Rig::new();
    // Only what shows all projects asks for the sessions.
    rig.program(
        "bin/tmux",
        "#!/bin/sh\n[ -e \"$HOME/slow\" ] && sleep 5\nexit 1\n",
    );
    let store = store(&rig);
    let mut run = at_work(&rig, "r1");
    save(&store, &run);
    let web = Web::known(&rig);
    let running = || web.read("/overview")["counts"]["running"].clone();
    assert_eq!(running(), 1);
    // Ended before the first page came: whoever looks then finds nothing new.
    run.status = RunStatus::Succeeded;
    run.finished_at = Some(oms_core::now());
    save(&store, &run);
    let mut page = first_page(&web, "");
    assert_eq!(running(), 0);

    rig.put("slow", "");
    save(&store, &at_work(&rig, "r2"));
    assert_eq!(page.next().1, "run");
    assert_eq!(running(), 0, "the last one there is");
    assert_eq!(page.next().1, "reset");
    // It serves all who ask now, however long it took.
    let began = Instant::now();
    assert_eq!(running(), 1);
    assert!(began.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_page_hears_of_the_last_output_before_the_end() {
    let rig = Rig::new();
    let store = store(&rig);
    let mut run = at_work(&rig, "r1");
    save(&store, &run);
    let say = |text: &str| {
        let mut log = store.open_transcript("r1").unwrap();
        log.line(text);
        log.flush();
    };
    say("one");
    let web = Web::known(&rig);
    let end = || web.read("/runs/r1/output?tail=1")["next"].clone();
    let mut other = first_page(&web, "");
    let mut page = Page::open(&web, "?run=r1", None);
    page.next();
    let (_, name, data) = page.next();
    assert_eq!((name.as_str(), &data["end"]), ("output", &end()));
    // Both between two looks.
    say("two");
    run.status = RunStatus::Succeeded;
    run.finished_at = Some(oms_core::now());
    save(&store, &run);
    let (mut last, mut name, mut data) = (Value::Null, String::new(), Value::Null);
    while name != "run" {
        last = data["end"].take();
        (_, name, data) = page.next();
    }
    assert_eq!((&last, &data["status"]), (&end(), &json!("succeeded")));
    // Who watches no run hears of no output.
    assert_eq!(other.next().1, "run");
    // It had ended when this page began to watch.
    let mut late = Page::open(&web, "?run=r1", None);
    late.next();
    let (_, name, data) = late.next();
    assert_eq!((name.as_str(), &data["end"]), ("output", &end()));
    assert_eq!(late.next().2["status"], "succeeded");
    assert_eq!(web.get("/api/v1/stream?run=r9").status, 404);
}

#[test]
fn streams_are_bounded_and_end_with_the_login() {
    let rig = Rig::new();
    let store = store(&rig);
    for n in 0..9 {
        save(&store, &at_work(&rig, &format!("r{n}")));
    }
    let mut web = Web::known(&rig);
    let mut pages: Vec<_> = (0..8)
        .map(|n| Page::open(&web, &format!("?run=r{n}"), None))
        .collect();
    assert_eq!(web.get("/api/v1/stream?run=r8").status, 503);
    pages.push(Page::open(&web, "?run=r7", None));
    pages.extend((0..15).map(|_| Page::open(&web, "", None)));
    let full = web.get("/api/v1/stream");
    assert_eq!((full.status, full.kind().as_str()), (503, "busy"));
    assert!(full.head.contains("retry-after: "));
    assert_eq!(web.get("/api/v1/overview").status, 200);
    drop(pages);
    eventually("the places are free again", || {
        let got = web.send("HEAD", "/api/v1/stream", "", "");
        got.status == 200
    });
    // Two logins, and one of them ends: that page gets nothing more, the other goes on.
    let code = rig.json(&["web", "link"])["code"].clone();
    let other = cookie(&web.log_in_with(code.as_str().unwrap()));
    let mut kept = Page::open(&web, "", None);
    kept.next();
    web.cookie = other;
    let mut last = Page::open(&web, "", None);
    last.next();
    assert_eq!(web.send("POST", "/api/v1/logout", "", "").status, 200);
    // A page that hears no beat opens its stream again.
    let beat = "event: beat\ndata: {}\n\n";
    assert_eq!(kept.piece().as_deref(), Some(beat));
    assert_eq!(last.piece(), None);
}

/// How much a server has read from files.
#[cfg(target_os = "linux")]
fn bytes_read(web: &Web) -> u64 {
    let io = fs::read_to_string(format!("/proc/{}/io", web.pid())).unwrap();
    let read = io.lines().find_map(|l| l.strip_prefix("rchar: ")).unwrap();
    read.parse().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn five_pages_read_as_much_as_one() {
    let rig = Rig::new();
    let store = store(&rig);
    let mut run = at_work(&rig, "r1");
    run.task = "x".repeat(50_000);
    save(&store, &run);
    let web = Web::known(&rig);
    let mut change = |pages: &mut [Page]| {
        let before = bytes_read(&web);
        for _ in 0..3 {
            run.seq += 1;
            save(&store, &run);
            for page in &mut *pages {
                while page.next().2["seq"] != run.seq {}
            }
        }
        bytes_read(&web) - before
    };
    let mut pages = vec![Page::open(&web, "?run=r1", None)];
    let one = change(&mut pages);
    pages.extend((0..4).map(|_| Page::open(&web, "?run=r1", None)));
    let five = change(&mut pages);
    assert!(one > 150_000 && five < one * 2, "{one} {five}");

    // Nor does anything go on once they are closed.
    drop(pages);
    std::thread::sleep(Duration::from_millis(2500));
    let before = bytes_read(&web);
    run.seq += 1;
    save(&store, &run);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(bytes_read(&web), before);
}

/// A card that answers once `go` is there, or fails as `fail` says.
#[cfg(target_os = "linux")]
const CARD: &str = r#"#!/bin/bash
echo "$*" >>"$HOME/asked"
for ((i = 0; i < 100; i++)); do [ ! -e "$HOME/go" ] || break; sleep 0.1; done
[ ! -e "$HOME/fail" ] || { cat "$HOME/fail"; exit 9; }
case $* in
*query-gpu=uuid,name*) echo 'GPU-secret, RTX 6000, 49152, 40960, 87, 550.1, 8000' ;;
*query-compute-apps*) echo 'GPU-secret, 1, 40960' ;;
esac
"#;

#[cfg(target_os = "linux")]
#[test]
fn the_gpus_of_this_computer_are_read_once_for_all_pages() {
    let rig = Rig::new();
    rig.program("bin/nvidia-smi", CARD);
    let questions = || {
        let asked = fs::read_to_string(rig.home.join("asked")).unwrap_or_default();
        asked.matches("query-gpu=uuid,name").count()
    };
    let older = |secs: i64| {
        let name = format!("{STATE}/cache/local-gpu.json");
        let mut kept: Value = serde_json::from_str(&rig.read(&name)).unwrap();
        for (field, by) in [("observed_at", secs), ("tried_at", secs * 1000)] {
            kept[field] = json!(kept[field].as_i64().unwrap() - by);
        }
        rig.put(&name, &kept.to_string());
    };
    // Also for a login that only reads.
    let web = Web::known(&rig);
    web.read("/overview");
    assert_eq!(questions(), 0);
    std::thread::scope(|s| {
        // More than may read files at once.
        let all: Vec<_> = (0..9).map(|_| s.spawn(|| web.read("/gpu"))).collect();
        eventually("a question", || questions() == 1);
        // A card that takes its time holds up nothing else.
        let began = Instant::now();
        web.read("/overview");
        web.read("/machines");
        assert!(began.elapsed().as_secs_f32() < 2.0);
        assert!(!all.iter().any(|one| one.is_finished()));
        rig.put("go", "");
        for one in all {
            let got = one.join().unwrap();
            assert_eq!(
                (&got["state"], &got["why"]),
                (&json!("works"), &Value::Null)
            );
            let usage = "in use, 40 GB used, 7.8 GB can be reserved, 87% busy";
            assert_eq!(
                got["cards"],
                json!([{"name": "RTX 6000", "usage": usage, "busy_percent": 87, "used_mb": 40960, "memory_mb": 49152}])
            );
            assert!(got["looked_at"].is_i64() && !got.to_string().contains("secret"));
        }
    });
    web.read("/gpu");
    assert_eq!(questions(), 1);

    // One that fails says why, and is left alone for longer.
    rig.put("fail", "cannot talk to the driver\n");
    older(61);
    let failed = |got: Value| {
        let why = json!("cannot talk to the driver");
        assert_eq!((&got["state"], &got["why"]), (&json!("fails"), &why));
        assert_eq!(got["cards"], json!([]));
    };
    failed(web.read("/gpu"));
    older(800);
    fs::remove_file(rig.home.join("fail")).unwrap();
    failed(web.read("/gpu"));
    assert_eq!(questions(), 2);
    older(101);
    assert_eq!(web.read("/gpu")["state"], "works");
    assert_eq!(questions(), 3);
}

#[test]
fn a_page_hears_that_the_owner_of_a_run_died() {
    let rig = Rig::new();
    let mut owner = std::process::Command::new("sleep");
    let mut owner = owner.arg("300").env("HOME", &rig.home).spawn().unwrap();
    let mut run = at_work(&rig, "r1");
    run.owner = oms_core::process::identify(owner.id() as i32);
    save(&store(&rig), &run);
    let web = Web::known(&rig);
    let mut page = first_page(&web, "");
    owner.kill().unwrap();
    owner.wait().unwrap();
    let (_, name, data) = page.next();
    assert_eq!(
        (name.as_str(), &data["status"]),
        ("run", &json!("orphaned"))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_server_nobody_asks_reads_nothing() {
    let rig = Rig::new();
    save(&store(&rig), &record(&rig, "r1", 5, RunStatus::Succeeded));
    let web = Web::known(&rig);
    web.read("/overview");
    let before = bytes_read(&web);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(bytes_read(&web), before);
}

#[cfg(target_os = "linux")]
#[test]
fn an_action_needs_a_server_and_a_login_that_were_given_for_it() {
    let mut rig = Rig::new();
    // A login through Tailscale, since only that outlives the server.
    in_tailnet(&mut rig);
    rig.env.clear();
    let start = |args: &[&str]| {
        let mut web = Web::with(&rig, &[&["--tailscale"], args].concat());
        web.door = Some(rig.home.join(STATE).join("web/serve.sock"));
        web
    };
    let read_only = |web: &Web| web.read("/overview")["read_only"].clone();
    save(&store(&rig), &record(&rig, "r1", 5, RunStatus::Succeeded));
    let undecided = files(&rig.home.join(STATE).join("runs"), &[]);
    let refused = |web: &Web, why: &str| {
        for verb in ["verdict", "cancel", "apply", "stop", "tell"] {
            let got = web.act(&format!("r1/{verb}"), &json!({"verdict": "accepted"}));
            assert_eq!(got.refused(), (403, "read_only".into(), why.into()));
        }
        assert!(!rig.home.join(ACTIONS).exists());
        assert_eq!(files(&rig.home.join(STATE).join("runs"), &[]), undecided);
    };
    let server = "this server only reads; start it with `oms web --control`";
    let login = "this login only reads; `oms web link --control` prints one that may act";
    let mut web = start(&[]);
    web.log_in();
    assert_eq!(read_only(&web), true);
    refused(&web, server);
    let code = fs::read(rig.home.join(STATE).join("web/code")).ok();
    let out = rig.cli(&["web", "link", "--control"]);
    let said = "oms: invalid_request: this server only reads; start it with `oms web --control`\n";
    assert_eq!((out.status.code(), text(&out).as_str()), (Some(1), said));
    // The code from before is worth what it was.
    assert_eq!(fs::read(rig.home.join(STATE).join("web/code")).ok(), code);
    assert!(!text(&rig.cli(&["web", "status"])).contains("Logins given for it"));
    let old = web.cookie.clone();
    // As a file from before a login could be given for it.
    let before = |all: &mut Value| {
        all[0].as_object_mut().unwrap().remove("control").unwrap();
    };
    drop(web);
    edit(&rig, "logins.json", before);

    let mut web = start(&["--control"]);
    let line =
        "Logins given for it may stop runs, judge results, apply patches and look at machines.\n";
    assert!(text(&rig.cli(&["web", "status"])).contains(line));
    web.cookie = old;
    assert_eq!(read_only(&web), true);
    refused(&web, login);
    // The code that is printed where the flag was typed carries the right.
    web.log_in();
    let first = web.cookie.clone();
    assert_eq!(read_only(&web), false);
    let plain = text(&rig.cli(&["web", "link"]));
    assert!(!plain.contains("This login may"), "{plain}");
    let reads = "It reads all that OMS shows, also what is said in your open Pi sessions.\n";
    assert!(plain.contains(reads), "{plain}");
    let link = |web: &mut Web, args: &[&str]| {
        let said = rig.json(args);
        assert_eq!(said["control"], args.contains(&"--control"));
        web.code = said["code"].as_str().unwrap().into();
        web.log_in();
        read_only(web)
    };
    assert_eq!(link(&mut web, &["web", "link"]), true);
    refused(&web, login);
    assert_eq!(link(&mut web, &["web", "link", "--control"]), false);
    let more = text(&rig.cli(&["web", "link", "--control"]));
    assert!(
        more.contains(
            "This login may also stop runs, judge results, apply patches and look at machines.\n"
        ),
        "{more}"
    );
    let writes = "It can also write to your Pi sessions, which is as good as a shell of yours.\n";
    assert!(more.contains(writes), "{more}");
    assert!(text(&rig.cli(&["web", "status"])).contains(writes));
    // What it was given for is worth nothing at a server that only reads.
    drop(web);
    web = start(&[]);
    web.cookie = first.clone();
    assert_eq!(read_only(&web), true);
    refused(&web, server);
    // And all it needs is one that lets it.
    drop(web);
    web = start(&["--control"]);
    web.cookie = first;
    let got = web.act("r1/verdict", &json!({"verdict": "accepted"}));
    assert_eq!(got.status, 200, "{}", got.body);
}

#[cfg(target_os = "linux")]
#[test]
fn a_terminal_needs_control_server_and_link_opt_in_and_ends_on_restart() {
    let mut rig = Rig::new();
    in_tailnet(&mut rig);
    rig.env.clear();
    let start = |args: &[&str]| {
        let mut web = Web::with(&rig, &[&["--tailscale"], args].concat());
        web.door = Some(rig.home.join(STATE).join("web/serve.sock"));
        web
    };
    let overview = |web: &Web| {
        let body = web.read("/overview");
        (body["read_only"].clone(), body["terminal"].clone())
    };
    save(&store(&rig), &record(&rig, "r1", 5, RunStatus::Succeeded));
    save(&store(&rig), &record(&rig, "r2", 5, RunStatus::Succeeded));

    // --terminal requires --control on both serve and link.
    assert_eq!(
        refused(&rig, &["--port", "0", "--terminal"]).status.code(),
        Some(2)
    );
    assert_eq!(
        rig.cli(&["web", "link", "--terminal"]).status.code(),
        Some(2)
    );

    // Default (read-only) server: record.terminal is false, overview.terminal is false.
    let mut web = start(&[]);
    let status = rig.json(&["web", "status"]);
    assert_eq!(status["server"]["control"], false);
    assert_eq!(status["server"]["terminal"], false);
    web.log_in();
    assert_eq!(overview(&web), (json!(true), json!(false)));
    let out = rig.cli(&["web", "link", "--control", "--terminal"]);
    assert_eq!(out.status.code(), Some(1));
    drop(web);

    // Control-only server: record.terminal is false, link --control --terminal is refused.
    let mut web = start(&["--control"]);
    let status = rig.json(&["web", "status"]);
    assert_eq!(status["server"]["control"], true);
    assert_eq!(status["server"]["terminal"], false);
    let warning = "Warning: this grants a real shell as your user for up to 8 hours, and ends when the server restarts.\n";
    assert!(!text(&rig.cli(&["web", "status"])).contains(warning));
    let code_before = fs::read(rig.home.join(STATE).join("web/code")).ok();
    let out = rig.cli(&["web", "link", "--control", "--terminal"]);
    let denied = "oms: invalid_request: this server does not allow a terminal; start it with `oms web --control --terminal`\n";
    assert_eq!((out.status.code(), text(&out).as_str()), (Some(1), denied));
    assert_eq!(
        fs::read(rig.home.join(STATE).join("web/code")).ok(),
        code_before
    );
    web.log_in();
    assert_eq!(overview(&web), (json!(false), json!(false)));
    let legacy_cookie = web.cookie.clone();
    drop(web);
    // Simulate an old persisted login without terminal fields.
    edit(&rig, "logins.json", |all| {
        let obj = all[0].as_object_mut().unwrap();
        obj.remove("terminal");
        obj.remove("terminal_until");
    });

    // Non-JSON serve output warns explicitly about granting a real shell.
    let mut child = rig
        .command()
        .args([
            "web",
            "--port",
            "0",
            "--tailscale",
            "--control",
            "--terminal",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut announced = String::new();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    while !announced.contains(warning) && out.read_line(&mut announced).unwrap() > 0 {}
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(announced.contains(warning), "{announced}");

    // Server with --control --terminal.
    let mut web = start(&["--control", "--terminal"]);
    let status = rig.json(&["web", "status"]);
    assert_eq!(status["server"]["control"], true);
    assert_eq!(status["server"]["terminal"], true);
    assert!(text(&rig.cli(&["web", "status"])).contains(warning));

    // Old persisted control login does not inherit terminal.
    web.cookie = legacy_cookie;
    assert_eq!(overview(&web), (json!(false), json!(false)));

    // Startup code carries both control and terminal, with <= 8h grant.
    web.log_in();
    assert_eq!(overview(&web), (json!(false), json!(true)));
    let kept: Value = serde_json::from_str(&rig.read(&format!("{STATE}/web/logins.json"))).unwrap();
    let latest = kept.as_array().unwrap().last().unwrap();
    assert_eq!(latest["terminal"], true);
    let left = latest["terminal_until"].as_i64().unwrap() - oms_core::now();
    assert!((8 * 3600 - 5..=8 * 3600).contains(&left), "{left}");

    // Plain link: read-only, no terminal, no warning.
    let plain_text = text(&rig.cli(&["web", "link"]));
    assert!(!plain_text.contains(warning), "{plain_text}");
    let plain = rig.json(&["web", "link"]);
    assert_eq!(
        (&plain["control"], &plain["terminal"]),
        (&json!(false), &json!(false))
    );
    web.code = plain["code"].as_str().unwrap().into();
    web.log_in();
    assert_eq!(overview(&web), (json!(true), json!(false)));

    // Control-only link: does not inherit terminal, no terminal warning, control still works.
    let ctrl_text = text(&rig.cli(&["web", "link", "--control"]));
    assert!(!ctrl_text.contains(warning), "{ctrl_text}");
    let ctrl = rig.json(&["web", "link", "--control"]);
    assert_eq!(
        (&ctrl["control"], &ctrl["terminal"]),
        (&json!(true), &json!(false))
    );
    web.code = ctrl["code"].as_str().unwrap().into();
    web.log_in();
    assert_eq!(overview(&web), (json!(false), json!(false)));
    assert_eq!(
        web.act("r1/verdict", &json!({"verdict": "accepted"}))
            .status,
        200
    );

    // Control + terminal link: explicit warning, grants terminal.
    let term_text = text(&rig.cli(&["web", "link", "--control", "--terminal"]));
    assert!(term_text.contains(warning), "{term_text}");
    let term = rig.json(&["web", "link", "--control", "--terminal"]);
    assert_eq!(
        (&term["control"], &term["terminal"]),
        (&json!(true), &json!(true))
    );
    web.code = term["code"].as_str().unwrap().into();
    web.log_in();
    assert_eq!(overview(&web), (json!(false), json!(true)));
    let term_cookie = web.cookie.clone();

    // Server restart strips terminal on loaded sessions, while READ/CONTROL stay intact.
    drop(web);
    let mut web = start(&["--control", "--terminal"]);
    web.cookie = term_cookie.clone();
    assert_eq!(overview(&web), (json!(false), json!(false)));
    assert_eq!(
        web.act("r2/verdict", &json!({"verdict": "rejected"}))
            .status,
        200
    );

    // Server restart without --terminal also keeps terminal false.
    drop(web);
    let mut web = start(&["--control"]);
    web.cookie = term_cookie;
    assert_eq!(overview(&web), (json!(false), json!(false)));
}

#[cfg(target_os = "linux")]
#[test]
fn only_the_owner_named_by_serve_can_use_a_control_login_for_a_terminal() {
    const OWNER: &str = "owner@example.test";
    let mut rig = Rig::new();
    let socket = in_tailnet(&mut rig);
    rig.program(
        "bin/tailscale",
        r#"#!/bin/sh
case "$*" in
"serve status"*) cat "$HOME/serve.json" ;;
status*) cat "$HOME/net.json" ;;
*) exit 1 ;;
esac
"#,
    );
    let me = json!({"ID": "nMe", "DNSName": "desk.t.example.", "Online": true, "UserID": 42});
    let net = json!({"BackendState": "Running", "Self": me, "Peer": {},
        "CurrentTailnet": {"MagicDNSSuffix": "t.example", "MagicDNSEnabled": true},
        "User": {"42": {"ID": 42, "LoginName": OWNER}}});
    rig.put("net.json", &net.to_string());
    let to = format!("unix:{}", socket.display());
    let serve = json!({"TCP": {"443": {"HTTPS": true}},
        "Web": {"desk.t.example:443": {"Handlers": {"/": {"Proxy": to}}}}});
    rig.put("serve.json", &serve.to_string());

    for required in ["--control", "--tailscale"] {
        let out = refused(&rig, &["--owner-terminal", required]);
        assert_eq!(out.status.code(), Some(2));
    }
    for other in ["--terminal", "--open"] {
        let mut args = vec!["--port", "0", "--tailscale", "--control"];
        args.extend(["--owner-terminal", other]);
        let out = refused(&rig, &args);
        let said = text(&out);
        assert_eq!(out.status.code(), Some(2), "{said}");
        assert!(said.contains("cannot be used with"), "{said}");
    }

    let start = |more: &[&str]| {
        let mut web = Web::with(&rig, &[&["--tailscale", "--control"], more].concat());
        web.door = Some(socket.clone());
        web
    };
    let named = |login: &str| format!("Tailscale-User-Login: {login}\r\n");
    let owner = named(OWNER);
    // Whether the page is offered a terminal, and what a request for one gets. No project of
    // this id exists, so no shell of this computer is ever opened.
    let may = |web: &Web, identity: &str, allowed: bool| {
        let got = web.send("GET", "/api/v1/overview", identity, "");
        assert_eq!(got.status, 200, "{identity}: {}", got.body);
        assert_eq!(got.json()["terminal"], allowed, "{identity}");
        assert!(!got.body.contains(OWNER), "{}", got.body);
        let open = json!({"action": "open", "program": "shell"});
        let screen = json!({"action": "view", "pane": "none"});
        let asked = [
            (open, "unknown project `p00000000`"),
            (screen, "terminal not open here"),
        ];
        for (body, missing) in asked {
            let path = "/api/v1/projects/p00000000/terminal";
            let headers = web.ours() + identity;
            let got = web.send("POST", path, &headers, &body.to_string());
            assert!(!got.body.contains(OWNER), "{}", got.body);
            if allowed {
                let why = got.refused().2;
                assert_eq!((got.status, why.as_str()), (404, missing), "{identity}");
            } else {
                assert_eq!(got.status, 403, "{identity}: {}", got.body);
            }
        }
    };

    // Without the policy neither who Tailscale names nor a control login is enough.
    let mut web = start(&[]);
    web.log_in();
    let control = web.cookie.clone();
    may(&web, &owner, false);
    rig.cli(&["web", "stop"]);
    drop(web);

    // A cached network reading never grants terminal access.
    let mut unknown = net.clone();
    unknown["Self"]["Tags"] = json!(["tag:server"]);
    rig.put("net.json", &unknown.to_string());
    let fail = refused(&rig, &["--tailscale", "--control", "--owner-terminal"]);
    assert_eq!(fail.status.code(), Some(1));
    assert!(text(&fail).contains("verified personal owner"));
    rig.put("net.json", &net.to_string());
    // The login from before gets it with the policy, also after another restart.
    for _ in 0..2 {
        let mut web = start(&["--owner-terminal"]);
        web.cookie = control.clone();
        may(&web, &owner, true);
        let other = named("other@example.test");
        let wrong = [
            String::new(),
            named(""),
            other.clone(),
            named(&format!("{OWNER}.evil")),
            named(&format!("{OWNER}, other@example.test")),
            owner.repeat(2),
            owner.clone() + &other,
            other + &owner,
        ];
        for identity in &wrong {
            may(&web, identity, false);
        }
        rig.cli(&["web", "stop"]);
    }

    let mut web = start(&["--owner-terminal"]);
    let status = rig.json(&["web", "status"]);
    assert_eq!(status["server"]["owner_terminal"], true);
    assert!(!status.to_string().contains(OWNER));
    assert!(
        !rig.cli(&["web", "link", "--control", "--terminal"])
            .status
            .success()
    );
    // A login that only reads, through Tailscale.
    let link = rig.json(&["web", "link"]);
    web.code = link["code"].as_str().unwrap().into();
    web.log_in();
    may(&web, &owner, false);
    // A control login at the port of this computer, where anyone can write that header.
    let link = rig.json(&["web", "link", "--control"]);
    web.code = link["code"].as_str().unwrap().into();
    web.door = None;
    web.cookie.clear();
    web.log_in();
    assert_eq!(web.read("/overview")["read_only"], false);
    may(&web, &owner, false);

    let status = text(&rig.cli(&["web", "status"]));
    assert!(!status.contains(OWNER), "{status}");
    let dir = socket.parent().unwrap();
    for file in ["server.json", "logins.json", "../cache/tailnet.json"] {
        assert!(!fs::read_to_string(dir.join(file)).unwrap().contains(OWNER));
    }
    let log = fs::read_to_string(dir.join("actions.jsonl")).unwrap_or_default();
    assert!(!log.contains(OWNER));
}

/// Where nobody tells whose a connection to this computer is, only Tailscale's door acts.
#[cfg(not(target_os = "linux"))]
#[test]
fn only_a_login_through_tailscale_acts_on_this_system() {
    let mut rig = Rig::new();
    let out = refused(&rig, &["--port", "0", "--control"]);
    let why = "--control needs --tailscale on this system: nothing here tells whose a \
               connection to 127.0.0.1 is";
    assert!(text(&out).contains(why), "{}", text(&out));
    let socket = in_tailnet(&mut rig);
    let mut web = Web::with(&rig, &["--control", "--tailscale"]);
    web.log_in();
    assert_eq!(web.read("/overview")["read_only"], true);
    let got = web.act("r1/cancel", &json!({}));
    let why = "on this system only a login through Tailscale may act";
    assert_eq!(got.refused(), (403, "read_only".into(), why.into()));
    let link = rig.json(&["web", "link", "--control"]);
    let body = json!({"code": link["code"]}).to_string();
    let json = "Content-Type: application/json\r\n";
    let got = through(&socket, &web, "POST", "/api/v1/login", json, &body);
    web.cookie = cookie(&got);
    let ours = format!("Origin: https://desk.t.example\r\n{ACTS}");
    let got = through(&socket, &web, "POST", "/api/v1/runs/r1/cancel", &ours, "{}");
    assert_eq!(got.refused().2, "unknown run `r1`");
}

#[cfg(target_os = "linux")]
#[test]
fn an_action_of_another_page_is_refused() {
    let mut rig = Rig::new();
    let socket = in_tailnet(&mut rig);
    let store = Store::open(&rig.home.join("s/oms")).unwrap();
    save(&store, &record(&rig, "r1", 5, RunStatus::Succeeded));
    let state = rig.home.join("s/oms");
    let mut web = Web::with(&rig, &["--control", "--tailscale"]);
    web.log_in();
    let known = || files(&state, &["web", "projects.json", "projects.lock"]);
    let before = known();
    let path = "/api/v1/runs/r1/verdict";
    let yes = json!({"verdict": "accepted"}).to_string();
    let check = |got: Got, status: u16, kind: &str, why: &str| {
        assert_eq!(got.refused(), (status, kind.into(), why.into()));
    };
    let send = |headers: &str, body: &str| web.send("POST", path, headers, body);
    let origin = format!("Origin: http://{}\r\n", web.host());
    let kind = "Content-Type: application/json\r\n";
    let forbid = |headers: &str, why: &str| check(send(headers, &yes), 403, "wrong_origin", why);
    // What does not say whose page it is, in the order in which it is looked at.
    let silent = "the request does not say which page sent it";
    let other = "the origin of the request is not this page";
    let site = "the site that sent the request is not this page";
    forbid(ACTS, silent);
    forbid("", silent);
    forbid(&format!("{origin}{kind}"), silent);
    forbid(&format!("{origin}{kind}X-OMS-Act: yes\r\n"), silent);
    forbid(&format!("{origin}{ACTS}X-OMS-Act: 1\r\n"), silent);
    for verb in ["cancel", "apply", "stop"] {
        let path = format!("/api/v1/runs/r1/{verb}");
        check(
            web.send("POST", &path, ACTS, "{}"),
            403,
            "wrong_origin",
            silent,
        );
    }
    // Another program's page on this computer, and one that is not told whose.
    forbid(&format!("Origin: http://127.0.0.1:1\r\n{ACTS}"), other);
    forbid(&format!("Origin: null\r\n{ACTS}"), other);
    forbid(&format!("{origin}{origin}{ACTS}"), other);
    forbid(
        &format!("{origin}{ACTS}Sec-Fetch-Site: same-site\r\n"),
        site,
    );
    forbid(
        &format!("{origin}{ACTS}Sec-Fetch-Site: cross-site\r\n"),
        site,
    );
    // Names of nobody here, which a page elsewhere could have let point here.
    let named = web.send("POST", path, &format!("Host: evil.example\r\n{ACTS}"), &yes);
    assert_eq!((named.status, named.kind().as_str()), (421, "wrong_host"));

    let ours = web.ours();
    let form =
        format!("{origin}X-OMS-Act: 1\r\nContent-Type: application/x-www-form-urlencoded\r\n");
    check(
        send(&form, "verdict=accepted"),
        415,
        "not_json",
        "send application/json",
    );
    let long = format!("{yes}{}", " ".repeat(64 * 1024 + 1 - yes.len()));
    let why = "the request is larger than 64 KiB";
    check(send(&ours, &long), 413, "too_large", why);
    let form = "expected {\"verdict\": \"accepted\" or \"rejected\"}";
    for body in [
        "",
        "{}",
        "[\"accepted\"]",
        "{\"verdict\":\"superseded\"}",
        "{\"verdict\":\"accepted\",\"note\":\"x\"}",
        "{\"verdict\":\"accepted\",\"verdict\":\"rejected\"}",
    ] {
        check(send(&ours, body), 400, "invalid_request", form);
    }
    let more = web.act("r1/cancel", &json!({"force": true}));
    check(more, 400, "invalid_request", "expected {}");
    for id in ["", "r0", "..", "%2e%2e", "r1%2f"] {
        let why = format!("unknown run `{id}`");
        check(
            web.act(&format!("{id}/cancel"), &json!({})),
            404,
            "not_found",
            &why,
        );
    }
    for method in ["GET", "HEAD", "PUT", "DELETE", "OPTIONS"] {
        let got = web.send(method, path, &ours, &yes);
        assert_eq!(got.status, 405, "{method}");
        assert!(got.head.contains("allow: post\r\n"), "{}", got.head);
    }
    // What nobody here knows is only read, so it is not sent either.
    for path in ["r1/explode", "r1", "r1/cancel/now"] {
        assert_eq!(web.act(path, &json!({})).status, 405, "{path}");
    }
    let half = web.request("POST", path, &ours, &yes).replace(&yes, "{");
    let began = Instant::now();
    check(
        exchange(web.connect(), &half),
        408,
        "timeout",
        "the request did not come in 5 s",
    );
    assert!(began.elapsed() >= Duration::from_secs(5));
    let local = std::mem::take(&mut web.cookie);
    let why = "log in with a code from `oms web link`";
    for verb in ["verdict", "cancel", "apply", "stop"] {
        let got = web.act(&format!("r1/{verb}"), &json!({"verdict": "accepted"}));
        check(got, 401, "login_required", why);
    }

    // The door of Tailscale has an origin of its own, and a login of its own.
    let link = rig.json(&["web", "link", "--control"]);
    let body = json!({"code": link["code"]}).to_string();
    let got = through(&socket, &web, "POST", "/api/v1/login", kind, &body);
    web.cookie = cookie(&got);
    let there = |web: &Web, origin: &str| {
        let headers = format!("Origin: {origin}\r\n{ACTS}");
        through(&socket, web, "POST", path, &headers, &yes)
    };
    // As pi-mobile, whose page has the same name and is sent our cookie.
    check(
        there(&web, "https://desk.t.example:8443"),
        403,
        "wrong_origin",
        other,
    );
    check(
        there(&web, &format!("http://{}", web.host())),
        403,
        "wrong_origin",
        other,
    );
    assert!(known() == before, "something was written");
    assert!(!state.join("web/actions.jsonl").exists());

    let got = there(&web, "https://desk.t.example");
    assert_eq!(got.json()["result"], "recorded", "{}", got.body);
    let log = fs::read_to_string(state.join("web/actions.jsonl")).unwrap();
    assert_eq!(log.matches("\"door\":\"tailnet\"").count(), 2, "{log}");
    // Each door is asked with its own cookie only.
    web.cookie = local;
    assert_eq!(there(&web, "https://desk.t.example").status, 401);
}

/// What the log of actions holds.
#[cfg(target_os = "linux")]
fn actions(rig: &Rig) -> Vec<Value> {
    let log = rig.read(ACTIONS);
    log.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn a_cancel_is_a_request_and_a_remote_run_is_not_cancelled() {
    let rig = Rig::new();
    listen_for(&rig, &["ssh"]);
    let mut client = rig.serve();
    let web = Web::acting(&rig);
    let store = store(&rig);
    let write = || json!({"action": "delegate", "mode": "write"});
    let edited = |n: usize| rig.read("edited").lines().count() == n;
    let cancel = |id: &str| {
        let got = web.act(&format!("{id}/cancel"), &json!({}));
        let mut body = got.json();
        body.as_object_mut().unwrap().remove("now");
        (got.status, body)
    };

    let run = client.run("FAKE=editgate", write());
    eventually("it works", || edited(1));
    assert_eq!(cancel(&run), (200, json!({"result": "requested"})));
    assert_eq!(client.wait(&run)["status"], "cancelled");
    assert_eq!(
        web.read(&format!("/runs/{run}"))["run"]["status"],
        "cancelled"
    );
    // It has ended, and nothing is written about it any more.
    let of = |id: &str| files(&store.dir(id), &[]);
    let before = of(&run);
    let ended = |status: &str| (200, json!({"result": "ended", "status": status}));
    assert_eq!(cancel(&run), ended("cancelled"));
    assert_eq!(of(&run), before);
    save(&store, &record(&rig, "r1", 5, RunStatus::Succeeded));
    assert_eq!(cancel("r1"), ended("succeeded"));
    assert!(!store.dir("r1").join("cancel").exists());

    // Its core is killed: what it left at work is stopped, and only a core settles the run.
    let run = client.run("FAKE=editgate", write());
    eventually("it works", || edited(2));
    let worker = store.load(&run).unwrap().child.unwrap().pid.to_string();
    client.child.kill().unwrap();
    client.child.wait().unwrap();
    assert!(alive(&worker));
    assert_eq!(cancel(&run), (200, json!({"result": "orphaned"})));
    eventually("its worker is gone", || !alive(&worker));
    assert_eq!(
        web.read(&format!("/runs/{run}"))["run"]["status"],
        "orphaned"
    );

    save(&store, &remote_job(&rig, "m1", 60));
    let before = of("m1");
    let got = web.act("m1/cancel", &json!({}));
    let why =
        "m1 runs on another computer; OMS stops it only when the user runs `oms attach m1 --stop`";
    assert_eq!(got.refused(), (409, "refused".into(), why.into()));
    assert_eq!((of("m1"), rig.read("asked").as_str()), (before, ""));
}

#[cfg(target_os = "linux")]
#[test]
fn a_verdict_is_given_once_and_replaces_none() {
    let rig = Rig::new();
    let store = store(&rig);
    let web = Web::acting(&rig);
    let judge =
        |id: &str, verdict: &str| web.act(&format!("{id}/verdict"), &json!({"verdict": verdict}));
    let told = |got: Got| {
        (
            got.status,
            got.json()["result"].clone(),
            got.json()["verdict"].clone(),
        )
    };
    let fine = |result: &str| (200, json!(result), json!("rejected"));
    let taken = || {
        (
            409,
            "refused".to_string(),
            "the run already has a decision".to_string(),
        )
    };
    save(&store, &record(&rig, "r1", 5, RunStatus::Succeeded));
    // Two clicks, and what a page shows that saw neither.
    let both = std::thread::scope(|s| {
        [0, 1]
            .map(|_| s.spawn(|| told(judge("r1", "rejected"))))
            .map(|t| t.join().unwrap())
    });
    assert!(
        both.contains(&fine("recorded")) && both.contains(&fine("already")),
        "{both:?}"
    );
    assert_eq!(judge("r1", "accepted").refused(), taken());
    let kept = |id: &str| store.load(id).unwrap().verdict;
    assert_eq!(kept("r1"), Some(Verdict::Rejected));

    // Decided by others since the page was drawn: replaced by a newer run, or applied.
    let mut run = record(&rig, "r2", 5, RunStatus::Succeeded);
    run.verdict = Some(Verdict::Superseded);
    save(&store, &run);
    assert_eq!(judge("r2", "rejected").refused(), taken());
    assert_eq!(kept("r2"), run.verdict);
    (run.id, run.verdict, run.applied_at) = ("r3".into(), None, Some(1));
    save(&store, &run);
    assert_eq!(judge("r3", "rejected").refused(), taken());
    // A part of its patch leaves it open.
    (run.id, run.applied_at, run.partially_applied) = ("r4".into(), None, true);
    save(&store, &run);
    assert_eq!(told(judge("r4", "rejected")), fine("recorded"));

    save(&store, &at_work(&rig, "r5"));
    let live = "the run has no result to judge yet";
    assert_eq!(
        judge("r5", "accepted").refused(),
        (409, "refused".into(), live.into())
    );
    let mut far = remote_job(&rig, "m1", 60);
    far.status = RunStatus::Succeeded;
    save(&store, &far);
    let elsewhere = "m1 ran on another computer: no agent's result";
    assert_eq!(
        judge("m1", "accepted").refused(),
        (409, "refused".into(), elsewhere.into())
    );
}

#[cfg(target_os = "linux")]
#[test]
fn every_action_is_in_the_log_and_none_is_done_without_it() {
    let rig = Rig::new();
    let store = store(&rig);
    for id in ["r1", "r2"] {
        save(&store, &record(&rig, id, 5, RunStatus::Succeeded));
    }
    let web = Web::acting(&rig);
    let yes = json!({"verdict": "accepted"});
    let log = rig.home.join(ACTIONS);
    // Nothing can be written there: nothing is done.
    fs::create_dir(&log).unwrap();
    let got = web.act("r1/verdict", &yes);
    let (status, _, why) = got.refused();
    let said = "the action log could not be written, so nothing was done: ";
    assert!(status == 500 && why.starts_with(said), "{why}");
    assert_eq!(store.load("r1").unwrap().verdict, None);
    fs::remove_dir(&log).unwrap();

    assert_eq!(web.act("r1/verdict", &yes).status, 200);
    assert_eq!(
        web.act("r1/verdict", &json!({"verdict": "rejected"}))
            .status,
        409
    );
    let lines = actions(&rig);
    let steps: Vec<_> = lines
        .iter()
        .map(|l| [&l["step"], &l["result"], &l["message"]])
        .collect();
    let (none, begun, ended) = (&Value::Null, &json!("begun"), &json!("ended"));
    assert_eq!(
        steps,
        [
            [begun, none, none],
            [ended, &json!("recorded"), none],
            [begun, none, none],
            [
                ended,
                &json!("failed"),
                &json!("the run already has a decision")
            ],
        ]
    );
    for line in &lines {
        assert_eq!(
            (&line["act"], &line["run"], &line["door"]),
            (&json!("verdict"), &json!("r1"), &json!("local"))
        );
        assert!(line["at"].as_i64().unwrap() > 1_700_000_000, "{line}");
        assert_eq!(line["login"], lines[0]["login"]);
    }
    let name = lines[0]["login"].as_str().unwrap();
    let token = web.cookie.strip_prefix("oms_web=").unwrap();
    assert!(name.len() == 8 && !token.contains(name), "{name}");
    let written = rig.read(ACTIONS);
    assert!(
        !written.contains(token) && !written.contains(&web.code),
        "{written}"
    );
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // A long one makes room, and its place is private too.
    fs::write(&log, "x".repeat(1024 * 1024)).unwrap();
    assert_eq!(web.act("r2/verdict", &yes).status, 200);
    assert_eq!(actions(&rig).len(), 2);
    let old = log.with_file_name("actions.old.jsonl");
    let old = fs::metadata(old).unwrap();
    assert_eq!(
        (old.len(), old.permissions().mode() & 0o777),
        (1024 * 1024, 0o600)
    );

    // The refused ones that began count as well: four until now.
    for _ in 0..26 {
        assert_eq!(web.act("r1/cancel", &json!({})).status, 200);
    }
    let got = web.act("r1/cancel", &json!({}));
    let why = "more than 30 actions within a minute; wait a little";
    assert_eq!(got.refused(), (429, "too_many".into(), why.into()));
    assert_eq!(actions(&rig).len(), 2 + 52);
    // It is a limit of actions and not of the page.
    assert_eq!(web.get("/api/v1/overview").status, 200);
}

/// A worker's patch as the page knows it, in a project that OMS has listed.
#[cfg(target_os = "linux")]
struct Offer {
    id: String,
    said: Value,
}

#[cfg(target_os = "linux")]
impl Offer {
    fn of(web: &Web, id: &str) -> Self {
        // Listed when the server started.
        web.read("/overview");
        let project = web.read(&format!("/runs/{id}"))["project_id"].take();
        assert!(project.is_string(), "{project}");
        let tree = web.read(&format!("/runs/{id}/patch"))["tree"].take();
        Self {
            id: id.into(),
            said: json!({"project": project, "tree": tree}),
        }
    }
    /// What is sent with it, with something more or other.
    fn with(&self, more: Value) -> Value {
        let mut said = self.said.clone();
        for (key, value) in more.as_object().unwrap() {
            said[key] = value.clone();
        }
        said
    }
    fn send(&self, web: &Web, more: Value) -> Got {
        web.act(&format!("{}/apply", self.id), &self.with(more))
    }
    /// Its status and result.
    fn result(&self, web: &Web, more: Value) -> (u16, String) {
        let got = self.send(web, more);
        let result = got.json()["result"].as_str().unwrap_or(&got.body).into();
        (got.status, result)
    }
}

/// A write run by the same login each time, so that equal tasks make equal patches.
#[cfg(target_os = "linux")]
fn patched(client: &mut Client, task: &str, more: Value) -> String {
    let mut how = json!({"action": "delegate", "mode": "write", "provider": "claude"});
    for (key, value) in more.as_object().unwrap() {
        how[key] = value.clone();
    }
    let run = client.finish(task, how);
    assert_eq!(run["status"], "succeeded", "{run}");
    assert!(run["patch"].is_string(), "{run}");
    run["id"].as_str().unwrap().into()
}

#[cfg(target_os = "linux")]
fn changes(client: &mut Client, cwd: &Path) -> Vec<Value> {
    let list = client.call("history.list", json!({"cwd": cwd})).unwrap();
    list["entries"].as_array().unwrap().clone()
}

/// The lock of the one repository that something was tried on.
#[cfg(target_os = "linux")]
fn locked(rig: &Rig) -> fs::File {
    let all = fs::read_dir(rig.home.join(STATE).join("history")).unwrap();
    let all = all.flatten().map(|e| e.path());
    let locks: Vec<_> = all
        .filter(|p| p.extension().is_some_and(|x| x == "lock"))
        .collect();
    assert_eq!(locks.len(), 1, "{locks:?}");
    let lock = fs::File::options().write(true).open(&locks[0]).unwrap();
    lock.lock().unwrap();
    lock
}

#[cfg(target_os = "linux")]
fn repo(rig: &Rig, name: &str) -> String {
    fs::read_to_string(rig.repo.join(name)).unwrap_or_default()
}

#[cfg(target_os = "linux")]
#[test]
fn a_patch_is_applied_once_as_it_was_shown() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=edit", json!({}));
    // The same once more, by another worker.
    let twin = patched(&mut client, "FAKE=edit", json!({}));
    let store = store(&rig);
    let checked = json!({"command": "make", "passed": false, "exit_code": 2, "tail": "no"});
    let mut run = store.load(&id).unwrap();
    run.verified = Some(serde_json::from_value(checked.clone()).unwrap());
    store.save(&run).unwrap();
    let web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    assert_eq!(web.read(&format!("/runs/{id}/patch"))["redacted"], false);
    assert_eq!(web.read("/inbox")["total"], 2);
    let git = || {
        (
            rig.git(&["log", "--oneline"]),
            rig.git(&["ls-files", "-s"]),
            rig.git(&["branch", "-a"]),
        )
    };
    let before = git();
    let untouched = |client: &mut Client| {
        assert_eq!(
            (repo(&rig, "a.txt").as_str(), git()),
            ("hello\n", before.clone())
        );
        assert_eq!(rig.git(&["status", "--porcelain"]), "");
        assert_eq!(changes(client, &rig.repo), Vec::<Value>::new());
        assert_eq!(store.load(&id).unwrap().applied_at, None);
    };

    let look = offer.send(&web, json!({"dry_run": true}));
    let said = look.json();
    assert_eq!(
        (look.status, &said["result"], &said["total"]),
        (200, &json!("fits"), &json!(2))
    );
    assert_eq!(said["directory"], rig.repo.display().to_string());
    assert_eq!(said["files"][0]["path"], "a.txt", "{said}");
    untouched(&mut client);
    assert!(!rig.home.join(ACTIONS).exists(), "it only looked");

    // What is sent is what was shown, and all of it is said.
    let sixty = |c: &str| c.repeat(40);
    let refused = |more: Value, kind: &str, why: &str| {
        let status = if kind == "refused" { 409 } else { 400 };
        assert_eq!(
            offer.send(&web, more).refused(),
            (status, kind.into(), why.into())
        );
    };
    let form = "expected {\"project\": ID, \"tree\": TREE, \"files\": 1 to 200 names, or none for \
                all, \"dry_run\": true or false}";
    for more in [
        json!({"files": []}),
        json!({"files": vec!["a.txt"; 201]}),
        json!({"tree": null}),
        json!({"tree": "HEAD"}),
        json!({"tree": sixty("g")}),
        json!({"directory": "/tmp"}),
    ] {
        refused(more, "invalid_request", form);
    }
    let other = "the patch changed, reopen its diff before selecting files";
    refused(json!({"tree": sixty("0")}), "refused", other);
    let unknown = "`b.txt` is not among the files of this change";
    refused(json!({"files": ["b.txt"]}), "refused", unknown);
    let mine = "this run belongs to another project, or to one that OMS has not listed yet, which \
                takes some seconds; reload the page then";
    for project in [json!("p00000000"), Value::Null] {
        refused(json!({"project": project}), "refused", mine);
    }
    untouched(&mut client);

    let done = offer.send(&web, json!({})).json();
    assert_eq!(done["result"], "applied");
    assert_eq!(
        (repo(&rig, "a.txt").as_str(), git()),
        ("changed\n", before.clone())
    );
    let run = store.load(&id).unwrap();
    assert!(run.applied_at.is_some() && run.verdict.is_none());
    assert_eq!(json!(run.verified), checked, "a failed check stays one");
    // Its twin is in place by the same.
    assert!(store.load(&twin).unwrap().applied_at.is_some());
    assert_eq!(web.read("/inbox")["total"], 0);
    let again = offer.send(&web, json!({})).json();
    assert_eq!(
        (&again["result"], &again["change"]),
        (&json!("already"), &Value::Null)
    );
    assert_eq!(changes(&mut client, &rig.repo).len(), 1);
    let of = format!(
        "/projects/{}/changes",
        offer.said["project"].as_str().unwrap()
    );
    assert_eq!(web.read(&of)["changes"][0]["id"], done["change"]);
    let change = web.read(&format!("{of}/{}/patch", done["change"].as_str().unwrap()));
    assert!(
        change["before"].is_string(),
        "can be undone there: {change}"
    );
    let log = actions(&rig);
    let applied = log.iter().find(|l| l["result"] == "applied").unwrap();
    assert_eq!(
        (&applied["tree"], &applied["files"]),
        (&offer.said["tree"], &Value::Null)
    );
    // While something works in the project only the patch that went in last can go out again.
    client.run("FAKE=hang", json!({}));
    let undo = |name: &Value| {
        let patch = web.read(&format!("{of}/{}/patch", name.as_str().unwrap()));
        let body = json!({"change": name, "tree": patch["tree"], "before": patch["before"], "dry_run": false});
        let path = format!(
            "/api/v1/projects/{}/undo",
            offer.said["project"].as_str().unwrap()
        );
        web.send("POST", &path, &web.ours(), &body.to_string())
    };
    assert_eq!(undo(&done["change"]).json()["result"], "undone");
    assert_eq!(
        (repo(&rig, "a.txt").as_str(), git()),
        ("hello\n", before.clone())
    );
    for run in [&id, &twin] {
        assert_eq!(store.load(run).unwrap().applied_at, None, "it waits again");
    }
    // Neither the undo that is the last now, nor the patch before it.
    for name in [&web.read(&of)["changes"][0]["id"], &done["change"]] {
        let (status, _, why) = undo(name).refused();
        assert_eq!(status, 409);
        assert!(why.contains("project is in use"), "{why}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_patch_that_is_not_there_to_apply_is_refused_in_the_words_of_the_core() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=edit", json!({}));
    let live = client.run("FAKE=hang", json!({"action": "delegate", "mode": "write"}));
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 5, RunStatus::Succeeded));
    let web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    let bare = |id: &str| web.act(&format!("{id}/apply"), &offer.said).refused();
    assert_eq!(
        bare("r1"),
        (404, "not_found".into(), "run r1 has no patch".into())
    );
    let kept = store.load(&id).unwrap();
    let as_if = |change: &dyn Fn(&mut RunRecord)| {
        let mut run = kept.clone();
        change(&mut run);
        store.save(&run).unwrap();
        let (status, kind, why) = bare(&id);
        assert_eq!((status, kind.as_str()), (409, "refused"));
        why
    };
    let replaced = as_if(&|run| run.verdict = Some(Verdict::Superseded));
    assert_eq!(
        replaced,
        "a newer run replaced this patch, open its diff instead"
    );
    // The page was open while the user decided elsewhere.
    for decided in [
        as_if(&|run| run.verdict = Some(Verdict::Rejected)),
        as_if(&|run| run.applied_at = Some(1)),
    ] {
        assert_eq!(decided, "the run already has a decision");
    }
    let check = as_if(&|run| run.of = Some("r1".into()));
    let why = "checked run r1: what it wrote is a by-product of the check, not a change to put in or take out";
    assert_eq!(check, format!("run {id} {why}"));
    let nowhere = as_if(&|run| run.root = None);
    assert_eq!(
        nowhere,
        "this patch has no recorded worktree; inspect its run before using it"
    );
    let forged = as_if(&|run| run.patch_identity.as_mut().unwrap().base = "0".repeat(40));
    assert_eq!(
        forged,
        "the worker patch no longer matches its recorded change"
    );
    let mut run = kept.clone();
    (run.status, run.finished_at, run.owner) =
        (RunStatus::Running, None, store.load(&live).unwrap().owner);
    store.save(&run).unwrap();
    let why = format!("run {id} has not ended; its patch can be applied once it has");
    assert_eq!(bare(&id), (409, "refused".into(), why));
    assert_eq!(repo(&rig, "a.txt"), "hello\n");
    assert_eq!(changes(&mut client, &rig.repo), Vec::<Value>::new());
}

#[cfg(target_os = "linux")]
#[test]
fn two_clicks_apply_a_patch_once_and_an_apply_goes_on_when_the_browser_leaves() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=edit", json!({}));
    let web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    assert_eq!(offer.result(&web, json!({"dry_run": true})).1, "fits");
    let lock = locked(&rig);
    // Longer than an action waits for another OMS.
    let late = offer.send(&web, json!({}));
    let why = "another OMS is changing files of this repository; nothing was changed";
    assert_eq!(late.refused(), (503, "busy".into(), why.into()));
    assert_eq!(repo(&rig, "a.txt"), "hello\n");
    let begun = actions(&rig).len();

    // The page that asked is closed before anything has happened.
    let path = format!("/api/v1/runs/{id}/apply");
    let mut gone = web.connect();
    let ask = web.request("POST", &path, &web.ours(), &offer.said.to_string());
    gone.write_all(ask.as_bytes()).unwrap();
    eventually("it began", || actions(&rig).len() == begun + 1);
    drop(gone);
    std::thread::sleep(Duration::from_millis(300));
    drop(lock);
    eventually("it ended", || actions(&rig).len() == begun + 2);
    assert_eq!(actions(&rig)[begun + 1]["result"], "applied");
    assert_eq!(repo(&rig, "a.txt"), "changed\n");
    assert!(store(&rig).load(&id).unwrap().applied_at.is_some());
    assert_eq!(changes(&mut client, &rig.repo).len(), 1);

    let twice = Rig::new();
    let mut client = twice.serve();
    let id = patched(&mut client, "FAKE=edit", json!({}));
    let web = Web::acting(&twice);
    let offer = Offer::of(&web, &id);
    let mut both = std::thread::scope(|s| {
        let click = || s.spawn(|| offer.result(&web, json!({})));
        [click(), click()].map(|t| t.join().unwrap())
    });
    both.sort();
    assert_eq!(
        both,
        [(200, "already".to_string()), (200, "applied".to_string())]
    );
    assert_eq!(changes(&mut client, &twice.repo).len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn an_edit_of_the_user_stays() {
    let rig = Rig::new();
    let lines = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nlast\n";
    fs::write(rig.repo.join("a.txt"), lines).unwrap();
    rig.git(&["commit", "-qam", "lines"]);
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=firstline", json!({}));
    let web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    // The same line is the user's by now: that is no patch to put in, and nothing is lost.
    let mine = lines.replace("one\n", "mine\n");
    fs::write(rig.repo.join("a.txt"), &mine).unwrap();
    fs::write(rig.repo.join("new.txt"), "untracked\n").unwrap();
    for more in [json!({"dry_run": true}), json!({})] {
        let got = offer.send(&web, more);
        let said = got.json();
        assert_eq!((got.status, &said["result"]), (409, &json!("conflict")));
        assert_eq!(
            (&said["conflicts"], &said["error"]),
            (&json!(["a.txt"]), &Value::Null)
        );
    }
    assert_eq!(
        (repo(&rig, "a.txt"), changes(&mut client, &rig.repo).len()),
        (mine, 0)
    );
    // An edit elsewhere in it, a commit since, and a file that Git does not know.
    fs::write(rig.repo.join("a.txt"), lines.replace("last", "edited")).unwrap();
    fs::write(rig.repo.join("b.txt"), "b\n").unwrap();
    rig.git(&["add", "b.txt"]);
    rig.git(&["commit", "-qm", "b", "--", "b.txt"]);
    assert_eq!(offer.result(&web, json!({})), (200, "applied".into()));
    let both = lines.replace("last", "edited").replace("one\n", "first\n");
    assert_eq!(repo(&rig, "a.txt"), both);
    assert_eq!(
        (repo(&rig, "new.txt"), repo(&rig, "b.txt")),
        ("untracked\n".into(), "b\n".into())
    );
    assert_eq!(rig.git(&["log", "-1", "--format=%s"]), "b\n");
}

#[cfg(target_os = "linux")]
#[test]
fn a_selection_leaves_the_rest_of_a_patch_to_decide() {
    let rig = Rig::new();
    let linked = rig.home.join("linked");
    rig.git(&[
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
    ]);
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=edit", json!({"cwd": linked}));
    let web = Web::acting(&rig);
    let store = store(&rig);
    let offer = Offer::of(&web, &id);
    let there = |name: &str| fs::read_to_string(linked.join(name)).unwrap_or_default();
    // Only the worktree that it was made in is changed.
    let some = json!({"files": ["made-by-claude"]});
    assert_eq!(offer.result(&web, some), (200, "applied".into()));
    assert_eq!(
        (there("made-by-claude"), there("a.txt")),
        ("by claude\n".into(), "hello\n".into())
    );
    let run = store.load(&id).unwrap();
    assert!(run.partially_applied && run.applied_at.is_none());
    assert_eq!(web.read("/inbox")["total"], 1);
    assert_eq!(actions(&rig)[1]["files"], 1);
    assert_eq!(offer.result(&web, json!({})), (200, "applied".into()));
    let run = store.load(&id).unwrap();
    assert!(!run.partially_applied && run.applied_at.is_some());
    assert_eq!(
        (there("a.txt"), repo(&rig, "a.txt")),
        ("changed\n".into(), "hello\n".into())
    );
    assert_eq!(web.read("/inbox")["total"], 0);
    assert_eq!(rig.git(&["status", "--porcelain"]), "");
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_that_moved_is_applied_with_its_old_name() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=moves", json!({}));
    let web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    // The page shows it as one file, and has only its new name to choose.
    let shown = web.read(&format!("/runs/{id}/patch"))["files"].take();
    let names: Vec<_> = shown
        .as_array()
        .unwrap()
        .iter()
        .map(|f| &f["path"])
        .collect();
    assert_eq!(names, ["b.txt", "c.txt"]);
    let look = offer.send(&web, json!({"files": ["b.txt"], "dry_run": true}));
    assert_eq!(look.json()["total"], 2, "{}", look.body);
    let one = json!({"files": ["b.txt"]});
    assert_eq!(offer.result(&web, one), (200, "applied".into()));
    let status = || rig.git(&["status", "--porcelain"]);
    assert_eq!(status(), " D a.txt\n?? b.txt\n");
    let other = json!({"files": ["c.txt"]});
    assert_eq!(offer.result(&web, other), (200, "applied".into()));
    assert_eq!(status(), " D a.txt\n?? b.txt\n?? c.txt\n");
    assert_eq!(web.read("/inbox")["total"], 0, "nothing is left to decide");
}

/// The text of a file as a patch that adds it has it.
fn added(name: &str, lines: &[String]) -> String {
    let n = lines.len();
    let head = format!("diff --git a/{name} b/{name}\nnew file mode 100644\n--- /dev/null\n");
    let text: String = lines.iter().map(|l| format!("+{l}\n")).collect();
    format!("{head}+++ b/{name}\n@@ -0,0 +1,{n} @@\n{text}")
}

#[test]
fn a_long_patch_is_read_to_its_end_and_no_page_shows_half_a_key() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let how = json!({"action": "delegate", "mode": "write", "provider": "claude"});
    let run = client.finish("FAKE=edit", how);
    let id = run["id"].as_str().unwrap();
    let change = rig.home.join(STATE).join("runs").join(id);
    let change = change.join("change.patch");
    let page = 512 * 1024;
    let line = "all is well here, and it goes on".to_string();
    let filler = |bytes: usize| vec![line.clone(); bytes / (line.len() + 2)];
    // A private key lies across the first border, the name of a password and the word itself
    // across the second, and one line is longer than a page.
    let secret = "PRIVATE KEY-----";
    let body = "MIIEowIBAAKCAQEA0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKL".to_string();
    let mut lines = filler(page - 700);
    lines.push(format!("-----BEGIN {secret}"));
    lines.extend(vec![body.clone(); 40]);
    lines.push(format!("-----END {secret}"));
    let first = added("first", &lines);
    let begins = first.find("-----BEGIN").unwrap();
    assert!(begins < page && first.len() > page + 1000);
    let mut lines = filler(page - 40);
    lines.push("password:".into());
    lines.push("Tr0ub4dor".into());
    lines.push("x".repeat(page + 5000));
    lines.push("the end".into());
    let whole = first + &added("second", &lines) + &added("third", &filler(3000));
    fs::write(&change, &whole).unwrap();

    let web = Web::known(&rig);
    let at = |offset: u64| web.read(&format!("/runs/{id}/patch?offset={offset}"));
    let mut seen = String::new();
    let (mut offset, mut pages) = (0, 0);
    loop {
        let got = at(offset);
        let text = got["text"].as_str().unwrap();
        assert!(
            text.ends_with('\n') && !text.contains(&body[..20]),
            "{offset}"
        );
        assert_eq!(
            (&got["redacted"], &got["tree"]),
            (&json!(true), &at(0)["tree"])
        );
        assert_eq!(got["files"].is_array(), offset == 0);
        seen += text;
        pages += 1;
        let Some(next) = got["next"].as_u64() else {
            assert_eq!(got["cut"], 0);
            break;
        };
        assert_eq!(next, seen.len() as u64);
        assert!(got["cut"].as_u64().unwrap() > 0);
        offset = next;
    }
    assert!(pages >= 3, "{pages}");
    assert!(seen.contains("+[redacted]") && seen.contains("+the end\n"));
    // All else is there, once and in its order.
    let kept = |text: &str| -> Vec<String> {
        let lines = text
            .lines()
            .filter(|l| l.contains("well") || l.starts_with("diff"));
        lines.map(Into::into).collect()
    };
    assert!(kept(&seen) == kept(&whole));
    for wrong in ["7", "99999999", "-1", "x"] {
        let got = web.get(&format!("/api/v1/runs/{id}/patch?offset={wrong}"));
        assert_eq!((got.status, got.kind()), (400, "invalid_request".into()));
    }

    // Of a still longer one it says how much was never there to be read.
    let huge = added("huge", &vec!["y".repeat(1022); 9 * 1024]);
    fs::write(&change, &huge).unwrap();
    let head = huge.find("+y").unwrap();
    let last = head + (8 * 1024 * 1024 - head) / 1024 * 1024 - 1024;
    let got = at(last as u64);
    assert_eq!(got["text"].as_str().unwrap().len(), 1024);
    let left = huge.len() - last - 1024;
    assert_eq!((&got["next"], &got["cut"]), (&Value::Null, &json!(left)));
}

#[cfg(target_os = "linux")]
#[test]
fn a_patch_of_very_many_files_is_applied_whole_or_two_hundred_at_a_time() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=many", json!({}));
    let web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    let shown = web.read(&format!("/runs/{id}/patch"));
    let names = shown["files"].as_array().unwrap().iter();
    let names: Vec<_> = names.map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!((names.len(), &shown["more_files"]), (2000, &json!(100)));
    let got = offer.send(&web, json!({"files": names[..201], "dry_run": true}));
    assert_eq!((got.status, got.kind()), (400, "invalid_request".into()));
    let got = offer.send(&web, json!({"files": names[..200]}));
    assert_eq!(
        (got.status, &got.json()["total"]),
        (200, &json!(200)),
        "{}",
        got.body
    );
    assert_eq!(fs::read_dir(rig.repo.join("many")).unwrap().count(), 200);
    // Without names it is all of them, also those that the page cannot name.
    let got = offer.send(&web, json!({"dry_run": true}));
    assert_eq!((got.status, &got.json()["total"]), (200, &json!(2100)));
}

/// A terminal would take all that follows such a character for its own.
#[test]
fn a_patch_hides_nothing_behind_control_characters() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let how = json!({"action": "delegate", "mode": "write", "provider": "claude"});
    let run = client.finish("FAKE=moves", how);
    let web = Web::known(&rig);
    let patch = web.read(&format!("/runs/{}/patch", run["id"].as_str().unwrap()));
    let text = patch["text"].as_str().unwrap();
    assert!(text.ends_with("+new<U+001B>]0;\n+unseen\n"), "{text}");
    assert_eq!(patch["redacted"], false, "no key is in it");

    // Its colors keep no key from being known.
    let run = rig
        .home
        .join(STATE)
        .join("runs")
        .join(run["id"].as_str().unwrap());
    let key = format!("ghp_{}", "a1B2".repeat(9));
    let change = fs::read_to_string(run.join("change.patch")).unwrap();
    let change = change.replace("+unseen", &format!("+\u{1b}[32m{key}\u{1b}[0m"));
    fs::write(run.join("change.patch"), change).unwrap();
    let name = run.file_name().unwrap().to_str().unwrap();
    let patch = web.read(&format!("/runs/{name}/patch"));
    let text = patch["text"].as_str().unwrap();
    assert!(text.ends_with("+new<U+001B>]0;\n+[redacted]\n"), "{text}");
    assert_eq!(patch["redacted"], true);
}

#[cfg(target_os = "linux")]
#[test]
fn a_patch_does_not_go_into_another_repository() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=edit", json!({}));
    let web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    let moved = rig.home.join("moved");
    let root = rig.repo.display();
    let why = format!(
        "what is at {root} now is not known to be the repository that this patch was made in; \
         nothing was changed"
    );
    // A clone has the same objects, so nothing else tells it from the repository.
    let clone = || {
        fs::rename(&rig.repo, &moved).unwrap();
        let (from, to) = (moved.to_str().unwrap(), rig.repo.to_str().unwrap());
        let git = std::process::Command::new("git")
            .args(["clone", "-q", from, to])
            .status();
        assert!(git.unwrap().success());
    };
    let stays_out = |client: &mut Client, web: &Web, offer: &Offer| {
        for more in [json!({"dry_run": true}), json!({})] {
            assert_eq!(
                offer.send(web, more).refused(),
                (409, "refused".into(), why.clone())
            );
        }
        assert_eq!(rig.git(&["status", "--porcelain"]), "");
        assert_eq!(repo(&rig, "a.txt"), "hello\n");
        assert_eq!(changes(client, &rig.repo), Vec::<Value>::new());
    };
    // Its Git directory is made after the run, to the second.
    std::thread::sleep(Duration::from_millis(1100));
    clone();
    stays_out(&mut client, &web, &offer);
    // The project is where the user says, and the clone still where the run was.
    let project = offer.said["project"].as_str().unwrap();
    rig.json(&["projects", "relink", project, moved.to_str().unwrap()]);
    stays_out(&mut client, &web, &offer);

    // Listed only after that: the clone is all that OMS ever saw there.
    fs::remove_dir_all(&rig.repo).unwrap();
    fs::rename(&moved, &rig.repo).unwrap();
    drop(web);
    let id = patched(&mut client, "FAKE=edit", json!({}));
    fs::remove_file(rig.home.join(STATE).join("projects.json")).unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    clone();
    let web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    stays_out(&mut client, &web, &offer);
}

#[cfg(target_os = "linux")]
#[test]
fn an_apply_that_was_cut_is_finished_by_the_next() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=edit", json!({}));
    let store = store(&rig);
    let web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    assert_eq!(offer.result(&web, json!({})), (200, "applied".into()));
    // As one leaves it that is killed between two files: its entry is made first, the run
    // is marked last.
    fs::write(rig.repo.join("a.txt"), "hello\n").unwrap();
    let mut run = store.load(&id).unwrap();
    run.applied_at = None;
    store.save(&run).unwrap();
    assert_eq!(offer.result(&web, json!({})), (200, "applied".into()));
    assert_eq!(
        (repo(&rig, "a.txt"), repo(&rig, "made-by-claude")),
        ("changed\n".into(), "by claude\n".into())
    );
    assert!(store.load(&id).unwrap().applied_at.is_some());
    assert_eq!(changes(&mut client, &rig.repo).len(), 2);
}

#[cfg(target_os = "linux")]
#[test]
fn a_stop_waits_for_an_action_and_lets_none_begin() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let id = patched(&mut client, "FAKE=edit", json!({}));
    let mut web = Web::acting(&rig);
    let offer = Offer::of(&web, &id);
    assert_eq!(offer.result(&web, json!({"dry_run": true})).1, "fits");
    let cancel = web.request(
        "POST",
        &format!("/api/v1/runs/{id}/cancel"),
        &web.ours(),
        "{}",
    );
    let mut kept = BufReader::new(web.connect());
    let mut ask = || {
        kept.get_mut().write_all(cancel.as_bytes()).unwrap();
        read(&mut kept, false)
    };
    assert_eq!(ask().status, 200);
    let done = actions(&rig).len();
    let lock = locked(&rig);
    let stop = std::thread::scope(|s| {
        let all: Vec<_> = (0..4)
            .map(|_| s.spawn(|| offer.result(&web, json!({}))))
            .collect();
        eventually("four are under way", || actions(&rig).len() == done + 4);
        let full = "4 actions are under way; wait for one to end";
        assert_eq!(ask().refused(), (503, "busy".into(), full.into()));
        let stop = s.spawn(|| rig.cli(&["web", "stop"]));
        eventually("nobody is let in", || {
            TcpStream::connect(web.host()).is_err()
        });
        assert_eq!(
            ask().refused(),
            (503, "busy".into(), "the server stops".into())
        );
        drop(lock);
        let mut all: Vec<_> = all.into_iter().map(|t| t.join().unwrap().1).collect();
        all.sort();
        assert_eq!(all, ["already", "already", "already", "applied"]);
        stop.join().unwrap()
    });
    assert!(stop.status.success(), "{}", text(&stop));
    assert_eq!(web.child.wait().unwrap().code(), Some(0));
    assert_eq!(repo(&rig, "a.txt"), "changed\n");
    assert_eq!(changes(&mut client, &rig.repo).len(), 1);
    assert_eq!(actions(&rig).len(), done + 8);
}

/// Posts a stop to a run and gives what it says, without the clock.
#[cfg(target_os = "linux")]
fn stopped(web: &Web, id: &str) -> (u16, Value) {
    let got = web.act(&format!("{id}/stop"), &json!({}));
    let mut body = got.json();
    body.as_object_mut().unwrap().remove("now");
    (got.status, body)
}

/// A job on the fake cluster `lab`, which is 101 there.
#[cfg(target_os = "linux")]
fn job(rig: &Rig) -> String {
    remote::cluster(rig);
    let submit = ["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"];
    remote::id(&rig.cli(&submit))
}

/// A command that runs on the fake machine `lab`, and who waits for it here.
#[cfg(target_os = "linux")]
fn command(rig: &Rig) -> (std::process::Child, String) {
    let mut waits = rig.command();
    waits.args(["on", "lab", "--", "echo $$ > ~/pid; sleep 600; true"]);
    let waits = waits.stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    eventually("it runs there", || !rig.read("far/pid").is_empty());
    let id = rig.json(&["machines"])["running"][0]["id"].take();
    (waits.unwrap(), id.as_str().unwrap().into())
}

#[cfg(target_os = "linux")]
#[test]
fn a_run_on_another_machine_is_stopped_by_its_own_way() {
    let rig = remote::rig();
    let (mut waits, id) = command(&rig);
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 5, RunStatus::Succeeded));
    let known = rig.read(".config/oms/config.toml");
    rig.config("");
    let web = Web::acting(&rig);
    let calls = || rig.read("ssh-calls").lines().count();
    let before = calls();
    let local = web.act("r1/stop", &json!({})).refused();
    let why = "r1 runs on this computer; cancel it instead";
    assert_eq!(local, (409, "refused".into(), why.into()));
    let unknown = web.act(&format!("{id}/stop"), &json!({})).refused();
    assert_eq!((unknown.0, unknown.1.as_str()), (409, "refused"));
    assert!(unknown.2.contains("lab"), "{unknown:?}");
    assert_eq!(calls(), before, "nobody was asked");

    // The user adds the machine while the server runs.
    rig.config(&known);
    rig.put(
        "far.fail",
        "ssh: connect to host lab.invalid port 22: No route to host\n",
    );
    let away = web.act(&format!("{id}/stop"), &json!({})).refused();
    assert_eq!(
        (away.0, away.1.as_str()),
        (502, "transport_error"),
        "{away:?}"
    );
    assert!(away.2.contains("No route to host"), "{away:?}");
    // Its time is in seconds, and that of the job is one of them.
    std::thread::sleep(Duration::from_millis(1100));
    let away = web.act(&format!("{id}/stop"), &json!({})).refused();
    assert!(away.2.contains("No route to host"), "{away:?}");
    // The inbox says so, and goes on saying it after somebody tried in vain to attach.
    let lost = || {
        let all = web.read("/inbox")["items"].take();
        let one = all.as_array().unwrap().iter();
        let one = one.filter(|i| i["kind"] == "connection_lost");
        one.map(|i| (i["run"].clone(), i["at"].clone())).next()
    };
    eventually("its connection is lost", || lost().is_some());
    let first = lost().unwrap();
    assert_eq!(first.0, json!(id));
    std::thread::sleep(Duration::from_millis(1100));
    let mut attach = rig.command();
    let attach = attach.args(["attach", &id]).stdout(Stdio::null());
    let mut attach = attach.stderr(Stdio::piped()).spawn().unwrap();
    let mut said = BufReader::new(attach.stderr.take().unwrap()).lines();
    assert!(said.any(|l| l.unwrap().contains("looking again")));
    attach.kill().unwrap();
    attach.wait().unwrap();
    // The page gets a new inbox within a second or two.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(lost(), Some(first));
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    let pid = rig.read("far/pid").trim().to_string();
    assert!(alive(&pid));
    assert_eq!(stopped(&web, &id), (200, json!({"result": "stopped"})));
    eventually("it is gone", || !alive(&pid));
    waits.wait().unwrap();
    let before = calls();
    assert_eq!(stopped(&web, &id), (200, json!({"result": "ended"})));
    assert_eq!(calls(), before);

    // Its answer is lost, or cannot be kept here: that is no failure to stop it.
    fs::remove_file(rig.home.join("far/pid")).unwrap();
    let (mut waits, id) = command(&rig);
    waits.kill().unwrap();
    waits.wait().unwrap();
    let pid = rig.read("far/pid").trim().to_string();
    rig.put("far.cut", "5");
    let unsure = |id: &str| web.act(&format!("{id}/stop"), &json!({})).refused();
    let why = "client_loop: send disconnect: Broken pipe";
    let why = format!("{why}; {id} may have been stopped all the same");
    assert_eq!(unsure(&id), (504, "interrupted".into(), why));
    assert_eq!(actions(&rig).pop().unwrap()["result"], "unknown");
    eventually("it is gone", || !alive(&pid));
    let run = rig.home.join(STATE).join("runs").join(&id);
    let writable = |mode| fs::set_permissions(&run, fs::Permissions::from_mode(mode)).unwrap();
    writable(0o500);
    let (status, kind, why) = unsure(&id);
    writable(0o700);
    assert_eq!((status, &*kind), (504, "interrupted"));
    let kept = format!("{id} has ended there, but that could not be kept: ");
    assert!(why.starts_with(&kept), "{why}");
    assert_eq!(stopped(&web, &id), (200, json!({"result": "stopped"})));
}

#[cfg(target_os = "linux")]
#[test]
fn a_cancel_that_slurm_took_is_known_also_when_nobody_waited_for_it() {
    let rig = remote::rig();
    let id = job(&rig);
    let web = Web::acting(&rig);
    let cancels = || {
        let calls = rig.read("far/slurm/calls");
        calls.lines().filter(|l| l.starts_with("scancel")).count()
    };
    let seen = |web: &Web| {
        let run = web.read(&format!("/runs/{id}"));
        let stopping = run["run"]["remote"]["slurm"]["stopping"].clone();
        (run["run"]["status"].clone(), stopping)
    };
    assert_eq!(web.read(&format!("/runs/{id}"))["phase"], "queued");
    rig.put(
        "far/slurm/fail.scancel",
        "scancel: error: Kill job error on job id 101\n",
    );
    let no = web.act(&format!("{id}/stop"), &json!({})).refused();
    let why = "scancel: error: Kill job error on job id 101";
    assert_eq!(no, (409, "refused".into(), why.into()));
    assert_eq!(seen(&web), (json!("running"), json!(false)));
    fs::remove_file(rig.home.join("far/slurm/fail.scancel")).unwrap();

    // Slurm does not answer. A minute is long, so this `timeout` does not wait for it.
    let hangs = rig.home.join("far/bin/timeout");
    let script = "#!/bin/sh\ncase $* in *scancel*) printf '\\036'; exit 124 ;; esac\nPATH=${PATH#*:} exec timeout \"$@\"\n";
    rig.put("far/bin/timeout", script);
    fs::set_permissions(&hangs, fs::Permissions::from_mode(0o755)).unwrap();
    let unsure = web.act(&format!("{id}/stop"), &json!({})).refused();
    let why = "Slurm did not answer within a minute";
    let why = format!("{why}; {id} may have been stopped all the same");
    assert_eq!(unsure, (504, "interrupted".into(), why));
    fs::remove_file(hangs).unwrap();

    // Slurm took it, and the connection broke before it could say so.
    rig.put("far/slurm/scancel.later", "");
    rig.put("far.cut", "5 1");
    let unsure = web.act(&format!("{id}/stop"), &json!({})).refused();
    let why = format!("{id} may have been stopped all the same");
    assert!(unsure.0 == 504 && unsure.2.ends_with(&why), "{unsure:?}");
    assert_eq!(cancels(), 2);

    // Slurm takes its time, and the page that asked is closed.
    let (begun, cancelled) = (actions(&rig).len(), cancels());
    let path = format!("/api/v1/runs/{id}/stop");
    let mut gone = web.connect();
    let ask = web.request("POST", &path, &web.ours(), "{}");
    gone.write_all(ask.as_bytes()).unwrap();
    eventually("it began", || actions(&rig).len() > begun);
    drop(gone);
    eventually("it ended", || actions(&rig).len() == begun + 2);
    assert_eq!(actions(&rig)[begun + 1]["result"], "requested");
    assert_eq!(cancels(), cancelled + 1);
    assert_eq!(seen(&web), (json!("running"), json!(true)));
    drop(web);
    let web = Web::acting(&rig);
    assert_eq!(seen(&web), (json!("running"), json!(true)));
    let state = "cancel requested; Slurm still shows PENDING";
    let asked = json!({"result": "requested", "state": state});
    assert_eq!(stopped(&web, &id), (200, asked));
    fs::remove_file(rig.home.join("far/slurm/scancel.later")).unwrap();
    assert_eq!(stopped(&web, &id), (200, json!({"result": "stopped"})));
    assert!(rig.read("far/slurm/101").starts_with("CANCELLED"));

    // One that has ended without anyone here knowing it is no failure.
    let submit = ["on", "lab", "--submit", "--", "--time=1:00:00", "other.sh"];
    let id = remote::id(&rig.cli(&submit));
    remote::set(&rig, "102", 1, "COMPLETED");
    let cancelled = cancels();
    assert_eq!(stopped(&web, &id), (200, json!({"result": "ended"})));
    assert_eq!(cancels(), cancelled);
}

#[test]
fn the_checkout_of_a_project_is_read_and_left_alone() {
    let rig = Rig::new();
    save(&store(&rig), &record(&rig, "r1", 5, RunStatus::Succeeded));
    rig.git(&["switch", "-qc", "topic"]);
    rig.put("repo/new.txt", "new\n");
    rig.put("repo/staged.txt", "one\ntwo\n");
    rig.git(&["add", "staged.txt"]);
    rig.git(&["clone", "-q", "--bare", ".", "../bare"]);
    rig.git(&["-C", "../bare", "worktree", "add", "-q", "../tree"]);
    let mut run = record(&rig, "r2", 5, RunStatus::Succeeded);
    run.cwd = rig.home.join("tree").display().to_string();
    save(&store(&rig), &run);
    let web = Web::known(&rig);
    let id = project(&web, &rig);
    // Its time is no longer that of the index, so a plain `git status` would write that.
    let kept = fs::File::options()
        .append(true)
        .open(rig.repo.join("a.txt"));
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(9);
    kept.unwrap().set_modified(old).unwrap();
    let before = files(&rig.repo, &[]);
    let path = format!("/projects/{id}/checkout");
    let seen = web.read(&path)["checkout"].take();
    for (name, is) in [
        ("branch", json!("topic")),
        ("ahead", Value::Null),
        ("changed", json!(1)),
        ("staged", json!(1)),
        ("untracked", json!(1)),
        ("added", json!(2)),
    ] {
        assert_eq!(seen[name], is, "{name}: {seen}");
    }
    assert!(files(&rig.repo, &[]) == before);
    // One without files of its own is a repository all the same.
    let bare = web.read("/runs/r2")["project_id"].take();
    let bare = web.read(&format!("/projects/{}/checkout", bare.as_str().unwrap()));
    assert_eq!(
        (&bare["bare"], &bare["checkout"]["name"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(web.read(&path)["bare"], false);
    // Another repository at its place is not it.
    fs::rename(&rig.repo, rig.home.join("away")).unwrap();
    assert_eq!(web.read(&path)["checkout"], Value::Null);
    fs::create_dir(&rig.repo).unwrap();
    rig.git(&["init", "-q"]);
    eventually("it is seen as another", || {
        web.read(&format!("/projects/{id}"))["project"]["replaced"] == true
    });
    assert_eq!(web.read(&path)["checkout"], Value::Null);
}

#[cfg(target_os = "linux")]
#[test]
fn browser_undo_checks_reviewed_trees_and_later_edits_before_reversing_a_checkpoint() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let original = repo(&rig, "a.txt");
    let since = client
        .call("workspace.changes", json!({"cwd":rig.repo}))
        .unwrap();
    rig.put("repo/a.txt", "after\n");
    client
        .call(
            "history.record",
            json!({"cwd":rig.repo,"since":since["tree"],"label":"change","session":"one","reply":"e3"}),
        )
        .unwrap();
    drop(client);
    save(&store(&rig), &record(&rig, "r1", 5, RunStatus::Succeeded));
    let web = Web::known(&rig);
    let id = project(&web, &rig);
    let changes = format!("/projects/{id}/changes");
    let c = &web.read(&changes)["changes"][0];
    assert_eq!(c["session"], "one");
    assert_eq!(c["reply"], "e3");
    assert_eq!(c["added"], 1);
    let name = c["id"].as_str().unwrap();
    let patch = web.read(&format!("{changes}/{name}/patch"));
    assert!(patch["before"].is_string(), "{patch}");
    let mut body =
        json!({"change":name,"tree":patch["tree"],"before":patch["before"],"dry_run":true});
    let undo = |web: &Web, body: &Value| {
        web.send(
            "POST",
            &format!("/api/v1/projects/{id}/undo"),
            &web.ours(),
            &body.to_string(),
        )
    };
    assert_eq!(undo(&web, &body).status, 403);
    drop(web);
    let web = Web::acting(&rig);
    let mut bad = body.clone();
    bad["cwd"] = json!(rig.home);
    assert_eq!(undo(&web, &bad).status, 400);
    bad = body.clone();
    bad["before"] = json!("0".repeat(40));
    assert_eq!(undo(&web, &bad).status, 409);
    let trial = undo(&web, &body);
    assert_eq!(trial.json()["result"], "fits", "{}", trial.body);
    assert_eq!(repo(&rig, "a.txt"), "after\n");
    body["dry_run"] = false.into();
    rig.put("repo/a.txt", "later\n");
    assert_eq!(undo(&web, &body).status, 409);
    assert_eq!(repo(&rig, "a.txt"), "later\n");
    rig.put("repo/a.txt", "after\n");
    assert_eq!(undo(&web, &body).json()["result"], "undone");
    assert_eq!(repo(&rig, "a.txt"), original);
    assert_eq!(undo(&web, &body).json()["result"], "already");
    assert_eq!(web.read(&changes)["total"], 2);
}

#[test]
fn the_changes_of_a_project_are_shown_and_nothing_is_written_for_it() {
    let rig = Rig::new();
    let mut client = rig.serve();
    let linked = rig.home.join("linked");
    rig.git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
    let mut turn = |label: &str, dir: &Path, change: &dyn Fn()| {
        let since = client
            .call("workspace.changes", json!({"cwd": dir}))
            .unwrap();
        change();
        let turn = json!({"cwd": dir, "since": since["tree"], "label": label});
        client.call("history.record", turn).unwrap()["entry"]["id"].take()
    };
    let key = format!("ghp_{}", "a1B2".repeat(9));
    let first = turn("first", &rig.repo, &|| {
        rig.put("repo/z.txt", &format!("{key}\n"));
        rig.put("repo/a.txt", "hello\nyou\n");
        rig.put("repo/pic", "\0\u{1}");
    });
    let second = turn("second", &rig.repo, &|| rig.put("repo/a.txt", "bye\n"));
    turn("there", &linked, &|| {
        fs::write(linked.join("l"), "l\n").unwrap()
    });
    let other = rig.home.join("other");
    rig.git(&["clone", "-q", ".", other.to_str().unwrap()]);
    turn("other", &other, &|| {
        fs::write(other.join("o"), "o\n").unwrap()
    });
    // Kept for a time that is over, and Git has cleaned up another.
    let keep = json!({"cwd": rig.repo, "id": first, "release": false});
    client.call("history.keep", keep).unwrap();
    let kept = rig.home.join(STATE).join("history");
    let lists = fs::read_dir(&kept).unwrap().flatten().map(|e| e.path());
    let list = lists.filter(|p| p.extension().is_some_and(|x| x == "json"));
    let list = list.map(|p| (serde_json::from_slice(&fs::read(&p).unwrap()).unwrap(), p));
    let (mut saved, at) = list
        .into_iter()
        .find(|(v, _): &(Value, _)| v["root"] == json!(rig.repo))
        .unwrap();
    saved["entries"][0]["kept_until"] = 1.into();
    let mut lost = saved["entries"][1].clone();
    lost["id"] = "c1".into();
    lost["at"] = 1.into();
    lost["before"] = "0123456789".repeat(4).into();
    saved["entries"].as_array_mut().unwrap().insert(0, lost);
    fs::write(&at, saved.to_string()).unwrap();
    drop(client);
    let kept_runs = store(&rig);
    save(&kept_runs, &record(&rig, "r1", 5, RunStatus::Succeeded));
    let mut theirs = record(&rig, "r2", 5, RunStatus::Succeeded);
    theirs.cwd = other.display().to_string();
    save(&kept_runs, &theirs);
    let mut plain = record(&rig, "r3", 5, RunStatus::Succeeded);
    plain.cwd = rig.home.join("plain").display().to_string();
    fs::create_dir(&plain.cwd).unwrap();
    save(&kept_runs, &plain);

    let web = Web::known(&rig);
    let id = project(&web, &rig);
    // A plain `git diff` would note in the index that this one is as it was.
    let same = fs::File::options()
        .append(true)
        .open(rig.repo.join("a.txt"));
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(9);
    same.unwrap().set_modified(old).unwrap();
    let all = || {
        (
            files(&rig.repo, &[]),
            files(&linked, &[]),
            files(&kept, &[]),
        )
    };
    let before = all();
    let got = web.read(&format!("/projects/{id}/changes"));
    let rows = got["changes"].as_array().unwrap();
    let mut labels: Vec<_> = rows
        .iter()
        .map(|r| (r["label"].as_str().unwrap(), r["gone"].clone()))
        .collect();
    labels.sort_by_key(|(label, gone)| (*label, gone == true));
    let (yes, no) = (json!(true), json!(false));
    assert_eq!(
        labels,
        [
            ("first", no.clone()),
            ("second", no.clone()),
            ("second", yes),
            ("there", no)
        ],
        "{got:#}"
    );
    assert_eq!((&got["total"], &rows[3]["gone"]), (&json!(4), &json!(true)));
    let row = |label: &str| rows.iter().find(|r| r["label"] == label).unwrap();
    assert_eq!(row("there")["directory"], json!(linked));
    let one = row("first");
    assert_eq!(
        (&one["kept_until"], &one["total"], &one["kind"]),
        (&Value::Null, &json!(3), &json!("turn"))
    );
    let path = |row: &Value| {
        format!(
            "/projects/{id}/changes/{}/patch",
            row["id"].as_str().unwrap()
        )
    };
    let shown = web.read(&path(one));
    assert!(
        shown.get("before").is_none(),
        "no browser undo for a binary or redacted diff"
    );
    assert!(one["added"].is_null());
    let names = shown["files"].as_array().unwrap().iter();
    let names: Vec<_> = names
        .map(|f| (f["path"].as_str().unwrap(), &f["added"]))
        .collect();
    assert_eq!(
        names,
        [
            ("a.txt", &json!(1)),
            ("pic", &Value::Null),
            ("z.txt", &json!(1))
        ]
    );
    let text = shown["text"].as_str().unwrap();
    assert!(
        text.contains(" hello\n+you\n") && text.contains("+[redacted]\n"),
        "{text}"
    );
    assert_eq!(
        (
            &shown["redacted"],
            &shown["next"],
            &shown["change"]["label"]
        ),
        (&json!(true), &Value::Null, &json!("first"))
    );
    let there = web.read(&path(row("there")));
    assert!(there["text"].as_str().unwrap().ends_with("+l\n"), "{there}");
    let gone = web.get(&format!("/api/v1{}", path(&rows[3])));
    let why = "Git has cleaned up the files of this change; it keeps them for about two weeks";
    assert_eq!(gone.refused(), (409, "refused".into(), why.into()));
    for name in ["x", "-", &format!("0-{}", second.as_str().unwrap())] {
        let got = web.get(&format!("/api/v1/projects/{id}/changes/{name}/patch"));
        assert_eq!(
            (got.status, got.kind()),
            (404, "not_found".into()),
            "{name}"
        );
    }
    assert!(all() == before);

    // Neither listed nor shown as this project's.
    let theirs = web.read("/runs/r2")["project_id"].take();
    let theirs = format!("/projects/{}/changes", theirs.as_str().unwrap());
    let listed = web.read(&theirs)["changes"].take();
    assert_eq!(
        (&listed[0]["label"], &listed[1]),
        (&json!("other"), &Value::Null)
    );
    assert_eq!(web.get(&format!("/api/v1{}", path(&listed[0]))).status, 404);

    // Outside Git there is nothing to list, and that is no failure.
    let plain = web.read("/runs/r3")["project_id"].take();
    let plain = web.read(&format!("/projects/{}/changes", plain.as_str().unwrap()));
    assert_eq!(
        (&plain["total"], &plain["changes"]),
        (&json!(0), &json!([]))
    );

    // Whether Git still has them nobody can tell while the directory is away.
    fs::rename(&rig.repo, rig.home.join("away")).unwrap();
    assert_eq!(
        web.read(&format!("/projects/{id}/changes"))["changes"][0]["gone"],
        Value::Null
    );
    let got = web.get(&format!("/api/v1{}", path(one)));
    assert_eq!(
        got.refused().2,
        "the directory of this project is not there now"
    );
}

#[test]
fn what_a_private_file_holds_is_not_shown_and_its_name_is() {
    let rig = Rig::new();
    let mut client = rig.serve();
    rig.put("repo/LINK", "one\n");
    let since = client.call("workspace.changes", json!({"cwd": rig.repo}));
    rig.put("repo/.env", "DB_PASS=tr0ub4dor\nSTRIPE_KEY=whsec_abc\n");
    rig.put("repo/sub/prod \t1.tfvars", "db_pw = \"tr0ub4dor\"\n");
    rig.put("repo/zed", "zed\n");
    fs::remove_file(rig.repo.join("LINK")).unwrap();
    std::os::unix::fs::symlink("a.txt", rig.repo.join("LINK")).unwrap();
    let turn = json!({"cwd": rig.repo, "since": since.unwrap()["tree"], "label": "turn"});
    client.call("history.record", turn).unwrap();
    let how = json!({"action": "delegate", "mode": "write", "provider": "claude"});
    let run = client.finish("FAKE=edit", how);
    let run = run["id"].as_str().unwrap();
    // A secret that got another name, or had one, is one all the same.
    let moved = "diff --git a/.env.local b/plain\nsimilarity index 50%\nrename from .env.local\n\
        rename to plain\nindex 1111111..2222222 100644\n--- a/.env.local\n+++ b/plain\n\
        @@ -1 +1 @@\n-A=tr0ub4dor\n+A=tr0ub4dor2\n";
    let binary = "diff --git a/id_rsa b/id_rsa\nnew file mode 100644\nindex 0000000..3333333\n\
        GIT binary patch\nliteral 9\nQcmZtr0ub4dor\n\nliteral 0\nHcmV?d00001\n\n";
    let env = added(".env", &["A=tr0ub4dor".into(), "diff --git a/x b/x".into()]);
    let patch = env + binary + moved + &added("zed", &["zed".into()]);
    let at = rig.home.join(STATE).join("runs").join(run);
    fs::write(at.join("change.patch"), patch).unwrap();

    let web = Web::known(&rig);
    let id = project(&web, &rig);
    let change = web.read(&format!("/projects/{id}/changes"))["changes"][0]["id"].take();
    let change = format!("/projects/{id}/changes/{}/patch", change.as_str().unwrap());
    let odd = "sub/prod \t1.tfvars";
    let (none, one, two) = (&Value::Null, &json!(1), &json!(2));
    for (path, files, hidden) in [
        (
            change,
            // One that changed its kind is taken away and made anew.
            vec![
                (".env", two),
                ("LINK", &json!(0)),
                ("LINK", one),
                (odd, one),
                ("zed", one),
            ],
            json!({"files": [".env", odd], "total": 2}),
        ),
        (
            format!("/runs/{run}/patch"),
            vec![
                (".env", two),
                ("id_rsa", none),
                ("plain", one),
                ("zed", one),
            ],
            json!({"files": [".env", "id_rsa", "plain"], "total": 3}),
        ),
    ] {
        let got = web.read(&path);
        let text = got["text"].as_str().unwrap();
        assert!(!got.to_string().contains("tr0ub4dor"), "{text}");
        assert!(
            !text.contains("whsec") && text.ends_with("+zed\n"),
            "{text}"
        );
        let named = got["files"].as_array().unwrap().iter();
        let named: Vec<_> = named
            .map(|f| (f["path"].as_str().unwrap(), &f["added"]))
            .collect();
        assert_eq!(named, files, "{path}");
        // The page pairs the two by their order.
        let blocks = text.lines().filter(|l| l.starts_with("diff --git "));
        assert_eq!(blocks.count(), files.len(), "{text}");
        assert_eq!(got["withheld"], hidden, "{path}");
    }
    // Pi, where the user reads and applies it, has it whole.
    let whole = client.call("agent.patch", json!({"id": run})).unwrap();
    assert!(whole["text"].as_str().unwrap().contains("tr0ub4dor"));
}

/// Asks for a look at a machine and gives what it says, without the clock.
#[cfg(target_os = "linux")]
fn looked(web: &Web, name: &str) -> Got {
    let path = format!("/api/v1/machines/{name}/look");
    web.send("POST", &path, &web.ours(), "{}")
}

#[cfg(target_os = "linux")]
#[test]
fn a_machine_is_looked_at_only_when_somebody_says_so() {
    let rig = remote::rig();
    let known = rig.read(".config/oms/config.toml");
    let more = "[machines.off]\nhost = \"off.invalid\"\nenabled = false\n\
                [machines.over]\nhost = \"over.invalid\"\nuntil = \"2020-01-01\"\n\
                [machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4\n";
    rig.config(&known.replace(
        "host = \"lab.invalid\"",
        "host = \"lab.invalid\"\nscheduler = \"slurm\"\ndata = \"/data\"\nrole = \"slurm-login\"",
    ));
    let mut web = Web::acting(&rig);
    // The machines are those of now, and not of when the server started.
    let now = rig.read(".config/oms/config.toml");
    rig.config(&format!("{now}\n{more}"));
    let calls = || rig.read("ssh-calls").lines().count();
    let store = store(&rig);
    save(&store, &remote_job(&rig, "m1", 60));
    let mut elsewhere = remote_job(&rig, "m2", 50);
    elsewhere.remote.as_mut().unwrap().machine = "off".into();
    save(&store, &elsewhere);

    let page = |web: &Web| web.read("/machines/lab");
    let first = page(&web);
    assert_eq!(
        (&first["state"], &first["facts"], &first["looked_at"]),
        (&json!("registered"), &json!([]), &Value::Null),
        "{first:#}"
    );
    assert_eq!(
        (&first["submit"]["max_gpus"], &first["data"]),
        (&json!(2), &json!("/data"))
    );
    let jobs = first["jobs"].as_array().unwrap();
    assert_eq!((jobs.len(), &jobs[0]["id"]), (1, &json!("m1")));
    assert_eq!(web.read("/machines")["machines"][1]["state"], "disabled");
    assert_eq!(web.read("/machines/over")["state"], "expired");
    assert_eq!(web.get("/api/v1/machines/nowhere").status, 404);
    assert_eq!(calls(), 0, "a page connects to nothing");

    // Neither a name that a page made up nor a machine where no work may go.
    for name in [
        "nowhere",
        "lab.invalid",
        "-oProxyCommand=x",
        "lab/x",
        "%6cab",
    ] {
        let got = looked(&web, name);
        assert_eq!(
            (got.status, got.kind()),
            (404, "not_found".into()),
            "{name}"
        );
    }
    assert!(!rig.home.join(ACTIONS).exists());
    for (name, why) in [
        (
            "off",
            "off: switched off in the configuration (enabled = false)",
        ),
        ("over", "over: its use ended on 2020-01-01"),
    ] {
        assert_eq!(
            looked(&web, name).refused(),
            (409, "refused".into(), why.into())
        );
    }
    let mine = web.cookie.clone();
    web.code = rig.json(&["web", "link"])["code"].as_str().unwrap().into();
    web.log_in();
    let automatic = |web: &Web| {
        web.send(
            "POST",
            "/api/v1/machines/lab/look",
            &web.ours(),
            r#"{"automatic":true}"#,
        )
    };
    let got = automatic(&web);
    assert_eq!((got.status, got.kind()), (403, "read_only".into()));
    web.cookie = mine;
    assert_eq!(calls(), 0);

    // It does not answer, which is no failure of the page, and is asked again at once.
    let why = "ssh: connect to host lab.invalid port 22: No route to host";
    rig.put("far.fail", &format!("{why}\n"));
    let got = automatic(&web);
    assert_eq!(
        (got.status, &got.json()["result"]),
        (200, &json!("no_answer"))
    );
    assert_eq!(automatic(&web).json()["result"], "recent");
    assert_eq!(calls(), 1);
    let away = page(&web);
    assert_eq!(away["state"], "unreachable", "{away:#}");
    assert!(away["failed"]["message"].as_str().unwrap().contains(why));
    fs::remove_file(rig.home.join("far.fail")).unwrap();
    rig.put("far.slow", "2");
    std::thread::scope(|s| {
        let asked = s.spawn(|| looked(&web, "lab"));
        eventually("it is asked", || calls() == 2);
        let second = looked(&web, "lab").refused();
        let busy = "OMS looks at a machine already; wait for that";
        assert_eq!(second, (503, "busy".into(), busy.into()));
        let got = asked.join().unwrap();
        assert_eq!((got.status, &got.json()["result"]), (200, &json!("looked")));
    });
    // Within a minute that is the answer.
    assert_eq!(looked(&web, "lab").json()["result"], "looked");
    assert_eq!(calls(), 2);
    let now = page(&web);
    assert_eq!(
        (&now["state"], &now["failed"]),
        (&json!("available"), &Value::Null)
    );
    let facts = now["facts"].as_array().unwrap();
    let fact = |begins: &str| {
        let all = facts.iter().map(|f| f.as_str().unwrap());
        all.filter(|f| f.starts_with(begins)).count()
    };
    assert_eq!((fact("CPU "), fact("memory "), fact("has ")), (1, 1, 1));
    assert!(now["looked_at"].is_i64(), "{now:#}");

    let log = actions(&rig);
    let lines: Vec<_> = log
        .iter()
        .map(|l| (l["machine"].as_str().unwrap(), l["result"].as_str()))
        .collect();
    let (begun, looked_at) = (("lab", None), ("lab", Some("looked")));
    assert_eq!(
        lines,
        [
            ("off", None),
            ("off", Some("failed")),
            ("over", None),
            ("over", Some("failed")),
            begun,
            ("lab", Some("no_answer")),
            begun,
            ("lab", Some("recent")),
            begun,
            begun,
            ("lab", Some("failed")),
            looked_at,
            begun,
            looked_at,
        ]
    );
    assert!(log.iter().all(|l| l["act"] == "look" && l["run"].is_null()));
    // A second browser's timer reuses the last attempt, even across logins.
    let before = calls();
    let auto = automatic(&web);
    assert_eq!(auto.json()["result"], "recent");
    assert_eq!(calls(), before);
}

#[cfg(target_os = "linux")]
#[test]
fn a_stop_does_not_wait_for_a_look_at_a_machine() {
    let rig = remote::rig();
    let mut web = Web::acting(&rig);
    rig.put("far.slow", "25");
    std::thread::scope(|s| {
        let asked = s.spawn(|| looked(&web, "lab").refused());
        eventually("it is asked", || !rig.read("ssh-calls").is_empty());
        let since = Instant::now();
        let stop = rig.cli(&["web", "stop"]);
        assert!(stop.status.success(), "{}", text(&stop));
        assert!(
            since.elapsed() < Duration::from_secs(10),
            "{:?}",
            since.elapsed()
        );
        let why = "the server stopped before lab answered";
        assert_eq!(asked.join().unwrap(), (504, "timeout".into(), why.into()));
    });
    assert_eq!(web.child.wait().unwrap().code(), Some(0));
    eventually("no ssh is left", || rig.quiet());
}

#[cfg(target_os = "linux")]
#[test]
fn a_stop_does_not_wait_for_another_machine() {
    let rig = remote::rig();
    let id = job(&rig);
    let mut web = Web::acting(&rig);
    rig.put("far.slow", "25");
    let calls = || rig.read("ssh-calls").lines().count();
    let before = calls();
    std::thread::scope(|s| {
        let asked = s.spawn(|| web.act(&format!("{id}/stop"), &json!({})).refused());
        eventually("it is asked", || calls() > before);
        let since = Instant::now();
        let stop = rig.cli(&["web", "stop"]);
        assert!(stop.status.success(), "{}", text(&stop));
        assert!(since.elapsed() < Duration::from_secs(10), "{since:?}");
        let why = format!(
            "the server stopped before lab answered; {id} may have been stopped all the same"
        );
        assert_eq!(asked.join().unwrap(), (504, "timeout".into(), why));
    });
    assert_eq!(web.child.wait().unwrap().code(), Some(0));
    eventually("no ssh is left", || rig.quiet());
    assert!(!rig.read("far/slurm/calls").contains("scancel"));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "waits the real 150 seconds for a machine whose files hang"]
fn a_machine_whose_files_hang_is_given_up() {
    let rig = remote::rig();
    let id = job(&rig);
    let (mut waits, other) = command(&rig);
    waits.kill().unwrap();
    waits.wait().unwrap();
    let kept = store(&rig).load(&other).unwrap();
    let place = serde_json::to_value(kept).unwrap()["remote"]["place"].take();
    let at = format!("far/.oms/{}/runs/{other}/exit", place.as_str().unwrap());
    let made = std::process::Command::new("mkfifo")
        .arg(rig.home.join(&at))
        .status();
    assert!(made.unwrap().success());
    let far = rig.home.join("far");
    let there = || leftovers(|home| home == far || home == rig.home).len();
    let web = Web::acting(&rig);
    // Its waiter there ends once it finds nobody that listens.
    std::thread::sleep(Duration::from_secs(40));
    let before = there();
    let mut io = BufReader::new(web.connect());
    io.get_ref()
        .set_read_timeout(Some(Duration::from_secs(200)))
        .unwrap();
    let ask = web.request(
        "POST",
        &format!("/api/v1/runs/{id}/stop"),
        &web.ours(),
        "{}",
    );
    io.get_mut().write_all(ask.as_bytes()).unwrap();
    let why = format!("lab did not answer within 150 s; {id} may have been stopped all the same");
    assert_eq!(read(&mut io, false).refused(), (504, "timeout".into(), why));
    eventually("no ssh is left", || there() == before);
    assert!(!rig.read("far/slurm/calls").contains("scancel"));
    // Its place is free again: four fit.
    fs::remove_file(rig.home.join(&at)).unwrap();
    assert_eq!(stopped(&web, &id).0, 200);
}

/// A value as any browser may write it in an address.
fn escaped(text: &str) -> String {
    text.bytes().map(|b| format!("%{b:02X}")).collect()
}

/// The files of a run, and what is said where one is not given out.
struct Results<'a> {
    web: &'a Web,
    id: String,
}

impl Results<'_> {
    fn list(&self) -> Value {
        self.web.read(&format!("/runs/{}/files", self.id))
    }
    fn row(&self, from: &str) -> Value {
        let all = self.list()["files"].take();
        let row = all.as_array().unwrap().iter().find(|r| r["from"] == from);
        row.unwrap_or_else(|| panic!("{from}: {all:#}")).clone()
    }
    fn path(&self, what: &str, from: &str) -> String {
        format!("/api/v1/runs/{}/{what}?from={}", self.id, escaped(from))
    }
    fn preview(&self, from: &str) -> Value {
        let got = self.web.get(&self.path("preview", from));
        assert_eq!(got.status, 200, "{}", got.body);
        got.json()
    }
    fn file(&self, from: &str, headers: &str) -> Got {
        self.web.send("GET", &self.path("file", from), headers, "")
    }
    /// Neither shown nor handed out, for one reason, which the list has as well.
    fn withheld(&self, from: &str, why: &str) {
        let refused = (409, "refused".to_string(), why.to_string());
        let preview = self.web.get(&self.path("preview", from));
        assert_eq!(preview.refused(), refused, "{from}");
        assert_eq!(self.file(from, "").refused(), refused, "{from}");
    }
}

#[test]
fn fetched_files_are_shown_and_handed_out_as_they_came() {
    let rig = remote::rig();
    remote::results(&rig, &["out"]);
    let store = store(&rig);
    save(&store, &record(&rig, "r1", 5, RunStatus::Succeeded));
    let secret = "abcdef0123456789abcdef";
    // Both cuts go through a key: 64 KiB from the beginning, and as much before the end.
    let line = "all is well here\n";
    let filler = |size: usize| line.repeat(size / line.len() + 1)[..size - 1].to_string() + "\n";
    let cut = 64 * 1024;
    let long = format!("{}token={secret}\n{line}", filler(cut - 12));
    let tail = format!("{}token={secret}\ndone\n", filler(cut - 45));
    let log = format!("begun\ntoken={secret}\n{tail}");
    assert!(log.len() > cut && log[log.len() - cut..].starts_with("6789abcdef\n"));
    rig.put("far/long", &long);
    rig.put("far/log", &log);
    let odd = "out/한 글&a=b%41.txt";
    rig.put("far/odd", "0123456789");
    let far = rig.cli(&[
        "on",
        "lab",
        "--",
        &format!(
            "mkdir -p out/deep; cp ~/odd '{odd}'; cp ~/long out/long.txt; : > out/empty; \
             echo '<script>x</script>' > out/deep/page.html; echo A=1 > out/.env; \
             printf 'a\\0b' > out/raw; truncate -s 2M out/big; echo 1 > out/mine; \
             echo 1 > out/linked; cat ~/log"
        ),
    ]);
    let calls = || rig.read("ssh-calls").lines().count();
    let before = calls();
    let web = Web::known(&rig);
    let id = remote::id(&far);
    let files = Results { web: &web, id };
    let all = files.list();
    let dir = rig.home.join(STATE).join("remote/files").join(&files.id);
    assert_eq!(
        (&all["directory"], &all["machine"], &all["collected"]),
        (&json!(dir), &json!("lab"), &json!("complete"))
    );
    assert_eq!(all["files"].as_array().unwrap().len(), 10, "{all:#}");
    let row = files.row(odd);
    assert_eq!(
        (&row["size"], &row["level"]),
        (&json!(10), &json!("checksum"))
    );
    assert_eq!(
        (&row["withheld"], &row["printed"]),
        (&Value::Null, &json!(false))
    );
    // OMS wrote down what the run printed at a place of its own there.
    let printed = all["files"].as_array().unwrap().iter();
    let printed: Vec<_> = printed.filter(|r| r["printed"] == true).collect();
    assert_eq!(printed.len(), 1, "{all:#}");
    let log = printed[0]["from"].as_str().unwrap().to_string();

    // As text: the beginning of a file, and the end of what was printed.
    let shown = files.preview(odd);
    assert_eq!(
        (&shown["text"], &shown["cut"]),
        (&json!("0123456789"), &json!(false))
    );
    for (from, begins, ends) in [
        ("out/long.txt", "all is", "here\nall i"),
        (&*log, "all is", "token=[redacted]\ndone\n"),
    ] {
        let shown = files.preview(from);
        let text = shown["text"].as_str().unwrap();
        assert_eq!(shown["cut"], true);
        assert!(
            text.starts_with(begins) && text.ends_with(ends),
            "{from}: {text}"
        );
        assert!(text.len() > cut - 100 && !text.contains("abcdef"), "{from}");
    }
    assert_eq!(files.preview("out/raw")["binary"], true);
    assert_eq!(files.preview("out/empty")["text"], "");

    // As bytes, never as a page of this origin.
    let page = files.file("out/deep/page.html", "");
    assert_eq!((page.status, &*page.body), (200, "<script>x</script>\n"));
    for header in [
        "content-type: application/octet-stream\r\n",
        "content-disposition: attachment; filename*=utf-8''page.html\r\n",
        "x-content-type-options: nosniff\r\n",
        "content-security-policy: default-src 'none'",
        "cache-control: no-store\r\n",
    ] {
        assert!(page.head.contains(header), "{header}: {}", page.head);
    }
    let named = "filename*=utf-8''%ed%95%9c%20%ea%b8%80%26a%3db%2541.txt\r\n";
    assert!(files.file(odd, "").head.contains(named));
    assert_eq!(files.file("out/long.txt", "").bytes, long.as_bytes());
    assert_eq!(files.file("out/empty", "").bytes, b"");
    let sum = rig.git(&["hash-object", rig.home.join("far/odd").to_str().unwrap()]);
    let sum = sum.trim();
    for (asked, status, bytes, says) in [
        (
            "Range: bytes=2-4\r\n",
            206,
            "234",
            "content-range: bytes 2-4/10\r\n",
        ),
        (
            "Range: bytes=7-\r\n",
            206,
            "789",
            "content-range: bytes 7-9/10\r\n",
        ),
        (
            "Range: bytes=-2\r\n",
            206,
            "89",
            "content-range: bytes 8-9/10\r\n",
        ),
        (
            "Range: bytes=-20\r\n",
            206,
            "0123456789",
            "content-range: bytes 0-9/10\r\n",
        ),
        (
            "Range: bytes=9-99\r\n",
            206,
            "9",
            "content-range: bytes 9-9/10\r\n",
        ),
        (
            "Range: bytes=0-1,4-5\r\n",
            200,
            "0123456789",
            "accept-ranges: bytes\r\n",
        ),
        ("Range: bytes=4-2\r\n", 200, "0123456789", ""),
        ("Range: bytes=+1-2\r\n", 200, "0123456789", ""),
        ("Range: lines=1-2\r\n", 200, "0123456789", ""),
        (
            &format!("Range: bytes=2-4\r\nIf-Range: \"{sum}\"\r\n"),
            206,
            "234",
            sum,
        ),
        (
            "Range: bytes=2-4\r\nIf-Range: \"0\"\r\n",
            200,
            "0123456789",
            sum,
        ),
    ] {
        let got = files.file(odd, asked);
        assert_eq!((got.status, &*got.body), (status, bytes), "{asked}");
        assert!(got.head.contains(says), "{asked}: {}", got.head);
        assert_eq!(got.head.contains("content-range"), status == 206);
    }
    for beyond in ["10-", "10-12", "-0"] {
        let got = files.file(odd, &format!("Range: bytes={beyond}\r\n"));
        assert_eq!((got.status, got.kind()), (416, "invalid_request".into()));
        assert!(
            got.head.contains("content-range: bytes */10\r\n"),
            "{}",
            got.head
        );
    }
    let head = web.send("HEAD", &files.path("file", odd), "Range: bytes=1-2\r\n", "");
    assert!(
        head.status == 200 && head.head.contains("content-length: 10\r\n"),
        "{}",
        head.head
    );

    // What is not given out, in the words of the list.
    let private = "its name is one that often holds keys, so OMS does not hand it out here";
    let large = format!(
        "it is only on lab, being large; `oms attach {} --get out/big` fetches it",
        files.id
    );
    let changed = "the file here is not the one that was fetched";
    let outside = rig.home.join("outside");
    fs::write(&outside, "1\n").unwrap();
    fs::write(dir.join("out/mine"), "2\n").unwrap();
    fs::remove_file(dir.join("out/linked")).unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("out/linked")).unwrap();
    for (from, why) in [
        ("out/.env", private),
        ("out/big", &large),
        ("out/mine", changed),
        ("out/linked", changed),
    ] {
        assert_eq!(files.row(from)["withheld"], why);
        files.withheld(from, why);
    }
    // Also where the directory above it is another one now, with the very file in it.
    fs::rename(dir.join("out/deep"), rig.home.join("deep")).unwrap();
    std::os::unix::fs::symlink(rig.home.join("deep"), dir.join("out/deep")).unwrap();
    files.withheld("out/deep/page.html", changed);
    for from in ["../x", "out/../out/mine", "/etc/passwd", "out"] {
        files.withheld(from, &format!("this run has no fetched file `{from}`"));
    }
    let printed = "this is what the run printed; it may hold keys, so it is only shown, with those \
                   that OMS recognizes left out";
    assert_eq!(
        files.file(&log, "").refused(),
        (409, "refused".into(), printed.into())
    );
    assert_eq!(calls(), before, "no machine is asked");
    // A run of this computer has none.
    let local = web.get("/api/v1/runs/r1/files").refused();
    assert_eq!(
        local,
        (409, "refused".into(), "no command `r1` was started".into())
    );
}

#[test]
fn a_picture_is_shown_as_what_its_bytes_are_and_nothing_else_is() {
    let rig = remote::rig();
    remote::results(&rig, &["out"]);
    let png = |side: u32| {
        let side = side.to_be_bytes();
        let head = [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", &side[..], &side];
        [&head.concat()[..], b"<script>x</script>"].concat()
    };
    fs::create_dir_all(rig.home.join("far/made")).unwrap();
    for (name, bytes) in [
        ("plot.txt", png(5)),
        ("huge.png", png(9000)),
        ("page.png", b"<script>x</script>".to_vec()),
        ("plot.svg", b"<svg onload='x'/>".to_vec()),
        (".env.png", png(5)),
        ("paper", b"%PDF-1.7 x".to_vec()),
    ] {
        fs::write(rig.home.join("far/made").join(name), bytes).unwrap();
    }
    let far = rig.cli(&[
        "on",
        "lab",
        "--",
        "mkdir out; cp ~/made/* ~/made/.env.png out; cat ~/made/plot.txt",
    ]);
    let web = Web::known(&rig);
    let files = Results {
        web: &web,
        id: remote::id(&far),
    };
    let picture = |from: &str| web.get(&files.path("picture", from));
    let shown = files.preview("out/plot.txt");
    assert_eq!(
        shown,
        json!({"now": shown["now"], "picture": {"width": 5, "height": 5}})
    );
    let got = picture("out/plot.txt");
    assert_eq!((got.status, &got.bytes), (200, &png(5)));
    for header in [
        "content-type: image/png\r\n",
        "content-disposition: inline;",
        "x-content-type-options: nosniff\r\n",
        "content-security-policy: default-src 'none'",
    ] {
        assert!(got.head.contains(header), "{header}: {}", got.head);
    }
    // One that was fetched again has another address: a browser would keep the one it has.
    let path = files.path("picture", "out/plot.txt");
    assert_eq!(web.get(&format!("{path}&at=17")).bytes, png(5));
    let file = files.path("file", "out/plot.txt");
    assert_eq!(web.get(&format!("{file}&at=17")).status, 400);
    // To download it is still only bytes.
    let file = files.file("out/plot.txt", "").head;
    assert!(
        file.contains("content-type: application/octet-stream\r\n"),
        "{file}"
    );

    let huge = files.preview("out/huge.png");
    assert_eq!(
        (&huge["binary"], &huge["too_large"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(files.preview("out/plot.svg")["text"], "<svg onload='x'/>");
    assert_eq!(files.preview("out/paper")["pdf"], true);
    let paper = picture("out/paper");
    assert!(paper.head.contains("content-type: application/pdf\r\n"));
    assert_eq!((paper.status, &*paper.body), (200, "%PDF-1.7 x"));
    let other = "this is no picture that the page shows, and no PDF";
    for from in ["out/huge.png", "out/page.png", "out/plot.svg"] {
        assert_eq!(
            picture(from).refused(),
            (409, "refused".into(), other.into())
        );
    }
    // What is not given out is no picture either, nor is what the run printed.
    let all = files.list();
    let all = all["files"].as_array().unwrap();
    let log = all.iter().find(|r| r["printed"] == true).unwrap();
    let log = log["from"].as_str().unwrap();
    assert_eq!(files.preview(log)["binary"], true);
    for from in [log, "out/.env.png", "../x"] {
        let got = picture(from).refused();
        assert!(got.0 == 409 && got.2 != other, "{from}: {got:?}");
    }
}

/// A log has the name that the user gave it, and is one all the same.
#[test]
fn the_log_of_a_job_is_only_shown() {
    let rig = remote::rig();
    remote::cluster(&rig);
    remote::results(&rig, &["out"]);
    let submit = ["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"];
    let id = remote::id(&rig.cli(&submit));
    let dir = rig.json(&["machines"])["running"][0]["directory"].take();
    let dir = PathBuf::from(dir.as_str().unwrap());
    fs::create_dir(dir.join("out")).unwrap();
    fs::write(dir.join("out/r.json"), "1").unwrap();
    fs::write(dir.join("slurm-101.out"), "token=abcdef0123456789abcdef\n").unwrap();
    let web = Web::known(&rig);
    let files = Results { web: &web, id };
    let none = files.list();
    assert_eq!(
        (&none["files"], &none["collected"]),
        (&json!([]), &json!("none"))
    );
    remote::set(&rig, "101", 1, "COMPLETED");
    let done = rig.cli(&["attach", &files.id, "--every", "1"]);
    assert!(done.status.success(), "{}", text(&done));
    let shown = [files.row("slurm-101.out"), files.row("out/r.json")];
    assert_eq!(shown.map(|r| r["printed"] == true), [true, false]);
    assert_eq!(files.preview("slurm-101.out")["text"], "token=[redacted]\n");
    assert_eq!(files.file("slurm-101.out", "").status, 409);
    assert_eq!(files.file("out/r.json", "").body, "1");
}

#[test]
fn a_large_download_holds_up_nobody_and_breaks_off_when_its_file_changes() {
    let rig = remote::rig();
    let far = rig.cli(&["on", "lab", "--", "mkdir -p out; seq 1 6700000 > out/big"]);
    let id = remote::id(&far);
    let got = rig.cli(&["attach", &id, "--get", "out/big"]);
    assert!(got.status.success(), "{}", text(&got));
    let web = Web::known(&rig);
    let files = Results { web: &web, id };
    let size = files.row("out/big")["size"].as_u64().unwrap();
    assert!(size > 50 << 20, "{size}");
    let ask = web.request("GET", &files.path("file", "out/big"), "", "");
    // Each has got its beginning, and takes no more.
    let begin = || {
        let mut io = web.connect();
        io.write_all(ask.as_bytes()).unwrap();
        let mut io = BufReader::new(io);
        let mut line = String::new();
        io.read_line(&mut line).unwrap();
        (line, io)
    };
    let mut all: Vec<_> = (0..4).map(|_| begin()).collect();
    assert!(
        all.iter().all(|(line, _)| line.contains(" 200 ")),
        "{all:?}"
    );
    let began = Instant::now();
    assert_eq!(
        web.read(&format!("/runs/{}", files.id))["run"]["id"],
        files.id
    );
    assert!(began.elapsed() < Duration::from_secs(2));
    let more = files.file("out/big", "").refused();
    assert_eq!(more, (503, "busy".into(), "4 downloads run already".into()));
    // One that is read to its end is whole.
    let (_, mut first) = all.pop().unwrap();
    let mut rest = Vec::new();
    first.get_ref().set_read_timeout(Some(WAIT)).unwrap();
    let head = |io: &mut BufReader<TcpStream>| {
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            io.read_line(&mut line).unwrap();
        }
    };
    head(&mut first);
    first.by_ref().take(size).read_to_end(&mut rest).unwrap();
    let here = rig
        .home
        .join(STATE)
        .join("remote/files")
        .join(&files.id)
        .join("out/big");
    assert!(rest == fs::read(&here).unwrap());
    drop(first);
    // Whoever leaves makes room.
    drop(all.pop());
    eventually("there is a place", || {
        files.file("out/big", "Range: bytes=0-0\r\n").status == 206
    });
    // The others are told by the end of the connection that they have not all of it.
    let (_, mut other) = all.pop().unwrap();
    head(&mut other);
    let mut open = fs::File::options().append(true).open(&here).unwrap();
    open.write_all(b"x").unwrap();
    let mut some = Vec::new();
    let _ = other.read_to_end(&mut some);
    assert!((some.len() as u64) < size, "{}", some.len());
}
