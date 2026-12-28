//! What each turn changed, so that one change can be shown, taken back or put in
//! again without touching the rest. Both states are Git trees. Explicit retention
//! uses private refs below refs/oms/undo, never branches or the index.
use crate::{
    scrub,
    store::{self, Store},
    types::{Failure, FailureKind, Result},
    workspace::{self, Changed, LFS, PATCH, PLAIN_NAMES, git, git_with, snapshot, tree, unquote},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, SystemTime},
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
    /// Paths the history cannot give back, or not in full: ignored, large, not of
    /// this repository, or written in a way Git does not see.
    pub left_out: Vec<String>,
    /// Git has dropped its files. Looked up for each list.
    #[serde(default)]
    pub gone: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_until: Option<i64>,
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
    /// A checked batch may fit but no longer have a check of this combination.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<&'static str>,
    /// Files that came back with the permissions of a new one; Git knows no others.
    pub new_modes: Vec<String>,
}

/// What a look at the start of a turn knows besides the tree.
#[derive(Clone, Debug)]
pub struct Start {
    pub at: SystemTime,
    /// What was there but is not in the tree.
    pub unseen: Vec<String>,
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
    /// The worker result tree that the user reviewed in the Hub.
    pub expected_tree: Option<String>,
    /// Put the change in instead of taking it back.
    pub forward: bool,
    pub dry_run: bool,
    pub session: Option<String>,
}

/// Two states of the files and what to call the step between them.
pub struct Step {
    pub label: String,
    pub(crate) check: Integration,
    pub(crate) before: String,
    pub(crate) after: String,
    by_tool: HashSet<String>,
    left_out: Vec<String>,
    /// Files that a run moved, from and to. Whoever takes the new one means the old one too.
    pub(crate) moved: Vec<(PathBuf, PathBuf)>,
}

pub(crate) enum Integration {
    NotRequested,
    Unproven,
    Passed {
        root: PathBuf,
        head: String,
        commit: String,
    },
}

/// One file that differs between two trees. `name` is quoted as Git prints it,
/// which Git also reads back.
struct Row {
    name: String,
    from: Blob,
    to: Blob,
    added: Option<u64>,
    deleted: Option<u64>,
}

const ABSENT: &str = "000000";
const SUBMODULE: &str = "160000";

impl Row {
    /// The same difference seen from the other side.
    fn back(self) -> Self {
        Self {
            name: self.name,
            from: self.to,
            to: self.from,
            added: self.deleted,
            deleted: self.added,
        }
    }
    fn path(&self) -> PathBuf {
        unquote(&self.name)
    }
    fn submodule(&self) -> bool {
        self.from.0 == SUBMODULE || self.to.0 == SUBMODULE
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

/// What is at a path, with the permissions of a file.
#[derive(Clone, PartialEq)]
enum Seen {
    Absent,
    File(u32),
    Link(PathBuf),
    Dir,
    /// Behind a link or a file, or of a kind Git does not know.
    Blocked,
}

/// One file to change. The files `old` and `new` followed by `at` hold the
/// contents, and `row` says what Git calls them.
struct Job {
    at: usize,
    row: Row,
    path: PathBuf,
    old: Seen,
    new: Seen,
}

/// Mode and object id.
type Blob = (String, String);

/// A file or directory to work with, removed when no longer needed.
pub(crate) struct Temp(pub(crate) PathBuf);

/// Unique among the cores that run at the same time.
fn serial() -> String {
    static SERIAL: AtomicU32 = AtomicU32::new(0);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    format!("{}-{serial}", std::process::id())
}

impl Temp {
    pub(crate) fn new(dir: &Path) -> Self {
        Self(dir.join(format!("tmp-{}", serial())))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_file(self.0.with_extension("lock"));
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The state of the files, for the start of a turn or for a reviewer.
pub async fn look(store: &Store, cwd: &Path, since: Option<&str>) -> Result<workspace::Changes> {
    let index = Temp::new(&store.history());
    workspace::changes(cwd, since, &index.0).await
}

/// The state of the files alone. What Git leaves out takes a second walk over all of them,
/// and a background command waits for this one.
pub(crate) async fn tree_now(store: &Store, cwd: &Path) -> Result<workspace::Changes> {
    let Some(root) = workspace::root(cwd).await else {
        return Ok(workspace::Changes::default());
    };
    let index = Temp::new(&store.history());
    let (tree, _) = snapshot(&root, &index.0).await?;
    Ok(workspace::Changes {
        tree: Some(tree),
        ..Default::default()
    })
}

/// Compute the same Git identity in disposable storage, without retaining blobs.
pub(crate) async fn observe(store: &Store, cwd: &Path) -> Result<workspace::Changes> {
    let temp = Temp::new(&store.history());
    let objects = temp.0.join("objects");
    store::private_dir(&temp.0)?;
    store::private_dir(&objects)?;
    workspace::observe(cwd, &temp.0.join("index"), &objects).await
}

/// The changes of one repository, or of one linked worktree of it.
pub struct History {
    root: PathBuf,
    cwd: PathBuf,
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
            cwd: fs::canonicalize(cwd).ok()?,
            dir: store.history(),
            key: format!("{:016x}", hasher.finish()),
            store: store.clone(),
        })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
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
        let skip = entries.len().saturating_sub(KEEP);
        let mut at = 0;
        entries.retain(|e| {
            at += 1;
            at > skip || e.kept_until.is_some()
        });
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
            let old = crate::store::age(&entry) > Some(FORGET);
            let in_use =
                path.extension() == Some("lock".as_ref()) && path.with_extension("json").exists();
            if old && !in_use {
                // Only a core in that checkout can release its expired refs.
                if path.extension() == Some("json".as_ref())
                    && fs::read(&path)
                        .ok()
                        .and_then(|b| serde_json::from_slice::<Saved>(&b).ok())
                        .is_some_and(|s| s.entries.iter().any(|e| e.kept_until.is_some()))
                {
                    continue;
                }
                drop(Temp(path));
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

    /// One transaction per pair. Creation refuses occupied names, deletion
    /// checks both object ids. Never follow a symbolic reference on either path.
    async fn retain_trees(&self, e: &Entry, keep: bool) -> Result<()> {
        let valid =
            |oid: &str| matches!(oid.len(), 40 | 64) && oid.bytes().all(|c| c.is_ascii_hexdigit());
        if !valid(&e.before)
            || !valid(&e.after)
            || !e.id.starts_with('c')
            || !e.id[1..].bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(Failure::invalid("invalid checkpoint record"));
        }
        let name = format!("refs/oms/undo/{}/{}", self.key, e.id);
        let op = if keep { "create" } else { "delete" };
        let mut input = String::new();
        for (side, oid) in [("before", &e.before), ("after", &e.after)] {
            input.push_str(&format!("{op} {name}/{side} {oid}\n"));
        }
        git_with(
            &self.root,
            &["update-ref", "--no-deref", "--stdin"],
            &[],
            input.into_bytes(),
        )
        .await?;
        Ok(())
    }

    /// Expiry is lazy. A read must not silently renew an expired checkpoint.
    async fn expire(&self, entries: &mut [Entry]) -> Result<()> {
        let now = crate::now();
        for at in 0..entries.len() {
            if entries[at].kept_until.is_some_and(|end| end <= now) {
                self.retain_trees(&entries[at], false).await?;
                entries[at].kept_until = None;
                if let Err(err) = self.save(entries.to_vec()) {
                    self.retain_trees(&entries[at], true).await?;
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    pub async fn keep(&self, id: &str, release: bool) -> Result<Option<i64>> {
        let _held = self.lock().await?;
        let mut entries = self.load();
        self.expire(&mut entries).await?;
        let at = entries
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| Failure::invalid("unknown change in this worktree"))?;
        if !release
            && entries[at].kept_until.is_none()
            && entries.iter().filter(|e| e.kept_until.is_some()).count() >= 10
        {
            return Err(Failure::invalid(
                "ten changes already kept; release one first",
            ));
        }
        let old = entries[at].clone();
        let until = (!release).then(|| crate::now() + 30 * 86400);
        let changed = old.kept_until.is_some() == release;
        if changed {
            self.retain_trees(&old, !release).await?;
        }
        entries[at].kept_until = until;
        if let Err(error) = self.save(entries) {
            if changed {
                self.retain_trees(&old, release).await?;
            }
            return Err(error);
        }
        Ok(until)
    }

    pub async fn list(&self) -> Result<List> {
        let mut entries = self.load();
        if entries
            .iter()
            .any(|e| e.kept_until.is_some_and(|end| end <= crate::now()))
        {
            let _held = self.lock().await?;
            entries = self.load();
            self.expire(&mut entries).await?;
        }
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

    /// Records what changed since the tree `turn.since`, which `start` goes with.
    pub async fn record(&self, turn: &Turn, start: &Start) -> Result<Recorded> {
        let unseen = &start.unseen;
        let since = tree(&self.root, &turn.since).await?;
        let index = Temp::new(&self.dir);
        let (now, skipped) = snapshot(&self.root, &index.0).await?;
        // Both trees were just resolved. Files outside them still need the
        // checks below, and select() still validates stored undo objects.
        let mut rows = if since == now {
            Vec::new()
        } else {
            self.rows(&since, &now).await?
        };
        // Whatever a tree lacks for another reason than a change of this turn
        // must not look made or deleted: taking that back would do harm.
        let hidden: HashSet<_> = unseen.iter().map(|name| unquote(name)).collect();
        let new = |name: &&String| !unquote(name).ancestors().any(|p| hidden.contains(p));
        let mut left_out: Vec<_> = skipped.iter().filter(new).map(|n| shown(n)).collect();
        let skipped: HashSet<_> = skipped.iter().map(|name| unquote(name)).collect();
        rows.retain(|row| {
            let path = row.path();
            let there = || matches!(self.seen(&path), Seen::File(_) | Seen::Link(_));
            let foreign = row.submodule()
                || hidden.contains(&path)
                || (row.to.0 == ABSENT && (skipped.contains(&path) || there()))
                || (row.from.0 == ABSENT && path.ancestors().any(|p| hidden.contains(p)));
            if foreign {
                left_out.push(shown(&row.name));
            }
            !foreign
        });
        let edited = self.edited(&turn.by_tool, &mut left_out);
        let known = rows.iter().map(Row::path);
        let known: HashSet<_> = known.chain(left_out.iter().map(|n| unquote(n))).collect();
        let mut rest = edited.clone();
        let env = [("GIT_INDEX_FILE", &*index.0)];
        // Written although the trees show no change.
        let written = |path: &Path, later| (rest.remove(path) || later) && !known.contains(path);
        let (marked, converted) = workspace::uncovered(&self.root, &env, start.at, written).await?;
        left_out.extend(marked.iter().chain(&converted).map(|name| shown(name)));
        rest.retain(|path| !known.contains(path) && self.root.join(path).exists());
        left_out.extend(rest.into_iter().map(|path| path.display().to_string()));
        // A file whose place something else has taken is gone as well.
        let gone = |name: &&String| {
            let meta = workspace::found(&self.root, &unquote(name));
            meta.is_none_or(|meta| meta.is_dir() != name.trim_end_matches('"').ends_with('/'))
        };
        left_out.extend(unseen.iter().filter(gone).map(|name| shown(name)));
        let mut once = HashSet::new();
        left_out.retain(|name| once.insert(unquote(name)));
        let mut recorded = Recorded {
            files: workspace::differ(&self.root, &since, &now).await?,
            tree: Some(now),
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
        let (before, after) = self.trees(&rows.iter().collect::<Vec<_>>()).await?;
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
            kept_until: None,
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

    async fn rows(&self, from: &str, to: &str) -> Result<Vec<Row>> {
        let args = [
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

    /// A private index that holds these files and nothing else.
    async fn index(&self, files: impl Iterator<Item = (&str, &Blob)>) -> Result<Temp> {
        let index = Temp::new(&self.dir);
        let files = files.filter(|(_, (mode, _))| mode != ABSENT);
        let lines: String = files
            .map(|(name, (mode, id))| format!("{mode} {id}\t{name}\n"))
            .collect();
        let env = [("GIT_INDEX_FILE", &*index.0)];
        let args = ["update-index", "--add", "--index-info"];
        git_with(&self.root, &args, &env, lines.into_bytes()).await?;
        Ok(index)
    }

    /// Trees of only these files, before and after.
    async fn trees(&self, rows: &[&Row]) -> Result<(String, String)> {
        let before = self.index(rows.iter().map(|r| (&*r.name, &r.from))).await?;
        let after = self.index(rows.iter().map(|r| (&*r.name, &r.to))).await?;
        let write = async |index: &Temp| {
            let env = [("GIT_INDEX_FILE", &*index.0)];
            let tree = git(&self.root, &["write-tree"], &env).await?;
            Ok::<_, Failure>(tree.trim().to_string())
        };
        Ok((write(&before).await?, write(&after).await?))
    }

    /// Writes files below `dir` as Git would check them out here.
    async fn check_out(
        &self,
        files: impl Iterator<Item = (&str, &Blob)>,
        dir: &Path,
    ) -> Result<()> {
        store::private_dir(dir)?;
        let index = self.index(files).await?;
        let env = [("GIT_INDEX_FILE", &*index.0)];
        let prefix = format!("--prefix={}/", dir.display());
        let args = ["checkout-index", "--all", "--force", &prefix];
        match git(&self.root, &args, &env).await {
            Err(e) if e.message.contains("unable to read") => Err(Failure::invalid(GONE)),
            done => done.map(drop),
        }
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
            check: Integration::NotRequested,
            label: entry.label,
            before: entry.before,
            after: entry.after,
            by_tool: by_tool.map(|f| f.path).collect(),
            left_out: entry.left_out,
            moved: Vec::new(),
        })
    }

    /// The run or group whose patch a change moves, through changes undone and made
    /// again; whether making it (`forward`) or undoing it puts the patch in; and the
    /// fewest files a change on the way touched. None for a turn's own change.
    pub fn patch_of(&self, id: &str, mut forward: bool) -> Option<(String, bool, usize)> {
        let entries = self.load();
        let (mut id, mut least) = (id, usize::MAX);
        for _ in 0..=entries.len() {
            if !id.starts_with('c') {
                return Some((id.into(), forward, least));
            }
            let entry = entries.iter().find(|e| e.id == id)?;
            forward ^= entry.kind == Kind::Undo;
            least = least.min(entry.total);
            id = entry.of.as_deref()?;
        }
        None
    }

    /// The step behind a worker's patch: from the snapshot its copy started with.
    pub async fn patched(
        &self,
        owner: Option<&str>,
        label: String,
        base: &str,
        patch: &Path,
    ) -> Result<Step> {
        // Clones can resolve exactly the same base, and linked worktrees share
        // every object. Neither proves this is the destination the run owned.
        let owner = owner.ok_or_else(|| {
            Failure::invalid("this patch has no recorded worktree; inspect its run before using it")
        })?;
        if Path::new(owner) != self.root {
            return Err(Failure::invalid(format!(
                "this patch belongs to another worktree; inspect or apply it from {}",
                crate::scrub::visible(owner, false)
            )));
        }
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
        workspace::patched(&self.root, &before, patch, &env).await?;
        let after = git(&self.root, &["write-tree"], &env).await?;
        Ok(Step {
            check: Integration::NotRequested,
            label,
            before,
            after: after.trim().into(),
            by_tool: HashSet::new(),
            left_out: Vec::new(),
            moved: Vec::new(),
        })
    }

    /// The files of a step that were asked for, without what cannot be restored.
    async fn select(&self, step: &mut Step, files: &[String]) -> Result<Vec<Row>> {
        let rows = self.rows(&step.before, &step.after).await;
        let mut rows = rows.map_err(|_| Failure::invalid(GONE))?;
        let mut wanted = Vec::new();
        for file in files {
            // As listed, from the root; or as seen from where the caller is.
            let listed = rows.iter().find(|r| shown(&r.name) == *file);
            let first = Path::new(file).components().next();
            let from_root = match first {
                Some(Component::Normal(_)) => lexical(Path::new(file)),
                _ => None,
            };
            let inner = lexical(&self.cwd.join(file));
            let inner = inner.and_then(|p| Some(p.strip_prefix(&self.root).ok()?.to_path_buf()));
            let found = |p: &PathBuf| {
                !p.as_os_str().is_empty() && rows.iter().any(|r| r.path().starts_with(p))
            };
            let root = listed.map(Row::path).or(from_root).filter(found);
            match (root, inner.filter(found)) {
                (Some(a), Some(b)) if a != b => {
                    let [a, b] = [a, b].map(|p| self.root.join(p).display().to_string());
                    let text = format!("`{file}` can be {a} or {b}; give the full path");
                    return Err(Failure::invalid(text));
                }
                (Some(hit), _) | (None, Some(hit)) => wanted.push(hit),
                (None, None) => {
                    let text = format!("`{file}` is not among the files of this change");
                    return Err(Failure::invalid(text));
                }
            }
        }
        let takes = |path: &Path| wanted.iter().any(|w| path.starts_with(w));
        let moved = step.moved.iter().filter(|(_, new)| takes(new));
        let old: HashSet<_> = moved.map(|(old, _)| old.as_path()).collect();
        let total = rows.len();
        rows.retain(|row| {
            if row.submodule() {
                step.left_out.push(shown(&row.name));
            }
            let path = row.path();
            let asked = files.is_empty() || takes(&path) || old.contains(path.as_path());
            asked && !row.submodule()
        });
        if rows.len() != total && matches!(step.check, Integration::Passed { .. }) {
            step.check = Integration::Unproven;
        }
        Ok(rows)
    }

    fn files(&self, step: &Step, rows: &[Row]) -> Vec<File> {
        let files = rows.iter().take(NAMED);
        files
            .map(|r| r.file(step.by_tool.contains(&shown(&r.name))))
            .collect()
    }

    // Rebuild from the immutable pair validated by patched(). Never reopen a
    // candidate patch path between validation and integration.
    pub(crate) async fn candidate(&self, step: &Step) -> Result<Temp> {
        if !self.still_checked(step, false).await {
            return Err(Failure::invalid(
                "the original checked patch no longer matches",
            ));
        }
        self.diff(&step.before, &step.after, true).await
    }

    async fn diff(&self, before: &str, after: &str, binary: bool) -> Result<Temp> {
        // Git writes the file itself: the bytes must arrive unchanged.
        let patch = Temp::new(&self.dir);
        let output = format!("--output={}", patch.0.display());
        let format = if binary { &["--binary"][..] } else { &[] };
        let args = [
            &PLAIN_NAMES[..],
            &["diff", "--no-renames", &output],
            format,
            &PATCH[..],
            &[before, after],
        ];
        git(&self.root, &args.concat(), &[]).await?;
        Ok(patch)
    }

    pub async fn show(&self, mut step: Step, files: &[String]) -> Result<Shown> {
        let rows = self.select(&mut step, files).await?;
        let (before, after) = self.trees(&rows.iter().collect::<Vec<_>>()).await?;
        let patch = self.diff(&before, &after, false).await?;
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

    /// Both directions need the original checked patch. Only applying it
    /// requires that the destination still matches the pre-check workspace.
    async fn still_checked(&self, step: &Step, forward: bool) -> bool {
        let Integration::Passed { root, head, commit } = &step.check else {
            return matches!(step.check, Integration::NotRequested);
        };
        let check = async {
            if root != &self.root || tree(root, commit).await? != step.after {
                return Ok(false);
            }
            if !forward {
                return Ok(true);
            }
            let seen = observe(&self.store, root).await?;
            Ok::<_, Failure>(
                !seen.incomplete
                    && seen.tree.as_ref() == Some(&step.before)
                    && git(root, &["rev-parse", "--verify", "HEAD"], &[])
                        .await?
                        .trim()
                        == head,
            )
        };
        matches!(
            tokio::time::timeout(Duration::from_secs(10), check).await,
            Ok(Ok(true))
        )
    }

    /// Takes a step back, or puts it in again, if all of it fits the files as
    /// they are now. What was done later in other places stays.
    pub async fn revert(&self, mut step: Step, request: &Request) -> Result<Outcome> {
        let _lock = self.lock().await?;
        if request
            .expected_tree
            .as_ref()
            .is_some_and(|expected| *expected != step.after)
        {
            return Err(Failure::invalid(
                "the patch changed, reopen its diff before selecting files",
            ));
        }
        // Check the entire batch before selecting an explicit subset to undo.
        if !request.forward && !self.still_checked(&step, false).await {
            return Err(Failure::invalid(
                "cannot undo a batch without its original checked patch",
            ));
        }
        let mut rows = self.select(&mut step, &request.files).await?;
        if !request.forward {
            rows = rows.into_iter().map(Row::back).collect();
        }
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
        let work = Temp::new(&self.dir);
        let (mut jobs, conflicts) = self.plan(rows, &work.0).await?;
        outcome.conflicts = conflicts;
        outcome.already = outcome.conflicts.is_empty() && jobs.is_empty();
        if outcome.already || !outcome.conflicts.is_empty() {
            return Ok(outcome);
        }
        if request.forward && !self.still_checked(&step, true).await {
            let why = "the integration check does not cover this base and patch; review and check the change again. Use `oms result ID --recheck COMMAND` for a separate test on a fresh copy";
            if !request.dry_run {
                return Err(Failure::invalid(why));
            }
            outcome.review = Some(why);
        }
        if request.dry_run {
            return Ok(outcome);
        }

        let rows: Vec<_> = jobs.iter().map(|job| &job.row).collect();
        let (before, after) = self.trees(&rows).await?;
        // Recorded first, so that not even a crash loses the present files.
        let entry = self.add(Entry {
            id: String::new(),
            at: crate::now(),
            session: request.session.clone(),
            label: step.label.clone(),
            kind: match request.forward {
                true => Kind::Apply,
                false => Kind::Undo,
            },
            of: Some(request.id.clone()),
            before: before.clone(),
            after,
            files: rows.iter().take(NAMED).map(|row| row.file(true)).collect(),
            total: jobs.len(),
            left_out: Vec::new(),
            gone: false,
            kept_until: None,
        })?;
        // Removals first: a file can take the place of a directory.
        jobs.sort_by_key(|job| job.new != Seen::Absent);
        let mut modes = HashMap::new();
        for (done, job) in jobs.iter().enumerate() {
            let failed = match self.put(&work.0, job, false, &mut modes) {
                Ok(true) => continue,
                Ok(false) => None,
                Err(e) => Some(format!(
                    "{} could not be written: {e}",
                    shown(&job.row.name)
                )),
            };
            // Only what still is as it was written just now goes back.
            let back = |job: &&Job| !matches!(self.put(&work.0, job, true, &mut modes), Ok(true));
            let rest = jobs[..done].iter().rev().filter(back);
            let rest: Vec<_> = rest.map(|job| shown(&job.row.name)).collect();
            if !rest.is_empty() {
                return Err(Failure::invalid(format!(
                    "{}. Already changed, and not taken back: {}. `git show {before}:<path>` has \
                     their earlier content",
                    failed.unwrap_or_else(|| format!("{} changed meanwhile", shown(&job.row.name))),
                    rest.join(", ")
                )));
            }
            let mut entries = self.load();
            entries.retain(|e| e.id != entry.id);
            self.save(entries)?;
            if let Some(failed) = failed {
                let text = format!("{failed}. Nothing was changed");
                return Err(Failure::new(FailureKind::PermissionDenied, text));
            }
            outcome.conflicts.push(shown(&job.row.name));
            return Ok(outcome);
        }
        if !request.forward {
            let back = jobs.iter();
            let back = back.filter(|j| j.old == Seen::Absent && matches!(j.new, Seen::File(_)));
            outcome.new_modes = back.take(NAMED).map(|job| shown(&job.row.name)).collect();
        }
        outcome.entry = Some(entry);
        Ok(outcome)
    }

    /// Works out every file before any is written: those to change, and those
    /// whose present content leaves no safe way. `dir` takes the contents.
    async fn plan(&self, rows: Vec<Row>, dir: &Path) -> Result<(Vec<Job>, Vec<String>)> {
        let (from, to) = (dir.join("from"), dir.join("to"));
        self.check_out(rows.iter().map(|r| (&*r.name, &r.from)), &from)
            .await?;
        self.check_out(rows.iter().map(|r| (&*r.name, &r.to)), &to)
            .await?;
        let going = rows.iter().filter(|row| row.to.0 == ABSENT);
        let going: HashSet<_> = going.map(Row::path).collect();
        let (mut jobs, mut conflicts, mut edited) = (Vec::new(), Vec::new(), Vec::new());
        for (at, mut row) in rows.into_iter().enumerate() {
            let path = row.path();
            let side = |dir: &Path, mode: &str| match mode {
                ABSENT => Ok((Seen::Absent, Vec::new())),
                _ => content(&dir.join(&path), stat(&dir.join(&path))),
            };
            let (a, mut a_text) = side(&from, &row.from.0)?;
            let (b, mut b_text) = side(&to, &row.to.0)?;
            let mut old = self.seen_after(&path, &going);
            if old == Seen::Dir && (b == Seen::Absent || self.empties(&path, &going)) {
                old = Seen::Absent;
            }
            let Ok((old, disk)) = content(&self.root.join(&path), old) else {
                conflicts.push(shown(&row.name));
                continue;
            };
            // Line endings that differ only because Git converts them, or did.
            let ours = if a == Seen::Absent { &b_text } else { &a_text };
            if let (Some(wanted), Some(other)) = (crlf(&disk), crlf(ours))
                && wanted != other
            {
                a_text = with_ending(&a_text, wanted);
                b_text = with_ending(&b_text, wanted);
            }
            let (is_a, is_b) = (
                a.like(&old) && a_text == disk,
                b.like(&old) && b_text == disk,
            );
            let (both, new) = match (&old, &a, &b) {
                (Seen::File(mode), Seen::File(_), Seen::File(git)) => (
                    true,
                    Seen::File(match row.from.0 == row.to.0 {
                        true => *mode,
                        false if git & 0o100 == 0 => mode & !0o111,
                        false => mode | (mode & 0o444) >> 2,
                    }),
                ),
                _ => (false, b.clone()),
            };
            if is_b && (!both || new == old) {
                continue;
            }
            let pointer = b_text.starts_with(LFS) && !disk.starts_with(LFS);
            if !(is_a || both) || (pointer && old != Seen::Absent) {
                conflicts.push(shown(&row.name));
                continue;
            }
            let text = |kind| dir.join(format!("{kind}{at}"));
            fs::write(text("old"), &disk)?;
            fs::write(text("new"), &b_text)?;
            if new == old {
                row.from.0.clone_from(&row.to.0);
            }
            if !is_a {
                row.from.1.clone_from(&row.to.1);
            }
            let job = Job {
                at,
                row,
                path,
                old,
                new,
            };
            if is_a || is_b {
                jobs.push(job);
            } else {
                fs::write(text("a"), &a_text)?;
                edited.push(job);
            }
        }
        self.merge(edited, dir, &mut jobs, &mut conflicts).await?;
        jobs.sort_by_key(|job| job.at);
        conflicts.sort_unstable();
        Ok((jobs, conflicts))
    }

    /// Three-way merges for files that were edited since. A place is found by
    /// what changed in between, never by looking for similar lines.
    async fn merge(
        &self,
        mut edited: Vec<Job>,
        dir: &Path,
        jobs: &mut Vec<Job>,
        conflicts: &mut Vec<String>,
    ) -> Result<()> {
        if edited.is_empty() {
            return Ok(());
        }
        let names: String = edited
            .iter()
            .map(|job| format!("{}\n", job.row.name))
            .collect();
        let args = ["hash-object", "-w", "--stdin-paths"];
        let ids = git_with(&self.root, &args, &[], names.into_bytes()).await?;
        for (job, id) in edited.iter_mut().zip(ids.lines()) {
            job.row.from.1 = id.into();
        }
        let now = dir.join("now");
        let files = edited.iter().map(|job| (&*job.row.name, &job.row.from));
        self.check_out(files, &now).await?;
        for mut job in edited {
            let text = |kind| dir.join(format!("{kind}{}", job.at));
            let disk = fs::read(text("old"))?;
            let held = fs::read(now.join(&job.path)).unwrap_or_default();
            // A filter that drops or replaces content: what Git has is not the
            // file, and what it lacks could not be brought back.
            let no_cr = |text: Vec<u8>| text.into_iter().filter(|b| *b != b'\r');
            let whole = no_cr(held).eq(no_cr(disk.clone()));
            fs::rename(text("new"), text("b"))?;
            fs::write(text("new"), &disk)?;
            let [new, a, b] = ["new", "a", "b"].map(|kind| text(kind).display().to_string());
            let merged = git(&self.root, &["merge-file", "--quiet", &new, &a, &b], &[]).await;
            let (true, Ok(_), Some(path)) = (whole, merged, job.path.to_str()) else {
                conflicts.push(shown(&job.row.name));
                continue;
            };
            if fs::read(&new)? == disk && job.new == job.old {
                continue;
            }
            let path = format!("--path={path}");
            let args = ["hash-object", "-w", &path, "--", &new];
            job.row.to.1 = git(&self.root, &args, &[]).await?.trim().into();
            jobs.push(job);
        }
        Ok(())
    }

    /// What is at a path below the root. Nothing is looked up through a link.
    fn seen(&self, path: &Path) -> Seen {
        self.seen_after(path, &HashSet::new())
    }

    /// What is at a path once the files in `going` are removed from above it.
    fn seen_after(&self, path: &Path, going: &HashSet<PathBuf>) -> Seen {
        let mut parts = path.components();
        if parts.any(|p| !matches!(p, Component::Normal(n) if !n.eq_ignore_ascii_case(".git"))) {
            return Seen::Blocked;
        }
        let mut above: Vec<_> = path.ancestors().skip(1).collect();
        above.pop();
        for dir in above.into_iter().rev() {
            match stat(&self.root.join(dir)) {
                Seen::Dir => {}
                Seen::Absent => return Seen::Absent,
                _ if going.contains(dir) => return Seen::Absent,
                _ => return Seen::Blocked,
            }
        }
        stat(&self.root.join(path))
    }

    /// Whether a directory holds nothing but files in `going`.
    fn empties(&self, dir: &Path, going: &HashSet<PathBuf>) -> bool {
        let Ok(entries) = fs::read_dir(self.root.join(dir)) else {
            return false;
        };
        entries.into_iter().all(|entry| {
            entry.is_ok_and(|entry| {
                let path = dir.join(entry.file_name());
                match entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    true => self.empties(&path, going),
                    false => going.contains(&path),
                }
            })
        })
    }

    /// Does one job, or takes it back. False when the file is not as expected.
    /// `modes` keeps those of removed directories, for when they come back.
    fn put(
        &self,
        work: &Path,
        job: &Job,
        back: bool,
        modes: &mut HashMap<PathBuf, fs::Permissions>,
    ) -> std::io::Result<bool> {
        let text = |kind| work.join(format!("{kind}{}", job.at));
        let (mut old, mut new) = ((&job.old, text("old")), (&job.new, text("new")));
        if back {
            (old, new) = (new, old);
        }
        let full = self.root.join(&job.path);
        let seen = self.seen(&job.path);
        let same = || Ok::<_, std::io::Error>(fs::read(&full)? == fs::read(&old.1)?);
        if !seen.like(old.0) || (matches!(seen, Seen::File(_)) && !same()?) {
            return Ok(false);
        }
        let dir = full.parent().unwrap_or(&self.root);
        if *new.0 == Seen::Absent {
            fs::remove_file(&full)?;
            // As Git does, but not from under the one who works there.
            let above = dir.ancestors().take_while(|d| !self.cwd.starts_with(d));
            for dir in above.take_while(|d| d.starts_with(&self.root)) {
                let mode = fs::metadata(dir);
                if fs::remove_dir(dir).is_err() {
                    break;
                }
                modes.extend(mode.map(|mode| (dir.to_path_buf(), mode.permissions())));
            }
            return Ok(true);
        }
        let missing: Vec<_> = dir.ancestors().take_while(|d| !d.exists()).collect();
        for dir in missing.into_iter().rev() {
            fs::create_dir(dir)?;
            if let Some(mode) = modes.remove(dir) {
                fs::set_permissions(dir, mode)?;
            }
        }
        let temp = Temp(dir.join(format!(".oms-{}", serial())));
        if let Seen::Link(to) = new.0 {
            symlink(to, &temp.0)?;
        } else if let Seen::File(mode) = new.0 {
            let mut open = fs::OpenOptions::new();
            let open = open.write(true).create_new(true).mode(0o600);
            let mut file = open.open(&temp.0)?;
            file.write_all(&fs::read(new.1)?)?;
            file.set_permissions(fs::Permissions::from_mode(*mode))?;
            file.sync_data()?;
        }
        fs::rename(&temp.0, &full)?;
        Ok(true)
    }
}

impl Seen {
    /// Of the same kind; permissions and content are compared elsewhere.
    fn like(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File(_), Self::File(_)) => true,
            (Self::Blocked | Self::Dir, _) => false,
            _ => self == other,
        }
    }
}

/// A path without `.` and `..`, by its text alone; None when it leads above its start.
pub(crate) fn lexical(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if !out.pop() => return None,
            Component::ParentDir => {}
            part => out.push(part),
        }
    }
    Some(out)
}

fn stat(path: &Path) -> Seen {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Seen::Dir,
        Ok(meta) if meta.is_file() => Seen::File(meta.mode() & 0o7777),
        Ok(meta) if meta.is_symlink() => fs::read_link(path).map_or(Seen::Blocked, Seen::Link),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Seen::Absent,
        _ => Seen::Blocked,
    }
}

fn content(path: &Path, seen: Seen) -> std::io::Result<(Seen, Vec<u8>)> {
    let text = match seen {
        Seen::File(_) => fs::read(path)?,
        _ => Vec::new(),
    };
    Ok((seen, text))
}

/// Whether all lines end in CR LF; None when they are mixed or it is no text.
fn crlf(text: &[u8]) -> Option<bool> {
    let lines = text.iter().filter(|b| **b == b'\n').count();
    let windows = text.windows(2).filter(|w| w == b"\r\n").count();
    match (lines, windows) {
        _ if lines == 0 || text.contains(&0) => None,
        (_, 0) => Some(false),
        _ => (lines == windows).then_some(true),
    }
}

/// Text whose lines all end the other way, with the wanted ending.
fn with_ending(text: &[u8], cr: bool) -> Vec<u8> {
    if crlf(text) != Some(!cr) {
        return text.to_vec();
    }
    let mut out = Vec::with_capacity(text.len());
    for line in text.split_inclusive(|b| *b == b'\n') {
        let end: (&[u8], &[u8]) = if cr {
            (b"\n", b"\r\n")
        } else {
            (b"\r\n", b"\n")
        };
        let body = line.strip_suffix(end.0);
        out.extend_from_slice(body.unwrap_or(line));
        out.extend_from_slice(body.map_or(b"", |_| end.1));
    }
    out
}
