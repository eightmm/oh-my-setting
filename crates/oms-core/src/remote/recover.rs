//! For which place, and by which result rules, the user follows a run: what may be asked
//! of it later. A name in the settings can come to mean another machine meanwhile, and
//! one that does not know a run would settle it as lost.

use super::{Event, Link, Record, fetch::retry_in};
use crate::{
    config::Config,
    store::{Store, write_atomic},
    types::{Failure, Instruction, Result},
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(PartialEq, Serialize, Deserialize)]
struct Grant {
    /// In plain words, so that a refusal can say what to restore.
    host: String,
    root: String,
    /// A digest of what the machine runs before a command and of the result rules.
    policy: String,
}

fn file(store: &Store, id: &str) -> PathBuf {
    store.remote().join(format!("{id}.follow"))
}

fn granted(store: &Store, id: &str) -> Option<Grant> {
    serde_json::from_slice(&std::fs::read(file(store, id)).ok()?).ok()
}

/// The user started or attached it: this place and these rules hold for it from now on.
/// Written only when that changes. The run itself goes on without.
pub(super) fn grant(
    link: &Link<'_>,
    cfg: &Config,
    record: &Record,
    on: &mut (dyn FnMut(Event) + Send),
) {
    let write = || -> Result<()> {
        let policy = (&link.machine.setup, cfg.results(&record.project));
        let text = |e: serde_json::Error| Failure::invalid(e.to_string());
        let now = Grant {
            host: link.machine.host(link.name).into(),
            root: link.machine.root.clone(),
            policy: Instruction::digest(&serde_json::to_string(&policy).map_err(text)?),
        };
        if granted(link.store, &record.id).as_ref() == Some(&now) {
            return Ok(());
        }
        let now = serde_json::to_vec(&now).map_err(text)?;
        write_atomic(&file(link.store, &record.id), &now)
    };
    if let Err(e) = write() {
        let (id, why) = (&record.id, e.message);
        on(Event::Note(format!(
            "nobody follows {id} once OMS ends: {why}"
        )));
    }
}

/// The host and root it was started on, when its machine's name means others now. None
/// where nothing says so, and for one that has ended and owes nothing any more.
pub(super) fn moved(link: &Link<'_>, record: &Record) -> Option<(String, String)> {
    let then = granted(link.store, &record.id)?;
    let same = then.host == link.machine.host(link.name) && then.root == link.machine.root;
    let open = || record.live() || retry_in(link.store, record).is_some();
    (!same && open()).then_some((then.host, then.root))
}

pub(super) fn revoke(store: &Store, id: &str) {
    let _ = std::fs::remove_file(file(store, id));
}
