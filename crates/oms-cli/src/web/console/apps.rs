//! What the apps in the terminals say of themselves: what they are about, and whether they
//! work. Only what an app states counts. That its screen stands still is no such statement,
//! so the state stays unknown then.
use oms_core::{process, provider::Kind, scrub};
use serde_json::Value;
use std::path::PathBuf;

const APPS: [&str; 3] = ["claude", "codex", "agy"];

/// What the web asks of an app at its start, so that its terminal title tells its state.
/// Both are settings that the apps document, and hold for this start only.
pub fn args(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Codex => &[
            "-c",
            r#"tui.terminal_title=["activity","run-state","thread-title"]"#,
        ],
        // AGY reports disabled overage on the assumption that the run passes the first.
        Kind::Agy => &[
            "--settings",
            r#"{"useG1Credits":false,"title":{"type":"command","command":"sed -n 's/.*\"agent_state\": *\"\\([a-z_]*\\)\".*/agent \\1/p'"}}"#,
        ],
        _ => &[],
    }
}

pub fn known(program: &str) -> Option<&'static str> {
    APPS.into_iter().find(|a| *a == program)
}

/// The app that has the terminal of this process now, such as one started in a shell.
pub fn front(root: i32) -> Option<(&'static str, i32)> {
    let stat = std::fs::read_to_string(format!("/proc/{root}/stat")).ok()?;
    // Field 8, the foreground group; the name before may contain spaces and ')'.
    let group = stat.rsplit_once(')')?.1.split_whitespace().nth(5)?;
    let pid = group.parse().ok().filter(|n| *n > 0)?;
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some((known(name.trim())?, pid))
}

#[derive(Clone)]
pub struct App {
    pub program: &'static str,
    pub title: String,
    pub state: Option<&'static str>,
}

impl App {
    pub fn read(program: &'static str, pid: i32, title: &str) -> Self {
        let (title, state) = match program {
            // Without its sign before it, the title is still the one that tmux began with.
            "claude" => {
                let own = !title.starts_with(char::is_alphanumeric);
                (if own { title } else { "" }, claude(pid))
            }
            "codex" => codex(title),
            _ => ("", agy(title)),
        };
        // A sign for the state may be before it.
        let title = title.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '/');
        let title = if title == "Claude Code" { "" } else { title };
        Self {
            program,
            title: short(title),
            state,
        }
    }
}

pub fn short(title: &str) -> String {
    let title = scrub::redact(title);
    title
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect()
}

/// Its own record of a session that runs, beside which it keeps other files: only this one
/// is read, and only if it is of this very process.
fn claude(pid: i32) -> Option<&'static str> {
    let set = std::env::var_os(Kind::Claude.home_env()).map(PathBuf::from);
    let home = set
        .filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".claude")))?;
    let file = home.join(format!("sessions/{pid}.json"));
    if file.symlink_metadata().ok()?.len() > 64 * 1024 {
        return None;
    }
    let said: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    if said["procStart"].as_str()? != process::identify(pid)?.started {
        return None;
    }
    match said["status"].as_str()? {
        "busy" => Some("working"),
        // It takes a message, also while a command of it still runs in the background.
        "idle" | "shell" => Some("idle"),
        _ => None,
    }
}

/// `⠙ Working | title` while it works, `Ready | title` when it does not.
fn codex(title: &str) -> (&str, Option<&'static str>) {
    let (run, rest) = title.split_once(" | ").unwrap_or((title, ""));
    if run.contains("Action Required") {
        let rest = rest.split_once(" | ").map_or(rest, |(_, rest)| rest);
        return (rest, Some("asking"));
    }
    let state = match run.rsplit(' ').next() {
        Some("Ready") => "idle",
        Some("Working" | "Thinking") => "working",
        // One that was started by hand: only its sign for work is sure.
        _ if run.starts_with(|c| ('\u{2800}'..='\u{28ff}').contains(&c)) => {
            return (title, Some("working"));
        }
        _ => return ("", None),
    };
    // Before the first message it is the number of the session.
    let id = rest.len() == 36 && rest.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-');
    (if id { "" } else { rest }, Some(state))
}

fn agy(title: &str) -> Option<&'static str> {
    match title.strip_prefix("agent ")? {
        "idle" => Some("idle"),
        "working" | "tool_use" | "reviewing" => Some("working"),
        "authenticating" => Some("asking"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_is_only_what_an_app_says() {
        let read = |program, title| {
            let app = App::read(program, 0, title);
            (app.title, app.state)
        };
        let said = |title: &str, state| (title.to_string(), state);
        for (program, title, want) in [
            (
                "codex",
                "⠙ Working | say hello",
                said("say hello", Some("working")),
            ),
            ("codex", "Ready | a | b", said("a | b", Some("idle"))),
            (
                "codex",
                "Ready | 01a2d48a-e47d-75d2-89fc-b31ed9a905cd",
                said("", Some("idle")),
            ),
            (
                "codex",
                "[ ! ] Action Required | Working | t",
                said("t", Some("asking")),
            ),
            ("codex", "⠙ by hand", said("by hand", Some("working"))),
            ("codex", "my-host", said("", None)),
            ("claude", "✳ A plan", said("A plan", None)),
            ("claude", "✳ Claude Code", said("", None)),
            ("claude", "my-host", said("", None)),
            ("agy", "agent tool_use", said("", Some("working"))),
            ("agy", "agent idle", said("", Some("idle"))),
            ("agy", "my-host", said("", None)),
        ] {
            assert_eq!(read(program, title), want, "{program} {title}");
        }
    }
}
