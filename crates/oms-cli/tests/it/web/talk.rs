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
pub(super) fn greeting(rig: &Rig, pid: u32, more: Value) -> Value {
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
pub(super) struct Pi {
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
            // The real one does nothing for an asker that has left.
            io.set_nonblocking(true)?;
            if io.read(&mut [0]).is_ok() {
                return Ok(());
            }
            io.set_nonblocking(false)?;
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
    pub(super) fn talks(rig: &Rig, said: Value) -> Self {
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
    fs::create_dir_all(rig.home.join(".local/state/elsewhere")).unwrap();
    std::os::unix::fs::symlink("elsewhere", rig.home.join(STATE)).unwrap();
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
    // The list has the last thing that was said, asked for once while nothing changes.
    let last = json!({"kind": "assistant", "text": "I run them.", "at": 1798509001});
    want["sessions"][0] = with(
        row.clone(),
        json!({"last": last, "doing": {"name": "read", "args": "path: README.md"}}),
    );
    want["silent"] = json!([]);
    want["others"] = json!([other]);
    assert_eq!(told(&web, "/sessions"), want);
    assert_eq!(told(&web, "/sessions"), want);
    let asked = json!({"v": 1, "op": "talk", "session": S1, "limit": 40});
    assert_eq!(pi.heard(), [asked]);
    pi.heard.lock().unwrap().clear();

    // The same body as the page is tested with, but for what is hidden or cut anew here.
    let mut want = http["session"].clone();
    want["session"] = row.clone();
    for key in ["/calls/0/args", "/thought/text"] {
        let text = want["entries"][1].pointer_mut(key).unwrap();
        *text = text
            .as_str()
            .unwrap()
            .replace("hunter2hunter2", "[redacted]")
            .into();
    }
    (want["entries"][2]["text"], want["entries"][2]["cut"]) = (json!("no such"), json!(17));
    let path = format!("/sessions/{S1}");
    assert_eq!(told(&web, &path), want);
    web.read(&format!("{path}?after=e1&limit=500"));
    web.read(&format!("{path}?before=e1"));
    let asked = sample()["request"].take();
    let newest = json!({"v": 1, "op": "talk", "session": S1, "limit": 50, "context": true});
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

    pi.said.lock().unwrap()["compacting"] = json!("overflow");
    assert_eq!(
        web.read("/sessions")["sessions"][0]["compacting"],
        "overflow"
    );
    let context = json!({"window": 100000, "used": null});
    pi.said.lock().unwrap()["context"] = context.clone();
    let current = web.read(&path);
    assert_eq!(current["session"]["compacting"], "overflow");
    assert_eq!(current["session"]["context"], context);
    pi.said.lock().unwrap()["compacting"] = Value::Null;
    pi.said.lock().unwrap()["context"] = Value::Null;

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

#[test]
fn only_the_three_words_for_a_login_reach_a_page() {
    let rig = Rig::new();
    // A Pi from before says nothing of it.
    let pi = Pi::talks(&rig, greeting(&rig, 7, json!({})));
    let web = Web::known(&rig);
    let rows = || {
        let mut list = web.read("/sessions");
        let mut shown = web.read(&format!("/sessions/{S1}"));
        [list["sessions"][0].take(), shown["session"].take()]
    };
    for row in rows() {
        assert!(row.get("auth").is_none(), "{row}");
    }
    pi.said.lock().unwrap()["signins"] = json!([
        "openai-codex",
        "openai-codex",
        "anthropic",
        "z; sh",
        "https://invalid/",
        "openai",
        {}
    ]);
    let [list, shown] = rows();
    assert!(list.get("signins").is_none());
    assert_eq!(shown["signins"], json!(["openai-codex", "anthropic"]));
    pi.said.lock().unwrap()["signins"] = json!(vec!["meta"; 100]);
    assert!(rows()[1].get("signins").is_none());
    for word in ["oauth", "configured", "missing"] {
        pi.said.lock().unwrap()["auth"] = word.into();
        for row in rows() {
            assert_eq!(row["auth"], word);
        }
    }
    for wrong in [
        json!(null),
        json!("OAuth"),
        json!("secret-token"),
        json!(true),
        json!(["oauth"]),
        json!({"oauth": null}),
        json!({"token": "secret-token"}),
    ] {
        pi.said.lock().unwrap()["auth"] = wrong.clone();
        for row in rows() {
            assert_eq!(row["id"], S1, "{wrong}");
            assert!(row.get("auth").is_none(), "{wrong}: {row}");
        }
    }
}

/// One entry as Pi tells it.
fn entry(text: &str, cut: u64) -> Value {
    json!({"id": "e1", "at": 1, "kind": "tool", "text": text, "cut": cut, "images": 0})
}

#[test]
fn expansion_is_bound_to_one_prompt_or_compaction_and_scrubs_the_tail() {
    let rig = Rig::new();
    let said = greeting(&rig, 7, json!({"boot": "a1b2c3d4"}));
    let _pi = Pi::open(&rig, said, |said, ask| {
        let mut item = entry(
            &format!("{} sk-ant-{} 끝", "한".repeat(80_000), "a1B2".repeat(8)),
            0,
        );
        if ask["expand"] == "compact" || ask["expand"] == "branch" {
            item["kind"] = json!("summary");
            item["id"] = ask["expand"].clone();
            if ask["expand"] == "compact" {
                item["tokens_before"] = json!(120000);
            }
        } else if ask["expand"] != "tool" {
            item["kind"] = json!("user");
        } else {
            item["id"] = json!("tool");
        }
        Some(talked(said, json!({"expanded": item})))
    });
    let web = Web::known(&rig);
    let get = |s: &str| web.get(&format!("/api/v1/sessions/{S1}?expand={s}"));
    let response = get("e1&boot=a1b2c3d4");
    assert_eq!(response.status, 200);
    let body = response.json();
    assert_eq!(body["cut"], 0);
    assert!(body["text"] == format!("{} [redacted] 끝", "한".repeat(80_000)));
    assert!(body.get("entries").is_none());
    // The two reads may straddle a clock tick. Only their payloads must agree.
    let mut compact = get("compact&boot=a1b2c3d4").json();
    assert!(body["now"].is_i64() && compact["now"].is_i64());
    compact["now"] = body["now"].clone();
    assert_eq!(compact, body);
    for query in [
        "branch&boot=a1b2c3d4",
        "e1",
        "e1&boot=abcdef12",
        "e1&boot=a1b2c3d4&before=e2",
        "tool&boot=a1b2c3d4",
        "e2&boot=a1b2c3d4",
    ] {
        let refused = get(query);
        assert!(refused.status >= 400 && !refused.body.contains('끝'));
    }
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
            "thought": {"text": format!("{key} or\nsk-ant-a1B2"), "cut": 20},
            "calls": [{"id": "c1", "name": "bash", "tail": {"text": format!("{key}\n"), "cut": 0},
                "args": "command: curl -d {\"password\":\"hunter2hunter2\"} x\nAPI_KEY=abcd1234abcd1234"}]},
    ]);
    let said = greeting(
        &rig,
        7,
        json!({"name": format!("about {key}"), "why": key, "asks": {"kind": "select",
            "title": format!("{} sk-ant-a1B2", "x ".repeat(506))}}),
    );
    let live = json!({"text": format!("2B2\nnext {key} then\n日本語の答え。hunt"), "cut": 9});
    let tools =
        json!([{"id": "c2", "name": "bash", "args": format!("command: echo {key}"), "tail": live}]);
    let more =
        json!({"entries": entries, "live": live, "thought": live, "tools": tools, "extra": key});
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
    for live in [&body["live"], &body["thought"], &body["tools"][0]["tail"]] {
        assert_eq!(
            live,
            &json!({"text": "next [redacted] then\n日本語の答え。", "cut": 13})
        );
    }
    assert_eq!(body["entries"][4]["thought"]["text"], "[redacted] or");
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
    // What Pis that crashed since have left takes no place.
    for pid in 1000..1300 {
        drop(UnixListener::bind(full.with_file_name(format!("{pid}.sock"))).unwrap());
    }
    assert_eq!(web.get(&format!("/api/v1/sessions/{S1}")).status, 200);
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
    let why = "Pi (PID 40) did not answer";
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

    // One at work is asked more often than one that waits. Who comes to it hears once of what
    // does not change.
    drop(first);
    let looks = |state: &str| {
        grow(&two, "state", json!(state));
        std::thread::sleep(Duration::from_millis(1300));
        let mut new = Page::open(&web, &format!("?session={S2}"), None);
        assert_eq!(until(&mut new, "talk"), json!({"id": S2}));
        let was = met(&two);
        std::thread::sleep(Duration::from_secs(4));
        let looks = met(&two) - was;
        save(&store, &record(&rig, state, 5, RunStatus::Succeeded));
        let names: Vec<_> =
            std::iter::from_fn(|| Some(new.next().1).filter(|n| n != "run")).collect();
        assert!(!names.contains(&"talk".into()), "{state}: {names:?}");
        looks
    };
    let (idle, working) = (looks("idle"), looks("working"));
    assert!((2..=6).contains(&idle), "{idle}");
    assert!((7..=16).contains(&working), "{working}");

    drop((second, plain));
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

/// Asks as the page does, below `/api/v1/`.
#[cfg(target_os = "linux")]
fn post(web: &Web, what: &str, body: &Value) -> Got {
    let path = format!("/api/v1/{what}");
    web.send("POST", &path, &web.ours(), &body.to_string())
}

/// The status and the body, but for the time that each has.
#[cfg(target_os = "linux")]
fn said(got: &Got) -> (u16, Value) {
    let mut body = got.json();
    assert!(body.as_object_mut().unwrap().remove("now").is_some());
    (got.status, body)
}

/// One that carries out what it is told, in the words of the sample.
#[cfg(target_os = "linux")]
fn obeys(rig: &Rig, pid: u32) -> Pi {
    Pi::open(rig, greeting(rig, pid, json!({})), |_, asked| {
        let op = asked["op"].as_str().unwrap();
        let reply = if matches!(op, "targeted" | "during") {
            "send"
        } else {
            op
        };
        Some(format!("{}\n", sample()["answer"][reply]))
    })
}

#[cfg(target_os = "linux")]
fn log(rig: &Rig) -> Vec<Value> {
    let lines = rig.read(ACTIONS);
    let lines = lines.lines().map(|l| serde_json::from_str(l).unwrap());
    lines.collect()
}

#[cfg(target_os = "linux")]
#[test]
fn closing_a_session_requires_terminal_access_and_never_accepts_a_path() {
    let rig = Rig::new();
    let pi = Pi::open(
        &rig,
        greeting(&rig, 4823, json!({"state":"idle"})),
        |_, ask| Some(format!("{}\n", json!({"v":1,"accepted":ask["op"]}))),
    );
    let body = json!({"boot":"a1b2c3d4","turn":3});
    let web = Web::acting(&rig);
    for op in ["close", "delete", "reload"] {
        assert_eq!(
            post(&web, &format!("sessions/{S1}/{op}"), &body).status,
            403
        );
    }
    drop(web);
    let mut web = Web::with(&rig, &["--control", "--terminal"]);
    web.log_in();
    for op in ["close", "delete", "reload"] {
        let path = format!("sessions/{S1}/{op}");
        assert_eq!(
            post(&web, &path, &with(body.clone(), json!({"path":"no"}))).status,
            400
        );
        let expected = if op == "reload" {
            "requested"
        } else {
            "closing"
        };
        assert_eq!(post(&web, &path, &body).json()["result"], expected);
        let got = pi.heard();
        assert_eq!(got.last().unwrap()["op"], op);
        assert_eq!(got.last().unwrap()["session"], S1);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn questions_and_models_are_scoped_to_control_and_do_not_send_chat_messages() {
    let rig = Rig::new();
    let id = "a".repeat(32);
    let row = greeting(
        &rig,
        4823,
        json!({"state":"asking","asks":{"kind":"confirm","title":"Keep?"},
        "selectable":true,"effort":"medium","confirmation":{"id":id,"command":false,"title":"Keep?","message":"A private note"}}),
    );
    let pi = Pi::open(&rig, row, |row, ask| {
        let reply = match ask["op"].as_str()? {
            "talk" => return Some(talked(row, json!({}))),
            "answer" => json!({"v":1,"answered": ask["terminal"] == false && ask["yes"] == false}),
            "models" => {
                json!({"v":1,"ok":true,"model":row["model"],"effort":row["effort"],"models":[{"model":"local/test","levels":["low"],"other":"omitted"}]})
            }
            "swarm" => {
                let peer = format!("4823:{}", "a".repeat(32));
                if let Some(post) = ask.get("post") {
                    json!({"v":1,"result":"posted","from":peer,"limited":false,"members":post["members"],"id":post["id"],"unconfirmed":post["members"]})
                } else {
                    json!({"v":1,"result":"feed","from":peer,"members":[],"limited":false,"posts":[],"notes":["private"]})
                }
            }
            "choose" => json!({"v":1,"ok":true,"model":"local/test","effort":"low"}),
            "rename" => json!({"v":1,"ok":true,"name":ask["name"]}),
            _ => return None,
        };
        Some(format!("{reply}\n"))
    });
    let path = format!("/sessions/{S1}");
    let send = |web: &Web, op: &str, body: Value| post(web, &format!("sessions/{S1}/{op}"), &body);
    let reply = json!({"id":id,"yes":false,"boot":"a1b2c3d4","turn":3});
    let rename =
        json!({"from":"old title","name":"private title","at":{"boot":"a1b2c3d4","turn":3}});
    let choice = json!({"from":"vllm/qwen4","previous":"medium","model":"local/test","effort":"low","boot":"a1b2c3d4","turn":3});
    let web = Web::known(&rig);
    assert!(!web.read(&path).to_string().contains("A private note"));
    for (op, body) in [
        ("models", json!({})),
        ("swarm", json!({"boot":"a1b2c3d4"})),
        ("rename", rename.clone()),
        ("choose", choice.clone()),
        ("answer", reply.clone()),
    ] {
        assert_eq!(send(&web, op, body).status, 403);
    }
    drop(web);
    let web = Web::acting(&rig);
    let row = &web.read(&path)["session"];
    assert_eq!(row["confirmation"]["message"], "A private note");
    assert_eq!(row["effort"], "medium");
    assert_eq!(row["selectable"], true);
    assert_eq!(
        send(
            &web,
            "answer",
            with(reply.clone(), json!({"terminal":true}))
        )
        .status,
        400
    );
    assert_eq!(send(&web, "answer", reply).json()["result"], "answered");
    pi.said.lock().unwrap()["confirmation"]["command"] = true.into();
    assert!(web.read(&path)["session"].get("confirmation").is_none());
    pi.said.lock().unwrap()["state"] = "idle".into();
    assert_eq!(
        send(&web, "rename", with(rename.clone(), json!({"name":"x\ny"}))).status,
        400
    );
    assert_eq!(send(&web, "rename", rename).json()["result"], "renamed");
    let list = send(&web, "models", json!({})).json();
    assert_eq!(
        list["models"],
        json!([{"model":"local/test","levels":["low"]}])
    );
    assert_eq!(
        send(
            &web,
            "choose",
            with(choice.clone(), json!({"effort":"bad\nlevel"}))
        )
        .status,
        400
    );
    assert_eq!(
        send(&web, "choose", choice.clone()).json()["result"],
        "changed"
    );
    assert_eq!(
        send(&web, "choose", with(choice, json!({"effort":"high"}))).status,
        409
    );
    let board = json!({"boot":"a1b2c3d4"});
    let feed = send(&web, "swarm", board.clone()).json();
    assert_eq!(feed["posts"], json!([]));
    assert!(feed.get("notes").is_none());
    assert_eq!(
        send(&web, "swarm", with(board.clone(), json!({"from":"user"}))).status,
        400
    );
    let members = json!([format!("223:{}", "b".repeat(32))]);
    let post = json!({"id":id,"target":"all","members":members,"text":"board message"});
    assert_eq!(
        send(&web, "swarm", with(board, json!({"post":post}))).json()["unconfirmed"],
        members
    );
    assert!(pi.heard().iter().all(|v| v["op"] != "send"));
    let logged = rig.read(ACTIONS);
    assert!(!logged.contains("board message"));
    for hidden in [
        "A private note",
        "private title",
        "old title",
        &id,
        "local/test",
        "medium",
        "\"yes\"",
        "\"models\"",
    ] {
        assert!(!logged.contains(hidden));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_message_reaches_the_one_pi_that_it_is_for_and_the_log_has_no_word_of_it() {
    let rig = Rig::new();
    let mut run = at_work(&rig, "r1");
    run.session = Some(S1.into());
    save(&store(&rig), &run);
    run.id = "alone".into();
    run.session = None;
    save(&store(&rig), &run);
    let pi = obeys(&rig, 4242);
    let other = Pi::talks(&rig, greeting(&rig, 4243, json!({"session": S2})));
    let mut web = Web::acting(&rig);
    let (http, request) = (sample()["http"].take(), sample()["request"].take());
    let (send, stop) = (format!("sessions/{S1}/send"), format!("sessions/{S1}/stop"));
    for (path, body, asked, answer) in [
        (&*send, "send", "send", "sent"),
        (&*stop, "stop", "stop", "stopped"),
        ("runs/r1/tell", "tell", "tell", "told"),
    ] {
        let got = post(&web, path, &http[body]);
        assert_eq!(said(&got), (200, http[answer].clone()), "{path}");
        assert_eq!(pi.heard().last(), Some(&request[asked]));
    }
    // A server that was started anew knows of no message, and Pi knows them all by their id.
    drop(web);
    web = Web::acting(&rig);
    assert_eq!(post(&web, &send, &http["again"]).status, 200);
    assert_eq!(pi.heard().last(), Some(&request["again"]));
    assert_eq!(pi.heard().len(), 4);
    let got = post(&web, "runs/alone/tell", &http["tell"]);
    let why = "this run was not started from a conversation in Pi";
    let refused = json!({"result": "refused", "why": why});
    assert_eq!(said(&got), (409, refused));
    assert_eq!(pi.heard().len(), 4);
    assert_eq!(other.heard(), Vec::<Value>::new());

    let log = log(&rig);
    let ended: Vec<_> = log.iter().filter(|l| l["step"] == "ended").collect();
    assert_eq!((log.len(), ended.len()), (10, 5));
    let id = &http["send"]["id"];
    for (line, want) in ended.iter().zip([
        json!({"act": "send", "session": S1, "id": id, "bytes": 13, "result": "handed"}),
        json!({"act": "stop", "session": S1, "turn": 3, "result": "asked"}),
        json!({"act": "tell", "run": "r1", "id": id, "bytes": 18, "result": "acknowledged"}),
        json!({"act": "send", "session": S1, "id": id, "bytes": 13, "result": "handed"}),
        json!({"act": "tell", "run": "alone", "id": id, "bytes": 18, "result": "refused"}),
    ]) {
        for (name, value) in want.as_object().unwrap() {
            assert_eq!(&line[name], value, "{line}");
        }
    }
    let log = rig.read(ACTIONS);
    for word in ["run the tests", "other file"] {
        assert!(!log.contains(word), "{log}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn nothing_that_hides_or_runs_something_gets_to_pi() {
    let rig = Rig::new();
    let mut run = at_work(&rig, "r1");
    run.session = Some(S1.into());
    save(&store(&rig), &run);
    let web_pi = greeting(&rig, 4242, json!({"max_text": 256 * 1024}));
    let pi = Pi::open(&rig, web_pi, |_, asked| {
        Some(format!(
            "{}\n",
            sample()["answer"][asked["op"].as_str().unwrap()]
        ))
    });
    let mut web = Web::acting(&rig);
    let send = format!("sessions/{S1}/send");
    let with = |more: Value| with(sample()["http"]["send"].take(), more);
    let hidden = |c: &str| format!("the text holds a control or invisible character (U+{c})");
    let command = "Pi runs no commands from here; begin with a word";
    for (text, why) in [
        ("a\u{1b}[31mb", &*hidden("001B")),
        ("a\rb", &hidden("000D")),
        ("a\u{202e}b", &hidden("202E")),
        ("a\u{200b}b", &hidden("200B")),
        ("a\u{e0041}b", &hidden("E0041")),
        ("a\u{e0141}b", &hidden("E0141")),
        ("a\u{3164}b", &hidden("3164")),
        ("a\u{fe0f}\u{fe01}", &hidden("FE01")),
        ("a\u{200d}\u{fe01}", &hidden("FE01")),
        ("a\0b", &hidden("0000")),
        ("", "the text is empty"),
        (" \n\t\u{200d}", "the text is empty"),
        ("/quit", command),
        (" \n\u{200d}!rm -rf x", command),
    ] {
        let got = post(&web, &send, &with(json!({"text": text}))).refused();
        assert_eq!(got, (400, "invalid_request".into(), why.into()), "{text:?}");
        if why != command {
            let body = json!({"id": "0".repeat(32), "text": text});
            assert_eq!(post(&web, "runs/r1/tell", &body).refused().2, why);
        }
    }
    let id = sample()["http"]["send"]["id"].as_str().unwrap().to_string();
    for wrong in [
        json!({"id": id.to_uppercase()}),
        json!({"id": id[1..]}),
        json!({"when": "later"}),
        json!({"text": 5}),
        json!({"model": "x"}),
        json!({"first": {"boot": "../../x1", "age": 1}}),
        json!({"first": {"boot": "a1b2c3d4", "age": -1}}),
    ] {
        assert_eq!(
            post(&web, &send, &with(wrong.clone())).status,
            400,
            "{wrong}"
        );
    }
    let body = json!({"id": "0".repeat(32), "text": "é".repeat(8193)});
    let why = post(&web, "runs/r1/tell", &body).refused().2;
    assert_eq!(why, "the text is longer than 16 KiB");
    let body = with(json!({"text": "é".repeat(128 * 1024 + 1)}));
    let why = post(&web, &send, &body).refused().2;
    assert_eq!(why, "the text is longer than 256 KiB");
    // Only a chat message may be a large request.
    let body = json!({"id": "0".repeat(32), "text": "x".repeat(64 * 1024)});
    assert_eq!(post(&web, "runs/r1/tell", &body).status, 413);
    let stop = format!("sessions/{S1}/stop");
    for wrong in [
        json!({}),
        json!({"turn": 3}),
        json!({"turn": "3", "boot": "a1b2c3d4"}),
        json!({"turn": 3, "boot": "../x"}),
        json!({"turn": 3, "boot": "a1b2c3d4", "all": true}),
    ] {
        assert_eq!(post(&web, &stop, &wrong).status, 400, "{wrong}");
    }
    // One that may only read, and another site.
    let writes = web.cookie.clone();
    web.code = rig.json(&["web", "link"])["code"].as_str().unwrap().into();
    web.log_in();
    let reads = std::mem::replace(&mut web.cookie, writes);
    for path in [&*send, &stop, "runs/r1/tell"] {
        let (path, body) = (
            format!("/api/v1/{path}"),
            sample()["http"]["send"].to_string(),
        );
        let ours = web.ours();
        let writes = std::mem::replace(&mut web.cookie, reads.clone());
        let got = web.send("POST", &path, &ours, &body).refused();
        assert_eq!((got.0, &*got.1), (403, "read_only"));
        web.cookie = writes;
        let theirs = ours.replace("127.0.0.1", "localhost");
        assert_eq!(web.send("POST", &path, &theirs, &body).status, 403);
    }
    assert_eq!(pi.met.load(SeqCst), 0);
    assert!(!rig.home.join(ACTIONS).exists());

    // What is only unusual gets there as it is, and an instruction may begin as it likes.
    let text = "é\t❤\u{fe0f}\u{200d}🔥 👩\u{200d}💻 \"$(x)\"\r\n/quit";
    assert_eq!(post(&web, &send, &with(json!({"text": text}))).status, 200);
    assert_eq!(pi.heard()[0]["text"], text.replace('\r', ""));
    // Each of these bytes takes two in JSON, to here and on to Pi.
    let mut long = "\"\\\n".repeat(256 * 1024 / 3);
    long.push_str(&"\"".repeat(256 * 1024 - long.len()));
    assert_eq!(post(&web, &send, &with(json!({"text": long}))).status, 200);
    let got = pi.heard().pop().unwrap();
    // Not assert_eq, which would print all of it.
    assert!(got["text"] == long.as_str(), "the long text changed");
    assert!(got.to_string().len() > 512 * 1024);
    let body = json!({"id": id, "text": "/x"});
    assert_eq!(post(&web, "runs/r1/tell", &body).status, 200);
    assert_eq!(pi.heard()[2]["text"], "/x");
    drop(pi);
    let older = obeys(&rig, 4243);
    let reply = post(&web, &send, &with(json!({"text": long})));
    assert_eq!(reply.status, 409);
    assert!(reply.body.contains("/reload") && older.heard().is_empty());
    for working in [false, true] {
        let body = with(json!({"text": "한".repeat(22161), "when": "now",
            "target": {"boot":"a1b2c3d4", "turn":4, "model":"test/model", "working":working}}));
        let reply = post(&web, &send, &body);
        assert_eq!(reply.status, 409);
        assert!(reply.body.contains("/reload") && older.heard().is_empty());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn whether_a_message_got_there_is_said_only_when_it_is_known() {
    let rig = Rig::new();
    let web = Web::acting(&rig);
    let body = sample()["http"]["send"].take();
    let send = |session: &str| post(&web, &format!("sessions/{session}/send"), &body);
    // Each has a conversation of its own.
    let of = |n: u32| format!("s{n}");
    let pi = |n: u32, answer: Option<&str>| {
        let answer = answer.map(ToString::to_string);
        let said = greeting(&rig, n, json!({"session": of(n)}));
        Pi::open(&rig, said, move |_, _| answer.clone())
    };
    let got = send("s1").refused();
    let why = "this conversation is not open in any Pi now";
    assert_eq!(got, (404, "not_open".into(), why.into()));

    // Certainly not: it left before a word was sent, or none says that it has it.
    let gone = {
        let said = greeting(&rig, 1, json!({"session": of(1)}));
        Pi::raw(&rig, 1, move |io| {
            io.write_all(format!("{said}\n").as_bytes())
        })
    };
    let silent = Pi::raw(&rig, 2, |io| io.read(&mut [0]).map(drop));
    for (session, pid) in [("s1", 1), ("s2", 2)] {
        let got = send(session);
        assert!(got.head.contains("retry-after: 5\r\n"), "{}", got.head);
        let (status, kind, why) = got.refused();
        assert_eq!((status, &*kind), (503, "silent"), "{why}");
        assert!(why.contains(&format!("(PID {pid})")), "{why}");
    }
    drop((gone, silent));

    // It had all of it.
    let failed =
        r#"{"v":1,"error":{"kind":"failed","message":"run the tests: password=hunter2hunter2"}}"#;
    let failed = format!("{failed}\n");
    for (n, answer) in [
        (3, "{\"v\":1,\"state\":\"han"),
        (4, "{\"v\":1}\n"),
        (5, "{\"v\":1,\"state\":\"eaten\",\"why\":null}\n"),
        (6, "no\n"),
        (7, "\n"),
        (8, &failed),
    ] {
        let pi = pi(n, Some(answer));
        let (status, kind, why) = send(&of(n)).refused();
        assert_eq!((status, &*kind), (504, "timeout"), "{answer}: {why}");
        assert!(!why.contains("hunter2"), "{why}");
        assert_eq!(pi.heard().len(), 1, "nothing is sent twice");
    }
    let mute = pi(9, None);
    let began = Instant::now();
    let got = post(&web, "sessions/s9/stop", &sample()["http"]["stop"]).refused();
    let why = "Pi (PID 9) got it and did not answer";
    assert_eq!(got, (504, "timeout".into(), why.into()));
    assert!((3..9).contains(&began.elapsed().as_secs()));
    assert_eq!(mute.heard().len(), 1);
    // A message may take longer.
    let slow = Pi::open(
        &rig,
        greeting(&rig, 10, json!({"session": "s10"})),
        |_, _| {
            std::thread::sleep(Duration::from_millis(3500));
            Some(format!("{}\n", sample()["answer"]["send"]))
        },
    );
    assert_eq!(send("s10").status, 200);
    assert_eq!(slow.heard().len(), 1);

    let http = sample()["http"].take();
    let answer = |name: &str| format!("{}\n", sample()["answer"][name]);
    let secret = answer("refused").replace("no model is chosen", "password=hunter2hunter2");
    for (n, answer, want) in [
        (11, answer("refused"), http["refused"].clone()),
        (12, answer("elsewhere"), http["elsewhere"].clone()),
        (
            13,
            answer("unsupported"),
            json!({"result": "refused", "why": "this Pi does not know that"}),
        ),
        (
            14,
            secret,
            json!({"result": "refused", "why": "password=[redacted]; use /login if needed, then /model in Pi's host terminal"}),
        ),
    ] {
        let _pi = pi(n, Some(&answer));
        let got = send(&of(n));
        assert_eq!(said(&got), (409, want));
    }

    // Which of two it is for nobody can say.
    let two = [20, 21].map(|n| {
        let said = greeting(&rig, n, json!({"session": "both"}));
        Pi::open(&rig, said, |_, _| {
            Some(format!("{}\n", sample()["answer"]["send"]))
        })
    });
    let got = send("both");
    let why = "this conversation is open in two Pi processes (PID 20 and 21); close one";
    assert_eq!(said(&got), (409, json!({"result": "refused", "why": why})));
    let again = post(&web, "sessions/both/send", &sample()["http"]["again"]);
    let want = json!({"result": "unknown", "why": why});
    assert_eq!(said(&again), (200, want), "one of them may have it");
    assert!(two.iter().all(|pi| pi.heard().is_empty()));

    let log = log(&rig);
    let results: Vec<_> = log.iter().filter_map(|l| l["result"].as_str()).collect();
    let mut want = vec!["failed"; 3];
    want.extend(["unknown"; 7]);
    want.extend([
        "handed",
        "refused",
        "elsewhere",
        "refused",
        "refused",
        "refused",
        "unknown",
    ]);
    assert_eq!(results, want);
    let log = rig.read(ACTIONS);
    for word in ["run the tests", "hunter2", "model", "does not know"] {
        assert!(!log.contains(word), "{log}");
    }

    // Sent again, and a Pi that sleeps may have the first try: nothing goes to another one.
    let _asleep = Pi::raw(&rig, 40, |_| Ok(()));
    let awake = pi(41, Some(&answer("send")));
    let again = post(&web, "sessions/s41/send", &http["again"]);
    let why = "a Pi process (PID 40) does not answer and may have it";
    let unknown = json!({"result": "unknown", "why": why});
    assert_eq!(said(&again), (200, unknown));
    assert!(awake.heard().is_empty());
    assert_eq!(send("s41").status, 200);
}

/// A session on a key that costs money: each thing that is missing refuses it and starts
/// nothing, and what starts has the key profile that was named.
#[cfg(target_os = "linux")]
#[test]
fn a_paid_session_starts_only_as_it_was_allowed_and_confirmed() {
    use std::os::unix::fs::DirBuilderExt;
    let Some(mut desk) = crate::session::Desk::new() else {
        return;
    };
    desk.rig.env.retain(|(name, _)| name != "XDG_RUNTIME_DIR");
    let rig = &desk.rig;
    // Ready only with a profile of its own, and a session says which one it got.
    rig.program(
        "bin/pi",
        r#"#!/bin/sh
if [ "$1 $2" = 'auth check' ]; then
  case "$PI_CODING_AGENT_DIR" in
  */pi-key-openai~2) echo "{\"status\":\"ready\",\"provider\":\"$4\",\"authType\":\"api_key\"}" ;;
  *) echo "{\"status\":\"not_ready\",\"provider\":\"$4\"}"; exit 1 ;;
  esac
  exit
fi
echo "${PI_CODING_AGENT_DIR##*/}" >>"$HOME/opened"
exec cat
"#,
    );
    save(&store(rig), &record(rig, "r1", 5, RunStatus::Succeeded));
    for name in ["openai~2", "deepseek"] {
        let home = rig.home.join(format!(".local/state/oms/pi-key-{name}"));
        let mut private = fs::DirBuilder::new();
        private.recursive(true).mode(0o700).create(home).unwrap();
    }
    let allowed = "[billing]\nallow_main_providers = [\"openai\", \"deepseek\"]\n";
    let setting = |text: &str| rig.put(".config/oms/config.toml", text);
    let ask = |web: &Web, body: Value| {
        let id = web.read("/projects")["projects"][0]["id"].take();
        post(
            web,
            &format!("projects/{}/open", id.as_str().unwrap()),
            &body,
        )
    };
    let paid = json!({"fresh": true, "confirm_paid_provider": "openai~2"});
    let none = |got: Got, status: u16, what: &str| {
        assert_eq!(got.status, status, "{what}: {}", got.body);
        assert_eq!(desk.tmux.run(&["list-sessions"]), "", "{what}");
    };

    setting(allowed);
    let plain = Web::acting(rig);
    none(
        ask(&plain, paid.clone()),
        403,
        "a login without the terminal",
    );
    drop(plain);
    let mut web = Web::with(rig, &["--control", "--terminal"]);
    web.log_in();
    for (profile, what) in [
        ("openai~99", "no such slot"),
        ("nobody", "no such provider"),
        ("../pi", "a path"),
        ("", "no name"),
        ("openai", "a slot without a key"),
        ("deepseek", "a profile that is not signed in"),
    ] {
        let body = json!({"fresh": true, "confirm_paid_provider": profile});
        none(ask(&web, body), 400, what);
    }
    let body = json!({"confirm_paid_provider": "openai~2"});
    none(ask(&web, body), 400, "not asked for as a new one");
    for (text, what) in [
        ("", "nothing allowed"),
        (
            "[billing]\nallow_main_providers = [\"deepseek\"]\n",
            "another one allowed",
        ),
    ] {
        setting(text);
        none(ask(&web, paid.clone()), 400, what);
    }
    setting(allowed);
    rig.put("repo/.oms.toml", "deny_providers = [\"pi/openai\"]\n");
    none(ask(&web, paid.clone()), 409, "denied by the project");
    fs::remove_file(rig.repo.join(".oms.toml")).unwrap();
    assert_eq!(desk.opened(), "");

    let got = ask(&web, paid);
    assert_eq!(got.status, 200, "{}", got.body);
    eventually("it runs with its own profile", || {
        desk.opened() == "pi-key-openai~2\n"
    });
}

#[cfg(target_os = "linux")]
#[test]
fn pi_is_opened_once_in_a_project_and_outlives_the_server() {
    let Some(mut desk) = crate::session::Desk::new() else {
        return;
    };
    // The user's systemd is not needed for this.
    desk.rig.env.retain(|(name, _)| name != "XDG_RUNTIME_DIR");
    let rig = &desk.rig;
    save(&store(rig), &record(rig, "r1", 5, RunStatus::Succeeded));
    // The server runs in the other one. A tmux format would read this name.
    let second = rig.home.join("#{pid}");
    let run = |args: &[&str]| {
        let mut git = std::process::Command::new("git");
        let git = git.args(args).env("HOME", &rig.home);
        assert!(git.status().unwrap().success());
    };
    run(&[
        "clone",
        "-q",
        rig.repo.to_str().unwrap(),
        second.to_str().unwrap(),
    ]);
    let mut there = record(rig, "r2", 5, RunStatus::Succeeded);
    there.cwd = second.display().to_string();
    save(&store(rig), &there);
    let mut web = Web::acting(rig);
    let all = web.read("/projects")["projects"].take();
    let id = |root: &Path| {
        let root = root.display().to_string();
        let mut all = all.as_array().unwrap().iter();
        all.find(|p| p["root"] == root).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (id, other) = (id(&rig.repo), id(&second));
    // One that may only read, and another site.
    let path = format!("/api/v1/projects/{id}/open");
    let writes = web.cookie.clone();
    web.code = rig.json(&["web", "link"])["code"].as_str().unwrap().into();
    web.log_in();
    let ours = web.ours();
    let got = web.send("POST", &path, &ours, "{}").refused();
    assert_eq!((got.0, &*got.1), (403, "read_only"));
    web.cookie = writes;
    let theirs = ours.replace("127.0.0.1", "localhost");
    assert_eq!(web.send("POST", &path, &theirs, "{}").status, 403);

    let open = |body: Value| post(&web, &format!("projects/{id}/open"), &body);
    for body in [
        json!({"directory": "/"}),
        json!({"fresh": 1}),
        json!({"fresh": "true"}),
        json!({"fresh": null}),
        json!({"fresh": true, "name": "x"}),
        json!([true]),
    ] {
        assert_eq!(open(body.clone()).status, 400, "{body}");
    }
    for body in ["", "{", r#"{"fresh":false,"fresh":true}"#] {
        assert_eq!(web.send("POST", &path, &ours, body).status, 400, "{body}");
    }
    assert_eq!(desk.tmux.run(&["list-sessions"]), "");
    let got = post(&web, "projects/x/open", &json!({}));
    assert_eq!(got.refused().0, 404);

    // Each refusal opens nothing.
    let away = rig.home.join("away");
    let refused = |why: &str| {
        let got = open(json!({})).refused();
        assert_eq!((got.0, &*got.1), (409, "refused"), "{}", got.2);
        assert!(got.2.contains(why), "{}", got.2);
        assert_eq!(desk.tmux.run(&["list-sessions"]), "", "{why}");
    };
    rig.put(".config/oms/config.toml", "tmux = false\n");
    refused("`tmux = false`");
    rig.put(".config/oms/config.toml", "[resources]\ncpus = 2\n");
    refused("XDG_RUNTIME_DIR");
    assert!(desk.opened().is_empty());
    fs::remove_file(rig.home.join(".config/oms/config.toml")).unwrap();
    for (path, why) in [
        (rig.home.join("bin/pi"), "`pi` is not in the PATH"),
        (rig.home.join(".local/share/oms/pi"), "not installed"),
        (rig.repo.clone(), "not where OMS knows it"),
    ] {
        fs::rename(&path, &away).unwrap();
        refused(why);
        fs::rename(&away, &path).unwrap();
    }
    // Another repository at its path is another project.
    fs::rename(&rig.repo, &away).unwrap();
    fs::create_dir(&rig.repo).unwrap();
    rig.git(&["init", "-q"]);
    refused("not where OMS knows it");
    fs::remove_dir_all(&rig.repo).unwrap();
    fs::rename(&away, &rig.repo).unwrap();

    // Two clicks at once.
    let all = std::thread::scope(|s| {
        let two = [0, 1].map(|_| s.spawn(|| said(&open(json!({})))));
        two.map(|t| t.join().unwrap())
    });
    let opened = sample()["http"]["opened"].clone();
    let already = json!({"result": "already", "terminal": "repo"});
    assert!(all.contains(&(200, opened)), "{all:?}");
    assert!(all.contains(&(200, already.clone())), "{all:?}");
    let format = "#{session_name} #{pane_current_path}";
    let shown = || desk.tmux.run(&["list-panes", "-a", "-F", format]);
    let here = format!("repo {}\n", rig.repo.display());
    eventually("Pi runs there", || {
        desk.opened().lines().count() == 1 && shown() == here
    });
    assert!(desk.opened().contains(" pi "), "{}", desk.opened());
    // Limits apply to new panes, not an already open one.
    rig.put(".config/oms/config.toml", "[resources]\ncpus = 2\n");
    assert_eq!(said(&open(json!({}))), (200, already.clone()));
    assert_eq!(said(&open(json!({"fresh": false}))), (200, already));
    // A new one that cannot be started is not stood in for by the open one.
    let got = open(json!({"fresh": true})).refused();
    assert!(got.2.contains("XDG_RUNTIME_DIR"), "{}", got.2);
    assert_eq!(shown(), here);
    fs::remove_file(rig.home.join(".config/oms/config.toml")).unwrap();

    let first = || {
        let format = "#{session_id} #{pane_id} #{pane_pid} #{@oms-place} #{@oms-pane}";
        desk.tmux
            .run(&["list-panes", "-s", "-t", "=repo:", "-F", format])
    };
    let before = first();
    for name in ["repo+2", "repo+3"] {
        let got = said(&open(json!({"fresh": true})));
        assert_eq!(got, (200, json!({"result": "opened", "terminal": name})));
    }
    eventually("three of Pi run", || desk.opened().lines().count() == 3);
    assert_eq!(first(), before);
    // Which of them was used last is a matter of seconds.
    let got = said(&open(json!({})));
    assert_eq!((got.0, &got.1["result"]), (200, &json!("already")));
    let names = ["repo", "repo+2", "repo+3"];
    assert!(names.iter().any(|n| got.1["terminal"] == *n), "{got:?}");
    for target in ["=repo+2:", "=repo+3:"] {
        desk.tmux.run(&["kill-session", "-t", target]);
    }
    let got = said(&post(&web, &format!("projects/{other}/open"), &json!({})));
    assert_eq!(
        got,
        (200, json!({"result": "opened", "terminal": "--pid-"}))
    );
    let format = "#{pane_current_path}";
    let path = desk
        .tmux
        .run(&["list-panes", "-t", "=--pid-:", "-F", format]);
    assert_eq!(path, format!("{}\n", second.display()));
    desk.tmux.run(&["kill-session", "-t", "=--pid-:"]);
    let log = rig.read(ACTIONS);
    let last: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_eq!(
        (&last["act"], &last["project"]),
        (&json!("open"), &json!(other))
    );

    drop(web);
    assert_eq!(shown(), here);
    let pid = desk.opened().split(' ').next().unwrap().to_string();
    assert!(crate::rig::alive(&pid));
    // A person has no more than these on purpose.
    desk.tmux.run(&["rename-session", "-t", "repo", "s0"]);
    desk.tmux
        .run(&["set-option", "-t", "s0", "@oms-place", "0:0:"]);
    for n in 1..20 {
        desk.tmux
            .run(&["new-session", "-d", "-s", &format!("s{n}"), "cat"]);
    }
    let web = Web::acting(rig);
    // `s0` is no session of this place any more.
    for body in [json!({}), json!({"fresh": true})] {
        let got = post(&web, &format!("projects/{id}/open"), &body).refused();
        assert!(
            got.0 == 409 && got.2.starts_with("20 sessions are open"),
            "{}",
            got.2
        );
    }
}

/// A picture that is text as well, of so many pixels a side.
fn webp(side: u8) -> String {
    let side = char::from(side - 1);
    format!("RIFF\x16\0\0\0WEBPVP8X\n\0\0\0\0\0\0\0{side}\0\0{side}\0\0")
}

#[test]
fn pictures_and_pdfs_that_a_text_names_can_be_opened_and_no_other_file() {
    let rig = Rig::new();
    let out = rig.repo.join("out");
    fs::create_dir_all(&out).unwrap();
    // The project is known from a run in it.
    let mut run = record(&rig, "r1", 5, RunStatus::Succeeded);
    save(&store(&rig), &run);
    for (name, bytes) in [
        ("a plot.webp", &*webp(5)),
        ("paper.pdf", "%PDF-1.7 x"),
        ("page.png", "<script>x</script>"),
        (".env.png", &webp(5)),
    ] {
        fs::write(out.join(name), bytes).unwrap();
    }
    fs::write(rig.home.join("else.pdf"), "%PDF-1.7 y").unwrap();
    std::os::unix::fs::symlink(rig.home.join("else.pdf"), out.join("link.pdf")).unwrap();
    let text = format!(
        "See `out/a plot.webp`, [it](out/paper.pdf), {}, out/page.png, out/.env.png, \
         out/link.pdf, ../else.pdf, {}/else.pdf and out/none.pdf.",
        out.join("paper.pdf").display(),
        rig.home.display(),
    );
    let more = json!({"entries": [entry(&text, 0), entry("nothing", 0)]});
    let said = greeting(&rig, 7, json!({}));
    let pi = Pi::open(&rig, said, move |said, _| Some(talked(said, more.clone())));
    let mut web = Web::known(&rig);
    let talk = || web.read(&format!("/sessions/{S1}"))["entries"].take();
    let all = talk();
    assert!(all[1].get("files").is_none());
    let files = all[0]["files"].as_array().unwrap();
    let told: Vec<_> = files.iter().map(|f| (&f["name"], &f["kind"])).collect();
    assert_eq!(
        told,
        [
            (&json!("a plot.webp"), &json!("picture")),
            (&json!("paper.pdf"), &json!("pdf"))
        ]
    );
    assert_eq!(
        (&files[0]["width"], &files[1]["size"]),
        (&json!(5), &json!(10))
    );
    assert_eq!(talk()[0]["files"], json!(files), "a file keeps its name");

    let path = |n: usize| format!("/api/v1/shown/{}", files[n]["id"].as_str().unwrap());
    let picture = web.get(&path(0));
    assert_eq!((picture.status, &picture.body), (200, &webp(5)));
    assert!(picture.head.contains("content-type: image/webp\r\n"));
    let paper = web.get(&path(1));
    for header in [
        "content-type: application/pdf\r\n",
        "content-disposition: inline;",
        "content-security-policy: default-src 'none'",
        "cache-control: no-store\r\n",
    ] {
        assert!(paper.head.contains(header), "{header}: {}", paper.head);
    }
    // A page asks for all that it shows at once.
    std::thread::scope(|s| {
        let all: Vec<_> = (0..12)
            .map(|_| s.spawn(|| web.get(&path(0)).status))
            .collect();
        assert!(all.into_iter().all(|got| got.join().unwrap() == 200));
    });
    let part = web.send("GET", &path(1), "Range: bytes=1-3\r\n", "");
    assert_eq!((part.status, &*part.body), (206, "PDF"));
    // A report names what it wrote where it wrote it: here only once its patch is in.
    let report = |run: &RunRecord| {
        save(&store(&rig), run);
        fs::write(store(&rig).dir("r1").join("result.md"), "See out/paper.pdf").unwrap();
        web.read("/runs/r1")["files"].as_array().unwrap().len()
    };
    assert_eq!(report(&run), 1);
    run.mode = Mode::Write;
    assert_eq!(report(&run), 0);
    run.applied_at = Some(9);
    assert_eq!(report(&run), 1);
    // One that is made anew has another address, or a browser would keep the old one.
    fs::write(out.join("a plot.webp"), webp(6)).unwrap();
    let anew = &talk()[0]["files"][0];
    assert_eq!((&anew["id"], &anew["width"]), (&files[0]["id"], &json!(6)));
    assert_ne!(anew["at"], files[0]["at"]);
    assert_eq!(web.get(&format!("{}?at=5", path(0))).body, webp(6));
    // While something keeps putting a link there, never what it leads to.
    let over = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(SeqCst) {
                let new = out.join("new");
                std::os::unix::fs::symlink(rig.home.join("else.pdf"), &new).unwrap();
                fs::rename(&new, out.join("paper.pdf")).unwrap();
                fs::write(&new, "%PDF-1.7 x").unwrap();
                fs::rename(&new, out.join("paper.pdf")).unwrap();
            }
        });
        let got: Vec<_> = (0..1500).map(|_| web.get(&path(1))).collect();
        over.store(true, SeqCst);
        let given = got.iter().filter(|g| g.status == 200).count();
        assert!(
            given > 0 && given < got.len(),
            "{given}, so nothing was tried"
        );
        assert!(got.iter().all(|g| !g.body.contains("1.7 y")));
    });
    // It is another file by now, or none that is shown.
    fs::write(out.join("paper.pdf"), "<script>x</script>").unwrap();
    assert_eq!(web.get(&path(1)).status, 404);
    fs::remove_file(out.join("paper.pdf")).unwrap();
    std::os::unix::fs::symlink(rig.home.join("else.pdf"), out.join("paper.pdf")).unwrap();
    assert_eq!(web.get(&path(1)).status, 404);
    for no in ["/api/v1/shown/x", "/api/v1/shown/..%2Fout%2Fpaper.pdf"] {
        assert!([400, 404].contains(&web.get(no).status), "{no}");
    }
    let place = path(0);
    drop(pi);
    let text = format!("See {}", out.join("a plot.webp").display());
    let more = json!({"entries": [entry(&text, 0)]});
    for dir in [&rig.home, Path::new("/")] {
        let said = greeting(&rig, 8, json!({"cwd": dir.display().to_string()}));
        let more = more.clone();
        let _pi = Pi::open(&rig, said, move |said, _| Some(talked(said, more.clone())));
        assert!(talk()[0].get("files").is_none(), "{dir:?} is no project");
    }
    web.cookie.clear();
    assert_eq!(web.get(&place).status, 401);
}

#[cfg(target_os = "linux")]
#[test]
fn a_picture_goes_to_a_pi_that_takes_it_and_is_never_left_out() {
    let rig = Rig::new();
    let pi = obeys(&rig, 4242);
    let web = Web::acting(&rig);
    let give = |headers: &str, body: &str| web.send("POST", "/api/v1/pictures", headers, body);
    let ours = web.ours().replace("application/json", "image/webp");
    let got = give(&ours, &webp(5));
    assert_eq!(got.status, 200, "{}", got.body);
    let got = got.json();
    let id = got["id"].as_str().unwrap();
    assert_eq!((&got["width"], id.len()), (&json!(5), 37));
    let kept = rig.home.join(STATE).join("web/pictures").join(id);
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&kept), mode(kept.parent().unwrap())), (0o600, 0o700));
    let shown = web.get(&format!("/api/v1/pictures/{id}"));
    assert_eq!((shown.status, &shown.body), (200, &webp(5)));
    for no in ["..%2Fserver.json", "x", &id.replace("webp", "gif")] {
        assert!([400, 404].contains(&web.get(&format!("/api/v1/pictures/{no}")).status));
    }
    for (headers, body, status) in [
        (&*ours, "<svg/>", 400),
        (&ours.replace("image/webp", "text/plain"), &webp(5), 415),
        (&ours.replace("X-OMS-Act: 1\r\n", ""), &webp(5), 403),
        (&ours, &"x".repeat(3 * 1024 * 1024 + 1), 413),
    ] {
        let got = give(headers, body);
        assert_eq!(got.status, status, "{headers}{}", got.body);
    }

    let send = format!("sessions/{S1}/send");
    let with = |pictures: Value| {
        let mut body = sample()["http"]["send"].take();
        body["pictures"] = pictures;
        post(&web, &send, &body)
    };
    assert_eq!(with(json!([id])).status, 200);
    assert_eq!(pi.heard().last().unwrap()["pictures"], json!([id]));
    let mut targeted = sample()["http"]["send"].take();
    targeted["id"] = json!("b".repeat(32));
    targeted["when"] = json!("now");
    targeted["pictures"] = json!([id]);
    targeted["target"] = json!({"boot":"a1b2c3d4", "turn":4, "model":"test/model"});
    assert_eq!(post(&web, &send, &targeted).status, 200);
    let heard = pi.heard().pop().unwrap();
    assert_eq!(heard["op"], "targeted");
    assert_eq!(heard["pictures"], json!([id]));
    assert_eq!(heard["model"], "test/model");
    targeted["when"] = json!("after");
    assert_eq!(post(&web, &send, &targeted).status, 400);
    targeted["target"]["working"] = json!(true);
    targeted["id"] = json!("c".repeat(32));
    assert_eq!(post(&web, &send, &targeted).status, 200);
    let during = pi.heard().pop().unwrap();
    assert_eq!(during["op"], "during");
    assert_eq!(during["when"], "after");
    assert_eq!(during["turn"], 4);
    for wrong in [json!([]), json!(["../server.json"]), json!(vec![id; 7])] {
        assert_eq!(with(wrong).status, 400);
    }
    let refused = |got: Got, why: &str| {
        let body = got.json();
        let told = (got.status, &body["result"], body["why"].as_str().unwrap());
        assert_eq!(told, (409, &json!("refused"), why));
    };
    let none = format!("{}.png", "0".repeat(32));
    refused(
        with(json!([none])),
        "a picture is no longer here; add it again",
    );
    pi.said.lock().unwrap()["pictures"] = false.into();
    let why = "the model of this conversation sees no pictures";
    refused(with(json!([id])), why);
    // An earlier try may have arrived all the same.
    let mut again = sample()["http"]["again"].take();
    for (picture, why) in [
        (id, why),
        (&none, "a picture is no longer here; add it again"),
    ] {
        again["pictures"] = json!([picture]);
        let want = json!({"result": "unknown", "why": why});
        assert_eq!(said(&post(&web, &send, &again)), (200, want));
    }
    pi.said
        .lock()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("pictures");
    let why = "this Pi takes no pictures yet; type /reload in its terminal";
    refused(with(json!([id])), why);
    assert_eq!(pi.heard().len(), 3, "nothing goes without its picture");
    drop(web);
    // Pictures that nobody sent do not stay for ever.
    let old = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
    let file = fs::File::options().write(true).open(&kept).unwrap();
    file.set_modified(old).unwrap();
    let web = Web::known(&rig);
    assert!(!kept.exists());
    let got = web.send("POST", "/api/v1/pictures", &ours, &webp(5));
    assert_eq!(got.status, 403, "a login that only reads gives none");
}

#[cfg(target_os = "linux")]
#[test]
fn an_attachment_is_kept_privately_and_passed_by_reference_to_pi() {
    let rig = Rig::new();
    let pi = obeys(&rig, 4242);
    let mut web = Web::acting(&rig);
    let give = |web: &Web, headers: &str, body: &str| {
        web.send("POST", "/api/v1/attachments", headers, body)
    };
    let ours = web
        .ours()
        .replace("application/json", "application/octet-stream");
    let payload = "synthetic-attachment-payload-9f8e7d6c\n";
    let got = give(&web, &ours, payload);
    assert_eq!(got.status, 200, "{}", got.body);
    let body = got.json();
    let id = body["id"].as_str().unwrap();
    let hex = id.strip_suffix(".bin").unwrap_or_default();
    assert!(
        hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{body}"
    );
    let dir = rig.home.join(STATE).join("web/attachments");
    let kept = dir.join(id);
    assert_eq!(fs::read(&kept).unwrap(), payload.as_bytes());
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&kept), mode(&dir)), (0o600, 0o700));

    // Attachments are never served back over GET.
    for path in [
        format!("/api/v1/attachments/{id}"),
        "/api/v1/attachments".into(),
    ] {
        let got = web.get(&path);
        assert!(matches!(got.status, 404 | 405), "{path}: {}", got.body);
        assert!(!got.body.contains(payload), "{path}: {}", got.body);
    }

    // Same upload controls and bounds as pictures: nonempty, <= 8 MiB, octet-stream, act, origin.
    for (headers, data, status) in [
        (&*ours, "", 400),
        (
            &ours.replace("application/octet-stream", "text/plain"),
            payload,
            415,
        ),
        (&ours.replace("X-OMS-Act: 1\r\n", ""), payload, 403),
        (&ours.replace("127.0.0.1", "localhost"), payload, 403),
        (&ours, &"x".repeat(8 * 1024 * 1024 + 1), 413),
    ] {
        let got = give(&web, headers, data);
        assert_eq!(got.status, status, "{headers}{}", got.body);
    }

    // Read-only login and unauthenticated requests are refused.
    let writes = web.cookie.clone();
    web.code = rig.json(&["web", "link"])["code"].as_str().unwrap().into();
    web.log_in();
    let got = give(&web, &ours, payload).refused();
    assert_eq!((got.0, &*got.1), (403, "read_only"));
    web.cookie.clear();
    assert_eq!(give(&web, &ours, payload).status, 401);
    web.cookie = writes;

    // Session message with `files`: Pi gets original text + quoted filename + server file path,
    // never the raw bytes or a `files` array, and the original name is never used as a path.
    let send = format!("sessions/{S1}/send");
    let send_with = |pictures: Option<Value>, files: Option<Value>| {
        let mut body = sample()["http"]["send"].take();
        if let Some(pictures) = pictures {
            body["pictures"] = pictures;
        }
        if let Some(files) = files {
            body["files"] = files;
        }
        post(&web, &send, &body)
    };
    let name = "report-notes.csv";
    let got = send_with(None, Some(json!([{"id": id, "name": name}])));
    assert_eq!(got.status, 200, "{}", got.body);
    let heard = pi.heard().pop().unwrap();
    assert!(heard.get("files").is_none(), "{heard}");
    let text = heard["text"].as_str().unwrap();
    assert!(text.contains("run the tests"), "{text}");
    assert!(text.contains(&format!("\"{name}\"")), "{text}");
    assert!(
        text.contains(&format!("~/{STATE}/web/attachments/{id}")),
        "{text}"
    );
    assert!(!heard.to_string().contains(payload), "{heard}");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert!(!dir.join(name).exists());

    // Combined count of pictures and files is at most 6.
    let pic_headers = web.ours().replace("application/json", "image/webp");
    let pic_got = web.send("POST", "/api/v1/pictures", &pic_headers, &webp(5));
    assert_eq!(pic_got.status, 200, "{}", pic_got.body);
    let pic_id = pic_got.json()["id"].as_str().unwrap().to_string();
    let mut five = vec![json!({"id": id, "name": name})];
    for n in 0..4 {
        let extra =
            format!("{ours}Content-Disposition: attachment; filename=\"../evil-{n}.txt\"\r\n");
        let got = give(&web, &extra, payload);
        assert_eq!(got.status, 200, "{}", got.body);
        let extra_id = got.json()["id"].as_str().unwrap().to_string();
        assert!(dir.join(&extra_id).is_file());
        assert!(
            !rig.home
                .join(STATE)
                .join(format!("web/evil-{n}.txt"))
                .exists()
        );
        five.push(json!({"id": extra_id, "name": format!("extra-{n}.txt")}));
    }
    let got = send_with(Some(json!([&pic_id])), Some(json!(five)));
    assert_eq!(got.status, 200, "{}", got.body);
    let heard = pi.heard().pop().unwrap();
    assert_eq!(heard["pictures"], json!([&pic_id]));
    assert!(heard.get("files").is_none(), "{heard}");

    let count = pi.heard().len();
    let one = json!({"id": id, "name": name});
    for (pictures, files) in [
        (None, json!(vec![one.clone(); 7])),
        (Some(json!(vec![&pic_id; 4])), json!(vec![one.clone(); 3])),
    ] {
        let got = send_with(pictures, Some(files));
        assert_eq!(got.status, 400, "{}", got.body);
    }

    // Invalid paths/ids and missing files are refused without reaching Pi.
    for bad_id in [
        "../server.json".to_string(),
        "sub/file.bin".to_string(),
        format!("{}.png", "0".repeat(32)),
        format!("{}.bin", "A".repeat(32)),
    ] {
        let got = send_with(None, Some(json!([{"id": bad_id, "name": name}])));
        assert_eq!(got.status, 400, "{bad_id}: {}", got.body);
    }
    for bad in [
        "",
        ".",
        "..",
        "../sub",
        "a\\b",
        "a\nb",
        ".env",
        "cert.pem",
        &"x".repeat(256),
    ] {
        let got = send_with(None, Some(json!([{"id": id, "name": bad}])));
        assert_eq!(got.status, 400);
    }
    let missing = format!("{}.bin", "0".repeat(32));
    let got = send_with(None, Some(json!([{"id": missing, "name": name}])));
    let body = got.json();
    assert_eq!(
        (got.status, &body["result"]),
        (409, &json!("refused")),
        "{}",
        got.body
    );
    assert_eq!(body["why"], "a file is no longer here; add it again");
    let mut long = sample()["http"]["send"].take();
    long["text"] = "x".repeat(256 * 1024).into();
    long["files"] = json!([one]);
    let got = post(&web, &send, &long);
    assert_eq!(got.status, 409, "{}", got.body);
    let why = "the text and the list of files are longer than 256 KiB";
    assert_eq!(got.json()["why"], why);
    fs::remove_file(&kept).unwrap();
    std::os::unix::fs::symlink(dir.parent().unwrap().join("server.json"), &kept).unwrap();
    assert_eq!(send_with(None, Some(json!([one]))).status, 409);
    assert_eq!(
        pi.heard().len(),
        count,
        "nothing goes with invalid or missing files"
    );

    // Action log never records message text, attachment filename, or attachment bytes.
    let log = rig.read(ACTIONS);
    for secret in [payload, "run the tests", name] {
        assert!(!log.contains(secret), "{secret}: {log}");
    }

    // A read-only server (without --control) also refuses uploads.
    drop(web);
    let web = Web::known(&rig);
    let ro_ours = web
        .ours()
        .replace("application/json", "application/octet-stream");
    assert_eq!(give(&web, &ro_ours, payload).status, 403);
}

#[test]
fn a_picture_of_a_conversation_is_shown_and_nothing_else_as_one() {
    let rig = Rig::new();
    let said = greeting(&rig, 7, json!({}));
    let _pi = Pi::open(&rig, said, |_, asked| {
        assert_eq!(
            (&asked["op"], &asked["session"]),
            (&json!("picture"), &json!(S1))
        );
        let body = match asked["n"].as_u64().unwrap() {
            0 => webp(5),
            1 => "<script>x</script>".into(),
            2 => return Some("{\"v\":1,\"size\":99999999}\n".into()),
            3 => return Some("{\"v\":1,\"size\":100}\nshort".into()),
            _ => {
                return Some(
                    "{\"v\":1,\"error\":{\"kind\":\"failed\",\"message\":\"no\"}}\n".into(),
                );
            }
        };
        Some(format!("{{\"v\":1,\"size\":{}}}\n{body}", body.len()))
    });
    let web = Web::known(&rig);
    let get = |n: u32| web.get(&format!("/api/v1/sessions/{S1}/picture?entry=e1&n={n}"));
    let got = get(0);
    assert_eq!((got.status, &got.body), (200, &webp(5)));
    assert!(got.head.contains("content-type: image/webp\r\n"));
    for n in [1, 2, 4] {
        assert_eq!(get(n).status, 404, "{n}");
    }
}
