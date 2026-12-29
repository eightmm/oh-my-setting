//! Bounded, read-only cgroup v2 metrics for an existing OMS project slice.
use crate::types::Result;
use serde::{Deserialize, Serialize};
use std::{fs, io::Read, path::Path};

const MAX_METRIC_BYTES: usize = 4096;

/// Effective kernel limits and usage for one project's cgroup slice.
/// Unknown, absent, unlimited or unparseable numeric metrics stay `None`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub active: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_max_mib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_cpus: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_cpus: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_usage_usec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throttled_usec: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_current_mib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_high_mib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_max_mib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swap_current_mib: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks_current: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks_max: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_pressure: Option<f64>,
}

pub(super) fn read(pool: &Path, project: &Path) -> Result<Option<Snapshot>> {
    match fs::metadata(project) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }

    let pool_cpus = read_budget(pool);
    let project_cpus = read_budget(project);
    let (cpu_usage_usec, throttled_usec) =
        read_bounded(&project.join("cpu.stat")).map_or((None, None), |text| parse_cpu_stat(&text));
    let memory_current_mib = read_mib(&project.join("memory.current"));
    let memory_high_mib = read_mib(&project.join("memory.high"));
    let memory_max_mib = read_mib(&project.join("memory.max"));
    let swap_current_mib = read_mib(&project.join("memory.swap.current"));
    let tasks_current = read_bounded(&project.join("pids.current")).and_then(|s| parse_u64(&s));
    let tasks_max = read_bounded(&project.join("pids.max")).and_then(|s| parse_u64(&s));
    let cpu_pressure =
        read_bounded(&project.join("cpu.pressure")).and_then(|s| parse_cpu_pressure(&s));
    let active = read_bounded(&project.join("cgroup.events")).and_then(|s| parse_active(&s));

    Ok(Some(Snapshot {
        active,
        swap_max_mib: read_mib(&project.join("memory.swap.max")),
        pool_cpus,
        project_cpus,
        cpu_usage_usec,
        throttled_usec,
        memory_current_mib,
        memory_high_mib,
        memory_max_mib,
        swap_current_mib,
        tasks_current,
        tasks_max,
        cpu_pressure,
    }))
}

pub(super) fn read_bounded(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_METRIC_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_METRIC_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn read_budget(dir: &Path) -> Option<u16> {
    read_bounded(&dir.join("cpu.max")).and_then(|text| super::parse_budget(&text).ok().flatten())
}

fn read_mib(path: &Path) -> Option<u64> {
    read_bounded(path)
        .and_then(|text| parse_u64(&text))
        .map(|bytes| bytes >> 20)
}

fn parse_u64(text: &str) -> Option<u64> {
    let trimmed = text.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

fn parse_cpu_stat(text: &str) -> (Option<u64>, Option<u64>) {
    let mut usage_usec = None;
    let mut throttled_usec = None;
    for line in text.lines() {
        let mut parts = line.split_ascii_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let value = match (parts.next(), parts.next()) {
            (Some(val), None) => parse_u64(val),
            _ => None,
        };
        match key {
            "usage_usec" => usage_usec = value,
            "throttled_usec" => throttled_usec = value,
            _ => {}
        }
    }
    (usage_usec, throttled_usec)
}

fn parse_active(text: &str) -> Option<bool> {
    let mut lines = text.lines().filter_map(|s| s.strip_prefix("populated "));
    match (lines.next(), lines.next()) {
        (Some("0"), None) => Some(false),
        (Some("1"), None) => Some(true),
        _ => None,
    }
}

pub(super) fn parse_cpu_pressure(text: &str) -> Option<f64> {
    let mut lines = text.lines().filter_map(|s| s.strip_prefix("some "));
    let mut values = lines
        .next()?
        .split_ascii_whitespace()
        .filter_map(|t| t.strip_prefix("avg10="));
    let raw = values.next()?;
    if lines.next().is_some() || values.next().is_some() {
        return None;
    }
    if !raw.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
        return None;
    }
    let value = raw.parse::<f64>().ok()?;
    (value.is_finite() && (0.0..=100.0).contains(&value)).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::DirBuilderExt,
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    struct Fixture {
        root: PathBuf,
        pool: PathBuf,
        project: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "oms-resources-metrics-{}-{}-{id}",
                std::process::id(),
                tag
            ));
            let pool = root.join("omscompute.slice");
            let project = pool.join("omscompute-test.slice");
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            fs::create_dir_all(&project).unwrap();
            Self {
                root,
                pool,
                project,
            }
        }

        fn write_pool(&self, name: &str, content: impl AsRef<[u8]>) {
            fs::write(self.pool.join(name), content).unwrap();
        }

        fn write_project(&self, name: &str, content: impl AsRef<[u8]>) {
            fs::write(self.project.join(name), content).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn valid_snapshot_reads_all_metrics_without_exposing_paths() {
        let fx = Fixture::new("valid");
        fx.write_pool("cpu.max", "800000 100000\n");
        fx.write_project("cpu.max", "400000 100000\n");
        fx.write_project(
            "cpu.stat",
            "usage_usec 1234567\nuser_usec 1000000\nsystem_usec 234567\nnr_periods 50\nnr_throttled 3\nthrottled_usec 45000\n",
        );
        fx.write_project("memory.current", format!("{}\n", 256u64 << 20));
        fx.write_project("memory.high", format!("{}\n", 1024u64 << 20));
        fx.write_project("memory.max", format!("{}\n", 2048u64 << 20));
        fx.write_project("memory.swap.current", format!("{}\n", 16u64 << 20));
        fx.write_project("memory.swap.max", "0\n");
        fx.write_project("pids.current", "14\n");
        fx.write_project("pids.max", "256\n");
        fx.write_project(
            "cpu.pressure",
            "some avg10=12.50 avg60=4.25 avg300=1.00 total=99999\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
        );
        fx.write_project("cgroup.events", "populated 1\nfrozen 0\n");

        let snap = read(&fx.pool, &fx.project).unwrap().unwrap();
        assert_eq!(
            snap,
            Snapshot {
                active: Some(true),
                swap_max_mib: Some(0),
                pool_cpus: Some(8),
                project_cpus: Some(4),
                cpu_usage_usec: Some(1_234_567),
                throttled_usec: Some(45_000),
                memory_current_mib: Some(256),
                memory_high_mib: Some(1024),
                memory_max_mib: Some(2048),
                swap_current_mib: Some(16),
                tasks_current: Some(14),
                tasks_max: Some(256),
                cpu_pressure: Some(12.5),
            }
        );

        let json = serde_json::to_string(&snap).unwrap();
        assert!(!json.contains("omscompute"));
        assert!(!json.contains(fx.root.to_str().unwrap()));
        let roundtrip: Snapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, snap);
    }

    #[test]
    fn no_limit_and_absent_files_stay_none_not_zero() {
        let fx = Fixture::new("nolimit");
        fx.write_pool("cpu.max", "max 100000\n");
        fx.write_project("cpu.max", "max 100000\n");
        fx.write_project("cpu.stat", "usage_usec 0\nuser_usec 0\nsystem_usec 0\n");
        fx.write_project("memory.current", "0\n");
        fx.write_project("memory.high", "max\n");
        fx.write_project("memory.max", "max\n");
        fx.write_project("pids.current", "0\n");
        fx.write_project("pids.max", "max\n");
        fx.write_project("cgroup.events", "populated 0\nfrozen 0\n");

        let snap = read(&fx.pool, &fx.project).unwrap().unwrap();
        assert_eq!(
            snap,
            Snapshot {
                active: Some(false),
                swap_max_mib: None,
                pool_cpus: None,
                project_cpus: None,
                cpu_usage_usec: Some(0),
                throttled_usec: None,
                memory_current_mib: Some(0),
                memory_high_mib: None,
                memory_max_mib: None,
                swap_current_mib: None,
                tasks_current: Some(0),
                tasks_max: None,
                cpu_pressure: None,
            }
        );

        let value = serde_json::to_value(snap).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "active": false,
                "cpu_usage_usec": 0,
                "memory_current_mib": 0,
                "tasks_current": 0,
            })
        );
    }

    #[test]
    fn missing_project_slice_returns_none() {
        let fx = Fixture::new("missing");
        assert_eq!(read(&fx.pool, &fx.pool.join("absent.slice")).unwrap(), None);
    }

    #[test]
    fn empty_project_slice_returns_unknown_metrics_and_activity() {
        let fx = Fixture::new("empty");
        assert_eq!(
            read(&fx.pool, &fx.project).unwrap(),
            Some(Snapshot::default())
        );
    }

    #[test]
    fn malformed_and_oversized_metrics_become_none() {
        let fx = Fixture::new("malformed");
        fx.write_pool("cpu.max", "150000 100000\n");
        fx.write_project("cpu.max", "0 100000\n");
        fx.write_project("cpu.stat", "usage_usec -5\nthrottled_usec 12 extra\n");
        fx.write_project("memory.current", "max\n");
        fx.write_project("memory.high", "+1048576\n");
        fx.write_project(
            "memory.max",
            format!("{}1048576\n", " ".repeat(MAX_METRIC_BYTES)),
        );
        fx.write_project("memory.swap.current", [0xffu8, 0xfe]);
        fx.write_project("pids.current", "");
        fx.write_project("pids.max", "-1\n");
        fx.write_project("cpu.pressure", "some avg10=NaN avg60=0.00\n");
        fx.write_project("cgroup.events", "populated 2\n");

        assert_eq!(
            read(&fx.pool, &fx.project).unwrap(),
            Some(Snapshot::default())
        );

        for bad in [
            "",
            "full avg10=5.00 avg60=1.00 avg300=0.00 total=10\n",
            "some avg60=1.00 avg300=0.00 total=10\n",
            "some avg10=inf avg60=0.00\n",
            "some avg10=-1.00 avg60=0.00\n",
            "some avg10=+1.00 avg60=0.00\n",
            "some avg10=100.01 avg60=0.00\n",
            "some avg10=abc\n",
        ] {
            assert_eq!(parse_cpu_pressure(bad), None, "{bad:?}");
        }
    }
}
