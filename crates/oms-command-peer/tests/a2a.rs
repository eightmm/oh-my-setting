//! Official HelloWorld wire vectors plus synthetic status and refusal cases.
#[path = "support/a2a.rs"]
mod reference;
use reference::{Client, PIN, Reply::*, fixture};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const OP: (&str, &str) = ("op", "request-1");
fn approved() -> Value {
    let mut card = fixture()["card"].clone();
    card["supportedInterfaces"][0]["url"] = json!(PIN);
    card
}

#[test]
fn hello_world_v1_binds_an_operation_and_reads_only_text() {
    let now = Instant::now();
    let deadline = now + Duration::from_secs(5);
    let mut wire = fixture();
    wire["card"] = approved();
    assert_exchange(now, deadline, &wire);
    let start = || Client::discover(OP, deadline, 200, &approved()).unwrap();
    for field in [
        "id",
        "contextId",
        "artifactId",
        "otherTask",
        "history",
        "url",
        "raw",
        "data",
        "filename",
    ] {
        let mut get = wire["get"].clone();
        let task = &mut get["response"]["result"];
        match field {
            "id" | "contextId" => task[field] = json!("foreign"),
            "artifactId" => task["artifacts"][0][field] = json!(""),
            "otherTask" => task["status"]["message"]["taskId"] = json!("another"),
            "history" => task["history"] = json!([{}]),
            _ => task["artifacts"][0]["parts"][0][field] = json!("untrusted"),
        }
        let mut peer = start();
        peer.exchange(now, OP, "SendMessage", &wire["send"])
            .unwrap();
        assert_eq!(peer.exchange(now, OP, "GetTask", &get), Some(Unknown));
    }
    let mut peer = start();
    let mut send = wire["send"].clone();
    send["response"]["id"] = json!(42);
    assert_eq!(peer.exchange(now, OP, "SendMessage", &send), Some(Unknown));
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
        Some(Unknown)
    );
    wire["send"]["response"]["result"]
        .as_object_mut()
        .unwrap()
        .remove("task");
    assert_eq!(
        start().exchange(now, OP, "SendMessage", &wire["send"]),
        Some(Unknown)
    );
    wire["send"]["response"]["result"]["message"]["contextId"] = json!("direct");
    assert_eq!(
        start().exchange(now, OP, "SendMessage", &wire["send"]),
        Some(Completed(Some("Request is completed!")))
    );
    for (state, expected) in [
        ("WORKING", Some(Pending)),
        ("AUTH_REQUIRED", Some(Waiting)),
        ("FAILED", Some(Failed)),
        ("CANCELED", Some(Cancelled)),
        ("UNSPECIFIED", Some(Unknown)),
        ("INPUT_REQUIRED", Some(Waiting)),
        ("REJECTED", Some(Failed)),
    ] {
        let mut wire = fixture();
        let mut current = wire["send"]["response"]["result"]["task"].clone();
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
    let mut changed = card.clone();
    changed["skills"][0]["id"] = json!("other");
    assert!(!permitted(&changed, 200));
    let now = Instant::now();
    let mut revoked = Client::discover(OP, now + Duration::from_secs(1), 200, &card).unwrap();
    let wire = fixture();
    assert_eq!(
        revoked.exchange(now, ("", OP.1), "SendMessage", &wire["send"]),
        None
    );
    assert_eq!(
        revoked.exchange(now, OP, "SubscribeToTask", &wire["send"]),
        None
    );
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
        "/description",
        "/defaultInputModes",
        "/skills/0/tags",
        "/capabilities/streaming",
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

#[test]
fn lost_cancel_allows_only_correlated_status_recovery() {
    let now = Instant::now();
    let mut wire = fixture();
    let mut peer = Client::discover(OP, now + Duration::from_secs(5), 200, &approved()).unwrap();
    for path in [
        "/headers/A2A-Version",
        "/headers/Authorization",
        "/request/params/configuration/returnImmediately",
    ] {
        let mut send = wire["send"].clone();
        let (parent, key) = path.rsplit_once('/').unwrap();
        send.pointer_mut(parent).unwrap()[key] = json!("unexpected");
        assert_eq!(peer.exchange(now, OP, "SendMessage", &send), None);
    }
    wire["send"]["headers"] = json!({"a2a-version":"1.0","content-type":"application/json"});
    assert_eq!(
        peer.exchange(now, OP, "SendMessage", &wire["send"]),
        Some(Pending)
    );
    let mut lost = wire["cancel"].clone();
    lost["request"]["id"] = json!(2);
    lost["response"] = Value::Null;
    assert_eq!(peer.exchange(now, OP, "CancelTask", &lost), Some(Unknown));
    assert_eq!(peer.exchange(now, OP, "SendMessage", &wire["send"]), None);
    let mut get = wire["get"].clone();
    get["request"]["id"] = json!(3);
    get["response"]["id"] = json!(3);
    assert!(matches!(
        peer.exchange(now, OP, "GetTask", &get),
        Some(Completed(Some(_)))
    ));
    let mut stale = wire["get"].clone();
    stale["request"]["id"] = json!(4);
    stale["response"]["id"] = json!(4);
    stale["response"]["result"] = wire["send"]["response"]["result"]["task"].clone();
    assert_eq!(peer.exchange(now, OP, "GetTask", &stale), Some(Unknown));
}

fn assert_exchange(now: Instant, deadline: Instant, wire: &Value) {
    let mut peer = Client::discover(OP, deadline, 200, &wire["card"]).unwrap();
    assert_eq!(
        peer.exchange(now, OP, "SendMessage", &wire["send"]),
        Some(Pending)
    );
    for other in [("foreign", OP.1), (OP.0, "foreign")] {
        assert_eq!(peer.exchange(now, other, "GetTask", &wire["get"]), None);
    }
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
}

#[test]
#[ignore = "requires an upstream HelloWorld exchange in OMS_A2A_CAPTURE"]
fn sdk_hello_world() {
    let now = Instant::now();
    let wire = reference::capture();
    assert_exchange(Instant::now(), now + Duration::from_secs(10), &wire);
}
