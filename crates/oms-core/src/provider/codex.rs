use super::*;
use crate::quota;

/// On by default, also without the user's config. The sandbox holds files and
/// commands only: through these a read-only worker could send mail as the user.
/// A codex that does not know one of them refuses to start, which is safe.
const CLOSED: &[&str] = &[
    "apps",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "hooks",
    "image_generation",
    "in_app_browser",
    "multi_agent",
    "plugins",
    "remote_plugin",
];

/// A user opening Codex under their terminal grant, not a delegated job.
/// Keep subscription auth, closed non-file features, and ignored user config/rules.
pub(crate) fn project_chat(job: &Job<'_>) -> Command {
    let mut args: Vec<OsString> = [
        "exec",
        "--json",
        "--skip-git-repo-check",
        "--ignore-user-config",
        "--ignore-rules",
        "--sandbox",
        "danger-full-access",
        "--model",
        &job.model.id,
        "-c",
        "approval_policy=\"never\"",
    ]
    .map(Into::into)
    .into();
    for feature in CLOSED {
        args.extend(["-c".into(), format!("features.{feature}=false").into()]);
    }
    if let Some(effort) = job.effort {
        args.extend([
            "-c".into(),
            format!("model_reasoning_effort=\"{effort}\"").into(),
        ]);
    }
    if let Some(session) = job.resume {
        args.extend(["--cd".into(), job.cwd.as_os_str().to_owned()]);
        args.extend(["resume", session].map(OsString::from));
    }
    args.push("-".into());
    Command {
        args,
        stdin: job.prompt.as_bytes().to_vec(),
        env: Vec::new(),
    }
}

pub fn command(job: &Job<'_>) -> Command {
    let mut args: Vec<OsString> = ["exec", "--json", "--skip-git-repo-check"]
        .map(Into::into)
        .into();
    // The user's config can name another model provider or extra MCP servers,
    // and exec rules can allow commands outside the sandbox.
    args.extend(["--ignore-user-config", "--ignore-rules"].map(OsString::from));
    let sandbox = match job.mode {
        Mode::ReadOnly => "read-only",
        Mode::Write => "workspace-write",
    };
    args.extend(["--sandbox", sandbox, "--model", &job.model.id].map(OsString::from));
    args.extend(["-c", "approval_policy=\"never\""].map(OsString::from));
    for feature in CLOSED {
        args.extend(["-c".into(), format!("features.{feature}=false").into()]);
    }
    if let Some(effort) = job.effort {
        args.extend([
            "-c".into(),
            format!("model_reasoning_effort=\"{effort}\"").into(),
        ]);
    }
    if let Some(session) = job.resume {
        // Its commands start where the session was before, unless it is told.
        args.extend(["--cd".into(), job.cwd.as_os_str().to_owned()]);
        args.extend(["resume", session].map(OsString::from));
    }
    args.push("-".into());
    Command {
        args,
        stdin: job.prompt.as_bytes().to_vec(),
        env: Vec::new(),
    }
}

pub fn events(row: &Value) -> Vec<Event> {
    match text(row, "type") {
        "thread.started" => vec![Event::Session(text(row, "thread_id").into())],
        "item.started" | "item.completed" => {
            let Some(item) = row.get("item") else {
                return vec![];
            };
            let done = text(row, "type") == "item.completed";
            match text(item, "type") {
                "agent_message" if done => vec![Event::Text(text(item, "text").into())],
                // The wrapper item repeats the command it runs.
                "reasoning" if !done => vec![Event::Thinking],
                "agent_message" | "reasoning" | "todo_list" | "tool_call" => vec![],
                // `model rerouted: A -> B (reason)`
                "error" if text(item, "message").starts_with("model rerouted: ") => {
                    let to = text(item, "message").split_once(" -> ");
                    let to = to.and_then(|(_, rest)| rest.split_whitespace().next());
                    to.map(|m| Event::Served(m.into())).into_iter().collect()
                }
                kind => {
                    let failed = matches!(text(item, "status"), "failed" | "declined");
                    if done && !failed {
                        return vec![];
                    }
                    vec![Event::Tool {
                        name: kind.into(),
                        detail: if kind == "collab_tool_call" {
                            match text(item, "tool") {
                                op @ ("spawn_agent" | "send_input" | "wait" | "close_agent"
                                | "resume_agent") => op.into(),
                                _ => String::new(),
                            }
                        } else {
                            brief(item)
                        },
                        failed,
                    }]
                }
            }
        }
        "turn.completed" => {
            let usage = row.get("usage").cloned().unwrap_or_default();
            let input = maybe_count(&usage, "input_tokens");
            let output = maybe_count(&usage, "output_tokens");
            let cached = input.and_then(|input| {
                maybe_count(&usage, "cached_input_tokens").filter(|&c| c <= input)
            });
            vec![
                Event::Usage(Usage {
                    input_tokens: input.unwrap_or(0),
                    output_tokens: output.unwrap_or_default(),
                    input_incomplete: input.is_none(),
                    output_incomplete: output.is_none(),
                    cached_tokens: cached.unwrap_or(0),
                    cached_tokens_known: cached.is_some().then_some(true),
                    cache_write_tokens: input.and_then(|n| {
                        maybe_count(&usage, "cache_write_input_tokens")
                            .filter(|&w| w <= n - cached.unwrap_or_default())
                    }),
                    ..Usage::default()
                }),
                Event::Done(None),
            ]
        }
        "turn.failed" => {
            let message = row.pointer("/error/message").and_then(Value::as_str);
            vec![Event::Error(classify(message.unwrap_or("turn failed"), 1))]
        }
        _ => vec![],
    }
}

pub async fn probe(p: &Probe<'_>, s: &mut Status) {
    let (models, account) = tokio::join!(p.json(&["debug", "models"]), account(p));
    match models {
        Ok(catalog) => {
            s.models_source = "codex debug models".into();
            s.models = rows(&catalog, "/models")
                .filter(|m| text(m, "visibility") == "list")
                .map(|m| ModelInfo {
                    id: text(m, "slug").into(),
                    efforts: rows(m, "/supported_reasoning_levels")
                        .map(|e| text(e, "effort").to_string())
                        .collect(),
                    default_effort: m
                        .get("default_reasoning_level")
                        .and_then(Value::as_str)
                        .map(Into::into),
                    quota_group: Some(text(m, "slug").into()),
                    context_window: m.get("context_window").and_then(Value::as_u64),
                    ..ModelInfo::named(text(m, "slug"))
                })
                .collect();
        }
        Err(e) => s.notes.push(format!("model catalog: {e}")),
    }
    let (account, limits) = match account {
        Ok([account, limits]) => (account, limits),
        Err(e) => {
            s.unread(format!("account: {e}"));
            return;
        }
    };
    if p.login.account.key_env.is_some() {
        // Only `codex exec` reads the key; a wrong one shows in the first run.
        s.auth = Auth::Ok;
        s.auth_method = Some("api key".into());
        return;
    }
    let row = account.get("account").cloned().unwrap_or_default();
    s.auth_method = Some(text(&row, "type").to_string()).filter(|t| !t.is_empty());
    (s.auth, s.billing) = match text(&row, "type") {
        "chatgpt" if metered_plan(text(&row, "planType")) => (Auth::Ok, Billing::Unknown),
        "chatgpt" => (Auth::Ok, Billing::Subscription),
        "" => (Auth::Required, Billing::Unknown),
        "apiKey" => (Auth::Ok, Billing::Metered),
        _ => (Auth::Ok, Billing::Unknown),
    };
    s.plan = row.get("planType").and_then(Value::as_str).map(Into::into);
    s.account = fingerprint(text(&limits, "accountId"));
    s.quota = quota::codex(&limits);
    if s.quota.is_none() && s.billing == Billing::Subscription {
        // Codex moves on to credits by itself, so a full plan must be visible.
        s.billing = Billing::Unknown;
        let why = limits.pointer("/error/message").and_then(Value::as_str);
        let why = why.map_or(String::new(), |m| {
            format!(": {}", m.chars().take(160).collect::<String>())
        });
        s.unread(format!("plan limits could not be read{why}"));
    }
}

/// Login and limits from the CLI's own app server; credentials stay inside it.
/// Workspace plans that bill what is used, and anything newer than this list
/// that says so in its name.
fn metered_plan(plan: &str) -> bool {
    matches!(
        plan,
        "" | "unknown" | "hc_consumption" | "enterprise_cbp_automation"
    ) || plan.contains("usage_based")
}

pub async fn limits(p: &Probe<'_>) -> Option<quota::Quota> {
    let [_, limits] = account(p).await.ok()?;
    quota::codex(&limits)
}

async fn account(p: &Probe<'_>) -> Result<[Value; 2]> {
    let input = concat!(
        r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"oms","version":"2"}}}"#,
        "\n",
        r#"{"method":"initialized"}"#,
        "\n",
        r#"{"id":2,"method":"account/read","params":{}}"#,
        "\n",
        r#"{"id":3,"method":"account/rateLimits/read"}"#,
        "\n",
    );
    p.ask(&["app-server"], input, |row| {
        // An error reply counts as an answer, so a logged-out CLI ends fast; it is
        // kept to say why.
        let at = row.get("id")?.as_u64()?.checked_sub(2)?;
        let error = || serde_json::json!({ "error": row.get("error") });
        Some((
            at as usize,
            row.get("result").cloned().unwrap_or_else(error),
        ))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn collaboration_reports_only_the_operation() {
        let row = json!({"type":"item.started","item":{"type":"collab_tool_call","tool":"spawn_agent","prompt":"private"}});
        assert!(
            matches!(events(&row).as_slice(), [Event::Tool { name, detail, .. }] if name == "collab_tool_call" && detail == "spawn_agent")
        );
    }

    #[test]
    fn a_rerouted_model_is_the_one_that_served() {
        let row = json!({"type": "item.completed", "item": {"type": "error",
            "message": "model rerouted: gpt-9-astra -> gpt-9-sol (HighRiskCyberActivity)"}});
        let found = events(&row);
        assert!(
            matches!(&found[..], [Event::Served(m)] if m == "gpt-9-sol"),
            "{found:?}"
        );
    }
}
