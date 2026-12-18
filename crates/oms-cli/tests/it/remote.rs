//! Commands on another machine, which is a directory behind a stand-in for `ssh`.
use crate::{
    rig::{Rig, alive, eventually},
    workers::{contract, keys, names},
};
use serde_json::{Value, json};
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
fn the_code_goes_to_that_machine_only() {
    let rig = rig();
    // A submodule with a commit that its own origin does not have.
    let origin = rig.home.join("origin.git").display().to_string();
    rig.git(&["init", "-q", "--bare", &origin]);
    rig.git(&["clone", "-q", &origin, "sub"]);
    let inner = [
        "-C",
        "sub",
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
    ];
    rig.git(
        &[
            &inner[..],
            &["commit", "-q", "--allow-empty", "-m", "private"],
        ]
        .concat(),
    );
    let url = [
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        &origin,
        "sub",
    ];
    rig.git(&url);
    rig.git(&["config", "push.recurseSubmodules", "on-demand"]);
    rig.git(&["config", "push.gpgSign", "true"]);
    rig.git(&["config", "push.pushOption", "x"]);
    rig.put("repo/prod.env", "KEY=1");
    // Three starts at once need the same commit, and one sends it.
    let starts: Vec<_> = (0..3)
        .map(|_| {
            let mut on = rig.command();
            on.args(["on", "lab", "--", "ls"]);
            on.stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            on.spawn().unwrap()
        })
        .collect();
    for start in starts {
        let done = start.wait_with_output().unwrap();
        assert!(done.status.success(), "{done:?}");
        assert!(!out(&done).contains("prod.env"), "{done:?}");
        assert!(
            err(&done).contains("submodules arrive empty: sub"),
            "{done:?}"
        );
    }
    assert_eq!(rig.git(&["-C", &origin, "for-each-ref"]), "");
}

#[test]
fn a_broken_connection_is_taken_up_again_and_nothing_runs_twice() {
    let rig = rig();
    rig.cli(&["on", "lab", "--", "true"]);
    let script =
        "echo x >> ~/times; for i in $(seq 1 400); do echo line $i; done; sleep 1; echo last";
    let want: String = (1..=400).map(|i| format!("line {i}\n")).collect();
    // Cut before the first word, it may have started or not. It says which is true.
    rig.put("far.cut", "0");
    let maybe = rig.cli(&["on", "lab", "--", "echo x >> ~/times"]);
    let never = err(&maybe).contains("it never started there");
    assert_eq!(rig.read("far/times"), if never { "" } else { "x\n" });
    assert_ne!(maybe.status.success(), never, "{maybe:?}");
    // Before the first word about it, in the middle of one, and of the output.
    for cut in ["40", "90", "1500"] {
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
    assert!(
        err(&none).contains("nothing there matches nothing*"),
        "{none:?}"
    );

    let mut waits = rig.command();
    // `timeout` takes its command into a process group of its own.
    let script = "echo $$ > ~/pid; timeout 600 sh -c 'echo $$ > ~/inner; sleep 600; true'";
    waits.args(["on", "lab", "--", script]);
    let mut waits = waits.spawn().unwrap();
    eventually("it runs", || !rig.read("far/inner").is_empty());
    let record = rig.json(&["machines"])["running"][0].clone();
    let id = record["id"].as_str().unwrap();
    let ended = rig.cli(&["attach", id, "--stop"]);
    assert_eq!(ended.status.code(), Some(143), "{ended:?}");
    assert_eq!(waits.wait().unwrap().code(), Some(143));
    for pid in ["far/pid", "far/inner"] {
        assert!(!alive(rig.read(pid).trim()), "{pid}");
    }

    // A number that now belongs to somebody else gets no signal.
    let mut other = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let place = record["place"].as_str().unwrap();
    let run = format!("far/.oms-v2/{place}/runs/{id}");
    fs::remove_file(rig.home.join(&run).join("exit")).unwrap();
    fs::remove_file(rig.home.join(&run).join("stopped")).unwrap();
    rig.put(&format!("{run}/pid"), &format!("{} 1\n", other.id()));
    let gone = rig.cli(&["attach", id, "--stop"]);
    assert!(err(&gone).contains("left no exit code"), "{gone:?}");
    assert!(alive(&other.id().to_string()));
    other.kill().unwrap();
    other.wait().unwrap();

    // A file system without locks, and a login file that eats the start of the script.
    let flock = rig.home.join("far/bin/flock");
    rig.put("far/bin/flock", "#!/bin/sh\nexit 69\n");
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(&flock, mode).unwrap();
    assert!(rig.cli(&["on", "lab", "--", "true"]).status.success());
    rig.put("far.eats", "30");
    let eaten = rig.cli(&["on", "lab", "--", "echo x >> ~/eaten"]);
    assert!(
        err(&eaten).contains("reads what is meant for OMS"),
        "{eaten:?}"
    );
    assert_eq!(rig.read("far/eaten"), "");
    assert!(!err(&eaten).contains("nobody can tell"), "{eaten:?}");
    fs::remove_file(rig.home.join("far.eats")).unwrap();

    // Login files that end the shell, or start another one, are no success.
    rig.put("far/.bash_profile", "exit 0\n");
    let unreached = rig.cli(&["on", "lab", "--", "echo hi"]);
    assert_eq!(unreached.status.code(), Some(126));
    assert!(out(&unreached).contains("login files"), "{unreached:?}");
    fs::remove_file(rig.home.join("far/.bash_profile")).unwrap();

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
    // Whatever keeps it from getting in is not tried for long.
    rig.put("far.fail", "Bad configuration option: foo");
    let before = connections(&rig);
    let no = rig.cli(&["on", "lab", "--", "true"]);
    assert!(
        err(&no).contains("nobody can tell whether it runs"),
        "{no:?}"
    );
    assert_eq!(connections(&rig) - before, 3);
    let id = rig.json(&["machines"])["running"][0]["id"].clone();
    assert!(
        rig.cli(&["attach", id.as_str().unwrap(), "--forget"])
            .status
            .success()
    );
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

fn cluster(rig: &Rig) {
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/slurm.sh");
    let fake = fs::canonicalize(fake).unwrap();
    // Only a login shell finds them, and its files say things too.
    let profile = "PATH=$HOME/modules:$PATH\nexport SQUEUE_FORMAT=%i\necho 101\n[ -n \"$OMS_RUN\" ] || exit\n";
    rig.put("far/.bash_profile", profile);
    fs::create_dir_all(rig.home.join("far/modules")).unwrap();
    fs::create_dir_all(rig.home.join("far/slurm")).unwrap();
    for name in ["sbatch", "squeue", "sacct", "scancel", "scontrol", "sinfo"] {
        symlink(&fake, rig.home.join("far/modules").join(name)).unwrap();
    }
    rig.config(
        "[machines.lab]\nscheduler = \"slurm\"\n[machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4\n\
         [machines.watched]\nhost = \"lab\"\nscheduler = \"slurm\"",
    );
}
/// Sets one line of a job: 1 its state, 2 the reason, 5 the exit code.
fn set(rig: &Rig, job: &str, line: usize, word: &str) {
    let file = rig.home.join("far/slurm").join(job);
    let text = fs::read_to_string(&file).unwrap();
    let mut lines: Vec<_> = text.lines().collect();
    lines[line - 1] = word;
    fs::write(file, lines.join("\n") + "\n").unwrap();
}

#[test]
fn a_job_is_submitted_once_within_the_limits_of_the_user() {
    let rig = rig();
    cluster(&rig);
    let submit = |words: &[&str]| rig.cli(&[&["on", "lab", "--submit"], words].concat());
    let no = rig.cli(&["on", "watched", "--submit", "--", "job.sh"]);
    assert!(
        err(&no).contains("you have not allowed submitting there"),
        "{no:?}"
    );
    assert_eq!(connections(&rig), 0);

    let good = submit(&["--", "--gpus=1", "--time=2:00:00", "job.sh"]);
    assert!(
        out(&good).starts_with("submitted to lab as job 101; `oms-v2 attach m"),
        "{good:?}"
    );
    let calls = rig.read("far/slurm/calls");
    assert!(
        calls.contains("sbatch --parsable --hold --gpus=1"),
        "{calls}"
    );
    assert!(calls.contains("scontrol release 101"), "{calls}");

    let twin = submit(&["--", "--gpus=1", "--time=2:00:00", "job.sh"]);
    assert!(
        err(&twin).contains("the same job was submitted as m"),
        "{twin:?}"
    );
    // Too much together with the first one, too long, and without any limit.
    for (words, why) in [
        (
            &["--gpus=2", "--time=1:00:00"][..],
            "3 GPUs, and max_gpus = 2",
        ),
        (&["--time=1-00:00:00"], "over max_hours = 4"),
        (&["--gpus=1"], "over max_hours = 4"),
    ] {
        let over = submit(&[&["--"], words, &["big.sh"]].concat());
        assert!(
            !over.status.success() && err(&over).contains(why),
            "{over:?}"
        );
    }
    let states = ["102", "103", "104"].map(|id| rig.read(&format!("far/slurm/{id}")));
    assert!(
        states.iter().all(|s| s.starts_with("CANCELLED")),
        "{states:?}"
    );
    assert!(!rig.read("far/slurm/calls").contains("release 102"));
    let wrong = submit(&["--", "--broken", "job.sh"]);
    let text = err(&wrong);
    assert!(
        text.contains("no such partition") && !text.contains("looking again"),
        "{text}"
    );
    // The number that the login files print is the first job, which nobody touched.
    assert!(!rig.read("far/slurm/calls").contains("scancel 101"));
    let slow = submit(&["--", "--slow", "job.sh"]);
    assert!(
        err(&slow).contains("see with squeue whether it is there"),
        "{slow:?}"
    );
    let far = submit(&["--", "--clusters=other", "--time=1:00:00", "far.sh"]);
    assert!(
        err(&far).contains("went to another cluster, other, and was cancelled there\n"),
        "{far:?}"
    );

    // The answer is lost on the way: the job is looked up, not submitted again.
    let before = rig.read("far/slurm/calls").matches("sbatch").count();
    rig.put("far.cut", "60");
    let cut = submit(&["--again", "--", "--time=1:00:00", "job.sh"]);
    assert!(
        cut.status.success() && err(&cut).contains("looking again"),
        "{cut:?}"
    );
    assert_eq!(
        rig.read("far/slurm/calls").matches("sbatch").count(),
        before + 1
    );
    // Nobody can check it: it stays on hold, and is not sent a second time.
    rig.put(
        "far/slurm/fail.squeue",
        "slurm_load_jobs error: Unable to contact slurm controller\n",
    );
    let held = submit(&["--", "--time=3:00:00", "other.sh"]);
    assert!(
        err(&held).contains("is on hold, as nobody could check it"),
        "{held:?}"
    );
    let twin = submit(&["--", "--time=3:00:00", "other.sh"]);
    assert!(
        err(&twin).contains("the same job was submitted as m"),
        "{twin:?}"
    );
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    let calls = rig.read("far/slurm/calls");
    assert_eq!(calls.matches("other.sh").count(), 1);
    // `attach` makes up for the check.
    let records = rig.json(&["machines"])["running"].clone();
    let mut records = records.as_array().unwrap().iter();
    let record = records.find(|r| r["slurm"]["held"] == true).unwrap();
    let job = record["slurm"]["job"].as_str().unwrap();
    assert!(!calls.contains(&format!("release {job}")));
    let mut wait = rig.command();
    let mut wait = wait
        .args(["attach", record["id"].as_str().unwrap()])
        .spawn()
        .unwrap();
    eventually("it is released", || {
        rig.read("far/slurm/calls")
            .contains(&format!("release {job}"))
    });
    wait.kill().unwrap();
    wait.wait().unwrap();

    // Released meanwhile by the user, it runs. A check that comes late ends nothing.
    rig.put("far/slurm/fail.squeue", "no answer\n");
    let held = submit(&["--", "--time=3:59:00", "late.sh"]);
    assert!(err(&held).contains("is on hold"), "{held:?}");
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    let records = rig.json(&["machines"])["running"].clone();
    let mut records = records.as_array().unwrap().iter();
    let record = records.find(|r| r["slurm"]["held"] == true).unwrap();
    let job = record["slurm"]["job"].as_str().unwrap();
    set(&rig, job, 1, "COMPLETED");
    let (text, strict) = (rig.read(".config/oms-v2/config.toml"), "max_hours = 1");
    rig.config(&text.replace("max_hours = 4", strict));
    rig.put(&format!("far/slurm/{job}.gone"), "");
    let late = rig.cli(&["attach", record["id"].as_str().unwrap()]);
    assert_eq!(late.status.code(), Some(0), "{late:?}");
    assert!(
        !rig.read("far/slurm/calls")
            .contains(&format!("scancel {job}"))
    );

    // Another way to Slurm, another account, and a machine whose time is over.
    let words = ["on", "lab", "--", "cd x && sbatch job.sh"];
    assert!(err(&rig.cli(&words)).contains("jobs go there with --submit"));
    let limits = "scheduler = \"slurm\"\n[machines.lab.submit]\nmax_gpus = 2\nmax_hours = 4\n";
    rig.config(&format!("[machines.lab]\n{limits}account = \"mine\""));
    let other = submit(&["--", "--time=1:00:00", "third.sh"]);
    assert!(
        err(&other).contains("not charged to account mine"),
        "{other:?}"
    );
    let before = connections(&rig);
    rig.config(&format!("[machines.lab]\nuntil = \"2020-01-01\"\n{limits}"));
    let late = submit(&["--", "--time=1:00:00", "fourth.sh"]);
    assert!(
        err(&late).contains("its use ended on 2020-01-01"),
        "{late:?}"
    );
    assert_eq!(connections(&rig), before);
}

#[test]
fn a_job_is_followed_to_its_end_and_a_silent_cluster_is_no_failure() {
    let rig = rig();
    cluster(&rig);
    let sent = rig.cli(&[
        "on",
        "lab",
        "--submit",
        "--",
        "--gpus=1",
        "--time=1:00:00",
        "job.sh",
    ]);
    let text = out(&sent);
    let id = text
        .split("attach ")
        .nth(1)
        .unwrap()
        .split('`')
        .next()
        .unwrap();
    let job = || rig.json(&["machines"])["running"][0]["slurm"].clone();
    let wait = || {
        let mut wait = rig.command();
        wait.args(["attach", id, "--every", "1"]);
        wait.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        wait.spawn().unwrap()
    };
    let mut first = wait();
    eventually("it waits", || job()["rows"][0]["reason"] == "Priority");
    set(&rig, "101", 1, "RUNNING");
    eventually("it runs", || job()["state"] == "RUNNING");
    assert_eq!(job()["rows"][0]["gpus"], 1);
    let mut server = rig.serve();
    let shown = json!({"cwd": rig.repo, "refresh": true});
    let shown = server.call("machines.status", shown).unwrap();
    let work = &shown["work"][0];
    let parts = [("machine", &shown["machines"][0]), ("work", work)];
    for (name, part) in parts
        .into_iter()
        .chain([("job", &work["slurm"]["rows"][0])])
    {
        assert_eq!(keys(part), names(&contract()[name]), "{name}");
    }
    assert_eq!(shown["again_secs"], 120);
    drop(server);
    // The cluster does not answer, and later has forgotten the job.
    rig.put(
        "far/slurm/fail.squeue",
        "slurm_load_jobs error: Unable to contact slurm controller\n",
    );
    let looks = || rig.read("far/slurm/calls").matches("squeue").count();
    let before = looks();
    eventually("it asks", || looks() > before);
    assert_eq!(job()["state"], "RUNNING");
    let tree = rig.json(&["machines"])["running"][0]["directory"].clone();
    let log = Path::new(tree.as_str().unwrap()).join("slurm-101.out");
    fs::write(log, "epoch 1\nout of memory\n").unwrap();
    set(&rig, "101", 1, "FAILED");
    set(&rig, "101", 5, "3:0");
    rig.put("far/slurm/101.gone", "");
    fs::remove_file(rig.home.join("far/slurm/fail.squeue")).unwrap();
    // Gone from the queue while the accounting is down: nobody knows how it ended.
    rig.put("far/slurm/fail.sacct", "sacct: error: Connection refused\n");
    first.kill().unwrap();
    first.wait().unwrap();
    let mut blind = wait();
    let before = looks();
    eventually("it looks often", || looks() > before + 4);
    blind.kill().unwrap();
    blind.wait().unwrap();
    let state = job()["state"].clone();
    assert!(state.as_str().unwrap().contains("accounting"), "{state}");
    fs::remove_file(rig.home.join("far/slurm/fail.sacct")).unwrap();
    let done = wait().wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(3), "{done:?}");
    assert!(out(&done).contains("out of memory\n"), "{done:?}");
    assert!(
        out(&done).ends_with(&format!("[{id}: job 101 on lab: FAILED]\n")),
        "{done:?}"
    );
    assert_eq!(rig.json(&["machines"])["running"], serde_json::json!([]));

    // A number from a job that went well, with the code it ran on. The queue's login
    // node and waiting time are no part of it.
    let sent = rig.cli(&[
        "on",
        "lab",
        "--submit",
        "--",
        "--gpus=2",
        "--time=1:00:00",
        "b.sh",
    ]);
    let text = out(&sent);
    let id = text.split("attach ").nth(1).unwrap();
    let id = id.split('`').next().unwrap();
    let file = rig.home.join("far/slurm/102");
    let tree = fs::read_to_string(file).unwrap();
    let log = Path::new(tree.lines().last().unwrap()).join("slurm-102.out");
    fs::write(log, "throughput: 12.5\n").unwrap();
    set(&rig, "102", 1, "COMPLETED");
    let bench = ["bench", "speed", "--metric", "throughput", "--from", id];
    let read = rig.cli(&bench);
    assert!(
        read.status.success() && err(&read).contains("speed 12.5 at"),
        "{read:?}"
    );
    let kept = rig.json(&["bench", "speed"]);
    let kept = &kept[0];
    let of_job = (
        &kept["job"],
        &kept["gpus"],
        &kept["secs"],
        &kept["computer"],
    );
    let want = (json!("102"), json!(2), json!(5), Value::Null);
    assert_eq!(of_job, (&want.0, &want.1, &want.2, &want.3), "{kept}");

    let look = rig.cli(&["machines", "lab"]);
    assert!(
        out(&look).contains("gpu: 2 nodes, 3 of 8 a100 GPUs not in use, limit 1-00:00:00"),
        "{look:?}"
    );
}

/// A program there that comes before the real one.
fn tool(rig: &Rig, name: &str, text: &str) {
    let path = format!("far/bin/{name}");
    rig.put(&path, text);
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    fs::set_permissions(rig.home.join(path), mode).unwrap();
}
fn id(o: &Output) -> String {
    let text = err(o);
    let id = text
        .lines()
        .find_map(|l| l.strip_prefix('[')?.split(' ').next());
    id.unwrap().into()
}
fn copies(rig: &Rig, words: &[&str]) -> Vec<Value> {
    let all = rig.json(&[words, &["--machine", "lab"]].concat());
    all["machines"][0]["copies"].as_array().unwrap().clone()
}
/// The copy that a run used.
fn used_by<'a>(copies: &'a [Value], id: &str) -> &'a Value {
    let runs = |c: &&Value| c["runs"].as_array().unwrap().iter().any(|r| r["id"] == id);
    copies
        .iter()
        .find(runs)
        .unwrap_or_else(|| panic!("{id}: {copies:?}"))
}
fn there(copy: &Value) -> bool {
    Path::new(copy["path"].as_str().unwrap()).exists()
}

#[test]
fn only_copies_that_hold_nothing_of_value_go_and_only_when_asked() {
    let rig = rig();
    cluster(&rig);
    let text = rig.read(".config/oms-v2/config.toml");
    rig.config(&format!("{text}\n[machines.down]\nhost = \"down.invalid\""));
    let timeout = "ssh: connect to host down.invalid port 22: Connection timed out";
    rig.put("far.fail.down.invalid", timeout);
    // Each on code of its own, so each in a copy of its own.
    let code = |n: &str| fs::write(rig.repo.join("a.txt"), n).unwrap();
    code("1\n");
    let result = id(&rig.cli(&["on", "lab", "--", "mkdir out; echo 1 > out/r.json"]));
    // This side went away, and the command ended later: nobody here read its output.
    code("2\n");
    let wait = |name: &str| format!("until [ -e ~/{name} ]; do sleep 0.1; done; echo {name}");
    let mut left = rig.command();
    left.args(["on", "lab", "--", &wait("go2")]);
    let mut left = left.spawn().unwrap();
    let live = || rig.json(&["machines"])["running"].clone();
    eventually("it runs", || live()[0]["progress"]["state"] == "running");
    let unread = live()[0]["id"].as_str().unwrap().to_string();
    left.kill().unwrap();
    left.wait().unwrap();
    rig.put("far/go2", "");
    code("3\n");
    let mut runs = rig.command();
    runs.args(["on", "lab", "--", &wait("go3")]);
    runs.stdout(std::process::Stdio::piped());
    let runs = runs.spawn().unwrap();
    let running = |all: Value| {
        let mut all = all.as_array().unwrap().clone();
        all.retain(|r| r["id"] != unread.as_str() && r["slurm"].is_null());
        all.first().and_then(|r| r["id"].as_str()).map(String::from)
    };
    eventually("it runs too", || running(live()).is_some());
    let running = running(live()).unwrap();
    code("4\n");
    let job = rig.cli(&["on", "lab", "--submit", "--", "--time=1:00:00", "job.sh"]);
    assert!(job.status.success(), "{job:?}");
    let job = rig.json(&["machines"])["running"].clone();
    let job = job
        .as_array()
        .unwrap()
        .iter()
        .find(|r| !r["slurm"].is_null());
    let job = job.unwrap()["id"].as_str().unwrap().to_string();
    code("5\n");
    let clean = id(&rig.cli(&["on", "lab", "--", "cat a.txt"]));
    let all = copies(&rig, &["storage"]);
    let place = Path::new(all[0]["path"].as_str().unwrap())
        .parent()
        .unwrap();
    fs::create_dir_all(place.join("mine")).unwrap();
    fs::write(place.join("mine/notes"), "mine").unwrap();

    let seen = copies(&rig, &["storage", "--size"]);
    assert_eq!(seen.len(), 6, "{seen:?}");
    for (id, stage) in [
        (&result, "read"),
        (&unread, "unread"),
        (&running, "running"),
        (&job, "pending"),
        (&clean, "read"),
    ] {
        let copy = used_by(&seen, id);
        assert_eq!(copy["runs"][0]["stage"], stage, "{id}: {copy}");
        assert!(copy["size_kb"].as_u64().is_some(), "{copy}");
    }
    assert_eq!(used_by(&seen, &result)["differs"], 1);
    assert_eq!(used_by(&seen, &clean)["differs"], 0);
    let shown = out(&rig.cli(&["storage", "--machine", "lab"]));
    assert!(shown.contains("ended, output not read yet"), "{shown}");
    assert!(shown.contains("not made by OMS"), "{shown}");
    // A machine nobody reaches is no machine without copies.
    let down = rig.json(&["storage", "--machine", "down"])["machines"][0].clone();
    assert_eq!(
        (&down["reached"], &down["copies"]),
        (&json!(false), &json!([]))
    );
    assert!(
        down["problem"].as_str().unwrap().contains("timed out"),
        "{down}"
    );
    let said = out(&rig.cli(&["cleanup", "--machine", "down"]));
    assert!(said.contains("down: not reached"), "{said}");

    // A record dropped here after its output was read keeps that said.
    assert!(rig.cli(&["attach", &clean, "--forget"]).status.success());
    // Asked only, nothing goes.
    let plan = copies(&rig, &["cleanup"]);
    let keep = |id: &str| {
        used_by(&plan, id)["keep"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    for (id, why) in [
        (&result, "1 file differs from its commit"),
        (&unread, "was not read yet"),
        (&running, "runs there"),
        (&job, "waits in the queue"),
    ] {
        assert!(keep(id).contains(why), "{id}: {}", keep(id));
    }
    assert_eq!(used_by(&plan, &clean)["keep"], Value::Null);
    let mine = plan.iter().find(|c| c["made_by_oms"] == false).unwrap();
    assert_eq!(mine["keep"], "OMS did not make it");
    assert!(plan.iter().all(there));
    assert!(out(&rig.cli(&["cleanup", "--machine", "lab"])).contains("1 copy may go"));

    let gone = copies(&rig, &["cleanup", "--yes"]);
    let removed: Vec<_> = gone.iter().filter(|c| c["removed"] == true).collect();
    assert_eq!(removed, [used_by(&gone, &clean)]);
    assert!(!there(removed[0]));
    assert!(gone.iter().filter(|c| c["removed"] == false).all(there));
    assert!(place.join("mine/notes").exists());
    let result_file = Path::new(used_by(&gone, &result)["path"].as_str().unwrap());
    assert!(result_file.join("out/r.json").exists());
    // Once read, and once ended, they may go too.
    let read = rig.cli(&["attach", &unread]);
    // The login files of that cluster print a number first.
    assert_eq!(out(&read), "101\ngo2\n", "{read:?}");
    rig.put("far/go3", "");
    let ran = runs.wait_with_output().unwrap();
    assert!(out(&ran).ends_with("go3\n"), "{ran:?}");
    let gone = copies(&rig, &["cleanup", "--yes"]);
    let removed: Vec<_> = gone.iter().filter(|c| c["removed"] == true).collect();
    assert_eq!(removed.len(), 2, "{gone:?}");
    assert!(
        [&unread, &running]
            .iter()
            .all(|id| !there(used_by(&gone, id)))
    );
    assert_eq!(gone.iter().filter(|c| there(c)).count(), 3);

    // What Git ignores, such as a build cache, stays for the next run of that code.
    fs::write(rig.repo.join(".gitignore"), "cache/\n").unwrap();
    let cached = |script: &str| id(&rig.cli(&["on", "lab", "--", script]));
    let first = cached("mkdir -p cache; echo 1 >> cache/x");
    let second = cached("cat cache/x");
    let seen = copies(&rig, &["cleanup", "--size"]);
    let copy = used_by(&seen, &first);
    assert_eq!(copy, used_by(&seen, &second));
    assert_eq!((&copy["differs"], &copy["ignored"]), (&json!(0), &json!(1)));
    assert_eq!(copy["keep"], "only ignored files (caches or results)");
    assert!(copy["size_kb"].as_u64().is_some(), "{copy}");
}

#[test]
fn a_start_and_a_cleanup_never_take_the_same_copy() {
    let rig = rig();
    let first = rig.cli(&["on", "lab", "--", "true"]);
    assert!(first.status.success());
    // The next start takes that copy and stops before its run says so.
    tool(
        &rig,
        "mkdir",
        "#!/bin/sh\ncase $* in */runs/*) [ ! -e ~/pause ] || { : >~/paused; until [ -e ~/go ]; do sleep 0.05; done; } ;; esac\nPATH=${PATH#*:} exec mkdir \"$@\"\n",
    );
    rig.put("far/pause", "");
    let mut start = rig.command();
    start.args(["on", "lab", "--", "git rev-parse HEAD; pwd -P"]);
    start.stdout(std::process::Stdio::piped());
    let start = start.spawn().unwrap();
    eventually("the start holds its copy", || {
        rig.home.join("far/paused").exists()
    });
    let mut cleanup = rig.command();
    cleanup.args(["cleanup", "--yes", "--machine", "lab"]);
    cleanup.stderr(std::process::Stdio::piped());
    let mut cleanup = cleanup.spawn().unwrap();
    let said = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let reader = {
        let (said, from) = (said.clone(), cleanup.stderr.take().unwrap());
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(from).lines() {
                *said.lock().unwrap() += &(line.unwrap() + "\n");
            }
        })
    };
    eventually("the cleanup waits", || {
        said.lock().unwrap().contains("waits for a start")
    });
    rig.put("far/go", "");
    let ran = start.wait_with_output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    assert!(cleanup.wait().unwrap().success());
    reader.join().unwrap();
    let lines: Vec<_> = out(&ran).lines().map(String::from).collect();
    assert_eq!(lines[0], rig.git(&["rev-parse", "HEAD"]).trim());
    let copy = copies(&rig, &["storage"]);
    assert_eq!(copy.len(), 1);
    assert_eq!(copy[0]["path"], lines[1]);
    assert_eq!(copy[0]["runs"].as_array().unwrap().len(), 2);
    // Where no lock can be taken, nothing goes.
    tool(&rig, "flock", "#!/bin/sh\nexit 69\n");
    let kept = copies(&rig, &["cleanup", "--yes"]);
    assert!(
        kept[0]["keep"].as_str().unwrap().contains("no locks"),
        "{kept:?}"
    );
    assert!(there(&kept[0]));
    fs::remove_file(rig.home.join("far/bin/flock")).unwrap();
    let gone = copies(&rig, &["cleanup", "--yes"]);
    assert!(gone[0]["removed"] == true && !there(&gone[0]), "{gone:?}");
}

#[test]
fn a_full_disk_stops_a_start_before_it_leaves_anything_half_made() {
    let rig = rig();
    assert!(rig.cli(&["on", "lab", "--", "true"]).status.success());
    let trees = || {
        let all = fs::read_dir(rig.home.join("far/.oms-v2")).unwrap();
        let all = all.flat_map(|p| fs::read_dir(p.unwrap().path().join("trees")).unwrap());
        let mut names: Vec<_> = all.map(|t| t.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let uses = || {
        let all = fs::read_dir(rig.home.join("far/.oms-v2")).unwrap();
        let all = all.flat_map(|p| fs::read_dir(p.unwrap().path().join("runs")).unwrap());
        all.filter(|r| r.as_ref().unwrap().path().join("tree").exists())
            .count()
    };
    let before = (trees(), uses());
    fs::write(rig.repo.join("a.txt"), "new\n").unwrap();
    let run = || rig.cli(&["on", "lab", "--", "echo ran >> ~/ran"]);
    tool(
        &rig,
        "df",
        "#!/bin/sh\nprintf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\nfake 100 100 0 100%% /\\n'\n",
    );
    let full = run();
    assert!(
        !full.status.success() && err(&full).contains("the disk there is full"),
        "{full:?}"
    );
    assert_eq!((trees(), uses()), before);
    fs::remove_file(rig.home.join("far/bin/df")).unwrap();
    // The disk fills up in the middle of a copy.
    tool(
        &rig,
        "git",
        "#!/bin/sh\ncase $* in *'worktree add'*) eval \"t=\\${$(($# - 1))}\"; mkdir -p \"$t\"; echo half >\"$t/half\"; echo 'fatal: No space left on device' >&2; exit 128 ;; esac\nPATH=${PATH#*:} exec git \"$@\"\n",
    );
    let broken = run();
    assert!(
        err(&broken).contains("No space left on device"),
        "{broken:?}"
    );
    assert_eq!((trees(), uses()), before);
    fs::remove_file(rig.home.join("far/bin/git")).unwrap();
    // And once the copy is made: the run that named it lets it go again.
    tool(
        &rig,
        "mkdir",
        "#!/bin/sh\ncase $* in */trees/*) echo 'mkdir: No space left on device' >&2; exit 1 ;; esac\nPATH=${PATH#*:} exec mkdir \"$@\"\n",
    );
    let unentered = run();
    assert!(err(&unentered).contains("cannot enter"), "{unentered:?}");
    assert_eq!(uses(), before.1);
    fs::remove_file(rig.home.join("far/bin/mkdir")).unwrap();
    assert_eq!(rig.read("far/ran"), "");
    assert!(run().status.success());
    assert_eq!((trees().len(), rig.read("far/ran")), (2, "ran\n".into()));
}

#[test]
fn no_run_takes_a_copy_while_anything_of_an_earlier_one_there_may_matter() {
    let rig = rig();
    // Settings that hide new files from `git status` hide no result.
    rig.put("far/.gitconfig", "[status]\n\tshowUntrackedFiles = no\n");
    let first = rig.cli(&["on", "lab", "--", "echo 1 > result"]);
    let next = rig.cli(&["on", "lab", "--", "true"]);
    assert_ne!(place(&first), place(&next));
    let plan = copies(&rig, &["cleanup", "--yes"]);
    let kept = used_by(&plan, &id(&first));
    assert!(there(kept) && kept["differs"] == 1, "{kept}");
    assert!(!there(used_by(&plan, &id(&next))), "{plan:?}");

    // Nobody here has read what this one said: the next run gets another copy.
    let mut left = rig.command();
    left.args([
        "on",
        "lab",
        "--",
        "until [ -e ~/go ]; do sleep 0.1; done; echo said",
    ]);
    let mut left = left.spawn().unwrap();
    let live = || rig.json(&["machines"])["running"].clone();
    eventually("it runs", || live()[0]["progress"]["state"] == "running");
    let record = live()[0].clone();
    left.kill().unwrap();
    left.wait().unwrap();
    rig.put("far/go", "");
    let (unread, dir) = (record["id"].as_str().unwrap(), record["directory"].clone());
    let exit = format!(
        "far/.oms-v2/{}/runs/{unread}/exit",
        record["place"].as_str().unwrap()
    );
    eventually("it ends there", || rig.home.join(&exit).exists());
    let after = rig.cli(&["on", "lab", "--", "true"]);
    assert_ne!(json!(place(&after)), dir);
    assert_eq!(out(&rig.cli(&["attach", unread])), "said\n");

    // A command in a directory that is a link to a copy uses that copy.
    symlink(dir.as_str().unwrap(), rig.home.join("far/link")).unwrap();
    let mut within = rig.command();
    within.args([
        "on",
        "lab",
        "--in",
        "~/link",
        "--",
        "until [ -e ~/go2 ]; do sleep 0.1; done",
    ]);
    let within = within.spawn().unwrap();
    eventually("it runs within", || {
        live()[0]["progress"]["state"] == "running"
    });
    let plan = copies(&rig, &["cleanup", "--yes"]);
    let copy = plan.iter().find(|c| c["path"] == dir).unwrap();
    assert!(
        there(copy) && copy["keep"].as_str().unwrap().ends_with("runs there"),
        "{copy}"
    );
    rig.put("far/go2", "");
    assert!(within.wait_with_output().unwrap().status.success());

    // A run forgotten here long ago no longer vouches for what it left.
    fs::write(rig.repo.join("a.txt"), "old\n").unwrap();
    let old = id(&rig.cli(&["on", "lab", "--", "true"]));
    assert!(rig.cli(&["attach", &old, "--forget"]).status.success());
    let offered = || copies(&rig, &["cleanup"]);
    assert_eq!(used_by(&offered(), &old)["keep"], Value::Null);
    let mark = rig
        .home
        .join(format!(".local/state/oms-v2/remote/{old}.read"));
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(91 * 86_400);
    fs::File::options()
        .write(true)
        .open(&mark)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    let kept = offered();
    let kept = used_by(&kept, &old)["keep"].clone();
    assert!(
        kept.as_str().unwrap().starts_with("nobody here can tell"),
        "{kept}"
    );
}
