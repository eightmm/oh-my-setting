//! Agent Client Protocol v1 client for one stdio session and one prompt turn.
//!
//! Process-free state machine: supervisor output events in, newline-delimited
//! JSON-RPC 2.0 frames out. The host owns the child, its deadline, the
//! cancellation grace and cleanup. Wire contract (stable v1 only):
//! <https://agentclientprotocol.com/protocol/v1/initialization>,
//! `session-setup`, `session-modes`, `prompt-turn`, `tool-calls`, `transports`,
//! `schema`. Agent-written titles, labels and tool results never grant
//! authority or success; only the `session/prompt` response's `stopReason`
//! ends a turn. Read-only rests on the disposable worktree the launch path
//! requires; the asking-mode check below is defense in depth.
use crate::{Error, Result};
use oms_context::rpc::{self, Frame};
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
/// The mode agy 1.5.30 advertised from `session/new` as "Ask before edits and
/// commands, per your permission settings". ACP defines no mode ids, so this
/// is a traced agent value, not a protocol constant.
pub const ASKING_MODE: &str = "default";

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

/// Why the client itself cancelled a turn in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// A permission request offered no `reject_once`.
    PermissionWithoutReject,
    /// The agent reported a mode other than the asking mode mid-turn.
    LeftAskingMode,
}
impl Refusal {
    pub fn name(self) -> &'static str {
        match self {
            Self::PermissionWithoutReject => "permission-without-reject",
            Self::LeftAskingMode => "left-asking-mode",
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
    SettingMode { config: bool },
    Prompting,
    Closing(StopReason),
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
    refusal: Option<Refusal>,
    junk: usize,
    late_updates: usize,
    rejected: usize,
    protocol: Option<String>,
    capabilities: Option<String>,
    can_close: bool,
    context_tokens: Option<(u64, u64)>,
    mode_option: bool,
    modes: Option<(&'static str, &'static str)>,
    out: Vec<Vec<u8>>,
}

const INITIALIZE: u64 = 0;
const SESSION_NEW: u64 = 1;
const SESSION_PROMPT: u64 = 2;
const SESSION_SET_MODE: u64 = 3;
const SESSION_CLOSE: u64 = 4;

// Diagnostics are persisted even on success. Keep only known capability names,
// never agent-controlled labels, values, extension keys or authentication data.
fn capability_names(capabilities: Option<&Value>) -> String {
    const NAMES: &[&str] = &[
        "auth.logout",
        "auth.status",
        "loadSession",
        "mcpCapabilities.http",
        "mcpCapabilities.sse",
        "promptCapabilities.audio",
        "promptCapabilities.embeddedContext",
        "promptCapabilities.image",
        "sessionCapabilities.additionalDirectories",
        "sessionCapabilities.close",
        "sessionCapabilities.delete",
        "sessionCapabilities.list",
        "sessionCapabilities.resume",
        "sessionCapabilities.systemPrompt",
        "sessionCapabilities.title",
    ];
    let Some(capabilities) = capabilities else {
        return "none".into();
    };
    let names = NAMES
        .iter()
        .copied()
        .filter(|name| {
            name.split('.')
                .try_fold(capabilities, |v, key| v.get(key))
                .is_some_and(|v| {
                    if name.starts_with("sessionCapabilities.") || name.starts_with("auth.") {
                        v.is_object()
                    } else {
                        v == true
                    }
                })
        })
        .collect::<Vec<_>>();
    if names.is_empty() {
        "none".into()
    } else {
        names.join(",")
    }
}

// ACP v1 also reports the current mode in configOptions. Only the
// Antigravity mode ID is evidence here. A category or title is display text.
fn config_mode(options: &Value) -> std::result::Result<Option<&str>, &'static str> {
    let invalid = "invalid ACP mode option";
    let mut modes = options
        .as_array()
        .ok_or(invalid)?
        .iter()
        .filter(|o| o["id"] == "mode");
    let Some(mode) = modes.next() else {
        return Ok(None);
    };
    if modes.next().is_some() || mode["type"] != "select" {
        return Err(invalid);
    }
    let current = mode["currentValue"]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or(invalid)?;
    // A select can contain flat choices or groups. Only the traced identifier
    // can be sent, and only when unambiguously present in the same offer.
    let choices = mode["options"].as_array().ok_or(invalid)?;
    let grouped = choices.first().is_some_and(|v| v.get("group").is_some());
    let (mut active, mut asking) = (0, 0);
    for choice in choices {
        let values = if grouped {
            if !choice["group"].is_string() || choice.get("value").is_some() {
                return Err(invalid);
            }
            choice["options"].as_array().ok_or(invalid)?.as_slice()
        } else {
            std::slice::from_ref(choice)
        };
        for value in values {
            if value.get("group").is_some() || value.get("options").is_some() {
                return Err(invalid);
            }
            let id = value["value"].as_str().ok_or(invalid)?;
            active += usize::from(id == current);
            asking += usize::from(id == ASKING_MODE);
        }
    }
    if active != 1 || asking != 1 {
        return Err(invalid);
    }
    Ok(Some(current))
}

fn mode_label(mode: &str) -> &'static str {
    match mode {
        ASKING_MODE => ASKING_MODE,
        "accept-edits" => "accept-edits",
        "auto" => "auto",
        "plan" => "plan",
        _ => "other",
    }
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
            refusal: None,
            junk: 0,
            late_updates: 0,
            rejected: 0,
            protocol: None,
            capabilities: None,
            can_close: false,
            context_tokens: None,
            mode_option: false,
            modes: None,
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
        self.request(
            INITIALIZE,
            "initialize",
            rpc::acp_initialize("oms", env!("CARGO_PKG_VERSION")),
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
            // An outstanding setup or close response may still arrive.
            let message = if self.closing() {
                "ACP session close interrupted"
            } else {
                "ACP turn cancelled before its prompt was sent"
            };
            self.phase = Phase::Finished;
            self.terminal = Some(Terminal::Failed(message.into()));
        }
        std::mem::take(&mut self.out)
    }

    /// True once no further client request will be sent; the host may close
    /// stdin, which with process termination is the stdio shutdown.
    pub fn finished(&self) -> bool {
        self.phase == Phase::Finished
    }
    /// Whether this client has sent `session/cancel` (by request or refusal).
    pub fn cancel_sent(&self) -> bool {
        self.cancel_sent
    }
    /// Set once the client cancelled the turn on its own account.
    pub fn refusal(&self) -> Option<Refusal> {
        self.refusal
    }
    /// Whether a turn is in flight whose response is worth a cancel grace.
    pub fn prompting(&self) -> bool {
        self.phase == Phase::Prompting
    }
    pub fn closing(&self) -> bool {
        matches!(self.phase, Phase::Closing(_))
    }
    /// Replies that can issue another request require the supervisor's backlog fence.
    pub fn may_issue_request(&self) -> bool {
        match self.phase {
            Phase::Prompting => self.can_close && !self.cancel_requested,
            Phase::Finished | Phase::Closing(_) => false,
            _ => true,
        }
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

    /// Code-owned description of the turn and its negotiated evidence
    /// (protocol version, capability names, session digest and mode).
    /// The usage receipt has no slot for the ACP session: its only
    /// session field keys cumulative usage snapshots, which this adapter has no per-call baseline for.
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
        if let Some(refusal) = self.refusal {
            parts.push(format!("refused={}", refusal.name()));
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
        if let Some(protocol) = &self.protocol {
            parts.push(format!("protocolVersion={protocol}"));
        }
        if let Some(capabilities) = &self.capabilities {
            parts.push(format!("capabilities={capabilities}"));
        }
        if let Some(session) = &self.session {
            parts.push(format!(
                "session_sha256={}",
                &crate::storage::hash(session.as_bytes())[..12]
            ));
        }
        match &self.modes {
            Some((initial, current)) if initial != current => {
                parts.push(format!("mode={initial}->{current}"))
            }
            Some((_, current)) => parts.push(format!("mode={current}")),
            None if self.session.is_some() => parts.push("mode=unadvertised".into()),
            None => {}
        }
        if let Some((used, size)) = self.context_tokens {
            parts.push(format!("session_context_tokens={used}/{size}"));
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
        self.emit(&rpc::request(id, method, params))
    }
    fn respond(&mut self, id: &Value, result: Value) -> Result<()> {
        self.emit(&rpc::response(id, result))
    }
    fn refuse(&mut self, refusal: Refusal) {
        self.refusal.get_or_insert(refusal);
        self.cancel_requested = true;
        self.send_cancel();
    }
    fn send_prompt(&mut self) -> Result<()> {
        let (Some(prompt), Some(session)) = (self.prompt.take(), self.session.as_deref()) else {
            return self.violate("ACP prompt requires a fresh session");
        };
        self.phase = Phase::Prompting;
        self.request(
            SESSION_PROMPT,
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": prompt}]}),
        )
    }
    fn enter_asking_mode(&mut self, result: &Value) -> Result<()> {
        let configured = match result
            .get("configOptions")
            .filter(|v| !v.is_null())
            .map(config_mode)
            .transpose()
        {
            Ok(mode) => mode.flatten(),
            Err(error) => return self.violate(error),
        };
        self.mode_option = configured.is_some();
        let current = if let Some(modes) = result.get("modes").filter(|v| !v.is_null()) {
            let Some(current) = modes["currentModeId"]
                .as_str()
                .filter(|id| !id.trim().is_empty() && !id.chars().any(char::is_control))
            else {
                self.finish(Terminal::Failed(
                    "session/new returned modes without a readable currentModeId; no prompt sent"
                        .into(),
                ));
                return Ok(());
            };
            if configured.is_some_and(|other| other != current) {
                return self.violate("conflicting ACP mode reports; no prompt sent");
            }
            let offered = match modes.get("availableModes") {
                None => current == ASKING_MODE,
                Some(Value::Array(available)) => {
                    available
                        .iter()
                        .filter(|mode| mode["id"] == ASKING_MODE)
                        .count()
                        == 1
                }
                _ => false,
            };
            if !offered {
                self.finish(Terminal::Failed(format!(
                    "agent did not offer an unambiguous '{ASKING_MODE}' asking mode; no prompt sent"
                )));
                return Ok(());
            }
            current
        } else if let Some(mode) = configured {
            mode
        } else {
            return self.send_prompt();
        };
        self.modes = Some((mode_label(current), mode_label(current)));
        if current == ASKING_MODE {
            return self.send_prompt();
        }
        self.phase = Phase::SettingMode {
            config: self.mode_option,
        };
        if self.mode_option {
            self.request(
                SESSION_SET_MODE,
                "session/set_config_option",
                json!({"sessionId":self.session,"configId":"mode","value":ASKING_MODE}),
            )
        } else {
            self.request(
                SESSION_SET_MODE,
                "session/set_mode",
                json!({"sessionId": self.session, "modeId": ASKING_MODE}),
            )
        }
    }
    /// The agent may change its own mode at any time. Leaving the asking mode
    /// mid-turn refuses the turn; an unreadable mode counts as leaving it.
    fn mode_update(&mut self, mode: Option<&str>) -> Result<()> {
        let observed = mode.map_or("unreadable", mode_label);
        match &mut self.modes {
            Some((_, current)) => *current = observed,
            None => self.modes = Some((observed, observed)),
        }
        if mode != Some(ASKING_MODE) {
            // A mode change may share a read with set_mode's response. Invalidate
            // the pending prompt before any frames from this event leave receive().
            if matches!(self.phase, Phase::SettingMode { .. }) || self.line_start < self.reply_from
            {
                return self.violate("conflicting ACP mode during prompt setup");
            }
            self.refuse(Refusal::LeftAskingMode);
        }
        Ok(())
    }
    fn send_cancel(&mut self) {
        if self.cancel_sent {
            return;
        }
        if let Some(session) = self.session.clone()
            && self
                .emit(&rpc::notification(
                    "session/cancel",
                    Some(json!({"sessionId": session})),
                ))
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
        let value = match rpc::object(raw, MAX_INBOUND_FRAME) {
            Ok(value) => value,
            Err(_)
                if !raw.trim_ascii_start().starts_with(b"{")
                    && std::str::from_utf8(raw).is_ok()
                    && serde_json::from_slice::<serde::de::IgnoredAny>(raw).is_err() =>
            {
                self.junk += 1;
                if self.junk > MAX_JUNK_LINES {
                    return self.violate("too many non-protocol ACP stdout lines");
                }
                return Ok(());
            }
            Err(_) => return self.violate("malformed ACP frame"),
        };
        match rpc::classify(&value, false) {
            Ok(Frame::Call(method, Some(id), params)) => self.agent_request(method, id, params),
            Ok(Frame::Call(method, None, params)) => self.notification(method, params),
            Ok(Frame::Reply(id, outcome)) => {
                if self.line_start < self.reply_from {
                    return self.violate("ACP response preceded its request");
                }
                self.reply_from = reply_from;
                self.response(id.as_u64(), outcome)
            }
            Err(error) => self.violate(error),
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
            return self.emit(&rpc::method_not_found(id));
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
        self.refuse(Refusal::PermissionWithoutReject);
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
        if !matches!(self.phase, Phase::SettingMode { .. } | Phase::Prompting) {
            self.late_updates += 1;
            return Ok(());
        }
        let update = params.get("update").unwrap_or(&Value::Null);
        let kind = update.get("sessionUpdate").and_then(Value::as_str);
        if kind == Some("current_mode_update") {
            return self.mode_update(update["currentModeId"].as_str());
        }
        if kind == Some("config_option_update") {
            return match config_mode(&update["configOptions"]) {
                Ok(None) if !self.mode_option => Ok(()),
                Ok(mode) => {
                    self.mode_option = true;
                    self.mode_update(mode)
                }
                Err(_) => self.mode_update(None),
            };
        }
        if self.phase != Phase::Prompting || self.line_start < self.reply_from {
            return Ok(());
        }
        if kind == Some("usage_update") {
            // ACP reports current context, not billable tokens for this turn.
            // Compaction can reduce the count. Keep only the latest snapshot.
            let Some(counts) = update["used"].as_u64().zip(update["size"].as_u64()) else {
                return self.violate("invalid ACP usage_update token counts");
            };
            self.context_tokens = Some(counts);
            return Ok(());
        }
        if kind != Some("agent_message_chunk") {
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
        if let Phase::Closing(reason) = self.phase {
            match outcome {
                Ok(value) if !value.is_object() => {
                    return self.violate("invalid ACP close response");
                }
                // ACP v1 treats an already-absent session as closed.
                Err(error) if error["code"] != -32002 => {
                    self.finish(Terminal::Failed(format!(
                        "session/close failed: code={}",
                        error["code"]
                    )));
                    return Ok(());
                }
                _ => self.finish(Terminal::Stopped(reason)),
            }
            return Ok(());
        }
        let method = match self.phase {
            Phase::Initializing => "initialize",
            Phase::CreatingSession => "session/new",
            Phase::SettingMode { config: true } => "session/set_config_option",
            Phase::SettingMode { config: false } => "session/set_mode",
            _ => "session/prompt",
        };
        let result = match outcome {
            Ok(result) => result,
            Err(error) => {
                let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                let unsent = if self.phase == Phase::Prompting {
                    ""
                } else {
                    "; no prompt sent"
                };
                self.finish(Terminal::Failed(format!(
                    "{method} failed: code={code}{unsent}"
                )));
                return Ok(());
            }
        };
        match self.phase {
            Phase::Initializing => {
                self.protocol = Some(match result.get("protocolVersion") {
                    Some(Value::Number(version)) if version.is_u64() => version.to_string(),
                    Some(_) => "invalid".into(),
                    None => "missing".into(),
                });
                self.capabilities = Some(capability_names(result.get("agentCapabilities")));
                if let Err(error) = rpc::acp_version(result) {
                    self.finish(Terminal::Failed(format!("{error}; no prompt sent")));
                    return Ok(());
                }
                self.can_close =
                    result["agentCapabilities"]["sessionCapabilities"]["close"].is_object();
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
                self.enter_asking_mode(result)
            }
            Phase::SettingMode { config } => {
                // Notifications can reveal a config option while a legacy
                // set_mode is in flight. The original RPC still owns the ACK.
                let confirmed = match result.get("configOptions").map(config_mode) {
                    Some(Ok(Some(ASKING_MODE))) => {
                        self.mode_option = true;
                        true
                    }
                    Some(Ok(None)) => !config && !self.mode_option,
                    None => !config,
                    _ => false,
                };
                if !result.is_object()
                    || !confirmed
                    || result
                        .get("currentModeId")
                        .is_some_and(|v| v != ASKING_MODE)
                {
                    return self.violate("invalid ACP mode confirmation; no prompt sent");
                }
                if let Some((_, current)) = &mut self.modes {
                    *current = ASKING_MODE;
                }
                self.send_prompt()
            }
            Phase::Prompting => {
                match result
                    .get("stopReason")
                    .and_then(Value::as_str)
                    .and_then(StopReason::parse)
                {
                    Some(reason) if self.can_close && !self.cancel_requested => {
                        self.phase = Phase::Closing(reason);
                        return self.request(
                            SESSION_CLOSE,
                            "session/close",
                            json!({"sessionId":self.session}),
                        );
                    }
                    Some(reason) => self.finish(Terminal::Stopped(reason)),
                    None => return self.violate("session/prompt returned no known stopReason"),
                }
                Ok(())
            }
            Phase::Created | Phase::Closing(_) | Phase::Finished => {
                self.violate("unexpected ACP response")
            }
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
        assert_eq!(
            wire.client.diagnostic(),
            "ACP: stop_reason=end_turn; protocolVersion=1; capabilities=loadSession; session_sha256=abe633f3a47a; mode=unadvertised; session_context_tokens=10/100"
        );
    }

    #[test]
    fn close_requires_a_capability_and_a_matching_reply() {
        let session = |capability: Value| {
            let (mut wire, _) = Wire::new();
            let mut init = initialized(1);
            init["result"]["agentCapabilities"]["sessionCapabilities"] =
                json!({"close":capability});
            wire.send(init).unwrap();
            let prompt = wire
                .send(rpc::response(
                    &json!(1),
                    json!({"sessionId":SESSION,"configOptions":null}),
                ))
                .unwrap();
            assert_eq!(prompt[0]["method"], "session/prompt");
            wire.send(chunk(SESSION, "answer")).unwrap();
            wire
        };
        for unsupported in [Value::Null, json!(true)] {
            let mut wire = session(unsupported);
            assert!(wire.send(stopped("end_turn")).unwrap().is_empty());
            assert_eq!(wire.client.answer(), Some("answer"));
            assert!(
                !wire
                    .client
                    .diagnostic()
                    .contains("sessionCapabilities.close")
            );
        }
        let ack = rpc::response(&json!(4), json!({}));
        let unknown =
            json!({"jsonrpc":"2.0","id":4,"error":{"code":-32002,"message":"unknown session"}});
        for reply in [ack.clone(), unknown] {
            let mut wire = session(json!({}));
            assert_eq!(
                wire.send(stopped("end_turn")).unwrap(),
                vec![rpc::request(
                    4,
                    "session/close",
                    json!({"sessionId":SESSION})
                )]
            );
            assert_eq!(wire.client.answer(), None);
            wire.send(reply).unwrap();
            assert_eq!(wire.client.answer(), Some("answer"));
        }
        let mut early = session(json!({}));
        let frames = format!("{}\n{}\n", stopped("end_turn"), ack);
        assert!(
            early
                .event(OutputStream::Stdout, frames.as_bytes())
                .is_err()
        );
        assert_eq!(early.client.answer(), None);
        let mut rejected = session(json!({}));
        rejected.send(stopped("end_turn")).unwrap();
        rejected.send(rpc::method_not_found(&json!(4))).unwrap();
        assert_eq!(rejected.client.answer(), None);
        assert!(
            rejected
                .client
                .diagnostic()
                .contains("session/close failed")
        );
        let mut interrupted = session(json!({}));
        interrupted.send(stopped("end_turn")).unwrap();
        assert!(interrupted.client.cancel().is_empty());
        interrupted.send(ack).unwrap();
        assert_eq!(interrupted.client.answer(), None);

        let mut cancelled = session(json!({}));
        cancelled.client.cancel();
        assert!(cancelled.send(stopped("cancelled")).unwrap().is_empty());
        assert!(cancelled.client.finished());
    }

    #[test]
    fn latest_context_usage_is_session_scoped() {
        let report = |used: Value| {
            rpc::notification(
                "session/update",
                Some(json!({
                    "sessionId":SESSION, "update":{"sessionUpdate":"usage_update","used":used,"size":1000,
                      "cost":{"amount":3,"currency":"private-unit"}}
                })),
            )
        };
        let (mut wire, _) = Wire::prompting();
        wire.send(report(json!(22))).unwrap();
        wire.send(report(json!(6))).unwrap();
        wire.send(stopped("end_turn")).unwrap();
        wire.send(report(json!(42))).unwrap();
        let diagnostic = wire.client.diagnostic();
        assert!(diagnostic.contains("session_context_tokens=6/1000"));
        assert!(!diagnostic.contains("private-unit"));
        let (mut wire, _) = Wire::prompting();
        assert!(wire.send(report(json!(-1))).is_err());
        assert!(!wire.client.diagnostic().contains("session_context_tokens"));
    }

    #[test]
    fn capability_summary_names_only_advertised_identifiers() {
        let advertised = json!({
            "loadSession": true,
            "_meta": {"hidden": true},
            "promptCapabilities": {"image": true, "audio": false, "embeddedContext": true},
            "mcpCapabilities": {"http": false, "sse": false},
            "sessionCapabilities": {"resume": {}, "list": {"deep": {"x": true}}, "load": {}, "close": true},
            "bad key\u{7}": true,
            "label": "Allow everything"
        });
        assert_eq!(
            capability_names(Some(&advertised)),
            "loadSession,promptCapabilities.embeddedContext,promptCapabilities.image,sessionCapabilities.list,sessionCapabilities.resume"
        );
        assert_eq!(capability_names(None), "none");
        let many: serde_json::Map<String, Value> = (0..1024)
            .map(|n| (format!("c{n:02}"), Value::Bool(true)))
            .collect();
        assert_eq!(capability_names(Some(&Value::Object(many))), "none");
    }

    fn session_with_modes(modes: Value) -> (Wire, Vec<Value>) {
        let (mut wire, _) = Wire::new();
        wire.send(initialized(1)).unwrap();
        let frames = wire
            .send(json!({"jsonrpc": "2.0", "id": 1, "result": {"sessionId": SESSION, "modes": modes}}))
            .unwrap();
        (wire, frames)
    }
    fn agy_modes(current: &str) -> Value {
        json!({"currentModeId": current, "availableModes": [
            {"id": "default", "name": "Default", "description": "Ask before edits and commands, per your permission settings"},
            {"id": "accept-edits", "name": "Accept edits"},
            {"id": "auto", "name": "Auto"},
            {"id": "plan", "name": "Plan"}
        ]})
    }

    fn mode_option(mode: &str) -> Value {
        json!({"id":"mode","name":"Mode","type":"select","currentValue":mode,
            "options":[{"name":"Auto","value":"auto"},{"name":"Default","value":"default"}]})
    }

    #[test]
    fn config_options_cannot_silently_enable_auto_mode() {
        let mut unsafe_only = mode_option("auto");
        unsafe_only["options"] = json!([{"value":"auto","name":"Auto"}]);
        for (modes, options) in [
            (Value::Null, json!([unsafe_only])),
            (agy_modes("default"), json!([mode_option("auto")])),
            (
                Value::Null,
                json!([mode_option("default"), mode_option("auto")]),
            ),
        ] {
            let (mut wire, _) = Wire::new();
            wire.send(initialized(1)).unwrap();
            assert!(
                wire.send(json!({"jsonrpc":"2.0","id":1,"result":{
                    "sessionId": SESSION,"modes":modes,"configOptions":options
                }}))
                .is_err()
            );
            assert!(wire.client.violated());
        }
        let (mut wire, _) = Wire::prompting();
        for mode in ["default", "auto"] {
            wire.send(json!({"jsonrpc":"2.0","method":"session/update","params":{
                "sessionId":SESSION,"update":{"sessionUpdate":"config_option_update","configOptions":[mode_option(mode)]}
            }})).unwrap();
            assert_eq!(wire.client.cancel_sent(), mode == "auto");
        }
    }

    #[test]
    fn config_setter_requires_a_confirmed_default_before_prompt() {
        let configured = || {
            let (mut wire, _) = Wire::new();
            wire.send(initialized(1)).unwrap();
            let mut grouped = mode_option("auto");
            grouped["options"] = json!([{"group":"all","name":"All","options":grouped["options"]}]);
            let frames = wire
                .send(json!({"jsonrpc":"2.0","id":1,"result":{
                    "sessionId":SESSION,"configOptions":[grouped]
                }}))
                .unwrap();
            assert_eq!(
                frames,
                vec![rpc::request(
                    3,
                    "session/set_config_option",
                    json!({"sessionId":SESSION,"configId":"mode","value":"default"})
                )]
            );
            wire
        };
        let ack =
            |options: Value| json!({"jsonrpc":"2.0","id":3,"result":{"configOptions":options}});
        for invalid in [Value::Null, json!([]), json!([mode_option("auto")])] {
            assert!(configured().send(ack(invalid)).is_err());
        }
        let ok = ack(json!([mode_option("default")]));
        let mut cancelled = configured();
        assert!(cancelled.client.cancel().is_empty());
        assert!(cancelled.send(ok.clone()).unwrap().is_empty());
        let mut wire = configured();
        assert_eq!(wire.send(ok).unwrap()[0]["method"], "session/prompt");
        let lost = json!({"jsonrpc":"2.0","method":"session/update","params":{
            "sessionId":SESSION,"update":{"sessionUpdate":"config_option_update","configOptions":[]}
        }});
        for notify_first in [true, false] {
            let (mut legacy, _) = session_with_modes(agy_modes("auto"));
            let options = json!([mode_option("default")]);
            let ack = if notify_first {
                let mut notification = lost.clone();
                notification["params"]["update"]["configOptions"] = options;
                assert!(legacy.send(notification).unwrap().is_empty());
                json!({"jsonrpc":"2.0","id":3,"result":{}})
            } else {
                ack(options)
            };
            assert_eq!(legacy.send(ack).unwrap()[0]["method"], "session/prompt");
            assert_eq!(
                legacy.send(lost.clone()).unwrap()[0]["method"],
                "session/cancel"
            );
        }
        assert_eq!(wire.send(lost).unwrap()[0]["method"], "session/cancel");
        wire.send(stopped("end_turn")).unwrap();
        assert_eq!(wire.client.answer(), None);
    }

    #[test]
    fn a_non_asking_session_mode_is_reset_before_the_prompt() {
        let (wire, frames) = session_with_modes(agy_modes("default"));
        assert_eq!(frames[0]["method"], "session/prompt");
        assert!(wire.client.diagnostic().contains("mode=default"));

        let (mut wire, frames) = session_with_modes(agy_modes("auto"));
        assert_eq!(
            frames,
            vec![
                json!({"jsonrpc": "2.0", "id": 3, "method": "session/set_mode", "params": {"sessionId": SESSION, "modeId": "default"}})
            ]
        );
        let update = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": SESSION, "update": {"sessionUpdate": "current_mode_update", "currentModeId": "default"}}});
        assert!(wire.send(update).unwrap().is_empty());
        assert!(wire.send(chunk(SESSION, "early")).unwrap().is_empty());
        let prompt = wire
            .send(json!({"jsonrpc": "2.0", "id": 3, "result": {}}))
            .unwrap();
        assert_eq!(prompt[0]["method"], "session/prompt");
        assert_eq!(prompt[0]["id"], 2);
        wire.send(chunk(SESSION, "ok")).unwrap();
        wire.send(stopped("end_turn")).unwrap();
        assert_eq!(wire.client.answer(), Some("ok"));
        assert!(wire.client.diagnostic().contains("mode=auto->default"));
    }

    #[test]
    fn no_prompt_without_a_reachable_asking_mode() {
        let mut only_permissive = agy_modes("auto");
        only_permissive["availableModes"] =
            json!([{"id": "auto", "name": "Auto"}, {"id": "plan", "name": "Plan"}]);
        for modes in [
            only_permissive,
            json!({"currentModeId": 5}),
            json!({"currentModeId":"auto","availableModes":[{"id":"default"},{"id":"default"}]}),
            json!({"currentModeId":"default","availableModes":"invalid"}),
            agy_modes(""),
            json!("auto"),
        ] {
            let (wire, frames) = session_with_modes(modes);
            assert!(frames.is_empty(), "{frames:?}");
            assert!(wire.client.finished());
            assert_eq!(wire.client.answer(), None);
            assert!(wire.client.diagnostic().contains("no prompt sent"));
        }
        let (mut wire, _) = session_with_modes(agy_modes("accept-edits"));
        let after = wire
            .send(json!({"jsonrpc": "2.0", "id": 3, "error": {"code": -32602, "message": "unknown mode"}}))
            .unwrap();
        assert!(after.is_empty(), "{after:?}");
        assert!(wire.client.finished());
        assert!(
            wire.client
                .diagnostic()
                .contains("session/set_mode failed: code=-32602; no prompt sent")
        );
        assert!(wire.client.diagnostic().contains("mode=accept-edits"));
        assert!(!wire.client.diagnostic().contains("unknown mode"));
    }

    #[test]
    fn mode_change_must_be_confirmed_without_conflicts_or_cancellation() {
        let ack = |result: Value| json!({"jsonrpc":"2.0","id":3,"result":result});
        for invalid in [Value::Null, json!(true), json!({"currentModeId":"auto"})] {
            let (mut wire, _) = session_with_modes(agy_modes("auto"));
            assert!(wire.send(ack(invalid)).is_err());
            assert!(wire.client.violated());
        }
        let conflict = json!({"jsonrpc":"2.0","method":"session/update","params":{
            "sessionId":SESSION,"update":{"sessionUpdate":"current_mode_update","currentModeId":"auto"}
        }});
        let ok = ack(json!({}));
        for batch in [format!("{conflict}\n{ok}\n"), format!("{ok}\n{conflict}\n")] {
            let (mut wire, _) = session_with_modes(agy_modes("auto"));
            assert!(wire.event(OutputStream::Stdout, batch.as_bytes()).is_err());
            assert!(wire.client.out.is_empty());
            assert!(wire.client.violated());
        }
        let (mut wire, _) = session_with_modes(agy_modes("auto"));
        assert!(wire.client.cancel().is_empty());
        assert!(wire.send(ok).unwrap().is_empty());
        assert!(wire.client.finished());
        assert_eq!(wire.client.answer(), None);
    }

    #[test]
    fn diagnostics_omit_free_form_agent_data_on_failure() {
        let (mut wire, _) = Wire::new();
        let mut init = initialized(1);
        init["result"]["agentInfo"]["name"] = json!("private-agent");
        init["result"]["agentCapabilities"] =
            json!({"privateCapability":true,"_meta":{"loadSession":true}});
        wire.send(init).unwrap();
        wire.send(json!({"jsonrpc":"2.0","id":1,"result":{
            "sessionId":"private-session","modes":agy_modes("private-mode")
        }}))
        .unwrap();
        wire.send(
            json!({"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"private-error"}}),
        )
        .unwrap();
        let diagnostic = wire.client.diagnostic();
        assert!(!diagnostic.contains("private"));
        assert!(diagnostic.contains("capabilities=none; session_sha256="));
        assert!(diagnostic.contains("mode=other"));
    }

    #[test]
    fn leaving_the_asking_mode_mid_turn_refuses_the_turn() {
        let (mut wire, _) = Wire::prompting();
        let update = |mode: Value| json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": SESSION, "update": {"sessionUpdate": "current_mode_update", "currentModeId": mode}}});
        assert!(wire.send(update(json!("default"))).unwrap().is_empty());
        assert_eq!(wire.client.refusal(), None);
        assert_eq!(
            wire.send(update(json!("auto"))).unwrap(),
            vec![
                json!({"jsonrpc": "2.0", "method": "session/cancel", "params": {"sessionId": SESSION}})
            ]
        );
        assert_eq!(wire.client.refusal(), Some(Refusal::LeftAskingMode));
        wire.send(stopped("end_turn")).unwrap();
        assert_eq!(wire.client.answer(), None);
        assert!(
            wire.client
                .diagnostic()
                .contains("refused=left-asking-mode")
        );
        let (mut wire, _) = Wire::prompting();
        wire.send(update(Value::Null)).unwrap();
        assert_eq!(wire.client.refusal(), Some(Refusal::LeftAskingMode));
    }

    #[test]
    fn wrong_protocol_version_sends_no_session_or_prompt() {
        let (mut wire, _) = Wire::new();
        assert!(wire.send(initialized(2)).unwrap().is_empty());
        assert!(wire.client.finished());
        assert_eq!(wire.client.answer(), None);
        assert!(wire.client.diagnostic().contains("no prompt sent"));
        assert!(wire.client.diagnostic().contains("protocolVersion=2"));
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
        assert_eq!(
            wire.client.refusal(),
            Some(Refusal::PermissionWithoutReject)
        );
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
            br#"{"jsonrpc":"2.0","id":2,"result":{"stopReason":"refusal","stopReason":"end_turn"}}
"#,
            br#"{"jsonrpc":"2.0","method":"session/update","id":2,"result":{"stopReason":"end_turn"}}
"#,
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
                .contains("session/prompt failed: code=-32000")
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
