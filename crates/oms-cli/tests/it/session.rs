//! Pi and the CLIs in the user's terminal, kept alive by tmux.
use crate::rig::{Rig, alive, eventually};
use std::{
    fs,
    process::{Child, Command, Stdio},
};

#[test]
fn closing_the_terminal_ends_nothing_and_the_next_start_returns() {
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
    let shim = "#!/bin/sh\necho \"$$ $MARK ${0##*/} ${CODEX_HOME##*/}\" >>\"$HOME/opened\"\nexec sleep 60\n";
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
    let open = |mark: &str, args: &str| -> Child {
        let binary = env!("CARGO_BIN_EXE_oms-v2");
        let plain = rig.command();
        let mut terminal = Command::new("script");
        terminal
            .args(["-qec", &format!("exec {binary} {args}"), "/dev/null"])
            .env_clear()
            .envs(plain.get_envs().filter_map(|(k, v)| Some((k, v?))))
            .env("MARK", mark)
            .current_dir(&rig.repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        terminal.spawn().unwrap()
    };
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
    close(first);
    eventually("the terminal is gone", || shown() == "repo 0\n");
    assert!(alive(&pid));

    let again = open("two", "");
    eventually("the same session is back", || shown() == "repo 1\n");
    assert_eq!(opened().lines().count(), 1, "{}", opened());
    // While it is shown, another terminal gets a session of its own, with the
    // environment of that terminal and not the one the server began with.
    let beside = open("three", "");
    eventually("a second pi", || opened().contains(" three pi"));
    let account = open("four", "cli codex-work");
    eventually("the account", || {
        opened().contains(" four codex codex-work")
    });
    eventually("all are shown", || {
        shown() == "repo 1\nrepo+2 1\nrepo@codex-work 1\n"
    });
    [again, beside, account].into_iter().for_each(close);
    tmux(&["kill-server"]);
    eventually("pi ends with its session", || !alive(&pid));
}
