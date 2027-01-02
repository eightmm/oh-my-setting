//! Real-binary AI-callable CLI parity tests (`run --of`, `team`, `memory`, `job`, `changes`, `schedule add|show`).
use crate::rig::Rig;
use serde_json::{Value, json};
use std::{io::Write, process::Stdio};

#[test]
fn run_verify_of_independent_account() {
    let rig = Rig::new();
    let written = rig.json(&[
        "run",
        "--action",
        "delegate",
        "--write",
        "FAKE=edit change it",
    ]);
    assert_eq!(written["run"]["status"], json!("succeeded"));
    let id = written["run"]["id"].as_str().unwrap();

    let verified = rig.json(&["run", "--action", "verify", "--of", id, "check it"]);
    assert_eq!(verified["run"]["status"], json!("succeeded"));
    assert_ne!(verified["run"]["provider"], written["run"]["provider"]);
}

#[test]
fn team_independent_batch_and_show() {
    let rig = Rig::new();
    let indep = rig.json(&[
        "team",
        "independent",
        "--account",
        "codex",
        "--account",
        "claude",
        "compare this",
    ]);
    assert_eq!(indep["group"]["status"], json!("done"));
    let gid = indep["group"]["id"].as_str().unwrap();

    let shown = rig.json(&["team", "show", gid]);
    assert_eq!(shown["group"]["id"], json!(gid));
    assert_eq!(shown["runs"].as_array().unwrap().len(), 2);

    let spec = json!([
        {"task": "FAKE=put PUT=part1.txt", "scope": ["part1.txt"]},
        {"task": "FAKE=put PUT=part2.txt", "scope": ["part2.txt"]}
    ])
    .to_string();
    let mut child = rig
        .command()
        .args(["--json", "team", "batch", "--spec", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(spec.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let batch: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(batch["group"]["status"], json!("done"));
    assert!(!batch["group"]["combined"]["patch"].is_null());
}

#[test]
fn memory_save_recall_forget_and_refusals() {
    let rig = Rig::new();
    let saved = rig.json(&["memory", "save", "uses cargo locked for builds"]);
    let id = saved["entry"]["id"].as_str().unwrap();
    assert_eq!(saved["entry"]["source"], json!("inferred"));

    let recalled = rig.json(&["memory", "recall", "cargo locked"]);
    assert_eq!(recalled["entries"].as_array().unwrap().len(), 1);
    assert_eq!(recalled["entries"][0]["id"], json!(id));

    let forgot = rig.json(&["memory", "forget", id]);
    assert_eq!(forgot["entry"]["status"], json!("obsolete"));

    let bad_scope = rig.cli(&["memory", "save", "--scope", "user", "global pref"]);
    assert!(!bad_scope.status.success());

    let bad_secret = rig.cli(&["memory", "save", "api key sk-1234567890abcdef1234567890"]);
    assert!(!bad_secret.status.success());
}

#[test]
fn job_records_success_and_failure_cause() {
    let rig = Rig::new();
    let ok = rig.cli(&["--json", "job", "--", "echo hi"]);
    assert!(ok.status.success(), "{ok:?}");
    let ok_json: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(ok_json["run"]["status"], json!("succeeded"));
    assert!(ok_json["text"].as_str().unwrap().contains("hi"));

    let fail = rig.cli(&[
        "--json",
        "job",
        "--",
        "sh -c 'echo \"error[E0308]: mismatched types\" >&2; exit 1'",
    ]);
    assert_eq!(fail.status.code(), Some(1));
    let fail_json: Value = serde_json::from_slice(&fail.stdout).unwrap();
    assert_eq!(fail_json["run"]["status"], json!("failed"));
    assert_eq!(fail_json["run"]["failure_cause"]["cause"], json!("code"));
}

#[test]
fn changes_list_and_show_worker_diff() {
    let rig = Rig::new();
    let written = rig.json(&[
        "run",
        "--action",
        "delegate",
        "--write",
        "FAKE=edit change it",
    ]);
    let id = written["run"]["id"].as_str().unwrap();

    let listed = rig.json(&["changes", "list"]);
    assert!(listed["entries"].is_array());

    let shown = rig.json(&["changes", "show", id]);
    assert!(shown["text"].as_str().unwrap().contains("changed"));
}

#[test]
fn schedule_add_show_and_refusals() {
    let rig = Rig::new();
    let added = rig.json(&[
        "schedule",
        "add",
        "--task",
        "check status",
        "--in-minutes",
        "60",
    ]);
    let id = added["schedule"]["id"].as_str().unwrap();
    assert_eq!(added["schedule"]["state"], json!("active"));

    let shown = rig.json(&["schedule", "show", id]);
    assert_eq!(shown["schedule"]["id"], json!(id));

    let missing_when = rig.cli(&["schedule", "add", "--task", "oops"]);
    assert!(!missing_when.status.success());

    let bad_ci = rig.cli(&["schedule", "add", "--task", "oops", "--ci", "done"]);
    assert!(!bad_ci.status.success());
}
