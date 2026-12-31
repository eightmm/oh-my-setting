//! Session-scoped goal records, worker budgets and retention.

use super::{Goal, State};
use crate::{
    runs::Manager,
    store::Store,
    types::{Failure, Result},
};
use std::{
    path::PathBuf,
    time::{Duration, UNIX_EPOCH},
};

/// A goal file nobody touched for this long belongs to a session that is gone.
const STALE: Duration = Duration::from_secs(30 * 86400);
/// An active goal touched within this long is one a new session should hear of.
const RECENT: Duration = Duration::from_secs(86400);
/// What is larger is no goal of ours.
const LARGEST: u64 = 1024 * 1024;

pub(super) fn goal_file(manager: &Manager, session: &str) -> std::path::PathBuf {
    manager
        .store
        .cache()
        .join(crate::cache::name("goal", &[session]))
}

/// The goal of `session`; an error if its file cannot be read.
pub fn get(manager: &Manager, session: &str) -> Result<Option<Goal>> {
    let bytes = match std::fs::read(goal_file(manager, session)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Failure::invalid(format!(
                "the goal of this session cannot be read: {e}"
            )));
        }
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| Failure::invalid(format!("the goal of this session cannot be read: {e}")))
}

/// One session's stored goal and the write time used to resolve project ownership.
/// An absent, invalid or oversized record must not hide the session's runs.
pub fn saved(manager: &Manager, session: &str) -> Option<(Goal, i64)> {
    read_saved(goal_file(manager, session))
}

fn read_saved(path: PathBuf) -> Option<(Goal, i64)> {
    use std::io::Read;
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LARGEST {
        return None;
    }
    let at = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let mut bytes = Vec::new();
    file.take(LARGEST + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LARGEST {
        return None;
    }
    Some((serde_json::from_slice(&bytes).ok()?, at.as_secs() as i64))
}

/// The goals of every session that are kept, and when each was last written: the newest
/// first. One that cannot be read is left out.
pub fn all(store: &Store) -> Vec<(Goal, i64)> {
    const MOST: usize = 200;
    let Ok(dir) = std::fs::read_dir(store.cache()) else {
        return Vec::new();
    };
    let dir = dir.filter_map(|e| e.ok()).filter(|e| {
        // While one is saved its next version lies beside it, with an extension.
        e.path().extension().is_none() && e.file_name().to_string_lossy().starts_with("goal-")
    });
    let mut files: Vec<_> = dir
        .filter_map(|e| {
            let meta = e
                .metadata()
                .ok()
                .filter(|m| m.is_file() && m.len() <= LARGEST)?;
            let at = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            Some((at.as_secs() as i64, e.path()))
        })
        .collect();
    files.sort_by(|a, b| b.cmp(a));
    files
        .into_iter()
        .take(MOST)
        .filter_map(|(_, path)| read_saved(path))
        .collect()
}

/// Admission needs both the limit and its owner from one read. A handoff
/// moves a goal to a new session without giving it another set of places.
pub(crate) fn worker_budget(manager: &Manager, session: &str) -> Result<Option<(String, u32)>> {
    Ok(get(manager, session)?
        .filter(|goal| goal.state == State::Active)
        .and_then(|goal| goal.max_workers.map(|max| (goal.id, max))))
}

/// Whether another session has an active goal in `cwd` updated in the last 24 hours.
pub fn elsewhere(manager: &Manager, session: &str, cwd: &str) -> bool {
    let (Ok(here), Ok(all)) = (
        std::fs::canonicalize(cwd),
        std::fs::read_dir(manager.store.cache()),
    ) else {
        return false;
    };
    let mine = crate::cache::name("goal", &[session]);
    all.filter_map(|e| e.ok()).any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("goal-") || name.len() != mine.len() || name == mine {
            return false;
        }
        crate::store::age(&entry).is_some_and(|a| a < RECENT)
            && entry
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= LARGEST)
            && std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|text| serde_json::from_str::<Goal>(&text).ok())
                .is_some_and(|g| {
                    g.state == State::Active
                        && std::fs::canonicalize(&g.cwd).is_ok_and(|there| there == here)
                })
    })
}

pub(super) fn put(manager: &Manager, session: &str, goal: Option<&Goal>) -> Result<()> {
    match goal {
        Some(goal) => {
            let text = serde_json::to_string(goal).map_err(|e| Failure::invalid(e.to_string()))?;
            manager.store.remember("goal", &[session], &text)
        }
        None => manager.store.forget("goal", &[session]),
    }
}

/// Removes goal files that nobody touched for [`STALE`].
pub(super) fn prune(manager: &Manager) {
    let Ok(all) = std::fs::read_dir(manager.store.cache()) else {
        return;
    };
    for entry in all.filter_map(|e| e.ok()) {
        let old = crate::store::age(&entry);
        if entry.file_name().to_string_lossy().starts_with("goal-")
            && old.is_some_and(|o| o > STALE)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
