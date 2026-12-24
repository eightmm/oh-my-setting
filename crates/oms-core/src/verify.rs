//! What checks tell: why a job failed, on what machine and with which tools it ran, and
//! what a verifying worker hears of the result it checks.
use crate::{
    process, scrub,
    types::{Action, RunRecord, RunStatus},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, time::Duration};

mod evidence;
mod presentation;
#[cfg(test)]
mod tests;

pub use evidence::judge;
pub use presentation::claim;
pub(crate) use presentation::independence;

/// Characters shown of a command.
const MOST_COMMAND: usize = 300;
/// Programs whose version one result records at most.
const MOST_VERSIONS: usize = 6;

/// Why a job did not pass, worked out when it ended and kept in its record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailureCause {
    pub cause: Cause,
    /// The run or log line it was read from; a log line is the command's own text.
    pub evidence: Option<String>,
}

/// Why a check did not pass. Only `code` is fixed by changing the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// A test or the compiler reported a failure of the code or its tests.
    Code,
    /// A program, an interpreter or a system library is missing or does not fit.
    Environment,
    /// A package could not be resolved.
    Dependency,
    Network,
    /// Out of memory, GPU or disk.
    Resources,
    Timeout,
    /// The same files passed before.
    Flaky,
    /// The commit without the changes failed with the same exit code.
    PreExisting,
    /// Nothing said which.
    Unknown,
}

/// Programs whose version a result records.
const RUNNERS: [&str; 19] = [
    "cargo", "npm", "pnpm", "yarn", "bun", "node", "pytest", "python", "python3", "uv", "poetry",
    "tox", "make", "just", "go", "ruff", "mypy", "nox", "deno",
];

/// Text of a command or a worker shown to the model: secrets hidden, control characters
/// and new lines made visible as spaces, length bounded.
fn clean(text: &str, most: usize) -> String {
    // Unseen characters go first, or a key split by one would pass the redaction.
    let text = scrub::redact(&scrub::visible(text, false)).into_owned();
    scrub::head(&text, most).to_string()
}

/// What a failed job's cause is read from: the job, the jobs of the same command in
/// the same place before it and the end of its log.
struct Evidence {
    last: RunRecord,
    earlier: Vec<RunRecord>,
    tail: String,
    /// Why it ended, as OMS said, for a job that did not start.
    why: Option<String>,
}

fn finished_job(run: &RunRecord) -> bool {
    run.action == Action::Job
        && matches!(
            run.status,
            RunStatus::Succeeded | RunStatus::Failed | RunStatus::TimedOut | RunStatus::Cancelled
        )
}

/// Bytes of the checked result's report a verifying worker is shown.
const MOST_CLAIM: usize = 2000;

/// Earlier jobs of the same command that a failure is compared with.
const MOST_EARLIER: usize = 20;
/// The end of a failed job's log that is searched for a cause.
const MOST_TAIL: u64 = 64 * 1024;

/// The end of a log, as text.
fn tail(path: &str) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let size = file.metadata().map_or(0, |m| m.len());
    let _ = file.seek(SeekFrom::Start(size.saturating_sub(MOST_TAIL)));
    let mut bytes = Vec::new();
    let _ = file.take(MOST_TAIL).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Log lines that name a cause other than the code, the narrower first: phrases tools
/// print for that cause and tests rarely do.
const CAUSES: [(Cause, &[&str]); 4] = [
    (
        Cause::Resources,
        &[
            "cuda out of memory",
            "outofmemoryerror",
            "cannot allocate memory",
            "std::bad_alloc",
            "no space left on device",
            "no cuda-capable device",
            "cuda-capable devices are busy",
        ],
    ),
    (
        Cause::Network,
        &[
            "could not resolve host",
            "temporary failure in name resolution",
            "network is unreachable",
            "getaddrinfo enotfound",
            "eai_again",
            "spurious network error",
        ],
    ),
    (
        Cause::Dependency,
        &[
            "no matching distribution found",
            "could not find a version that satisfies",
            "failed to select a version",
            "no matching package named",
            "eresolve",
            "version solving failed",
            "could not resolve dependencies",
            "lock file needs to be updated",
        ],
    ),
    (
        Cause::Environment,
        &["bad interpreter", "exec format error", "version `glibc_"],
    ),
];

/// This machine's name, as a result records it.
pub fn machine() -> String {
    rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned()
}

/// The system, and the versions of the known programs `command` names, as they answer
/// in `cwd` with the command's own environment.
pub async fn environment(command: &str, cwd: &Path, env: &BTreeMap<String, String>) -> Vec<String> {
    let mut out = vec![format!(
        "{} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )];
    let mut programs: Vec<&str> = Vec::new();
    for word in command.split(|c: char| c.is_whitespace() || ";&|()".contains(c)) {
        if RUNNERS.contains(&word) && !programs.contains(&word) && programs.len() < MOST_VERSIONS {
            programs.push(word);
        }
    }
    for program in programs {
        let args = if program == "go" {
            "version"
        } else {
            "--version"
        };
        let spec = process::Spec {
            program: program.into(),
            args: vec![args.into()],
            env: env.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            merged: true,
            cwd: cwd.to_path_buf(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: Duration::from_secs(5),
        };
        if let Ok((0, text, _)) = process::capture(spec).await
            && let Some(first) = text.lines().map(str::trim).find(|l| !l.is_empty())
        {
            out.push(scrub::head(&scrub::redact(first), 100).to_string());
        }
    }
    out
}
