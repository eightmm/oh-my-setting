#![forbid(unsafe_code)]
//! Newline JSON-RPC transport and the fixed OMS MCP surface.
//!
//! The embedding executable supplies trusted source/caller paths and private
//! peer-owner location. Request arguments never select an executable.

#[macro_use]
pub mod value;
mod cancellation;
mod command;
mod extra;
mod output;
mod panel;
mod protocol;
pub use command::{Captured, CommandExecutor, CommandRequest, SubprocessExecutor};
mod peer;
mod storage;

use crate::value::{Text, Value};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

pub const MAX_REQUEST_BYTES: usize = 256 * 1024;
pub(crate) const OUTPUT_LIMIT: usize = 60_000;
pub(crate) const MAX_ANSWER: usize = 8 * 1024 * 1024;
pub(crate) const PAGE_BYTES: usize = 16 * 1024;
pub(crate) const RUN_ROOT: &str = ".oms/artifacts/mcp";
const MODERN: &str = "2026-07-28";
const FALLBACK: &str = "2025-06-18";
const PROTOCOLS: &[&str] = &[MODERN, "2025-11-25", FALLBACK, "2025-03-26"];
const META_PROTOCOL: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const EXTENSION: &str = "io.modelcontextprotocol/tasks";
const GRAPH_URI: &str = "ui://oms/project-graph/v2.html";
const GRAPH_V1_URI: &str = "ui://oms/project-graph/v1.html";
const MIME: &str = "text/html;profile=mcp-app";
const CORE: [&str; 14] = [
    "oms_inbox",
    "oms_repo_state",
    "oms_panel_snapshot",
    "oms_handoffs",
    "oms_handoff_show",
    "oms_journal",
    "oms_peer_start",
    "oms_peer_result",
    "oms_peer_operations",
    "oms_output_read",
    "oms_project_graph_render",
    "oms_project_graph_query",
    "oms_project_graph_trace",
    "oms_project_graph_affected",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolProfile {
    Core,
    Full,
    ChatGptPanel,
    McpApp,
}
impl ToolProfile {
    fn is_panel(self) -> bool {
        matches!(self, Self::ChatGptPanel | Self::McpApp)
    }
}

/// Immutable process configuration; it confers no request or worker authority.
#[derive(Clone, Debug)]
pub struct Config {
    pub profile: ToolProfile,
    pub tasks_extension: bool,
    /// Trusted private executable invoking [`peer_owner`] with its OS arguments.
    /// This is a bundled native helper, never an arbitrary command from a client.
    pub peer_owner: PathBuf,
    /// Absolute native `oms` executable pinned by the host. When set it is the
    /// only program MCP verbs and the peer owner run; no search is attempted.
    pub oms_program: Option<PathBuf>,
}
impl Config {
    pub fn from_env(peer_owner: PathBuf) -> Result<Self, &'static str> {
        let profile = match std::env::var("OMS_MCP_TOOL_PROFILE").as_deref() {
            Err(std::env::VarError::NotPresent) | Ok("core") => ToolProfile::Core,
            Ok("full") => ToolProfile::Full,
            Ok("chatgpt-panel") => ToolProfile::ChatGptPanel,
            Ok("mcp-app") => ToolProfile::McpApp,
            _ => return Err("error: unknown OMS_MCP_TOOL_PROFILE"),
        };
        Ok(Self {
            profile,
            tasks_extension: std::env::var("OMS_MCP_TASKS_EXTENSION").as_deref() == Ok("1"),
            peer_owner,
            oms_program: None,
        })
    }
}

pub(crate) fn tools() -> &'static [Value] {
    static TOOLS: OnceLock<Vec<Value>> = OnceLock::new();
    TOOLS
        .get_or_init(|| {
            crate::value::from_str(include_str!("tools.json"))
                .expect("compiled canonical definitions")
                .as_array()
                .unwrap()
                .clone()
        })
        .as_slice()
}
fn definitions(profile: ToolProfile) -> Value {
    if profile.is_panel() {
        return panel::definitions(profile);
    }
    Value::Array(tools().iter().filter(|t| profile == ToolProfile::Full || CORE.contains(&t["name"].as_str().unwrap())).map(|t| {
        let mut d = json!({"name":t["name"], "description":t["description"], "inputSchema":{"type":"object","properties":t["properties"],"required":t.get("required").cloned().unwrap_or_else(|| json!([]))}});
        for key in ["annotations", "title", "outputSchema"] {
            if let Some(v) = t.get(key) { d[key] = v.clone(); }
        }
        if let Some(uri) = t.get("ui_resource") {
            d["_meta"] = json!({"ui":{"resourceUri":uri},"openai/outputTemplate":uri,"openai/toolInvocation/invoking":"Rendering project graph…","openai/toolInvocation/invoked":"Project graph ready."});
        }
        d
    }).collect())
}
fn meta(params: &Value) -> &Value {
    &params["_meta"]
}
fn reply(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
pub(crate) fn error(id: &Value, code: i32, message: impl Into<String>) -> Value {
    let message: String = message.into();
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
#[derive(Debug)]
pub(crate) enum ToolError {
    Text(Text),
    InvalidField,
}
impl From<String> for ToolError {
    fn from(s: String) -> Self {
        Self::Text(s.into())
    }
}
impl From<&str> for ToolError {
    fn from(s: &str) -> Self {
        Self::Text(s.into())
    }
}
impl From<Text> for ToolError {
    fn from(s: Text) -> Self {
        Self::Text(s)
    }
}
pub(crate) type ToolResult = Result<Text, ToolError>;
pub(crate) const FIELD_ERROR: &str = "invalid or oversized request field";
pub(crate) fn pretty(value: &Value) -> Text {
    value::encode(value, false, true, false, false)
}
pub(crate) fn text<'a>(args: &'a Value, name: &str, limit: usize) -> Result<&'a str, String> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(""),
        Some(Value::String(s)) => {
            let s = s
                .as_str()
                .ok_or_else(|| format!("error: {name} must be valid UTF-8 text"))?;
            if s.len() > limit {
                return Err(format!("error: {name} exceeds {limit}-byte limit"));
            }
            if s.contains('\0') {
                return Err(format!("error: {name} contains a NUL byte"));
            }
            Ok(s)
        }
        _ => Err(format!("error: {name} must be a string")),
    }
}
pub(crate) fn integer(
    args: &Value,
    name: &str,
    default: i64,
    low: i64,
    high: i64,
) -> Result<i64, String> {
    match args.get(name) {
        None => Ok(default),
        Some(v) if v.as_i64().is_some_and(|n| (low..=high).contains(&n)) => Ok(v.as_i64().unwrap()),
        _ => Err(format!(
            "error: {name} must be an integer from {low} to {high}"
        )),
    }
}
pub(crate) fn matches(pattern: &str, s: &str) -> bool {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    static PATTERNS: OnceLock<Mutex<HashMap<String, Arc<regex::Regex>>>> = OnceLock::new();
    let mut cache = PATTERNS
        .get_or_init(Mutex::default)
        .lock()
        .expect("pattern cache");
    let compiled = cache
        .entry(pattern.into())
        .or_insert_with(|| {
            Arc::new(regex::Regex::new(&format!("\\A(?:{pattern})\\z")).expect("fixed pattern"))
        })
        .clone();
    drop(cache);
    compiled.is_match(s)
}
pub(crate) fn answer_name(s: &str) -> bool {
    use unicode_general_category::{GeneralCategory::*, get_general_category};
    s.strip_suffix(".md").is_some_and(|stem| {
        (1..=240).contains(&stem.chars().count())
            && stem.chars().all(|c| {
                matches!(c, '.' | '-' | '_')
                    || matches!(
                        get_general_category(c),
                        UppercaseLetter
                            | LowercaseLetter
                            | TitlecaseLetter
                            | ModifierLetter
                            | OtherLetter
                            | DecimalNumber
                            | LetterNumber
                            | OtherNumber
                    )
            })
    })
}
pub(crate) use oms_command_operations::peer_operations::is_mcp_operation_id as operation;
pub(crate) fn thread_id(s: &str) -> bool {
    matches("[A-Za-z0-9._][A-Za-z0-9._-]{0,127}", s)
}
pub(crate) fn delegated() -> bool {
    std::env::var("OMS_HARNESS_CHILD").as_deref() == Ok("1")
        || std::env::var_os("OMS_HARNESS_DELEGATE_DEPTH").is_some_and(|value| value != "0")
}
pub(crate) use oms_command_operations::peer_operations::whitespace;
pub(crate) fn prefix_chars(s: &str, limit: usize) -> String {
    s.chars().take(limit).collect()
}

/// One persistent session. Tool definitions and trusted version are captured
/// once; mutable authority, receipts and run state are acquired per action.
#[derive(Clone)]
pub struct Server<'a> {
    pub(crate) source_root: PathBuf,
    pub(crate) caller_cwd: PathBuf,
    pub(crate) interrupted: &'a AtomicBool,
    pub(crate) config: Config,
    pub(crate) executor: Arc<dyn CommandExecutor>,
    pub(crate) lead_turns: panel::LeadTurnCache,
    pub(crate) project_cards: panel::ProjectCardRefresher,
    pub(crate) open_snapshot: bool,
    protocol: &'static str,
    /// A legacy protocol was negotiated through `initialize` (here or before
    /// a handoff); `protocol` alone cannot tell, as it defaults to one.
    initialized: bool,
    info: Value,
    definitions: Value,
}
impl<'a> Server<'a> {
    pub fn new(
        source_root: &Path,
        caller_cwd: &Path,
        interrupted: &'a AtomicBool,
        config: Config,
    ) -> io::Result<Self> {
        let executor = Arc::new(
            SubprocessExecutor::resolve(config.oms_program.as_deref(), &config.peer_owner)
                .map_err(io::Error::other)?,
        );
        Self::with_executor(source_root, caller_cwd, interrupted, config, executor)
    }
    /// Like [`Server::new`], with the host supplying how OMS verbs run.
    pub fn with_executor(
        source_root: &Path,
        caller_cwd: &Path,
        interrupted: &'a AtomicBool,
        config: Config,
        executor: Arc<dyn CommandExecutor>,
    ) -> io::Result<Self> {
        let source_root = source_root.canonicalize()?;
        let caller_cwd = caller_cwd.canonicalize()?;
        if !source_root.is_dir() || !caller_cwd.is_dir() {
            return Err(io::Error::other("source and caller must be directories"));
        }
        let version = std::fs::read_to_string(source_root.join("VERSION"))
            .unwrap_or_else(|_| "unknown".into());
        let definitions = definitions(config.profile);
        Ok(Self {
            source_root,
            caller_cwd,
            interrupted,
            config,
            executor: Arc::clone(&executor),
            lead_turns: panel::LeadTurnCache::default(),
            project_cards: panel::ProjectCardRefresher::new(executor),
            open_snapshot: true,
            protocol: FALLBACK,
            initialized: false,
            info: json!({"name":"oh-my-setting","version":version.trim_matches(crate::whitespace)}),
            definitions,
        })
    }
    pub(crate) fn repo(&self, args: &Value) -> Result<PathBuf, ToolError> {
        let raw = text(args, "repo", 4096)?;
        let path = if raw.is_empty() {
            self.caller_cwd.clone()
        } else {
            self.caller_cwd.join(raw)
        };
        if !path.is_dir() {
            let label = if raw.is_empty() {
                self.caller_cwd.as_path()
            } else {
                Path::new(raw)
            };
            return Err(Text::join(&[
                "error: no such repository directory: ".into(),
                Text::path(label.as_os_str()),
            ])
            .into());
        }
        Ok(path
            .canonicalize()
            .map_err(|e| format!("error: invalid repository path: {e}"))?)
    }
    /// Continue legacy context negotiated by another build on the same stdio.
    /// Modern metadata remains per request; a modern, unsupported or empty
    /// hint does not replace legacy context (the default on a newly created
    /// server) and does not mark the session initialized.
    pub fn resume(&mut self, protocol: &str) {
        if let Some(p) = PROTOCOLS.iter().find(|p| **p != MODERN && **p == protocol) {
            self.protocol = p;
            self.initialized = true;
        }
    }
    /// After a handoff to a newer build, tell a client that negotiated
    /// `listChanged` through `initialize` that both lists may differ. A
    /// modern-only client requested no notifications, so it gets none.
    pub fn announce_list_changes(&self, writer: &mut impl Write) -> io::Result<()> {
        if !self.initialized {
            return Ok(());
        }
        for method in [
            "notifications/tools/list_changed",
            "notifications/resources/list_changed",
        ] {
            write_response(writer, Some(json!({"jsonrpc":"2.0","method":method})))?;
        }
        Ok(())
    }
    fn protocol(&self, params: &Value) -> &'static str {
        protocol::version(params, self.protocol, PROTOCOLS)
    }
    fn capabilities(&self, protocol: &str) -> Value {
        // Lists change only when an in-place handoff serves a newer build. Modern
        // list-change delivery needs subscriptions/listen, which is not served.
        let mut c = if protocol == MODERN {
            json!({"tools":{},"resources":{"subscribe":false}})
        } else {
            json!({"tools":{"listChanged":true},"resources":{"subscribe":false,"listChanged":true}})
        };
        if !self.config.profile.is_panel() && self.config.tasks_extension && protocol == MODERN {
            c["extensions"] = json!({EXTENSION:{}});
        }
        c
    }
    fn task_capable(&self, params: &Value) -> bool {
        self.config.tasks_extension
            && self.protocol(params) == MODERN
            && meta(params)[META_CAPABILITIES]["extensions"]
                .as_object()
                .is_some_and(|e| e.get(EXTENSION).is_some_and(Value::is_object))
    }
    fn complete(&self, mut value: Value, params: &Value, cacheable: bool) -> Value {
        if self.protocol(params) == MODERN {
            if value.get("resultType").is_none() {
                value["resultType"] = json!("complete");
            }
            if cacheable {
                value["ttlMs"] = json!(300_000);
                value["cacheScope"] = json!("private");
            }
        }
        value
    }
    /// Handle a parsed MCP record. Only an absent ID denotes a notification.
    /// The same envelope validation applies to embedded and stdio callers.
    pub fn handle(&mut self, message: &impl value::ToValue) -> Option<Value> {
        self.handle_value(&message.to_value())
    }
    fn handle_value(&mut self, message: &Value) -> Option<Value> {
        self.dispatch(message, None)
    }
    fn dispatch(&mut self, message: &Value, wait: Option<&mut peer::PeerWait>) -> Option<Value> {
        if let Err(response) = protocol::validate(message, self.protocol, PROTOCOLS) {
            return Some(response);
        }
        if let Some(items) = message.as_array() {
            let responses: Vec<_> = items
                .iter()
                .filter_map(|item| {
                    if item.is_array() {
                        Some(error(
                            &Value::Null,
                            -32600,
                            "invalid request: expected object",
                        ))
                    } else {
                        self.handle_value(item)
                    }
                })
                .collect();
            return (!responses.is_empty()).then(|| Value::Array(responses));
        }
        message.get("id")?;
        let id = &message["id"];
        let method = message["method"].as_str().expect("validated method");
        let params = &message["params"];
        let invalid_params = || error(id, -32602, "invalid params: expected object");
        let result = match method {
            "server/discover" => {
                if !params.is_null() && !params.is_object() {
                    return Some(invalid_params());
                }
                json!({"resultType":"complete","supportedVersions":PROTOCOLS,"capabilities":self.capabilities(MODERN),"_meta":{"io.modelcontextprotocol/serverInfo":self.info},"ttlMs":300_000,"cacheScope":"private"})
            }
            "initialize" => {
                if !params.is_null() && !params.is_object() {
                    return Some(invalid_params());
                }
                self.protocol = protocol::legacy_version(params, PROTOCOLS);
                self.initialized = true;
                let mut result = json!({"protocolVersion":self.protocol,"capabilities":self.capabilities(self.protocol),"serverInfo":self.info});
                if self.config.profile == ToolProfile::McpApp {
                    result["instructions"] = json!(
                        "Open OMS with oms_open_panel. In a text client, use oms_list_projects, then oms_panel_snapshot with the selected alias for project progress. These tools read host-configured OMS projects."
                    );
                }
                self.complete(result, params, false)
            }
            "ping" => self.complete(json!({}), params, false),
            "tools/list" => self.complete(json!({"tools":self.definitions}), params, true),
            _ if self.config.profile.is_panel() => {
                return Some(self.panel_request(id, method, params));
            }
            "resources/list" => {
                if !params.is_null() && !params.is_object() {
                    return Some(invalid_params());
                }
                self.complete(json!({"resources":[{"uri":GRAPH_URI,"name":"oms-project-graph","title":"OMS Project Graph","description":"Interactive bounded project graph with editable Codex instruction drafts.","mimeType":MIME}]}),params,true)
            }
            "resources/templates/list" => {
                if !params.is_null() && !params.is_object() {
                    return Some(invalid_params());
                }
                self.complete(json!({"resourceTemplates":[]}), params, true)
            }
            "resources/read" => {
                if !params.is_object() {
                    return Some(invalid_params());
                }
                if !matches!(params["uri"].as_str(), Some(GRAPH_URI | GRAPH_V1_URI)) {
                    return Some(error(
                        id,
                        -32602,
                        format!("unknown resource: {}", storage::repr(&params["uri"])),
                    ));
                }
                self.complete(json!({"contents":[{"uri":params["uri"],"mimeType":MIME,"text":include_str!("project-graph.html"),"_meta":{"ui":{"prefersBorder":true,"csp":{"connectDomains":[],"resourceDomains":[]},"permissions":{"clipboardWrite":{}}}}}]}),params,true)
            }
            "tasks/get" | "tasks/update" | "tasks/cancel" => {
                if !self.config.tasks_extension || self.protocol(params) != MODERN {
                    return Some(error(id, -32601, format!("method not found: {method}")));
                }
                if !params.is_object() {
                    return Some(invalid_params());
                }
                if !self.task_capable(params) {
                    let mut e = error(
                        id,
                        -32021,
                        format!("missing required client capability: {EXTENSION}"),
                    );
                    e["error"]["data"] =
                        json!({"requiredCapabilities":{"extensions":{EXTENSION:{}}}});
                    return Some(e);
                }
                match self.task_method(method, params) {
                    Ok(v) => v,
                    Err((code, e)) => return Some(error(id, code, e)),
                }
            }
            "tools/call" => {
                if !params.is_null() && !params.is_object() {
                    return Some(invalid_params());
                }
                let Some(name) = params["name"].as_str().filter(|n| n.len() <= 128) else {
                    return Some(error(id, -32602, "invalid tool name"));
                };
                let empty = json!({});
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => &empty,
                    Some(v) if v.is_object() => v,
                    _ => return Some(error(id, -32602, "invalid arguments: expected object")),
                };
                let Some(tool) = tools().iter().find(|t| t["name"] == name) else {
                    return Some(error(
                        id,
                        -32602,
                        format!("unknown tool: {}", storage::repr(&json!(name))),
                    ));
                };
                if name == "oms_panel_snapshot" {
                    if !args
                        .as_object()
                        .is_some_and(|fields| fields.keys().all(|key| key.as_str() == Some("repo")))
                    {
                        return Some(error(id, -32602, "expected only an optional repo"));
                    }
                    let result = self.repo(args).and_then(|repo| {
                        if delegated() && repo != self.caller_cwd {
                            return Err(
                                "Delegated workers may read only their own repository.".into()
                            );
                        }
                        self.panel_snapshot(&repo, meta(params))
                            .map_err(ToolError::from)
                    });
                    let value = match result {
                        Ok(dashboard) => panel::response(Ok(json!({"dashboard":dashboard}))),
                        Err(ToolError::Text(message)) => {
                            json!({"isError":true,"content":[{"type":"text","text":message}]})
                        }
                        Err(ToolError::InvalidField) => {
                            return Some(error(id, -32602, FIELD_ERROR));
                        }
                    };
                    return Some(reply(id, self.complete(value, params, false)));
                }
                let (text, bad, graph) = if name == "oms_project_graph_render" {
                    match self.graph(args) {
                        Ok((text, graph)) => (text, false, Some(graph)),
                        Err(ToolError::Text(text)) => (text, true, None),
                        Err(ToolError::InvalidField) => {
                            return Some(error(id, -32602, FIELD_ERROR));
                        }
                    }
                } else {
                    let output = match name {
                        "oms_peer_start" => self.start_peer(args),
                        "oms_peer_result" => match wait {
                            Some(wait) => self.poll_peer_result(args, wait)?,
                            None => self.peer_result(args),
                        },
                        "oms_peer_operations" => self.peer_operations(args),
                        "oms_memory_recall" => self.memory_recall(tool, args),
                        "oms_state_compact" => self.state_compact(tool, args),
                        "oms_failure_diagnose" => self.failure_diagnose(args),
                        "oms_symbol_slice" => self.symbol_slice(args),
                        "oms_output_read" => self.output_read(args),
                        _ => self.run_tool(tool, args),
                    };
                    match output {
                        Ok(t) => (t, false, None),
                        Err(ToolError::Text(t)) => (t, true, None),
                        Err(ToolError::InvalidField) => {
                            return Some(error(id, -32602, FIELD_ERROR));
                        }
                    }
                };
                // Peer answers can be arbitrary JSON. Only admission receipts
                // for a local launch may become tasks.
                if name == "oms_peer_start"
                    && !bad
                    && self.task_capable(params)
                    && self.repo(args).is_ok_and(|r| r == self.caller_cwd)
                {
                    if args["kind"] == "auto"
                        && let Some(task) = peer::grant_submission(args, text.as_bytes())
                    {
                        return Some(reply(id, task));
                    }
                    if matches!(args["kind"].as_str(), Some("ask" | "consult" | "advise"))
                        && let Ok(payload) = value::parse(text.as_bytes(), usize::MAX)
                        && let Ok(record) = self.task_record(&payload["operation"], false)
                    {
                        let Ok(task) = self.task_snapshot(record, false) else {
                            return Some(error(id, -32602, FIELD_ERROR));
                        };
                        return Some(reply(id, task));
                    }
                }
                let mut value = json!({"content":[{"type":"text","text":text}],"isError":bad});
                if let Some(g) = graph
                    && !bad
                {
                    value["structuredContent"] = json!({"graph":g});
                }
                self.complete(value, params, false)
            }
            _ => return Some(error(id, -32601, format!("method not found: {method}"))),
        };
        Some(reply(id, result))
    }
}

/// Serve bounded newline records, draining an oversized record before recovery.
/// Blocking readers must be interruptible by the embedding process; the atomic
/// flag is observed between records and while waiting on child operations. A
/// reader may report EOF once the flag is set; an unterminated record read
/// before that EOF is then discarded, not dispatched.
pub fn serve<R: BufRead, W: Write>(
    source_root: &Path,
    caller_cwd: &Path,
    interrupted: &AtomicBool,
    reader: &mut R,
    writer: &mut W,
    config: Config,
) -> io::Result<()> {
    let mut server = Server::new(source_root, caller_cwd, interrupted, config)?;
    serve_server(&mut server, interrupted, None, reader, writer).map(drop)
}
/// [`serve`] with a host-supplied [`CommandExecutor`] (for example an
/// in-process router that never spawns a child).
pub fn serve_with_services<R: BufRead, W: Write>(
    source_root: &Path,
    caller_cwd: &Path,
    interrupted: &AtomicBool,
    reader: &mut R,
    writer: &mut W,
    config: Config,
    executor: Arc<dyn CommandExecutor>,
) -> io::Result<()> {
    let mut server = Server::with_executor(source_root, caller_cwd, interrupted, config, executor)?;
    serve_server(&mut server, interrupted, None, reader, writer).map(drop)
}
fn serve_server<R: BufRead, W: Write>(
    server: &mut Server<'_>,
    interrupted: &AtomicBool,
    handoff: Option<&AtomicBool>,
    reader: &mut R,
    writer: &mut W,
) -> io::Result<bool> {
    read_records(interrupted, handoff, reader, |record| {
        let response = match record {
            Ok(message) => server.handle_value(&message),
            Err(error) => Some(error),
        };
        write_response(writer, response)
    })
}

fn write_response(writer: &mut impl Write, response: Option<Value>) -> io::Result<()> {
    if let Some(mut value) = response {
        let sanitize = |value: &mut Value| {
            if value::wire_compatible(value) {
                return;
            }
            // Preserve correlation when an internal artifact contained a
            // Python-only number; never serialize NaN/Infinity onto MCP.
            *value = error(
                value
                    .get("id")
                    .filter(|id| protocol::valid_id(id))
                    .unwrap_or(&Value::Null),
                -32603,
                "response contains a non-JSON number",
            );
        };
        if let Value::Array(items) = &mut value {
            for item in items {
                sanitize(item);
            }
        } else {
            sanitize(&mut value);
        }
        writer.write_all(value::encode(&value, true, false, false, false).as_bytes())?;
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
    Ok(())
}

/// Returns true when it stopped for a handoff: `handoff` was set and the
/// reader reported `Interrupted` with no record partly read, so nothing it
/// consumed is left unanswered.
fn read_records(
    interrupted: &AtomicBool,
    handoff: Option<&AtomicBool>,
    reader: &mut impl BufRead,
    mut handle: impl FnMut(Result<Value, Value>) -> io::Result<()>,
) -> io::Result<bool> {
    loop {
        if interrupted.load(Ordering::Relaxed) {
            break;
        }
        let mut record = Vec::new();
        let mut oversize = false;
        let mut seen = false;
        let mut ended = false;
        loop {
            let buffer = match reader.fill_buf() {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                    if !seen && handoff.is_some_and(|h| h.load(Ordering::SeqCst)) {
                        return Ok(true);
                    }
                    continue;
                }
                result => result?,
            };
            if buffer.is_empty() {
                break;
            }
            seen = true;
            let count = buffer
                .iter()
                .position(|b| *b == b'\n')
                .map_or(buffer.len(), |n| n + 1);
            ended = buffer[count - 1] == b'\n';
            if !oversize {
                if record.len() + count > MAX_REQUEST_BYTES {
                    oversize = true;
                    record.clear();
                } else {
                    record.extend_from_slice(&buffer[..count]);
                }
            }
            reader.consume(count);
            if ended {
                break;
            }
        }
        // A shutdown-interrupted read ends like EOF; never dispatch its partial record.
        if !seen || (!ended && interrupted.load(Ordering::Relaxed)) {
            break;
        }
        let parsed = if oversize {
            Err(error(
                &Value::Null,
                -32600,
                format!("request exceeds {MAX_REQUEST_BYTES}-byte limit"),
            ))
        } else if let Ok(line) = std::str::from_utf8(&record) {
            let line = line.trim_matches([' ', '\t', '\r', '\n']);
            if line.is_empty() {
                continue;
            }
            value::parse_wire(line.as_bytes(), MAX_REQUEST_BYTES)
                .map_err(|_| error(&Value::Null, -32700, "parse error"))
        } else {
            Err(error(&Value::Null, -32700, "parse error"))
        };
        handle(parsed)?;
    }
    Ok(false)
}

impl Server<'_> {
    /// Serve native stdio. Desktop content tabs may fetch their document while
    /// a project query is running. All profiles serialize blocking tool/task
    /// calls on one bounded worker, leaving input free to receive cancellation.
    /// Cancellation skips queued work and suppresses its replies. An already
    /// running domain operation finishes safely; it is not a project/task stop.
    /// A handoff stops reading at a record boundary, drains accepted work with
    /// cancelled replies suppressed, and returns the legacy protocol negotiated
    /// through `initialize`, or an empty string (which [`Server::resume`]
    /// ignores) when there was none; unread input stays on stdin.
    pub fn serve_connection(
        mut self,
        reader: &mut impl BufRead,
        writer: &mut (impl Write + Send),
        handoff: Option<&AtomicBool>,
    ) -> io::Result<Option<&'static str>> {
        let protocol = |handed: bool, server: &Self| {
            handed.then_some(if server.initialized {
                server.protocol
            } else {
                ""
            })
        };
        let mut runtime = self.clone();
        self.open_snapshot = false;
        let in_flight = AtomicUsize::new(0);
        let writer = std::sync::Mutex::new((writer, cancellation::Requests::default()));
        let write = |response| {
            write_response(
                writer
                    .lock()
                    .map_err(|_| io::Error::other("MCP writer unavailable"))?
                    .0,
                response,
            )
        };
        let finish = |frame: &cancellation::Frame, response, runtime: bool| {
            let mut out = writer
                .lock()
                .map_err(|_| io::Error::other("MCP writer unavailable"))?;
            // Cancellation, registry retirement and the last decision to send
            // share the writer lock. No later cancellation can race a flush.
            let response = out.1.finish(frame, response);
            if runtime {
                in_flight.fetch_sub(1, Ordering::AcqRel);
            }
            write_response(out.0, response)
        };
        std::thread::scope(|scope| {
            const QUEUED: usize = 8;
            type Work = (&'static str, cancellation::Frame);
            let (queue, pending) = std::sync::mpsc::sync_channel::<Work>(QUEUED);
            let worker = scope.spawn(move || -> io::Result<()> {
                use std::sync::mpsc::RecvTimeoutError;
                use std::time::Instant;
                let mut sleeping: Vec<(Instant, Work)> = Vec::new();
                let mut draining = false;
                loop {
                    let (version, mut frame) = if let Some((index, (next, _))) =
                        sleeping.iter().enumerate().min_by_key(|(_, (at, _))| *at)
                    {
                        let delay = next.saturating_duration_since(Instant::now());
                        if draining || delay.is_zero() {
                            sleeping.remove(index).1
                        } else {
                            match pending.recv_timeout(delay) {
                                Ok(work) => work,
                                Err(RecvTimeoutError::Timeout) => sleeping.remove(index).1,
                                Err(RecvTimeoutError::Disconnected) => {
                                    draining = true;
                                    sleeping.remove(index).1
                                }
                            }
                        }
                    } else {
                        let Ok(work) = pending.recv() else { break };
                        work
                    };
                    if runtime.interrupted.load(Ordering::Relaxed) {
                        finish(&frame, None, true)?;
                        break;
                    }
                    runtime.protocol = version;
                    let response = frame.run(&mut runtime, draining);
                    if let Some(wake) = frame.wake() {
                        sleeping.push((wake, (version, frame)));
                    } else {
                        finish(&frame, response, true)?;
                    }
                }
                Ok(())
            });
            let input = read_records(self.interrupted, handoff, reader, |record| {
                let request = match record {
                    Ok(message) => message,
                    Err(error) => return write(Some(error)),
                };
                if cancellation::notification(&request) {
                    writer
                        .lock()
                        .map_err(|_| io::Error::other("MCP writer unavailable"))?
                        .1
                        .cancel(&request);
                    return Ok(());
                }
                if request.is_array()
                    && let Err(response) = protocol::validate(&request, self.protocol, PROTOCOLS)
                {
                    return write(Some(response));
                }
                let blocking = |request: &Value| {
                    if self.config.profile.is_panel() {
                        panel::runtime_request(request)
                    } else {
                        request.get("id").is_some()
                            && matches!(
                                request["method"].as_str(),
                                Some("tools/call" | "tasks/get" | "tasks/update" | "tasks/cancel")
                            )
                    }
                };
                let is_runtime = blocking(&request)
                    || request.as_array().is_some_and(|items| {
                        items
                            .iter()
                            .any(|item| blocking(item) || panel::open_request(item))
                    });
                let is_open =
                    self.config.profile.is_panel() && !is_runtime && panel::open_request(&request);
                let frame = writer
                    .lock()
                    .map_err(|_| io::Error::other("MCP writer unavailable"))?
                    .1
                    .register(request);
                let mut frame = match frame {
                    Ok(frame) => frame,
                    Err(response) => return write(Some(response)),
                };
                if !is_runtime && !(is_open && in_flight.load(Ordering::Acquire) == 0) {
                    let response = frame.run(&mut self, true);
                    return finish(&frame, response, false);
                }
                // A sleeping read still owns its original admission slot.
                if in_flight.fetch_add(1, Ordering::AcqRel) > QUEUED {
                    return finish(&frame, frame.busy(self.protocol, PROTOCOLS), true);
                }
                match queue.try_send((self.protocol, frame)) {
                    Ok(()) => Ok(()),
                    Err(std::sync::mpsc::TrySendError::Full((_, mut frame))) => {
                        let response = if is_open {
                            frame.run(&mut self, true)
                        } else {
                            frame.busy(self.protocol, PROTOCOLS)
                        };
                        finish(&frame, response, true)
                    }
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                        in_flight.fetch_sub(1, Ordering::AcqRel);
                        Err(io::Error::other("OMS panel worker stopped"))
                    }
                }
            });
            drop(queue);
            worker
                .join()
                .map_err(|_| io::Error::other("OMS panel worker stopped"))??;
            Ok(protocol(input?, &self))
        })
    }
}

/// Private native owner entry, for a bundled executable only. Arguments are
/// SOURCE_ROOT, REPO, OPERATION and an optional OMS_PROGRAM (the absolute native
/// `oms` the server resolved); no command strings or launch modes. Without
/// OMS_PROGRAM the owner resolves `oms` itself and fails before publishing `pid`.
pub fn peer_owner(arguments: &[std::ffi::OsString]) -> io::Result<()> {
    peer::owner(arguments)
}

#[cfg(test)]
mod read_records_tests {
    use super::*;

    /// Serves `chunks` in order, where `None` is one `Interrupted` read as the
    /// stdio wake reader reports a handoff signal; then reports EOF. With
    /// `signal`, the shutdown flag is set at that EOF.
    struct Input<'a> {
        chunks: Vec<Option<&'a [u8]>>,
        flag: &'a AtomicBool,
        signal: bool,
    }
    impl io::Read for Input<'_> {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            unreachable!("read_records uses BufRead")
        }
    }
    impl BufRead for Input<'_> {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            while self.chunks.first() == Some(&Some(&[][..])) {
                self.chunks.remove(0);
            }
            match self.chunks.first() {
                Some(None) => {
                    self.chunks.remove(0);
                    Err(io::ErrorKind::Interrupted.into())
                }
                Some(Some(bytes)) => Ok(bytes),
                None => {
                    if self.signal {
                        self.flag.store(true, Ordering::SeqCst);
                    }
                    Ok(&[])
                }
            }
        }
        fn consume(&mut self, n: usize) {
            if let Some(Some(bytes)) = self.chunks.first_mut() {
                *bytes = &bytes[n..];
            }
        }
    }

    fn dispatched(chunks: Vec<Option<&[u8]>>, signal: bool, handoff: bool) -> (usize, bool) {
        let flag = AtomicBool::new(false);
        let handoff = AtomicBool::new(handoff);
        let mut input = Input {
            chunks,
            flag: &flag,
            signal,
        };
        let mut count = 0;
        let handed = read_records(&flag, Some(&handoff), &mut input, |record| {
            assert!(record.is_ok());
            count += 1;
            Ok(())
        })
        .unwrap();
        (count, handed)
    }

    #[test]
    fn shutdown_discards_only_an_unterminated_record() {
        let partial = &br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#[..];
        assert_eq!(dispatched(vec![Some(partial)], true, false), (0, false));
        assert_eq!(dispatched(vec![Some(partial)], false, false), (1, false));
        let complete = &b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n"[..];
        assert_eq!(dispatched(vec![Some(complete)], true, false), (1, false));
    }

    #[test]
    fn handoff_stops_only_between_records() {
        let (head, tail) = (&br#"{"id":1,"method":"ping""#[..], &b"}\n"[..]);
        let next = &b"{\"id\":2,\"method\":\"ping\"}\n"[..];
        // Idle: stop before reading anything.
        assert_eq!(dispatched(vec![None, Some(next)], false, true), (0, true));
        // Mid-record: finish the record, then stop at the next boundary.
        assert_eq!(
            dispatched(
                vec![Some(head), None, Some(tail), None, Some(next)],
                false,
                true
            ),
            (1, true)
        );
        // Without a requested handoff an interrupted read is retried.
        assert_eq!(
            dispatched(
                vec![None, Some(head), None, Some(tail), Some(next)],
                false,
                false
            ),
            (2, false)
        );
    }
}
