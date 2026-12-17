//! Pi as a worker harness over the subscriptions it supports natively. Model
//! ids are `<pi provider>/<model>`, for example `openai-codex/gpt-6-luna`.
use super::*;

/// Account sign-ins that Pi documents as subscription plans. Anthropic is left
/// out on purpose: its terms keep plan logins inside its own client.
const PLANS: &[&str] = &[
    "openai-codex",
    "google-ai-ultra",
    "github-copilot",
    "kimi-coding",
    "xai",
];
const EFFORTS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];

pub fn command(job: &Job<'_>) -> Command {
    let mut args: Vec<OsString> = [
        "--mode",
        "json",
        "--no-session",
        "--no-approve",
        "--no-extensions",
        "--no-skills",
        "--no-prompt-templates",
        "--no-mcp",
        "--tools",
        "read,grep,find,ls",
        "--model",
        &job.model.id,
    ]
    .map(Into::into)
    .into();
    if let Some(effort) = job.effort {
        args.extend(["--thinking", effort].map(OsString::from));
    }
    Command {
        args,
        stdin: job.prompt.as_bytes().to_vec(),
    }
}

pub fn events(row: &Value) -> Vec<Event> {
    match text(row, "type") {
        "session" => vec![Event::Session(text(row, "id").into())],
        "tool_execution_start" => vec![Event::Tool {
            name: text(row, "toolName").into(),
            detail: brief(row.get("args").unwrap_or(&Value::Null)),
            failed: false,
        }],
        "message_end" => {
            let Some(message) = row
                .get("message")
                .filter(|m| text(m, "role") == "assistant")
            else {
                return vec![];
            };
            let mut out = vec![Event::Served(text(message, "model").into())];
            let parts = message.get("content").and_then(Value::as_array);
            let body: String = parts
                .into_iter()
                .flatten()
                .filter(|p| text(p, "type") == "text")
                .map(|p| text(p, "text"))
                .collect();
            if !body.is_empty() {
                out.push(Event::Text(body));
            }
            if let Some(usage) = message.get("usage") {
                let cached = count(usage, "cacheRead");
                out.push(Event::Usage(Usage {
                    input_tokens: count(usage, "input") + count(usage, "cacheWrite") + cached,
                    output_tokens: count(usage, "output"),
                    cached_tokens: cached,
                    ..Usage::default()
                }));
            }
            if text(message, "stopReason") == "error" {
                out.push(Event::Error(classify(text(message, "errorMessage"), 1)));
            }
            out
        }
        "agent_settled" if row.get("aborted") != Some(&Value::Bool(true)) => {
            vec![Event::Done(None)]
        }
        _ => vec![],
    }
}

pub async fn probe(p: &Probe<'_>, s: &mut Status) {
    s.transport = "pi_native".into();
    s.supports = Supports {
        streaming: true,
        read_only: true,
        ..Supports::default()
    };
    let mut plans = Vec::new();
    for id in PLANS {
        // Only the kind of credential is read, never its value.
        let args = ["auth", "check", "--provider", id, "--json", "--no-refresh"];
        if let Ok(row) = p.json(&args).await
            && text(&row, "status") == "ready"
            && text(&row, "authType") == "oauth"
        {
            plans.push(*id);
        }
    }
    if plans.is_empty() {
        s.auth = Auth::Required;
        s.notes.push("no subscription login in Pi".into());
        return;
    }
    (s.auth, s.billing) = (Auth::Ok, Billing::Subscription);
    // Another tool's reading could be of another account.
    s.notes
        .push("Pi does not report accounts or plan limits".into());
    s.auth_method = Some(plans.join(", "));
    s.models_source = "pi --list-models".into();
    match p.text(&["--list-models"]).await {
        Ok(list) => {
            s.models = list
                .lines()
                .filter_map(|l| {
                    let mut words = l.split_whitespace();
                    let (provider, model) = (words.next()?, words.next()?);
                    plans.contains(&provider).then(|| ModelInfo {
                        efforts: EFFORTS.iter().map(|e| e.to_string()).collect(),
                        quota_group: Some(provider.into()),
                        ..ModelInfo::named(format!("{provider}/{model}"))
                    })
                })
                .collect();
        }
        Err(e) => s.notes.push(format!("model catalog: {e}")),
    }
}
