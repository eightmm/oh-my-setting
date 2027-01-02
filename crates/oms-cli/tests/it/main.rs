//! The real binary against fake provider CLIs.
mod ai;
mod billing;
mod doctor;
mod github;
mod history;
mod jobs;
mod mcp;
mod projects;
mod remote;
mod reserve;
mod rig;
mod schedule;
mod session;
mod statusline;
#[cfg(feature = "web")]
mod web;
mod workers;

/// Nobody who did not ask for it gets a server.
#[cfg(not(feature = "web"))]
#[test]
fn a_plain_build_has_no_web() {
    let out = rig::Rig::new().cli(&["web"]);
    assert_eq!(out.status.code(), Some(2));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("unrecognized subcommand 'web'"), "{said}");
}
