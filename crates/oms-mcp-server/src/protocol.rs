//! Version-aware validation at the public MCP request boundary.
//! Artifact parsing and tool-specific authorization belong to their owners.
use crate::{FALLBACK, META_CAPABILITIES, META_PROTOCOL, MODERN, error, meta, value::Value};

pub(crate) const BATCH_PROTOCOL: &str = "2025-03-26";
pub(crate) const MAX_BATCH_REQUESTS: usize = 16;

fn invalid(id: &Value, message: &str) -> Value {
    error(id, -32602, message)
}

pub(crate) fn valid_id(id: &Value) -> bool {
    match id {
        Value::String(_) => id.as_str().is_some_and(|s| s.len() <= 1024),
        Value::Number(number) => number.integral(),
        _ => false,
    }
}

fn capabilities(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    for name in [
        "experimental",
        "extensions",
        "roots",
        "sampling",
        "elicitation",
    ] {
        if fields.get(name).is_some_and(|value| !value.is_object()) {
            return false;
        }
    }
    if value["extensions"]
        .as_object()
        .is_some_and(|extensions| extensions.iter().any(|(_, settings)| !settings.is_object()))
    {
        return false;
    }
    if value["roots"]
        .get("listChanged")
        .is_some_and(|v| !v.is_boolean())
    {
        return false;
    }
    for name in ["form", "url"] {
        if value["elicitation"]
            .get(name)
            .is_some_and(|v| !v.is_object())
        {
            return false;
        }
    }
    true
}

fn implementation(value: &Value) -> bool {
    value.is_object()
        && ["name", "version"]
            .iter()
            .all(|key| value[*key].as_str().is_some())
}

pub(crate) fn version(
    params: &Value,
    legacy: &'static str,
    supported: &'static [&'static str],
) -> &'static str {
    supported
        .iter()
        .copied()
        .find(|p| Some(*p) == meta(params)[META_PROTOCOL].as_str())
        .unwrap_or(legacy)
}

pub(crate) fn legacy_version(params: &Value, supported: &'static [&'static str]) -> &'static str {
    supported
        .iter()
        .copied()
        .find(|p| *p != MODERN && Some(*p) == params["protocolVersion"].as_str())
        .unwrap_or(FALLBACK)
}

pub(crate) fn batch(message: &Value, legacy: &str) -> Result<(), Value> {
    let Some(items) = message.as_array() else {
        return Ok(());
    };
    if legacy != BATCH_PROTOCOL || items.is_empty() || items.len() > MAX_BATCH_REQUESTS {
        return Err(error(
            &Value::Null,
            -32600,
            "invalid request: unsupported or oversized batch",
        ));
    }
    // A batch cannot change its era midway or carry modern requests through
    // the legacy transport. Check the whole frame before any member runs.
    if items.iter().any(|item| {
        item["method"] == "initialize"
            || meta(&item["params"])
                .get(META_PROTOCOL)
                .is_some_and(|v| v.as_str() != Some(BATCH_PROTOCOL))
    }) {
        return Err(error(
            &Value::Null,
            -32600,
            "invalid request: batch protocol mismatch",
        ));
    }
    Ok(())
}

pub(crate) fn validate(
    message: &Value,
    legacy: &'static str,
    supported: &'static [&'static str],
) -> Result<(), Value> {
    if message.is_array() {
        return batch(message, legacy);
    }
    if !message.is_object() {
        return Err(error(
            &Value::Null,
            -32600,
            "invalid request: expected object",
        ));
    }
    if let Some(id) = message.get("id") {
        if id.as_str().is_some_and(|s| s.len() > 1024) {
            return Err(error(
                &Value::Null,
                -32600,
                "invalid request: id is too long",
            ));
        }
        if !valid_id(id) {
            return Err(error(&Value::Null, -32600, "invalid request: invalid id"));
        }
    }
    // A valid id survives every later rejection, so the client can correlate
    // the error and a cancellation of that id suppresses it.
    let id = &message["id"];
    if message["jsonrpc"] != "2.0" {
        return Err(error(id, -32600, "invalid request: jsonrpc must be 2.0"));
    }
    if message["method"].is_string() && message["method"].as_str().is_none() {
        return Err(error(id, -32600, "invalid request: invalid method"));
    }
    let Some(method) = message["method"].as_str() else {
        return Err(error(
            id,
            -32600,
            "invalid request: method must be a string",
        ));
    };
    if method.len() > 128 {
        return Err(error(id, -32600, "invalid request: method is too long"));
    }
    // A well-formed notification never dispatches a tool or emits a response,
    // including when its optional params would be invalid for a request.
    if message.get("id").is_none() {
        return Ok(());
    }
    if !crate::value::wire_compatible(message) {
        return Err(error(id, -32600, "invalid request: non-JSON number"));
    }
    if message.get("params").is_some_and(|v| !v.is_object()) {
        return Err(invalid(id, "invalid params: expected object"));
    }
    let params = &message["params"];
    let metadata = meta(params);
    if params.get("_meta").is_some_and(|v| !v.is_object()) {
        return Err(invalid(id, "invalid params: _meta must be an object"));
    }
    if let Some(requested) = metadata.get(META_PROTOCOL) {
        let Some(requested) = requested.as_str() else {
            return Err(invalid(id, "invalid params: protocolVersion must be text"));
        };
        if !supported.contains(&requested) {
            let mut response = error(id, -32022, "Unsupported protocol version");
            response["error"]["data"] = json!({"supported":supported,"requested":requested.chars().take(64).collect::<String>()});
            return Err(response);
        }
    }
    let modern = version(params, legacy, supported) == MODERN;
    if modern || method == "server/discover" || metadata.get(META_CAPABILITIES).is_some() {
        if metadata[META_PROTOCOL].as_str().is_none() || !capabilities(&metadata[META_CAPABILITIES])
        {
            return Err(invalid(
                id,
                "invalid params: protocolVersion and clientCapabilities are required",
            ));
        }
        if metadata
            .get("io.modelcontextprotocol/clientInfo")
            .is_some_and(|v| !implementation(v))
        {
            return Err(invalid(id, "invalid params: invalid clientInfo"));
        }
    }
    if modern && matches!(method, "initialize" | "ping") {
        return Err(error(id, -32601, format!("method not found: {method}")));
    }
    if method == "server/discover" && !modern {
        return Err(error(id, -32601, "method not found: server/discover"));
    }
    if method == "initialize"
        && (params["protocolVersion"].as_str().is_none()
            || !capabilities(&params["capabilities"])
            || !implementation(&params["clientInfo"]))
    {
        return Err(invalid(
            id,
            "invalid params: initialize requires protocolVersion, capabilities and clientInfo",
        ));
    }
    Ok(())
}

pub(crate) fn busy(
    message: &Value,
    legacy: &'static str,
    supported: &'static [&'static str],
) -> Option<Value> {
    if crate::cancellation::notification(message) {
        return None;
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
                    busy(item, legacy, supported)
                }
            })
            .collect();
        return (!responses.is_empty()).then(|| Value::Array(responses));
    }
    if let Err(response) = validate(message, legacy, supported) {
        return Some(response);
    }
    message.get("id").filter(|id| valid_id(id)).map(|id| {
        error(
            id,
            -32000,
            "OMS panel is busy. The request was not executed.",
        )
    })
}
