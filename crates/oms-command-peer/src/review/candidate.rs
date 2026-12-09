use crate::{
    Context, Error, Output, Result,
    cli::Args,
    delegate::Worktree,
    fail, peer,
    plan_delegate::{domain, open_plan_before},
    process, providers, safety, storage,
};
use oms_command_plan::{
    Plan, UnavailableServices,
    candidate_review::{self as proof, CandidateBinding, Disposition},
    json::{self, Value, number, object, string},
    storage::MAX_JSON,
};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const TOOL: &str = "peer-review";

pub(super) fn run_candidate(args: &mut Args, context: &Context<'_>) -> Result<Output> {
    if ![
        "candidate-patch",
        "candidate-sha256",
        "candidate-base",
        "gate",
        "verify",
    ]
    .iter()
    .all(|name| args.has(name))
        || peer::dry(args, TOOL)
        || ["since-last", "no-diff", "no-verify", "export-only"]
            .iter()
            .any(|name| args.has(name))
    {
        return fail(
            "candidate review requires all three candidate options, --gate and --verify, with a live full diff",
        );
    }
    for flag in [
        "base",
        "writer",
        "to",
        "all",
        "thread",
        "debate",
        "max-rounds",
        "deliberation",
        "until-agreement",
        "synthesize",
        "synthesis-json",
        "output-json",
        "team-requests",
        "team-id",
        "role",
        "confirm",
        "covers",
        "security-audit",
        "require-dispositions",
        "interactive",
        "session",
        "session-id",
    ] {
        if args.has(flag) {
            return fail(format!("candidate review cannot combine with --{flag}"));
        }
    }
    safety::parent()?;
    let supplied_patch = PathBuf::from(args.required("candidate-patch")?);
    let sha = args.required("candidate-sha256")?;
    let base = args.required("candidate-base")?.to_owned();
    if !json::hex(sha, 64) || !oms_command_plan::repository::commit(&base) {
        return fail("candidate review requires an exact patch SHA-256 and full base commit");
    }
    let task_id = if args.has("task-id") {
        args.required("task-id")?.to_owned()
    } else {
        std::env::var("OMS_TASK_ID").unwrap_or_default()
    };
    if !storage::identifier(&task_id) {
        return fail("candidate review requires its exact Plan task id");
    }
    let command = args.required("verify")?;
    peer::validate_timeouts(args)?;
    if args.has("fallback-model") {
        providers::model_name(args.required("fallback-model")?)?;
    }

    let (owner, execution) = repositories(args, context)?;
    static UNAVAILABLE: UnavailableServices = UnavailableServices;
    let services = context
        .executor
        .plan_delegate_services()
        .unwrap_or(&UNAVAILABLE);
    let plan = open_plan_before(
        &execution,
        &owner,
        context.cwd,
        services,
        context.interrupted,
        Instant::now() + Duration::from_secs(30),
    )?;
    let candidate = proof::expected_candidate(&plan, &task_id).map_err(domain)?;
    let bound = candidate.evidence();
    let patch = bound.get("patch");
    let indexed = Path::new(patch.text("path"));
    if (supplied_patch != indexed && supplied_patch != owner.join(indexed))
        || !supplied_patch
            .as_os_str()
            .as_encoded_bytes()
            .split(|byte| *byte == b'/')
            .all(|part| part != b"." && part != b"..")
        || sha != patch.text("sha256")
        || base != bound.text("base_sha")
        || command != candidate.verifier()
    {
        return fail("candidate operands differ from the retained indexed patch, base or verifier");
    }
    check_dispatch(&plan, &candidate)?;
    args.set_value("task-id", &task_id);
    args.set_value("_review-base", &base);
    let question = peer::question(args, context)?;
    let dir = peer::directory(args, &owner, "review")?;
    if !dir.starts_with(".oms/artifacts") {
        return fail("candidate reviewer artifacts must stay under the owner's .oms/artifacts");
    }
    let run = match std::env::var_os("OMS_OPERATION_ID") {
        Some(id) => {
            let id = id
                .into_string()
                .map_err(|_| Error::new(2, "invalid candidate review operation"))?;
            if !storage::identifier(&id) {
                return fail("invalid candidate review operation");
            }
            id
        }
        None => peer::run_id()?,
    };
    let tree = Worktree::create(&execution, &base, context)?;
    let mut identity = None;
    let mut custody = true;
    let mut warnings = Vec::new();
    let reviewed = (|| {
        identity = Some(tree.candidate_identity(context)?);
        process::git_input(
            context,
            &tree.path,
            &["apply", "--index", "--binary", "--whitespace=nowarn", "-"],
            Some(candidate.patch().to_vec()),
        )?;
        let actual = process::git(context, &tree.path, &["write-tree"])?;
        if actual.strip_suffix(b"\n") != Some(bound.text("result_tree").as_bytes()) {
            return fail("private checkout tree differs from independent candidate result");
        }
        let baseline = tree.candidate_snapshot(context)?;
        let minimum = candidate.minimum_seats();
        let diff = candidate.review_diff();
        args.set_value("_review-diff-bytes", diff.len().to_string());
        let selected = match routes(args, &owner, bound, minimum, &mut warnings, context)? {
            Routes::Ready(selected) => selected,
            Routes::Unavailable(reason) => {
                return Ok((
                    minimum,
                    execution_evidence(2, false, &baseline, Some(&baseline)),
                    Vec::new(),
                    Vec::new(),
                    reason,
                ));
            }
        };
        let mut body = peer::prompt(TOOL, args, &tree.path, &question, Some(diff), context)?;
        let task = object(
            ["title", "brief", "allowed_paths", "forbidden_paths"]
                .map(|field| (field, candidate.frozen_task().get(field).clone())),
        );
        body.untrusted(
            "task",
            "Plan",
            "frozen task to evaluate",
            &json::canonical(&task).map_err(domain)?,
        )?;
        if tree.candidate_snapshot(context)? != baseline {
            return fail("candidate checkout changed during review preparation");
        }
        check_dispatch(&plan, &candidate)?;

        custody = false;
        let verified = verify(&tree, candidate.verifier(), context);
        custody = verified
            .as_ref()
            .is_ok_and(|run| run.cleanup_complete == Some(true));
        let (exit, complete, output) = match verified {
            Ok(result) => (result.code, result.complete, result.stdout),
            Err(error) => (error.code, false, error.message.into_bytes()),
        };
        let post = snapshot_after(&tree, context);
        let verifier = execution_evidence(exit, complete, &baseline, post.as_deref());
        let mut seats = Vec::new();
        let mut may_run = custody
            && exit == 0
            && complete
            && post.as_deref() == Some(&baseline)
            && !context.interrupted.load(Ordering::Acquire);
        for (target, route) in selected {
            let mut row = object([
                ("provider", string(&route.provider)),
                ("model", string(&route.model)),
                ("account", string(&route.account)),
                (
                    "family",
                    string(proof::model_family(&route.provider, &route.model).unwrap_or("")),
                ),
                ("execution", Value::Null),
                ("family_evidence", Value::Null),
                ("launch_failed", Value::Bool(false)),
            ]);
            if may_run {
                let pre = tree.candidate_snapshot(context)?;
                if pre != baseline {
                    return fail("candidate checkout changed before a reviewer started");
                }
                check_dispatch(&plan, &candidate)?;
                let call = providers::CandidateCall {
                    model_pinned: !args.get("model").is_empty() || !target.model.is_empty(),
                    launched_cleanup: std::cell::Cell::new(None),
                    family_evidence: std::cell::Cell::new(None),
                };
                let result = peer::call_routed(
                    TOOL,
                    args,
                    &owner,
                    &dir,
                    &run,
                    &target,
                    &body,
                    0,
                    &mut warnings,
                    context,
                    route.clone(),
                    Some((&tree.path, &call)),
                );
                custody = call.launched_cleanup.get().unwrap_or(true);
                row.set(
                    "launch_failed",
                    Value::Bool(call.launched_cleanup.get().is_none()),
                )
                .map_err(domain)?;
                let post = snapshot_after(&tree, context);
                match result {
                    Ok(seat) => {
                        row.set(
                            "family_evidence",
                            call.family_evidence.get().map_or(Value::Null, string),
                        )
                        .map_err(domain)?;
                        custody = seat.cleanup_complete;
                        let unchanged_route = seat.route.model == route.model
                            && seat.route.account == route.account
                            && seat.route.provider == route.provider;
                        let complete = seat.complete && unchanged_route;
                        let mut execution =
                            execution_evidence(seat.code, complete, &pre, post.as_deref());
                        execution
                            .set("cleanup_complete", Value::Bool(custody))
                            .map_err(domain)?;
                        execution
                            .set("quality", string(&seat.quality))
                            .map_err(domain)?;
                        let verdict = if seat.code == 0 && complete && seat.quality == "ok" {
                            proof::terminal_verdict(&seat.answer).unwrap_or("unavailable")
                        } else {
                            "unavailable"
                        };
                        execution.set("verdict", string(verdict)).map_err(domain)?;
                        execution
                            .set(
                                "artifact",
                                object([
                                    (
                                        "path",
                                        string(seat.artifact.to_str().ok_or_else(|| {
                                            Error::new(
                                                2,
                                                "candidate seat artifact path is not UTF-8",
                                            )
                                        })?),
                                    ),
                                    ("sha256", string(&seat.artifact_sha256)),
                                ]),
                            )
                            .map_err(domain)?;
                        execution
                            .set("output_start", number(seat.output_start))
                            .map_err(domain)?;
                        execution
                            .set("output_bytes", number(seat.answer.len()))
                            .map_err(domain)?;
                        row.set("execution", execution).map_err(domain)?;
                        may_run = custody
                            && post.as_deref() == Some(&pre)
                            && !row.get("launch_failed").truth()
                            && seat.code != 130
                            && !context.interrupted.load(Ordering::Acquire);
                    }
                    Err(error) => {
                        may_run = false;
                        warnings.extend_from_slice(
                            format!(
                                "candidate reviewer evidence unavailable: {}\n",
                                error.message
                            )
                            .as_bytes(),
                        );
                    }
                }
            }
            seats.push(row);
        }
        Ok((minimum, verifier, output, seats, "started"))
    })();

    let remove = |ctx: &Context<'_>| {
        if custody
            && identity.as_ref().is_some_and(|expected| {
                tree.candidate_identity(ctx)
                    .is_ok_and(|actual| &actual == expected)
            })
        {
            tree.remove(ctx)
        } else {
            fail("candidate checkout custody is unconfirmed; kept for reconciliation")
        }
    };
    let cleanup = if context.interrupted.load(Ordering::Acquire) {
        peer::with_settling_context(context, remove)
    } else {
        remove(context)
    };
    if let Err(error) = &cleanup {
        warnings.extend_from_slice(format!("{}\n", error.message).as_bytes());
    }
    let (minimum, mut verifier, output, seats, status) = reviewed?;
    for (key, value) in [
        ("command_sha256", bound.get("command_sha256").clone()),
        ("status", string(status)),
        (
            "interrupted",
            Value::Bool(context.interrupted.load(Ordering::Acquire)),
        ),
    ] {
        verifier.set(key, value).map_err(domain)?;
    }
    verifier
        .set("cleanup_complete", Value::Bool(cleanup.is_ok()))
        .map_err(domain)?;

    let checked = proof::disposition(&candidate, &verifier, minimum, &seats);
    let cancelled = checked.disposition == Disposition::Cancelled;
    let publish = |ctx: &Context<'_>| -> Result<Output> {
        let checking =
            Plan::open(plan.context.clone(), plan.services, ctx.interrupted).map_err(domain)?;
        let line = format!("candidate review: {}\n", checked.reason);
        record(
            &checking, &candidate, &run, verifier, output, seats, minimum, &checked, ctx,
        )?;
        Ok((
            checked.disposition.exit() as i32,
            line.into_bytes(),
            warnings,
        ))
    };
    if context.interrupted.load(Ordering::Acquire) {
        // Publish a terminal cancellation when its evidence was captured. A
        // signal between executions still propagates without a usable outcome.
        if cancelled {
            let _ = peer::with_settling_context(context, publish);
        }
        return Err(Error::new(130, "candidate review interrupted"));
    }
    let result = publish(context);
    crate::check(context.interrupted)?;
    result.map_err(|error| {
        if cancelled {
            Error::new(130, error.message)
        } else {
            error
        }
    })
}

fn check_dispatch(plan: &Plan<'_>, candidate: &CandidateBinding) -> Result<()> {
    if let Some(digest) = std::env::var_os("OMS_CANDIDATE_BINDING_SHA256") {
        let reference = std::env::var("OMS_CANDIDATE_EXPECTED_REF").unwrap_or_default();
        let git = plan.git();
        if digest != json::hash(candidate.evidence()).map_err(domain)?.as_str()
            || git.text(&["rev-parse", "HEAD"]).map_err(domain)?
                != candidate.evidence().text("base_sha")
            || git
                .text(&["symbolic-ref", "--quiet", "HEAD"])
                .map_err(domain)?
                != reference
        {
            return fail(
                "reserved candidate task, lease, base or work ref changed before dispatch",
            );
        }
    }
    proof::require_unreviewed(plan, candidate).map_err(domain)
}

fn repositories(args: &Args, context: &Context<'_>) -> Result<(PathBuf, PathBuf)> {
    let mut owner = None;
    for raw in ["OMS_PANEL_REPO", "OMS_ROOM_REPO"]
        .into_iter()
        .filter_map(std::env::var_os)
        .filter(|path| !path.is_empty())
        .chain(args.has("repo").then(|| OsString::from(args.get("repo"))))
    {
        let physical = context.cwd.join(raw).canonicalize()?;
        if storage::checkout(context, &physical)? != physical
            || owner.as_ref().is_some_and(|previous| previous != &physical)
        {
            return fail(
                "candidate review owner locations disagree or do not name the repository root",
            );
        }
        owner = Some(physical);
    }
    let execution = storage::checkout(context, context.cwd)
        .or_else(|error| owner.clone().filter(|_| args.has("repo")).ok_or(error))?;
    Ok((owner.unwrap_or_else(|| execution.clone()), execution))
}

enum Routes {
    Ready(Vec<(providers::Target, providers::Route)>),
    Unavailable(&'static str),
}

fn routes(
    args: &Args,
    owner: &Path,
    binding: &Value,
    minimum: usize,
    warnings: &mut Vec<u8>,
    context: &Context<'_>,
) -> Result<Routes> {
    let writer = proof::model_family(
        binding.text("writer_provider"),
        binding.text("writer_model"),
    );
    let explicit = args.has("providers");
    let mut targets = args
        .value("providers", "codex,claude,antigravity")
        .split(',')
        .map(str::trim)
        .map(providers::Target::parse)
        .collect::<Result<Vec<_>>>()?;
    peer::apply_account(args, &mut targets)?;
    let mut families = BTreeSet::new();
    let mut selected = Vec::new();
    let mut unavailable = "independent-seats-unavailable";
    for target in targets {
        let checked = (|| {
            if target.optional
                || std::env::var_os("OMS_RESUME_SESSION").is_some_and(|s| !s.is_empty())
            {
                return fail("candidate reviewer must start a fresh required seat");
            }
            if args.has("model") && !target.model.is_empty() && target.model != args.get("model") {
                return fail("candidate reviewer model selectors disagree");
            }
            let mut route = peer::call_route(TOOL, args, owner, &target, context)?;
            let family = proof::model_family(&route.provider, &route.model);
            if writer.is_none()
                || family.is_none()
                || family == writer
                || families.contains(&family)
            {
                return fail("candidate reviewer family is unknown or correlated");
            }
            providers::require_native_output(&target.provider)?;
            // Freeze a named account before execution. Candidate mode also
            // checks the selected account again and disables account overflow.
            route.account_pinned |= !route.account.is_empty();
            route.explicit = true;
            Ok((route, family))
        })();
        match checked {
            Ok((route, family)) => {
                families.insert(family);
                selected.push((target, route));
                if !explicit && selected.len() == minimum {
                    break;
                }
            }
            Err(error) => {
                warnings.extend_from_slice(format!("{}\n", error.message).as_bytes());
                if error.code == 127 {
                    unavailable = "seat-launch-failed";
                }
                if explicit {
                    return Ok(Routes::Unavailable(unavailable));
                }
            }
        }
    }
    Ok(if selected.len() < minimum {
        Routes::Unavailable(unavailable)
    } else {
        Routes::Ready(selected)
    })
}

fn execution_evidence(exit: i32, complete: bool, pre: &str, post: Option<&str>) -> Value {
    object([
        ("exit", number(exit)),
        ("complete", Value::Bool(complete)),
        ("pre_snapshot_sha256", string(pre)),
        ("post_snapshot_sha256", post.map_or(Value::Null, string)),
    ])
}

fn snapshot_after(tree: &Worktree, context: &Context<'_>) -> Option<String> {
    let snapshot = |ctx: &Context<'_>| tree.candidate_snapshot(ctx).ok();
    if context.interrupted.load(Ordering::Acquire) {
        peer::with_settling_context(context, snapshot)
    } else {
        snapshot(context)
    }
}

fn verify(tree: &Worktree, command: &str, context: &Context<'_>) -> Result<process::Completed> {
    let mut environment = Vec::new();
    let _cargo = tree.cargo_env("local", &mut environment);
    let remove_environment = std::env::vars_os()
        .filter_map(|(key, _)| {
            let name = key.as_encoded_bytes();
            (name.starts_with(b"GIT_") || matches!(name, b"BASH_ENV" | b"ENV")).then_some(key)
        })
        .collect();
    context.executor.execute(
        process::Invocation {
            argv: ["bash", "--noprofile", "--norc", "-c", command]
                .into_iter()
                .map(OsString::from)
                .collect(),
            cwd: tree.path.clone(),
            input: None,
            environment,
            remove_environment,
            timeout: Duration::from_secs(1800),
            stall: None,
            max_bytes: 64 * 1024,
            merge: true,
            physical_call: None,
            launch_fence: None,
            heartbeat: None,
            stream: None,
        },
        context.interrupted,
    )
}

#[allow(clippy::too_many_arguments)]
fn record(
    plan: &Plan<'_>,
    candidate: &CandidateBinding,
    run: &str,
    mut verifier: Value,
    output: Vec<u8>,
    seats: Vec<Value>,
    minimum: usize,
    disposition: &proof::CheckedCandidateReview,
    context: &Context<'_>,
) -> Result<()> {
    let owner = plan.store.repo();
    let seats = Value::Array(seats);
    let seat_manifest = object([
        ("minimum_seats", number(minimum)),
        ("required_seats", seats.clone()),
    ]);
    let mut report = verifier.clone();
    report
        .set(
            "seat_manifest_sha256",
            string(json::hash(&seat_manifest).map_err(domain)?),
        )
        .map_err(domain)?;
    report.set("run", string(run)).map_err(domain)?;
    report
        .set("event_id", candidate.evidence().get("event_id").clone())
        .map_err(domain)?;
    let redacted = safety::redact(&output)?;
    report
        .set(
            "output",
            string(String::from_utf8_lossy(&redacted).as_ref()),
        )
        .map_err(domain)?;
    let (artifact, _) = plan
        .store
        .immutable(
            proof::PROOF_DIRECTORY,
            &json::encoded(&report).map_err(domain)?,
            ".verify.json",
            MAX_JSON,
        )
        .map_err(domain)?;
    verifier.set("artifact", artifact.clone()).map_err(domain)?;
    let verify_exit = verifier.get("exit").clone();
    let verify_status = verifier.get("status").clone();
    let event = crate::id("evt_")?;
    let compatibility_seats = proof::compatibility_seats(seats.array().map_err(domain)?);
    let document = object([
        ("schema", number(1)),
        ("kind", string("candidate-review-proof")),
        ("outcome_event_id", string(&event)),
        ("run", string(run)),
        ("binding", candidate.evidence().clone()),
        ("verifier", verifier),
        ("minimum_seats", number(minimum)),
        ("required_seats", seats),
        ("disposition", disposition.evidence()),
    ]);
    let review_verify = object([
        ("schema", number(1)),
        ("event_id", string(crate::id("evt_")?)),
        ("kind", string("review-verify")),
        ("artifact_id", string(crate::id("art_")?)),
        ("ts", string(crate::now())),
        ("run", string(run)),
        ("operation_id", string(run)),
        ("provider", string("local")),
        ("artifact", artifact.get("path").clone()),
        ("artifact_sha256", artifact.get("sha256").clone()),
        ("exit", verify_exit.clone()),
        ("status", verify_status),
    ]);
    let (reference, _) = plan
        .store
        .immutable(
            proof::PROOF_DIRECTORY,
            &json::encoded(&document).map_err(domain)?,
            ".json",
            MAX_JSON,
        )
        .map_err(domain)?;
    let code = number(disposition.disposition.exit());
    let outcome = object([
        ("schema", number(1)),
        ("event_id", string(event)),
        ("kind", string("review-outcome")),
        ("ts", string(crate::now())),
        ("task_id", candidate.evidence().get("task_id").clone()),
        ("operation_id", string(run)),
        ("provider", string("local")),
        ("artifact_id", string(crate::id("art_")?)),
        ("exit", code.clone()),
        (
            "review",
            object([
                ("candidate", candidate.candidate()),
                ("gate_verify_exit", verify_exit),
                ("seats", compatibility_seats),
                ("overall", code),
                ("proof", reference),
            ]),
        ),
    ]);
    let mut body = json::encoded(&review_verify).map_err(domain)?;
    body.extend(json::encoded(&outcome).map_err(domain)?);
    proof::with_current_candidate(plan, candidate, || {
        storage::log(
            owner,
            Path::new(".oms/artifacts/index.jsonl"),
            context.interrupted,
            |old, _| {
                proof::check_candidate_publication(plan, candidate, old, &review_verify, &outcome)
                    .map_err(domain)?;
                Ok((body, ()))
            },
        )
    })
    .map_err(domain)??;
    Ok(())
}
