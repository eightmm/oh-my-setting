//! The real binary against fake provider CLIs.
mod bench;
mod billing;
mod doctor;
mod github;
mod history;
mod jobs;
mod remote;
mod rig;
mod schedule;
mod session;
#[cfg(feature = "web")]
mod web;
mod workers;
