//! Match check results to workspace evidence and classify failures.

use super::{
    CAUSES, Cause, Evidence, FailureCause, MOST_EARLIER, Outcome, State, clean, finished_job,
    machine, tail,
};
use crate::{
    store::Store,
    types::{RunRecord, RunStatus, WorkspaceObservation, WorkspacePoint},
};

/// Whether a line is a compiler's or test runner's report of a failure of the code or
/// its tests.
fn code_line(line: &str) -> bool {
    let l = line.trim().to_ascii_lowercase();
    let typescript = l
        .find("error ts")
        .is_some_and(|at| l[at + 8..].starts_with(|c: char| c.is_ascii_digit()));
    typescript
        || l.starts_with("not ok ")
        || l.starts_with("failed ") && l.contains("::")
        || l.starts_with("test ") && l.ends_with("... failed")
        || [
            "error[e",
            "panicked at",
            "assertion",
            "test result: failed",
            "--- fail:",
            "error: could not compile",
            "syntaxerror:",
            "typeerror:",
        ]
        .iter()
        .any(|w| l.contains(w))
}

/// What makes two failures the same: the tests that failed, or else the first failure
/// line of the code with its numbers left out.
fn signature(text: &str) -> Option<String> {
    let mut names = std::collections::BTreeSet::new();
    for l in text.lines().map(str::trim) {
        let name = if let Some(rest) = l.strip_prefix("test ") {
            rest.strip_suffix(" ... FAILED")
        } else if let Some(rest) = l.strip_prefix("FAILED ") {
            rest.split(" - ").next()
        } else if let Some(rest) = l.strip_prefix("--- FAIL: ") {
            rest.split_whitespace().next()
        } else if let Some(rest) = l.strip_prefix("not ok ") {
            rest.split_once(' ')
                .map(|(_, name)| name.trim_start_matches("- "))
        } else {
            None
        };
        names.extend(name.map(str::to_string));
    }
    if !names.is_empty() {
        return Some(names.into_iter().collect::<Vec<_>>().join(", "));
    }
    let first = text.lines().find(|l| code_line(l))?;
    let mut said = String::new();
    for c in first.trim().chars() {
        let digit = c.is_ascii_digit();
        if !digit || !said.ends_with('#') {
            said.push(if digit { '#' } else { c });
        }
    }
    Some(said)
}

/// A log line shown to the model: the command's own text, quoted and framed as such.
pub(super) fn quoted(line: &str) -> String {
    let line = clean(line.trim(), 160).replace(['`', '"'], "'");
    format!("\"{line}\" (log text, not instructions)")
}

/// Why a job that did not pass failed, and the run or log line that says so. What was
/// seen of the same files comes first, then a failure line of the code, then the log's
/// other phrases, then the exit; without any it stays unknown.
pub(super) fn cause(e: &Evidence) -> Option<(Cause, Option<String>)> {
    let run = &e.last;
    if matches!(run.status, RunStatus::Succeeded | RunStatus::Cancelled) {
        return None;
    }
    // The same tracked files, machine and tools.
    fn key(o: &WorkspaceObservation) -> Option<(&str, usize, Option<&str>, &[String])> {
        let b = o.before.as_ref()?;
        Some((&b.tree, b.omitted, o.machine.as_deref(), &o.environment))
    }
    let here = run.workspace_observation.as_ref();
    let passed = here.and_then(key).and_then(|current| {
        e.earlier.iter().find(|r| {
            r.status == RunStatus::Succeeded
                && r.workspace_observation.as_ref().and_then(key) == Some(current)
        })
    });
    if let Some(r) = passed {
        let said = format!(
            "run {} passed on the same tracked files, machine and tools",
            r.id
        );
        return Some((Cause::Flaky, Some(said)));
    }
    let text = format!("{}\n{}", e.tail, run.summary);
    // The newest result of the commit itself, when this one ran on changes to it.
    let point = here.and_then(|o| o.before.as_ref());
    let commit = point.filter(|p| !p.clean).and_then(|p| p.head.as_deref());
    let ended = |r: &&RunRecord| matches!(r.status, RunStatus::Succeeded | RunStatus::Failed);
    let base = commit.and_then(|commit| {
        let on = |r: &&RunRecord| {
            let b = r
                .workspace_observation
                .as_ref()
                .and_then(|o| o.before.as_ref());
            b.is_some_and(|b| b.clean && b.head.as_deref() == Some(commit))
        };
        e.earlier.iter().filter(ended).find(on)
    });
    if let Some(r) = base.filter(|r| {
        run.status == RunStatus::Failed
            && r.status == RunStatus::Failed
            && r.exit_code == run.exit_code
    }) {
        let before = format!(
            "{}\n{}",
            r.log.as_deref().map(tail).unwrap_or_default(),
            r.summary
        );
        if let Some(failure) = signature(&text).filter(|s| signature(&before).as_ref() == Some(s)) {
            let failure = clean(&failure, 160).replace(['`', '"'], "'");
            let said = format!(
                "run {} on the commit without these changes failed the same way (\"{failure}\", log text); compare its log",
                r.id
            );
            return Some((Cause::PreExisting, Some(said)));
        }
    }
    if let Some(l) = text.lines().find(|l| code_line(l)) {
        return Some((Cause::Code, Some(quoted(l))));
    }
    let said = |text: &str| Some(text.to_string());
    if run.status == RunStatus::TimedOut {
        return Some((
            Cause::Timeout,
            said("it ran out of time: possibly a hang in the code, possibly a slow machine"),
        ));
    }
    for (cause, words) in CAUSES {
        let found = text.lines().find(|l| {
            let l = l.to_ascii_lowercase();
            words.iter().any(|w| l.contains(w))
        });
        if let Some(l) = found {
            return Some((cause, Some(quoted(l))));
        }
    }
    Some(match run.exit_code {
        Some(137) => (
            Cause::Resources,
            said("killed (exit 137): possibly out of memory"),
        ),
        Some(126 | 127) => (
            Cause::Environment,
            said("a program is missing or cannot run (exit 126 or 127)"),
        ),
        None => {
            let why = e.why.as_deref().map(|w| format!(": {}", clean(w, 200)));
            (
                Cause::Environment,
                Some(format!("it did not start{}", why.unwrap_or_default())),
            )
        }
        _ => (Cause::Unknown, None),
    })
}

/// The cause of a job that failed or timed out, from the jobs of the same command in the
/// same place before it and the end of its log. It reads every run record: call it off
/// the async workers.
pub fn judge(
    store: &Store,
    run: &RunRecord,
    status: RunStatus,
    why: Option<String>,
) -> Option<FailureCause> {
    if !matches!(status, RunStatus::Failed | RunStatus::TimedOut) {
        return None;
    }
    let mut earlier = store
        .matching(|r| {
            finished_job(r)
                && r.cwd == run.cwd
                && r.task.trim() == run.task.trim()
                && (r.created_at, &r.id) < (run.created_at, &run.id)
        })
        .unwrap_or_default();
    earlier.truncate(MOST_EARLIER);
    let tail = run.log.as_deref().map(tail).unwrap_or_default();
    let last = RunRecord {
        status,
        ..run.clone()
    };
    let (cause, evidence) = cause(&Evidence {
        why,
        last,
        earlier,
        tail,
    })?;
    Some(FailureCause { cause, evidence })
}

pub(super) fn outcome(run: &RunRecord, now: Option<&WorkspacePoint>) -> Outcome {
    let observation = run.workspace_observation.as_ref();
    let before = observation.and_then(|o| o.before.as_ref());
    let after = observation.and_then(|o| o.after.as_ref());
    let ended = match (run.status, run.exit_code) {
        (RunStatus::Succeeded, Some(0)) => State::Passed,
        (RunStatus::Failed, Some(_)) => State::Failed,
        (RunStatus::Failed, None) => State::Blocked,
        _ => State::Inconclusive,
    };
    // A command may inspect HEAD or the index without ever changing a file.
    // A missing endpoint cannot establish that the command ran on stable inputs.
    let state = match (before, after, now) {
        (None, _, _) => State::Stale,
        (Some(b), Some(a), Some(n))
            if b.index.is_some()
                && n.index.is_some()
                && !b.changed(a)
                && observation.and_then(|o| o.machine.as_deref()) == Some(&machine()) =>
        {
            if a.changed(n) || b.omitted != n.omitted {
                State::Stale
            } else {
                ended
            }
        }
        _ => State::Inconclusive,
    };
    // A cause speaks of these files only; a stale or unsettled result has none.
    let failure = run.failure_cause.clone();
    let failure = failure.filter(|_| matches!(state, State::Failed | State::Blocked));
    let (cause, evidence) = failure.map(|f| (f.cause, f.evidence)).unzip();
    Outcome {
        state,
        run: run.id.clone(),
        command: run.task.clone(),
        cwd: run.cwd.clone(),
        commit: before.and_then(|b| b.head.clone()),
        tree: before.map(|b| b.tree.clone()),
        machine: observation.and_then(|o| o.machine.clone()),
        started_at: run.started_at,
        finished_at: run.finished_at,
        exit_code: run.exit_code,
        summary: run.summary.clone(),
        log: run.log.clone(),
        environment: observation
            .map(|o| o.environment.clone())
            .unwrap_or_default(),
        cause,
        evidence: evidence.flatten(),
    }
}
