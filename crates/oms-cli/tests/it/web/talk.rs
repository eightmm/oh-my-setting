//! Conversations that are open in Pi: the real server, and stand-ins for the socket of a Pi.
use super::*;
use std::{
    os::unix::net::{UnixListener, UnixStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    },
};

const S1: &str = "0199aa00-0000-7000-8000-000000000001";
const S2: &str = "0199aa00-0000-7000-8000-000000000002";

/// One sample of each line and of each body, which the extension and the page are tested with
/// as well.
fn sample() -> Value {
    serde_json::from_str(include_str!("../../../../../tests/fixtures/pi-chat.json")).unwrap()
}

/// What a Pi says of itself, with these fields instead of the sample's.
fn greeting(rig: &Rig, pid: u32, more: Value) -> Value {
    let mut said = sample()["greeting"]["working"].take();
    said["pid"] = pid.into();
    said["cwd"] = rig.repo.display().to_string().into();
    with(said, more)
}

fn with(mut said: Value, more: Value) -> Value {
    for (name, value) in more.as_object().unwrap() {
        said[name] = value.clone();
    }
    said
}

/// The sample's page of a conversation as this Pi says it.
fn talked(said: &Value, more: Value) -> String {
    let said = with(sample()["answer"]["talk"].take(), said.clone());
    format!("{}\n", with(said, more))
}

/// The socket of a Pi, served by a thread for each connection.
struct Pi {
    path: PathBuf,
    over: Arc<AtomicBool>,
    /// How often somebody came.
    met: Arc<AtomicUsize>,
    said: Arc<Mutex<Value>>,
    heard: Arc<Mutex<Vec<Value>>>,
}

impl Pi {
    fn raw(
        rig: &Rig,
        pid: u32,
        serve: impl Fn(&mut UnixStream) -> std::io::Result<()> + Send + Sync + 'static,
    ) -> Self {
        let dir = rig.home.join(STATE).join("pi");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{pid}.sock"));
        let listener = UnixListener::bind(&path).unwrap();
        let pi = Self {
            path,
            over: Arc::default(),
            met: Arc::default(),
            said: Arc::default(),
            heard: Arc::default(),
        };
        let (over, met, serve) = (pi.over.clone(), pi.met.clone(), Arc::new(serve));
        std::thread::spawn(move || {
            for io in listener.incoming() {
                if over.load(SeqCst) {
                    return;
                }
                met.fetch_add(1, SeqCst);
                let (serve, mut io) = (serve.clone(), io.unwrap());
                // The other end may go at any moment.
                std::thread::spawn(move || drop(serve(&mut io)));
            }
        });
        pi
    }

    /// Greets, hears one request and answers it; without an answer it keeps the connection.
    fn open(
        rig: &Rig,
        said: Value,
        answer: impl Fn(&Value, &Value) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        let pid = said["pid"].as_u64().unwrap() as u32;
        let (now, heard) = (
            Arc::new(Mutex::new(said)),
            Arc::<Mutex<Vec<Value>>>::default(),
        );
        let (greets, hears) = (now.clone(), heard.clone());
        let mut pi = Self::raw(rig, pid, move |io| {
            let said = greets.lock().unwrap().clone();
            io.write_all(format!("{said}\n").as_bytes())?;
            let mut line = String::new();
            BufReader::new(&mut *io).read_line(&mut line)?;
            if line.is_empty() {
                return Ok(());
            }
            let asked: Value = serde_json::from_str(&line)?;
            hears.lock().unwrap().push(asked.clone());
            match answer(&said, &asked) {
                Some(text) => io.write_all(text.as_bytes()),
                None => io.read(&mut [0]).map(drop),
            }
        });
        (pi.said, pi.heard) = (now, heard);
        pi
    }

    /// One that has the sample's conversation to tell.
    fn talks(rig: &Rig, said: Value) -> Self {
        Self::open(rig, said, |said, _| Some(talked(said, json!({}))))
    }

    fn heard(&self) -> Vec<Value> {
        self.heard.lock().unwrap().clone()
    }
}

impl Drop for Pi {
    fn drop(&mut self) {
        self.over.store(true, SeqCst);
        let _ = UnixStream::connect(&self.path);
        let _ = fs::remove_file(&self.path);
    }
}

/// A tmux that has these sessions: name, directory, the account and the pane of each.
fn sessions(rig: &Rig, all: &[(&str, &Path, &str, &str)]) {
    let line = |(name, dir, account, pane): &(&str, &Path, &str, &str)| {
        format!(
            "$1 0 50 1:5:{account} {pane} [{pane}] {name}:{}\n",
            dir.display()
        )
    };
    rig.put("tmux.list", &all.iter().map(line).collect::<String>());
    let text =
        "#!/bin/sh\ncase \"$*\" in *list-sessions*) cat \"$HOME/tmux.list\";; *) exit 1;; esac\n";
    rig.program("bin/tmux", text);
}

fn told(web: &Web, path: &str) -> Value {
    let mut body = web.read(path);
    body.as_object_mut().unwrap().remove("now");
    body
}

#[test]
fn the_conversations_of_open_sessions_are_listed_and_shown() {
    let rig = Rig::new();
    // As on a computer where the state directory got another name: Pi goes through the link.
    fs::create_dir_all(rig.home.join(".local/state/oms-v2")).unwrap();
    std::os::unix::fs::symlink("oms-v2", rig.home.join(STATE)).unwrap();
    let elsewhere = rig.home.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    sessions(
        &rig,
        &[
            ("repo", &rig.repo, "", "%5"),
            ("other", &elsewhere, "", "%6"),
            // The CLI of an account is no Pi.
            ("repo@work", &rig.repo, "work", "%7"),
        ],
    );
    let web = Web::known(&rig);
    let of = |dir: &Path| {
        let all = web.read("/projects?all=1")["projects"].take();
        let mut all = all.as_array().unwrap().iter();
        all.find(|p| p["root"] == dir.display().to_string())
            .unwrap()["id"]
            .clone()
    };
    let other = json!({"terminal": "other", "project_id": of(&elsewhere)});
    let none = json!({"sessions": [], "silent": [], "others": [
        {"terminal": "repo", "project_id": of(&rig.repo)}, other,
    ]});
    assert_eq!(told(&web, "/sessions"), none, "no Pi has ever listened");

    let pi = Pi::talks(&rig, greeting(&rig, 4242, json!({})));
    let http = sample()["http"].take();
    let ours = json!({
        "project_id": of(&rig.repo),
        "directory": rig.repo.display().to_string(),
    });
    let row = with(http["session"]["session"].clone(), ours);
    let mut want = http["sessions"].clone();
    want["sessions"][0] = row.clone();
    want["silent"] = json!([]);
    want["others"] = json!([other]);
    assert_eq!(told(&web, "/sessions"), want);

    // The same body as the page is tested with, but for what is hidden or cut anew here.
    let mut want = http["session"].clone();
    want["session"] = row.clone();
    let args = &mut want["entries"][1]["calls"][0]["args"];
    *args = args
        .as_str()
        .unwrap()
        .replace("hunter2hunter2", "[redacted]")
        .into();
    (want["entries"][2]["text"], want["entries"][2]["cut"]) = (json!("no such"), json!(17));
    let path = format!("/sessions/{S1}");
    assert_eq!(told(&web, &path), want);
    web.read(&format!("{path}?after=e1&limit=500"));
    web.read(&format!("{path}?before=e1"));
    let asked = sample()["request"].take();
    let newest = json!({"v": 1, "op": "talk", "session": S1, "limit": 50});
    assert_eq!(
        pi.heard(),
        [newest, asked["talk"].clone(), asked["earlier"].clone()]
    );
    for wrong in ["after=e1&before=e2", "after=", "limit=x", "run=1"] {
        let got = web.get(&format!("/api/v1{path}?{wrong}"));
        assert_eq!(
            (got.status, got.kind().as_str()),
            (400, "invalid_request"),
            "{wrong}"
        );
    }
    assert_eq!(pi.heard().len(), 3);

    // A Pi that crashed, and what is no socket or none of a Pi.
    let dir = pi.path.parent().unwrap();
    drop(UnixListener::bind(dir.join("1.sock")).unwrap());
    fs::write(dir.join("2.sock"), "").unwrap();
    std::os::unix::fs::symlink(&pi.path, dir.join("3.sock")).unwrap();
    // One outside tmux in no project, and one that has the same conversation.
    let outside = with(
        sample()["greeting"]["outside"].take(),
        json!({"pid": 5, "session": S2, "cwd": "/nowhere"}),
    );
    let second = Pi::talks(&rig, outside);
    let third = Pi::talks(&rig, greeting(&rig, 6, json!({"pane": null, "boot": "0b"})));
    let all = web.read("/sessions");
    let mut rows = all["sessions"].as_array().unwrap().clone();
    rows.sort_by_key(|r| r["pid"].as_u64());
    let facts = |r: &Value| ["pid", "id", "project_id", "terminal", "twice"].map(|k| r[k].clone());
    let ours = of(&rig.repo);
    let row = |pid: u32, id: &str, ours: Value, terminal: Value, twice: bool| {
        [json!(pid), json!(id), ours, terminal, json!(twice)]
    };
    assert_eq!(
        rows.iter().map(facts).collect::<Vec<_>>(),
        [
            row(5, S2, Value::Null, Value::Null, false),
            row(6, S1, ours.clone(), Value::Null, true),
            row(4242, S1, ours, json!("repo"), true),
        ]
    );
    assert_eq!(all["silent"], json!([]));
    assert_eq!(web.read(&path)["session"]["twice"], true);

    // It is read by any login and by nobody without one.
    let closed = |id: &str| web.get(&format!("/api/v1/sessions/{id}")).refused();
    let gone = "this conversation is not open in any Pi now";
    drop((pi, third));
    for id in [S1, "x", "..", "a%2fb", &"a".repeat(129)] {
        assert_eq!(closed(id), (404, "not_open".into(), gone.into()), "{id}");
    }
    drop(second);
    let mut web = web;
    web.cookie.clear();
    for path in ["/api/v1/sessions".into(), format!("/api/v1/sessions/{S1}")] {
        assert_eq!(web.get(&path).status, 401, "{path}");
    }
}

/// One entry as Pi tells it.
fn entry(text: &str, cut: u64) -> Value {
    json!({"id": "e1", "at": 1, "kind": "tool", "text": text, "cut": cut, "images": 0})
}

#[test]
fn what_pi_says_is_shown_without_keys_and_with_all_its_lines() {
    let mut rig = Rig::new();
    let own = "correct horse battery";
    rig.env.push(("WORK_KEY".into(), own.into()));
    rig.config(
        "[accounts.work]\nprovider = \"claude\"\nkey_env = \"WORK_KEY\"\n\
         [accounts.away]\nprovider = \"claude\"\nkey_env = \"AWAY_KEY\"\n",
    );
    let key = format!("sk-ant-{}", "a1B2".repeat(8));
    let entries = json!([
        entry(&format!("a {key} b {own} c"), 0),
        // The cut went through a key, and what is left of it is not known as one.
        entry("the first line\nthe key is sk-ant-a1B2", 20),
        // A terminal would take all that follows into an unfinished title.
        entry("one\u{1b}]0;title\ntwo\nthree\u{202e}", 0),
        entry(&"\u{1b}".repeat(30_000), 0),
        {"id": key, "at": 1, "kind": "assistant", "text": "", "cut": 0, "images": 0,
            "error": format!("401 for {key}"), "more": key,
            "calls": [{"id": "c1", "name": "bash",
                "args": "command: curl -d {\"password\":\"hunter2hunter2\"} x\nAPI_KEY=abcd1234abcd1234"}]},
    ]);
    let said = greeting(
        &rig,
        7,
        json!({"name": format!("about {key}"), "why": key, "asks": {"kind": "select",
            "title": format!("{} sk-ant-a1B2", "x ".repeat(506))}}),
    );
    let live = json!({"text": format!("2B2\nnext {key} then\npassword: hunt"), "cut": 9});
    let tools = json!([{"id": "c2", "name": "bash", "args": format!("command: echo {key}")}]);
    let more = json!({"entries": entries, "live": live, "tools": tools, "extra": key});
    let _pi = Pi::open(&rig, said, move |said, _| Some(talked(said, more.clone())));

    let web = Web::known(&rig);
    let list = web.get("/api/v1/sessions").body;
    let got = web.get(&format!("/api/v1/sessions/{S1}"));
    assert_eq!(got.status, 200, "{}", got.body);
    for secret in [&key, own, "hunt", "abcd1234", "a1B2"] {
        assert!(!got.body.contains(secret), "{secret}: {}", got.body);
        assert!(!list.contains(secret), "{secret}: {list}");
    }
    let body = got.json();
    let text = |n: usize| body["entries"][n]["text"].as_str().unwrap();
    assert_eq!(text(0), "a [redacted] b [redacted] c");
    assert_eq!(text(1), "the first line\nthe key is");
    assert_eq!(body["entries"][1]["cut"], 32);
    assert_eq!(text(2), "one<U+001B>]0;title\ntwo\nthree\u{202e}");
    assert!(text(3).len() <= 64 * 1024, "{}", text(3).len());
    assert_eq!(
        body["entries"][3]["cut"].as_u64().unwrap() as usize,
        30_000 * 8 - text(3).len()
    );
    assert_eq!(
        body["live"],
        json!({"text": "next [redacted] then\npassword: ", "cut": 13})
    );
    assert_eq!(body["tools"][0]["args"], "command: echo [redacted]");
    // Only its owner can say which keys of no known form there are.
    drop(web);
    let mut start = rig.command();
    let start = start.args(["web", "--port", "0"]).stdout(Stdio::null());
    let mut again = start.stderr(Stdio::piped()).spawn().unwrap();
    let mut said = String::new();
    let mut err = BufReader::new(again.stderr.take().unwrap());
    err.read_line(&mut said).unwrap();
    again.kill().unwrap();
    again.wait().unwrap();
    let missing = "oms web: AWAY_KEY is not set here, so that key is left out of what is shown \
                   only if its form is known\n";
    assert_eq!(said, missing);
}

/// Writes the same again and again until the other end has enough, and counts it.
fn flood(io: &mut UnixStream, text: &[u8], count: &AtomicUsize) -> std::io::Result<()> {
    loop {
        count.fetch_add(io.write(text)?, SeqCst);
    }
}

#[test]
fn a_pi_that_says_nothing_or_nonsense_costs_a_moment_and_holds_up_nobody() {
    let rig = Rig::new();
    let web = Web::known(&rig);
    let line = |pid: u32| format!("{}\n", greeting(&rig, pid, json!({"session": S2})));
    let hold = |io: &mut UnixStream| io.read(&mut [0]).map(drop);
    let says = |pid: u32, bytes: Vec<u8>| {
        Pi::raw(&rig, pid, move |io| {
            io.write_all(&bytes)?;
            io.read(&mut [0]).map(drop)
        })
    };
    let much = Arc::new(AtomicUsize::new(0));
    let counted = much.clone();
    let slow = line(24);
    // As one that was stopped while many asked it: there is no room even to wait.
    let full = rig.home.join(STATE).join("pi/19.sock");
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    let stopped = UnixListener::bind(&full).unwrap();
    rustix::net::listen(&stopped, 0).unwrap();
    let _before = UnixStream::connect(&full).unwrap();
    let _more = [50, 51, 52, 53, 54, 55, 56, 57].map(|pid| Pi::raw(&rig, pid, hold));
    let _odd = [
        Pi::raw(&rig, 20, hold),
        says(21, b"\n".to_vec()),
        says(22, b"{\"v\":1}\n".to_vec()),
        Pi::raw(&rig, 23, move |io| flood(io, &[b'['; 4096], &counted)),
        Pi::raw(&rig, 24, move |io| {
            for byte in slow.bytes() {
                io.write_all(&[byte])?;
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(())
        }),
        says(
            25,
            line(25)
                .replace("a talk", "a \u{fffd}")
                .replace('\u{fffd}', "\\ud800")
                .into(),
        ),
        says(
            26,
            [
                b"{\"v\":1,\"name\":\"\xff\xfe\",".as_slice(),
                &line(26).as_bytes()[1..],
            ]
            .concat(),
        ),
        says(27, line(27).replace("\"v\":1", "\"v\":2").into()),
        says(28, (line(28) + "{\"v\":1}\n").into()),
        says(29, line(29).replace(S2, "../x").into()),
        says(30, line(30).replace("\"working\"", "\"dreaming\"").into()),
        Pi::raw(&rig, 31, |_| Ok(())),
        says(32, [b"[".repeat(60_000), b"\n".to_vec()].concat()),
    ];
    let _pi = Pi::talks(&rig, greeting(&rig, 4242, json!({})));
    let began = Instant::now();
    let all = web.read("/sessions");
    let took = began.elapsed();
    assert!(took < Duration::from_millis(1500), "{took:?}");
    assert_eq!(all["sessions"].as_array().unwrap().len(), 1, "{all}");
    let mut silent: Vec<_> = all["silent"].as_array().unwrap().iter().collect();
    silent.sort_by_key(|s| s["pid"].as_u64());
    // Elsewhere one without room refuses as one that is gone.
    let first = if cfg!(target_os = "linux") { 19 } else { 20 };
    let want: Vec<_> = (first..33)
        .chain(50..58)
        .map(|pid| json!({"pid": pid}))
        .collect();
    assert_eq!(silent, want.iter().collect::<Vec<_>>());
    assert!(much.load(SeqCst) < 1024 * 1024, "{much:?}");
    let shown = web.read(&format!("/sessions/{S1}"));
    assert_eq!(shown["entries"].as_array().unwrap().len(), 7);
    // It may be the one, and nobody can tell.
    let (status, kind, why) = web.get(&format!("/api/v1/sessions/{S2}")).refused();
    assert_eq!((status, kind.as_str()), (503, "silent"), "{why}");
    assert!(
        why.contains("does not answer") && why.contains("20"),
        "{why}"
    );
}

#[test]
fn an_answer_that_is_none_is_given_up_and_other_pages_do_not_wait() {
    let rig = Rig::new();
    let web = Web::known(&rig);
    let much = Arc::new(AtomicUsize::new(0));
    let asks = |answer: Option<String>| {
        let said = greeting(&rig, 40, json!({}));
        let _pi = Pi::open(&rig, said, move |_, _| answer.clone());
        let began = Instant::now();
        let got = web.get(&format!("/api/v1/sessions/{S1}")).refused();
        (got.0, got.1, got.2, began.elapsed())
    };
    let never = std::thread::scope(|s| {
        let never = s.spawn(|| asks(None));
        std::thread::sleep(Duration::from_millis(300));
        let began = Instant::now();
        for path in ["/overview", "/sessions", "/inbox"] {
            web.read(path);
        }
        assert!(began.elapsed() < Duration::from_secs(2), "others waited");
        never.join().unwrap()
    });
    let why = "Pi (PID 40) did not answer in 3 s";
    assert_eq!((never.0, &*never.1, &*never.2), (503, "silent", why));
    assert!((3..9).contains(&never.3.as_secs()), "{:?}", never.3);

    let odd = "Pi (PID 40) answered something that OMS does not understand";
    let entry = entry("x", 0);
    let many = |n: usize| json!({ "entries": vec![entry.clone(); n] });
    for (what, answer) in [
        ("no JSON", "nonsense\n".to_string()),
        ("a list", "[]\n".into()),
        (
            "another conversation",
            talked(&greeting(&rig, 40, json!({"session": S2})), json!({})),
        ),
        (
            "another process",
            talked(&greeting(&rig, 40, json!({"boot": "ff"})), json!({})),
        ),
        (
            "more than was asked for",
            talked(&greeting(&rig, 40, json!({})), many(51)),
        ),
        (
            "an unknown kind",
            talked(
                &greeting(&rig, 40, json!({})),
                json!({"entries": [{"kind": "x"}]}),
            ),
        ),
        ("a deep one", "[".repeat(1_000_000) + "\n"),
    ] {
        let got = asks(Some(answer));
        assert_eq!((got.0, &*got.1, &*got.2), (502, "failed", odd), "{what}");
    }
    // It breaks off, and it never ends.
    assert_eq!(asks(Some("{\"v\":1".into())).0, 503);
    let counted = much.clone();
    let _pi = Pi::raw(&rig, 41, {
        let said = format!("{}\n", greeting(&rig, 41, json!({"session": S2})));
        move |io| {
            io.write_all(said.as_bytes())?;
            BufReader::new(&mut *io).read_line(&mut String::new())?;
            flood(io, &[b' '; 64 * 1024], &counted)
        }
    });
    let got = web.get(&format!("/api/v1/sessions/{S2}")).refused();
    assert_eq!((got.0, got.1.as_str()), (503, "silent"));
    assert!((4..6).contains(&(much.load(SeqCst) >> 20)), "{much:?}");

    // Words of Pi for what it refuses.
    let answers = sample()["answer"].take();
    let refuses = |name: &str| {
        let answer = format!("{}\n", answers[name]);
        let got = asks(Some(answer));
        (got.0, got.1, got.2)
    };
    let gone = (
        404,
        "not_open".into(),
        "another conversation is open here".into(),
    );
    assert_eq!(refuses("elsewhere"), gone);
    let old = (
        502,
        "failed".into(),
        "Pi: this Pi does not know that".into(),
    );
    assert_eq!(refuses("unsupported"), old);
}

/// The next event of this kind.
fn until(page: &mut Page, name: &str) -> Value {
    let began = Instant::now();
    loop {
        // Every 15 seconds something comes in any case.
        assert!(began.elapsed() < WAIT, "no {name}");
        let (_, kind, data) = page.next();
        if kind == name {
            return data;
        }
    }
}

#[test]
fn a_page_that_follows_a_conversation_hears_of_it_and_no_other_does() {
    let rig = Rig::new();
    let store = store(&rig);
    let web = Web::known(&rig);
    let one = Pi::talks(&rig, greeting(&rig, 4242, json!({})));
    let two = Pi::talks(&rig, greeting(&rig, 4243, json!({"session": S2})));
    std::thread::sleep(Duration::from_millis(1500));
    let met = |pi: &Pi| pi.met.load(SeqCst);
    assert_eq!((met(&one), met(&two)), (0, 0), "nobody has a page");
    let mut plain = first_page(&web, "");
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!((met(&one), met(&two)), (0, 0), "nobody follows one");

    let mut first = Page::open(&web, &format!("?session={S1}"), None);
    let mut second = Page::open(&web, &format!("?session={S2}"), None);
    // It may have changed since the page was made.
    assert_eq!(until(&mut first, "talk"), json!({"id": S1}));
    assert_eq!(until(&mut second, "talk"), json!({"id": S2}));
    let grow = |pi: &Pi, field: &str, to: Value| pi.said.lock().unwrap()[field] = to;
    for (field, to) in [
        ("rev", json!(8)),
        ("boot", json!("beef")),
        ("rev", json!(9)),
    ] {
        std::thread::sleep(Duration::from_millis(1300));
        let began = Instant::now();
        grow(&one, field, to);
        let (_, name, data) = first.next();
        assert_eq!((name.as_str(), data), ("talk", json!({"id": S1})));
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
    }
    // Every page is told that a Pi went, and who follows it that it does not answer.
    let was = met(&one);
    drop(one);
    let mut names = [first.next().1, first.next().1];
    names.sort();
    assert_eq!(names, ["sessions", "talk"]);
    // Whatever was only for one of them, the others did not get.
    save(&store, &record(&rig, "r1", 5, RunStatus::Succeeded));
    for page in [&mut plain, &mut second] {
        assert_eq!(page.next().1, "sessions");
        assert_eq!(page.next().1, "run");
    }
    // It is open again.
    let one = Pi::talks(&rig, greeting(&rig, 4242, json!({})));
    assert_eq!(until(&mut first, "talk"), json!({"id": S1}));
    assert!(was > 3, "{was}");

    drop((first, second, plain));
    std::thread::sleep(Duration::from_millis(2500));
    let before = (met(&one), met(&two));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!((met(&one), met(&two)), before, "nobody is there any more");
}

#[test]
fn a_pi_that_does_not_answer_holds_up_no_other_news() {
    let rig = Rig::new();
    let store = store(&rig);
    let hold = |io: &mut UnixStream| io.read(&mut [0]).map(drop);
    let _silent = [1, 2, 3].map(|pid| Pi::raw(&rig, pid, hold));
    let pi = Pi::talks(&rig, greeting(&rig, 4242, json!({})));
    let web = Web::known(&rig);
    let mut page = Page::open(&web, &format!("?session={S1}"), None);
    until(&mut page, "talk");
    let mut run = at_work(&rig, "r1");
    save(&store, &run);
    until(&mut page, "run");
    for n in 1..6 {
        run.seq += 1;
        let began = Instant::now();
        save(&store, &run);
        pi.said.lock().unwrap()["rev"] = json!(100 + n);
        let mut names = [page.next().1, page.next().1];
        names.sort();
        assert_eq!(names, ["run", "talk"]);
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
    }

    // Runs and conversations share the places.
    for n in 0..7 {
        save(&store, &at_work(&rig, &format!("q{n}")));
    }
    let _seven: Vec<_> = (0..7)
        .map(|n| Page::open(&web, &format!("?run=q{n}"), None))
        .collect();
    let got = web.get(&format!("/api/v1/stream?session={S2}")).refused();
    let full = "8 runs and conversations are followed already";
    assert_eq!(got, (503, "busy".into(), full.into()));
    assert_eq!(web.get("/api/v1/stream?run=r1").status, 503);
    let _same = Page::open(&web, &format!("?session={S1}"), None);
    for wrong in [
        format!("run=r1&session={S1}"),
        "session=".into(),
        "session=a%20b".into(),
    ] {
        assert_eq!(
            web.get(&format!("/api/v1/stream?{wrong}")).status,
            400,
            "{wrong}"
        );
    }
}
