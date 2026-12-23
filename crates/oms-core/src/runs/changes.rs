//! Worker checkouts, patch collection, sandbox checks and turn history.

use super::{Manager, lock};
use crate::history::History;
use crate::process::{End, Spec};
use crate::types::{Action, Failure, FailureKind, Result, RunRecord, Verified};
use crate::workspace::Checkout;
use crate::{history, process, scrub, workspace};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, SystemTime};
use tokio::sync::watch;

/// Turn starts the core remembers: one per session, and a few turns more.
const LOOKS: usize = 16;

impl Manager {
    /// The files a worker's result left: those its copy started from with its patch
    /// put on them, for a verify of it. None for a result without a patch.
    pub(super) async fn files_of(&self, of: &str, at: &Path) -> Result<Option<workspace::Base>> {
        let author = self.get(of)?;
        let Some(patch) = author.patch.as_deref() else {
            return Ok(None);
        };
        let gone = || {
            Failure::invalid(format!(
                "the files run {of} started from are no longer kept"
            ))
        };
        let commit = self.store.base(of).ok_or_else(gone)?;
        // A run recovered from a lost core may not know its repository; its directory does.
        let repo = match author.root.as_deref() {
            Some(root) => std::path::PathBuf::from(root),
            None => workspace::root(Path::new(&author.cwd))
                .await
                .ok_or_else(gone)?,
        };
        let base = workspace::Base {
            commit: commit.trim().to_string(),
            ..Default::default()
        };
        let (index, out) = (at.with_extension("of-index"), at.with_extension("of.patch"));
        let stacked = base.stack(&repo, &[Path::new(patch)], &index, &out).await;
        let _ = std::fs::remove_file(&out);
        let stacked = stacked.map_err(|e| {
            Failure::invalid(format!(
                "the files run {of} started from could not be made: {}",
                e.message
            ))
        });
        match stacked? {
            (files, misfits) if misfits.iter().all(Option::is_none) => {
                if let Some(expected) = author.patch_identity
                    && (expected.base != base.commit
                        || expected.tree != workspace::tree(&repo, &files.commit).await?)
                {
                    return Err(Failure::invalid(
                        "the worker patch no longer matches its recorded change",
                    ));
                }
                Ok(Some(files))
            }
            (_, misfits) => Err(Failure::invalid(format!(
                "the patch of run {of} does not fit the files it started from: {}",
                misfits.into_iter().flatten().collect::<Vec<_>>().join("; ")
            ))),
        }
    }

    /// Stores what a write worker changed, finished or not, then drops its copy.
    /// A copy whose changes cannot be read stays where it is.
    pub(super) async fn keep_change(
        &self,
        run: &mut RunRecord,
        copy: Checkout,
        verify: Option<(Spec, watch::Receiver<bool>)>,
    ) -> Result<()> {
        let patch = self.store.patch(&run.id);
        let change = copy.change(&patch).await.map_err(|e| {
            let at = copy.path.display();
            Failure::new(
                FailureKind::Unknown,
                format!("the changes could not be collected and are still in {at}: {e}"),
            )
        })?;
        run.changed_files = change.files;
        run.patch_identity = change.identity;
        if !run.changed_files.is_empty() {
            run.patch = Some(patch.display().to_string());
        }
        // What a verifier writes is a by-product, but work must not vanish.
        let done = run.action == Action::Verify || change.left_out.is_empty();
        if done {
            // A core that dies while it removes the copy leaves half of it. Marked
            // before `verify`, so that nothing it builds comes into the patch.
            self.collected(run)?;
        }
        if let Some((spec, stop)) = verify {
            run.verified = Some(verified(spec, stop).await);
        }
        if done {
            copy.remove().await;
            return Ok(());
        }
        // The rest goes beside the patch, and the copy goes: a repository the
        // worker made there would run its settings on the user's `git status`.
        // A core that dies meanwhile finds the copy with the rest and collects again.
        let shelf = self.store.dir(&run.id).join("left-out");
        run.left_out = change.left_out;
        let path = copy.path.clone();
        match copy.shelve(&run.left_out, &shelf).await {
            Ok(()) => {
                run.kept = Some(shelf.display().to_string());
                self.collected(run)?;
            }
            Err(_) => run.kept = Some(path.display().to_string()),
        }
        Ok(())
    }

    /// Whether a goal's check runs in the OMS sandbox here: it is asked for, and it
    /// can be made.
    pub async fn check_sandbox(&self) -> bool {
        let home = crate::sandbox::home();
        let read = &self.cfg.sandbox_read;
        self.cfg.goal.check_sandbox
            && crate::sandbox::check(&self.paths.state, home.as_deref(), read)
                .await
                .is_ok()
    }

    /// A command run in the OMS sandbox for `copy`, starting in `cwd`: no network, an
    /// empty home, only the copy writable. A path in `repo`, the repository `copy` is of,
    /// means the copy. Why not, where the sandbox cannot be made.
    pub async fn boundary(
        &self,
        copy: &Path,
        cwd: &Path,
        repo: Option<&Path>,
        command: &str,
    ) -> std::result::Result<Spec, String> {
        let home = crate::sandbox::home();
        let read = &self.cfg.sandbox_read;
        let bwrap = crate::sandbox::check(&self.paths.state, home.as_deref(), read).await?;
        let home = home.ok_or("HOME is not an absolute path")?;
        let filter = crate::sandbox::filter_file(&self.paths.state)?;
        let readable = crate::sandbox::readable(Some(&home), read);
        let shown = crate::sandbox::env();
        let mut args = crate::sandbox::wrap(&bwrap, &filter, copy, &home, &readable, &shown);
        let program = std::path::PathBuf::from(args.remove(0));
        let at = cwd.display().to_string();
        let run = r#"cd "$1" || exit 1; eval "$2""#;
        let here = repo.map(|repo| in_copy(command, repo, copy, &readable));
        let here = here.as_deref().unwrap_or(command);
        // Last what was asked, for the record.
        args.extend(["/bin/sh", "-c", run, "sh", &at, here, command].map(String::from));
        Ok(Spec {
            program,
            args: args.into_iter().map(std::ffi::OsString::from).collect(),
            env: process::helper_env(&[]),
            merged: true,
            cwd: copy.to_path_buf(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: Duration::from_secs(self.cfg.limits.timeout_secs.clamp(1, 7 * 24 * 3600)),
        })
    }

    /// Saves what was taken from a run's copy, through the live copy while there
    /// is one, then notes that nothing more is to be taken from it.
    fn collected(&self, run: &RunRecord) -> Result<()> {
        let found = self.update(&run.id, |live| {
            live.changed_files = run.changed_files.clone();
            live.patch = run.patch.clone();
            live.patch_identity.clone_from(&run.patch_identity);
            live.left_out = run.left_out.clone();
            live.kept = run.kept.clone();
        });
        match found {
            Some(_) => self.save_live(&run.id)?,
            None => self.store.save(run)?,
        }
        self.store.collected(&run.id)
    }

    /// Only a look that may start a turn (`turn`) is kept for `record_turn`;
    /// others, like that before a background command, would push turns out.
    pub async fn changes(
        &self,
        cwd: &str,
        since: Option<&str>,
        turn: bool,
    ) -> Result<workspace::Changes> {
        let at = SystemTime::now();
        let mut seen = history::look(&self.store, Path::new(cwd), since).await?;
        if let (None, true, Some(tree)) = (since, turn, &seen.tree) {
            let mut looks = lock(&self.looks);
            let unseen = std::mem::take(&mut seen.left_out);
            looks.push_front((tree.clone(), history::Start { at, unseen }));
            if looks.len() > LOOKS {
                looks.truncate(LOOKS);
                self.forgot.store(true, Ordering::Relaxed);
            }
        }
        Ok(seen)
    }

    async fn history(&self, cwd: &str) -> Result<History> {
        let found = History::open(&self.store, Path::new(cwd)).await;
        found.ok_or_else(|| Failure::invalid("changes are kept only inside a Git repository"))
    }

    pub async fn history_list(&self, cwd: &str) -> Result<history::List> {
        match History::open(&self.store, Path::new(cwd)).await {
            Some(history) => history.list().await,
            None => Ok(history::List::default()),
        }
    }

    pub async fn record_turn(&self, turn: &history::Turn) -> Result<history::Recorded> {
        let looks = lock(&self.looks).clone();
        let start = looks.into_iter().find(|(tree, _)| *tree == turn.since);
        // Without it a file that was only ignored would pass for a new one.
        let (_, start) = start.ok_or_else(|| {
            Failure::invalid(if self.forgot.load(Ordering::Relaxed) {
                format!("the OMS core no longer knows the start of this turn: {LOOKS} turns began since, or it was restarted")
            } else {
                "the OMS core was restarted during this turn".into()
            })
        })?;
        self.history(&turn.cwd).await?.record(turn, &start).await
    }

    /// The step behind a change, or behind what a write run produced.
    async fn step(&self, history: &History, id: &str) -> Result<history::Step> {
        if id.starts_with('c') {
            return history.step(id);
        }
        if id.starts_with('g') {
            return self.combined(id, history).await;
        }
        let run = self.get(id)?;
        let base = self.store.base(id);
        let (Some(patch), Some(base)) = (&run.patch, base) else {
            let text = format!("run {id} has no patch; it is {:?}", run.status);
            return Err(Failure::invalid(text.to_lowercase()));
        };
        let step = history
            .patched(history::label(&run.task), &base, Path::new(patch))
            .await?;
        if let Some(expected) = run.patch_identity
            && (expected.base != base || expected.tree != step.after)
        {
            return Err(Failure::invalid(
                "the worker patch no longer matches its recorded change",
            ));
        }
        Ok(step)
    }

    pub async fn show_change(&self, ask: &history::Request) -> Result<history::Shown> {
        let history = self.history(&ask.cwd).await?;
        let step = self.step(&history, &ask.id).await?;
        history.show(step, &ask.files).await
    }

    pub async fn revert(&self, ask: &history::Request) -> Result<history::Outcome> {
        // `shutdown` waits for this: Git must not be stopped between two files.
        let _writing = self.writing.lock().await;
        if ask.id.starts_with('r') {
            let run = self.get(&ask.id)?;
            if let Some(of) = run.of {
                return Err(Failure::invalid(format!(
                    "run {} checked run {of}: what it wrote is a by-product of the check, not a change to put in or take out",
                    ask.id
                )));
            }
            if run.status.is_live() {
                return Err(Failure::invalid(format!(
                    "run {} has not ended; its patch can be applied once it has",
                    ask.id
                )));
            }
        }
        let history = self.history(&ask.cwd).await?;
        let step = self.step(&history, &ask.id).await?;
        // Before the new entry, which can push the oldest one out.
        let moved = history.patch_of(&ask.id, ask.forward);
        let done = history.revert(step, ask).await?;
        if done.entry.is_some()
            && let Some((of, forward, least)) = moved
        {
            self.note_applied(&of, forward, least, ask.files.is_empty());
        }
        Ok(done)
    }

    /// An agent's patch put in counts as taken, whatever verdict comes later, until it
    /// is taken out again. `all`: no files were picked; some of them alone change
    /// nothing about whether the patch still waits.
    fn note_applied(&self, of: &str, forward: bool, least: usize, all: bool) {
        let runs = match of.starts_with('g') {
            true => self.load_group(of).map_or(Vec::new(), |group| {
                let held = group.combined.map_or(Vec::new(), |c| c.parts);
                let parts = group.parts.into_iter();
                let parts = parts.filter(|part| held.contains(&part.label));
                parts.filter_map(|mut part| part.runs.pop()).collect()
            }),
            false => vec![of.to_string()],
        };
        let paths = |run: &RunRecord| -> Vec<String> {
            let path = |f: &String| f.rsplit('\t').next().unwrap_or_default().to_string();
            run.changed_files.iter().map(path).collect()
        };
        let touched: std::collections::HashSet<String> = runs
            .iter()
            .filter_map(|id| self.store.load(id).ok())
            .flat_map(|run| paths(&run))
            .collect();
        for id in runs {
            if forward {
                crate::usage::applied(&self.store, &id);
            }
            if !all || (forward && least < touched.len()) {
                continue;
            }
            // The files are written already; a record that cannot say so only leaves
            // the patch among those that wait.
            let noted = self.decide(&id, |run| {
                run.applied_at = forward.then(crate::now);
                Ok(())
            });
            if let Err(e) = noted {
                eprintln!(
                    "oms: run {id} could not note that its patch was applied or undone: {}",
                    e.message
                );
            }
        }
    }
}

/// `command` with each path in `repo` changed to the one in `copy`, unless `readable`
/// shows that place itself.
fn in_copy(command: &str, repo: &Path, copy: &Path, readable: &[PathBuf]) -> String {
    let (from, to) = (repo.display().to_string(), copy.display().to_string());
    let shown = readable.iter().filter(|r| r.starts_with(repo));
    let shown: Vec<_> = shown.map(|r| r.display().to_string()).collect();
    let (mut out, mut rest) = (String::new(), command);
    while let Some(at) = rest.find(&from) {
        let (before, path) = rest.split_at(at);
        let after = &path[from.len()..];
        // `/work/app-data` and `/old/work/app` are other places than `/work/app`.
        let part = |c: char| c.is_alphanumeric() || "-_.".contains(c);
        let inner = before.ends_with(|c| part(c) || "/~}".contains(c));
        let other = after.starts_with(part)
            || inner && !before.ends_with("://")
            || shown.iter().any(|s| path.starts_with(s));
        out += before;
        out += if other { &from } else { &to };
        rest = after;
    }
    out + rest
}

/// Runs the `verify` command of a write run in the OMS sandbox. What it prints
/// comes from code the worker wrote, so only its redacted end is kept.
pub(super) async fn verified(spec: Spec, stop: watch::Receiver<bool>) -> Verified {
    const TAIL: usize = 2000;
    let command = spec
        .args
        .last()
        .map_or(String::new(), |c| c.to_string_lossy().into());
    let limit = spec.timeout.as_secs();
    let (mut out, mut lines) = (String::new(), scrub::Lines::default());
    let exit = process::run(
        spec,
        stop,
        |_| {},
        |line| {
            // Before any cut: half a key is no longer recognised as one.
            if let Some(line) = lines.redact(line) {
                out.push_str(&line);
                out.push('\n');
            }
            if out.len() > 16 * TAIL {
                out = scrub::tail(&out, TAIL).to_string();
            }
            true
        },
    )
    .await;
    let (exit_code, note) = match exit.map(|e| e.end) {
        Ok(End::Exited(code)) => (Some(code), None),
        Ok(End::TimedOut) => (None, Some(format!("stopped after {limit} s"))),
        Ok(_) => (None, Some("cancelled".to_string())),
        Err(e) => (None, Some(scrub::redact(&e.to_string()).into_owned())),
    };
    out.extend(note.map(|n| format!("[{n}]")));
    Verified {
        command: scrub::redact(&command).into_owned(),
        passed: exit_code == Some(0),
        exit_code,
        tail: scrub::tail(out.trim_end(), TAIL).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_means_the_copy_by_the_path_of_the_repository() {
        let readable = ["/usr", "/w/app/.venv"].map(PathBuf::from);
        let is = |command: &str, expected: &str| {
            let got = in_copy(command, Path::new("/w/app"), Path::new("/c"), &readable);
            assert_eq!(got, expected);
        };
        is("cd /w/app && make", "cd /c && make");
        is(
            "node -e \"import('file:///w/app/a.mjs')\"",
            "node -e \"import('file:///c/a.mjs')\"",
        );
        is(
            "/w/app/.venv/bin/python /w/app/t.py",
            "/w/app/.venv/bin/python /c/t.py",
        );
        for other in [
            "ls /w/app-data /w/app.old",
            "ls $X/w/app /old/w/app",
            "make test",
        ] {
            is(other, other);
        }
    }
}
