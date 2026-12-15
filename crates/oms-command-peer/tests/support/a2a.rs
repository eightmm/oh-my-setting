//! A2A 1.0.1 JSON-RPC contract for the in-process HelloWorld reference.
//! No socket, resolver, file fetch or credential source.
use oms_context::rpc::{self, Frame};
use serde_json::{Value, json};
use std::time::Instant;

const BOUND: usize = 16 * 1024;
pub const PIN: &str = "https://reference.invalid/rpc";

pub fn fixture() -> Value {
    rpc::object(include_bytes!("../hello-world-v1.json"), BOUND).unwrap()
}

fn present(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn text(content: &Value) -> Option<&str> {
    let [part] = content["parts"].as_array()?.as_slice() else {
        return None;
    };
    let fields = part.as_object()?;
    if content.get("extensions").is_some()
        || fields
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
    Unknown,
}

pub struct Client<'a> {
    binding: (&'a str, &'a str),
    deadline: Instant,
    calls: u64,
    task: Option<(String, String)>,
    terminal: Option<String>,
}

impl<'a> Client<'a> {
    pub fn discover(
        binding: (&'a str, &'a str),
        deadline: Instant,
        status: u16,
        card: &Value,
    ) -> Option<Self> {
        let [skill] = card["skills"].as_array()?.as_slice() else {
            return None;
        };
        let caps = card["capabilities"].as_object()?;
        let tags = skill["tags"].as_array()?;
        if status != 200
            || binding.0.is_empty()
            || binding.1.is_empty()
            || card["supportedInterfaces"]
                != json!([{"url":PIN,"protocolBinding":"JSONRPC","protocolVersion":"1.0"}])
            || caps.contains_key("extensions")
            || ["streaming", "pushNotifications", "extendedAgentCard"]
                .iter()
                .any(|k| caps.get(*k).is_some_and(|v| !v.is_boolean()))
            || card.get("securityRequirements").is_some()
            || card.get("securitySchemes").is_some()
            || skill["id"] != "echo_bot"
            || skill.get("securityRequirements").is_some()
            || ![
                &card["version"],
                &card["name"],
                &card["description"],
                &skill["name"],
                &skill["description"],
            ]
            .into_iter()
            .all(present)
            || tags.is_empty()
            || !tags.iter().all(present)
            || ["defaultInputModes", "defaultOutputModes"]
                .iter()
                .any(|k| card[*k] != json!(["text/plain"]))
            || ["inputModes", "outputModes"]
                .iter()
                .any(|k| skill.get(*k).is_some_and(|v| v != &json!(["text/plain"])))
        {
            return None;
        }
        Some(Self {
            binding,
            deadline,
            calls: 0,
            task: None,
            terminal: None,
        })
    }

    // None means no request was issued. A lost response consumes the send;
    // only a previously bound task can subsequently be queried or cancelled.
    pub fn exchange<'r>(
        &mut self,
        now: Instant,
        binding: (&str, &str),
        method: &str,
        call: &'r Value,
    ) -> Option<Reply<'r>> {
        if now >= self.deadline || binding != self.binding {
            return None;
        }
        let params = match method {
            "SendMessage" if self.calls == 0 => json!({
                "message": {"messageId":binding.1,"role":"ROLE_USER","parts":[{"text":"Hi there","mediaType":"text/plain"}]},
                "configuration":{"returnImmediately":true,"acceptedOutputModes":["text/plain"],"historyLength":0}
            }),
            "GetTask" => json!({"id":self.task.as_ref()?.0,"historyLength":0}),
            "CancelTask" => json!({"id":self.task.as_ref()?.0}),
            _ => return None,
        };
        let id = self.calls.checked_add(1)?;
        let headers = call["headers"].as_object()?;
        let contains = |name: &str, value: &str| {
            headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case(name) && v == value)
        };
        if headers.len() != 2
            || !contains("A2A-Version", "1.0")
            || !contains("Content-Type", "application/json")
            || call["request"] != rpc::request(id, method, params)
        {
            return None;
        }
        self.calls = id;
        Some(
            self.accept(method, &call["response"])
                .unwrap_or(Reply::Unknown),
        )
    }

    fn accept<'r>(&mut self, method: &str, response: &'r Value) -> Option<Reply<'r>> {
        let Frame::Reply(id, result) = rpc::classify(response, false).ok()? else {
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
                    if message["role"] == "ROLE_AGENT"
                        && present(&message["messageId"])
                        && present(&message["contextId"])
                        && message.get("taskId").is_none() =>
                {
                    return Some(Reply::Completed(Some(text(message)?)));
                }
                _ => return None,
            }
        } else {
            result
        };
        let key = (task["id"].as_str()?, task["contextId"].as_str()?);
        let state = task["status"]["state"].as_str()?;
        let message = &task["status"]["message"];
        if key.0.is_empty()
            || key.1.is_empty()
            || message.get("taskId").is_some_and(|v| v != key.0)
            || message.get("contextId").is_some_and(|v| v != key.1)
            || (method != "CancelTask" && task.get("history").is_some_and(|v| v != &json!([])))
            || self
                .task
                .as_ref()
                .is_some_and(|(id, context)| (id.as_str(), context.as_str()) != key)
            || self
                .terminal
                .as_deref()
                .is_some_and(|previous| previous != state)
        {
            return None;
        }
        let reply = match state {
            "TASK_STATE_SUBMITTED" | "TASK_STATE_WORKING" => Reply::Pending,
            "TASK_STATE_INPUT_REQUIRED" | "TASK_STATE_AUTH_REQUIRED" => Reply::Waiting,
            "TASK_STATE_CANCELED" => Reply::Cancelled,
            "TASK_STATE_FAILED" | "TASK_STATE_REJECTED" => Reply::Failed,
            "TASK_STATE_COMPLETED" => Reply::Completed(match task.get("artifacts") {
                None => None,
                Some(artifacts) => match artifacts.as_array()?.as_slice() {
                    [] => None,
                    [artifact] if present(&artifact["artifactId"]) => Some(text(artifact)?),
                    _ => return None,
                },
            }),
            _ => return None,
        };
        self.task
            .get_or_insert_with(|| (key.0.into(), key.1.into()));
        if !matches!(reply, Reply::Waiting | Reply::Pending) {
            self.terminal.get_or_insert_with(|| state.into());
        }
        Some(reply)
    }
}

/// Optional raw ASGI exchange. Never execute a provider or resolve a card URL.
pub fn capture() -> Value {
    use std::io::Read;
    let path = std::env::var_os("OMS_A2A_CAPTURE").expect("absolute capture path");
    assert!(std::path::Path::new(&path).is_absolute());
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .unwrap()
        .take(BOUND as u64 + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    let mut wire = rpc::object(&bytes, BOUND).unwrap();
    let sample = fixture();
    assert_eq!(
        wire["card"]["supportedInterfaces"],
        sample["card"]["supportedInterfaces"]
    );
    assert_eq!(wire["send"]["request"], sample["send"]["request"]);
    wire["card"]["supportedInterfaces"][0]["url"] = PIN.into();
    wire
}
