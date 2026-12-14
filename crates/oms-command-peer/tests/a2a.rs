//! Offline A2A v1 conformance vectors for a2aproject/a2a-samples Python
//! HelloWorld. No transport, credentials, registry or executable provider.
use oms_context::rpc::{self, Frame};
use serde_json::{Value, json};

const BOUND: usize = 16 * 1024;
const PIN: &str = "https://reference.invalid/rpc";

fn fixture() -> Value {
    rpc::object(include_bytes!("hello-world-v1.json"), BOUND).unwrap()
}

// This fixture's hypothetical grant covers one exact origin, path, skill and
// media type. No authentication, redirect, tenant or extension is authorized.
fn permitted(card: &Value, status: u16) -> bool {
    status == 200
        && card["supportedInterfaces"]
            == json!([{"url":PIN,"protocolBinding":"JSONRPC","protocolVersion":"1.0"}])
        && card["capabilities"].is_object()
        && card["capabilities"].get("extensions").is_none()
        && card.get("securityRequirements").is_none()
        && card.get("securitySchemes").is_none()
        && card["skills"][0]["id"] == "echo_bot"
        && ["inputModes", "outputModes"]
            .iter()
            .all(|key| card["skills"][0][*key] == json!(["text/plain"]))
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

fn reply<'a>(call: &'a Value, request: &Value) -> Result<&'a Value, &'a Value> {
    assert_eq!(call["request"], *request);
    let Frame::Reply(id, result) = rpc::classify(&call["response"], false).unwrap() else {
        panic!("expected a response");
    };
    assert_eq!(id, &request["id"]);
    result
}

#[test]
fn hello_world_v1_binds_an_operation_and_reads_only_text() {
    let wire = fixture();
    let operation = "request-1";
    let send = rpc::request(
        1,
        "SendMessage",
        json!({"message":{
            "messageId":operation,"role":"ROLE_USER","parts":[{"text":"Hi there","mediaType":"text/plain"}]
        }}),
    );
    let sent = reply(&wire["send"], &send).unwrap();
    assert!(sent.get("message").is_none());
    let task = &sent["task"];
    let id = task["id"].as_str().unwrap();
    let context = task["contextId"].as_str().unwrap();
    let get = rpc::request(2, "GetTask", json!({"id":id,"historyLength":0}));
    let read = reply(&wire["get"], &get).unwrap();
    let bound =
        |op: &str, row: &Value| op == operation && row["id"] == id && row["contextId"] == context;
    assert!(bound(operation, read));
    assert!(!bound("other", read));
    for field in ["id", "contextId"] {
        let mut wrong = read.clone();
        wrong[field] = json!("foreign");
        assert!(!bound(operation, &wrong));
    }
    assert_eq!(read["status"]["state"], "TASK_STATE_COMPLETED");
    let message = &read["status"]["message"];
    assert_eq!(message["role"], "ROLE_AGENT");
    assert_eq!(text(message), Some("Request is completed!"));
    let artifact = &read["artifacts"][0];
    assert_eq!(
        text(artifact),
        Some("Hello, World! I have received your request (Hi there)")
    );
    for key in ["url", "raw", "data", "filename"] {
        let mut unsafe_part = artifact.clone();
        unsafe_part["parts"][0][key] = json!("untrusted");
        assert_eq!(text(&unsafe_part), None);
    }
    let cancel = rpc::request(3, "CancelTask", json!({"id":id}));
    assert_eq!(reply(&wire["cancel"], &cancel).unwrap_err()["code"], -32002);
}

#[test]
fn discovery_cannot_expand_the_grant_or_redirect_credentials() {
    let mut card = fixture()["card"].clone();
    assert!(!permitted(&card, 200)); // The sample advertises loopback.
    card["supportedInterfaces"][0]["url"] = json!(PIN);
    assert!(permitted(&card, 200));
    assert!(!permitted(&card, 302));
    for (key, value) in [
        ("url", "https://other.invalid/rpc"),
        ("url", "https://reference.invalid@other.invalid/rpc"),
        ("protocolVersion", "0.3"),
        ("protocolBinding", "HTTP+JSON"),
        ("tenant", "other"),
    ] {
        let mut wrong = card.clone();
        wrong["supportedInterfaces"][0][key] = json!(value);
        assert!(!permitted(&wrong, 200));
    }
    card["securityRequirements"] = json!([{"external":[]}]);
    assert!(!permitted(&card, 200));
}
