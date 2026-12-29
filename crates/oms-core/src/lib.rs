//! Collaboration core shared by every harness adapter. It runs official agent
//! CLIs as supervised workers; it owns no LLM loop, credential or chat history.

pub mod bench;
pub mod billing;
pub mod cache;
pub mod catalog;
pub mod cluster;
pub mod config;
mod delivery;
pub mod digest;
pub mod github;
pub mod goal;
pub mod history;
pub mod machines;
pub mod memory;
pub mod past;
pub mod patches;
pub mod process;
pub mod projects;
pub mod provider;
pub mod quota;
pub mod remote;
pub mod resources;
pub mod routing;
pub mod rpc;
pub mod runs;
pub mod sandbox;
pub mod schedule;
pub mod scrub;
pub mod served;
pub mod slurm;
pub mod store;
pub mod tailscale;
pub mod types;
pub mod usage;
pub mod verify;
pub mod workspace;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The commit of this build, or "unknown".
pub const REVISION: &str = env!("OMS_REVISION");
pub const LONG_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("OMS_REVISION"), ")");
/// Version and revision as they stand in the file, where `oms doctor` reads them
/// without running a binary it found. Keep the binary marker for older readers.
pub static BUILD: &str = concat!(
    "\0oms-v2 build ",
    env!("CARGO_PKG_VERSION"),
    " ",
    env!("OMS_REVISION"),
    "\0"
);
/// The part of `BUILD` before the version.
pub const BUILD_MARK: &str = "\0oms-v2 build ";

/// Version and revision of this build, read from `BUILD`, which keeps it in the file.
pub fn build() -> (&'static str, &'static str) {
    let text = std::hint::black_box(BUILD).trim_matches('\0');
    let mut words = text.rsplitn(3, ' ');
    let revision = words.next().unwrap_or(REVISION);
    (words.next().unwrap_or(VERSION), revision)
}
/// Bumped when an existing method or field changes meaning, or when the Pi
/// extension needs methods that older cores lack: a core of another protocol that
/// Pi kept over /reload then only finishes its runs.
pub const PROTOCOL_VERSION: u32 = 6;

/// Milliseconds since the Unix epoch.
pub fn millis() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as i64)
}

/// Work that waits on files or locks, off the async workers.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> types::Result<T> + Send + 'static,
) -> types::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| types::Failure::new(types::FailureKind::Unknown, e.to_string()))?
}

/// Where a request wants to work, symbolic links resolved.
pub(crate) fn directory(cwd: &str) -> types::Result<std::path::PathBuf> {
    std::fs::canonicalize(cwd)
        .ok()
        .filter(|p| p.is_dir())
        .ok_or_else(|| types::Failure::invalid(format!("not a directory: {cwd}")))
}

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
