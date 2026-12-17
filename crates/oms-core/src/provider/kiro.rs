use super::*;
use crate::quota;

pub fn command(job: &Job<'_>) -> Command {
    // Version 3 is the engine that can ignore a project's own hooks and MCP
    // servers. Trusting no tool leaves reads inside the workspace, which need
    // no approval; everything that does is denied in a non-interactive run.
    let mut args: Vec<OsString> = [
        "chat",
        "--v3",
        "--no-interactive",
        "--output-format",
        "stream-json",
        "--workspace-trust",
        "untrusted",
        "--trust-tools=",
        "--model",
        &job.model.id,
    ]
    .map(Into::into)
    .into();
    if let Some(session) = job.resume {
        args.extend(["--resume-id", session].map(OsString::from));
    }
    Command {
        args,
        stdin: job.prompt.as_bytes().to_vec(),
    }
}

pub fn events(row: &Value) -> Vec<Event> {
    let Some(data) = row.get("data") else {
        return vec![];
    };
    let session = || Event::Session(text(data, "sessionId").into());
    match text(row, "type") {
        "sessionUpdate" => data.get("update").map(update).unwrap_or_default(),
        "metadata" => {
            let metered = data.get("meteringUsage").and_then(Value::as_array);
            let credits = metered
                .into_iter()
                .flatten()
                .filter(|m| text(m, "unit") == "credit")
                .filter_map(|m| m.get("value")?.as_f64())
                .reduce(|a, b| a + b);
            let usage = |credits| {
                Event::Usage(Usage {
                    credits: Some(credits),
                    ..Usage::default()
                })
            };
            credits.map(usage).into_iter().collect()
        }
        "runFinished" if text(data, "status") == "success" => {
            let cut = data.get("finalTextTruncated") == Some(&Value::Bool(true));
            let last = text(data, "finalText").to_string();
            vec![session(), Event::Done((!cut).then_some(last))]
        }
        "runFinished" => {
            let why = format!("{} {}", text(data, "status"), text(data, "stopReason"));
            vec![session(), Event::Error(classify(&why, 1))]
        }
        "runError" => {
            let why = format!("{} {}", text(data, "message"), text(data, "errorType"));
            vec![Event::Error(classify(&why, 1))]
        }
        _ => vec![],
    }
}

fn update(update: &Value) -> Vec<Event> {
    let tool = |failed| Event::Tool {
        name: text(update, "title").into(),
        detail: brief(update.get("rawInput").unwrap_or(&Value::Null)),
        failed,
    };
    match text(update, "sessionUpdate") {
        "agent_message_chunk" => {
            let chunk = update.pointer("/content/text").and_then(Value::as_str);
            vec![Event::Delta(chunk.unwrap_or_default().into())]
        }
        "tool_call" => vec![tool(false)],
        "tool_call_update" if text(update, "status") == "failed" => vec![tool(true)],
        // The CLI only warns when it cannot set a model, so record the real one.
        "config_option_update" => update
            .get("configOptions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|o| text(o, "id") == "model")
            .map(|o| Event::Served(text(o, "currentValue").into()))
            .collect(),
        _ => vec![],
    }
}

pub async fn probe(p: &Probe<'_>, s: &mut Status) {
    s.supports = Supports {
        streaming: true,
        resume: true,
        read_only: true,
        // A trusted write tool also writes outside the workspace.
        write: false,
        ..Supports::default()
    };
    s.notes.push("effort levels are not in its catalog".into());
    let usage = [
        "chat",
        "--no-interactive",
        "--output-format",
        "stream-json",
        "/usage",
    ];
    // A logged-out CLI would open a browser for anything but `whoami`.
    let login = process::capture(p.spec(&["whoami", "--format", "json"])).await;
    let login = login.ok().and_then(|(code, out, _)| {
        let row = serde_json::from_str::<Value>(&out).ok()?;
        (code == 0).then(|| text(&row, "accountType").to_string())
    });
    let Some(login) = login else {
        s.auth = Auth::Required;
        return;
    };
    (s.auth, s.auth_method) = (Auth::Ok, Some(login));
    let list = ["chat", "--list-models", "--format", "json"];
    let (models, usage) = tokio::join!(p.json(&list), p.text(&usage));
    match models {
        Ok(catalog) => {
            s.models_source = "kiro-cli chat --list-models".into();
            let rows = catalog.get("models").and_then(Value::as_array);
            let ids = rows.into_iter().flatten().map(|m| text(m, "model_id"));
            s.models = ids.map(ModelInfo::named).collect();
        }
        Err(e) => s.notes.push(format!("model catalog: {e}")),
    }
    let last = usage.map(|out| {
        out.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find_map(|r| Some(r.pointer("/data/finalText")?.as_str()?.to_string()))
    });
    match last {
        Ok(report) => {
            if let Some((plan, quota)) = report.as_deref().and_then(quota::kiro) {
                s.billing = Billing::Subscription;
                (s.plan, s.quota) = (Some(plan), Some(quota));
            }
        }
        Err(e) => s.notes.push(format!("usage: {e}")),
    }
}
