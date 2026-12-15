//! Connection-local request cancellation. It confers no authority to stop a
//! durable project, worker or task, and never rolls back a completed mutation.
use crate::{Server, error, peer::PeerWait, protocol, value::Value};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Clone)]
struct Ticket {
    key: String,
    cancelled: Arc<AtomicBool>,
    cancellable: bool,
}

/// Access this registry under the response writer's mutex: cancellation and
/// the final response decision then have one observable ordering.
#[derive(Default)]
pub(super) struct Requests {
    active: Vec<Ticket>,
}

pub(super) struct Frame {
    pub message: Value,
    tickets: Vec<Ticket>,
    cursor: usize,
    replies: Vec<Value>,
    wait: PeerWait,
}

fn members(message: &Value) -> &[Value] {
    message
        .as_array()
        .map_or(std::slice::from_ref(message), Vec::as_slice)
}

pub(super) fn notification(message: &Value) -> bool {
    message.get("id").is_none() && message["method"] == "notifications/cancelled"
}

/// Add a bounded decimal offset without expanding a potentially enormous
/// exponent into zeroes or rounding it through a floating-point value.
fn exponent(raw: &str, offset: i64) -> String {
    if let Ok(n) = raw.parse::<i64>()
        && let Some(n) = n.checked_add(offset)
    {
        return n.to_string();
    }
    // A nonzero integral ID with an out-of-range exponent has a positive
    // exponent. Its magnitude exceeds the entire bounded request frame.
    let mut digits: Vec<u8> = raw.trim_start_matches('+').bytes().rev().collect();
    let mut carry = offset;
    for digit in &mut digits {
        let value = i64::from(*digit - b'0') + carry;
        *digit = b'0' + value.rem_euclid(10) as u8;
        carry = value.div_euclid(10);
    }
    while carry > 0 {
        digits.push(b'0' + (carry % 10) as u8);
        carry /= 10;
    }
    while digits.len() > 1 && digits.last() == Some(&b'0') {
        digits.pop();
    }
    digits.reverse();
    String::from_utf8(digits).expect("decimal exponent")
}

fn key(id: &Value) -> Option<String> {
    if !protocol::valid_id(id) {
        return None;
    }
    if let Some(text) = id.as_str() {
        return Some(format!("s{text}"));
    }
    let raw = id.to_string();
    let (mantissa, power) = raw.split_once(['e', 'E']).unwrap_or((&raw, "0"));
    let fractional = mantissa.split_once('.').map_or(0, |(_, tail)| tail.len());
    let digits: String = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(char::from)
        .collect();
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some("n0".into());
    }
    let significant = digits.trim_end_matches('0');
    let power = exponent(
        power,
        (digits.len() - significant.len()) as i64 - fractional as i64,
    );
    Some(format!(
        "n{}{significant}e{power}",
        if raw.starts_with('-') { "-" } else { "" }
    ))
}

impl Requests {
    pub fn cancel(&mut self, message: &Value) {
        let params = &message["params"];
        if !notification(message)
            || message["jsonrpc"] != "2.0"
            || !params.is_object()
            || params.get("reason").is_some_and(|v| v.as_str().is_none())
            || params.get("_meta").is_some_and(|v| !v.is_object())
        {
            return;
        }
        if let Some(key) = key(&params["requestId"])
            && let Some(ticket) = self
                .active
                .iter()
                .find(|ticket| ticket.key == key && ticket.cancellable)
        {
            ticket.cancelled.store(true, Ordering::Release);
        }
    }

    pub fn register(&mut self, message: Value) -> Result<Frame, Value> {
        let mut tickets: Vec<Ticket> = Vec::new();
        for member in members(&message) {
            if member.is_array() {
                continue;
            }
            let Some(key) = member.get("id").and_then(key) else {
                continue;
            };
            if self
                .active
                .iter()
                .chain(&tickets)
                .any(|ticket| ticket.key == key)
            {
                // An ambiguous identifier cannot correlate a second response
                // safely, especially after cancellation of the original.
                return Err(error(
                    &Value::Null,
                    -32600,
                    "invalid request: duplicate active id",
                ));
            }
            tickets.push(Ticket {
                key,
                cancelled: Arc::default(),
                cancellable: member["method"] != "initialize",
            });
        }
        self.active.extend(tickets.iter().cloned());
        // The whole admitted batch is accepted before any member executes.
        // A cancellation member can therefore cancel its sibling request.
        for member in members(&message) {
            self.cancel(member);
        }
        Ok(Frame {
            message,
            tickets,
            cursor: 0,
            replies: Vec::new(),
            wait: PeerWait::default(),
        })
    }

    pub fn finish(&mut self, frame: &Frame, response: Option<Value>) -> Option<Value> {
        let response = response.and_then(|mut response| {
            if let Value::Array(items) = &mut response {
                items.retain(|item| !frame.cancelled(item));
                if items.is_empty() {
                    return None;
                }
            } else if frame.cancelled(&response) {
                return None;
            }
            Some(response)
        });
        self.active.retain(|active| {
            !frame
                .tickets
                .iter()
                .any(|ticket| Arc::ptr_eq(&active.cancelled, &ticket.cancelled))
        });
        response
    }
}

impl Frame {
    fn cancelled(&self, message: &Value) -> bool {
        message.get("id").and_then(key).is_some_and(|key| {
            self.tickets
                .iter()
                .any(|ticket| ticket.key == key && ticket.cancelled.load(Ordering::Acquire))
        })
    }

    pub fn busy(&self, legacy: &'static str, supported: &'static [&'static str]) -> Option<Value> {
        if let Some(items) = self.message.as_array() {
            let remaining = Value::Array(
                items
                    .iter()
                    .filter(|item| !self.cancelled(item))
                    .cloned()
                    .collect(),
            );
            protocol::busy(&remaining, legacy, supported)
        } else if self.cancelled(&self.message) {
            None
        } else {
            protocol::busy(&self.message, legacy, supported)
        }
    }

    pub fn wake(&self) -> Option<Instant> {
        self.wait.next
    }

    pub fn run(&mut self, server: &mut Server<'_>, draining: bool) -> Option<Value> {
        for message in &members(&self.message)[self.cursor..] {
            self.wait.next = None;
            if draining {
                self.wait.deadline = Some(Instant::now());
            }
            let response = if notification(message) || self.cancelled(message) {
                None
            } else if message.is_array() {
                Some(error(
                    &Value::Null,
                    -32600,
                    "invalid request: expected object",
                ))
            } else {
                server.dispatch(message, Some(&mut self.wait))
            };
            // A parked batch must resume at this read, never replay earlier
            // mutations or retire any of its request IDs before the flush.
            if self.wait.next.is_some() || !self.message.is_array() {
                return response;
            }
            self.cursor += 1;
            self.wait = PeerWait::default();
            self.replies.extend(response);
        }
        (!self.replies.is_empty()).then(|| Value::Array(std::mem::take(&mut self.replies)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PROTOCOLS, value};

    fn wire(text: &str) -> Value {
        value::parse_wire(text.as_bytes(), crate::MAX_REQUEST_BYTES).unwrap()
    }

    #[test]
    fn numeric_identifiers_are_lossless_and_mathematical() {
        for group in [
            vec!["0", "-0", "0.00e9999999999999999999999999999999999"],
            vec!["1", "1.0", "10e-1", "0.001e3"],
            vec![
                "-9007199254740993",
                "-9007199254740993.00",
                "-900719925474099300e-2",
            ],
            vec!["1e1000001", "10e1000000"],
            vec!["10e999999999999999999999999", "1e1000000000000000000000000"],
            vec![
                "1.0e1000000000000000000000000",
                "10e999999999999999999999999",
            ],
        ] {
            let first = key(&wire(group[0]));
            for number in group {
                assert_eq!(key(&wire(number)), first, "{number}");
            }
        }
        for (a, b) in [
            ("9007199254740992", "9007199254740993"),
            ("1e1000001", "1e1000002"),
            ("1", "\"1\""),
        ] {
            assert_ne!(key(&wire(a)), key(&wire(b)));
        }
    }

    #[test]
    fn cancellation_is_scoped_to_the_accepted_request() {
        let mut requests = Requests::default();
        let malformed = wire(r#"{"jsonrpc":"1.0","method":"notifications/cancelled","params":[]}"#);
        assert!(protocol::busy(&malformed, crate::FALLBACK, PROTOCOLS).is_none());
        let cancel = wire(
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1.0}}"#,
        );
        requests.cancel(&cancel);
        let request = wire(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
        let frame = requests.register(request.clone()).unwrap();
        assert!(!frame.cancelled(&request));
        requests.cancel(&cancel);
        assert!(frame.cancelled(&request));
        assert!(
            requests
                .finish(&frame, Some(crate::reply(&request["id"], json!({}))))
                .is_none()
        );
        assert!(requests.active.is_empty());
        requests.cancel(&cancel);
        let next = requests.register(request.clone()).unwrap();
        assert!(!next.cancelled(&request));
        requests.finish(&next, None);
        let initialize = wire(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}"#,
        );
        let frame = requests.register(initialize.clone()).unwrap();
        requests.cancel(&cancel);
        assert!(!frame.cancelled(&initialize));
        requests.finish(&frame, None);

        // A registered request rejected for its jsonrpc version keeps its id,
        // so cancelling that id suppresses the error response too.
        let wrong_version = wire(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#);
        let rejected = protocol::validate(&wrong_version, crate::FALLBACK, PROTOCOLS).unwrap_err();
        assert_eq!(rejected["id"], 1);
        let frame = requests.register(wrong_version).unwrap();
        requests.cancel(&cancel);
        assert!(requests.finish(&frame, Some(rejected)).is_none());
    }
}
