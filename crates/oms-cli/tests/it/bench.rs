//! `bench`: a number, the code that gave it, and the earlier numbers.
use crate::rig::Rig;
use serde_json::{Value, json};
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
fn a_moved_or_recloned_project_can_read_only_history_it_explicitly_links() {
    let rig = Rig::new();
    let root = rig.repo.to_str().unwrap();
    let moved = rig.home.join("moved");
    let clone = rig.home.join("another/repo");
    let first = ["speed", "--metric", "rate", "--", "echo rate=12"];
    assert!(bench(&rig, &first).status.success());
    let row = records(&rig, "speed").remove(0);
    rig.git(&["clone", "--no-local", ".", clone.to_str().unwrap()]);
    rig.git(&["commit", "--allow-empty", "-m", "not yet in the clone"]);
    assert!(bench(&rig, &first).status.success());
    let before = records(&rig, "speed");
    assert_eq!(before.len(), 2);
    let query = ["--history-from", root];
    assert!(err(&bench(&rig, &query)).contains("already this project"));
    assert!(
        !bench(&rig, &[&first[..3], &query, &first[3..]].concat())
            .status
            .success()
    );
    fs::rename(&rig.repo, &moved).unwrap();
    let run = |at: &Path, args: &[&str]| {
        rig.command()
            .current_dir(at)
            .args(["--json", "bench", "speed"])
            .args(args)
            .output()
            .unwrap()
    };
    let rows = |at: &Path, args: &[&str]| {
        let got = run(at, args);
        assert!(got.status.success(), "{got:?}");
        serde_json::from_slice::<Vec<Value>>(&got.stdout).unwrap()
    };
    for at in [&moved, &clone] {
        assert!(rows(at, &[]).is_empty());
        assert!(err(&run(at, &["--history-from", "../repo"])).contains("absolute"));
    }
    assert_eq!(rows(&moved, &query), before);
    assert_eq!(rows(&clone, &query), [row]);
    assert!(run(&clone, &first[1..]).status.success());
    assert_eq!(rows(&clone, &query).len(), 2);
    assert_eq!(rows(&clone, &[]).len(), 1);
    assert!(rows(&moved, &[]).is_empty());
    let unrelated = rig.home.join("unrelated");
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&unrelated)
            .status()
            .unwrap()
            .success()
    );
    assert!(err(&run(&unrelated, &query)).contains("no benchmark commit"));
    fs::rename(moved, &rig.repo).unwrap();
    assert_eq!(records(&rig, "speed"), before);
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

    fs::write(rig.repo.join("val"), "rate: 90\nrate = 125.5 it/s\n").unwrap();
    let text = err(&run(&[CAT]));
    assert!(
        text.contains("25.5% better than the last (100 at "),
        "{text}"
    );
    fs::write(rig.repo.join("val"), "rate: 80 it/s").unwrap();
    let text = err(&run(&[CAT]));
    assert!(
        text.contains("36.3% worse than the last (125.5 at ") && !text.contains("best"),
        "{text}"
    );
    fs::write(rig.repo.join("val"), "rate: 90 it/s").unwrap();
    let text = err(&run(&[CAT]));
    assert!(
        text.contains("12.5% better than the last (80 at ")
            && text.contains("best so far 125.5 at "),
        "{text}"
    );

    // Other conditions give no verdict; a failure or a missing number gives no value.
    let other = run(&["echo rate: 1 it/s"]);
    assert!(
        err(&other).contains("incomparable against 90 at ")
            && err(&other).contains("other command"),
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
    // What a kind needs is asked for while it can still be told.
    let kind = ["fast", "--metric", "rate", "--kind", "speed", "--", CAT];
    let text = err(&bench(&rig, &kind));
    let lacks = "no later run will compare with it: gpu_count unknown, gpu_model unknown";
    assert!(text.contains(lacks), "{text}");
}

fn head_of(rig: &Rig) -> String {
    rig.git(&["rev-parse", "HEAD"]).trim().into()
}

#[test]
fn only_like_for_like_is_better_and_the_reason_is_said() {
    let rig = Rig::new();
    // What a run prints is no part of its code.
    let run = |name: &str, code: &str, flags: &str, printed: &str| {
        fs::write(rig.repo.join("a.txt"), code).unwrap();
        rig.put("val", printed);
        let flags: Vec<_> = flags.split(' ').filter(|w| !w.is_empty()).collect();
        let words = [&[name, "--metric", "m"], &flags[..], &["--", "cat ~/val"]];
        bench(&rig, &words.concat())
    };
    let speed = "--kind speed --lower --set gpu_model=A100 --set gpu_count=1 --set precision=bf16";
    let quality = "--kind quality --set dataset=casf --set dataset_version=2016 --set split=test \
                   --set evaluation_budget=100";
    let with = |flags: &str, more: &str| format!("{flags} --set {more}");
    for (name, then, now, said) in [
        // Less time, a lower score, and a tenth of the work.
        (
            "unit",
            ("--lower".into(), "m: 1.2 s"),
            ("--lower".into(), "m: 950 ms"),
            [
                "incomparable against 1.2 at ",
                "printed unit differs (s, now ms)",
            ],
        ),
        (
            "percent",
            (quality.into(), "m: 0.92"),
            (quality.into(), "m: 91%"),
            [
                "unknown against 0.92 at ",
                "printed unit differs (none, now %)",
            ],
        ),
        (
            "budget",
            (with(speed, "evaluation_budget=1000"), "m: 100"),
            (with(speed, "evaluation_budget=100"), "m: 12"),
            [
                "incomparable against 100 at ",
                "other evaluation_budget (1000)",
            ],
        ),
        // Never given is not the same as given without saying anything.
        (
            "missing",
            (with(speed, "batch_size=8"), "m: 100"),
            (with(speed, "batch_size=null"), "m: 12"),
            [
                "unknown against 100 at ",
                ": batch_size not fully known for this run]",
            ],
        ),
        (
            "partial",
            (with(quality, "precision=fp32"), "m: 0.8"),
            (with(quality, "precision=bf16"), "m: 0.9"),
            [
                "12.5% higher than the last (0.8 at ",
                "[partially_comparable: other precision (fp32)]",
            ],
        ),
    ] {
        run(name, "then", &then.0, then.1);
        let text = err(&run(name, "now", &now.0, now.1));
        assert!(said.iter().all(|s| text.contains(s)), "{name}: {text}");
        assert!(
            ["better", "worse", "best"]
                .iter()
                .all(|w| !text.contains(w)),
            "{name}: {text}"
        );
    }
    assert!(out(&bench(&rig, &["unit"])).contains("  950 ms m  "));

    // A legacy record cannot establish that its scale matches a newly printed unit.
    let dir = fs::read_dir(rig.home.join(".local/state/oms/bench")).unwrap();
    let file = dir
        .map(|f| f.unwrap().path())
        .find(|f| f.extension().is_some_and(|e| e == "jsonl"))
        .unwrap();
    let old = fs::read_to_string(&file).unwrap();
    let old = old.lines().map(|line| {
        let mut record: Value = serde_json::from_str(line).unwrap();
        assert!(record.as_object_mut().unwrap().remove("unit").is_some());
        format!("{record}\n")
    });
    let old: String = old.collect();
    fs::write(&file, old).unwrap();
    let text = err(&run("unit", "later", "--lower", "m: 900 ms"));
    assert!(
        text.contains("unknown against 950 at ")
            && text.contains("printed unit differs (none, now ms)")
            && !text.contains("better"),
        "{text}"
    );

    // Percent change and the change in percentage points are different quantities.
    for (name, old, new, expected) in [
        ("gain", "m: 80%", "m: 84%", "5.0% better than"),
        ("zero", "m: 0%", "m: 4%", "better than"),
    ] {
        run(name, "then", quality, old);
        let text = err(&run(name, "now", quality, new));
        assert!(
            text.contains(expected) && text.contains("+4 percentage points"),
            "{text}"
        );
        if name == "zero" {
            assert!(!text.contains("% better"), "{text}");
        }
    }

    // Without the third seed, which only the earlier code ran, this code lost.
    let mut text = String::new();
    for (code, seed, printed) in [
        ("then", 1, "m: 80"),
        ("then", 2, "m: 82"),
        ("then", 3, "m: 20"),
        ("now", 1, "m: 78"),
        ("now", 2, "m: 81"),
    ] {
        let flags = with(quality, &format!("seed={seed}"));
        text = err(&run("seeds", code, &flags, printed));
    }
    assert!(
        text.contains("1.9% worse than the last on 2 matched seeds (79.5 vs 81 at ")
            && text.contains(
                "[comparable: seeds or repeats differ, so each matched seed counts once]"
            )
            && text.contains("best so far 82 at ")
            && !text.contains("better than the last"),
        "{text}"
    );

    // The first digits of a number are no number, nor does stderr add any to it.
    let cut = run("cut", "now", "", "m: 1,234 ns/iter (+/- 56)");
    assert_eq!(cut.status.code(), Some(1), "{cut:?}");
    assert!(
        err(&cut).contains("m is 1,234, not a plain number: no value recorded"),
        "{cut:?}"
    );
    for (text, why) in [
        ("m: 1.2e-", "not a plain number"),
        ("m: 4e-999", "too small"),
    ] {
        let failed = run("exponent", "now", "", text);
        assert_eq!(failed.status.code(), Some(1), "{failed:?}");
        assert!(err(&failed).contains(why), "{failed:?}");
    }
    assert_eq!(
        records(&rig, "exponent")
            .iter()
            .filter(|r| r["value"].is_null())
            .count(),
        2
    );
    let open = "printf 'm: 80'; echo '5 warnings' >&2";
    bench(&rig, &["cut", "--metric", "m", "--", open]);
    let values: Vec<_> = records(&rig, "cut")
        .iter()
        .map(|r| r["value"].clone())
        .collect();
    assert_eq!(values, [Value::Null, json!(80.0)]);
}

#[test]
fn records_are_private_redacted_bounded_and_survive_two_processes() {
    let rig = Rig::new();
    let key = ["ghp", "_", &"a".repeat(30)].concat();
    let line = format!("echo x: 1 {key}");
    let first = bench(&rig, &["leak", "--metric", "x", "--", &line]);
    assert!(first.status.success(), "{first:?}");
    let dir = rig.home.join(".local/state/oms/bench");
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
    // Distinct launches, even when all 1,000 share the same timestamp.
    let mut row: Value = serde_json::from_str(&old).unwrap();
    let mut history = String::new();
    for i in 0..1000 {
        row["local_id"] = json!(format!("b{i}"));
        history.push_str(&row.to_string());
        history.push('\n');
    }
    fs::write(&file, history).unwrap();
    bench(&rig, &["par", "--metric", "x", "--", "echo x: 2"]);
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(text.lines().count(), 1000);
    assert!(text.lines().last().unwrap().contains("\"value\":2.0"));
    // An interrupted import can have a partial UTF-8 character. Never
    // replace the whole experiment history with one new observation.
    let mut damaged = text.into_bytes();
    damaged.push(0xc3);
    fs::write(&file, &damaged).unwrap();
    let attempt = bench(&rig, &["par", "--metric", "x", "--", "echo x: 3"]);
    assert!(!attempt.status.success(), "{attempt:?}");
    assert!(fs::read(&file).unwrap() == damaged);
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
fn a_remote_measurement_keeps_the_sent_tree_after_snapshot_pruning() {
    let rig = Rig::new();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/ssh.sh");
    symlink(fs::canonicalize(fake).unwrap(), rig.home.join("bin/ssh")).unwrap();
    rig.config("[machines.lab]\nhost = \"lab.invalid\"");
    fs::write(rig.repo.join("a.txt"), "not committed\n").unwrap();
    let done = rig.cli(&["on", "lab", "--", "echo loss: 7"]);
    assert!(done.status.success(), "{done:?}");
    let run = &rig.json(&["machines"])["ended"][0];
    let id = run["id"].as_str().unwrap();
    let record: Value =
        serde_json::from_str(&rig.read(&format!(".local/state/oms/runs/{id}/run.json"))).unwrap();
    let remote = &record["remote"];
    let commit = remote["commit"].as_str().unwrap();
    let tree = remote["tree"].as_str().unwrap();
    assert_eq!(
        rig.git(&["rev-parse", &format!("{commit}^{{tree}}")])
            .trim(),
        tree
    );
    rig.git(&["prune", "--expire=now"]);
    assert!(
        rig.git(&["rev-parse", &format!("--disambiguate={commit}")])
            .trim()
            .is_empty()
    );
    let import = bench(&rig, &["fit", "--metric", "loss", "--from", id]);
    assert!(import.status.success(), "{import:?}");
    assert_eq!(records(&rig, "fit")[0]["tree"], tree);
    assert_eq!(records(&rig, "fit")[0]["value_source"], "output");
    let local = bench(&rig, &["here", "--metric", "loss", "--", "echo", "loss: 7"]);
    assert!(local.status.success(), "{local:?}");
    assert_eq!(records(&rig, "here")[0]["tree"], tree);
    assert!(
        out(&bench(&rig, &["fit", "--where", &format!("tree={tree}")]))
            .contains("(the files here now)")
    );
}

#[test]
fn the_number_of_a_command_on_another_computer_is_read_from_its_output() {
    let rig = Rig::new();
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake/ssh.sh");
    symlink(fs::canonicalize(fake).unwrap(), rig.home.join("bin/ssh")).unwrap();
    rig.config("[machines.lab]\nhost = \"lab.invalid\"");
    // A private file stays here, and the code is the same without it.
    fs::write(rig.repo.join(".env"), "A=1\n").unwrap();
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
        first.status.success()
            && err(&first).contains("[fit 0.5 at ")
            && !err(&first).contains("not on the files here now"),
        "{first:?}"
    );
    // The same code twice: repeats, not a change.
    let second = go(&ids[1]);
    assert!(
        err(&second).contains(": this code: n=2, mean 0.45, median 0.45, min 0.4, max 0.5, sd "),
        "{second:?}"
    );
    // One run read again is still one run.
    go(&ids[1]);
    let again = go(&ids[1]);
    assert!(err(&again).contains(": this code: n=2, "), "{again:?}");
    assert_eq!(records(&rig, "fit").len(), 2);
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
        last["computer"].is_string() && last["commit"].is_string() && last["workspace"].is_string(),
        "{last}"
    );
    assert!(out(&bench(&rig, &["fit"])).contains("(the files here now)"));
    // A file here may be any run's: of a run elsewhere only its conditions count.
    let file = rig.home.join("fetched.json");
    fs::write(&file, r#"{"loss": 0.1, "dataset": {"name": "casf"}}"#).unwrap();
    let path = file.to_str().unwrap();
    let words = [
        "fit", "--metric", "loss", "--lower", "--from", &ids[1], "--meta", path,
    ];
    assert!(bench(&rig, &words).status.success());
    let last = &records(&rig, "fit")[1];
    assert_eq!(last["value_source"], "output");
    assert_eq!(
        (&last["value"], &last["conditions"]["dataset"]),
        (&json!(0.4), &json!("casf"))
    );
    // A run that was given a dataset brings it along, and what the user says wins.
    let base = "[machines.lab]\nhost = \"lab.invalid\"\n";
    let sets = "datasets = { \"casf@2016\" = \"~/casf\", \"bare@1\" = \"~/\" }";
    rig.config(&format!("{base}{sets}"));
    rig.put("far/casf/VERSION", "2016\n");
    let run = |data: &str| {
        let done = rig.cli(&["on", "lab", "--data", data, "--", "echo auc: 1"]);
        let text = err(&done);
        let start = text.find("[m").unwrap() + 1;
        text[start..text[start..].find(' ').unwrap() + start].to_string()
    };
    let read = |id: &str, more: &[&str]| {
        let words = ["data", "--metric", "auc", "--from", id];
        let done = bench(&rig, &[&words, more].concat());
        assert!(done.status.success(), "{done:?}");
        let last = records(&rig, "data").pop().unwrap()["conditions"].take();
        (last, err(&done))
    };
    let casf = run("casf@2016");
    let (kept, said) = read(&casf, &[]);
    assert_eq!(
        kept,
        json!({"dataset": "casf", "dataset_version": "2016"}),
        "{said}"
    );
    let (kept, said) = read(&casf, &["--set", "dataset_version=2020"]);
    assert_eq!(kept["dataset_version"], "2020");
    let differs = "[dataset_version 2020 was given; the run had casf@2016]";
    assert!(said.contains(differs), "{said}");
    let (kept, said) = read(&run("bare@1"), &[]);
    assert_eq!(kept["dataset_version"], "unknown");
    assert!(said.contains("bare@1 (version not checked)"), "{said}");
    // One run read into another benchmark leaves this one's reading alone.
    let other = bench(&rig, &["epochs", "--metric", "loss", "--from", &ids[1]]);
    assert!(other.status.success(), "{other:?}");
    assert_eq!(
        (records(&rig, "fit").len(), records(&rig, "epochs").len()),
        (2, 1)
    );
    // A reading again that fails keeps the one with a value.
    let words = [
        "fit",
        "--metric",
        "loss",
        "--lower",
        "--from",
        &ids[1],
        "--meta",
        "/nonexistent.json",
    ];
    let failed = bench(&rig, &words);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    assert!(
        err(&failed).contains(&format!(
            "the earlier reading of {} has a value and stays",
            ids[1]
        )),
        "{failed:?}"
    );
    let kept: Vec<_> = records(&rig, "fit")
        .iter()
        .map(|r| r["value"].clone())
        .collect();
    assert_eq!(kept, [json!(0.5), json!(0.4)]);
    // Once the code here changes, an old run's number is not the current code's.
    fs::write(rig.repo.join("a.txt"), "changed\n").unwrap();
    let old = go(&ids[0]);
    assert!(
        err(&old).contains("not on the files here now: its number is not the current code's"),
        "{old:?}"
    );
    assert!(!out(&bench(&rig, &["fit"])).contains("(the files here now)"));
    let unknown = go("mnothing");
    assert!(
        err(&unknown).contains("no command `mnothing` was started"),
        "{unknown:?}"
    );
    // A result of the run itself also has the number, by its path there or here; one whose
    // path does not name the run has not: others write there too.
    let write = |to: &str, speed: u32| {
        let json =
            format!(r#"{{"size": 42, "speed": {speed}, "hardware": {{"gpu_model": "A100"}}}}"#);
        // An intermediate printed value must not outrank a verified, run-specific report.
        let command = format!(
            "mkdir -p out/$OMS_RUN && echo '{json}' >{to}{}",
            if to.ends_with("both.json") {
                " && echo speed: 999"
            } else {
                ""
            }
        );
        let done = rig.cli(&["on", "lab", "--", &command]);
        let text = err(&done);
        let start = text.find("[m").unwrap() + 1;
        text[start..text[start..].find(' ').unwrap() + start].to_string()
    };
    fs::write(rig.repo.join(".gitignore"), "out/\n").unwrap();
    let speed = |id: &str, file: &str| {
        let words = ["speed", "--metric", "speed", "--from", id, "--meta", file];
        let done = bench(&rig, &words);
        let last = records(&rig, "speed").pop().unwrap_or_default();
        (done, last["value"].clone(), last["conditions"].clone())
    };
    let both = write("out/$OMS_RUN/both.json", 11);
    let (done, value, _) = speed(&both, &format!("out/{both}/both.json"));
    assert_eq!(value, json!(11.0), "{done:?}");
    assert_eq!(records(&rig, "speed")[0]["value_source"], "report");
    assert!(out(&bench(&rig, &["speed", "--csv"])).contains("\"report\""));
    let own = write("out/$OMS_RUN/a.json", 7);
    let (done, value, kept) = speed(&own, &format!("out/{own}/a.json"));
    assert_eq!(
        (value, &kept["gpu_model"]),
        (json!(7.0), &json!("A100")),
        "{done:?}"
    );
    for _ in 0..2 {
        let batch = bench(
            &rig,
            &[
                "combined",
                "--metric",
                "speed",
                "--metric",
                "size:lower:MB",
                "--from",
                &own,
                "--meta",
                &format!("out/{own}/a.json"),
            ],
        );
        assert!(batch.status.success(), "{batch:?}");
    }
    let rows = records(&rig, "combined");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["value"], 42.0);
    assert_eq!(rows[1]["from"], own);
    assert!(Path::new(rows[1]["manifest"].as_str().unwrap()).is_file());
    let shared = write("./out/a.json", 8);
    let (done, _, _) = speed(&shared, "out/a.json");
    let why = format!("nobody can tell that {shared} wrote");
    assert!(
        !done.status.success() && err(&done).contains(&why),
        "{done:?}"
    );
    // The copy here by its own path; a file here that did not come of the run is nobody's.
    let got = out(&rig.cli(&["attach", &own, "--get", "out/$OMS_RUN/a.json"]));
    let copy = format!(".local/state/oms/remote/files/{own}/out/{own}/a.json");
    let copy = rig.home.join(copy);
    let (done, value, _) = speed(&own, copy.to_str().unwrap());
    assert_eq!(value, json!(7.0), "{done:?} {got}");
    let far = rig.home.join("far").join(format!("{own}.json"));
    for made in [far, copy.with_file_name("eval.json")] {
        fs::write(&made, r#"{"speed": 6}"#).unwrap();
        let (done, _, _) = speed(&own, made.to_str().unwrap());
        let why = format!("not one that came from the last attempt of {own}: only its conditions");
        assert!(
            !done.status.success() && err(&done).contains(&why),
            "{done:?}"
        );
    }
    // What was changed here is not what the run wrote.
    fs::write(&copy, r#"{"speed": 70}"#).unwrap();
    let (done, _, _) = speed(&own, "out/$OMS_RUN/a.json");
    assert!(
        !done.status.success() && err(&done).contains("not the one that was fetched"),
        "{done:?}"
    );
    let (done, _, _) = speed(&own, "out/none.json");
    assert!(
        !done.status.success() && err(&done).contains("nothing there matches out/none.json"),
        "{done:?}"
    );
}

#[test]
fn conditions_from_flags_and_a_results_file_decide_what_compares() {
    let rig = Rig::new();
    let file = rig.home.join("results.json");
    let path = file.to_str().unwrap();
    let source = rig.home.join("source.json");
    let run = format!("cp {} {path}", source.display());
    // Each run is of other code, which writes what it is given.
    let quality = |extra: &[&str], json: &str| {
        fs::write(&source, json).unwrap();
        fs::write(rig.repo.join("a.txt"), json).unwrap();
        let words = [
            &[
                "acc", "--metric", "auc", "--kind", "quality", "--meta", path,
            ],
            extra,
            &["--", &run],
        ];
        bench(&rig, &words.concat())
    };
    let data = r#""dataset": {"name": "casf", "version": "2016", "split": "test"}, "configuration": {"evaluation_budget": 100}"#;
    let first = quality(
        &["--set", "gpu_model=A100"],
        &format!("{{{data}, \"metrics\": {{\"auc\": 0.8}}}}"),
    );
    assert!(
        first.status.success() && err(&first).contains("[acc 0.8 at "),
        "{first:?}"
    );
    let kept = &records(&rig, "acc")[0];
    assert_eq!(
        (
            &kept["kind"],
            &kept["conditions"]["split"],
            &kept["conditions"]["gpu_model"],
            &kept["repository"]
        ),
        (
            &Value::from("quality"),
            &Value::from("test"),
            &Value::from("A100"),
            &Value::from("repo")
        ),
        "{kept}"
    );
    // Another GPU does not change what an accuracy means.
    let other_gpu = quality(
        &["--set", "gpu_model=H100"],
        &format!(
            r#"{{{data}, "auc": 0.9, "experiment_id":"e2", "parent_experiment":"e1", "artifact_id":"summary.2"}}"#
        ),
    );
    let rows = records(&rig, "acc");
    assert!(rows[0].get("experiment_id").is_none());
    assert_eq!(rows[1]["experiment_id"], "e2");
    assert_eq!(rows[1]["parent_experiment"], "e1");
    assert_eq!(rows[1]["artifact_id"], "summary.2");
    assert!(rows[1]["conditions"].get("experiment_id").is_none());
    assert!(
        err(&other_gpu).contains("12.5% better than the last (0.8 at "),
        "{other_gpu:?}"
    );
    assert!(err(&other_gpu).contains("[comparable]\n"), "{other_gpu:?}");
    // Another dataset, or a budget nobody wrote down, does.
    let other = data.replace("casf", "pdbbind");
    let text = err(&quality(&[], &format!("{{{other}, \"auc\": 0.95}}")));
    assert!(
        text.contains("incomparable against 0.9 at ") && text.contains("other dataset (casf)"),
        "{text}"
    );
    let unknown = data.replace(r#", "configuration": {"evaluation_budget": 100}"#, "");
    let text = err(&quality(&[], &format!("{{{unknown}, \"auc\": 0.95}}")));
    assert!(
        text.contains("unknown against") && text.contains("evaluation_budget unknown for this run"),
        "{text}"
    );

    // Two missing dataset identities must not establish a new best or a repeat.
    let missing = data.replace("casf", "unknown");
    for score in [0.97, 0.99] {
        let reading = quality(&[], &format!("{{{missing}, \"auc\": {score}}}"));
        let text = err(&reading);
        assert!(
            reading.status.success() && text.contains("unknown against"),
            "{text}"
        );
        assert!(
            !text.contains("best so far") && !text.contains("this code:"),
            "{text}"
        );
    }
    // Incomplete or not finite: no value, exit 1, and why.
    for (json, why) in [
        (r#"{"auc": 0.9, "status":"partial"}"#, "marked incomplete"),
        (r#"{"auc": 0.9, "status":"RUNNING"}"#, "marked incomplete"),
        (
            r#"{"auc": 0.9, "final":false, "experiment_id":"snapshot"}"#,
            "marked incomplete",
        ),
        (r#"{"auc": 0.9, "status":"failed"}"#, "marked unsuccessful"),
        (r#"{"auc": 0.9"#, "ends too early: the output is incomplete"),
        (r#"{"auc": NaN}"#, "has auc = NaN, not a finite number"),
        (r#"{"auc": "Infinity"}"#, "not a finite number"),
    ] {
        let bad = quality(&[], json);
        assert_eq!(bad.status.code(), Some(1), "{bad:?}");
        assert!(
            err(&bad).contains(why) && err(&bad).contains("no value recorded"),
            "{bad:?}"
        );
    }
    for entry in records(&rig, "acc").iter().rev().take(7) {
        assert_eq!(entry["exit"], 1);
        assert!(entry["value"].is_null());
        assert!(entry["failure"].is_string());
        assert!(entry.get("experiment_id").is_none());
    }
    let unsafe_id = quality(
        &[],
        r#"{"auc":0.9,"experiment_id":"../private","artifact_id":"https://private/report"}"#,
    );
    assert!(unsafe_id.status.success());
    assert!(!err(&unsafe_id).contains("private"));
    let rows = records(&rig, "acc");
    let last = rows.last().unwrap();
    assert!(last.get("experiment_id").is_none() && last.get("artifact_id").is_none());
    // NaN elsewhere in the file is no matter, and a metric at the top named like a
    // condition is no condition.
    let fine = quality(
        &[],
        &format!("{{{data}, \"curve\": [NaN, 1], \"precision\": 0.83, \"auc\": 0.97}}"),
    );
    assert!(fine.status.success(), "{fine:?}");
    let kept = records(&rig, "acc").pop().unwrap();
    assert!(kept["conditions"].get("precision").is_none(), "{kept}");
    let inf = bench(&rig, &["acc", "--metric", "auc", "--", "echo auc: inf"]);
    assert!(
        err(&inf).contains("auc is inf, not a finite number"),
        "{inf:?}"
    );
    // A file this run did not write, even one written the moment before, gives
    // neither a number nor conditions of this run.
    for (json, command) in [
        (r#"{"auc": 0.99}"#, "true"),
        (r#"{"dataset": {"name": "old"}}"#, "echo auc: 0.5"),
    ] {
        fs::write(&file, json).unwrap();
        let words = ["acc", "--metric", "auc", "--meta", path, "--", command];
        let stale = bench(&rig, &words);
        assert_eq!(stale.status.code(), Some(1), "{stale:?}");
        assert!(
            err(&stale).contains("was not written by this run: neither its auc nor its conditions"),
            "{stale:?}"
        );
        let kept = records(&rig, "acc").pop().unwrap();
        assert!(kept["value"].is_null() && kept["conditions"].get("dataset").is_none());
    }
    let wrong = bench(
        &rig,
        &["acc", "--metric", "auc", "--set", "gpu", "--", "true"],
    );
    assert!(err(&wrong).contains("`gpu` is no KEY=VALUE"), "{wrong:?}");
    let listed = out(&bench(&rig, &["acc"]));
    assert!(
        listed
            .lines()
            .next()
            .unwrap()
            .contains("quality dataset=casf "),
        "{listed}"
    );
}

#[test]
fn a_report_records_multiple_metrics_from_one_execution_and_marks_partial_batches() {
    let rig = Rig::new();
    let read = |text: &str| {
        rig.put("input.json", text);
        bench(
            &rig,
            &[
                "--json",
                "train",
                "--metric",
                "ms:lower:ms:speed",
                "--metric",
                "auc:higher::quality",
                "--meta",
                "../report.json",
                "--",
                "echo x >> ../calls; cp ../input.json ../report.json; echo auc=1",
            ],
        )
    };
    let complete = read(
        r#"{"metrics":{"ms":8,"auc":0.8},"experiment_id":"x","mlflow_run_id":"xyz","runtime":{"compiler":"test"}}"#,
    );
    assert!(complete.status.success(), "{complete:?}");
    let rows = records(&rig, "train");
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&complete.stdout).unwrap(),
        rows
    );
    assert!(err(&complete).contains("auc=1"));
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["unit"], " ms");
    assert_eq!(rows[0]["lower"], true);
    assert_eq!(rows[1]["kind"], "quality");
    assert_eq!(rows[1]["value"], 0.8);
    assert!(rows[0]["local_id"].is_string());
    assert_eq!(rows[0]["local_id"], rows[1]["local_id"]);
    assert!(rows.iter().all(|r| r["experiment_id"] == "x"
        && r["mlflow_run_id"] == "xyz"
        && r["conditions"]["compiler"] == "test"));
    assert_eq!(rig.json(&["bench"])[0]["runs"], 1);
    let incomplete = read(r#"{"metrics":{"ms":6}}"#);
    assert!(!incomplete.status.success() && err(&incomplete).contains("partial batch"));
    let rows = records(&rig, "train");
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&incomplete.stdout).unwrap(),
        &rows[2..]
    );
    assert_eq!(rows.len(), 4);
    assert!(rows[2]["partial"] == true && rows[3]["partial"] == true);
    assert!(
        rows[3]["value"].is_null(),
        "a missing report value must not come from stdout"
    );
    assert_eq!(rows[2]["value"], 6.0);
    assert_eq!(rig.read("calls"), "x\nx\n");
}

#[test]
fn a_regression_requires_complete_measurements_and_fires_once_across_restarts() {
    let rig = Rig::new();
    let measure = |rate: u32, complete: bool| {
        let mut input = json!({"metrics":{"rate":rate}});
        if complete {
            input["metrics"]["accuracy"] = json!(0.95);
        }
        rig.put("input.json", &input.to_string());
        let read = bench(
            &rig,
            &[
                "train",
                "--metric",
                "rate:higher:items:speed",
                "--metric",
                "accuracy:higher",
                "--set",
                "gpu_count=1",
                "--set",
                "gpu_model=A100",
                "--set",
                "precision=fp32",
                "--set",
                "seed=7",
                "--meta",
                "../report.json",
                "--",
                "cp ../input.json ../report.json",
            ],
        );
        assert_eq!(read.status.success(), complete, "{read:?}");
        if !complete {
            let said = err(&read);
            assert!(
                said.contains("comparison withheld")
                    && !said.contains("worse")
                    && !said.contains("best so far"),
                "{said}"
            );
        }
        records(&rig, "train").pop().unwrap()["local_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let baseline = measure(100, true);
    let mut server = rig.serve();
    server.call("schedule.set", json!({"session":"bench", "cwd":rig.repo, "watch":"regression:train:rate", "remind":"check rate"})).unwrap();
    drop(server);
    let partial = measure(85, false);
    measure(80, false);
    let compare = |a: &str, b: &str| {
        let got = bench(
            &rig,
            &["--json", "train", "--baseline", a, "--candidate", b],
        );
        assert!(!got.status.success());
        serde_json::from_slice::<Value>(&got.stdout).unwrap()["status"].clone()
    };
    assert_eq!(compare(&baseline, &partial), "insufficient_evidence");
    assert_eq!(compare(&partial, &baseline), "insufficient_evidence");
    let dir = rig.home.join(".local/state/oms/bench");
    let path = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|p| p.path())
        .find(|p| p.extension().is_some_and(|ext| ext == "jsonl"))
        .unwrap();
    let book = ".local/state/oms/schedules/book.json";
    let since = rig.schedules()[0]["created_at"].as_i64().unwrap() - 20;
    // The serving core has exited. Give the fixture distinct seconds without a wall-clock wait.
    let tick = |fires: u64| {
        let mut history = String::new();
        for (i, mut row) in records(&rig, "train").into_iter().enumerate() {
            row["started_at"] = json!(since + (i / 2) as i64);
            history.push_str(&row.to_string());
            history.push('\n');
        }
        fs::write(&path, history).unwrap();
        let mut data: Value = serde_json::from_str(&rig.read(book)).unwrap();
        data["schedules"][0]["created_at"] = json!(since);
        data["schedules"][0]["sample"] = Value::Null;
        rig.put(book, &data.to_string());
        assert!(rig.cli(&["schedule", "tick"]).status.success());
        let state = rig.schedules();
        assert_eq!(state[0]["fires"], fires, "{state:?}");
    };
    tick(0);
    measure(75, true);
    tick(0);
    let worse = measure(70, true);
    assert_eq!(compare(&baseline, &worse), "failed");
    tick(1);
    for _ in 0..2 {
        assert!(rig.cli(&["schedule", "tick"]).status.success());
        assert_eq!(rig.schedules()[0]["fires"], 1);
    }
    assert!(rig.model_calls().is_empty());
}

#[test]
fn every_seed_must_meet_both_the_speed_and_quality_targets() {
    let rig = Rig::new();
    let measure = |ms: u32, accuracy: f64, seed: &str, budget: u32| {
        rig.put(
            "input.json",
            &json!({"metrics":{"ms":ms,"score":accuracy}}).to_string(),
        );
        let result = bench(
            &rig,
            &[
                "train",
                "--metric",
                "ms:lower:ms:speed",
                "--metric",
                "score:higher::quality",
                "--meta",
                "../report.json",
                "--set",
                "gpu_count=0",
                "--set",
                "cpu_model=lab",
                "--set",
                "precision=f32",
                "--set",
                "dataset=toy",
                "--set",
                "dataset_version=v1",
                "--set",
                "split=test",
                "--set",
                &format!("evaluation_budget={budget}"),
                "--set",
                &format!("seed={seed}"),
                "--",
                "cp ../input.json ../report.json",
            ],
        );
        assert!(result.status.success(), "{result:?}");
        records(&rig, "train").pop().unwrap()["local_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = measure(100, 0.9, "1", 50);
    let second = measure(100, 0.9, "2", 50);
    let quick = measure(80, 0.901, "1", 50);
    let compare = |other: &str, minimum: &str, expected: &str| {
        let result = bench(
            &rig,
            &[
                "--json",
                "train",
                "--min-seeds",
                minimum,
                "--baseline",
                &first,
                "--baseline",
                &second,
                "--candidate",
                other,
                "--candidate",
                &quick,
                "--target",
                "ms=gain:15",
                "--target",
                "score=min:0.89",
                "--target",
                "score=tolerance:0.005",
            ],
        );
        let verdict: Value =
            serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{result:?}"));
        assert_eq!(verdict["status"], expected, "{verdict}");
        assert_eq!(result.status.success(), expected == "passed");
    };
    let good = measure(82, 0.898, "2", 50);
    compare(&good, "2", "passed");
    compare(&good, "3", "insufficient_evidence");
    compare(&quick, "2", "insufficient_evidence");
    compare(&measure(60, 0.8, "2", 50), "2", "failed");
    compare(&measure(94, 1.0, "2", 50), "2", "failed");
    compare(&measure(60, 1.0, "2", 20), "2", "insufficient_evidence");
    compare(
        &measure(60, 1.0, "unknown", 50),
        "2",
        "insufficient_evidence",
    );
    compare(&measure(60, 1.0, "3", 50), "2", "insufficient_evidence");
    assert!(rig.model_calls().is_empty());
}

#[test]
fn comparison_requires_every_metric_and_export_keeps_the_scope_of_the_query() {
    let rig = Rig::new();
    let measure = |ms: i32, accuracy: f64, seed: u32| {
        rig.put(
            "input.json",
            &json!({"metrics":{"ms":ms,"accuracy":accuracy},
            "experiment_id":"x","configuration":{"seed":seed}})
            .to_string(),
        );
        let read = bench(
            &rig,
            &[
                "train",
                "--metric",
                "ms:lower:ms",
                "--metric",
                "accuracy:higher",
                "--meta",
                "../report.json",
                "--",
                "cp ../input.json ../report.json",
            ],
        );
        assert!(read.status.success(), "{read:?}");
        records(&rig, "train").pop().unwrap()["local_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let baseline = measure(100, 0.8, 1);
    let faster = measure(80, 0.79, 1);
    let better = measure(80, 0.81, 1);
    let other = measure(80, 0.9, 2);
    let compare = |candidate: &str, more: &[&str]| {
        bench(
            &rig,
            &[
                &[
                    "train",
                    "--baseline",
                    &baseline,
                    "--candidate",
                    candidate,
                    "--target",
                    "ms=gain:15",
                    "--target",
                    "accuracy=min:0.78",
                ],
                more,
            ]
            .concat(),
        )
    };
    assert!(!compare(&faster, &[]).status.success());
    let allowed = compare(&faster, &["--target", "accuracy=tolerance:0.011"]);
    assert!(allowed.status.success(), "{allowed:?}");
    assert!(compare(&better, &[]).status.success());
    assert!(!compare(&other, &[]).status.success());
    assert!(
        !compare(&better, &["--target", "missing=min:0"])
            .status
            .success()
    );
    assert!(
        !compare(&better, &["--target", "ms=max:75"])
            .status
            .success()
    );
    let find = [
        "--where",
        "metric=ms",
        "--where",
        "experiment=x",
        "--where",
        "seed=2",
    ];
    let selected = rig.json(&[&["bench"], &find[..]].concat());
    assert_eq!(selected.as_array().unwrap().len(), 1);
    assert_eq!(selected[0]["local_id"], other);
    let export = bench(&rig, &[&["--csv"], &find[..]].concat());
    let text = out(&export);
    assert!(
        export.status.success() && text.contains(&other) && !text.contains(&faster),
        "{export:?}"
    );
    assert_eq!(text.lines().count(), 2);
    let odd = bench(&rig, &["=1+2", "--metric", "a", "--", "echo a=2"]);
    assert!(odd.status.success(), "{odd:?}");
    let csv = out(&bench(&rig, &["--csv"]));
    assert!(csv.contains("\"'=1+2\""), "{csv}");
}
