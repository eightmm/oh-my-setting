//! Pi as a worker harness over the subscriptions it supports natively. Model
//! ids are `<pi provider>/<model>`, for example `openai-codex/gpt-6-luna`.
use super::*;

/// Account sign-ins that Pi documents as subscription plans, with the endpoint
/// each belongs to. Anthropic is left out on purpose: its terms keep plan logins
/// inside its own client.
const PLANS: &[(&str, &str)] = &[
    ("openai-codex", "chatgpt.com"),
    ("openai", "api.openai.com"),
    ("google-ai-ultra", "generativelanguage.googleapis.com"),
    ("github-copilot", "githubcopilot.com"),
    ("kimi-coding", "api.kimi.com"),
    ("meta", "api.meta.ai"),
    ("xai", "api.x.ai"),
];

/// Tools that change files are those of `worker.ts`, under names that are not
/// Pi's own: were that file not loaded, no tool could write.
const WRITE_TOOLS: &str = "read,grep,find,ls,edit_file,write_file,shell";

/// The extension that keeps a writing worker's tools in its copy. The Pi you use
/// never loads it.
pub fn worker(paths: &Paths) -> PathBuf {
    paths.data.join("pi/src/worker.ts")
}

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
    ]
    .map(Into::into)
    .into();
    let mut env = Vec::new();
    match (job.mode, job.copy) {
        (Mode::Write, Some(copy)) => {
            let bwrap = find_program(None, "bwrap").unwrap_or_else(|| "bwrap".into());
            let home = crate::sandbox::home();
            let wrap = crate::sandbox::wrap(&bwrap, copy, home.as_deref());
            let hidden = serde_json::to_string(&crate::sandbox::hidden(home.as_deref()));
            let wrap = serde_json::to_string(&wrap);
            env.push(("OMS_V2_COPY".into(), copy.display().to_string()));
            env.push(("OMS_V2_SANDBOX".into(), wrap.unwrap_or_default()));
            env.push(("OMS_V2_HIDDEN".into(), hidden.unwrap_or_default()));
            args.extend(["-e".into(), worker(job.paths).into_os_string()]);
            args.extend(["--tools", WRITE_TOOLS].map(OsString::from));
        }
        _ => args.extend(["--tools", "read,grep,find,ls"].map(OsString::from)),
    }
    args.extend(["--model", &job.model.id].map(OsString::from));
    if let Some(effort) = job.effort {
        args.extend(["--thinking", effort].map(OsString::from));
    }
    Command {
        args,
        stdin: job.prompt.as_bytes().to_vec(),
        env,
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
    // Pi has no sandbox of its own; its writing tools get one from OMS.
    match writable(p).await {
        Ok(()) => s.supports.write = true,
        Err(why) => s.notes.push(format!("read-only here: {why}")),
    }
    if let Some(only) = &p.login.account.pi_provider {
        let args = [
            "auth",
            "check",
            "--provider",
            only,
            "--json",
            "--no-refresh",
        ];
        let row = p.json(&args).await.unwrap_or_default();
        if text(&row, "status") != "ready" {
            s.auth = Auth::Required;
            s.notes.push(format!("no login for {only} in Pi"));
            return;
        }
        if text(&row, "authType") == "api_key" {
            (s.auth, s.billing) = (Auth::Ok, Billing::Metered);
            s.auth_method = Some(format!("{only} api key"));
            return catalog(p, s, &[(only, None)]).await;
        }
    }
    // Three at a time: one CLI is not given more processes than that at once.
    let only = p.login.account.pi_provider.as_deref();
    let wanted: Vec<_> = PLANS
        .iter()
        .filter(|(id, _)| only.is_none_or(|only| only == *id))
        .collect();
    let mut plans = Vec::new();
    for some in wanted.chunks(3) {
        let check = async |(id, host): &(&'static str, &'static str)| {
            // Only the kind of credential is read, never its value.
            let args = ["auth", "check", "--provider", id, "--json", "--no-refresh"];
            let row = p.json(&args).await.ok()?;
            let oauth = text(&row, "status") == "ready" && text(&row, "authType") == "oauth";
            oauth.then_some((*id, Some(*host)))
        };
        let checked = crate::runs::together(some.iter().map(|plan| check(plan))).await;
        plans.extend(checked.into_iter().flatten());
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
    s.auth_method = Some(
        plans
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>()
            .join(", "),
    );
    catalog(p, s, &plans).await;
}

/// Whether write runs can be confined here: the worker extension is installed
/// and bwrap works.
async fn writable(p: &Probe<'_>) -> std::result::Result<(), String> {
    if !worker(p.paths).is_file() {
        return Err("write runs need the OMS Pi extension; run scripts/install.sh".into());
    }
    crate::sandbox::check(&p.paths.state).await.map(drop)
}

/// Models of these providers in Pi; a plan counts only at its own endpoint.
async fn catalog(p: &Probe<'_>, s: &mut Status, from: &[(&str, Option<&str>)]) {
    s.models_source = "pi get_available_models".into();
    // Pi lowers an effort that a model lacks without a word, so it must be known.
    let args = [
        "--mode",
        "rpc",
        "--no-session",
        "--offline",
        "--no-extensions",
        "--no-skills",
        "--no-mcp",
        "--no-approve",
    ];
    let ask = "{\"id\":\"1\",\"type\":\"get_available_models\"}\n";
    let reply = p.ask::<1>(&args, ask, |row| {
        (text(row, "id") == "1").then(|| (0, row.get("data").cloned().unwrap_or_default()))
    });
    match reply.await {
        Ok([data]) => {
            let rows = data.get("models").and_then(Value::as_array);
            for row in rows.into_iter().flatten() {
                let provider = text(row, "provider");
                let Some((_, host)) = from.iter().find(|(id, _)| *id == provider) else {
                    continue;
                };
                if host.is_some_and(|host| !is_at(text(row, "baseUrl"), host)) {
                    let note = format!("{provider} points to another endpoint, so it is not used");
                    if !s.notes.contains(&note) {
                        s.notes.push(note);
                    }
                    continue;
                }
                s.models.push(ModelInfo {
                    efforts: efforts(row),
                    quota_group: Some(provider.into()),
                    context_window: row.get("contextWindow").and_then(Value::as_u64),
                    ..ModelInfo::named(format!("{provider}/{}", text(row, "id")))
                });
            }
        }
        Err(e) => s.notes.push(format!("model catalog: {e}")),
    }
}

/// Whether a URL is on `host` or below it, over TLS.
fn is_at(url: &str, host: &str) -> bool {
    let rest = url.strip_prefix("https://").unwrap_or_default();
    let name = rest.split(['/', '?', '#']).next().unwrap_or_default();
    name.strip_suffix(host)
        .is_some_and(|sub| sub.is_empty() || sub.ends_with('.') && !sub.contains(['@', ':']))
}

/// The levels a model really has. In Pi's map null means unsupported, a missing
/// entry means supported below `xhigh`, and another level's name means an alias.
fn efforts(row: &Value) -> Vec<String> {
    if row.get("reasoning") != Some(&Value::Bool(true)) {
        return vec![];
    }
    let map = row.get("thinkingLevelMap");
    let real = |level: &str| match map.and_then(|m| m.get(level)) {
        None => !matches!(level, "xhigh" | "max"),
        Some(Value::String(to)) => to == level || level == "off" && to == "none",
        Some(_) => false,
    };
    ["off", "minimal", "low", "medium", "high", "xhigh", "max"]
        .into_iter()
        .filter(|level| real(level))
        .map(Into::into)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn efforts_follow_the_map_of_each_model() {
        let of = |map: Value| efforts(&json!({"reasoning": true, "thinkingLevelMap": map}));
        assert_eq!(of(Value::Null), ["off", "minimal", "low", "medium", "high"]);
        // Taken from Pi 1.10.0: gpt-6.3-astra of openai-codex, and k-exaone.
        let astra = json!({"off": null, "minimal": "low", "low": "low", "medium": "medium",
            "high": "high", "xhigh": "xhigh", "max": "max"});
        assert_eq!(of(astra), ["low", "medium", "high", "xhigh", "max"]);
        let exaone =
            json!({"low": "low", "medium": null, "high": "high", "xhigh": null, "max": "max"});
        assert_eq!(of(exaone), ["off", "minimal", "low", "high", "max"]);
        assert!(efforts(&json!({"reasoning": false})).is_empty());
    }

    #[test]
    fn a_login_sent_to_another_endpoint_is_not_a_plan() {
        assert!(is_at("https://chatgpt.com/backend-api", "chatgpt.com"));
        assert!(is_at("https://api.githubcopilot.com", "githubcopilot.com"));
        for url in [
            "http://chatgpt.com/",
            "https://evilchatgpt.com/",
            "https://chatgpt.com.evil.test/",
            "https://evil.test/chatgpt.com",
            "https://x@evil.test:1/.chatgpt.com",
            "",
        ] {
            assert!(!is_at(url, "chatgpt.com"), "{url}");
        }
    }
}
