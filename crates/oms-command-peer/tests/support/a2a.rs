//! In-process A2A 1.0 client for a frozen HelloWorld exchange. The only peer
//! is a bounded fixture. No socket, resolver, file fetch or credential source.
use oms_context::rpc::{self, Frame};
use serde_json::{Value, json};
use std::time::Instant;

const BOUND: usize = 16 * 1024;
pub const PIN: &str = "https://reference.invalid/rpc";

pub fn fixture() -> Value {
    rpc::object(include_bytes!("../hello-world-v1.json"), BOUND).unwrap()
}

fn text(content: &Value) -> Option<&str> {
    let [part] = content["parts"].as_array()?.as_slice() else {
        return None;
    };
    let fields = part.as_object()?;
    if fields
        .keys()
        .any(|k| !matches!(k.as_str(), "mediaType" | "text"))
        || fields.get("mediaType").is_some_and(|v| v != "text/plain")
    {
        return None;
    }
    part["text"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= BOUND)
}

#[derive(Debug, PartialEq)]
pub enum Reply<'a> {
    Pending,
    Waiting,
    Completed(Option<&'a str>),
    Failed,
    Cancelled,
    RpcError(i64),
}

pub struct Client<'a> {
    operation: &'a str,
    deadline: Instant,
    calls: u64,
    task: Option<(&'a str, &'a str)>,
}

impl<'a> Client<'a> {
    pub fn discover(
        operation: &'a str,
        deadline: Instant,
        status: u16,
        card: &Value,
    ) -> Option<Self> {
        let [skill] = card["skills"].as_array()?.as_slice() else {
            return None;
        };
        let caps = card["capabilities"].as_object()?;
        if status != 200
            || operation.is_empty()
            || card["supportedInterfaces"]
                != json!([{"url":PIN,"protocolBinding":"JSONRPC","protocolVersion":"1.0"}])
            || caps.contains_key("extensions")
            || card.get("securityRequirements").is_some()
            || card.get("securitySchemes").is_some()
            || skill["id"] != "echo_bot"
            || skill.get("securityRequirements").is_some()
            || ["inputModes", "outputModes"]
                .iter()
                .any(|k| skill[*k] != json!(["text/plain"]))
        {
            return None;
        }
        Some(Self {
            operation,
            deadline,
            calls: 0,
            task: None,
        })
    }

    // An absent, late, malformed or foreign reply never licenses another send.
    pub fn exchange(
        &mut self,
        now: Instant,
        operation: &str,
        method: &str,
        call: &'a Value,
    ) -> Option<Reply<'a>> {
        if now >= self.deadline || operation != self.operation {
            return None;
        }
        let params = match method {
            "SendMessage" if self.calls == 0 => json!({"message":{
                "messageId":operation,"role":"ROLE_USER","parts":[{"text":"Hi there","mediaType":"text/plain"}]
            }}),
            "GetTask" => json!({"id":self.task?.0,"historyLength":0}),
            "CancelTask" => json!({"id":self.task?.0}),
            _ => return None,
        };
        self.calls += 1;
        if call["request"] != rpc::request(self.calls, method, params) {
            return None;
        }
        let Frame::Reply(id, result) = rpc::classify(&call["response"], false).ok()? else {
            return None;
        };
        if id != self.calls {
            return None;
        }
        let result = match result {
            Ok(value) => value,
            Err(error) => return Some(Reply::RpcError(error["code"].as_i64()?)),
        };
        let task = if method == "SendMessage" {
            match (result.get("task"), result.get("message")) {
                (Some(task), None) => task,
                (None, Some(message))
                    if message["role"] == "ROLE_AGENT" && message["messageId"].is_string() =>
                {
                    return Some(Reply::Completed(Some(text(message)?)));
                }
                _ => return None,
            }
        } else {
            result
        };
        let key = (task["id"].as_str()?, task["contextId"].as_str()?);
        if key.0.is_empty() || key.1.is_empty() || self.task.is_some_and(|previous| previous != key)
        {
            return None;
        }
        self.task = Some(key);
        Some(match task["status"]["state"].as_str()? {
            "TASK_STATE_SUBMITTED" | "TASK_STATE_WORKING" => Reply::Pending,
            "TASK_STATE_INPUT_REQUIRED" | "TASK_STATE_AUTH_REQUIRED" => Reply::Waiting,
            "TASK_STATE_CANCELED" => Reply::Cancelled,
            "TASK_STATE_FAILED" | "TASK_STATE_REJECTED" => Reply::Failed,
            "TASK_STATE_COMPLETED" => Reply::Completed(match task.get("artifacts") {
                None => None,
                Some(artifacts) => match artifacts.as_array()?.as_slice() {
                    [] => None,
                    [artifact] if artifact["artifactId"].is_string() => Some(text(artifact)?),
                    _ => return None,
                },
            }),
            _ => return None,
        })
    }
}
