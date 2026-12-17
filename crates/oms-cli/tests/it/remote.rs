//! Commands on another machine, which is a directory behind a stand-in for `ssh`.
use crate::rig::{Rig, alive, eventually};
use serde_json::Value;
use std::{fs, os::unix::fs::symlink, path::Path, process::Output};

fn rig() -> Rig {
    let rig = Rig::new();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/ssh.sh");
    symlink(fs::canonicalize(fake).unwrap(), rig.home.join("bin/ssh")).unwrap();
    rig.config("[machines.lab]\nhost = \"lab.invalid\"\nsetup = \"export FROM_SETUP=yes\"");
    rig
}
fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into()
}
fn connections(rig: &Rig) -> usize {
    rig.read("ssh-calls").lines().count()
}
/// The directory there, as the first line on stderr names it.
fn place(o: &Output) -> String {
    let text = err(o);
    let line = text.lines().find(|l| l.contains(", in ")).unwrap();
    line.rsplit_once(", in ")
        .unwrap()
        .1
        .trim_end_matches(']')
        .into()
}

#[test]
fn a_command_runs_on_the_files_as_they_are_here_and_leaves_them_alone() {
    let rig = rig();
    rig.git(&["config", "core.excludesFile", "/dev/null"]);
    fs::create_dir(rig.repo.join("sub")).unwrap();
    fs::write(rig.repo.join("sub/new.txt"), "new\n").unwrap();
    fs::write(rig.repo.join("a.txt"), "changed\n").unwrap();
    fs::write(rig.repo.join(".env"), "KEY=1\n").unwrap();
    let before = rig.git(&["status", "--porcelain"]);
    let script = "cat ../a.txt new.txt; ls -A ..; echo $FROM_SETUP; echo bad >&2; exit 3";
    let run = |script: &str| {
        let mut on = rig.command();
        on.args(["on", "lab", "--", script]);
        on.current_dir(rig.repo.join("sub")).output().unwrap()
    };
    let first = run(script);
    assert_eq!(first.status.code(), Some(3), "{first:?}");
    assert_eq!(out(&first), "changed\nnew\n.git\na.txt\nsub\nyes\nbad\n");
    let said = err(&first);
    assert!(said.contains("[stays here: .env]"), "{said}");
    assert!(said.contains("with your 2 changed files"), "{said}");
    assert!(
        said.contains("ended after") && said.contains("exit code 3"),
        "{said}"
    );
    assert_eq!(rig.git(&["status", "--porcelain"]), before);
    let calls = rig.read("ssh-calls");
    assert_eq!(
        calls.lines().count(),
        3,
        "a look, the code, the command: {calls}"
    );
    for option in [
        "BatchMode=yes",
        "ControlPath=none",
        "RemoteCommand=none",
        "-- lab.invalid",
    ] {
        assert!(calls.contains(option), "{option}");
    }

    // The same files again: one connection, the same directory, and what the last
    // command left there.
    let again = run("touch made; echo two");
    assert_eq!((out(&again), connections(&rig)), ("two\n".into(), 4));
    assert_eq!(place(&again), place(&first));
    // A command changed a file of the project there: the next one gets a clean copy.
    run("echo spoilt > ../a.txt");
    let clean = run("cat ../a.txt");
    assert_eq!(out(&clean), "changed\n");
    assert_ne!(place(&clean), place(&first));

    // Nothing differs: the commit itself goes there.
    fs::remove_file(rig.repo.join("sub/new.txt")).unwrap();
    rig.git(&["checkout", "-q", "a.txt"]);
    let plain = run("git rev-parse HEAD; cat ../a.txt");
    assert_eq!(
        out(&plain),
        format!("{}hello\n", rig.git(&["rev-parse", "HEAD"]))
    );
    assert!(!err(&plain).contains("changed file"), "{plain:?}");
    // Several words are a program's own arguments.
    let words = rig.cli(&["on", "lab", "--", "printf", "%s|", "a b", "$HOME", "it's"]);
    assert_eq!(out(&words), "a b|$HOME|it's|");
}

#[test]
fn a_broken_connection_is_taken_up_again_and_nothing_runs_twice() {
    let rig = rig();
    rig.cli(&["on", "lab", "--", "true"]);
    let script =
        "echo x >> ~/times; for i in $(seq 1 400); do echo line $i; done; sleep 1; echo last";
    let want: String = (1..=400).map(|i| format!("line {i}\n")).collect();
    for cut in ["0", "90", "1500"] {
        let _ = fs::remove_file(rig.home.join("far/times"));
        rig.put("far.cut", cut);
        let got = rig.cli(&["on", "lab", "--", script]);
        assert!(got.status.success(), "{cut}: {got:?}");
        assert_eq!(out(&got), format!("{want}last\n"), "{cut}");
        assert!(err(&got).contains("looking again"), "{got:?}");
        assert_eq!(rig.read("far/times"), "x\n", "{cut}");
    }

    // This side ends; the command goes on, and can be found and followed again.
    let mut here = rig.command();
    here.args([
        "on",
        "lab",
        "--",
        "echo $$ > ~/pid; until [ -e ~/go ]; do sleep 0.1; done; echo done",
    ]);
    let mut here = here.spawn().unwrap();
    eventually("it runs", || !rig.read("far/pid").is_empty());
    let live = || rig.json(&["machines"])["running"].clone();
    eventually("it is known", || {
        live()[0]["progress"]["state"] == "running"
    });
    let id = live()[0]["id"].as_str().unwrap().to_string();
    here.kill().unwrap();
    here.wait().unwrap();
    assert!(alive(rig.read("far/pid").trim()));
    rig.put("far/go", "");
    let found = rig.cli(&["attach", &id]);
    assert_eq!(
        (out(&found), found.status.code()),
        ("done\n".into(), Some(0))
    );
    assert_eq!(live(), serde_json::json!([]));
}

#[test]
fn a_command_is_ended_when_asked_and_its_files_are_brought() {
    let rig = rig();
    let script =
        "mkdir -p out/deep; echo 1 > 'out/a b.json'; echo 2 > out/deep/c.json; echo 3 > out/no.txt";
    let made = rig.cli(&["on", "lab", "--", script]);
    let text = err(&made);
    let id = text
        .lines()
        .find_map(|l| l.strip_prefix('[')?.split(' ').next());
    let id = id.unwrap();
    let got = rig.cli(&["attach", id, "--get", "out/**/*.json"]);
    assert!(got.status.success(), "{got:?}");
    let to = out(&got);
    let read = |name: &str| fs::read_to_string(Path::new(to.trim()).join(name));
    assert_eq!(read("out/a b.json").unwrap(), "1\n", "{got:?}");
    assert_eq!(read("out/deep/c.json").unwrap(), "2\n");
    assert!(read("out/no.txt").is_err());
    let none = rig.cli(&["attach", id, "--get", "nothing*"]);
    assert!(err(&none).contains("nothing there matches"), "{none:?}");

    let mut waits = rig.command();
    waits.args(["on", "lab", "--", "echo $$ > ~/pid; sleep 600"]);
    let mut waits = waits.spawn().unwrap();
    eventually("it runs", || !rig.read("far/pid").is_empty());
    let id = rig.json(&["machines"])["running"][0]["id"].clone();
    let ended = rig.cli(&["attach", id.as_str().unwrap(), "--stop"]);
    assert_eq!(ended.status.code(), Some(143), "{ended:?}");
    assert_eq!(waits.wait().unwrap().code(), Some(143));
    assert!(!alive(rig.read("far/pid").trim()));

    // Killed from outside, it leaves no exit code, and nobody calls that a success.
    let gone = rig.cli(&[
        "on",
        "lab",
        "--",
        "kill -9 -- -$(ps -o pgid= $$ | tr -d ' ')",
    ]);
    assert!(!gone.status.success());
    assert!(err(&gone).contains("left no exit code"), "{gone:?}");
}

#[test]
fn only_machines_that_may_be_used_are_reached() {
    let rig = rig();
    rig.config(
        "[machines.lab]\nrole = \"slurm-login\"\nscheduler = \"slurm\"\n[machines.off]\nenabled = false\n\
         [machines.old]\nuntil = \"2020-01-31\"\n[projects.repo]\nbenchmark = \"lab\"",
    );
    for (name, why) in [
        ("off", "switched off"),
        ("old", "ended on 2020-01-31"),
        ("other", "no machine `other`; there are lab, off, old"),
    ] {
        let no = rig.cli(&["on", name, "--", "true"]);
        assert!(!no.status.success() && err(&no).contains(why), "{no:?}");
    }
    fs::write(rig.repo.join(".oms-v2.toml"), "deny_machines = [\"*\"]").unwrap();
    let barred = rig.cli(&["on", "lab", "--", "true"]);
    assert!(err(&barred).contains("keeps its code off"), "{barred:?}");
    fs::remove_file(rig.repo.join(".oms-v2.toml")).unwrap();
    assert_eq!(connections(&rig), 0);

    let state = |name: &str| -> Value {
        let all = rig.json(&["machines"])["machines"].clone();
        let found = all.as_array().unwrap().iter().find(|m| m["name"] == name);
        found.unwrap()["state"].clone()
    };
    assert_eq!(
        (state("lab"), state("off"), state("old")),
        ("registered".into(), "disabled".into(), "expired".into())
    );
    for (said, kind) in [
        ("me@lab: Permission denied (publickey).", "login_required"),
        (
            "ssh: connect to host lab port 22: Connection timed out",
            "unreachable",
        ),
    ] {
        rig.put("far.fail", said);
        let no = rig.cli(&["on", "lab", "--", "true"]);
        assert!(!no.status.success() && err(&no).contains(said), "{no:?}");
        assert_eq!(state("lab"), kind);
    }
    assert_eq!(rig.json(&["machines"])["running"], serde_json::json!([]));
    rig.put("far.fail", "");
    let look = rig.cli(&["machines", "lab"]);
    assert!(out(&look).contains("has git"), "{look:?}");
    assert_eq!(state("lab"), "available");
    assert!(out(&rig.cli(&["machines"])).contains("for benchmark"));

    // A directory of the user's there: said as what it is, and not touched.
    rig.put("far/mine/x", "1");
    let within = rig.cli(&["on", "lab", "--in", "~/mine", "--", "ls"]);
    assert_eq!(out(&within), "x\n", "{within:?}");
    assert!(
        err(&within).contains("no git repository there, in"),
        "{within:?}"
    );
    let nowhere = rig.cli(&["on", "lab", "--in", "/nowhere", "--", "ls"]);
    assert!(
        err(&nowhere).contains("no directory /nowhere"),
        "{nowhere:?}"
    );
}
