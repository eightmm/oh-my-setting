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
/// has `ID MB` of a program. `smi/calls` counts the questions.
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

/// `gpu NAME MB`: computes on its first card until `smi/go-NAME` is there.
const GPU: &str = r#"#!/bin/bash
S='HOME/smi'
echo "begin $1 ${CUDA_VISIBLE_DEVICES-none}" >>"$S/log"
[ "$2" = 0 ] || echo "${CUDA_VISIBLE_DEVICES%%,*} $2" >"$S/prog/$$"
for ((i = 0; i < 600; i++)); do [ ! -e "$S/go-$1" ] || break; sleep 0.1; done
rm -f "$S/prog/$$"
echo "end $1" >>"$S/log"
"#;

const ONE: &str = "GPU-a|Fake RTX 6000|24000|0\n";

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
/// Lets a program of the rig end.
fn go(rig: &Rig, name: &str) {
    rig.put(&format!("smi/go-{name}"), "");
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
        (
            &all[2].1,
            format!("waits for {two}; vram_mb=N shares a GPU\n"),
        ),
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
fn a_login_node_gives_no_gpu_and_slurm_what_it_shares_out_itself() {
    let rig = rig(ONE);
    rig.config(
        "[machines.lab]\nscheduler = \"slurm\"\n[machines.lab.submit]\nmax_gpus = 1\nmax_hours = 1",
    );
    for what in ["gpus=1", "gpu=rtx", "vram_mb=1"] {
        let (code, said) = done(on(&rig, what, "echo it ran"));
        assert!(
            code != 0 && said.contains("lab hands out GPUs through Slurm"),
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
    let all = rig.json(&["jobs", "--cpus", "1", "--local"]);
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
