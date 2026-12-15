//! Native provider hook adapters. Arguments exclude the command name; source
//! is the trusted installation root, never a path recovered from hook input.
#![forbid(unsafe_code)]

// Each literal call site owns one compiled expression for the process lifetime.
macro_rules! cached_regex {
    ($pattern:expr $(,)?) => {{
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| regex::Regex::new($pattern).expect("static regex"))
    }};
}

mod bridge;
pub use bridge::refresh_codex_hooks;
mod common;
mod config;
mod guards;
mod handoff;
mod lifecycle;
pub mod notify;
mod observer;
mod push;
mod routing;
mod shell;
mod statusline;
mod syntax;
mod trace;

use std::{ffi::OsString, io::Read, path::Path, sync::atomic::AtomicBool};
pub type Output = (i32, Vec<u8>, Vec<u8>);
pub use oms_command_telemetry::run as telemetry_report;
pub use statusline::oms_live_strip;
pub const HOOKS: &[&str] = &[
    "command-guard-hook",
    "syntax-guard-hook",
    "git-move-guard-hook",
    "fail-ledger-hook",
    "resume-hook",
    "telemetry-hook",
    "precompact-handoff",
    "turn-guard",
    "skill-router",
    "pre-push-check",
    "harness-hook",
    "claude-statusline",
    "claude-subagent-statusline",
    "agy-statusline",
    "oms-hud",
    "codex-hook-bridge",
    "codex-hud-config",
    "codex-usage-config",
    "claude-app-notify",
    "codex-app-notify",
    "codex-turn-notify",
];

/// Host adapters for detached background commands and hook failure recording.
pub trait HostServices: Send + Sync {
    fn supports_detach(&self) -> bool {
        false
    }

    fn detach_command(&self, tool: &str, _args: &[OsString], _cwd: &Path) -> Result<(), String> {
        Err(format!("detached launch for '{tool}' is unavailable"))
    }

    fn record_hook_failure(
        &self,
        _repo: &Path,
        _cmd: &str,
        _exit: i32,
        _summary: &str,
        _next: &str,
    ) {
    }

    fn check_python_syntax(&self, _path: &Path, _source: &[u8]) -> Result<Option<bool>, String> {
        Ok(None)
    }

    /// Plan store services carrying the host's group-ownership proofs; the default fails
    /// closed on group-writable plan state, as `oms state` does without them.
    fn plan_services(&self) -> &(dyn oms_command_plan::Services + Sync) {
        &oms_command_plan::UnavailableServices
    }
}

/// Fail-closed default host adapter when no packaged host supplies `HostServices`.
pub struct NoHostServices;

impl HostServices for NoHostServices {}

/// Pure classification, including invalid arguments to a recognized command.
pub fn owns_hook(name: &str, _: &[OsString]) -> bool {
    HOOKS.contains(&name)
}

/// Read bounded provider input once. No process-global cwd, environment or
/// signal state is changed. Hook failures follow the original event contract;
/// maintenance/configuration commands retain their explicit error exits.
pub fn run_with_source(
    name: &str,
    args: &[OsString],
    cwd: &Path,
    source: &Path,
    interrupted: &AtomicBool,
) -> Output {
    run_with_source_and_services(name, args, cwd, source, interrupted, &NoHostServices)
}

/// Read bounded provider input once using explicit host adapters.
pub fn run_with_source_and_services(
    name: &str,
    args: &[OsString],
    cwd: &Path,
    source: &Path,
    interrupted: &AtomicBool,
    host: &dyn HostServices,
) -> Output {
    let input = if [
        "codex-hud-config",
        "codex-usage-config",
        "codex-app-notify",
        "claude-app-notify",
        "codex-turn-notify",
        "oms-hud",
    ]
    .contains(&name)
        || name == "codex-hook-bridge" && args.first().is_some_and(|a| a == "--refresh-loaded")
        || name == "command-guard-hook" && args.first().is_some_and(|a| a == "--audit")
        || name == "pre-push-check" && args.first().is_some_and(|a| a == "--pre-merge")
    {
        HookInput::Bytes(&[])
    } else {
        HookInput::Stdin
    };
    run_input(name, args, input, cwd, source, interrupted, host)
}

/// Execute from supplied bytes, with no implicit stdin read. Unknown names
/// return 75 so an embedding dispatcher can select another command family.
pub fn run_hook(
    name: &str,
    args: &[OsString],
    stdin: &[u8],
    cwd: &Path,
    source: &Path,
    interrupted: &AtomicBool,
) -> Output {
    run_with_services(name, args, stdin, cwd, source, interrupted, &NoHostServices)
}

/// Execute from supplied bytes using explicit host adapters.
pub fn run_with_services(
    name: &str,
    args: &[OsString],
    stdin: &[u8],
    cwd: &Path,
    source: &Path,
    interrupted: &AtomicBool,
    host: &dyn HostServices,
) -> Output {
    run_input(
        name,
        args,
        HookInput::Bytes(stdin),
        cwd,
        source,
        interrupted,
        host,
    )
}

/// Record that the native adapter could not construct its host services.
/// The caller retains its original exit and output.
pub fn trace_runtime_unavailable(name: &str, args: &[OsString], cwd: &Path) {
    if let Some(trace) = trace::Trace::receive(name, args, cwd) {
        trace.rejected(trace::Rejection::RuntimeUnavailable);
    }
}

enum HookInput<'a> {
    Stdin,
    Bytes(&'a [u8]),
}

fn run_input(
    name: &str,
    args: &[OsString],
    input: HookInput<'_>,
    cwd: &Path,
    source: &Path,
    interrupted: &AtomicBool,
    host: &dyn HostServices,
) -> Output {
    if !owns_hook(name, args) {
        return (75, vec![], vec![]);
    }
    let trace = trace::Trace::receive(name, args, cwd);
    let mut bytes = Vec::new();
    let stdin = match input {
        HookInput::Stdin => {
            if std::io::stdin()
                .lock()
                .take((common::INPUT_MAX + 1) as u64)
                .read_to_end(&mut bytes)
                .is_err()
            {
                return reject_input(name, trace, trace::Rejection::Unreadable);
            }
            &bytes
        }
        HookInput::Bytes(stdin) => stdin,
    };
    if stdin.len() > common::INPUT_MAX {
        return reject_input(name, trace, trace::Rejection::Oversize);
    }
    let snapshot = common::Snapshot::default();
    let ctx = common::Context {
        snapshot: &snapshot,
        cwd,
        source,
        interrupted,
        provider: None,
        host,
    };
    dispatch(name, args, stdin, &ctx, trace)
}

fn reject_input(name: &str, trace: Option<trace::Trace>, reason: trace::Rejection) -> Output {
    if let Some(trace) = trace {
        trace.rejected(reason);
    }
    common::input_error(name)
}

/// Pi tool events can refresh presence and record evidence. Only a prompt
/// reads room mail. A natural inference boundary can carry a peer notice.
fn pi_hook(tool: &str, stdin: &[u8], ctx: &common::Context<'_>) -> Output {
    let Some(v) = common::document(stdin) else {
        return common::empty();
    };
    let panel = common::panel();
    if tool == "panel-hook"
        && !panel
        && (common::child()
            || common::env("OMS_AGENT") != "pi"
            || !common::env("OMS_PANEL_MAIN_ATTEMPT").is_empty()
            || common::session(&v).is_empty()
            || common::env("OMS_SESSION_ID") != common::session(&v))
    {
        return common::empty();
    }
    let Some(repo) = common::repo(&v, ctx) else {
        return common::empty();
    };
    let ctx = &common::Context {
        cwd: ctx.cwd,
        source: ctx.source,
        interrupted: ctx.interrupted,
        provider: Some("codex"),
        snapshot: ctx.snapshot,
        host: ctx.host,
    };
    let mut text = String::new();
    match tool {
        "panel-hook" => {
            let event = common::event(&v);
            lifecycle::activity(&v, &repo, ctx);
            if event == "PostToolUse" {
                observer::record(&v, &repo, ctx);
            } else if matches!(event, "PiContext" | "SessionStart") {
                text = observer::hint(&v, &repo, ctx);
            } else if panel && event == "UserPromptSubmit" {
                // A session-start callback cannot carry context itself. Preserve
                // a recovery path for hosts that skip the context callback.
                let resumed = common::load(&common::state_path(&repo, &v, ".resume"));
                let trigger = if resumed["schema"] == 1
                    && resumed["delivered"] != true
                    && matches!(common::text(&resumed, "source"), "compact" | "resume")
                {
                    serde_json::json!({"hook_event_name":"SessionStart","source":resumed["source"],"session_id":common::session(&v)})
                } else {
                    serde_json::Value::Null
                };
                for hint in [
                    observer::hint(if trigger.is_null() { &v } else { &trigger }, &repo, ctx),
                    routing::panel_hint(&v, &repo, ctx),
                    routing::collaboration(&v, &repo, ctx),
                ] {
                    if !hint.is_empty() {
                        text.push_str(&hint);
                        text.push('\n');
                    }
                }
            }
        }
        "relay" => {
            lifecycle::activity(&v, &repo, ctx);
            lifecycle::relay(&v, &repo, ctx);
        }
        _ if common::adopted(&repo) => {
            let hint = routing::relay_hint(&v, &repo, ctx);
            if !hint.is_empty() {
                text = format!("{hint}\n");
            }
            let source = common::text(&v, "source");
            if common::panel()
                && common::event(&v) == "SessionStart"
                && ["startup", "compact", "clear", "resume"].contains(&source)
            {
                // Restore session context once at the next prompt.
                let _ = common::write(
                    &common::state_path(&repo, &v, ".resume"),
                    &serde_json::json!({"schema":1,"updated_at":ctx.snapshot.now(),"source":source}),
                );
                let _ = std::fs::remove_file(common::state_path(&repo, &v, ".hint"));
            }
        }
        _ => {}
    }
    if text.is_empty() {
        common::empty()
    } else {
        if common::adopted(&repo) && tool != "relay" {
            let kind = if tool == "panel-hook" {
                "panel"
            } else {
                "session-start"
            };
            common::injection(ctx, &repo, &v, kind, text.as_bytes());
        }
        common::out(text)
    }
}
fn dispatch(
    name: &str,
    args: &[OsString],
    stdin: &[u8],
    ctx: &common::Context<'_>,
    mut trace: Option<trace::Trace>,
) -> Output {
    match name {
        "command-guard-hook" => guards::command(args, stdin, ctx),
        "git-move-guard-hook" => guards::git_move(stdin, ctx),
        "syntax-guard-hook" => syntax::run(stdin, ctx),
        "codex-hud-config" | "codex-usage-config" => config::run(name, args, ctx),
        "codex-hook-bridge" => bridge::run(args, stdin, ctx),
        "claude-statusline" | "claude-subagent-statusline" | "agy-statusline" => {
            statusline::run(name, stdin, ctx)
        }
        "oms-hud" => statusline::hud(args, ctx),
        "codex-app-notify" => notify::run(args, ctx),
        "claude-app-notify" => notify::claude(args, ctx),
        "codex-turn-notify" => notify::turn(args, ctx),
        "pre-push-check" => push::run(args, stdin, ctx),
        "harness-hook" => {
            let Some(tool) = args.first().and_then(|v| v.to_str()) else {
                return common::empty();
            };
            if ["panel-hook", "relay", "relay-hint"].contains(&tool) {
                return pi_hook(tool, stdin, ctx);
            }
            let Some(callback) = trace::callback(tool) else {
                return common::empty();
            };
            let selected = common::Context {
                cwd: ctx.cwd,
                source: ctx.source,
                interrupted: ctx.interrupted,
                provider: Some("codex"),
                snapshot: ctx.snapshot,
                host: ctx.host,
            };
            if let Some(trace) = trace.as_mut() {
                trace.enter(callback, &args[1..], stdin);
            }
            let failure = trace.as_ref().map(|_| {
                selected
                    .snapshot
                    .dispatch_failure
                    .get_or_init(|| AtomicBool::new(false))
            });
            let mut out = dispatch(callback.handler, &args[1..], stdin, &selected, None);
            if let Some(trace) = trace {
                trace.dispatched(
                    out.0,
                    failure.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed)),
                );
            }
            let hook_event = if out.1.is_empty() {
                None
            } else {
                match tool {
                    "resume-hook" => Some("SessionStart"),
                    "skill-router" => common::document(stdin)
                        .is_some_and(|v| common::event(&v) == "UserPromptSubmit")
                        .then_some("UserPromptSubmit"),
                    _ => None,
                }
            };
            if let Some(hook_event) = hook_event {
                out.1 = common::json_line(&serde_json::json!({"hookSpecificOutput": {
                    "hookEventName": hook_event, "additionalContext": String::from_utf8_lossy(&out.1)
                }}));
            }
            out.0 = 0;
            out
        }
        "skill-router" => routing::run(stdin, ctx),
        _ => lifecycle::run(name, args, stdin, ctx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::{fs, os::unix::fs::DirBuilderExt, path::PathBuf, process::Command};

    #[test]
    fn codex_prompt_router_wraps_only_nonempty_context_for_its_event() {
        const CHILD: &str = "OMS_HOOK_ROUTER_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            struct Scratch(PathBuf);
            impl Drop for Scratch {
                fn drop(&mut self) {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
            let dir =
                std::env::temp_dir().join(format!("oms-codex-prompt-hook-{}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            let scratch = Scratch(dir);
            let result = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::codex_prompt_router_wraps_only_nonempty_context_for_its_event",
                ])
                .current_dir(&scratch.0)
                .env_clear()
                .env(CHILD, "1")
                .env("HOME", &scratch.0)
                .env("TMPDIR", &scratch.0)
                .env("OMS_HOOK_AGENT", "codex")
                .env("OMS_PANEL_MAIN_ATTEMPT", "att-router-test")
                .env("OMS_PANEL_SESSION", "oms-router-test")
                .env("OMS_ROOM_ID", "room-test-r1")
                .env("OMS_STATE_HINTS", "0")
                .env("OMS_WORK_JOURNAL", "0")
                .env("OMS_CTX_CAPTURE", "0")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            return;
        }
        let dir = std::env::current_dir().unwrap();
        let repo = |label| {
            let repo = dir.join(label);
            fs::create_dir_all(repo.join(".git")).unwrap();
            fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
            fs::create_dir_all(repo.join(".oms/plan")).unwrap();
            fs::write(
                repo.join(".oms/plan/tasks.json"),
                br#"{"goal":"captured goal","tasks":{}}"#,
            )
            .unwrap();
            repo
        };
        let cancel = AtomicBool::new(false);
        let invoke = |name, tool: &[OsString], repo: &Path, payload: &[u8]| {
            let (code, stdout, stderr) =
                run_with_services(name, tool, payload, repo, &dir, &cancel, &NoHostServices);
            assert_eq!(code, 0, "{}", String::from_utf8_lossy(&stderr));
            assert!(stderr.is_empty());
            stdout
        };
        let payload = |key: &str| json!({key:"UserPromptSubmit","session_id":"router-test","prompt":"inspect src/lib.rs"});
        let direct = invoke(
            "skill-router",
            &[],
            &repo("direct"),
            payload("hook_event_name").to_string().as_bytes(),
        );
        let direct = String::from_utf8(direct).unwrap();
        assert!(direct.contains("captured goal"), "{direct}");
        assert!(!direct.contains("[oms intake]"), "{direct}");
        assert!(!direct.contains("inspect src/lib.rs"), "{direct}");
        let args = [OsString::from("skill-router")];
        for key in ["hook_event_name", "hookEventName"] {
            let stdout = invoke(
                "harness-hook",
                &args,
                &repo(key),
                payload(key).to_string().as_bytes(),
            );
            let document: Value = serde_json::from_slice(&stdout).unwrap_or_else(|err| {
                panic!(
                    "expected Codex hook JSON, got {} bytes: {err}",
                    stdout.len()
                );
            });
            assert_eq!(
                document,
                json!({"hookSpecificOutput": {
                    "hookEventName": "UserPromptSubmit", "additionalContext": direct
                }})
            );
        }
        let other = repo("other-event");
        let transcript = other.join("rollout.jsonl");
        fs::write(&transcript, br#"{"type":"token_count","info":{"last_token_usage":{"total_tokens":88000},"model_context_window":100000}}"#).unwrap();
        let different_event = json!({"hook_event_name":"PostToolUse","session_id":"other-event","transcript_path":transcript});
        let stdout = invoke(
            "harness-hook",
            &args,
            &other,
            different_event.to_string().as_bytes(),
        );
        assert!(stdout.starts_with(b"[oms] context low"));
        let mut silent = payload("hook_event_name");
        silent["prompt"] = json!("?");
        assert!(
            invoke(
                "harness-hook",
                &args,
                &repo("silent"),
                silent.to_string().as_bytes()
            )
            .is_empty()
        );
        assert!(invoke("harness-hook", &args, &dir, b"{").is_empty());
    }
}
