//! Native policy administration for the physical producer's selected state root.
use oms_command_plan::{Error, Result};
use oms_command_telemetry::store::{self, dispatch, resources};
use oms_runtime::services::ResourceAction;
use oms_runtime::value::{self, Value, b, number, object, string};
use oms_safe_fs::Root;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const SCOPE: &str = "repository-host-local-observed";
const POLICY_BYTES: usize = 64 * 1024;
#[path = "services_resource_retirement.rs"]
mod retirement;

fn error(code: i32, message: impl ToString) -> Error {
    Error {
        code,
        message: message.to_string(),
    }
}
fn store_error(source: store::StoreError) -> Error {
    error(source.exit_code(), source)
}
fn mutation_error(source: dispatch::Error) -> Error {
    if source.publication_uncertain {
        error(
            75,
            format!("resource update may already be published; reconcile current state: {source}"),
        )
    } else {
        error(source.exit_code(), source)
    }
}
fn before(stop: &AtomicBool, deadline: Instant) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        return Err(error(130, "resource action interrupted"));
    }
    if Instant::now() >= deadline {
        return Err(error(75, "resource action deadline expired"));
    }
    Ok(())
}
fn parent() -> Result<()> {
    if std::env::var_os("OMS_HARNESS_CHILD").is_some_and(|value| value == "1")
        || std::env::var_os("OMS_HARNESS_DELEGATE_DEPTH")
            .is_some_and(|value| !value.is_empty() && value != "0")
    {
        return Err(error(2, "a harness child cannot mutate resource policy"));
    }
    Ok(())
}
fn policy(repo: &Path, selected: &Path) -> Result<(resources::Policy, Vec<u8>)> {
    let path = store::canonical_index(repo, Some(selected), false, false).map_err(store_error)?;
    let root = Root::open(repo).map_err(|_| error(2, "resource policy root unavailable"))?;
    let raw = root.read_manifest(&path, POLICY_BYTES)
        .map_err(|_| error(2, "resource policy must be an owned regular file inside the execution repository, at most 64 KiB"))?;
    Ok((resources::Policy::parse(&raw).map_err(store_error)?, raw))
}
fn status(state_repo: &Path, host: &str, stop: &AtomicBool) -> Result<Value> {
    let snapshot = resources::snapshot(state_repo, stop).map_err(store_error)?;
    let mut report = object([
        ("schema", number(1)),
        ("scope", string(SCOPE)),
        ("host_generation_sha256", string(host)),
        ("configured", b(snapshot.is_some())),
        ("active", b(false)),
        ("host_matches_policy", Value::Null),
        ("policy_sha256", Value::Null),
        ("policy", Value::Null),
        ("occupancy", Value::Null),
        ("snapshot_sha256", Value::Null),
        ("teams", Value::Array(vec![])),
        ("writes", Value::Array(vec![])),
    ]);
    if let Some(snapshot) = snapshot {
        report.set("snapshot_sha256", string(&snapshot.sha256))?;
        report.set(
            "teams",
            Value::Array(
                snapshot
                    .teams
                    .iter()
                    .map(|team| {
                        object([
                            ("id", string(&team.id)),
                            ("spec_sha256", string(&team.spec_sha256)),
                            ("root_owner", string(&team.root_owner)),
                            ("root_generation", string(&team.root_generation)),
                            ("revision", number(team.revision)),
                            ("active", b(team.active)),
                            ("execution_pending", b(team.execution_pending)),
                            ("candidate_pending", b(team.candidate_pending)),
                        ])
                    })
                    .collect(),
            ),
        )?;
        report.set(
            "writes",
            Value::Array(
                snapshot
                    .writes
                    .iter()
                    .map(|write| {
                        object([
                            ("operation_id", string(&write.operation_id)),
                            ("root_owner", string(&write.binding.root_owner)),
                            ("revision", number(write.revision)),
                            ("active", b(write.active)),
                            ("execution_pending", b(write.execution_pending)),
                            (
                                "call_ids",
                                Value::Array(write.call_ids.iter().map(string).collect()),
                            ),
                        ])
                    })
                    .collect(),
            ),
        )?;
        report.set("active", b(snapshot.active))?;
        report.set(
            "host_matches_policy",
            b(snapshot.policy.host_generation_sha256 == host),
        )?;
        report.set(
            "policy_sha256",
            string(snapshot.policy.sha256().map_err(store_error)?),
        )?;
        report.set(
            "policy",
            value::parse(&snapshot.policy.to_json().map_err(store_error)?)?,
        )?;
        report.set(
            "occupancy",
            object([
                ("teams", number(snapshot.occupancy.teams)),
                ("invocations", number(snapshot.occupancy.invocations)),
                ("open_processes", number(snapshot.occupancy.open_processes)),
                ("write_wip", number(snapshot.occupancy.write_wip)),
            ]),
        )?;
    }
    Ok(report)
}

pub(super) fn action(
    repo: &Path,
    state_repo: &Path,
    action: &ResourceAction,
    stop: &AtomicBool,
    control: &dyn oms_command_plan::Services,
) -> Result<Value> {
    // Root resolution occurs before this producer. This deadline bounds the
    // actual boot proof and mutation writer, not the whole public command.
    let deadline = Instant::now() + Duration::from_secs(10);
    before(stop, deadline)?;
    let mutation = !matches!(action, ResourceAction::Host | ResourceAction::Status);
    if mutation {
        parent()?;
    }
    let host = super::observed_host_generation_before(deadline, stop)?;
    let mut decision = None;
    let mut team_retirement = None;
    match action {
        ResourceAction::Host => {
            return Ok(object([
                ("schema", number(1)),
                ("scope", string(SCOPE)),
                ("host_generation_sha256", string(host)),
            ]));
        }
        ResourceAction::Status => {}
        ResourceAction::Activate { policy: selected } => {
            let (policy, captured) = policy(repo, selected)?;
            if policy.host_generation_sha256 != host {
                return Err(error(
                    75,
                    "resource policy does not match the actual host boot generation",
                ));
            }
            let expected = dispatch::read_snapshot(state_repo, stop).map_err(store_error)?;
            before(stop, deadline)?;
            resources::activate(state_repo, &policy, expected.as_deref(), stop, deadline)
                .map_err(mutation_error)?;
            let after = self::policy(repo, selected).map_err(|_| {
                error(
                    75,
                    "resource policy unavailable after activation; reconcile the published domain",
                )
            })?;
            if after.1 != captured {
                return Err(error(
                    75,
                    "resource policy changed after activation; reconcile the published domain",
                ));
            }
        }
        ResourceAction::Hold {
            expected_policy_sha256,
        } => {
            resources::hold(state_repo, expected_policy_sha256, stop, deadline)
                .map_err(mutation_error)?;
        }
        ResourceAction::Reconcile {
            policy: selected,
            expected_snapshot_sha256,
            reason,
        } => {
            decision = Some(retirement::reconcile(
                repo,
                state_repo,
                selected,
                expected_snapshot_sha256,
                reason,
                &host,
                stop,
                deadline,
            )?);
        }
        ResourceAction::RetireTeam { .. } | ResourceAction::DiscardWrite { .. } => {
            let context = oms_command_plan::Context::from_selected_state_before(
                &oms_command_plan::Request::new(oms_command_plan::Action::Status),
                repo,
                repo,
                state_repo,
                stop,
                deadline,
            )?;
            let plan = oms_command_plan::Plan::open(context, control, stop)?;
            decision = Some(retirement::retire(&plan, action, &host, deadline)?);
            if let ResourceAction::DiscardWrite { operation_id, .. } = action {
                let snapshot = resources::snapshot(state_repo, stop).map_err(store_error)?;
                if let Some(team) = snapshot
                    .as_ref()
                    .and_then(|snapshot| {
                        snapshot
                            .writes
                            .iter()
                            .find(|write| write.operation_id == *operation_id)
                    })
                    .and_then(|write| write.binding.team.as_ref())
                {
                    team_retirement = Some(
                        match team_withdrawn_before(
                            &plan.context,
                            &team.id,
                            &team.spec_sha256,
                            control,
                            stop,
                            deadline,
                        ) {
                            Ok(Some(value)) => value,
                            Ok(None) => object([("status", string("not_reserved"))]),
                            Err(error) => object([
                                ("status", string("unknown")),
                                ("reason", string(error.message)),
                            ]),
                        },
                    );
                }
            }
        }
    }
    before(stop, deadline)?;
    if super::observed_host_generation_before(deadline, stop)? != host {
        return Err(error(
            75,
            "resource host generation changed; reconcile current custody",
        ));
    }
    let mut report = status(state_repo, &host, stop)?;
    if let Some(decision) = decision {
        report.set("decision", decision)?;
    }
    if let Some(retirement) = team_retirement {
        report.set("team_retirement", retirement)?;
    }
    before(stop, deadline)?;
    Ok(report)
}

/// A withdrawal stops admission. Only independently drained custody can be
/// retired here; the original process owner remains responsible for cleanup.
pub(crate) fn team_withdrawn(
    context: &oms_command_plan::Context,
    team_id: &str,
    spec_sha256: &str,
    control: &dyn oms_command_plan::Services,
    stop: &AtomicBool,
) -> Result<Option<Value>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    team_withdrawn_before(context, team_id, spec_sha256, control, stop, deadline)
}

pub(crate) fn accepted_writes(
    repo: &Path,
    request: &oms_panel_core::results::AcceptRequest,
    record: &Value,
    control: &dyn oms_command_plan::Services,
    stop: &AtomicBool,
) -> Result<Option<Value>> {
    parent()?;
    if resources::snapshot(repo, stop)
        .map_err(store_error)?
        .is_none()
    {
        return Ok(None);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let context = oms_command_plan::Context::from_selected_state_before(
        &oms_command_plan::Request::new(oms_command_plan::Action::Status),
        &request.execution_repo,
        &request.execution_repo,
        repo,
        stop,
        deadline,
    )?;
    if context.panel_main_attempt != request.main_attempt_id
        || record.text("task_id") != request.task_id
    {
        return Err(error(
            75,
            "accepted write settlement belongs to another Main or task",
        ));
    }
    let plan = oms_command_plan::Plan::open(context, control, stop)?;
    retirement::accepted(&plan, record, &request.owner, deadline).map(Some)
}

fn team_withdrawn_before(
    context: &oms_command_plan::Context,
    team_id: &str,
    spec_sha256: &str,
    control: &dyn oms_command_plan::Services,
    stop: &AtomicBool,
    deadline: Instant,
) -> Result<Option<Value>> {
    parent()?;
    before(stop, deadline)?;
    let Some(snapshot) = resources::snapshot(&context.state_repo, stop).map_err(store_error)?
    else {
        return Ok(None);
    };
    let Some(slot) = snapshot
        .teams
        .iter()
        .find(|slot| slot.id == team_id && slot.spec_sha256 == spec_sha256)
    else {
        return Ok(None);
    };
    let plan = oms_command_plan::Plan::open(context.clone(), control, stop)?;
    // This is only a projection. The guarded retirement revalidates the complete
    // canonical contract before any mutation, with its bounded native read set.
    let current = value::parse(&plan.store.read(
        oms_command_plan::storage::ACTIVE,
        oms_command_plan::storage::MAX_JSON,
    )?)?;
    let record = current.get("teams").get(team_id);
    let versions = record.get("versions").array()?;
    let retained = versions
        .iter()
        .any(|version| version.text("sha256") == spec_sha256);
    let current = versions
        .last()
        .is_some_and(|version| version.text("sha256") == spec_sha256);
    if !retained || (current && record.text("phase") != "settled") {
        return Ok(Some(object([("status", string("contract_active"))])));
    }
    let mut result = object([
        ("team_id", string(team_id)),
        ("team_spec_sha256", string(spec_sha256)),
        ("execution_pending", b(slot.execution_pending)),
        ("candidate_pending", b(slot.candidate_pending)),
        (
            "status",
            string(if !slot.active { "retired" } else { "pending" }),
        ),
    ]);
    if slot.active && !slot.execution_pending && !slot.candidate_pending {
        let host = super::observed_host_generation_before(deadline, stop)?;
        let reference = retirement::retire(
            &plan,
            &ResourceAction::RetireTeam {
                team_id: team_id.into(),
                spec_sha256: spec_sha256.into(),
                expected_revision: slot.revision,
            },
            &host,
            deadline,
        )?;
        if super::observed_host_generation_before(deadline, stop)? != host {
            return Err(error(
                75,
                "resource retirement may already be published; host generation changed",
            ));
        }
        result.set("status", string("retired"))?;
        result.set("decision", reference)?;
    }
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;
    use std::sync::Arc;

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn resource_test_child() -> std::process::Command {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        for (key, _) in std::env::vars_os() {
            if key.as_encoded_bytes().starts_with(b"OMS_")
                || key.as_encoded_bytes().starts_with(b"TMUX")
            {
                child.env_remove(key);
            }
        }
        child
    }

    #[test]
    fn native_resource_cli_pins_host_policy_and_shared_state_without_main() {
        const NAME: &str = "services_runtime::resources::tests::native_resource_cli_pins_host_policy_and_shared_state_without_main";
        if let Some(repo) = std::env::var_os("OMS_RESOURCE_FIXTURE_REPO") {
            let repo = PathBuf::from(repo);
            let stop = Arc::new(AtomicBool::new(false));
            let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .parent()
                .unwrap();
            let services =
                super::super::RuntimeServices::with_overrides(&stop, source, vec![], None).unwrap();
            let words: Vec<String> =
                serde_json::from_str(&std::env::var("OMS_RESOURCE_FIXTURE_ARGS").unwrap()).unwrap();
            if words[0] == "accepted-writes" {
                accepted_write_child(&repo, source, &stop, &words[1], &words[2]);
                return;
            }
            let args = words.iter().map(OsString::from).collect::<Vec<_>>();
            let before = std::fs::read(repo.join(dispatch::REGISTRY)).unwrap();
            let result = oms_runtime::run(&args, &repo, source, &services, stop.as_ref());
            let expected: i32 = std::env::var("OMS_RESOURCE_FIXTURE_EXIT")
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(
                result.code,
                expected,
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            if expected != 0 {
                assert_eq!(
                    before,
                    std::fs::read(repo.join(dispatch::REGISTRY)).unwrap()
                );
            } else {
                let report = value::parse(&result.stdout).unwrap();
                assert_eq!(report.get("occupancy").get("teams").int().unwrap(), 0);
                assert_eq!(report.get("occupancy").get("write_wip").int().unwrap(), 0);
                if words[1] == "discard-write" {
                    assert_eq!(report.get("team_retirement").text("status"), "retired");
                }
            }
            return;
        }
        let Some(case) = std::env::var_os("OMS_RESOURCE_TEST_CASE") else {
            for case in ["parent", "strict", "child", "depth"] {
                let mut child = resource_test_child();
                child
                    .args(["--exact", NAME])
                    .env("OMS_RESOURCE_TEST_CASE", case);
                if case == "child" {
                    child.env("OMS_HARNESS_CHILD", "1");
                }
                if case == "depth" {
                    child.env("OMS_HARNESS_DELEGATE_DEPTH", "1");
                }
                assert!(child.status().unwrap().success(), "{case}");
            }
            return;
        };
        let mut root =
            Temp(std::env::temp_dir().join(format!("oms-resource-cli-{}", std::process::id())));
        std::fs::create_dir(&root.0).unwrap();
        std::fs::set_permissions(&root.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        root.0 = std::fs::canonicalize(&root.0).unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&root.0)
                .status()
                .unwrap()
                .success()
        );
        let nested = root.0.join("nested");
        std::fs::create_dir(&nested).unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let services =
            super::super::RuntimeServices::with_overrides(&flag, &root.0, vec![], None).unwrap();
        let run = |words: &[&str]| {
            let mut argv = vec![OsString::from("--repo"), root.0.as_os_str().to_owned()];
            argv.extend(words.iter().map(OsString::from));
            oms_runtime::run(&argv, &nested, &root.0, &services, flag.as_ref())
        };
        let host = run(&["resources", "host"]);
        assert_eq!(host.code, 0, "{}", String::from_utf8_lossy(&host.stderr));
        let host = value::parse(&host.stdout).unwrap();
        let status = run(&["resources", "status"]);
        assert_eq!(
            status.code,
            0,
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        assert!(
            !value::parse(&status.stdout)
                .unwrap()
                .get("configured")
                .truth()
        );
        assert!(
            !root.0.join(".oms").exists(),
            "observations create no state"
        );

        let policy = resources::Policy {
            domain: "fixture-domain".into(),
            epoch: "fixture-epoch".into(),
            host_generation_sha256: host.text("host_generation_sha256").into(),
            max_teams: 1,
            max_invocations: 1,
            max_open_processes: 1,
            max_write_wip: 1,
            reviewer_headroom: 0,
        };
        let selected = root.0.join("policy.json");
        std::fs::write(&selected, policy.to_json().unwrap()).unwrap();
        if case != "parent" && case != "strict" {
            assert_eq!(
                run(&["resources", "activate", "--policy", "../policy.json"]).code,
                2
            );
            assert_eq!(
                run(&[
                    "resources",
                    "hold",
                    "--expected-policy-sha256",
                    &"a".repeat(64)
                ])
                .code,
                2
            );
            assert!(
                action(
                    &root.0,
                    &root.0,
                    &ResourceAction::Activate { policy: selected },
                    flag.as_ref(),
                    &services.control,
                )
                .is_err()
            );
            assert!(!root.0.join(dispatch::REGISTRY).exists());
            return;
        }

        let mut wrong = policy.clone();
        wrong.host_generation_sha256 = "0".repeat(64);
        std::fs::write(&selected, wrong.to_json().unwrap()).unwrap();
        assert_eq!(
            run(&["resources", "activate", "--policy", "../policy.json"]).code,
            75
        );

        assert!(!root.0.join(dispatch::REGISTRY).exists());
        std::fs::write(&selected, policy.to_json().unwrap()).unwrap();
        let link = root.0.join("linked.json");
        symlink(&selected, &link).unwrap();
        assert_eq!(
            run(&["resources", "activate", "--policy", "../linked.json"]).code,
            2
        );
        std::fs::remove_file(&link).unwrap();
        std::fs::hard_link(&selected, &link).unwrap();
        assert_eq!(
            run(&["resources", "activate", "--policy", "../policy.json"]).code,
            2
        );
        std::fs::remove_file(link).unwrap();

        let activated = run(&["resources", "activate", "--policy", "../policy.json"]);
        assert_eq!(
            activated.code,
            0,
            "{}",
            String::from_utf8_lossy(&activated.stderr)
        );
        let activated = value::parse(&activated.stdout).unwrap();
        assert!(activated.get("active").truth() && activated.get("host_matches_policy").truth());
        assert_eq!(activated.text("policy_sha256"), policy.sha256().unwrap());
        assert!(
            !root.0.join(".oms/plan/tasks.json").exists(),
            "activation requires no enrolled Main"
        );
        let initial = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
        assert_eq!(
            run(&[
                "resources",
                "hold",
                "--expected-policy-sha256",
                &"a".repeat(64)
            ])
            .code,
            2
        );
        assert_eq!(
            std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
            initial
        );
        assert_eq!(
            run(&["resources", "activate", "--policy", "../policy.json"]).code,
            0
        );
        assert_eq!(
            std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
            initial
        );
        let held = run(&[
            "resources",
            "hold",
            "--expected-policy-sha256",
            &policy.sha256().unwrap(),
        ]);
        assert_eq!(held.code, 0, "{}", String::from_utf8_lossy(&held.stderr));
        assert!(!value::parse(&held.stdout).unwrap().get("active").truth());
        assert_eq!(
            run(&["resources", "activate", "--policy", "../policy.json"]).code,
            75
        );

        let held = value::parse(&held.stdout).unwrap();
        let mut next = policy.clone();
        next.epoch = "resumed-epoch".into();
        next.max_write_wip = 2;
        std::fs::write(&selected, next.to_json().unwrap()).unwrap();
        let resume = |snapshot: &str| {
            run(&[
                "resources",
                "reconcile",
                "--policy",
                "../policy.json",
                "--expected-snapshot-sha256",
                snapshot,
                "--reason",
                "resume drained work",
            ])
        };
        assert_eq!(resume(&"a".repeat(64)).code, 75);
        let resumed = resume(held.text("snapshot_sha256"));
        assert_eq!(
            resumed.code,
            0,
            "{}",
            String::from_utf8_lossy(&resumed.stderr)
        );
        let resumed = value::parse(&resumed.stdout).unwrap();
        assert!(resumed.get("active").truth());
        assert_eq!(resumed.text("policy_sha256"), next.sha256().unwrap());
        assert!(!resumed.get("decision").text("sha256").is_empty());
        assert_eq!(
            resume(held.text("snapshot_sha256")).code,
            75,
            "stale resume cannot replay over a new epoch"
        );

        let shared = root.0.join("shared-state");
        std::fs::create_dir(&shared).unwrap();
        let activated = action(
            &root.0,
            &shared,
            &ResourceAction::Activate {
                policy: selected.clone(),
            },
            flag.as_ref(),
            &services.control,
        )
        .unwrap();
        assert!(activated.get("active").truth());
        assert!(
            shared.join(dispatch::REGISTRY).exists(),
            "selected physical accounting state is authoritative"
        );
        let occupied = root.0.join("legacy-state");
        std::fs::create_dir(&occupied).unwrap();
        oms_command_telemetry::store::physical::begin(
            &occupied,
            oms_command_telemetry::store::usage::Identity {
                call_id: "call_legacy".into(),
                operation_id: "operation_legacy".into(),
                provider: "codex".into(),
                ..Default::default()
            },
            None,
            false,
            flag.as_ref(),
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        let history = std::fs::read(occupied.join(dispatch::REGISTRY)).unwrap();
        assert!(
            action(
                &root.0,
                &occupied,
                &ResourceAction::Activate { policy: selected },
                flag.as_ref(),
                &services.control,
            )
            .is_err()
        );
        assert_eq!(
            std::fs::read(occupied.join(dispatch::REGISTRY)).unwrap(),
            history
        );
        retirement_flow(&root.0, &services, &flag, &next, NAME);
    }

    // Extends the policy fixture through the public resource CLI with a real
    // native Main/Room and sealed local-process cleanup, without provider calls.
    fn retirement_flow(
        repo: &Path,
        services: &super::super::RuntimeServices<'_>,
        stop: &Arc<AtomicBool>,
        policy: &resources::Policy,
        test_name: &str,
    ) {
        use oms_command_operations::value::obj;
        use oms_command_operations::{StartRequest, append_lifecycle, create_attempt, new_event};
        use oms_command_peer::process::{Executor, Invocation, Native};
        use oms_command_plan::{Action, Context, Plan, Request, json};
        use oms_command_telemetry::store::{physical, usage};
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        std::fs::create_dir(repo.join("src")).unwrap();
        std::fs::write(repo.join("src/base"), b"base\n").unwrap();
        git(&["add", "src/base"]);
        git(&[
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "base",
        ]);
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let collab = crate::services_collab::CollabServices::new(stop, source).unwrap();
        let room = oms_command_room::Room::open(
            repo,
            oms_command_room::Session {
                agent: "codex".into(),
                ..Default::default()
            },
            &collab,
            stop,
            true,
            false,
        )
        .unwrap();
        room.create(
            Some("room-team"),
            "Resource retirement fixture",
            Some("task-a"),
            None,
            None,
        )
        .unwrap();
        let owner = create_attempt(
            repo,
            &StartRequest {
                provider: "codex".into(),
                tool: "panel-main".into(),
                refs: obj([
                    ("panel_room_id", "room-team".into()),
                    ("panel_role", "main".into()),
                ]),
                ..Default::default()
            },
            stop,
        )
        .unwrap();
        for state in ["starting", "working"] {
            append_lifecycle(
                repo,
                new_event(
                    &owner,
                    0usize.into(),
                    "attempt.state_changed",
                    obj([("to_state", state.into())]),
                )
                .unwrap(),
                stop,
            )
            .unwrap();
        }
        room.join("room-team", oms_command_room::Join::new(&owner, "codex"))
            .unwrap();
        let mut context = Context::from_selected_state_before(
            &Request::new(Action::Status),
            repo,
            repo,
            repo,
            stop,
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
        context.panel_main_attempt = owner.clone();
        context.participant = owner.clone();
        context.room_id = "room-team".into();
        let plan = Plan::open(context, &services.control, stop).unwrap();
        let call = |args: &[&str]| {
            plan.execute(
                &Request::parse(&args.iter().map(OsString::from).collect::<Vec<_>>()).unwrap(),
            )
        };
        call(&["init", "--goal", "bounded resource retirement"]).unwrap();
        call(&[
            "add",
            "--id",
            "task-a",
            "--title",
            "retire candidate",
            "--allowed",
            "src",
            "--verify",
            "true",
        ])
        .unwrap();
        let snapshot = plan.load().unwrap();
        let task = snapshot.plan.get("tasks").get("task-a");
        let (events, _) = oms_command_operations::load_projection(repo).unwrap();
        let generation = events
            .iter()
            .find(|event| {
                event.get("attempt_id").text() == Some(&owner)
                    && event.get("event_type").text() == Some("attempt.created")
            })
            .unwrap()
            .get("event_id")
            .text()
            .unwrap();
        let mut spec: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../oms-command-plan/tests/fixtures/team-spec.json"
        ))
        .unwrap();
        spec["root_owner"] = owner.clone().into();
        spec["root_owner_generation"] = generation.into();
        spec["plan_id"] = snapshot.plan.text("plan_id").into();
        spec["task_sha256"] = json::hash(task).unwrap().into();
        spec["objective_sha256"] = json::sha(b"bounded resource retirement").into();
        spec["criterion_sha256"] = oms_command_plan::team::criterion_digest(&snapshot.plan, task)
            .unwrap()
            .into();
        spec["base_sha"] = git(&["rev-parse", "HEAD"]).into();
        spec["policy_ref"] = "policy.json".into();
        let policy_hash = json::sha(std::fs::read(repo.join("policy.json")).unwrap());
        spec["policy_sha256"] = policy_hash.clone().into();
        for member in spec["members"].as_array_mut().unwrap() {
            member["root_owner"] = owner.clone().into();
            if member["role"] == "lead" {
                member["logical_parent"] = owner.clone().into();
            }
            if member["role"] == "worker" {
                member["access"] = "write".into();
            }
            member["route"]["policy_sha256"] = policy_hash.clone().into();
        }
        let register = |spec: &serde_json::Value| {
            std::fs::write(repo.join("team.json"), serde_json::to_vec(spec).unwrap()).unwrap();
            call(&["team-register", "--team-spec", "team.json"]).unwrap();
            let view = call(&["team-show", "--id", spec["id"].as_str().unwrap()]).unwrap();
            json::parse(&view.stdout)
                .unwrap()
                .get("history")
                .array()
                .unwrap()[0]
                .text("sha256")
                .to_owned()
        };
        let digest = register(&spec);
        let binding = resources::Binding {
            policy_sha256: policy.sha256().unwrap(),
            host_generation_sha256: policy.host_generation_sha256.clone(),
            root_owner: owner.clone(),
            root_generation: generation.into(),
            team: Some(resources::Team {
                id: "team-a".into(),
                spec_sha256: digest.clone(),
                member: "worker-a".into(),
                member_generation: 1,
            }),
            reviewer: false,
            persistent_session: false,
            cleanup_scopes: vec![
                oms_supervisor::process::Scope::ProcessGroup,
                oms_supervisor::process::Scope::WholeTree,
            ],
        };
        let deadline = || Instant::now() + Duration::from_secs(5);
        resources::reserve_team(repo, &binding, stop, deadline()).unwrap();
        assert!(matches!(
            physical::begin_bound_checked(
                repo,
                physical::Request {
                    identity: usage::Identity {
                        call_id: "call-resource".into(),
                        operation_id: "operation-resource".into(),
                        provider: "codex".into(),
                        task_id: Some("task-a".into()),
                        ..Default::default()
                    },
                    cumulative: None,
                    write: true,
                    campaign_manifest_sha256: None,
                },
                &binding,
                stop,
                deadline(),
                |_, _| Ok(())
            )
            .unwrap(),
            physical::Registration::New(_)
        ));
        let pending_usage = std::fs::read(repo.join(usage::RECEIPTS)).unwrap();
        let candidate = repo.join("src/candidate");
        std::fs::write(&candidate, b"unfinished candidate evidence\n").unwrap();
        let child = |words: &[&str], expected: i32, caller: &str| {
            let output = resource_test_child()
                .args(["--exact", test_name, "--nocapture"])
                .env("OMS_RESOURCE_FIXTURE_REPO", repo)
                .env(
                    "OMS_RESOURCE_FIXTURE_ARGS",
                    serde_json::to_string(words).unwrap(),
                )
                .env("OMS_RESOURCE_FIXTURE_EXIT", expected.to_string())
                .env("OMS_PANEL_MAIN_ATTEMPT", caller)
                .env("OMS_ROOM_ID", "room-team")
                .env("OMS_ROOM_PARTICIPANT", caller)
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let discard = [
            "resources",
            "discard-write",
            "--operation-id",
            "operation-resource",
            "--expected-revision",
            "1",
            "--reason",
            "candidate superseded",
        ];
        child(&discard, 75, &owner);
        let retire = [
            "resources",
            "retire-team",
            "--team-id",
            "team-a",
            "--team-spec-sha256",
            &digest,
            "--expected-revision",
            "1",
        ];
        child(&retire, 75, &owner);
        let tag = oms_supervisor::process::PhysicalCall::new("call-resource").unwrap();
        let done = Native
            .execute(
                Invocation {
                    argv: vec!["sh".into(), "-c".into(), "printf resource-fixture".into()],
                    cwd: repo.into(),
                    input: None,
                    environment: vec![],
                    remove_environment: vec![],
                    timeout: Duration::from_secs(5),
                    stall: None,
                    max_bytes: 1024,
                    merge: false,
                    physical_call: Some(tag.clone()),
                    launch_fence: None,
                    heartbeat: None,
                    stream: None,
                },
                stop,
            )
            .unwrap();
        assert_eq!(done.code, 0);
        let cancelled = call(&[
            "team-cancel",
            "--id",
            "team-a",
            "--expected-team-sha256",
            &digest,
            "--reason",
            "withdraw managed work",
        ])
        .unwrap();
        let cancelled = json::parse(&cancelled.stdout).unwrap();
        let pending = cancelled.get("team-a").get("resource_retirement");
        assert_eq!(pending.text("status"), "pending");
        assert!(
            pending.get("execution_pending").truth() && pending.get("candidate_pending").truth()
        );
        assert_eq!(
            resources::snapshot(repo, stop)
                .unwrap()
                .unwrap()
                .occupancy
                .teams,
            1
        );
        child(&retire, 2, &owner);
        resources::settle_execution(
            repo,
            &binding,
            &tag,
            done.owned_cleanup.as_ref().unwrap(),
            1,
            stop,
            deadline(),
        )
        .unwrap();
        let report = team_withdrawn(&plan.context, "team-a", &digest, &services.control, stop)
            .unwrap()
            .unwrap();
        assert_eq!(report.text("status"), "pending");
        assert!(
            !report.get("execution_pending").truth() && report.get("candidate_pending").truth()
        );
        child(&retire, 2, &owner);
        let mut successor = spec.clone();
        successor["generation"] = 2.into();
        successor["previous_sha256"] = digest.clone().into();
        std::fs::write(
            repo.join("team.json"),
            serde_json::to_vec(&successor).unwrap(),
        )
        .unwrap();
        call(&[
            "team-register",
            "--team-spec",
            "team.json",
            "--expected-team-sha256",
            &digest,
        ])
        .unwrap();
        child(&discard, 2, "foreign-main");
        child(&discard, 0, &owner);
        child(&retire, 0, &owner);
        let retired = std::fs::read(repo.join(dispatch::REGISTRY)).unwrap();
        child(&discard, 0, &owner);
        assert_eq!(
            retired,
            std::fs::read(repo.join(dispatch::REGISTRY)).unwrap(),
            "exact retry is idempotent"
        );
        let mut changed = discard;
        changed[7] = "different disposition";
        child(&changed, 2, &owner);
        assert_eq!(
            std::fs::read(&candidate).unwrap(),
            b"unfinished candidate evidence\n"
        );
        assert_eq!(
            std::fs::read(repo.join(usage::RECEIPTS)).unwrap(),
            pending_usage,
            "resource release cannot erase unknown usage"
        );
        spec["id"] = "team-b".into();
        let second = register(&spec);
        let mut second_binding = binding;
        second_binding.team.as_mut().unwrap().id = "team-b".into();
        second_binding.team.as_mut().unwrap().spec_sha256 = second.clone();
        resources::reserve_team(repo, &second_binding, stop, deadline()).unwrap();
        let cancelled = call(&[
            "team-cancel",
            "--id",
            "team-b",
            "--expected-team-sha256",
            &second,
            "--reason",
            "withdraw before first launch",
        ])
        .unwrap();
        assert_eq!(
            json::parse(&cancelled.stdout)
                .unwrap()
                .get("team-b")
                .get("resource_retirement")
                .text("status"),
            "retired"
        );
        assert_eq!(
            resources::snapshot(repo, stop).unwrap().unwrap().occupancy,
            resources::Occupancy::default()
        );
        accepted_write_flow(&plan, &second_binding, stop, test_name);
    }

    // Exercise the real review producer, Panel landing and resource retirement
    // in the same canonical Plan and Room, with only the reviewer stubbed.
    fn accepted_write_flow(
        plan: &oms_command_plan::Plan<'_>,
        binding: &resources::Binding,
        stop: &Arc<AtomicBool>,
        test_name: &str,
    ) {
        use oms_command_operations::{
            StartRequest, append_lifecycle, create_attempt, new_event, value::obj,
        };
        use oms_command_peer::process::{Executor, Invocation, Native};
        use oms_command_plan::{Action, DelegateBinding, Request, json};
        use oms_command_telemetry::store::{physical, usage};
        use serde_json::json as j;
        let repo = &plan.context.state_repo;
        let deadline = || Instant::now() + Duration::from_secs(10);
        let task_id = "accepted-native";
        let strict = std::env::var("OMS_RESOURCE_TEST_CASE").as_deref() == Ok("strict");
        let path = "src/base";
        let base = plan.git().text(&["rev-parse", "HEAD"]).unwrap();
        std::fs::write(
            repo.join(".git/info/exclude"),
            b"/.oms/\n/policy.json\n/team.json\n/linked.json\n/shared-state/\n/legacy-state/\n/src/candidate\n",
        )
        .unwrap();
        let mut add = Request::new(Action::Add)
            .with("id", task_id)
            .with("title", "accepted write")
            .with("allowed", path);
        add = if strict {
            add.with("verify", "test -f src/base")
                .flag("allow-verifier-change")
        } else {
            add.with("verify", "true")
        };
        plan.execute(&add).unwrap();
        if strict {
            let path = repo.join(oms_command_plan::storage::ACTIVE);
            let mut plan = json::parse(&std::fs::read(&path).unwrap()).unwrap();
            let mut tasks = plan.get("tasks").clone();
            let mut task = tasks.get(task_id).clone();
            task.set(
                "candidate_review_requirement",
                oms_command_plan::candidate_review::CandidateReviewRequirement::gate(
                    &"d".repeat(64),
                )
                .unwrap()
                .value(),
            )
            .unwrap();
            tasks.set(task_id, task).unwrap();
            plan.set("tasks", tasks).unwrap();
            std::fs::write(path, json::encoded(&plan).unwrap()).unwrap();
        }
        plan.execute(
            &Request::new(Action::Claim)
                .with("id", task_id)
                .with("provider", "codex"),
        )
        .unwrap();
        let snapshot = plan.load().unwrap();
        let task = snapshot.task(task_id).unwrap();
        let lease = task.text("lease_id");
        let claim = DelegateBinding::parse(&serde_json::to_vec(&j!({
            "schema":1,"plan_id":snapshot.plan.text("plan_id"),"task_id":task_id,"lease_id":lease,
            "lease_epoch":task.get("lease_epoch").int().unwrap() as u64,
            "task_sha256":json::hash(task).unwrap(),"base_sha":base
        })).unwrap()).unwrap();
        let running = plan
            .execute_bound_task(
                &Request::new(Action::Start)
                    .with("id", task_id)
                    .with("lease-id", lease),
                &claim,
                None,
            )
            .unwrap();
        let attempt = create_attempt(
            repo,
            &StartRequest {
                provider: "codex".into(),
                tool: "peer-delegate".into(),
                task_id: task_id.into(),
                parent_attempt_id: binding.root_owner.clone(),
                refs: obj([
                    ("panel_role", "worker".into()),
                    ("panel_access", "write".into()),
                    ("panel_lease_id", lease.into()),
                    ("panel_room_id", plan.context.room_id.as_str().into()),
                    ("panel_room_participant", "candidate-worker".into()),
                ]),
                ..Default::default()
            },
            stop,
        )
        .unwrap();
        for state in ["starting", "working", "review", "done"] {
            append_lifecycle(
                repo,
                new_event(
                    &attempt,
                    0usize.into(),
                    "attempt.state_changed",
                    obj([("to_state", state.into())]),
                )
                .unwrap(),
                stop,
            )
            .unwrap();
        }
        let room = oms_command_room::Room::open(
            repo,
            oms_command_room::Session {
                agent: "codex".into(),
                ..Default::default()
            },
            &oms_command_room::LocalServices,
            stop,
            true,
            false,
        )
        .unwrap();
        let mut member = oms_command_room::Join::new("candidate-worker", "codex");
        member.role = "worker".into();
        member.parent = Some(binding.root_owner.clone());
        member.owns = vec![path.into()];
        room.join(&plan.context.room_id, member).unwrap();
        let (patch, _) = plan.store.immutable(".oms/artifacts/accepted-fixture",
            b"diff --git a/src/base b/src/base\n--- a/src/base\n+++ b/src/base\n@@ -1 +1 @@\n-base\n+after\n",
            ".patch", 1024 * 1024).unwrap();
        let (artifact, _) = plan
            .store
            .immutable(
                ".oms/artifacts/accepted-fixture",
                b"Native candidate result\n",
                ".md",
                4096,
            )
            .unwrap();
        let operation = "operation-accepted-native";
        let candidate = j!({
            "schema":1,"kind":"delegate","event_id":"candidate-native","attempt_id":attempt,
            "operation_id":operation,"task_id":task_id,"provider":"codex","model":"gpt-fixture",
            "state":"review","exit":0,"verify_exit":0,"verification":"passed","no_change":false,
            "plan_binding": serde_json::from_slice::<serde_json::Value>(&claim.encode().unwrap()).unwrap(),
            "base_sha":base,"patch":patch.text("path"),"patch_sha256":patch.text("sha256"),
            "artifact":artifact.text("path"),"artifact_sha256":artifact.text("sha256")
        });
        let candidate = json::parse(&serde_json::to_vec(&candidate).unwrap()).unwrap();
        plan.store
            .append(".oms/artifacts/index.jsonl", &candidate)
            .unwrap();
        plan.execute_bound_task(
            &Request::new(Action::Review)
                .with("id", task_id)
                .with("lease-id", lease)
                .with("artifact", artifact.text("path"))
                .with("patch", patch.text("path")),
            &running,
            Some(&candidate),
        )
        .unwrap();
        let bin = repo.join(".oms/fixture-bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join("agy"), br#"#!/bin/sh
set -eu
grep -qx after src/base
verdict=pass
[ ! -e "$(dirname "$0")/blocking-review" ] || verdict=fail
printf '{"status":"SUCCESS","conversation_id":"fixture-review","response":"Reviewed.\\nGATE: %s"}\n' "$verdict"
"#).unwrap();
        std::fs::set_permissions(bin.join("agy"), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        )))
        .unwrap();
        assert_eq!(
            plan.git()
                .text(&["status", "--porcelain", "--untracked-files=all"])
                .unwrap(),
            ""
        );
        let child = |mode: &str| {
            let out = resource_test_child()
                .args(["--exact", test_name, "--nocapture"])
                .env("PATH", &path)
                .env("XDG_STATE_HOME", repo.join(".oms/fixture-state"))
                .env("OMS_CAPABILITY_DIR", repo.join(".oms/fixture-capabilities"))
                .env("XDG_STATE_HOME", repo.join(".oms/fixture-state"))
                .env("OMS_RESOURCE_FIXTURE_REPO", repo)
                .env(
                    "OMS_RESOURCE_FIXTURE_ARGS",
                    serde_json::to_string(&["accepted-writes", task_id, mode]).unwrap(),
                )
                .env("OMS_PANEL_MAIN_ATTEMPT", &binding.root_owner)
                .env("OMS_ROOM_ID", &plan.context.room_id)
                .env("OMS_ROOM_PARTICIPANT", &binding.root_owner)
                .env(
                    "OMS_DELEGATE_WORKTREE_ROOT",
                    repo.join(".oms/fixture-worktrees"),
                )
                .env("GIT_AUTHOR_NAME", "Fixture")
                .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
                .env("GIT_COMMITTER_NAME", "Fixture")
                .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
                .current_dir(repo)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
        };
        child("review");
        let mut binding = binding.clone();
        binding.team = None;
        let call_id = "call-accepted-native";
        physical::begin_bound_checked(
            repo,
            physical::Request {
                identity: usage::Identity {
                    call_id: call_id.into(),
                    operation_id: operation.into(),
                    provider: "codex".into(),
                    task_id: Some(task_id.into()),
                    attempt_id: Some(attempt),
                    ..Default::default()
                },
                cumulative: None,
                write: true,
                campaign_manifest_sha256: None,
            },
            &binding,
            stop,
            deadline(),
            |_, _| Ok(()),
        )
        .unwrap();
        let tag = oms_supervisor::process::PhysicalCall::new(call_id).unwrap();
        let done = Native
            .execute(
                Invocation {
                    argv: vec!["sh".into(), "-c".into(), "true".into()],
                    cwd: repo.clone(),
                    input: None,
                    environment: vec![],
                    remove_environment: vec![],
                    timeout: Duration::from_secs(10),
                    stall: None,
                    max_bytes: 1024,
                    merge: false,
                    physical_call: Some(tag.clone()),
                    launch_fence: None,
                    heartbeat: None,
                    stream: None,
                },
                stop,
            )
            .unwrap();
        assert_eq!(done.code, 0);
        let unknown_usage = std::fs::read(repo.join(usage::RECEIPTS)).unwrap();
        child("accept");
        let state = plan.load().unwrap();
        let accepted = state.task(task_id).unwrap();
        assert_eq!(accepted.text("state"), "review");
        assert_eq!(accepted.text("review_lease_id"), lease);
        assert_eq!(
            accepted
                .get("panel_accept")
                .get("review_gate")
                .get("proof")
                .text("disposition"),
            "pass"
        );
        assert_eq!(
            resources::snapshot(repo, stop)
                .unwrap()
                .unwrap()
                .occupancy
                .write_wip,
            1
        );
        let cleanup = done.owned_cleanup.unwrap();
        resources::settle_execution(repo, &binding, &tag, &cleanup, 1, stop, deadline()).unwrap();
        child("retirement");
        assert_eq!(
            resources::snapshot(repo, stop).unwrap().unwrap().occupancy,
            resources::Occupancy::default()
        );
        let retired = std::fs::read(repo.join(dispatch::REGISTRY)).unwrap();
        child("retry");
        assert_eq!(
            retired,
            std::fs::read(repo.join(dispatch::REGISTRY)).unwrap()
        );
        assert_eq!(
            unknown_usage,
            std::fs::read(repo.join(usage::RECEIPTS)).unwrap()
        );
        child("finalize");
        if strict {
            let snapshot = plan.load().unwrap();
            assert!(snapshot.verified_done(snapshot.task(task_id).unwrap()));
        }
    }

    fn accepted_write_child(
        repo: &Path,
        source: &Path,
        stop: &Arc<AtomicBool>,
        task: &str,
        mode: &str,
    ) {
        use oms_command_plan::json;
        use oms_command_plan::services as plan_services;
        use oms_command_telemetry::store::{AppendArtifactRequest, append_artifact_index};
        use oms_panel_core::{
            CommandOutput, NativeCommand, PeerExecutor, Services, results,
            services::{ExecutionRequest, WorkspaceGroupResolver},
        };
        use serde_json::json as j;
        use std::cell::Cell;

        struct AcceptanceHost<'a, 'host> {
            native: &'a crate::services_collab::CollabServices<'host>,
            plan: &'a dyn oms_command_plan::Services,
            plan_path: PathBuf,
            fail_plan: Cell<bool>,
            fail_retirement: Cell<bool>,
            plan_writes: Cell<usize>,
            land_calls: Cell<usize>,
            publication_calls: Cell<usize>,
            swap_artifacts: Cell<bool>,
        }
        impl PeerExecutor for AcceptanceHost<'_, '_> {
            fn execute(
                &self,
                request: &ExecutionRequest,
                stop: &AtomicBool,
            ) -> oms_panel_core::Result<CommandOutput> {
                self.native.execute(request, stop)
            }
        }
        impl Services for AcceptanceHost<'_, '_> {
            fn candidate_plan_services(&self) -> &dyn oms_command_plan::Services {
                self
            }
            fn workspace_group_resolver(&self) -> Option<WorkspaceGroupResolver> {
                self.native.workspace_group_resolver()
            }
            fn command(
                &self,
                command: NativeCommand,
                repo: &Path,
                args: &[OsString],
                stop: &AtomicBool,
            ) -> oms_panel_core::Result<CommandOutput> {
                if command == NativeCommand::Land {
                    self.land_calls.set(self.land_calls.get() + 1);
                }
                self.native.command(command, repo, args, stop)
            }
            fn accepted_writes(
                &self,
                repo: &Path,
                request: &results::AcceptRequest,
                record: &serde_json::Value,
                stop: &AtomicBool,
            ) -> oms_panel_core::Result<Option<serde_json::Value>> {
                if self.fail_retirement.replace(false) {
                    return Err(oms_panel_core::Error::new("fixture retirement interrupted"));
                }
                self.native.accepted_writes(repo, request, record, stop)
            }
            fn publication_receipt(
                &self,
                repo: &Path,
                execution: &Path,
                commit: &str,
                digest: &str,
                stop: &AtomicBool,
            ) -> oms_panel_core::Result<Vec<u8>> {
                let receipt = self
                    .native
                    .publication_receipt(repo, execution, commit, digest, stop)?;
                let call = self.publication_calls.get() + 1;
                self.publication_calls.set(call);
                if call == 2 && self.swap_artifacts.replace(false) {
                    let artifacts = repo.join(".oms/artifacts");
                    std::fs::rename(&artifacts, repo.join(".oms/artifacts-before-swap")).unwrap();
                    std::fs::create_dir(&artifacts).unwrap();
                }
                Ok(receipt)
            }
        }
        impl oms_command_plan::Services for AcceptanceHost<'_, '_> {
            fn group_membership_resolver(&self) -> Option<plan_services::GroupResolver> {
                self.plan.group_membership_resolver()
            }
            fn group_membership_before(
                &self,
                gid: u32,
                deadline: Instant,
                stop: &AtomicBool,
            ) -> oms_command_plan::Result<plan_services::GroupMembership> {
                self.plan.group_membership_before(gid, deadline, stop)
            }
            fn publication_product(
                &self,
                repo: &Path,
                commit: &str,
                record: &json::Value,
                patch: &[u8],
            ) -> oms_command_plan::Result<plan_services::PublicationProduct> {
                self.plan.publication_product(repo, commit, record, patch)
            }
            fn lifecycle_writer(
                &self,
                repo: &Path,
            ) -> oms_command_plan::Result<Box<dyn plan_services::LifecycleGuard + '_>> {
                self.plan_writes.set(self.plan_writes.get() + 1);
                self.plan.lifecycle_writer(repo)
            }
            fn project_lifecycle(
                &self,
                raw: &[u8],
            ) -> oms_command_plan::Result<plan_services::ProjectedLifecycle> {
                if self.plan_writes.get() > 0 && self.fail_plan.replace(false) {
                    // The guarded writer already loaded the Plan. A byte-level
                    // stale write should fail CAS even when the task is identical.
                    use std::io::Write;
                    std::fs::OpenOptions::new()
                        .append(true)
                        .open(&self.plan_path)
                        .unwrap()
                        .write_all(b"\n")
                        .unwrap();
                }
                self.plan.project_lifecycle(raw)
            }
            fn project_room(
                &self,
                room: &str,
                raw: &[u8],
            ) -> oms_command_plan::Result<plan_services::ProjectedRoom> {
                self.plan.project_room(room, raw)
            }
        }
        let collab = crate::services_collab::CollabServices::new(stop, source).unwrap();
        #[cfg(target_os = "linux")]
        let collab = collab.with_supervise_worker(vec![
            "/bin/sh".into(),
            "-c".into(),
            "export OMS_SUPERVISE_TEST_CHILD=1; exec 3>&1 1>/dev/null; exec \"$@\"".into(),
            "sh".into(),
            std::env::current_exe().unwrap().into(),
            "services_collab::tests::supervise_worker_child_entry".into(),
            "--exact".into(),
            "--nocapture".into(),
            "--test-threads=1".into(),
        ]);
        let source_plan = collab.candidate_plan_services();
        let host = AcceptanceHost {
            native: &collab,
            plan: source_plan,
            plan_path: repo.join(oms_command_plan::storage::ACTIVE),
            fail_plan: Cell::new(mode == "accept"),
            fail_retirement: Cell::new(mode == "retirement"),
            plan_writes: Cell::new(0),
            land_calls: Cell::new(0),
            publication_calls: Cell::new(0),
            swap_artifacts: Cell::new(false),
        };
        let context = oms_command_plan::Context::from_selected_state_before(
            &oms_command_plan::Request::new(oms_command_plan::Action::Status),
            repo,
            repo,
            repo,
            stop,
            Instant::now() + Duration::from_secs(10),
        )
        .unwrap();
        let plan = oms_command_plan::Plan::open(context, source_plan, stop).unwrap();
        let rows = results::index_rows(repo).unwrap();
        let candidate = rows
            .iter()
            .find(|row| row["event_id"] == "candidate-native")
            .unwrap();
        let field = |key| candidate[key].as_str().unwrap();
        let original_task = plan.load().unwrap().task(task).unwrap().clone();
        let request = results::AcceptRequest {
            owner: "codex".into(),
            task_id: task.into(),
            main_attempt_id: plan.context.panel_main_attempt.clone(),
            message: "fixture accepted candidate".into(),
            verify: original_task.text("verify").into(),
            execution_repo: repo.into(),
            expected_patch_sha256: Some(field("patch_sha256").into()),
            allow_verifier_change: false,
            allow_floor_change: None,
        };
        let index = repo.join(".oms/artifacts/index.jsonl");
        let accept_request =
            |request: &results::AcceptRequest| results::accept_native(repo, request, &host, stop);
        let recover_request =
            |request: &results::AcceptRequest| results::recover_accept(repo, request, &host, stop);
        let accept = || accept_request(&request);
        let recovery = || recover_request(&request);
        let write_rows = |rows: &[serde_json::Value]| {
            let mut encoded = Vec::new();
            for row in rows {
                serde_json::to_writer(&mut encoded, row).unwrap();
                encoded.push(b'\n');
            }
            std::fs::write(&index, encoded).unwrap();
        };
        let append_outcome = |review: &serde_json::Value| {
            append_artifact_index(
                repo,
                &AppendArtifactRequest {
                    kind: "review-outcome".into(),
                    provider: "local".into(),
                    task_id: Some(task.into()),
                    inherit_env: false,
                    env_overrides: [("OMS_INDEX_REVIEW_OUTCOME_JSON".into(), review.to_string())]
                        .into(),
                    ..Default::default()
                },
                stop,
            )
            .unwrap()
        };
        if mode == "finalize" && original_task.opt("candidate_review_requirement").is_some() {
            use std::io::Write;
            let accepted = original_task.get("panel_accept");
            let commit = accepted.text("commit");
            plan.git()
                .run(&["update-ref", "refs/remotes/fixture/main", commit])
                .unwrap();
            let mut checksum = std::process::Command::new("cksum")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            checksum
                .stdin
                .take()
                .unwrap()
                .write_all(repo.as_os_str().as_encoded_bytes())
                .unwrap();
            let checksum = checksum.wait_with_output().unwrap();
            assert!(checksum.status.success());
            let tag = String::from_utf8(checksum.stdout).unwrap();
            let mut words = tag.split_whitespace();
            let receipt_dir = repo
                .join(".oms/fixture-state/oh-my-setting/land")
                .join(format!(
                    "{}-{}-{}",
                    repo.file_name().unwrap().to_str().unwrap(),
                    words.next().unwrap(),
                    words.next().unwrap()
                ));
            std::fs::create_dir_all(&receipt_dir).unwrap();
            std::fs::write(
                receipt_dir.join(format!("{commit}-fixture.json")),
                j!({
                    "schema":1, "sha":commit, "state":"passed", "remote":"fixture", "target":"main",
                    "gate":{"rc":0}, "push":{"rc":0,"moved":1,"base":field("base_sha")},
                    "ci":{"conclusion":"success"}
                })
                .to_string(),
            )
            .unwrap();
            let summary = repo.join(".oms/accepted-summary.md");
            std::fs::write(&summary, "Candidate accepted and published.\n").unwrap();
            let request = results::FinalizeRequest {
                owner: request.owner,
                task_id: task.into(),
                main_attempt_id: request.main_attempt_id,
                summary_file: summary,
                outcome: "accepted".into(),
                verify: Some(request.verify),
                verify_timeout: Duration::from_secs(10),
                execution_repo: repo.into(),
                evidence: vec![accepted.get("review_gate").get("proof").text("path").into()],
                notify: false,
                landed_commit: Some(commit.into()),
            };
            results::finalize(repo, &request, &collab, stop).unwrap();
            let done = plan.load().unwrap();
            let task = done.task(task).unwrap();
            assert!(done.verified_done(task));
            assert!(json::hex(
                task.text("candidate_review_completion_sha256"),
                64
            ));
            let proof = repo.join(
                task.get("candidate_review_acceptance")
                    .get("proof")
                    .text("path"),
            );
            let proof_bytes = std::fs::read(&proof).unwrap();
            let index_bytes = std::fs::read(&index).unwrap();
            std::fs::remove_file(&index).unwrap();
            assert!(plan.load().unwrap().verified_done(task));
            std::fs::write(&index, index_bytes).unwrap();
            std::fs::remove_file(&proof).unwrap();
            assert!(!plan.load().unwrap().verified_done(task));
            std::os::unix::fs::symlink(&index, &proof).unwrap();
            assert!(
                plan.load()
                    .err()
                    .unwrap()
                    .message
                    .contains("cannot read candidate review completion proof")
            );
            std::fs::remove_file(&proof).unwrap();
            std::fs::write(&proof, proof_bytes).unwrap();
            return;
        }
        if mode == "review" {
            let before = std::fs::read(&index).unwrap();
            append_outcome(
                &j!({"candidate":{"event_id":field("event_id"),"patch_sha256":field("patch_sha256")},
                "gate_verify_exit":0,"seats":[{"verdict":"pass"}]}),
            );
            let err = accept().unwrap_err();
            assert!(err.message.contains("immutable proof reference"), "{err}");
            assert!(!err.publication_uncertain);
            assert_eq!(
                plan.git().text(&["rev-parse", "HEAD"]).unwrap(),
                field("base_sha")
            );
            std::fs::write(&index, &before).unwrap();
            let argv = [
                "--repo",
                repo.to_str().unwrap(),
                "--task-id",
                task,
                "--providers",
                "antigravity:model=gemini-4-carbon",
                "--gate",
                "--verify",
                &request.verify,
                "--prompt",
                "Review retained candidate",
                "--candidate-patch",
                field("patch"),
                "--candidate-sha256",
                field("patch_sha256"),
                "--candidate-base",
                field("base_sha"),
            ];
            let review = || {
                collab
                    .command(NativeCommand::Review, repo, &argv.map(OsString::from), stop)
                    .unwrap()
            };
            let marker = repo.join(".oms/fixture-bin/blocking-review");
            std::fs::write(&marker, b"blocking review fixture").unwrap();
            let output = review();
            std::fs::remove_file(marker).unwrap();
            assert_eq!(
                output.code,
                1,
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let err = accept().unwrap_err();
            assert!(err.message.contains("passing review gate"), "{err}");
            assert!(!err.publication_uncertain);
            assert_eq!((host.plan_writes.get(), host.land_calls.get()), (0, 0));
            std::fs::write(&index, &before).unwrap();
            let output = review();
            let rows = results::index_rows(repo).unwrap();
            assert_eq!(
                output.code,
                0,
                "{}{} {:?}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
                rows.iter()
                    .rev()
                    .find(|row| row["kind"] == "review")
                    .and_then(|row| row["artifact"].as_str())
                    .and_then(|path| std::fs::read_to_string(repo.join(path)).ok())
            );
            let outcome = rows
                .iter()
                .find(|row| row["kind"] == "review-outcome")
                .unwrap();
            let indexed = std::fs::read(&index).unwrap();
            append_outcome(&outcome["review"]);
            let err = accept().unwrap_err();
            assert!(
                err.message.contains("belongs to another run or outcome"),
                "{err}"
            );
            assert!(!err.publication_uncertain);
            std::fs::write(&index, indexed).unwrap();
            return;
        }
        if mode == "accept" {
            let prior_plan = std::fs::read(&host.plan_path).unwrap();
            let mut restricted: serde_json::Value = serde_json::from_slice(&prior_plan).unwrap();
            restricted["tasks"][task]["allowed_paths"] = j!(["src/unrelated"]);
            std::fs::write(&host.plan_path, serde_json::to_vec(&restricted).unwrap()).unwrap();
            let error = accept().unwrap_err();
            assert!(error.message.contains("outside its Plan scope"), "{error}");
            assert!(!error.publication_uncertain);
            assert_eq!((host.plan_writes.get(), host.land_calls.get()), (0, 0));
            assert_eq!(
                plan.git().text(&["rev-parse", "HEAD"]).unwrap(),
                field("base_sha")
            );
            std::fs::write(&host.plan_path, &prior_plan).unwrap();

            let error = accept().unwrap_err();
            assert!(error.publication_uncertain, "{error}");
            assert!(error.message.contains("plan review"), "{error}");
            assert!(
                !host.fail_plan.get(),
                "the guarded Plan write was not reached"
            );
            let mut drift = prior_plan.clone();
            drift.push(b'\n');
            assert_eq!(std::fs::read(&host.plan_path).unwrap(), drift);
            std::fs::write(&host.plan_path, prior_plan).unwrap();
            let head = plan.git().text(&["rev-parse", "HEAD"]).unwrap();
            assert_ne!(head, field("base_sha"));
            let calls = || (host.plan_writes.get(), host.land_calls.get());
            assert_eq!(calls(), (1, 1));
            let error = accept().unwrap_err();
            assert!(
                error.message.contains("requires recorded acceptance"),
                "{error}"
            );
            assert_eq!(calls(), (1, 1));
            assert_eq!(plan.git().text(&["rev-parse", "HEAD"]).unwrap(), head);

            let recovery_path = repo.join(format!(
                ".oms/panel/acceptances/{task}-{}.json",
                request.expected_patch_sha256.as_deref().unwrap()
            ));
            let saved = std::fs::read(&recovery_path).unwrap();
            let mut forged: serde_json::Value = serde_json::from_slice(&saved).unwrap();
            forged["snapshot"]["review_gate"]["event_id"] = "forged-review-event".into();
            std::fs::write(&recovery_path, serde_json::to_vec(&forged).unwrap()).unwrap();
            let error = recovery().unwrap_err();
            assert!(
                error.message.contains("authority changed before recovery"),
                "{error}"
            );
            assert_eq!(calls(), (1, 1));
            std::fs::write(&recovery_path, &saved).unwrap();

            let result = recovery().unwrap();
            assert_eq!(result["sha"], head);
            assert_eq!(calls(), (2, 1));
            let retry = accept().unwrap();
            assert_eq!(retry["sha"], head);
            assert_eq!(retry["settlement_only"], true);
            assert_eq!(calls(), (2, 1));
            assert_eq!(result["resource_retirement"]["status"], "pending");
            assert_ne!(result["sha"], field("base_sha"));

            let mut wrong = request.clone();
            wrong.verify = "false".into();
            for invalid in [
                wrong,
                results::AcceptRequest {
                    expected_patch_sha256: Some("0".repeat(64)),
                    ..request.clone()
                },
                results::AcceptRequest {
                    expected_patch_sha256: None,
                    ..request.clone()
                },
            ] {
                assert!(!accept_request(&invalid).unwrap_err().publication_uncertain);
                assert!(!recover_request(&invalid).unwrap_err().publication_uncertain);
            }
            let recorded = std::fs::read(&recovery_path).unwrap();
            let mut forged: serde_json::Value = serde_json::from_slice(&recorded).unwrap();
            forged["base"] = head.clone().into();
            std::fs::write(&recovery_path, serde_json::to_vec(&forged).unwrap()).unwrap();
            assert!(accept().is_err());
            assert!(recovery().is_err());
            std::fs::write(&recovery_path, recorded).unwrap();

            let prior_index = std::fs::read(&index).unwrap();
            let mut rows = results::index_rows(repo).unwrap();
            let count = rows.len();
            rows.retain(|row| {
                row["kind"] != "patch-land" || row["patch_sha256"] != field("patch_sha256")
            });
            assert_eq!(rows.len() + 1, count);
            write_rows(&rows);
            let error = accept().unwrap_err();
            assert!(
                error.message.contains("unique native landing evidence"),
                "{error}"
            );
            assert!(!error.publication_uncertain);
            std::fs::write(&index, prior_index).unwrap();
            assert_eq!(calls(), (2, 1));
            assert_eq!(plan.git().text(&["rev-parse", "HEAD"]).unwrap(), head);
        } else if mode != "finalize" {
            if mode == "retirement" {
                let registry = std::fs::read(repo.join(dispatch::REGISTRY)).unwrap();
                let unknown = accept().unwrap();
                assert_eq!(unknown["settlement_only"], true);
                assert_eq!(unknown["resource_retirement"]["status"], "unknown");
                assert_eq!(
                    registry,
                    std::fs::read(repo.join(dispatch::REGISTRY)).unwrap()
                );
            }
            let result = accept().unwrap();
            assert_eq!(result["settlement_only"], true);
            assert_eq!(result["resource_retirement"]["status"], "retired");
            assert_eq!((host.plan_writes.get(), host.land_calls.get()), (0, 0));
        }
        let state = plan.load().unwrap();
        let accepted = state.task(task).unwrap();
        assert_eq!(
            accepted.get("delegate_result"),
            original_task.get("delegate_result")
        );
        assert_eq!(
            accepted.get("lease_epoch"),
            original_task.get("lease_epoch")
        );
        let record = accepted.get("panel_accept");
        let gate = record.get("review_gate");
        let record_json = serde_json::from_slice(&json::encoded(record).unwrap()).unwrap();
        let proof_path = repo.join(gate.get("proof").text("path"));
        let proof = json::parse(&std::fs::read(&proof_path).unwrap()).unwrap();
        let report_path = repo.join(proof.get("verifier").get("artifact").text("path"));
        let finalize = results::FinalizeRequest {
            owner: request.owner.clone(),
            task_id: task.into(),
            main_attempt_id: request.main_attempt_id.clone(),
            summary_file: repo.join(".oms/accepted-summary.md"),
            outcome: "accepted".into(),
            verify: Some(request.verify.clone()),
            verify_timeout: Duration::from_secs(10),
            execution_repo: repo.into(),
            evidence: vec![],
            notify: false,
            landed_commit: Some(record.text("commit").into()),
        };
        if mode == "finalize" {
            let commit = record.text("commit");
            let mut checksum = std::process::Command::new("cksum")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            std::io::Write::write_all(
                checksum.stdin.take().as_mut().unwrap(),
                repo.as_os_str().as_encoded_bytes(),
            )
            .unwrap();
            let checksum = checksum.wait_with_output().unwrap();
            assert!(checksum.status.success());
            let suffix = String::from_utf8(checksum.stdout).unwrap();
            let suffix = suffix.split_whitespace().collect::<Vec<_>>().join("-");
            let receipts = repo
                .join(".oms/fixture-state/oh-my-setting/land")
                .join(format!(
                    "{}-{suffix}",
                    repo.file_name().unwrap().to_str().unwrap()
                ));
            std::fs::create_dir_all(&receipts).unwrap();
            let publication = j!({
                "schema":1,"sha":commit,"state":"passed","remote":"fixture","target":"main",
                "gate":{"rc":0},"push":{"rc":0,"moved":1,"base":record.text("base")},
                "ci":{"conclusion":"success"}
            });
            let receipt_path = receipts.join(format!("{commit}-fixture.json"));
            std::fs::write(&receipt_path, serde_json::to_vec(&publication).unwrap()).unwrap();
            plan.git()
                .run(&["update-ref", "refs/remotes/fixture/main", commit])
                .unwrap();
            std::fs::write(&finalize.summary_file, b"Published reviewed candidate.\n").unwrap();
            let mut rows = results::index_rows(repo).unwrap();
            let admission = rows
                .iter_mut()
                .find(|row| {
                    row["kind"] == "patch-admit" && row["patch_sha256"] == field("patch_sha256")
                })
                .unwrap();
            admission["task_id"] = task.into();
            admission["plan_id"] = record.text("plan_id").into();
            let evidence = admission["artifact"].as_str().unwrap().to_owned();
            write_rows(&rows);

            let state = || {
                plan.load()
                    .unwrap()
                    .task(task)
                    .unwrap()
                    .text("state")
                    .to_owned()
            };
            let finish =
                |request: &results::FinalizeRequest| results::finalize(repo, request, &host, stop);
            let mut invalid = finalize.clone();
            invalid.landed_commit = Some("0".into());
            let error = finish(&invalid).unwrap_err();
            assert!(error.message.contains("invalid landed commit"), "{error}");
            invalid.landed_commit = Some(record.text("base").into());
            assert!(
                finish(&invalid).is_err(),
                "a different commit lacks publication proof"
            );
            assert_eq!(state(), "review");

            host.swap_artifacts.set(true);
            let error = finish(&finalize).unwrap_err();
            assert_eq!(host.publication_calls.get(), 2, "{error}");
            assert!(!host.swap_artifacts.get());
            assert_eq!(state(), "review");
            std::fs::remove_dir(repo.join(".oms/artifacts")).unwrap();
            std::fs::rename(
                repo.join(".oms/artifacts-before-swap"),
                repo.join(".oms/artifacts"),
            )
            .unwrap();

            let automatic = finish(&finalize).unwrap();
            assert_eq!(automatic["outcome"], "accepted");
            assert_eq!(automatic["evidence"].as_array().unwrap().len(), 1);
            assert_eq!(automatic["evidence"][0]["path"], evidence);
            assert_eq!(state(), "done");
            assert_eq!(
                plan.load()
                    .unwrap()
                    .task(task)
                    .unwrap()
                    .get("landing")
                    .text("sha"),
                commit
            );
            let mut explicit = finalize;
            explicit.evidence = vec![PathBuf::from(evidence); 9];
            let error = finish(&explicit).unwrap_err();
            assert!(error.message.contains("evidence count"), "{error}");
            explicit.evidence.pop();
            assert_eq!(
                finish(&explicit).unwrap()["evidence"]
                    .as_array()
                    .unwrap()
                    .len(),
                8
            );
            return;
        }
        let finalize = || results::finalize_snapshot(repo, &finalize, &collab, stop);
        finalize().unwrap();
        let registry = std::fs::read(repo.join(dispatch::REGISTRY)).unwrap();
        for path in [proof_path, report_path, repo.join(field("artifact"))] {
            let raw = std::fs::read(&path).unwrap();
            std::fs::write(&path, b"substituted evidence").unwrap();
            assert!(recovery().is_err());
            assert!(finalize().is_err());
            assert!(
                collab
                    .accepted_writes(repo, &request, &record_json, stop)
                    .is_err()
            );
            std::fs::write(&path, raw).unwrap();
        }
        let prior = std::fs::read(&index).unwrap();
        let rows = results::index_rows(repo).unwrap();
        let mut changed = rows.clone();
        changed
            .iter_mut()
            .find(|row| row["event_id"] == field("event_id"))
            .unwrap()["plan_binding"]["lease_epoch"] = 99.into();
        write_rows(&changed);
        assert!(recovery().is_err());
        let (pinned, remaining): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .partition(|row| row["event_id"] == gate.text("event_id"));
        write_rows(&remaining);
        append_outcome(&pinned[0]["review"]);
        assert!(
            recovery()
                .unwrap_err()
                .message
                .contains("review outcome is missing")
        );
        std::fs::write(&index, &prior).unwrap();
        assert_eq!(
            registry,
            std::fs::read(repo.join(dispatch::REGISTRY)).unwrap()
        );
        if mode == "accept" && original_task.opt("candidate_review_requirement").is_none() {
            let acceptance_path = repo.join(format!(
                ".oms/panel/acceptances/{task}-{}.json",
                request.expected_patch_sha256.as_deref().unwrap()
            ));
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(acceptance_path).unwrap()).unwrap();
            let component = &saved["snapshot"];
            // Exercise the schema-2 recovery reader with the real producer's
            // component and landing. Integration is checked before replaying
            // component proofs, so only this component needs to be populated.
            let manifest = j!({
                "schema":1,"kind":"oms-composed-candidate","owner":request.owner,
                "main_attempt_id":request.main_attempt_id,"task_id":task,
                "plan_id":record.text("plan_id"),"lease_id":record.text("lease_id"),
                "verify_sha256":json::sha(&request.verify),"base_sha":record.text("base"),
                "tree":record.text("tree"),"patch_sha256":record.text("patch_sha256"),
                "components":[{"candidate":component["candidate"],"worker":component["worker"],
                               "review_gate":component["review_gate"]}],
            });
            let bytes =
                json::canonical(&json::parse(&serde_json::to_vec(&manifest).unwrap()).unwrap())
                    .unwrap();
            let (manifest_ref, _) = plan
                .store
                .immutable(".oms/artifacts/compositions", &bytes, ".json", 65536)
                .unwrap();
            let mut composed = record_json.clone();
            composed["schema"] = 2.into();
            composed["composition"] =
                j!({"path":manifest_ref.text("path"),"sha256":manifest_ref.text("sha256")});
            composed["artifact"] = manifest_ref.text("path").into();
            composed["candidate_event_id"] =
                format!("composition_{}", manifest_ref.text("sha256")).into();
            composed["candidate_attempt_id"] = request.main_attempt_id.clone().into();
            composed["review_gate"] = j!({
                "kind":"component-reviews","event_id":composed["candidate_event_id"],
                "patch_sha256":record.text("patch_sha256"),"exit":0,
                "seat_verdicts":component["review_gate"]["seat_verdicts"],
            });
            composed["integration_verify"] =
                j!({"command":request.verify,"tree":record.text("tree"),"exit":0});
            let plan_bytes = std::fs::read(&host.plan_path).unwrap();
            let mut historical: serde_json::Value = serde_json::from_slice(&plan_bytes).unwrap();
            historical["tasks"][task]["artifact"] = composed["artifact"].clone();
            historical["tasks"][task]["patch"] = composed["patch"].clone();
            historical["tasks"][task]["panel_accept"] = composed;
            std::fs::write(&host.plan_path, serde_json::to_vec(&historical).unwrap()).unwrap();
            let calls = (host.plan_writes.get(), host.land_calls.get());
            let error = recovery().unwrap_err();
            assert!(
                error
                    .message
                    .contains("lacks native integration verifier evidence"),
                "{error}"
            );
            let mut failed_integration = results::index_rows(repo).unwrap();
            let admission = failed_integration
                .iter_mut()
                .find(|row| {
                    row["kind"] == "patch-admit"
                        && row["patch_sha256"] == record.text("patch_sha256")
                })
                .unwrap();
            let admission_event = admission["event_id"].clone();
            admission["verify_exit"] = 1.into();
            let landing = failed_integration
                .iter_mut()
                .find(|row| {
                    row["kind"] == "patch-land"
                        && row["patch_sha256"] == record.text("patch_sha256")
                })
                .unwrap();
            landing["panel_composition"] = j!({
                "manifest_sha256":manifest_ref.text("sha256"),"participant":plan.context.participant,
                "tree":record.text("tree"),"verify_sha256":manifest["verify_sha256"],
                "admission_event_id":admission_event,
            });
            write_rows(&failed_integration);
            let error = recovery().unwrap_err();
            assert!(
                error
                    .message
                    .contains("native integration verifier did not pass"),
                "{error}"
            );
            assert_eq!(calls, (host.plan_writes.get(), host.land_calls.get()));
            std::fs::write(&host.plan_path, plan_bytes).unwrap();
            std::fs::write(&index, &prior).unwrap();

            let incomplete = results::index_rows(repo)
                .unwrap()
                .into_iter()
                .filter(|row| row["kind"] != "panel-accept")
                .collect::<Vec<_>>();
            write_rows(&incomplete);
            assert!(
                accept()
                    .unwrap_err()
                    .message
                    .contains("incomplete candidate registration")
            );
            assert_eq!(recovery().unwrap()["sha"], record.text("commit"));
            assert_eq!(
                plan.git().text(&["rev-parse", "HEAD"]).unwrap(),
                record.text("commit")
            );
            assert_eq!(
                results::index_rows(repo)
                    .unwrap()
                    .iter()
                    .filter(|row| row["kind"] == "panel-accept")
                    .count(),
                1
            );
        }
    }
}
