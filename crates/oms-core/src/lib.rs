//! Collaboration core shared by every harness adapter. It runs official agent
//! CLIs as supervised workers; it owns no LLM loop, credential or chat history.

pub mod bench;
pub mod billing;
pub mod cache;
pub mod config;
pub mod digest;
pub mod github;
pub mod history;
pub mod machines;
pub mod patches;
pub mod process;
pub mod provider;
pub mod quota;
pub mod remote;
pub mod routing;
pub mod rpc;
pub mod runs;
pub mod scrub;
pub mod slurm;
pub mod store;
pub mod types;
pub mod workspace;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The commit of this build, or "unknown".
pub const REVISION: &str = env!("OMS_REVISION");
pub const LONG_VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("OMS_REVISION"), ")");
/// Bumped only when an existing method or field changes meaning.
pub const PROTOCOL_VERSION: u32 = 2;

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
