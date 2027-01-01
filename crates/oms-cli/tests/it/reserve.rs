//! GPUs, processors and memory that a command has for itself: beside a stand-in for
//! `nvidia-smi`, with programs that only say that they compute.
use crate::rig::{Rig, eventually};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::symlink,
    path::Path,
    process::{Child, Output, Stdio},
};

/// `smi/cards` has a line `ID|NAME|TOTAL MB|MB used by nobody` for each card, `smi/prog/PID`
/// has `ID MB` of a program. `smi/calls` counts the questions, which take a while: two
/// that ask at once get the same answer.
const SMI: &str = r#"#!/bin/bash
S='HOME/smi'
echo "$*" >>"$S/calls"
[ ! -e "$S/fail" ] || { cat "$S/fail"; exit 18; }
programs() {
	for f in "$S"/prog/*; do
		[ -d "/proc/${f##*/}" ] && read -r card mb <"$f" && echo "$card, ${f##*/}, $mb"
	done
}
case $* in
*query-gpu=uuid,name*)
	sleep 0.2
	while IFS='|' read -r id name total used; do
		[ "$total" != - ] || { echo "$id, $name, [N/A], [N/A], 0, 1.0, [N/A]"; continue; }
		while IFS=', ' read -r card _ mb; do [ "$card" != "$id" ] || used=$((used + mb)); done < <(programs)
		echo "$id, $name, $total, $used, 0, 1.0, $((total - used))"
	done <"$S/cards" ;;
*query-compute-apps*) [ ! -e "$S/unlisted" ] && programs ;;
*mig.mode*) cat "$S/mig" 2>/dev/null ;;
*) echo 'CUDA Version: 13.0' ;;
esac
"#;

/// `gpu NAME MB`: computes on its first card until `smi/go-NAME` is there, and
/// a moment more.
const GPU: &str = r#"#!/bin/bash
S='HOME/smi'
[ "$2" = 0 ] || echo "${CUDA_VISIBLE_DEVICES%%,*} $2" >"$S/prog/$$"
echo "begin $1 ${CUDA_VISIBLE_DEVICES-none}" >>"$S/log"
for ((i = 0; i < 600; i++)); do [ ! -e "$S/go-$1" ] || break; sleep 0.1; done
sleep 0.2
rm -f "$S/prog/$$"
echo "end $1" >>"$S/log"
"#;

const ONE: &str = "GPU-a|Fake RTX 6000|24000|0\n";
const TWO: &str = "GPU-a|Fake RTX 6000|24000|0\nGPU-b|Fake RTX 6000|24000|0\n";

/// A computer with these cards; `lab` is another one with the same.
fn rig(cards: &str) -> Rig {
    let rig = Rig::new();
    let ssh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/ssh.sh");
    symlink(fs::canonicalize(ssh).unwrap(), rig.home.join("bin/ssh")).unwrap();
    rig.config("[machines.lab]");
    fs::create_dir_all(rig.home.join("smi/prog")).unwrap();
    rig.put("smi/cards", cards);
    let home = rig.home.display().to_string();
    rig.program("bin/nvidia-smi", &SMI.replace("HOME", &home));
    rig.program("bin/gpu", &GPU.replace("HOME", &home));
    symlink(env!("CARGO_BIN_EXE_oms"), rig.home.join("bin/oms")).unwrap();
    rig
}
fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)
}
/// The words before a command that name what it needs.
fn needs(what: &str) -> impl Iterator<Item = &str> {
    what.split(' ').flat_map(|one| ["--require", one])
}
fn on(rig: &Rig, what: &str, line: &str) -> Child {
    let mut on = rig.command();
    on.args(["on", "lab", "--in", "~"]).args(needs(what));
    let on = on.args(["--", line]);
    let on = on.stdout(Stdio::piped()).stderr(Stdio::piped());
    on.spawn().unwrap()
}
/// A command of this computer; its reservation says that it is of `name`.
fn here(rig: &Rig, name: &str, what: &str, line: &str) -> Child {
    let mut run = rig.command();
    run.arg("reserve").args(needs(what)).args(["--", line]);
    let run = run.env("OMS_RUN", name).stdin(Stdio::null());
    let run = run.stdout(Stdio::piped()).stderr(Stdio::piped());
    run.spawn().unwrap()
}
/// The same with a program of the rig, once that computes.
fn computes(rig: &Rig, name: &str, what: &str, mb: u32) -> Child {
    let run = here(rig, name, what, &format!("gpu {name} {mb}; true"));
    eventually(name, || begun(rig, name));
    run
}
/// The same, once it waits.
fn waits(rig: &Rig, name: &str, what: &str) -> Child {
    let run = here(rig, name, what, &format!("gpu {name} 0"));
    eventually(name, || claim(rig, name).starts_with("waits "));
    run
}
/// What the reservation of a run here says, without its name.
fn claim(rig: &Rig, name: &str) -> String {
    let all = claims(rig, "");
    let of = |c: &String| Some(c.replacen(&format!(" {name} "), " ", 1)).filter(|n| n != c);
    all.iter().find_map(of).unwrap_or_default()
}
/// What ended or refused to begin says, with its exit code.
fn done(child: Child) -> (i32, String) {
    let out = child.wait_with_output().unwrap();
    (out.status.code().unwrap(), text(&out))
}
/// What the reservations of a home say, the earliest first, also of what has ended.
fn claims(rig: &Rig, home: &str) -> Vec<String> {
    let root = rig.home.join(home).join(".local/state/oms-reserved");
    let boots = fs::read_dir(root).into_iter().flatten().flatten();
    let files = boots.flat_map(|boot| fs::read_dir(boot.path()).unwrap().flatten());
    let mut files: Vec<_> = files.map(|f| f.path()).collect();
    files.sort();
    let files = files.iter().filter(|f| !f.ends_with("lock"));
    files
        .map(|f| fs::read_to_string(f).unwrap_or_default().trim().into())
        .collect()
}
fn waiting(rig: &Rig, home: &str) -> usize {
    let all = claims(rig, home);
    all.iter().filter(|c| c.starts_with("waits ")).count()
}
fn begun(rig: &Rig, name: &str) -> bool {
    rig.read("smi/log").contains(&format!("begin {name} "))
}
/// Lets programs of the rig end.
fn go(rig: &Rig, names: &str) {
    for name in names.split(' ') {
        rig.put(&format!("smi/go-{name}"), "");
    }
}
/// Whether the program `first` ended, or began, before `then` began.
fn before(rig: &Rig, first: &str, then: &str) -> bool {
    let log = rig.read("smi/log");
    let at = |what: &str| log.lines().position(|l| l.starts_with(what));
    let (first, then) = (at(first), at(&format!("begin {then} ")));
    first.is_some() && first < then
}
fn kill(pid: &str) {
    let mut kill = std::process::Command::new("kill");
    assert!(kill.args(["-9", pid]).status().unwrap().success(), "{pid}");
}

#[test]
fn a_run_elsewhere_gets_a_gpu_for_itself_and_gives_it_back_when_stopped() {
    let rig = rig(ONE);
    let first = on(&rig, "gpus=1", "gpu first 5000");
    eventually("the first runs", || begun(&rig, "first"));
    assert!(rig.read("smi/log").contains("begin first GPU-a\n"));
    let second = on(&rig, "gpu=rtx6000 vram_mb=20000", "gpu second 0");
    eventually("the second waits", || waiting(&rig, "far") == 1);
    let third = on(&rig, "gpus=1", "gpu third 0");
    eventually("the third waits", || waiting(&rig, "far") == 2);
    let running = rig.json(&["machines"])["running"].clone();
    let of = |claim: usize| {
        claims(&rig, "far")[claim]
            .split(' ')
            .nth(1)
            .unwrap()
            .to_string()
    };
    let (one, two, three) = (of(0), of(1), of(2));
    assert_eq!(running.as_array().unwrap().len(), 3, "{running}");
    // Ended while it waits, it never runs, and nobody waits for it.
    let stopped = rig.cli(&["attach", &two, "--stop"]);
    assert_eq!(stopped.status.code(), Some(143), "{stopped:?}");
    // The one before it, ended while it runs, gives its GPU back at once.
    let stopped = rig.cli(&["attach", &one, "--stop"]);
    assert_eq!(stopped.status.code(), Some(143), "{stopped:?}");
    eventually("the third runs", || begun(&rig, "third"));
    go(&rig, "third");
    let all = [first, second, third].map(done);
    assert_eq!(
        all.each_ref().map(|(code, _)| *code),
        [143, 143, 0],
        "{all:?}"
    );
    for (said, why) in [
        (&all[1].1, format!("waits for {one}\n")),
        (&all[2].1, format!("waits for {two} (queued)\n")),
    ] {
        assert!(said.contains(&why), "{why}\n{said}");
    }
    assert!(claims(&rig, "far")[2].starts_with(&format!("holds {three} 1 all - 0 0 GPU-a")));
    let log = rig.read("smi/log");
    assert_eq!(log, "begin first GPU-a\nbegin third GPU-a\nend third\n");
}

#[test]
fn what_cannot_be_read_is_not_free() {
    let rig = rig(ONE);
    let run = |what: &str| {
        done(on(
            &rig,
            what,
            "echo it ran on ${CUDA_VISIBLE_DEVICES-none}",
        ))
    };
    let refused = |what: &str, why: &str| {
        let (code, said) = run(what);
        assert!(
            code == 78 && said.contains(why) && !said.contains("it ran"),
            "{code} {said}"
        );
    };
    rig.put("smi/fail", "cannot talk to the driver\n");
    let why = "nobody can tell what is free: nvidia-smi: cannot talk to the driver";
    refused("gpus=1", why);
    rig.put("smi/fail", "No devices were found\n");
    refused("gpus=1", ": no NVIDIA GPU here");
    // Without a GPU among its needs nobody asks for one.
    let before = rig.read("smi/calls");
    let (code, said) = run("cpus=1 ram_mb=1");
    assert!(code == 0 && said.contains("it ran on none"), "{said}");
    assert_eq!(rig.read("smi/calls"), before);
    fs::remove_file(rig.home.join("smi/fail")).unwrap();
    // The memory is known also where no program is listed.
    rig.put("smi/unlisted", "");
    let (code, said) = run("vram_mb=24000");
    assert!(code == 0 && said.contains("it ran on GPU-a"), "{said}");
    rig.put("smi/mig", "GPU-a, Enabled\n");
    refused(
        "gpus=1",
        "GPU-a (Fake RTX 6000) is divided into smaller ones (MIG)",
    );
    rig.put("smi/mig", "");
    rig.put("smi/cards", "GPU-a|Fake RTX 6000|-|0\n");
    refused("vram_mb=1", "does not say how much of its memory is free");
    refused(
        "gpu=a100",
        "no room for 1 GPU(s); there is none that it may use",
    );
    // No tool at all: a card or none, but never a free one.
    rig.program("bin/nvidia-smi", "#!/bin/sh\nexit 127");
    refused("gpus=1", "OMS reservation on ");
    // A place whose locks cannot be taken.
    rig.config(
        "[machines.lab]\nsetup = \"mkdir ~/few; ln -s /usr/bin/* ~/few 2>/dev/null; rm ~/few/flock; PATH=~/few\"",
    );
    refused("cpus=1", "flock is not installed");
}

#[test]
fn a_login_node_gives_nothing_and_slurm_what_it_shares_out_itself() {
    let rig = rig(ONE);
    rig.config(
        "[machines.lab]\nscheduler = \"slurm\"\n[machines.lab.submit]\nmax_gpus = 1\nmax_hours = 1",
    );
    for what in ["gpus=1", "gpu=rtx", "vram_mb=1", "cpus=1", "ram_mb=1"] {
        let (code, said) = done(on(&rig, what, "echo it ran"));
        assert!(
            code != 0 && said.contains("lab hands out GPUs, processors and memory through Slurm"),
            "{said}"
        );
    }
    let job = ["--", "--time=1:00:00", "--wrap=true"];
    for what in ["cpus=1", "ram_mb=1"] {
        let words: Vec<_> = ["on", "lab", "--submit"]
            .into_iter()
            .chain(needs(what))
            .collect();
        let said = text(&rig.cli(&[&words[..], &job].concat()));
        assert!(
            said.contains("give --cpus-per-task and --mem after --"),
            "{said}"
        );
    }
    assert_eq!(
        (rig.read("ssh-calls"), rig.read("smi/calls")),
        Default::default()
    );
}

#[test]
fn what_a_run_waited_is_not_the_time_that_it_ran() {
    let rig = rig(ONE);
    let first = on(&rig, "gpus=1", "gpu first 0");
    eventually("the first runs", || begun(&rig, "first"));
    let mut second = rig.command();
    let second = second.args(["on", "lab", "--require", "gpus=1", "--", "true"]);
    let second = second
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    eventually("the second waits", || waiting(&rig, "far") == 1);
    let id = claims(&rig, "far")[1]
        .split(' ')
        .nth(1)
        .unwrap()
        .to_string();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let over = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    go(&rig, "first");
    assert_eq!((done(first).0, done(second).0), (0, 0));
    let run: Value =
        serde_json::from_str(&rig.read(&format!(".local/state/oms/runs/{id}/run.json"))).unwrap();
    let remote = &run["remote"];
    assert!(
        remote["began_at"].as_u64() >= Some(over.as_secs()),
        "{remote}"
    );
    let all = rig.json(&["jobs", "--cpus", "1"]);
    let all = all["machines"].as_array().unwrap();
    let timing = &all.iter().find(|m| m["name"] == "lab").unwrap()["timing"];
    assert_eq!(
        (&timing["example"], &timing["queue_secs"]),
        (&json!(id), &Value::Null),
        "{timing}"
    );
    assert!(
        timing["phase_sum_secs"].is_null() && timing["execution_secs"].is_number(),
        "{timing}"
    );
}

/// Five runs, started at once and in three ways, for the same cards. Before that `held`
/// others may hold one each until all of the five wait.
fn compete(cards: &str, held: usize) {
    let mut rig = rig(cards);
    // The stand-in for `ssh` has a home of its own; this makes both one computer.
    let place = ".local/state/oms-reserved";
    fs::create_dir_all(rig.home.join(place)).unwrap();
    fs::create_dir_all(rig.home.join("far/.local/state")).unwrap();
    symlink(rig.home.join(place), rig.home.join("far").join(place)).unwrap();
    let first: Vec<_> = (0..held)
        .map(|n| computes(&rig, &format!("h{n}"), "gpus=1", 5000))
        .collect();
    go(&rig, "r1 r2 job o1 o2");
    let line = |name: &str| format!("gpu {name} 5000");
    let mut core = rig.serve();
    let path = format!("{}:/usr/bin:/bin", rig.home.join("bin").display());
    let job = json!({"command": "oms reserve --require gpus=1 -- gpu job 5000", "cwd": rig.repo,
        "env": {"PATH": path, "HOME": rig.home}});
    // What login files may set does not split the place.
    let one = here(&rig, "r1", "gpus=1", &line("r1"));
    rig.env = vec![
        ("HOSTNAME".into(), "other".into()),
        (
            "XDG_STATE_HOME".into(),
            rig.home.join("other").display().to_string(),
        ),
    ];
    let two = here(&rig, "r2", "gpus=1", &line("r2"));
    rig.env.clear();
    let job = core.call("job.start", job).unwrap()["run"]["id"].take();
    let others = [
        on(&rig, "gpus=1", &line("o1")),
        on(&rig, "gpus=1", &line("o2")),
    ];
    if held > 0 {
        eventually("all wait", || waiting(&rig, "") == 5);
        go(&rig, "h0 h1");
    }
    let job = core.wait(job.as_str().unwrap());
    assert_eq!(job["status"], "succeeded", "{job}");
    if held > 0 {
        assert!(job["summary"].to_string().contains("waits for "), "{job}");
    }
    for child in first.into_iter().chain([one, two]).chain(others) {
        let (code, text) = done(child);
        assert_eq!(code, 0, "{text}");
    }
    let log = rig.read("smi/log");
    let (mut now, mut runs) = (Vec::new(), 0);
    for line in log.lines() {
        match line.split(' ').collect::<Vec<_>>()[..] {
            ["begin", name, card] => {
                assert!(cards.contains(&format!("{card}|")), "{log}");
                assert!(now.iter().all(|(_, held)| *held != card), "{log}");
                now.push((name, card));
                runs += 1;
            }
            _ => now.retain(|(name, _)| line != format!("end {name}")),
        }
    }
    assert_eq!((runs, now.len()), (5 + held, 0), "{log}");
}

#[test]
fn one_gpu_goes_to_one_run_at_a_time() {
    compete(ONE, 0);
}

#[test]
fn two_gpus_go_to_two_runs_at_a_time() {
    compete(TWO, 2);
}

#[test]
fn a_gpu_is_shared_by_what_is_left_of_it() {
    let rig = rig(ONE);
    // A program that OMS knows nothing of, such as a model server.
    let mut outside = rig.command();
    outside.env("CUDA_VISIBLE_DEVICES", "GPU-a");
    let mut outside = std::process::Command::new(rig.home.join("bin/gpu"))
        .args(["outside", "12000"])
        .envs(outside.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .spawn()
        .unwrap();
    eventually("the other program computes", || begun(&rig, "outside"));

    // Who does not say how much gets all that is left, beside it but beside no other run.
    let a = computes(&rig, "a", "gpus=1", 0);
    let b = waits(&rig, "b", "gpus=1");
    go(&rig, "a");
    go(&rig, "b");
    let said = done(b).1;
    assert!(
        said.contains("waits for a; vram_mb=N shares a GPU"),
        "{said}"
    );
    assert!(done(a).0 == 0 && before(&rig, "end a", "b"));

    let (code, said) = done(here(&rig, "much", "vram_mb=20000", "gpu much 0"));
    let why = format!(
        "no room for 1 GPU(s) with 20000 MB; GPU-a (Fake RTX 6000): 12000 of 24000 MB can be \
         reserved, used by programs that hold no reservation (pid {})\n",
        outside.id()
    );
    assert!(code == 78 && said.contains(&why), "{said}");

    // What was promised counts before it is used, and is not counted twice after.
    let c = computes(&rig, "c", "vram_mb=8000", 0);
    let d = here(&rig, "d", "vram_mb=8000", "gpu d 7000; true");
    eventually("d", || claim(&rig, "d").starts_with("waits "));
    go(&rig, "c");
    eventually("d computes", || begun(&rig, "d"));
    let e = computes(&rig, "e", "vram_mb=4000", 0);
    let f = waits(&rig, "f", "vram_mb=1");
    go(&rig, "d e f");
    assert_eq!([c, d, e, f].map(|child| done(child).0), [0; 4]);

    // One that lost its environment is still known by its parents.
    let line = format!(
        "env -i CUDA_VISIBLE_DEVICES=GPU-a {}/bin/gpu g 6000; true",
        rig.home.display()
    );
    let g = here(&rig, "g", "vram_mb=8000", &line);
    eventually("g computes", || begun(&rig, "g"));
    let h = computes(&rig, "h", "vram_mb=4000", 0);
    let i = waits(&rig, "i", "gpus=1");
    go(&rig, "g h i");
    assert_eq!([g, h, i].map(|child| done(child).0), [0; 3]);
    assert!(before(&rig, "end g", "i") && before(&rig, "end h", "i"));
    assert!(outside.try_wait().unwrap().is_none(), "it was ended");
    go(&rig, "outside");
    assert!(outside.wait().unwrap().success());
}

#[test]
fn placement_and_reservations_go_by_the_same_memory() {
    let rig = rig("GPU-a|Fake RTX 6000|24000|12000\n");
    // Login files that move what the core keeps do not move this.
    let login = "export XDG_STATE_HOME=~/elsewhere HOSTNAME=other\n";
    rig.put("far/.bash_profile", login);
    let lab = || rig.json(&["machines", "lab", "--refresh"])["facts"]["cards"][0].take();
    // Used by nobody that is listed: whether it is free nobody can tell, what is left is known.
    let card = lab();
    assert_eq!(
        (&card["free"], &card["left_mb"]),
        (&Value::Null, &json!(12000)),
        "{card}"
    );
    for home in ["", "far"] {
        let place = rig.home.join(home).join(".local/state/oms-reserved");
        assert!(!place.exists(), "a look reserves nothing");
    }
    let fits = |gb: &str| {
        let all = rig.json(&["jobs", "--gpus", "1", "--vram-gb", gb]);
        let all = all["machines"].as_array().unwrap().clone();
        let of = |name: &str| all.iter().find(|m| m["name"] == name).unwrap().clone();
        ["lab", "(local)"].map(of)
    };
    for fit in fits("12") {
        assert_eq!(
            (&fit["eligible"], &fit["free"][0]["free"]),
            (&json!(true), &json!(1)),
            "{fit}"
        );
    }
    let far = on(&rig, "vram_mb=8192", "gpu far 0");
    let near = computes(&rig, "near", "vram_mb=8192", 0);
    eventually("the one there runs", || begun(&rig, "far"));
    let card = lab();
    assert_eq!(
        (&card["free"], &card["left_mb"]),
        (&json!(false), &json!(3808)),
        "{card}"
    );
    for fit in fits("8") {
        assert_eq!(fit["eligible"], false, "{fit}");
        let why = "1 of 1 GPUs are in use now (in use, 12 GB used, 3.7 GB can be reserved";
        assert!(fit["why"][0].as_str().unwrap().starts_with(why), "{fit}");
    }
    assert!(fits("3").iter().all(|fit| fit["eligible"] == true));
    go(&rig, "far near");
    assert_eq!([far, near].map(|child| done(child).0), [0; 2]);
}

#[test]
fn the_spooler_and_its_lock_wait_outside_the_gpu_reservation() {
    let rig = rig(ONE);
    rig.program("bin/tsp", "#!/bin/bash\nset -eu\n[[ $1 == -f && $2 == -n && -z ${OMS_RESERVED-} ]] || exit 91\nshift 2\nexec \"$@\"\n");
    rig.program("bin/flock", "#!/bin/bash\nif [[ $1 == *queue.lock ]]; then\n  [[ -z ${OMS_RESERVED-} ]] || exit 92\n  touch ~/at-lock\nfi\nexec /usr/bin/flock \"$@\"\n");
    let path = rig.home.join("worker's queue.lock");
    let lock = fs::File::create(&path).unwrap();
    lock.try_lock().unwrap();
    let child = rig.command().args(["reserve", "--require", "gpus=1", "--", "tsp", "-f", "-n", "flock"])
        .arg(&path).args(["bash", "-c", "[[ -n $OMS_RESERVED && $CUDA_VISIBLE_DEVICES == GPU-a && $1 == 'a b;$HOME' ]] || exit 93; exit 37", "worker", "a b;$HOME"])
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    eventually("waiting on file lock", || rig.home.join("at-lock").exists());
    assert!(!rig.home.join("smi/calls").exists());
    assert!(claims(&rig, "").is_empty());
    let other = rig.cli(&["reserve", "--require", "gpus=1", "--", "true"]);
    assert!(other.status.success(), "{}", text(&other));
    drop(lock);
    let (code, output) = done(child);
    assert_eq!(code, 37, "{output}");
}

#[test]
fn a_reservation_ends_with_its_last_process() {
    let rig = rig(ONE);
    // Its shell is killed and what it started goes on.
    let mut a = computes(&rig, "a", "gpus=1", 0);
    kill(&a.id().to_string());
    a.wait().unwrap();
    let b = waits(&rig, "b", "gpus=1");
    go(&rig, "a");
    go(&rig, "b");
    assert!(done(b).0 == 0 && before(&rig, "end a", "b"));

    // Python closes for its children what they would inherit. Then the mark is left.
    let line = "python3 -c 'import os, subprocess, sys\nopen(sys.argv[1], \"w\").write(str(os.getpid()))\n\
                subprocess.Popen([\"gpu\", \"c\", \"5000\"]).wait()' ~/launcher; true";
    let mut c = here(&rig, "c", "vram_mb=8000", line);
    eventually("c computes", || begun(&rig, "c"));
    kill(&rig.read("launcher"));
    let _ = c.kill();
    c.wait().unwrap();
    // What it uses still counts as part of what it was promised.
    let e = computes(&rig, "e", "vram_mb=16000", 0);
    let d = waits(&rig, "d", "gpus=1");
    go(&rig, "c d e");
    assert_eq!([d, e].map(|child| done(child).0), [0; 2]);
    assert!(before(&rig, "end c", "d"));

    // Its exit code is the command's own, and then it holds nothing.
    let (code, said) = done(here(&rig, "f", "gpus=1", "exit 3"));
    assert_eq!((code, said), (3, String::new()));
    let words = [
        "reserve",
        "--require",
        "gpus=1",
        "--",
        "printf",
        "%s|",
        "a b",
        "$HOME",
    ];
    let words = rig.cli(&words);
    assert_eq!(
        (words.status.code(), text(&words)),
        (Some(0), "a b|$HOME|".into())
    );
}

#[test]
fn a_job_gives_its_gpu_back_when_it_is_cancelled_or_its_core_was_killed() {
    let rig = rig(ONE);
    let path = format!("{}:/usr/bin:/bin", rig.home.join("bin").display());
    let start = |core: &mut crate::rig::Client, name: &str| {
        let command = format!("oms reserve --require gpus=1 -- gpu {name} 0");
        let env = json!({"PATH": path, "HOME": rig.home});
        let job = json!({"command": command, "cwd": rig.repo, "env": env});
        let run = core.call("job.start", job).unwrap()["run"]["id"].take();
        run.as_str().unwrap().to_string()
    };
    let mut core = rig.serve();
    let one = start(&mut core, "one");
    eventually("the first job computes", || begun(&rig, "one"));
    // The file names the job that Pi shows.
    assert!(
        claim(&rig, &one).starts_with("holds 1 all"),
        "{:?}",
        claims(&rig, "")
    );
    let two = start(&mut core, "two");
    eventually("the second waits", || {
        claim(&rig, &two).starts_with("waits ")
    });
    let next = waits(&rig, "next", "gpus=1");
    // One that waits, then the one that runs.
    core.call("agent.cancel", json!({"id": two})).unwrap();
    assert_eq!(core.wait(&two)["status"], "cancelled");
    assert!(!begun(&rig, "next"));
    core.call("agent.cancel", json!({"id": one})).unwrap();
    eventually("the next one runs", || begun(&rig, "next"));
    go(&rig, "next");
    assert_eq!(done(next).0, 0);

    // A killed core takes nothing along; the next core ends what it left.
    start(&mut core, "three");
    eventually("the third job computes", || begun(&rig, "three"));
    core.child.kill().unwrap();
    core.child.wait().unwrap();
    let last = waits(&rig, "last", "gpus=1");
    let _core = rig.serve();
    eventually("the last one runs", || begun(&rig, "last"));
    go(&rig, "last");
    assert_eq!(done(last).0, 0);
    let log = rig.read("smi/log");
    assert!(
        !log.contains("two") && !log.contains("end one") && !log.contains("end three"),
        "{log}"
    );
}

/// Processors that this login may use, as OMS itself says.
fn usable(rig: &Rig) -> u64 {
    rig.json(&["machines", "lab", "--refresh"])["facts"]["usable"]
        .as_u64()
        .unwrap()
}

#[test]
fn nobody_waits_behind_later_runs() {
    let rig = rig(TWO);
    let a = computes(&rig, "a", "gpus=1", 0);
    // Work without a GPU asks nobody about one.
    let asked = rig.read("smi/calls");
    assert_eq!(done(here(&rig, "cpu", "cpus=1", "true")).0, 0);
    assert_eq!(rig.read("smi/calls"), asked);
    // B needs both. C could have the idle one at once and would keep B waiting for ever.
    let b = waits(&rig, "b", "gpus=2");
    let c = waits(&rig, "c", "gpus=1");
    assert_eq!(done(here(&rig, "cpu2", "cpus=1", "true")).0, 0);
    go(&rig, "a b c");
    assert_eq!([a, b, c].map(|child| done(child).0), [0; 3]);
    let log = rig.read("smi/log");
    assert!(
        log.contains("begin b GPU-a,GPU-b\n") || log.contains("begin b GPU-b,GPU-a\n"),
        "{log}"
    );
    assert!(before(&rig, "end b", "c"), "{log}");

    // Short of a GPU and of processors: it keeps no processors from others while the GPU
    // is held, and both once it has only to wait for processors.
    rig.put("smi/cards", ONE);
    let all = usable(&rig);
    let gpu = computes(&rig, "gpu", "gpus=1", 0);
    let cpus = computes(&rig, "cpus", &format!("cpus={all}"), 0);
    let both = waits(&rig, "both", &format!("gpus=1 cpus={all}"));
    assert_eq!(claim(&rig, "both"), format!("waits 1 all - {all} 0 -"));
    go(&rig, "cpus");
    assert_eq!(done(cpus).0, 0);
    let small = computes(&rig, "small", "cpus=1", 0);
    go(&rig, "gpu");
    assert_eq!(done(gpu).0, 0);
    eventually("it has its GPU", || claim(&rig, "both").ends_with(" GPU-a"));
    let later = [
        waits(&rig, "late1", "gpus=1"),
        waits(&rig, "late2", "cpus=1"),
    ];
    go(&rig, "small both late1 late2");
    assert_eq!(
        [small, both]
            .into_iter()
            .chain(later)
            .map(|child| done(child).0)
            .sum::<i32>(),
        0
    );
    assert!(before(&rig, "begin both", "late1") && before(&rig, "begin both", "late2"));
}

#[test]
fn one_that_waits_keeps_back_only_what_it_could_use() {
    let mut rig = rig(TWO);
    // Its environment leaves it one of two cards; the other one is for whoever comes.
    rig.env = vec![("CUDA_VISIBLE_DEVICES".into(), "GPU-b".into())];
    let a = computes(&rig, "a", "gpus=1", 0);
    let b = waits(&rig, "b", "gpus=1");
    rig.env.clear();
    let c = computes(&rig, "c", "gpus=1", 0);
    assert!(rig.read("smi/log").contains("begin c GPU-a\n") && !begun(&rig, "b"));
    go(&rig, "a b c");
    assert_eq!([a, b, c].map(|child| done(child).0), [0; 3]);

    // One that could not start even with a GPU, as fewer processors are left to this login
    // than it asked for, keeps its turn and no GPU.
    rig.put("smi/cards", ONE);
    rig.put("nproc", "4");
    rig.program("bin/nproc", "#!/bin/sh\ncat ~/nproc\n");
    let d = computes(&rig, "d", "gpus=1", 0);
    let e = waits(&rig, "e", "gpus=1 cpus=2");
    let f = waits(&rig, "f", "gpus=1");
    rig.put("nproc", "1");
    go(&rig, "d f");
    eventually("f has the GPU", || begun(&rig, "f"));
    assert_eq!([d, f].map(|child| done(child).0), [0; 2]);
    assert!(!begun(&rig, "e"));
    rig.put("nproc", "4");
    go(&rig, "e");
    assert_eq!(done(e).0, 0);
}

#[test]
fn one_that_waits_does_not_spin_and_ends_with_its_shell_where_no_lock_can_be_taken() {
    let rig = rig(ONE);
    rig.program(
        "bin/flock",
        "#!/bin/sh\n[ ! -e ~/broken ] || { echo >>~/tries; exit 1; }\nexec /usr/bin/flock \"$@\"\n",
    );
    let a = computes(&rig, "a", "gpus=1", 0);
    let mut b = waits(&rig, "b", "gpus=1");
    let tries = || rig.read("tries").lines().count();
    rig.put("broken", "");
    // It looks again once the one that it waits for has ended.
    go(&rig, "a");
    assert_eq!(done(a).0, 0);
    eventually("it tries", || tries() > 2);
    let before = tries();
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(tries() - before < 5, "{before} {}", tries());
    kill(&b.id().to_string());
    b.wait().unwrap();
    // The rest of it held the other end of its output.
    let mut said = String::new();
    std::io::Read::read_to_string(b.stderr.as_mut().unwrap(), &mut said).unwrap();
    assert!(said.contains("waits for a"), "{said}");
    assert!(!begun(&rig, "b"));
}

#[test]
fn processors_and_memory_are_counted_together() {
    let rig = rig(ONE);
    let all = usable(&rig);
    let asked = rig.read("smi/calls");
    let a = computes(&rig, "a", &format!("cpus={all}"), 0);
    let b = waits(&rig, "b", "cpus=1");
    let (code, said) = done(here(&rig, "c", &format!("cpus={}", all + 1), "echo it ran"));
    let why = format!("{} processors, and this login may use {all}\n", all + 1);
    assert!(code == 78 && said.ends_with(&why), "{said}");
    let (code, said) = done(here(&rig, "d", "ram_mb=4000000000", "echo it ran"));
    assert!(
        code == 78 && said.contains("4000000000 MB memory, and "),
        "{said}"
    );
    assert!(!begun(&rig, "b"));
    go(&rig, "a b");
    assert_eq!([a, b].map(|child| done(child).0), [0; 2]);
    assert!(before(&rig, "end a", "b"));
    assert_eq!(rig.read("smi/calls"), asked);
}

#[test]
fn the_cards_that_the_environment_names_limit_the_choice() {
    let mut rig = rig(ONE);
    let with = |rig: &mut Rig, env: &[(&str, &str)], what: &str| {
        rig.env = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        done(here(rig, "a", what, "echo it ran on $CUDA_VISIBLE_DEVICES"))
    };
    const CARDS: &str = "CUDA_VISIBLE_DEVICES";
    let ran = |on: &str| (0, format!("it ran on {on}\n"));
    assert_eq!(with(&mut rig, &[(CARDS, "0")], "gpus=1"), ran("GPU-a"));
    let (code, said) = with(&mut rig, &[(CARDS, "")], "gpus=1");
    let why = "CUDA_VISIBLE_DEVICES is \"\" already; unset it, or name whole UUIDs";
    assert!(code == 78 && said.contains(why), "{said}");
    // CUDA counts by its own order, which nobody can see from outside.
    rig.put("smi/cards", TWO);
    let (code, said) = with(&mut rig, &[(CARDS, "1")], "gpus=1");
    assert!(
        code == 78 && said.contains("CUDA_VISIBLE_DEVICES is \"1\" already"),
        "{said}"
    );
    let bus = ("CUDA_DEVICE_ORDER", "PCI_BUS_ID");
    assert_eq!(with(&mut rig, &[(CARDS, "1"), bus], "gpus=1"), ran("GPU-b"));
    assert_eq!(with(&mut rig, &[(CARDS, "GPU-b")], "gpus=1"), ran("GPU-b"));
    let (code, said) = with(&mut rig, &[(CARDS, "GPU-b")], "gpus=2");
    assert!(
        code == 78 && said.contains("no room for 2 GPU(s); GPU-b"),
        "{said}"
    );
    // On another computer its `setup` may name them.
    rig.env.clear();
    rig.config("[machines.lab]\nsetup = \"export CUDA_VISIBLE_DEVICES=GPU-b\"");
    let (code, said) = done(on(&rig, "gpus=1", "echo it ran on $CUDA_VISIBLE_DEVICES"));
    assert!(code == 0 && said.contains("it ran on GPU-b"), "{said}");
    // One within another would wait for itself.
    let line = "oms reserve --require cpus=1 -- echo it ran";
    let (code, said) = done(here(&rig, "a", "gpus=1", line));
    assert!(
        code == 78 && said.contains("runs within a reservation already"),
        "{said}"
    );
    let nothing = rig.cli(&["reserve", "--require", "program=sh", "--", "true"]);
    assert!(text(&nothing).contains("oms reserve needs gpus, gpu, vram_mb, cpus or ram_mb"));
}

#[test]
fn places_of_earlier_boots_go_after_a_year() {
    let rig = rig(ONE);
    let a = computes(&rig, "a", "gpus=1", 0);
    let root = rig.home.join(".local/state/oms-reserved");
    let own = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
    for (boot, days) in [("old", 400), ("other", 300), (own.to_str().unwrap(), 400)] {
        let place = root.join(boot);
        if place != own {
            fs::create_dir(&place).unwrap();
            fs::write(place.join("1-1"), "holds x 1 all - 0 0 GPU-a\n").unwrap();
        }
        let mut touch = std::process::Command::new("touch");
        let touch = touch.args(["-d", &format!("{days} days ago")]).arg(&place);
        assert!(touch.status().unwrap().success());
    }
    // The one of this boot stays, whose only run may have held its GPU for as long.
    let b = waits(&rig, "b", "gpus=1");
    assert!(!root.join("old").exists() && root.join("other/1-1").exists());
    go(&rig, "a b");
    assert_eq!([a, b].map(|child| done(child).0), [0; 2]);
    assert!(before(&rig, "end a", "b"));
}

#[test]
fn a_reservation_that_was_cleared_away_before_it_was_locked_is_refused() {
    let rig = rig(ONE);
    // Stands still between opening its file and locking it, once.
    rig.program(
        "bin/flock",
        "#!/bin/sh\nif [ \"$1 $2\" = '-w 5' ] && mv ~/hold ~/held 2>/dev/null; then\n\
         until [ -e ~/on ] || [ ! -d ~ ]; do sleep 0.05; done\nfi\nexec /usr/bin/flock \"$@\"\n",
    );
    let a = computes(&rig, "a", "gpus=1", 0);
    rig.put("hold", "");
    let b = here(&rig, "b", "gpus=1", "gpu b 0");
    eventually("it stands still", || rig.home.join("held").exists());
    let files = || {
        let root = rig.home.join(".local/state/oms-reserved");
        let boot = fs::read_dir(root).unwrap().next().unwrap().unwrap().path();
        let mut files: Vec<_> = fs::read_dir(boot)
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        files.retain(|f| !f.ends_with("lock"));
        files.sort();
        files
    };
    let before = files();
    assert_eq!(before.len(), 2);
    for file in &before {
        let old = std::process::Command::new("touch")
            .args(["-d", "2 minutes ago"])
            .arg(file)
            .status();
        assert!(old.unwrap().success());
    }
    assert_eq!(done(here(&rig, "c", "cpus=1", "true")).0, 0);
    // The one that is held stays, however old it is.
    assert!(before[0].exists() && !before[1].exists());
    rig.put("on", "");
    let (code, said) = done(b);
    assert!(
        code == 78 && said.contains("is gone; start it again"),
        "{said}"
    );
    go(&rig, "a");
    assert_eq!(done(a).0, 0);
    assert!(!begun(&rig, "b"));
}
