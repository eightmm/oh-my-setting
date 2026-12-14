//! Strict reading of one `pi --mode json` turn for mixed served evidence:
//! the backend/model pair the stream itself reported. Pi is a harness, so its
//! writer family comes from the served backend and model, never the request.
//! Automatic consultation also requires a settled final answer. Ordinary Pi
//! delivery keeps its existing decoder.

use oms_json::Value;

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key)?.as_string()?.to_str_checked()
}

/// The `(api, provider, model)` a message reports; `api` names Pi's adapter.
type Served = (String, String, String);

struct Turn {
    answer: String,
    /// The final reply's own adapter/backend/model, never inherited.
    reply: Option<Served>,
    pairs: Vec<(Option<String>, Option<String>, Option<String>)>,
    /// Pi settled the session, not aborted, after the final `agent_end`.
    settled: bool,
    /// Some message reported another responding model or a fallback.
    fallback: bool,
    reported_reply_model: bool,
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
            let (api, provider, model) = (
                text(message, "api"),
                text(message, "provider"),
                text(message, "model"),
            );
            if message.get("api").is_some() || provider.is_some() || model.is_some() {
                pairs.push((api, provider, model));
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
    let answer = reply
        .get("content")?
        .as_array()?
        .iter()
        .filter(|part| text(part, "type").as_deref() == Some("text"))
        .map(|part| text(part, "text"))
        .collect::<Option<String>>()?;
    let reported_reply_model = text(reply, "responseModel")
        .filter(|model| !model.is_empty())
        .is_some_and(|model| Some(model) == text(reply, "model"));
    let reply = match (
        text(reply, "api"),
        text(reply, "provider"),
        text(reply, "model"),
    ) {
        (Some(api), Some(provider), Some(model))
            if !api.is_empty() && !provider.is_empty() && !model.is_empty() =>
        {
            Some((api, provider, model))
        }
        _ => None,
    };
    Some(Turn {
        answer,
        reply,
        pairs,
        settled,
        fallback,
        reported_reply_model,
    })
}

/// Admit only the final settled reply from the selected backend route.
pub(crate) fn consultation(raw: &[u8], selector: &str) -> Option<String> {
    let turn = turn(raw)?;
    let (_, provider, model) = turn.reply?;
    (turn.settled
        && !turn.fallback
        && !turn.answer.trim().is_empty()
        && selector == format!("{provider}/{model}")
        && turn.pairs.iter().all(|(_, p, m)| {
            p.as_ref().is_none_or(|p| p == &provider) && m.as_ref().is_none_or(|m| m == &model)
        }))
    .then_some(turn.answer)
}

/// The served `(api, provider, model)` only for a settled completed turn
/// whose final reply names it itself, whose every reporting row, including
/// any retried run, names the same triple, with a matching non-empty server
/// model on the final reply and no fallback.
pub(crate) fn served_pair(raw: &[u8]) -> Option<Served> {
    let turn = turn(raw)?;
    let served = turn
        .reply
        .filter(|_| turn.settled && !turn.fallback && turn.reported_reply_model)?;
    turn.pairs
        .iter()
        .all(|(api, provider, model)| {
            api.as_deref() == Some(served.0.as_str())
                && provider.as_deref() == Some(served.1.as_str())
                && model.as_deref() == Some(served.2.as_str())
        })
        .then_some(served)
}

/// Pi adapters whose assistant message can show a backend substitution, and
/// the first-party backend each serves. Pi stamps every message with the
/// routed `model.id`; only these adapters then read the model the server
/// reported as `responseModel` when available. The final reply must carry a
/// non-empty `responseModel` exactly matching `model`; absence withholds evidence.
/// Anchors, `@earendil-works/pi-ai` 1.5.2 `dist/api/`:
/// - `anthropic-messages.js:683-685`: `message_start` `event.message.model`.
/// - `openai-completions.js:346-347`: each chunk's `chunk.model` (the
///   bundled catalog routes `openai` through Responses, so this row needs a
///   configured Completions model).
///
/// No other 1.5.2 adapter sets `responseModel`: `openai-responses.js:120`
/// stamps the route and `openai-responses-shared.js:486`
/// (`finalizeResponse`) never reads `response.model`;
/// `google-generative-ai.js:23` and `google-vertex.js:26` stamp the route;
/// `pi-messages.js:113` only relays an upstream claim. They and any unknown
/// adapter are withheld.
const REPORTING_ADAPTERS: &[(&str, &str)] = &[
    ("anthropic-messages", "anthropic"),
    ("openai-completions", "openai"),
];

/// The served family when the adapter reports the server's model, its
/// backend is the adapter's first-party one, and the model names `expected`.
pub(crate) fn served_family(raw: &[u8], expected: &str) -> Option<&'static str> {
    use oms_command_plan::candidate_review::model_family;
    let (api, provider, model) = served_pair(raw)?;
    let (_, backend) = REPORTING_ADAPTERS
        .iter()
        .find(|(adapter, backend)| *adapter == api && *backend == provider)?;
    model_family(&provider, &model).filter(|family| family == backend && *family == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixture adapter per backend; only the first two report the server model.
    fn api_for(provider: &str) -> &'static str {
        match provider {
            "anthropic" => "anthropic-messages",
            "google" => "google-generative-ai",
            _ => "openai-completions",
        }
    }

    fn assistant(provider: &str, model: &str, stop: &str) -> String {
        reply(api_for(provider), provider, model, stop)
    }

    fn reply(api: &str, provider: &str, model: &str, stop: &str) -> String {
        format!(
            r#"{{"role":"assistant","content":[{{"type":"text","text":"done"}}],"api":"{api}","provider":"{provider}","model":"{model}","responseModel":"{model}","stopReason":"{stop}"}}"#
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
        let reply = r#"{"role":"assistant","content":[{"type":"text","text":"done"}],"api":"anthropic-messages","provider":"anthropic","model":"claude-opus-5-5","responseModel":"claude-opus-5-5","usage":{"input":1,"output":1},"stopReason":"stop","timestamp":1}"#;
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
        assert_eq!(
            served_family(raw.as_bytes(), "anthropic"),
            Some("anthropic")
        );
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
        let ok = assistant("anthropic", "claude-opus-5-5", "stop");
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
            Some((
                "anthropic-messages".into(),
                "anthropic".into(),
                "claude-opus-5-5".into()
            ))
        );
        assert_eq!(
            served_family(raw.as_bytes(), "anthropic"),
            Some("anthropic")
        );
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
        let with = |extra: &str| {
            let bare = ok.replace(r#""responseModel":"claude-opus-5-5","#, "");
            bare.replacen(r#""stopReason""#, &format!(r#"{extra},"stopReason""#), 1)
        };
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
        let ok = assistant("anthropic", "claude-opus-5-5", "stop");
        let good = stream(&ok, &ok, &ok);
        assert!(turn(good.as_bytes()).is_some());
        assert_eq!(
            served_pair(good.as_bytes()),
            Some((
                "anthropic-messages".into(),
                "anthropic".into(),
                "claude-opus-5-5".into()
            ))
        );
        assert_eq!(
            served_family(good.as_bytes(), "anthropic"),
            Some("anthropic")
        );
        assert_eq!(served_family(good.as_bytes(), "openai"), None);

        // A non-first-party backend serving a known model name is unknown.
        let proxy = assistant("exaone", "claude-opus-5-5", "stop");
        let proxied = stream(&proxy, &proxy, &proxy);
        assert!(served_pair(proxied.as_bytes()).is_some());
        assert_eq!(served_family(proxied.as_bytes(), "anthropic"), None);
        // A first-party backend serving another family's model is unknown.
        let crossed = assistant("openai", "claude-opus-5-5", "stop");
        let crossed = stream(&crossed, &crossed, &crossed);
        assert_eq!(served_family(crossed.as_bytes(), "anthropic"), None);
        // An unrecognised model has no family.
        let other = assistant("exaone", "k-exaone_v2.5", "stop");
        let other = stream(&other, &other, &other);
        assert_eq!(served_family(other.as_bytes(), "anthropic"), None);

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

    /// Only an adapter that keeps the server-reported model can show a
    /// backend substitution: Pi 1.5.2's Responses adapters stamp the routed
    /// model and drop `response.model`, so their identity is withheld.
    #[test]
    fn pi_served_family_requires_an_adapter_that_reports_the_server_model() {
        let family = |message: &str, expected: &str| {
            served_family(stream(message, message, message).as_bytes(), expected)
        };
        for (api, provider, model, expected) in [
            (
                "anthropic-messages",
                "anthropic",
                "claude-opus-5-5",
                "anthropic",
            ),
            ("openai-completions", "openai", "gpt-6-sol", "openai"),
        ] {
            let message = reply(api, provider, model, "stop");
            assert_eq!(family(&message, expected), Some(expected), "{api}");
        }
        let bare = r#"{"role":"assistant","content":[{"type":"text","text":"done"}],"provider":"openai","model":"gpt-6-sol","stopReason":"stop"}"#;
        let numeric = bare.replacen(r#""provider""#, r#""api":1,"provider""#, 1);
        for (name, message, expected) in [
            (
                "openai-responses",
                reply("openai-responses", "openai", "gpt-6-sol", "stop"),
                "openai",
            ),
            (
                "openai-codex-responses",
                reply("openai-codex-responses", "openai", "gpt-6-sol", "stop"),
                "openai",
            ),
            (
                "azure-openai-responses",
                reply("azure-openai-responses", "openai", "gpt-6-sol", "stop"),
                "openai",
            ),
            (
                "google-generative-ai",
                reply("google-generative-ai", "google", "gemini-3-pro", "stop"),
                "google",
            ),
            (
                "google-vertex",
                reply("google-vertex", "google", "gemini-3-pro", "stop"),
                "google",
            ),
            (
                "pi-messages relay",
                reply("pi-messages", "anthropic", "claude-opus-5-5", "stop"),
                "anthropic",
            ),
            (
                "unknown adapter",
                reply("future-api", "openai", "gpt-6-sol", "stop"),
                "openai",
            ),
            (
                "adapter of another backend",
                reply("openai-completions", "anthropic", "claude-opus-5-5", "stop"),
                "anthropic",
            ),
            ("no adapter", bare.to_owned(), "openai"),
            ("non-string adapter", numeric, "openai"),
        ] {
            assert_eq!(family(&message, expected), None, "{name}");
        }
        // Every reporting row must name the final reply's adapter.
        let ok = reply("openai-completions", "openai", "gpt-6-sol", "stop");
        let earlier = reply("openai-responses", "openai", "gpt-6-sol", "stop");
        let mixed = stream(&earlier, &earlier, &ok);
        assert!(turn(mixed.as_bytes()).is_some());
        assert_eq!(served_family(mixed.as_bytes(), "openai"), None);
    }

    #[test]
    fn pi_served_family_requires_final_server_model() {
        for (api, provider, model, expected) in [
            (
                "anthropic-messages",
                "anthropic",
                "claude-opus-5-5",
                "anthropic",
            ),
            ("openai-completions", "openai", "gpt-6-sol", "openai"),
        ] {
            let absent = reply(api, provider, model, "stop")
                .replace(&format!(r#""responseModel":"{model}","#), "");
            let reported = absent.replacen(
                r#""stopReason""#,
                &format!(r#""responseModel":"{model}","stopReason""#),
                1,
            );
            let empty = absent.replacen(r#""stopReason""#, r#""responseModel":"","stopReason""#, 1);
            assert_eq!(
                served_family(stream(&reported, &reported, &reported).as_bytes(), expected),
                Some(expected)
            );
            for (name, final_message) in [("absent", &absent), ("empty", &empty)] {
                assert_eq!(
                    served_family(
                        stream(&reported, &reported, final_message).as_bytes(),
                        expected
                    ),
                    None,
                    "{api}: {name}"
                );
            }
        }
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

#[cfg(test)]
mod consultation_tests {
    use super::*;

    #[test]
    fn settled_reply_must_match_granted_backend_and_model() {
        let stream = concat!(
            "{\"type\":\"agent_end\",\"messages\":[{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Answer\"}],\"api\":\"adapter\",\"provider\":\"backend\",\"model\":\"exact\",\"stopReason\":\"stop\"}]}\n",
            "{\"type\":\"agent_settled\",\"aborted\":false}\n",
        );
        let read = |s: &str| consultation(s.as_bytes(), "backend/exact");
        assert_eq!(read(stream).as_deref(), Some("Answer"));
        assert!(read(stream.lines().next().unwrap()).is_none());
        assert!(read(&stream.replace("false", "true")).is_none());
        assert!(read(&stream.replace("backend", "different")).is_none());
        assert!(read(&stream.replace("exact", "different")).is_none());
        assert!(read(&stream.replace("\"model\":", "\"fallback_used\":true,\"model\":")).is_none());
    }
}
