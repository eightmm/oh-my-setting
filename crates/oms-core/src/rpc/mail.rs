//! Short-lived coordination between clients. No conversation, queue of model turns or disk log.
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
    posts: VecDeque<Post>,
    files: BTreeMap<String, i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub(super) session: String,
    pub(super) op: String,
    pub(super) files: Option<Vec<String>>,
    pub(super) id: Option<String>,
    pub(super) peer: Option<String>,
    pub(super) text: Option<String>,
    pub(super) kind: Option<String>,
    pub(super) reply_to: Option<String>,
    pub(super) mention: Option<String>,
    pub(super) cwd: Option<String>,
    pub(super) program: Option<String>,
    pub(super) label: Option<String>,
}

#[derive(Serialize)]
struct Post {
    id: String,
    peer: String,
    mention: String,
    text: String,
    at: i64,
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
            b.files.retain(|_, end| *end > now);
            b.posts.retain(|p| p.at + 1800 > now);
            !b.notes.is_empty() || !b.files.is_empty() || !b.posts.is_empty()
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
            "feed" => return Ok(json!({"posts": b.posts})),
            "post" => {
                let id = req.id.unwrap_or_default();
                let peer = req.peer.unwrap_or_default();
                let text = req.text.unwrap_or_default();
                let mention = req.mention.unwrap_or_default();
                if !valid_id(&id)
                    || !address(&peer)
                    || (mention != "all"
                        && !matches!(mention.as_str(), "pi" | "claude" | "codex" | "agy")
                        && !address(&mention))
                    || text.trim().is_empty()
                    || text.len() > 2048
                    || crate::scrub::redact(&text) != text
                    || text
                        .chars()
                        .any(|c| c.is_control() && c != '\n' && c != '\t')
                {
                    return Err(bad(
                        "invalid board post, mention or private text (2048 bytes max)",
                    ));
                }
                if let Some(old) = b.posts.iter().find(|p| p.id == id) {
                    if old.peer != peer || old.text != text || old.mention != mention {
                        return Err(bad("post id already used"));
                    }
                    return Ok(json!({"id": id, "duplicate": true}));
                }
                if b.posts.len() >= 64 {
                    return Err(bad("board full; posts expire after 30 minutes"));
                }
                b.posts.push_back(Post {
                    id: id.clone(),
                    peer,
                    mention,
                    text,
                    at: now,
                });
                return Ok(json!({"id": id, "duplicate": false}));
            }
            "inbox" => return Ok(json!({"notes": b.notes, "claims": b.files})),
            "claims" => (),
            "claim" | "release" => {
                let files = req.files.unwrap_or_default();
                if files.is_empty()
                    || files.len() > 32
                    || files.iter().any(|path| {
                        path.len() > 256
                            || path.contains('\\')
                            || path.chars().any(char::is_control)
                            || path.split('/').any(|part| {
                                matches!(part, "" | "." | ".." | ".git")
                                    || crate::workspace::is_private(part)
                            })
                            || crate::scrub::redact(path) != *path
                    })
                {
                    return Err(bad("expected 1–32 non-private project-relative file names"));
                }
                let mut next = b.files.clone();
                for path in files {
                    if req.op == "claim" {
                        next.insert(path, now + 1800);
                    } else {
                        next.remove(&path);
                    }
                }
                if next.len() > 32 {
                    return Err(bad("release some of the 32 claims first"));
                }
                b.files = next;
            }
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
                return Ok(json!({"id": req.id}));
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
                return Ok(json!({"cancelled": note.id}));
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
                return Ok(result);
            }
            _ => return Err(bad("unknown session.mail operation")),
        }
        Ok(json!({"claims": b.files}))
    }
}
