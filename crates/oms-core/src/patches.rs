//! Patches of write runs: what the Hub shows of one, and which open changes
//! touch the same files. Both are for a reader; nothing here blocks a run.
use crate::{
    history::{Entry, Kind, Request},
    runs::Manager,
    types::{Action, Mode, Result, RunRecord},
    workspace::{self, Changed, PatchIdentity},
};
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap},
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

mod reader;
pub(crate) use reader::Reader;
pub use reader::Withheld;

/// Enough to read; the file itself is not cut.
const MAX_TEXT: u64 = 512 * 1024;
const MAX_FILES: usize = 2000;
/// Work that nobody judged for longer is not open any more.
const OPEN_SECS: i64 = 24 * 3600;

#[derive(Debug, Serialize)]
pub struct Patch {
    /// Counted over the whole patch, in its order; the first ones of very many.
    pub files: Vec<Changed>,
    /// How many files it has after those.
    #[serde(skip)]
    pub more: usize,
    /// Not redacted: it has to show what would be applied.
    pub text: String,
    /// Bytes at the end that are not in `text`.
    pub cut: u64,
    /// Binds a selection in the Hub to the original worker output.
    pub tree: Option<String>,
    /// What `text` holds only the names of. None for a reader who gets it whole.
    #[serde(skip)]
    pub withheld: Withheld,
}

fn prefix(patch: &Path, limit: u64) -> Result<(String, u64)> {
    let file = std::fs::File::open(patch)?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    if size > bytes.len() as u64 {
        let end = bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |at| at + 1);
        bytes.truncate(end);
    }
    let cut = size.saturating_sub(bytes.len() as u64);
    Ok((String::from_utf8_lossy(&bytes).into_owned(), cut))
}

/// The paths in `M<TAB>path` and `R100<TAB>old<TAB>new`.
pub(crate) fn paths(changed: &[String]) -> BTreeSet<String> {
    let names = changed.iter().flat_map(|row| row.split('\t').skip(1));
    names
        .map(|n| workspace::unquote(n).to_string_lossy().into_owned())
        .collect()
}

/// The files that a run moved, from and to.
pub(crate) fn moved(changed: &[String]) -> Vec<(PathBuf, PathBuf)> {
    let pair = |row: &String| {
        let mut names = row.strip_prefix('R')?.split('\t').skip(1);
        let mut next = || Some(workspace::unquote(names.next()?));
        Some((next()?, next()?))
    };
    changed.iter().filter_map(pair).collect()
}

/// The first `most` of `items`, then how many more there are.
pub(crate) fn listed<S: AsRef<str>>(items: impl IntoIterator<Item = S>, most: usize) -> String {
    let mut items = items.into_iter();
    let shown: Vec<S> = items.by_ref().take(most).collect();
    let shown: Vec<&str> = shown.iter().map(AsRef::as_ref).collect();
    let text = shown.join(", ");
    match items.count() {
        0 => text,
        more => format!("{text} and {more} more"),
    }
}

/// Changed rows of the common input, with insertions between rows. Never
/// include the context Git puts on both sides of a hunk. A binary file, mode
/// change, or unreadable/large diff keeps the ordinary file-level warning.
async fn ranges(root: &Path, patch: &PatchIdentity, path: &str) -> Option<Vec<(u64, u64)>> {
    let file = format!(":(top,literal){path}");
    let args = [
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "-U0",
        "--inter-hunk-context=0",
        &patch.base,
        &patch.tree,
        "--",
        &file,
    ];
    let diff = workspace::git(root, &args, &[]).await.ok()?;
    let mut changed = Vec::new();
    for start in diff.lines().filter_map(|l| l.strip_prefix("@@ -")) {
        let span = start.split_once(' ')?.0;
        let (at, n) = span.split_once(',').unwrap_or((span, "1"));
        let at = 2 * u64::from(at.parse::<u32>().ok()?);
        let n = u64::from(n.parse::<u32>().ok()?);
        changed.push(if n == 0 {
            (at + 1, at + 1)
        } else {
            (at, at + 2 * (n - 1))
        });
        if changed.len() > 256 {
            return None;
        }
    }
    (!changed.is_empty()).then_some(changed)
}

/// A lexical hint, not a dependency graph. Never put code or names from
/// an untrusted patch into a route. Only changed definitions vs changed calls.
#[derive(Default)]
struct Api {
    definitions: BTreeSet<String>,
    calls: BTreeSet<String>,
}

impl Api {
    fn from_patch(path: &Path) -> Self {
        static SYMBOL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"\b(?:(fn|def|function|func)\s+)?([a-zA-Z_][a-zA-Z0-9_]{4,79})\s*\(")
                .expect("static pattern")
        });
        let mut api = Self::default();
        let Ok((diff, _)) = prefix(path, 64 * 1024) else {
            return api;
        };
        for file in diff.split("\ndiff --git ") {
            let Some((header, hunks)) = file.split_once("\n@@ ") else {
                continue;
            };
            let public = |marker: &str, side: &str| {
                header
                    .lines()
                    .find_map(|l| l.strip_prefix(marker))
                    .is_some_and(|s| {
                        s == "/dev/null"
                            || s.strip_prefix(side)
                                .is_some_and(|p| !workspace::is_private(p.trim_end()))
                    })
            };
            if !public("--- ", "a/") || !public("+++ ", "b/") {
                continue;
            }
            for line in hunks.lines().filter_map(|s| s.strip_prefix(['+', '-'])) {
                let line = line.trim_start();
                if line.starts_with(['/', '#', '*']) {
                    continue;
                }
                for symbol in SYMBOL.captures_iter(line) {
                    let names = if symbol.get(1).is_some() {
                        &mut api.definitions
                    } else {
                        &mut api.calls
                    };
                    if names.len() < 128 {
                        names.insert(symbol[2].to_owned());
                    }
                }
            }
        }
        api
    }

    fn related(&self, other: &Self) -> bool {
        !self.definitions.is_disjoint(&other.calls) || !other.definitions.is_disjoint(&self.calls)
    }
}

impl Manager {
    /// Whole, for who decides on it in Pi.
    pub async fn patch(&self, id: &str) -> Result<Patch> {
        let (patch, tree) = self.patch_file(id)?;
        let (text, cut) = prefix(&patch, MAX_TEXT)?;
        let mut files = workspace::counts(&patch).await?;
        let more = files.len().saturating_sub(MAX_FILES);
        files.truncate(MAX_FILES);
        Ok(Patch {
            files,
            more,
            text,
            cut,
            tree,
            withheld: Withheld::default(),
        })
    }

    /// With more of its text, but without that of files whose names often hold keys: for the
    /// browser, where also who may only look sees it.
    pub fn patch_to_show(&self, id: &str, limit: usize) -> Result<Patch> {
        let (patch, tree) = self.patch_file(id)?;
        let mut file = std::fs::File::open(patch)?;
        let mut seen = Reader::new(limit);
        let mut piece = vec![0; 64 * 1024];
        loop {
            match file.read(&mut piece)? {
                0 => return Ok(seen.done(tree)),
                n => seen.push(&piece[..n]),
            }
        }
    }

    /// Where the patch of a run is, and what it makes of the files.
    fn patch_file(&self, id: &str) -> Result<(PathBuf, Option<String>)> {
        let run = self.get(id)?;
        if run.patch.is_none() {
            return Err(crate::types::Failure::invalid(format!(
                "run {id} has no patch"
            )));
        }
        let tree = run.patch_identity.map(|identity| identity.tree);
        Ok((self.store.patch(id), tree))
    }

    /// A main often puts a patch in with Git itself. After a turn, notes which of the
    /// waiting patches to its files are all there now. Undoing a turn can also take one
    /// out; a turn that does may only have changed branch, so its mark stays.
    pub async fn note_moved(&self, cwd: &str, entry: &Entry) {
        const MOST: usize = 8;
        let changed: BTreeSet<&str> = entry.files.iter().map(|f| f.path.as_str()).collect();
        // The entry of a large change names only some of its files.
        let more = entry.total > entry.files.len();
        if changed.is_empty() {
            return;
        }
        let Some(root) = workspace::root(Path::new(cwd)).await else {
            return;
        };
        let place = root.display().to_string();
        let waits = |run: &RunRecord| {
            run.root.as_ref() == Some(&place)
                && run.action != Action::Verify
                && run.patch.is_some()
                && !run.status.is_live()
                && run.verdict.is_none()
                && (run.applied_at.is_none() || entry.kind == Kind::Undo)
                && run
                    .finished_at
                    .is_some_and(|t| t > crate::now() - OPEN_SECS)
                && (more
                    || paths(&run.changed_files)
                        .iter()
                        .any(|f| changed.contains(f.as_str())))
        };
        let runs = self.list(None, 50).unwrap_or_default();
        for run in runs.iter().filter(|run| waits(run)).take(MOST) {
            let forward = run.applied_at.is_none();
            let look = Request {
                id: run.id.clone(),
                cwd: place.clone(),
                forward,
                dry_run: true,
                ..Default::default()
            };
            if self.revert(&look).await.is_ok_and(|seen| seen.already) {
                self.note_applied(&run.id, forward, usize::MAX, true, None)
                    .await;
            }
        }
    }

    /// Open changes of others in the repository of a write run: to any file
    /// before it works, to the files it changed afterwards. Only a hint, so what
    /// cannot be read is left out.
    pub(crate) async fn overlaps(&self, run: &RunRecord, ended: bool) -> Vec<String> {
        let mut notes = Vec::new();
        let Some(root) = run.root.as_ref().filter(|_| run.action != Action::Verify) else {
            return notes;
        };
        let mine = paths(&run.changed_files);
        if ended && mine.is_empty() {
            return notes;
        }
        let index = self.store.worktree(&run.id).with_extension("index");
        let since = async |at: &Path, base: Option<String>| -> Result<BTreeSet<String>> {
            let now = workspace::changes(at, base.as_deref(), &index).await?;
            Ok(now.files.into_iter().map(|f| f.path).collect())
        };
        let shared = |theirs: BTreeSet<String>| -> BTreeSet<String> {
            theirs
                .into_iter()
                .filter(|f| !ended || mine.contains(f))
                .collect()
        };
        // The open-patch page usually already contains the whole chain. Fall
        // back to disk when another session has pushed a parent off the page.
        let recent = self.list(None, 50).unwrap_or_default();
        let mut own = BTreeSet::new();
        let mut next = run.continues.clone();
        while let Some(id) = next.filter(|_| own.len() < Self::MAX_ANCESTORS) {
            next = match recent.iter().find(|r| r.id == id) {
                Some(r) => r.continues.clone(),
                None => self.get(&id).ok().and_then(|r| r.continues),
            };
            if !own.insert(id) {
                break;
            }
        }
        // Bound the extra probes, and only pay for a shared file on two
        // completed patches. The caller's checkout never supplies the hunks.
        let mut inspected = 0;
        let mut api = None;
        let mut probes = 0;
        let mut known = HashMap::new();
        let until = tokio::time::Instant::now() + Duration::from_secs(2);
        for other in recent {
            let open = !other.decided()
                && other
                    .finished_at
                    .is_none_or(|t| t > crate::now() - OPEN_SECS);
            // What a verifier writes is never adopted.
            if other.id == run.id
                || own.contains(&other.id)
                || other.root.as_ref() != Some(root)
                || (other.mode, other.action) == (Mode::Write, Action::Verify)
                || !open
            {
                continue;
            }
            let (state, theirs) = if other.status.is_live() {
                let copy = self.store.worktree(&other.id);
                let Ok(files) = since(&copy, self.store.base(&other.id)).await else {
                    continue;
                };
                ("still at work", files)
            } else {
                ("not judged yet", paths(&other.changed_files))
            };
            let files = shared(theirs);
            if !files.is_empty() {
                // A note kept with the run must stay true after the other one moves on.
                let (state, verb) = if ended {
                    (format!("{state} when this run ended"), "also changed")
                } else {
                    (state.to_string(), "has changed")
                };
                let mut detail = String::new();
                if ended
                    && !other.status.is_live()
                    && let (Some(ours), Some(theirs)) = (&run.patch_identity, &other.patch_identity)
                {
                    if ours.base != theirs.base {
                        detail.push_str(" (different snapshots, recheck before applying)");
                    } else {
                        let root = Path::new(root);
                        for file in files.iter().take(4 - inspected) {
                            inspected += 1;
                            let classify = async {
                                if !known.contains_key(file) {
                                    known.insert(file.clone(), ranges(root, ours, file).await);
                                }
                                let ours = known.get(file)?.as_ref()?;
                                let theirs = ranges(root, theirs, file).await?;
                                Some(
                                    ours.iter()
                                        .any(|(a, b)| theirs.iter().any(|(c, d)| a <= d && c <= b)),
                                )
                            };
                            if let Ok(Some(same)) = tokio::time::timeout_at(until, classify).await {
                                let where_at = if same {
                                    "overlapping edits"
                                } else {
                                    "separate edit ranges"
                                };
                                if files.len() == 1 {
                                    detail.push_str(&format!(" ({where_at})"));
                                } else {
                                    detail.push_str(&format!(" ({file}: {where_at})"));
                                }
                            }
                        }
                    }
                }
                notes.push(format!(
                    "overlap: {} ({state}) {verb} {}{detail}",
                    other.id,
                    listed(&files, 8)
                ));
            } else if ended
                && !other.status.is_live()
                && run.patch.is_some()
                && other.patch.is_some()
                && probes < 8
                && tokio::time::Instant::now() < until
            {
                let ours = api.get_or_insert_with(|| Api::from_patch(&self.store.patch(&run.id)));
                if !ours.calls.is_empty() || !ours.definitions.is_empty() {
                    probes += 1;
                    if ours.related(&Api::from_patch(&self.store.patch(&other.id))) {
                        notes.push(format!("possible common API with {} on different paths when this run ended; check changed definitions and calls together", other.id));
                    }
                }
            }
        }
        if ended
            && let Some(base) = self.store.base(&run.id)
            && let Ok(files) = since(Path::new(root), Some(base)).await
        {
            let files = shared(files);
            if !files.is_empty() {
                let names = listed(&files, 8);
                notes.push(format!(
                    "overlap: changed in the repository while it worked: {names}"
                ));
            }
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_of_renames_and_quoted_names_are_compared() {
        let rows = ["M\ta.txt", "R096\told\tnew", "A\t\"\\355\\225\\234\""];
        let found = paths(&rows.map(String::from));
        assert_eq!(
            found.iter().map(String::as_str).collect::<Vec<_>>(),
            ["a.txt", "new", "old", "한"]
        );
        let many: BTreeSet<_> = (0..10).map(|n| n.to_string()).collect();
        assert_eq!(listed(&many, 8), "0, 1, 2, 3, 4, 5, 6, 7 and 2 more");
    }
}
