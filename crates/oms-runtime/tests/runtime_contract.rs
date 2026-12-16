#![forbid(unsafe_code)]
use oms_runtime::services::{RepositoryView, RuntimeRoots};
use oms_runtime::{Result, Services, Unavailable, run};
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn alloc_short_runtime_dir() -> PathBuf {
    use std::os::unix::fs::DirBuilderExt;
    let pid = std::process::id();
    for raw_base in [std::env::temp_dir(), PathBuf::from("/tmp")] {
        let Ok(base) = std::fs::canonicalize(&raw_base) else {
            continue;
        };
        for _ in 0..1000 {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let cand = base.join(format!("oms-rt-{pid}-{n}"));
            if cand.to_string_lossy().len() > 48 {
                break;
            }
            match std::fs::DirBuilder::new().mode(0o700).create(&cand) {
                Ok(()) => return cand,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(_) => break,
            }
        }
    }
    panic!("cannot allocate short 0700 runtime directory");
}

struct Fixture(PathBuf, PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "oms-runtime-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = std::fs::canonicalize(path).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&path)
                .status()
                .unwrap()
                .success()
        );
        Self(path, alloc_short_runtime_dir())
    }
    fn runtime_dir(&self) -> &Path {
        &self.1
    }
    fn child_command(&self, name: &str) -> std::process::Command {
        let mut cmd = std::process::Command::new("bash");
        cmd.args([
            "--noprofile",
            "--norc",
            "-c",
            "umask 077; exec \"$@\"",
            "--",
        ])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env_remove("OMS_HARNESS_CHILD")
        .env_remove("OMS_HARNESS_DELEGATE_DEPTH")
        .env_remove("OMS_REMOTE_STATE_DIR")
        .env("OMS_LOCK_DIR", self.0.join("locks"))
        .env("XDG_RUNTIME_DIR", self.runtime_dir());
        cmd
    }
    fn run(&self, args: &[&str], interrupted: bool) -> oms_runtime::Response {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        run(
            &args,
            &self.0,
            &self.0,
            &Native,
            &AtomicBool::new(interrupted),
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.1);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Native;

#[test]
fn envelope_pins_shared_bindings_before_selecting_a_git_view() {
    use oms_runtime::storage::Runtime;
    struct Probe(PathBuf);
    impl Services for Probe {
        fn repository_identity(&self, _: &Path) -> Result<RepositoryView> {
            // An append during this read belongs to the next snapshot.
            std::fs::write(&self.0, b"invalid\n").unwrap();
            std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o600)).unwrap();
            Ok(RepositoryView {
                branch: "identity".into(),
                ..Default::default()
            })
        }
        fn repository_view(&self, _: &Path) -> Result<RepositoryView> {
            Ok(RepositoryView {
                branch: "full".into(),
                ..Default::default()
            })
        }
    }
    let source = Fixture::new();
    let state = Fixture::new();
    let roots = RuntimeRoots {
        execution_repo: source.0.clone(),
        state_repo: state.0.clone(),
    };
    let probe = Probe(state.0.join(".oms/evidence/bindings.jsonl"));
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(probe.0.parent().unwrap())
        .unwrap();
    let stop = AtomicBool::new(false);
    let read = || Runtime::snapshot_envelope(&roots, &source.0, &source.0, &probe, &stop);
    assert_eq!(read().unwrap().get("repo").text("branch"), "identity");
    assert!(read().is_err());
    std::fs::write(&probe.0, b"{}\n").unwrap();
    assert_eq!(read().unwrap().get("repo").text("branch"), "full");
    std::fs::remove_file(&probe.0).unwrap();
    let rt = Runtime::open(&source.0, &state.0, &source.0, &probe, &stop).unwrap();
    assert_eq!(rt.repository.branch, "full");
}

#[test]
fn artifact_resolution_replay_keeps_source_and_ordinal_boundaries() {
    use serde_json::json;
    let target = json!({
        "schema":1, "event_id":"failed", "operation_id":"op", "artifact_id":"art",
        "kind":"delegate", "exit":1, "_source":".oms/artifacts/index.jsonl", "_ordinal":1
    });
    let resolver = json!({
        "schema":1, "event_id":"settled", "operation_id":"op", "artifact_id":"art",
        "kind":"artifact-resolution", "resolves_event_id":"failed",
        "parent_event_id":"failed", "resolution":"resolved", "exit":0,
        "_source":".oms/artifacts/index.jsonl", "_ordinal":2
    });
    let replay = |rows: &[serde_json::Value]| {
        let rows = rows
            .iter()
            .map(|row| oms_runtime::value::from_serde(row).unwrap())
            .collect::<Vec<_>>();
        oms_runtime::evidence::resolved_ids(&rows)
    };
    assert_eq!(
        replay(&[target.clone(), resolver.clone()]),
        std::collections::BTreeSet::from(["failed".to_owned()])
    );
    let mut foreign = resolver.clone();
    foreign["_source"] = json!(".oms/lifecycle/events.jsonl");
    assert!(replay(&[target.clone(), foreign.clone()]).is_empty());
    assert!(replay(&[target.clone(), resolver.clone(), foreign]).contains("failed"));
    let mut bad_ordinal = resolver.clone();
    bad_ordinal["_ordinal"] = json!(1);
    assert!(replay(&[target.clone(), bad_ordinal]).is_empty());
    assert!(replay(&[resolver.clone(), target.clone()]).is_empty());
    let mut legacy = resolver.clone();
    legacy["schema"] = json!(true);
    assert!(replay(&[target.clone(), legacy]).is_empty());
    assert!(replay(&[target.clone(), resolver.clone(), target]).is_empty());
}

#[test]
fn peer_pilot_pairs_only_matching_valid_seed_measurements() {
    if child_test("peer_pilot_pairs_only_matching_valid_seed_measurements") {
        return;
    }
    use oms_runtime::value::{from_serde, parse, rows};
    use serde_json::json;
    let f = Fixture::new();
    let stop = AtomicBool::new(false);
    let rt = oms_runtime::storage::Runtime::open(&f.0, &f.0, &f.0, &Native, &stop).unwrap();
    let contract = parse(include_bytes!(
        "../../../docs/examples/peer-consult-experiment.json"
    ))
    .unwrap();
    let registered = oms_runtime::experiment::register(&rt, &contract, "pilot").unwrap();
    let digest = registered.text("contract_digest");
    let record = |arm, seed, exit, relays| {
        let row = json!({"experiment_id":"pilot","contract_digest":digest,"arm":arm,"seed":seed,"exit":exit,
            "metrics":{"human_relays":relays,"verified_completion":1}});
        rt.append(
            Path::new(".oms/experiments/runs.jsonl"),
            &from_serde(&row).unwrap(),
        )
        .unwrap();
    };
    record("baseline", 0, 0, 2);
    record("treatment", 0, 0, 0);
    record("baseline", 1, 0, 2);
    record("treatment", 2, 0, 1);
    record("treatment", 1, 4, 0);
    let summary = oms_runtime::experiment::summarize(&rt, "pilot").unwrap();
    assert_eq!(summary.text("verdict"), "inconclusive");
    let paired = summary.get("paired_metrics").get("human_relays");
    assert_eq!(rows(paired.get("pairs")).len(), 1);
    assert_eq!(
        oms_runtime::value::finite(paired.get("mean_treatment_minus_baseline")),
        Some(-2.0)
    );
    let missing = rows(paired.get("missing"));
    assert_eq!(missing.len(), 2);
    assert!(missing[0].get("treatment_missing").truth());
    assert!(missing[1].get("baseline_missing").truth());
    let tokens = summary.get("paired_metrics").get("total_tokens");
    assert!(rows(tokens.get("pairs")).is_empty());
    assert_eq!(
        tokens.get("mean_treatment_minus_baseline"),
        &oms_runtime::value::Value::Null
    );
}

#[test]
fn external_wait_relations_refuse_foreign_late_results_and_keep_negative_experiments() {
    if child_test(
        "external_wait_relations_refuse_foreign_late_results_and_keep_negative_experiments",
    ) {
        return;
    }
    use serde_json::json;
    let f = Fixture::new();
    let stop = AtomicBool::new(false);
    let mut rt = oms_runtime::storage::Runtime::open(&f.0, &f.0, &f.0, &Native, &stop).unwrap();
    rt.repository.head = "a".repeat(40);
    let write = |path: &str, rows: &[serde_json::Value]| {
        let p = f.0.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let text = rows.iter().map(|v| format!("{v}\n")).collect::<String>();
        std::fs::write(p, text).unwrap();
    };
    let observe = |binding: &serde_json::Value| {
        oms_runtime::external::observe(
            &rt,
            &oms_runtime::value::from_serde(binding).unwrap(),
            false,
        )
        .map(|v| {
            serde_json::from_slice::<serde_json::Value>(&oms_runtime::value::canonical(&v).unwrap())
                .unwrap()
        })
    };
    let ci = json!({"schema":1,"source":"ci","identity":{"repository":"example/repo","head_sha":"a".repeat(40),"workflow_id":7,"run_id":9,"run_attempt":1}});
    assert_eq!(observe(&ci).unwrap()["identity_valid"], false);
    let mut run = json!({"schema":1,"kind":"exact-run-attempt","identity":ci["identity"],"status":"in_progress","conclusion":null,"jobs":[]});
    write(".oms/ci.jsonl", &[run.clone()]);
    assert_eq!(observe(&ci).unwrap()["status"], "running");
    run["status"] = "completed".into();
    run["conclusion"] = "failure".into();
    write(".oms/ci.jsonl", &[run.clone(), run.clone()]);
    let terminal = observe(&ci).unwrap();
    assert_eq!(terminal["status"], "terminal");
    run["updated_at"] = "tomorrow".into();
    write(".oms/ci.jsonl", &[run.clone()]);
    assert_eq!(
        observe(&ci).unwrap()["result_sha256"],
        terminal["result_sha256"]
    );
    run["identity"]["run_attempt"] = 2.into();
    write(".oms/ci.jsonl", &[run]);
    assert!(
        observe(&ci)
            .unwrap_err()
            .message
            .contains("attempt changed")
    );

    let ssh = json!({"schema":1,"source":"ssh","identity":{"op_id":"operation-1","op_tag":"start-1","command_sha256":"b".repeat(64),"snapshot":""}});
    let mut op = ssh["identity"].clone();
    op["schema"] = 1.into();
    op["state"] = "intent".into();
    write(".oms/runtime/remote-ops/operation-1.json", &[op.clone()]);
    assert_eq!(observe(&ssh).unwrap()["status"], "pending");
    op["state"] = "succeeded".into();
    op["exit_code"] = 0.into();
    write(".oms/runtime/remote-ops/operation-1.json", &[op.clone()]);
    assert!(
        observe(&ssh).is_err(),
        "completion without exact start proof must refuse"
    );
    op["remote_meta"] = ssh["identity"].clone();
    write(".oms/runtime/remote-ops/operation-1.json", &[op.clone()]);
    assert_eq!(observe(&ssh).unwrap()["status"], "terminal");
    op["remote_meta"]["op_tag"] = "old-operation".into();
    write(".oms/runtime/remote-ops/operation-1.json", &[op]);
    assert!(observe(&ssh).is_err());

    let slurm = json!({"schema":1,"source":"slurm","identity":{"key":"submission-a","attempt":"attempt-a","job_id":"44","cluster_name":"alpha"}});
    let intent = json!({"schema":1,"type":"intent","key":"submission-a","attempt":"attempt-a"});
    let submitted = json!({"schema":1,"type":"submitted","key":"submission-a","attempt":"attempt-a","job_id":"44","cluster_name":"alpha"});
    let mut result = json!({"schema":1,"type":"reconciled","key":"submission-a","attempt":"attempt-a","job_id":"44","source":"sacct","state":"succeeded","scheduler_exit":"0:0"});
    write(
        ".oms/slurm-submits.jsonl",
        &[intent.clone(), submitted.clone(), result.clone()],
    );
    assert_eq!(
        observe(&slurm).unwrap()["status"],
        "terminal",
        "submitted cluster can supply an unspecified intent cluster"
    );
    result["job_id"] = "45".into();
    write(
        ".oms/slurm-submits.jsonl",
        &[intent.clone(), submitted.clone(), result.clone()],
    );
    assert!(observe(&slurm).is_err());
    result["type"] = "failed".into();
    write(
        ".oms/slurm-submits.jsonl",
        &[intent.clone(), submitted.clone(), result],
    );
    assert!(
        observe(&slurm).is_err(),
        "an allocated job cannot resolve through a generic submission failure"
    );
    let mut later = intent.clone();
    later["attempt"] = "attempt-b".into();
    write(".oms/slurm-submits.jsonl", &[intent, submitted, later]);
    assert!(
        observe(&slurm).is_err(),
        "an old result must not resolve a newer submission attempt"
    );

    let raw = json!({"schema":2,"question":"q","hypothesis":"h","prediction":"p","baseline":{"x":1},"treatment":{"independent_change":"x"},"controlled_variables":{},"metrics":{"primary":{"name":"score","direction":"maximize"}},"seeds":[0],"success":{"min_improvement":1}});
    let contract = oms_runtime::experiment::register(
        &rt,
        &oms_runtime::value::from_serde(&raw).unwrap(),
        "exp",
    )
    .unwrap();
    let contract_digest = contract.text("contract_digest");
    let row = |arm: &str, run: &str, score: i32| json!({"schema":1,"run_id":run,"experiment_id":"exp","contract_digest":contract_digest,"arm":arm,"seed":0,"exit":0,"command_exit":0,"metric":"score","metric_value":score,"metrics":{"score":score},"metrics_valid":true,"stale_metrics":false,"metrics_digest":"e".repeat(64)});
    let baseline = row("baseline", "experiment-run-b", 10);
    let mut treatment = row("treatment", "experiment-run-t", 5);
    write(
        ".oms/experiments/runs.jsonl",
        &[baseline.clone(), treatment.clone()],
    );
    let mut binding = json!({"schema":1,"source":"experiment","identity":{"experiment_id":"exp","run_id":"experiment-run-t","contract_digest":contract_digest,"request_sha256":""}});
    let negative = observe(&binding).unwrap();
    assert_eq!(negative["progress"], true);
    assert_eq!(
        negative["experiment"]["summary"]["verdict"],
        "not_supported"
    );
    treatment["run_id"] = "experiment-run-t2".into();
    write(
        ".oms/experiments/runs.jsonl",
        &[baseline.clone(), treatment.clone()],
    );
    binding["identity"]["run_id"] = "experiment-run-t2".into();
    assert_eq!(
        observe(&binding).unwrap()["progress_sha256"],
        negative["progress_sha256"],
        "a new wrapper around the same measurement does not create progress"
    );
    treatment["metrics"] = json!({"score":6});
    write(
        ".oms/experiments/runs.jsonl",
        &[baseline.clone(), treatment.clone()],
    );
    let repeated = observe(&binding).unwrap();
    assert_eq!(
        repeated["progress_sha256"], negative["progress_sha256"],
        "a changed measurement for an already completed preregistered cell is not new progress"
    );
    assert_ne!(repeated["result_sha256"], negative["result_sha256"]);
    treatment["metrics"] = json!({});
    write(
        ".oms/experiments/runs.jsonl",
        &[baseline.clone(), treatment.clone()],
    );
    assert_eq!(
        observe(&binding).unwrap()["progress"],
        false,
        "metrics_valid alone is not proof"
    );
    treatment["seed"] = 9.into();
    write(".oms/experiments/runs.jsonl", &[baseline, treatment]);
    assert!(observe(&binding).is_err());
}
#[test]
fn experiment_next_and_checkpoint_use_frozen_cells_and_checked_bytes() {
    if child_test("experiment_next_and_checkpoint_use_frozen_cells_and_checked_bytes") {
        return;
    }
    use oms_runtime::value::{canonical, from_serde, sha};
    use serde_json::json;
    let f = Fixture::new();
    let spec = json!({"schema":2,"question":"q","hypothesis":"h","prediction":"p","baseline":{"config_digest":"b".repeat(64)},"treatment":{"independent_change":"x","config_digest":"c".repeat(64)},"controlled_variables":{"code_base":"frozen-code","dataset_split":"frozen-split"},"metrics":{"primary":{"name":"score","direction":"maximize"}},"seeds":[0],"success":{"min_improvement":1},"budget":{"runs":3}});
    std::fs::write(f.0.join("experiment.json"), spec.to_string()).unwrap();
    let register = f.run(
        &["experiment", "register", "experiment.json", "--id", "exp"],
        false,
    );
    assert_eq!(
        register.code,
        0,
        "{}",
        String::from_utf8_lossy(&register.stderr)
    );
    let registered: serde_json::Value = serde_json::from_slice(&register.stdout).unwrap();
    let digest = registered["contract_digest"].clone();
    let next = || {
        let out = f.run(&["experiment", "next", "--id", "exp"], false);
        assert_eq!(out.code, 0, "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let write = |rows: &[serde_json::Value]| {
        std::fs::write(
            f.0.join(".oms/experiments/runs.jsonl"),
            rows.iter()
                .map(|row| format!("{row}\n"))
                .collect::<String>(),
        )
        .unwrap()
    };
    assert_eq!(next()["next_action"]["kind"], "input-required");
    assert_eq!(next()["next_action"]["arm"], "baseline");
    assert_eq!(next()["next_action"]["requires_parent_plan"], true);
    let mut baseline = json!({"schema":1,"run_id":"experiment-run-baseline","experiment_id":"exp","contract_digest":digest,"arm":"baseline","seed":0,"profile":"remote","request_sha256":"d".repeat(64),"snapshot":"a".repeat(64),"state":"running","exit":75,"metrics_valid":false});
    write(&[baseline.clone()]);
    assert_eq!(next()["next_action"]["kind"], "wait");
    assert_eq!(
        next()["next_action"]["wait_binding"]["identity"]["run_id"],
        baseline["run_id"]
    );
    baseline["state"] = "succeeded".into();
    baseline["exit"] = 0.into();
    baseline["metrics_valid"] = true.into();
    baseline["metrics_digest"] = "e".repeat(64).into();
    baseline["metrics"] = json!({"score":10});
    let mut failed = baseline.clone();
    failed["run_id"] = "experiment-run-first-failed".into();
    failed["state"] = "failed".into();
    failed["exit"] = 1.into();
    failed["metrics_valid"] = false.into();
    write(&[failed.clone(), baseline.clone()]);
    assert_eq!(
        next()["next_action"]["arm"],
        "treatment",
        "a successful retry supersedes prior failed evidence for the same cell"
    );
    let mut treatment = baseline.clone();
    treatment["run_id"] = "experiment-run-treatment".into();
    treatment["arm"] = "treatment".into();
    treatment["metrics"] = json!({"score":5});
    write(&[failed, baseline.clone(), treatment.clone()]);
    assert_eq!(next()["summary"]["verdict"], "not_supported");
    assert_eq!(next()["next_action"]["kind"], "review-hypothesis");
    treatment["metrics"] = json!({});
    write(&[baseline.clone(), treatment.clone()]);
    assert_eq!(next()["next_action"]["kind"], "inspect");
    // Non-finite and duplicate seed inputs never become complete evidence.
    let invalid = treatment
        .to_string()
        .replace("\"metrics\":{}", "\"metrics\":{\"score\":NaN}");
    std::fs::write(
        f.0.join(".oms/experiments/runs.jsonl"),
        format!("{baseline}\n{invalid}\n"),
    )
    .unwrap();
    assert_eq!(f.run(&["experiment", "next", "--id", "exp"], false).code, 2);
    let mut duplicate = spec.clone();
    duplicate["seeds"] = json!([0, 0]);
    std::fs::write(f.0.join("duplicate.json"), duplicate.to_string()).unwrap();
    assert_eq!(
        f.run(
            &[
                "experiment",
                "register",
                "duplicate.json",
                "--id",
                "duplicate"
            ],
            false
        )
        .code,
        2
    );
    write(&[baseline.clone()]);
    std::fs::create_dir(f.0.join("checkpoints")).unwrap();
    std::fs::write(f.0.join("checkpoints/latest.pt"), b"model-state").unwrap();
    let normalized: serde_json::Value = serde_json::from_slice(
        &std::fs::read(f.0.join(".oms/experiments/contracts/exp.json")).unwrap(),
    )
    .unwrap();
    let evaluation = json!({"metrics":normalized["metrics"],"success":normalized["success"],"invariant_pack":normalized["invariant_pack"]});
    let manifest = json!({"schema":1,"experiment_id":"exp","run_id":baseline["run_id"],"contract_digest":digest,"arm":"baseline","seed":0,"snapshot":baseline["snapshot"],"code_base":"frozen-code","dataset_split":"frozen-split","config_digest":"b".repeat(64),"evaluation_sha256":sha(canonical(&from_serde(&evaluation).unwrap()).unwrap()),"step":42,"rng_state_sha256":"f".repeat(64),"checkpoint":{"path":"checkpoints/latest.pt","size":11,"sha256":sha(b"model-state")}});
    let check = |m: &serde_json::Value| {
        std::fs::write(f.0.join("checkpoint.json"), m.to_string()).unwrap();
        f.run(
            &[
                "experiment",
                "checkpoint",
                "--id",
                "exp",
                "--run-id",
                "experiment-run-baseline",
                "--manifest",
                "checkpoint.json",
                "--path-only",
            ],
            false,
        )
    };
    for timeout in ["18446744073709551615", "-1"] {
        std::fs::write(f.0.join("checkpoint.json"), manifest.to_string()).unwrap();
        assert_eq!(
            f.run(
                &[
                    "experiment",
                    "checkpoint",
                    "--id",
                    "exp",
                    "--run-id",
                    "experiment-run-baseline",
                    "--manifest",
                    "checkpoint.json",
                    "--timeout-seconds",
                    timeout
                ],
                false
            )
            .code,
            2
        );
    }
    let valid = check(&manifest);
    assert_eq!(valid.code, 0, "{}", String::from_utf8_lossy(&valid.stderr));
    assert_eq!(valid.stdout, b"checkpoints/latest.pt\n");
    for (field, value) in [
        ("seed", json!(1)),
        ("run_id", json!("experiment-run-foreign")),
        ("snapshot", json!("9".repeat(64))),
        ("dataset_split", json!("foreign")),
        ("config_digest", json!("9".repeat(64))),
        ("evaluation_sha256", json!("9".repeat(64))),
        ("step", json!(-1)),
        ("rng_state_sha256", json!("")),
    ] {
        let mut wrong = manifest.clone();
        wrong[field] = value;
        assert_ne!(check(&wrong).code, 0, "{field}");
    }
    std::fs::write(f.0.join("checkpoints/latest.pt"), b"model-other").unwrap();
    assert_ne!(
        check(&manifest).code,
        0,
        "same-size changed bytes are refused"
    );
    std::fs::remove_file(f.0.join("checkpoints/latest.pt")).unwrap();
    std::os::unix::fs::symlink("../experiment.json", f.0.join("checkpoints/latest.pt")).unwrap();
    assert_ne!(check(&manifest).code, 0, "links are refused");
}

impl Services for Native {
    fn task_status(&self, _: &Path, _: &Path, _: &[u8]) -> Result<Vec<u8>> {
        Ok(
            br#"{"schema":1,"present":true,"status":"unknown","verification":"unverified","stale":false}"#
                .to_vec(),
        )
    }
    fn resource_action(
        &self,
        repo: &Path,
        state_repo: &Path,
        action: &oms_runtime::services::ResourceAction,
    ) -> Result<oms_runtime::value::Value> {
        use oms_runtime::services::ResourceAction;
        use oms_runtime::value::*;
        assert_eq!(repo, state_repo);
        let (name, policy) = match action {
            ResourceAction::Host => ("host", Value::Null),
            ResourceAction::Status => ("status", Value::Null),
            ResourceAction::Activate { policy } => ("activate", os(policy.as_os_str())),
            ResourceAction::Hold {
                expected_policy_sha256,
            } => {
                assert_eq!(expected_policy_sha256, &"a".repeat(64));
                ("hold", Value::Null)
            }
            ResourceAction::Reconcile {
                policy,
                expected_snapshot_sha256,
                reason,
            } => {
                assert_eq!(expected_snapshot_sha256, &"a".repeat(64));
                assert_eq!(reason, "resume drained work");
                ("reconcile", os(policy.as_os_str()))
            }
            ResourceAction::RetireTeam {
                team_id,
                spec_sha256,
                expected_revision,
            } => {
                assert_eq!(team_id, "team-a");
                assert_eq!(spec_sha256, &"a".repeat(64));
                assert_eq!(*expected_revision, 1);
                ("retire-team", Value::Null)
            }
            ResourceAction::DiscardWrite {
                operation_id,
                expected_revision,
                reason,
            } => {
                assert_eq!(operation_id, "operation-a");
                assert_eq!(*expected_revision, 1);
                assert_eq!(reason, "candidate superseded");
                ("discard-write", Value::Null)
            }
        };
        Ok(object([("action", string(name)), ("policy", policy)]))
    }
    fn resolve_roots(&self, cwd: &Path, _: &OsStr) -> Result<RuntimeRoots> {
        Ok(RuntimeRoots {
            execution_repo: cwd.into(),
            state_repo: cwd.into(),
        })
    }
    fn host_name(&self) -> Result<String> {
        Ok("test-host".into())
    }
    fn repository_view(&self, _: &Path) -> Result<RepositoryView> {
        Ok(RepositoryView {
            head: String::new(),
            branch: String::new(),
            worktree_state: String::new(),
        })
    }
    fn backend_check(
        &self,
        profile: &str,
        image: &OsStr,
        adapter: &OsStr,
    ) -> Result<oms_runtime::value::Value> {
        if profile != "apptainer" {
            return Unavailable.backend_check(profile, image, adapter);
        }
        assert!(Path::new(image).is_absolute() && adapter.is_empty());
        use oms_runtime::value::*;
        Ok(object([
            ("ready", b(true)),
            ("missing", a([])),
            ("details", empty()),
        ]))
    }
    fn supervise(
        &self,
        repo: &Path,
        request: &oms_runtime::services::BackendRequest,
    ) -> Result<oms_runtime::services::BackendResult> {
        if request.profile != "apptainer" {
            return Unavailable.supervise(repo, request);
        }
        use oms_runtime::value::*;
        // This fixture verifies the public parser/producer boundary, not a launch.
        Ok(oms_runtime::services::BackendResult {
            exit: 7,
            receipt: object([
                ("profile", string(&request.profile)),
                ("image", string(request.image.to_string_lossy())),
                (
                    "argv",
                    a(request.argv.iter().map(|s| string(s.to_string_lossy()))),
                ),
            ]),
        })
    }
}
fn child_test(name: &str) -> bool {
    if std::env::var_os("OMS_RUNTIME_TEST_CHILD").is_some() {
        return false;
    }
    let f = Fixture::new();
    if std::env::var_os("OMS_HARNESS_CHILD").is_some_and(|v| v == "1") {
        assert_eq!(f.run(&["profile", "install", "core"], false).code, 2);
    }
    let status = f
        .child_command(name)
        .env("OMS_RUNTIME_TEST_CHILD", "1")
        .status()
        .unwrap();
    assert!(status.success());
    true
}

#[test]
fn benchmark_compare_keeps_unmeasured_outcomes_unknown() {
    if child_test("benchmark_compare_keeps_unmeasured_outcomes_unknown") {
        return;
    }
    let f = Fixture::new();
    let json = |args: &[&str]| -> serde_json::Value {
        let response = f.run(args, false);
        assert_eq!(
            response.code,
            0,
            "{}",
            String::from_utf8_lossy(&response.stderr)
        );
        serde_json::from_slice(&response.stdout).unwrap()
    };
    let empty = json(&["benchmark", "show"]);
    assert_eq!(empty["manual_outcomes"]["count"], 0);
    assert_eq!(empty["skill_evals"]["count"], 0);
    assert_eq!(empty["unknown_metrics"].as_array().unwrap().len(), 5);
    json(&[
        "benchmark",
        "record",
        "--task-id",
        "task-zero",
        "--status",
        "verified",
        "--human-corrections",
        "0",
    ]);
    let observed_zero = json(&["benchmark", "show"]);
    assert_eq!(observed_zero["manual_outcomes"]["count"], 1);
    assert_eq!(observed_zero["unknown_metrics"], serde_json::json!([]));
    let report = json(&[
        "benchmark",
        "compare",
        &empty.to_string(),
        &observed_zero.to_string(),
    ]);
    for change in report["changes"].as_array().unwrap() {
        let field = change["field"].as_str().unwrap();
        if field.starts_with("manual_outcomes.") || field == "skill_evals.task_pass_delta_sum" {
            assert_eq!(change["left"], 0);
            assert_eq!(change["right"], 0);
            assert!(change["delta"].is_null(), "{change}");
            assert!(change["reason"].as_str().is_some_and(|s| !s.is_empty()));
        }
    }
    json(&[
        "benchmark",
        "record",
        "--task-id",
        "task-corrections",
        "--status",
        "verified",
        "--human-corrections",
        "3",
    ]);
    let observed_later = json(&["benchmark", "show"]);
    assert_eq!(observed_later["manual_outcomes"]["count"], 2);
    let report = json(&[
        "benchmark",
        "compare",
        &observed_zero.to_string(),
        &observed_later.to_string(),
    ]);
    for change in report["changes"].as_array().unwrap() {
        let field = change["field"].as_str().unwrap();
        if field.starts_with("manual_outcomes.") {
            let expected = if field.ends_with("human_corrections") {
                3
            } else {
                0
            };
            assert_eq!(change["delta"], expected, "{change}");
            assert!(change.get("reason").is_none());
        }
    }
}

#[test]
fn benchmark_compare_requires_known_basis_and_metric_coverage() {
    if child_test("benchmark_compare_requires_known_basis_and_metric_coverage") {
        return;
    }
    let f = Fixture::new();
    let compare = |left: &serde_json::Value, right: &serde_json::Value| -> serde_json::Value {
        let response = f.run(
            &[
                "benchmark",
                "compare",
                &left.to_string(),
                &right.to_string(),
            ],
            false,
        );
        assert_eq!(
            response.code,
            0,
            "{}",
            String::from_utf8_lossy(&response.stderr)
        );
        serde_json::from_slice(&response.stdout).unwrap()
    };
    let observed = serde_json::json!({
        "schema": 1, "measurement_basis": "provider-calls/explicit-verification-v1",
        "success_rate": 0.25, "decided_outcomes": 1,
        "tokens": {"count": 1, "sum": 10}, "cost_usd": {"count": 1, "sum": 0},
        "duration_seconds": {"count": 1, "sum": 2},
        "skill_evals": {"count": 1, "task_pass_delta_sum": 0},
        "manual_outcomes": {"count": 1, "totals": {
            "human_corrections": 0, "escaped_defects": 0, "reverted_lines": 0,
            "false_refusals": 0, "duplicate_work": 0
        }},
        "unknown_metrics": [], "acceptance": {"coverage": 0.5, "risk_score": 0},
        "context": {"selected_bytes_mean": 10}
    });
    let mut later = observed.clone();
    later["decided_outcomes"] = 2.into();
    later["success_rate"] = 0.5.into();
    for metric in [
        "tokens",
        "cost_usd",
        "duration_seconds",
        "skill_evals",
        "manual_outcomes",
    ] {
        later[metric]["count"] = 2.into();
    }
    later["tokens"]["sum"] = 12.into();
    later["duration_seconds"]["sum"] = 4.into();
    later["acceptance"]["coverage"] = 0.75.into();
    later["context"]["selected_bytes_mean"] = 8.into();

    fn change<'a>(report: &'a serde_json::Value, field: &str) -> &'a serde_json::Value {
        report["changes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|change| change["field"] == field)
            .unwrap()
    }
    fn held(
        report: &serde_json::Value,
        left: &serde_json::Value,
        right: &serde_json::Value,
        fields: &[&str],
    ) {
        for field in fields {
            let item = change(report, field);
            let path = format!("/{}", field.replace('.', "/"));
            assert_eq!(&item["left"], left.pointer(&path).unwrap(), "{field}");
            assert_eq!(&item["right"], right.pointer(&path).unwrap(), "{field}");
            assert!(item["delta"].is_null(), "{item}");
            assert!(
                item["reason"].as_str().is_some_and(|s| !s.is_empty()),
                "{item}"
            );
        }
        assert_eq!(change(report, "acceptance.coverage")["delta"], 0.25);
        assert_eq!(change(report, "context.selected_bytes_mean")["delta"], -2);
    }
    fn replace(value: &mut serde_json::Value, path: &str, replacement: Option<&serde_json::Value>) {
        let (parent, key) = path.rsplit_once('/').unwrap();
        let object = value.pointer_mut(parent).unwrap().as_object_mut().unwrap();
        if let Some(replacement) = replacement {
            object.insert(key.into(), replacement.clone());
        } else {
            object.remove(key);
        }
    }
    let report = compare(&observed, &later);
    assert_eq!(report["schema"], 1);
    for (field, expected) in [
        ("success_rate", 0.25),
        ("tokens.sum", 2.0),
        ("cost_usd.sum", 0.0),
        ("duration_seconds.sum", 2.0),
        ("skill_evals.task_pass_delta_sum", 0.0),
    ] {
        let item = change(&report, field);
        assert_eq!(item["delta"].as_f64(), Some(expected), "{item}");
        assert!(item.get("reason").is_none());
    }
    let basis_fields = [
        "success_rate",
        "tokens.sum",
        "cost_usd.sum",
        "duration_seconds.sum",
    ];
    for basis in [
        None,
        Some(serde_json::json!(null)),
        Some(serde_json::json!("")),
        Some(serde_json::json!("unknown")),
        Some(serde_json::json!("provider-calls/explicit-verification-v2")),
        Some(serde_json::json!({})),
        Some(serde_json::json!(true)),
        Some(serde_json::json!(1)),
    ] {
        for sides in ["both", "left", "right"] {
            let mut left = observed.clone();
            let mut right = later.clone();
            if sides != "right" {
                replace(&mut left, "/measurement_basis", basis.as_ref());
            }
            if sides != "left" {
                replace(&mut right, "/measurement_basis", basis.as_ref());
            }
            held(&compare(&left, &right), &left, &right, &basis_fields);
        }
    }
    let manual_fields = [
        "manual_outcomes.totals.human_corrections",
        "manual_outcomes.totals.escaped_defects",
        "manual_outcomes.totals.reverted_lines",
        "manual_outcomes.totals.false_refusals",
        "manual_outcomes.totals.duplicate_work",
    ];
    let coverage: &[(&str, &[&str])] = &[
        ("/decided_outcomes", &["success_rate"]),
        ("/tokens/count", &["tokens.sum"]),
        ("/cost_usd/count", &["cost_usd.sum"]),
        ("/duration_seconds/count", &["duration_seconds.sum"]),
        ("/skill_evals/count", &["skill_evals.task_pass_delta_sum"]),
        ("/manual_outcomes/count", &manual_fields),
    ];
    for (path, fields) in coverage {
        for count in [
            None,
            Some(serde_json::json!(null)),
            Some(serde_json::json!(0)),
            Some(serde_json::json!(-1)),
            Some(serde_json::json!(1.5)),
            Some(serde_json::json!("1")),
            Some(serde_json::json!(true)),
        ] {
            for left_side in [true, false] {
                let mut left = observed.clone();
                let mut right = later.clone();
                replace(
                    if left_side { &mut left } else { &mut right },
                    path,
                    count.as_ref(),
                );
                held(&compare(&left, &right), &left, &right, fields);
            }
        }
    }
    let mut candidate_only = observed.clone();
    candidate_only["skill_evals"] = serde_json::json!({
        "count": 0, "task_pass_delta_sum": 0, "candidate_count": 1, "candidate_task_pass_delta_sum": 3
    });
    held(
        &compare(&candidate_only, &later),
        &candidate_only,
        &later,
        &["skill_evals.task_pass_delta_sum"],
    );
    for unknown in [
        None,
        Some(serde_json::json!(null)),
        Some(serde_json::json!({})),
        Some(serde_json::json!([null])),
    ] {
        let mut left = observed.clone();
        replace(&mut left, "/unknown_metrics", unknown.as_ref());
        held(&compare(&left, &later), &left, &later, &manual_fields);
    }
    let mut left = observed.clone();
    left["unknown_metrics"] = serde_json::json!(["human_corrections"]);
    let report = compare(&left, &later);
    held(&report, &left, &later, &[manual_fields[0]]);
    assert_eq!(change(&report, manual_fields[1])["delta"], 0);
}

#[test]
fn context_keeps_cached_memory_summary_explicit() {
    if child_test("context_keeps_cached_memory_summary_explicit") {
        return;
    }
    let f = Fixture::new();
    for directory in ["config", ".oms", ".oms/memory"] {
        let path = f.0.join(directory);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    for (path, body) in [
        (
            "config/context-phases.json",
            include_bytes!("../../../config/context-phases.json").as_slice(),
        ),
        (
            ".oms/memory/pins.md",
            b"Explicitly authored pin\n".as_slice(),
        ),
        (
            ".oms/memory/summary.md",
            b"Cached unreviewed task outcome\n".as_slice(),
        ),
    ] {
        let path = f.0.join(path);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    for explicit in [false, true] {
        let mut args = vec!["context", "--phase", "orientation"];
        if explicit {
            args.extend(["--file", ".oms/memory/summary.md"]);
        }
        let response = f.run(&args, false);
        assert_eq!(
            response.code,
            0,
            "{}",
            String::from_utf8_lossy(&response.stderr)
        );
        let manifest = oms_runtime::value::parse(&response.stdout).unwrap();
        let bundle = std::fs::read_to_string(f.0.join(manifest.text("bundle_path"))).unwrap();
        let saved = std::fs::read(f.0.join(manifest.text("manifest_path"))).unwrap();
        let inspected = oms_context::inspect_manifest(&saved, 100).unwrap();
        let a = &inspected["request_attribution"];
        assert_eq!(a["request_bytes"], bundle.len());
        assert_eq!(
            a["request_sha256"],
            oms_runtime::value::sha(bundle.as_bytes())
        );
        assert_eq!(
            a["phase_policy_sha256"],
            manifest.text("phase_rules_sha256")
        );
        assert_eq!(a["measured_bytes"], bundle.len());
        assert_eq!(a["unattributed_bytes"], 0);
        for span in a["spans"]["items"].as_array().unwrap() {
            let start = span["start"].as_u64().unwrap() as usize;
            let end = span["end"].as_u64().unwrap() as usize;
            assert_eq!(
                span["sha256"],
                oms_runtime::value::sha(&bundle.as_bytes()[start..end])
            );
            assert_eq!(
                span["prefix_sha256"],
                oms_runtime::value::sha(&bundle.as_bytes()[..end])
            );
        }
        assert!(bundle.contains("Explicitly authored pin"), "{bundle}");
        assert_eq!(
            bundle.contains("Cached unreviewed task outcome"),
            explicit,
            "{bundle}"
        );
        assert_eq!(
            std::fs::read(f.0.join(".oms/memory/summary.md")).unwrap(),
            b"Cached unreviewed task outcome\n"
        );
    }
    std::fs::create_dir(f.0.join(".oms/task")).unwrap();
    let source = (0..4000)
        .map(|i| format!("문맥 {i} 🙂\n"))
        .collect::<String>();
    let mut observed = Vec::new();
    for (path, policy) in [
        ("PROJECT.md", "head"),
        (".oms/task/current.md", "tail"),
        ("AGENTS.md", "middle"),
    ] {
        std::fs::write(f.0.join(path), &source).unwrap();
        let response = f.run(&["context", "--max-bytes", "4096"], false);
        assert_eq!(
            response.code,
            if path == ".oms/task/current.md" { 0 } else { 3 },
            "{}",
            String::from_utf8_lossy(&response.stderr)
        );
        let manifest = oms_runtime::value::parse(&response.stdout).unwrap();
        let bundle = std::fs::read(f.0.join(manifest.text("bundle_path"))).unwrap();
        assert!(
            std::str::from_utf8(&bundle).is_ok(),
            "{policy} split a UTF-8 character"
        );
        let saved = std::fs::read(f.0.join(manifest.text("manifest_path"))).unwrap();
        let inspected = oms_context::inspect_manifest(&saved, 100).unwrap();
        let a = &inspected["request_attribution"];
        assert_eq!(a["request_bytes"], bundle.len());
        assert_eq!(a["measured_bytes"], bundle.len());
        assert!(
            a["layers"]["framing"]["bytes"].as_u64().unwrap()
                > inspected["budget"]["framing_bytes"].as_u64().unwrap()
        );
        let mut ranges = Vec::new();
        for span in a["spans"]["items"].as_array().unwrap() {
            let start = span["start"].as_u64().unwrap() as usize;
            let end = span["end"].as_u64().unwrap() as usize;
            assert_eq!(span["sha256"], oms_runtime::value::sha(&bundle[start..end]));
            assert_eq!(
                span["prefix_sha256"],
                oms_runtime::value::sha(&bundle[..end])
            );
            if span["source_sha256"] == oms_runtime::value::sha(source.as_bytes()) {
                let r = span["source_range"].as_array().unwrap();
                let lo = r[0].as_u64().unwrap() as usize;
                let hi = r[1].as_u64().unwrap() as usize;
                assert_eq!(&bundle[start..end], &source.as_bytes()[lo..hi]);
                ranges.push((lo, hi));
            }
        }
        assert_eq!(ranges.len(), if policy == "middle" { 2 } else { 1 });
        observed.push(ranges);
        let inspected_again = f.run(&["context-inspect", manifest.text("manifest_path")], false);
        assert_eq!(inspected_again.code, 0);
        assert_eq!(
            inspected["debt"]["reported"],
            manifest.get("context_debt").int().unwrap() as u64
        );
        std::fs::remove_file(f.0.join(path)).unwrap();
    }
    assert_ne!(observed[0], observed[1]);
    assert_ne!(observed[0], observed[2]);
    let attributed = oms_context::attribution::describe(
        "작업 🙂".as_bytes(),
        "fixture-v1",
        &[],
        |raw| oms_runtime::value::sha(raw),
        None,
        None,
    )
    .unwrap();
    let request = serde_json::json!({"schema":1,"kind":"oms-context-request","operation_id":"op-fixture","call_id":"call-fixture",
        "provider":"fixture","dispatch":"prepared","provider_delivery":null,"attribution":attributed});
    std::fs::write(
        f.0.join("call-context.json"),
        serde_json::to_vec(&request).unwrap(),
    )
    .unwrap();
    let response = f.run(&["context-inspect", "call-context.json"], false);
    assert_eq!(
        response.code,
        0,
        "{}",
        String::from_utf8_lossy(&response.stderr)
    );
    let projection: serde_json::Value = serde_json::from_slice(&response.stdout).unwrap();
    assert_eq!(projection["kind"], "oms-context-request-inspection");
    assert!(projection["provider_delivery"].is_null());
    let response = f.run(
        &["context-inspect", "call-context.json", "--format", "text"],
        false,
    );
    assert_eq!(response.code, 0);
    assert!(
        String::from_utf8_lossy(&response.stdout)
            .contains("Provider delivery and model use: unknown")
    );
    assert_eq!(
        f.run(
            &["context-inspect", "call-context.json", "--verify-current"],
            false
        )
        .code,
        2
    );
    assert_eq!(
        f.run(
            &[
                "context-inspect",
                "call-context.json",
                "--compare",
                "call-context.json"
            ],
            false
        )
        .code,
        2
    );
}

#[test]
fn launch_dry_run_uses_native_command_and_forwards_options() {
    if child_test("launch_dry_run_uses_native_command_and_forwards_options") {
        return;
    }
    help_parse_interruption_and_unavailable_fail_closed();
    budget_contract();
    let f = Fixture::new();
    let args = [
        "experiment",
        "launch",
        "--question",
        "q",
        "--hypothesis",
        "h",
        "--prediction",
        "p",
        "--baseline",
        "b",
        "--metric",
        "m",
        "--success",
        "s",
        "--change",
        "c",
        "--dry-run",
        "--file",
        "data",
        "--metrics",
        "metrics",
        "--no-gate",
        "--reason",
        "reason",
        "--",
        "echo",
        "hello world",
    ];
    let response = f.run(&args, false);
    assert_eq!(
        response.code,
        0,
        "{}",
        String::from_utf8_lossy(&response.stderr)
    );
    let text = String::from_utf8(response.stdout).unwrap();
    assert!(text.contains("command: oms run ledger --note"), "{text}");
    assert!(
        text.contains(
            "--file data --metrics metrics --no-gate --reason reason -- echo 'hello world'"
        ),
        "{text}"
    );
}
fn help_parse_interruption_and_unavailable_fail_closed() {
    let f = Fixture::new();
    assert_eq!(f.run(&["--help"], false).code, 0);
    assert_eq!(f.run(&["--version"], false).code, 0);
    assert_eq!(f.run(&["envelope", "--version"], false).code, 2);
    assert_eq!(f.run(&["bad-action"], false).code, 2);
    assert_eq!(f.run(&["profile", "list"], true).code, 130);
    let args = [OsString::from("profile"), OsString::from("list")];
    let response = run(&args, &f.0, &f.0, &Unavailable, &AtomicBool::new(false));
    assert_eq!(response.code, 2);
    assert!(String::from_utf8_lossy(&response.stderr).contains("unavailable"));
    assert!(
        Unavailable
            .resource_action(&f.0, &f.0, &oms_runtime::services::ResourceAction::Status)
            .is_err()
    );
    for action in [
        "host",
        "status",
        "activate",
        "hold",
        "reconcile",
        "retire-team",
        "discard-write",
    ] {
        let help = f.run(&["resources", action, "--help"], false);
        assert_eq!(help.code, 0);
        assert!(
            String::from_utf8_lossy(&help.stdout)
                .contains(&format!("oms runtime resources {action}"))
        );
    }
    for invalid in [
        vec!["resources"],
        vec!["resources", "activate"],
        vec!["resources", "activate", "--policy", ""],
        vec!["resources", "hold", "--expected-policy-sha256", "bad"],
        vec!["resources", "retire", "--done", "true"],
        vec!["resources", "retire-team", "--team-id", "team-a"],
        vec![
            "resources",
            "discard-write",
            "--operation-id",
            "operation-a",
            "--expected-revision",
            "0",
            "--reason",
            "candidate superseded",
        ],
    ] {
        assert_eq!(f.run(&invalid, false).code, 2);
    }
    for action in ["host", "status"] {
        let report = f.run(&["resources", action], false);
        assert_eq!(report.code, 0);
        assert_eq!(
            oms_runtime::value::parse(&report.stdout)
                .unwrap()
                .text("action"),
            action
        );
        let parsed = oms_runtime::parse(&["resources".into(), action.into()]).unwrap();
        assert!(parsed.child_read_only());
    }
    let activated = f.run(
        &[
            "resources",
            "activate",
            "--policy",
            f.0.join("policy.json").to_str().unwrap(),
        ],
        false,
    );
    assert_eq!(activated.code, 0);
    assert_eq!(
        oms_runtime::value::parse(&activated.stdout)
            .unwrap()
            .text("policy"),
        "policy.json"
    );
    let held = f.run(
        &[
            "resources",
            "hold",
            "--expected-policy-sha256",
            &"a".repeat(64),
        ],
        false,
    );
    assert_eq!(held.code, 0);
    for args in [
        vec![
            "resources",
            "reconcile",
            "--policy",
            "policy.json",
            "--expected-snapshot-sha256",
            &"a".repeat(64),
            "--reason",
            "resume drained work",
        ],
        vec![
            "resources",
            "retire-team",
            "--team-id",
            "team-a",
            "--team-spec-sha256",
            &"a".repeat(64),
            "--expected-revision",
            "1",
        ],
        vec![
            "resources",
            "discard-write",
            "--operation-id",
            "operation-a",
            "--expected-revision",
            "1",
            "--reason",
            "candidate superseded",
        ],
    ] {
        let result = f.run(&args, false);
        assert_eq!(
            result.code,
            0,
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            oms_runtime::value::parse(&result.stdout)
                .unwrap()
                .text("action"),
            args[1]
        );
    }
    assert_eq!(
        oms_runtime::value::parse(&held.stdout)
            .unwrap()
            .text("action"),
        "hold"
    );
    let described = f.run(&["backend", "describe", "apptainer"], false);
    assert_eq!(described.code, 0);
    assert!(String::from_utf8_lossy(&described.stdout).contains("cgroup enforcement"));
    for extra in [
        vec![],
        vec!["--image", "docker://example/image"],
        vec!["--image", "image.sif", "--inherit-env", "APPTAINER_BIND"],
        vec!["--image", "image.sif", "--tmpfs-mb", "64"],
    ] {
        let mut words = vec!["backend", "run", "apptainer"];
        words.extend(extra);
        words.extend(["--", "true"]);
        let out = f.run(&words, false);
        assert_eq!(out.code, 2);
        assert!(
            !String::from_utf8_lossy(&out.stderr).contains("integration pending"),
            "request must refuse before the producer: {:?}",
            out.stderr
        );
    }
    let response = f.run(
        &[
            "backend",
            "run",
            "apptainer",
            "--image",
            "local.sif",
            "--",
            "tool",
            "two words",
            "$(literal)",
        ],
        false,
    );
    assert_eq!(
        response.code,
        7,
        "{}",
        String::from_utf8_lossy(&response.stderr)
    );
    let receipt = oms_runtime::value::parse(&response.stdout).unwrap();
    assert_eq!(receipt.text("profile"), "apptainer");
    assert_eq!(
        receipt.text("image"),
        f.0.join("local.sif").to_str().unwrap()
    );
    assert_eq!(
        receipt.get("argv").strings().unwrap(),
        vec!["tool", "two words", "$(literal)"]
    );
}

fn budget_contract() {
    let f = Fixture::new();
    let raw = br#"{"schema":2,"question":"q","hypothesis":"h","prediction":"p","baseline":{"x":1},"treatment":{"independent_change":"x"},"controlled_variables":{},"metrics":{"primary":{"name":"score","direction":"maximize"}},"seeds":[0],"success":{"min_improvement":0},"budget":{"runs":1}}"#;
    let contract =
        oms_runtime::experiment::validate(&oms_runtime::value::parse(raw).unwrap()).unwrap();
    std::fs::write(f.0.join("contract.json"), raw).unwrap();
    std::fs::set_permissions(
        f.0.join("contract.json"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let dir = f.0.join(".oms/experiments");
    std::fs::create_dir_all(&dir).unwrap();
    for path in [f.0.join(".oms"), dir.clone()] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let digest = contract.text("contract_digest");
    let rows = format!(
        "{{\"run_id\":\"one\",\"contract_digest\":\"{digest}\"}}\n{{\"run_id\":\"two\",\"contract_digest\":\"{digest}\"}}\n"
    );
    std::fs::write(dir.join("runs.jsonl"), rows).unwrap();
    std::fs::set_permissions(
        dir.join("runs.jsonl"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let args = [
        "experiment",
        "launch",
        "--contract",
        "contract.json",
        "--dry-run",
        "--",
        "true",
    ];
    let refused = f.run(&args, false);
    assert_eq!(
        refused.code,
        2,
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("run budget spent: 2 of 1 run(s) recorded for this contract"),
        "{message}"
    );
    assert!(!message.contains("0 reserved"));
    let allowed = f.run(
        &[
            "experiment",
            "launch",
            "--contract",
            "contract.json",
            "--dry-run",
            "--reason",
            "retry",
            "--",
            "true",
        ],
        false,
    );
    assert_eq!(
        allowed.code,
        0,
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    assert!(
        String::from_utf8_lossy(&allowed.stderr).contains("past the contract run budget (retry)")
    );
    let held =
        format!("{{\"kind\":\"reserved\",\"run_id\":\"held\",\"contract_digest\":\"{digest}\"}}\n");
    let reservation_path = dir.join("budget-reservations.jsonl");
    std::fs::write(&reservation_path, held).unwrap();
    std::fs::set_permissions(&reservation_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let refused = f.run(&args, false);
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(
        message.contains("3 of 1 run(s) recorded or reserved"),
        "{message}"
    );
    assert!(
        message.contains("1 reserved by a run in progress"),
        "{message}"
    );
    std::fs::write(&reservation_path, b"").unwrap();
    std::fs::write(dir.join("runs.jsonl"), b"").unwrap();
    let failure = f.run(
        &[
            "experiment",
            "launch",
            "--contract",
            "contract.json",
            "--",
            "true",
        ],
        false,
    );
    assert_eq!(
        failure.code,
        2,
        "{}",
        String::from_utf8_lossy(&failure.stderr)
    );
    assert!(String::from_utf8_lossy(&failure.stderr).contains("run ledger"));
    let reservations = std::fs::read_to_string(dir.join("budget-reservations.jsonl")).unwrap();
    assert!(reservations.contains("\"reserved\""));
    assert!(reservations.contains("\"released\""));
}

fn profile_planning_and_install_fail_closed() {
    let f = Fixture::new();
    let plan = f.run(&["profile", "install-plan", "core"], false);
    assert_eq!(plan.code, 0, "{}", String::from_utf8_lossy(&plan.stderr));
    assert!(String::from_utf8_lossy(&plan.stdout).contains("oms install-profile"));
    assert_eq!(
        f.run(&["profile", "install-plan", "missing"], false).code,
        2
    );
    assert_eq!(
        f.run(
            &[
                "profile",
                "install-plan",
                "--primary-provider",
                "missing",
                "core"
            ],
            false
        )
        .code,
        2
    );
    let check = f.run(&["profile", "check", "core"], false);
    assert!([0, 3].contains(&check.code));
    let applied = f.run(&["profile", "apply", "--allow-missing", "core"], false);
    assert!(
        [0, 3].contains(&applied.code),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let current = f.run(&["profile", "current"], false);
    assert!([0, 3].contains(&current.code));
    assert!(String::from_utf8_lossy(&current.stdout).contains("configured"));
    let install = f.run(&["profile", "install", "core"], false);
    assert_eq!(install.code, 2);
    assert!(String::from_utf8_lossy(&install.stderr).contains("unavailable"));
}

#[test]
fn release_defaults_follow_remote_head_without_inventing_stable() {
    if child_test("release_defaults_follow_remote_head_without_inventing_stable") {
        return;
    }
    use oms_runtime::services::{ExternalOutput, ReleaseRequest};
    use oms_runtime::value::{Value, from_serde, hash};
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Releases {
        revisions: RefCell<Vec<String>>,
        fetches: Cell<u64>,
        applications: RefCell<Vec<ReleaseRequest>>,
    }
    impl Services for Releases {
        fn repository_view(&self, repo: &Path) -> Result<RepositoryView> {
            Native.repository_view(repo)
        }
        fn resolve_revision(&self, root: &Path, revision: &str) -> Result<Option<String>> {
            assert!(!revision.is_empty());
            self.revisions.borrow_mut().push(revision.into());
            let output = std::process::Command::new("git")
                .args([
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{revision}^{{commit}}"),
                ])
                .current_dir(root)
                .output()
                .unwrap();
            Ok(output
                .status
                .success()
                .then(|| String::from_utf8(output.stdout).unwrap().trim().to_owned()))
        }
        fn fetch_release(&self, _: &Path) -> Result<()> {
            self.fetches.set(self.fetches.get() + 1);
            Ok(())
        }
        fn apply_release(&self, _: &Path, request: &ReleaseRequest) -> Result<ExternalOutput> {
            self.applications.borrow_mut().push(request.clone());
            Ok(ExternalOutput {
                exit: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
            })
        }
    }

    let f = Fixture::new();
    for args in [
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "initial",
        ][..],
        &["update-ref", "refs/remotes/origin/development", "HEAD"][..],
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/development",
        ][..],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(&f.0)
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(
        f.0.join("PROJECT.md"),
        "# Release fixture\n\n## Acceptance\n- Update channels report their configured state.\n",
    )
    .unwrap();
    let mut profiles: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../config/capability-profiles.json")).unwrap();
    profiles["profiles"]["core"] = serde_json::json!({
        "required": [], "optional": [], "any_of": [], "inherits": []
    });
    std::fs::create_dir(f.0.join("config")).unwrap();
    std::fs::write(
        f.0.join("config/capability-profiles.json"),
        serde_json::to_vec(&profiles).unwrap(),
    )
    .unwrap();
    let services = Releases::default();
    let interrupted = AtomicBool::new(false);
    let runtime =
        oms_runtime::storage::Runtime::open(&f.0, &f.0, &f.0, &services, &interrupted).unwrap();
    let default = oms_runtime::release::manifest(&runtime).unwrap();
    let reviewed = hash(&default).unwrap();
    let status = oms_runtime::release::status(&runtime).unwrap();
    let stable = status.get("stable");
    assert!(!stable.get("ready").truth());
    for field in [
        "configured_ref",
        "selected_ref",
        "resolved_commit",
        "version",
        "apply_command",
    ] {
        assert!(matches!(stable.get(field), Value::Null), "{field}");
    }
    let edge = status.get("edge");
    assert!(edge.get("ready").truth());
    assert_eq!(edge.text("configured_ref"), "origin/HEAD");
    assert_eq!(edge.text("selected_ref"), "origin/HEAD");
    assert_eq!(edge.text("apply_command"), "oms runtime release apply edge");
    let command: Vec<OsString> = edge
        .text("apply_command")
        .split_whitespace()
        .skip(2)
        .map(OsString::from)
        .collect();
    let request = oms_runtime::parse(&command).unwrap();
    assert_eq!(request.mode, oms_runtime::parser::Mode::Release);
    assert_eq!(request.action, "apply");
    assert_eq!(request.positional(0).unwrap(), "edge");
    let commit = edge.text("resolved_commit").to_owned();
    assert!([40, 64].contains(&commit.len()));

    let refused = oms_runtime::release::apply(&runtime, "stable", true, true).unwrap_err();
    assert_eq!(refused.code, 3);
    assert_eq!(services.fetches.get(), 0);
    assert!(services.applications.borrow().is_empty());
    assert!(!f.0.join("config/update-channels.json").exists());
    assert!(
        services
            .revisions
            .borrow()
            .iter()
            .all(|r| r == "HEAD" || r == "origin/HEAD")
    );
    let doctor_request = oms_runtime::parse(&["doctor".into(), "--strict".into()]).unwrap();
    let doctor = || {
        let response = oms_runtime::router::dispatch(&runtime, &doctor_request).unwrap();
        let report: serde_json::Value = serde_json::from_slice(&response.stdout).unwrap();
        (response.code, report)
    };
    let (code, report) = doctor();
    assert_eq!(code, 0);
    assert_eq!(report["ok"], true);
    assert_eq!(report["issues"], serde_json::json!([]));
    assert_eq!(report["release"]["stable"]["ready"], false);
    assert!(report["release"]["stable"]["configured_ref"].is_null());

    let configured = serde_json::json!({
        "schema": 1,
        "channels": {
            "stable": {
                "ref": commit,
                "version": "1.2.3",
                "auto_apply": false,
                "policy": "pinned reviewed commit",
                "promoted_at": "2026-08-18T03:58:43Z"
            },
            "edge": {"ref": "development", "version": "edge", "auto_apply": false}
        }
    });
    let manifest_path = f.0.join("config/update-channels.json");
    let configured_bytes = serde_json::to_vec(&configured).unwrap();
    std::fs::write(&manifest_path, &configured_bytes).unwrap();
    let actual = oms_runtime::release::manifest(&runtime).unwrap();
    assert_eq!(
        hash(&actual).unwrap(),
        hash(&from_serde(&configured).unwrap()).unwrap()
    );
    let stable = oms_runtime::release::resolve(&runtime, "stable", false).unwrap();
    assert!(stable.get("ready").truth());
    assert_eq!(stable.text("configured_ref"), commit);
    assert_eq!(stable.text("resolved_commit"), commit);
    assert_eq!(stable.text("version"), "1.2.3");
    assert_eq!(
        stable.text("apply_command"),
        format!("oms update --ref {commit}")
    );
    let edge = oms_runtime::release::resolve(&runtime, "edge", false).unwrap();
    assert_eq!(edge.text("configured_ref"), "development");
    assert_eq!(edge.text("selected_ref"), "origin/development");
    let stale = oms_runtime::release::promote(&runtime, &commit, "2.0.0", &reviewed).unwrap_err();
    assert_eq!(stale.code, 75);
    oms_runtime::release::apply(&runtime, "stable", false, true).unwrap();
    let applications = services.applications.borrow();
    assert_eq!(applications.len(), 1);
    assert_eq!(applications[0].channel, "stable");
    assert_eq!(applications[0].target, commit);
    assert_eq!(applications[0].selected_ref, commit);
    assert!(applications[0].no_tools);
    drop(applications);
    oms_runtime::release::apply(&runtime, "edge", false, false).unwrap();
    let applications = services.applications.borrow();
    assert_eq!(applications.len(), 2);
    assert_eq!(applications[1].channel, "edge");
    assert_eq!(applications[1].target, commit);
    assert_eq!(applications[1].selected_ref, "origin/development");
    assert!(!applications[1].no_tools);
    drop(applications);
    assert_eq!(std::fs::read(&manifest_path).unwrap(), configured_bytes);
    assert_eq!(doctor().0, 0);

    let mut unavailable = configured.clone();
    unavailable["channels"]["stable"]["ref"] = serde_json::json!("f".repeat(commit.len()));
    std::fs::write(&manifest_path, serde_json::to_vec(&unavailable).unwrap()).unwrap();
    let (code, report) = doctor();
    assert_eq!(code, 3);
    assert_eq!(report["ok"], false);
    assert_eq!(
        report["issues"],
        serde_json::json!(["configured stable channel ref is unavailable locally"])
    );

    for (channel, reference) in [
        ("stable", serde_json::Value::Null),
        ("stable", serde_json::json!("")),
        ("stable", serde_json::json!(17)),
        ("edge", serde_json::Value::Null),
    ] {
        let mut invalid = configured.clone();
        invalid["channels"][channel]["ref"] = reference;
        let bytes = serde_json::to_vec(&invalid).unwrap();
        std::fs::write(&manifest_path, &bytes).unwrap();
        assert_eq!(
            oms_runtime::release::manifest(&runtime).unwrap_err().code,
            2
        );
        assert_eq!(
            oms_runtime::release::apply(&runtime, "stable", true, true)
                .unwrap_err()
                .code,
            2
        );
        assert_eq!(services.fetches.get(), 0);
        assert_eq!(services.applications.borrow().len(), 2);
        assert_eq!(std::fs::read(&manifest_path).unwrap(), bytes);
    }
}

#[test]
fn release_promotion_rejects_invalid_inputs() {
    if child_test("release_promotion_rejects_invalid_inputs") {
        return;
    }
    profile_planning_and_install_fail_closed();
    let f = Fixture::new();
    let commit = "a".repeat(40);
    let digest = "b".repeat(64);
    for (sha, version, hash) in [
        ("", "1.2.3", digest.as_str()),
        (commit.as_str(), "bad", digest.as_str()),
        (commit.as_str(), "1.2.3", "bad"),
    ] {
        let response = f.run(
            &[
                "release",
                "promote",
                "--commit",
                sha,
                "--version",
                version,
                "--expected-manifest-digest",
                hash,
            ],
            false,
        );
        assert_eq!(
            response.code,
            2,
            "{sha:?} {version:?} {hash:?} stdout={} stderr={}",
            String::from_utf8_lossy(&response.stdout),
            String::from_utf8_lossy(&response.stderr)
        );
    }
    let interrupted = AtomicBool::new(false);
    let runtime =
        oms_runtime::storage::Runtime::open(&f.0, &f.0, &f.0, &Native, &interrupted).unwrap();
    let manifest = oms_runtime::release::manifest(&runtime).unwrap();
    let reviewed = oms_runtime::value::hash(&manifest).unwrap();
    let matching = f.run(
        &[
            "release",
            "promote",
            "--commit",
            &commit,
            "--version=1.2.3",
            "--expected-manifest-digest",
            &reviewed,
        ],
        false,
    );
    assert_eq!(matching.code, 2);
    assert!(String::from_utf8_lossy(&matching.stderr).contains("release promotion"));
    let response = f.run(
        &[
            "release",
            "promote",
            "--commit",
            &commit,
            "--version",
            "1.2.3",
            "--expected-manifest-digest",
            &digest,
        ],
        false,
    );
    assert_eq!(response.code, 75);
}

#[test]
fn snapshot_detects_checkout_and_lockfile_drift() {
    if child_test("snapshot_detects_checkout_and_lockfile_drift") {
        return;
    }
    let f = Fixture::new();
    std::fs::write(f.0.join("Cargo.lock"), "original\n").unwrap();
    for args in [
        &["add", "Cargo.lock"][..],
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "initial",
        ][..],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(&f.0)
                .status()
                .unwrap()
                .success()
        );
    }
    let created = f.run(&["exec-snapshot", "create"], false);
    assert_eq!(
        created.code,
        0,
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let snapshot: serde_json::Value = serde_json::from_slice(&created.stdout).unwrap();
    let sha = snapshot["snapshot_sha256"].as_str().unwrap();
    assert_eq!(
        f.run(&["exec-snapshot", "verify", "--snapshot", sha], false)
            .code,
        0
    );
    std::fs::write(f.0.join("new-file"), "untracked").unwrap();
    assert_eq!(
        f.run(&["exec-snapshot", "verify", "--snapshot", sha], false)
            .code,
        2
    );
    assert_eq!(f.run(&["exec-snapshot", "create"], false).code, 2);
    std::fs::remove_file(f.0.join("new-file")).unwrap();
    std::fs::write(f.0.join("Cargo.lock"), "changed\n").unwrap();
    assert_eq!(
        f.run(&["exec-snapshot", "verify", "--snapshot", sha], false)
            .code,
        2
    );
}

#[test]
fn target_approval_is_bound_to_identity() {
    if child_test("target_approval_is_bound_to_identity") {
        return;
    }
    let f = Fixture::new();
    let dir = f.0.join(".oms/runtime");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("targets.json");
    std::fs::write(
        &path,
        r#"{"schema":1,"targets":{"node":{"ssh_alias":"node","workdir":"~/repo"}}}"#,
    )
    .unwrap();
    let check = || f.run(&["backend", "check", "remote", "--target", "node"], false);
    let result: serde_json::Value = serde_json::from_slice(&check().stdout).unwrap();
    assert_eq!(result["execution_approved"], false);
    let result = f.run(&["backend", "target", "approve", "node"], false);
    assert_eq!(
        result.code,
        0,
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&check().stdout).unwrap();
    assert_eq!(result["execution_approved"], true);
    let mut data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    data["targets"]["node"]["ssh_alias"] = "other".into();
    std::fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&check().stdout).unwrap();
    assert_eq!(result["execution_approved"], false);
    assert_eq!(
        f.run(&["backend", "target", "revoke", "node"], false).code,
        0
    );
}

fn snapshot_xdg_ssh_tree(xdg: Option<&OsStr>) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut out = std::collections::BTreeMap::new();
    let Some(raw) = xdg.filter(|v| !v.is_empty()) else {
        return out;
    };
    let root = Path::new(raw);
    let Ok(entries) = std::fs::read_dir(root) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        out.insert(PathBuf::from(&name), Vec::new());
        if name.to_string_lossy().starts_with("oms-ssh")
            && entry.path().is_dir()
            && let Ok(sub) = std::fs::read_dir(entry.path())
        {
            for leaf in sub.flatten() {
                let rel = PathBuf::from(&name).join(leaf.file_name());
                let bytes = std::fs::read(leaf.path()).unwrap_or_default();
                out.insert(rel, bytes);
            }
        }
    }
    out
}

#[test]
fn fake_ssh_master_helper() {
    use std::io::{Read, Write};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let Some(action) = std::env::var_os("OMS_TEST_MASTER_ACTION") else {
        return;
    };
    let sock = PathBuf::from(std::env::var_os("OMS_TEST_MASTER_SOCK").unwrap());
    let dir = PathBuf::from(std::env::var_os("OMS_TEST_MASTER_DIR").unwrap());
    if action == "spawn" {
        use std::os::unix::fs::DirBuilderExt;
        let ready_dir = PathBuf::from(format!("/tmp/oms-tmr-{}", std::process::id()));
        let _ = std::fs::DirBuilder::new().mode(0o700).create(&ready_dir);
        let ready_sock = ready_dir.join("r.s");
        let _ = std::fs::remove_file(&ready_sock);
        let ready_listener = std::os::unix::net::UnixListener::bind(&ready_sock).unwrap();
        let exe = std::env::current_exe().unwrap();
        let status = Command::new("sh")
            .args([
                OsStr::new("-c"),
                OsStr::new("\"$1\" --exact \"$2\" --nocapture </dev/null >/dev/null 2>&1 &"),
                OsStr::new("sh"),
                exe.as_os_str(),
                OsStr::new("fake_ssh_master_helper"),
            ])
            .env("OMS_TEST_MASTER_ACTION", "serve")
            .env("OMS_TEST_MASTER_SOCK", &sock)
            .env("OMS_TEST_MASTER_DIR", &dir)
            .env("OMS_TEST_MASTER_READY", &ready_sock)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        let mut fds = [rustix::event::PollFd::new(
            &ready_listener,
            rustix::event::PollFlags::IN,
        )];
        let ts = rustix::event::Timespec {
            tv_sec: 10,
            tv_nsec: 0,
        };
        let mut ack = [0u8; 1];
        let ok = status.success()
            && matches!(rustix::event::poll(&mut fds, Some(&ts)), Ok(n) if n > 0)
            && ready_listener
                .accept()
                .ok()
                .and_then(|(mut s, _)| s.read_exact(&mut ack).ok())
                .is_some()
            && ack == *b"1";
        let _ = std::fs::remove_dir_all(&ready_dir);
        if !ok {
            std::process::exit(1);
        }
        return;
    }
    if action == "serve" {
        let ready_sock = PathBuf::from(std::env::var_os("OMS_TEST_MASTER_READY").unwrap());
        let listener = match std::os::unix::net::UnixListener::bind(&sock) {
            Ok(l) => l,
            Err(_) => {
                if let Ok(mut s) = std::os::unix::net::UnixStream::connect(&ready_sock) {
                    let _ = s.write_all(b"0");
                }
                std::process::exit(1);
            }
        };
        let mut tsv = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("masters.tsv"))
            .unwrap();
        let _ = writeln!(tsv, "{}\t{}", std::process::id(), sock.display());
        if let Ok(mut s) = std::os::unix::net::UnixStream::connect(&ready_sock) {
            let _ = s.write_all(b"1");
        }
        let stop_file = dir.join("stop");
        loop {
            let mut fds = [rustix::event::PollFd::new(
                &listener,
                rustix::event::PollFlags::IN,
            )];
            let ts = rustix::event::Timespec {
                tv_sec: 30,
                tv_nsec: 0,
            };
            match rustix::event::poll(&mut fds, Some(&ts)) {
                Ok(0) | Err(_) => {
                    let _ = std::fs::remove_file(&sock);
                    break;
                }
                Ok(_) => {
                    if let Ok((mut stream, _)) = listener.accept()
                        && stop_file.exists()
                    {
                        let _ = std::fs::remove_file(&sock);
                        let _ = stream.write_all(b"bye");
                        break;
                    }
                }
            }
        }
    }
}

fn run_remote_experiment_child() {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    struct MasterCleanup(PathBuf);
    impl Drop for MasterCleanup {
        fn drop(&mut self) {
            let stop = self.0.join("stop");
            let tsv = self.0.join("masters.tsv");
            let _ = std::fs::write(&stop, b"1");
            if let Ok(raw) = std::fs::read_to_string(&tsv) {
                for line in raw.lines() {
                    if let Some((_, sock)) = line.split_once('\t') {
                        if let Ok(mut s) = std::os::unix::net::UnixStream::connect(sock) {
                            let mut ack = Vec::new();
                            let _ = s.read_to_end(&mut ack);
                        }
                        let _ = std::fs::remove_file(sock);
                    }
                }
            }
        }
    }
    let f = Fixture::new();
    let master_dir = f.0.join("fake-masters");
    std::fs::create_dir_all(&master_dir).unwrap();
    let _cleanup = MasterCleanup(master_dir.clone());
    let fake = f.0.join("ssh-fixture");
    let exe = std::env::current_exe().unwrap();
    std::fs::write(
        &fake,
        format!(
            concat!(
                "#!/bin/sh\n",
                "ctrl=''\n",
                "is_master=0\n",
                "for arg in \"$@\"; do\n",
                "  [ \"$arg\" = \"--\" ] && break\n",
                "  case \"$arg\" in\n",
                "    ControlPath=*) ctrl=${{arg#ControlPath=}} ;;\n",
                "    -fN) is_master=1 ;;\n",
                "  esac\n",
                "done\n",
                "if [ \"$is_master\" = 1 ]; then\n",
                "  OMS_TEST_MASTER_ACTION=spawn OMS_TEST_MASTER_SOCK=\"$ctrl\" OMS_TEST_MASTER_DIR='{mdir}' \\\n",
                "    exec '{exe}' --exact fake_ssh_master_helper --nocapture\n",
                "fi\n",
                "[ -S \"$ctrl\" ] || exit 97\n",
                "printf 'call\\n' >> \"$OMS_TEST_REMOTE_EVENTS\"\n",
                "for last do :; done\n",
                "if [ -f \"$OMS_TEST_REMOTE_DROP\" ]; then\n",
                "  rm -f \"$OMS_TEST_REMOTE_DROP\"\n",
                "  sh -c \"$last\" >/dev/null 2>&1\n",
                "  exit 255\n",
                "fi\n",
                "exec sh -c \"$last\"\n",
            ),
            mdir = master_dir.display(),
            exe = exe.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
    let status = f
        .child_command("remote_experiment_reconciles_exact_results_without_relaunch")
        .arg("--nocapture")
        .env("OMS_TEST_REMOTE_EXPERIMENT", &f.0)
        .env("OMS_SSH_BIN", &fake)
        .env("OMS_TEST_REMOTE_EVENTS", f.0.join("calls"))
        .env("OMS_TEST_REMOTE_DROP", f.0.join("drop"))
        .status()
        .unwrap();
    assert!(status.success());
    assert!(
        f.runtime_dir()
            .join("oms-ssh-state")
            .join(oms_runtime::ssh_adapter::RECONNECT_STATE_FILE)
            .is_file(),
        "SSH reconnect state must live inside the fixture runtime directory"
    );
}

#[test]
fn remote_experiment_reconciles_exact_results_without_relaunch() {
    use std::process::Command;
    if std::env::var_os("OMS_TEST_REMOTE_EXPERIMENT").is_none() {
        if std::env::var_os("OMS_TEST_HOST_RUNTIME_SENTINEL").is_none() {
            let ambient_xdg = std::env::var_os("XDG_RUNTIME_DIR");
            let ambient_before = snapshot_xdg_ssh_tree(ambient_xdg.as_deref());
            struct SentinelGuard(PathBuf);
            impl Drop for SentinelGuard {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let sentinel = SentinelGuard(alloc_short_runtime_dir());
            let status = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "remote_experiment_reconciles_exact_results_without_relaunch",
                    "--nocapture",
                ])
                .env("OMS_TEST_HOST_RUNTIME_SENTINEL", "1")
                .env("XDG_RUNTIME_DIR", &sentinel.0)
                .status()
                .unwrap();
            assert!(status.success());
            assert!(
                std::fs::read_dir(&sentinel.0).unwrap().next().is_none(),
                "no file or directory may be created under the test process XDG_RUNTIME_DIR"
            );
            assert_eq!(
                snapshot_xdg_ssh_tree(ambient_xdg.as_deref()),
                ambient_before,
                "ambient host XDG_RUNTIME_DIR must remain untouched"
            );
            return;
        }
        let host_xdg = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
        for _ in 0..2 {
            run_remote_experiment_child();
            assert!(
                std::fs::read_dir(&host_xdg).unwrap().next().is_none(),
                "repeated remote experiment runs must not touch the test process XDG_RUNTIME_DIR"
            );
        }
        return;
    }
    let root = PathBuf::from(std::env::var_os("OMS_TEST_REMOTE_EXPERIMENT").unwrap());
    let f = Fixture::new();
    std::fs::write(f.0.join(".gitignore"), ".oms/\n").unwrap();
    for args in [
        &["add", ".gitignore"][..],
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "fixture",
        ][..],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(&f.0)
                .status()
                .unwrap()
                .success()
        );
    }
    let remote = root.join("remote");
    assert!(
        Command::new("git")
            .arg("clone")
            .arg("-q")
            .arg(&f.0)
            .arg(&remote)
            .status()
            .unwrap()
            .success()
    );
    let snapshot = f.run(&["exec-snapshot", "create"], false);
    assert_eq!(
        snapshot.code,
        0,
        "{}",
        String::from_utf8_lossy(&snapshot.stderr)
    );
    let snapshot: serde_json::Value = serde_json::from_slice(&snapshot.stdout).unwrap();
    let digest = snapshot["snapshot_sha256"].as_str().unwrap();
    let registry = serde_json::json!({"schema": 1, "targets": {"node": {
        "ssh_alias": "node", "workdir": remote.to_str().unwrap(), "scheduler": "none"
    }}});
    std::fs::write(
        f.0.join(".oms/runtime/targets.json"),
        serde_json::to_vec(&registry).unwrap(),
    )
    .unwrap();
    let contract = r#"{"schema":2,"question":"q","hypothesis":"h","prediction":"p","baseline":{"channel":"local"},"treatment":{"independent_change":"channel"},"controlled_variables":{"data":"fixture"},"metrics":{"primary":{"name":"score","direction":"maximize"}},"seeds":[0,1],"success":{"min_improvement":0},"budget":{"runs":4}}"#;
    std::fs::write(f.0.join(".oms/contract.json"), contract).unwrap();
    let registered = f.run(
        &[
            "experiment",
            "register",
            ".oms/contract.json",
            "--id",
            "trial",
        ],
        false,
    );
    assert_eq!(
        registered.code,
        0,
        "{}",
        String::from_utf8_lossy(&registered.stderr)
    );
    let run = |run_id: &str, command: &str| {
        f.run(
            &[
                "experiment",
                "run",
                "--id",
                "trial",
                "--arm",
                "baseline",
                "--seed",
                "0",
                "--profile",
                "remote",
                "--target",
                "node",
                "--snapshot",
                digest,
                "--run-id",
                run_id,
                "--",
                "sh",
                "-c",
                command,
            ],
            false,
        )
    };
    let command = r#"printf 'ran\n' >> .git/executions; printf '{"score":1}' > "$OMS_EXPERIMENT_METRICS"; printf 'training output\n'"#;
    assert_eq!(run("experiment-run-first", command).code, 2);
    assert!(!root.join("calls").exists());
    assert_eq!(
        f.run(&["backend", "target", "approve", "node"], false).code,
        0
    );
    std::fs::write(root.join("drop"), "once").unwrap();
    let first = run("experiment-run-first", command);
    assert_eq!(first.code, 75, "{}", String::from_utf8_lossy(&first.stderr));
    let first: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first["state"], "unknown");
    let calls = std::fs::read(root.join("calls")).unwrap();
    let ledger = f.0.join(".oms/experiments/runs.jsonl");
    let pending = std::fs::read(&ledger).unwrap();
    assert_eq!(run("experiment-run-first", command).code, 75);
    assert_eq!(std::fs::read(&ledger).unwrap(), pending);
    assert_eq!(std::fs::read(root.join("calls")).unwrap(), calls);
    assert_eq!(run("experiment-run-first", "true").code, 2);
    assert_eq!(std::fs::read(root.join("calls")).unwrap(), calls);
    let reconcile = |name| f.run(&["experiment", "reconcile", "--run-id", name], false);
    let receipt = f.0.join(first["execution_receipt"].as_str().unwrap());
    let saved = root.join("saved-operation-receipt");
    std::fs::rename(&receipt, &saved).unwrap();
    for result in [
        run("experiment-run-first", command),
        reconcile("experiment-run-first"),
        reconcile("experiment-run-first"),
    ] {
        assert_eq!(result.code, 75);
        let result: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(result["state"], "unknown");
        assert_eq!(result["reconcile_required"], true);
        assert_eq!(result["reconcile_error"], "missing_operation_receipt");
    }
    assert_eq!(std::fs::read(&ledger).unwrap(), pending);
    assert_eq!(std::fs::read(root.join("calls")).unwrap(), calls);
    assert!(!receipt.exists());
    std::fs::rename(saved, receipt).unwrap();
    assert_eq!(
        f.run(&["backend", "target", "revoke", "node"], false).code,
        0
    );
    assert_eq!(reconcile("experiment-run-first").code, 2);
    assert_eq!(std::fs::read(root.join("calls")).unwrap(), calls);
    assert_eq!(
        f.run(&["backend", "target", "approve", "node"], false).code,
        0
    );
    // Recovery observes the old operation even if the local checkout has since
    // changed; it cannot launch the payload against the changed source tree.
    std::fs::write(f.0.join(".gitignore"), ".oms/\n# changed after launch\n").unwrap();
    let recovered = reconcile("experiment-run-first");
    assert_eq!(
        recovered.code,
        0,
        "{}",
        String::from_utf8_lossy(&recovered.stderr)
    );
    let row: serde_json::Value = serde_json::from_slice(&recovered.stdout).unwrap();
    assert_eq!(row["snapshot"], digest);
    assert_eq!(row["metrics"]["score"], 1.0);
    assert_eq!(row["metrics_valid"], true);
    assert_eq!(row["execution_operation_id"], "experiment-run-first");
    assert_eq!(row["result_bundle_sha256"].as_str().unwrap().len(), 64);
    let calls = std::fs::read(root.join("calls")).unwrap();
    let terminal = std::fs::read(&ledger).unwrap();
    assert_eq!(reconcile("experiment-run-first").code, 0);
    assert_eq!(run("experiment-run-first", command).code, 0);
    assert_eq!(run("experiment-run-first", "true").code, 2);
    assert_eq!(std::fs::read(&ledger).unwrap(), terminal);
    assert_eq!(std::fs::read(root.join("calls")).unwrap(), calls);
    std::fs::write(f.0.join(".gitignore"), ".oms/\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(remote.join(".git/executions")).unwrap(),
        "ran\n"
    );

    // A real remote completion with a result from another run must never enter
    // the scientific comparison, even when its numbers look valid.
    std::fs::write(root.join("drop"), "once").unwrap();
    assert_eq!(run("experiment-run-wrong", command).code, 75);
    let remote_result = remote.join(".git/oms-remote-ops/experiment-run-wrong/stdout");
    let mut bundle: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&remote_result).unwrap()).unwrap();
    bundle["run_id"] = "experiment-run-first".into();
    std::fs::write(&remote_result, serde_json::to_vec(&bundle).unwrap()).unwrap();
    let wrong = reconcile("experiment-run-wrong");
    assert_eq!(wrong.code, 3, "{}", String::from_utf8_lossy(&wrong.stderr));
    let wrong: serde_json::Value = serde_json::from_slice(&wrong.stdout).unwrap();
    assert_eq!(wrong["state"], "invalid_result");
    assert_eq!(wrong["metrics_valid"], false);

    // A zero-exit command without its operation-owned sidecar cannot borrow the
    // previous run's metrics. Failure is terminal, never an automatic retry.
    let missing = run("experiment-run-missing", "true");
    assert_ne!(missing.code, 0);
    let missing: serde_json::Value = serde_json::from_slice(&missing.stdout).unwrap();
    assert_eq!(missing["state"], "failed");
    assert_eq!(missing["metrics_valid"], false);
    let calls = std::fs::read(root.join("calls")).unwrap();
    assert_ne!(run("experiment-run-missing", "true").code, 0);
    assert_eq!(std::fs::read(root.join("calls")).unwrap(), calls);

    std::fs::write(
        remote.join(".gitignore"),
        ".oms/\n# remote snapshot drift\n",
    )
    .unwrap();
    let drift = run("experiment-run-drift", command);
    assert_eq!(drift.code, 2, "{}", String::from_utf8_lossy(&drift.stderr));
    let drift: serde_json::Value = serde_json::from_slice(&drift.stdout).unwrap();
    assert_eq!(drift["state"], "failed");
    assert_eq!(drift["failure_kind"], "snapshot_drift");
    assert_eq!(drift["reconcile_required"], false);
    assert!(drift.get("command_exit").is_none());
    let durable: serde_json::Value = serde_json::from_slice(
        &std::fs::read(f.0.join(drift["execution_receipt"].as_str().unwrap())).unwrap(),
    )
    .unwrap();
    assert_eq!(durable["failure_kind"], "snapshot_drift");
    assert!(durable["remote_meta"].is_null());
    let calls = std::fs::read(root.join("calls")).unwrap();
    let terminal = std::fs::read(&ledger).unwrap();
    assert_eq!(run("experiment-run-drift", command).code, 2);
    assert_eq!(reconcile("experiment-run-drift").code, 2);
    assert_eq!(std::fs::read(root.join("calls")).unwrap(), calls);
    assert_eq!(std::fs::read(&ledger).unwrap(), terminal);
    assert_eq!(
        std::fs::read_to_string(remote.join(".git/executions")).unwrap(),
        "ran\nran\n"
    );
    let exhausted = run("experiment-run-extra", command);
    assert_eq!(exhausted.code, 2);
    assert!(String::from_utf8_lossy(&exhausted.stderr).contains("run budget spent"));
    assert_eq!(std::fs::read(root.join("calls")).unwrap(), calls);
    let summary = f.run(&["experiment", "summarize", "--id", "trial"], false);
    assert_eq!(summary.code, 0);
    let summary: serde_json::Value = serde_json::from_slice(&summary.stdout).unwrap();
    assert_eq!(summary["budget"]["runs"]["used"], 4);
    assert_eq!(summary["verdict"], "inconclusive");
}

#[test]
fn experiment_matched_contract_refuses_legacy_entry_points() {
    if child_test("experiment_matched_contract_refuses_legacy_entry_points") {
        return;
    }
    use serde_json::json;
    let f = Fixture::new();
    std::fs::write(
        f.0.join("experiment.json"),
        include_bytes!("../../../docs/examples/ae-08-matched-experiment.json"),
    )
    .unwrap();
    let registered = f.run(
        &["experiment", "register", "experiment.json", "--id", "exp"],
        false,
    );
    assert_eq!(
        registered.code,
        0,
        "{}",
        String::from_utf8_lossy(&registered.stderr)
    );
    let registration: serde_json::Value = serde_json::from_slice(&registered.stdout).unwrap();
    let mut rows = Vec::new();
    for seed in [json!(false), json!(true), json!(2)] {
        for (arm, relays) in [("baseline", 3), ("treatment", 0)] {
            rows.push(json!({"experiment_id":"exp","contract_digest":registration["contract_digest"],"arm":arm,"seed":seed,"exit":0,"metrics":{"human_relays":relays,"verified_completion":1}}).to_string());
        }
    }
    let ledger = f.0.join(".oms/experiments/runs.jsonl");
    let original = format!("{}\n", rows.join("\n"));
    std::fs::write(&ledger, &original).unwrap();
    for args in [
        vec!["experiment", "summarize", "--id", "exp"],
        vec![
            "experiment",
            "run",
            "--id",
            "exp",
            "--arm",
            "baseline",
            "--seed",
            "0",
            "--metrics",
            "metrics.json",
            "--",
            "true",
        ],
        vec![
            "experiment",
            "run",
            "--id",
            "exp",
            "--profile",
            "remote",
            "--arm",
            "baseline",
            "--seed",
            "0",
            "--target",
            "node",
            "--snapshot",
            "snapshot",
            "--run-id",
            "experiment-run-test",
            "--",
            "true",
        ],
        vec![
            "experiment",
            "launch",
            "--contract",
            "experiment.json",
            "--",
            "true",
        ],
        vec!["experiment", "next", "--id", "exp"],
    ] {
        let response = f.run(&args, false);
        assert_ne!(
            response.code,
            0,
            "{args:?} unexpectedly succeeded: {}",
            String::from_utf8_lossy(&response.stdout)
        );
        assert!(
            String::from_utf8_lossy(&response.stderr).contains("experiment evaluate"),
            "{args:?}: {}",
            String::from_utf8_lossy(&response.stderr)
        );
        assert!(!String::from_utf8_lossy(&response.stdout).contains("supported"));
    }
    assert_eq!(std::fs::read_to_string(ledger).unwrap(), original);

    let mut explicit: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../docs/examples/ae-08-matched-experiment.json"
    ))
    .unwrap();
    explicit["matched_fixture"]["arm_axis"] = json!("max_writers");
    std::fs::write(f.0.join("explicit.json"), explicit.to_string()).unwrap();
    for args in [
        &[
            "experiment",
            "register",
            "explicit.json",
            "--id",
            "explicit",
        ][..],
        &["experiment", "invariants", "explicit.json"],
    ] {
        let out = f.run(args, false);
        assert_ne!(out.code, 0);
        assert!(String::from_utf8_lossy(&out.stderr).contains("offline experiment evaluate"));
    }
    assert!(
        !f.0.join(".oms/experiments/contracts/explicit.json")
            .exists()
    );
    assert!(!f.0.join(".oms/experiments/invariants.jsonl").exists());
}

#[path = "../examples/native_study/fixtures.rs"]
mod native_study;

fn matched_hash(value: &serde_json::Value) -> String {
    use oms_runtime::value::{canonical, from_serde, sha};
    sha(canonical(&from_serde(value).unwrap()).unwrap())
}

fn matched_observation(mut receipt: serde_json::Value) -> serde_json::Value {
    use serde_json::json;
    let record = receipt.clone();
    receipt["producer_evidence"] =
        json!({"source":"offline test fixture", "sha256":matched_hash(&record), "record":record});
    json!({"receipt_sha256":matched_hash(&receipt),"receipt":receipt})
}

#[test]
fn matched_native_collaboration_replays_long_mock_sessions_without_writes() {
    if child_test("matched_native_collaboration_replays_long_mock_sessions_without_writes") {
        return;
    }
    use oms_runtime::value::{from_serde, sha};
    use serde_json::json;

    let f = Fixture::new();
    let contract = include_str!("../../../docs/examples/native-collaboration.json");
    let spec: serde_json::Value = serde_json::from_str(contract).unwrap();
    let raw = from_serde(&spec).unwrap();
    let contract = oms_runtime::experiment::validate(&raw).unwrap();
    let digest = contract.text("contract_digest");
    let mock = |arm: &str, seed: u8| {
        let peers = matches!(arm, "C" | "D");
        let adaptive = arm == "D";
        let mut record = json!({
            "contract_digest":digest, "arm":arm,"seed":seed,"run_id":format!("mock-{arm}-{seed}"),
            "source":"mock", "features":{"session":arm != "A", "peer":peers, "observer":adaptive},
            "controls":{
                "task_digest":sha("Repair stale cache invalidation and add a regression test."),
                "scope_digest":sha("cache module and its tests"),
                "permissions_digest":sha("worktree only"),
                "model_config_digest":sha("mock-primary-medium, mock-peer-low, account test"),
                "verifier_digest":sha("hidden-cache-suite"),
                "starting_revision":"3ca60e1439fa40bc04920f8dd2f8ed7d0ec83188",
                "starting_tree":"68ae23a4bc8a6f3be697d78a67fe80a247b8a85b",
                "usage_basis":"mock provider total units v1",
                "budgets":{"wall_seconds":10800,"calls":100,"tokens":500000,"cost_usd":0}
            },
            "outcome":"verified",
            "metrics":{
                "verification":true, "regression":false, "elapsed_seconds":7200 + 8 * u32::from(adaptive),
                "first_response_ms":100, "human_interventions":0,
                "recovery_attempts":1, "recovered":1, "first_compaction_second":3600,
                "peer_calls":[], "opportunities":[{"second":1800, "state":"local"}],
                "providers":{"mock-primary":{"calls":4, "tokens":1200, "cost_usd":0}}
            }
        });
        if adaptive {
            let m = &mut record["metrics"];
            m["opportunities"]
                .as_array_mut()
                .unwrap()
                .push(json!({"second":7202,"state":"applied"}));
            m["primary_provider"] = json!("mock-primary");
            m["peer_calls"] = json!([{"quality":"useful","resolved_blockers":1,
                "provider":"mock-peer","second":7202}]);
            m["providers"]["mock-peer"] = json!({"calls":1,"tokens":200,"cost_usd":null});
        }
        record
    };
    let seal = |r: &serde_json::Value| json!({"sha256": matched_hash(r),"record":r});
    let mut records = ["A", "B", "C", "D"].map(|arm| mock(arm, 0)).to_vec();
    let mut failed = mock("B", 1);
    failed["outcome"] = json!("failed");
    failed["metrics"]["regression"] = json!(true);
    failed["metrics"]["elapsed_seconds"] = json!(1800);
    failed["metrics"]["first_compaction_second"] = json!(null);
    failed["metrics"]["recovery_attempts"] = json!(0);
    failed["metrics"]["recovered"] = json!(0);
    records.push(failed.clone());
    // The earlier opportunity led to an external call at compaction. The late
    // call is on the same provider and must not count as external usage.
    let mut delayed = mock("C", 1);
    let m = &mut delayed["metrics"];
    m["primary_provider"] = json!("mock-primary");
    m["providers"]["mock-peer"] = json!({"calls":1,"tokens":200,"cost_usd":0});
    m["opportunities"] = json!([
        {"second":1799,"state":"applied"},
        {"second":3600,"state":"local"},
        {"second":7200,"state":"called"}
    ]);
    m["peer_calls"] = json!([
        {"second":3600,"provider":"mock-peer","quality":"unknown","resolved_blockers":0},
        {"second":7200,"provider":"mock-primary","quality":"unknown","resolved_blockers":0}
    ]);
    m["recovery_attempts"] = json!(null);
    m["recovered"] = json!(null);
    records.push(delayed);
    let mut held = mock("D", 1);
    held["metrics"]["elapsed_seconds"] = json!(20000);
    records.push(held);
    let observations = records.iter().map(seal).collect::<Vec<_>>();
    std::fs::write(f.0.join("spec.json"), spec.to_string()).unwrap();
    std::fs::write(
        f.0.join("rows.json"),
        json!({"observations":observations}).to_string(),
    )
    .unwrap();
    let response = f.run(&["experiment", "evaluate", "spec.json", "rows.json"], false);
    assert_eq!(
        response.code,
        0,
        "{}",
        String::from_utf8_lossy(&response.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&response.stdout).unwrap();
    assert_eq!(report["source"], "mock");
    assert_eq!(report["arms"]["A"]["cells"][1]["outcome"], "missing");
    assert_eq!(report["arms"]["D"]["cells"][1]["outcome"], "held");
    assert_eq!(report["arms"]["C"]["metrics"]["task_success"]["mean"], 1.0);
    assert_eq!(report["arms"]["C"]["metrics"]["useful_rate"]["n"], 0);
    assert_eq!(report["arms"]["B"]["metrics"]["regression"]["mean"], 0.5);
    let b = &report["arms"]["B"]["metrics"];
    assert_eq!(b["after_30m_task_success"]["mean"], 0.5);
    assert_eq!(b["after_2h_task_success"]["n"], 1);
    assert_eq!(b["recovery_attempts"]["n"], 2);
    assert_eq!(b["recovery_rate"]["n"], 1);
    assert_eq!(b["pre_compaction_opportunities"]["n"], 1);
    let c = &report["arms"]["C"];
    assert_eq!(c["metrics"]["recovery_attempts"]["n"], 1);
    assert_eq!(c["metrics"]["post_compaction_opportunities"]["n"], 2);
    assert_eq!(c["metrics"]["post_compaction_call_rate"]["n"], 1);
    let delayed = &c["cells"][1]["metrics"];
    assert_eq!(delayed["pre_compaction_applied_rate"], 1.0);
    assert_eq!(delayed["pre_compaction_external_calls"], 0);
    assert_eq!(delayed["post_compaction_external_calls"], 1);
    assert_eq!(delayed["post_compaction_applied_rate"], 0.0);
    assert_eq!(delayed["after_30m_opportunities"], 2);
    assert_eq!(delayed["after_2h_external_calls"], 0);
    assert_eq!(delayed["after_2h_call_rate"], 1.0);
    let d = &report["arms"]["D"]["metrics"];
    assert_eq!(d["pre_compaction_call_rate"]["mean"], 0.0);
    assert_eq!(d["post_compaction_call_rate"]["mean"], 1.0);
    assert_eq!(d["after_2h_call_rate"]["mean"], 1.0);
    assert_eq!(d["after_2h_applied_rate"]["mean"], 1.0);
    let paired = &report["comparisons"]["D-C"]["after_2h_external_calls"];
    assert_eq!(paired["n"], 1);
    assert_eq!(paired["mean_treatment_minus_baseline"], 1.0);
    assert_eq!(d["opportunity_applied_rate"]["mean"], 1.0 / 2.0);
    assert_eq!(d["resolved_blockers"]["mean"], 1.0);
    assert_eq!(d["recovery_rate"]["mean"], 1.0);
    assert_eq!(d["tokens"]["mean"], 1400.0);
    assert_eq!(d["cost_usd"]["n"], 0);
    let overhead = &report["comparisons"]["D-A"]["elapsed_seconds"];
    assert_eq!(overhead["n"], 1);
    assert_eq!(overhead["mean_treatment_minus_baseline"], 8.0);
    assert!(!f.0.join(".oms").exists());
    let evaluate = |observations: serde_json::Value| {
        oms_runtime::experiment::evaluate(
            &raw,
            &from_serde(&json!({"observations":observations})).unwrap(),
        )
    };
    let transitions = &report["comparisons"]["C-B"]["verified_transitions"];
    assert_eq!(transitions["both"], 1);
    assert_eq!(transitions["treatment_only"], 1);
    assert_eq!(transitions["bootstrap_ci95"], json!([0, 1]));
    assert!(report["comparisons"]["D-A"]["verified_transitions"]["bootstrap_ci95"].is_null());
    assert_eq!(b["elapsed_seconds"]["median"], 4500.0);
    assert_eq!(b["elapsed_seconds"]["p95"], 7200);
    assert!(b["time_to_progress_ms"]["median"].is_null());
    let mut malformed = spec.clone();
    malformed["matched_fixture"]["controls"]["task_digest"] = json!(sha("a different prompt"));
    assert_ne!(
        f.run(&["experiment", "validate", &malformed.to_string()], false)
            .code,
        0
    );
    assert_eq!(
        f.run(&["experiment", "validate", "spec.json"], false).code,
        0
    );
    // Two distinct observed versions stay separate even for the same requested model.
    let mut routed = [mock("B", 0), failed];
    for record in &mut routed {
        record["metrics"]["primary_provider"] = json!("mock-primary");
        record["route"] = json!({
            "actual":{"provider":"mock-primary","served_model_sha256":sha("model"),"version_sha256":sha("v1"),"effort_sha256":sha("auto")},
            "shadow":{"route_sha256":sha("alternative"),"evidence_sha256":sha("prior"),"samples":12,"reason":"quality"}
        });
    }
    let history = |rows: &[serde_json::Value]| {
        let result = evaluate(json!(rows.iter().map(seal).collect::<Vec<_>>())).unwrap();
        let report: serde_json::Value =
            serde_json::from_slice(&oms_runtime::value::canonical(&result).unwrap()).unwrap();
        report["arms"]["B"].clone()
    };
    let group = history(&routed);
    assert_eq!(group["route_history"][0]["n"], 2);
    assert_eq!(group["route_history"][0]["verified_success_rate"], 0.5);
    assert_eq!(group["cells"][0]["shadow"]["changed"], true);
    routed[1]["route"]["actual"]["version_sha256"] = json!(sha("v2"));
    assert_eq!(
        history(&routed)["route_history"].as_array().unwrap().len(),
        2
    );
    routed[1]["route"]["actual"]["provider"] = json!("wrong");
    assert!(evaluate(json!([seal(&routed[1])])).is_err());
    // Replay only observable state. An enabled C arm may still make zero calls.
    for (scenario, local, peer, bucket) in [
        ("simple", true, true, "both"),
        ("repeated failure", false, true, "consultation_only"),
        ("counterexample", false, false, "neither"),
        ("bad advice", true, false, "local_only"),
        ("resume after compaction", true, true, "both"),
    ] {
        let mut trial = spec.clone();
        let checkpoint = json!({"edits_sha256":sha("mock diff"),"failure_sha256":sha(scenario),
            "context_sha256":sha(format!("observed {scenario}")),"remaining_budget_sha256":sha("2 calls, 60s")});
        trial["matched_fixture"]["controls"]["mock_checkpoint"] = checkpoint.clone();
        let trial = from_serde(&trial).unwrap();
        let validated = oms_runtime::experiment::validate(&trial).unwrap();
        let rows=[("B",local),("C",peer)].map(|(arm,success)|{
            let mut row=mock(arm,0);
            row["controls"]["mock_checkpoint"]=checkpoint.clone();
            row["contract_digest"]=json!(validated.text("contract_digest"));
            row["metrics"]["verification"]=json!(success);
            if !success {row["outcome"]=json!("failed");}
            if arm=="C" && scenario!="simple" {
                let m=&mut row["metrics"];
                m["providers"]["mock-peer"]=json!({"calls":1,"tokens":10,"cost_usd":0});
                m["peer_calls"]=json!([{"provider":"mock-peer","quality":"unknown","resolved_blockers":0,"second":4000,"finished_second":4002}]);
                m["opportunities"][0]["state"]=json!("called");
            }
            seal(&row)
        });
        let run = |rows: &[serde_json::Value]| {
            oms_runtime::experiment::evaluate(
                &trial,
                &from_serde(&json!({"observations":rows})).unwrap(),
            )
        };
        let result = run(&rows).unwrap();
        let delta = result.get("comparisons").get("C-B");
        assert!(
            delta.get("checkpoint_outcomes").get(bucket).is_int(1),
            "{scenario}: {delta:?}"
        );
        assert!(delta.get("verified_task_success").get("n").is_int(1));
        let mut changed = rows[1]["record"].clone();
        changed["controls"]["mock_checkpoint"]["edits_sha256"] = json!(sha("different"));
        assert!(run(&[rows[0].clone(), seal(&changed)]).is_err());
    }

    // Configuration drift belongs in the sealed observation, never the
    // contract. Only the reason is public, and the matched control survives.
    let mut drift = mock("D", 0);
    drift["outcome"] = json!("held");
    drift["hold"] = json!({"reason":"configuration_drift","observed_features":{"observer":false}});
    let report = |observations| {
        let value = evaluate(observations).unwrap();
        serde_json::from_slice::<serde_json::Value>(&oms_runtime::value::canonical(&value).unwrap())
            .unwrap()
    };
    let paired = report(json!([seal(&mock("C", 0)), seal(&drift)]));
    assert_eq!(paired["arms"]["C"]["metrics"]["task_success"]["n"], 1);
    assert_eq!(paired["arms"]["D"]["metrics"]["task_success"]["n"], 0);
    assert_eq!(paired["comparisons"]["D-C"]["task_success"]["n"], 0);
    let cell = &paired["arms"]["D"]["cells"][0];
    assert_eq!(cell["reason"], "configuration_drift");
    assert!(cell.get("metrics").is_none() && cell.get("hold").is_none());
    let mut changed = seal(&drift);
    changed["record"]["hold"] = json!({"reason":"interrupted"});
    assert!(evaluate(json!([changed])).is_err());
    let mut same_id = mock("C", 0);
    same_id["run_id"] = drift["run_id"].clone();
    assert!(evaluate(json!([seal(&same_id), seal(&drift)])).is_err());
    for (path, value) in [
        ("/hold", json!({"reason":"other"})),
        (
            "/hold",
            json!({"reason":"configuration_drift","observed_controls_sha256":matched_hash(&drift["controls"])}),
        ),
        ("/hold/observed_features", json!({"account":"raw"})),
        ("/hold/observed_features/observer", json!(true)),
        ("/features/observer", json!(false)),
        ("/outcome", json!("verified")),
        ("/controls/starting_tree", json!("changed")),
        ("/seed", json!(4)),
        ("/source", json!("live")),
    ] {
        let mut wrong = drift.clone();
        *wrong.pointer_mut(path).unwrap() = value;
        assert!(evaluate(json!([seal(&wrong)])).is_err(), "{path}");
    }
    drift["hold"] = json!({"reason":"configuration_drift","observed_controls_sha256":sha("drift")});
    assert!(evaluate(json!([seal(&drift)])).is_ok());
    drift.as_object_mut().unwrap().remove("hold");
    assert!(evaluate(json!([seal(&drift)])).is_ok());
    // Q1 finishes after Q2. A nested question and return cost two extra
    // physical attempts. Reading either answer never implies adoption.
    let mut linked = mock("D", 0);
    let cell =
        json!({"contract_digest":digest, "source":"mock","arm":"D","seed":0,"run_id":"mock-D-0"});
    let mut events = vec![];
    let mut calls = vec![];
    let mut requests = vec![];
    for (root, start, finish, attempts, verdict) in [
        ("Q1", 7201, 7208, 1, "rejected"),
        ("Q2", 7202, 7205, 3, "adopted"),
        ("Q3", 7206, 7207, 1, "unknown"),
    ] {
        let origin = json!({"session_sha256":sha("owner"),"grant_sha256":sha("generation"),"root_sha256":sha(root)});
        let request = matched_hash(&json!([cell, origin]));
        let opportunity = sha(format!("event-{root}"));
        requests.push(json!({"origin":origin, "opportunity_sha256":opportunity, "completed":true, "retrieved":true}));
        let adopted = verdict == "adopted";
        events.push(
            json!({"opportunity_sha256":opportunity,"request_sha256":request,
            "second":start, "state":if adopted {"applied"} else {"called"}}),
        );
        for i in 0..attempts {
            let attempt = sha(format!("{root}-{i}"));
            let last = i + 1 == attempts;
            let mut call = json!({"provider":"mock-peer","quality":"unknown","resolved_blockers":0,
                "request_sha256":request,"attempt_sha256":attempt, "result_used":last && adopted,
                "second":start+i,"finished_second":if last {finish} else {start+i+1}});
            if last && verdict != "unknown" {
                let mut decision = json!({"request_sha256":request,"attempt_sha256":attempt,
                    "outcome":verdict,"basis":if adopted {"verification"} else {"hypothesis"}});
                if adopted {
                    decision["verification"] = json!(true);
                    decision["verifier_digest"] = linked["controls"]["verifier_digest"].clone();
                }
                call["basis"] = decision["basis"].clone();
                call["evidence_sha256"] = json!(matched_hash(&decision));
                call["decision"] = decision;
            }
            calls.push(call);
        }
    }
    let m = &mut linked["metrics"];
    m["observer_notices"] = json!(7);
    m["providers"]["mock-peer"]["calls"] = json!(calls.len());
    m["peer_requests"] = json!(requests);
    m["opportunities"] = json!(events);
    m["peer_calls"] = json!(calls);
    let report_cell =
        |row: &serde_json::Value| report(json!([seal(row)]))["arms"]["D"]["cells"][0].clone();
    let first = report_cell(&linked);
    assert_eq!(first, report_cell(&linked));
    let m = &first["metrics"];
    assert_eq!(
        m["request_decisions"],
        json!({"completed":3,"retrieved":3,"judged":2,"adopted":1,
        "coverage":2./3.,"adoption_rate":0.5})
    );
    assert_eq!(m["result_utilization_rate"], 0.2);
    assert_eq!(m["peer_calls"], 5);
    assert_eq!(m["peer_request_count"], 3);
    assert_eq!(m["acknowledged_requests"], 3);
    assert_eq!(m["adopted_requests"], 1);
    assert_eq!(m["verified_adoptions"], 1);
    assert!(m.get("successful_responses").is_none() && m.get("delivered_responses").is_none());
    let mut observed = linked.clone();
    for receipt in observed["metrics"]["peer_requests"].as_array_mut().unwrap() {
        receipt["successful"] = json!(true);
        receipt["delivered"] = json!(false);
    }
    observed["metrics"]["peer_requests"][0]["delivered"] = json!(true);
    let observed = report_cell(&observed);
    assert_eq!(observed["metrics"]["successful_responses"], 3);
    assert_eq!(observed["metrics"]["delivered_responses"], 1);
    assert_eq!(m["opportunities"], 3);
    assert_eq!(first["observer_notices"], 7);
    assert!(report_cell(&mock("D", 0))["metrics"]["request_decisions"].is_null());
    let mut pair = linked.clone();
    let m = &mut pair["metrics"];
    for name in ["peer_calls", "peer_requests", "opportunities"] {
        m[name].as_array_mut().unwrap().pop();
    }
    m["providers"]["mock-peer"]["calls"] = json!(4);
    assert_eq!(
        report_cell(&pair)["metrics"]["request_decisions"],
        json!({"completed":2,"retrieved":2,"judged":2,"adopted":1,"coverage":1,"adoption_rate":0.5})
    );
    // An ACK with no decision has no assessed denominator.
    let mut unjudged = linked.clone();
    let m = &mut unjudged["metrics"];
    m["peer_calls"] = json!([calls[4]]);
    m["peer_requests"] = json!([requests[2]]);
    m["opportunities"] = json!([events[2]]);
    m["providers"]["mock-peer"]["calls"] = json!(1);
    assert_eq!(
        report_cell(&unjudged)["metrics"]["request_decisions"]["adoption_rate"],
        json!(null)
    );
    let m = &mut unjudged["metrics"];
    m["peer_requests"][0]["completed"] = json!(false);
    m["peer_requests"][0]["retrieved"] = json!(false);
    assert_eq!(
        report_cell(&unjudged)["metrics"]["request_decisions"]["coverage"],
        json!(null)
    );
    for (path, value) in [
        ("/run_id", json!("other")),
        ("/seed", json!(1)),
        (
            "/metrics/peer_requests/0/origin/session_sha256",
            json!(sha("other")),
        ),
        (
            "/metrics/peer_requests/1/origin/grant_sha256",
            json!(sha("other")),
        ),
        ("/metrics/peer_requests/1/retrieved", json!(false)),
        ("/metrics/peer_requests/1/completed", json!(false)),
        ("/metrics/peer_requests/2", requests[0].clone()),
        (
            "/metrics/peer_calls/2/attempt_sha256",
            calls[1]["attempt_sha256"].clone(),
        ),
        (
            "/metrics/peer_calls/3/evidence_sha256",
            json!(sha("no backing record")),
        ),
        ("/metrics/peer_calls/3/result_used", json!(false)),
        (
            "/metrics/peer_calls/3/decision",
            calls[0]["decision"].clone(),
        ),
        ("/metrics/verification", json!(false)),
        ("/metrics/opportunities/1/second", json!(7203)),
        ("/metrics/opportunities/2/state", json!("applied")),
        ("/metrics/opportunities/2", events[1].clone()),
        (
            "/metrics/opportunities/2",
            json!({"state":"called","second":7202}),
        ),
    ] {
        let mut wrong = linked.clone();
        *wrong.pointer_mut(path).unwrap() = value;
        assert!(evaluate(json!([seal(&wrong)])).is_err(), "{path}");
    }
    // Even a re-sealed decision cannot claim a second adoption on the same root.
    let mut duplicate = linked.clone();
    let extra = &mut duplicate["metrics"]["peer_calls"][2];
    extra["result_used"] = json!(true);
    extra["basis"] = calls[3]["basis"].clone();
    extra["decision"] = calls[3]["decision"].clone();
    extra["decision"]["attempt_sha256"] = extra["attempt_sha256"].clone();
    extra["evidence_sha256"] = json!(matched_hash(&extra["decision"]));
    assert!(evaluate(json!([seal(&duplicate)])).is_err());
    let mut replay = linked.clone();
    replay["metrics"]["opportunities"]
        .as_array_mut()
        .unwrap()
        .push(json!({"second":7202,"state":"called"}));
    assert!(evaluate(json!([seal(&replay)])).is_err());
    let mut notice = mock("C", 0);
    notice["metrics"]["observer_notices"] = json!(1);
    assert!(evaluate(json!([seal(&notice)])).is_err());
    let mut notice = mock("D", 0);
    notice["metrics"]["opportunities"][0]["source"] = json!("observer");
    assert!(evaluate(json!([seal(&notice)])).is_err());
    // Each smoke task has its own bound prompt, controls and four matched
    // observations. The durations and outcomes here are synthetic.
    let tasks = native_study::tasks();
    let mut categories = std::collections::BTreeMap::new();
    let mut checks = std::collections::BTreeSet::new();
    for task in &tasks {
        let elapsed = task["seconds"].as_u64().unwrap();
        let compacted = task["compacted"].as_bool().unwrap_or(false);
        let check = task["check"].as_str().unwrap();
        assert!(checks.insert(check));
        *categories
            .entry(task["category"].as_str().unwrap())
            .or_insert(0) += 1;
        let mut smoke = native_study::contract(task);
        let raw = from_serde(&smoke).unwrap();
        let cases = native_study::replay(task, &smoke);
        let observations = from_serde(&json!({"observations":cases})).unwrap();
        let report = oms_runtime::experiment::evaluate(&raw, &observations).unwrap();
        let preview = |input: serde_json::Value| {
            oms_runtime::experiment::evaluate(&raw, &from_serde(&input).unwrap())
        };
        let pending = preview(json!({"preview":true,"observations":cases[..2]})).unwrap();
        assert_eq!(pending.get("missing").array().unwrap().len(), 2);
        assert_eq!(pending.get("missing").array().unwrap()[0].text("arm"), "C");
        assert!(
            pending
                .get("per_cell_caps")
                .get("physical_ms")
                .is_int(15_000_000)
        );
        assert_eq!(report.get("task_category").str().unwrap(), task["category"]);
        let captured =
            preview(json!({"observations":cases[..3],"capture":cases[3]["record"]})).unwrap();
        assert_eq!(captured.text("sha256"), cases[3]["sha256"]);
        assert!(captured.opt("record").is_none());
        assert!(preview(json!({"observations":cases,"capture":cases[3]["record"]})).is_err());
        let mut unknown = cases[2]["record"].clone();
        unknown["metrics"]["providers"]["mock-primary"]["tokens"] = json!(null);
        let held = preview(json!({"observations":[],"capture":unknown})).unwrap();
        assert_eq!(held.text("reason"), "unmeasurable");
        let mut contaminated = cases[0]["record"].clone();
        for (value, why) in [
            (json!(true), "configuration_drift"),
            (json!(null), "unmeasurable"),
        ] {
            contaminated["oms_surfaces"]["hooks"] = value;
            let failed = preview(json!({"observations":[],"capture":contaminated})).unwrap();
            assert_eq!(failed.text("outcome"), "held");
            assert_eq!(failed.text("reason"), why);
        }
        contaminated.as_object_mut().unwrap().remove("oms_surfaces");
        let missing = preview(json!({"observations":[seal(&contaminated),cases[1]]})).unwrap();
        assert!(
            missing
                .get("comparisons")
                .get("B-A")
                .get("verified_task_success")
                .get("n")
                .is_int(0)
        );
        let d = report.get("arms").get("D").get("metrics");
        assert_eq!(
            oms_runtime::value::finite(d.get("verified_task_success").get("mean")).unwrap(),
            1.
        );
        let active = elapsed > 1800;
        for name in [
            "result_utilization_rate",
            "useful_evidence_rate",
            "after_30m_peer_calls",
        ] {
            assert!(d.get(name).get("n").is_int(i128::from(active)));
        }
        assert!(d.get("input_tokens").get("n").is_int(i128::from(!active)));
        assert!(
            d.get("post_compaction_peer_calls")
                .get("n")
                .is_int(i128::from(compacted))
        );
        let delta = report.get("comparisons").get("D-A");
        let diff = |metric| {
            oms_runtime::value::finite(delta.get(metric).get("mean_treatment_minus_baseline"))
        };
        assert_eq!(diff("physical_ms"), Some(if active { 2500. } else { 0. }));
        assert_eq!(diff("runtime_overhead_ms"), Some(3.));
        for (threshold, name) in [
            (1800, "after_30m_verified_task_success"),
            (7200, "after_2h_verified_task_success"),
        ] {
            assert_eq!(diff(name), (elapsed >= threshold).then_some(0.));
        }
        let mut over = cases[3]["record"].clone();
        over["metrics"]["providers"]["mock-primary"]["physical_ms"] = json!(15_000_001);
        let out = oms_runtime::experiment::evaluate(
            &raw,
            &from_serde(&json!({"observations":[seal(&over)]})).unwrap(),
        )
        .unwrap();
        assert_eq!(
            out.get("arms").get("D").get("cells").array().unwrap()[0].text("reason"),
            "budget_exceeded"
        );
        smoke["matched_fixture"]["controls"]["phase"] = json!("held_out");
        assert!(oms_runtime::experiment::validate(&from_serde(&smoke).unwrap()).is_err());
        smoke["matched_fixture"]["controls"]["smoke_report_digest"] =
            json!(oms_runtime::value::hash(&report).unwrap());
        let held_out = from_serde(&smoke).unwrap();
        assert!(oms_runtime::experiment::validate(&held_out).is_ok());
        assert!(oms_runtime::experiment::evaluate(&held_out, &observations).is_err());
    }
    assert_eq!(categories.len(), 6);
    assert!(categories.values().all(|n| *n >= 2));
    assert!(!f.0.join(".oms").exists());
    let mut conflict = mock("D", 0);
    conflict["metrics"]["peer_calls"][0]["result_used"] = json!(false);
    assert!(evaluate(json!([seal(&conflict)])).is_err());
    // A failed check or unknown regression cannot become a verified success
    // simply because the task was accepted and reached both time thresholds.
    for (regression, n) in [(json!(true), 1), (json!(null), 0)] {
        let mut accepted = mock("D", 0);
        accepted["metrics"]["regression"] = regression;
        let report = evaluate(json!([seal(&accepted)])).unwrap();
        let metrics = report.get("arms").get("D").get("metrics");
        for band in ["after_30m", "after_2h"] {
            let success = metrics.get(&format!("{band}_verified_task_success"));
            assert!(success.get("n").is_int(n));
            assert_eq!(
                oms_runtime::value::finite(success.get("mean")),
                (n == 1).then_some(0.)
            );
        }
    }
    // Two late opportunities cannot both claim the one late call. With an
    // unknown start on the other call a valid match is possible again.
    let mut late = records
        .iter()
        .find(|r| r["run_id"] == "mock-C-1")
        .unwrap()
        .clone();
    // The only usable call is also the only late call. It cannot satisfy both
    // the early applied opportunity and the late plain call.
    let mut shared = late.clone();
    shared["metrics"]["peer_calls"][0]["result_used"] = json!(false);
    shared["metrics"]["peer_calls"][1]["result_used"] = json!(true);
    assert!(evaluate(json!([seal(&shared)])).is_err());
    shared["metrics"]["peer_calls"][0]["second"] = json!(7200);
    assert!(evaluate(json!([seal(&shared)])).is_ok());
    late["metrics"]["opportunities"][0]["second"] = json!(7199);
    assert!(evaluate(json!([seal(&late)])).is_err());
    late["metrics"]["peer_calls"][0]["second"] = json!(null);
    assert!(evaluate(json!([seal(&late)])).is_ok());
    // Completion bounds an unknown start without attributing a time window.
    for (state, used) in [("applied", true), ("called", false)] {
        let mut row = mock("D", 0);
        row["metrics"]["opportunities"][1]["state"] = json!(state);
        row["metrics"]["peer_calls"][0]["second"] = json!(null);
        row["metrics"]["peer_calls"][0]["result_used"] = json!(used);
        for (finished, accepted) in [(7201, false), (7202, true), (7203, true)] {
            row["metrics"]["peer_calls"][0]["finished_second"] = json!(finished);
            let result = evaluate(json!([seal(&row)]));
            assert_eq!(result.is_ok(), accepted, "{state} at {finished}");
            if let Ok(report) = result {
                let metrics = report.get("arms").get("D").get("metrics");
                for name in [
                    "concurrent_external_calls",
                    "post_compaction_peer_calls",
                    "after_2h_external_calls",
                ] {
                    assert!(metrics.get(name).get("n").is_int(0));
                }
            }
        }
        row["metrics"]["peer_calls"][0]["second"] = json!(7201);
        assert!(evaluate(json!([seal(&row)])).is_err());
    }
    let mut overlap = mock("D", 0);
    overlap["metrics"]["providers"]["mock-peer"]["calls"] = json!(4);
    overlap["metrics"]["elapsed_seconds"] = json!(7400);
    overlap["metrics"]["peer_calls"] = json!([
        {"provider":"mock-peer","second":7210,"finished_second":7220,"quality":"unnecessary","resolved_blockers":0},
        {"provider":"mock-peer","second":7202,"finished_second":7300,"quality":"useful","resolved_blockers":1},
        {"provider":"mock-peer","second":7230,"finished_second":7240,"quality":"useful","resolved_blockers":0},
        {"provider":"mock-peer","second":7300,"finished_second":7400,"quality":"unknown","resolved_blockers":0}
    ]);
    let report = evaluate(json!([seal(&overlap)])).unwrap();
    let summary = report.get("arms").get("D").get("metrics");
    assert_eq!(
        oms_runtime::value::finite(summary.get("concurrent_external_calls").get("mean")),
        Some(3.0)
    );
    assert_eq!(
        oms_runtime::value::finite(summary.get("concurrent_useful_rate").get("mean")),
        Some(2. / 3.)
    );
    overlap["metrics"]["peer_calls"][1]["finished_second"] = json!(7000);
    assert!(evaluate(json!([seal(&overlap)])).is_err());
    let mut legacy = mock("D", 0);
    legacy["metrics"]
        .as_object_mut()
        .unwrap()
        .remove("primary_provider");
    legacy["metrics"]["peer_calls"] = json!([{"quality":"useful","resolved_blockers":1}]);
    let report = evaluate(json!([seal(&legacy)])).unwrap();
    let summary = report.get("arms").get("D").get("metrics");
    assert!(summary.get("external_calls").get("n").is_int(0));
    assert!(
        summary
            .get("post_compaction_external_calls")
            .get("n")
            .is_int(0)
    );
    assert!(
        summary
            .get("post_compaction_applied_rate")
            .get("n")
            .is_int(1)
    );
    // Even a matching contract digest cannot mix mock data into a live study.
    let mut live = spec.clone();
    live["matched_fixture"]["source"] = json!("live");
    let live = from_serde(&live).unwrap();
    let validated = oms_runtime::experiment::validate(&live).unwrap();
    legacy["contract_digest"] = json!(validated.text("contract_digest"));
    let mixed = from_serde(&json!({"observations":[seal(&legacy)]})).unwrap();
    assert!(oms_runtime::experiment::evaluate(&live, &mixed).is_err());
    for invalid in [
        json!({"collaboration_reinstructions":1}),
        json!({"duplicate_executions":12}),
        json!({"runtime_overhead_ms":-1}),
        json!({"peer_calls":[{"result_used":"unknown","quality":"useful","resolved_blockers":0}]}),
        json!({"peer_calls":[{"basis":"blocker","evidence_sha256":sha("proof"),"quality":"useful","resolved_blockers":0}]}),
    ] {
        let mut wrong = mock("D", 0);
        wrong["metrics"]
            .as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        assert!(evaluate(json!([seal(&wrong)])).is_err());
    }
    let mut over = mock("D", 0);
    over["metrics"]["providers"]["mock-primary"]["cost_usd"] = json!(1);
    let rejected = evaluate(json!([seal(&over)])).unwrap();
    assert_eq!(
        rejected.get("arms").get("D").get("cells").array().unwrap()[0].text("reason"),
        "budget_exceeded"
    );
    assert!(evaluate(json!([observations[0], observations[0]])).is_err());
    let mut tampered = observations[0].clone();
    tampered["record"]["outcome"] = json!("failed");
    assert!(evaluate(json!([tampered])).is_err());
    for (path, value) in [
        ("/arm", json!("A")),
        ("/seed", json!(3)),
        ("/source", json!("live")),
        ("/controls/starting_tree", json!("changed")),
        ("/features/peer", json!(1)),
        ("/metrics/recovered", json!(2)),
        ("/metrics/recovered", json!(null)),
        ("/metrics/peer_calls/0/second", json!(7209)),
        ("/metrics/peer_calls/0/second", json!(5)),
        ("/metrics/peer_calls/0/provider", json!("unmetered")),
        ("/metrics/primary_provider", json!("unmetered")),
        ("/metrics/providers/mock-peer/calls", json!(0)),
        ("/metrics/first_compaction_second", json!(9000)),
        ("/metrics/providers/mock-peer/tokens", json!(true)),
    ] {
        let mut wrong = mock("D", 0);
        *wrong.pointer_mut(path).unwrap() = value;
        assert!(evaluate(json!([seal(&wrong)])).is_err(), "{path}");
    }
}

#[test]
fn matched_fixture_rejects_foreign_boolean_and_duplicate_cells() {
    use oms_runtime::value::from_serde;
    use serde_json::json;
    let mut spec: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../docs/examples/ae-08-matched-experiment.json"
    ))
    .unwrap();
    let mut legacy = spec.clone();
    legacy["matched_fixture"]["arms"]["note"] = json!("writer fixture");
    legacy["matched_fixture"]["controls"]["max_writers"] = json!("per arm");
    let empty = from_serde(&json!({"observations":[]})).unwrap();
    let original =
        oms_runtime::experiment::evaluate(&from_serde(&legacy).unwrap(), &empty).unwrap();
    assert!(original.opt("arm_axis").is_none());
    assert!(original.opt("arm_settings").is_none());
    legacy["matched_fixture"]["arm_axis"] = json!("max_writers");
    assert!(oms_runtime::experiment::validate(&from_serde(&legacy).unwrap()).is_err());

    spec["matched_fixture"]["arm_axis"] = json!("max_writers");
    let contract = from_serde(&spec).unwrap();
    let digest = oms_runtime::experiment::validate(&contract)
        .unwrap()
        .text("contract_digest")
        .to_owned();
    let controls = serde_json::from_slice::<serde_json::Value>(
        &oms_runtime::value::canonical(contract.get("matched_fixture").get("controls")).unwrap(),
    )
    .unwrap();
    let receipt = json!({"contract_digest":digest,"arm":"baseline","seed":0,"controls":controls,"max_writers":1,"measurement_valid":true,"outcome":"failed","stop":"After final acceptance, failure or hold; stop after 100 physical entries","metrics":{}});
    let good = matched_observation(receipt.clone());
    let evaluate = |v| {
        oms_runtime::experiment::evaluate(
            &contract,
            &from_serde(&json!({"observations":v})).unwrap(),
        )
    };
    let report = evaluate(json!([good.clone()])).unwrap();
    assert_eq!(
        report
            .get("arms")
            .get("baseline")
            .get("cells")
            .array()
            .unwrap()[0]
            .text("pair_hold"),
        "unproven_outcome"
    );
    assert!(evaluate(json!([good.clone(), good])).is_err());
    let mut foreign = receipt.clone();
    foreign["seed"] = json!(999);
    assert!(evaluate(json!([matched_observation(foreign)])).is_err());
    let mut wrong_limit = receipt.clone();
    wrong_limit["max_writers"] = json!(true);
    assert!(evaluate(json!([matched_observation(wrong_limit)])).is_err());
    let mut wrong_controls = receipt.clone();
    wrong_controls["controls"]["budgets"]["physical_entries"] = json!(100.0);
    assert!(evaluate(json!([matched_observation(wrong_controls)])).is_err());
    let mut boolean = receipt;
    boolean["seed"] = json!(false);
    assert!(evaluate(json!([matched_observation(boolean)])).is_err());
}

#[test]
fn matched_fixture_reports_failures_holds_and_unavailable_usage() {
    use oms_runtime::value::{finite, from_serde, parse};
    use serde_json::json;
    let contract = parse(include_bytes!(
        "../../../docs/examples/ae-08-matched-experiment.json"
    ))
    .unwrap();
    let digest = oms_runtime::experiment::validate(&contract)
        .unwrap()
        .text("contract_digest")
        .to_owned();
    let controls: serde_json::Value = serde_json::from_slice(
        &oms_runtime::value::canonical(contract.get("matched_fixture").get("controls")).unwrap(),
    )
    .unwrap();
    // AE-08 counts are illustrative here: the original counters have no seed or contract binding.
    let row = |arm: &str, seed, outcome, starts, acceptances| {
        matched_observation(
            json!({"contract_digest":digest,"arm":arm,"seed":seed,"controls":controls,"max_writers":if arm == "baseline" {1} else {2},"measurement_valid":true,"outcome":outcome,"stop":"After final acceptance, failure or hold; stop after 100 physical entries","metrics":{"physical_entries":starts,"logical_operations":acceptances},"usage":null}),
        )
    };
    let observations = json!([
        row("baseline", 0, "verified", 6, 4),
        row("treatment", 0, "verified", 7, 5),
        row("baseline", 1, "failed", 1, 1),
        row("treatment", 1, "held", 1, 1),
        row("baseline", 2, "held", 1, 1)
    ]);
    let report = oms_runtime::experiment::evaluate(
        &contract,
        &from_serde(&json!({"observations":observations})).unwrap(),
    )
    .unwrap();
    assert_eq!(report.text("live_results"), "unknown");
    assert_eq!(finite(report.get("planned_pairs")), Some(3.0));
    assert_eq!(
        finite(report.get("arms").get("baseline").get("failed")),
        Some(1.0)
    );
    assert_eq!(
        finite(report.get("arms").get("treatment").get("held")),
        Some(1.0)
    );
    assert_eq!(
        finite(report.get("arms").get("treatment").get("missing")),
        Some(1.0)
    );
    let completion = report.get("metrics").get("verified_completion");
    assert_eq!(finite(completion.get("n")), Some(2.0));
    assert_eq!(
        finite(completion.get("mean_treatment_minus_baseline")),
        Some(0.0)
    );
    let usage = report.get("metrics").get("all_role_tokens");
    assert_eq!(finite(usage.get("n")), Some(0.0));
    assert_eq!(
        usage.get("mean_treatment_minus_baseline"),
        &oms_runtime::value::Value::Null
    );
    let mut wrong = observations[0].clone();
    wrong["receipt"]["controls"]["effort"] = json!("different");
    wrong["receipt_sha256"] = json!(oms_runtime::value::sha(
        oms_runtime::value::canonical(&from_serde(&wrong["receipt"]).unwrap()).unwrap()
    ));
    assert!(
        oms_runtime::experiment::evaluate(
            &contract,
            &from_serde(&json!({"observations":[wrong]})).unwrap()
        )
        .is_err()
    );
}

fn park_diagnostic(reason: &str) -> serde_json::Value {
    serde_json::json!({"phase":"autopilot", "reason_code":reason, "reason":reason,
        "semantic_verdict":"unknown", "evidence_path":""})
}

// Peer writes sorted pretty JSON followed by its file terminator. Autonomy
// retains the parsed sources in a separately serialized, byte-addressed packet.
fn peer_review_bytes(value: &serde_json::Value) -> Vec<u8> {
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    let mut bytes = serde_json::to_vec_pretty(&sorted).unwrap();
    bytes.extend_from_slice(b"\n\n");
    bytes
}

fn blocking_goal_review(checked: &serde_json::Value) -> serde_json::Value {
    use oms_runtime::value::sha;
    use serde_json::json;
    let terminal = &checked["terminal"];
    let acceptance = &checked["acceptance"];
    let run = "20261212T120003Z-2100";
    let directory = format!(".oms/artifacts/autopilot-review-{}", "d".repeat(32));
    let head = &acceptance["base_sha"];
    let base = &terminal["contract"]["base_sha"];
    let command_sha = acceptance["accept_sha256_full"].as_str().unwrap();
    let criterion = format!("criterion-plan-acceptance-{}", &command_sha[..10]);
    let goal = "The implementation passes its acceptance check.";
    let project_criterion = oms_contract_markdown::stable_criterion_id("project", goal);
    let criteria = json!({"plan_id":format!("plan_{}", "7".repeat(32)), "active_task_id":"",
        "criteria":[{"id":project_criterion,"text":goal,"source":"project","weight":2,
            "criterion_digest":sha(format!("project\0{goal}"))},
            {"id":criterion,"text":"The plan-level acceptance command passes on the final tree.",
             "criterion_digest":sha(format!("plan\0{command_sha}")),"source":"plan","weight":3,
             "command_digest":command_sha}],
        "dependency_digests":{"PROJECT.md":terminal["spec_sha256"],
            ".oms/plan/tasks.json":acceptance["plan_sha256"]}});
    let scope = json!({"schema":1,"kind":"review-scope","base":base,"head":head,
        "tracked_clean":true,"incremental":false,"since":"","diff_included":true,
        "diff_sha256":sha("fixture diff"),"diff_bytes":123,"paths":["src/lib.rs"],
        "criterion_context":criteria,"criteria_sha256":matched_hash(&criteria),
        "covers":[project_criterion],"ts":"2026-12-12T12:00:03Z"});
    let mut verify_scope = scope.clone();
    verify_scope["ts"] = json!("2026-12-12T12:00:04Z");
    let reviewer = terminal["providers"]["reviewer"].as_str().unwrap();
    let verdict = json!({"run":run,"overall":1,"base":base,"head":head,
        "seats":[{"provider":reviewer,"verdict":"fail","confidence":0.9,"round":0,
        "elapsed_secs":1,"diff_bytes":123,"artifact":format!("{reviewer}-review-{run}.md")}]});
    let check = json!({"schema":1,"kind":"review-verify","event_id":"evt_verifier",
        "operation_id":run,"provider":"local","verified_head":head,"plan_id":criteria["plan_id"],
        "active_task_id":"","dependency_digests":criteria["dependency_digests"],
        "covers":[project_criterion,criterion],"ts":verify_scope["ts"],
        "artifact_id":"art_verifier","artifact":format!("{directory}/_verify-{run}.md"),
        "source":format!("{directory}/_verify-scope-{run}.json"),
        "source_sha256":sha(peer_review_bytes(&verify_scope)),"exit":0});
    let finding = json!({"schema":1,"kind":"review-finding","id":"f-0123456789ab",
        "run":run,"seat":reviewer,"severity":"blocking","file":"src/lib.rs",
        "line":8,"reported_line":8,"line_anchor_status":"verified","quote_found":true,
        "source_sha256":sha("fn implemented() -> bool { false }\n"),"quote":"{ false }",
        "scope":format!("_scope-{run}.json"),"diff_sha256":scope["diff_sha256"],
        "summary":"The implementation always reports failure","ts":scope["ts"]});
    let mut outcome_scope = scope.clone();
    outcome_scope["run"] = json!(run);
    outcome_scope["gate"] = json!(true);
    let outcome = json!({"schema":1,"kind":"review-outcome","event_id":"evt_outcome",
        "operation_id":run,"provider":"local","ts":verify_scope["ts"],"artifact_id":"art_outcome",
        "exit":1,"review_scope":outcome_scope});
    let mut finding_line = finding.clone();
    finding_line.sort_all_objects();
    json!({"schema":1,"kind":"autopilot-review-evidence","purpose":"goal",
        "owner_id":terminal["owner_id"],"spec_sha256":terminal["spec_sha256"],"head":head,
        "tree":"e".repeat(40),"plan_sha256":acceptance["plan_sha256"],"run":run,"scope":scope,
        "scope_sha256":sha(peer_review_bytes(&scope)),"verdict":verdict,
        "verdict_sha256":sha(peer_review_bytes(&verdict)),"findings_sha256":sha(format!("{finding_line}\n")),
        "verification":check,"outcome_sha256":matched_hash(&outcome),"verify_sha256":command_sha,
        "findings":[finding],"corrective":true,"directory":directory})
}

fn retain_goal_review(row: &mut serde_json::Value, packet: &serde_json::Value) {
    use serde_json::json;
    let raw = format!("{}\n", serde_json::to_string_pretty(packet).unwrap());
    let digest = oms_runtime::value::sha(&raw);
    let checked = &mut row["checked_outcome"];
    checked["review_evidence"] = raw.into();
    checked["terminal"]["adaptive"] = json!({"schema":1,"milestone_index":0,"completed_milestones":[],
        "review":{"path":format!(".oms/plan/adaptive/{digest}.json"),"sha256":digest},
        "recovery":null,"wait":null,"last_decision":null});
}

// Match the producer's compact sorted UTF-8 serialization independently of the evaluator.
fn draft_contract_digest(terminal: &serde_json::Value) -> String {
    let mut immutable = serde_json::json!({"schema":terminal["schema"], "kind":terminal["kind"], "repo":terminal["repo"],
        "spec_sha256":terminal["spec_sha256"], "owner_id":terminal["owner_id"],
        "providers":terminal["providers"], "routing":terminal["routing"], "contract":terminal["contract"]});
    immutable.sort_all_objects();
    oms_runtime::value::sha(serde_json::to_vec(&immutable).unwrap())
}

#[test]
fn matched_policy_pairs_require_one_observed_arm_axis() {
    use oms_runtime::experiment::{evaluate, validate};
    use oms_runtime::value::{canonical, from_serde};
    use serde_json::{Value, json};

    for (axis, left, right, mixed) in [
        ("max_writers", json!(1), json!(2), false),
        ("model", json!("worker-a"), json!("worker-b"), false),
        ("reasoning_effort", json!("medium"), json!("high"), false),
        ("collaboration", json!("off"), json!("auto"), false),
        ("council_rounds", json!(1), json!(2), false),
        ("consultation", json!("off"), json!("auto"), false),
        ("model", json!("worker-a"), json!("worker-b"), true),
        ("reasoning_effort", json!("medium"), json!("high"), true),
    ] {
        let mut spec: Value = serde_json::from_slice(include_bytes!(
            "../../../docs/examples/ae-08-matched-experiment.json"
        ))
        .unwrap();
        let fixture = &mut spec["matched_fixture"];
        fixture["arm_axis"] = json!(axis);
        fixture["arms"] = json!({"baseline":{(axis):left}, "treatment":{(axis):right}});
        let controls = &mut fixture["controls"];
        controls["max_writers"] = json!(1);
        let providers = json!({"planner":"codex","worker":"claude","reviewer":"codex"});
        controls["routes"] = providers.clone();
        controls["routes"]["peer"] = json!("codex");
        controls["effort"] = json!("medium");
        if axis == "max_writers" {
            controls.as_object_mut().unwrap().remove("max_writers");
        } else {
            controls.as_object_mut().unwrap().remove("consultation");
        }
        controls["collaboration"] = json!(if axis == "council_rounds" {
            "auto"
        } else {
            "off"
        });
        let route = json!({"model":"worker-a","reasoning_effort":"medium","fallback_model":"","timeout":""});
        let mut policy = json!({
            "spec_sha256":"a".repeat(64), "providers":providers,
            "routing":{"provider_timeout":"","planner":route,"worker":route,"reviewer":route},
            "contract":{"base":"main", "remote":"origin", "base_sha":controls["starting_revision"],
                        "max_writers":1, "review_mode":"gate", "initial_tasks":2, "replan_tasks":1,
                        "draft_pr":axis == "council_rounds", "auto_repair":false, "retry_known":false,
                        "allowed":"src", "allow_verifier_change":false, "allow_floor_change":"",
                        "max_cycles":7, "collaboration":controls["collaboration"]}
        });
        if axis == "model" && !mixed {
            policy["contract"]["candidate_review_version"] =
                json!(oms_command_plan::candidate_review::VERSION);
            policy["contract"]["reapply_on_drift"] = json!(true);
        }
        if mixed {
            let tuple = |provider, model, role| {
                json!({"tuple_id":provider, "entry_id":provider, "provider":provider,
                    "model":model, "selector":model, "role":role,
                    "effort":if role == "worker" { "high" } else { "" },
                    "access":if role == "worker" { "write" } else { "read" },
                    "account":provider, "endpoint":provider, "destinations":[provider]})
            };
            let envelope = json!({"version":1, "kind":"oms-mixed-execution-policy", "budget_units":7,
                "final_review_seats":1, "writers":[tuple("claude","claude-opus-5-5","worker"),
                    tuple("antigravity","gemini-3-pro","worker")], "reviewer":tuple("codex","gpt-6-sol","reviewer")});
            policy["contract"]["candidate_review_version"] =
                json!(oms_command_plan::candidate_review::VERSION);
            policy["contract"]["mixed_execution"] = json!({
                "version":1, "policy":envelope, "policy_sha256":matched_hash(&envelope)
            });
        }
        let council = oms_command_plan::discussion::CouncilComposition::default().value();
        policy["contract"]["council"] =
            serde_json::from_slice(&canonical(&council).unwrap()).unwrap();
        let axis_field: &[&str] = match axis {
            // Reproduce the spurious consultation pair inferred from planning mode.
            "consultation" | "collaboration" => &["contract", "collaboration"],
            "max_writers" => &["contract", "max_writers"],
            "council_rounds" => &["contract", "council", "rounds"],
            _ => &["routing", "worker", axis],
        };
        let (field, parents) = axis_field.split_last().unwrap();
        let mut parent = &mut policy;
        for key in parents {
            parent = &mut parent[*key];
        }
        parent.as_object_mut().unwrap().remove(*field);
        if axis == "reasoning_effort" {
            controls.as_object_mut().unwrap().remove("effort");
        }
        if axis == "collaboration" {
            controls.as_object_mut().unwrap().remove("collaboration");
        }
        // The AE-08 producer records each role's provider and route together.
        controls["routes"]["worker"] =
            json!({"provider":"claude", "routing":policy["routing"]["worker"]});
        controls["policy_sha256"] = json!(matched_hash(&policy));
        let controls = controls.clone();
        let raw = from_serde(&spec).unwrap();
        let normalized = validate(&raw).unwrap();
        let receipt = |arm: &str, seed, value: &Value| {
            let mut terminal = policy.clone();
            terminal["schema"] = json!(1);
            terminal["kind"] = json!("autopilot-run");
            terminal["stage"] = json!(if arm == "baseline" { "parked" } else { "done" });
            terminal["owner_id"] = json!(format!(
                "owner_{:032x}",
                2 * seed + i32::from(arm == "treatment")
            ));
            terminal["repo"] = json!("/fixture");
            terminal["branch"] = json!("oms/autopilot-aaaaaaaaaaaa");
            terminal["updated"] = json!("2026-12-12T12:01:00Z");
            terminal["proposal"] =
                json!({"path":"/fixture/.oms/plan/proposal.json","sha256":"b".repeat(64)});
            if arm == "baseline" {
                terminal["diagnostic"] = park_diagnostic("final-acceptance-failed");
            }
            let mut parent = &mut terminal;
            for key in parents {
                parent = &mut parent[*key];
            }
            parent[*field] = value.clone();
            if terminal["contract"]["collaboration"] == "off" {
                terminal["contract"]
                    .as_object_mut()
                    .unwrap()
                    .remove("council");
            }
            let command_sha = oms_runtime::value::sha("bash tests/check.sh");
            let mut receipt = json!({"arm":arm, "seed":seed, (axis):value, "contract_digest":normalized.text("contract_digest"),
                   "controls":controls, "stop":controls["stop"], "measurement_valid":true,
                   "outcome":if arm == "baseline" {"failed"} else {"verified"},
                   "checked_outcome":{"terminal":terminal, "acceptance":{"schema":1,"kind":"acceptance",
                       "base_sha":"c".repeat(40), "git_ref":"refs/heads/oms/autopilot-aaaaaaaaaaaa",
                       "ts":"2026-12-12T12:00:00Z", "duration_s":1,
                       "plan_sha256":"1".repeat(64), "repo_snapshot_sha256":"2".repeat(64),
                       "manifest_sha256":"3".repeat(64), "reuse_context_sha256":"",
                       "accept_sha256":&command_sha[..16], "accept_sha256_full":command_sha,
                       "output_sha256":"5".repeat(16), "output_sha256_full":"5".repeat(64),
                       "status":if arm == "baseline" {"fail"} else {"pass"}, "exit":if arm == "baseline" {1} else {0},
                       "reason":"", "output_limited":false, "timed_out":false}},
                   "metrics":{"human_intervention":0,"human_relays":1,"elapsed_seconds":2,"logical_operations":1,"physical_entries":2,"rework":0},
                   "usage":{"roles":{"planner":1,"worker":2,"reviewer":3,"peer":0},"basis":"fixture","coverage_complete":true,
                            "missing_roles":[],"unattributed_calls":0}});
            if arm == "treatment" && axis == "council_rounds" {
                let acceptance = &mut receipt["checked_outcome"]["acceptance"];
                acceptance["run_id"] = json!(format!("publication-accept-{seed}"));
                let reference =
                    json!({"run_id":acceptance["run_id"], "sha256":matched_hash(acceptance)});
                let mut request = json!({"schema":1, "head_sha":acceptance["base_sha"], "plan_sha256":acceptance["plan_sha256"],
                    "verify_sha256":acceptance["accept_sha256_full"], "acceptance":reference,
                    "state":"/fixture", "tree_sha":"e".repeat(40), "destination":{"repo_slug":"example/project",
                    "fetch_url":"https://github.com/example/project.git","push_url":"https://github.com/example/project.git","viewer_login":"fixture"}});
                let terminal = &mut receipt["checked_outcome"]["terminal"];
                for field in ["repo", "branch", "spec_sha256", "owner_id"] {
                    request[field] = terminal[field].clone();
                }
                request["proposal_sha256"] = terminal["proposal"]["sha256"].clone();
                for field in ["base", "base_sha", "remote"] {
                    request[field] = terminal["contract"][field].clone();
                }
                request["contract_sha256"] = json!(draft_contract_digest(terminal));
                let digest = "6".repeat(64);
                request["review"] =
                    json!({"path":format!(".oms/plan/adaptive/{digest}.json"),"sha256":digest});
                terminal["adaptive"] = json!({"schema":1, "milestone_index":0,"completed_milestones":[],
                    "review":request["review"],"recovery":null,"wait":null,"last_decision":null});
                terminal["publication"] = json!({"request":request, "intent_sha256":"f".repeat(64),
                    "pr":{"number":1, "url":"https://github.com/example/project/pull/1"}});
            }
            receipt
        };
        let good = receipt("treatment", 0, &right);
        let run = |rows: Vec<Value>| -> Value {
            let observations: Vec<_> = rows.into_iter().map(matched_observation).collect();
            let results = from_serde(&json!({"observations":observations})).unwrap();
            let report = evaluate(&raw, &results).unwrap();
            serde_json::from_slice(&canonical(&report).unwrap()).unwrap()
        };
        if axis == "max_writers" {
            let base = receipt("baseline", 0, &left);
            for (field, value) in [
                ("/contract/review_mode", json!("off")),
                ("/routing/reviewer/model", json!("different")),
                ("/contract/collaboration", json!("auto")),
                ("/routing/worker/reasoning_effort", json!("low")),
                ("/providers", Value::Null),
                ("/routing", Value::Null),
            ] {
                let mut row = good.clone();
                *row["checked_outcome"]["terminal"]
                    .pointer_mut(field)
                    .unwrap() = value;
                let report = run(vec![base.clone(), row]);
                assert!(
                    report["metrics"]
                        .as_object()
                        .unwrap()
                        .values()
                        .all(|m| m["n"] == 0),
                    "{field}"
                );
            }
        }
        if matches!(axis, "consultation" | "max_writers") || mixed {
            let report = run(vec![receipt("baseline", 0, &left), good]);
            let reason = if mixed {
                "mixed_execution_route"
            } else {
                "unproven_consultation_policy"
            };
            for arm in ["baseline", "treatment"] {
                assert_eq!(report["arms"][arm]["cells"][0]["pair_hold"], reason);
            }
            assert_eq!(report["arms"]["baseline"]["cells"][0]["outcome"], "held");
            assert_eq!(
                report["arms"]["baseline"]["cells"][0]["observed_outcome"],
                "failed"
            );
            assert!(
                report["metrics"]
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|m| m["raw_deltas"].is_null())
            );
            assert_eq!(report["live_results"], "unknown");
            continue;
        }
        if matches!(axis, "model" | "reasoning_effort") {
            let mut repinned = spec.clone();
            repinned["matched_fixture"]["controls"]["routes"]["worker"]["routing"][axis] =
                left.clone();
            assert!(validate(&from_serde(&repinned).unwrap()).is_err());
        }
        if axis == "reasoning_effort" {
            for unpinned in [
                json!("auto"),
                json!("provider-default"),
                json!(""),
                Value::Null,
            ] {
                let mut invalid = spec.clone();
                invalid["matched_fixture"]["controls"]["routes"]["worker"]["routing"]["model"] =
                    unpinned;
                assert!(validate(&from_serde(&invalid).unwrap()).is_err());
            }
        }
        if axis == "model" {
            let bad = receipt("baseline", 0, &left);
            let completion_pair = |row| {
                let report = run(vec![row, good.clone()]);
                assert_eq!(report["planned_pairs"], 3);
                for (arm, status) in [("baseline", "failed"), ("treatment", "verified")] {
                    assert_eq!(report["arms"][arm][status], 1);
                    let cell = &report["arms"][arm]["cells"][0];
                    assert_eq!(cell["outcome"], status);
                    assert_eq!(cell["observed_outcome"], status);
                }
                assert!(
                    report["metrics"]
                        .as_object()
                        .unwrap()
                        .values()
                        .all(|m| m["n"] == 1)
                );
                assert_eq!(
                    report["metrics"]["verified_completion"]["pairs"][0],
                    json!({"seed":0,"baseline":0,"treatment":1,"treatment_minus_baseline":1})
                );
                assert_eq!(
                    report["metrics"]["verified_completion"]["raw_deltas"],
                    json!([1])
                );
            };
            let mut semantic = bad.clone();
            semantic["checked_outcome"]["acceptance"]["status"] = json!("pass");
            semantic["checked_outcome"]["acceptance"]["exit"] = json!(0);
            semantic["checked_outcome"]["terminal"]["diagnostic"] =
                park_diagnostic("semantic-review-failed");
            let packet = blocking_goal_review(&semantic["checked_outcome"]);
            retain_goal_review(&mut semantic, &packet);
            completion_pair(semantic.clone());

            let cycle_run = format!("goal-{}", "9".repeat(32));
            // A reusable drive pass and the final review have distinct run ids.
            let mut reused = semantic.clone();
            reused["checked_outcome"]["acceptance"]["run_id"] = json!(cycle_run);
            reused["checked_outcome"]["acceptance"]["cycle"] = json!(2);
            completion_pair(reused);

            let cycle_park = |reason: &str| {
                let mut row = bad.clone();
                row["checked_outcome"]["terminal"]["diagnostic"] = park_diagnostic(reason);
                let checked = &mut row["checked_outcome"];
                checked["acceptance"]["run_id"] = json!(cycle_run);
                checked["acceptance"]["cycle"] = json!(2);
                row
            };
            for reason in [
                "task-failed",
                "candidate-second-blocking-fail",
                "candidate-reapplied-blocking-fail",
            ] {
                let mut row = bad.clone();
                row["checked_outcome"]
                    .as_object_mut()
                    .unwrap()
                    .remove("acceptance");
                row["checked_outcome"]["terminal"]["diagnostic"] = park_diagnostic(reason);
                completion_pair(row);
            }

            let held = |row: Value| {
                let arm = row["arm"].as_str().unwrap().to_owned();
                let reported = row["outcome"].clone();
                let other = if arm == "baseline" {
                    good.clone()
                } else {
                    bad.clone()
                };
                let report = run(vec![row, other]);
                assert!(
                    report["metrics"]
                        .as_object()
                        .unwrap()
                        .values()
                        .all(|m| m["n"] == 0
                            && m["raw_deltas"].is_null()
                            && m["missing_reasons"][0][&arm] == "unproven_outcome")
                );
                assert_eq!(report["planned_pairs"], 3);
                assert_eq!(report["arms"][&arm]["held"], 1);
                assert_eq!(report["live_results"], "unknown");
                let cell = &report["arms"][arm]["cells"][0];
                assert_eq!(cell["outcome"], "held");
                assert_eq!(cell["observed_outcome"], reported);
                assert_eq!(cell["pair_hold"], "unproven_outcome");
            };
            let check_cycle = |evidence: Value| {
                completion_pair(evidence.clone());
                for (field, value) in [
                    (
                        "run_id",
                        json!(format!("publication-accept-{}", "9".repeat(32))),
                    ),
                    ("cycle", json!(true)),
                    ("run_id", Value::Null),
                    ("cycle", json!(0)),
                    (
                        "timed_out",
                        json!(evidence["checked_outcome"]["acceptance"]["timed_out"] == false),
                    ),
                    ("git_ref", json!("refs/heads/foreign")),
                ] {
                    let mut row = evidence.clone();
                    row["checked_outcome"]["acceptance"][field] = value;
                    held(row);
                }
                for fields in [&["run_id"][..], &["cycle"], &["run_id", "cycle"]] {
                    let mut row = evidence.clone();
                    for field in fields {
                        row["checked_outcome"]["acceptance"]
                            .as_object_mut()
                            .unwrap()
                            .remove(*field);
                    }
                    held(row);
                }
                let mut publication = evidence.clone();
                let acceptance = &mut publication["checked_outcome"]["acceptance"];
                acceptance["run_id"] = json!(format!("publication-accept-{}", "9".repeat(32)));
                acceptance.as_object_mut().unwrap().remove("cycle");
                held(publication);
                let mut row = evidence.clone();
                row["checked_outcome"]["cycle"] = json!(3);
                held(row);
                let mut row = evidence.clone();
                row["checked_outcome"]["run_id"] = json!(format!("goal-{}", "8".repeat(32)));
                held(row);
                let mut row = evidence.clone();
                let pass = &good["checked_outcome"]["acceptance"];
                for field in ["status", "reason", "exit", "timed_out", "output_limited"] {
                    row["checked_outcome"]["acceptance"][field] = pass[field].clone();
                }
                held(row);
            };
            for reason in [
                "task-failed",
                "candidate-second-blocking-fail",
                "candidate-reapplied-blocking-fail",
                "tasks-exhausted",
                "replan-budget-used",
                "stuck",
                "cycles-exhausted",
            ] {
                check_cycle(cycle_park(reason));
            }
            for (reason, timed_out, output_limited) in [
                ("acceptance-timeout", true, false),
                ("acceptance-output-limit", false, true),
            ] {
                let mut row = cycle_park("acceptance-command-error");
                let acceptance = &mut row["checked_outcome"]["acceptance"];
                acceptance["status"] = json!("error");
                acceptance["exit"] = json!(124);
                acceptance["reason"] = json!(reason);
                acceptance["timed_out"] = json!(timed_out);
                acceptance["output_limited"] = json!(output_limited);
                check_cycle(row);
            }
            // The budget limits spent attempts. Cycle ordinals can be higher.
            let mut exhausted = cycle_park("cycles-exhausted");
            exhausted["checked_outcome"]["acceptance"]["cycle"] = json!(8);
            completion_pair(exhausted);
            for reason in [
                "active-task-wait",
                "capacity-full",
                "review-backpressure",
                "blocked-tasks",
                "candidate-budget-exhausted",
                "candidate-review-held",
                "candidate-finding-unverified",
                "independent-seats-unavailable",
                "seat-launch-failed",
                "seat-incomplete",
                "verifier-incomplete",
                "cleanup-unconfirmed",
                "mixed-repair-unbooked",
                "semantic-review-unknown",
            ] {
                held(cycle_park(reason));
            }
            for path in [
                "/terminal/adaptive/review/path",
                "/terminal/adaptive/review/sha256",
                "/review_evidence",
            ] {
                let mut row = semantic.clone();
                *row["checked_outcome"].pointer_mut(path).unwrap() = json!("missing");
                held(row);
            }
            let mut missing = semantic.clone();
            missing["checked_outcome"]
                .as_object_mut()
                .unwrap()
                .remove("review_evidence");
            held(missing);

            let mut stale = semantic["checked_outcome"].clone();
            stale["acceptance"]["base_sha"] = json!("8".repeat(40));
            stale["acceptance"]["plan_sha256"] = json!("9".repeat(64));
            let mut row = semantic.clone();
            retain_goal_review(&mut row, &blocking_goal_review(&stale));
            held(row);

            // The native overall exit is 2 when the reviewer process times out,
            // including when the separate mechanical verifier still succeeds.
            let mut outage = packet.clone();
            outage["verdict"]["overall"] = json!(2);
            let seat = &mut outage["verdict"]["seats"][0];
            seat["verdict"] = json!("timed_out");
            seat["confidence"] = Value::Null;
            seat["timeout_secs"] = json!(30);
            seat["detail"] = json!("timed out after 30s");
            outage["verdict_sha256"] = json!(oms_runtime::value::sha(peer_review_bytes(
                &outage["verdict"]
            )));
            outage["findings"] = json!([]);
            outage["corrective"] = json!(false);
            outage["findings_sha256"] = json!(oms_runtime::value::sha(""));
            let mut row = semantic.clone();
            retain_goal_review(&mut row, &outage);
            held(row);

            // review_once can leave the old reference intact on replay when it
            // records that the current invocation could not capture evidence.
            let mut row = semantic.clone();
            let message = "review verifier receipt is missing or ambiguous";
            row["checked_outcome"]["cause"] = json!({"schema":1,"kind":"autopilot-failure",
                "owner_id":packet["owner_id"],"run_id":"","cycle":null,"phase":"semantic-review",
                "head":packet["head"],"ts":"2026-12-12T12:00:05Z",
                "failure":{"code":"provider_timeout","recovery":"resize_task_or_budget",
                "retryable":false,"fallback_allowed":false,"context_escalation_allowed":false,
                "exit":2,"source_sha256":oms_runtime::value::sha(message),
                "signature_sha256":oms_runtime::value::sha(message),"diagnostic":message}});
            held(row);

            let mut intent = json!({"schema":1,"kind":"autopilot-review-intent"});
            for key in [
                "owner_id",
                "spec_sha256",
                "head",
                "plan_sha256",
                "verify_sha256",
                "directory",
                "purpose",
            ] {
                intent[key] = packet[key].clone();
            }
            let mut row = semantic.clone();
            retain_goal_review(&mut row, &intent);
            held(row);

            for (path, value) in [
                ("/purpose", json!("milestone")),
                (
                    "/owner_id",
                    good["checked_outcome"]["terminal"]["owner_id"].clone(),
                ),
                ("/spec_sha256", json!("d".repeat(64))),
                ("/head", json!("a".repeat(40))),
                ("/tree", Value::Null),
                ("/plan_sha256", json!("b".repeat(64))),
                ("/verify_sha256", controls["scope_digest"].clone()),
                ("/scope/head", json!("b".repeat(40))),
                ("/scope/base", json!("b".repeat(40))),
                ("/scope/ts", json!("2026-12-12T12:00:05Z")),
                ("/verification/ts", json!("2026-12-12T12:01:03Z")),
                ("/scope/incremental", json!(true)),
                ("/scope/tracked_clean", json!(1)),
                ("/scope/diff_included", json!(false)),
                ("/verdict/overall", json!(2)),
                ("/verdict/run", json!("other-run")),
                ("/verdict/head", json!("b".repeat(40))),
                ("/verdict/base", json!("b".repeat(40))),
                ("/verdict/seats", json!([])),
                ("/verdict/seats/0/verdict", json!("pass")),
                ("/verdict/seats/0/verdict", json!("timed_out")),
                ("/verdict/seats/0/provider", json!("claude")),
                ("/verification/operation_id", json!(cycle_run)),
                ("/verification/verified_head", json!("b".repeat(40))),
                ("/verification/exit", json!(1)),
                ("/verification/plan_id", json!("other-plan")),
                (
                    "/verification/dependency_digests/PROJECT.md",
                    json!("0".repeat(64)),
                ),
                ("/verification/covers", json!(["criterion-other"])),
                ("/verification/source", json!("foreign")),
                ("/verification/source_sha256", Value::Null),
                ("/outcome_sha256", Value::Null),
                ("/verdict_sha256", json!("0".repeat(64))),
                ("/scope_sha256", json!("0".repeat(64))),
                ("/corrective", json!(false)),
                ("/findings/0/file", json!("outside.rs")),
                ("/findings/0/source_sha256", Value::Null),
                ("/findings/0/diff_sha256", json!("b".repeat(64))),
            ] {
                let mut changed = packet.clone();
                *changed.pointer_mut(path).unwrap() = value;
                // Rebind the native source and outer packet independently so
                // stale identity checks cannot pass just by checking a hash.
                for key in ["scope", "verdict"] {
                    if path.starts_with(&format!("/{key}/")) {
                        changed[format!("{key}_sha256")] =
                            json!(oms_runtime::value::sha(peer_review_bytes(&changed[key])));
                    }
                }
                let mut row = semantic.clone();
                retain_goal_review(&mut row, &changed);
                held(row);
            }
            for field in [
                "schema",
                "kind",
                "status",
                "exit",
                "reason",
                "timed_out",
                "output_limited",
                "accept_sha256_full",
                "output_sha256_full",
                "plan_sha256",
                "repo_snapshot_sha256",
                "manifest_sha256",
                "base_sha",
                "git_ref",
                "ts",
                "duration_s",
                "reuse_context_sha256",
            ] {
                let mut row = good.clone();
                row["checked_outcome"]["acceptance"]
                    .as_object_mut()
                    .unwrap()
                    .remove(field);
                held(row);
            }
            for (field, value) in [
                ("schema", json!(true)),
                ("exit", json!(false)),
                ("timed_out", json!(0)),
                ("output_limited", json!(true)),
                ("reason", json!("acceptance-timeout")),
                ("git_ref", json!("refs/heads/another")),
                ("accept_sha256", json!("9".repeat(16))),
                ("output_sha256_full", json!("8".repeat(64))),
            ] {
                let mut row = good.clone();
                row["checked_outcome"]["acceptance"][field] = value;
                held(row);
            }
            for absent in ["terminal", "acceptance"] {
                let mut row = good.clone();
                row["checked_outcome"]
                    .as_object_mut()
                    .unwrap()
                    .remove(absent);
                held(row);
            }
            for acceptance in [
                json!({"status":"pass"}),
                json!([
                    good["checked_outcome"]["acceptance"],
                    good["checked_outcome"]["acceptance"]
                ]),
            ] {
                let mut row = good.clone();
                row["checked_outcome"]["acceptance"] = acceptance;
                held(row);
            }
            for (field, claimed, observed) in [
                ("run_id", json!("goal-one"), json!("goal-two")),
                ("cycle", json!(1), json!(2)),
                ("cycle", json!(1), json!(true)),
                ("task_id", json!("task-a"), json!("task-b")),
                (
                    "task_digest",
                    controls["task_digest"].clone(),
                    json!("9".repeat(64)),
                ),
            ] {
                let mut row = good.clone();
                row[field] = claimed;
                row["checked_outcome"]["acceptance"][field] = observed;
                held(row);
            }
            for reason in [
                "parent-stopped",
                "semantic-review-unknown",
                "arbitrary-park",
            ] {
                let mut row = bad.clone();
                row["checked_outcome"]["terminal"]["diagnostic"] = park_diagnostic(reason);
                held(row);
            }
            for reason in [
                "parent-stopped",
                "arbitrary-park",
                "semantic-review-unknown",
                "final-acceptance-failed",
            ] {
                let mut row = bad.clone();
                row["outcome"] = json!("held");
                row["checked_outcome"]["terminal"]["diagnostic"] = park_diagnostic(reason);
                row["checked_outcome"]["acceptance"] = if reason == "final-acceptance-failed" {
                    good["checked_outcome"]["acceptance"].clone()
                } else {
                    Value::Null
                };
                held(row);
            }
            for reason in [
                "task-failed",
                "candidate-second-blocking-fail",
                "candidate-reapplied-blocking-fail",
                "final-acceptance-failed",
            ] {
                let mut row = bad.clone();
                row["checked_outcome"]["terminal"]["diagnostic"] = park_diagnostic(reason);
                row["checked_outcome"]["acceptance"] =
                    good["checked_outcome"]["acceptance"].clone();
                held(row);
            }
            for (reason, key, value) in [
                (
                    "candidate-second-blocking-fail",
                    "candidate_review_version",
                    json!(true),
                ),
                (
                    "candidate-second-blocking-fail",
                    "review_mode",
                    json!("shadow"),
                ),
                (
                    "candidate-reapplied-blocking-fail",
                    "reapply_on_drift",
                    json!(1),
                ),
            ] {
                let mut row = bad.clone();
                row["checked_outcome"]["terminal"]["diagnostic"] = park_diagnostic(reason);
                row["checked_outcome"]["terminal"]["contract"][key] = value;
                row["checked_outcome"]["acceptance"] = Value::Null;
                held(row);
            }
            for (mode, milestones) in [
                ("shadow", false),
                ("shadow", true),
                ("gate", true),
                ("off", false),
            ] {
                let mut row = bad.clone();
                let terminal = &mut row["checked_outcome"]["terminal"];
                terminal["diagnostic"] = park_diagnostic("semantic-review-failed");
                terminal["contract"]["review_mode"] = json!(mode);
                if milestones {
                    terminal["contract"]["milestones"] =
                        json!([{"id":"one","criteria":["C1"]},{"id":"two","criteria":["C2"]}]);
                    terminal["adaptive"]["milestone_index"] = json!(0);
                }
                row["checked_outcome"]["acceptance"] =
                    good["checked_outcome"]["acceptance"].clone();
                held(row);
            }
            let mut wrong_diagnostic = bad.clone();
            wrong_diagnostic["checked_outcome"]["terminal"]["diagnostic"]["reason"] =
                json!("parent-stopped");
            held(wrong_diagnostic);
            let mut no_check = bad.clone();
            no_check["checked_outcome"]["acceptance"] = Value::Null;
            held(no_check);

            let mut duplicate = good.clone();
            duplicate["seed"] = json!(1);
            let report = run(vec![
                receipt("baseline", 0, &left),
                receipt("baseline", 1, &left),
                duplicate,
                good.clone(),
            ]);
            assert_eq!(report["arms"]["treatment"]["held"], 2);
            assert_eq!(report["metrics"]["verified_completion"]["n"], 0);
            for i in 0..2 {
                assert_eq!(
                    report["arms"]["treatment"]["cells"][i]["pair_hold"],
                    "duplicate_owner"
                );
            }

            let mut invalid = bad.clone();
            invalid["measurement_valid"] = json!(false);
            invalid["consultation"] = json!("auto");
            let report = run(vec![invalid]);
            assert_eq!(report["arms"]["baseline"]["cells"][0]["outcome"], "missing");
            assert_eq!(
                report["arms"]["baseline"]["cells"][0]["pair_hold"],
                "invalid_measurement"
            );
            assert!(report["metrics"].as_object().unwrap().values().all(|metric|
                metric["missing_reasons"][0]["baseline"] == "invalid_measurement"));

            for fixed in [
                "effort",
                "route effort",
                "conflicting effort",
                "reviewer model",
            ] {
                let mut invalid = spec.clone();
                let controls = &mut invalid["matched_fixture"]["controls"];
                if fixed == "effort" {
                    controls["effort"] = json!("auto");
                } else if fixed == "reviewer model" {
                    controls["routes"]["reviewer"] = json!({"provider":"codex","routing":{"model":"provider-default","reasoning_effort":"medium"}});
                } else {
                    controls["routes"]["worker"]["routing"]["reasoning_effort"] =
                        json!(if fixed == "conflicting effort" {
                            "low"
                        } else {
                            "unsupported"
                        });
                }
                assert!(validate(&from_serde(&invalid).unwrap()).is_err());
            }
        }
        let mut drift = receipt("treatment", 1, &right);
        drift["checked_outcome"]["terminal"]["routing"]["reviewer"]["timeout"] = json!("1m");
        if axis == "council_rounds" {
            let terminal = &mut drift["checked_outcome"]["terminal"];
            terminal["publication"]["request"]["contract_sha256"] =
                json!(draft_contract_digest(terminal));
        }
        let mut unproven = receipt("treatment", 2, &right);
        unproven.as_object_mut().unwrap().remove("checked_outcome");
        let report = run(vec![
            receipt("baseline", 0, &left),
            good.clone(),
            receipt("baseline", 1, &left),
            drift,
            unproven,
        ]);
        assert_eq!(report["arm_axis"], axis);
        assert_eq!(report["live_results"], "unknown");
        assert_eq!(report["arms"]["baseline"]["failed"], 2);
        assert_eq!(report["arms"]["baseline"]["missing"], 1);
        let completion = &report["metrics"]["verified_completion"];
        assert_eq!(completion["raw_deltas"], json!([1]), "{axis} {completion}");
        assert_eq!(
            completion["missing_reasons"][0]["treatment"],
            "policy_controls_mismatch"
        );
        assert_eq!(
            completion["missing_reasons"][1]["treatment"],
            "unproven_outcome"
        );
        assert_eq!(
            report["metrics"]["all_role_tokens"]["raw_deltas"],
            json!([0])
        );

        for (stage, status) in [
            (Value::Null, json!("pass")),
            (json!("parked"), json!("pass")),
            (json!("done"), Value::Null),
            (json!("done"), json!("fail")),
        ] {
            let mut unsupported = good.clone();
            let checked = &mut unsupported["checked_outcome"];
            checked["terminal"]["stage"] = stage;
            checked["acceptance"]["status"] = status;
            let report = run(vec![receipt("baseline", 0, &left), unsupported]);
            assert_eq!(report["arms"]["treatment"]["verified"], 0);
            assert_eq!(report["arms"]["treatment"]["held"], 1);
            assert_eq!(
                report["arms"]["treatment"]["cells"][0]["pair_hold"],
                "unproven_outcome"
            );
            assert!(
                report["metrics"]
                    .as_object()
                    .unwrap()
                    .values()
                    .all(|m| m["raw_deltas"].is_null())
            );
        }
        if axis == "council_rounds" {
            for path in [
                "/request/acceptance/run_id",
                "/request/acceptance/sha256",
                "/request/head_sha",
                "/request/contract_sha256",
                "/request/base",
                "/request/base_sha",
                "/request/remote",
                "/request/review/sha256",
                "/request/destination/repo_slug",
                "/request/tree_sha",
                "/request/verify_sha256",
                "/request/plan_sha256",
                "/request/owner_id",
                "/pr/number",
            ] {
                let mut row = good.clone();
                *row["checked_outcome"]["terminal"]["publication"]
                    .pointer_mut(path)
                    .unwrap() = json!("different");
                assert_eq!(
                    run(vec![row])["arms"]["treatment"]["cells"][0]["pair_hold"],
                    "unproven_outcome",
                    "{path}"
                );
            }
            for land in [json!(false), json!(true)] {
                let mut row = good.clone();
                let terminal = &mut row["checked_outcome"]["terminal"];
                terminal["contract"]["land"] = land;
                terminal["publication"]["request"]["contract_sha256"] =
                    json!(draft_contract_digest(terminal));
                assert_eq!(
                    run(vec![row])["arms"]["treatment"]["cells"][0]["pair_hold"],
                    "unproven_outcome"
                );
            }
            let mut delivery = good.clone();
            delivery["checked_outcome"]["terminal"]["publication"]["delivery"] = json!({});
            assert_eq!(
                run(vec![delivery])["arms"]["treatment"]["cells"][0]["pair_hold"],
                "unproven_outcome"
            );
            let mut parked = good.clone();
            parked["outcome"] = json!("failed");
            parked["checked_outcome"]["terminal"]["stage"] = json!("parked");
            parked["checked_outcome"]["terminal"]["diagnostic"] = park_diagnostic("task-failed");
            parked["checked_outcome"]["acceptance"] = Value::Null;
            assert_eq!(
                run(vec![parked])["arms"]["treatment"]["cells"][0]["pair_hold"],
                "unproven_outcome"
            );
            let mut off = good.clone();
            off["checked_outcome"]["terminal"]["contract"]["collaboration"] = json!("off");
            off["checked_outcome"]["terminal"]["contract"]
                .as_object_mut()
                .unwrap()
                .remove("council");
            let report = run(vec![receipt("baseline", 0, &left), off]);
            assert!(report["metrics"]["verified_completion"]["raw_deltas"].is_null());
        }
        let mut invalid_pass = good.clone();
        invalid_pass["checked_outcome"]["acceptance"]["exit"] = json!(1);
        assert_eq!(
            run(vec![invalid_pass])["arms"]["treatment"]["cells"][0]["pair_hold"],
            "unproven_outcome"
        );
        let mut consult_claim = good.clone();
        consult_claim["consultation"] = json!("off");
        assert_eq!(
            run(vec![consult_claim])["arms"]["treatment"]["cells"][0]["pair_hold"],
            "unproven_consultation_policy"
        );
        let mut wrong_arm = good.clone();
        wrong_arm[axis] = left.clone();
        assert_eq!(
            run(vec![wrong_arm])["arms"]["treatment"]["cells"][0]["pair_hold"],
            "arm_setting_mismatch"
        );
        let mut contradictory = good.clone();
        contradictory["max_writers"] = json!(2);
        assert_eq!(
            run(vec![contradictory])["arms"]["treatment"]["cells"][0]["pair_hold"],
            "policy_controls_mismatch"
        );
        for (key, value) in [
            ("basis", json!("different")),
            ("coverage_complete", json!(1)),
            ("missing_roles", json!(["peer"])),
            ("roles", json!({"planner":1,"worker":2,"reviewer":3})),
            ("unattributed_calls", json!(1)),
        ] {
            let mut partial = good.clone();
            partial["usage"][key] = value;
            let report = run(vec![receipt("baseline", 0, &left), partial]);
            assert!(
                report["metrics"]["all_role_tokens"]["raw_deltas"].is_null(),
                "{axis} {key}"
            );
            assert_eq!(report["metrics"]["verified_completion"]["n"], 1);
        }

        spec["matched_fixture"]["arms"]["baseline"]["extra"] = json!(1);
        assert!(validate(&from_serde(&spec).unwrap()).is_err());
    }
}

#[test]
fn legacy_evaluate_output_is_pinned() {
    use oms_runtime::value::{canonical, from_serde, parse};
    use serde_json::json;
    let contract = parse(include_bytes!(
        "../../../docs/examples/peer-consult-experiment.json"
    ))
    .unwrap();
    let result = oms_runtime::experiment::evaluate(&contract, &from_serde(&json!({"baseline":{"human_relays":[2,2,2],"verified_completion":[1,1,1]},"treatment":{"human_relays":[1,1,1],"verified_completion":[1,1,1]}})).unwrap()).unwrap();
    let actual = String::from_utf8(canonical(&result).unwrap()).unwrap();
    assert_eq!(
        actual,
        r#"{"baseline_mean":2,"baseline_n":3,"delta":-1,"expected_n":3,"improvement":1,"invariants":{"complete":true,"passed":true,"required":[],"status":{}},"metric":"human_relays","no_regression":{"verified_completion":{"direction":"maximize","max_regression":0.0,"passed":true,"regression":0}},"schema":1,"treatment_mean":1,"treatment_n":3,"verdict":"supported"}"#
    );
}
