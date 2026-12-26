//! Index Pi's tool call IDs before releasing work. Completion and content always
//! come from the run/group records. Reading this index cannot launch work.
use crate::{
    store::{RequestClaim, Store, write_atomic},
    types::{Failure, Instruction, Result},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const LIMIT: usize = 2048;
const WEEK: i64 = 7 * 86400;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ticket {
    pub request_id: String,
    pub leaf: String,
    #[serde(default)]
    pub notify: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    request_id: String,
    session: String,
    cwd: String,
    leaf: String,
    intent: String,
    at: i64,
    id: String,
    pending: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Branch {
    pub cwd: String,
    pub session: String,
    pub leaves: Vec<String>,
    #[serde(default)]
    pub ids: Vec<String>,
}

fn read(store: &Store) -> Result<Vec<Receipt>> {
    use std::io::Read;
    let file = match std::fs::File::open(store.requests()) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    // Even an unreadable entry could refer to a running worker. Fail closed.
    let rows: Vec<Receipt> = serde_json::from_reader(file.take(16 * 1024 * 1024))
        .map_err(|e| Failure::invalid(format!("cannot read request receipts: {e}")))?;
    if rows.len() > LIMIT {
        return Err(Failure::invalid("too many request receipts"));
    }
    Ok(rows)
}

fn save(store: &Store, rows: &[Receipt]) -> Result<()> {
    let text = serde_json::to_vec(rows).map_err(|e| Failure::invalid(e.to_string()))?;
    if text.len() >= 16 * 1024 * 1024 {
        return Err(Failure::invalid("request receipts too large"));
    }
    write_atomic(&store.requests(), &text)
}

fn check_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

impl Ticket {
    pub(crate) fn claim(
        self,
        store: &Store,
        method: &str,
        params: &Value,
    ) -> Result<(RequestClaim, Receipt)> {
        let req = params.get("request").unwrap_or(params);
        let session = req["session"].as_str().unwrap_or_default();
        if !check_id(&self.request_id) || !check_id(&self.leaf) || !check_id(session) {
            return Err(Failure::invalid(
                "a receipt needs request_id, session and branch leaf",
            ));
        }
        let cwd = crate::directory(req["cwd"].as_str().unwrap_or_default())?;
        let cwd = cwd.display().to_string();
        let key = format!("tool/{session}/{}", self.request_id);
        let guard = store.claim_request(&key)?;
        // Neither the command nor its environment belongs in the index.
        let intent = Instruction::digest(&format!("{method}\n{params}"));
        let mut receipt = Receipt {
            request_id: self.request_id,
            leaf: self.leaf,
            pending: self.notify,
            cwd,
            session: session.into(),
            intent,
            id: String::new(),
            at: crate::now(),
        };
        if let Some(old) = read(store)?
            .into_iter()
            .find(|r| r.session == session && r.request_id == receipt.request_id)
        {
            if old.intent != receipt.intent || old.leaf != receipt.leaf || old.cwd != receipt.cwd {
                return Err(Failure::invalid(
                    "this request_id was already used for different work or another branch",
                ));
            }
            receipt = old;
        }
        Ok((guard, receipt))
    }
}

impl Receipt {
    pub(crate) fn silent(&mut self) {
        self.pending = false;
    }
    pub(crate) fn previous(&self) -> Option<&str> {
        (!self.id.is_empty()).then_some(&self.id)
    }

    /// Called with the per-call claim held, before any side effect from the worker.
    pub(crate) fn bind(mut self, store: &Store, id: &str) -> Result<()> {
        let _guard = store.hold("requests.lock", "is recording a request")?;
        let mut rows = read(store)?;
        if rows.len() == LIMIT {
            let at = rows
                .iter()
                .position(|r| !r.pending || r.at < crate::now() - WEEK)
                .ok_or_else(|| {
                    Failure::invalid("too many undelivered results; resume their sessions first")
                })?;
            rows.remove(at);
        }
        self.id = id.into();
        rows.push(self);
        save(store, &rows)
    }
}

impl Branch {
    pub(crate) fn events(&self, store: &Store, ack: bool) -> Result<Vec<String>> {
        if self.leaves.len() > 4096
            || self.ids.len() > 128
            || !check_id(&self.session)
            || self.leaves.iter().any(|id| !check_id(id))
        {
            return Err(Failure::invalid("invalid or oversized delivery request"));
        }
        let cwd = crate::directory(&self.cwd)?;
        let _guard = ack
            .then(|| store.hold("requests.lock", "is acknowledging a result"))
            .transpose()?;
        let mut rows = read(store)?;
        let mut ids = Vec::new();
        for row in &mut rows {
            if row.at < crate::now() - WEEK
                || !row.pending
                || row.session != self.session
                || std::path::Path::new(&row.cwd) != cwd
                || !self.leaves.contains(&row.leaf)
                || (ack && !self.ids.contains(&row.id))
            {
                continue;
            }
            if ack {
                row.pending = false;
            }
            if !ids.contains(&row.id) {
                ids.push(row.id.clone());
            }
        }
        if ack && !ids.is_empty() {
            save(store, &rows)?;
        }
        Ok(ids)
    }
}

/// Keep the evidence until delivery or the retention limit. Never delete a
/// result on the strength of an unreadable index.
pub(crate) fn protected(store: &Store) -> Result<std::collections::HashSet<String>> {
    let since = crate::now() - WEEK;
    Ok(read(store)?
        .into_iter()
        .filter(|r| r.pending && r.at >= since)
        .map(|r| r.id)
        .collect())
}

/// A reparked worker is the same logical request with a new attempt.
pub(crate) fn replace(store: &Store, old: &str, new: &str) -> Result<()> {
    if !store.requests().try_exists()? {
        return Ok(());
    }
    let _guard = store.hold("requests.lock", "is resuming a request")?;
    let mut rows = read(store)?;
    let mut changed = false;
    for row in rows.iter_mut().filter(|r| r.id == old) {
        row.id = new.into();
        changed = true;
    }
    if changed {
        save(store, &rows)?;
    }
    Ok(())
}
