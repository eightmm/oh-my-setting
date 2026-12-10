//! Strict reading of one `pi --mode json` turn for mixed served evidence:
//! the backend/model pair the stream itself reported. Pi is a harness, so its
//! writer family comes from the served backend and model, never the request.
//! Delivery is the ordinary decoder's; this reading can only withhold
//! evidence.

use oms_json::Value;

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key)?.as_string()?.to_str_checked()
}

struct Turn {
    /// The final reply's own backend/model pair, never inherited.
    reply: Option<(String, String)>,
    pairs: Vec<(Option<String>, Option<String>)>,
    /// Pi settled the session, not aborted, after the final `agent_end`.
    settled: bool,
    /// Some message reported another responding model or a fallback.
    fallback: bool,
}

/// Rows Pi may emit after a run's `agent_end` without starting another run:
/// threshold compaction that keeps the completed reply, including the retries
/// of its summarization call, queue notices and session metadata. None of
/// them is a reply, so the identity that counts stays the final reply's own;
/// a compaction that retries the prompt must end in a new `agent_end`.
fn trailer(kind: &str, row: &Value) -> bool {
    matches!(
        kind,
        "compaction_start"
            | "summarization_retry_scheduled"
            | "summarization_retry_attempt_start"
            | "summarization_retry_finished"
            | "queue_update"
            | "session_info_changed"
            | "entry_appended"
    ) || kind == "compaction_end" && matches!(row.get("willRetry"), Some(Value::Bool(false)))
}

/// Pi keeps the requested selector in `model` and records a server-side
/// replacement in `responseModel`; any fallback marker also withholds.
fn fell_back(message: &Value) -> bool {
    message.get("responseModel").is_some()
        && text(message, "responseModel") != text(message, "model")
        || matches!(message.get("fallback_used"), Some(Value::Bool(true)))
        || message
            .get("diagnostics")
            .and_then(Value::as_array)
            .is_some_and(|all| {
                all.iter()
                    .any(|entry| text(entry, "type").is_some_and(|kind| kind.contains("fallback")))
            })
}

/// Every line a strict JSON object and no `error` row. The last run must end
/// in an `agent_end` that will not be retried, followed only by trailer rows
/// and at most one unaborted `agent_settled`, whose final message is an
/// assistant reply that stopped with `stop` and no error. Pi's `StopReason`
/// names `stop` as the only completed outcome.
fn turn(raw: &[u8]) -> Option<Turn> {
    let mut pairs = Vec::new();
    let mut fallback = false;
    let mut last = None;
    let mut settled = false;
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
            fallback |= fell_back(message);
        }
        if kind == "agent_end" {
            settled = false;
            last = matches!(row.get("willRetry"), None | Some(Value::Bool(false))).then_some(row);
        } else if kind == "agent_settled"
            && last.is_some()
            && !settled
            && matches!(row.get("aborted"), Some(Value::Bool(false)))
        {
            settled = true;
        } else if !trailer(&kind, &row) {
            // Anything else after a terminal event, including an aborted or
            // unpaired settle, reopens the stream.
            last = None;
            settled = false;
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
    reply
        .get("content")?
        .as_array()?
        .iter()
        .filter(|part| text(part, "type").as_deref() == Some("text"))
        .try_for_each(|part| text(part, "text").map(drop))?;
    let reply = text(reply, "provider")
        .zip(text(reply, "model"))
        .filter(|(provider, model)| !provider.is_empty() && !model.is_empty());
    Some(Turn {
        reply,
        pairs,
        settled,
        fallback,
    })
}

/// The served `(provider, model)` pair only for a settled completed turn
/// whose final reply names it itself, whose every reporting row, including
/// any retried run, names the same pair, and with no fallback.
pub(crate) fn served_pair(raw: &[u8]) -> Option<(String, String)> {
    let turn = turn(raw)?;
    let pair = turn.reply.filter(|_| turn.settled && !turn.fallback)?;
    turn.pairs
        .iter()
        .all(|(provider, model)| {
            provider.as_deref() == Some(pair.0.as_str())
                && model.as_deref() == Some(pair.1.as_str())
        })
        .then_some(pair)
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

    const SETTLED: &str = r#"{"type":"agent_settled","aborted":false}"#;

    /// One run up to its `agent_end`, before Pi settles the session.
    fn unsettled(start: &str, end: &str, final_message: &str) -> String {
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

    fn stream(start: &str, end: &str, final_message: &str) -> String {
        format!("{}\n{SETTLED}", unsettled(start, end, final_message))
    }

    /// The `pi --mode json` order Pi 1.5.2 writes for one completed prompt:
    /// session header, run events, `agent_end` with `willRetry`, then the
    /// `agent_settled` its print mode forwards before exit.
    #[test]
    fn pi_real_event_order_settles_the_completed_turn() {
        let reply = r#"{"role":"assistant","content":[{"type":"text","text":"done"}],"api":"google-generative-ai","provider":"google","model":"gemini-3-pro","usage":{"input":1,"output":1},"stopReason":"stop","timestamp":1}"#;
        let raw = [
            r#"{"type":"session","version":3,"id":"s1","timestamp":"2026-12-10T00:00:00.000Z","cwd":"/w"}"#.to_owned(),
            r#"{"type":"agent_start"}"#.to_owned(),
            r#"{"type":"turn_start"}"#.to_owned(),
            r#"{"type":"message_start","message":{"role":"user","content":"go","timestamp":1}}"#.to_owned(),
            r#"{"type":"message_end","message":{"role":"user","content":"go","timestamp":1}}"#.to_owned(),
            format!(r#"{{"type":"message_start","message":{reply}}}"#),
            r#"{"type":"message_update","usage":{"input":1,"output":1},"assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"done"}}"#.to_owned(),
            format!(r#"{{"type":"message_end","message":{reply}}}"#),
            format!(r#"{{"type":"turn_end","message":{reply},"toolResults":[]}}"#),
            format!(r#"{{"type":"agent_end","messages":[{{"role":"user","content":"go","timestamp":1}},{reply}],"willRetry":false}}"#),
            SETTLED.to_owned(),
        ]
        .join("\n");
        assert!(turn(raw.as_bytes()).is_some());
        assert_eq!(served_family(raw.as_bytes(), "google"), Some("google"));
        // Cut after agent_end, before settle: complete, but no served pair.
        let cut = raw.rsplit_once('\n').unwrap().0;
        assert!(turn(cut.as_bytes()).is_some());
        assert_eq!(served_pair(cut.as_bytes()), None);
        // Compaction and session metadata between agent_end and settle, and
        // a cache-warmer entry after it, keep the reply.
        let entry = r#"{"type":"entry_appended","entry":{"type":"custom","id":"e1"}}"#;
        let compacted = format!(
            "{cut}\n{{\"type\":\"compaction_start\",\"reason\":\"threshold\"}}\n{{\"type\":\"compaction_end\",\"reason\":\"threshold\",\"aborted\":false,\"willRetry\":false}}\n{entry}\n{{\"type\":\"session_info_changed\",\"name\":\"n\"}}\n{SETTLED}\n{entry}"
        );
        assert!(turn(compacted.as_bytes()).is_some());
        assert!(served_pair(compacted.as_bytes()).is_some());
        let aborted = raw.replace(r#""aborted":false"#, r#""aborted":true"#);
        let unpaired = format!("{SETTLED}\n{}", cut.replace("agent_end", "turn_end"));
        let twice = format!("{raw}\n{SETTLED}");
        // An earlier run's settle cannot certify a later run that was cut.
        let rerun = format!(
            "{raw}\n{}",
            raw.lines().skip(1).take(9).collect::<Vec<_>>().join("\n")
        );
        assert!(turn(rerun.as_bytes()).is_some());
        assert_eq!(served_pair(rerun.as_bytes()), None);
        for (name, raw) in [
            ("aborted", aborted),
            ("unpaired", unpaired),
            ("twice", twice),
        ] {
            assert!(turn(raw.as_bytes()).is_none(), "{name}");
            assert_eq!(served_pair(raw.as_bytes()), None, "{name}");
        }
    }

    /// Pi 1.5.2 order when threshold compaction retries its summarization
    /// call after the final `agent_end`. Ordinary delivery is unaffected
    /// (`providers::bridge_route_tests`). No reply follows the compaction, so
    /// evidence is positive only when the final reply carries its own pair
    /// consistent with every reporting row; otherwise it is withheld.
    #[test]
    fn pi_summarization_retry_keeps_only_the_final_reply_identity() {
        let ok = assistant("google", "gemini-3-pro", "stop");
        let compacted = |final_message: &str, earlier: &str| {
            format!(
                "{}\n{}\n{SETTLED}",
                unsettled(earlier, earlier, final_message),
                [
                    r#"{"type":"compaction_start","reason":"threshold"}"#,
                    r#"{"type":"summarization_retry_scheduled","attempt":1,"maxAttempts":3,"delayMs":2000,"errorMessage":"terminated"}"#,
                    r#"{"type":"summarization_retry_attempt_start","source":"compaction","reason":"threshold"}"#,
                    r#"{"type":"summarization_retry_finished"}"#,
                    r#"{"type":"compaction_end","reason":"threshold","result":{"summary":"s"},"aborted":false,"willRetry":false}"#,
                ]
                .join("\n")
            )
        };
        let raw = compacted(&ok, &ok);
        assert_eq!(
            served_pair(raw.as_bytes()),
            Some(("google".into(), "gemini-3-pro".into()))
        );
        assert_eq!(served_family(raw.as_bytes(), "google"), Some("google"));
        let bare =
            r#"{"role":"assistant","content":[{"type":"text","text":"done"}],"stopReason":"stop"}"#;
        for (name, raw) in [
            ("inherited", compacted(bare, &ok)),
            (
                "inconsistent",
                compacted(&ok, &assistant("openai", "gpt-6-sol", "stop")),
            ),
            (
                "retrying",
                compacted(&ok, &ok).replace(r#""willRetry":false}"#, r#""willRetry":true}"#),
            ),
            (
                "unsettled",
                compacted(&ok, &ok).rsplit_once('\n').unwrap().0.to_owned(),
            ),
        ] {
            assert_eq!(served_pair(raw.as_bytes()), None, "{name}");
        }
    }

    /// The final reply carries its own pair, and a fallback withholds it.
    #[test]
    fn pi_served_pair_refuses_inherited_or_fallback_identity() {
        let ok = assistant("anthropic", "claude-opus-5-5", "stop");
        assert!(served_pair(stream(&ok, &ok, &ok).as_bytes()).is_some());
        let bare =
            r#"{"role":"assistant","content":[{"type":"text","text":"done"}],"stopReason":"stop"}"#;
        let inherited = stream(&ok, &ok, bare);
        assert!(turn(inherited.as_bytes()).is_some());
        assert_eq!(served_pair(inherited.as_bytes()), None);
        let with =
            |extra: &str| ok.replacen(r#""stopReason""#, &format!(r#"{extra},"stopReason""#), 1);
        let same = with(r#""responseModel":"claude-opus-5-5""#);
        assert!(served_pair(stream(&same, &same, &same).as_bytes()).is_some());
        for (name, final_message, earlier) in [
            (
                "response model",
                with(r#""responseModel":"claude-sonnet-5-5""#),
                ok.clone(),
            ),
            (
                "earlier response model",
                ok.clone(),
                with(r#""responseModel":"claude-sonnet-5-5""#),
            ),
            (
                "non-string response model",
                with(r#""responseModel":1"#),
                ok.clone(),
            ),
            ("fallback used", with(r#""fallback_used":true"#), ok.clone()),
            (
                "fallback diagnostic",
                with(r#""diagnostics":[{"type":"anthropic_thread_fallback","timestamp":1}]"#),
                ok.clone(),
            ),
        ] {
            let raw = stream(&earlier, &earlier, &final_message);
            assert!(turn(raw.as_bytes()).is_some(), "{name}");
            assert_eq!(served_pair(raw.as_bytes()), None, "{name}");
            assert_eq!(served_family(raw.as_bytes(), "anthropic"), None, "{name}");
        }
    }

    #[test]
    fn pi_served_pair_requires_one_consistent_completed_turn() {
        let ok = assistant("google", "gemini-3-pro", "stop");
        let good = stream(&ok, &ok, &ok);
        assert!(turn(good.as_bytes()).is_some());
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
        assert!(turn(conflict.as_bytes()).is_some());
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
        assert!(turn(retried.as_bytes()).is_some());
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
            "{}\n{{\"type\":\"compaction_start\"}}\n{{\"type\":\"compaction_end\",\"willRetry\":false}}\n{SETTLED}",
            unsettled(&ok, &ok, &ok)
        );
        assert!(turn(compacted.as_bytes()).is_some());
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
            assert!(turn(raw.as_bytes()).is_none(), "{name}");
            assert_eq!(served_pair(raw.as_bytes()), None, "{name}");
        }
    }
}
