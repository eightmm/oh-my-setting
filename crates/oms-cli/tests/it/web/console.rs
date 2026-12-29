//! `oms web --control --terminal`: a shell in the browser, in a tmux of this test only.
// Elsewhere only a login through Tailscale may act, so most of this is not asked there.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]
use super::*;
use std::os::unix::fs::DirBuilderExt;
use std::process::Command;

/// A rig whose tmux sockets are all below its own directory. Every server there ends with
/// it, and no other one is ever asked anything.
struct Desk {
    rig: Rig,
    tmp: PathBuf,
}

impl Desk {
    fn new() -> Option<Self> {
        let tmux = Command::new("tmux").arg("-V").output();
        if !tmux.is_ok_and(|o| o.status.success()) {
            eprintln!("skipped: no tmux here");
            return None;
        }
        let mut rig = Rig::new();
        rig.env
            .push(("TMPDIR".into(), rig.home.display().to_string()));
        let tmp = rig.home.join("t");
        fs::DirBuilder::new().mode(0o700).create(&tmp).unwrap();
        for (name, value) in [
            ("TMUX_TMPDIR", tmp.to_str().unwrap()),
            ("TERM", "xterm"),
            ("SHELL", "/bin/bash"),
            ("LANG", "C.UTF-8"),
        ] {
            rig.env.push((name.into(), value.into()));
        }
        // The fake would take a pane it is asked to scope and never run it.
        for name in ["systemd-run", "systemctl"] {
            rig.uninstall(name);
        }
        save(&store(&rig), &record(&rig, "r1", 50, RunStatus::Succeeded));
        Some(Self { rig, tmp })
    }

    /// The real tmux, on a socket name below the private directory.
    fn tmux(&self, socket: &str, args: &[&str]) -> Output {
        Command::new("tmux")
            .args(["-u", "-L", socket, "-f", "/dev/null"])
            .args(args)
            .env_clear()
            .env("HOME", &self.rig.home)
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C.UTF-8")
            .env("TMUX_TMPDIR", &self.tmp)
            .output()
            .unwrap()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        // By path, and only of sockets found in the private directory.
        let Ok(users) = fs::read_dir(&self.tmp) else {
            return;
        };
        for user in users.flatten() {
            let Ok(sockets) = fs::read_dir(user.path()) else {
                continue;
            };
            for socket in sockets.flatten() {
                let _ = Command::new("tmux")
                    .arg("-S")
                    .arg(socket.path())
                    .arg("kill-server")
                    .env_remove("TMUX")
                    .output();
            }
        }
    }
}

/// A server with terminals, and a login that may use them.
fn terminals(rig: &Rig) -> Web {
    let mut web = Web::with(rig, &["--control", "--terminal"]);
    web.log_in();
    web
}

/// Another login of the same server.
fn another(rig: &Rig, web: &Web, flags: &[&str]) -> Web {
    let link = rig.json(&[&["web", "link"], flags].concat());
    let code = link["code"].as_str().unwrap_or_else(|| panic!("{link}"));
    // A process of its own: dropping this `Web` must not end the server.
    let child = Command::new("true").spawn().unwrap();
    let mut other = Web {
        child,
        port: web.port,
        door: None,
        code: code.into(),
        cookie: String::new(),
    };
    other.log_in();
    other
}

fn terminal(web: &Web, project: &str, body: &Value) -> Got {
    let path = format!("/api/v1/projects/{project}/terminal");
    web.send("POST", &path, &web.ours(), &body.to_string())
}

/// What a terminal action says.
struct Pane {
    id: String,
    seq: u64,
    screen: String,
}

fn pane(got: &Got) -> Pane {
    assert_eq!(got.status, 200, "{}", got.body);
    let body = got.json();
    assert_eq!(body["program"], "shell", "{body}");
    let said = |k: &str| {
        let value = body[k].as_str();
        value.unwrap_or_else(|| panic!("{k}: {body}")).to_string()
    };
    Pane {
        id: said("pane"),
        seq: body["seq"].as_u64().unwrap_or_else(|| panic!("{body}")),
        screen: said("screen"),
    }
}

fn open(web: &Web, project: &str) -> Pane {
    let body = json!({"action": "open", "program": "shell"});
    pane(&terminal(web, project, &body))
}

fn screen(web: &Web, project: &str, id: &str) -> Pane {
    let body = json!({"action": "screen", "pane": id});
    pane(&terminal(web, project, &body))
}

/// `what` is `{"text": ...}` or `{"key": ...}`.
fn input(web: &Web, project: &str, id: &str, seq: u64, what: Value) -> Got {
    let mut body = json!({"action": "input", "pane": id, "seq": seq});
    let all = body.as_object_mut().unwrap();
    all.extend(what.as_object().unwrap().clone());
    terminal(web, project, &body)
}

/// Input that is taken, after which the next number is expected.
fn typed(web: &Web, project: &str, at: &mut Pane, what: Value) {
    let now = pane(&input(web, project, &at.id, at.seq, what));
    assert_eq!((&now.id, now.seq), (&at.id, at.seq + 1));
    at.seq = now.seq;
}

/// Asks for the screen until it has this line.
fn shows(web: &Web, project: &str, id: &str, line: &str) -> String {
    let mut seen = String::new();
    let until = Instant::now() + WAIT;
    while !seen.lines().any(|l| l.trim_end() == line) {
        assert!(Instant::now() < until, "no line {line:?} in:\n{seen}");
        std::thread::sleep(Duration::from_millis(100));
        seen = screen(web, project, id).screen;
    }
    seen
}

fn denied(got: &Got, secret: &str) {
    assert!(
        (400..500).contains(&got.status) && got.status != 429,
        "{}: {}",
        got.status,
        got.body
    );
    assert!(!got.body.contains(secret), "{}", got.body);
}

/// No file that the server keeps holds it.
fn kept_nowhere(dir: &Path, secret: &str) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let (path, kind) = (entry.path(), entry.file_type().unwrap());
        if kind.is_dir() {
            kept_nowhere(&path, secret);
        } else if kind.is_file() {
            let bytes = fs::read(&path).unwrap();
            let found = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!found, "{}", path.display());
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_shell_takes_each_line_once_and_nothing_typed_is_logged() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let mut web = terminals(rig);
    let project = project(&web, rig);
    let grouped = || web.read("/overview")["projects"][0]["idle_temporary"] == true;
    assert!(grouped());
    let mut at = open(&web, &project);
    assert!(!grouped(), "an open terminal keeps its project visible");
    assert!(!at.id.is_empty());
    let again = open(&web, &project);
    assert_eq!((&again.id, again.seq), (&at.id, at.seq), "reused");

    // The line that is typed differs from the one that is printed, which shows that it ran
    // and that nothing in it was expanded, or read by tmux: it ends in `;`.
    let said = "자물쇠 $HOME `id` $(id) | & \"q\" \\n * #{pane_id} C-c";
    let line = format!("printf '<%s>\\n' '{said}';");
    let first = at.seq;
    typed(&web, &project, &mut at, json!({"text": line}));
    shows(&web, &project, &at.id, &format!("<{said}>"));

    // A number already used and one not reached yet: nothing is typed.
    for seq in [first, at.seq + 1] {
        let twice = json!({"text": "printf '<%s>\\n' twice"});
        denied(&input(&web, &project, &at.id, seq, twice), "<twice>");
    }
    for what in [
        json!({"text": "printf '<%s>\\n' two\nprintf '<%s>\\n' lines"}),
        json!({"key": "C-d"}),
        json!({"key": "printf"}),
        json!({"text": "x", "key": "Enter"}),
        json!({}),
    ] {
        let got = input(&web, &project, &at.id, at.seq, what.clone());
        assert_eq!(got.status, 400, "{what}: {}", got.body);
    }
    assert_eq!(screen(&web, &project, &at.id).seq, at.seq, "none counted");

    // Keys. What the child prints shows that it is there to be interrupted.
    let wait = "sh -c 'printf \"<%s>\\n\" go; exec sleep 300'";
    typed(&web, &project, &mut at, json!({"text": wait}));
    shows(&web, &project, &at.id, "<go>");
    typed(&web, &project, &mut at, json!({"key": "C-c"}));
    typed(
        &web,
        &project,
        &mut at,
        json!({"text": "printf '<%s>\\n' after"}),
    );
    let seen = shows(&web, &project, &at.id, "<after>");
    for never in ["<twice>", "<two>", "<lines>"] {
        assert!(!seen.contains(never), "{seen}");
    }
    // A line from the history runs again.
    typed(&web, &project, &mut at, json!({"text": "clear"}));
    for key in ["Up", "Up", "Enter"] {
        typed(&web, &project, &mut at, json!({"key": key}));
    }
    shows(&web, &project, &at.id, "<after>");
    for key in ["Down", "Left", "Right", "C-c"] {
        typed(&web, &project, &mut at, json!({"key": key}));
    }

    // The shell ends; what is opened then is a new one.
    typed(&web, &project, &mut at, json!({"text": "exit"}));
    eventually("the old pane is gone", || {
        terminal(&web, &project, &json!({"action":"screen", "pane":at.id})).status == 404
    });
    let mut new = open(&web, &project);
    assert_ne!(at.id, new.id);
    typed(
        &web,
        &project,
        &mut new,
        json!({"text": "printf '<%s>\\n' new"}),
    );
    shows(&web, &project, &new.id, "<new>");

    let state = rig.home.join(STATE);
    for secret in ["자물쇠", "<after>", "sleep 300", "' after"] {
        kept_nowhere(&state, secret);
    }
    let stop = rig.cli(&["web", "stop"]);
    assert!(stop.status.success(), "{}", text(&stop));
    eventually("the server ends", || {
        web.child.try_wait().unwrap().is_some()
    });
    assert!(web.child.wait().unwrap().success());
}

#[cfg(target_os = "linux")]
#[test]
fn a_pane_is_of_its_login_and_only_a_terminal_login_has_one() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = terminals(rig);
    let project = project(&web, rig);
    let mut mine = open(&web, &project);
    let secret = "<only-mine>";
    let line = json!({"text": "printf '<%s>\\n' only-mine"});
    typed(&web, &project, &mut mine, line);
    shows(&web, &project, &mine.id, secret);

    let other = another(rig, &web, &["--control", "--terminal"]);
    let spy = json!({"text": "printf '<%s>\\n' spy"});
    let look = json!({"action": "screen", "pane": mine.id});
    // Before the other one has a pane of its own.
    denied(&terminal(&other, &project, &look), secret);
    denied(
        &input(&other, &project, &mine.id, mine.seq, spy.clone()),
        secret,
    );
    // And after.
    let theirs = open(&other, &project);
    assert_ne!(theirs.id, mine.id);
    assert!(!theirs.screen.contains(secret), "{}", theirs.screen);
    denied(&terminal(&other, &project, &look), secret);
    denied(&input(&other, &project, &mine.id, mine.seq, spy), secret);
    let after = screen(&web, &project, &mine.id);
    assert_eq!(after.seq, mine.seq);
    assert!(!after.screen.contains("spy"), "{}", after.screen);

    // Logins that may not have a terminal: one that acts and one that only reads.
    let ask = json!({"action": "open", "program": "shell"});
    for flags in [&["--control"][..], &[]] {
        let less = another(rig, &web, flags);
        for body in [&ask, &look] {
            let got = terminal(&less, &project, body);
            assert_eq!(got.status, 403, "{flags:?}: {}", got.body);
            assert!(!got.body.contains(secret), "{}", got.body);
        }
    }

    // The headers of every action.
    let path = format!("/api/v1/projects/{project}/terminal");
    let origin = format!("Origin: http://{}\r\n", web.host());
    let kind = "Content-Type: application/json\r\n";
    for headers in [
        ACTS.to_string(),
        format!("{origin}{kind}"),
        format!("Origin: http://127.0.0.1:1\r\n{ACTS}"),
    ] {
        let got = web.send("POST", &path, &headers, &look.to_string());
        assert_eq!(got.status, 403, "{headers}: {}", got.body);
        assert!(!got.body.contains(secret), "{}", got.body);
    }
    let mut none = another(rig, &web, &[]);
    none.cookie.clear();
    assert_eq!(terminal(&none, &project, &look).status, 401);
}

#[cfg(target_os = "linux")]
#[test]
fn only_known_programs_start_and_no_session_of_before_is_reached() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    // Sessions that are not the web's: on the socket of `oms` sessions and on the usual one.
    let sockets = ["oms-v2", "default"];
    let shown = |socket: &str| {
        let out = desk.tmux(socket, &["capture-pane", "-p", "-t", "=decoy:"]);
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    for socket in sockets {
        let run = "echo SENTINEL; exec cat";
        let made = desk.tmux(socket, &["new-session", "-d", "-s", "decoy", run]);
        assert!(made.status.success(), "{}", text(&made));
        eventually("the decoy is up", || shown(socket).contains("SENTINEL"));
    }
    let web = terminals(rig);
    let project = project(&web, rig);
    for id in ["%0", "0", "decoy", "=decoy:", "decoy:0.0", "@0", "$0", ""] {
        let look = json!({"action": "screen", "pane": id});
        denied(&terminal(&web, &project, &look), "SENTINEL");
        let intrude = json!({"text": "intruder"});
        denied(&input(&web, &project, id, 0, intrude), "SENTINEL");
    }
    for program in ["bash", "sh", "/bin/sh", "shell; id", "Shell", ""] {
        let body = json!({"action": "open", "program": program});
        let got = terminal(&web, &project, &body);
        assert_eq!(got.status, 400, "{program:?}: {}", got.body);
    }
    let ask = json!({"action": "open", "program": "shell"});
    assert_eq!(terminal(&web, "p00000000", &ask).status, 404);
    let mine = open(&web, &project);
    assert!(!mine.screen.contains("SENTINEL"), "{}", mine.screen);
    rig.config("tmux=false");
    let got = input(
        &web,
        &project,
        &mine.id,
        mine.seq,
        json!({"text":"echo intruder"}),
    );
    assert_eq!(got.status, 409);
    assert_eq!(terminal(&web, &project, &ask).status, 409);
    assert_eq!(screen(&web, &project, &mine.id).seq, mine.seq);
    drop(web);
    for socket in sockets {
        let now = shown(socket);
        assert!(
            now.contains("SENTINEL") && !now.contains("intruder"),
            "{now}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn control_alone_gives_no_terminal() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let web = Web::acting(rig);
    let project = project(&web, rig);
    let ask = json!({"action": "open", "program": "shell"});
    let got = terminal(&web, &project, &ask);
    assert_eq!(got.status, 403, "{}", got.body);
}

#[cfg(target_os = "linux")]
#[test]
fn interactive_clis_need_a_current_plan_and_open_the_requested_program_only() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    fs::create_dir(rig.home.join("probe")).unwrap();
    let programs = ["codex", "claude", "agy"];
    for id in programs {
        let path = format!("bin/{id}");
        fs::rename(rig.home.join(&path), rig.home.join("probe").join(id)).unwrap();
        rig.program(
            &path,
            r#"#!/bin/sh
name=${0##*/}
if [ "$name" = agy ] && [ "$*" = '--settings {"useG1Credits":false}' ]; then shift 2; fi
if [ "$#" = 0 ] && [ -t 0 ]; then
    echo "interactive-$name"
    exec cat
fi
exec "$HOME/probe/$name" "$@"
"#,
        );
    }
    let web = terminals(rig);
    let id = project(&web, rig);
    let start = |name| terminal(&web, &id, &json!({"action":"open","program":name}));
    for name in programs {
        assert_eq!(start(name).status, 409);
    }
    assert_eq!(rig.read("calls"), "");
    rig.json(&["status", "--json"]);
    let before = rig.read("calls");
    let policy = rig.repo.join(".oms.toml");
    fs::write(&policy, "deny_providers=['codex']").unwrap();
    assert_eq!(start("codex").status, 409);
    fs::remove_file(&policy).unwrap();
    for name in programs {
        let got = start(name);
        assert_eq!(got.status, 200, "{name}: {}", got.body);
        let body = got.json();
        let pane = body["pane"].as_str().unwrap();
        let closed = Instant::now() + WAIT;
        loop {
            let got = terminal(&web, &id, &json!({"action":"screen","pane":pane}));
            assert_eq!(got.status, 200, "{name}: {}", got.body);
            if got.json()["screen"]
                .as_str()
                .unwrap()
                .contains(&format!("interactive-{name}"))
            {
                break;
            }
            assert!(Instant::now() < closed, "{name}: {}", got.body);
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fs::write(policy, "deny_providers=['codex']").unwrap();
    assert_ne!(start("codex").status, 200, "reopening also checks policy");
    assert_eq!(rig.read("calls"), before);
}

/// Numbers, or null where a fact is unknown.
#[test]
fn resources_are_numbers_or_unknown() {
    fn leaves(value: &Value, at: &str, seen: &mut usize) {
        match value {
            Value::Object(all) => {
                for (name, value) in all {
                    leaves(value, &format!("{at}.{name}"), seen);
                }
            }
            Value::Array(all) => all.iter().for_each(|v| leaves(v, at, seen)),
            Value::Number(_) | Value::Null => *seen += 1,
            other => panic!("{at} is not a number: {other}"),
        }
    }
    let rig = Rig::new();
    let mut web = Web::known(&rig);
    let mut body = web.read("/resources");
    body.as_object_mut().unwrap().remove("now");
    let mut seen = 0;
    leaves(&body, "", &mut seen);
    assert!(seen > 0, "{body}");
    web.cookie.clear();
    assert_eq!(web.get("/api/v1/resources").status, 401);
}
