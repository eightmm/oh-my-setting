//! The job reactor requires a single-threaded process, so this contract runner
//! deliberately uses no libtest worker threads or global environment mutation.
use oms_panel_core::services::ExecutionRequest;
use oms_panel_core::{
    CommandOutput, Error, NativeCommand, PeerExecutor, Result, Services, Store, Value,
};
use oms_panel_core::{history, jobs, results, review, routing, terminals, workspaces};
use serde_json::json;
use std::cell::RefCell;
use std::ffi::OsString;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

static STOP: AtomicBool = AtomicBool::new(false);
fn output(value: Value) -> CommandOutput {
    CommandOutput {
        stdout: serde_json::to_vec(&value).unwrap(),
        cleanup_complete: true,
        output_complete: true,
        ..Default::default()
    }
}
#[derive(Default)]
struct Fake {
    catalog: RefCell<Option<Value>>,
    council_output: RefCell<Option<CommandOutput>>,
    council_finish: RefCell<Vec<OsString>>,
    attempts: RefCell<Vec<Value>>,
    room: RefCell<Value>,
    panes: RefCell<String>,
    sessions: RefCell<bool>,
    server: RefCell<String>,
    history: RefCell<Vec<Value>>,
    plans: RefCell<Vec<Vec<OsString>>>,
    fail_plan: RefCell<bool>,
    publication: RefCell<Vec<u8>>,
    land_calls: std::cell::Cell<usize>,
}
impl PeerExecutor for Fake {
    fn execute(&self, request: &ExecutionRequest, _: &AtomicBool) -> Result<CommandOutput> {
        let args = request
            .argv
            .iter()
            .map(|v| v.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        if args.first().is_some_and(|v| v == "git") {
            let mut command = Command::new(&request.argv[0]);
            command
                .env("GIT_AUTHOR_NAME", "Fixture")
                .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
                .env("GIT_COMMITTER_NAME", "Fixture")
                .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
                .args(&request.argv[1..])
                .current_dir(&request.cwd)
                .envs(request.environment.clone())
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for name in &request.remove_environment {
                if !request.environment.iter().any(|(key, _)| key == name) {
                    command.env_remove(name);
                }
            }
            let mut child = command.spawn().map_err(Error::new)?;
            if let Some(bytes) = &request.stdin {
                use std::io::Write;
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(bytes)
                    .map_err(Error::new)?;
            } else {
                drop(child.stdin.take());
            }
            let done = child.wait_with_output().map_err(Error::new)?;
            return Ok(CommandOutput {
                code: done.status.code().unwrap_or(1),
                stdout: done.stdout,
                stderr: done.stderr,
                cleanup_complete: true,
                output_complete: true,
                limited: false,
            });
        }
        if args.first().is_some_and(|v| v == "bash") {
            return Ok(output(Value::Null));
        }
        let verb = args.get(1).map(String::as_str).unwrap_or("");
        let text = match verb {
            "display-message" if args.len() == 4 => self.server.borrow().clone(),
            "display-message" => format!("$1\t{}\tsocket", std::process::id()),
            "show-options" => request.cwd.to_string_lossy().into_owned(),
            "list-panes" => self.panes.borrow().clone(),
            "has-session" if !*self.sessions.borrow() => {
                return Ok(CommandOutput {
                    code: 1,
                    stderr: b"can't find session".to_vec(),
                    cleanup_complete: true,
                    output_complete: true,
                    ..Default::default()
                });
            }
            "has-session" => String::new(),
            _ => return Err(Error::new("unexpected execution")),
        };
        Ok(CommandOutput {
            stdout: text.into_bytes(),
            cleanup_complete: true,
            output_complete: true,
            ..Default::default()
        })
    }
}
impl Services for Fake {
    fn accepted_writes(
        &self,
        repo: &Path,
        request: &results::AcceptRequest,
        record: &Value,
        _: &AtomicBool,
    ) -> Result<Option<Value>> {
        let plan: Value =
            serde_json::from_slice(&std::fs::read(repo.join(".oms/plan/tasks.json")).unwrap())
                .unwrap();
        assert_eq!(plan["tasks"][&request.task_id]["panel_accept"], *record);
        let saved: Value = serde_json::from_slice(
            &std::fs::read(repo.join(format!(
                ".oms/panel/acceptances/{}-{}.json",
                request.task_id,
                record["patch_sha256"].as_str().unwrap()
            )))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            saved["stage"], "recorded",
            "settlement must already be retryable"
        );
        let rows = results::index_rows(repo)?;
        assert!(
            rows.iter().any(|row| row["kind"] == "panel-accept"
                && row["patch_sha256"] == record["patch_sha256"])
        );
        Ok(Some(json!({"status":"retired"})))
    }
    fn command(
        &self,
        command: NativeCommand,
        repo: &Path,
        args: &[OsString],
        _: &AtomicBool,
    ) -> Result<CommandOutput> {
        match command {
            NativeCommand::ProviderCatalog => {
                if let Some(catalog) = self.catalog.borrow().as_ref() {
                    return Ok(output(catalog.clone()));
                }
                let policy = routing::Policy::bundled()?;
                let mut rows = Vec::new();
                for provider in ["codex", "claude", "antigravity"] {
                    let models = policy
                        .tiers
                        .values()
                        .flatten()
                        .chain(policy.council.extra.iter())
                        .filter(|v| v.provider == provider)
                        .map(|v| v.model.clone())
                        .collect::<Vec<_>>();
                    rows.push(json!({"provider":provider,"installed":true,"models":models}));
                }
                Ok(output(rows.into()))
            }
            NativeCommand::Events => {
                if args.first().is_some_and(|v| v == "show") {
                    let id = args
                        .iter()
                        .position(|v| v == "--attempt")
                        .map(|i| args[i + 1].to_string_lossy())
                        .unwrap();
                    return Ok(output(
                        self.attempts
                            .borrow()
                            .iter()
                            .find(|row| row["attempt_id"].as_str() == Some(id.as_ref()))
                            .cloned()
                            .unwrap_or(Value::Null),
                    ));
                }
                if args.first().is_some_and(|v| v == "start")
                    && args
                        .windows(2)
                        .any(|v| v[0] == "--tool" && v[1] == "panel-council")
                {
                    if self.council_output.borrow().is_none() {
                        return Err(Error::new("fixture stopped before starting council"));
                    }
                    return Ok(CommandOutput {
                        stdout: b"att-council\n".to_vec(),
                        ..output(Value::Null)
                    });
                }
                if args.first().is_some_and(|v| v == "transition") {
                    if args
                        .windows(2)
                        .any(|v| v[0] == "--attempt" && v[1] == "att-council")
                    {
                        self.council_finish.replace(args.to_vec());
                        return Ok(output(Value::Null));
                    }
                    let value = |name: &str| {
                        args.iter()
                            .position(|v| v == name)
                            .map(|i| args[i + 1].to_string_lossy().into_owned())
                            .unwrap()
                    };
                    let id = value("--attempt");
                    let mut attempts = self.attempts.borrow_mut();
                    let row = attempts.iter_mut().find(|v| v["attempt_id"] == id).unwrap();
                    assert_eq!(row["state"], value("--expected-state"));
                    assert_eq!(
                        row["sequence"].as_u64().unwrap().to_string(),
                        value("--expected-seq")
                    );
                    row["state"] = value("--state").into();
                    row["terminal"] = true.into();
                }
                Ok(output(self.attempts.borrow().clone().into()))
            }
            NativeCommand::PeerAsk => self
                .council_output
                .borrow()
                .clone()
                .ok_or_else(|| Error::new("unexpected council execution")),
            NativeCommand::Room => Ok(output(self.room.borrow().clone())),
            NativeCommand::Land => {
                self.land_calls.set(self.land_calls.get() + 1);
                let at = args.iter().position(|v| v == "--panel-accept").unwrap();
                let fence: Value = serde_json::from_str(args[at + 1].to_str().unwrap()).unwrap();
                results::verify_accept_fence(repo, repo, &fence, self, &STOP)?;
                for key in ["owner", "main_attempt_id", "task_id", "base", "verify"] {
                    let mut stale = fence.clone();
                    stale[key] = "changed".into();
                    assert!(results::verify_accept_fence(repo, repo, &stale, self, &STOP).is_err());
                }
                let mut stale = fence.clone();
                stale["snapshot"]["review_gate"]["exit"] = 1.into();
                assert!(results::verify_accept_fence(repo, repo, &stale, self, &STOP).is_err());
                let artifact_index = Path::new(".oms/artifacts/index.jsonl");
                let raw = std::fs::read(repo.join(artifact_index)).unwrap();
                for (task, base, already_applied) in [
                    (&fence["task_id"], Value::Null, true),
                    (&json!(""), fence["base"].clone(), true),
                    (&json!(""), json!("0".repeat(40)), false),
                ] {
                    let mut with_landing = raw.clone();
                    with_landing.extend(
                        serde_json::to_vec(&json!({
                            "kind": "patch-land",
                            "task_id": task,
                            "patch_sha256": fence["snapshot"]["candidate"]["patch_sha256"],
                            "base": base,
                            "exit": 0
                        }))
                        .unwrap(),
                    );
                    with_landing.push(b'\n');
                    store_file(repo, artifact_index, &with_landing);
                    let result = results::verify_accept_fence(repo, repo, &fence, self, &STOP);
                    store_file(repo, artifact_index, &raw);
                    if already_applied {
                        assert!(result.unwrap_err().message.contains("already applied"));
                    } else {
                        result.unwrap();
                    }
                }

                let plan_path = Path::new(".oms/plan/tasks.json");
                let plan_raw = std::fs::read(repo.join(plan_path)).unwrap();
                let mut plan: Value = serde_json::from_slice(&plan_raw).unwrap();
                let task_id = fence["task_id"].as_str().unwrap();
                for state in ["review", "done"] {
                    plan["tasks"][task_id]["state"] = state.into();
                    store_file(repo, plan_path, &serde_json::to_vec(&plan).unwrap());
                    let mut historical = fence.clone();
                    historical["snapshot"]["task"]["state"] = state.into();
                    let err = results::verify_accept_fence(repo, repo, &historical, self, &STOP);
                    store_file(repo, plan_path, &plan_raw);
                    assert!(
                        err.unwrap_err().message.contains("claimed/running"),
                        "{state}"
                    );
                }
                let position = args.iter().position(|v| v == "--patch").unwrap();
                let status = Command::new("git")
                    .args([
                        OsString::from("apply"),
                        OsString::from("--binary"),
                        args[position + 1].clone(),
                    ])
                    .current_dir(repo)
                    .status()
                    .unwrap();
                assert!(status.success());
                let verify = args.iter().position(|arg| arg == "--verify").unwrap();
                let status = Command::new("sh")
                    .arg("-c")
                    .arg(&args[verify + 1])
                    .current_dir(repo)
                    .status()
                    .unwrap();
                if status.success() {
                    let mut rows = results::index_rows(repo)?;
                    let mut landing = json!({
                        "kind": "patch-land", "exit": 0, "base": fence["base"],
                        "task_id": "", "patch_sha256": fence["snapshot"]["candidate"]["patch_sha256"]
                    });
                    if let Some(manifest) = fence["snapshot"].get("composition") {
                        rows.push(json!({
                            "kind": "patch-admit",
                            "event_id": "integration-admit",
                            "exit": 0,
                            "verify_exit": 0,
                            "verification": "command",
                            "base": fence["base"],
                            "patch_sha256": manifest["patch_sha256"]
                        }));
                        landing["panel_composition"] = json!({
                                "manifest_sha256": fence["snapshot"]["candidate"]["artifact_sha256"],
                                "participant": fence["snapshot"]["task"]["claimed_by_participant"],
                                "tree": manifest["tree"],
                                "verify_sha256": oms_panel_core::digest(args[verify + 1].as_encoded_bytes()),
                                "admission_event_id": "integration-admit"
                        });
                    }
                    rows.push(landing);
                    index(repo, &rows);
                }
                Ok(CommandOutput {
                    code: status.code().unwrap_or(1),
                    ..output(Value::Null)
                })
            }
            NativeCommand::Plan => {
                self.plans.borrow_mut().push(args.to_vec());
                if *self.fail_plan.borrow() {
                    return Err(Error::new("injected plan refusal"));
                }
                let path = args
                    .iter()
                    .position(|v| v == "--file")
                    .map(|i| PathBuf::from(&args[i + 1]))
                    .unwrap_or_else(|| repo.join(".oms/plan/tasks.json"));
                let mut plan: Value =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                let task = &mut plan["tasks"]["task-1"];
                if args[0] == "finish" {
                    task["state"] = "done".into();
                    let commit = args
                        .iter()
                        .position(|v| v == "--landed-commit")
                        .map(|i| args[i + 1].to_string_lossy().into_owned())
                        .unwrap();
                    task["landing"] = json!({"sha":commit,"receipt_sha256":oms_panel_core::digest(&self.publication.borrow())});
                } else {
                    task["state"] = "review".into();
                    task["review_lease_id"] = task["lease_id"].clone();
                    for key in ["artifact", "patch"] {
                        let name = format!("--{key}");
                        task[key] = args[args.iter().position(|v| v == &*name).unwrap() + 1]
                            .to_string_lossy()
                            .as_ref()
                            .into();
                    }
                }
                std::fs::write(path, serde_json::to_vec(&plan).unwrap()).unwrap();
                Ok(output(Value::Null))
            }
            _ => Err(Error::new("unexpected native command")),
        }
    }
    fn swap_main_host(
        &self,
        _: &Path,
        request: &oms_panel_core::release::MainSwapRequest,
        main: &Value,
        _: &AtomicBool,
    ) -> Result<Value> {
        let mut attempts = self.attempts.borrow_mut();
        let old = attempts
            .iter_mut()
            .find(|v| v["attempt_id"] == request.attempt_id)
            .unwrap();
        old["state"] = "abandoned".into();
        old["terminal"] = true.into();
        old["reason_code"] = "main_swapped".into();
        old["refs"]["panel_native_exit"] = "confirmed".into();
        old["refs"]["panel_native_exit_code"] = "0".into();
        let mut replacement = main.clone();
        replacement["attempt_id"] = "main-replacement".into();
        replacement["provider"] = request.provider.clone().into();
        replacement["refs"]["panel_owner"] = request.provider.clone().into();
        replacement["refs"]["panel_harness"] = request.harness.clone().into();
        replacement["refs"]["panel_model"] = request.model.clone().into();
        attempts.push(replacement);
        *self.history.borrow_mut() = vec![
            json!({"thread":"room-1","room_event":{"kind":"join","participant":"main-member","role":"main","provider":main["provider"]}}),
            json!({"thread":"room-1","room_event":{"kind":"main-swap","participant":"main-member","attempt":request.attempt_id,"provider":request.provider}}),
        ];
        Ok(
            json!({"provider":request.harness,"model":request.model,"room":"room-1","participant":"main-member"}),
        )
    }
    fn room_history(&self, _: &Path, _: &str, _: &AtomicBool) -> Result<Vec<Value>> {
        Ok(self.history.borrow().clone())
    }
    fn publication_receipt(
        &self,
        _: &Path,
        _: &Path,
        _: &str,
        _: &str,
        _: &AtomicBool,
    ) -> Result<Vec<u8>> {
        Ok(self.publication.borrow().clone())
    }
    fn host_absent(&self, _: &Path, _: &Value) -> Result<bool> {
        Ok(true)
    }
    fn command_context(
        &self,
        command: NativeCommand,
        request: &ExecutionRequest,
        stop: &AtomicBool,
    ) -> Result<CommandOutput> {
        if command == NativeCommand::PeerAsk {
            // Council seats never inherit the launching Main's issued operation.
            assert!(
                request
                    .environment
                    .iter()
                    .all(|(k, _)| k != "OMS_OPERATION_ID")
            );
            assert!(
                request
                    .remove_environment
                    .iter()
                    .any(|k| k == "OMS_OPERATION_ID")
            );
        }
        self.command(command, &request.cwd, &request.argv, stop)
    }
}
fn private(repo: &Path, kind: &str) -> terminals::PrivateStore {
    terminals::PrivateStore::open(repo, kind, false, true).unwrap()
}
fn write(store: &terminals::PrivateStore, ident: &str, name: &str, bytes: &[u8]) {
    store_file(&store.root, &PathBuf::from(ident).join(name), bytes);
}
fn store_file(root: &Path, path: &Path, bytes: &[u8]) {
    let store = Store::open(root).unwrap();
    store
        .lock_at(Path::new("lock"), Duration::from_secs(3))
        .unwrap()
        .write(path, bytes, false, 32 * 1024 * 1024)
        .unwrap();
}
fn row(store: &terminals::PrivateStore, ident: &str, value: &Value) {
    write(store, ident, "record", &serde_json::to_vec(value).unwrap());
}
fn repo(name: &str) -> PathBuf {
    let root = PathBuf::from(std::env::var_os("OMS_PANEL_CORE_FIXTURE").unwrap()).join(name);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    root
}
fn proof() -> terminals::SessionProof {
    terminals::SessionProof {
        session: "$1".into(),
        server_pid: std::process::id(),
        server_birth: terminals::process(std::process::id()).unwrap().birth,
        socket_digest: oms_panel_core::digest(b"socket"),
    }
}

fn uuid_vectors() {
    let fake = Fake::default();
    let policy = routing::Policy::bundled().unwrap();
    let mut request = review::CouncilRequest {
        owner: "codex".into(),
        task_id: "python.org".into(),
        label: "council".into(),
        prompt: "Discuss the implementation".into(),
        thread: None,
        rounds: Some(1),
        workload: "routine".into(),
        lenses: None,
        until_agreement: false,
        max_rounds: None,
        allow_partial: true,
        dry_run: true,
        room: None,
        main_attempt: None,
        participant: None,
    };
    for (name, expected) in [
        ("python.org", "7af94e2b4dd950f09c9a8a48"),
        ("task-1", "e7a652431d6e5e528e3585db"),
    ] {
        request.task_id = name.into();
        let first = review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap();
        assert_eq!(first["thread"], format!("panel-council-{expected}"));
        assert_eq!(
            first,
            review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap()
        );
    }
    for (length, expected) in [
        (1, "e1407479313656c09908bb02"),
        (39, "615eac0e03db567b8580916c"),
        (40, "c5c985c868755a42b6e32872"),
        (47, "60100e11180f59cb911fbdb3"),
        (48, "aa33c5229edc58a5b5afe2a1"),
        (49, "5f34ff08c93f5aca811f32e7"),
        (55, "216292ab33d555d99441e27c"),
        (56, "699537c5641d5db180100f64"),
        (64, "37a282a89bf958e8af1a344d"),
        (120, "ddd61f4eee2155c28b4fe9df"),
        (160, "da3099f7beac5e3d8bb613cc"),
    ] {
        request.task_id = "a".repeat(length);
        assert_eq!(
            review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap()["thread"],
            format!("panel-council-{expected}")
        );
    }
    request.task_id = "task-1".into();
    request.rounds = Some(0);
    request.lenses = Some(vec!["risk".into(), "scope".into()]);
    let first = review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap();
    let second = review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap();
    assert_ne!(first["thread"], second["thread"]);
    assert_eq!(
        first["thread"].as_str().unwrap().len(),
        "panel-council-".len() + 32
    );
    request.thread = Some("x".repeat(160));
    assert_eq!(
        review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap()["thread"]
            .as_str()
            .unwrap()
            .len(),
        159
    );
    request.thread = Some(String::new());
    assert!(review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).is_err());
}

fn council_catalog_shapes() {
    let fake = Fake::default();
    let policy = routing::Policy::bundled().unwrap();
    let mut request = review::CouncilRequest {
        owner: "codex".into(),
        task_id: "task-1".into(),
        label: "council".into(),
        prompt: "Review private repository changes".into(),
        thread: None,
        rounds: Some(1),
        workload: "routine".into(),
        lenses: None,
        until_agreement: false,
        max_rounds: None,
        allow_partial: false,
        dry_run: true,
        room: None,
        main_attempt: None,
        participant: None,
    };
    let catalog = json!({"providers":[
        {"provider":"pi", "present":true, "catalog_probe":"ok", "routable":[]},
        {"provider":"claude", "present":true, "catalog_probe":"unsupported", "catalog_models":[]},
        {"provider":"codex", "present":true, "catalog_models":["gpt-6.1-sol", "gpt-6.2-sol"], "catalog_probe":"failed", "catalog_age_seconds":86401, "snapshot_age_seconds":172801, "model_effort_scales":{"gpt-6.1-sol":["low"],"gpt-6.2-sol":["medium"]}},
        {"provider":"antigravity", "present":true, "routable":["gemini-4-carbon-high\tGemini 4 Carbon (High)"], "model_effort_scales":{"gemini-4-carbon":["high"]}, "selectors":{"gemini-4-carbon":{"high":"gemini-4-carbon-high"}}}
    ]});
    *fake.catalog.borrow_mut() = Some(catalog.clone());
    let plan = review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap();
    assert_eq!(
        plan["argv"][1],
        "claude:effort=medium:model=sonnet,codex:effort=medium:model=gpt-6.2-sol,antigravity:effort=high:model=gemini-4-carbon-high"
    );
    assert_eq!(plan["families"], 3);
    assert_eq!(plan["primary_calls"], 6);
    assert_eq!(plan["max_calls"], 12);
    assert_eq!(plan["executes"], false);
    // Council is not phase2-enabled: a profile policy is refused, never seated.
    let mut profiled = policy.clone();
    profiled.schema = 3;
    profiled.profile = Some("phase2".into());
    assert_eq!(
        review::council_plan(Path::new("."), &request, &profiled, &fake, &STOP)
            .unwrap_err()
            .message,
        "council does not support a routing profile"
    );
    assert_eq!(plan["skipped"][0]["provider"], "pi");
    assert_eq!(
        plan["skipped"][0]["reason"],
        "council requires private routes"
    );
    assert_eq!(plan["catalog_evidence"][0]["catalog_status"], "unsupported");
    assert_eq!(plan["catalog_evidence"][0]["model_selection"], "configured");
    assert_eq!(plan["catalog_evidence"][1]["reported_probe"], "failed");
    assert_eq!(plan["catalog_evidence"][1]["catalog_age_seconds"], 86401);
    assert_eq!(plan["catalog_evidence"][1]["probe_age_seconds"], 172801);
    assert_eq!(
        plan["catalog_evidence"][1]["effort_support"],
        "reported_supported"
    );
    assert_eq!(
        plan["catalog_evidence"][2]["resolved_model"],
        "gemini-4-carbon-high"
    );
    assert_eq!(
        plan["catalog_evidence"][2]["effort_support"],
        "reported_supported"
    );

    // Council effort_support agrees with routing for a mismatched suffixed selector,
    // even when model_effort_scales is absent.
    let mut mismatched_selector_policy = policy.clone();
    mismatched_selector_policy.council.extra[0].model = "gemini-4-neon-high".into();
    mismatched_selector_policy.council.extra[0].effort = "low".into();
    let mut mismatched_catalog = catalog.clone();
    mismatched_catalog["providers"][3] = json!({
        "provider":"antigravity",
        "present":true,
        "routable":["gemini-4-neon-high\tGemini 4 Neon (High)"],
        "selectors":{"gemini-4-neon":{"high":"gemini-4-neon-high"}}
    });
    *fake.catalog.borrow_mut() = Some(mismatched_catalog);
    assert_eq!(
        review::council_plan(
            Path::new("."),
            &request,
            &mismatched_selector_policy,
            &fake,
            &STOP
        )
        .unwrap_err()
        .message,
        "council: antigravity seat unavailable: resolved model does not report support for council reasoning effort"
    );
    request.allow_partial = true;
    let partial_mismatch = review::council_plan(
        Path::new("."),
        &request,
        &mismatched_selector_policy,
        &fake,
        &STOP,
    )
    .unwrap();
    assert_eq!(
        partial_mismatch["catalog_evidence"][2]["effort_support"],
        "reported_unsupported"
    );
    assert_eq!(partial_mismatch["skipped"][1]["provider"], "antigravity");
    request.allow_partial = false;

    let mut fixed = policy.clone();
    fixed.council.extra[0].model = "gemini-pro-orchestrator".into();
    fixed.council.extra[0].effort.clear();
    let mut mixed = catalog.clone();
    mixed["providers"][3]["routable"] = json!([
        "gemini-4-carbon-high\tGemini 4 Carbon (High)",
        "gemini-pro-orchestrator\tOrchestrator"
    ]);
    *fake.catalog.borrow_mut() = Some(mixed);
    let plan = review::council_plan(Path::new("."), &request, &fixed, &fake, &STOP).unwrap();
    assert_eq!(
        plan["argv"][1],
        "claude:effort=medium:model=sonnet,codex:effort=medium:model=gpt-6.2-sol,antigravity:effort=auto:model=gemini-pro-orchestrator"
    );
    assert_eq!(plan["seat_routes"][0]["effort"], "medium");
    assert_eq!(plan["seat_routes"][2]["effort"], "");
    assert_eq!(plan["catalog_evidence"][2]["effort_support"], "fixed");
    assert!(plan["catalog_evidence"][2]["requested_effort"].is_null());

    let mut expired = catalog.clone();
    expired["providers"][2]["model_effort_scales"]["gpt-6.2-sol"] = json!(["low"]);
    expired["providers"][2]["capability_evidence"] =
        json!({"schema":1,"source":"fixture","observed_at":1,"expires_at":2});
    *fake.catalog.borrow_mut() = Some(expired);
    let plan = review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap();
    assert_eq!(plan["catalog_evidence"][1]["effort_support"], "unknown");

    let mut unsupported = catalog.clone();
    unsupported["providers"][2]["model_effort_scales"]["gpt-6.2-sol"] = json!(["low"]);
    *fake.catalog.borrow_mut() = Some(unsupported);
    request.dry_run = false;
    assert_eq!(
        review::council_execute(Path::new("."), &request, &policy, &fake, &STOP)
            .unwrap_err()
            .message,
        "council: codex seat unavailable: resolved model does not report support for council reasoning effort"
    );
    request.dry_run = true;
    request.allow_partial = true;
    let plan = review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap();
    assert_eq!(
        plan["catalog_evidence"][1]["effort_support"],
        "reported_unsupported"
    );
    assert_eq!(plan["skipped"][1]["provider"], "codex");
    assert_eq!(plan["families"], 2);
    let mut missing_exact = catalog.clone();
    missing_exact["providers"][2]["catalog_models"] = json!(["gpt-6.0-sol"]);
    *fake.catalog.borrow_mut() = Some(missing_exact);
    let plan = review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap();
    assert_eq!(plan["catalog_evidence"][1]["catalog_status"], "available");
    assert_eq!(plan["skipped"][1]["provider"], "codex");
    assert_eq!(
        plan["skipped"][1]["reason"],
        "resolved model absent from routable catalog"
    );
    for (models, status, reason) in [
        (Some(json!([])), "empty", "empty model catalog"),
        (None, "unavailable", "model catalog unavailable"),
    ] {
        let mut changed = catalog.clone();
        let row = changed["providers"][3].as_object_mut().unwrap();
        if let Some(models) = models {
            row.insert("routable".into(), models);
        } else {
            row.remove("routable");
        }
        *fake.catalog.borrow_mut() = Some(changed);
        let plan = review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).unwrap();
        assert_eq!(plan["catalog_evidence"][2]["catalog_status"], status);
        assert_eq!(plan["skipped"][1]["reason"], reason);
    }
    request.allow_partial = false;
    for bad in [
        json!([]),
        json!([42]),
        json!(["gemini-4-carbon-high\tlabel\textra"]),
    ] {
        let mut changed = catalog.clone();
        changed["providers"][3]["routable"] = bad;
        *fake.catalog.borrow_mut() = Some(changed);
        assert!(review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).is_err());
    }
    for (probe, models) in [("ok", json!([])), ("unsupported", json!([42]))] {
        let mut changed = catalog.clone();
        changed["providers"][1]["catalog_probe"] = probe.into();
        changed["providers"][1]["catalog_models"] = models;
        *fake.catalog.borrow_mut() = Some(changed);
        assert!(review::council_plan(Path::new("."), &request, &policy, &fake, &STOP).is_err());
    }
    *fake.catalog.borrow_mut() = Some(catalog);
    request.workload = "deep".into();
    let mut restricted = policy.clone();
    for seat in restricted
        .tiers
        .values_mut()
        .flatten()
        .chain(restricted.council.extra.iter_mut())
    {
        seat.public_only = true;
    }
    assert!(review::council_plan(Path::new("."), &request, &restricted, &fake, &STOP).is_err());

    request.workload = "routine".into();
    request.dry_run = false;
    request.room = Some("room-council".into());
    request.main_attempt = Some("att-main".into());
    request.participant = Some("att-main".into());
    *fake.attempts.borrow_mut() = vec![json!({
        "attempt_id":"att-main", "tool":"panel-main", "provider":"codex", "terminal":false,
        "refs":{"panel_room_id":"room-council"}
    })];
    let room = json!({
        "id":"room-council", "closed":false,
        "participants":[{"participant":"att-main", "provider":"codex", "role":"main", "joined":true}]
    });
    *fake.room.borrow_mut() = room.clone();
    let execute = |request: &review::CouncilRequest| {
        review::council_execute(Path::new("."), request, &policy, &fake, &STOP)
            .unwrap_err()
            .message
    };
    assert_eq!(execute(&request), "fixture stopped before starting council");
    request.participant = Some("att-foreign".into());
    assert_eq!(execute(&request), "council main room binding differs");
    request.participant = Some("att-main".into());
    for (key, value) in [
        ("id", json!("room-foreign")),
        ("successor", json!("room-next")),
        ("closed", json!(true)),
        (
            "participants",
            json!([room["participants"][0], room["participants"][0]]),
        ),
    ] {
        let mut invalid = room.clone();
        invalid[key] = value;
        *fake.room.borrow_mut() = invalid;
        assert_eq!(
            execute(&request),
            "council owner is not joined to an open room"
        );
    }

    *fake.room.borrow_mut() = room;
    let diagnostic = |provider: &str, round: &str, stage: &str| {
        format!("error: council seat {provider} round {round}: {stage} failed; reconcile before retrying\n").into_bytes()
    };
    let run = |result: CommandOutput| {
        fake.council_finish.borrow_mut().clear();
        fake.council_output.replace(Some(result));
        review::council_execute(Path::new("."), &request, &policy, &fake, &STOP)
    };
    let response = |stderr| CommandOutput {
        code: 2,
        stderr,
        cleanup_complete: true,
        output_complete: true,
        ..Default::default()
    };
    let finish = |state| {
        let args = fake.council_finish.borrow();
        assert!(args.windows(2).any(|v| v[0] == "--state" && v[1] == state));
        assert!(
            args.windows(2)
                .any(|v| v[0] == "--reason-code" && v[1] == "council_incomplete")
        );
    };
    for stage in ["artifact write", "artifact index write", "thread append"] {
        let mut stderr = diagnostic("claude", "1", stage);
        stderr.extend_from_slice(b"hint: run `oms peer-ask --help` for usage\n");
        let error = run(response(stderr)).unwrap_err();
        finish("failed");
        assert_eq!(error.code, 2);
        assert!(error.publication_uncertain);
        assert_eq!(
            error.message,
            format!("council seat claude round 1: {stage} failed")
        );
    }
    let exact = diagnostic("claude", "0", "thread append");
    let extra = [exact.as_slice(), b"unexpected text\n"].concat();
    for invalid in [
        response(extra),
        response(diagnostic("pi", "0", "thread append")),
        response(diagnostic("claude", "2", "thread append")),
        response(diagnostic("claude", "00", "thread append")),
        response(diagnostic("claude", "0", "foreign stage")),
        CommandOutput {
            stdout: b"incomplete\n".to_vec(),
            ..response(exact.clone())
        },
        CommandOutput {
            output_complete: false,
            ..response(exact.clone())
        },
        CommandOutput {
            limited: true,
            ..response(exact.clone())
        },
    ] {
        let error = run(invalid).unwrap_err();
        finish("failed");
        assert!(!error.publication_uncertain);
        assert_eq!(
            error.message,
            "native command failed or completion evidence is incomplete"
        );
    }
    let error = run(CommandOutput {
        code: 130,
        ..response(exact.clone())
    })
    .unwrap_err();
    finish("cancelled");
    assert!(error.publication_uncertain);
    assert_eq!(error.code, 2);
    let error = run(CommandOutput {
        cleanup_complete: false,
        ..response(exact)
    })
    .unwrap_err();
    assert!(fake.council_finish.borrow().is_empty());
    assert!(error.publication_uncertain);
    assert_eq!(
        error.message,
        "council cleanup unconfirmed; preserve live lifecycle and reconcile"
    );
}

fn forget_hosts() {
    let repo = repo("forget-hosts");
    let fake = Fake::default();
    *fake.server.borrow_mut() = format!("{}\tsocket", std::process::id());
    for (kind, record_kind) in [("terminals", "shell"), ("workspaces", "workspace")] {
        let store = private(&repo, kind);
        let mut item = store
            .allocate(
                "term",
                record_kind,
                &json!({"pane":"%8","session":"$8","session_proof":proof(),"origin_proof":proof()}),
            )
            .unwrap();
        let ident = item["id"].as_str().unwrap().to_owned();
        *fake.panes.borrow_mut() = "%8".into();
        *fake.sessions.borrow_mut() = true;
        let forget = || {
            if kind == "terminals" {
                terminals::forget_terminal(&repo, &ident, &fake, &STOP)
            } else {
                workspaces::forget_workspace(&repo, &ident, &fake, &STOP)
            }
        };
        assert!(forget().is_err());
        assert!(store.record(&ident).is_ok());
        *fake.panes.borrow_mut() = "%9".into();
        *fake.sessions.borrow_mut() = false;
        write(&store, &ident, "unexpected", b"keep");
        assert!(forget().is_err());
        assert!(store.root.join(&ident).join("record").exists());
        std::fs::remove_file(store.root.join(&ident).join("unexpected")).unwrap();
        let field = if kind == "terminals" {
            "pane"
        } else {
            "session"
        };
        let original = item[field].clone();
        item[field] = "malformed".into();
        row(&store, &ident, &item);
        assert!(forget().is_err());
        item[field] = original;
        row(&store, &ident, &item);
        assert_eq!(forget().unwrap()["forgotten"], true);
        assert!(!store.root.join(&ident).exists());
        assert!(forget().is_err());
    }
}
fn forget_generations() {
    let repo = repo("forget-jobs");
    let store = private(&repo, "jobs");
    let mut item = store
        .allocate("job", "job", &json!({"generation":1,"state":"running"}))
        .unwrap();
    let ident = item["id"].as_str().unwrap().to_owned();
    write(&store, &ident, "recipe", b"{}");
    write(&store, &ident, "output", b"retained");
    assert!(jobs::forget_job(&repo, &ident, 0).is_err());
    assert!(jobs::forget_job(&repo, &ident, 1).is_err());
    item["state"] = "exited".into();
    item["completion"] = "reaped-all-children".into();
    row(&store, &ident, &item);
    assert!(jobs::forget_job(&repo, &ident, 2).is_err());
    write(&store, &ident, "unexpected", b"keep");
    assert!(jobs::forget_job(&repo, &ident, 1).is_err());
    std::fs::remove_file(store.root.join(&ident).join("unexpected")).unwrap();
    assert!(history::forget_record(&repo, "jobs", &ident, |_| Ok(true), &["record"]).is_err());
    assert!(jobs::forget_job(&repo, "../invalid", 1).is_err());
    history::archive(&repo, "jobs", &ident, |_| Ok(true)).unwrap();
    assert_eq!(
        jobs::forget_job(&repo, &ident, 1).unwrap()["forgotten"],
        true
    );
}
fn restart_generations() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let repo = repo("restart");
    let supervisor = std::env::current_exe().unwrap();
    let service = Fake::default();
    let stop = AtomicBool::new(false);
    let launch = |argv| {
        jobs::spawn_job(
            &repo,
            "$1",
            argv,
            "fixture",
            None,
            &service,
            &stop,
            &supervisor,
        )
        .unwrap()
    };
    let started = launch(vec!["/bin/sh".into(), "-c".into(), "printf fresh".into()]);
    let ident = started["id"].as_str().unwrap();
    let store = private(&repo, "jobs");
    let wait = |ident: &str| {
        let jobs = Store::open(&store.root).unwrap();
        let lock = Path::new(ident).join("lock");
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            // The supervisor atomically replaces the record under this lock.
            let record = {
                let _guard = jobs.lock_at(&lock, Duration::from_secs(3)).unwrap();
                store.record(ident).unwrap()
            };
            if record["state"] == "exited" {
                assert_eq!(record["completion"], "reaped-all-children");
                return record;
            }
            assert!(Instant::now() < until, "job completion deadline");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let old = wait(ident);
    assert_eq!(old["exit"], 0);
    let restart = |generation, exe: &Path| {
        jobs::spawn_restart_job(&repo, "$1", ident, generation, &service, &stop, exe)
    };
    assert!(restart(0, &supervisor).is_err());
    assert!(restart(2, &supervisor).is_err());
    let mut stale = old.clone();
    stale["state"] = "running".into();
    row(&store, ident, &stale);
    assert!(restart(1, &supervisor).is_err());
    stale = old.clone();
    stale["generation"] = u64::MAX.into();
    row(&store, ident, &stale);
    assert!(restart(u64::MAX, &supervisor).is_err());
    row(&store, ident, &old);
    let recipe = store.root.join(ident).join("recipe");
    let original = std::fs::read(&recipe).unwrap();
    for (key, value) in [
        ("argv", json!(["/bin/sh", 1])),
        ("repo", json!("other")),
        ("uid", json!(null)),
        ("cwd", json!(".")),
    ] {
        let mut changed: Value = serde_json::from_slice(&original).unwrap();
        changed[key] = value;
        let changed = serde_json::to_vec(&changed).unwrap();
        write(&store, ident, "recipe", &changed);
        assert!(
            restart(1, &supervisor)
                .unwrap_err()
                .message
                .contains("digest")
        );
        let mut adjusted = old.clone();
        adjusted["recipe_sha256"] = oms_panel_core::digest(&changed).into();
        row(&store, ident, &adjusted);
        assert!(restart(1, &supervisor).is_err());
        assert_eq!(store.record(ident).unwrap(), adjusted);
        row(&store, ident, &old);
    }
    write(&store, ident, "recipe", &original);
    for bytes in [
        Vec::new(),
        vec![b'x'; jobs::LOG_LIMIT],
        vec![b'x'; jobs::LOG_LIMIT + 1],
    ] {
        write(&store, ident, "output", &bytes);
        let missing = repo.join("missing-supervisor");
        let executable = if bytes.len() > jobs::LOG_LIMIT {
            &supervisor
        } else {
            &missing
        };
        assert!(restart(1, executable).is_err());
        assert_eq!(
            std::fs::read(store.root.join(ident).join("output")).unwrap(),
            bytes
        );
        assert_eq!(store.record(ident).unwrap(), old);
    }
    write(&store, ident, "output", b"old log");
    assert_eq!(restart(1, &supervisor).unwrap()["generation"], 2);
    let rerun = wait(ident);
    assert_eq!(rerun["exit"], 0);
    assert_eq!(rerun["recipe_sha256"], old["recipe_sha256"]);
    assert_eq!(
        std::fs::read(store.root.join(ident).join("output")).unwrap(),
        b"fresh"
    );
    assert!(restart(1, &supervisor).is_err());
    jobs::forget_job(&repo, ident, 2).unwrap();

    let sleeper = launch(vec!["/bin/sleep".into(), "15".into()]);
    let id = sleeper["id"].as_str().unwrap();
    assert!(jobs::request_job_control(&repo, id, 2, "stop").is_err());
    let pending = jobs::request_job_control(&repo, id, 1, "stop").unwrap();
    assert_eq!(pending["state"], "running");
    assert_eq!(pending["capabilities"]["stop"], false);
    assert!(jobs::request_job_control(&repo, id, 1, "stop").is_err());
    let stopped = wait(id);
    assert_ne!(stopped["exit"], 0);
    jobs::forget_job(&repo, id, 1).unwrap();
}

fn main_attempt() -> Value {
    json!({"attempt_id":"main-1","tool":"panel-main","provider":"codex","state":"working","terminal":false,
        "created_at":"2026-01-01T00:00:00Z","refs":{"panel_role":"main","panel_owner":"codex",
        "panel_room_participant":"main-member","panel_room_id":"room-1"}})
}
fn worker(id: &str, state: &str, second: u64) -> Value {
    json!({"attempt_id":id,"tool":"peer-delegate","provider":"codex","state":state,"terminal":state != "review",
        "sequence":1,"task_id":"task-1","parent_attempt_id":"main-1","created_at":format!("2026-01-01T00:00:{second:02}Z"),
        "refs":{"panel_role":"worker","panel_access":"write","panel_purpose":"implement",
            "panel_room_id":"room-1","panel_room_participant":id,"panel_lease_id":format!("lease_{}","1".repeat(32))}})
}
fn prepare(fake: &Fake, workers: &[Value]) {
    *fake.attempts.borrow_mut() = std::iter::once(main_attempt())
        .chain(workers.iter().cloned())
        .collect();
    *fake.room.borrow_mut() = json!({"closed":false,"participants":std::iter::once(json!({"participant":"main-member","role":"main","joined":true}))
        .chain(workers.iter().map(|v| json!({"participant":v["attempt_id"],"role":"worker","owns":["product"]}))).collect::<Vec<_>>()});
}
fn index(repo: &Path, rows: &[Value]) {
    let mut raw = Vec::new();
    for row in rows {
        raw.extend(serde_json::to_vec(row).unwrap());
        raw.push(b'\n');
    }
    store_file(repo, Path::new(".oms/artifacts/index.jsonl"), &raw);
}
fn patch(repo: &Path, id: &str, content: &[u8], exit: i32) -> Value {
    let path = format!(".oms/artifacts/delegate/{id}.patch");
    store_file(repo, Path::new(&path), content);
    let artifact = format!(".oms/artifacts/delegate/{id}.md");
    let report = b"## Output\nA bounded result\n## Exit\n0\n";
    store_file(repo, Path::new(&artifact), report);
    json!({"schema":1,"provider":"codex","operation_id":format!("operation-{id}"),"artifact_id":format!("artifact-{id}"),"ts":"2026-01-01T00:00:00Z","kind":"delegate","event_id":format!("event-{id}"),"attempt_id":id,"task_id":"task-1","exit":exit,
        "verify_exit":if exit == 0 { 0 } else { 1 },"patch":path,"patch_sha256":oms_panel_core::digest(content),
        "artifact":artifact,"artifact_sha256":oms_panel_core::digest(report),"plan_id":format!("plan_{}","2".repeat(32))})
}
fn finalize_request(repo: &Path) -> results::FinalizeRequest {
    store_file(repo, Path::new("summary.md"), b"Reviewed fixture result");
    results::FinalizeRequest {
        owner: "codex".into(),
        task_id: "task-1".into(),
        main_attempt_id: "main-1".into(),
        summary_file: "summary.md".into(),
        outcome: "completed".into(),
        verify: None,
        evidence: vec![],
        verify_timeout: Duration::from_secs(1),
        execution_repo: repo.into(),
        notify: false,
        landed_commit: None,
    }
}
fn plan(repo: &Path) {
    store_file(repo,Path::new(".oms/plan/tasks.json"),&serde_json::to_vec(&json!({"plan_id":format!("plan_{}","2".repeat(32)),"tasks":{"task-1":{
        "id":"task-1","state":"running","provider":"codex","claimed_by_participant":"main-member",
        "lease_id":format!("lease_{}","1".repeat(32)),"verify":"true","allowed_paths":["product"],"forbidden_paths":[]}}})).unwrap());
}
fn retry_projection() {
    let repo = repo("retry-projection");
    let fake = Fake::default();
    let old = worker("old", "failed", 1);
    let new = worker("new", "done", 2);
    prepare(&fake, &[old, new]);
    let first = patch(&repo, "old", b"", 1);
    let second = patch(&repo, "new", b"diff --git a/product b/product\n--- a/product\n+++ b/product\n@@ -1 +1 @@\n-old\n+repaired\n", 0);
    index(&repo, &[first.clone(), second.clone()]);
    let request = results::ResultsRequest {
        task_id: Some("task-1".into()),
        ..Default::default()
    };
    let projected = results::results_page(&repo, &request, &fake, &STOP).unwrap();
    assert_eq!(
        projected["rows"][0]["stages"]["implement"]["state"],
        "passed"
    );
    assert_eq!(projected["rows"][0]["stages"]["verify"]["state"], "passed");
    assert_eq!(
        projected["rows"][0]["calls"][1]["answer"],
        "A bounded result"
    );
    fake.room.borrow_mut()["participants"][2]["owns"] = json!(["other"]);
    assert_eq!(
        results::results_page(&repo, &request, &fake, &STOP).unwrap()["rows"][0]["stages"]["implement"]
            ["state"],
        "failed"
    );
    fake.attempts.borrow_mut()[2]["refs"]["panel_continues"] = "old".into();
    assert_eq!(
        results::results_page(&repo, &request, &fake, &STOP).unwrap()["rows"][0]["stages"]["implement"]
            ["state"],
        "passed"
    );
    let mut page = request.clone();
    page.limit = 0;
    assert!(results::results_page(&repo, &page, &fake, &STOP).is_err());
    page.limit = 1;
    page.task_id = Some("absent".into());
    assert_eq!(
        results::results_page(&repo, &page, &fake, &STOP).unwrap()["truncated"],
        true
    );
    page.task_id = Some("../invalid".into());
    assert!(results::results_page(&repo, &page, &fake, &STOP).is_err());
    let review = |run: &str, overall: i32| {
        json!({"kind":"review-outcome","task_id":"task-1","exit":if overall==0 {0}else{1},
        "review":{"run":run,"overall":overall,"gate_verify_exit":0}})
    };
    index(
        &repo,
        &[
            first.clone(),
            second.clone(),
            review("20260101T000000Z-10", 0),
            review("20260101T000000Z-9", 1),
        ],
    );
    assert_eq!(
        results::results_page(&repo, &request, &fake, &STOP).unwrap()["rows"][0]["stages"]["review"]
            ["state"],
        "passed"
    );
    let bound = |candidate: &Value, run: &str, overall| {
        let mut row = review(run, overall);
        row["operation_id"] = run.into();
        row["review"]["candidate"] =
            json!({"event_id":candidate["event_id"],"patch_sha256":candidate["patch_sha256"]});
        row
    };
    let project = |rows: &[Value]| {
        index(&repo, rows);
        results::results_page(&repo, &request, &fake, &STOP).unwrap()["rows"][0].clone()
    };
    prepare(&fake, &[worker("old", "done", 1), worker("new", "done", 2)]);
    let original = patch(&repo, "old", b"", 0);
    let run = "20260101T000000Z-11";
    let fresh = bound(&second, run, 0);
    let row = project(&[original.clone(), review("legacy", 0), second.clone()]);
    assert_eq!(row["next_action"], "review current candidate");
    for overall in [2, 1, 0] {
        let stale = bound(&original, "20260101T000000Z-13", overall);
        for rows in [
            vec![original.clone(), stale.clone(), second.clone()],
            vec![original.clone(), second.clone(), stale.clone()],
        ] {
            let row = project(&rows);
            assert_eq!(row["stages"]["implement"]["attempt_id"], "new");
            assert_eq!(row["stages"]["verify"]["attempt_id"], "new");
            assert_eq!(row["stages"]["review"]["state"], "not_run");
            assert_eq!(row["next_action"], "review current candidate");
            assert_eq!(row["calls"][0]["event_id"], original["event_id"]);
        }
        let rows = [original.clone(), second.clone(), fresh.clone(), stale];
        assert_eq!(project(&rows)["stages"]["review"]["state"], "passed");
    }
    for (overall, state) in [(1, "failed"), (2, "inconclusive")] {
        let row = project(&[second.clone(), bound(&second, run, overall)]);
        assert_eq!(row["stages"]["review"]["state"], state);
        assert_eq!(row["next_action"], "retry review");
    }
    let seat = json!({"kind":"review","task_id":"task-1","attempt_id":"independent-seat",
        "operation_id":"20260101T000000Z-12","exit":0});
    let row = project(&[second.clone(), fresh.clone(), seat.clone()]);
    assert_eq!(row["stages"]["review"]["state"], "inconclusive");
    assert_eq!(row["next_action"], "await review outcome");
    assert_eq!(row["calls"][1]["attempt_id"], "independent-seat");
    let mut late = seat;
    late["run"] = "old-review-operation".into();
    late["operation_id"] = late["run"].clone();
    let row = project(&[second.clone(), late.clone(), fresh.clone()]);
    assert_eq!(row["next_action"], "await review outcome");
    let old_review = bound(&original, "old-review-operation", 2);
    let row = project(&[
        original.clone(),
        second.clone(),
        fresh.clone(),
        late,
        old_review,
    ]);
    assert_eq!(row["stages"]["review"]["state"], "passed");
    assert_eq!(row["calls"][2]["attempt_id"], "independent-seat");
    let mut collision = original.clone();
    collision["event_id"] = second["event_id"].clone();
    let row = project(&[collision, second.clone(), fresh.clone()]);
    assert_eq!(row["next_action"], "inspect review evidence");
    let mut missing_proof = fresh.clone();
    missing_proof["review"]["proof"] = json!({"path":"absent","sha256":"a".repeat(64)});
    assert_eq!(
        project(&[second.clone(), missing_proof])["next_action"],
        "inspect review evidence"
    );
    for reference in [
        Value::Null,
        json!({"patch_sha256":second["patch_sha256"]}),
        json!({"event_id":second["event_id"],"patch_sha256":"invalid"}),
        json!({"event_id":second["event_id"],"patch_sha256":"f".repeat(64)}),
    ] {
        let mut invalid = fresh.clone();
        invalid["review"]["candidate"] = reference;
        let row = project(&[second.clone(), invalid]);
        assert_ne!(row["stages"]["review"]["state"], "passed");
        assert_ne!(row["next_action"], "record main decision");
    }
    // The Plan retains the canonical delegate index, even when another event
    // for the task and lease advertises the same patch bytes.
    plan(&repo);
    let plan_path = repo.join(".oms/plan/tasks.json");
    let mut stored: Value = serde_json::from_slice(&std::fs::read(&plan_path).unwrap()).unwrap();
    let mut repaired = second.clone();
    repaired["state"] = "review".into();
    repaired["verification"] = "passed".into();
    repaired["base_sha"] = "a".repeat(40).into();
    repaired["no_change"] = false.into();
    repaired["plan_binding"] = json!({"schema":1,"task_id":"task-1","plan_id":stored["plan_id"],
        "task_sha256":"c".repeat(64),"base_sha":repaired["base_sha"],
        "lease_id":stored["tasks"]["task-1"]["lease_id"],"lease_epoch":2});
    let document = |directory: &str, body: &Value| {
        let raw = python_bytes(body);
        let digest = oms_panel_core::digest(&raw);
        let path = format!("{directory}/{digest}.json");
        store_file(&repo, Path::new(&path), &raw);
        json!({"path":path,"sha256":digest})
    };
    let retained = document(oms_command_plan::decision::CATALOG, &repaired);
    let task = &mut stored["tasks"]["task-1"];
    task["state"] = "review".into();
    task["lease_epoch"] = 2.into();
    task["review_lease_id"] = task["lease_id"].clone();
    task["delegate_result"] = json!({"schema":1,"kind":"native-delegate-review",
        "plan_id":repaired["plan_binding"]["plan_id"],"lease_id":task["lease_id"],
        "index":retained,"patch":{"sha256":repaired["patch_sha256"]}});
    store_file(
        &repo,
        Path::new(".oms/plan/tasks.json"),
        &serde_json::to_vec(&stored).unwrap(),
    );
    assert_eq!(
        project(&[repaired.clone(), fresh.clone()])["stages"]["review"]["state"],
        "passed"
    );
    // Direct Plan delegates do not have a panel worker's Room scope.
    let mut failed = first.clone();
    failed["exit"] = 101.into();
    failed["verify_exit"] = 101.into();
    failed["state"] = "failed".into();
    failed["verification"] = "failed".into();
    failed["base_sha"] = repaired["base_sha"].clone();
    failed["plan_binding"] = repaired["plan_binding"].clone();
    failed["plan_binding"]["lease_epoch"] = 1.into();
    failed["plan_binding"]["lease_id"] = format!("lease_{}", "3".repeat(32)).into();
    let direct = |row: &Value, state: &str, second| {
        let mut attempt = worker(row["attempt_id"].as_str().unwrap(), state, second);
        attempt["terminal"] = (state == "failed").into();
        attempt["refs"] = json!({"panel_role":"delegate","panel_alias":"codex-delegate",
            "panel_room_id":"room-1","artifact":row["artifact"],"patch":row["patch"]});
        if matches!(state, "failed" | "review") {
            attempt["refs"]["result_event_id"] = row["event_id"].clone();
            attempt["refs"]["patch_sha256"] = row["patch_sha256"].clone();
            attempt["refs"]["artifact_sha256"] = row["artifact_sha256"].clone();
        }
        attempt
    };
    let prior_attempt = direct(&failed, "failed", 1);
    let current_attempt = direct(&repaired, "review", 2);
    prepare(&fake, &[prior_attempt.clone(), current_attempt.clone()]);
    for (outcome, state, next) in [
        (Some(fresh.clone()), "passed", "record main decision"),
        (None, "not_run", "review current candidate"),
    ] {
        let mut rows = vec![failed.clone(), repaired.clone()];
        rows.extend(outcome);
        let row = project(&rows);
        for stage in ["implement", "verify"] {
            assert_eq!(
                row["stages"][stage],
                json!({"state":"passed","attempt_id":"new","exit":0})
            );
        }
        assert_eq!(row["stages"]["review"]["state"], state);
        assert_eq!(row["representative_state"], "pending");
        assert_eq!(row["next_action"], next);
        assert_eq!(row["calls"][0]["exit"], 101);
        assert_eq!(row["calls"][0]["verify_exit"], 101);
        assert_eq!(row["calls"][0]["event_id"], failed["event_id"]);
    }
    let rows = [repaired.clone(), fresh.clone(), failed.clone()];
    prepare(&fake, &[current_attempt.clone(), prior_attempt.clone()]);
    assert_eq!(project(&rows)["next_action"], "record main decision");
    let mut legacy = prior_attempt.clone();
    legacy["refs"] = json!({"result_event_id":failed["event_id"]});
    prepare(&fake, &[legacy.clone(), worker("new", "done", 2)]);
    assert_eq!(project(&rows)["next_action"], "record main decision");
    prepare(&fake, &[prior_attempt.clone(), current_attempt.clone()]);
    for (pointer, invalid) in [
        (
            "/plan_binding/plan_id",
            json!(format!("plan_{}", "4".repeat(32))),
        ),
        ("/plan_binding/task_id", json!("other-task")),
        (
            "/plan_binding/lease_id",
            repaired["plan_binding"]["lease_id"].clone(),
        ),
        ("/plan_binding/lease_epoch", json!(2)),
        ("/plan_binding/lease_epoch", Value::Null),
        ("/operation_id", repaired["operation_id"].clone()),
        ("/attempt_id", Value::Null),
        ("/event_id", repaired["event_id"].clone()),
    ] {
        let mut old = failed.clone();
        *old.pointer_mut(pointer).unwrap() = invalid;
        let row = project(&[old, repaired.clone(), fresh.clone()]);
        assert_eq!(row["stages"]["implement"]["state"], "failed", "{pointer}");
        assert_eq!(row["stages"]["implement"]["exit"], 101);
        assert_eq!(row["next_action"], "retry implement");
    }
    let mut unknown = failed.clone();
    unknown["provider_terminal"] = false.into();
    unknown["verifier_custody"] = "unknown".into();
    for rows in [
        vec![unknown, repaired.clone(), fresh.clone()],
        vec![
            failed.clone(),
            failed.clone(),
            repaired.clone(),
            fresh.clone(),
        ],
    ] {
        assert_eq!(project(&rows)["next_action"], "retry implement");
    }
    prepare(
        &fake,
        &[worker("old", "failed", 1), worker("new", "done", 2)],
    );
    fake.room.borrow_mut()["participants"][2]["owns"] = json!(["unrelated"]);
    assert_eq!(project(&rows)["next_action"], "retry implement");

    let mut active = worker("new", "working", 2);
    active["terminal"] = false.into();
    prepare(&fake, &[legacy, active]);
    assert_eq!(project(&rows)["next_action"], "await delegate result");
    prepare(
        &fake,
        &[prior_attempt.clone(), direct(&repaired, "working", 2)],
    );
    assert_eq!(project(&rows)["next_action"], "await delegate result");
    prepare(&fake, &[prior_attempt, current_attempt.clone()]);

    let mut broken = repaired.clone();
    broken["exit"] = 1.into();
    broken["verify_exit"] = 101.into();
    let row = project(&[failed.clone(), broken, fresh.clone()]);
    assert_eq!(row["stages"]["verify"]["attempt_id"], "new");
    assert_eq!(row["stages"]["verify"]["exit"], 101);
    assert_eq!(row["next_action"], "retry implement");

    let mut outcome = fresh.clone();
    outcome["event_id"] = "review-new".into();
    let tree = "b".repeat(40);
    outcome["review"]["candidate"] = json!({"event_id":repaired["event_id"],
        "patch":repaired["patch"],"patch_sha256":repaired["patch_sha256"],"base":repaired["base_sha"],"result_tree":tree});
    let proof = json!({"schema":1,"kind":"candidate-review-proof","run":run,"outcome_event_id":outcome["event_id"],
        "binding":{"event_id":repaired["event_id"],"task_id":"task-1","attempt_id":"new","operation_id":repaired["operation_id"],
            "plan_id":stored["plan_id"],"lease_id":repaired["plan_binding"]["lease_id"],"lease_epoch":2,
            "review_lease_id":repaired["plan_binding"]["lease_id"],"base_sha":repaired["base_sha"],"result_tree":tree,
            "index_sha256":retained["sha256"],"patch":{"path":repaired["patch"],"sha256":repaired["patch_sha256"]}},
        "verifier":{"exit":0,"complete":true,"cleanup_complete":true},"minimum_seats":1,
        "required_seats":[{"provider":"agy","model":"gemini-3-pro","family":"google",
            "execution":{"exit":0,"verdict":"pass","complete":true,"cleanup_complete":true}}],
        "disposition":{"kind":"pass","reason":"verified-independent-pass"}});
    let proof_dir = oms_command_plan::candidate_review::PROOF_DIRECTORY;
    outcome["review"]["proof"] = document(proof_dir, &proof);
    assert_eq!(
        project(&[failed.clone(), repaired.clone(), outcome.clone()])["next_action"],
        "record main decision"
    );
    for (pointer, invalid) in [
        ("/binding/lease_epoch", json!(1)),
        ("/required_seats", json!([])),
    ] {
        let mut malformed = proof.clone();
        *malformed.pointer_mut(pointer).unwrap() = invalid;
        outcome["review"]["proof"] = document(proof_dir, &malformed);
        assert_eq!(
            project(&[failed.clone(), repaired.clone(), outcome.clone()])["next_action"],
            "inspect review evidence"
        );
    }
    let mut predecessor = patch(&repo, "seed", b"diff --git a/product b/product\n--- a/product\n+++ b/product\n@@ -1 +1 @@\n-old\n+original\n", 0);
    for key in [
        "state",
        "verification",
        "no_change",
        "base_sha",
        "plan_binding",
    ] {
        predecessor[key] = repaired[key].clone();
    }
    let old_review = direct(&predecessor, "review", 1);
    let save_plan = |value: &Value| {
        store_file(
            &repo,
            Path::new(".oms/plan/tasks.json"),
            &serde_json::to_vec(value).unwrap(),
        );
    };
    let mut running = stored.clone();
    let task = &mut running["tasks"]["task-1"];
    task["state"] = "running".into();
    task["delegate_result"]["index"] = document(oms_command_plan::decision::CATALOG, &predecessor);
    task["delegate_result"]["patch"]["sha256"] = predecessor["patch_sha256"].clone();
    save_plan(&running);
    prepare(&fake, &[worker("new", "done", 2)]);
    assert_eq!(
        project(std::slice::from_ref(&second))["next_action"],
        "record main decision"
    );
    for state in ["working", "verifying"] {
        let active = direct(&repaired, state, 2);
        prepare(&fake, &[old_review.clone(), active.clone()]);
        assert_eq!(
            project(std::slice::from_ref(&predecessor))["next_action"],
            "await delegate result"
        );
        prepare(&fake, &[active]);
        let mut initial = running.clone();
        initial["tasks"]["task-1"]
            .as_object_mut()
            .unwrap()
            .remove("delegate_result");
        save_plan(&initial);
        assert_eq!(project(&[])["next_action"], "await delegate result");
        save_plan(&running);
    }
    let mut seeded = repaired.clone();
    seeded["seed_event_id"] = predecessor["event_id"].clone();
    seeded["seed_patch_sha256"] = predecessor["patch_sha256"].clone();
    let captured = document(oms_command_plan::decision::CATALOG, &seeded);
    let mut reviewed = stored.clone();
    reviewed["tasks"]["task-1"]["delegate_result"]["index"] = captured.clone();
    save_plan(&reviewed);
    let mut stale = bound(&predecessor, "20260101T000000Z-10", 0);
    stale["event_id"] = "review-seed".into();
    let mut new_proof = proof.clone();
    new_proof["binding"]["index_sha256"] = captured["sha256"].clone();
    let mut new_outcome = outcome.clone();
    new_outcome["review"]["proof"] = document(proof_dir, &new_proof);
    let history = [predecessor.clone(), stale, seeded.clone(), new_outcome];
    prepare(&fake, &[old_review.clone(), current_attempt.clone()]);
    assert_eq!(
        project(&history[..3])["next_action"],
        "review current candidate"
    );
    assert_eq!(project(&history)["next_action"], "record main decision");
    reviewed["tasks"]["task-1"]["candidate_review_requirement"] =
        json!({"version":1,"mode":"gate","admission_contract_sha256":"d".repeat(64)});
    save_plan(&reviewed);
    let mut missing = history.clone();
    missing[3]["review"]
        .as_object_mut()
        .unwrap()
        .remove("proof");
    assert_eq!(project(&missing)["next_action"], "inspect review evidence");
    assert_eq!(project(&history)["next_action"], "record main decision");
    for (pointer, invalid) in [
        ("/plan_binding/lease_epoch", json!(1)),
        ("/event_id", json!("foreign")),
        ("/patch_sha256", json!("f".repeat(64))),
        ("/operation_id", seeded["operation_id"].clone()),
        ("/verify_exit", Value::Null),
    ] {
        let mut rows = history.clone();
        *rows[0].pointer_mut(pointer).unwrap() = invalid;
        let row = project(&rows);
        assert_ne!(row["stages"]["review"]["state"], "passed", "{pointer}");
        assert_ne!(row["next_action"], "record main decision", "{pointer}");
    }
    let mut younger = old_review.clone();
    younger["created_at"] = "2026-01-01T00:00:03Z".into();
    prepare(&fake, &[younger, current_attempt.clone()]);
    assert_ne!(project(&history)["next_action"], "record main decision");
    let mut wrong_event = old_review.clone();
    wrong_event["refs"]["result_event_id"] = seeded["event_id"].clone();
    prepare(&fake, &[wrong_event, current_attempt.clone()]);
    assert_ne!(project(&history)["next_action"], "record main decision");
    let mut unrelated = worker("other", "working", 3);
    unrelated["terminal"] = false.into();
    prepare(&fake, &[old_review, current_attempt.clone(), unrelated]);
    assert_eq!(project(&history)["next_action"], "await delegate result");
    let mut blocked = reviewed.clone();
    blocked["tasks"]["task-1"]["state"] = "blocked".into();
    blocked["tasks"]["task-1"]["reason"] = "PRIVATE_FIXTURE_REASON".into();
    let mut released = blocked.clone();
    let task = &mut released["tasks"]["task-1"];
    task["provider"] = "".into();
    task["lease_id"] = "".into();
    task["lease_epoch"] = 1.into();
    task["review_lease_id"] = "".into();
    for key in [
        "delegate_result",
        "candidate_review_requirement",
        "claimed_by_participant",
    ] {
        task.as_object_mut().unwrap().remove(key);
    }
    save_plan(&released);
    let old = direct(&failed, "failed", 1);
    prepare(&fake, std::slice::from_ref(&old));
    let released_row = project(std::slice::from_ref(&failed));
    let mut held = released.clone();
    held["tasks"]["task-1"]["provider"] = failed["provider"].clone();
    held["tasks"]["task-1"]["lease_id"] = failed["plan_binding"]["lease_id"].clone();
    save_plan(&held);
    assert_eq!(
        project(std::slice::from_ref(&failed))["next_action"],
        "inspect plan blocker"
    );
    for (pointer, invalid) in [
        ("/plan_id", json!(format!("plan_{}", "4".repeat(32)))),
        ("/tasks/task-1/id", json!("other-task")),
        ("/tasks/task-1/lease_epoch", json!(2)),
        (
            "/tasks/task-1/lease_id",
            repaired["plan_binding"]["lease_id"].clone(),
        ),
        ("/tasks/task-1/state", json!("ready")),
    ] {
        let mut other = released.clone();
        *other.pointer_mut(pointer).unwrap() = invalid;
        save_plan(&other);
        assert_eq!(
            project(std::slice::from_ref(&failed))["next_action"],
            "retry implement",
            "{pointer}"
        );
    }
    save_plan(&released);
    for (key, invalid) in [
        ("verifier_custody", json!("unknown")),
        ("plan_binding", Value::Null),
        ("event_id", json!("another-event")),
    ] {
        let mut other = failed.clone();
        other[key] = invalid;
        assert_eq!(project(&[other])["next_action"], "retry implement", "{key}");
    }
    assert_eq!(
        project(&[failed.clone(), failed.clone()])["next_action"],
        "retry implement"
    );
    let mut scoped = old.clone();
    scoped["refs"]["panel_role"] = "worker".into();
    prepare(&fake, &[scoped]);
    assert_eq!(
        project(std::slice::from_ref(&failed))["next_action"],
        "retry implement"
    );
    let attempts = [
        old,
        direct(&predecessor, "review", 2),
        direct(&seeded, "review", 3),
    ];
    prepare(&fake, &attempts);
    let mut blocked_history = vec![failed.clone()];
    blocked_history.extend_from_slice(&history);
    save_plan(&blocked);
    let repaired_row = project(&blocked_history);
    assert_eq!(
        [&released_row["next_action"], &repaired_row["next_action"]],
        ["inspect plan blocker"; 2]
    );
    for row in [&released_row, &repaired_row] {
        assert_eq!(row["representative_state"], "blocked");
        assert!(!row.to_string().contains("PRIVATE_FIXTURE_REASON"));
        for stage in ["implement", "verify"] {
            assert_eq!(
                row["stages"][stage],
                json!({"state":"failed","attempt_id":"old","exit":101})
            );
        }
        assert_eq!(row["calls"][0]["exit"], 101);
        assert_eq!(row["calls"][0]["verify_exit"], 101);
    }
    assert_eq!(repaired_row["calls"].as_array().unwrap().len(), 3);
    assert_eq!(repaired_row["calls"][2]["event_id"], seeded["event_id"]);
    assert_eq!(repaired_row["calls"][2]["verify_exit"], 0);
    let mut ambiguous = blocked_history.clone();
    ambiguous.push(predecessor.clone());
    assert_ne!(project(&ambiguous)["next_action"], "inspect plan blocker");
    let mut with_native = attempts.to_vec();
    with_native.push(
        json!({"task_id":"task-1","attempt_id":"native","tool":"panel-native-assignment",
        "refs":{"native_assignment_schema":"1","native_transport":"intent"}}),
    );
    prepare(&fake, &with_native);
    assert_ne!(project(&blocked_history)["representative_state"], "blocked");
    prepare(&fake, &attempts);
    for (key, invalid) in [
        ("lease_id", failed["plan_binding"]["lease_id"].clone()),
        ("lease_epoch", json!(1)),
        ("delegate_result", Value::Null),
    ] {
        let mut other = blocked.clone();
        other["tasks"]["task-1"][key] = invalid;
        save_plan(&other);
        assert_eq!(
            project(&blocked_history)["next_action"],
            "retry implement",
            "{key}"
        );
    }
    let land = json!({"schema":1,"kind":"patch-land","exit":0,"provider":"local",
        "event_id":format!("art_{}", "6".repeat(32)),"landing_id":"land-finished",
        "operation_id":"land-finished","patch":".oms/landing-patches/land-finished.patch",
        "artifact_id":format!("sha256:{}", repaired["patch_sha256"].as_str().unwrap()),
        "task_id":"task-1","plan_id":stored["plan_id"],"base":repaired["base_sha"],
        "patch_sha256":repaired["patch_sha256"]});
    let inspect = "inspect finished Plan history (read-only, do not replay)";
    for (plan, rows, owners) in [
        (
            &stored,
            vec![failed.clone(), repaired.clone(), land.clone()],
            vec![attempts[0].clone(), current_attempt.clone()],
        ),
        (
            &reviewed,
            [blocked_history.clone(), vec![land.clone()]].concat(),
            attempts.to_vec(),
        ),
    ] {
        prepare(&fake, &owners);
        let mut done = plan.clone();
        let task = &mut done["tasks"]["task-1"];
        task.as_object_mut()
            .unwrap()
            .remove("candidate_review_requirement");
        task["patch"] = json!(repo.join(land["patch"].as_str().unwrap()));
        task["state"] = "landing".into();
        save_plan(&done);
        let mut expected = project(&rows);
        assert_eq!(expected["next_action"], "retry implement");
        assert_eq!(expected["representative_state"], "implement failed");
        assert_eq!(
            expected["stages"],
            json!({
                "implement":{"state":"failed","attempt_id":"old","exit":101},
                "verify":{"state":"failed","attempt_id":"old","exit":101},
                "review":{"state":"inconclusive","attempt_id":null,"exit":null},
                "main_decision":{"state":"pending"}
            })
        );
        assert_eq!(
            expected["calls"].as_array().unwrap().len(),
            owners.len() + 1
        );
        assert_eq!(expected["calls"][0]["event_id"], failed["event_id"]);
        assert_eq!(expected["calls"][owners.len() - 1]["verify_exit"], 0);
        assert_eq!(expected["missing_result"], true);
        assert_eq!(expected["acceptance"], false);
        assert!(expected["issue"].is_null());
        done["tasks"]["task-1"]["state"] = "done".into();
        save_plan(&done);
        expected["next_action"] = inspect.into();
        let row = project(&rows);
        assert_eq!(row["next_action"], inspect);
        assert_eq!(row, expected);
        let list = results::results_page(&repo, &Default::default(), &fake, &STOP).unwrap();
        assert_eq!(list["rows"][0]["next_action"], "retry implement");
        let mut reviewed_rows = rows.clone();
        let last = rows.len() - 1;
        let mut independent = bound(&repaired, "independent", 1);
        independent["event_id"] = "independent-review".into();
        reviewed_rows.insert(last, independent);
        assert_eq!(project(&reviewed_rows), expected);
        reviewed_rows.swap(last, last + 1);
        assert_eq!(project(&reviewed_rows)["next_action"], "retry implement");
        reviewed_rows[last] = json!({"kind":"patch-admit","task_id":"task-1","exit":0,
            "event_id":"admission-event","patch_sha256":repaired["patch_sha256"]});
        reviewed_rows[last + 1] = land.clone();
        assert_eq!(project(&reviewed_rows)["next_action"], "retry implement");
        let mut seat = worker("seat", "done", 4);
        seat["tool"] = "peer-review".into();
        seat["provider"] = "claude".into();
        seat["refs"] = json!({"panel_role":"reviewer","artifact":"seat.md"});
        let mut seats = owners.clone();
        seats.push(seat);
        prepare(&fake, &seats);
        assert_eq!(project(&rows)["next_action"], "retry implement");
        let mut seated = rows.clone();
        seated.insert(
            last,
            json!({"kind":"review","schema":1,"event_id":"seat-event",
            "attempt_id":"seat","provider":"claude","artifact":"seat.md","exit":0}),
        );
        let seated_row = project(&seated);
        assert_eq!(seated_row["next_action"], inspect);
        assert_eq!(seated_row["stages"], expected["stages"]);
        for (pointer, invalid) in [
            ("/provider", json!("codex")),
            ("/terminal", json!(false)),
            ("/state", json!("working")),
            ("/refs/panel_role", json!("worker")),
            ("/refs/artifact", Value::Null),
        ] {
            let mut other = seats.clone();
            *other.last_mut().unwrap().pointer_mut(pointer).unwrap() = invalid;
            prepare(&fake, &other);
            assert_eq!(
                project(&seated)["next_action"],
                "retry implement",
                "{pointer}"
            );
        }
        for key in [
            "panel_access",
            "panel_room_participant",
            "panel_lease_id",
            "result_event_id",
        ] {
            let mut other = seats.clone();
            other.last_mut().unwrap()["refs"][key] = "mixed".into();
            prepare(&fake, &other);
            assert_eq!(project(&seated)["next_action"], "retry implement", "{key}");
        }
        prepare(&fake, &owners[1..]);
        assert_eq!(
            project(&rows[1..])["next_action"],
            if owners.len() == 2 {
                "record main decision"
            } else {
                "inspect review evidence"
            }
        );
        prepare(&fake, &owners);

        let mut verify = rows.clone();
        verify[0]["reason_code"] = "verification_failed".into();
        let row = project(&verify);
        assert_eq!(row["next_action"], inspect);
        assert_eq!(row["representative_state"], "verify failed");
        assert_eq!(row["stages"], expected["stages"]);
        let mut guard = rows.clone();
        guard[0]["guard"] = true.into();
        assert_eq!(
            project(&guard)["next_action"],
            "inspect guard stop and salvage partial work"
        );

        for (key, invalid) in [
            ("id", json!("other-task")),
            ("provider", json!("claude")),
            ("lease_epoch", json!(1)),
            (
                "review_lease_id",
                failed["plan_binding"]["lease_id"].clone(),
            ),
            ("delegate_result", Value::Null),
            (
                "candidate_review_requirement",
                reviewed["tasks"]["task-1"]["candidate_review_requirement"].clone(),
            ),
            ("candidate_review_requirement", Value::Null),
            ("candidate_review_acceptance", json!({})),
            ("candidate_review_completion_sha256", json!("e".repeat(64))),
            ("candidate_reapply", json!({})),
            ("completion_verified", json!(true)),
            ("completion_verified", json!(false)),
            ("stored_state", json!("done")),
            ("completion_kind", json!("manual")),
            ("completion_receipt", json!({})),
            ("landed_commit", json!("a".repeat(40))),
            ("landing", json!({})),
            ("assignment", json!({"provider":"claude"})),
            ("mixed_admission", json!({})),
            ("panel_accept", json!({})),
            ("allowed_paths", json!(["other"])),
            ("allowed_paths", json!(["product", "../other"])),
            ("allowed_paths", json!(["product", "./other"])),
            ("allowed_paths", json!(["."])),
            ("allowed_paths", json!(["prod*"])),
            ("allowed_paths", Value::Null),
            ("forbidden_paths", json!(["other"])),
            ("forbidden_paths", Value::Null),
            ("forbidden_paths", json!(["product"])),
            ("patch", json!("other.patch")),
        ] {
            let mut other = done.clone();
            other["tasks"]["task-1"][key] = invalid;
            save_plan(&other);
            assert_eq!(project(&rows)["next_action"], "retry implement", "{key}");
            assert_eq!(project(&verify)["next_action"], "retry verify", "{key}");
        }
        save_plan(&done);
        assert_eq!(project(&rows[..last])["next_action"], "retry implement");
        for (i, key, invalid) in [
            (0, "plan_binding", Value::Null),
            (0, "operation_id", repaired["operation_id"].clone()),
            (0, "provider", json!("claude")),
            (last, "exit", json!(1)),
            (last, "plan_id", json!("foreign")),
            (last, "task_id", json!("other-task")),
            (last, "base", json!("b".repeat(40))),
            (last, "patch_sha256", failed["patch_sha256"].clone()),
            (last, "event_id", repaired["event_id"].clone()),
            (last, "artifact_id", Value::Null),
            (last, "panel_composition", json!({})),
            (last, "operation_id", json!("land-other")),
            (last, "landing_id", json!("land-other")),
        ] {
            let mut other = rows.clone();
            other[i][key] = invalid;
            assert_eq!(project(&other)["next_action"], "retry implement", "{key}");
        }
        let mut newer = rows.clone();
        newer[0]["plan_binding"]["lease_epoch"] = 3.into();
        assert_eq!(project(&newer)["next_action"], "retry implement");
        let mut reordered = rows.clone();
        reordered.swap(0, last - 1);
        assert_eq!(project(&reordered)["next_action"], "retry implement");
        if owners.len() == 3 {
            let mut reordered = rows.clone();
            reordered.swap(0, 1);
            assert_eq!(project(&reordered)["next_action"], "retry implement");
        }
        for path in ["product", ".oms/private", ".git/config", "product/child"] {
            let body = format!(
                "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-a\n+b\n"
            );
            let mut other = rows.clone();
            let change = patch(&repo, "old-scope", body.as_bytes(), 101);
            for key in ["patch", "patch_sha256"] {
                other[0][key] = change[key].clone();
            }
            let mut scoped = done.clone();
            if path.starts_with('.') {
                scoped["tasks"]["task-1"]["allowed_paths"] = json!(["product", path]);
            }
            save_plan(&scoped);
            let mut changed = owners.clone();
            changed[0] = direct(&other[0], "failed", 1);
            prepare(&fake, &changed);
            assert_eq!(
                project(&other)["next_action"],
                if path == "product" {
                    inspect
                } else {
                    "retry implement"
                },
                "{path}"
            );
        }
        save_plan(&done);
        prepare(&fake, &owners);
        for extra in [
            land.clone(),
            json!({"kind":"call","task_id":"task-1","exit":1}),
            json!({"kind":"review","task_id":"task-1","attempt_id":"seat","verify_exit":1}),
            json!({"kind":"panel-result","task_id":"task-1","artifact":"missing"}),
        ] {
            let mut other = rows.clone();
            other.push(extra);
            assert_eq!(project(&other)["next_action"], "retry implement");
        }
        if owners.len() == 3 {
            let mut missing = rows.clone();
            missing[1]["patch"] = ".oms/artifacts/delegate/missing.patch".into();
            prepare(
                &fake,
                &[
                    owners[0].clone(),
                    direct(&missing[1], "review", 2),
                    owners[2].clone(),
                ],
            );
            assert_eq!(project(&missing)["next_action"], "retry implement");
        }
        for i in 0..owners.len() {
            for key in [
                "panel_role",
                "panel_access",
                "panel_room_participant",
                "panel_lease_id",
                "result_event_id",
            ] {
                let mut other = owners.clone();
                other[i]["refs"][key] = "worker".into();
                prepare(&fake, &other);
                assert_eq!(
                    project(&rows)["next_action"],
                    "retry implement",
                    "{i} {key}"
                );
            }
            for key in [
                "artifact",
                "artifact_sha256",
                "patch",
                "patch_sha256",
                "result_event_id",
            ] {
                let mut other = owners.clone();
                other[i]["refs"].as_object_mut().unwrap().remove(key);
                prepare(&fake, &other);
                assert_eq!(
                    project(&rows)["next_action"],
                    "retry implement",
                    "{i} {key}"
                );
            }
        }
        let mut active = direct(&repaired, "working", 4);
        active["attempt_id"] = "active".into();
        for extra in [active, with_native.last().unwrap().clone()] {
            let mut other = owners.clone();
            other.push(extra);
            prepare(&fake, &other);
            assert_eq!(project(&rows)["next_action"], "retry implement");
        }
    }
    save_plan(&stored);
    prepare(&fake, &[direct(&failed, "failed", 1), current_attempt]);
    let summary = "Owner decision";
    let result = json!({"schema":1,"kind":"oms-panel-result","task_id":"task-1",
        "revision":"a".repeat(24),"summary":summary,"summary_sha256":oms_panel_core::digest(summary.as_bytes()),
        "outcome":"rejected","main_attempt_id":"main-1"});
    let reference = document(".oms/artifacts/panel-results", &result);
    let final_row = json!({"kind":"panel-result","task_id":"task-1",
        "artifact":reference["path"],"artifact_sha256":reference["sha256"]});
    let row = project(&[failed.clone(), repaired.clone(), outcome, final_row.clone()]);
    assert_eq!(row["representative_state"], "main_decision rejected");
    assert_eq!(row["next_action"], "none");
    save_plan(&blocked);
    prepare(&fake, &attempts);
    blocked_history.push(final_row);
    let row = project(&blocked_history);
    assert_eq!(row["representative_state"], "main_decision rejected");
    assert_eq!(row["next_action"], "none");
    save_plan(&stored);
    prepare(
        &fake,
        &[direct(&failed, "failed", 1), direct(&repaired, "review", 2)],
    );
    let mut later = repaired.clone();
    later["event_id"] = "different-event".into();
    let row = project(&[repaired.clone(), later.clone(), bound(&later, run, 0)]);
    assert_eq!(row["next_action"], "inspect review evidence");
    store_file(&repo, Path::new(retained["path"].as_str().unwrap()), b"{}");
    assert_eq!(
        project(&[failed, repaired.clone(), fresh.clone()])["next_action"],
        "retry implement"
    );
    assert_eq!(
        project(&[repaired, fresh])["next_action"],
        "inspect review evidence"
    );
    // Pagination is applied before off-page results are loaded.
    let mut other = patch(&repo, "other", b"", 0);
    other["task_id"] = "task-2".into();
    other["ts"] = "2026-01-02T00:00:00Z".into();
    index(&repo, &[first, second, other]);
    let mut page = results::ResultsRequest {
        limit: 1,
        ..Default::default()
    };
    let head = results::results_page(&repo, &page, &fake, &STOP).unwrap();
    assert_eq!(head["rows"][0]["task_id"], "task-2");
    assert_eq!(head["truncated"], true);
    page.offset = 1;
    let tail = results::results_page(&repo, &page, &fake, &STOP).unwrap();
    assert_eq!(tail["rows"][0]["task_id"], "task-1");
    assert_eq!(tail["rows"].as_array().unwrap().len(), 1);
}
fn multiworker_finalize() {
    let repo = repo("multiworker");
    let fake = Fake::default();
    prepare(
        &fake,
        &[worker("old", "failed", 1), worker("new", "done", 2)],
    );
    let first = patch(&repo, "old", b"", 1);
    let second = patch(&repo, "new", b"", 0);
    index(&repo, &[first, second]);
    plan(&repo);
    let request = finalize_request(&repo);
    let result = results::finalize(&repo, &request, &fake, &STOP).unwrap();
    assert_eq!(result["superseded_attempts"][0]["attempt_id"], "old");
    assert_eq!(result["superseded_attempts"][0]["superseded_by"], "new");
    assert_eq!(
        results::outcomes(&repo, &["task-1".into()]).unwrap().len(),
        1
    );
    let store = oms_panel_core::Store::open(&repo).unwrap();
    let rows = results::index_rows(&repo).unwrap();
    let plan_value: Value =
        serde_json::from_slice(&std::fs::read(repo.join(".oms/plan/tasks.json")).unwrap()).unwrap();
    let cache = oms_panel_core::cache::Cache::new(8, Duration::from_secs(60)).unwrap();
    let tasks = ["task-1".to_owned()];
    let first = results::outcomes_cached(&store, &plan_value, &rows, &tasks, Some((&cache, &repo)))
        .unwrap();
    let latest = rows
        .iter()
        .rev()
        .find(|v| v["kind"] == "panel-result")
        .unwrap();
    let artifact = repo.join(latest["artifact"].as_str().unwrap());
    let print = format!(
        "{}:{}",
        latest["artifact_sha256"].as_str().unwrap(),
        oms_panel_core::cache::stamp(&artifact)
    );
    assert!(
        cache.read("result:task-1", &print).is_some(),
        "entry cached by stamp"
    );
    let again = results::outcomes_cached(&store, &plan_value, &rows, &tasks, Some((&cache, &repo)))
        .unwrap();
    assert_eq!(first, again);
    assert_eq!(oms_panel_core::cache::stamp(&repo.join("absent")), "absent");
    let mut changed: Value =
        serde_json::from_slice(&std::fs::read(repo.join(".oms/plan/tasks.json")).unwrap()).unwrap();
    changed["tasks"]["task-1"]["verify"] = "changed".into();
    store_file(
        &repo,
        Path::new(".oms/plan/tasks.json"),
        &serde_json::to_vec(&changed).unwrap(),
    );
    assert!(
        results::outcomes(&repo, &["task-1".into()])
            .unwrap()
            .is_empty()
    );
    fake.attempts.borrow_mut()[2]["parent_attempt_id"] = "foreign-main".into();
    assert!(results::finalize(&repo, &request, &fake, &STOP).is_err());
}
fn git(repo: &Path, args: &[&str], input: &[u8]) -> String {
    use std::io::Write;
    let mut child = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let done = child.wait_with_output().unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap().trim().into()
}
fn composed_acceptance() {
    {
        let repo = repo("composed-acceptance");
        let fake = Fake::default();
        git(&repo, &["init", "--quiet"], b"");
        for name in ["product-a", "product-b"] {
            std::fs::write(repo.join(name), b"before\n").unwrap();
        }
        git(&repo, &["add", "product-a", "product-b"], b"");
        let tree = git(&repo, &["write-tree"], b"");
        let base = git(
            &repo,
            &["commit-tree", &tree, "-m", "composition base"],
            b"",
        );
        git(&repo, &["update-ref", "HEAD", &base], b"");
        std::fs::write(repo.join(".git/info/exclude"), b".oms/\nlock\nsummary.md\n").unwrap();
        let mut candidates = Vec::new();
        let mut reviews = Vec::new();
        for (id, name, after) in [
            ("worker-a", "product-a", "after-a"),
            ("worker-b", "product-b", "after-b"),
        ] {
            let body = format!(
                "diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -1 +1 @@\n-before\n+{after}\n"
            );
            let mut candidate = patch(&repo, id, body.as_bytes(), 0);
            candidate["base_sha"] = base.clone().into();
            reviews.push(json!({"kind":"review-outcome","task_id":"task-1","event_id":format!("review-{id}"),"exit":0,
                "review":{"candidate":{"event_id":candidate["event_id"],"patch_sha256":candidate["patch_sha256"]},"gate_verify_exit":0,"seats":[{"verdict":"pass"}]}}));
            candidates.push(candidate);
        }
        let mut rows = candidates.clone();
        rows.extend(reviews);
        index(&repo, &rows);
        plan(&repo);
        let verify = "true";
        let plan_path = repo.join(".oms/plan/tasks.json");
        let mut task: Value = serde_json::from_slice(&std::fs::read(&plan_path).unwrap()).unwrap();
        task["tasks"]["task-1"]["allowed_paths"] = json!(["product-a", "product-b"]);
        task["tasks"]["task-1"]["state"] = "review".into();
        task["tasks"]["task-1"]["review_lease_id"] = task["tasks"]["task-1"]["lease_id"].clone();
        store_file(
            &repo,
            Path::new(".oms/plan/tasks.json"),
            &serde_json::to_vec(&task).unwrap(),
        );
        prepare(
            &fake,
            &[worker("worker-a", "done", 1), worker("worker-b", "done", 2)],
        );
        fake.room.borrow_mut()["participants"][1]["owns"] = json!(["product-a"]);
        fake.room.borrow_mut()["participants"][2]["owns"] = json!(["product-b"]);
        for worker in fake.attempts.borrow().iter().skip(1) {
            dispatch_envelopes(&repo, worker, true, false);
        }
        let request = results::AcceptRequest {
            owner: "codex".into(),
            task_id: "task-1".into(),
            main_attempt_id: "main-1".into(),
            message: "feat: integrate reviewed components".into(),
            verify: verify.into(),
            execution_repo: repo.clone(),
            expected_patch_sha256: None,
            allow_verifier_change: false,
            allow_floor_change: None,
        };
        let mut stale = rows.clone();
        stale[1]["base_sha"] = "0".repeat(40).into();
        index(&repo, &stale);
        assert!(
            !results::accept(&repo, &request, &fake, &STOP)
                .unwrap_err()
                .publication_uncertain
        );
        index(&repo, &rows);
        assert_eq!(git(&repo, &["rev-parse", "HEAD"], b""), base);
        assert_eq!(
            results::accept(&repo, &request, &fake, &STOP)
                .unwrap_err()
                .message,
            "candidate outcome lacks an immutable proof reference",
        );
        assert_eq!(fake.land_calls.get(), 0);
    }
}
fn acceptance_recovery() {
    let repo = repo("acceptance-recovery");
    let fake = Fake::default();
    git(&repo, &["init", "--quiet"], b"");
    std::fs::write(repo.join("product"), b"before\n").unwrap();
    git(&repo, &["add", "product"], b"");
    let tree = git(&repo, &["write-tree"], b"");
    let base = git(&repo, &["commit-tree", &tree, "-m", "fixture"], b"");
    git(&repo, &["update-ref", "HEAD", &base], b"");
    // Panel evidence is private fixture state, excluded from the product tree.
    std::fs::write(repo.join(".git/info/exclude"), b".oms/\nlock\nsummary.md\n").unwrap();
    let body = b"diff --git a/product b/product\n--- a/product\n+++ b/product\n@@ -1 +1 @@\n-before\n+after\n";
    let mut candidate = patch(&repo, "call-new", body, 0);
    candidate["base_sha"] = base.clone().into();
    let review = json!({"kind":"review-outcome","task_id":"task-1","event_id":"review-1","exit":0,
        "review":{"candidate":{"event_id":candidate["event_id"],"patch_sha256":candidate["patch_sha256"]},"gate_verify_exit":0,"seats":[{"verdict":"pass"}]}});
    index(&repo, &[candidate.clone(), review]);
    plan(&repo);
    prepare(
        &fake,
        &[worker("old", "failed", 1), worker("call-new", "done", 2)],
    );
    let path = repo.join(".oms/plan/tasks.json");
    let mut snapshot: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let task = &mut snapshot["tasks"]["task-1"];
    task["state"] = "review".into();
    task["review_lease_id"] = task["lease_id"].clone();
    std::fs::write(path, serde_json::to_vec(&snapshot).unwrap()).unwrap();
    let request = results::AcceptRequest {
        owner: "codex".into(),
        task_id: "task-1".into(),
        main_attempt_id: "main-1".into(),
        message: "feat: reviewed product".into(),
        verify: "true".into(),
        execution_repo: repo.clone(),
        expected_patch_sha256: candidate["patch_sha256"].as_str().map(str::to_owned),
        allow_verifier_change: false,
        allow_floor_change: None,
    };
    let err = results::accept(&repo, &request, &fake, &STOP).unwrap_err();
    assert_eq!(
        err.message,
        "candidate outcome lacks an immutable proof reference"
    );
    assert!(!err.publication_uncertain);
    assert!(results::recover_accept(&repo, &request, &fake, &STOP).is_err());
    assert_eq!(git(&repo, &["rev-parse", "HEAD"], b""), base);
    assert_eq!(fake.land_calls.get(), 0);
}
fn python_bytes(value: &Value) -> Vec<u8> {
    oms_json::canonical_json(&oms_json::parse_strict(&serde_json::to_vec(value).unwrap()).unwrap())
        .unwrap()
}
fn dispatch_envelopes(repo: &Path, worker: &Value, valid: bool, rework: bool) {
    use std::os::unix::fs::MetadataExt;
    let member = worker["refs"]["panel_room_participant"].as_str().unwrap();
    let control = terminals::controller_store(repo, true).unwrap();
    let root = control.repo().join(member);
    let boot = if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .unwrap()
            .trim()
            .to_owned()
    } else {
        "unknown".into()
    };
    let process = json!({"pid":std::process::id(),"identity":"fixture-generation"});
    let identity = json!({"schema":1,"repo":repo,"room":"room-1","participant":member,"parent":"main-member",
        "task_id":"task-1","nonce":"3".repeat(32),"boot_id":boot,"controller":process,"root":root});
    let call = json!({"schema":2,"kind":"oms-panel-call","room":"room-1","participant":member,"parent":"main-member",
        "task_id":"task-1","nonce":"3".repeat(32),"backend":"subreaper"});
    let body = python_bytes(&call);
    let public_path = format!(".oms/artifacts/panel-{member}.json");
    store_file(repo, Path::new(&public_path), &body);
    let info = std::fs::symlink_metadata(repo.join(public_path)).unwrap();
    let mut anchor = json!({"call":call,"generation":[info.dev(),info.ino(),info.size(),
        info.mtime() as i128*1_000_000_000+info.mtime_nsec() as i128,info.ctime() as i128*1_000_000_000+info.ctime_nsec() as i128],"execution_repo":repo});
    if rework {
        let brief = format!(".oms/artifacts/panel-{member}-brief.md");
        store_file(repo, Path::new(&brief), b"Reviewed extra scope");
        anchor["rework"] = json!({"role":"worker","scope":["product"],"workload":"deep","brief":brief,"brief_sha256":oms_panel_core::digest(b"Reviewed extra scope")});
    }
    let receipt = json!({"launch_sha256":if valid { oms_panel_core::digest(&body) } else { "0".repeat(64) },"pid":std::process::id(),"all_reaped":true,"exit":0});
    store_file(
        control.repo(),
        &PathBuf::from(member).join("identity.json"),
        &serde_json::to_vec(&identity).unwrap(),
    );
    for (suffix, record) in [
        ("launch", anchor),
        ("supervisor", receipt),
        ("process", json!({"pid":std::process::id()})),
    ] {
        let envelope = json!({"schema":1,"repo":repo,"participant":member,"launch":identity,"boot_id":boot,"writer":process,"supervisor":null,"record":record});
        store_file(
            control.repo(),
            &PathBuf::from(member).join(format!("{member}-{suffix}.json")),
            &serde_json::to_vec(&envelope).unwrap(),
        );
    }
}
fn supervisor_settlement() {
    let repo = repo("supervisor-settlement");
    let fake = Fake::default();
    let worker = worker("call-current", "review", 1);
    prepare(&fake, std::slice::from_ref(&worker));
    let request = finalize_request(&repo);
    dispatch_envelopes(&repo, &worker, false, false);
    assert!(results::finalize(&repo, &request, &fake, &STOP).is_err());
    assert!(!repo.join(".oms/artifacts/panel-results").exists());
    dispatch_envelopes(&repo, &worker, true, false);
    let result = results::finalize(&repo, &request, &fake, &STOP).unwrap();
    assert_eq!(result["settlement"]["applied"], json!(["call-current"]));
    assert_eq!(fake.attempts.borrow()[1]["state"], "done");
}
fn swap_lineage() {
    let repo = repo("swap-lineage");
    let fake = Fake::default();
    let mut old_main = main_attempt();
    old_main["attempt_id"] = "main-old".into();
    old_main["provider"] = "claude".into();
    old_main["state"] = "abandoned".into();
    old_main["terminal"] = true.into();
    old_main["reason_code"] = "main_swapped".into();
    old_main["refs"]["panel_owner"] = "claude".into();
    old_main["refs"]["panel_native_exit"] = "confirmed".into();
    old_main["refs"]["panel_native_exit_code"] = "0".into();
    let mut worker = worker("call-old", "done", 1);
    worker["parent_attempt_id"] = "main-old".into();
    prepare(&fake, &[worker]);
    fake.attempts.borrow_mut().insert(0, old_main);
    let request = finalize_request(&repo);
    assert!(results::finalize_snapshot(&repo, &request, &fake, &STOP).is_err());
    *fake.history.borrow_mut() = vec![
        json!({"thread":"room-1","room_event":{"kind":"join","participant":"main-member","role":"main","provider":"claude"}}),
        json!({"thread":"room-1","room_event":{"kind":"main-swap","participant":"main-member","attempt":"main-old","provider":"codex"}}),
    ];
    assert!(results::finalize_snapshot(&repo, &request, &fake, &STOP).is_ok());
    // Participant IDs are unique only within one Room: the same participant's
    // earlier Main in another Room is not this lineage.
    fake.attempts.borrow_mut()[0]["refs"]["panel_room_id"] = "room-other".into();
    assert!(results::finalize_snapshot(&repo, &request, &fake, &STOP).is_err());
    fake.attempts.borrow_mut()[0]["refs"]["panel_room_id"] = "room-1".into();
    fake.history.borrow_mut()[1]["room_event"]["attempt"] = "foreign-attempt".into();
    assert!(results::finalize_snapshot(&repo, &request, &fake, &STOP).is_err());
}
fn adapter_environment() {
    let fake = Fake::default();
    assert!(fake.patch_encoding_warnings(b"").unwrap().is_empty());
    assert!(fake.patch_encoding_warnings(b"ASCII").unwrap().is_empty());
    assert!(fake.patch_encoding_warnings("한글".as_bytes()).is_err());
    let service = oms_panel_core::SubcommandServices::at(PathBuf::from("/bin/false")).unwrap();
    let mut request = ExecutionRequest::new(
        vec![
            "/bin/sh".into(),
            "-c".into(),
            "printf %s \"$OMS_PANEL_TEST_VALUE\"".into(),
        ],
        Path::new("."),
    );
    request
        .environment
        .push(("OMS_PANEL_TEST_VALUE".into(), "explicit".into()));
    request
        .remove_environment
        .push("OMS_PANEL_TEST_VALUE".into());
    let result = service.execute(&request, &STOP).unwrap();
    result.success().unwrap();
    assert_eq!(result.stdout, b"explicit");
}

fn salvage_missing_artifact() {
    let repo = repo("salvage-missing");
    let fake = Fake::default();
    git(&repo, &["init", "--quiet"], b"");
    let empty = git(&repo, &["mktree"], b"");
    let base = git(&repo, &["commit-tree", &empty, "-m", "fixture"], b"");
    git(&repo, &["update-ref", "HEAD", &base], b"");
    let root = PathBuf::from(std::env::var_os("OMS_DELEGATE_WORKTREE_ROOT").unwrap());
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&root)
        .unwrap();
    let relative = "oh-my-setting-delegate.fixture/wt-fixture";
    let mut worker = worker("call-salvage", "failed", 1);
    worker["refs"]["panel_location"] = format!("worktree:{relative}").into();
    prepare(&fake, &[worker.clone()]);
    dispatch_envelopes(&repo, &worker, true, false);
    let mut candidate = patch(&repo,"call-salvage",b"diff --git a/product b/product\nnew file mode 100644\n--- /dev/null\n+++ b/product\n@@ -0,0 +1 @@\n+recovered\n",1);
    candidate["base_sha"] = base.clone().into();
    index(&repo, &[candidate.clone()]);
    let mut request = oms_panel_core::salvage::SalvageRequest {
        task_id: "task-1".into(),
        attempt_id: "call-salvage".into(),
        member: "call-salvage".into(),
        kept: root.join(relative),
        execution_repo: repo.clone(),
        base: base.clone(),
    };
    let result = oms_panel_core::salvage::salvage(&repo, &request, &fake, &STOP).unwrap();
    assert_eq!(result["salvaged_from"]["recovered_from_artifact"], true);
    assert_eq!(result["recovered_artifact"], candidate["patch"]);
    request.base = "0".repeat(40);
    assert!(oms_panel_core::salvage::salvage(&repo, &request, &fake, &STOP).is_err());
    request.base = base;
    request.kept = root.join("oh-my-setting-delegate.foreign/wt-foreign");
    assert!(oms_panel_core::salvage::salvage(&repo, &request, &fake, &STOP).is_err());
}

fn main_swap_workflow() {
    let repo = repo("main-swap");
    let fake = Fake::default();
    prepare(&fake, &[]);
    fake.attempts.borrow_mut()[0]["refs"]["panel_host"] = "tmux".into();
    fake.attempts.borrow_mut()[0]["refs"]["panel_harness"] = "codex".into();
    fake.attempts.borrow_mut()[0]["refs"]["panel_model"] = "previous-model".into();
    fake.room.borrow_mut()["id"] = "room-1".into();
    fake.room.borrow_mut()["participants"][0]["provider"] = "codex".into();
    let mut request = oms_panel_core::release::MainSwapRequest {
        attempt_id: "main-1".into(),
        provider: "claude".into(),
        model: String::new(),
        harness: "claude".into(),
    };
    assert!(oms_panel_core::release::swap_main(&repo, &request, &fake, &STOP).is_err());
    request.model = routing::Policy::bundled().unwrap().main["claude"]
        .model
        .clone();
    assert!(
        oms_panel_core::release::swap_main_in_room(
            &repo,
            &request,
            Some("foreign-room"),
            &fake,
            &STOP
        )
        .unwrap_err()
        .message
        .contains("different Room")
    );
    let session_guard = Store::open(&repo).unwrap();
    let session_guard = session_guard
        .transaction("panel-main-session", Duration::from_millis(100))
        .unwrap();
    assert_eq!(
        oms_panel_core::release::swap_main_in_room(&repo, &request, Some("room-1"), &fake, &STOP)
            .unwrap()["provider"],
        "claude"
    );
    assert!(oms_panel_core::release::swap_main(&repo, &request, &fake, &STOP).is_err());
    session_guard.check().unwrap();
}

fn live_reader_fence() {
    let repo = repo("live-reader");
    let fake = Fake::default();
    prepare(&fake, &[worker("call-done", "done", 1)]);
    let request = finalize_request(&repo);
    let entry = Path::new(".oms/locks/canonical-sync.d/review-fixture/pid");
    for body in [b"".as_slice(), b"0", b"malformed"] {
        store_file(&repo, entry, body);
        assert_eq!(
            results::finalize(&repo, &request, &fake, &STOP)
                .unwrap_err()
                .code,
            75
        );
        assert!(!repo.join(".oms/artifacts/panel-results").exists());
    }
    store_file(&repo, entry, std::process::id().to_string().as_bytes());
    assert_eq!(
        results::finalize(&repo, &request, &fake, &STOP)
            .unwrap_err()
            .code,
        75
    );
    std::fs::remove_file(repo.join(entry)).unwrap();
    std::fs::remove_dir(repo.join(entry).parent().unwrap()).unwrap();
    std::fs::remove_dir(repo.join(".oms/locks/canonical-sync.d")).unwrap();
    std::os::unix::fs::symlink("missing-target", repo.join(".oms/locks/canonical-sync.d")).unwrap();
    assert!(results::finalize(&repo, &request, &fake, &STOP).is_err());
}
fn empty_salvage_inventory() {
    let repo = repo("salvage-empty");
    let fake = Fake::default();
    git(&repo, &["init", "--quiet"], b"");
    let tree = git(&repo, &["mktree"], b"");
    let base = git(&repo, &["commit-tree", &tree, "-m", "fixture"], b"");
    git(&repo, &["update-ref", "HEAD", &base], b"");
    let root = PathBuf::from(std::env::var_os("OMS_DELEGATE_WORKTREE_ROOT").unwrap());
    if !root.exists() {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
    }
    let relative = "oh-my-setting-delegate.empty/wt-empty";
    let mut worker = worker("call-empty", "failed", 1);
    worker["refs"]["panel_location"] = format!("worktree:{relative}").into();
    prepare(&fake, &[worker.clone()]);
    dispatch_envelopes(&repo, &worker, true, false);
    let request = oms_panel_core::salvage::SalvageRequest {
        task_id: "task-1".into(),
        attempt_id: "call-empty".into(),
        member: "call-empty".into(),
        kept: root.join(relative),
        execution_repo: repo.clone(),
        base,
    };
    let result = oms_panel_core::salvage::salvage(&repo, &request, &fake, &STOP).unwrap();
    assert_eq!(result["outcome"], "nothing_to_recover");
    assert!(
        oms_panel_core::salvage::empty_provenance(
            &Store::open(&repo).unwrap(),
            "task-1",
            "call-empty"
        )
        .unwrap()
    );
    let candidate = patch(
        &repo,
        "call-empty",
        b"diff --git a/product b/product\n--- a/product\n+++ b/product\n@@ -1 +1 @@\n-old\n+new\n",
        1,
    );
    index(&repo, &[candidate]);
    assert!(oms_panel_core::salvage::salvage(&repo, &request, &fake, &STOP).is_err());
}

fn multi_provider_accounts() {
    assert_eq!(
        routing::model_family("x", "Orchestrator").unwrap(),
        "google"
    );
    assert_eq!(
        routing::model_family("x", "Gemini 3 Pro").unwrap(),
        "google"
    );
    assert_eq!(
        routing::model_family("x", "Claude Opus").unwrap(),
        "anthropic"
    );
    assert_eq!(routing::model_family("x", "GPT 6").unwrap(), "openai");
    assert!(routing::model_family("x", "mystery").is_err());

    let root = repo("accounts");
    let home = |name: &str| {
        let path = root.join(name);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        path
    };
    let config = home("config");
    let (c1, c2, k1, p1) = (home("c1"), home("c2"), home("k1"), home("p1"));
    let file = config.join("provider-accounts.json");
    let write_config = |value: Value| {
        std::fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
        routing::Accounts::load(&file)
    };
    let entry = |id: &str, dir: &Path| json!({"id": id, "home": dir});
    let good = json!({"schema":1,"providers":{
        "codex":{"accounts":[entry("a", &c1), entry("work", &c2)],"policy":"spread"},
        "claude":{"accounts":[entry("work", &k1)]},
        "pi":{"accounts":[entry("main", &p1)]}}});
    let accounts = write_config(good).unwrap().unwrap();
    assert_eq!(accounts.providers.len(), 3);

    let mut bad = json!({"schema":1,"providers":{"antigravity":{"accounts":[entry("a", &c1)]}}});
    let err = write_config(bad.clone()).unwrap_err();
    assert!(err.message.contains("isolation is unproved"));
    bad = json!({"schema":1,"providers":{
        "codex":{"accounts":[entry("a", &c1)]},"claude":{"accounts":[entry("b", &c1)]}}});
    assert!(
        write_config(bad)
            .unwrap_err()
            .message
            .contains("duplicate account home")
    );
    let dup =
        json!({"schema":1,"providers":{"pi":{"accounts":[entry("a", &p1), entry("a", &k1)]}}});
    assert!(write_config(dup).is_err());
    let empty = json!({"schema":1,"providers":{"pi":{"accounts":[]}}});
    assert!(write_config(empty).is_err());

    // Claude's private registry fills in when the shared file omits Claude.
    write_config(json!({"schema":1,"providers":{"codex":{"accounts":[entry("a", &c1)]}}})).unwrap();
    let sibling = config.join("provider-accounts.claude.json");
    let claude = json!({"schema":1,"provider":"claude","accounts":[entry("work", &k1)]});
    std::fs::write(&sibling, serde_json::to_vec(&claude).unwrap()).unwrap();
    let loaded = routing::Accounts::load(&file).unwrap().unwrap();
    let ids: Vec<_> = loaded.providers["claude"]
        .accounts
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    assert!(ids.contains(&"work"));
    let wrong = json!({"schema":1,"provider":"codex","accounts":[entry("work", &k1)]});
    std::fs::write(&sibling, serde_json::to_vec(&wrong).unwrap()).unwrap();
    assert!(routing::Accounts::load(&file).is_err());
    std::fs::write(&sibling, serde_json::to_vec(&claude).unwrap()).unwrap();

    // Selection: lower bucketed use wins, exhausted accounts are skipped unless
    // explicit, running load spreads equal buckets, a requested account pins.
    let accounts = write_config(json!({"schema":1,"providers":{
        "codex":{"accounts":[entry("a", &c1), entry("work", &c2)],"policy":"spread"},
        "claude":{"accounts":[entry("work", &k1)]}}}))
    .unwrap()
    .unwrap();
    let now = oms_panel_core::timestamp();
    let reading = |used: u64| json!({"weekly_used": used, "observed_at": now});
    let none = std::collections::BTreeMap::new();
    let readings = json!({"a": reading(55), "work": reading(12)});
    let (picked, _) = accounts
        .select("codex", "m", &readings, &none, false, None)
        .unwrap();
    assert_eq!(picked.id, "work");
    let readings = json!({"a": reading(95), "work": reading(97)});
    assert!(
        accounts
            .select("codex", "m", &readings, &none, false, None)
            .is_err()
    );
    let (picked, reason) = accounts
        .select("codex", "m", &readings, &none, true, None)
        .unwrap();
    assert_eq!(
        (picked.id.as_str(), reason.as_str()),
        ("a", "explicit target")
    );
    let tied = json!({"a": reading(51), "work": reading(52)});
    let running = std::collections::BTreeMap::from([("codex:a".to_owned(), 2)]);
    assert_eq!(
        accounts
            .select("codex", "m", &tied, &running, false, None)
            .unwrap()
            .0
            .id,
        "work"
    );
    assert_eq!(
        accounts
            .select("codex", "m", &tied, &running, true, None)
            .unwrap()
            .0
            .id,
        "work"
    );
    let (picked, reason) = accounts
        .select("codex", "m", &tied, &running, false, Some("a"))
        .unwrap();
    assert_eq!(
        (picked.id.as_str(), reason.as_str()),
        ("a", "requested account")
    );
    assert!(
        accounts
            .select("codex", "m", &tied, &none, false, Some("nope"))
            .is_err()
    );
    assert!(
        accounts
            .select("pi", "m", &tied, &none, false, None)
            .is_err()
    );
    assert_eq!(
        accounts
            .select("claude", "m", &Value::Null, &none, false, None)
            .unwrap()
            .0
            .id,
        "work"
    );
    assert_eq!(
        accounts.home("claude", "work").unwrap(),
        k1.canonicalize().unwrap()
    );
    assert!(accounts.home("claude", "a").is_err());
    std::fs::set_permissions(&k1, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
    assert!(
        accounts
            .select("claude", "m", &Value::Null, &none, false, None)
            .is_err()
    );
    std::fs::set_permissions(&k1, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();

    // Allocation pins only an explicitly requested account.
    let policy = routing::Policy::bundled().unwrap();
    let mut inputs = routing::RoutingInputs {
        installed: Some(["claude".to_owned()].into()),
        accounts: Some(accounts),
        explicit_target: true,
        preferred: Some("claude".into()),
        ..Default::default()
    };
    let route = routing::allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
    assert_eq!(
        (route.account.as_deref(), route.account_pinned),
        (Some("work"), false)
    );
    inputs.requested_account = Some("work".into());
    let route = routing::allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
    let snapshot = route.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.selected_account.as_deref(), Some("work"));
    assert_eq!(snapshot.requested_account.as_deref(), Some("work"));
    assert!(snapshot.account_pinned);
    assert_eq!(snapshot.served_account, None);
    assert_eq!(snapshot.capabilities.account_alias, None);
    assert_eq!(snapshot.catalog.account_alias, None);
    assert_eq!(
        (route.account.as_deref(), route.account_pinned),
        (Some("work"), true)
    );
    // Legacy parity: the bundled schema-2 policy declares no strict route.
    assert!(
        routing::strict_entry_id(
            &policy,
            "worker",
            &route.candidate.provider,
            &route.candidate.model,
            &route.candidate.effort
        )
        .is_err()
    );
    // A schema-3 strict shadow route binds the same registered account the
    // pinned allocation used, and compares it without allocating again.
    let mut strict_policy: Value =
        serde_json::from_slice(include_bytes!("../../../config/panel-routing.json")).unwrap();
    strict_policy["schema"] = 3.into();
    for (tier, rows) in strict_policy["tiers"].as_object_mut().unwrap() {
        for (index, row) in rows.as_array_mut().unwrap().iter_mut().enumerate() {
            row["id"] = format!("{tier}-{index}").into();
        }
    }
    strict_policy["tiers"]["routine"] =
        json!([{"id":"sonnet","provider":"claude","model":"claude-sonnet-5-6","effort":"medium"}]);
    let strict_policy = routing::Policy::parse(strict_policy.to_string().as_bytes()).unwrap();
    let mut evidence = routing::ProviderEvidence::from_catalog_row(
        &json!({"model_effort_scales":{"claude-sonnet-5-6":["medium"]}}),
    )
    .unwrap();
    evidence.read_at = Some(now - 60);
    evidence.catalog_age_seconds = Some(600);
    let strict_inputs = routing::RoutingInputs {
        installed: Some(["claude".to_owned()].into()),
        catalogs: [("claude".to_owned(), vec!["claude-sonnet-5-6".to_owned()])].into(),
        provider_evidence: [("claude".to_owned(), evidence)].into(),
        accounts: inputs.accounts.clone(),
        ..Default::default()
    };
    let mut request = routing::EnumerationRequest::new("codex", "worker", "read", now);
    request.data_destinations = Some(["claude".to_owned()].into());
    request.pins.account = route.account.clone();
    let strict = routing::shadow_strict_route(
        &strict_policy,
        &request,
        &strict_inputs,
        "claude",
        "claude-sonnet-5-6",
        "medium",
    )
    .unwrap();
    let launch = |account: Option<&str>| routing::PlannedLaunch {
        provider: "claude".into(),
        model: Some("claude-sonnet-5-6".into()),
        effort: Some("medium".into()),
        account: account.map(str::to_owned),
        access: "read".into(),
    };
    assert_eq!(
        strict
            .shadow_planned(&launch(route.account.as_deref()))
            .status,
        routing::ShadowStatus::Match
    );
    assert_eq!(
        strict.shadow_planned(&launch(Some("a"))).differs,
        vec!["account"]
    );
    inputs.requested_account = Some("other".into());
    assert!(routing::allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());

    // A requested account skips providers without a registry, and an exhausted
    // account stays usable when requested.
    inputs.requested_account = Some("work".into());
    inputs.explicit_target = false;
    inputs.preferred = None;
    inputs.installed = Some(["claude".to_owned(), "codex".to_owned(), "pi".to_owned()].into());
    inputs.status = json!({"claude": {"accounts": {"work": reading(97)}}});
    let route = routing::allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
    assert_eq!(route.candidate.provider, "claude");
    assert!(route.account_pinned);
    inputs.requested_account = Some("nope".into());
    assert!(routing::allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());

    // When only one native provider has a weekly reading (!all_known), recent room
    // dispatches still spread across native providers rather than starving Codex.
    let spread_base = routing::RoutingInputs {
        installed: Some(["claude".to_owned(), "codex".to_owned()].into()),
        status: json!({"codex": {"weekly_used": 17, "observed_at": now}}),
        ..Default::default()
    };
    let mut s = spread_base.clone();
    assert_eq!(
        routing::allocate(&policy, "antigravity", "builder", None, "write", None, &s)
            .unwrap()
            .candidate
            .provider,
        "claude"
    );
    s.recent.insert("claude".into(), 1);
    assert_eq!(
        routing::allocate(&policy, "antigravity", "builder", None, "write", None, &s)
            .unwrap()
            .candidate
            .provider,
        "codex"
    );
    s.recent.insert("codex".into(), 1);
    assert_eq!(
        routing::allocate(&policy, "antigravity", "builder", None, "write", None, &s)
            .unwrap()
            .candidate
            .provider,
        "claude"
    );

    let pick = |input: &routing::RoutingInputs| {
        routing::allocate(
            &policy,
            "antigravity",
            "builder",
            None,
            "write",
            None,
            input,
        )
        .unwrap()
        .candidate
        .provider
    };
    s.recent.insert("codex".into(), 3);
    s.in_flight.insert("claude".into(), 1);
    assert_eq!(
        pick(&s),
        "codex",
        "in-flight wins when quota evidence is incomplete"
    );
    s.status = json!({"codex":{"weekly_used":30}, "claude":{"weekly_used":40}});
    assert_eq!(
        pick(&s),
        "codex",
        "in-flight wins inside the weekly tie band"
    );
    s.status["claude"]["weekly_used"] = json!(5);
    assert_eq!(
        pick(&s),
        "claude",
        "a strong weekly gap wins over in-flight"
    );
    s.explicit_target = true;
    s.preferred = Some("codex".into());
    assert_eq!(pick(&s), "codex", "explicit target remains pinned");

    // A fresh Codex provider row of the active home stands in for that one
    // labelled account when its own newest log lacks a weekly window; a
    // mismatched, absent or stale label, or Claude's HUD row, is never lent.
    let lend_file = home("lend").join("provider-accounts.json");
    let snu = home("snu");
    let lend_config = |value: Value| {
        std::fs::write(&lend_file, serde_json::to_vec(&value).unwrap()).unwrap();
        routing::Accounts::load(&lend_file).unwrap().unwrap()
    };
    let lend = lend_config(json!({"schema":1,"providers":{
        "codex":{"policy":"ordered","accounts":[entry("snu", &snu)]}}}));
    assert!(lend.provider("claude").is_none());
    let day = 86_400;
    let codex_row = |used: u64, label: Option<&str>, observed: Option<u64>| {
        let mut row = json!({"weekly_used": used, "weekly_resets_at": now + day,
            "accounts": {"snu": {"weekly_used": null}}});
        if let Some(label) = label {
            row["account_label"] = label.into();
        }
        if let Some(observed) = observed {
            row["observed_at"] = observed.into();
        }
        row
    };
    let lend_inputs = routing::RoutingInputs {
        installed: Some(["claude".to_owned(), "codex".to_owned()].into()),
        accounts: Some(lend),
        ..Default::default()
    };
    let route_of = |owner: &str, codex: Value, inputs: &routing::RoutingInputs| {
        let mut inputs = inputs.clone();
        inputs.status = json!({"codex": codex, "claude": {"weekly_used": 85, "observed_at": now}});
        let route =
            routing::allocate(&policy, owner, "builder", None, "write", None, &inputs).unwrap();
        (route.candidate.provider, route.account)
    };
    let codex_snu = ("codex".to_owned(), Some("snu".to_owned()));
    let claude = ("claude".to_owned(), None);
    // Owner "codex" breaks unknown ties toward Claude, so 10% must be credited
    // to win; owner "claude" breaks them toward Codex, so 95% must be credited
    // to exclude it.
    let cases = [
        ("codex", codex_row(10, Some("snu"), Some(now))),
        ("codex", codex_row(10, None, Some(now))),
        ("codex", codex_row(10, Some("default"), Some(now))),
        ("codex", codex_row(10, Some("snu"), Some(now - 8 * day))),
        ("codex", codex_row(10, Some("snu"), None)),
        ("claude", codex_row(95, Some("snu"), Some(now))),
        ("claude", codex_row(95, None, Some(now))),
        ("claude", codex_row(95, Some("snu"), Some(now - 8 * day))),
        ("claude", codex_row(95, Some("snu"), None)),
    ];
    let got: Vec<_> = cases
        .iter()
        .map(|(owner, row)| route_of(owner, row.clone(), &lend_inputs))
        .collect();
    let want = [
        &codex_snu, &claude, &claude, &claude, &claude, &claude, &codex_snu, &codex_snu, &codex_snu,
    ];
    assert_eq!(got.iter().collect::<Vec<_>>(), want);
    // A requested account still pins snu at a credited 95%.
    let mut pinned = lend_inputs.clone();
    pinned.requested_account = Some("snu".into());
    assert_eq!(
        route_of("claude", codex_row(95, Some("snu"), Some(now)), &pinned),
        codex_snu
    );
    // Claude's provider row is never lent to a labelled Claude account.
    let kw = home("kw");
    let mut claude_lend = lend_inputs.clone();
    claude_lend.accounts = Some(lend_config(json!({"schema":1,"providers":{
        "claude":{"accounts":[entry("work", &kw)]}}})));
    claude_lend.status = json!({
        "codex": {"weekly_used": 50, "observed_at": now},
        "claude": {"weekly_used": 95, "observed_at": now, "weekly_resets_at": now + day,
            "account_label": "work", "accounts": {"work": {"weekly_used": null}}}});
    let route = routing::allocate(
        &policy,
        "codex",
        "builder",
        None,
        "write",
        None,
        &claude_lend,
    )
    .unwrap();
    assert_eq!(
        (route.candidate.provider.as_str(), route.account.as_deref()),
        ("claude", Some("work"))
    );

    // The default-home fallback needs a private directory; the child case sets
    // the home variable because this runner never mutates its own environment.
    let wide = home("wide");
    std::fs::set_permissions(&wide, std::os::unix::fs::PermissionsExt::from_mode(0o777)).unwrap();
    let fake_home = repo("claude-default-home");
    for (mode, ok) in [(0o777, false), (0o700, true)] {
        std::fs::set_permissions(&wide, std::os::unix::fs::PermissionsExt::from_mode(mode))
            .unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .arg("zz_fallback_child")
            .env("HOME", &fake_home)
            .env("CLAUDE_CONFIG_DIR", &wide)
            .env("OMS_PARITY_FALLBACK_OK", if ok { "1" } else { "0" })
            .status()
            .unwrap();
        assert!(status.success(), "fallback child mode {mode:o}");
    }
}

fn zz_fallback_child() {
    let Some(ok) = std::env::var_os("OMS_PARITY_FALLBACK_OK") else {
        return;
    };
    let dir = repo(&format!("fallback-child-{}", ok.to_string_lossy()));
    let blocked = dir.join("missing");
    let file = dir.join("provider-accounts.json");
    let body = json!({"schema":1,"providers":{"claude":{"accounts":[{"id":"w","home":blocked}]}}});
    std::fs::write(&file, serde_json::to_vec(&body).unwrap()).unwrap();
    let accounts = routing::Accounts::load(&file).unwrap().unwrap();
    let none = std::collections::BTreeMap::new();
    let picked = accounts.select("claude", "m", &Value::Null, &none, true, None);
    assert_eq!(picked.is_ok(), ok == "1", "{picked:?}");
    if let Ok((account, _)) = picked {
        assert_eq!(account.id, "default");
    }
    if ok == "1" {
        let claude_dir = repo("claude-implicit-default");
        let work = claude_dir.join("work");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&work)
            .unwrap();
        let reg = claude_dir.join("provider-accounts.claude.json");
        std::fs::write(
            &reg,
            serde_json::to_vec(
                &json!({"schema":1,"provider":"claude","accounts":[{"id":"work","home":work}]}),
            )
            .unwrap(),
        )
        .unwrap();
        let loaded = routing::Accounts::load(&claude_dir.join("provider-accounts.json"))
            .unwrap()
            .unwrap();
        assert!(loaded.home("claude", "default").is_err());
        assert!(
            accounts
                .select("claude", "m", &Value::Null, &none, false, Some("default"))
                .is_err()
        );
        let dot_claude = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".claude");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dot_claude)
            .unwrap();
        let (pinned_default, reason) = accounts
            .select("claude", "m", &Value::Null, &none, false, Some("default"))
            .unwrap();
        assert_eq!(pinned_default.home, dot_claude.canonicalize().unwrap());
        assert_eq!(reason, "requested account; default home");
        let loaded = routing::Accounts::load(&claude_dir.join("provider-accounts.json"))
            .unwrap()
            .unwrap();
        assert_eq!(
            loaded.home("claude", "default").unwrap(),
            dot_claude.canonicalize().unwrap()
        );
        let shared = claude_dir.join("provider-accounts.json");
        std::fs::write(
            &shared,
            serde_json::to_vec(
                &json!({"schema":1,"providers":{"codex":{"accounts":[{"id":"steal","home":dot_claude}]}}}),
            )
            .unwrap(),
        )
        .unwrap();
        let dup_home = routing::Accounts::load(&shared).unwrap_err();
        assert!(
            dup_home.message.contains("duplicate account home"),
            "{dup_home}"
        );
        let _ = std::fs::remove_file(&shared);
        std::fs::write(
            &reg,
            serde_json::to_vec(
                &json!({"schema":1,"provider":"claude","accounts":[{"id":"default","home":work}]}),
            )
            .unwrap(),
        )
        .unwrap();
        let dup_id = routing::Accounts::load(&shared).unwrap_err();
        assert!(dup_id.message.contains("duplicate account id"), "{dup_id}");

        let alt_reg = dir.join("registered-default-bad.json");
        std::fs::write(
            &alt_reg,
            serde_json::to_vec(
                &json!({"schema":1,"providers":{"claude":{"accounts":[{"id":"default","home":blocked}]}}}),
            )
            .unwrap(),
        )
        .unwrap();
        let alt_loaded = routing::Accounts::load(&alt_reg).unwrap().unwrap();
        assert!(
            alt_loaded
                .select("claude", "m", &Value::Null, &none, false, Some("default"))
                .is_err()
        );
        assert!(
            alt_loaded
                .select("claude", "m", &Value::Null, &none, true, None)
                .is_err()
        );

        let stolen_reg = dir.join("stolen-default-home.json");
        std::fs::write(
            &stolen_reg,
            serde_json::to_vec(&json!({
                "schema": 1,
                "providers": {
                    "codex": {"accounts": [{"id": "steal", "home": dot_claude}]},
                    "claude": {"accounts": [{"id": "blocked", "home": blocked}]}
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let stolen = routing::Accounts::load(&stolen_reg).unwrap().unwrap();
        assert!(
            stolen
                .select("claude", "m", &Value::Null, &none, false, Some("default"))
                .is_err()
        );

        let active_claude = std::env::var_os("CLAUDE_CONFIG_DIR").unwrap();
        let active_stolen_reg = dir.join("stolen-active-home.json");
        std::fs::write(
            &active_stolen_reg,
            serde_json::to_vec(&json!({
                "schema": 1,
                "providers": {
                    "codex": {"accounts": [{"id": "steal", "home": PathBuf::from(&active_claude)}]},
                    "claude": {"accounts": [{"id": "blocked", "home": blocked}]}
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let active_stolen = routing::Accounts::load(&active_stolen_reg)
            .unwrap()
            .unwrap();
        assert!(
            active_stolen
                .select("claude", "m", &Value::Null, &none, true, None)
                .is_err()
        );

        let omitted_reg = dir.join("stolen-omitted-provider.json");
        std::fs::write(
            &omitted_reg,
            serde_json::to_vec(&json!({
                "schema": 1,
                "providers": {
                    "codex": {"accounts": [{"id": "steal", "home": PathBuf::from(&active_claude)}]}
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let omitted = routing::Accounts::load(&omitted_reg).unwrap().unwrap();
        let policy = routing::Policy::bundled().unwrap();
        let inputs = routing::RoutingInputs {
            installed: Some(["claude".to_owned()].into()),
            accounts: Some(omitted),
            explicit_target: true,
            preferred: Some("claude".into()),
            ..Default::default()
        };
        assert!(
            routing::allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err()
        );
    }
}

fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    if args.get(1).is_some_and(|arg| arg == "panel") {
        assert_eq!(&args[2..5], &["job", "_supervise", "--repo"]);
        jobs::supervise_job(Path::new(&args[5]), &args[7], args[9].parse().unwrap()).unwrap();
        return;
    }
    if std::env::var_os("OMS_PANEL_CORE_FIXTURE").is_none() {
        let root = std::env::temp_dir().join(format!(
            "oms-panel-contracts-{}-{}",
            std::process::id(),
            oms_panel_core::timestamp()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(std::env::args_os().skip(1))
            .env("OMS_PANEL_CORE_FIXTURE", &root)
            .env("XDG_STATE_HOME", root.join("state"))
            .env("TMPDIR", &root)
            .env("OMS_DELEGATE_WORKTREE_ROOT", root.join("worktrees"))
            .env_remove("OMS_HARNESS_CHILD")
            .env_remove("OMS_HARNESS_DELEGATE_DEPTH")
            .env_remove("OMS_ROOM_ID")
            .env_remove("OMS_ROOM_PARTICIPANT")
            .env_remove("OMS_ROOM_REPO")
            .env_remove("OMS_COUNCIL_ALLOW_PARTIAL")
            .status()
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
        std::process::exit(status.code().unwrap_or(1));
    }
    let filter = std::env::args()
        .skip(1)
        .find(|v| !v.starts_with('-'))
        .unwrap_or_default();
    let cases: &[(&str, fn())] = &[
        ("uuid_vectors", uuid_vectors),
        ("council_catalog_shapes", council_catalog_shapes),
        ("forget_hosts", forget_hosts),
        ("forget_generations", forget_generations),
        ("retry_projection", retry_projection),
        ("multiworker_finalize", multiworker_finalize),
        ("acceptance_recovery", acceptance_recovery),
        ("composed_acceptance", composed_acceptance),
        ("supervisor_settlement", supervisor_settlement),
        ("swap_lineage", swap_lineage),
        ("main_swap_workflow", main_swap_workflow),
        ("adapter_environment", adapter_environment),
        ("salvage_missing_artifact", salvage_missing_artifact),
        ("live_reader_fence", live_reader_fence),
        ("empty_salvage_inventory", empty_salvage_inventory),
        ("restart_generations", restart_generations),
        ("multi_provider_accounts", multi_provider_accounts),
        ("zz_fallback_child", zz_fallback_child),
    ];
    let mut count = 0;
    for (name, run) in cases {
        if !filter.is_empty() && !name.contains(&filter) {
            continue;
        }
        print!("test {name} ... ");
        run();
        println!("ok");
        count += 1;
    }
    assert!(count > 0, "no matching contract case");
    println!("test result: ok. {count} passed; 0 failed");
}
