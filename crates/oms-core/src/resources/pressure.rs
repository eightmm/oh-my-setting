//! Admission for an explicitly deferrable command. Never hold up a chat or an attach.
use super::{
    group,
    metrics::{parse_cpu_pressure, read_bounded},
};
use crate::{
    config::{Paths, Resources},
    store::Store,
    types::{Failure, Result},
};
use serde_json::{Value, json};
use std::{
    fs::File,
    path::Path,
    time::{Duration, Instant},
};

fn kernel(name: &str) -> Option<String> {
    cfg!(target_os = "linux")
        .then(|| read_bounded(Path::new(name)))
        .flatten()
}
fn pressure(path: &str) -> Option<f64> {
    parse_cpu_pressure(&kernel(path)?)
}
fn memory(text: &str, total: &str, free: &str) -> (Option<u64>, Option<u64>) {
    let kib = |name: &str| {
        let mut rows = text.lines().filter_map(|s| s.strip_prefix(name));
        let n = rows
            .next()?
            .trim()
            .strip_suffix(" kB")?
            .parse::<u64>()
            .ok()?;
        rows.next().is_none().then_some(n)
    };
    match (kib(total), kib(free)) {
        (Some(n), Some(m)) if m > n => (None, None),
        (Some(n), free) => (Some(n / 1024), free.map(|m| m / 1024)),
        _ => (None, None),
    }
}

/// The processors of the host, which the load is of: this process may have fewer.
fn threads() -> Option<u64> {
    let text = kernel("/sys/devices/system/cpu/online")?;
    text.trim().split(',').try_fold(0u64, |all, part| {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (first, last) = (first.parse::<u64>().ok()?, last.parse::<u64>().ok()?);
        all.checked_add(last.checked_sub(first)?.checked_add(1)?)
    })
}

/// Host measurements and this process's CPU count. No provider or external command.
pub fn host() -> Value {
    let info = kernel("/proc/meminfo").unwrap_or_default();
    let (memory_mib, available_mib) = memory(&info, "MemTotal:", "MemAvailable:");
    let (swap_mib, swap_free_mib) = memory(&info, "SwapTotal:", "SwapFree:");
    let text = kernel("/proc/loadavg").unwrap_or_default();
    let mut parts = text.split_ascii_whitespace();
    let load: [Option<f64>; 3] = std::array::from_fn(|_| {
        parts
            .next()?
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && *n >= 0.)
    });
    json!({"cpus":std::thread::available_parallelism().ok(),"threads":threads(),"load":load,
        "memory_mib":memory_mib,"available_mib":available_mib,"swap_mib":swap_mib,"swap_free_mib":swap_free_mib,
        "cpu_pressure":pressure("/proc/pressure/cpu"),"io_pressure":pressure("/proc/pressure/io")})
}

fn used(slice: &Path) -> Result<u64> {
    read_bounded(&slice.join("cpu.stat"))
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("usage_usec ")?.parse().ok())
        })
        .ok_or_else(|| Failure::invalid("cannot read CPU use while waiting"))
}

// Allow a start only with room for at least half a CPU in both budgets.
// The new command can use the remaining capacity up to its usual thread hints.
fn room(cpus: u16, before: u64, now: u64, elapsed: Duration) -> Result<u16> {
    let delta = now
        .checked_sub(before)
        .ok_or_else(|| Failure::invalid("CPU counters reset while waiting"))?;
    let free = f64::from(cpus) - delta as f64 / elapsed.as_micros().max(1) as f64;
    Ok(free.round() as u16)
}

/// The lock covers sampling and stays held to exec, not for the life of the job.
/// A competing launcher therefore observes the work of the preceding one.
pub(super) fn admit(policy: Resources, seconds: u16) -> Result<(File, u16)> {
    let store = Store::open(&Paths::from_env()?.state)?;
    let current = group()?;
    let project = current
        .parent()
        .ok_or_else(|| Failure::invalid("no project slice"))?;
    let pool = project
        .parent()
        .ok_or_else(|| Failure::invalid("no pool slice"))?;
    let end = Instant::now() + Duration::from_secs(seconds.into());
    let sample = Duration::from_millis(250);
    let mut told = false;
    while Instant::now() + sample <= end {
        if let Some(guard) = store.lock("compute-start.lock")? {
            let start = Instant::now();
            let before = (used(pool)?, used(project)?);
            std::thread::sleep(sample);
            let after = (used(pool)?, used(project)?);
            let elapsed = start.elapsed();
            let pool_free = room(policy.cpus, before.0, after.0, elapsed)?;
            let project_free = room(policy.ceiling(), before.1, after.1, elapsed)?;
            let free = pool_free.min(project_free);
            let psi = pressure("/proc/pressure/cpu")
                .ok_or_else(|| Failure::invalid("--wait requires CPU pressure data"))?;
            if free > 0 && psi < 25. && Instant::now() <= end {
                return Ok((guard, free));
            }
        }
        if !told {
            eprintln!("oms: waiting for CPU capacity (up to {seconds}s)");
            told = true;
        }
        std::thread::sleep(sample.min(end.saturating_duration_since(Instant::now())));
    }
    Err(Failure::invalid(
        "timed out waiting for CPU capacity; command not started",
    ))
}

#[test]
fn measured_headroom_and_unknowns() {
    let window = Duration::from_millis(250);
    assert_eq!(room(2, 0, 500000, window).unwrap(), 0);
    assert_eq!(room(4, 100, 500100, window).unwrap(), 2);
    assert!(room(1, 200, 0, window).is_err());
    let read = |text| memory(text, "SwapTotal:", "SwapFree:");
    assert_eq!(read("SwapTotal: 0 kB\nSwapFree: 0 kB"), (Some(0), Some(0)));
    assert_eq!(read("SwapTotal: 1024 kB\nSwapFree: 1025 kB"), (None, None));
    assert_eq!(read("SwapTotal: 1024 kB\nSwapFree: 5 GB"), (Some(1), None));
}
