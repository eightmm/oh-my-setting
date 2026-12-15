use crate::runtime::{self as r, Result};
use oms_context::rpc::{self, Frame};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

const MAX_BYTES: usize = 4 * 1024 * 1024;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Peer {
    Mcp,
    Codex,
    Acp,
}
struct Session<'a> {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    buffer: Vec<u8>,
    total: usize,
    deadline: Instant,
    flag: &'a AtomicBool,
    label: &'static str,
    peer: Peer,
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let Some(pid) = rustix::process::Pid::from_raw(self.child.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl<'a> Session<'a> {
    /// Starts one newline JSON-RPC peer; its stderr is discarded because it may hold account details.
    fn start(
        mut command: Command,
        peer: Peer,
        bound: Duration,
        flag: &'a AtomicBool,
    ) -> Result<Self> {
        let label = match peer {
            Peer::Mcp => "MCP server",
            Peer::Codex => "Codex app-server",
            Peer::Acp => "ACP agent",
        };
        command
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().map_err(|_| {
            r::Error(
                2,
                format!("could not start {label}; command details withheld"),
            )
        })?;
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let io = Session {
            child,
            input,
            output,
            buffer: Vec::new(),
            total: 0,
            deadline: Instant::now() + bound,
            flag,
            label,
            peer,
        };
        for fd in [
            &io.input as &dyn std::os::fd::AsFd,
            &io.output as &dyn std::os::fd::AsFd,
        ] {
            let bounded = rustix::fs::fcntl_getfl(fd).and_then(|flags| {
                rustix::fs::fcntl_setfl(fd, flags | rustix::fs::OFlags::NONBLOCK)
            });
            if bounded.is_err() {
                return r::fail(format!("cannot bound {label} pipe"));
            }
        }
        Ok(io)
    }
    fn check(&self) -> Result<()> {
        r::check(self.flag)?;
        if Instant::now() >= self.deadline {
            return Err(r::Error(
                124,
                format!("{} probe timed out; nothing recorded", self.label),
            ));
        }
        Ok(())
    }
    fn send(&mut self, value: Value) -> Result<()> {
        // MCP and ACP stdio are newline-delimited compact JSON, never pretty JSON.
        let mut raw = serde_json::to_vec(&value)
            .map_err(|_| r::Error(2, format!("cannot encode {} request", self.label)))?;
        raw.push(b'\n');
        let mut pos = 0;
        while pos < raw.len() {
            self.check()?;
            match self.input.write(&raw[pos..]) {
                Ok(0) => return r::fail(format!("{} closed input", self.label)),
                Ok(n) => pos += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(_) => return r::fail(format!("{} input failed", self.label)),
            }
        }
        Ok(())
    }
    fn reply(&mut self, id: u64) -> Result<Value> {
        self.read_reply(id, None)
    }
    fn read_reply(&mut self, id: u64, acp_method: Option<&str>) -> Result<Value> {
        loop {
            self.check()?;
            if let Some(n) = self.buffer.iter().position(|b| *b == b'\n') {
                let raw = self.buffer.drain(..=n).collect::<Vec<_>>();
                let value = match rpc::object(&raw, MAX_BYTES) {
                    Ok(value) => value,
                    Err(_) if !raw.trim_ascii_start().starts_with(b"{") => continue,
                    Err(_) => return r::fail(format!("malformed {} frame", self.label)),
                };
                match rpc::classify(&value, self.peer == Peer::Codex) {
                    Ok(Frame::Call(method, Some(peer), _)) => {
                        self.send(if self.peer == Peer::Mcp && method == "ping" {
                            rpc::response(peer, json!({}))
                        } else {
                            rpc::method_not_found(peer)
                        })?;
                    }
                    Ok(Frame::Reply(peer, result)) if peer.as_u64() == Some(id) => {
                        if acp_method == Some("session/close")
                            && result.is_err_and(|e| e["code"] == -32002)
                        {
                            return Ok(json!({}));
                        }
                        let value = result.map_err(|e| {
                            if let Some(method) = acp_method {
                                let code = e["code"].as_i64().unwrap_or_default();
                                return r::Error(
                                    2,
                                    format!("ACP {method} rejected (code {code}); no prompt sent"),
                                );
                            }
                            r::Error(
                                2,
                                format!("{} rejected request; response not printed", self.label),
                            )
                        })?;
                        if !value.is_object() {
                            return r::fail(format!(
                                "{} response has no result object",
                                self.label
                            ));
                        }
                        return Ok(value.clone());
                    }
                    Ok(_) => continue,
                    Err(error) => return r::fail(format!("{}: {error}", self.label)),
                }
            }
            let mut chunk = [0u8; 65536];
            match self.output.read(&mut chunk) {
                Ok(0) => return r::fail(format!("{} closed output", self.label)),
                Ok(n) => {
                    self.total += n;
                    if self.total > MAX_BYTES {
                        return r::fail(format!(
                            "{} probe exceeded 4 MiB output limit",
                            self.label
                        ));
                    }
                    self.buffer.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                Err(_) => return r::fail(format!("{} output failed", self.label)),
            }
        }
    }
}
pub(crate) fn run(spec: &Value, cwd: &Path, flag: &AtomicBool) -> Result<Value> {
    r::check(flag)?;
    if ["url", "httpUrl", "serverUrl"]
        .iter()
        .any(|k| spec.get(k).is_some())
        || spec
            .get("type")
            .or_else(|| spec.get("transport"))
            .is_some_and(|v| v != "stdio")
        || spec["disabled"] == true
        || spec["enabled"] == false
    {
        return r::fail("MCP probe requires an enabled local stdio server");
    }
    let name = spec["command"]
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
        .ok_or_else(|| r::Error(2, "MCP probe requires a command".into()))?;
    let args = match spec.get("args") {
        None => Vec::new(),
        Some(v) => v
            .as_array()
            .ok_or_else(|| r::Error(2, "MCP arguments must be an array".into()))?
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.contains('\0'))
                    .ok_or_else(|| r::Error(2, "MCP arguments must be strings".into()))
            })
            .collect::<Result<Vec<_>>>()?,
    };
    let mut command = Command::new(name);
    command.args(args).current_dir(cwd).env_clear();
    for key in ["PATH", "LANG", "TMPDIR"] {
        if let Some(v) = std::env::var_os(key) {
            command.env(key, v);
        }
    }
    if let Some(vars) = spec.get("env") {
        for (key, value) in vars
            .as_object()
            .ok_or_else(|| r::Error(2, "MCP environment must be an object".into()))?
        {
            let value = value
                .as_str()
                .ok_or_else(|| r::Error(2, "MCP environment values must be strings".into()))?;
            if key.is_empty() || key.contains(['=', '\0']) || value.contains('\0') {
                return r::fail("invalid MCP environment entry");
            }
            command.env(key, value);
        }
    }
    let seconds = match std::env::var("OMS_MCP_PROBE_TIMEOUT") {
        Ok(s) => s
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .unwrap_or(15.0)
            .clamp(1.0, 120.0),
        Err(_) => 15.0,
    };
    let mut io = Session::start(command, Peer::Mcp, Duration::from_secs_f64(seconds), flag)?;
    io.send(rpc::request(1,"initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"oms-doctor-mcp-probe","version":"1"}})))?;
    io.reply(1)?;
    io.send(rpc::notification("notifications/initialized", None))?;
    let mut tools = BTreeMap::<String, String>::new();
    let mut cursor = None;
    for page in 0..20 {
        let id = page + 2;
        let params = cursor
            .as_ref()
            .map(|c| json!({"cursor":c}))
            .unwrap_or(json!({}));
        io.send(rpc::request(id, "tools/list", params))?;
        let result = io.reply(id)?;
        let rows = result["tools"]
            .as_array()
            .ok_or_else(|| r::Error(2, "MCP tools/list returned no array".into()))?;
        for tool in rows {
            let name = tool["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| r::Error(2, "MCP tool definition has no name".into()))?;
            let raw = r::canonical_ascii(tool)?;
            if tools.insert(name.into(), r::hash(&raw)).is_some() {
                return r::fail("MCP server returned a duplicate tool name");
            }
            if tools.len() > 500 {
                return r::fail("MCP server exceeds 500 tools");
            }
        }
        cursor = match result.get("nextCursor") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.is_empty() => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return r::fail("invalid MCP continuation cursor"),
        };
        if cursor.is_none() {
            return serde_json::to_value(tools)
                .map_err(|_| r::Error(2, "cannot encode MCP tool hashes".into()));
        }
    }
    r::fail("MCP tools/list exceeds 20 pages")
}

pub(crate) fn codex_models(binary: &Path, cwd: &Path, flag: &AtomicBool) -> Result<Value> {
    let mut command = Command::new(binary);
    oms_scrub::provider_env::subscription_env(&mut command);
    command.arg("app-server").current_dir(cwd);
    let mut io = Session::start(command, Peer::Codex, Duration::from_secs(40), flag)?;
    io.send(rpc::request(
        1,
        "initialize",
        json!({"clientInfo":{"name":"oh-my-setting","title":"oh-my-setting","version":"1"}}),
    ))?;
    io.reply(1)?;
    io.send(rpc::notification("notifications/initialized", None))?;
    let mut rows = Vec::new();
    let mut cursor = None;
    for page in 0..20 {
        let id = page + 2;
        let params = cursor
            .as_ref()
            .map(|c| json!({"cursor":c}))
            .unwrap_or(json!({}));
        io.send(rpc::request(id, "model/list", params))?;
        let result = io.reply(id)?;
        for row in result["data"]
            .as_array()
            .ok_or_else(|| r::Error(2, "invalid model catalog".into()))?
        {
            if row["hidden"] == true {
                continue;
            }
            let name = row["id"]
                .as_str()
                .or_else(|| row["model"].as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| r::Error(2, "model catalog has no identity".into()))?;
            rows.push(
                json!({"id":name,"supportedReasoningEfforts":row["supportedReasoningEfforts"]}),
            );
            if rows.len() > 500 {
                return r::fail("model catalog exceeds 500 entries");
            }
        }
        cursor = result["nextCursor"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if cursor.is_none() {
            return Ok(json!(rows));
        }
    }
    r::fail("model catalog exceeds 20 pages")
}

// Only resume the disposable session issued on this connection. Never take an
// ID, model, cwd or permission from a user session or from the probe caller.
fn check_session(
    cwd: &Path,
    caps: &Value,
    mut request: impl FnMut(&str, Value) -> Result<Value>,
) -> Result<Value> {
    let capabilities = &caps["sessionCapabilities"];
    if !capabilities["close"].is_object() {
        return r::fail("ACP session check requires advertised close support");
    }
    let session = request("session/new", json!({"cwd":cwd,"mcpServers":[]}))?;
    let id = session["sessionId"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
        .ok_or_else(|| r::Error(2, "invalid ACP probe session identity".into()))?;
    request("session/close", json!({"sessionId":id}))?;
    let mut resumed = Value::Null;
    if capabilities["resume"].is_object() {
        let reply = request(
            "session/resume",
            json!({"sessionId":id,"cwd":cwd,"mcpServers":[]}),
        )?;
        request("session/close", json!({"sessionId":id}))?;
        if reply.get("sessionId").is_some_and(|v| v != id) {
            return r::fail("ACP probe resume identity mismatch");
        }
        resumed = json!(true);
    }
    // Category names alone cannot prove account binding, served model or write permissions.
    let offered = |category: &str| -> Option<bool> {
        let mut candidates = session["configOptions"]
            .as_array()?
            .iter()
            .filter(|o| o["category"] == category);
        let option = candidates.next()?;
        let current = option["currentValue"].as_str()?;
        if option["type"] != "select" || current.is_empty() || candidates.next().is_some() {
            return None;
        }
        let choices = option["options"].as_array()?;
        let count = choices
            .iter()
            .flat_map(|c| {
                c["options"]
                    .as_array()
                    .map_or(std::slice::from_ref(c), Vec::as_slice)
            })
            .filter(|c| c["value"] == current)
            .count();
        (count == 1).then_some(true)
    };
    Ok(
        json!({"closed":true,"resumed":resumed,"model_select_advertised":offered("model"),
        "model_pin_verified":false,"scoped_write_verified":false,"prompt_sent":false}),
    )
}

#[test]
fn disposable_acp_session_is_closed_and_never_prompted() {
    let mut requests = Vec::new();
    let caps = json!({"sessionCapabilities":{"close":{},"resume":{}}});
    let result=check_session(Path::new("/scratch"),&caps,|method,params|{
        requests.push(method.to_owned());
        if method=="session/new" {
            assert_eq!(params,json!({"cwd":"/scratch","mcpServers":[]}));
            return Ok(json!({"sessionId":"private","configOptions":[{"type":"select","category":"model","currentValue":"private","options":[{"value":"private"}]}]}));
        }
        assert_eq!(params["sessionId"],"private");
        Ok(json!({}))
    }).unwrap();
    assert_eq!(
        requests,
        [
            "session/new",
            "session/close",
            "session/resume",
            "session/close"
        ]
    );
    assert_eq!(result["model_select_advertised"], true);
    assert_eq!(result["resumed"], true);
    assert!(!result.to_string().contains("private"));
    assert!(check_session(Path::new("/"), &json!({}), |_, _| unreachable!()).is_err());
    assert!(
        check_session(Path::new("/"), &caps, |method, _| Ok(match method {
            "session/new" => json!({"sessionId":"own"}),
            "session/resume" => json!({"sessionId":"other"}),
            _ => json!({}),
        }))
        .is_err()
    );
}

/// Initialize only by default. No variant authenticates or prompts.
pub(crate) fn acp_initialize(
    program: &Path,
    args: &[&str],
    cwd: &Path,
    bound: Duration,
    flag: &AtomicBool,
    session_check: bool,
) -> Result<Value> {
    r::check(flag)?;
    let mut command = Command::new(program);
    command.args(args).current_dir(cwd).env_clear();
    // The agent keeps the paths to its own login, never OMS state or unrelated secrets.
    for key in [
        "HOME",
        "PATH",
        "LANG",
        "LC_ALL",
        "TMPDIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
    ] {
        if let Some(v) = std::env::var_os(key) {
            command.env(key, v);
        }
    }
    if session_check {
        // Do not read or change the operator's session database.
        command.env("HOME", cwd).env("TMPDIR", cwd);
        for k in [
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
        ] {
            command.env_remove(k);
        }
    }
    let mut io = Session::start(command, Peer::Acp, bound, flag)?;
    io.send(rpc::request(
        1,
        "initialize",
        rpc::acp_initialize("oms-doctor-acp-probe", "1"),
    ))?;
    let result = io.reply(1)?;
    let version = rpc::acp_version(&result).map_err(|e| r::Error(2, e))?;
    // Do not echo extension metadata, login commands or environment hints in a
    // diagnostic. Preserve the distinction between unreported and empty fields.
    let field = |key: &str, valid: fn(&Value) -> bool| match result.get(key) {
        None => Ok(Value::Null),
        Some(v) if valid(v) => Ok(v.clone()),
        Some(_) => Err(r::Error(
            2,
            format!("ACP initialize response has invalid {key}"),
        )),
    };
    fn capabilities(value: &mut Value) {
        match value {
            Value::Object(map) => {
                map.remove("_meta");
                map.values_mut().for_each(capabilities);
            }
            Value::Array(array) => array.iter_mut().for_each(capabilities),
            _ => {}
        }
    }
    let mut agent = field("agentInfo", |v| {
        v.is_null() || (v["name"].is_string() && v["version"].is_string())
    })?;
    if let Some(info) = agent.as_object_mut() {
        info.retain(|k, v| matches!(k.as_str(), "name" | "version" | "title") && v.is_string());
    }
    let mut methods = field("authMethods", Value::is_array)?;
    if let Some(methods) = methods.as_array_mut() {
        for method in methods {
            let Some(fields) = method.as_object_mut() else {
                return r::fail("invalid ACP authentication method");
            };
            fields.retain(|k, v| matches!(k.as_str(), "id" | "type" | "name") && v.is_string());
        }
    }
    let mut supported = result["agentCapabilities"].clone();
    capabilities(&mut supported);
    let mut report = json!({
        "protocolVersion":version,
        "reported":{"agentCapabilities":supported,"authMethods":methods,"agentInfo":agent},
    });
    if session_check {
        let mut calls = vec!["initialize".to_string()];
        report["session_check"] = check_session(cwd, &supported, |method, params| {
            calls.push(method.to_string());
            let id = calls.len() as u64;
            io.send(rpc::request(id, method, params))?;
            io.read_reply(id, Some(method))
        })?;
        report["requests"] = json!(calls);
    }
    Ok(report)
}

pub(crate) fn cached(spec: &Value, cwd: &Path, flag: &AtomicBool) -> Result<Value> {
    let Some(dir) = std::env::var_os("OMS_DOCTOR_PROBE_DIR") else {
        return run(spec, cwd, flag);
    };
    let dir = std::path::PathBuf::from(dir);
    if dir.is_symlink() || !dir.is_absolute() {
        return r::fail("doctor probe cache must be a physical absolute directory");
    }
    r::private_dir(&dir)?;
    let executable = spec["command"]
        .as_str()
        .and_then(|s| r::find(s, cwd))
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| {
            use std::os::unix::fs::MetadataExt;
            json!([m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec()])
        });
    let material = r::bytes(
        &json!({"spec":spec,"cwd":cwd,"executable":executable,"bound":std::env::var("OMS_MCP_PROBE_TIMEOUT").ok()}),
    )?;
    let file = dir.join(format!("doctor-mcp-probe-{}.json", r::hash(&material)));
    let _guard = r::lock(&file, cwd)?;
    if r::exists(&file) {
        let row = r::value(&file)?;
        if row["schema"] != 1
            || row["tools"].as_object().is_none_or(|m| {
                m.len() > 500
                    || m.values().any(|v| {
                        v.as_str().is_none_or(|s| {
                            s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    })
            })
        {
            return r::fail("invalid MCP probe cache");
        }
        return Ok(row["tools"].clone());
    }
    let tools = run(spec, cwd, flag)?;
    r::atomic(&file, &r::bytes(&json!({"schema":1,"tools":tools}))?)?;
    Ok(tools)
}
