//! Readings of slow or remote sources, shared by every core of this user: however
//! many sessions ask, one of them reads and the others take its answer.
use crate::{
    store::{self, Store},
    types::{Failure, Result},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{hash::Hasher, path::PathBuf, time::Duration};

/// How long to wait for another process that reads the same.
const PATIENCE: Duration = Duration::from_secs(20);
/// Milliseconds.
const FIRST_RETRY: i64 = 60_000;
const LAST_RETRY: i64 = 900_000;
const MOST_FILES: usize = 200;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reading<T> {
    /// When `value` was read.
    pub observed_at: i64,
    /// The last good one, also after a failure.
    pub value: Option<T>,
    /// Why the newest attempt gave nothing.
    pub error: Option<Failure>,
    failures: u32,
    /// When the newest attempt began, in milliseconds; tells one failure from the next.
    pub tried_at: i64,
}

impl<T> Reading<T> {
    /// Each failure in a row doubles the time to the next attempt.
    fn waits(&self, now: i64) -> bool {
        let wait = FIRST_RETRY << self.failures.saturating_sub(1).min(6);
        self.failures > 0 && now - self.tried_at < wait.min(LAST_RETRY)
    }
}

fn millis() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as i64)
}

/// A file name for what identifies a reading.
pub fn name(kind: &str, parts: &[&str]) -> String {
    let mut hash = std::hash::DefaultHasher::new();
    for part in parts {
        hash.write(part.as_bytes());
        hash.write_u8(0);
    }
    format!("{kind}-{:016x}", hash.finish())
}

/// The kept reading if `fresh` accepts it, else a new one. `now_please` also
/// ends the pause after failures; for a request the user made.
pub async fn shared<T: Clone + Serialize + DeserializeOwned>(
    store: &Store,
    name: &str,
    now_please: bool,
    fresh: impl Fn(&T, i64) -> bool,
    read: impl AsyncFnOnce() -> Result<T>,
) -> Result<Reading<T>> {
    let file = store.cache().join(format!("{name}.json"));
    let load =
        || -> Option<Reading<T>> { serde_json::from_slice(&std::fs::read(&file).ok()?).ok() };
    let asked = millis();
    let good = |kept: &Reading<T>| {
        let age = crate::now() - kept.observed_at;
        // One that began after the question answers it.
        let ours = now_please && kept.tried_at < asked;
        let usable = kept.value.as_ref().is_some_and(|v| fresh(v, age));
        !ours && (kept.waits(millis()) || kept.error.is_none() && usable)
    };
    let until = tokio::time::Instant::now() + PATIENCE;
    let _turn = loop {
        let kept = load();
        if let Some(kept) = kept.as_ref().filter(|k| good(k)) {
            return Ok(kept.clone());
        }
        if let Some(turn) = store.lock(&format!("cache/{name}.lock"))? {
            break turn;
        }
        if tokio::time::Instant::now() > until {
            return kept.ok_or_else(|| {
                let text = "another session has been reading this for too long";
                Failure::new(crate::types::FailureKind::Timeout, text)
            });
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let kept = load();
    if let Some(kept) = kept.as_ref().filter(|k| good(k)) {
        return Ok(kept.clone());
    }
    let tried_at = millis();
    let reading = match read().await {
        Ok(value) => Reading {
            observed_at: crate::now(),
            value: Some(value),
            error: None,
            failures: 0,
            tried_at,
        },
        Err(error) => Reading {
            observed_at: kept.as_ref().map_or(0, |k| k.observed_at),
            failures: kept.as_ref().map_or(0, |k| k.failures).saturating_add(1),
            value: kept.and_then(|k| k.value),
            error: Some(error),
            tried_at,
        },
    };
    let text = serde_json::to_vec(&reading).map_err(|e| Failure::invalid(e.to_string()))?;
    store::write_atomic(&file, &text)?;
    prune(store.cache());
    Ok(reading)
}

/// Readings of commits and branches that are gone.
fn prune(dir: PathBuf) {
    let Ok(all) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = all
        .filter_map(|e| e.ok())
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() > MOST_FILES {
        files.sort();
        for (_, path) in &files[..files.len() - MOST_FILES / 2] {
            let _ = std::fs::remove_file(path);
        }
    }
}
