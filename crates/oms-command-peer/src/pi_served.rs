//! Strict reading of one `pi --mode json` turn: the terminal answer and the
//! backend/model pair the stream itself reported. Pi is a harness, so its
//! writer family comes from the served backend and model, never the request.

use oms_json::Value;

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key)?.as_string()?.to_str_checked()
}

struct Turn {
    answer: String,
    pairs: Vec<(Option<String>, Option<String>)>,
}

/// Rows Pi may emit after a run's `agent_end` without starting another run:
/// threshold compaction that keeps the completed reply, and queue notices.
fn trailer(kind: &str, row: &Value) -> bool {
    matches!(kind, "compaction_start" | "queue_update" | "session_info")
        || kind == "compaction_end" && matches!(row.get("willRetry"), Some(Value::Bool(false)))
}

/// Every line a strict JSON object and no `error` row. The last run must end
/// in an `agent_end` that will not be retried, followed only by trailer rows,
/// whose final message is an assistant reply that stopped with `stop` and no
/// error. Pi's `StopReason` names `stop` as the only completed outcome.
fn turn(raw: &[u8]) -> Option<Turn> {
    let mut pairs = Vec::new();
    let mut last = None;
    for line in std::str::from_utf8(raw)
        .ok()?
        .lines()
        .filter(|line| !line.trim().is_empty())
    {
        let row = oms_json::parse_strict(line.as_bytes()).ok()?;
        let kind = text(&row, "type")?;
        if kind == "error" {
            return None;
        }
        let mut messages = vec![&row];
        if let Some(message) = row.get("message") {
            messages.push(message);
        }
        if kind == "agent_end"
            && let Some(all) = row.get("messages").and_then(Value::as_array)
        {
            messages.extend(all.iter());
        }
        for message in messages {
            let (provider, model) = (text(message, "provider"), text(message, "model"));
            if provider.is_some() || model.is_some() {
                pairs.push((provider, model));
            }
        }
        if kind == "agent_end" {
            last = matches!(row.get("willRetry"), None | Some(Value::Bool(false))).then_some(row);
        } else if !trailer(&kind, &row) {
            // Anything else after a terminal event reopens the stream.
            last = None;
        }
    }
    let end = last?;
    let reply = end.get("messages")?.as_array()?.last()?;
    if text(reply, "role").as_deref() != Some("assistant")
        || text(reply, "stopReason").as_deref() != Some("stop")
        || reply
            .get("errorMessage")
            .is_some_and(|v| !matches!(v, Value::Null))
    {
        return None;
    }
    let answer = reply
        .get("content")?
        .as_array()?
        .iter()
        .filter(|part| text(part, "type").as_deref() == Some("text"))
        .map(|part| text(part, "text"))
        .collect::<Option<String>>()?;
    Some(Turn { answer, pairs })
}

/// The completed turn's answer, or `None` when completion is not proved.
pub(crate) fn terminal_answer(raw: &[u8]) -> Option<String> {
    turn(raw).map(|turn| turn.answer)
}

/// The served `(provider, model)` pair only for a completed turn whose every
/// reporting row, including any retried run, names the same complete pair.
pub(crate) fn served_pair(raw: &[u8]) -> Option<(String, String)> {
    let mut pairs = turn(raw)?.pairs.into_iter();
    let first = pairs.next()?;
    let (Some(provider), Some(model)) = first.clone() else {
        return None;
    };
    (!provider.is_empty() && !model.is_empty() && pairs.all(|pair| pair == first))
        .then_some((provider, model))
}

/// The served family when the backend and the model both name `expected`.
/// Only first-party backends are accepted; another backend is unknown.
pub(crate) fn served_family(raw: &[u8], expected: &str) -> Option<&'static str> {
    use oms_command_plan::candidate_review::model_family;
    let (provider, model) = served_pair(raw)?;
    let backend = match provider.as_str() {
        "anthropic" => "anthropic",
        "openai" => "openai",
        "google" => "google",
        _ => return None,
    };
    model_family(&provider, &model).filter(|family| *family == backend && *family == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assistant(provider: &str, model: &str, stop: &str) -> String {
        format!(
            r#"{{"role":"assistant","content":[{{"type":"text","text":"done"}}],"provider":"{provider}","model":"{model}","stopReason":"{stop}"}}"#
        )
    }

    fn stream(start: &str, end: &str, final_message: &str) -> String {
        [
            r#"{"type":"agent_start"}"#.to_owned(),
            format!(r#"{{"type":"message_start","message":{start}}}"#),
            format!(r#"{{"type":"message_end","message":{end}}}"#),
            format!(r#"{{"type":"turn_end","message":{end},"toolResults":[]}}"#),
            format!(
                r#"{{"type":"agent_end","messages":[{{"role":"user","content":[]}},{final_message}]}}"#
            ),
        ]
        .join("\n")
    }

    #[test]
    fn pi_served_pair_requires_one_consistent_completed_turn() {
        let ok = assistant("google", "gemini-3-pro", "stop");
        let good = stream(&ok, &ok, &ok);
        assert_eq!(terminal_answer(good.as_bytes()).as_deref(), Some("done"));
        assert_eq!(
            served_pair(good.as_bytes()),
            Some(("google".into(), "gemini-3-pro".into()))
        );
        assert_eq!(served_family(good.as_bytes(), "google"), Some("google"));
        assert_eq!(served_family(good.as_bytes(), "openai"), None);

        // A non-first-party backend serving a known model name is unknown.
        let proxy = assistant("exaone", "gemini-3-pro", "stop");
        let proxied = stream(&proxy, &proxy, &proxy);
        assert!(served_pair(proxied.as_bytes()).is_some());
        assert_eq!(served_family(proxied.as_bytes(), "google"), None);
        // A first-party backend serving another family's model is unknown.
        let crossed = assistant("openai", "gemini-3-pro", "stop");
        let crossed = stream(&crossed, &crossed, &crossed);
        assert_eq!(served_family(crossed.as_bytes(), "google"), None);
        // An unrecognised model has no family.
        let other = assistant("exaone", "k-exaone_v2.5", "stop");
        let other = stream(&other, &other, &other);
        assert_eq!(served_family(other.as_bytes(), "google"), None);

        // Conflicting rows hold.
        let switched = assistant("openai", "gpt-6-sol", "stop");
        let conflict = stream(&ok, &switched, &ok);
        assert!(terminal_answer(conflict.as_bytes()).is_some());
        assert_eq!(served_pair(conflict.as_bytes()), None);
        // Absent served evidence holds.
        let silent =
            r#"{"role":"assistant","content":[{"type":"text","text":"done"}],"stopReason":"stop"}"#;
        assert_eq!(served_pair(stream(silent, silent, silent).as_bytes()), None);
        let half = r#"{"role":"assistant","content":[],"provider":"google","stopReason":"stop"}"#;
        assert_eq!(served_pair(stream(half, half, &ok).as_bytes()), None);
        // A retried run that switched models holds.
        let retried = format!(
            "{}\n{{\"type\":\"agent_end\",\"willRetry\":true,\"messages\":[{switched}]}}\n{good}",
            stream(&switched, &switched, &switched)
                .lines()
                .take(4)
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(terminal_answer(retried.as_bytes()).is_some());
        assert_eq!(served_pair(retried.as_bytes()), None);
    }

    #[test]
    fn pi_terminal_refuses_incomplete_turns() {
        let ok = assistant("google", "gemini-3-pro", "stop");
        let tool = assistant("google", "gemini-3-pro", "toolUse");
        let good = stream(&ok, &ok, &ok);
        // Cut before agent_end, after a tool-use message.
        let cut = good.lines().take(4).collect::<Vec<_>>().join("\n");
        let tool_cut = stream(&tool, &tool, &tool);
        let aborted = stream(&ok, &ok, &assistant("google", "gemini-3-pro", "aborted"));
        let errored = format!("{good}\n");
        let errored = errored.replace(
            r#""stopReason":"stop"}]}"#,
            r#""stopReason":"stop","errorMessage":"boom"}]}"#,
        );
        let trailing = format!("{good}\n{{\"type\":\"message_start\",\"message\":{ok}}}");
        let error_row = good.replacen(r#"{"type":"agent_start"}"#, r#"{"type":"error"}"#, 1);
        let not_json = format!("{good}\nnot json");
        let will_retry = good.replace(
            r#""type":"agent_end","#,
            r#""type":"agent_end","willRetry":true,"#,
        );
        let retrying_compaction =
            format!("{good}\n{{\"type\":\"compaction_end\",\"willRetry\":true}}");
        // Threshold compaction after a completed reply keeps the reply.
        let compacted = format!(
            "{good}\n{{\"type\":\"compaction_start\"}}\n{{\"type\":\"compaction_end\",\"willRetry\":false}}"
        );
        assert_eq!(
            terminal_answer(compacted.as_bytes()).as_deref(),
            Some("done")
        );
        assert!(served_pair(compacted.as_bytes()).is_some());
        let last_tool = good.replace(
            r#"{"role":"user","content":[]},"#,
            "",
        )
        .replace(
            r#""stopReason":"stop"}]}"#,
            r#""stopReason":"stop"},{"role":"toolResult","content":[{"type":"text","text":"x"}],"stopReason":"stop"}]}"#,
        );
        let last_user = good.replace(
            &format!(r#"{{"role":"user","content":[]}},{ok}"#),
            &format!(r#"{ok},{{"role":"user","content":[]}}"#),
        );
        for (name, raw) in [
            ("cut", cut),
            ("tool", tool_cut),
            ("aborted", aborted),
            ("errored", errored),
            ("trailing", trailing),
            ("error row", error_row),
            ("not json", not_json),
            ("last user", last_user),
            ("last tool result", last_tool),
            ("will retry", will_retry),
            ("retrying compaction", retrying_compaction),
        ] {
            assert_eq!(terminal_answer(raw.as_bytes()), None, "{name}");
            assert_eq!(served_pair(raw.as_bytes()), None, "{name}");
        }
    }
}
