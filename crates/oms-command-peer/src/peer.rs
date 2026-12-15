use crate::{
    Context, Error, Output, Result, V,
    cli::Args,
    fail, now, obj, out, process,
    providers::{self, Target},
    safety, storage, thread,
};
use oms_command_plan::{candidate_review::model_family, discussion};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(crate) const VALUES: &[&str] = &[
    "prompt",
    "prompt-file",
    "brief-file",
    "repo",
    "providers",
    "to",
    "artifact-dir",
    "model",
    "account",
    "fallback-model",
    "reasoning-effort",
    "thread",
    "topic",
    "operation",
    "print-timeout",
    "debate",
    "max-rounds",
    "base",
    "writer",
    "verify",
    "covers",
    "security-audit",
    "confirm",
    "candidate-patch",
    "candidate-sha256",
    "candidate-base",
    "carried-patch",
    "carried-patch-sha256",
    "carried-patch-base",
    "carried-patch-attempt",
    "synthesize",
    "role",
    "strategy",
    "session-id",
    "review-artifact",
    "workload",
    "repair",
    "scope",
    "task-id",
    "plan-task",
    "plan-binding",
    "context-pack",
    "expected-context-pack-sha256",
    "max-turns",
    "idle-timeout",
    "team-id",
    "team-spec-sha256",
    "team-member",
    "team-member-generation",
    "team-request-actions",
];
pub(crate) const FLAGS: &[&str] = &[
    "dry-run",
    "export-only",
    "repo-context",
    "diff",
    "no-diff",
    "memory",
    "no-memory",
    "task",
    "no-task",
    "ml-context",
    "no-ml-context",
    "hypothesis",
    "ml",
    "require-complete",
    "deliberation",
    "until-agreement",
    "new-thread",
    "all",
    "quiet",
    "session",
    "allow-sensitive",
    "no-strategy",
    "no-failures",
    "gate",
    "adaptive",
    "no-verify",
    "require-dispositions",
    "since-last",
    "read-only",
    "interactive",
    "allow-no-change",
    "allow-restructure",
    "allow-verifier-change",
    "allow-test-reduction",
    "keep-worktree",
    "context-manifest",
    "graph-context",
    "no-graph-context",
    "strict-brief",
    "json",
    "terminalize-resumed-repair",
    "team-requests",
    "synthesis-json",
    "output-json",
];
pub(crate) fn parse(argv: &[OsString]) -> Result<Args> {
    parse_with_flags(argv, FLAGS)
}
fn parse_with_flags(argv: &[OsString], flags: &[&str]) -> Result<Args> {
    let mut expanded = Vec::new();
    for (i, value) in argv.iter().enumerate() {
        expanded.push(value.clone());
        if value == "--synthesize"
            && argv
                .get(i + 1)
                .is_none_or(|s| s.to_string_lossy().starts_with('-'))
        {
            expanded.push("claude".into());
        }
    }
    let args = Args::parse(&expanded, VALUES, flags)?;
    let team = process::TeamLocator::from_args(&args)?;
    if args.has("team-request-actions") && !args.has("team-requests") {
        return fail("--team-request-actions requires --team-requests");
    }
    if args.has("team-request-actions") && args.get("team-request-actions").is_empty() {
        return fail("--team-request-actions must name an explicit bounded action list");
    }
    process::TeamRequestAction::parse_list(args.get("team-request-actions"))?;
    if args.has("team-requests")
        && (team.is_none()
            || args.has("fallback-model")
            || args.has("interactive")
            || args.has("export-only")
            || args.has("dry-run"))
    {
        return fail(
            "--team-requests requires an explicit Team and one read-only request transport",
        );
    }
    Ok(args)
}
pub(crate) fn run(tool: &str, argv: &[OsString], context: &Context<'_>) -> Result<Output> {
    if tool == "consult" && argv.iter().any(|arg| arg == "--observe-auto") {
        return crate::consult_observation::run(argv, context);
    }
    if tool == "consult" && crate::auto_consult::requested(argv) {
        return crate::auto_consult::run(argv, context, None, None);
    }
    let args = if matches!(tool, "peer-ask" | "consult" | "advise") {
        parse_with_flags(argv, &[FLAGS, &["no-current"]].concat())?
    } else {
        parse(argv)?
    };
    if args.has("no-current")
        && (!storage::identifier(args.get("thread"))
            || args.has("new-thread")
            || tool != "peer-ask"
                && !oms_command_operations::peer_operations::is_session_operation(
                    args.get("thread"),
                ))
    {
        return fail("--no-current requires an existing peer-ask or MCP operation thread");
    }
    if args.has("team-requests") && tool != "peer-ask" {
        return fail("Team requests are supported only by read-only peer-ask");
    }
    if args.has("synthesis-json")
        && (tool != "peer-ask"
            || !args.has("synthesize")
            || !args.has("require-complete")
            || args.has("deliberation") != args.has("debate")
            || args.has("until-agreement")
            || args.has("dry-run")
            || args.has("export-only"))
    {
        return fail(
            "--synthesis-json requires peer-ask --synthesize TARGET --require-complete, with both --debate N and --deliberation for rebuttals",
        );
    }
    if args.has("output-json")
        && (tool != "agent-call"
            || args.has("debate")
            || args.has("synthesize")
            || args.has("until-agreement")
            || args.has("dry-run")
            || args.has("export-only")
            || args.has("deliberation"))
    {
        return fail(
            "--output-json requires one completed agent-call without council or dry-run options",
        );
    }
    if args.has("help") {
        return Ok(out(help(tool).to_vec()));
    }
    if args.has("adaptive") {
        return fail("--adaptive belongs to peer-review");
    }
    if tool == "peer-delegate" {
        return crate::delegate::run(&args, context);
    }
    council(tool, &args, context)
}
pub(crate) fn help(tool: &str) -> &'static [u8] {
    match tool {
        "peer-ask" => include_bytes!("help/peer-ask.txt"),
        "peer-review" => include_bytes!("help/peer-review.txt"),
        "peer-delegate" => include_bytes!("help/peer-delegate.txt"),
        "consult" => include_bytes!("help/consult.txt"),
        "advise" => include_bytes!("help/advise.txt"),
        _ => include_bytes!("help/agent-call.txt"),
    }
}
pub(crate) fn run_id() -> Result<String> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let stamp = chrono::DateTime::from_timestamp(crate::seconds() as i64, 0)
        .ok_or_else(|| Error::new(2, "clock unavailable"))?;
    Ok(format!(
        "{}-{}{}",
        stamp.format("%Y%m%dT%H%M%SZ"),
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    ))
}
pub(crate) fn question(args: &Args, context: &Context<'_>) -> Result<String> {
    args.exact_operands(1)?;
    for key in ["prompt-file", "brief-file"] {
        if args.has(key) {
            let bytes = storage::file(&args.path(key, context.cwd))?;
            if bytes.len() > 1024 * 1024 {
                return fail("brief exceeds 1 MiB");
            }
            return Ok(String::from_utf8_lossy(&bytes).into_owned());
        }
    }
    let prompt = args.value("prompt", args.operand(0));
    if prompt.is_empty() {
        if args.has("ml") {
            return Ok("Review this change for silent ML failures before training.".into());
        }
        return fail("a prompt is required");
    }
    Ok(prompt.into())
}
pub(crate) fn detect_caller() -> Result<Option<String>> {
    let env_nonempty = |key: &str| std::env::var_os(key).is_some_and(|v| !v.is_empty());
    if let Ok(raw) = std::env::var("OMS_AGENT")
        && !raw.trim().is_empty()
    {
        return providers::normalize(raw.trim()).map(Some);
    }
    if env_nonempty("CLAUDECODE") || env_nonempty("CLAUDE_CODE_ENTRYPOINT") {
        return Ok(Some("claude".into()));
    }
    if env_nonempty("CODEX_SANDBOX") || env_nonempty("CODEX_THREAD_ID") {
        return Ok(Some("codex".into()));
    }
    if env_nonempty("ANTIGRAVITY_CLI")
        || env_nonempty("ANTIGRAVITY_AGENT")
        || env_nonempty("AGY_SESSION")
    {
        return Ok(Some("antigravity".into()));
    }
    Ok(None)
}
fn seat_cmd(tool: &str, provider: &str) -> (&'static str, String) {
    let kind = match tool {
        "peer-ask" => "ask",
        "advise" => "advise",
        "consult" => "consult",
        "agent-call" => "call",
        _ => "review",
    };
    (kind, format!("{tool} seat {provider}"))
}
fn seat_fingerprint(cmd: &str) -> String {
    let normalized = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
    let normalized = cached_regex!(r"\d{8,}").replace_all(&normalized, "N");
    storage::hash(normalized.as_bytes())[..16].to_owned()
}
fn seat_unresolved(repo: &Path, cmd: &str) -> (usize, i64) {
    let Ok(raw) = storage::read(repo, Path::new(".oms/failures.jsonl"), true) else {
        return (0, 0);
    };
    let Ok(rows) = storage::rows(&raw) else {
        return (0, 0);
    };
    let fp = seat_fingerprint(cmd);
    let mut count = 0usize;
    let mut last_exit = 0i64;
    for row in &rows {
        if crate::text(row, "fingerprint") != fp {
            continue;
        }
        if crate::text(row, "event") == "resolved" {
            count = 0;
        } else if crate::text(row, "event") == "fail" {
            count += 1;
            if let V::Num(n) = row.get("exit") {
                last_exit = n.parse().unwrap_or(0);
            }
        }
    }
    (count, last_exit)
}
fn seat_resolve(repo: &Path, cmd: &str, interrupted: &std::sync::atomic::AtomicBool) -> Result<()> {
    let fp = seat_fingerprint(cmd);
    let row = obj([
        ("schema", 2usize.into()),
        ("event", "resolved".into()),
        ("ts", now().into()),
        ("agent", "agent".into()),
        ("fingerprint", fp.into()),
        ("how", "auto-resolved after healthy seat response".into()),
    ]);
    storage::append(repo, Path::new(".oms/failures.jsonl"), &row, interrupted)
}
fn unresolved_failure_summary(repo: &Path) -> String {
    let Ok(raw) = storage::read(repo, Path::new(".oms/failures.jsonl"), true) else {
        return String::new();
    };
    let Ok(rows) = storage::rows(&raw) else {
        return String::new();
    };
    let mut by_fp: std::collections::BTreeMap<String, (String, String)> =
        std::collections::BTreeMap::new();
    for row in &rows {
        let fp = crate::text(row, "fingerprint").to_owned();
        if fp.is_empty() {
            continue;
        }
        if crate::text(row, "event") == "resolved" {
            by_fp.remove(&fp);
        } else if crate::text(row, "event") == "fail" {
            by_fp.insert(
                fp,
                (
                    crate::text(row, "cmd").to_owned(),
                    crate::text(row, "summary").to_owned(),
                ),
            );
        }
    }
    by_fp
        .into_iter()
        .take(5)
        .map(|(fp, (cmd, summary))| format!("- {fp} `{cmd}`: {summary}\n"))
        .collect()
}
/// Applies `--account` to the single selected provider target.
pub(crate) fn apply_account(args: &Args, targets: &mut [Target]) -> Result<()> {
    if !args.has("account") {
        return Ok(());
    }
    let account = args.get("account");
    providers::account_id(account)?;
    let [target] = targets else {
        return fail("--account requires exactly one provider");
    };
    if !target.account.is_empty() && target.account != account {
        return fail("--account conflicts with the :account= target selector");
    }
    target.account = account.into();
    Ok(())
}
pub(crate) fn directory(args: &Args, repo: &Path, kind: &str) -> Result<PathBuf> {
    let path = if args.has("artifact-dir") {
        PathBuf::from(args.get("artifact-dir"))
    } else {
        Path::new(".oms/artifacts").join(kind)
    };
    let path = if path.is_absolute() {
        path.strip_prefix(repo)
            .map_err(|_| {
                Error::new(
                    2,
                    "artifact directory must remain inside the selected repository",
                )
            })?
            .to_owned()
    } else {
        path
    };
    storage::relative(&path)?;
    Ok(path)
}
pub(crate) const MAX_WALL_SECS: u64 = 86_400;
pub(crate) const DEFAULT_ASK_WALL_SECS: u64 = 900;
pub(crate) const DEFAULT_WALL_SECS: u64 = 1_200;
pub(crate) const DEFAULT_STALL_SECS: u64 = 1_200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timeouts {
    pub wall: u64,
    pub stall: Option<u64>,
}
impl From<u64> for Timeouts {
    fn from(wall: u64) -> Self {
        Self { wall, stall: None }
    }
}

fn parse_duration(raw: &str, allow_zero: bool, label: &str) -> Result<u64> {
    let (digits, scale) = if let Some(s) = raw.strip_suffix('m') {
        (s, 60.0)
    } else if let Some(s) = raw.strip_suffix('h') {
        (s, 3600.0)
    } else {
        (raw.strip_suffix('s').unwrap_or(raw), 1.0)
    };
    let value = digits
        .parse::<f64>()
        .ok()
        .filter(|v| {
            v.is_finite()
                && (if allow_zero { *v >= 0.0 } else { *v > 0.0 })
                && *v * scale <= 31_536_000.0
        })
        .ok_or_else(|| {
            Error::new(
                2,
                if allow_zero {
                    format!("{label} must be 0 or a positive bounded duration")
                } else {
                    format!("{label} must be a positive bounded duration")
                },
            )
        })?;
    Ok((value * scale).ceil() as u64)
}

fn explicit_wall(args: &Args) -> Result<Option<u64>> {
    let raw = std::env::var("OMS_PEER_TIMEOUT").ok();
    let raw = if args.has("print-timeout") {
        Some(args.get("print-timeout").to_owned())
    } else {
        raw
    };
    raw.map(|raw| parse_duration(&raw, false, "timeout"))
        .transpose()
}

fn configured_stall() -> Result<Option<u64>> {
    match std::env::var("OMS_PEER_STALL") {
        Ok(raw) => {
            let secs = parse_duration(&raw, true, "stall timeout")?;
            Ok((secs > 0).then_some(secs))
        }
        Err(_) => Ok(Some(DEFAULT_STALL_SECS)),
    }
}

pub(crate) fn validate_timeouts(args: &Args) -> Result<()> {
    if explicit_wall(args)?.is_none() {
        configured_stall()?;
    }
    Ok(())
}

pub(crate) fn route_timeouts(
    args: &Args,
    tool: &str,
    route: &providers::Route,
) -> Result<Timeouts> {
    route_timeouts_with(
        args,
        tool,
        &route.provider,
        std::env::var("OMS_PEER_TIMEOUT").ok().as_deref(),
        std::env::var("OMS_PEER_STALL").ok().as_deref(),
    )
}

fn route_timeouts_with(
    args: &Args,
    tool: &str,
    provider: &str,
    env_timeout: Option<&str>,
    env_stall: Option<&str>,
) -> Result<Timeouts> {
    let raw_wall = if args.has("print-timeout") {
        Some(args.get("print-timeout"))
    } else {
        env_timeout
    };
    if let Some(raw) = raw_wall {
        return Ok(Timeouts {
            wall: parse_duration(raw, false, "timeout")?,
            stall: None,
        });
    }
    let stall = match env_stall {
        Some(raw) => {
            let secs = parse_duration(raw, true, "stall timeout")?;
            (secs > 0).then_some(secs)
        }
        None => Some(DEFAULT_STALL_SECS),
    };
    if providers::streams_output(provider) {
        Ok(Timeouts {
            wall: MAX_WALL_SECS,
            stall,
        })
    } else {
        let wall = if tool == "peer-ask" {
            DEFAULT_ASK_WALL_SECS
        } else {
            DEFAULT_WALL_SECS
        };
        Ok(Timeouts { wall, stall: None })
    }
}
pub(crate) const LARGE_DIFF_BYTES: usize = 16 * 1024;
/// A blocking gate must see the whole diff, so its default is larger than the
/// advisory prompt budget; `OMS_PROMPT_DIFF_BYTES` overrides both.
pub(crate) fn diff_budget(gate: bool) -> usize {
    budget_from(std::env::var("OMS_PROMPT_DIFF_BYTES").ok().as_deref(), gate)
}
fn budget_from(raw: Option<&str>, gate: bool) -> usize {
    raw.and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(if gate { 192 * 1024 } else { 64 * 1024 })
}
pub(crate) fn format_duration(secs: u64) -> String {
    if secs > 0 && secs.is_multiple_of(3600) {
        format!("{}h", secs / 3600)
    } else if secs > 0 && secs.is_multiple_of(60) {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}
pub(crate) fn rounded_secs(duration: std::time::Duration) -> u64 {
    duration.as_secs() + u64::from(duration.subsec_millis() >= 500)
}
pub(crate) fn stall_message(stall_secs: u64) -> String {
    format!(
        "no output for {}; the run was stopped",
        format_duration(stall_secs)
    )
}
pub(crate) fn timeout_message(timeout_secs: u64, diff_bytes: usize) -> String {
    let duration = format_duration(timeout_secs);
    if diff_bytes >= LARGE_DIFF_BYTES && timeout_secs < MAX_WALL_SECS {
        format!(
            "timed out after {duration} (diff is {diff_bytes} bytes; consider raising OMS_PEER_TIMEOUT)"
        )
    } else {
        format!("timed out after {duration}")
    }
}
pub(crate) fn is_interrupted_line(line: &str) -> bool {
    matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "interrupted"
            | "error: interrupted"
            | "operation interrupted"
            | "error: operation interrupted"
    )
}
pub(crate) fn dry(args: &Args, tool: &str) -> bool {
    let variable = match tool {
        "peer-ask" => "OH_MY_SETTING_ASK_DRY_RUN",
        "peer-review" => "OH_MY_SETTING_REVIEW_DRY_RUN",
        "peer-delegate" => "OH_MY_SETTING_DELEGATE_DRY_RUN",
        _ => "OH_MY_SETTING_CALL_DRY_RUN",
    };
    args.has("dry-run") || std::env::var_os(variable).is_some_and(|v| v == "1")
}
/// Gate overrides must resolve outside the canonical checkout under review.
pub(crate) fn role_profile(
    repo: &Path,
    name: &str,
    context: &Context<'_>,
    gate: bool,
) -> Result<Vec<u8>> {
    crate::check(context.interrupted)?;
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return fail("invalid role profile name");
    }
    let global = std::env::var_os("OH_MY_SETTING_ROLES_DIR")
        .filter(|v| !v.is_empty())
        .map(|v| repo.join(v))
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|v| PathBuf::from(v).join(".oh-my-setting/local/roles"))
        });
    let filename = format!("{name}.md");
    let project = repo.join(".oms/roles").join(&filename);
    if !gate && project.is_file() {
        return storage::file(&project.canonicalize()?);
    }
    if let Some(path) = global
        .map(|dir| dir.join(&filename))
        .filter(|p| p.is_file())
    {
        let resolved = path.canonicalize()?;
        if gate && (path.starts_with(repo) || resolved.starts_with(repo)) {
            return fail("gate role override must be outside the reviewed checkout");
        }
        return storage::file(&resolved);
    }
    storage::read(context.source, &Path::new("roles").join(filename), false)
}

pub(crate) fn prompt(
    tool: &str,
    args: &Args,
    repo: &Path,
    question: &str,
    frozen_diff: Option<&[u8]>,
    context: &Context<'_>,
) -> Result<crate::request_context::Prompt> {
    let workspace = tool == "peer-ask" && args.has("_lead-write");
    let mut body = crate::request_context::Prompt::framing(if tool == "peer-review" {
        "Review the diff independently. Report concrete bugs with source evidence. Do not modify files.\n"
    } else if tool == "advise" {
        "Examine the decision, evidence, alternatives, risks and next action. Do not modify files.\n"
    } else if workspace {
        if args.has("_lead-resumed") {
            ""
        } else {
            "Keep changes within the authorized workspace and scope. Publication requires separate authorization.\n"
        }
    } else if args.has("synthesis-json") {
        // Plan checks the exact discussion prompt when admitting a synthesis.
        discussion::COUNCIL_INITIAL_ROLE
    } else {
        "Read-only request. Do not modify files or run git commit or git push.\n"
    });
    if tool == "peer-review" && args.has("_review-incremental-note") {
        body.untrusted(
            "history",
            "review history",
            "advisory context",
            args.get("_review-incremental-note").as_bytes(),
        )?;
    }
    if tool == "peer-review" && args.has("adaptive") {
        body.push_str("Use one concise review pass. Focus on concrete correctness, regressions, unsafe behavior and unmet acceptance criteria; inspect relevant security boundaries when touched. Ignore style preferences, speculative redesign and requests for another general review. Report only actionable findings with source evidence; say when evidence is missing.\n");
    }
    if !workspace || !args.has("_lead-resumed") {
        body.push_str(discussion::COUNCIL_INITIAL_PRECEDENCE);
    }
    if args.has("hypothesis") {
        body.push_str("Attack this experiment design before compute is spent: falsifiability, cheapest test, confounds, tuned baseline fairness, split/leakage, metric fit, variance and preregistered effect size.\n");
    }
    if args.has("ml") {
        body.push_str("Check silent ML bugs: leakage, splits, preprocessing fit boundary, loss, eval mode, seeds, precision, distributed sampling and checkpoint reproducibility.\n");
    }
    let role = args.value("strategy", args.get("role"));
    if !role.is_empty() && !args.has("no-strategy") {
        let bytes = role_profile(
            repo,
            role,
            context,
            args.has("gate") || args.has("security-audit"),
        )?;
        body.push_layer("contract", &String::from_utf8_lossy(&bytes));
        body.push('\n');
    }
    if args.has("memory") && !args.has("no-memory") {
        let (code, bytes, _) =
            oms_command_memory::provider_context(repo, question, context.interrupted);
        if code != 0 {
            return fail("shared memory context failed");
        }
        body.untrusted("retrieved", "memory", "recorded context", &bytes)?;
    }
    if args.has("task") && !args.has("no-task") {
        let bytes = storage::read(repo, Path::new(".oms/task/current.md"), true)?;
        if !bytes.is_empty() {
            body.untrusted("task", "task", "recorded context", &bytes)?;
        }
    }
    if args.has("ml-context") && !args.has("no-ml-context") {
        let digest = crate::ml_context::build(repo, context)?;
        if !digest.is_empty() {
            body.untrusted(
                "retrieved",
                "ML project",
                "context digest",
                digest.as_bytes(),
            )?;
        }
    }
    // A resumed native Lead session already holds this thread; send only the new turn.
    if args.has("thread") && !args.has("_lead-resumed") {
        body.push_layer(
            "history",
            &thread::context(repo, args.get("thread"), 6000, 12, false, true)?,
        );
    }
    if tool == "advise" {
        body.push_layer("framing", "## Decision context\n\n");
        body.push_layer("task", question);
        body.push_layer("framing", "\n\n");
        if !args.has("no-failures") {
            let summary = unresolved_failure_summary(repo);
            if !summary.is_empty() {
                body.untrusted(
                    "retrieved",
                    "fail-ledger",
                    "unresolved failures",
                    summary.as_bytes(),
                )?;
            }
        }
        if args.has("session") || args.has("session-id") {
            let digest = crate::session::advice_digest(
                repo,
                args.get("session-id"),
                args.has("allow-sensitive"),
                context,
            )?;
            safety::outbound_prompt(digest.as_bytes())?;
            body.push_str("## Caller session history\n\n");
            body.untrusted(
                "history",
                "calling session",
                "session digest",
                digest.as_bytes(),
            )?;
        }
    } else if workspace && args.has("_lead-resumed") {
        body.push_layer("task", question);
        return Ok(body);
    } else {
        body.push_layer("framing", "Question:\n");
        body.push_layer("task", question);
        body.push_layer("framing", "\n\n");
    }
    let include_diff = (tool == "peer-review" && !args.has("no-diff")) || args.has("diff");
    if include_diff || args.has("repo-context") {
        let status = process::git(context, repo, &["status", "--short"])?;
        body.push_str("Git status:\n");
        body.untrusted("tool_result", "repository", "git status", &status)?;
    } else {
        body.push_str("Repository context: omitted.\n");
    }
    if include_diff {
        let base = args.value("_review-base", args.value("base", "HEAD"));
        if base.starts_with('-') {
            return fail("invalid diff base");
        }
        let captured;
        let diff = if let Some(bytes) = frozen_diff {
            bytes
        } else {
            captured = process::git(
                context,
                repo,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    base,
                    "--",
                ],
            )?;
            captured.as_slice()
        };
        let budget = diff_budget(args.has("gate"));
        if args.has("gate") && diff.len() > budget {
            return fail(
                "blocking gate requires the complete diff within OMS_PROMPT_DIFF_BYTES; split the change or raise the budget",
            );
        }
        body.push_str("Diff:\n");
        if diff.len() > budget {
            body.untrusted("tool_result", "repository", "git diff", &diff[..budget])?;
            body.push_layer(
                "framing",
                &format!(
                    "\n[git diff truncated: {} of {} bytes shown]\n",
                    budget,
                    diff.len()
                ),
            );
        } else {
            body.untrusted("tool_result", "repository", "git diff", diff)?;
        }
    }
    if args.has("synthesis-json") {
        body.push_str(discussion::COUNCIL_INITIAL_SECTIONS);
    } else if args.has("gate") {
        body.push_str(crate::review::GATE_INSTRUCTION);
    } else if tool == "peer-review" && args.has("adaptive") {
        body.push_str(crate::review::ADAPTIVE_FINDINGS_INSTRUCTION);
    } else if args.has("until-agreement") {
        body.push_str("\nStart with a single Answer: line so agreement can be compared.\n");
    }
    safety::outbound_prompt(body.as_bytes())?;
    Ok(body)
}
fn validate_council_round(seats: &[Seat]) -> Result<()> {
    if seats.iter().any(|seat| seat.code == 130) {
        return Err(Error::new(
            130,
            "council interrupted; synthesis was not started",
        ));
    }
    if seats
        .iter()
        .any(|seat| !seat.complete || seat.code != 0 || seat.quality != "ok")
    {
        return fail("council rounds are incomplete; synthesis was not started");
    }
    for seat in seats {
        discussion::lint_council_response(&seat.answer, seat.round as u64, false)
            .map_err(|e| Error::new(e.code, e.message))?;
    }
    Ok(())
}

// Bound the number of disposable worktrees and supervised provider calls. Each
// seat publishes its own completed turn before the round barrier is released.
const COUNCIL_CONCURRENCY: usize = 4;

#[allow(clippy::too_many_arguments)]
fn call_round(
    tool: &str,
    args: &Args,
    repo: &Path,
    dir: &Path,
    run: &str,
    targets: &[Target],
    routes: &[providers::Route],
    body: &crate::request_context::Prompt,
    round: usize,
    warnings: &mut Vec<u8>,
    context: &Context<'_>,
) -> Result<Vec<Seat>> {
    let mut seats = Vec::with_capacity(targets.len());
    let parallelism = context
        .executor
        .council_parallelism()
        .clamp(1, COUNCIL_CONCURRENCY);
    // Linux ACP owns its duplex child directly. A threaded round cannot
    // establish exclusive subreaper ownership for that call.
    #[cfg(target_os = "linux")]
    let parallelism = if routes
        .iter()
        .any(|r| providers::acp_selected(&r.provider).unwrap_or(false))
    {
        1
    } else {
        parallelism
    };
    for (targets, routes) in targets.chunks(parallelism).zip(routes.chunks(parallelism)) {
        crate::check(context.interrupted)?;
        if targets.len() == 1 {
            seats.push(call_routed(
                tool,
                args,
                repo,
                dir,
                run,
                &targets[0],
                body,
                round,
                warnings,
                context,
                routes[0].clone(),
                None,
            )?);
            continue;
        }
        let outcomes = std::thread::scope(|scope| {
            let mut workers = Vec::with_capacity(targets.len());
            let mut launch_error = None;
            for (target, route) in targets.iter().zip(routes) {
                let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                    let mut warnings = Vec::new();
                    let seat = call_routed(
                        tool,
                        args,
                        repo,
                        dir,
                        run,
                        target,
                        body,
                        round,
                        &mut warnings,
                        context,
                        route.clone(),
                        None,
                    );
                    (seat, warnings)
                });
                match worker {
                    Ok(worker) => workers.push(worker),
                    Err(_) => {
                        launch_error = Some(Error::new(75, "council worker could not start"));
                        break;
                    }
                }
            }
            // Join every started call even after a sibling's error. Dropping a
            // result must never detach provider supervision or invent cleanup.
            let outcomes = workers
                .into_iter()
                .map(|worker| {
                    worker.join().unwrap_or_else(|_| {
                        (
                            Err(Error::new(
                                75,
                                "council seat outcome unknown; reconcile before retrying",
                            )),
                            Vec::new(),
                        )
                    })
                })
                .collect::<Vec<_>>();
            (outcomes, launch_error)
        });
        let (outcomes, mut error) = outcomes;
        for (result, diagnostics) in outcomes {
            warnings.extend(diagnostics);
            match result {
                Ok(seat) => seats.push(seat),
                Err(err) if error.is_none() || err.code == 130 => error = Some(err),
                Err(_) => {}
            }
        }
        if let Some(error) = error {
            return Err(error);
        }
    }
    Ok(seats)
}

/// Process supervision and native answer decoding have different completion criteria.
/// Keep the former for a managed charge before the decoder combines them.
struct ConsultExecution<'a> {
    executor: &'a dyn process::Executor,
    operation: &'a str,
    attempt: Option<&'a str>,
    target: &'a Target,
    task: &'a str,
    admitted: AtomicBool,
    observed: std::sync::Mutex<Option<ConsultLaunch>>,
}

impl ConsultExecution<'_> {
    fn observe(
        &self,
        identity: &oms_command_telemetry::store::usage::Identity,
        result: &Result<process::Completed>,
        interrupted: &AtomicBool,
    ) {
        let mut observed = self.observed.lock().unwrap();
        // A later overflow attempt cannot prove what happened in an earlier
        // unsupervised one under the same grant charge.
        if !matches!(*observed, Some(ConsultLaunch::Unknown)) {
            *observed = Some(
                result
                    .as_ref()
                    .ok()
                    .filter(|done| {
                        identity.operation_id == self.operation
                            && identity.provider == self.target.provider
                            && identity.task_id.as_deref() == Some(self.task)
                            && (self.target.account.is_empty()
                                || identity.account.as_deref().unwrap_or("default")
                                    == self.target.account)
                            && self.attempt.is_some()
                            && identity.attempt_id.as_deref() == self.attempt
                            && !interrupted.load(Ordering::Acquire)
                            && done.complete
                            && done.stalled.is_none()
                            && done.cleanup_complete == Some(true)
                    })
                    .map_or(ConsultLaunch::Unknown, |done| {
                        ConsultLaunch::Exited(done.code)
                    }),
            );
        }
    }
}

impl process::Executor for ConsultExecution<'_> {
    fn execute_provider(
        &self,
        request: process::Invocation,
        identity: &oms_command_telemetry::store::usage::Identity,
        direct: bool,
        interrupted: &AtomicBool,
    ) -> Result<process::Completed> {
        let result = self
            .executor
            .execute_provider(request, identity, direct, interrupted);
        self.observe(identity, &result, interrupted);
        result
    }

    fn execute_acp(
        &self,
        request: process::Invocation,
        binding: crate::acp::LaunchBinding<'_>,
        interrupted: &AtomicBool,
    ) -> Result<process::Completed> {
        let identity = binding.identity().clone();
        let result = self.executor.execute_acp(request, binding, interrupted);
        self.observe(&identity, &result, interrupted);
        result
    }

    fn execute(
        &self,
        request: process::Invocation,
        interrupted: &AtomicBool,
    ) -> Result<process::Completed> {
        // Generic calls in this path are Git setup/probes. An alternate
        // physical entry cannot certify non-entry or a bound terminal exit.
        if request.physical_call.is_some() || request.argv.first().is_none_or(|a| a != "git") {
            *self.observed.lock().unwrap() = Some(ConsultLaunch::Unknown);
        }
        self.executor.execute(request, interrupted)
    }

    fn with_physical_contract(
        &self,
        attempt: &process::PhysicalAttempt<'_>,
        deadline: std::time::Instant,
        interrupted: &AtomicBool,
        register: process::RegisterPhysical<'_>,
    ) -> Result<()> {
        self.executor.with_physical_contract(
            attempt,
            deadline,
            interrupted,
            Box::new(|contract| {
                let call = register(contract)?;
                self.admitted.store(true, Ordering::Release);
                Ok(call)
            }),
        )
    }

    fn group_resolver(&self) -> Option<oms_command_plan::services::GroupResolver> {
        self.executor.group_resolver()
    }

    fn plan_delegate_services(&self) -> Option<&dyn oms_command_plan::Services> {
        self.executor.plan_delegate_services()
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ConsultLaunch {
    Preparing,
    RefusedBeforeLaunch,
    Unknown,
    StaleBeforeLaunch,
    Exited(i32),
}

/// Lives only for the synchronous invocation of this reserved operation.
pub(crate) struct ConsultInvocation<'a> {
    pub operation: &'a str,
    pub launch: ConsultLaunch,
    pub attempt: Option<String>,
}

pub(crate) fn consult_seat(
    args: &Args,
    repo: &Path,
    raw_target: &str,
    question: &str,
    context: &Context<'_>,
    observation: Option<&mut ConsultInvocation<'_>>,
) -> Result<Seat> {
    let target = Target::parse(raw_target)?;
    let dir = directory(args, repo, "consult")?;
    let body = prompt("agent-call", args, repo, question, None, context)?;
    let run = run_id()?;
    let route = call_route("agent-call", args, repo, &target, context)?;
    run_routed(
        "agent-call",
        args,
        repo,
        &dir,
        &run,
        &target,
        &body,
        0,
        &mut Vec::new(),
        context,
        route,
        None,
        observation,
    )
}

#[derive(Clone)]
pub(crate) struct Seat {
    pub attempt_id: Option<String>,
    pub target: Target,
    pub route: providers::Route,
    pub requested_model: String,
    pub artifact: PathBuf,
    pub answer: String,
    pub shown_answer: String,
    pub redacted_lines: usize,
    pub answer_withheld: bool,
    pub findings: Option<crate::review::ParsedFindings>,
    pub code: i32,
    pub complete: bool,
    pub cleanup_complete: bool,
    pub quality: String,
    /// Review verdict read from the raw answer before redaction, so a redacted tail cannot change it.
    pub verdict: Option<(&'static str, Option<f64>)>,
    pub round: usize,
    pub elapsed: std::time::Duration,
    pub timeout_secs: u64,
    pub stalled_secs: Option<u64>,
    pub diff_bytes: usize,
    pub artifact_sha256: String,
    pub output_start: usize,
}
impl Seat {
    fn council_output(&self) -> Result<oms_command_plan::discussion::CouncilOutput> {
        Ok(oms_command_plan::discussion::CouncilOutput {
            provider: self.route.provider.clone(),
            requested_model: self.requested_model.clone(),
            round: self.round as u64,
            artifact: self
                .artifact
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or_else(|| Error::new(2, "council artifact filename unavailable"))?
                .to_owned(),
            artifact_sha256: self.artifact_sha256.clone(),
            output_start: self.output_start,
            output_bytes: self.answer.len(),
            output_sha256: storage::hash(self.answer.as_bytes()),
            complete: self.complete,
            exit: self.code,
            quality: self.quality.clone(),
        })
    }
}
pub(crate) fn index(repo: &Path, row: &V, context: &Context<'_>) -> Result<()> {
    storage::append(
        repo,
        Path::new(".oms/artifacts/index.jsonl"),
        row,
        context.interrupted,
    )
}
fn apply_target_explicitness(route: &mut providers::Route, args: &Args) {
    if args.has("_consult-request-id") {
        route.explicit = true;
    } else if providers::panel_implicit_target() && !route.account_pinned {
        route.explicit = false;
    } else {
        route.explicit |= args.has("to") || args.has("providers");
    }
}

fn output_mode(args: &Args) -> providers::OutputMode<'static> {
    if args.has("_consult-request-id") {
        providers::OutputMode::Consultation
    } else if args.has("output-json") || args.has("synthesis-json") {
        providers::OutputMode::Native
    } else {
        providers::OutputMode::Legacy
    }
}

pub(crate) fn call_route(
    tool: &str,
    args: &Args,
    repo: &Path,
    target: &Target,
    context: &Context<'_>,
) -> Result<providers::Route> {
    let mut route = providers::route(
        context,
        target,
        args.get("model"),
        args.value("reasoning-effort", "auto"),
        if !args.get("role").is_empty() {
            args.get("role")
        } else if tool == "peer-review" {
            "reviewer"
        } else if matches!(tool, "advise" | "_synthesis")
            || args.has("synthesis-json")
            || args.has("workload")
            || providers::panel_bound_tuple().is_some()
        {
            "advisor"
        } else {
            ""
        },
    )?;
    apply_target_explicitness(&mut route, args);
    if !dry(args, tool) && !args.has("export-only") {
        providers::acp_route(&route, args.has("_lead-write"), output_mode(args))?;
        providers::distinct_fallback(&route, args.get("fallback-model"))?;
        if matches!(output_mode(args), providers::OutputMode::Native) {
            providers::require_native_output(&route.provider)?;
        }
        providers::bind_account(&mut route, repo)?;
    }
    Ok(route)
}

fn mcp_operation_id(repo: &Path, dir: &Path) -> Option<String> {
    if let Ok(rest) = dir.strip_prefix(oms_command_operations::peer_operations::RUN_ROOT) {
        let mut parts = rest.components();
        if let Some(std::path::Component::Normal(op)) = parts.next()
            && matches!(parts.next(), None | Some(std::path::Component::Normal(_)))
            && parts.next().is_none()
            && let Some(op_str) = op.to_str()
            && oms_command_operations::peer_operations::is_mcp_operation_id(op_str)
        {
            return Some(op_str.to_owned());
        }
    }
    let cancel_dir = std::env::var_os("OMS_PEER_CANCEL_DIR").map(PathBuf::from)?;
    let rel = cancel_dir.strip_prefix(repo).ok()?;
    let mut parts = rel
        .strip_prefix(oms_command_operations::peer_operations::RUN_ROOT)
        .ok()?
        .components();
    let std::path::Component::Normal(op) = parts.next()? else {
        return None;
    };
    if parts.next().is_some() {
        return None;
    }
    let op_str = op.to_str()?;
    oms_command_operations::peer_operations::is_mcp_operation_id(op_str).then(|| op_str.to_owned())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn call(
    tool: &str,
    args: &Args,
    repo: &Path,
    dir: &Path,
    run: &str,
    target: &Target,
    body: &crate::request_context::Prompt,
    round: usize,
    warnings: &mut Vec<u8>,
    context: &Context<'_>,
) -> Result<Seat> {
    let route = call_route(tool, args, repo, target, context)?;
    call_routed(
        tool, args, repo, dir, run, target, body, round, warnings, context, route, None,
    )
}

pub(crate) fn with_settling_context<T>(
    context: &Context<'_>,
    f: impl FnOnce(&Context<'_>) -> T,
) -> T {
    let settling = std::sync::atomic::AtomicBool::new(false);
    let finished = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let watchdog = scope.spawn(|| {
            std::thread::park_timeout(std::time::Duration::from_secs(2));
            if !finished.load(Ordering::Acquire) {
                settling.store(true, Ordering::Release);
            }
        });
        let bounded = Context {
            cwd: context.cwd,
            source: context.source,
            interrupted: &settling,
            executor: context.executor,
            heartbeat: None,
        };
        let result = f(&bounded);
        finished.store(true, Ordering::Release);
        watchdog.thread().unpark();
        result
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn call_routed(
    tool: &str,
    args: &Args,
    repo: &Path,
    dir: &Path,
    run: &str,
    target: &Target,
    body: &crate::request_context::Prompt,
    round: usize,
    warnings: &mut Vec<u8>,
    context: &Context<'_>,
    route: providers::Route,
    candidate: Option<(&Path, &providers::CandidateCall)>,
) -> Result<Seat> {
    run_routed(
        tool, args, repo, dir, run, target, body, round, warnings, context, route, candidate, None,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_routed(
    tool: &str,
    args: &Args,
    repo: &Path,
    dir: &Path,
    run: &str,
    target: &Target,
    body: &crate::request_context::Prompt,
    round: usize,
    warnings: &mut Vec<u8>,
    context: &Context<'_>,
    mut route: providers::Route,
    candidate: Option<(&Path, &providers::CandidateCall)>,
    mut consult: Option<&mut ConsultInvocation<'_>>,
) -> Result<Seat> {
    let candidate_checkout = candidate.map(|(checkout, _)| checkout);
    let (seat_kind, cmd_key) = seat_cmd(tool, &target.provider);
    let (unresolved_count, last_exit) = if round == 0 && tool != "_synthesis" {
        seat_unresolved(repo, &cmd_key)
    } else {
        (0, 0)
    };
    if unresolved_count > 0 {
        warnings.extend_from_slice(
            format!(
                "warning: {} {seat_kind} seat has unresolved no-answer history (count={unresolved_count}, last exit {last_exit})\n",
                target.provider
            )
            .as_bytes(),
        );
    }
    let requested_model = route.model.clone();
    let suffix = if round == 0 {
        String::new()
    } else {
        format!("-r{round}")
    };
    let artifact = if tool == "_synthesis" {
        dir.join(format!("_synthesis-{run}{suffix}.md"))
    } else {
        dir.join(format!(
            "{}{}-{}{}-{run}{suffix}.md",
            if candidate_checkout.is_some() {
                "_candidate-"
            } else {
                ""
            },
            target.provider,
            crate::board::slug(args.value("prompt", "call")),
            if target.account.is_empty() && target.model.is_empty() {
                String::new()
            } else {
                format!(
                    "-{}",
                    &storage::hash(format!("{}:{}", target.account, target.model).as_bytes())[..12]
                )
            }
        ))
    };
    let seat_line = if unresolved_count > 0 {
        "- seat-health: unresolved no-answer history\n"
    } else {
        ""
    };
    let header = format!(
        "# OMS {tool}\n\n- provider: {}\n- model: {}\n- run: {run}\n- round: {round}\n{seat_line}\n## Prompt\n\n{body}\n",
        target.provider, route.model
    );
    let mut dispatch =
        crate::dispatch_context::DispatchContext::from_environment(args.get("task-id"));
    if args.has("_consult-request-id") {
        dispatch.task_id = args.get("task-id").to_owned();
        if args.has("_consult-parent") {
            dispatch.parent_attempt_id = Some(args.get("_consult-parent").to_owned());
        }
    }
    let panel_council = tool == "peer-ask"
        && args.has("deliberation")
        && args.has("require-complete")
        && args.has("thread")
        && dispatch.panel.is_some();
    let publication_error = |stage| {
        move |error: Error| {
            if panel_council {
                Error {
                    message: format!(
                        "council seat {} round {round}: {stage} failed; reconcile before retrying",
                        target.provider
                    ),
                    ..error
                }
            } else {
                error
            }
        }
    };
    storage::write(
        repo,
        &artifact,
        header.as_bytes().to_vec(),
        false,
        context.interrupted,
    )
    .map_err(publication_error("artifact write"))?;
    let diff_bytes = args.get("_review-diff-bytes").parse::<usize>().unwrap_or(0);
    if dry(args, tool) || args.has("export-only") {
        let timeout_secs = route_timeouts(args, tool, &route).map_or(0, |t| t.wall);
        return Ok(Seat {
            attempt_id: None,
            target: target.clone(),
            route,
            artifact,
            answer: String::new(),
            shown_answer: String::new(),
            redacted_lines: 0,
            answer_withheld: false,
            findings: None,
            code: 0,
            complete: false,
            cleanup_complete: false,
            quality: "empty".into(),
            verdict: None,
            round,
            artifact_sha256: String::new(),
            output_start: 0,
            requested_model,
            elapsed: std::time::Duration::ZERO,
            timeout_secs,
            stalled_secs: None,
            diff_bytes,
        });
    }
    let scope = (tool == "peer-ask"
        && round == 0
        && args.has("no-current")
        && args.get("providers") == target.provider
        && !args.has("debate")
        && matches!(target.provider.as_str(), "codex" | "claude" | "antigravity"))
    .then(|| {
        crate::lead_observation::Scope::from_owner(
            repo,
            dir,
            args.get("thread"),
            &target.provider,
            context,
        )
    })
    .flatten();
    let lead_write = tool == "peer-ask"
        && round == 0
        && args.has("_lead-write")
        && scope.is_some()
        && crate::lead_observation::write_authorized(
            repo,
            dir,
            args.get("thread"),
            &target.provider,
            context,
        );
    // A pinned consultation starts clean at its authorized commit even when
    // the owner's checkout has unrelated tracked edits.
    let before = if args.has("_consult-base") {
        Ok(Vec::new())
    } else if lead_write || candidate_checkout.is_some() {
        Err(Error::new(1, "skipped for lead write"))
    } else {
        process::git(
            context,
            repo,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--binary",
                "--full-index",
                "HEAD",
                "--",
            ],
        )
    };
    // A managed consultation reads the owner's checked base commit, never the
    // live HEAD or tracked edits of the owner checkout.
    let pinned = args.has("_consult-base").then(|| args.get("_consult-base"));
    let private = if lead_write || candidate_checkout.is_some() {
        None
    } else if let Some(base) = pinned {
        if base.len() != 40 || !base.bytes().all(|b| b.is_ascii_hexdigit()) {
            return fail("managed consultation requires its checked base commit");
        }
        Some(crate::delegate::Worktree::create(repo, base, context)?)
    } else if before.is_ok() {
        Some(crate::delegate::Worktree::create(repo, "HEAD", context)?)
    } else if args.has("_consult-request-id") {
        return fail("automatic consultation requires a disposable project worktree");
    } else if target.provider == "antigravity" {
        return fail("Antigravity read access requires a disposable repository worktree");
    } else {
        None
    };
    if let (Some(tree), Ok(patch), None) = (&private, &before, pinned)
        && !patch.is_empty()
    {
        process::git_input(
            context,
            &tree.path,
            &["apply", "--index", "--binary", "--whitespace=nowarn", "-"],
            Some(patch.clone()),
        )?;
    }
    let workdir = candidate_checkout
        .unwrap_or_else(|| private.as_ref().map_or(repo, |tree| tree.path.as_path()));
    let mut trace = None;
    let live_attempt = if repo.join(".oms").is_dir() && tool != "_synthesis" {
        let mut refs = obj([("artifact", artifact.to_string_lossy().into_owned().into())]);
        if let Some(mcp_op) = mcp_operation_id(repo, dir) {
            refs.set("mcp_operation", mcp_op);
        }
        dispatch.peer_refs(&mut refs, &route, tool);
        if args.has("_consult-scope") {
            dispatch.trace_scope(&mut refs, args.get("_consult-scope"));
        }
        if args.has("_consult-request-id") {
            refs.set("consultation_kind", "automatic");
            for (flag, key) in [
                ("_consult-request-id", "consultation_request_id"),
                ("_consult-requester", "consultation_requester"),
                ("_consult-plan", "consultation_plan_id"),
                ("_consult-task-sha", "consultation_task_sha256"),
            ] {
                if args.has(flag) {
                    refs.set(key, args.get(flag));
                }
            }
        }
        let req = oms_command_operations::StartRequest {
            provider: route.provider.clone(),
            tool: tool.to_owned(),
            task_id: dispatch.task_id.clone(),
            parent_attempt_id: dispatch.parent_attempt_id.clone().unwrap_or_default(),
            refs,
            ..Default::default()
        };
        oms_command_operations::create_attempt(repo, &req, context.interrupted)
            .ok()
            .and_then(|id| {
                if let Some(obs) = consult.as_deref_mut() {
                    obs.attempt = Some(id.clone());
                }
                if crate::delegate::transition(repo, &id, "starting", obj([]), context).is_ok()
                    && let Ok(row) =
                        crate::delegate::transition(repo, &id, "working", obj([]), context)
                {
                    trace = crate::delegate::provider_trace(&row);
                    Some(id)
                } else {
                    let _ = crate::delegate::transition(repo, &id, "failed", obj([]), context);
                    None
                }
            })
    } else {
        None
    };
    if candidate_checkout.is_some() && live_attempt.is_none() {
        return fail("candidate review could not record the reviewer attempt");
    }
    if args.has("_consult-request-id") && live_attempt.is_none() {
        return fail("automatic consultation could not record its attempt");
    }
    if args.has("team-requests") && live_attempt.is_none() {
        return fail("Team request lead lifecycle enrollment unavailable");
    }
    let heartbeat = live_attempt.as_ref().map(|id| process::AttemptHeartbeat {
        repo: repo.to_owned(),
        attempt: id.clone(),
    });
    let live_context = context.with_heartbeat(heartbeat.as_ref());
    let candidate_operation = candidate_checkout
        .map(|_| ("OMS_OPERATION_ID".into(), run.into()))
        .or_else(|| {
            // A managed consultation's operation id was reserved in its grant.
            args.has("_consult-operation-id").then(|| {
                (
                    "OMS_OPERATION_ID".into(),
                    args.get("_consult-operation-id").into(),
                )
            })
        });
    let mut usage_env = crate::usage::operation_env(candidate_operation.as_slice())?;
    usage_env.extend(trace);
    let cargo_guard = private
        .as_ref()
        .map(|tree| tree.cargo_env(&route.provider, &mut usage_env));
    if args.has("team-requests") {
        usage_env.push((
            "OMS_TEAM_REQUEST_PROTOCOL".into(),
            "oms-team-request-v1".into(),
        ));
        if args.has("team-request-actions") {
            usage_env.push((
                "OMS_TEAM_REQUEST_ACTIONS".into(),
                args.get("team-request-actions").into(),
            ));
        }
    }
    process::TeamLocator::append_args(args, &mut usage_env)?;
    if let Some(id) = &live_attempt {
        usage_env.push(("OMS_ATTEMPT_ID".into(), id.into()));
    }
    if !args.get("task-id").is_empty() {
        usage_env.push(("OMS_TASK_ID".into(), args.get("task-id").into()));
    }
    let operation_id = usage_env
        .iter()
        .rev()
        .find(|(k, _)| k == "OMS_OPERATION_ID")
        .unwrap()
        .1
        .to_string_lossy()
        .into_owned();
    let timeouts = route_timeouts(args, tool, &route)?;
    let timeout_secs = timeouts.wall;
    let call_started = std::time::Instant::now();
    let observed = std::cell::Cell::new(None);
    let stream = scope
        .as_ref()
        .and_then(|_| {
            crate::lead_observation::Stream::from_owner(
                repo,
                dir,
                args.get("thread"),
                &target.provider,
                workdir,
                context,
            )
        })
        .map(|stream| {
            let stream = std::sync::Arc::new(stream);
            process::StreamTap(std::sync::Arc::new(move |raw: &[u8], phase| {
                stream.observe(raw, phase)
            }))
        });
    // The admitted Plan revision can move during route, worktree and attempt
    // setup; a stale consultation settles as failed without a provider launch.
    let stale_plan = args.has("_consult-plan")
        && !crate::auto_consult::plan_binding(repo, args.get("task-id")).is_ok_and(
            |(plan, sha)| plan == args.get("_consult-plan") && sha == args.get("_consult-task-sha"),
        );
    let execution = consult.as_deref_mut().map(|obs| {
        obs.launch = ConsultLaunch::Unknown;
        ConsultExecution {
            executor: live_context.executor,
            operation: obs.operation,
            attempt: live_attempt.as_deref(),
            target,
            task: args.get("task-id"),
            admitted: AtomicBool::new(false),
            observed: Default::default(),
        }
    });
    let provider_context = Context {
        executor: execution
            .as_ref()
            .map_or(live_context.executor, |observed| observed),
        ..live_context
    };
    let result = if args.has("_consult-expires-at")
        && !args
            .get("_consult-expires-at")
            .parse::<u64>()
            .is_ok_and(|end| crate::seconds() < end)
    {
        Err(Error::new(2, "consultation grant expired before launch"))
    } else if stale_plan {
        Err(Error::new(
            2,
            "consultation Plan revision changed before launch; no provider call was made",
        ))
    } else {
        providers::execute_with_fallback_output(
            &mut route,
            if candidate_checkout.is_some() {
                ""
            } else {
                args.get("fallback-model")
            },
            body,
            workdir,
            lead_write,
            timeouts,
            repo,
            &usage_env,
            if let Some((_, call)) = candidate {
                providers::OutputMode::Candidate(call)
            } else if scope.is_some() {
                providers::OutputMode::Observed(&observed, stream.as_ref())
            } else {
                output_mode(args)
            },
            &provider_context,
        )
    };
    let mut consult_launch = execution.map_or(ConsultLaunch::Unknown, |execution| {
        if context.interrupted.load(Ordering::Acquire) {
            return ConsultLaunch::Unknown;
        }
        if stale_plan {
            return ConsultLaunch::StaleBeforeLaunch;
        }
        match (execution.observed.into_inner().unwrap(), &result) {
            (Some(exit), Ok(_)) => exit,
            // After physical registration, a fence or identity check can
            // fail. Keep that operation held unless execution is confirmed.
            (None, Err(error))
                if error.code != 130 && !execution.admitted.load(Ordering::Acquire) =>
            {
                ConsultLaunch::RefusedBeforeLaunch
            }
            _ => ConsultLaunch::Unknown,
        }
    });
    drop(cargo_guard);
    let mut result = match result {
        Ok(r) => r,
        Err(error) => crate::process::Completed {
            code: error.code,
            stdout: Vec::new(),
            stderr: error.message.into_bytes(),
            complete: false,
            stalled: None,
            cleanup_complete: candidate
                .map(|(_, call)| call.launched_cleanup.get().unwrap_or(true)),
            owned_cleanup: None,
            elapsed: call_started.elapsed(),
        },
    };
    if candidate_checkout.is_some() && context.interrupted.load(Ordering::Acquire) {
        result.code = 130;
        result.complete = false;
    }
    let stalled_secs = result.stalled.map(rounded_secs);
    if let Some(tree) = private {
        let check_and_remove = |ctx: &Context<'_>| -> Option<&'static [u8]> {
            let unchanged = tree.identity(ctx).is_ok()
                && process::git(
                    ctx,
                    &tree.path,
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--binary",
                        "--full-index",
                        "HEAD",
                        "--",
                    ],
                )
                .ok()
                .as_ref()
                    == before.as_ref().ok()
                && process::git(
                    ctx,
                    &tree.path,
                    &["ls-files", "--others", "--exclude-standard", "-z"],
                )
                .is_ok_and(|out| out.is_empty());
            if !unchanged {
                Some(b"read-only provider changed its isolated worktree; retained for inspection\n")
            } else if tree.remove(ctx).is_err() {
                Some(b"read worktree cleanup failed; reconcile before repeating the call\n")
            } else {
                None
            }
        };
        let guard_err = if context.interrupted.load(Ordering::Acquire) {
            with_settling_context(context, check_and_remove)
        } else {
            check_and_remove(context)
        };
        if let Some(msg) = guard_err {
            consult_launch = ConsultLaunch::Unknown;
            result.code = 125;
            result.complete = false;
            result.stderr.extend_from_slice(msg);
        }
    }
    let settling = std::sync::atomic::AtomicBool::new(false);
    let context = if candidate_checkout.is_some() && result.code == 130 {
        &Context {
            interrupted: &settling,
            heartbeat: None,
            ..*context
        }
    } else {
        context
    };
    let shareable = safety::redact_outbound(&result.stdout);
    if args.has("_consult-request-id") && result.code == 0 && result.complete {
        let usable = shareable.as_ref().is_ok_and(|(answer, redactions)| {
            *redactions == 0
                && answer.len() <= crate::auto_consult::ANSWER_BYTES
                && providers::answer_quality(&String::from_utf8_lossy(answer)) == "ok"
        });
        if !usable {
            result.code = 1;
            result.stderr.extend_from_slice(
                b"automatic consultation returned no shareable bounded answer\n",
            );
        }
    }
    if let Some(ref id) = live_attempt {
        // Re-recorded because a capacity overflow can move the call to another account.
        let account = providers::panel_account(&route);
        let retry_transition = |state: &str| {
            let mut last_err = None;
            for attempt_idx in 0..3 {
                let mut refs = if account.is_empty() {
                    obj([])
                } else {
                    obj([("panel_account", account.clone().into())])
                };
                if stalled_secs.is_some() {
                    refs.set("termination_reason", "stalled");
                }
                let transitioned = if args.has("team-requests") {
                    // Cleanup/terminal bookkeeping has an independent finite
                    // budget; cancellation never authorizes a new provider call.
                    with_settling_context(context, |bounded| {
                        crate::delegate::transition(repo, id, state, refs, bounded)
                    })
                } else {
                    crate::delegate::transition(repo, id, state, refs, context)
                };
                match transitioned {
                    Ok(_) => return Ok(()),
                    Err(err) => {
                        last_err = Some(err);
                        if attempt_idx < 2 {
                            std::thread::sleep(std::time::Duration::from_millis(50));
                        }
                    }
                }
            }
            Err(last_err.unwrap())
        };
        let outcome = if result.code == 0 && result.complete {
            retry_transition("review").and_then(|()| retry_transition("done"))
        } else {
            let to_state = if result.code == 124 {
                "timed_out"
            } else if result.code == 130 {
                "cancelled"
            } else {
                "failed"
            };
            retry_transition(to_state)
        };
        if let Err(err) = outcome {
            consult_launch = ConsultLaunch::Unknown;
            result.code = if result.code == 0 { 1 } else { result.code };
            result
                .stderr
                .extend_from_slice(format!("\nfailed finalizing attempt {id}: {err}\n").as_bytes());
        }
    }
    if matches!(
        consult_launch,
        ConsultLaunch::RefusedBeforeLaunch | ConsultLaunch::StaleBeforeLaunch
    ) && let Some(obs) = consult.as_deref_mut()
    {
        // A later failure writing diagnostics cannot undo a checked non-entry.
        obs.launch = consult_launch;
    }
    let mut answer = match safety::redact(&result.stdout) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) if matches!(consult_launch, ConsultLaunch::Exited(_)) && shareable.is_err() => {
            "[oms-redacted:withheld]".into()
        }
        Err(error) => return Err(error),
    };
    if candidate_checkout.is_some() {
        use oms_command_plan::candidate_review::terminal_verdict;
        if terminal_verdict(&String::from_utf8_lossy(&result.stdout)) != terminal_verdict(&answer) {
            answer = "[candidate verdict could not be preserved through redaction]".into();
        }
    }
    let findings = if tool == "peer-review" {
        Some(crate::review::seat_findings(&String::from_utf8_lossy(
            &result.stdout,
        )))
    } else {
        None
    };
    let quality = if result.complete {
        providers::answer_quality(&answer).to_owned()
    } else {
        "truncated".into()
    };
    let timed_out = !result.complete && result.code == 124 && stalled_secs.is_none();
    let interrupted_seat = !result.complete && result.code == 130;
    let redact_stderr = |raw: &[u8]| {
        safety::redact(raw).unwrap_or_else(|_| b"[oms-redacted:scan-failed]\n".to_vec())
    };
    let mut diagnostics = Vec::new();
    if let Some(secs) = stalled_secs {
        let message = stall_message(secs);
        if tool != "peer-review" {
            warnings.extend_from_slice(format!("{}: {message}\n", target.provider).as_bytes());
        }
        diagnostics.extend_from_slice(format!("error: {message}\n").as_bytes());
        let redacted = redact_stderr(&result.stderr);
        for line in String::from_utf8_lossy(&redacted).lines() {
            if line.trim().is_empty() || is_interrupted_line(line) {
                continue;
            }
            diagnostics.extend_from_slice(line.as_bytes());
            diagnostics.push(b'\n');
        }
    } else if timed_out {
        let message = timeout_message(timeout_secs, diff_bytes);
        if tool != "peer-review" {
            warnings.extend_from_slice(format!("{}: {message}\n", target.provider).as_bytes());
        }
        diagnostics.extend_from_slice(format!("error: {message}\n").as_bytes());
        // Strip bare interruption lines emitted when a timed-out child handles SIGTERM/SIGINT.
        let redacted = redact_stderr(&result.stderr);
        for line in String::from_utf8_lossy(&redacted).lines() {
            if line.trim().is_empty() || is_interrupted_line(line) {
                continue;
            }
            diagnostics.extend_from_slice(line.as_bytes());
            diagnostics.push(b'\n');
        }
    } else if interrupted_seat {
        diagnostics.extend_from_slice(b"error: interrupted\n");
        let redacted = redact_stderr(&result.stderr);
        for line in String::from_utf8_lossy(&redacted).lines() {
            if line.trim().is_empty() || is_interrupted_line(line) {
                continue;
            }
            diagnostics.extend_from_slice(line.as_bytes());
            diagnostics.push(b'\n');
        }
    } else if !result.stderr.is_empty() {
        diagnostics.extend_from_slice(&redact_stderr(&result.stderr));
    }
    // Only a completed answer can lose its verdict to redaction; timeouts keep the diagnostics path.
    let verdict = (tool == "peer-review" && result.complete).then(|| {
        if candidate_checkout.is_some() {
            return (
                oms_command_plan::candidate_review::terminal_verdict(&answer)
                    .unwrap_or("unavailable"),
                None,
            );
        }
        crate::review::verdict(
            &String::from_utf8_lossy(&result.stdout),
            Some(result.code),
            result.complete,
        )
    });
    // The verdict goes right under the title, before any provider-controlled text.
    let title = header.find("\n\n").map_or(0, |at| at + 2);
    let mut bytes = header.as_bytes()[..title].to_vec();
    if let Some((state, confidence)) = verdict {
        bytes.extend_from_slice(format!("- verdict: {state}\n").as_bytes());
        if let Some(confidence) = confidence {
            bytes.extend_from_slice(format!("- confidence: {confidence}\n").as_bytes());
        }
    }
    bytes.extend_from_slice(&header.as_bytes()[title..]);
    bytes.extend_from_slice(b"\n## Output\n\n");
    let output_start = bytes.len();
    bytes.extend_from_slice(answer.as_bytes());
    bytes.push(b'\n');
    if !diagnostics.is_empty() {
        bytes.extend_from_slice(b"\n## Diagnostics\n\n");
        bytes.extend_from_slice(&diagnostics);
    }
    if result.complete {
        bytes.extend_from_slice(format!("\n## Exit\n\n{}\n", result.code).as_bytes());
        if result.code == 0 {
            if unresolved_count > 0 {
                seat_resolve(repo, &cmd_key, context.interrupted)?;
            }
            if tool == "peer-review"
                && candidate_checkout.is_none()
                && seat_unresolved(repo, "peer-review read guard").0 > 0
            {
                seat_resolve(repo, "peer-review read guard", context.interrupted)?;
            }
        }
    }
    let artifact_sha256 = storage::hash(&bytes);
    storage::write(repo, &artifact, bytes, true, context.interrupted)
        .map_err(publication_error("artifact write"))?;
    let mut index_row = obj([
        ("schema", 1usize.into()),
        ("event_id", crate::id("evt_")?.into()),
        ("ts", now().into()),
        ("artifact_id", crate::id("art_")?.into()),
        ("kind", tool.trim_start_matches("peer-").into()),
        ("run", run.into()),
        ("operation_id", operation_id.into()),
        ("provider", target.provider.clone().into()),
        ("model", route.model.clone().into()),
        (
            "model_family",
            model_family(&route.provider, &route.model)
                .unwrap_or("unknown")
                .into(),
        ),
        ("artifact", artifact.to_string_lossy().into_owned().into()),
        ("exit", V::Num(result.code.to_string())),
        ("quality", quality.clone().into()),
    ]);
    if stalled_secs.is_some() {
        index_row.set("state", "stalled");
    } else if timed_out {
        index_row.set("state", "timed_out");
    }
    if let Some((_, call)) = candidate {
        if let Some(attempt) = live_attempt.as_ref() {
            index_row.set("attempt_id", attempt.clone());
        }
        index_row.set(
            "family_evidence",
            call.family_evidence.get().map_or(V::Null, V::from),
        );
        index_row.set("launch_failed", call.launched_cleanup.get().is_none());
        index_row.set("artifact_sha256", artifact_sha256.clone());
        index_row.set("account", route.account.clone());
        index_row.set("complete", result.complete);
        index_row.set("output_start", output_start);
        index_row.set("output_bytes", answer.len());
    }
    index(repo, &index_row, context).map_err(publication_error("artifact index write"))?;
    let (shown_answer, redacted_lines, answer_withheld) = match shareable {
        Ok((redacted, count)) => (
            String::from_utf8_lossy(&redacted).into_owned(),
            count,
            false,
        ),
        Err(_) => ("[oms-redacted:withheld]\n".to_owned(), 0, true),
    };
    if args.has("thread") {
        let role = if quality == "ok" { "answer" } else { "note" };
        let quoted = if quality != "ok" {
            format!(
                "{} returned {quality}; see {}",
                route.provider,
                artifact.display()
            )
        } else if answer_withheld {
            let candidate = format!(
                "[oms-redacted:withheld] answer withheld by the shared content scan; see {}",
                artifact.display()
            );
            if safety::outbound(candidate.as_bytes()).is_ok() {
                candidate
            } else {
                shown_answer.clone()
            }
        } else {
            shown_answer.clone()
        };
        thread::append(
            repo,
            args.get("thread"),
            role,
            &quoted,
            &[
                ("provider", route.provider.clone().into()),
                ("model", route.model.clone().into()),
                ("artifact", artifact.to_string_lossy().into_owned().into()),
                ("quality", quality.clone().into()),
            ],
            context,
        )
        .map_err(publication_error("thread append"))?;
    }
    if result.code == 0
        && result.complete
        && quality == "ok"
        && let (Some(scope), Some(observation)) = (scope, observed.take())
    {
        scope.publish(&observation, &artifact, &artifact_sha256);
    }
    if let Some(obs) = consult {
        obs.launch = consult_launch;
    }
    Ok(Seat {
        attempt_id: live_attempt,
        target: target.clone(),
        route,
        artifact,
        answer,
        shown_answer,
        redacted_lines,
        answer_withheld,
        findings,
        code: result.code,
        complete: result.complete,
        cleanup_complete: result.cleanup_complete == Some(true),
        quality,
        verdict,
        round,
        artifact_sha256,
        output_start,
        requested_model,
        elapsed: result.elapsed,
        timeout_secs,
        stalled_secs,
        diff_bytes,
    })
}
pub(crate) fn council(tool: &str, args: &Args, context: &Context<'_>) -> Result<Output> {
    safety::parent()?;
    let mut resolved = args.clone();
    if tool == "advise" && !args.has("strategy") && !args.has("role") && !args.has("no-strategy") {
        resolved.set_value("strategy", "decision-advisor");
    }
    if tool == "consult" && !args.has("no-task") {
        resolved.set_flag("task");
    }
    if tool == "consult" && !dry(args, tool) && !args.has("export-only") && !args.has("thread") {
        let repo = storage::repository(context, &args.path("repo", context.cwd))?;
        let ident = if args.has("new-thread") {
            None
        } else {
            thread::current(&repo)
        }
        .unwrap_or(crate::id("th-")?);
        resolved.set_value("thread", ident);
    }
    let args = &resolved;
    let synthesis_json = args.has("synthesis-json");
    if synthesis_json && dry(args, tool) {
        return fail("--synthesis-json requires completed calls, not dry-run artifacts");
    }
    if args.has("output-json") && dry(args, tool) {
        return fail("--output-json requires completed output, not a dry-run artifact");
    }
    if args.has("interactive") {
        return fail("--interactive belongs to peer-delegate");
    }
    if args.has("allow-sensitive") && !args.has("session") && !args.has("session-id") {
        return fail("--allow-sensitive requires --session or --session-id");
    }
    let question = question(args, context)?;
    let repo = storage::repository(context, &args.path("repo", context.cwd))?;
    let kind = match tool {
        "agent-call" => "call",
        "peer-ask" => "ask",
        "peer-review" => "review",
        other => other,
    };
    let dir = directory(args, &repo, kind)?;
    let single = matches!(tool, "agent-call" | "advise" | "consult");
    let caller = detect_caller()?.unwrap_or_default();
    let default = if tool == "advise" {
        std::env::var("OMS_ADVISOR_PROVIDER")
            .ok()
            .filter(|s| !s.is_empty())
    } else if tool == "consult" {
        std::env::var("OMS_CONSULT_PROVIDER")
            .ok()
            .filter(|s| !s.is_empty())
    } else {
        None
    };
    let mut warnings = Vec::new();
    let mut targets = if single {
        let explicit = args.all("to");
        if args.has("all") && !explicit.is_empty() {
            return fail("--all and --to are mutually exclusive");
        }
        if !explicit.is_empty() {
            explicit
                .into_iter()
                .map(|s| Target::parse(&s))
                .collect::<Result<Vec<_>>>()?
        } else if let Some(default) = default {
            vec![Target::parse(&default)?]
        } else if tool == "agent-call" {
            return fail("--to is required");
        } else {
            let peers = ["codex", "claude", "antigravity"]
                .iter()
                .filter(|p| **p != caller)
                .filter(|p| providers::discovered(p))
                .take(if args.has("all") { 3 } else { 1 })
                .map(|p| Target::parse(p))
                .collect::<Result<Vec<_>>>()?;
            if peers.is_empty() && !caller.is_empty() && providers::discovered(&caller) {
                warnings.extend_from_slice(
                    b"note: no independent provider available; answering from the caller's own family (self-advice)\n",
                );
                vec![Target::parse(&caller)?]
            } else {
                peers
            }
        }
    } else {
        args.value("providers", "codex,claude,antigravity")
            .split(',')
            .map(str::trim)
            .map(Target::parse)
            .collect::<Result<Vec<_>>>()?
    };
    if tool == "peer-review" && args.has("writer") && !args.has("providers") {
        let writer = providers::normalize(args.get("writer"))?;
        targets.retain(|s| s.provider != writer);
    }
    if tool == "peer-review" && args.has("writer") && args.has("providers") {
        let writer = providers::normalize(args.required("writer")?)?;
        let writer_family = providers::family(&writer, "");
        let mut correlated = false;
        for target in &targets {
            let route = providers::route(
                context,
                target,
                args.get("model"),
                args.value("reasoning-effort", "auto"),
                "reviewer",
            )?;
            correlated |= providers::family(&route.provider, &route.model) == writer_family;
        }
        if correlated {
            warnings.extend_from_slice(b"warning: explicit reviewer council includes the writer's model family; correlated judgment is not independent\n");
        }
    }
    if args.has("team-requests")
        && (targets.len() != 1
            || !args.has("providers")
            || args.has("debate")
            || args.has("until-agreement")
            || args.has("synthesize")
            || args.has("deliberation")
            || args.has("max-rounds")
            || args.has("all"))
    {
        return fail(
            "Team request channel requires exactly one explicit --providers target and one round",
        );
    }
    apply_account(args, &mut targets)?;
    if targets.is_empty() {
        return fail("no available peer target");
    }
    if targets.iter().all(|t| t.optional) {
        return fail("at least one seat must be required");
    }
    if args.has("output-json") && (targets.len() != 1 || targets[0].optional) {
        return fail("--output-json requires exactly one required provider");
    }
    if synthesis_json && targets.iter().any(|t| t.optional) {
        return fail("--synthesis-json requires every declared council seat");
    }
    if synthesis_json
        && targets
            .iter()
            .map(|target| &target.provider)
            .collect::<BTreeSet<_>>()
            .len()
            != targets.len()
    {
        return fail("--synthesis-json requires one seat per provider");
    }
    let mut seen = BTreeSet::new();
    if targets
        .iter()
        .any(|t| !seen.insert(format!("{}:{}:{}", t.provider, t.model, t.account)))
    {
        return fail("duplicate council seat");
    }
    if (args.has("model") || args.has("fallback-model")) && targets.len() != 1 {
        return fail("model overrides require exactly one provider");
    }
    if matches!(tool, "consult" | "advise")
        && (args.has("model") || args.has("fallback-model"))
        && (!args.has("to") || !targets[0].model.is_empty())
    {
        return fail("exact models require one plain explicit --to provider");
    }
    if args.has("debate") && args.has("until-agreement") {
        return fail("--debate and --until-agreement are mutually exclusive");
    }
    let rounds = if args.has("until-agreement") {
        args.limit("max-rounds", 4, 1, 6)?.saturating_sub(1)
    } else if args.has("debate") {
        args.limit("debate", 0, 1, 3)?
    } else {
        0
    };
    if args.has("max-rounds") && !args.has("until-agreement") {
        return fail("--max-rounds requires --until-agreement");
    }
    if args.has("deliberation") && rounds == 0 {
        return fail("--deliberation requires --debate");
    }
    let mut synthesis_route = None;
    let mut synthesis_options = args.clone();
    synthesis_options.remove("model");
    synthesis_options.remove("fallback-model");
    if synthesis_json {
        let target = Target::parse(args.required("synthesize")?)?;
        if target.optional || target.model.is_empty() || target.model == "provider-default" {
            return fail("--synthesis-json requires an exact synthesis target model");
        }
        let mut route = call_route("_synthesis", &synthesis_options, &repo, &target, context)?;
        // The account selected during preflight must serve the same exact route
        // when synthesis starts after the rounds.
        route.account_pinned |= !route.account.is_empty();
        synthesis_route = Some((target, route));
    }
    let mut routes = Vec::with_capacity(targets.len());
    if !dry(args, tool) && !args.has("export-only") {
        let mut valid = Vec::new();
        for target in targets {
            let checked = call_route(tool, args, &repo, &target, context);
            match checked {
                Ok(route) => {
                    valid.push(target);
                    routes.push(route);
                }
                Err(error) if target.optional => warnings.extend_from_slice(
                    format!(
                        "warning: optional {} seat unavailable: {}\n",
                        target.provider, error.message
                    )
                    .as_bytes(),
                ),
                Err(error) => return Err(error),
            }
        }
        targets = valid;
    } else {
        routes = targets
            .iter()
            .map(|target| call_route(tool, args, &repo, target, context))
            .collect::<Result<Vec<_>>>()?;
    }
    if args.has("thread") && !dry(args, tool) && !args.has("export-only") {
        safety::outbound_prompt(args.get("topic").as_bytes())?;
        safety::outbound_prompt(question.as_bytes())?;
        // Background callers already seeded their own explicit live thread.
        // append requires that exact log to exist and checks closure under its lock.
        if !args.has("no-current") && thread::current(&repo).as_deref() != Some(args.get("thread"))
        {
            thread::create(&repo, args.get("thread"), args.get("topic"), context)?;
        }
        thread::append(
            &repo,
            args.get("thread"),
            "question",
            &question,
            &[],
            context,
        )?;
    }
    let run = run_id()?;
    let captured = if tool == "peer-review" {
        crate::review::pin_base(&mut resolved, &repo, context)?;
        let scoped = crate::review::scope(&resolved, &repo, context)?;
        if resolved.has("_review-policy-diff")
            && resolved.get("_review-policy-diff") != crate::text(&scoped.0, "diff_sha256")
        {
            return fail("review source changed after adaptive selection; no reviewer started");
        }
        let diff_bytes = if resolved.has("no-diff") {
            0
        } else {
            scoped.1.len().min(diff_budget(resolved.has("gate")))
        };
        resolved.set_value("_review-diff-bytes", diff_bytes.to_string());
        Some(scoped)
    } else {
        None
    };
    if tool == "peer-ask"
        && resolved.has("no-current")
        && !resolved.has("debate")
        && let [target] = targets.as_slice()
    {
        if crate::lead_observation::resumed(
            &repo,
            &dir,
            resolved.get("thread"),
            &target.provider,
            context,
        ) {
            resolved.set_flag("_lead-resumed");
        }
        if crate::lead_observation::write_authorized(
            &repo,
            &dir,
            resolved.get("thread"),
            &target.provider,
            context,
        ) {
            resolved.set_flag("_lead-write");
        }
    }
    let args = &resolved;
    let body = prompt(
        tool,
        args,
        &repo,
        &question,
        captured.as_ref().map(|(_, patch)| patch.as_slice()),
        context,
    )?;
    let mut output = args.get("_review-incremental-note").to_owned();
    output.push_str(args.get("_review-policy-note"));
    if tool == "consult" && args.has("thread") {
        output.push_str(&format!("{}\n", args.get("thread")));
    }
    if tool == "peer-review" && !dry(args, tool) && !args.has("export-only") {
        let expected = &captured.as_ref().unwrap().0;
        let actual = crate::review::scope(args, &repo, context)?.0;
        if expected.get("diff_sha256") != actual.get("diff_sha256")
            || expected.get("head") != actual.get("head")
        {
            return fail("review source changed while composing prompts; no reviewer started");
        }
        crate::review::prepare(expected, &repo, &dir, &run, context)?;
    }
    let mut seats = call_round(
        tool,
        args,
        &repo,
        &dir,
        &run,
        &targets,
        &routes,
        &body,
        0,
        &mut warnings,
        context,
    )?;
    if args.has("output-json") {
        let result = &seats[0];
        if result.code == 130 {
            return Err(Error::new(130, "native output interrupted"));
        }
        if !result.complete || result.code != 0 || result.quality != "ok" {
            return fail("native call did not complete with usable output");
        }
        let raw = oms_command_plan::discussion::encode_agent_output(
            &question,
            &run,
            &result.council_output()?,
        )
        .map_err(|e| Error::new(e.code, e.message))?;
        return Ok((0, raw, warnings));
    }
    let mut council_history = if synthesis_json {
        validate_council_round(&seats)?;
        seats.clone()
    } else {
        Vec::new()
    };
    if !dry(args, tool) && !args.has("export-only") {
        for round in 1..=rounds {
            if seats
                .iter()
                .any(|s| !s.complete || s.code != 0 || s.quality != "ok")
            {
                break;
            }
            if args.has("until-agreement") && agree(&seats) {
                break;
            }
            let budget = if synthesis_json {
                discussion::COUNCIL_ROUND_BYTES
            } else {
                std::env::var("OMS_DEBATE_ROUND_BYTES")
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(65536)
                    .clamp(1024, 1024 * 1024)
            } / seats.len();
            let mut debate = format!("Question:\n{question}{}", discussion::COUNCIL_REBUTTAL_TASK);
            for seat in &seats {
                if synthesis_json {
                    debate.push_str(&discussion::council_peer_answer(
                        &seat.target.provider,
                        &seat.shown_answer,
                        budget,
                        &crate::id("")?,
                    ));
                } else {
                    debate.push_str(&safety::untrusted(
                        &seat.target.provider,
                        "peer answer",
                        safety::truncate(&seat.shown_answer, budget).as_bytes(),
                    )?);
                }
            }
            if synthesis_json {
                debate.push_str(discussion::COUNCIL_REBUTTAL_SECTIONS);
                safety::outbound_prompt(debate.as_bytes())?;
            } else {
                debate.push_str("\nAnswer:\nEvidence:\nRisks:\nRecommendation:\nVerification:\nChanged from previous round:\nRemaining disagreements:\n");
            }
            if args.has("gate") {
                debate.push_str(crate::review::GATE_INSTRUCTION);
            }
            let debate = crate::request_context::Prompt::unknown(debate);
            let next = call_round(
                tool,
                args,
                &repo,
                &dir,
                &run,
                &targets,
                &routes,
                &debate,
                round,
                &mut warnings,
                context,
            )?;
            let stable = next.iter().all(|s| {
                s.answer
                    .to_lowercase()
                    .contains("changed from previous round:\nnone")
            });
            seats = next;
            if synthesis_json {
                validate_council_round(&seats)?;
                council_history.extend(seats.iter().cloned());
            }
            if stable && !synthesis_json {
                break;
            }
        }
    }
    if dry(args, tool) || args.has("export-only") {
        for seat in &seats {
            output.push_str(&format!(
                "dry-run: {} -> {}\n",
                seat.target.provider,
                repo.join(&seat.artifact).display()
            ));
        }
        return Ok((0, output.into_bytes(), warnings));
    }
    for seat in &seats {
        let artifact_path = repo.join(&seat.artifact);
        output.push_str(&format!("{}\n", artifact_path.display()));
        if !args.has("quiet") && (!seat.shown_answer.is_empty() || seat.answer_withheld) {
            if seat.answer_withheld {
                output.push_str(&format!(
                    "\n{}:\n[oms-redacted:withheld] answer withheld by the shared content scan; recorded artifact: {}\n",
                    seat.target.provider,
                    artifact_path.display()
                ));
            } else if seat.redacted_lines > 0 {
                output.push_str(&format!(
                    "\n{}:\n{}\nnote: {} line(s) redacted by the shared content scan; recorded artifact: {}\n",
                    seat.target.provider,
                    seat.shown_answer.trim_end_matches('\n'),
                    seat.redacted_lines,
                    artifact_path.display()
                ));
            } else {
                output.push_str(&format!(
                    "\n{}:\n{}\n",
                    seat.target.provider, seat.shown_answer
                ));
            }
        }
    }
    if args.has("synthesize") {
        if synthesis_json && council_history.len() != targets.len() * (rounds + 1) {
            return fail("council rounds are incomplete; synthesis was not started");
        }
        let mut synthesis = format!("{}{question}\n", discussion::COUNCIL_SYNTHESIS_PREFIX);
        for seat in &seats {
            if synthesis_json {
                synthesis.push_str(&discussion::council_peer_answer(
                    &seat.target.provider,
                    &seat.shown_answer,
                    discussion::COUNCIL_SYNTHESIS_BYTES,
                    &crate::id("")?,
                ));
            } else {
                synthesis.push_str(&safety::untrusted(
                    &seat.target.provider,
                    "peer answer",
                    safety::truncate(&seat.shown_answer, 16384).as_bytes(),
                )?);
            }
        }
        if synthesis_json {
            synthesis.push_str(discussion::COUNCIL_SYNTHESIS_SECTIONS);
            safety::outbound_prompt(synthesis.as_bytes())?;
        }
        let synthesis = crate::request_context::Prompt::unknown(synthesis);
        let result = if let Some((target, route)) = synthesis_route {
            call_routed(
                "_synthesis",
                &synthesis_options,
                &repo,
                &dir,
                &run,
                &target,
                &synthesis,
                0,
                &mut warnings,
                context,
                route,
                None,
            )?
        } else {
            let target = Target::parse(args.get("synthesize"))?;
            call(
                "_synthesis",
                &synthesis_options,
                &repo,
                &dir,
                &run,
                &target,
                &synthesis,
                0,
                &mut warnings,
                context,
            )?
        };
        if synthesis_json {
            if result.code == 130 {
                return Err(Error::new(130, "council synthesis interrupted"));
            }
            if !result.complete || result.code != 0 || result.quality != "ok" {
                return fail("council synthesis did not complete with usable output");
            }
            oms_command_plan::discussion::lint_council_response(&result.answer, 0, true)
                .map_err(|e| Error::new(e.code, e.message))?;
            let participants = council_history
                .iter()
                .map(Seat::council_output)
                .collect::<Result<Vec<_>>>()?;
            let raw = oms_command_plan::discussion::encode_council_synthesis(
                &question,
                &run,
                rounds as u64,
                &participants,
                &result.council_output()?,
            )
            .map_err(|e| Error::new(e.code, e.message))?;
            return Ok((0, raw, warnings));
        }
        if result.answer_withheld {
            output.push_str(&format!(
                "synthesis: {}\n[oms-redacted:withheld] answer withheld by the shared content scan; recorded artifact: {}\n",
                result.artifact.display(),
                repo.join(&result.artifact).display()
            ));
        } else if result.redacted_lines > 0 {
            output.push_str(&format!(
                "synthesis: {}\n{}\nnote: {} line(s) redacted by the shared content scan; recorded artifact: {}\n",
                result.artifact.display(),
                result.shown_answer.trim_end_matches('\n'),
                result.redacted_lines,
                repo.join(&result.artifact).display()
            ));
        } else {
            output.push_str(&format!(
                "synthesis: {}\n{}\n",
                result.artifact.display(),
                result.shown_answer
            ));
        }
    }
    if tool == "peer-review" {
        let mut result = crate::review::finish(args, &repo, &dir, &run, &seats, output, context)?;
        result.2.extend_from_slice(&warnings);
        return Ok(result);
    }
    let mut usable = 0;
    let mut families = BTreeSet::new();
    let mut unknown = 0;
    for seat in seats
        .iter()
        .filter(|s| s.complete && s.code == 0 && s.quality == "ok")
    {
        usable += 1;
        if let Some(family) = model_family(&seat.route.provider, &seat.route.model) {
            families.insert(family);
        } else {
            unknown += 1;
        }
    }
    output.push_str(&format!(
        "{tool}: {usable}/{} target(s) answered, {} distinct requested model family(ies), {unknown} unknown\n",
        seats.len(), families.len()
    ));
    if tool == "agent-call" {
        // Native references follow all untrusted prose. Existing autonomy
        // consumers select the last artifact line, never a provider's claim.
        for seat in &seats {
            output.push_str(&format!(
                "artifact: {}\n",
                repo.join(&seat.artifact).display()
            ));
        }
    }
    let complete = seats
        .iter()
        .all(|s| s.target.optional || s.complete && s.code == 0 && s.quality == "ok");
    let failed =
        usable == 0 || (args.has("require-complete") || args.has("deliberation")) && !complete;
    let deadline_stop = failed
        && seats
            .iter()
            .filter(|s| !s.target.optional && !(s.complete && s.code == 0 && s.quality == "ok"))
            .all(|s| !s.complete && s.code == 124)
        && seats
            .iter()
            .any(|s| !s.target.optional && !s.complete && s.code == 124);
    Ok((
        if deadline_stop {
            124
        } else {
            i32::from(failed)
        },
        output.into_bytes(),
        warnings,
    ))
}
fn agree(seats: &[Seat]) -> bool {
    if seats.len() < 2 {
        return false;
    }
    let keys = seats
        .iter()
        .map(|s| {
            s.answer
                .lines()
                .find(|l| {
                    ["Verdict:", "Recommendation:", "Answer:"]
                        .iter()
                        .any(|p| l.starts_with(p))
                        && l.split_once(':').is_some_and(|(_, v)| !v.trim().is_empty())
                })
                .map(|s| s.to_lowercase())
        })
        .collect::<Vec<_>>();
    keys.first().is_some_and(Option::is_some) && keys.windows(2).all(|p| p[0] == p[1])
}

#[cfg(test)]
mod tests {
    #[test]
    fn managed_exit_requires_complete_supervision_of_the_bound_attempt() {
        use super::{ConsultExecution, ConsultLaunch};
        use crate::process::{self, Executor};
        use std::sync::atomic::AtomicBool;
        let stop = AtomicBool::new(false);
        let identity = oms_command_telemetry::store::usage::Identity {
            provider: "claude".into(),
            task_id: Some("task".into()),
            operation_id: "op_this".into(),
            attempt_id: Some("att_this".into()),
            ..Default::default()
        };
        let execute = |script: &str, timeout, attempt, target: &str| {
            let target = super::Target::parse(target).unwrap();
            let observation = ConsultExecution {
                executor: &process::Native,
                operation: &identity.operation_id,
                attempt: Some(attempt),
                target: &target,
                task: "task",
                admitted: AtomicBool::new(false),
                observed: Default::default(),
            };
            let request = process::Invocation {
                argv: ["/bin/sh", "-c", script].map(OsString::from).into(),
                cwd: std::env::temp_dir(),
                input: None,
                environment: Vec::new(),
                remove_environment: Vec::new(),
                timeout,
                stall: None,
                max_bytes: 1024,
                merge: false,
                physical_call: None,
                launch_fence: None,
                heartbeat: None,
                stream: None,
            };
            let done = observation
                .execute_provider(request.clone(), &identity, true, &stop)
                .unwrap();
            assert_eq!(done.code, 124);
            let launch = observation.observed.lock().unwrap().unwrap();
            if matches!(launch, ConsultLaunch::Unknown) {
                let mut retry = request;
                retry.argv = ["/bin/sh", "-c", "exit 0"].map(OsString::from).into();
                assert_eq!(
                    observation
                        .execute_provider(retry, &identity, true, &stop)
                        .unwrap()
                        .code,
                    0
                );
                assert!(matches!(
                    *observation.observed.lock().unwrap(),
                    Some(ConsultLaunch::Unknown)
                ));
            }
            launch
        };
        use std::time::Duration;
        assert!(matches!(
            execute(
                "exit 124",
                Duration::from_secs(5),
                "att_this",
                "claude:account=other"
            ),
            ConsultLaunch::Unknown
        ));
        assert!(matches!(
            execute("exit 124", Duration::from_secs(5), "att_this", "claude"),
            ConsultLaunch::Exited(124)
        ));
        assert!(matches!(
            execute(
                "exec sleep 10",
                Duration::from_millis(100),
                "att_this",
                "claude"
            ),
            ConsultLaunch::Unknown
        ));
        assert!(matches!(
            execute("exit 124", Duration::from_secs(5), "att_other", "claude"),
            ConsultLaunch::Unknown
        ));
    }

    /// Abbreviated blob ids lengthen as the object store grows, so a patch
    /// captured now and recomputed later must both carry full ids.
    #[test]
    fn binary_diffs_carry_full_object_ids() {
        // Every workspace crate's sources: a diff that is compared or replayed
        // must not change shape when git lengthens abbreviated object ids.
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut missing = Vec::new();
        let mut sources = Vec::new();
        let mut dirs: Vec<_> = std::fs::read_dir(&crates)
            .unwrap()
            .map(|entry| entry.unwrap().path().join("src"))
            .filter(|src| src.is_dir())
            .collect();
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    sources.push(path);
                }
            }
        }
        for path in sources {
            let text = std::fs::read_to_string(&path).unwrap();
            let lines: Vec<_> = text.lines().collect();
            for (index, line) in lines.iter().enumerate() {
                if !line.contains("\"--binary\"") || line.contains("\"apply\"") {
                    continue;
                }
                let near = &lines[index.saturating_sub(3)..(index + 4).min(lines.len())];
                if near.iter().any(|l| l.contains("\"apply\"")) {
                    continue;
                }
                if !near.iter().any(|l| l.contains("\"--full-index\"")) {
                    missing.push(format!("{}:{}", path.display(), index + 1));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "binary diff without --full-index: {missing:?}"
        );
    }

    #[test]
    fn gate_diff_budget_defaults_to_192_kib_and_the_override_wins() {
        assert_eq!(super::budget_from(None, true), 196608);
        assert_eq!(super::budget_from(None, false), 65536);
        assert_eq!(super::budget_from(Some("4096"), true), 4096);
        assert_eq!(super::budget_from(Some("300000"), false), 300000);
        for bad in ["0", "", "x"] {
            assert_eq!(super::budget_from(Some(bad), true), 196608);
        }
    }
    use super::{
        DEFAULT_ASK_WALL_SECS, DEFAULT_STALL_SECS, DEFAULT_WALL_SECS, MAX_WALL_SECS, Timeouts,
        mcp_operation_id, parse, route_timeouts_with,
    };
    use std::ffi::OsString;
    use std::path::Path;

    #[test]
    fn peer_prompts_keep_access_limits_and_only_requested_output_contracts() {
        use super::discussion;
        let repo = Path::new(".");
        let ctx = crate::Context {
            cwd: repo,
            source: repo,
            interrupted: &std::sync::atomic::AtomicBool::new(false),
            executor: &crate::process::Native,
            heartbeat: None,
        };
        let make = |tool: &str, args: &super::Args| {
            super::prompt(tool, args, repo, "Inspect parser", None, &ctx)
                .unwrap()
                .to_string()
        };
        let mut args = super::Args::default();
        for tool in ["peer-ask", "agent-call", "consult"] {
            let ordinary = make(tool, &args);
            assert!(ordinary.contains("Read-only") && ordinary.contains("Do not modify files"));
            assert!(ordinary.contains("Inspect parser"));
            assert!(!ordinary.contains("advisor") && !ordinary.contains("Tradeoffs:"));
        }
        args.set_flag("synthesis-json");
        let council = make("peer-ask", &args);
        assert!(council.starts_with(discussion::COUNCIL_INITIAL_ROLE));
        assert!(council.ends_with(discussion::COUNCIL_INITIAL_SECTIONS));
        args.remove("synthesis-json");
        args.set_flag("_lead-write");
        let workspace = make("peer-ask", &args);
        assert!(workspace.contains("workspace") && !workspace.contains("OMS Lead"));
        assert!(!workspace.contains("Read-only") && !workspace.contains("Tradeoffs:"));
        args.set_flag("_lead-resumed");
        assert_eq!(make("peer-ask", &args), "Inspect parser");
    }

    #[test]
    fn route_timeouts_distinguish_streaming_and_non_streaming_providers() {
        let empty = parse(&[]).unwrap();
        for streaming in ["codex", "claude", "pi"] {
            assert_eq!(
                route_timeouts_with(&empty, "peer-ask", streaming, None, None).unwrap(),
                Timeouts {
                    wall: MAX_WALL_SECS,
                    stall: Some(DEFAULT_STALL_SECS),
                }
            );
            assert_eq!(
                route_timeouts_with(&empty, "peer-review", streaming, None, Some("45s")).unwrap(),
                Timeouts {
                    wall: MAX_WALL_SECS,
                    stall: Some(45),
                }
            );
            assert_eq!(
                route_timeouts_with(&empty, "peer-delegate", streaming, None, Some("0")).unwrap(),
                Timeouts {
                    wall: MAX_WALL_SECS,
                    stall: None,
                }
            );
        }
        for non_streaming in ["antigravity", "aider", "cursor", "fixture"] {
            assert_eq!(
                route_timeouts_with(&empty, "peer-ask", non_streaming, None, Some("30s")).unwrap(),
                Timeouts {
                    wall: DEFAULT_ASK_WALL_SECS,
                    stall: None,
                }
            );
            for tool in [
                "peer-review",
                "peer-delegate",
                "agent-call",
                "advise",
                "consult",
            ] {
                assert_eq!(
                    route_timeouts_with(&empty, tool, non_streaming, None, Some("30s")).unwrap(),
                    Timeouts {
                        wall: DEFAULT_WALL_SECS,
                        stall: None,
                    }
                );
            }
            assert!(
                route_timeouts_with(&empty, "peer-ask", non_streaming, None, Some("bad")).is_err()
            );
        }
        let with_flag = parse(&[OsString::from("--print-timeout"), OsString::from("5m")]).unwrap();
        for provider in ["codex", "antigravity"] {
            assert_eq!(
                route_timeouts_with(&empty, "peer-ask", provider, Some("10m"), Some("30s"))
                    .unwrap(),
                Timeouts {
                    wall: 600,
                    stall: None,
                }
            );
            assert_eq!(
                route_timeouts_with(&with_flag, "peer-ask", provider, Some("10m"), Some("30s"))
                    .unwrap(),
                Timeouts {
                    wall: 300,
                    stall: None,
                }
            );
        }
    }

    #[test]
    fn mcp_operation_id_links_downstream_consultation_artifact_dirs() {
        let repo = Path::new("/tmp/oms-mcp-op-repo");
        assert_eq!(
            mcp_operation_id(
                repo,
                Path::new(".oms/artifacts/mcp/consult-20261125T120000Z-aabbccdd/answers")
            ),
            Some("consult-20261125T120000Z-aabbccdd".to_owned())
        );
        assert_eq!(
            mcp_operation_id(
                repo,
                Path::new(".oms/artifacts/mcp/ask-20261125T120000Z-11223344/answers")
            ),
            Some("ask-20261125T120000Z-11223344".to_owned())
        );
        assert_eq!(
            mcp_operation_id(repo, Path::new(".oms/artifacts/consult")),
            None
        );
        assert_eq!(
            mcp_operation_id(repo, Path::new(".oms/artifacts/mcp/not_an_mcp_id/answers")),
            None
        );
    }
}
