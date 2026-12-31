//! Readings of slow or remote sources, shared by every core of this user: however
//! many sessions ask, one of them reads and the others take its answer.
use crate::{
    millis,
    store::{self, Store},
    types::{Failure, Result},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{hash::Hasher, path::PathBuf, time::Duration};

/// How long to wait for another process that reads the same; longer than a read takes,
/// a second try included.
const PATIENCE: Duration = Duration::from_secs(60);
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
    fn pause(&self, now: i64) -> i64 {
        if self.failures == 0 || self.tried_at > now {
            return 0;
        }
        self.wait() - now.saturating_sub(self.tried_at)
    }
    fn wait(&self) -> i64 {
        (FIRST_RETRY << self.failures.saturating_sub(1).min(6)).min(LAST_RETRY)
    }
    /// Seconds that a reader nobody waits for leaves a failed source alone: up to a fifth
    /// longer than others do, so that not everyone comes back at the same moment.
    pub(crate) fn rest(&self) -> i64 {
        if self.failures == 0 {
            return 0;
        }
        let spread = self.tried_at.rem_euclid(self.wait() / 5 + 1);
        ((self.pause(millis()) + spread).max(0) + 999) / 1000
    }
    /// How many attempts in a row gave nothing.
    pub(crate) fn failures(&self) -> u32 {
        self.failures
    }
    /// How long ago the attempt that gave `value` began.
    pub fn tried_ago(&self) -> Duration {
        Duration::from_millis(millis().saturating_sub(self.tried_at).max(0) as u64)
    }
    /// Seconds until a failed read is worth another try.
    pub fn retry_secs(&self) -> Option<i64> {
        let failed = self.error.is_some() && self.failures > 0;
        failed.then(|| self.pause(millis()).max(0) / 1000 + 1)
    }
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

/// The last reading any session kept, however old, without reading anew.
pub fn peek<T: DeserializeOwned>(store: &Store, name: &str) -> Option<Reading<T>> {
    let file = store.cache().join(format!("{name}.json"));
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

/// The kept reading if `fresh` accepts it, else a new one. `now_please` also
/// ends the pause after failures; for a request the user made. `read` gets the last
/// good value.
pub async fn shared<T: Clone + Serialize + DeserializeOwned>(
    store: &Store,
    name: &str,
    now_please: bool,
    fresh: impl Fn(&T, i64) -> bool,
    read: impl AsyncFnOnce(Option<T>) -> Result<T>,
) -> Result<Reading<T>> {
    let file = store.cache().join(format!("{name}.json"));
    let load = || peek::<T>(store, name);
    let asked = millis();
    let good = |kept: &Reading<T>| {
        // A clock rollback must not make an observation fresh or extend a
        // failed attempt's backoff indefinitely.
        let age = crate::now().saturating_sub(kept.observed_at);
        if age < 0 || kept.tried_at > millis() {
            return false;
        }
        // One that began after the question answers it.
        let ours = now_please && kept.tried_at < asked;
        let usable = kept.value.as_ref().is_some_and(|v| fresh(v, age));
        !ours && (kept.pause(millis()) > 0 || kept.error.is_none() && usable)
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
            let text = "another session has been reading this for too long";
            let error = Failure::new(crate::types::FailureKind::Timeout, text);
            let mut kept = kept.ok_or(error.clone())?;
            kept.error = Some(error);
            return Ok(kept);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let kept = load();
    if let Some(kept) = kept.as_ref().filter(|k| good(k)) {
        return Ok(kept.clone());
    }
    let tried_at = millis();
    let reading = match read(kept.as_ref().and_then(|k| k.value.clone())).await {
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

/// Counts an attempt that was given up as a failure, so that nobody tries again
/// before its pause is over. A read that still goes on may replace it.
pub fn gave_up<T: Serialize + DeserializeOwned>(
    store: &Store,
    name: &str,
    error: Failure,
) -> Option<Reading<T>> {
    let kept = peek::<T>(store, name);
    let reading = Reading {
        observed_at: kept.as_ref().map_or(0, |k| k.observed_at),
        failures: kept.as_ref().map_or(0, |k| k.failures).saturating_add(1),
        value: kept.and_then(|k| k.value),
        error: Some(error),
        tried_at: millis(),
    };
    let text = serde_json::to_vec(&reading).ok()?;
    store::write_atomic(&store.cache().join(format!("{name}.json")), &text).ok()?;
    Some(reading)
}

/// Readings of commits and branches that are gone. The words beside them, which have
/// no `.json`, are small and say what was told already.
fn prune(dir: PathBuf) {
    let Ok(all) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = all
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|e| e == "json"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() > MOST_FILES {
        files.sort();
        for (_, path) in &files[..files.len() - MOST_FILES / 2] {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_is_not_waited_for_rests_up_to_a_fifth_longer() {
        let mut kept = Reading::<()> {
            observed_at: 0,
            value: None,
            error: None,
            failures: 0,
            tried_at: millis(),
        };
        assert_eq!(kept.rest(), 0);
        kept.failures = 1;
        kept.tried_at = i64::MAX;
        assert_eq!(kept.pause(millis()), 0);
        kept.tried_at = i64::MIN;
        assert_eq!(kept.rest(), 0);
        let mut spread = std::collections::BTreeSet::new();
        for (failures, wait) in [(1, 60), (2, 120), (5, 900), (40, 900)] {
            kept.failures = failures;
            for earlier in 0..20 {
                kept.tried_at = millis() - earlier * 997;
                let left = kept.rest() + earlier;
                assert!((wait - 1..=wait * 6 / 5 + 1).contains(&left), "{left}");
                spread.insert(left - wait);
            }
            kept.tried_at = millis() - wait * 1200 - 1000;
            assert_eq!(kept.rest(), 0);
        }
        assert!(spread.len() > 10, "{spread:?}");
    }
}
