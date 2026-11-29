use crate::{
    cli::Options,
    receipt::Paths,
    runtime::{self as r, Result},
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::atomic::AtomicBool, time::Duration};

const APPLY_STATE_FIELDS: [(&str, &str); 5] = [
    ("last_run", "last_apply_run"),
    ("status", "last_apply_status"),
    ("local", "last_apply_local"),
    ("remote", "last_apply_remote"),
    ("upstream", "last_apply_upstream"),
];

fn state_path(paths: &Paths) -> Result<PathBuf> {
    r::leaf(
        &std::env::var_os("OH_MY_SETTING_AUTO_UPDATE_STATE")
            .map(PathBuf::from)
            .unwrap_or(paths.source.join("local/auto-update.status")),
    )
}
fn read_state(paths: &Paths) -> Result<Option<Value>> {
    let file = state_path(paths)?;
    if !r::exists(&file) {
        return Ok(None);
    }
    let raw = r::read(&file, r::LIMIT)?;
    if raw.first() == Some(&b'{') {
        let mut row = r::parse(&raw)?;
        if saved_diagnostic(&row["last_apply_diagnostic"]).is_none()
            && let Some(object) = row.as_object_mut()
        {
            object.remove("last_apply_diagnostic");
        }
        return Ok(Some(row));
    }
    let text = std::str::from_utf8(&raw)
        .map_err(|_| r::Error(2, "auto-update state is not UTF-8".into()))?;
    let mut row = serde_json::Map::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("last_apply_diagnostic=") {
            if let Some(diagnostic) = r::parse(value.as_bytes())
                .ok()
                .as_ref()
                .and_then(saved_diagnostic)
            {
                row.entry("last_apply_diagnostic")
                    .or_insert(json!(diagnostic));
            }
        } else if let Some((key, value)) = line.split_once('=')
            && (matches!(
                key,
                "last_run"
                    | "mode"
                    | "status"
                    | "message"
                    | "source_root"
                    | "local"
                    | "remote"
                    | "upstream"
            ) || APPLY_STATE_FIELDS.iter().any(|(_, saved)| *saved == key))
        {
            row.entry(key).or_insert(json!(value));
        }
    }
    Ok(Some(Value::Object(row)))
}
fn saved_diagnostic(value: &Value) -> Option<crate::IncomingDiagnostic> {
    serde_json::from_value::<crate::IncomingDiagnostic>(value.clone())
        .ok()
        .filter(|d| d.valid() && d.exit != 0)
}
fn last_apply(state: &Value) -> Option<Value> {
    let saved = state["last_apply_status"].is_string();
    if !saved && state["mode"] != "apply" {
        return None;
    }
    let mut apply = Value::Object(
        APPLY_STATE_FIELDS
            .iter()
            .filter_map(|(field, stored)| {
                state[if saved { *stored } else { *field }]
                    .as_str()
                    .or_else(|| {
                        if !saved && *field == "last_run" {
                            state["checked_at"].as_str()
                        } else {
                            None
                        }
                    })
                    .map(|value| ((*field).into(), json!(value)))
            })
            .collect(),
    );
    if let Some(diagnostic) = saved_diagnostic(&state["last_apply_diagnostic"]) {
        apply["diagnostic"] = json!(diagnostic);
    }
    Some(apply)
}
fn publish(
    paths: &Paths,
    status: &str,
    current: &str,
    target: &str,
    reference: &str,
) -> Result<()> {
    publish_mode(paths, status, current, target, reference, "check", None)
}
fn publish_mode(
    paths: &Paths,
    status: &str,
    current: &str,
    target: &str,
    reference: &str,
    mode: &str,
    diagnostic: Option<&crate::IncomingDiagnostic>,
) -> Result<()> {
    let path = state_path(paths)?;
    let _guard = r::lock(&path, &paths.cwd)?;
    let source = paths
        .source
        .to_str()
        .filter(|s| !s.contains(['\r', '\n']))
        .ok_or_else(|| {
            r::Error(
                2,
                "auto-update state requires a UTF-8 source path without newlines".into(),
            )
        })?;
    let message = match status {
        "up_to_date" => "already up to date",
        "failed" => "update failed",
        "updated" => "update applied",
        "partial" => "core updated; provider/tool refresh or integration verification failed",
        "skipped" => "update deferred by an admission fence",
        _ => "update available",
    };
    let now = r::now();
    let apply = if mode == "apply" {
        Some(
            json!({"last_run":now,"status":status,"local":current,"remote":target,"upstream":reference,"diagnostic":diagnostic}),
        )
    } else {
        // A successful fetch says nothing about an earlier apply/tool failure.
        read_state(paths)?.as_ref().and_then(last_apply)
    };
    let mut body = format!(
        "last_run={now}\nmode={mode}\nstatus={status}\nmessage={message}\nsource_root={source}\nlocal={current}\nremote={target}\nupstream={reference}\n"
    );
    if let Some(apply) = apply {
        for (field, stored) in APPLY_STATE_FIELDS {
            if let Some(value) = apply[field].as_str() {
                if value.contains(['\r', '\n']) {
                    return r::fail("auto-update state contains invalid apply metadata");
                }
                body.push_str(&format!("{stored}={value}\n"));
            }
        }
        if let Some(diagnostic) = saved_diagnostic(&apply["diagnostic"]) {
            body.push_str(&format!(
                "last_apply_diagnostic={}\n",
                serde_json::to_string(&diagnostic).expect("fixed diagnostic fields serialize")
            ));
        }
    }
    r::atomic(&path, body.as_bytes())
}
fn wired(paths: &Paths) -> Result<(bool, bool)> {
    let units = paths.config.parent().unwrap().join("systemd/user");
    let enabled = units.join("timers.target.wants/oh-my-setting-autoupdate.timer");
    if enabled.is_symlink()
        && r::physical(&enabled)? == r::physical(&units.join("oh-my-setting-autoupdate.timer"))?
    {
        return Ok((true, true));
    }
    let raw = if let Some(file) = std::env::var_os("OH_MY_SETTING_AUTO_UPDATE_CRON_FILE") {
        let file = PathBuf::from(file);
        if r::exists(&file) {
            Some(r::read(&file, r::LIMIT)?)
        } else {
            None
        }
    } else {
        crate::effects::cron(&paths.cwd).ok().flatten()
    };
    let cron = raw.is_some_and(|b| {
        String::from_utf8_lossy(&b).lines().any(|l| {
            !l.trim_start().starts_with('#')
                && (l.contains("auto-update.sh") || l.contains(" auto-update "))
        })
    });
    Ok((cron, false))
}
fn attention(paths: &Paths, flag: &AtomicBool) -> Result<&'static str> {
    let Some(owner) = paths.load()? else {
        return Ok("disabled");
    };
    if crate::receipt::owner(&owner)? != paths.source || owner["components"]["auto_update"] == false
    {
        return Ok("disabled");
    }
    let (wired, systemd) = wired(paths)?;
    if !wired {
        return Ok("unwired");
    }
    let Some(state) = read_state(paths)? else {
        return Ok("no-run");
    };
    let status = state["status"].as_str().unwrap_or("");
    if status.is_empty() {
        return Ok("unknown");
    }
    let run_time = |record: &Value| {
        record["last_run"]
            .as_str()
            .or_else(|| record["checked_at"].as_str())
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
    };
    let last = run_time(&state);
    let installed = owner["installed_at"]
        .as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok());
    let apply = last_apply(&state);
    let mut blocked = false;
    for record in std::iter::once(&state).chain(apply.as_ref()) {
        let superseded = installed.zip(run_time(record)).is_some_and(|(a, b)| a > b);
        if !superseded {
            match record["status"].as_str() {
                Some("failed" | "partial") => return Ok("failed"),
                Some("skipped") => blocked = true,
                _ => (),
            }
        }
    }
    if blocked {
        return Ok("blocked");
    }
    if systemd && let Some(program) = r::find("loginctl", &paths.cwd) {
        let output = r::command(
            program,
            &[
                "show-user".into(),
                rustix::process::geteuid().as_raw().to_string().into(),
                "--property=Linger".into(),
                "--value".into(),
            ],
            &paths.cwd,
            None,
            flag,
            Duration::from_secs(5),
        )?;
        if output.0 == 0 && output.1.strip_suffix(b"\n").unwrap_or(&output.1) == b"no" {
            return Ok("session-only");
        }
    }
    let now = chrono::DateTime::parse_from_rfc3339(&r::now())
        .map_err(|_| r::Error(2, "clock unavailable".into()))?;
    if last.is_some_and(|t| now.signed_duration_since(t).num_seconds() >= 172800) {
        return Ok("overdue");
    }
    if last.is_none() {
        return Ok("unknown");
    }
    Ok("ok")
}
fn fetch<'a>(
    paths: &Paths,
    reference: &'a str,
    fallback: bool,
    flag: &AtomicBool,
) -> Result<(String, &'a str)> {
    r::git(
        &paths.source,
        &["fetch", "--quiet", "--prune", "--tags", "--", "origin"],
        flag,
    )?;
    if reference != "edge" {
        let candidates = if reference.starts_with("refs/") {
            vec![format!("{reference}^{{commit}}")]
        } else {
            vec![
                format!("refs/tags/{reference}^{{commit}}"),
                format!("refs/remotes/origin/{reference}^{{commit}}"),
                format!("{reference}^{{commit}}"),
            ]
        };
        for candidate in candidates {
            if let Ok(commit) = r::git(
                &paths.source,
                &["rev-parse", "--verify", "--quiet", &candidate],
                flag,
            ) {
                return Ok((commit, reference));
            }
            r::check(flag)?;
        }
        if !fallback {
            return r::fail(
                "pinned update ref did not resolve; use --fallback-to-edge to follow the default branch",
            );
        }
    }
    r::git(&paths.source, &["remote", "set-head", "origin", "-a"], flag)?;
    let target = r::git(
        &paths.source,
        &["rev-parse", "--verify", "refs/remotes/origin/HEAD^{commit}"],
        flag,
    )?;
    Ok((target, "edge"))
}
pub(crate) fn run(
    paths: &Paths,
    options: &Options,
    flag: &AtomicBool,
    services: &dyn crate::Services,
) -> Result<crate::Output> {
    run_selected(paths, options, flag, services, None)
}

pub(crate) fn validate_reference(reference: &str) -> Result<()> {
    if reference.is_empty()
        || reference.starts_with(['-', '/', '.'])
        || reference.ends_with(['/', '.'])
        || reference.contains("..")
        || reference.contains("//")
        || reference.contains("/.")
        || reference.split('/').any(|s| s.ends_with(".lock"))
        || !reference
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
    {
        return r::fail("invalid update ref");
    }
    Ok(())
}

fn selected_reference<'a>(
    explicit: Option<&'a str>,
    receipt: Option<&'a Value>,
) -> Result<&'a str> {
    let reference = explicit
        .or_else(|| receipt.and_then(|row| row["ref"].as_str()))
        .unwrap_or("edge");
    validate_reference(reference)?;
    Ok(reference)
}

fn fetch_lock(paths: &Paths, flag: &AtomicBool) -> Result<oms_lock::Guard> {
    let common = PathBuf::from(r::git(
        &paths.source,
        &["rev-parse", "--git-common-dir"],
        flag,
    )?);
    let common = if common.is_absolute() {
        common
    } else {
        paths.source.join(common)
    };
    r::lock(&common.join("FETCH_HEAD"), &paths.cwd)
}

fn edge_branch(paths: &Paths, flag: &AtomicBool) -> Result<String> {
    let remote = r::git(
        &paths.source,
        &["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"],
        flag,
    )?;
    let suffix = remote
        .strip_prefix("refs/remotes/origin/")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| r::Error(2, "invalid origin default branch".into()))?;
    Ok(format!("refs/heads/{suffix}"))
}

fn preparation_status(
    paths: &Paths,
    options: &Options,
    flag: &AtomicBool,
) -> Result<crate::Output> {
    paths.require_owner()?;
    let current = r::git(&paths.source, &["rev-parse", "HEAD"], flag)?;
    let state = crate::prepared::status(paths, &current)?;
    if options.has("--json") {
        return r::json(&state);
    }
    let mut message = format!(
        "update preparation: {}\ncurrent: {current}",
        state["status"].as_str().unwrap_or("unknown")
    );
    for key in [
        "target_commit",
        "ref",
        "prepared_at",
        "reason",
        "apply_command",
    ] {
        if let Some(value) = state[key].as_str() {
            message.push_str(&format!("\n{key}: {value}"));
        }
    }
    Ok(r::text(message))
}

fn prepare_update(
    paths: &Paths,
    options: &Options,
    flag: &AtomicBool,
    services: &dyn crate::Services,
) -> Result<crate::Output> {
    r::child_guard()?;
    if borrowed(paths).unwrap_or(false) {
        return r::fail("an incoming gate cannot prepare an update");
    }
    // Preparation changes only the incoming cache and its own receipt. Worker
    // fences belong to activation, not this potentially long build/download.
    let _operation = crate::lifecycle_lock::acquire(paths, flag)?;
    let _guard = r::lock(&paths.receipt, &paths.cwd)?;
    if r::exists(&paths.config.join("native-update/transaction.json"))
        || r::exists(&paths.config.join("native-update/lease.json"))
    {
        return Err(r::Error(
            75,
            "interrupted update requires recovery before preparing another update".into(),
        ));
    }
    let old = paths
        .require_owner()?
        .ok_or_else(|| r::Error(2, "update requires an install receipt".into()))?;
    let reference = selected_reference(options.get("--ref"), Some(&old))?;
    let current = r::git(&paths.source, &["rev-parse", "HEAD"], flag)?;
    let receipt_digest = r::hash(&r::read(&paths.receipt, r::LIMIT)?);
    if !r::git(
        &paths.source,
        &["status", "--porcelain", "--untracked-files=normal"],
        flag,
    )?
    .is_empty()
    {
        return r::fail("refusing preparation from a dirty install checkout");
    }
    let _fetch = fetch_lock(paths, flag)?;
    let mut tx = crate::prepared::transaction(paths)?;
    let (target, reference) = if options.has("--from")
        && reference.len() == 40
        && reference
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        let target = r::git(
            &paths.source,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{reference}^{{commit}}"),
            ],
            flag,
        )
        .map_err(|error| {
            if error.0 == 130 {
                error
            } else {
                r::Error(
                    2,
                    "offline bundle preparation requires the selected commit in the local checkout"
                        .into(),
                )
            }
        })?;
        (target, reference)
    } else {
        fetch(paths, reference, options.has("--fallback-to-edge"), flag)?
    };
    if target.len() != 40
        || !target
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return r::fail("invalid fetched update commit");
    }
    let branch = if reference == "edge" {
        r::git(
            &paths.source,
            &["merge-base", "--is-ancestor", &current, &target],
            flag,
        )?;
        Some(edge_branch(paths, flag)?)
    } else {
        None
    };
    let bundle = options.path("--from", &paths.cwd)?;
    let bundle = bundle.as_deref().zip(options.get("--sha256"));
    crate::payload::prepare_incoming_with_bundle(paths, &target, &mut tx, services, flag, bundle)?;
    let digest = crate::payload::prepared_digest(paths, &target)?;
    gate(
        paths,
        options,
        flag,
        services,
        crate::IncomingPhase::Preflight,
        &target,
        &old,
    )?;
    if r::git(&paths.source, &["rev-parse", "HEAD"], flag)? != current
        || !r::git(
            &paths.source,
            &["status", "--porcelain", "--untracked-files=normal"],
            flag,
        )?
        .is_empty()
        || r::hash(&r::read(&paths.receipt, r::LIMIT)?) != receipt_digest
    {
        return Err(r::Error(
            75,
            "installation changed during preparation; prepare again".into(),
        ));
    }
    let row = crate::prepared::Prepared::capture(paths, &current, &target, reference, branch)?;
    if row.manifest_sha256 != digest {
        return r::fail("incoming payload changed during preparation");
    }
    r::check(flag)?;
    row.write(paths, &mut tx)?;
    tx.commit()?;
    if options.has("--json") {
        r::json(&row.projection("prepared", None))
    } else {
        Ok(r::text(format!(
            "prepared: {current} -> {target}\ninstallation unchanged; apply with oms update --apply-prepared"
        )))
    }
}

#[derive(Clone, Copy)]
struct ReviewedRelease<'a> {
    channel: crate::ReleaseChannel,
    reference: &'a str,
    target: &'a str,
}

pub(crate) fn release(
    paths: &Paths,
    channel: crate::ReleaseChannel,
    target: &str,
    selected_ref: &str,
    no_tools: bool,
    flag: &AtomicBool,
    services: &dyn crate::Services,
) -> Result<crate::Output> {
    if target.len() != 40
        || !target
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return r::fail("release target must be a full lowercase commit id");
    }
    let reference = match channel {
        crate::ReleaseChannel::Stable => target.to_owned(),
        crate::ReleaseChannel::Edge => match selected_ref {
            "origin/HEAD" | "refs/remotes/origin/HEAD" => "edge".into(),
            // Preserve the selected branch namespace even if a same-name tag
            // exists now or is added before a later scheduled update.
            reference if reference.starts_with("origin/") => {
                format!("refs/remotes/{reference}")
            }
            reference if reference.starts_with("refs/") => reference.to_owned(),
            reference => {
                let symbolic = r::git(
                    &paths.source,
                    &[
                        "rev-parse",
                        "--verify",
                        "--symbolic-full-name",
                        "--end-of-options",
                        reference,
                    ],
                    flag,
                )?;
                // Local branches and tags retain their namespace. A detached
                // revision expression is an explicit selection of this SHA.
                if symbolic.is_empty() {
                    target.to_owned()
                } else {
                    symbolic
                }
            }
        },
    };
    let mut args = vec!["--ref".into(), reference.as_str().into()];
    if no_tools {
        args.push("--no-tools".into());
    }
    let options = crate::cli::parse("update", &args)?;
    run_selected(
        paths,
        &options,
        flag,
        services,
        Some(ReviewedRelease {
            channel,
            reference: &reference,
            target,
        }),
    )
}

fn run_selected(
    paths: &Paths,
    options: &Options,
    flag: &AtomicBool,
    services: &dyn crate::Services,
    reviewed: Option<ReviewedRelease<'_>>,
) -> Result<crate::Output> {
    if options.tool == "update" && options.has("--status") {
        return preparation_status(paths, options, flag);
    }
    if options.tool == "auto-update" {
        match options.action.as_str() {
            "install" | "remove" => {
                let mut o = options.clone();
                o.tool = if options.action == "install" {
                    "install-autoupdate"
                } else {
                    "uninstall-autoupdate"
                }
                .into();
                return crate::scheduler::run(paths, &o, flag);
            }
            "status" => {
                let Some(state) = read_state(paths)? else {
                    return Ok(r::text("auto-update: not checked"));
                };
                if options.has("--json") {
                    return r::json(&state);
                }
                let mut out = format!(
                    "auto-update: {}\nlast run: {}",
                    state["status"].as_str().unwrap_or("unknown"),
                    state["last_run"]
                        .as_str()
                        .or_else(|| state["checked_at"].as_str())
                        .unwrap_or("unknown")
                );
                if let Some(apply) = last_apply(&state) {
                    for (key, label) in [("status", "last apply"), ("last_run", "last apply run")] {
                        if let Some(value) = apply[key].as_str() {
                            out.push_str(&format!(
                                "\n{label}: {}",
                                value
                                    .chars()
                                    .filter(|c| !c.is_control())
                                    .take(160)
                                    .collect::<String>()
                            ));
                        }
                    }
                    if let Some(diagnostic) = saved_diagnostic(&apply["diagnostic"]) {
                        out.push_str(&format!(
                            "\nlast apply diagnostic: {}",
                            serde_json::to_string(&diagnostic)
                                .expect("fixed diagnostic fields serialize")
                        ));
                    }
                }
                for key in ["upstream", "local", "remote"] {
                    if let Some(value) = state[key].as_str() {
                        out.push_str(&format!(
                            "\n{key}: {}",
                            value
                                .chars()
                                .filter(|c| !c.is_control())
                                .take(160)
                                .collect::<String>()
                        ));
                    }
                }
                return Ok(r::text(out));
            }
            "attention" => {
                let verdict = attention(paths, flag).unwrap_or("unknown");
                return if options.has("--json") {
                    r::json(&json!({"attention":verdict}))
                } else {
                    Ok(r::text(format!("attention: {verdict}")))
                };
            }
            "" | "check" | "apply" => (),
            _ => return r::fail("unknown auto-update mode"),
        }
    }
    if options.preview() && options.has("--probe-agy-surfaces") {
        return Ok(r::text(
            "would certify Antigravity surfaces in an isolated home",
        ));
    }
    if options.has("--probe-agy-surfaces") {
        if options.has("--check") || options.has("--rollback") {
            return r::fail("--probe-agy-surfaces cannot be combined with --check or --rollback");
        }
        return crate::agy_surface::probe(paths, flag);
    }
    if options.has("--prepare") && !options.preview() {
        return prepare_update(paths, options, flag, services);
    }
    let old = paths.require_owner()?;
    let reference = selected_reference(
        reviewed
            .map(|r| r.reference)
            .or_else(|| options.get("--ref")),
        old.as_ref(),
    )?;
    let current = r::git(&paths.source, &["rev-parse", "HEAD"], flag)?;
    if options.preview() {
        return r::json(
            &json!({"schema":1,"current":current,"ref":reference,"actions":["fetch target","verify clean checkout and worker/call fences","verify native payload","reconcile recorded components","doctor gate","publish receipt"],"not_previewed":["fetch","provider refresh"]}),
        );
    }
    r::child_guard()?;
    let check = options.has("--check")
        || options.tool == "auto-update" && options.action != "apply" && !options.has("--apply");
    if !check {
        let mut attempt = ApplyAttempt {
            current,
            target: String::new(),
            reference: reference.into(),
        };
        return apply_update(paths, options, flag, services, &mut attempt, reviewed);
    }
    let _fetch_guard = fetch_lock(paths, flag)?;
    let current = r::git(&paths.source, &["rev-parse", "HEAD"], flag)?;
    let (target, reference) = match fetch(paths, reference, options.has("--fallback-to-edge"), flag)
    {
        Ok(target) => target,
        Err(error) => {
            if options.tool == "auto-update" {
                publish(paths, "failed", &current, "", reference)?;
            }
            return Err(error);
        }
    };
    if target.len() != 40 || !target.bytes().all(|b| b.is_ascii_hexdigit()) {
        return r::fail("invalid fetched update commit");
    }
    let result = json!({"schema":1,"checked_at":r::now(),"current_commit":current,"target_commit":target,"update_available":current!=target,"ref":reference});
    if options.tool == "auto-update" {
        publish(
            paths,
            if current == target {
                "up_to_date"
            } else {
                "update_available"
            },
            &current,
            &target,
            reference,
        )?;
    }
    if options.has("--json") {
        r::json(&result)
    } else {
        Ok(r::text(format!(
            "update-check: {} {current}{}",
            if current == target {
                "up_to_date"
            } else {
                "available"
            },
            if current == target {
                String::new()
            } else {
                format!(" -> {target}")
            }
        )))
    }
}

pub(crate) fn process(pid: u32, flag: &AtomicBool, cwd: &std::path::Path) -> Option<(String, u32)> {
    if let Ok(raw) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        let fields = raw
            .rsplit_once(") ")?
            .1
            .split_whitespace()
            .collect::<Vec<_>>();
        return Some((
            format!("proc:{}", fields.get(19)?),
            fields.get(1)?.parse().ok()?,
        ));
    }
    let ps = r::find("ps", cwd).or_else(|| {
        [
            std::path::Path::new("/bin/ps"),
            std::path::Path::new("/usr/bin/ps"),
        ]
        .into_iter()
        .find(|p| p.is_file())
        .map(std::path::Path::to_path_buf)
    })?;
    let out = r::command_env(
        ps,
        &[
            "-p".into(),
            pid.to_string().into(),
            "-o".into(),
            "ppid=".into(),
            "-o".into(),
            "lstart=".into(),
        ],
        cwd,
        None,
        flag,
        Duration::from_secs(3),
        &[("LC_ALL", std::ffi::OsStr::new("C"))],
    )
    .ok()?;
    if out.0 != 0 {
        return None;
    }
    let text = String::from_utf8(out.1).ok()?;
    let mut words = text.split_whitespace();
    let parent = words.next()?.parse().ok()?;
    Some((
        format!("ps:{}", words.collect::<Vec<_>>().join(" ")),
        parent,
    ))
}
pub(crate) fn ancestor(pid: u32, flag: &AtomicBool, paths: &Paths) -> bool {
    let mut current = std::process::id();
    for _ in 0..64 {
        if current == pid {
            return true;
        }
        if current <= 1 {
            return false;
        }
        let Some((_, parent)) = process(current, flag, &paths.cwd) else {
            return false;
        };
        if parent == current {
            return false;
        }
        current = parent;
    }
    false
}
fn text_field(path: &std::path::Path) -> Option<String> {
    String::from_utf8(r::read(path, 65536).ok()?)
        .ok()
        .map(|s| s.trim().to_owned())
}
pub(crate) fn fences(paths: &Paths, flag: &AtomicBool) -> Result<()> {
    let workers = std::env::var_os("OMS_DELEGATE_WORKTREE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .unwrap_or(paths.home.join(".cache"))
                .join("oh-my-setting/worktrees")
        });
    if workers.is_dir() {
        for row in std::fs::read_dir(workers)? {
            let row = row?;
            if !row
                .file_name()
                .to_string_lossy()
                .starts_with("oh-my-setting-delegate.")
            {
                continue;
            }
            let marker = row.path().join(".oh-my-setting-tmp");
            let Some(raw) = text_field(&marker) else {
                continue;
            };
            let field = |name| {
                raw.lines().find_map(|l| {
                    l.split_once('=')
                        .filter(|(k, _)| *k == name)
                        .map(|(_, v)| v)
                })
            };
            if field("kind") != Some("oh-my-setting-temp") {
                continue;
            }
            let Some(pid) = field("pid")
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|n| *n > 0)
            else {
                return Err(r::Error(
                    76,
                    "installation deferred: unproven worker identity".into(),
                ));
            };
            if let Some((start, _)) = process(pid, flag, &paths.cwd)
                && field("process-start").is_none_or(|v| v == start)
            {
                return Err(r::Error(76, "installation deferred: live worker".into()));
            }
        }
    }
    let mut roots = std::collections::BTreeSet::from([paths.source.clone(), paths.cwd.clone()]);
    if let Some(more) = std::env::var_os("OMS_UPDATE_CALL_REPOS") {
        for path in more.to_string_lossy().lines().filter(|s| !s.is_empty()) {
            roots.insert(r::physical(&PathBuf::from(path))?);
        }
    }
    for root in roots {
        for sub in [".oms", ".oms/locks", ".oms/locks/canonical-sync.d"] {
            let path = root.join(sub);
            if r::exists(&path) && (path.is_symlink() || !path.is_dir()) {
                return Err(r::Error(
                    76,
                    "installation deferred: unsafe panel registry".into(),
                ));
            }
        }
        let registry = root.join(".oms/locks/canonical-sync.d");
        if !registry.exists() {
            continue;
        }
        for row in std::fs::read_dir(registry)? {
            let entry = row?.path();
            let pid = text_field(&entry.join("pid"))
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|n| *n > 0);
            let saved = text_field(&entry.join("process-start"));
            if !entry.is_symlink()
                && entry.is_dir()
                && let (Some(pid), Some(saved)) = (pid, saved.filter(|s| !s.is_empty()))
            {
                if let Some((actual, _)) = process(pid, flag, &paths.cwd) {
                    if actual != saved || ancestor(pid, flag, paths) {
                        continue;
                    }
                } else if !crate::lifecycle_lock::alive(pid) {
                    continue;
                }
            }
            return Err(r::Error(
                76,
                "installation deferred: live or unproven panel call".into(),
            ));
        }
    }
    Ok(())
}
fn gate(
    paths: &Paths,
    options: &Options,
    flag: &AtomicBool,
    services: &dyn crate::Services,
    phase: crate::IncomingPhase,
    revision: &str,
    old: &Value,
) -> Result<crate::Output> {
    let out = services.incoming_lifecycle(
        phase,
        &paths.source,
        revision,
        &r::bytes(old)?,
        &options.raw,
        flag,
    );
    if out.0 != 0 {
        return Err(r::Error(
            out.0,
            format!(
                "incoming native lifecycle {phase:?} failed; provider output withheld{}",
                authored_lines(&out.2)
            ),
        ));
    }
    r::check(flag)?;
    Ok(out)
}

/// The last OMS-authored `error: `/`hint: ` lines of a failed child, redacted
/// and bounded, each preceded by a newline. All other stderr stays withheld, as
/// does everything when the redaction scan cannot run.
fn authored_lines(stderr: &[u8]) -> String {
    use std::os::unix::ffi::OsStringExt;
    let text = String::from_utf8_lossy(stderr);
    let mut lines: Vec<_> = r::plain_lines(&text)
        .rev()
        .filter(|line| line.starts_with("error: ") || line.starts_with("hint: "))
        .take(4)
        .collect();
    lines.reverse();
    let env: Vec<_> = std::env::vars_os()
        .map(|(name, value)| (name.into_vec(), value.into_vec()))
        .collect();
    let env: Vec<_> = env
        .iter()
        .map(|(name, value)| (name.as_slice(), value.as_slice()))
        .collect();
    let Ok(redacted) = oms_scrub::redact(lines.join("\n").as_bytes(), &env) else {
        return String::new();
    };
    String::from_utf8_lossy(&redacted.bytes)
        .lines()
        .map(|line| format!("\n{}", line.chars().take(300).collect::<String>()))
        .collect()
}

struct PostRefresh {
    tools: &'static str,
    integrations: &'static str,
    skip_reason: Option<&'static str>,
    diagnostics: Vec<crate::IncomingDiagnostic>,
}
impl PostRefresh {
    fn exit(&self) -> i32 {
        self.diagnostics.last().map_or(0, |d| d.exit)
    }
}
fn post_refresh(
    paths: &Paths,
    options: &Options,
    flag: &AtomicBool,
    services: &dyn crate::Services,
    revision: &str,
    receipt: &[u8],
) -> PostRefresh {
    use crate::{IncomingDiagnostic, IncomingPhase as Phase};
    let mut result = PostRefresh {
        tools: "skipped",
        integrations: "skipped",
        skip_reason: None,
        diagnostics: Vec::new(),
    };
    if options.has("--rollback") || options.has("--no-tools") {
        result.skip_reason = Some(if options.has("--rollback") {
            "rollback"
        } else {
            "no_tools"
        });
        return result;
    }
    let run = |phase| {
        let out = if r::check(flag).is_err() {
            (130, Vec::new(), Vec::new())
        } else {
            services.incoming_lifecycle(phase, &paths.source, revision, receipt, &options.raw, flag)
        };
        let mut diagnostic = IncomingDiagnostic::capture(phase, &out);
        if r::check(flag).is_err() {
            diagnostic.exit = 130;
        }
        diagnostic
    };
    result.diagnostics.push(run(Phase::RefreshTools));
    if result.exit() != 0 {
        result.tools = "failed";
        result.skip_reason = Some("refresh_failed");
        return result;
    }
    result.tools = "updated";
    if options.has("--no-doctor") {
        result.skip_reason = Some("no_doctor");
        return result;
    }
    result.diagnostics.push(run(Phase::VerifyIntegrations));
    result.integrations = match result.exit() {
        0 => "passed",
        130 => "cancelled",
        _ => "failed",
    };
    result
}
fn managed_paths(paths: &Paths, old: &Value) -> Result<Vec<PathBuf>> {
    let mut targets = std::collections::BTreeSet::new();
    for name in [
        ".codex/AGENTS.md",
        ".claude/CLAUDE.md",
        ".gemini/AGENTS.md",
        ".oh-my-setting-prompts",
        ".oh-my-setting-workflows",
        ".local/bin/oms",
        ".claude/output-styles/oms-korean.md",
        ".claude.json",
        ".gemini/config/plugins/oh-my-setting",
    ] {
        targets.insert(paths.home.join(name));
    }
    for name in [
        ".codex/skills",
        ".claude/skills",
        ".gemini/config/skills",
        ".gemini/antigravity/skills",
    ] {
        let root = paths.home.join(name);
        if root.is_dir() {
            for entry in std::fs::read_dir(&root)? {
                let path = entry?.path();
                if path
                    .file_name()
                    .is_some_and(|s| s.to_string_lossy().starts_with("oms-"))
                {
                    targets.insert(path);
                }
            }
        }
        for source in crate::install::skill_sources(paths)? {
            if let Some(name) = source.file_name() {
                targets.insert(root.join(name));
            }
        }
    }
    targets.extend([
        paths.claude_settings()?,
        paths.codex_config()?,
        paths.receipt.clone(),
        crate::snapshot::output_path(paths)?,
        paths.config.join("capabilities.json"),
    ]);
    if let Some(file) = old["native"]["frontdoor"].as_str() {
        targets.insert(PathBuf::from(file));
    }
    targets.insert(paths.codex_home()?.join("config.toml"));
    for rel in [
        "plugins/cache/oh-my-setting-local/oh-my-setting",
        "plugins/marketplaces/oh-my-setting-local",
    ] {
        targets.insert(paths.codex_home()?.join(rel));
    }
    let original = targets.iter().cloned().collect::<Vec<_>>();
    for target in original {
        targets.insert(crate::install::marker(&target));
        if let Some(name) = target.file_name() {
            for suffix in [".oms-bak", ".oh-my-setting-backup"] {
                targets
                    .insert(target.with_file_name(format!("{}{suffix}", name.to_string_lossy())));
            }
        }
        if let Some(parent) = target.parent().filter(|p| p.is_dir()) {
            for entry in std::fs::read_dir(parent)? {
                let path = entry?.path();
                if path
                    .file_name()
                    .zip(target.file_name())
                    .is_some_and(|(n, t)| {
                        n.to_string_lossy()
                            .starts_with(&format!("{}.backup.", t.to_string_lossy()))
                    })
                {
                    targets.insert(path);
                }
            }
        }
    }
    Ok(targets.into_iter().collect())
}
// Retain the locked selection for failure reporting, including failures before
// activation. The caller's initial snapshot is only a pre-admission fallback.
struct ApplyAttempt {
    current: String,
    target: String,
    reference: String,
}

fn apply_update(
    paths: &Paths,
    options: &Options,
    flag: &AtomicBool,
    services: &dyn crate::Services,
    attempt: &mut ApplyAttempt,
    reviewed: Option<ReviewedRelease<'_>>,
) -> Result<crate::Output> {
    r::child_guard()?;
    if borrowed(paths).unwrap_or(false) {
        return r::fail("an incoming gate cannot recursively update the installation");
    }

    let scheduled = options.tool == "auto-update";
    if !scheduled {
        fences(paths, flag)?;
    }
    let _operation = crate::lifecycle_lock::acquire(paths, flag)?;
    let _guard = r::lock(&paths.receipt, &paths.cwd)?;
    let result = apply_update_locked(paths, options, flag, services, attempt, reviewed);
    if scheduled && let Err(error) = &result {
        // Rollback has completed or retained its recovery journal. Publish
        // before releasing admission so another apply cannot overtake us.
        publish_mode(
            paths,
            if matches!(error.0, 75 | 76) {
                "skipped"
            } else {
                "failed"
            },
            &attempt.current,
            &attempt.target,
            &attempt.reference,
            "apply",
            None,
        )?;
    }
    result
}

fn apply_update_locked(
    paths: &Paths,
    options: &Options,
    flag: &AtomicBool,
    services: &dyn crate::Services,
    attempt: &mut ApplyAttempt,
    reviewed: Option<ReviewedRelease<'_>>,
) -> Result<crate::Output> {
    use crate::{IncomingPhase as Phase, transaction::Transaction};
    if options.tool == "auto-update" {
        fences(paths, flag)?;
    }
    // Roll back the transaction before deciding whether to remove its lease.
    let _lease;
    let mut tx = Transaction::begin_update(paths)?;
    let old = paths
        .require_owner()?
        .ok_or_else(|| r::Error(2, "update requires an install receipt".into()))?;
    attempt.reference = selected_reference(
        reviewed
            .map(|r| r.reference)
            .or_else(|| options.get("--ref")),
        Some(&old),
    )?
    .into();
    let reference = attempt.reference.as_str();
    let lease_path = paths.config.join("native-update/lease.json");
    if r::exists(&lease_path) {
        std::fs::remove_file(&lease_path)?;
        r::sync_dir(lease_path.parent().unwrap())?;
    }
    let current = r::git(&paths.source, &["rev-parse", "HEAD"], flag)?;
    attempt.current.clone_from(&current);
    if !r::git(
        &paths.source,
        &["status", "--porcelain", "--untracked-files=normal"],
        flag,
    )?
    .is_empty()
    {
        return r::fail("refusing update or rollback from a dirty install checkout");
    }
    let _fetch = fetch_lock(paths, flag)?;
    // Even a regular update can reuse the cache left by an interrupted
    // preparation. Recover it before adoption so later recovery cannot remove
    // a payload that has already become the live installation.
    crate::prepared::recover(paths)?;
    let prepared = if options.has("--apply-prepared") {
        // An interrupted preparation must be recovered before a receipt can
        // authorize activation; otherwise later recovery could remove its cache.
        Some(crate::prepared::load(paths)?.ok_or_else(|| {
            r::Error(
                2,
                "no prepared update; run oms update --prepare first".into(),
            )
        })?)
    } else {
        None
    };
    if let Some(row) = &prepared {
        row.require_current(paths, &current)?;
        row.verify_payload(paths)?;
    }
    let (target, reference) = if let Some(row) = &prepared {
        (row.target_commit.clone(), row.reference.as_str())
    } else if options.has("--rollback") {
        let target = old["previous_commit"]
            .as_str()
            .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| r::Error(2, "install receipt has no rollback commit".into()))?
            .to_owned();
        (target, reference)
    } else {
        fetch(paths, reference, options.has("--fallback-to-edge"), flag)?
    };
    // Prepared candidates and explicit edge fallback may select another ref.
    let reference = reference.to_owned();
    attempt.reference.clone_from(&reference);
    let reference = reference.as_str();
    attempt.target.clone_from(&target);
    if reviewed.is_some_and(|r| r.target != target) {
        return Err(r::Error(
            75,
            "update target changed after release resolution; resolve the channel again".into(),
        ));
    }
    let resolved = r::git(
        &paths.source,
        &["rev-parse", "--verify", &format!("{target}^{{commit}}")],
        flag,
    )?;
    if resolved != target || target.len() != 40 {
        return r::fail("invalid update commit");
    }
    if std::env::var("OH_MY_SETTING_UPDATE_EXPECTED_TARGET").is_ok_and(|v| v != target) {
        return Err(r::Error(75, "update target changed after preflight".into()));
    }
    let mut target = target;
    if let Ok(selected) = std::env::var("OH_MY_SETTING_UPDATE_TARGET_COMMIT") {
        if reviewed.is_some_and(|r| r.target != selected)
            || prepared
                .as_ref()
                .is_some_and(|r| r.target_commit != selected)
        {
            return Err(r::Error(
                75,
                "selected update target differs from reviewed release".into(),
            ));
        }
        if !std::env::var("OH_MY_SETTING_UPDATE_EXPECTED_TARGET").is_ok_and(|s| !s.is_empty())
            || selected.len() != 40
            || !selected.bytes().all(|b| b.is_ascii_hexdigit())
            || r::git(
                &paths.source,
                &["merge-base", "--is-ancestor", &current, &selected],
                flag,
            )
            .is_err()
            || r::git(
                &paths.source,
                &["merge-base", "--is-ancestor", &selected, &target],
                flag,
            )
            .is_err()
        {
            return Err(r::Error(
                75,
                "selected update target is not a checked fast-forward commit".into(),
            ));
        }
        target = selected;
        attempt.target.clone_from(&target);
    }
    if (options.tool == "auto-update"
        || reviewed.is_some_and(|r| r.channel == crate::ReleaseChannel::Edge))
        && !options.has("--rollback")
    {
        r::git(
            &paths.source,
            &["merge-base", "--is-ancestor", &current, &target],
            flag,
        )?;
    }
    let staged_incoming = if prepared.is_some() {
        false
    } else {
        crate::payload::prepare_incoming(paths, &target, &mut tx, services, flag)?
    };
    gate(
        paths,
        options,
        flag,
        services,
        Phase::Preflight,
        &target,
        &old,
    )?;
    // Defer before taking snapshots if a worker started during preparation.
    fences(paths, flag)?;
    if let Some(row) = &prepared {
        row.require_current(paths, &current)?;
        row.verify_payload(paths)?;
    }
    if r::git(&paths.source, &["rev-parse", "HEAD"], flag)? != current
        || !r::git(
            &paths.source,
            &["status", "--porcelain", "--untracked-files=normal"],
            flag,
        )?
        .is_empty()
    {
        return Err(r::Error(
            75,
            "installation changed before update activation".into(),
        ));
    }
    let branch = r::git(&paths.source, &["symbolic-ref", "--quiet", "HEAD"], flag).ok();
    let edge_branch = if reference == "edge" && !options.has("--rollback") {
        let name = match &prepared {
            Some(row) => row
                .edge_branch
                .clone()
                .ok_or_else(|| r::Error(2, "prepared edge update has no branch".into()))?,
            None => edge_branch(paths, flag)?,
        };
        let before = r::git(&paths.source, &["rev-parse", "--verify", &name], flag).ok();
        if let Some(tip) = &before {
            r::git(
                &paths.source,
                &["merge-base", "--is-ancestor", tip, &target],
                flag,
            )?;
        }
        tx.effect(crate::effects::Effect::GitRef {
            source: paths.source.clone(),
            name: name.clone(),
            before: before.clone(),
            after: target.clone(),
        })?;
        Some((name, before))
    } else {
        None
    };
    let original_targets = managed_paths(paths, &old)?;
    let start = tx.prepare_external(&original_targets)?;
    _lease = Lease::new(paths, flag)?;
    // Snapshotting provider state can take time. Fence again before scheduling
    // the checkout in the journal, so a deferral does not need Git rollback.
    fences(paths, flag)?;
    tx.effect(crate::effects::Effect::GitCheckout {
        source: paths.source.clone(),
        before: current.clone(),
        after: target.clone(),
        branch: branch.clone(),
    })?;
    let result = (|| -> Result<Value> {
        r::git(&paths.source, &["checkout", "--detach", &target], flag)?;
        let mut known = managed_paths(paths, &old)?;
        if old["native"]["revision"] != target {
            known.push(paths.data.join("libexec").join(&target));
            if !staged_incoming {
                known.push(paths.source.join("target/oms-native").join(&target));
            }
        }
        let fresh = known
            .into_iter()
            .filter(|p| !original_targets.contains(p))
            .collect::<Vec<_>>();
        tx.prepare_external(&fresh)?;
        let raw = gate(
            paths,
            options,
            flag,
            services,
            Phase::Reconcile,
            &target,
            &old,
        )?;
        let mut row = r::parse(&raw.1)?;
        crate::receipt::validate(&row)?;
        if crate::receipt::owner(&row)? != paths.source
            || row["commit"] != target
            || row["native"]["revision"] != target
        {
            return r::fail("incoming gate returned a mismatched install receipt");
        }
        if !options.has("--no-doctor") {
            gate(paths, options, flag, services, Phase::Verify, &target, &row)?;
        }
        if !r::git(
            &paths.source,
            &["status", "--porcelain", "--untracked-files=normal"],
            flag,
        )?
        .is_empty()
        {
            return r::fail(
                "incoming gate changed the tracked checkout; rollback recovery retained",
            );
        }
        if r::git(&paths.source, &["rev-parse", "HEAD"], flag)? != target {
            return Err(r::Error(75, "checkout changed during incoming gate".into()));
        }
        row["ref"] = json!(reference);
        row["previous_commit"] = if current == target && !options.has("--rollback") {
            old["previous_commit"].clone()
        } else {
            json!(current)
        };
        Ok(row)
    })();
    tx.finish_external(start)?;
    let row = match result {
        Ok(row) => row,
        Err(mut error) => {
            drop(tx);
            if paths.config.join("native-update/transaction.json").exists() {
                error
                    .1
                    .push_str("; rollback incomplete, recovery journal and prior payload retained");
            }
            return Err(error);
        }
    };
    if let Some((name, before)) = edge_branch {
        let previous = before.unwrap_or_else(|| "0000000000000000000000000000000000000000".into());
        r::git(
            &paths.source,
            &["update-ref", &name, &target, &previous],
            flag,
        )?;
        r::git(
            &paths.source,
            &["checkout", name.trim_start_matches("refs/heads/")],
            flag,
        )?;
    }
    let mut row = row;
    row["channel"] = json!(
        r::git(
            &paths.source,
            &["symbolic-ref", "--quiet", "--short", "HEAD"],
            flag
        )
        .unwrap_or_else(|_| "detached".into())
    );
    let receipt_bytes = r::bytes(&row)?;
    tx.write(&paths.receipt, &receipt_bytes, 0o600)?;
    if prepared.is_some() {
        tx.remove(&crate::prepared::path(paths))?;
    }
    tx.commit()?;
    let post = post_refresh(paths, options, flag, services, &target, &receipt_bytes);
    if post.exit() != 0 {
        if options.tool == "auto-update" {
            publish_mode(
                paths,
                "partial",
                &current,
                &target,
                reference,
                "apply",
                post.diagnostics.last(),
            )?;
        }
        let diagnostic = serde_json::to_string(post.diagnostics.last().unwrap())
            .expect("fixed diagnostic fields serialize");
        let message = format!(
            "core update succeeded; post-update phase failed: {diagnostic}; core and provider/tool changes were not rolled back"
        );
        let stdout = if options.has("--json") {
            r::bytes(&json!({
                "schema": 1, "status": "partial", "current_commit": target,
                "previous_commit": current, "target_commit": target,
                "ref": reference, "core": "updated", "tools": post.tools,
                "integrations": post.integrations, "integrations_skip_reason": post.skip_reason,
                "diagnostics": post.diagnostics,
            }))?
        } else {
            Vec::new()
        };
        // Preserve the failing tool's status without relabeling the committed
        // core update as a failed transaction in the scheduled caller.
        return Ok((
            post.exit(),
            stdout,
            format!("error: {message}\n").into_bytes(),
        ));
    }
    let mcp_servers = crate::doctor::retire_stale_mcp_servers(paths);
    if options.tool == "auto-update" {
        publish_mode(
            paths,
            if current == target {
                "up_to_date"
            } else {
                "updated"
            },
            &current,
            &target,
            reference,
            "apply",
            None,
        )?;
    }
    if options.has("--json") {
        r::json(&json!({
            "schema": 1, "status": if current == target { "up_to_date" } else { "updated" },
            "current_commit": target, "previous_commit": current, "target_commit": target,
            "ref": reference, "core": "updated",
            "tools": post.tools, "integrations": post.integrations,
            "integrations_skip_reason": post.skip_reason, "diagnostics": post.diagnostics,
            "mcp_servers": mcp_servers,
        }))
    } else {
        let integration = post.skip_reason.map_or_else(
            || post.integrations.to_owned(),
            |reason| format!("skipped ({reason})"),
        );
        let servers = mcp_servers
            .map(|line| format!("{line}\n"))
            .unwrap_or_default();
        Ok(r::text(format!(
            "updated: {current} -> {target}\nintegrations: {integration}\n{servers}update: ok"
        )))
    }
}

struct Lease {
    path: PathBuf,
    raw: Vec<u8>,
}
impl Lease {
    fn new(paths: &Paths, flag: &AtomicBool) -> Result<Self> {
        let path = paths.config.join("native-update/lease.json");
        let pid = std::process::id();
        let (generation, _) = process(pid, flag, &paths.cwd)
            .ok_or_else(|| r::Error(75, "cannot prove update process generation".into()))?;
        let raw = r::bytes(
            &json!({"schema":1,"pid":pid,"generation":generation,"receipt":paths.receipt}),
        )?;
        r::atomic(&path, &raw)?;
        Ok(Self { path, raw })
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        if !self
            .path
            .parent()
            .unwrap()
            .join("transaction.json")
            .exists()
            && r::read(&self.path, 65536).is_ok_and(|v| v == self.raw)
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
pub(crate) fn borrowed(paths: &Paths) -> Result<bool> {
    let file = paths.config.join("native-update/lease.json");
    if !r::exists(&file) {
        return Ok(false);
    }
    let row = r::value(&file)?;
    let pid = row["pid"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| r::Error(75, "invalid update lease".into()))?;
    let flag = AtomicBool::new(false);
    let expected = std::env::var("OMS_NATIVE_UPDATE_PARENT")
        .ok()
        .and_then(|s| s.parse::<u32>().ok());
    if row["schema"] == 1
        && row["receipt"] == json!(paths.receipt)
        && expected == Some(pid)
        && process(pid, &flag, &paths.cwd).is_some_and(|(g, _)| row["generation"] == g)
        && ancestor(pid, &flag, paths)
        && r::file_lock(&paths.receipt, &paths.cwd)?.probe() == oms_lock::Status::Held
    {
        return Ok(true);
    }
    Err(r::Error(75,"installation deferred: interrupted or concurrent update; retry the owning update for recovery".into()))
}
