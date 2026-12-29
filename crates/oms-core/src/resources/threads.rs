//! Hints for tools which would otherwise create one thread per visible CPU.
use std::process::Command;

const KEYS: [&str; 7] = [
    "CARGO_BUILD_JOBS",
    "RAYON_NUM_THREADS",
    "OMP_NUM_THREADS",
    "OPENBLAS_NUM_THREADS",
    "MKL_NUM_THREADS",
    "NUMEXPR_NUM_THREADS",
    "OMP_THREAD_LIMIT",
];

/// Worker and verification environments are filtered. Only carry numeric
/// hints out of an OMS scope; entering one always ends in exec or exit.
pub(crate) fn hint(name: &str, value: &str) -> bool {
    static LIMITED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    KEYS.contains(&name)
        && value.len() <= 5
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.parse::<u16>().is_ok_and(|n| n > 0)
        && *LIMITED.get_or_init(|| {
            super::group().is_ok_and(|path| path.ancestors().any(|p| p.ends_with(super::POOL)))
        })
}

/// Keep lower positive counts. Replace malformed or nested OpenMP settings
/// with a bounded scalar. Never change the controller's environment.
pub(super) fn apply(command: &mut Command, threads: u16) {
    for key in KEYS {
        let current = command.get_envs().find(|(k, _)| *k == key).map_or_else(
            || std::env::var_os(key),
            |(_, value)| value.map(ToOwned::to_owned),
        );
        let n = current
            .as_deref()
            .and_then(|s| s.to_str())
            .map(str::trim_ascii)
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(threads)
            .min(threads);
        command.env(key, n.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    #[test]
    fn honors_lower_limits_and_replaces_unusable_values() {
        let mut cmd = Command::new("true");
        cmd.env("MAKEFLAGS", "-j8");
        for (key, v) in KEYS
            .into_iter()
            .zip([" 002\t", "1", "2,2", "12", "-1", "0", "bad"])
        {
            cmd.env(key, v);
        }
        cmd.env("OMP_THREAD_LIMIT", OsStr::from_bytes(b"\xff"));
        apply(&mut cmd, 4);
        let values: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
        for (key, n) in KEYS.into_iter().zip(["2", "1", "4", "4", "4", "4", "4"]) {
            assert_eq!(values[OsStr::new(key)], Some(OsStr::new(n)), "{key}");
        }
        assert_eq!(values[OsStr::new("MAKEFLAGS")], Some(OsStr::new("-j8")));
    }
}
