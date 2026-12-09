//! Local pilot observations. Recording a proposal never enters provider admission.
use crate::{Context, Error, Output, Result, cli::Args, fail, out, storage};
use serde_json::json;
use std::{ffi::OsString, path::Path};

pub(crate) fn run(argv: &[OsString], context: &Context<'_>) -> Result<Output> {
    let keys = ["repo", "request-id", "task-id", "to", "reason"];
    let args = Args::parse(argv, &keys, &["observe-auto"])?;
    if args.has("help") {
        return Ok(out(include_str!("help/consult.txt")));
    }
    args.exact_operands(0)?;
    if keys.iter().any(|key| args.all(key).len() > 1) {
        return fail("supply one observation with one value per option");
    }
    let id = args.required("request-id")?;
    let target = args.required("to")?;
    let reason = args.required("reason")?;
    if !storage::identifier(id) {
        return fail("invalid observation request id");
    }
    match (target, reason) {
        ("local", "local-evidence") => {}
        (
            "codex" | "claude" | "antigravity",
            "conflicting-evidence" | "repeat-failure" | "independent-check",
        ) => {}
        _ => return fail("invalid observation target or reason; see oms consult --help"),
    }
    let repo = storage::checkout(context, &args.path("repo", context.cwd))?;
    let task = if args.has("task-id") {
        args.required("task-id")?
    } else {
        ""
    };
    let (plan, revision, lease_epoch) = crate::auto_consult::plan_binding_with_epoch(&repo, task)?;
    let mut record = json!({
        "schema":1, "kind":"consult-observation", "request_id":id, "target":target,
        "reason":reason, "plan_id":plan, "task_id":task, "task_revision":revision,
        "provider_calls":0
    });
    if let Some((operation, lease)) =
        crate::dispatch_context::DispatchContext::consultation_binding()
    {
        record["operation_id"] = json!(operation);
        record["lease_id"] = json!(lease);
        if let Some(epoch) = lease_epoch {
            record["lease_epoch"] = json!(epoch);
        }
    }
    let mut bytes =
        serde_json::to_vec(&record).map_err(|_| Error::new(2, "cannot serialize observation"))?;
    bytes.push(b'\n');
    let path = Path::new(".oms/consult-observations").join(format!("{id}.json"));
    let lock = storage::lock(&repo, &path, context.interrupted)?;
    let old = storage::read(&repo, &path, true)?;
    if old.is_empty() {
        storage::write_locked(
            &repo,
            &path,
            &lock,
            bytes.clone(),
            false,
            context.interrupted,
        )?;
    } else if old != bytes {
        return fail("observation id already names a different decision");
    }
    Ok(out(bytes))
}
