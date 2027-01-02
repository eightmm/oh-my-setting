//! Pi and the CLIs in the user's terminal, kept alive by tmux.
use crate::rig::{Rig, alive, eventually};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Child, Command, Stdio},
};

/// Terminals of one user, stand-ins for the programs, and a tmux server of this test only.
pub struct Desk {
    pub tmux: Tmux,
    pub rig: Rig,
}

impl Desk {
    pub fn new() -> Option<Self> {
        // Without tmux everything opens directly, which tests/install.sh covers.
        let tmux = Command::new("tmux").arg("-V").output();
        if !tmux.is_ok_and(|o| o.status.success()) {
            eprintln!("skipped: no tmux here");
            return None;
        }
        let mut rig = Rig::new();
        rig.config(
            "[accounts.codex-work]\nprovider = \"codex\"\n\
             [accounts.paid]\nprovider = \"codex\"\nkey_env = \"PAID\"\n",
        );
        fs::create_dir_all(rig.home.join(".local/share/oms/pi")).unwrap();
        // The scopes of this user are out of reach for a program without this.
        if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
            rig.env.push(("XDG_RUNTIME_DIR".into(), dir));
        }
        let shim = "#!/bin/sh\ncat /proc/self/cgroup >\"$HOME/cgroup\"\n\
                    echo \"$$ $MARK ${0##*/} ${CODEX_HOME##*/}$ONCE\" >>\"$HOME/opened\"\n\
                    exec cat >>\"$HOME/keys\"\n";
        for name in ["pi", "codex"] {
            rig.uninstall(name);
            rig.program(&format!("bin/{name}"), shim);
        }
        // These tests look at real scopes; no schedule here arms a timer.
        for name in ["systemd-run", "systemctl"] {
            rig.uninstall(name);
        }
        // Sessions follow Git worktrees: none of the directories above this one counts.
        let above = rig.home.parent().unwrap().display().to_string();
        rig.env.push(("GIT_CEILING_DIRECTORIES".into(), above));
        for (name, value) in [("TERM", "xterm"), ("SHELL", "/bin/sh")] {
            rig.env.push((name.into(), value.into()));
        }
        let tmux = Tmux {
            tmp: rig.home.display().to_string(),
            server: "oms",
        };
        Some(Self { tmux, rig })
    }
    /// A terminal in which a shell runs this; `oms` is the binary.
    fn shell(&self, mark: &str, script: &str) -> Command {
        let binary = env!("CARGO_BIN_EXE_oms");
        let plain = self.rig.command();
        let mut terminal = Command::new("script");
        terminal
            .args(["-qec", &format!("oms={binary}; {script}"), "/dev/null"])
            .env_clear()
            .envs(plain.get_envs().filter_map(|(k, v)| Some((k, v?))))
            .env("MARK", mark)
            .current_dir(&self.rig.repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        terminal
    }
    fn sized(&self, mark: &str, args: &str, size: &str) -> Child {
        let script = format!("stty {size}; exec $oms {args}");
        self.shell(mark, &script).spawn().unwrap()
    }
    fn open(&self, mark: &str, args: &str) -> Child {
        self.sized(mark, args, "cols 100 rows 30")
    }
    /// What is said there when it opens nothing.
    fn refused(&self, script: &str) -> String {
        let mut terminal = self.shell("refused", script);
        let before = self.opened();
        let out = terminal.stdout(Stdio::piped()).spawn().unwrap();
        let out = out.wait_with_output().unwrap();
        let said = String::from_utf8(out.stdout).unwrap();
        assert!(!out.status.success(), "{script}: {said}");
        assert_eq!(self.opened(), before, "{script}: {said}");
        said
    }
    fn shown(&self) -> String {
        let format = "#{session_name} #{session_attached}";
        self.tmux.run(&["list-sessions", "-F", format])
    }
    pub fn opened(&self) -> String {
        self.rig.read("opened")
    }
}

fn leaves(terminal: &mut Child) {
    eventually("the terminal leaves", || {
        terminal.try_wait().unwrap().is_some()
    });
}

fn close(mut terminal: Child) {
    terminal.kill().unwrap();
    terminal.wait().unwrap();
}

#[test]
fn every_terminal_reaches_the_one_session_of_its_directory() {
    let Some(desk) = Desk::new() else { return };
    let rig = &desk.rig;
    let open = |mark: &str, args: &str| desk.open(mark, args);
    let sized = |mark: &str, args: &str, size: &str| desk.sized(mark, args, size);
    let tmux = |args: &[&str]| desk.tmux.run(args);
    let (shown, opened) = (|| desk.shown(), || desk.opened());
    let scopes = Command::new("systemd-run")
        .args(["--user", "--scope", "-q", "-p", "OOMPolicy=continue"])
        .arg("true")
        .output()
        .is_ok_and(|o| o.status.success());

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
    // Not `wait`: it would close their input first, which types a ^D.
    [&mut again, &mut phone, &mut looks]
        .into_iter()
        .for_each(leaves);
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
    // The view across projects puts the sessions with their project.
    let projects = rig.json(&["projects"]);
    assert_eq!(projects[0]["root"], rig.repo.display().to_string());
    assert_eq!(projects[0]["sessions"].as_array().unwrap().len(), 3);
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
}

#[test]
fn no_second_pi_starts_unseen() {
    let Some(desk) = Desk::new() else { return };
    let (rig, tmux) = (&desk.rig, |args: &[&str]| desk.tmux.run(args));
    let (shown, opened) = (|| desk.shown(), || desk.opened());
    let count = || opened().lines().count();

    // First inside a tmux of the user's own, with letters no plain locale knows.
    let place = rig.home.join("é #{pid} b;");
    fs::create_dir(&place).unwrap();
    let mut nested = desk.shell("nested", "exec $oms");
    nested.env("TMUX", "/nowhere/default,1,0").env("ONCE", "!");
    let nested = nested.current_dir(&place).spawn().unwrap();
    eventually("it is in our server", || shown() == "é---pid--b- 1\n");
    eventually("pi opens", || count() == 1);
    let listed = rig.json(&["sessions"]);
    assert_eq!(listed[0]["directory"], place.display().to_string());
    let join = |dir: &Path| {
        let mut other = desk.shell("other", "exec $oms");
        other.current_dir(dir).spawn().unwrap()
    };
    // The next device finds it, whatever the session and the directory are called by now.
    tmux(&["rename-session", "-t", "=é---pid--b-", "my own"]);
    let renamed = rig.home.join("renamed");
    fs::rename(&place, &renamed).unwrap();
    let other = join(&renamed);
    eventually("both show it", || shown() == "my own 2\n");
    [nested, other].into_iter().for_each(close);

    // One the version before this made: it has a name and a path, and no more.
    let old = rig.home.join("schön");
    fs::create_dir(&old).unwrap();
    let made = Command::new("tmux")
        .args(["-L", "oms", "new-session", "-ds", "schön", "cat"])
        .env("TMUX_TMPDIR", &desk.tmux.tmp)
        .env_remove("TMUX")
        .current_dir(&old)
        .status();
    assert!(made.unwrap().success());
    // tmux 3.0 does not tell the path.
    if !tmux(&["display-message", "-p", "-t", "=schön:", "#{session_path}"]).starts_with("\n") {
        let other = join(&old);
        eventually("the old one is shown", || shown().contains("schön 1\n"));
        close(other);
    }
    assert_eq!(count(), 1, "{}", opened());

    // Returning needs neither the key nor the program; a start says which is missing.
    let mut paid = desk.shell("paid", "exec $oms cli paid");
    let paid = paid.env("PAID", "k").spawn().unwrap();
    eventually("the account opens", || opened().contains(" paid codex"));
    let again = desk.open("again", "cli --view paid");
    eventually("it returns", || shown().contains("repo@paid 2\n"));
    [paid, again].into_iter().for_each(close);
    // Nor is there anything left of the first terminal's environment, as here of ONCE.
    assert!(!opened().lines().nth(1).unwrap().contains('!'));
    let said = desk.refused("exec $oms cli --new paid");
    assert!(said.contains("PAID is not set"), "{said}");
    let said = desk.refused("PATH=/usr/bin:/bin; exec $oms");
    assert!(said.contains("cannot start pi"), "{said}");

    // What cannot be met is refused, never opened for writing instead.
    let gone = "mkdir gone; cd gone; rmdir ../gone; exec $oms";
    for args in ["", "--view", "--takeover"] {
        let said = desk.refused(&format!("{gone} {args}"));
        assert!(said.contains("does not exist any more"), "{said}");
    }
    let mut far = desk.shell("far", &format!("{gone} --session repo@paid --view"));
    let far = far.spawn().unwrap();
    eventually("a name is enough", || shown().contains("repo@paid 1\n"));
    close(far);
    let said = desk.refused("exec $oms cli --view paid exec task");
    assert!(said.contains("cannot be used with"), "{said}");
    assert!(!rig.cli(&["cli", "--view", "codex-work"]).status.success());
    let said = desk.refused("exec $oms --view sessions");
    assert!(said.contains("oms cli --view ACCOUNT"), "{said}");
    assert_eq!(count(), 2, "{}", opened());
    tmux(&["kill-server"]);

    // In a repository a session belongs to its top: it starts where it was asked for, and
    // the next terminal joins it from anywhere in the worktree, and is told where it runs.
    let deep = rig.repo.join("crates/deep");
    fs::create_dir_all(&deep).unwrap();
    let mut started = desk.shell("deep", "exec $oms");
    let started = started.current_dir(&deep).spawn().unwrap();
    eventually("it is named after the top", || shown() == "repo 1\n");
    // A session is shown before the program in it has started.
    eventually("pi opens", || count() == 3);
    let listed = rig.json(&["sessions"]);
    assert_eq!(listed[0]["directory"], deep.display().to_string());
    let mut top = desk.shell("top", "exec $oms 2>\"$HOME/joined\"");
    let top = top.current_dir(&rig.repo).spawn().unwrap();
    eventually("both show it", || shown() == "repo 2\n");
    let joined = rig.read("joined");
    let line = format!("joined session repo, which runs in {}", deep.display());
    assert!(joined.contains(&line), "{joined}");
    assert_eq!(count(), 3, "{}", opened());
    [started, top].into_iter().for_each(close);
    // Another worktree, and a repository inside this one as a submodule is, are apart.
    rig.git(&["worktree", "add", "-q", "--detach", "../tree"]);
    let inner = rig.repo.join("crates/inner");
    fs::create_dir_all(&inner).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&inner)
            .status()
            .unwrap()
            .success()
    );
    let apart = [rig.home.join("tree"), inner].map(|dir| {
        let mut terminal = desk.shell("apart", "exec $oms");
        terminal.current_dir(dir).spawn().unwrap()
    });
    eventually("each has its own", || {
        shown() == "inner 1\nrepo 0\ntree 1\n"
    });
    eventually("each has a pi", || count() == 5);
    apart.into_iter().for_each(close);
    // One that an earlier version keyed by this directory alone is still found from here.
    // Seeded before the others die: killing the last session ends the server under
    // the next command that comes for it.
    let at = fs::metadata(&deep).unwrap();
    let place = format!(
        "{}:{}:",
        std::os::unix::fs::MetadataExt::dev(&at),
        std::os::unix::fs::MetadataExt::ino(&at)
    );
    let made = Command::new("tmux")
        .args(["-L", "oms", "new-session", "-ds", "deep", "cat", ";"])
        .args(["set-option", "-t", "=deep:", "@oms-place", &place, ";"])
        .args(["set-option", "-Ft", "=deep:", "@oms-pane", "#{pane_id}"])
        .env("TMUX_TMPDIR", &desk.tmux.tmp)
        .env_remove("TMUX")
        .current_dir(&deep)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    for name in ["=inner", "=tree", "=repo"] {
        tmux(&["kill-session", "-t", name]);
    }
    let mut again = desk.shell("again", "exec $oms");
    let again = again.current_dir(&deep).spawn().unwrap();
    eventually("the old one is shown", || shown() == "deep 1\n");
    assert_eq!(count(), 5, "{}", opened());
    close(again);
    tmux(&["kill-server"]);
    // A repository of the home directory leaves its directories one session each.
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&rig.home)
            .status()
            .unwrap()
            .success()
    );
    let dotfiles = ["a", "b"].map(|dir| {
        let dir = rig.home.join(dir);
        fs::create_dir(&dir).unwrap();
        let mut terminal = desk.shell("dotfiles", "exec $oms");
        terminal.current_dir(dir).spawn().unwrap()
    });
    eventually("each has its own", || shown() == "a 1\nb 1\n");
    dotfiles.into_iter().for_each(close);
    tmux(&["kill-server"]);

    // Two directories of one name, and two that both want a new one, at the same moment.
    // More variables than tmux takes in one command are no reason to fail either.
    let twin = rig.home.join("twin/repo");
    fs::create_dir_all(&twin).unwrap();
    for round in 1..=5 {
        let before = count();
        let four = [
            ("", &rig.repo),
            ("", &twin),
            ("--new", &twin),
            ("--new", &twin),
        ];
        let four = four.map(|(args, dir)| {
            let mut terminal = desk.shell("twin", &format!("exec $oms {args}"));
            terminal.envs((0..900).map(|n| (format!("A_RATHER_LONG_NAME_{n}"), "x")));
            terminal.current_dir(dir).spawn().unwrap()
        });
        eventually("each has a program", || count() >= before + 3);
        eventually("all are in", || {
            let all = shown();
            let on = all
                .lines()
                .filter_map(|l| l.rsplit_once(' ')?.1.parse::<u32>().ok());
            on.sum::<u32>() == 4
        });
        let all = rig.json(&["sessions"]);
        let of = |dir: &Path| {
            let dir = dir.display().to_string();
            let all = all.as_array().unwrap().iter();
            all.filter(|s| s["directory"] == *dir).count()
        };
        assert_eq!(of(&rig.repo), 1, "{round}: {all}");
        assert!((2..=3).contains(&of(&twin)), "{round}: {all}");
        four.into_iter().for_each(close);
        tmux(&["kill-server"]);
    }
}

#[test]
fn inside_our_own_tmux_it_goes_to_the_other_session() {
    let Some(desk) = Desk::new() else { return };
    let (rig, tmux) = (&desk.rig, |args: &[&str]| desk.tmux.run(args));
    let (shown, opened) = (|| desk.shown(), || desk.opened());
    let mut first = desk.open("first", "");
    eventually("pi opens", || opened().contains(" first pi"));
    // A shell the user opens beside Pi, with a program that ends after it.
    let beside = |dir: &Path, args: &str| {
        let script = format!(
            "{} {args} 2>\"$HOME/said\"; exec cat",
            env!("CARGO_BIN_EXE_oms")
        );
        let dir = dir.display().to_string();
        tmux(&["new-window", "-t", "=repo:", "-c", &dir, &script]);
    };
    let other = rig.home.join("other");
    fs::create_dir(&other).unwrap();
    beside(&other, "");
    eventually("the terminal goes there", || shown() == "other 1\nrepo 0\n");
    eventually("a second pi", || opened().lines().count() == 2);

    // The other terminals on that session leave, and none that shows another one.
    let mut tablet = desk.open("tablet", "--session repo");
    eventually("it shows repo", || shown() == "other 1\nrepo 1\n");
    let mut phone = desk.open("phone", "--session repo");
    eventually("both do", || shown() == "other 1\nrepo 2\n");
    beside(&rig.repo, "--takeover");
    leaves(&mut tablet);
    assert_eq!(shown(), "other 1\nrepo 1\n");
    beside(&other, "--takeover");
    leaves(&mut first);
    eventually("the phone has it", || shown() == "other 1\nrepo 0\n");
    tmux(&["kill-session", "-t", "=other"]);
    leaves(&mut phone);

    let again = desk.open("again", "");
    eventually("it returns", || shown() == "repo 1\n");
    beside(&rig.repo, "--view");
    eventually("that is refused", || rig.read("said").contains("read-only"));
    assert_eq!(tmux(&["list-clients", "-F", "#{client_readonly}"]), "0\n");
    // Pi ends and the shell stays: the next one gets a Pi.
    let pid = opened().split(' ').next().unwrap().to_string();
    assert!(Command::new("kill").arg(&pid).status().unwrap().success());
    eventually("pi is gone", || !alive(&pid));
    let next = desk.open("next", "");
    eventually("a new pi", || opened().contains(" next pi"));
    eventually("it is shown", || shown() == "repo 1\nrepo+2 1\n");
    [again, next].into_iter().for_each(close);
}

/// A tmux server of this test only, gone with it.
pub struct Tmux {
    tmp: String,
    server: &'static str,
}

impl Tmux {
    pub fn run(&self, args: &[&str]) -> String {
        let out = Command::new("tmux")
            .args(["-u", "-L", self.server])
            .args(args)
            .env("TMUX_TMPDIR", &self.tmp)
            // A new window takes this from here, and must not find the real programs.
            .env("PATH", format!("{}/bin:/usr/bin:/bin", self.tmp))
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
        .env("PATH", "/usr/bin:/bin")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        eprintln!("skipped: no tmux here");
        return;
    }
    let rig = Rig::new();
    let tmux = Tmux {
        tmp: rig.home.display().to_string(),
        server: "oms-pane-test",
    };
    let socket = rig.home.join("pane.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let status = rig.home.join("status");
    let command = format!(
        "{} pane {}; echo $? >{}",
        env!("CARGO_BIN_EXE_oms"),
        socket.display(),
        status.display()
    );
    let made = Command::new("tmux")
        .args(["-L", "oms-pane-test", "new-session", "-d", "-s", "pane"])
        .args(["-x", "80", "-y", "24", &command])
        .env("TMUX_TMPDIR", &tmux.tmp)
        .env("PATH", format!("{}/bin:/usr/bin:/bin", tmux.tmp))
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
        let mut child = Command::new(env!("CARGO_BIN_EXE_oms"))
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

#[test]
fn project_actions_stay_with_their_checkout_when_linked() {
    let rig = Rig::new();
    let mut c = rig.serve();
    let sub = rig.repo.join("pkg");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("a.txt"), "hello\n").unwrap();
    let result = c.finish(
        "FAKE=edit",
        serde_json::json!({"action":"delegate","mode":"write","provider":"codex","cwd":sub}),
    );
    assert_eq!(result["status"], "succeeded", "{result}");
    // A branch change can remove a nested directory while a patch is pending.
    fs::remove_file(sub.join("a.txt")).unwrap();
    fs::remove_dir(&sub).unwrap();
    let sibling = rig.home.join("other/repo");
    let tree = rig.home.join("tree");
    let s = sibling.to_str().unwrap();
    let t = tree.to_str().unwrap();
    rig.git(&["clone", "-q", ".", s]);
    rig.git(&["worktree", "add", "-q", "--detach", t, "HEAD"]);
    fs::write(tree.join("new"), "local").unwrap();
    let rows = rig.json(&[
        "projects", "--with", s, "--with", t, "--with", "absent", "--with", s,
    ]);
    let all = rows.as_array().unwrap();
    assert_eq!(all.len(), 4, "{rows}");
    let current = all.iter().find(|r| r["current"] == true).unwrap();
    assert_eq!(current["actions"][0]["id"], result["id"]);
    assert_eq!(current["actions"][0]["next"], "review patch");
    assert_eq!(
        all.iter()
            .filter(|r| r["checkout_error"].is_string())
            .count(),
        1
    );
    assert_eq!(
        all.iter().find(|r| r["root"] == t).unwrap()["checkout"]["untracked"],
        1
    );
    assert!(
        all.iter()
            .filter(|r| r["current"] != true)
            .all(|r| r["actions"].as_array().is_none_or(Vec::is_empty))
    );
    // Explicit paths are canonicalized. The current checkout and session
    // must still match when reached via an alias, not the same-named clone.
    let alias = rig.home.join("alias");
    std::os::unix::fs::symlink(&rig.repo, &alias).unwrap();
    let via_alias = c
        .call(
            "projects.overview",
            serde_json::json!({
                "cwd":alias, "with":[s, t, rig.repo],
                "sessions":[{"name":"here", "directory":alias, "terminals":1, "used_at":12}]
            }),
        )
        .unwrap();
    let linked = via_alias["projects"].as_array().unwrap();
    assert_eq!(linked.len(), 3);
    let here = linked
        .iter()
        .find(|p| p["root"] == rig.repo.to_str().unwrap())
        .unwrap();
    assert_eq!(here["current"], true, "{via_alias}");
    assert_eq!(here["sessions"][0]["name"], "here");
    assert_eq!(here["actions"][0]["id"], result["id"]);
    assert!(
        linked
            .iter()
            .filter(|p| p["current"] != true)
            .all(|p| p["sessions"].as_array().is_none_or(Vec::is_empty))
    );
    let scope = c.call("providers.list", serde_json::json!({})).unwrap();
    assert!(
        scope["scope"]
            .as_str()
            .unwrap()
            .contains("covers workers only")
    );
}

#[test]
fn new_pi_with_resource_limits_needs_xdg_runtime_dir_while_attach_still_works() {
    let Some(mut desk) = Desk::new() else { return };
    desk.rig.config("[resources]\ncpus = 2\nthreads = 2\n");
    desk.rig.env.retain(|(name, _)| name != "XDG_RUNTIME_DIR");

    let said = desk.refused("exec $oms --inside --expected-limits stale");
    assert!(said.contains("resource limits changed"), "{said}");
    let said = desk.refused("exec $oms");
    assert!(said.contains("XDG_RUNTIME_DIR"), "{said}");
    assert!(desk.shown().is_empty(), "{}", desk.shown());

    desk.tmux.run(&["new-session", "-ds", "existing", "cat"]);
    assert_eq!(desk.shown(), "existing 0\n");
    let attached = desk.open("attach", "--session existing");
    eventually("attaches to existing session", || {
        desk.shown() == "existing 1\n"
    });
    assert!(desk.opened().is_empty(), "{}", desk.opened());
    close(attached);
}
