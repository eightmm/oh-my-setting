//! Session-scoped goal records, worker budgets and retention.

use super::{Goal, State};
use crate::{
    runs::Manager,
    types::{Failure, Instruction, Result},
};
use std::time::Duration;

/// A goal file nobody touched for this long belongs to a session that is gone.
const STALE: Duration = Duration::from_secs(30 * 86400);
/// An active goal touched within this long is one a new session should hear of.
const RECENT: Duration = Duration::from_secs(86400);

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
    let mut goal: Goal = serde_json::from_slice(&bytes)
        .map_err(|e| Failure::invalid(format!("the goal of this session cannot be read: {e}")))?;
    if goal.check_secs == 0 {
        // Older records predate the per-goal timeout. Match Pi's default,
        // respecting a shorter configured limit.
        goal.check_secs = manager.cfg.limits.timeout_secs.min(1800);
    }
    if goal.id.is_empty() {
        goal.id = format!(
            "legacy-{}-{}",
            goal.started_at,
            Instruction::digest(session)
        );
    }
    Ok(Some(goal))
}

/// How many agents the active goal of `session` lets run at once, if it says.
pub fn workers(manager: &Manager, session: &str) -> Option<u32> {
    worker_budget(manager, session)
        .ok()
        .flatten()
        .map(|(_, max)| max)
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
        entry.metadata().is_ok_and(|m| {
            m.is_file()
                && m.len() <= 1024 * 1024
                && m.modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|a| a < RECENT)
        }) && std::fs::read_to_string(entry.path())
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
        let old = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok()?.elapsed().ok());
        if entry.file_name().to_string_lossy().starts_with("goal-")
            && old.is_some_and(|o| o > STALE)
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
