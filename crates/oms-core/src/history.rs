//! What each turn changed, so that one change can be shown, taken back or put in
//! again without touching the rest. Both states are unreferenced Git trees. The
//! user's index, commits and refs are never written, only working files.
use crate::{
    scrub,
    store::{self, Store},
    types::{Failure, FailureKind, Result},
    workspace::{self, Changed, PATCH, git, git_with, snapshot, tree, unquote},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

const KEEP: usize = 50;
/// Files named in one entry or reply; the trees hold all of them.
const NAMED: usize = 200;
const MAX_LABEL: usize = 160;
const MAX_TEXT: usize = 24 * 1024;
/// Git drops unreferenced objects after two weeks, so older lists are useless.
const FORGET: Duration = Duration::from_secs(30 * 24 * 3600);
const GONE: &str =
    "Git has already cleaned up the files of this change; it keeps them for about two weeks";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Turn,
    Undo,
    Apply,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub path: String,
    /// None for a binary file.
    pub added: Option<u64>,
    pub deleted: Option<u64>,
    /// False when only a command, or someone else meanwhile, can have changed it.
    pub by_tool: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub at: i64,
    pub session: Option<String>,
    /// The head of the request that led to it.
    pub label: String,
    pub kind: Kind,
    /// The change or run that was taken back or put in.
    pub of: Option<String>,
    pub before: String,
    pub after: String,
    /// The first ones; `total` counts all.
    pub files: Vec<File>,
    pub total: usize,
    /// Paths the history cannot give back: ignored, large, or not of this repository.
    pub left_out: Vec<String>,
    /// Git has dropped its files. Looked up for each list.
    #[serde(default)]
    pub gone: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct List {
    /// None outside a repository.
    pub root: Option<String>,
    /// Newest first.
    pub entries: Vec<Entry>,
}

#[derive(Debug, Default, Serialize)]
pub struct Recorded {
    /// None when nothing changed.
    pub entry: Option<Entry>,
    /// The state and differences a look at the workspace gives.
    pub tree: Option<String>,
    pub files: Vec<Changed>,
}

#[derive(Debug, Serialize)]
pub struct Shown {
    pub files: Vec<File>,
    pub total: usize,
    pub left_out: Vec<String>,
    pub text: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Outcome {
    /// The new entry; None when nothing was done.
    pub entry: Option<Entry>,
    pub files: Vec<File>,
    pub total: usize,
    pub left_out: Vec<String>,
    /// Files whose present content does not fit. One is enough to change nothing.
    pub conflicts: Vec<String>,
    /// The files already are as asked.
    pub already: bool,
}

/// What a client says about the turn it wants recorded.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Turn {
    pub cwd: String,
    pub since: String,
    pub label: String,
    pub session: Option<String>,
    /// Paths the agent's own edit tools were called with.
    pub by_tool: Vec<String>,
}

/// Which change to put in, or to take back, and how.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    pub cwd: String,
    /// Of an entry or of a write run.
    pub id: String,
    /// All when empty; a directory stands for what is below it.
    pub files: Vec<String>,
    /// Put the change in instead of taking it back.
    pub forward: bool,
    pub dry_run: bool,
    pub session: Option<String>,
}

/// Two states of the files and what to call the step between them.
pub struct Step {
    pub label: String,
    before: String,
    after: String,
    by_tool: HashSet<String>,
    left_out: Vec<String>,
}

/// One file that differs between two trees. `name` is quoted as Git prints it,
/// which Git also reads back.
struct Row {
    name: String,
    from: (String, String),
    to: (String, String),
    added: Option<u64>,
    deleted: Option<u64>,
}

const ABSENT: &str = "000000";
const SUBMODULE: &str = "160000";

impl Row {
    fn path(&self) -> PathBuf {
        unquote(&self.name)
    }
    fn file(&self, by_tool: bool) -> File {
        File {
            path: shown(&self.name),
            added: self.added,
            deleted: self.deleted,
            by_tool,
        }
    }
}

/// A name that is not UTF-8 stays quoted, so that it can be told from others.
fn shown(name: &str) -> String {
    let path = unquote(name).into_os_string().into_string();
    path.unwrap_or_else(|_| name.to_string())
}

/// The head of a request on one line, without secrets.
pub fn label(text: &str) -> String {
    let words: Vec<_> = text.split_whitespace().collect();
    scrub::head(&scrub::redact(&words.join(" ")), MAX_LABEL).into()
}

/// A file for Git to work with, removed with its lock when no longer needed.
struct Temp(PathBuf);

impl Temp {
    fn new(dir: &Path) -> Self {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        Self(dir.join(format!("tmp-{}-{serial}", std::process::id())))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_file(self.0.with_extension("lock"));
    }
}

/// The state of the files, for the start of a turn or for a reviewer.
pub async fn look(store: &Store, cwd: &Path, since: Option<&str>) -> Result<workspace::Changes> {
    let index = Temp::new(&store.history());
    workspace::changes(cwd, since, &index.0).await
}

/// The changes of one repository, or of one linked worktree of it.
pub struct History {
    root: PathBuf,
    dir: PathBuf,
    key: String,
    store: Store,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    root: PathBuf,
    /// Oldest first.
    entries: Vec<Entry>,
}

impl History {
    /// None outside a repository.
    pub async fn open(store: &Store, cwd: &Path) -> Option<Self> {
        let root = workspace::root(cwd).await?;
        let mut hasher = DefaultHasher::new();
        root.hash(&mut hasher);
        Some(Self {
            root,
            dir: store.history(),
            key: format!("{:016x}", hasher.finish()),
            store: store.clone(),
        })
    }

    fn file(&self) -> PathBuf {
        self.dir.join(&self.key).with_extension("json")
    }

    /// A damaged list, or one of another repository, counts as none.
    fn load(&self) -> Vec<Entry> {
        let saved = fs::read(self.file()).ok();
        let saved = saved.and_then(|text| serde_json::from_slice::<Saved>(&text).ok());
        let saved = saved.filter(|saved| saved.root == self.root);
        saved.map(|saved| saved.entries).unwrap_or_default()
    }

    fn save(&self, mut entries: Vec<Entry>) -> Result<()> {
        entries.drain(..entries.len().saturating_sub(KEEP));
        let saved = Saved {
            root: self.root.clone(),
            entries,
        };
        let text = serde_json::to_vec(&saved)
            .map_err(|e| Failure::new(FailureKind::Unknown, e.to_string()))?;
        store::write_atomic(&self.file(), &text)?;
        self.forget();
        Ok(())
    }

    /// Drops the lists of repositories nobody worked in for long.
    fn forget(&self) {
        for entry in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let old = entry.metadata().and_then(|m| m.modified()).ok();
            let old = old.and_then(|at| at.elapsed().ok()) > Some(FORGET);
            let in_use =
                path.extension() == Some("lock".as_ref()) && path.with_extension("json").exists();
            if old && !in_use {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// One writer per repository, over all cores of this user.
    async fn lock(&self) -> Result<fs::File> {
        for _ in 0..200 {
            if let Some(lock) = self.store.lock(&format!("history/{}.lock", self.key))? {
                return Ok(lock);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(Failure::new(
            FailureKind::LimitReached,
            "another OMS is changing files of this repository; nothing was changed",
        ))
    }

    /// Adds an entry under the lock the caller holds. The id says when.
    fn add(&self, mut entry: Entry) -> Result<Entry> {
        let mut entries = self.load();
        let newest = entries
            .last()
            .and_then(|e| i64::from_str_radix(&e.id[1..], 16).ok());
        let id = crate::now().max(newest.map_or(0, |n| n + 1));
        entry.id = format!("c{id:x}");
        entry.files.truncate(NAMED);
        entry.left_out.truncate(NAMED);
        entries.push(entry.clone());
        self.save(entries)?;
        Ok(entry)
    }

    pub async fn list(&self) -> Result<List> {
        let mut entries = self.load();
        entries.reverse();
        let names = entries.iter().flat_map(|e| [&e.before, &e.after]);
        let names: String = names.map(|tree| format!("{tree}\n")).collect();
        let args = ["cat-file", "--batch-check"];
        let found = git_with(&self.root, &args, &[], names.into_bytes()).await?;
        let found: Vec<bool> = found.lines().map(|l| !l.ends_with(" missing")).collect();
        for (entry, trees) in entries.iter_mut().zip(found.chunks(2)) {
            entry.gone = trees.contains(&false);
        }
        Ok(List {
            root: Some(self.root.display().to_string()),
            entries,
        })
    }

    /// Records what changed since the tree `turn.since`. `unseen` names what was
    /// there at that time but not in the tree.
    pub async fn record(&self, turn: &Turn, unseen: &[String]) -> Result<Recorded> {
        let before = tree(&self.root, &turn.since).await?;
        let index = Temp::new(&self.dir);
        let (mut after, _) = snapshot(&self.root, &index.0).await?;
        let (mut rows, mut left_out) = (self.rows(&before, &after).await?, Vec::new());
        // Whatever a tree lacks for another reason than a change of this turn
        // must not look made or deleted: taking that back would do harm.
        let unseen: HashSet<_> = unseen.iter().map(|name| unquote(name)).collect();
        let foreign: Vec<_> = rows
            .extract_if(.., |row| {
                let path = row.path();
                let there = fs::symlink_metadata(self.root.join(&path)).is_ok_and(|m| !m.is_dir());
                let hidden = || path.ancestors().any(|p| unseen.contains(p));
                row.from.0 == SUBMODULE
                    || row.to.0 == SUBMODULE
                    || (row.to.0 == ABSENT && there)
                    || (row.from.0 == ABSENT && hidden())
            })
            .collect();
        if !foreign.is_empty() {
            after = self.reset(&index, &foreign).await?;
            left_out.extend(foreign.iter().map(|row| shown(&row.name)));
        }
        let mut edited = self.edited(&turn.by_tool, &mut left_out);
        self.untracked(&index, &rows, &mut edited, &mut left_out)
            .await;
        let mut recorded = Recorded {
            files: workspace::differ(&self.root, &before, &after).await?,
            tree: Some(after.clone()),
            entry: None,
        };
        if rows.is_empty() && left_out.is_empty() {
            return Ok(recorded);
        }
        let mut files: Vec<_> = rows
            .iter()
            .map(|row| row.file(edited.contains(&row.path())))
            .collect();
        files.sort_by_key(|file| !file.by_tool);
        let entry = Entry {
            id: String::new(),
            at: crate::now(),
            session: turn.session.clone(),
            label: label(&turn.label),
            kind: Kind::Turn,
            of: None,
            before,
            after,
            total: files.len(),
            files,
            left_out,
            gone: false,
        };
        let _lock = self.lock().await?;
        recorded.entry = Some(self.add(entry)?);
        Ok(recorded)
    }

    /// The edited paths inside the repository; what lies outside is left out.
    fn edited(&self, paths: &[String], left_out: &mut Vec<String>) -> HashSet<PathBuf> {
        let mut edited = HashSet::new();
        for path in paths.iter().take(NAMED).map(Path::new) {
            // Through links, as the tool wrote; a file may be gone again.
            let real = fs::canonicalize(path).ok().or_else(|| {
                let dir = fs::canonicalize(path.parent()?).ok()?;
                Some(dir.join(path.file_name()?))
            });
            match real.as_deref().map(|real| real.strip_prefix(&self.root)) {
                Some(Ok(inner)) => drop(edited.insert(inner.to_path_buf())),
                Some(Err(_)) if path.exists() => left_out.push(path.display().to_string()),
                _ => {}
            }
        }
        edited
    }

    /// Names edited files that Git does not see, such as ignored ones.
    async fn untracked(
        &self,
        index: &Temp,
        rows: &[Row],
        edited: &mut HashSet<PathBuf>,
        left_out: &mut Vec<String>,
    ) {
        let rows: HashSet<_> = rows.iter().map(Row::path).collect();
        let rest = edited
            .iter()
            .filter(|p| !rows.contains(*p) && self.root.join(p).exists());
        let rest: Vec<&str> = rest.filter_map(|p| p.to_str()).collect();
        if rest.is_empty() {
            return;
        }
        let env = [
            ("GIT_INDEX_FILE", &*index.0),
            ("GIT_LITERAL_PATHSPECS", Path::new("1")),
        ];
        let args = [&["ls-files", "--"], &rest[..]].concat();
        let known = git(&self.root, &args, &env).await.unwrap_or_default();
        let known: HashSet<_> = known.lines().map(unquote).collect();
        for path in rest.into_iter().filter(|p| !known.contains(Path::new(p))) {
            if !left_out.iter().any(|l| l == path) {
                left_out.push(path.into());
            }
        }
    }

    async fn rows(&self, from: &str, to: &str) -> Result<Vec<Row>> {
        let args = [
            "-c",
            "core.quotePath=true",
            "diff-tree",
            "-r",
            "--raw",
            "--numstat",
            "--no-abbrev",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            from,
            to,
        ];
        let text = git(&self.root, &args, &[]).await?;
        let (mut rows, mut counts) = (Vec::new(), HashMap::new());
        for line in text.lines() {
            let Some(raw) = line.strip_prefix(':') else {
                let mut parts = line.splitn(3, '\t');
                let mut count = || parts.next().and_then(|n| n.parse::<u64>().ok());
                let counted = (count(), count());
                counts.insert(parts.next().unwrap_or_default(), counted);
                continue;
            };
            let (about, name) = raw.split_once('\t').unwrap_or_default();
            let about: Vec<_> = about.split(' ').map(String::from).collect();
            if let [old_mode, new_mode, old, new, _] = about.as_slice() {
                rows.push(Row {
                    name: name.into(),
                    from: (old_mode.clone(), old.clone()),
                    to: (new_mode.clone(), new.clone()),
                    added: None,
                    deleted: None,
                });
            }
        }
        for row in &mut rows {
            (row.added, row.deleted) = counts.get(&*row.name).copied().unwrap_or_default();
        }
        Ok(rows)
    }

    /// Writes a tree in which `rows` are as they were, from an index that holds
    /// the state after them.
    async fn reset(&self, index: &Temp, rows: &[Row]) -> Result<String> {
        let env = [("GIT_INDEX_FILE", &*index.0)];
        // Removals first: a file can have taken the place of a directory.
        let (gone, kept): (Vec<_>, Vec<_>) = rows.iter().partition(|r| r.from.0 == ABSENT);
        let mut lines = String::new();
        for row in gone.iter().chain(&kept) {
            let (mode, id) = &row.from;
            let mode = if mode == ABSENT { "0" } else { mode };
            lines.push_str(&format!("{mode} {id}\t{}\n", row.name));
        }
        let args = ["update-index", "--add", "--replace", "--index-info"];
        git_with(&self.root, &args, &env, lines.into_bytes()).await?;
        let tree = git(&self.root, &["write-tree"], &env).await?;
        Ok(tree.trim().into())
    }

    /// The step behind an entry.
    pub fn step(&self, id: &str) -> Result<Step> {
        let entry = self.load().into_iter().find(|e| e.id == id);
        let entry = entry.ok_or_else(|| {
            Failure::invalid(format!(
                "there is no change `{id}` in {}",
                self.root.display()
            ))
        })?;
        let by_tool = entry.files.into_iter().filter(|f| f.by_tool);
        Ok(Step {
            label: entry.label,
            before: entry.before,
            after: entry.after,
            by_tool: by_tool.map(|f| f.path).collect(),
            left_out: entry.left_out,
        })
    }

    /// The step behind a worker's patch: from the snapshot its copy started with.
    pub async fn patched(&self, label: String, base: &str, patch: &Path) -> Result<Step> {
        let before = tree(&self.root, base.trim()).await.map_err(|_| {
            Failure::invalid(format!(
                "this run started from files that {} does not have: it worked in another \
                 repository, or Git has cleaned them up. Its patch is {}",
                self.root.display(),
                patch.display()
            ))
        })?;
        let index = Temp::new(&self.dir);
        let env = [("GIT_INDEX_FILE", &*index.0)];
        git(&self.root, &["read-tree", &before], &env).await?;
        self.apply(&["--cached"], patch, &env).await?;
        let after = git(&self.root, &["write-tree"], &env).await?;
        Ok(Step {
            label,
            before,
            after: after.trim().into(),
            by_tool: HashSet::new(),
            left_out: Vec::new(),
        })
    }

    /// Every hunk or none. Settings that bend a patch are off, and messages are
    /// in English because `conflicts` reads them.
    async fn apply(&self, how: &[&str], patch: &Path, env: &[(&str, &Path)]) -> Result<()> {
        let patch = patch.display().to_string();
        let args = [
            &["apply", "--whitespace=nowarn", "--no-ignore-whitespace"],
            how,
            &[&patch],
        ];
        let env = [env, &[("LC_ALL", Path::new("C"))]].concat();
        git(&self.root, &args.concat(), &env).await.map(drop)
    }

    /// Limits a step to the files asked for and drops what no patch can carry.
    async fn narrow(&self, step: &mut Step, cwd: &Path, files: &[String]) -> Result<()> {
        let rows = self.rows(&step.before, &step.after).await;
        let rows = rows.map_err(|_| Failure::invalid(GONE))?;
        let inner = |file: &str| {
            let real = fs::canonicalize(cwd).ok()?.join(file);
            real.strip_prefix(&self.root).ok().map(Path::to_path_buf)
        };
        let mut wanted = Vec::new();
        for file in files {
            let tried = [Some(PathBuf::from(file)), inner(file)];
            let found = |p: &PathBuf| {
                !p.as_os_str().is_empty() && rows.iter().any(|r| r.path().starts_with(p))
            };
            wanted.push(tried.into_iter().flatten().find(found).ok_or_else(|| {
                Failure::invalid(format!("`{file}` is not among the files of this change"))
            })?);
        }
        let drop: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                let path = row.path();
                let submodule = row.from.0 == SUBMODULE || row.to.0 == SUBMODULE;
                if submodule {
                    step.left_out.push(shown(&row.name));
                }
                submodule || (!files.is_empty() && !wanted.iter().any(|w| path.starts_with(w)))
            })
            .collect();
        if !drop.is_empty() {
            let index = Temp::new(&self.dir);
            let env = [("GIT_INDEX_FILE", &*index.0)];
            git(&self.root, &["read-tree", &step.after], &env).await?;
            step.after = self.reset(&index, &drop).await?;
        }
        Ok(())
    }

    /// Has Git write the patch itself: its bytes must arrive unchanged.
    async fn patch(&self, from: &str, to: &str, how: &[&str]) -> Result<Temp> {
        let patch = Temp::new(&self.dir);
        let output = format!("--output={}", patch.0.display());
        let args = [
            &["diff", "--no-renames", &output],
            &PATCH[..],
            how,
            &[from, to],
        ];
        let done = git(&self.root, &args.concat(), &[]).await;
        // A tree can be there while one of its files is not.
        done.map_err(|_| Failure::invalid(GONE))?;
        Ok(patch)
    }

    fn files(&self, step: &Step, rows: &[Row]) -> Vec<File> {
        let files = rows.iter().take(NAMED);
        files
            .map(|r| r.file(step.by_tool.contains(&shown(&r.name))))
            .collect()
    }

    pub async fn show(&self, mut step: Step, cwd: &Path, files: &[String]) -> Result<Shown> {
        self.narrow(&mut step, cwd, files).await?;
        let rows = self.rows(&step.before, &step.after).await?;
        let patch = self.patch(&step.before, &step.after, &[]).await?;
        let mut bytes = Vec::new();
        let file = fs::File::open(&patch.0)?;
        let size = file.metadata()?.len();
        std::io::Read::read_to_end(&mut std::io::Read::take(file, MAX_TEXT as u64), &mut bytes)?;
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if size > MAX_TEXT as u64 {
            let rest = size - MAX_TEXT as u64;
            text.push_str(&format!("\n[{rest} more bytes; ask for single files]\n"));
        }
        Ok(Shown {
            files: self.files(&step, &rows),
            total: rows.len(),
            left_out: step.left_out,
            text,
        })
    }

    /// Takes a step back, or puts it in again, if all of it fits the files as
    /// they are now. What was done later in other places stays.
    pub async fn revert(&self, mut step: Step, request: &Request) -> Result<Outcome> {
        let _lock = self.lock().await?;
        self.narrow(&mut step, Path::new(&request.cwd), &request.files)
            .await?;
        let (from, to) = match request.forward {
            true => (&step.before, &step.after),
            false => (&step.after, &step.before),
        };
        let rows = self.rows(from, to).await?;
        let mut outcome = Outcome {
            files: self.files(&step, &rows),
            total: rows.len(),
            left_out: step.left_out.clone(),
            ..Outcome::default()
        };
        if rows.is_empty() {
            return Err(Failure::invalid(format!(
                "there is nothing in this change that OMS can restore{}",
                match step.left_out.is_empty() {
                    true => String::new(),
                    false => format!("; not covered: {}", step.left_out.join(", ")),
                }
            )));
        }
        let patch = self.patch(from, to, &["--binary"]).await?;
        if let Err(failure) = self.apply(&["--check"], &patch.0, &[]).await {
            outcome.conflicts = conflicts(&failure, &rows)?;
            let back = self.apply(&["-R", "--check"], &patch.0, &[]).await;
            outcome.already = back.is_ok();
            return Ok(outcome);
        }
        if request.dry_run {
            return Ok(outcome);
        }

        // The present files, the concerned ones even if Git ignores them now:
        // this is what a failure, and an undo of this undo, go back to.
        let index = Temp::new(&self.dir);
        let env = [("GIT_INDEX_FILE", &*index.0)];
        let before = self.present(&index, &rows).await?;
        self.apply(&["--cached"], &patch.0, &env).await?;
        let after = git(&self.root, &["write-tree"], &env).await?;
        let mut files = outcome.files.clone();
        files.iter_mut().for_each(|file| file.by_tool = true);
        let kind = if request.forward {
            Kind::Apply
        } else {
            Kind::Undo
        };
        // Recorded first, so that not even a crash loses the present files.
        let entry = self.add(Entry {
            id: String::new(),
            at: crate::now(),
            session: request.session.clone(),
            label: step.label.clone(),
            kind,
            of: Some(request.id.clone()),
            before: before.clone(),
            after: after.trim().into(),
            files,
            total: rows.len(),
            left_out: Vec::new(),
            gone: false,
        })?;
        let modes = self.modes(&rows);
        let done = self.apply(&[], &patch.0, &[]).await;
        if let Err(failure) = done {
            let rest = self.restore(&index, &before, &rows).await;
            self.keep_private(&modes);
            let state = match rest {
                Ok(rest) if rest.is_empty() => {
                    let mut entries = self.load();
                    entries.retain(|e| e.id != entry.id);
                    self.save(entries)?;
                    "Nothing was changed".to_string()
                }
                Ok(rest) => format!(
                    "Not back as they were: {}. `git show {before}:<path>` has their content",
                    rest.join(", ")
                ),
                Err(e) => {
                    format!("The files are in Git tree {before}; putting them back failed: {e}")
                }
            };
            return Err(Failure::new(
                FailureKind::PermissionDenied,
                format!("a file could not be written. {state}. {}", failure.message),
            ));
        }
        self.keep_private(&modes);
        outcome.entry = Some(entry);
        Ok(outcome)
    }

    /// Snapshots the files as they are now, with those of `rows` in any case.
    async fn present(&self, index: &Temp, rows: &[Row]) -> Result<String> {
        snapshot(&self.root, &index.0).await?;
        let there = |row: &&Row| {
            let meta = fs::symlink_metadata(self.root.join(row.path()));
            meta.is_ok_and(|m| !m.is_dir())
        };
        let names: String = rows
            .iter()
            .filter(there)
            .map(|r| format!("{}\n", r.name))
            .collect();
        let env = [
            ("GIT_INDEX_FILE", &*index.0),
            ("GIT_LITERAL_PATHSPECS", Path::new("1")),
        ];
        if !names.is_empty() {
            let args = ["add", "--force", "--pathspec-from-file=-"];
            git_with(&self.root, &args, &env, names.into_bytes()).await?;
        }
        let tree = git(&self.root, &["write-tree"], &env[..1]).await?;
        Ok(tree.trim().into())
    }

    /// Puts the files of `rows` back to what `tree` holds after Git stopped
    /// midway, which it does when it cannot write. Returns those that differ.
    async fn restore(&self, index: &Temp, tree: &str, rows: &[Row]) -> Result<Vec<String>> {
        let env = [("GIT_INDEX_FILE", &*index.0)];
        git(&self.root, &["read-tree", tree], &env).await?;
        let (made, kept): (Vec<_>, Vec<_>) = rows.iter().partition(|r| r.from.0 == ABSENT);
        for row in made {
            let _ = fs::remove_file(self.root.join(row.path()));
        }
        let names: String = kept.iter().map(|r| format!("{}\n", r.name)).collect();
        let args = ["checkout-index", "--force", "--stdin"];
        // It goes on after a file it cannot write; the comparison tells.
        let _ = git_with(&self.root, &args, &env, names.into_bytes()).await;
        let now = self.present(index, rows).await?;
        let ours: HashSet<_> = rows.iter().map(|r| &r.name).collect();
        let differ = self.rows(tree, &now).await?;
        let differ = differ.iter().filter(|r| ours.contains(&r.name));
        Ok(differ.map(|r| shown(&r.name)).collect())
    }

    /// Git writes a file anew, with the permissions of any new file.
    fn modes(&self, rows: &[Row]) -> Vec<(PathBuf, u32)> {
        let paths = rows.iter().map(|row| self.root.join(row.path()));
        let mode = |path: PathBuf| {
            let meta = fs::symlink_metadata(&path).ok().filter(|m| m.is_file())?;
            Some((path, meta.permissions().mode()))
        };
        paths.filter_map(mode).collect()
    }

    /// Gives files their own permissions back, except for what Git tracks.
    fn keep_private(&self, modes: &[(PathBuf, u32)]) {
        for (path, old) in modes {
            let Some(meta) = fs::symlink_metadata(path).ok().filter(|m| m.is_file()) else {
                continue;
            };
            let new = meta.permissions().mode();
            let run = match (new & 0o100, old & 0o111) {
                (0, _) => 0,
                (_, 0) => new & 0o111 & (old >> 2 | 0o100),
                (_, own) => own,
            };
            let mode = old & 0o666 | run;
            if mode != new & 0o777 {
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
            }
        }
    }
}

/// The files Git names as the reason a patch does not fit.
fn conflicts(failure: &Failure, rows: &[Row]) -> Result<Vec<String>> {
    let text = &failure.message;
    let reasons: Vec<_> = text
        .lines()
        .filter_map(|l| Some(l.split_once("error: ")?.1))
        .collect();
    let hit = |row: &&Row| {
        let path = row.path().to_string_lossy().into_owned();
        reasons.iter().any(|reason| {
            let reason = reason.strip_prefix("patch failed: ").unwrap_or(reason);
            let after = reason.strip_prefix(&*path);
            after.is_some_and(|rest| rest.starts_with(':')) || reason.contains(&format!("'{path}'"))
        })
    };
    let found: Vec<_> = rows
        .iter()
        .filter(hit)
        .map(|r| shown(&r.name))
        .take(NAMED)
        .collect();
    match found.is_empty() {
        true => Err(failure.clone()),
        false => Ok(found),
    }
}
