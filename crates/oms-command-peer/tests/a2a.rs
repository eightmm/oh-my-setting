//! Official HelloWorld wire vectors plus synthetic status and refusal cases.
#[path = "support/a2a.rs"]
mod reference;
use reference::{Client, PIN, Reply::*, fixture};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const OP: &str = "request-1";
fn approved() -> Value {
    let mut card = fixture()["card"].clone();
    card["supportedInterfaces"][0]["url"] = json!(PIN);
    card
}

#[test]
fn hello_world_v1_binds_an_operation_and_reads_only_text() {
    let now = Instant::now();
    let deadline = now + Duration::from_secs(5);
    let wire = fixture();
    let start = || Client::discover(OP, deadline, 200, &approved()).unwrap();
    let mut peer = start();
    assert_eq!(
        peer.exchange(now, OP, "SendMessage", &wire["send"]),
        Some(Completed(None))
    );
    assert_eq!(peer.exchange(now, "foreign", "GetTask", &wire["get"]), None);
    assert_eq!(
        peer.exchange(now, OP, "GetTask", &wire["get"]),
        Some(Completed(Some(
            "Hello, World! I have received your request (Hi there)"
        )))
    );
    assert_eq!(
        peer.exchange(now, OP, "CancelTask", &wire["cancel"]),
        Some(RpcError(-32002))
    );

    for field in [
        "id",
        "contextId",
        "artifactId",
        "url",
        "raw",
        "data",
        "filename",
    ] {
        let mut get = wire["get"].clone();
        let task = &mut get["response"]["result"];
        match field {
            "id" | "contextId" => task[field] = json!("foreign"),
            "artifactId" => task["artifacts"][0][field] = Value::Null,
            _ => task["artifacts"][0]["parts"][0][field] = json!("untrusted"),
        }
        let mut peer = start();
        peer.exchange(now, OP, "SendMessage", &wire["send"])
            .unwrap();
        assert_eq!(peer.exchange(now, OP, "GetTask", &get), None);
    }
    let mut peer = start();
    let mut send = wire["send"].clone();
    send["response"]["id"] = json!(42);
    assert_eq!(peer.exchange(now, OP, "SendMessage", &send), None);
    assert_eq!(peer.exchange(now, OP, "SendMessage", &wire["send"]), None);
    assert_eq!(
        start().exchange(deadline, OP, "SendMessage", &wire["send"]),
        None
    );
}

#[test]
fn message_and_task_results_and_cancellation_are_distinct() {
    let now = Instant::now();
    let start = || Client::discover(OP, now + Duration::from_secs(5), 200, &approved()).unwrap();
    let mut wire = fixture();
    let message = wire["get"]["response"]["result"]["status"]["message"].clone();
    wire["send"]["response"]["result"]["message"] = message;
    assert_eq!(
        start().exchange(now, OP, "SendMessage", &wire["send"]),
        None
    );
    wire["send"]["response"]["result"]
        .as_object_mut()
        .unwrap()
        .remove("task");
    assert_eq!(
        start().exchange(now, OP, "SendMessage", &wire["send"]),
        Some(Completed(Some("Request is completed!")))
    );
    for (state, expected) in [
        ("WORKING", Some(Pending)),
        ("AUTH_REQUIRED", Some(Waiting)),
        ("FAILED", Some(Failed)),
        ("CANCELED", Some(Cancelled)),
        ("UNKNOWN", None),
    ] {
        let mut wire = fixture();
        let task = &mut wire["send"]["response"]["result"]["task"];
        task["status"]["state"] = json!("TASK_STATE_SUBMITTED");
        let mut current = task.clone();
        current["status"]["state"] = json!("TASK_STATE_WORKING");
        wire["get"]["response"]["result"] = current.clone();
        current["status"]["state"] = json!(format!("TASK_STATE_{state}"));
        wire["cancel"]["response"] = oms_context::rpc::response(&json!(3), current);
        let mut peer = start();
        assert_eq!(
            peer.exchange(now, OP, "SendMessage", &wire["send"]),
            Some(Pending)
        );
        assert_eq!(
            peer.exchange(now, OP, "GetTask", &wire["get"]),
            Some(Pending)
        );
        assert_eq!(
            peer.exchange(now, OP, "CancelTask", &wire["cancel"]),
            expected
        );
    }
}

#[test]
fn discovery_cannot_expand_the_grant_or_redirect_credentials() {
    let permitted =
        |card: &Value, status| Client::discover(OP, Instant::now(), status, card).is_some();
    assert!(!permitted(&fixture()["card"], 200));
    let card = approved();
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
    for path in [
        "/securityRequirements",
        "/securitySchemes",
        "/skills/0/securityRequirements",
        "/capabilities/extensions",
    ] {
        let mut wrong = card.clone();
        let (prefix, key) = path.rsplit_once('/').unwrap();
        wrong.pointer_mut(prefix).unwrap()[key] = json!([{"external":[]}]);
        assert!(!permitted(&wrong, 200));
    }
}
