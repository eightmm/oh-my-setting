//! `bench`: a number, the code that gave it, and the earlier numbers.
use crate::rig::Rig;
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Output,
};

/// What most of the runs do: print what the file says, and a line on stderr.
const CAT: &str = "cat val; echo noise >&2";

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into()
}
fn bench(rig: &Rig, words: &[&str]) -> Output {
    rig.cli(&[&["bench"], words].concat())
}
fn records(rig: &Rig, name: &str) -> Vec<Value> {
    rig.json(&["bench", name]).as_array().unwrap().clone()
}

#[test]
fn a_number_is_recorded_with_its_code_and_compared_with_the_earlier_ones() {
    let rig = Rig::new();
    let head = rig.git(&["rev-parse", "HEAD"]);
    let head = &head[..8];
    let run = |words: &[&str]| {
        bench(
            &rig,
            &[&["speed", "--metric", "rate", "--"], words].concat(),
        )
    };
    fs::write(rig.repo.join("val"), "rate: 100 it/s\n").unwrap();
    // The output goes through as it is, and so does the exit code.
    let first = run(&[CAT]);
    assert_eq!(
        (out(&first), first.status.code()),
        ("rate: 100 it/s\n".into(), Some(0))
    );
    assert!(
        err(&first).contains(&format!("noise\n[speed 100 at {head}+1 file]")),
        "{first:?}"
    );

    fs::write(rig.repo.join("val"), "rate: 90\nrate = 125.5\n").unwrap();
    let text = err(&run(&[CAT]));
    assert!(
        text.contains("25.5% better than the last (100 at "),
        "{text}"
    );
    fs::write(rig.repo.join("val"), "rate: 80").unwrap();
    let text = err(&run(&[CAT]));
    assert!(
        text.contains("36.3% worse than the last (125.5 at ") && !text.contains("best"),
        "{text}"
    );
    fs::write(rig.repo.join("val"), "rate: 90").unwrap();
    let text = err(&run(&[CAT]));
    assert!(
        text.contains("12.5% better than the last (80 at ")
            && text.contains("best so far 125.5 at "),
        "{text}"
    );

    // Other conditions give no verdict; a failure or a missing number gives no value.
    let other = run(&["echo rate: 1"]);
    assert!(
        err(&other).contains("not comparable with 90 at ") && err(&other).contains("other command"),
        "{other:?}"
    );
    let failed = run(&["echo rate: 5; exit 3"]);
    assert_eq!(failed.status.code(), Some(3));
    assert!(
        err(&failed).contains("no value recorded, exit code 3"),
        "{failed:?}"
    );
    let nothing = run(&["echo hello"]);
    assert_eq!(nothing.status.code(), Some(1));
    assert!(
        err(&nothing).contains("no number for `rate`"),
        "{nothing:?}"
    );
    let word = run(&["echo rate: nan"]);
    assert_eq!(word.status.code(), Some(1));
    let flipped = bench(&rig, &["speed", "--metric", "rate", "--lower", "--", CAT]);
    assert!(err(&flipped).contains("other direction"), "{flipped:?}");

    let all = records(&rig, "speed");
    let values: Vec<_> = all.iter().map(|r| r["value"].as_f64()).collect();
    assert_eq!(
        values,
        [
            Some(100.0),
            Some(125.5),
            Some(80.0),
            Some(90.0),
            Some(1.0),
            None,
            None,
            None,
            Some(90.0)
        ]
    );
    let last = &all[8];
    assert_eq!(
        (
            last["machine"].as_str(),
            last["commit"].as_str(),
            last["changed"].as_u64()
        ),
        (Some("local"), Some(head_of(&rig).as_str()), Some(1))
    );
    assert!(last["tree"].as_str().unwrap().len() >= 40 && last["lower"] == true);
    let listed = out(&bench(&rig, &["speed"]));
    assert_eq!(listed.lines().count(), 9, "{listed}");
    assert!(
        listed.lines().nth(5).unwrap().contains("no value (exit 3)"),
        "{listed}"
    );
    let names = out(&bench(&rig, &[]));
    assert!(names.starts_with("speed  9 runs, last "), "{names}");
    assert_eq!(rig.json(&["bench"])[0]["runs"], 9);
}

fn head_of(rig: &Rig) -> String {
    rig.git(&["rev-parse", "HEAD"]).trim().into()
}

#[test]
fn records_are_private_redacted_bounded_and_survive_two_processes() {
    let rig = Rig::new();
    let key = ["ghp", "_", &"a".repeat(30)].concat();
    let line = format!("echo x: 1 {key}");
    let first = bench(&rig, &["leak", "--metric", "x", "--", &line]);
    assert!(first.status.success(), "{first:?}");
    let dir = rig.home.join(".local/state/oms-v2/bench");
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let file = fs::read_dir(&dir)
        .unwrap()
        .filter_map(|f| f.ok())
        .find(|f| f.file_name().to_string_lossy().ends_with(".jsonl"));
    let file = file.unwrap().path();
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let text = fs::read_to_string(&file).unwrap();
    assert!(
        !text.contains(&key) && text.contains("[redacted]"),
        "{text}"
    );

    let mut kids: Vec<_> = (0..6)
        .map(|_| {
            rig.command()
                .args(["bench", "par", "--metric", "x", "--", "echo x: 1"])
                .spawn()
                .unwrap()
        })
        .collect();
    kids.iter_mut()
        .for_each(|k| assert!(k.wait().unwrap().success()));
    assert_eq!(records(&rig, "par").len(), 6);
    // The oldest go when there are more than a thousand.
    let old = fs::read_to_string(&file)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string();
    fs::write(&file, (old.clone() + "\n").repeat(1000)).unwrap();
    bench(&rig, &["par", "--metric", "x", "--", "echo x: 2"]);
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(text.lines().count(), 1000);
    assert!(text.lines().last().unwrap().contains("\"value\":2.0"));
    // Outside a repository there is no code to tie a number to.
    let bare = rig.home.join("bare");
    fs::create_dir(&bare).unwrap();
    let nowhere = rig
        .command()
        .current_dir(&bare)
        .args(["bench"])
        .output()
        .unwrap();
    assert!(
        err(&nowhere).contains("needs a git repository"),
        "{nowhere:?}"
    );
}

#[test]
fn the_number_of_a_command_on_another_computer_is_read_from_its_output() {
    let rig = Rig::new();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/ssh.sh");
    symlink(fs::canonicalize(fake).unwrap(), rig.home.join("bin/ssh")).unwrap();
    rig.config("[machines.lab]\nhost = \"lab.invalid\"");
    let command = "echo loss: $(cat ~/val) epochs";
    let mut ids = Vec::new();
    for value in ["0.5", "0.4"] {
        rig.put("far/val", value);
        let done = rig.cli(&["on", "lab", "--", command]);
        let text = err(&done);
        let start = text.find("[m").unwrap() + 1;
        ids.push(text[start..text[start..].find(' ').unwrap() + start].to_string());
    }
    let go = |id: &str| bench(&rig, &["fit", "--metric", "loss", "--lower", "--from", id]);
    let first = go(&ids[0]);
    assert!(
        first.status.success() && err(&first).contains("[fit 0.5 at "),
        "{first:?}"
    );
    let second = go(&ids[1]);
    assert!(
        err(&second).contains("20.0% better than the last (0.5 at "),
        "{second:?}"
    );
    let last = &records(&rig, "fit")[1];
    assert_eq!(
        (
            last["machine"].as_str(),
            last["exit"].as_i64(),
            last["job"].clone()
        ),
        (Some("lab"), Some(0), Value::Null)
    );
    assert!(
        last["computer"].is_string() && last["commit"].is_string(),
        "{last}"
    );
    let unknown = go("mnothing");
    assert!(
        err(&unknown).contains("no command `mnothing` was started"),
        "{unknown:?}"
    );
}
