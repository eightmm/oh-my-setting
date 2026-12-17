//! Pi and the CLIs in the user's terminal, kept alive by tmux.
use crate::rig::{Rig, alive, eventually};
use std::{
    fs,
    io::Write,
    process::{Child, Command, Stdio},
};

#[test]
fn every_terminal_reaches_the_one_session_of_its_directory() {
    // Without tmux everything opens directly, which tests/install.sh covers.
    if !Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("skipped: no tmux here");
        return;
    }
    let mut rig = Rig::new();
    rig.config("[accounts.codex-work]\nprovider = \"codex\"\n");
    fs::create_dir_all(rig.home.join(".local/share/oms-v2/pi")).unwrap();
    // The scopes of this user are out of reach for a program without this.
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        rig.env.push(("XDG_RUNTIME_DIR".into(), dir));
    }
    let scopes = Command::new("systemd-run")
        .args([
            "--user",
            "--scope",
            "-q",
            "-p",
            "OOMPolicy=continue",
            "true",
        ])
        .output()
        .is_ok_and(|o| o.status.success());
    let shim = "#!/bin/sh\ncat /proc/self/cgroup >\"$HOME/cgroup\"\necho \"$$ $MARK ${0##*/} ${CODEX_HOME##*/}\" >>\"$HOME/opened\"\nexec cat >>\"$HOME/keys\"\n";
    for name in ["pi", "codex"] {
        rig.uninstall(name);
        rig.put(&format!("bin/{name}"), shim);
        let path = rig.home.join("bin").join(name);
        fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    }
    // A server of this test only.
    let tmp = rig.home.display().to_string();
    for (name, value) in [
        ("TMUX_TMPDIR", &*tmp),
        ("TERM", "xterm"),
        ("SHELL", "/bin/sh"),
    ] {
        rig.env.push((name.into(), value.into()));
    }
    let sized = |mark: &str, args: &str, size: &str| -> Child {
        let binary = env!("CARGO_BIN_EXE_oms-v2");
        let plain = rig.command();
        let mut terminal = Command::new("script");
        terminal
            .args([
                "-qec",
                &format!("stty {size}; exec {binary} {args}"),
                "/dev/null",
            ])
            .env_clear()
            .envs(plain.get_envs().filter_map(|(k, v)| Some((k, v?))))
            .env("MARK", mark)
            .current_dir(&rig.repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        terminal.spawn().unwrap()
    };
    let open = |mark: &str, args: &str| sized(mark, args, "cols 100 rows 30");
    let tmux = |args: &[&str]| {
        let out = Command::new("tmux")
            .args(["-L", "oms-v2"])
            .args(args)
            .env("TMUX_TMPDIR", &tmp)
            .env_remove("TMUX")
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let shown = || tmux(&["list-sessions", "-F", "#{session_name} #{session_attached}"]);
    let opened = || rig.read("opened");
    let close = |mut terminal: Child| {
        terminal.kill().unwrap();
        terminal.wait().unwrap();
    };

    let first = open("one", "");
    eventually("pi opens", || opened().contains(" one pi"));
    eventually("a terminal shows it", || shown() == "repo 1\n");
    let pid = opened().split(' ').next().unwrap().to_string();
    if scopes {
        // Not tmux's scope, which ends as a whole with its greediest program, nor ours.
        let cgroup = rig.read("cgroup");
        let unit = cgroup.trim().rsplit('/').next().unwrap();
        let ours = fs::read_to_string("/proc/self/cgroup").unwrap();
        assert!(
            cgroup != ours && !unit.starts_with("tmux-"),
            "{unit} is shared"
        );
        let shown = Command::new("systemctl")
            .args(["--user", "show", "-p", "OOMPolicy", "--value", unit])
            .output()
            .unwrap();
        let policy = String::from_utf8(shown.stdout).unwrap();
        assert_eq!(policy, "continue\n", "{unit}");
    } else {
        eprintln!("not checked: no scopes of this user here");
    }
    close(first);
    eventually("the terminal is gone", || shown() == "repo 0\n");
    assert!(alive(&pid));

    let mut again = open("two", "");
    eventually("the same session is back", || shown() == "repo 1\n");
    // While that shows it, a phone joins: one program, the size of whoever typed last.
    let window = || tmux(&["display-message", "-p", "-t", "repo", "#{window_width}"]);
    let type_in = |terminal: &mut Child, text: &str| {
        terminal
            .stdin
            .as_mut()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    };
    let mut phone = sized("phone", "", "cols 50 rows 20");
    eventually("both show it", || shown() == "repo 2\n");
    type_in(&mut phone, "from the phone\r");
    eventually("the phone's size", || window() == "50\n");
    type_in(&mut again, "from the desk\r");
    eventually("the desk's size", || window() == "100\n");
    eventually("all keys, in order", || {
        rig.read("keys") == "from the phone\nfrom the desk\n"
    });
    assert_eq!(opened().lines().count(), 1, "{}", opened());

    // One that only looks is no third hand, wherever it was started.
    let mut looks = sized("looks", "--session repo --view", "cols 40 rows 10");
    eventually("it looks", || shown() == "repo 3\n");
    type_in(&mut looks, "not this\r");
    type_in(&mut again, "done\r");
    eventually("the next keys", || rig.read("keys").ends_with("done\n"));
    assert!(!rig.read("keys").contains("not this"));
    assert_eq!(window(), "100\n");

    let mut taken = open("taken", "--takeover");
    for other in [&mut again, &mut phone, &mut looks] {
        other.wait().unwrap();
    }
    assert_eq!(shown(), "repo 1\n");
    assert!(alive(&pid));
    assert_eq!(opened().lines().count(), 1, "{}", opened());

    // Another one only on request, with the environment of its terminal and not the
    // one the server began with.
    let beside = open("three", "--new");
    eventually("a second pi", || opened().contains(" three pi"));
    let account = open("four", "cli codex-work");
    eventually("the account", || {
        opened().contains(" four codex codex-work")
    });
    eventually("all are shown", || {
        shown() == "repo 1\nrepo+2 1\nrepo@codex-work 1\n"
    });
    let listed = rig.json(&["sessions"]);
    assert_eq!(listed.as_array().unwrap().len(), 3);
    assert_eq!(listed[0]["directory"], rig.repo.display().to_string());
    type_in(&mut taken, "\r");
    [taken, beside, account].into_iter().for_each(close);
    tmux(&["kill-server"]);
    eventually("pi ends with its session", || !alive(&pid));

    // Nothing to look at: that is said, and nothing starts.
    let before = opened();
    assert!(!open("none", "--view").wait().unwrap().success());
    assert_eq!(opened(), before);
    // Two devices at the same moment get one program.
    let pair = [open("five", ""), open("six", "")];
    eventually("both are in", || shown() == "repo 2\n");
    eventually("one pi for both", || {
        opened().lines().count() == before.lines().count() + 1
    });
    pair.into_iter().for_each(close);
    tmux(&["kill-server"]);
}

/// A tmux server of this test only, gone with it.
struct Tmux {
    tmp: String,
}

impl Tmux {
    fn run(&self, args: &[&str]) -> String {
        let out = Command::new("tmux")
            .args(["-L", "oms-pane-test"])
            .args(args)
            .env("TMUX_TMPDIR", &self.tmp)
            .env_remove("TMUX")
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        self.run(&["kill-server"]);
    }
}

#[test]
fn the_pane_reports_its_size_shows_what_it_gets_and_ends_with_the_socket() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::net::UnixListener;
    if !Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("skipped: no tmux here");
        return;
    }
    let rig = Rig::new();
    let tmux = Tmux {
        tmp: rig.home.display().to_string(),
    };
    let socket = rig.home.join("pane.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let status = rig.home.join("status");
    let command = format!(
        "{} pane {}; echo $? >{}",
        env!("CARGO_BIN_EXE_oms-v2"),
        socket.display(),
        status.display()
    );
    let made = Command::new("tmux")
        .args(["-L", "oms-pane-test", "new-session", "-d", "-s", "pane"])
        .args(["-x", "80", "-y", "24", &command])
        .env("TMUX_TMPDIR", &tmux.tmp)
        .env("SHELL", "/bin/sh")
        .env("TERM", "xterm")
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");

    let accepted = std::cell::RefCell::new(None);
    eventually("the pane connects", || {
        *accepted.borrow_mut() = listener.accept().ok().map(|(s, _)| s);
        accepted.borrow().is_some()
    });
    let mut stream = accepted.take().unwrap();
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(15)))
        .unwrap();
    let mut sizes = BufReader::new(stream.try_clone().unwrap());
    let mut size = String::new();
    sizes.read_line(&mut size).unwrap();
    assert_eq!(size, "80 24\n");

    stream.write_all(b"\x1b[Hfrom-pi\r\nsecond\r\n").unwrap();
    eventually("the frame is on the terminal", || {
        let screen = tmux.run(&["capture-pane", "-p", "-t", "pane"]);
        screen.starts_with("from-pi\nsecond")
    });

    tmux.run(&["resize-window", "-t", "pane", "-x", "100", "-y", "30"]);
    size.clear();
    sizes.read_line(&mut size).unwrap();
    assert_eq!(size, "100 30\n");

    assert!(
        !status.exists(),
        "it keeps showing while the socket is open"
    );
    drop((sizes, stream));
    eventually("it ends with the socket", || status.exists());
    assert_eq!(fs::read_to_string(&status).unwrap(), "0\n");
}

#[test]
fn a_pane_without_a_socket_fails_at_once() {
    let rig = Rig::new();
    let stale = rig.home.join("stale.sock");
    drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
    for socket in [rig.home.join("missing.sock"), stale] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_oms-v2"))
            .arg("pane")
            .arg(&socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() > until {
                child.kill().unwrap();
                panic!("hangs on {}", socket.display());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(!status.success(), "{}", socket.display());
        let mut said = String::new();
        std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut said).unwrap();
        assert!(!said.trim().is_empty(), "an error is told, not swallowed");
    }
}
