use crate::{Error, Result, Value, require};
use sha2::{Digest, Sha256};
use std::os::unix::ffi::OsStrExt;

pub fn decode(bytes: &[u8], maximum: usize) -> Result<Value> {
    require(bytes.len() <= maximum, "panel JSON exceeds byte limit")?;
    oms_context::rpc::value(bytes, maximum).map_err(|_| Error::new("invalid panel JSON"))
}
pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn now() -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp(timestamp() as i64, 0)
        .map(|v| v.format("%Y-%m-%dT%H:%M:%SZ").to_string())
        .unwrap_or_default()
}
pub(crate) fn encoded(value: &Value) -> Result<Vec<u8>> {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(v) => Value::Object(
                v.iter()
                    .map(|(k, v)| (k.clone(), sorted(v)))
                    .collect::<std::collections::BTreeMap<_, _>>()
                    .into_iter()
                    .collect(),
            ),
            Value::Array(v) => Value::Array(v.iter().map(sorted).collect()),
            v => v.clone(),
        }
    }
    let mut bytes = serde_json::to_vec(&sorted(value)).map_err(Error::new)?;
    bytes.push(b'\n');
    Ok(bytes)
}
pub fn outbound(bytes: &[u8]) -> Result<()> {
    outbound_named(bytes, "content")
}
pub(crate) fn outbound_named(bytes: &[u8], name: &'static str) -> Result<()> {
    let hits = with_environment("panel environment exceeds outbound scan limits", |env| {
        oms_scrub::scan(bytes, env)
    })?
    .map_err(|_| Error::new("panel outbound scan failed"))?;
    if hits.is_empty() {
        return Ok(());
    }
    let findings = hits
        .iter()
        .take(5)
        .map(|hit| format!("{name} line {}: {}", hit.line, hit.class))
        .collect::<Vec<_>>()
        .join(", ");
    Err(Error::new(format!(
        "panel outbound content refused by scrubber: {findings}; remove or rephrase the named lines; the scrubber text itself is never echoed"
    )))
}
fn with_environment<T>(msg: &str, action: impl FnOnce(&[(&[u8], &[u8])]) -> T) -> Result<T> {
    let values: Vec<_> = std::env::vars_os().collect();
    require(
        values.len() <= oms_scrub::MAX_ENV_ENTRIES
            && values
                .iter()
                .map(|(k, v)| k.as_bytes().len() + v.as_bytes().len())
                .sum::<usize>()
                <= oms_scrub::MAX_ENV_BYTES,
        msg,
    )?;
    let env: Vec<_> = values
        .iter()
        .map(|(k, v)| (k.as_bytes(), v.as_bytes()))
        .collect();
    Ok(action(&env))
}

pub fn redact(bytes: &[u8]) -> Result<String> {
    let redacted = with_environment("panel environment exceeds redaction limits", |env| {
        oms_scrub::redact(bytes, env)
    })?
    .map_err(|_| Error::new("panel redaction failed"))?;
    Ok(String::from_utf8_lossy(&redacted.bytes).into_owned())
}
pub(crate) fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .into()
}
pub(crate) fn array(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub(crate) fn unique() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|_| Error::new("native random source unavailable"))?;
    Ok(bytes.iter().map(|v| format!("{v:02x}")).collect())
}
