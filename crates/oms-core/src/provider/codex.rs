use super::*;
use crate::quota;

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
    if let Some(effort) = job.effort {
        args.extend([
            "-c".into(),
            format!("model_reasoning_effort=\"{effort}\"").into(),
        ]);
    }
    if let Some(session) = job.resume {
        args.extend(["resume", session].map(OsString::from));
    }
    args.push("-".into());
    Command {
        args,
        stdin: job.prompt.as_bytes().to_vec(),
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
                "agent_message" | "reasoning" | "todo_list" | "tool_call" => vec![],
                kind => {
                    let failed = matches!(text(item, "status"), "failed" | "declined");
                    if done && !failed {
                        return vec![];
                    }
                    vec![Event::Tool {
                        name: kind.into(),
                        detail: brief(item),
                        failed,
                    }]
                }
            }
        }
        "turn.completed" => {
            let usage = row.get("usage").cloned().unwrap_or_default();
            vec![
                Event::Usage(Usage {
                    input_tokens: count(&usage, "input_tokens"),
                    output_tokens: count(&usage, "output_tokens"),
                    cached_tokens: count(&usage, "cached_input_tokens"),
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
    s.supports = Supports {
        streaming: true,
        resume: true,
        read_only: true,
        write: true,
    };
    let (models, account) = tokio::join!(p.json(&["debug", "models"]), account(p));
    match models {
        Ok(catalog) => {
            s.models_source = "codex debug models".into();
            let rows = catalog.get("models").and_then(Value::as_array);
            s.models = rows
                .into_iter()
                .flatten()
                .filter(|m| text(m, "visibility") == "list")
                .map(|m| ModelInfo {
                    id: text(m, "slug").into(),
                    efforts: m
                        .get("supported_reasoning_levels")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .map(|e| text(e, "effort").to_string())
                        .collect(),
                    default_effort: m
                        .get("default_reasoning_level")
                        .and_then(Value::as_str)
                        .map(Into::into),
                    quota_group: None,
                })
                .collect();
        }
        Err(e) => s.notes.push(format!("model catalog: {e}")),
    }
    let (account, limits) = match account {
        Ok(pair) => pair,
        Err(e) => {
            s.notes.push(format!("account: {e}"));
            return;
        }
    };
    let row = account.get("account").cloned().unwrap_or_default();
    s.auth_method = Some(text(&row, "type").to_string()).filter(|t| !t.is_empty());
    (s.auth, s.billing) = match text(&row, "type") {
        "chatgpt" => (Auth::Ok, Billing::Subscription),
        "" => (Auth::Required, Billing::Unknown),
        "apiKey" => (Auth::Ok, Billing::Metered),
        _ => (Auth::Ok, Billing::Unknown),
    };
    s.plan = row.get("planType").and_then(Value::as_str).map(Into::into);
    s.quota = quota::codex(&limits);
    if s.quota.is_none() && s.billing == Billing::Subscription {
        // Codex moves on to credits by itself, so a full plan must be visible.
        s.billing = Billing::Unknown;
        s.notes.push("plan limits could not be read".into());
    }
}

/// Login and limits from the CLI's own app server; credentials stay inside it.
async fn account(p: &Probe<'_>) -> Result<(Value, Value)> {
    let mut spec = p.spec(&["app-server"]);
    spec.hold_stdin = true;
    spec.stdin = concat!(
        r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"oms_v2","version":"2"}}}"#,
        "\n",
        r#"{"method":"initialized"}"#,
        "\n",
        r#"{"id":2,"method":"account/read","params":{}}"#,
        "\n",
        r#"{"id":3,"method":"account/rateLimits/read"}"#,
        "\n",
    )
    .into();
    let (_keep, cancel) = tokio::sync::watch::channel(false);
    let (mut account, mut limits) = (None, None);
    let exit = process::run(
        spec,
        cancel,
        |_| {},
        |line| {
            if let Ok(row) = serde_json::from_str::<Value>(line) {
                // An error reply counts as an answer, so a logged-out CLI ends fast.
                let body = row.get("result").cloned().unwrap_or_default();
                match row.get("id").and_then(Value::as_i64) {
                    Some(2) => account = Some(body),
                    Some(3) => limits = Some(body),
                    _ => {}
                }
            }
            account.is_none() || limits.is_none()
        },
    )
    .await?;
    match (account, limits) {
        (Some(a), Some(l)) => Ok((a, l)),
        _ => Err(classify(&exit.stderr, 1)),
    }
}
