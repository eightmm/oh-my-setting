//! Local A2A 1.0 JSON-RPC bodies. One request per process, no network endpoint.
//! Only the CLI selects a checkout, session or route. Wire IDs confer no authority.
use super::{Args, Context, Output, Path, Result, State, automatic, background, fail, out};
use oms_command_operations::peer_operations::grant_task_id;
use oms_context::rpc::{self, Frame};
use serde_json::{Value, json};
use std::io::{self, IsTerminal, Read};

const MAX_FRAME: usize = 32 * 1024;
type Fault = (i32, &'static str);
const INVALID: Fault = (-32602, "Invalid params");
const MISSING: Fault = (-32001, "Task not found");
const INTERNAL: Fault = (-32603, "Invalid consultation receipt");
const CONTENT: Fault = (-32005, "Expected one text/plain part");

fn only(object: &Value, fields: &[&str]) -> bool {
    object
        .as_object()
        .is_some_and(|o| o.keys().all(|k| fields.contains(&k.as_str())))
}

fn address<'a>(args: &Args, id: &'a Value) -> std::result::Result<(&'a str, &'a str), Fault> {
    let (grant, request) = id.as_str().and_then(|s| s.split_once(':')).ok_or(INVALID)?;
    grant_task_id(grant, request).ok_or(INVALID)?;
    if args.has("grant-id") && args.get("grant-id") != grant {
        return Err(MISSING);
    }
    Ok((grant, request))
}

fn message(args: &mut Args, params: &Value) -> std::result::Result<(), Fault> {
    let config = &params["configuration"];
    let msg = &params["message"];
    if !only(params, &["message", "configuration"])
        || !only(msg, &["role", "messageId", "parts", "contextId"])
        || msg["role"] != "ROLE_USER"
    {
        return Err(INVALID);
    }
    if config.get("pushNotificationConfig").is_some() {
        return Err((-32003, "Push notifications are not supported"));
    }
    if config["returnImmediately"] != true {
        return Err((-32004, "Only returnImmediately=true is supported"));
    }
    if !only(
        config,
        &["returnImmediately", "acceptedOutputModes", "historyLength"],
    ) || config.get("historyLength").is_some_and(|n| n != 0)
    {
        return Err(INVALID);
    }
    let [part] = msg["parts"].as_array().ok_or(CONTENT)?.as_slice() else {
        return Err(CONTENT);
    };
    if !only(part, &["text", "mediaType"])
        || part.get("mediaType").is_some_and(|t| t != "text/plain")
        || config
            .get("acceptedOutputModes")
            .is_some_and(|m| m != &json!(["text/plain"]))
    {
        return Err(CONTENT);
    }
    let prompt = part["text"].as_str().ok_or(CONTENT)?;
    let request = msg["messageId"].as_str().ok_or(INVALID)?;
    if !super::is_background_request_id(request) || request.starts_with(super::MANAGED_PREFIX) {
        return Err(INVALID);
    }
    if prompt.trim().is_empty() || prompt.len() > super::QUESTION_BYTES || prompt.contains('\0') {
        return Err(INVALID);
    }
    if let Some(origin) = msg.get("contextId") {
        let (grant, parent) = address(args, origin)?;
        args.set_value("grant-id", grant);
        args.set_value("follow-up", parent);
    }
    args.set_value("request-id", request);
    args.set_value("prompt", prompt);
    args.set_flag("async");
    Ok(())
}

fn project(method: &str, args: &Args, receipt: &Value) -> std::result::Result<Value, Fault> {
    let grant = receipt["grant_id"].as_str().ok_or(INTERNAL)?;
    let request = receipt["request_id"].as_str().ok_or(INTERNAL)?;
    let id = grant_task_id(grant, request).ok_or(INTERNAL)?;
    let root = receipt["context_request"]
        .as_str()
        .unwrap_or_else(|| args.value("follow-up", request));
    let context = grant_task_id(grant, root).ok_or(INTERNAL)?;
    let status = receipt["status"].as_str().ok_or(INTERNAL)?;
    let state = match status {
        "queued" => "TASK_STATE_SUBMITTED",
        "running" | "cancelling" => "TASK_STATE_WORKING",
        "cancelled" => "TASK_STATE_CANCELED",
        "unknown" | "unsettled" => "TASK_STATE_UNSPECIFIED",
        "done" | "failed" | "timed_out" if method == "CancelTask" => {
            return Err((-32002, "Task cannot be canceled"));
        }
        "done" => "TASK_STATE_COMPLETED",
        "failed" | "timed_out" => "TASK_STATE_FAILED",
        _ => return Err(INTERNAL),
    };
    let mut task = json!({"id":id,"contextId":context,"status":{"state":state}});
    if status == "cancelling" {
        task["status"]["message"] = json!({"role":"ROLE_AGENT","messageId":format!("{id}:cancel"),
            "taskId":id,"contextId":context,"parts":[{"text":"Cancellation requested. Termination is not confirmed."}]});
    }
    if method == "GetTask" && status == "done" {
        let text = receipt["text"].as_str().ok_or(INTERNAL)?;
        task["artifacts"] =
            json!([{"artifactId":id,"parts":[{"text":text,"mediaType":"text/plain"}]}]);
    }
    Ok(if method == "SendMessage" {
        json!({"task":task})
    } else {
        task
    })
}

fn dispatch(
    mut args: Args,
    method: &str,
    params: &Value,
    state: &State,
    repo: &Path,
    ctx: &Context<'_>,
) -> std::result::Result<Value, Fault> {
    let output = match method {
        "SendMessage" => {
            message(&mut args, params)?;
            automatic(&args, state, repo, ctx, None, None, None).map_err(|_| {
                (
                    -32000,
                    "Consultation unavailable. Check --auto-status and grant before retrying",
                )
            })?
        }
        "GetTask" | "CancelTask" => {
            if args.has("to")
                || !only(params, &["id", "historyLength"])
                || params
                    .get("historyLength")
                    .is_some_and(|n| method != "GetTask" || n != 0)
            {
                return Err(INVALID);
            }
            let (grant, request) = address(&args, &params["id"])?;
            args.set_value("request-id", request);
            args.set_flag(if method == "GetTask" {
                "result"
            } else {
                "cancel"
            });
            background::receive(state, repo, &args, ctx, Some(grant)).map_err(|_| MISSING)?
        }
        _ => return Err((-32601, "Method not found")),
    };
    let super::Reply::Receipt(receipt) = output else {
        return Err(INTERNAL);
    };
    project(method, &args, &receipt)
}

pub(super) fn run(args: Args, state: &State, repo: &Path, ctx: &Context<'_>) -> Result<Output> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return fail("pipe one A2A 1.0 JSON-RPC request to --a2a");
    }
    let mut raw = Vec::new();
    stdin
        .lock()
        .take((MAX_FRAME + 1) as u64)
        .read_to_end(&mut raw)?;
    Ok(out(
        match frame(&raw, |method, params| {
            dispatch(args, method, params, state, repo, ctx)
        }) {
            Some(reply) => format!("{reply}\n"),
            None => String::new(),
        },
    ))
}

fn frame(
    raw: &[u8],
    handle: impl FnOnce(&str, &Value) -> std::result::Result<Value, Fault>,
) -> Option<Value> {
    let invalid = || rpc::error(&Value::Null, -32600, "Invalid Request");
    let frame = match rpc::object(raw, MAX_FRAME) {
        Ok(frame) => frame,
        Err(_) if raw.len() <= MAX_FRAME && serde_json::from_slice::<Value>(raw).is_ok() => {
            return Some(invalid());
        }
        Err(_) => return Some(rpc::error(&Value::Null, -32700, "Parse error")),
    };
    let Ok(Frame::Call(method, id, params)) = rpc::classify(&frame, false) else {
        return Some(invalid());
    };
    let id = id?;
    if !only(&frame, &["jsonrpc", "id", "method", "params"]) {
        return Some(invalid());
    }
    Some(match handle(method, params) {
        Ok(result) => rpc::response(id, result),
        Err((code, message)) => rpc::error(id, code, message),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_unbounded_ambiguous_and_unsupported_requests_before_dispatch() {
        let reject = |raw: &[u8]| frame(raw, |_, _| panic!("unexpected dispatch"));
        let call = br#"{"jsonrpc":"2.0","id":0,"method":"SendMessage"}"#;
        assert!(reject(br#"{"jsonrpc":"2.0","method":"SendMessage"}"#).is_none());
        for raw in [
            &br#"{"jsonrpc":"1.0","id":1,"method":"GetTask"}"#[..],
            br#"{"jsonrpc":"2.0","id":1,"id":2,"method":"CancelTask"}"#,
            br#"{"jsonrpc":"2.0","id":1,"method":"GetTask","params":{"id":"a","id":"b"}}"#,
            br#"[]"#,
        ] {
            assert_eq!(reject(raw).unwrap()["error"]["code"], -32600);
        }
        assert_eq!(
            reject(&[call.as_slice(), call].concat()).unwrap()["error"]["code"],
            -32700
        );
        assert_eq!(
            reject(&[call.as_slice(), &vec![b' '; MAX_FRAME]].concat()).unwrap()["error"]["code"],
            -32700
        );

        let sample: Value =
            serde_json::from_str(include_str!("../../tests/hello-world-v1.json")).unwrap();
        let params = &sample["send"]["request"]["params"];
        let mut args = Args::default();
        message(&mut args, params).unwrap();
        assert_eq!(args.get("prompt"), "Hi there");
        for (path, value) in [
            ("/message/role", json!("ROLE_AGENT")),
            ("/message/messageId", json!("mwc_reserved")),
            ("/message/messageId", json!("-invalid")),
            (
                "/message/parts/0/mediaType",
                json!("application/octet-stream"),
            ),
            ("/configuration/returnImmediately", Value::Null),
            ("/configuration/acceptedOutputModes", json!(["text/html"])),
        ] {
            let mut bad = params.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(message(&mut Args::default(), &bad).is_err());
        }
    }

    #[test]
    fn failure_interruption_and_cancellation_are_distinct() {
        for (status, state) in [
            ("queued", "SUBMITTED"),
            ("cancelling", "WORKING"),
            ("cancelled", "CANCELED"),
            ("unknown", "UNSPECIFIED"),
            ("unsettled", "UNSPECIFIED"),
            ("failed", "FAILED"),
            ("timed_out", "FAILED"),
        ] {
            let row = json!({"grant_id":format!("grant_{}","0".repeat(32)),"request_id":"a","status":status,"text":"not a result"});
            let task = project("GetTask", &Args::default(), &row).unwrap();
            assert_eq!(task["status"]["state"], format!("TASK_STATE_{state}"));
            assert!(task.get("artifacts").is_none());
            assert_eq!(
                task["status"]["message"].is_object(),
                status == "cancelling"
            );
        }
    }
}
