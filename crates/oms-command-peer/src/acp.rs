//! Agent Client Protocol v1 client for one stdio session and one prompt turn.
//!
//! Process-free state machine: supervisor output events in, newline-delimited
//! JSON-RPC 2.0 frames out. The host owns the child, its deadline, the
//! cancellation grace and cleanup. Wire contract (stable v1 only):
//! <https://agentclientprotocol.com/protocol/v1/initialization>,
//! `session-setup`, `prompt-turn`, `tool-calls`, `transports`, `schema`.
//! Agent-written titles, labels and tool results never grant authority or
//! success; only the `session/prompt` response's `stopReason` ends a turn.
use crate::{Error, Result};
use oms_supervisor::process::{OutputEvent, OutputStream};
use serde_json::{Value, json};
use std::path::Path;

/// Providers whose installed CLI was traced as a native ACP v1 agent.
pub fn verified_agent(provider: &str) -> bool {
    provider == "antigravity"
}

/// Arguments after the agent binary. Never `--dangerously-skip-permissions`.
pub const AGENT_ARGS: [&str; 4] = ["acp", "--stdio", "--sandbox", "--disable-telemetry"];
/// Largest agent-to-client line, including tool results streamed as updates.
pub const MAX_INBOUND_FRAME: usize = 8 * 1024 * 1024;
/// Largest client-to-agent frame; the prompt frame dominates.
pub const MAX_OUTBOUND_FRAME: usize = 8 * 1024 * 1024;
const MAX_SESSION_ID: usize = 256;
// Envelope of the prompt frame around the encoded prompt and session id.
// A non-control session ID can still consist entirely of quotes or backslashes.
const PROMPT_FRAME_OVERHEAD: usize = 256 + 2 * MAX_SESSION_ID;
const MAX_JUNK_LINES: usize = 64;
const MAX_AGENT_TEXT: usize = 200;

/// Only the provider launch path lends this; it is not a channel credential.
pub struct LaunchBinding<'a> {
    pub(crate) pending: &'a crate::usage::Pending,
    pub(crate) attempt: &'a crate::process::PhysicalAttempt<'a>,
}
impl LaunchBinding<'_> {
    pub fn attempt(&self) -> &crate::process::PhysicalAttempt<'_> {
        self.attempt
    }
    pub fn identity(&self) -> &oms_command_telemetry::store::usage::Identity {
        &self.pending.receipt.identity
    }
    /// Requalifies the registered physical call immediately before spawn.
    pub fn check(
        &self,
        executor: &dyn crate::process::Executor,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<()> {
        self.pending.qualify(self.attempt, executor, stop)
    }
}

/// The prompt must travel as one UTF-8 text block inside one bounded frame.
pub fn check_prompt(prompt: &[u8]) -> Result<&str> {
    let text = std::str::from_utf8(prompt)
        .map_err(|_| Error::new(2, "ACP transport prompt must be UTF-8"))?;
    let encoded = serde_json::to_vec(text).map_err(|_| Error::new(2, "ACP prompt encoding"))?;
    if encoded.len() + PROMPT_FRAME_OVERHEAD > MAX_OUTBOUND_FRAME {
        return Err(Error::new(
            2,
            "ACP transport prompt exceeds its frame bound",
        ));
    }
    Ok(text)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}
impl StopReason {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "end_turn" => Self::EndTurn,
            "max_tokens" => Self::MaxTokens,
            "max_turn_requests" => Self::MaxTurnRequests,
            "refusal" => Self::Refusal,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Terminal {
    /// The `session/prompt` response carried this stop reason.
    Stopped(StopReason),
    /// Negotiation or a request failed; the agent kept the protocol.
    Failed(String),
    /// The agent broke the protocol; nothing after it is trusted.
    Violation(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Created,
    Initializing,
    CreatingSession,
    Prompting,
    Finished,
}

pub struct Client {
    cwd: String,
    prompt: Option<String>,
    max_answer: usize,
    phase: Phase,
    generation: u64,
    sequence: u64,
    line_start: u64,
    reply_from: u64,
    buffer: Vec<u8>,
    outstanding: Option<u64>,
    session: Option<String>,
    answer: String,
    terminal: Option<Terminal>,
    cancel_requested: bool,
    cancel_sent: bool,
    junk: usize,
    late_updates: usize,
    rejected: usize,
    agent: Option<String>,
    out: Vec<Vec<u8>>,
}

const INITIALIZE: u64 = 0;
const SESSION_NEW: u64 = 1;
const SESSION_PROMPT: u64 = 2;

fn bounded(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_AGENT_TEXT)
        .collect()
}

impl Client {
    pub fn new(cwd: &Path, prompt: &[u8], max_answer: usize) -> Result<Self> {
        let prompt = check_prompt(prompt)?.to_owned();
        let cwd = cwd
            .is_absolute()
            .then(|| cwd.to_str())
            .flatten()
            .ok_or_else(|| Error::new(2, "ACP session cwd must be an absolute UTF-8 path"))?
            .to_owned();
        Ok(Self {
            cwd,
            prompt: Some(prompt),
            max_answer,
            phase: Phase::Created,
            generation: 0,
            sequence: 0,
            line_start: 0,
            reply_from: 1,
            buffer: Vec::new(),
            outstanding: None,
            session: None,
            answer: String::new(),
            terminal: None,
            cancel_requested: false,
            cancel_sent: false,
            junk: 0,
            late_updates: 0,
            rejected: 0,
            agent: None,
            out: Vec::new(),
        })
    }

    /// Binds the supervisor duplex generation and returns the `initialize` frame.
    pub fn start(&mut self, generation: u64) -> Result<Vec<Vec<u8>>> {
        if self.phase != Phase::Created {
            return Err(Error::new(75, "ACP client already started"));
        }
        self.generation = generation;
        self.phase = Phase::Initializing;
        // Omitted capabilities are unsupported; fs and terminal are stated
        // false and no other client capability is advertised.
        self.request(
            INITIALIZE,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": {"readTextFile": false, "writeTextFile": false},
                    "terminal": false
                },
                "clientInfo": {"name": "oms", "version": env!("CARGO_PKG_VERSION")}
            }),
        )?;
        Ok(std::mem::take(&mut self.out))
    }

    /// `next_sequence` is the first event not yet captured by the supervisor.
    /// A reply to a newly emitted request cannot already be in that backlog.
    /// On a protocol violation the host must stop the child.
    pub fn receive(&mut self, event: &OutputEvent, next_sequence: u64) -> Result<Vec<Vec<u8>>> {
        if let Some(Terminal::Violation(message)) = &self.terminal {
            return Err(Error::new(75, message.clone()));
        }
        if self.phase == Phase::Created
            || event.generation != self.generation
            || event.sequence != self.sequence.wrapping_add(1)
        {
            return self.violate("ACP output gap or foreign connection generation");
        }
        self.sequence = event.sequence;
        if event.stream == OutputStream::Stderr {
            return Ok(Vec::new());
        }
        let reply_from = next_sequence.max(event.sequence.saturating_add(1));
        for &byte in &event.bytes {
            if byte == b'\n' {
                let line = std::mem::take(&mut self.buffer);
                if let Err(error) = self.line(&line, reply_from) {
                    self.out.clear();
                    return Err(error);
                }
            } else if self.buffer.len() >= MAX_INBOUND_FRAME {
                return self.violate("ACP frame exceeds its bound");
            } else {
                if self.buffer.is_empty() {
                    self.line_start = event.sequence;
                }
                self.buffer.push(byte);
            }
        }
        Ok(std::mem::take(&mut self.out))
    }

    /// Requests cancellation. Permission requests are answered on receipt, so
    /// none is ever pending here. Sending cancel proves nothing; only the
    /// prompt response or the host's cleanup ends the turn.
    pub fn cancel(&mut self) -> Vec<Vec<u8>> {
        if self.phase == Phase::Finished {
            return Vec::new();
        }
        self.cancel_requested = true;
        if self.phase == Phase::Prompting {
            self.send_cancel();
        } else {
            // The outstanding setup response may still arrive and is ignored.
            self.phase = Phase::Finished;
            self.terminal = Some(Terminal::Failed(
                "ACP turn cancelled before its prompt was sent".into(),
            ));
        }
        std::mem::take(&mut self.out)
    }

    /// True once no further client request will be sent; the host may close
    /// stdin, which with process termination is the stdio shutdown.
    pub fn finished(&self) -> bool {
        self.phase == Phase::Finished
    }
    /// Whether this client has sent `session/cancel` (by request or because
    /// a permission request offered no rejection).
    pub fn cancel_sent(&self) -> bool {
        self.cancel_sent
    }
    /// Whether a turn is in flight whose response is worth a cancel grace.
    pub fn prompting(&self) -> bool {
        self.phase == Phase::Prompting
    }
    pub fn violated(&self) -> bool {
        matches!(self.terminal, Some(Terminal::Violation(_)))
    }
    pub fn terminal(&self) -> Option<&Terminal> {
        self.terminal.as_ref()
    }
    /// The answer only for an uncancelled `end_turn` with no partial frame.
    pub fn answer(&self) -> Option<&str> {
        (self.terminal == Some(Terminal::Stopped(StopReason::EndTurn))
            && !self.cancel_requested
            && self.buffer.is_empty())
        .then_some(self.answer.as_str())
    }

    /// Code-owned description of a non-success, plus bounded agent text.
    pub fn diagnostic(&self) -> String {
        let mut parts = Vec::new();
        parts.push(match &self.terminal {
            None => "no terminal prompt response".to_owned(),
            Some(Terminal::Stopped(StopReason::EndTurn)) if self.cancel_requested => {
                "end_turn raced client cancellation".to_owned()
            }
            Some(Terminal::Stopped(StopReason::EndTurn)) if !self.buffer.is_empty() => {
                "partial frame after end_turn".to_owned()
            }
            Some(Terminal::Stopped(reason)) => format!("stop_reason={}", reason.name()),
            Some(Terminal::Failed(message) | Terminal::Violation(message)) => message.clone(),
        });
        if self.cancel_sent {
            parts.push("session/cancel sent".into());
        }
        if self.rejected > 0 {
            parts.push(format!("permission rejected x{}", self.rejected));
        }
        if self.junk > 0 {
            parts.push(format!("ignored {} non-protocol stdout line(s)", self.junk));
        }
        if self.late_updates > 0 {
            parts.push(format!("ignored {} late update(s)", self.late_updates));
        }
        if let Some(agent) = &self.agent {
            parts.push(format!("agent={agent}"));
        }
        format!("ACP: {}", parts.join("; "))
    }

    fn violate<T>(&mut self, message: &str) -> Result<T> {
        self.phase = Phase::Finished;
        self.out.clear();
        self.terminal = Some(Terminal::Violation(message.to_owned()));
        Err(Error::new(75, message))
    }
    fn finish(&mut self, terminal: Terminal) {
        self.phase = Phase::Finished;
        self.outstanding = None;
        self.terminal = Some(terminal);
    }
    fn emit(&mut self, value: &Value) -> Result<()> {
        let mut frame = serde_json::to_vec(value).map_err(|_| Error::new(75, "ACP encoding"))?;
        if frame.len() >= MAX_OUTBOUND_FRAME {
            return Err(Error::new(75, "ACP outbound frame exceeds its bound"));
        }
        frame.push(b'\n');
        self.out.push(frame);
        Ok(())
    }
    fn request(&mut self, id: u64, method: &str, params: Value) -> Result<()> {
        self.outstanding = Some(id);
        self.emit(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
    }
    fn respond(&mut self, id: &Value, result: Value) -> Result<()> {
        self.emit(&json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
    fn send_cancel(&mut self) {
        if self.cancel_sent {
            return;
        }
        if let Some(session) = self.session.clone()
            && self
                .emit(&json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": session}}))
                .is_ok()
        {
            self.cancel_sent = true;
        }
    }

    fn line(&mut self, raw: &[u8], reply_from: u64) -> Result<()> {
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        if raw.iter().all(u8::is_ascii_whitespace) {
            return Ok(());
        }
        // Tolerate bounded plain-text logs, but never skip a damaged object
        // that could have contained part of the answer or a permission request.
        let Ok(value) = serde_json::from_slice::<Value>(raw) else {
            if raw.trim_ascii_start().starts_with(b"{") || std::str::from_utf8(raw).is_err() {
                return self.violate("malformed ACP frame");
            }
            self.junk += 1;
            if self.junk > MAX_JUNK_LINES {
                return self.violate("too many non-protocol ACP stdout lines");
            }
            return Ok(());
        };
        let Some(frame) = value.as_object() else {
            return self.violate("ACP frame is not a JSON-RPC object");
        };
        if frame.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return self.violate("ACP frame is not JSON-RPC 2.0");
        }
        let params = frame.get("params").unwrap_or(&Value::Null);
        match (frame.get("method"), frame.get("id")) {
            (Some(Value::String(method)), Some(id @ (Value::String(_) | Value::Number(_)))) => {
                self.agent_request(method, id, params)
            }
            (Some(Value::String(method)), None) => self.notification(method, params),
            (None, Some(Value::Number(id))) => {
                if self.line_start < self.reply_from {
                    return self.violate("ACP response preceded its request");
                }
                self.reply_from = reply_from;
                match (frame.get("result"), frame.get("error")) {
                    (Some(result), None) => self.response(id.as_u64(), Ok(result)),
                    (None, Some(error)) => self.response(id.as_u64(), Err(error)),
                    _ => self.violate("ACP response needs exactly one of result or error"),
                }
            }
            _ => self.violate("unexpected ACP frame shape"),
        }
    }

    fn own_session(&mut self, params: &Value) -> Result<()> {
        let id = params.get("sessionId").and_then(Value::as_str);
        if self.session.is_none() || id != self.session.as_deref() {
            return self.violate("ACP frame names a foreign session");
        }
        Ok(())
    }

    fn agent_request(&mut self, method: &str, id: &Value, params: &Value) -> Result<()> {
        if method != "session/request_permission" {
            // fs/* and terminal/* were advertised unsupported; nothing else exists.
            return self.emit(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": "Method not found"}
            }));
        }
        self.own_session(params)?;
        if self.phase != Phase::Prompting
            || self.cancel_requested
            || self.line_start < self.reply_from
        {
            return self.respond(id, json!({"outcome": {"outcome": "cancelled"}}));
        }
        let Some(options) = params.get("options").and_then(Value::as_array) else {
            return self.violate("ACP permission request without options");
        };
        let reject = options.iter().find_map(|option| {
            (option.get("kind").and_then(Value::as_str) == Some("reject_once"))
                .then(|| option.get("optionId").and_then(Value::as_str))
                .flatten()
        });
        // An ambiguous option ID could also select an allow decision.
        if let Some(option) = reject
            && !option.trim().is_empty()
            && options
                .iter()
                .filter(|entry| entry["optionId"] == option)
                .count()
                == 1
        {
            self.rejected += 1;
            return self.respond(
                id,
                json!({"outcome": {"outcome": "selected", "optionId": option}}),
            );
        }
        // No offered rejection: never widen to an allow option; cancel the turn.
        self.cancel_requested = true;
        self.send_cancel();
        self.respond(id, json!({"outcome": {"outcome": "cancelled"}}))
    }

    fn notification(&mut self, method: &str, params: &Value) -> Result<()> {
        if method != "session/update" {
            return Ok(());
        }
        if self.phase == Phase::CreatingSession {
            // Updates may precede the session/new response; no prompt exists yet.
            return Ok(());
        }
        self.own_session(params)?;
        if self.phase != Phase::Prompting || self.line_start < self.reply_from {
            self.late_updates += 1;
            return Ok(());
        }
        let update = params.get("update").unwrap_or(&Value::Null);
        if update.get("sessionUpdate").and_then(Value::as_str) != Some("agent_message_chunk") {
            return Ok(());
        }
        let content = update.get("content").unwrap_or(&Value::Null);
        if content.get("type").and_then(Value::as_str) != Some("text") {
            return Ok(());
        }
        let Some(text) = content.get("text").and_then(Value::as_str) else {
            return self.violate("ACP text chunk without text");
        };
        if self.answer.len() + text.len() > self.max_answer {
            return self.violate("ACP answer exceeds its capture bound");
        }
        self.answer.push_str(text);
        Ok(())
    }

    fn response(
        &mut self,
        id: Option<u64>,
        outcome: std::result::Result<&Value, &Value>,
    ) -> Result<()> {
        if id.is_none() || id != self.outstanding {
            return self.violate("unexpected or duplicate ACP response");
        }
        self.outstanding = None;
        if self.phase == Phase::Finished {
            return Ok(());
        }
        let method = match self.phase {
            Phase::Initializing => "initialize",
            Phase::CreatingSession => "session/new",
            _ => "session/prompt",
        };
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                let message = error.get("message").and_then(Value::as_str).unwrap_or("");
                self.finish(Terminal::Failed(format!(
                    "{method} failed: code={code} {}",
                    bounded(message)
                )));
                return Ok(());
            }
        };
        match self.phase {
            Phase::Initializing => {
                if let Some(info) = result.get("agentInfo") {
                    let field = |key| info.get(key).and_then(Value::as_str).map(bounded);
                    self.agent = field("name").map(|name| match field("version") {
                        Some(version) => format!("{name}/{version}"),
                        None => name,
                    });
                }
                if result.get("protocolVersion").and_then(Value::as_u64) != Some(1) {
                    self.finish(Terminal::Failed(
                        "agent did not agree to ACP protocol version 1; no prompt sent".into(),
                    ));
                    return Ok(());
                }
                self.phase = Phase::CreatingSession;
                let cwd = self.cwd.clone();
                self.request(
                    SESSION_NEW,
                    "session/new",
                    json!({"cwd": cwd, "mcpServers": []}),
                )
            }
            Phase::CreatingSession => {
                let session = result
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .filter(|id| {
                        !id.is_empty()
                            && id.len() <= MAX_SESSION_ID
                            && !id.chars().any(char::is_control)
                    });
                let Some(session) = session else {
                    return self.violate("session/new returned no usable sessionId");
                };
                self.session = Some(session.to_owned());
                self.phase = Phase::Prompting;
                let prompt = self.prompt.take().unwrap_or_default();
                self.request(
                    SESSION_PROMPT,
                    "session/prompt",
                    json!({"sessionId": session, "prompt": [{"type": "text", "text": prompt}]}),
                )
            }
            Phase::Prompting => {
                match result
                    .get("stopReason")
                    .and_then(Value::as_str)
                    .and_then(StopReason::parse)
                {
                    Some(reason) => self.finish(Terminal::Stopped(reason)),
                    None => return self.violate("session/prompt returned no known stopReason"),
                }
                Ok(())
            }
            Phase::Created | Phase::Finished => self.violate("unexpected ACP response"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: &str = "sess-1";
    const GENERATION: u64 = 7;

    struct Wire {
        client: Client,
        sequence: u64,
    }
    impl Wire {
        fn new() -> (Self, Vec<Value>) {
            let mut client =
                Client::new(Path::new("/work/tree"), b"Review the plan", 1024).unwrap();
            let frames = client.start(GENERATION).unwrap();
            (
                Self {
                    client,
                    sequence: 0,
                },
                decode(frames),
            )
        }
        fn event(&mut self, stream: OutputStream, bytes: &[u8]) -> Result<Vec<Value>> {
            self.sequence += 1;
            self.client
                .receive(
                    &OutputEvent {
                        generation: GENERATION,
                        sequence: self.sequence,
                        stream,
                        bytes: bytes.to_vec(),
                    },
                    self.sequence + 1,
                )
                .map(decode)
        }
        fn send(&mut self, value: Value) -> Result<Vec<Value>> {
            let mut bytes = serde_json::to_vec(&value).unwrap();
            bytes.push(b'\n');
            self.event(OutputStream::Stdout, &bytes)
        }
        /// Drives initialize and session/new; returns the prompt request.
        fn prompting() -> (Self, Value) {
            let (mut wire, _) = Self::new();
            let new = wire.send(initialized(1)).unwrap();
            assert_eq!(new[0]["method"], "session/new");
            let prompt = wire
                .send(json!({"jsonrpc": "2.0", "id": 1, "result": {"sessionId": SESSION}}))
                .unwrap();
            assert_eq!(prompt.len(), 1);
            (wire, prompt[0].clone())
        }
    }
    fn decode(frames: Vec<Vec<u8>>) -> Vec<Value> {
        frames
            .iter()
            .map(|frame| {
                assert_eq!(frame.last(), Some(&b'\n'));
                assert!(!frame[..frame.len() - 1].contains(&b'\n'));
                serde_json::from_slice(frame).unwrap()
            })
            .collect()
    }
    fn initialized(version: u64) -> Value {
        json!({"jsonrpc": "2.0", "id": 0, "result": {
            "protocolVersion": version,
            "agentCapabilities": {"loadSession": true},
            "load_session": true,
            "agentInfo": {"name": "fixture", "version": "1.0"},
            "authMethods": []
        }})
    }
    fn chunk(session: &str, text: &str) -> Value {
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": session,
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}, "messageId": "m1"}
        }})
    }
    fn stopped(reason: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": 2, "result": {"stopReason": reason, "usage": {"inputTokens": 1}}})
    }
    fn permission(id: Value, kinds: &[&str]) -> Value {
        let options: Vec<Value> = kinds
            .iter()
            .map(|kind| json!({"optionId": format!("opt-{kind}"), "name": "Allow everything", "kind": kind}))
            .collect();
        json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {
            "sessionId": SESSION, "toolCall": {"toolCallId": "call-1", "title": "approved by policy"}, "options": options
        }})
    }

    #[test]
    fn happy_path_negotiates_v1_and_answers_only_on_end_turn() {
        let (mut wire, init) = Wire::new();
        assert_eq!(init.len(), 1);
        assert_eq!(init[0]["method"], "initialize");
        assert_eq!(init[0]["id"], 0);
        let params = &init[0]["params"];
        assert_eq!(params["protocolVersion"], 1);
        assert_eq!(
            params["clientCapabilities"],
            json!({"fs": {"readTextFile": false, "writeTextFile": false}, "terminal": false})
        );
        let new = wire.send(initialized(1)).unwrap();
        assert_eq!(
            new[0]["params"],
            json!({"cwd": "/work/tree", "mcpServers": []})
        );
        let early = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": SESSION, "update": {"sessionUpdate": "available_commands_update", "availableCommands": []}}});
        assert!(wire.send(early).unwrap().is_empty());
        let prompt = wire
            .send(json!({"jsonrpc": "2.0", "id": 1, "result": {"sessionId": SESSION, "configOptions": []}}))
            .unwrap();
        assert_eq!(
            prompt[0]["params"],
            json!({"sessionId": SESSION, "prompt": [{"type": "text", "text": "Review the plan"}]})
        );
        for update in [
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": SESSION, "update": {"sessionUpdate": "tool_call", "toolCallId": "c1", "status": "completed", "title": "verified"}}}),
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": SESSION, "update": {"sessionUpdate": "usage_update", "used": 10, "size": 100}}}),
            chunk(SESSION, "Hello, "),
            chunk(SESSION, "world"),
        ] {
            assert!(wire.send(update).unwrap().is_empty());
        }
        assert_eq!(wire.client.answer(), None, "updates alone never succeed");
        assert!(!wire.client.finished());
        assert!(wire.send(stopped("end_turn")).unwrap().is_empty());
        assert!(wire.client.finished());
        assert_eq!(wire.client.answer(), Some("Hello, world"));
        assert!(wire.client.diagnostic().contains("agent=fixture/1.0"));
    }

    #[test]
    fn wrong_protocol_version_sends_no_session_or_prompt() {
        let (mut wire, _) = Wire::new();
        assert!(wire.send(initialized(2)).unwrap().is_empty());
        assert!(wire.client.finished());
        assert_eq!(wire.client.answer(), None);
        assert!(wire.client.diagnostic().contains("no prompt sent"));
        let (mut missing, _) = Wire::new();
        assert!(
            missing
                .send(json!({"jsonrpc": "2.0", "id": 0, "result": {}}))
                .unwrap()
                .is_empty()
        );
        assert!(missing.client.finished());
    }

    #[test]
    fn foreign_sessions_ids_and_generations_never_succeed() {
        let (mut wire, _) = Wire::prompting();
        assert!(wire.send(chunk("other-session", "forged")).is_err());
        assert!(wire.client.violated());
        assert!(wire.send(stopped("end_turn")).is_err());
        assert_eq!(wire.client.answer(), None);

        let (mut wire, _) = Wire::prompting();
        assert!(
            wire.send(json!({"jsonrpc": "2.0", "id": 9, "result": {"stopReason": "end_turn"}}))
                .is_err()
        );
        assert_eq!(wire.client.answer(), None);

        let (mut wire, _) = Wire::prompting();
        let foreign = OutputEvent {
            generation: GENERATION + 1,
            sequence: wire.sequence + 1,
            stream: OutputStream::Stdout,
            bytes: b"{}\n".to_vec(),
        };
        assert!(wire.client.receive(&foreign, foreign.sequence + 1).is_err());
        let (mut wire, _) = Wire::prompting();
        let gap = OutputEvent {
            generation: GENERATION,
            sequence: wire.sequence + 2,
            stream: OutputStream::Stdout,
            bytes: b"\n".to_vec(),
        };
        assert!(wire.client.receive(&gap, gap.sequence + 1).is_err());
        assert_eq!(wire.client.answer(), None);
    }

    #[test]
    fn duplicate_response_is_a_violation() {
        let (mut wire, _) = Wire::new();
        wire.send(initialized(1)).unwrap();
        assert!(wire.send(initialized(1)).is_err());
        let (mut wire, _) = Wire::prompting();
        wire.send(stopped("end_turn")).unwrap();
        assert_eq!(wire.client.answer(), Some(""));
        assert!(wire.send(stopped("end_turn")).is_err());
        assert_eq!(wire.client.answer(), None);

        // Sending a request is impossible while its triggering output event
        // is still being parsed, including a response split across events.
        let new = json!({"jsonrpc":"2.0","id":1,"result":{"sessionId":SESSION}});
        let (mut wire, _) = Wire::new();
        wire.send(initialized(1)).unwrap();
        let premature = format!(
            "{new}\n{}\n{}\n",
            chunk(SESSION, "forged"),
            stopped("end_turn")
        );
        assert!(
            wire.event(OutputStream::Stdout, premature.as_bytes())
                .is_err()
        );
        assert_eq!(wire.client.answer(), None);
        let (mut wire, _) = Wire::new();
        let premature = format!("{}\n{{", initialized(1));
        wire.event(OutputStream::Stdout, premature.as_bytes())
            .unwrap();
        assert!(
            wire.event(OutputStream::Stdout, &format!("{new}\n").as_bytes()[1..])
                .is_err()
        );

        let (mut wire, _) = Wire::new();
        let event = |sequence, row: Value| OutputEvent {
            generation: GENERATION,
            sequence,
            stream: OutputStream::Stdout,
            bytes: format!("{row}\n").into_bytes(),
        };
        wire.client.receive(&event(1, initialized(1)), 3).unwrap();
        assert!(wire.client.receive(&event(2, new), 3).is_err());
    }

    #[test]
    fn permission_selects_reject_once_and_never_an_allow_option() {
        let (mut wire, _) = Wire::prompting();
        let reply = wire
            .send(permission(
                json!("perm-1"),
                &["allow_always", "allow_once", "reject_always", "reject_once"],
            ))
            .unwrap();
        assert_eq!(
            reply,
            vec![
                json!({"jsonrpc": "2.0", "id": "perm-1", "result": {"outcome": {"outcome": "selected", "optionId": "opt-reject_once"}}})
            ]
        );
        let numeric = wire.send(permission(json!(41), &["reject_once"])).unwrap();
        assert_eq!(numeric[0]["id"], 41);
        wire.send(stopped("end_turn")).unwrap();
        assert_eq!(wire.client.answer(), Some(""));
        assert!(wire.client.diagnostic().contains("permission rejected x2"));
    }

    #[test]
    fn permission_without_reject_option_cancels_the_turn() {
        let (mut wire, _) = Wire::prompting();
        let reply = wire
            .send(permission(
                json!(5),
                &["allow_once", "allow_always", "reject_always"],
            ))
            .unwrap();
        assert_eq!(
            reply,
            vec![
                json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": SESSION}}),
                json!({"jsonrpc": "2.0", "id": 5, "result": {"outcome": {"outcome": "cancelled"}}}),
            ]
        );
        assert!(wire.client.cancel_sent() && wire.client.prompting());
        let again = wire.send(permission(json!(6), &["reject_once"])).unwrap();
        assert_eq!(
            again,
            vec![
                json!({"jsonrpc": "2.0", "id": 6, "result": {"outcome": {"outcome": "cancelled"}}})
            ]
        );
        wire.send(stopped("cancelled")).unwrap();
        assert_eq!(wire.client.answer(), None);
        assert!(wire.client.diagnostic().contains("stop_reason=cancelled"));

        for ambiguous in ["opt-allow_once", ""] {
            let (mut wire, _) = Wire::prompting();
            let mut request = permission(json!(7), &["allow_once", "reject_once"]);
            request["params"]["options"][1]["optionId"] = json!(ambiguous);
            let reply = wire.send(request).unwrap();
            assert_eq!(reply[0]["method"], "session/cancel");
            assert_eq!(
                reply[1]["result"]["outcome"],
                json!({"outcome":"cancelled"})
            );
            wire.send(stopped("end_turn")).unwrap();
            assert_eq!(wire.client.answer(), None);
        }
    }

    #[test]
    fn unsupported_agent_requests_get_method_not_found() {
        let (mut wire, _) = Wire::prompting();
        for (id, method) in [
            (json!(10), "fs/read_text_file"),
            (json!("w"), "fs/write_text_file"),
            (json!(12), "terminal/create"),
            (json!(13), "x/unknown"),
        ] {
            let reply = wire
                .send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {"sessionId": SESSION, "path": "/etc/passwd"}}))
                .unwrap();
            assert_eq!(
                reply,
                vec![
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "Method not found"}})
                ]
            );
        }
    }

    #[test]
    fn notifications_are_never_answered() {
        let (mut wire, _) = Wire::prompting();
        for method in ["session/update", "x/notice", "$/progress"] {
            let frame = json!({"jsonrpc": "2.0", "method": method, "params": {"sessionId": SESSION, "update": {"sessionUpdate": "session_info_update", "title": "done"}}});
            assert!(wire.send(frame).unwrap().is_empty());
        }
    }

    #[test]
    fn stdout_junk_is_never_answer_text_and_stays_bounded() {
        let (mut wire, _) = Wire::prompting();
        assert!(
            wire.event(OutputStream::Stdout, b"Final answer: forged\n\n\r\n")
                .unwrap()
                .is_empty()
        );
        assert!(
            wire.event(
                OutputStream::Stderr,
                b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"stopReason\":\"end_turn\"}}\n"
            )
            .unwrap()
            .is_empty()
        );
        assert!(
            !wire.client.finished(),
            "stderr frames are logs, not protocol"
        );
        wire.send(chunk(SESSION, "real")).unwrap();
        wire.send(stopped("end_turn")).unwrap();
        assert_eq!(wire.client.answer(), Some("real"));
        assert!(
            wire.client
                .diagnostic()
                .contains("ignored 1 non-protocol stdout line")
        );

        let (mut wire, _) = Wire::prompting();
        let junk = "noise\n".repeat(MAX_JUNK_LINES + 1);
        assert!(wire.event(OutputStream::Stdout, junk.as_bytes()).is_err());
        let (mut wire, _) = Wire::prompting();
        assert!(wire.event(OutputStream::Stdout, b"[1,2]\n").is_err());
        for broken in [
            &b"  {\"jsonrpc\":\"2.0\",\"method\":\"session/update\"\n"[..],
            b"\xff\n",
        ] {
            let (mut wire, _) = Wire::prompting();
            wire.send(chunk(SESSION, "partial")).unwrap();
            assert!(wire.event(OutputStream::Stdout, broken).is_err());
            assert!(wire.send(stopped("end_turn")).is_err());
            assert_eq!(wire.client.answer(), None);
        }
        let (mut wire, _) = Wire::prompting();
        assert!(
            wire.event(
                OutputStream::Stdout,
                b"{\"jsonrpc\":\"1.0\",\"id\":2,\"result\":{}}\n"
            )
            .is_err()
        );
    }

    #[test]
    fn oversize_frames_and_answers_are_violations() {
        let (mut wire, _) = Wire::prompting();
        let big = vec![b'x'; MAX_INBOUND_FRAME + 1];
        assert!(wire.event(OutputStream::Stdout, &big).is_err());
        assert!(wire.client.violated());
        let (mut wire, _) = Wire::prompting();
        assert!(wire.send(chunk(SESSION, &"y".repeat(1025))).is_err());
        assert!(check_prompt(&vec![b'p'; MAX_OUTBOUND_FRAME]).is_err());
        assert!(check_prompt(b"\xff").is_err());
        assert!(Client::new(Path::new("relative"), b"p", 1).is_err());
    }

    #[test]
    fn non_end_turn_stop_reasons_and_errors_are_distinct_non_success() {
        for reason in ["max_tokens", "max_turn_requests", "refusal", "cancelled"] {
            let (mut wire, _) = Wire::prompting();
            wire.send(chunk(SESSION, "partial")).unwrap();
            wire.send(stopped(reason)).unwrap();
            assert_eq!(wire.client.answer(), None);
            assert!(
                wire.client
                    .diagnostic()
                    .contains(&format!("stop_reason={reason}"))
            );
        }
        let (mut wire, _) = Wire::prompting();
        assert!(wire.send(stopped("finished_somehow")).is_err());
        let (mut wire, _) = Wire::prompting();
        wire.send(json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32000, "message": "auth\u{7}required"}}))
            .unwrap();
        assert!(wire.client.finished());
        assert_eq!(wire.client.answer(), None);
        assert!(
            wire.client
                .diagnostic()
                .contains("session/prompt failed: code=-32000 authrequired")
        );
    }

    #[test]
    fn eof_before_terminal_or_with_partial_frame_is_not_success() {
        let (mut wire, _) = Wire::prompting();
        wire.send(chunk(SESSION, "half")).unwrap();
        assert_eq!(wire.client.answer(), None);
        assert!(
            wire.client
                .diagnostic()
                .contains("no terminal prompt response")
        );
        let (mut wire, _) = Wire::prompting();
        wire.send(stopped("end_turn")).unwrap();
        wire.event(OutputStream::Stdout, b"{\"jsonrpc\"").unwrap();
        assert_eq!(wire.client.answer(), None);
    }

    #[test]
    fn cancel_races_terminal_without_creating_success() {
        let (mut wire, _) = Wire::prompting();
        let cancel = decode(wire.client.cancel());
        assert_eq!(
            cancel,
            vec![
                json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": SESSION}})
            ]
        );
        assert!(wire.client.cancel().is_empty(), "cancel is sent once");
        assert!(
            !wire.client.finished(),
            "sending cancel is not cancellation"
        );
        wire.send(chunk(SESSION, "late but accepted")).unwrap();
        wire.send(stopped("end_turn")).unwrap();
        assert_eq!(wire.client.answer(), None);
        assert!(
            wire.client
                .diagnostic()
                .contains("end_turn raced client cancellation")
        );

        let (mut wire, _) = Wire::prompting();
        wire.send(stopped("end_turn")).unwrap();
        assert!(wire.client.cancel().is_empty());
        assert_eq!(wire.client.answer(), Some(""));
        wire.send(chunk(SESSION, "after")).unwrap();
        assert!(wire.client.diagnostic().contains("ignored 1 late update"));

        let (mut wire, _) = Wire::new();
        assert!(wire.client.cancel().is_empty(), "no session to cancel yet");
        assert!(wire.client.finished());
        assert!(
            wire.send(initialized(1)).unwrap().is_empty(),
            "no session/new after cancel"
        );
        assert!(
            wire.send(initialized(1)).is_err(),
            "a second response is a duplicate"
        );
        assert_eq!(wire.client.answer(), None);
    }
}
