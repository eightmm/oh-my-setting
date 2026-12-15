//! Single-frame JSON-RPC helpers. Each transport owns framing, identity and deadlines.
use serde_json::{Value, json};

/// Decode one bounded JSON value with unique object members at every depth.
pub fn value(raw: &[u8], limit: usize) -> Result<Value, String> {
    use serde::de::{DeserializeSeed, Error, MapAccess, SeqAccess, Visitor};
    struct Strict;
    impl<'de> DeserializeSeed<'de> for Strict {
        type Value = Value;
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Value, D::Error> {
            struct Checked;
            impl<'de> Visitor<'de> for Checked {
                type Value = Value;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("strict JSON")
                }
                fn visit_bool<E: Error>(self, v: bool) -> Result<Value, E> {
                    Ok(v.into())
                }
                fn visit_i64<E: Error>(self, v: i64) -> Result<Value, E> {
                    Ok(v.into())
                }
                fn visit_u64<E: Error>(self, v: u64) -> Result<Value, E> {
                    Ok(v.into())
                }
                fn visit_f64<E: Error>(self, v: f64) -> Result<Value, E> {
                    serde_json::Number::from_f64(v)
                        .map(Value::Number)
                        .ok_or_else(|| E::custom("non-finite number"))
                }
                fn visit_str<E: Error>(self, v: &str) -> Result<Value, E> {
                    Ok(v.into())
                }
                fn visit_string<E: Error>(self, v: String) -> Result<Value, E> {
                    Ok(v.into())
                }
                fn visit_none<E: Error>(self) -> Result<Value, E> {
                    Ok(Value::Null)
                }
                fn visit_unit<E: Error>(self) -> Result<Value, E> {
                    Ok(Value::Null)
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
                    let mut values = Vec::new();
                    while let Some(v) = seq.next_element_seed(Strict)? {
                        values.push(v);
                    }
                    Ok(Value::Array(values))
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
                    let mut values = serde_json::Map::new();
                    while let Some(k) = map.next_key::<String>()? {
                        if values.contains_key(&k) {
                            return Err(A::Error::custom("duplicate JSON key"));
                        }
                        values.insert(k, map.next_value_seed(Strict)?);
                    }
                    Ok(Value::Object(values))
                }
            }
            d.deserialize_any(Checked)
        }
    }
    if raw.len() > limit {
        return Err("JSON exceeds byte limit".into());
    }
    let mut d = serde_json::Deserializer::from_slice(raw);
    let v = Strict
        .deserialize(&mut d)
        .map_err(|_| "invalid or duplicate-key JSON")?;
    d.end().map_err(|_| "trailing JSON input")?;
    Ok(v)
}

/// Strict JSON object with unique members at every depth.
pub fn object(raw: &[u8], limit: usize) -> Result<Value, String> {
    let v = value(raw, limit)?;
    if !v.is_object() {
        return Err("JSON must contain an object".into());
    }
    Ok(v)
}

pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

pub fn notification(method: &str, params: Option<Value>) -> Value {
    let mut value = json!({"jsonrpc":"2.0","method":method});
    if let Some(params) = params {
        value["params"] = params;
    }
    value
}

pub fn response(id: &Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}

pub fn error(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

pub fn method_not_found(id: &Value) -> Value {
    error(id, -32601, "Method not found")
}

pub enum Frame<'a> {
    Call(&'a str, Option<&'a Value>, &'a Value),
    Reply(&'a Value, Result<&'a Value, &'a Value>),
}

/// Codex app-server may omit the version marker. Never accept a conflicting marker.
pub fn classify(frame: &Value, allow_unversioned: bool) -> Result<Frame<'_>, &'static str> {
    if !(frame["jsonrpc"] == "2.0" || allow_unversioned && frame.get("jsonrpc").is_none()) {
        return Err("invalid JSON-RPC version");
    }
    let id = frame.get("id");
    if id.is_some_and(|v| !v.is_string() && !v.is_i64() && !v.is_u64()) {
        return Err("invalid JSON-RPC id");
    }
    match (
        frame.get("method"),
        frame.get("result"),
        frame.get("error"),
        id,
    ) {
        (Some(Value::String(method)), None, None, _) => {
            Ok(Frame::Call(method, id, &frame["params"]))
        }
        (None, Some(result), None, Some(id)) => Ok(Frame::Reply(id, Ok(result))),
        (None, None, Some(error), Some(id))
            if error["code"].is_i64() && error["message"].is_string() =>
        {
            Ok(Frame::Reply(id, Err(error)))
        }
        _ => Err("invalid JSON-RPC envelope"),
    }
}

pub fn acp_initialize(name: &str, version: &str) -> Value {
    json!({"protocolVersion":1,"clientCapabilities":{
        "fs":{"readTextFile":false,"writeTextFile":false},"terminal":false
    },"clientInfo":{"name":name,"version":version}})
}

/// Omitted capabilities stay unadvertised. A malformed advertisement cannot start a session.
pub fn acp_version(result: &Value) -> Result<u64, String> {
    let version = result["protocolVersion"]
        .as_u64()
        .ok_or("ACP initialize response has no protocol version")?;
    if version != 1 {
        return Err(format!(
            "ACP agent selected protocol version {version}, expected 1"
        ));
    }
    if result
        .get("agentCapabilities")
        .is_some_and(|v| !v.is_object())
    {
        return Err("ACP initialize response has invalid agentCapabilities".into());
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn acp_v1_and_rpc_envelopes() {
        let init = request(1, "initialize", acp_initialize("oms", "1"));
        assert_eq!(
            init,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":1,"clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false},
            "clientInfo":{"name":"oms","version":"1"}}})
        );
        let raw = init.to_string();
        assert!(object(raw.as_bytes(), raw.len() - 1).is_err());
        assert!(object(br#"{"id":1,"id":2}"#, 16).is_err());
        let list = br#"[{"a":null},true,0.125,-3,"row"]"#;
        assert_eq!(
            value(list, list.len()).unwrap(),
            json!([{"a":null},true,0.125,-3,"row"])
        );
        assert!(object(list, list.len()).is_err());
        assert!(value(br#"[{"a":1,"\u0061":2}]"#, 64).is_err());
        assert!(value(b"null null", 64).is_err());
        assert!(value(b"1e999", 64).is_err());
        let bare = json!({"id":1,"result":{}});
        assert!(classify(&bare, false).is_err());
        assert!(matches!(classify(&bare, true), Ok(Frame::Reply(_, Ok(_)))));
        for invalid in [
            json!({"jsonrpc":"1.0","id":1,"result":{}}),
            json!({"jsonrpc":"2.0","id":1,"result":{},"method":"ping"}),
            json!({"jsonrpc":"2.0","id":1,"error":{},"result":{}}),
            json!({"jsonrpc":"2.0","id":1,"error":{}}),
            json!({"jsonrpc":"2.0","id":false,"result":{}}),
        ] {
            assert!(classify(&invalid, true).is_err());
        }
    }
}
