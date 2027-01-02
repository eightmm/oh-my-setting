//! Short-lived notes from one client to another. No conversation, queue of model turns or disk log.
//! What is for everybody in a project is on its `crate::board`.
use super::{Fault, RpcResult};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
pub(super) struct Mail {
    boxes: BTreeMap<String, Inbox>,
}

#[derive(Default)]
struct Inbox {
    notes: VecDeque<Note>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    session: String,
    op: String,
    id: Option<String>,
    peer: Option<String>,
    text: Option<String>,
    kind: Option<String>,
    reply_to: Option<String>,
}

pub fn address(peer: &str) -> bool {
    peer.split_once(':').is_some_and(|(pid, key)| {
        pid.parse::<u32>()
            .is_ok_and(|p| p > 0 && p.to_string() == pid)
            && valid_id(key)
    })
}

#[derive(Serialize)]
struct Note {
    id: String,
    peer: String,
    kind: String,
    text: String,
    reply_to: Option<String>,
    incoming: bool,
    received: bool,
    expires: i64,
    pending: bool,
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Mail {
    pub(super) fn call(&mut self, req: Request) -> RpcResult {
        let bad = |s: &str| Fault::Params(s.to_owned());
        let now = crate::now();
        self.boxes.retain(|_, b| {
            b.notes.retain(|n| n.expires > now);
            !b.notes.is_empty()
        });
        if req.session.is_empty() || req.session.len() > 256 {
            return Err(bad("invalid session"));
        }
        if req.op == "leave" {
            self.boxes.remove(&req.session);
            return Ok(json!({}));
        }
        if self.boxes.len() >= 16 && !self.boxes.contains_key(&req.session) {
            return Err(bad("too many active mailboxes"));
        }
        let b = self.boxes.entry(req.session).or_default();
        match req.op.as_str() {
            "inbox" => Ok(json!({"notes": b.notes})),
            "sent" => {
                let Some(note) = b
                    .notes
                    .iter_mut()
                    .find(|n| !n.incoming && Some(&n.id) == req.id.as_ref())
                else {
                    return Err(bad("no outgoing message with that id"));
                };
                note.received = true;
                if let Some(target) = note.reply_to.clone()
                    && let Some(question) = b.notes.iter_mut().find(|n| n.id == target)
                {
                    question.pending = false;
                }
                Ok(json!({"id": req.id}))
            }
            "cancel" => {
                let Some(note) = b
                    .notes
                    .iter_mut()
                    .find(|n| !n.incoming && n.pending && Some(&n.id) == req.id.as_ref())
                else {
                    return Err(bad("no pending question with that id"));
                };
                note.pending = false;
                Ok(json!({"cancelled": note.id}))
            }
            "prepare" | "receive" => {
                let incoming = req.op == "receive";
                let id = req.id.unwrap_or_default();
                let peer = req.peer.unwrap_or_default();
                let kind = req.kind.unwrap_or_default();
                let text = req.text.unwrap_or_default();
                if !valid_id(&id)
                    || !address(&peer)
                    || !matches!(kind.as_str(), "ask" | "send" | "reply")
                    || (kind == "reply") != req.reply_to.is_some()
                    || text.trim().is_empty()
                    || text.len() > 2048
                    || crate::scrub::redact(&text) != text
                {
                    return Err(bad(
                        "invalid peer, id or message (non-private text up to 2048 bytes)",
                    ));
                }
                if let Some(old) = b.notes.iter().find(|n| n.id == id) {
                    if old.peer != peer
                        || old.incoming != incoming
                        || old.kind != kind
                        || old.text != text
                        || old.reply_to != req.reply_to
                    {
                        return Err(bad("message id already used"));
                    }
                    return Ok(json!({"id": id, "duplicate": true}));
                }
                if b.notes.len() >= 64 {
                    return Err(bad("mailbox full; messages expire after 30 minutes"));
                }
                if let Some(target) = &req.reply_to {
                    let Some(question) = b.notes.iter_mut().find(|n| {
                        n.id == *target && n.peer == peer && n.incoming != incoming && n.pending
                    }) else {
                        return Err(bad("question is unknown, answered, cancelled or expired"));
                    };
                    if incoming {
                        question.pending = false;
                        question.received = true;
                    }
                }
                let result = json!({"id": id, "duplicate": false});
                b.notes.push_back(Note {
                    id,
                    peer,
                    pending: kind == "ask",
                    kind,
                    text,
                    reply_to: req.reply_to,
                    incoming,
                    received: incoming,
                    expires: now + 1800,
                });
                Ok(result)
            }
            _ => Err(bad("unknown session.mail operation")),
        }
    }
}
