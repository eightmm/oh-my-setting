use super::*;
use crate::quota;

const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

pub fn command(job: &Job<'_>) -> Command {
    // User and project settings stay out: they can carry hooks, MCP servers or
    // an API key helper. Plan mode is avoided because it may swap the model.
    let mut args: Vec<OsString> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--permission-prompts",
        "none",
        "--model",
        &job.model.id,
    ]
    .map(Into::into)
    .into();
    match job.mode {
        // Without a write or shell tool there is nothing to escape with.
        Mode::ReadOnly => {
            args.extend(
                ["--permission-mode", "dontAsk", "--tools", "Read,Grep,Glob"].map(OsString::from),
            );
        }
        Mode::Write => {
            args.extend(
                [
                    "--permission-mode", "acceptEdits", "--tools", "Read,Grep,Glob,Edit,Write,Bash",
                    "--settings",
                    r#"{"sandbox":{"enabled":true,"autoAllowBashIfSandboxed":true,"allowUnsandboxedCommands":false}}"#,
                ]
                .map(OsString::from),
            );
        }
    }
    if let Some(effort) = job.effort {
        args.extend(["--effort", effort].map(OsString::from));
    }
    if let Some(session) = job.resume {
        args.extend(["--resume", session].map(OsString::from));
    }
    Command {
        args,
        stdin: job.prompt.as_bytes().to_vec(),
    }
}

pub fn events(row: &Value) -> Vec<Event> {
    match text(row, "type") {
        "system" if text(row, "subtype") == "init" => {
            vec![Event::Session(text(row, "session_id").into())]
        }
        "assistant" => {
            let Some(message) = row.get("message") else {
                return vec![];
            };
            let mut out = vec![Event::Served(text(message, "model").into())];
            for part in message
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                match text(part, "type") {
                    "text" => out.push(Event::Text(text(part, "text").into())),
                    "tool_use" => out.push(Event::Tool {
                        name: text(part, "name").into(),
                        detail: brief(part.get("input").unwrap_or(&Value::Null)),
                        failed: false,
                    }),
                    _ => {}
                }
            }
            out
        }
        "rate_limit_event" => {
            let info = row.get("rate_limit_info").cloned().unwrap_or_default();
            let mut out: Vec<_> = quota::claude(&info).map(Event::Quota).into_iter().collect();
            if info.get("isUsingOverage") == Some(&Value::Bool(true)) {
                out.push(Event::Overage);
            }
            out
        }
        "result" => {
            let usage = row.get("usage").cloned().unwrap_or_default();
            let cached = count(&usage, "cache_read_input_tokens");
            let mut out = vec![Event::Usage(Usage {
                input_tokens: count(&usage, "input_tokens")
                    + count(&usage, "cache_creation_input_tokens")
                    + cached,
                output_tokens: count(&usage, "output_tokens"),
                cached_tokens: cached,
                ..Usage::default()
            })];
            let failed = row.get("is_error") == Some(&Value::Bool(true));
            out.push(if text(row, "subtype") == "success" && !failed {
                Event::Done(Some(text(row, "result").into()))
            } else {
                let errors: Vec<_> = row
                    .get("errors")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let message = match (text(row, "result"), errors.is_empty()) {
                    ("", true) => text(row, "subtype").to_string(),
                    ("", false) => errors.join("; "),
                    (result, _) => result.to_string(),
                };
                Event::Error(classify(&message, 1))
            });
            out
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
    // The CLI has no catalog command; these aliases always track the latest.
    s.models_source = "cli aliases".into();
    s.models = ["haiku", "sonnet", "opus", "fable"]
        .map(|id| ModelInfo {
            efforts: EFFORTS.iter().map(|e| e.to_string()).collect(),
            ..ModelInfo::named(id)
        })
        .into();
    s.notes
        .push("quota is known only after a run reports it".into());
    // A logged-out CLI prints the same JSON with a non-zero exit.
    let row = match process::capture(p.spec(&["auth", "status"])).await {
        Ok((_, out, err)) => match serde_json::from_str::<Value>(&out) {
            Ok(row) => row,
            Err(_) => {
                s.notes.push(format!("auth status: {}", classify(&err, 1)));
                return;
            }
        },
        Err(e) => {
            s.notes.push(format!("auth status: {e}"));
            return;
        }
    };
    if row.get("loggedIn") != Some(&Value::Bool(true)) {
        s.auth = Auth::Required;
        return;
    }
    s.auth = Auth::Ok;
    s.auth_method = Some(text(&row, "authMethod").into());
    s.plan = row
        .get("subscriptionType")
        .and_then(Value::as_str)
        .map(Into::into);
    s.billing = match (text(&row, "authMethod"), text(&row, "apiProvider")) {
        ("claude.ai", "firstParty") if s.plan.is_some() => Billing::Subscription,
        ("api_key", _) => Billing::Metered,
        (_, provider) if provider != "firstParty" => Billing::Metered,
        _ => Billing::Unknown,
    };
}
