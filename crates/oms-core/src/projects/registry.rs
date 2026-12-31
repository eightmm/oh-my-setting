//! Which projects there are, and which of them a run belongs to. A project keeps its id
//! when its directory moves, when its runs are pruned and when another of the same name
//! appears. Only the user says that a directory is a moved project: nothing here is
//! guessed, and no two projects become one.
use super::{
    ABANDONED, Counts, DAY, GITFILE, Place, Project, Session, ago, clean, common, failed, find,
    gather, key, matter, seconds,
};
use crate::{
    config::{Config, Paths},
    goal::{self, State},
    machines, remote,
    runs::{lock, orphaned},
    scrub,
    store::{Store, write_atomic},
    types::{Action, Failure, FailureKind, Result, RunRecord, RunStatus},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

mod disk;
use disk::{Found, Spot, ask, look, mounted};

const SCHEMA: u32 = 1;
/// Projects kept at most.
const MOST: usize = 1000;
/// Linked worktrees and former places kept of one project.
const WORKTREES: usize = 32;
const FORMER: usize = 8;
/// A later use alone is saved this often, in seconds.
const HOURLY: i64 = 3600;
/// More than [`MOST`] projects take, unless all their paths are extreme.
const LARGEST: u64 = 32 << 20;
/// How long a disk may take for one answer.
const PATIENCE: Duration = Duration::from_secs(2);
const NAME: usize = 80;
const INBOX: usize = 200;

/// A place the project left: what happened there before `until` is still its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Former {
    pub root: Option<PathBuf>,
    pub key: Option<String>,
    pub until: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Random: a path, a name or an origin can come round again.
    pub id: String,
    /// The user's; the directory's is shown without one.
    pub name: Option<String>,
    /// The main worktree, or the directory outside Git. None while only commands on
    /// other machines tell of the project.
    pub root: Option<PathBuf>,
    /// What those commands know it by; see [`key`].
    pub key: Option<String>,
    /// Device, inode and birth of its Git directory when it was last seen.
    pub ident: Option<String>,
    /// The same from before the user last said where it is. With another one now, they
    /// may have been mistaken.
    #[serde(default)]
    pub was: Option<String>,
    /// Where the disk it is on is mounted.
    pub mount: Option<PathBuf>,
    pub pinned: bool,
    pub archived: bool,
    pub first_at: i64,
    pub used_at: Option<i64>,
    /// When it was last seen at its place, once another repository is there.
    #[serde(default)]
    pub lost_at: Option<i64>,
    /// When the user last said where it is.
    #[serde(default)]
    pub moved_at: Option<i64>,
    /// Linked worktrees seen there, the last used first.
    pub worktrees: Vec<PathBuf>,
    pub former: Vec<Former>,
}

impl Entry {
    /// When its Git directory was made, if that is known.
    pub fn born(&self) -> Option<i64> {
        disk::born(self.ident.as_ref()?)
    }

    /// The name to show.
    pub fn shown(&self) -> String {
        let root = self.root.as_deref().and_then(Path::file_name);
        let key = self.key.as_deref().unwrap_or(&self.id);
        let name = self.name.clone();
        name.or_else(|| root.map(|n| n.to_string_lossy().into_owned()))
            // Without the hash that `remote::place` puts behind the name.
            .unwrap_or_else(|| key.rsplit_once('-').map_or(key, |(name, _)| name).into())
    }

    /// Id, name and place, to tell it from others of its name.
    fn label(&self) -> String {
        let root = self.root.as_deref().unwrap_or(Path::new("not seen here"));
        format!("{} {} ({})", self.id, self.shown(), root.display())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct File {
    schema: u32,
    /// When the records of runs were last looked through.
    read_at: i64,
    /// Until when a run may have come and gone unseen, as old records are pruned.
    gap: Option<i64>,
    projects: Vec<Entry>,
    /// Whose each run is, by its id, as long as its record is kept. Its directory tells
    /// that only until it is removed or something else is there.
    #[serde(default)]
    runs: BTreeMap<String, Whose>,
}

/// The project of a run, and what kind of record it has: each kind is pruned by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Whose {
    project: String,
    action: Action,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    Here,
    Gone,
    /// Its disk is not mounted, or does not let anyone look.
    Unreachable,
    Unknown,
}

pub enum Change {
    Name(Option<String>),
    Pin(bool),
    Archive(bool),
    Move(PathBuf),
}

/// The projects as they are saved, with what the disks said while this was used: each
/// path is asked about once.
#[derive(Default)]
pub struct Registry {
    file: File,
    /// None for a path that got no answer.
    spots: Mutex<HashMap<PathBuf, Option<Found>>>,
    mounts: Mutex<HashMap<PathBuf, Option<bool>>>,
    /// Projects found that there was no room for.
    left_out: HashSet<PathBuf>,
    /// Directories of no known project that gave no answer.
    silent: HashSet<PathBuf>,
}

/// `path` is `root` or below it. Both are clean.
fn under(path: &Path, root: &Path) -> bool {
    let (path, root) = (path.as_os_str().as_encoded_bytes(), root.as_os_str());
    let root = root.as_encoded_bytes();
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest[0] == b'/' || root == b"/")
}

fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str() == b.as_os_str()
}

fn length(path: &Path) -> usize {
    path.as_os_str().len()
}

/// Where a remote job's project was, if its Git directory tells.
fn repository(job: &remote::Record) -> Option<PathBuf> {
    let git = Path::new(job.repository.as_deref()?);
    let named = git.is_absolute() && git.file_name().is_some_and(|n| n == ".git");
    named.then(|| git.parent().map(clean)).flatten()
}

fn file(store: &Store) -> PathBuf {
    store.cache().with_file_name("projects.json")
}

/// The projects as they were last saved.
pub fn load(store: &Store) -> Result<Registry> {
    #[derive(Deserialize)]
    struct Head {
        schema: u32,
    }
    let path = file(store);
    let failed = |why: String| {
        let text = format!("cannot read the projects in {}: {why}", path.display());
        Failure::new(FailureKind::Unknown, text)
    };
    let mut text = Vec::new();
    match fs::File::open(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Registry::default()),
        opened => opened.and_then(|f| f.take(LARGEST + 1).read_to_end(&mut text)),
    }
    .map_err(|e| failed(e.to_string()))?;
    if text.len() as u64 > LARGEST {
        return Err(failed(format!("it is larger than {LARGEST} bytes")));
    }
    let head: Head = serde_json::from_slice(&text).map_err(|e| failed(e.to_string()))?;
    if head.schema != SCHEMA {
        return Err(failed(format!(
            "it has schema {}, and this OMS reads {SCHEMA}; update OMS",
            head.schema
        )));
    }
    let file = serde_json::from_slice(&text).map_err(|e| failed(e.to_string()))?;
    Ok(Registry {
        file,
        ..Registry::default()
    })
}

fn turn(store: &Store) -> Result<fs::File> {
    store.hold("projects.lock", "is saving the projects; try again")
}

fn new_id(taken: &[Entry]) -> Result<String> {
    let mut random = fs::File::open("/dev/urandom")?;
    loop {
        let mut bytes = [0; 4];
        random.read_exact(&mut bytes)?;
        let id = format!("p{:08x}", u32::from_ne_bytes(bytes));
        if taken.iter().all(|e| e.id != id) {
            return Ok(id);
        }
    }
}

impl Registry {
    fn save(&mut self, store: &Store) -> Result<()> {
        self.file.schema = SCHEMA;
        let text = serde_json::to_vec(&self.file)
            .map_err(|e| Failure::new(FailureKind::Unknown, e.to_string()))?;
        write_atomic(&file(store), &text)
    }

    /// The same projects as saved by now, with the answers of the disks kept.
    fn again(self, store: &Store) -> Result<Self> {
        Ok(Self {
            file: load(store)?.file,
            ..self
        })
    }

    /// Asks the disks about paths, all at once: one that hangs holds up only what is on it.
    fn learn<'a>(&self, paths: impl IntoIterator<Item = &'a Path>) {
        let mut asked = HashSet::new();
        let mut new = Vec::new();
        for path in paths {
            if !lock(&self.spots).contains_key(path) && asked.insert(path) {
                new.push(path.to_path_buf());
            }
        }
        if new.is_empty() {
            return;
        }
        let mut found = ask(new.clone(), look, PATIENCE);
        let found = new.into_iter().map(|p| {
            let answer = found.remove(&p);
            (p, answer)
        });
        lock(&self.spots).extend(found);
    }

    fn learn_roots(&self) {
        self.learn(self.file.projects.iter().filter_map(|e| e.root.as_deref()));
    }

    fn spot(&self, path: &Path) -> Option<Found> {
        self.learn([path]);
        lock(&self.spots).get(path).cloned().flatten()
    }

    fn there(&self, path: &Path) -> Option<Arc<Spot>> {
        match path.is_absolute().then(|| self.spot(path)).flatten() {
            Some(Found::There(spot)) => Some(spot),
            _ => None,
        }
    }

    /// Whether a look at `path` comes back.
    pub(super) fn answers(&self, path: &Path) -> bool {
        path.is_absolute() && self.spot(path).is_some()
    }

    /// The entry with the longest place it had not left by `at` that holds `path`, and that
    /// place. Of two that were at one place, the first to leave had it then.
    fn before(&self, path: &Path, at: i64) -> Option<(usize, &Path)> {
        let all = self.file.projects.iter().enumerate();
        let left = all.flat_map(|(i, e)| e.former.iter().map(move |f| (i, f)));
        let left = left.filter(|(_, f)| at < f.until);
        left.filter_map(|(i, f)| Some((i, f.root.as_deref()?, f.until)))
            .filter(|(_, root, _)| under(path, root))
            .max_by_key(|(_, root, until)| (length(root), Reverse(*until)))
            .map(|(i, root, _)| (i, root))
    }

    /// The same with the places where the projects are now, and their worktrees.
    fn covering(&self, path: &Path, at: i64) -> Option<(usize, &Path)> {
        let all = self.file.projects.iter().enumerate();
        let places = all.flat_map(|(i, e)| {
            let trees = e.worktrees.iter().map(move |w| (i, w.as_path(), false));
            trees.chain(e.root.iter().map(move |r| (i, r.as_path(), true)))
        });
        let now = places
            .filter(|(_, place, _)| under(path, place))
            .max_by_key(|(_, place, root)| (length(place), *root))
            .map(|(i, place, _)| (i, place));
        // A worktree inside its project was made after the one before had left.
        let whole = |(i, place): (usize, &Path)| {
            let root = self.file.projects[i].root.as_deref();
            length(root.filter(|r| under(place, r)).unwrap_or(place))
        };
        match (self.before(path, at), now) {
            (Some(before), Some(now)) if whole(now) > length(before.1) => Some(now),
            (before, now) => before.or(now),
        }
    }

    fn at_root(&self, root: &Path) -> Option<usize> {
        let at = |e: &Entry| e.root.as_deref().is_some_and(|r| same(r, root));
        self.file
            .projects
            .iter()
            .position(at)
            .map(|i| self.holder(i))
    }

    /// The project of a repository. Where Git keeps its directory apart, a linked worktree
    /// leads there and not to the main one.
    fn at_spot(&self, spot: &Spot) -> Option<usize> {
        self.at_root(&spot.root).or_else(|| {
            let git = spot.git.as_deref()?;
            if !same(git, &spot.root) {
                return self.at_root(git);
            }
            let mut roots = self.file.projects.iter().map(|e| e.root.as_deref());
            let its = |r: &Path| self.there(r).is_some_and(|s| s.git.as_deref() == Some(git));
            let i = roots.position(|r| r.is_some_and(its));
            i.map(|i| self.holder(i))
        })
    }

    /// The entry that stands for the place of this one: of several, the one the user put
    /// there last, else the first there was. The others are kept whole and come back when
    /// it goes elsewhere.
    fn holder(&self, i: usize) -> usize {
        let all = &self.file.projects;
        let Some(root) = all[i].root.as_deref() else {
            return i;
        };
        let here = (0..all.len()).filter(|&j| {
            let other = all[j].root.as_deref();
            other.is_some_and(|r| same(r, root))
        });
        here.min_by_key(|&j| {
            let e = &all[j];
            (Reverse(e.moved_at), e.first_at, e.former.is_empty())
        })
        .unwrap_or(i)
    }

    /// Which project a directory belonged to at a time.
    fn own(&self, path: &Path, at: i64) -> Option<usize> {
        if !path.is_absolute() {
            return None;
        }
        let path = clean(path);
        let Some(spot) = self.there(&path) else {
            return self.covering(&path, at).map(|(i, _)| self.holder(i));
        };
        let tree = || spot.worktree.as_deref().unwrap_or(&spot.root);
        let top = if under(&path, &spot.root) {
            &spot.root
        } else {
            tree()
        };
        // A repository around a place that was left has nothing to do with it. Neither has
        // what a link at such a place leads to.
        let before = self.before(&path, at);
        let before = before.filter(|(_, root)| under(root, top) || !under(&path, top));
        if let Some((i, _)) = before {
            return Some(self.holder(i));
        }
        self.at_spot(&spot).or_else(|| {
            // Its main worktree has moved, and Git does not know yet.
            let mine = |e: &Entry| e.worktrees.iter().any(|w| same(w, &spot.root));
            let stray = spot.gitfile && spot.worktree.is_none();
            let i = self.file.projects.iter().position(mine);
            i.filter(|_| stray).map(|i| self.holder(i))
        })
    }

    /// The same for a session or a goal, which keeps the path it began with when the
    /// project moves.
    fn own_label(&self, path: &Path, at: i64) -> Option<usize> {
        let own = self.own(path, at);
        let path = clean(path);
        if self.there(&path).is_some() {
            return own;
        }
        let known = self
            .covering(&path, at)
            .map_or(0, |(_, place)| length(place));
        let ever = self.before(&path, i64::MIN);
        let ever = ever.filter(|(_, place)| length(place) > known);
        ever.map(|(i, _)| self.holder(i)).or(own)
    }

    /// The project of a remote job, by the key it was started under, or else by where it
    /// was started.
    fn own_job(&self, job: &remote::Record, at: i64) -> Option<usize> {
        let root = repository(job);
        let all = || self.file.projects.iter().enumerate();
        let by = |key: bool| {
            let fits = |r: Option<&Path>, k: Option<&str>| match key {
                true => k == Some(&*job.place),
                false => r.is_some() && r == root.as_deref(),
            };
            let left = all().flat_map(|(i, e)| e.former.iter().map(move |f| (i, f)));
            // As for a directory: who left first had it then.
            left.filter(|(_, f)| at < f.until && fits(f.root.as_deref(), f.key.as_deref()))
                .min_by_key(|(_, f)| f.until)
                .map(|(i, _)| i)
                .or_else(|| {
                    let mut all = all();
                    let now = all.find(|(_, e)| fits(e.root.as_deref(), e.key.as_deref()));
                    now.map(|(i, _)| i)
                })
        };
        by(true).or_else(|| by(false)).map(|i| self.holder(i))
    }

    /// The project a run was found to be of.
    fn kept(&self, run: &str) -> Option<usize> {
        let id = &self.file.runs.get(run)?.project;
        let i = self.file.projects.iter().position(|e| e.id == *id);
        i.map(|i| self.holder(i))
    }

    fn own_run(&self, run: &RunRecord) -> Option<usize> {
        self.kept(&run.id).or_else(|| match &run.remote {
            Some(job) => self.own_job(job, run.created_at),
            None => self.own(Path::new(&run.cwd), run.created_at),
        })
    }

    /// The project that `path` belonged to at a time.
    pub fn owner(&self, path: &Path, at: i64) -> Option<&Entry> {
        self.own(path, at).map(|i| &self.file.projects[i])
    }

    /// The same for a goal, by the directory that it was set in.
    pub fn owner_of_goal(&self, path: &Path, at: i64) -> Option<&Entry> {
        self.own_label(path, at).map(|i| &self.file.projects[i])
    }

    /// The project of a run.
    pub fn of(&self, run: &RunRecord) -> Option<&Entry> {
        self.own_run(run).map(|i| &self.file.projects[i])
    }

    /// How [`gather`] names an entry: by its root, or by the key of its remote jobs.
    fn name(&self, i: usize) -> PathBuf {
        let e = &self.file.projects[i];
        let key = || e.key.as_ref().unwrap_or(&e.id).into();
        e.root.clone().unwrap_or_else(key)
    }

    pub(super) fn group(&self, path: &Path, at: i64) -> PathBuf {
        let own = self.own_label(path, at);
        own.map_or_else(|| path.to_path_buf(), |i| self.name(i))
    }

    pub(super) fn home(&self, run: &RunRecord) -> Option<Place> {
        let own = self.name(self.own_run(run)?);
        let spot = run
            .remote
            .is_none()
            .then(|| self.there(&clean(Path::new(&run.cwd))));
        Some((own, spot.flatten().and_then(|s| s.worktree.clone())))
    }

    /// The projects to show, without those that another one stands for.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        let all = self.file.projects.iter().enumerate();
        all.filter(|(i, _)| self.holder(*i) == *i).map(|(_, e)| e)
    }

    /// Whether the project is there now, and whether that is another one by now.
    pub fn presence(&self, e: &Entry) -> (Presence, bool) {
        let Some(root) = e.root.as_deref() else {
            return (Presence::Unknown, false);
        };
        let gone = match self.spot(root) {
            Some(Found::There(spot)) => return (Presence::Here, spot.replaces(e.ident.as_deref())),
            Some(Found::Refused) => Presence::Unreachable,
            None => Presence::Unknown,
            Some(Found::Missing) => match e.mount.as_deref().map(|m| self.mounted(m)) {
                Some(Some(true)) => Presence::Gone,
                Some(Some(false)) => Presence::Unreachable,
                _ => Presence::Unknown,
            },
        };
        (gone, false)
    }

    fn mounted(&self, mount: &Path) -> Option<bool> {
        if mount == Path::new("/") {
            return Some(true);
        }
        if let Some(known) = lock(&self.mounts).get(mount) {
            return *known;
        }
        let found = ask(vec![mount.to_path_buf()], mounted, PATIENCE).remove(mount);
        lock(&self.mounts).insert(mount.to_path_buf(), found);
        found
    }

    /// A project by its id, by a path (which starts with `/`, `.` or `~`) or by its name.
    pub fn find(&self, which: &str, cwd: &Path) -> Result<&Entry> {
        let all = &self.file.projects;
        if let Some(i) = all.iter().position(|e| e.id == which) {
            return Ok(&all[self.holder(i)]);
        }
        let unknown = || {
            let text = format!("no project `{which}`; `oms projects list --all` shows them");
            Failure::invalid(text)
        };
        if which.starts_with(['/', '.', '~']) {
            let path = clean(&cwd.join(expand(Path::new(which))));
            let found = match self.there(&path) {
                Some(_) => self.own(&path, i64::MAX),
                // Not a directory above it: that is another project than the one meant.
                None => self
                    .covering(&path, i64::MIN)
                    .filter(|(_, root)| same(root, &path))
                    .map(|(i, _)| self.holder(i)),
            };
            return found.map(|i| &all[i]).ok_or_else(unknown);
        }
        let named: Vec<_> = self.entries().filter(|e| e.shown() == which).collect();
        match named[..] {
            [] => Err(unknown()),
            [one] => Ok(one),
            _ => {
                let all: Vec<_> = named.iter().map(|e| e.label()).collect();
                let text = format!("several projects are named `{which}`; give the id of one: ");
                Err(Failure::invalid(text + &all.join(", ")))
            }
        }
    }

    /// How many projects were found that there is no room for.
    pub fn left_out(&self) -> usize {
        self.left_out.len()
    }

    /// How many directories gave no answer, so that nobody knows of a project there.
    pub fn unanswered(&self) -> usize {
        self.silent.len()
    }

    /// When the project may have been used last, as far as anyone can tell.
    fn last_possible(&self, e: &Entry) -> Option<i64> {
        e.used_at.max(self.file.gap)
    }
}

/// `~` as a shell has it, for a path that no shell saw.
fn expand(path: &Path) -> PathBuf {
    match (path.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => Path::new(&home).join(rest),
        _ => path.to_path_buf(),
    }
}

/// A sign that a project was used.
struct Seen {
    /// The run that tells it.
    run: Option<(String, Action)>,
    path: PathBuf,
    job: Option<Box<remote::Record>>,
    /// The checkout a run found itself in; its directory may be gone by now.
    root: Option<PathBuf>,
    /// Keeps the path of a project that moved.
    label: bool,
    /// Tells of a project only while its directory is there.
    session: bool,
    at: i64,
    used: i64,
}

impl Seen {
    /// All that a disk is asked about because of it.
    fn asks(&self) -> impl Iterator<Item = PathBuf> {
        let path = self.job.is_none().then(|| self.path.clone());
        let far = self.job.as_deref().and_then(repository);
        let root = self.root.as_deref().map(clean);
        [path, far, root].into_iter().flatten()
    }
}

/// Everything OMS keeps that names a directory, and when the records of runs were last
/// written, those of agents and of commands.
fn evidence(store: &Store, sessions: &[Session], now: i64) -> Result<(Vec<Seen>, [Vec<i64>; 2])> {
    let mut all = Vec::new();
    let mut saved = [Vec::new(), Vec::new()];
    for mut run in store.list()? {
        orphaned(&mut run);
        let live = run.status.is_live() && run.status != crate::types::RunStatus::Orphaned;
        if run.remote.is_none() {
            let at = written(store, &run.id).unwrap_or(now);
            saved[usize::from(run.action == Action::Job)].push(at);
        }
        let used = match &run.remote {
            Some(job) if run.status.is_live() => job.seen_at,
            None if live => now,
            _ => run.finished_at.unwrap_or(run.created_at),
        };
        all.push(Seen {
            run: Some((run.id, run.action)),
            path: clean(Path::new(&run.cwd)),
            job: run.remote,
            root: run.root.map(PathBuf::from),
            label: false,
            session: false,
            at: run.created_at,
            used: used.max(run.created_at),
        });
    }
    let label = |path: &Path, at: i64, session: bool| Seen {
        run: None,
        path: clean(path),
        job: None,
        root: None,
        label: true,
        session,
        at,
        used: at,
    };
    all.extend(
        goal::all(store)
            .iter()
            .map(|(aim, at)| label(Path::new(&aim.cwd), *at, false)),
    );
    for list in super::changes(store, |_| true) {
        let turns = list.entries.iter();
        all.extend(turns.map(|e| Seen {
            label: false,
            ..label(&list.root, e.at, false)
        }));
    }
    all.extend(
        sessions
            .iter()
            .map(|s| label(Path::new(&s.directory), s.used_at, true)),
    );
    all.retain(|s| s.job.is_some() || s.path.is_absolute());
    Ok((all, saved))
}

/// Until when records can have been removed, if any can. The store keeps so many of the
/// last written of a kind; `lost`: some that were known are not there any more.
fn removed(saved: [Vec<i64>; 2], lost: [bool; 2]) -> Option<i64> {
    let cfg = Paths::from_env().and_then(|paths| Config::load(&paths));
    // Nobody knows how many while the settings cannot be read.
    let keep = cfg.map(|cfg| cfg.limits.keep_runs.max(1));
    let last = saved.into_iter().zip(lost).filter_map(|(mut saved, lost)| {
        saved.sort_unstable_by_key(|at| Reverse(*at));
        let oldest = keep.as_ref().ok().and_then(|keep| saved.get(keep - 1));
        let unsure = lost || keep.is_err();
        oldest.or(saved.last().filter(|_| unsure)).copied()
    });
    last.max()
}

/// Explicit registration never redirects a user to a parent checkout, restores an
/// archive, or evicts an older project to make room.
pub fn register(store: &Store, directory: &str, now: i64) -> Result<Entry> {
    let path = expand(Path::new(directory));
    if directory.len() > 4096
        || scrub::visible(directory, false) != directory
        || !path.is_absolute()
        || path.parent().is_none()
        || path == expand(Path::new("~"))
        || path
            .components()
            .any(|p| p == std::path::Component::ParentDir)
    {
        return Err(Failure::invalid(
            "Use an absolute project directory or ~/folder",
        ));
    }
    let registry = load(store)?;
    registry.learn_roots();
    let spot = registry
        .there(&path)
        .ok_or_else(|| Failure::invalid("Project directory not found or inaccessible"))?;
    if spot.real != path || spot.root != path || spot.ident.is_none() {
        return Err(Failure::invalid(
            "Use the actual project root, not a link, Git subfolder or linked worktree",
        ));
    }
    let _turn = turn(store)?;
    let mut registry = registry.again(store)?;
    if let Some(e) = registry.entries().find(|e| e.root.as_ref() == Some(&path)) {
        if e.archived {
            return Err(Failure::invalid(
                "Project is archived. Restore it under Archived too",
            ));
        }
        if registry.presence(e) != (Presence::Here, false) {
            return Err(Failure::invalid(
                "Project identity changed. Check the existing project first",
            ));
        }
        return Ok(e.clone());
    }
    if registry.file.projects.len() >= MOST || registry.own(&path, now).is_some() {
        return Err(Failure::invalid(
            "Project list full or directory already belongs to a project",
        ));
    }
    let seen = Seen {
        path: path.clone(),
        run: None,
        job: None,
        root: None,
        label: true,
        session: true,
        at: now,
        used: now,
    };
    let state = real(&store.cache().with_file_name(""));
    let i = registry
        .make(&state, &seen, &HashSet::new(), now)?
        .ok_or_else(|| Failure::invalid("Not a project directory"))?;
    let entry = registry.file.projects[i].clone();
    if entry.archived
        || entry.root.as_ref() != Some(&path)
        || registry.presence(&entry) != (Presence::Here, false)
    {
        return Err(Failure::invalid("Cannot confirm the project root"));
    }
    registry.save(store)?;
    Ok(entry)
}

/// The projects with what the records, goals, change lists and sessions tell of by now.
/// What is new is saved; a later use alone only once an hour.
pub fn discover(store: &Store, sessions: &[Session], now: i64) -> Result<Registry> {
    let registry = load(store)?;
    let (seen, written) = evidence(store, sessions, now)?;
    // Before the lock: other processes need not wait for a slow disk.
    let paths: Vec<_> = seen.iter().flat_map(Seen::asks).collect();
    let roots = registry
        .file
        .projects
        .iter()
        .filter_map(|e| e.root.as_ref());
    registry.learn(roots.chain(&paths).map(|p| &**p));
    let _turn = turn(store)?;
    let mut registry = registry.again(store)?;
    registry.learn_roots();
    let saved = registry.file.clone();
    registry.refresh(now);
    let there = seen.iter().filter_map(|s| s.run.as_ref());
    let there: HashSet<_> = there.map(|(id, _)| id.clone()).collect();
    let mut lost = [false; 2];
    registry.file.runs.retain(|id, whose| {
        // One that another process saw later than we looked is no lost one.
        let kept = there.contains(id) || store.dir(id).exists();
        if !kept && whose.action != Action::Remote {
            lost[usize::from(whose.action == Action::Job)] = true;
        }
        kept
    });
    registry.take(store, seen, now)?;
    let gap = removed(written, lost).filter(|at| *at > registry.file.read_at);
    registry.file.gap = registry.file.gap.max(gap);
    registry.file.read_at = now;
    if registry.file.differs(&saved) {
        registry.save(store)?;
    }
    Ok(registry)
}

impl File {
    /// Whether it is worth saving over `saved`.
    fn differs(&self, saved: &Self) -> bool {
        let used = |f: &Self| -> Vec<_> { f.projects.iter().map(|e| e.used_at).collect() };
        let rest = |f: &Self| {
            let mut f = f.clone();
            f.read_at = 0;
            f.projects.iter_mut().for_each(|e| e.used_at = None);
            f
        };
        let later =
            |now: Option<i64>, then: Option<i64>| now >= then.map_or(now, |t| Some(t + HOURLY));
        self.read_at >= saved.read_at + HOURLY
            || rest(self) != rest(saved)
            || used(self)
                .into_iter()
                .zip(used(saved))
                .any(|(now, then)| now != then && later(now, then))
    }
}

impl Registry {
    /// Brings what is known of each place up to date, and follows a link that was left
    /// where a project used to be.
    fn refresh(&mut self, now: i64) {
        for i in 0..self.file.projects.len() {
            let e = &self.file.projects[i];
            let Some((root, spot)) = e
                .root
                .clone()
                .and_then(|r| Some((r.clone(), self.there(&r)?)))
            else {
                continue;
            };
            let link = !same(&spot.real, &root) && same(&spot.real, &spot.root);
            let other = spot.replaces(e.ident.as_deref());
            // Never onto a project that would hide it, nor hiding another one: only the
            // user may ask for that.
            let taken = |o: &Entry| {
                let first = o.moved_at.is_some() || o.first_at < e.first_at;
                (first || other || e.ident.is_none()) && o.root.as_deref() == Some(&*spot.root)
            };
            let taken = link && self.file.projects.iter().any(taken);
            let last = self.file.read_at;
            let e = &mut self.file.projects[i];
            if link && !taken {
                e.move_to(&spot, Some(now));
            } else if other {
                e.lost_at.get_or_insert(last);
            } else if same(&spot.root, &root) {
                e.settle(&spot);
            }
        }
    }

    fn take(&mut self, store: &Store, mut seen: Vec<Seen>, now: i64) -> Result<()> {
        let state = real(&store.cache().with_file_name(""));
        // First what belongs to known projects, then what is there, then the shortest
        // path of what is gone: the rest may be below it.
        let mut new = Vec::new();
        let mut used = HashSet::new();
        let mut trees: HashMap<usize, BTreeMap<PathBuf, i64>> = HashMap::new();
        seen.sort_by_cached_key(|s| {
            let gone = s.job.is_none() && self.there(&s.path).is_none();
            // A remote job joins the project that is here, whose root says more than its key.
            (
                s.job.is_some(),
                gone,
                s.path.as_os_str().len(),
                s.path.clone(),
                s.at,
            )
        });
        for s in seen {
            match self.own_seen(&s) {
                Some(i) => {
                    self.count(&state, i, &s, &mut trees, &mut used, now);
                    self.keep(i, &s);
                }
                None => new.push(s),
            }
        }
        let mut made = HashSet::new();
        for s in new {
            let i = match self.own_seen(&s) {
                Some(i) => Some(i),
                None => self.make(&state, &s, &used, now)?.inspect(|i| {
                    made.insert(*i);
                }),
            };
            let Some(i) = i else { continue };
            self.count(&state, i, &s, &mut trees, &mut used, now);
            self.keep(i, &s);
            if made.contains(&i) {
                let e = &mut self.file.projects[i];
                e.first_at = e.first_at.min(s.at);
            }
        }
        for (i, seen) in trees {
            // A directory is a worktree of one project at a time.
            for (j, e) in self.file.projects.iter_mut().enumerate() {
                e.worktrees.retain(|w| i == j || !seen.contains_key(w));
            }
            let mut seen: Vec<_> = seen.into_iter().collect();
            seen.sort_by_key(|(_, at)| Reverse(*at));
            let all = &mut self.file.projects[i].worktrees;
            let old = std::mem::take(all);
            all.extend(seen.into_iter().map(|(w, _)| w));
            for w in old {
                if !all.contains(&w) {
                    all.push(w);
                }
            }
            all.truncate(WORKTREES);
        }
        Ok(())
    }

    /// Notes whose a run is, unless that is only the best guess for now: no disk told, or
    /// it ran where another repository has taken the place of the project.
    fn keep(&mut self, i: usize, s: &Seen) {
        let e = &self.file.projects[i];
        let sure = (s.job.is_some() || self.answers(&s.path)) && e.lost_at.is_none();
        let run = s.run.as_ref();
        if let Some((run, action)) = run.filter(|(run, _)| sure && self.kept(run).is_none()) {
            let (project, action) = (e.id.clone(), *action);
            let whose = Whose { project, action };
            self.file.runs.insert(run.clone(), whose);
        }
    }

    fn own_seen(&self, s: &Seen) -> Option<usize> {
        let kept = s.run.as_ref().and_then(|(run, _)| self.kept(run));
        kept.or_else(|| match &s.job {
            Some(job) => self.own_job(job, s.at),
            None if s.session && self.there(&s.path).is_none() => None,
            None if s.label => self.own_label(&s.path, s.at),
            None => self.own(&s.path, s.at),
        })
    }

    fn count(
        &mut self,
        state: &Path,
        i: usize,
        s: &Seen,
        trees: &mut HashMap<usize, BTreeMap<PathBuf, i64>>,
        used: &mut HashSet<usize>,
        now: i64,
    ) {
        used.insert(i);
        let spot = s.job.is_none().then(|| self.there(&s.path)).flatten();
        let apart = |s: &Spot| s.worktree.is_some() || s.gitfile;
        let spot = spot.filter(|s| apart(s) && self.at_spot(s) == Some(i));
        let e = &mut self.file.projects[i];
        // A clock that was ahead does not make a project used for ever.
        e.used_at = e.used_at.max(Some(s.used.min(now)));
        let Some(spot) = spot else { return };
        if e.root == spot.git && Some(&spot.root) != spot.git.as_ref() {
            // Only its Git directory was known until now.
            e.root = Some(spot.root.clone());
        }
        // OMS's own copies come and go with a run.
        if let Some(tree) = spot.worktree.as_ref().filter(|t| !under(t, state)) {
            let at = trees.entry(i).or_default().entry(tree.clone()).or_default();
            *at = s.used.max(*at);
        }
    }

    /// A project that nothing recorded belongs to yet; None for one that is not kept.
    fn make(
        &mut self,
        state: &Path,
        s: &Seen,
        used: &HashSet<usize>,
        now: i64,
    ) -> Result<Option<usize>> {
        let mut path = match &s.job {
            Some(job) => repository(job),
            None => Some(s.path.clone()),
        };
        // The checkout that a directory which is gone was in, where the run says it.
        if let (Some(root), Some(gone)) = (&s.root, &path)
            && under(gone, root)
            && self.there(gone).is_none()
        {
            path = Some(clean(root));
        }
        let found = path.as_ref().map(|p| self.spot(p));
        let spot = match &found {
            // Nobody could look: the next time will tell.
            Some(None) => {
                self.silent.extend(path);
                return Ok(None);
            }
            // Inside another repository since: the Git directory it had is gone.
            Some(Some(Found::There(spot))) => {
                let own = s.job.is_none() || Some(&spot.root) == path.as_ref();
                own.then_some(spot)
            }
            _ => None,
        };
        if let Some(root) = spot.map(|s| &s.root).or(path.as_ref()) {
            let gone = spot.is_none() && (s.session || under(root, &real(&std::env::temp_dir())));
            // OMS's own copies are nobody's project, and scratch work ends with its folder.
            if gone || under(root, state) {
                return Ok(None);
            }
        }
        if let Some(spot) = spot {
            if let Some(i) = self.at_spot(spot) {
                // It was in a part of a worktree that is gone, or the worktree is new.
                let trees = &mut self.file.projects[i].worktrees;
                if let Some(tree) = spot.worktree.as_ref().filter(|w| !trees.contains(w)) {
                    trees.insert(0, tree.clone());
                    trees.truncate(WORKTREES);
                }
                return Ok(Some(i));
            }
            let all = &mut self.file.projects;
            let known = |e: &Entry| e.root.is_none() && e.key.is_some() && e.key == spot.key;
            if let Some(i) = all.iter().position(known) {
                all[i].root = Some(spot.root.clone());
                all[i].settle(spot);
                return Ok(Some(i));
            }
        }
        let mut entry = Entry {
            id: new_id(&self.file.projects)?,
            name: None,
            root: spot.map(|s| s.root.clone()).or(path),
            key: s.job.as_ref().map(|j| j.place.clone()),
            ident: None,
            was: None,
            mount: None,
            pinned: false,
            archived: false,
            first_at: s.at.min(now),
            used_at: None,
            lost_at: None,
            moved_at: None,
            worktrees: spot.and_then(|s| s.worktree.clone()).into_iter().collect(),
            former: Vec::new(),
        };
        if let Some(spot) = spot {
            entry.settle(spot);
        }
        if let (Some(Some(Found::Missing)), Some(root)) = (&found, &entry.root) {
            entry.mount = disk::above(root);
        }
        if let Some(root) = &entry.root {
            // It has a repository of its own where a worktree of another used to be.
            let all = self.file.projects.iter_mut();
            all.for_each(|e| e.worktrees.retain(|w| w != root));
        }
        if self.file.projects.len() < MOST {
            self.file.projects.push(entry);
            return Ok(Some(self.file.projects.len() - 1));
        }
        let Some(i) = self.spare(used) else {
            let key = || PathBuf::from(entry.key.unwrap_or_default());
            self.left_out.insert(entry.root.unwrap_or_else(key));
            return Ok(None);
        };
        self.file.projects[i] = entry;
        Ok(Some(i))
    }

    /// The entry that is missed least: gone, with no record left and nothing the user
    /// said about it.
    fn spare(&self, used: &HashSet<usize>) -> Option<usize> {
        let all = self.file.projects.iter().enumerate();
        all.filter(|(i, e)| !used.contains(i) && !e.pinned && e.name.is_none())
            .filter(|(_, e)| self.presence(e).0 == Presence::Gone)
            .min_by_key(|(_, e)| e.used_at)
            .map(|(i, _)| i)
    }
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| clean(path))
}

impl Entry {
    /// What the disk says of the place it is at.
    fn settle(&mut self, spot: &Spot) {
        self.key = spot.key.clone().or(self.key.take());
        self.ident.clone_from(&spot.ident);
        self.mount.clone_from(&spot.mount);
        self.lost_at = None;
    }

    /// Whether what it is at is what it was before the user last said where it is.
    fn proven(&self) -> bool {
        let was = self.was.as_deref();
        was.is_none_or(|was| {
            self.ident
                .as_deref()
                .is_some_and(|now| disk::same(was, now))
        })
    }

    /// Goes to another place. What happened at the old one before `until` stays its own.
    fn move_to(&mut self, spot: &Spot, until: Option<i64>) {
        if let Some(until) = until {
            let (root, key) = (self.root.take(), self.key.take());
            self.former.insert(0, Former { root, key, until });
        }
        self.former.truncate(FORMER);
        self.root = Some(spot.root.clone());
        (self.key, self.was) = (None, None);
        self.settle(spot);
    }
}

/// What the user says about a project, and what else to tell them about it.
pub fn change(
    store: &Store,
    sessions: &[Session],
    which: &str,
    cwd: &Path,
    what: Change,
    now: i64,
) -> Result<(Entry, Vec<String>)> {
    if let Change::Name(Some(name)) = &what
        && (name.trim() != name
            || name.is_empty()
            || name.chars().count() > NAME
            || scrub::visible(name, false) != *name)
    {
        let text = format!("a name is one line of 1 to {NAME} characters, none of them hidden");
        return Err(Failure::invalid(text));
    }
    let registry = discover(store, sessions, now)?;
    let id = registry.find(which, cwd)?.id.clone();
    let to = match &what {
        Change::Move(dir) => {
            let dir = cwd.join(expand(dir));
            let dir = crate::directory(&dir.to_string_lossy())?;
            let spot = registry.there(&dir);
            Some(spot.ok_or_else(|| Failure::invalid(format!("cannot read {}", dir.display())))?)
        }
        _ => None,
    };
    let used: HashMap<_, _> = registry
        .file
        .projects
        .iter()
        .map(|e| (e.id.clone(), e.used_at))
        .collect();
    let _turn = turn(store)?;
    let mut registry = registry.again(store)?;
    for e in &mut registry.file.projects {
        e.used_at = e.used_at.max(used.get(&e.id).copied().flatten());
    }
    let i = registry.file.projects.iter().position(|e| e.id == id);
    let i = i.ok_or_else(|| Failure::invalid(format!("no project {id} any more")))?;
    let e = &mut registry.file.projects[i];
    let mut notes = Vec::new();
    match what {
        Change::Name(name) => e.name = name,
        Change::Pin(yes) => e.pinned = yes,
        Change::Archive(yes) => e.archived = yes,
        Change::Move(_) => {
            if let Some(to) = to {
                notes = registry.relink(store, i, &to, now)?;
            }
        }
    }
    registry.save(store)?;
    Ok((registry.file.projects.swap_remove(i), notes))
}

impl Registry {
    fn relink(&mut self, store: &Store, i: usize, to: &Spot, now: i64) -> Result<Vec<String>> {
        let e = &self.file.projects[i];
        let (id, from) = (e.id.clone(), e.root.clone());
        let (presence, replaced) = self.presence(e);
        let shown = |p: &Path| p.display().to_string();
        let beside = |root: Option<&Path>| -> Vec<&Entry> {
            let others = self
                .file
                .projects
                .iter()
                .filter(|o| o.id != id && root.is_some());
            others.filter(|o| o.root.as_deref() == root).collect()
        };
        let mut notes = Vec::new();
        if from.as_ref() == Some(&to.root) {
            if !replaced {
                return Err(Failure::invalid(format!(
                    "{id} is at {} already",
                    shown(&to.root)
                )));
            }
            self.file.projects[i].settle(to);
            self.file.projects[i].was = None;
            notes.push("what is there now counts as this project".into());
            return Ok(notes);
        }
        let mut until = Some(now);
        if let Some(from) = &from
            && let Some(spot) = self.there(from)
            && presence == Presence::Here
            && spot.real != to.root
        {
            let back = beside(Some(from));
            if replaced {
                // It came after it was made, and after this project was last seen here.
                let born = spot.born().filter(|_| same(&spot.root, from));
                let came = born.max(e.lost_at).map_or(now, |at| at.min(now));
                until = Some(came);
                notes.push(format!(
                    "{} is another project now. Runs that were seen there before it came stay \
                     with {id}; those of the last {} that were not seen before go to the other one",
                    shown(from),
                    ago(now - came)
                ));
            } else if !e.proven()
                && (!back.is_empty() || e.moved_at.is_some_and(|at| e.used_at <= Some(at)))
            {
                // It never was there: the last relink is put right.
                until = None;
            } else {
                return Err(Failure::invalid(format!(
                    "{id} is still there, at {}; a copy is a project of its own",
                    shown(from)
                )));
            }
        }
        notes.extend(
            beside(from.as_deref())
                .iter()
                .map(|o| format!("{} is listed again", o.label())),
        );
        // What was done after a move and before the user told of it goes along.
        let along: HashSet<_> = beside(from.as_deref())
            .iter()
            .map(|o| o.id.clone())
            .filter(|_| until.is_some() && e.proven())
            .collect();
        let behind = beside(Some(&to.root));
        notes.extend(behind.iter().map(|o| {
            format!(
                "{} is kept, but not listed while {id} is there; relink {id} elsewhere to bring it back",
                o.label()
            )
        }));
        // The user's word counts, also within the second of the last one.
        let last = behind.iter().filter_map(|o| o.moved_at).max();
        let moved = last.map_or(now, |at| now.max(at + 1));
        notes.push(
            "not moved with it: notes, change history, schedules, \
             [projects.NAME] settings and copies on machines"
                .into(),
        );
        let all = &mut self.file.runs;
        if let (None, Some(since)) = (until, e.moved_at) {
            // What was done there meanwhile is of whom that place is.
            for run in store.matching(|r| r.created_at >= since)? {
                if all.get(&run.id).is_some_and(|whose| whose.project == id) {
                    all.remove(&run.id);
                }
            }
        }
        let whose = all.values_mut().map(|whose| &mut whose.project);
        let whose = whose.filter(|whose| along.contains(*whose));
        whose.for_each(|whose| whose.clone_from(&id));
        let e = &mut self.file.projects[i];
        let was = if until.is_some() {
            e.ident.take()
        } else {
            e.was.take()
        };
        e.move_to(to, until);
        (e.was, e.moved_at) = (was, Some(moved));
        Ok(notes)
    }
}

/// A project as a list shows it.
#[derive(Debug, Serialize)]
pub struct Row {
    pub id: String,
    pub name: String,
    pub root: Option<PathBuf>,
    pub presence: Presence,
    /// Another repository is at its place.
    pub replaced: bool,
    pub pinned: bool,
    pub archived: bool,
    pub first_at: i64,
    pub used_at: Option<i64>,
    /// It may have been used until then: older runs of it may be pruned.
    pub last_possible_use: Option<i64>,
    /// Linked worktrees known.
    pub linked: usize,
    /// What wants a decision: undecided patches of any age, paused goals and open questions.
    pub waiting: u32,
    /// What went on within a week, if anything.
    pub now: Option<Project>,
}

/// Where a goal waits for the user to go on, and since when it was left alone.
fn paused(store: &Store, now: i64) -> impl Iterator<Item = (PathBuf, i64)> {
    let all = goal::all(store).into_iter();
    all.filter(move |(aim, at)| aim.state == State::Paused && now - at < ABANDONED)
        .map(|(aim, at)| (aim.cwd.into(), at))
}

/// All projects, those the user pinned first, then those with something to decide.
pub fn board(
    store: &Store,
    registry: &Registry,
    cwd: &str,
    sessions: Vec<Session>,
    now: i64,
) -> Vec<Row> {
    registry.learn_roots();
    let active = gather(store, cwd, sessions, now, &BTreeSet::new(), Some(registry));
    let mut active: HashMap<_, _> = active.into_iter().map(|p| (p.root.clone(), p)).collect();
    let mut waiting: HashMap<usize, u32> = HashMap::new();
    let decides = |r: &RunRecord| wants(r, now).is_some_and(|(priority, ..)| priority == DECISION);
    for run in store.matching(decides).unwrap_or_default() {
        if let Some(i) = registry.own_run(&run) {
            *waiting.entry(i).or_default() += 1;
        }
    }
    for (cwd, at) in paused(store, now) {
        if let Some(i) = registry.own_label(&cwd, at) {
            *waiting.entry(i).or_default() += 1;
        }
    }
    let all = registry.file.projects.iter().enumerate();
    let mut rows: Vec<_> = all
        .filter(|(i, _)| registry.holder(*i) == *i)
        .map(|(i, e)| {
            let (presence, replaced) = registry.presence(e);
            Row {
                id: e.id.clone(),
                name: e.shown(),
                root: e.root.clone(),
                presence,
                replaced,
                pinned: e.pinned,
                archived: e.archived,
                first_at: e.first_at,
                used_at: e.used_at,
                last_possible_use: registry.last_possible(e),
                linked: e.worktrees.len(),
                waiting: waiting.get(&i).copied().unwrap_or(0),
                now: active.remove(&registry.name(i).display().to_string()),
            }
        })
        .collect();
    let has =
        |r: &Row, what: fn(&Counts) -> u32| r.now.as_ref().is_some_and(|p| what(&p.counts) > 0);
    rows.sort_by_key(|r| {
        Reverse((
            r.pinned,
            r.waiting > 0,
            has(r, |c| c.running + c.waiting),
            has(r, |c| c.failed + c.commands_failed),
            r.used_at,
        ))
    });
    rows
}

/// Something for the user to decide or look at: ids, states and times, never a task,
/// path, command or what a worker said.
#[derive(Debug, Serialize)]
pub struct Waiting {
    /// None when it belongs to no project that is kept.
    pub project_id: Option<String>,
    pub project: String,
    pub kind: &'static str,
    /// None for a goal.
    pub run: Option<String>,
    pub next: &'static str,
    /// The kind of its failure, where one is known.
    pub why: Option<Value>,
    pub at: i64,
    pub line: String,
}

/// What waits for the user, in every project: the most urgent and then the newest first,
/// with how many there are in all, and how many of those want a decision.
pub fn inbox(store: &Store, registry: &Registry, now: i64) -> (Vec<Waiting>, usize, usize) {
    let line = |next: &str, at: i64| format!("{next} · {}", ago(now - at));
    let mut all = Vec::new();
    let web = super::web(store);
    let of_projects = |run: &RunRecord| !Path::new(&run.cwd).starts_with(&web);
    for run in store.matching(of_projects).unwrap_or_default() {
        let Some(run) = settled(store, run) else {
            continue;
        };
        let quiet = || away(store, &run, recent(&run, now));
        let Some((priority, kind, next)) = wants(&run, now).or_else(quiet) else {
            continue;
        };
        // Since when it is so, not how old the run is: the same as long as it stays so, and
        // another one when it comes again.
        let since = match kind {
            "connection_lost" => lost(store, &run),
            "orphaned" | "usage_reset" => written(store, &run.id),
            _ => run.finished_at,
        };
        let at = since.unwrap_or(run.created_at);
        let own = registry.of(&run);
        let elsewhere = || {
            let name = Path::new(&run.cwd).file_name();
            name.map_or_else(|| "-".into(), |n| n.to_string_lossy().into_owned())
        };
        all.push((
            priority,
            Waiting {
                project_id: own.map(|e| e.id.clone()),
                project: own.map_or_else(elsewhere, Entry::shown),
                kind,
                line: format!("{} · {}", line(next, at), run.id),
                why: why(&run),
                run: Some(run.id),
                next,
                at,
            },
        ));
    }
    let next = "resume or stop the goal";
    for (cwd, at) in paused(store, now) {
        let own = registry.owner_of_goal(&cwd, at);
        let name = cwd.file_name().unwrap_or(cwd.as_os_str()).to_string_lossy();
        all.push((
            DECISION,
            Waiting {
                project_id: own.map(|e| e.id.clone()),
                project: own.map_or_else(|| name.into_owned(), Entry::shown),
                kind: "goal_paused",
                run: None,
                next,
                why: None,
                at,
                line: line(next, at),
            },
        ));
    }
    all.sort_by_key(|(priority, w)| (*priority, Reverse(w.at)));
    let total = all.len();
    let decisions = all.iter().filter(|(p, _)| *p == DECISION).count();
    let shown = all.into_iter().take(INBOX).map(|(_, w)| w).collect();
    (shown, total, decisions)
}

/// The priority of what waits for a yes or no. All after it only tells what happened.
const DECISION: u8 = 1;

fn recent(run: &RunRecord, now: i64) -> bool {
    run.finished_at.is_some_and(|at| at >= now - DAY)
}

/// What a run wants of the user by its record alone, the priority first.
fn wants(run: &RunRecord, now: i64) -> Option<(u8, &'static str, &'static str)> {
    let recent = recent(run, now);
    let urgent = matter(run, recent).filter(|(priority, ..)| *priority <= 3);
    urgent.or_else(|| asks(run, recent))
}

/// The run with its owner looked at. One that is gone may have written its end since the record
/// was read: a run is an orphan only where it says that it goes on after that, too.
fn settled(store: &Store, mut run: RunRecord) -> Option<RunRecord> {
    let was = run.status;
    orphaned(&mut run);
    if run.status != was {
        run = store.load(&run.id).ok()?;
        orphaned(&mut run);
    }
    Some(run)
}

/// When the record of a run was last written.
fn written(store: &Store, id: &str) -> Option<i64> {
    let file = fs::metadata(store.dir(id).join("run.json")).ok()?;
    file.modified().ok().map(seconds)
}

/// What failed, by the kind that OMS gave it: a name of ours and none of the worker's words.
fn why(run: &RunRecord) -> Option<Value> {
    if !failed(run.status) {
        return None;
    }
    let cause = run.failure_cause.as_ref();
    let cause = cause.and_then(|c| serde_json::to_value(c.cause).ok());
    cause.or_else(|| serde_json::to_value(run.error.as_ref()?.kind).ok())
}

/// A run that nobody works on any more, or one that ended with a question to the user.
fn asks(run: &RunRecord, recent: bool) -> Option<(u8, &'static str, &'static str)> {
    if run.status == RunStatus::Orphaned {
        return Some((
            2,
            "orphaned",
            "open Pi or run `oms agents`, which settles it",
        ));
    }
    let question = run.notes.as_ref()?.question.as_ref()?;
    let open = question.needs_user && question.answered_by.is_none() && !run.decided();
    (open && recent).then_some((DECISION, "question", "answer it in Pi"))
}

/// Since when the machine of a live job lets nobody in. When the job was last seen says nothing
/// of that: a try to reach it in vain counts there too.
fn lost(store: &Store, run: &RunRecord) -> Option<i64> {
    let job = run.remote.as_deref().filter(|_| run.status.is_live())?;
    let last = machines::last(store, &job.machine)?;
    let shut = matches!(
        last.state,
        machines::State::Unreachable | machines::State::LoginRequired
    );
    // One from before the job began was over then.
    (shut && last.at > job.started_at).then(|| last.since.unwrap_or(last.at))
}

/// What only a remote job can need: its results are not all here, or its machine lets nobody
/// in now. That says nothing about the job.
fn away(store: &Store, run: &RunRecord, recent: bool) -> Option<(u8, &'static str, &'static str)> {
    let job = run.remote.as_deref()?;
    if run.status.is_live() {
        let next = "its state is as last seen; check the machine";
        return lost(store, run).map(|_| (3, "connection_lost", next));
    }
    let owed = recent && !job.results.is_empty() && remote::collection(store, job).is_none();
    owed.then_some((3, "collection_partial", "check collected files"))
}

/// The runs of a project, newest first, from the one after `before`.
pub fn runs(
    store: &Store,
    registry: &Registry,
    id: &str,
    before: Option<(i64, String)>,
    limit: usize,
) -> Result<Vec<RunRecord>> {
    runs_where(store, registry, id, before, limit, |_| true)
}

/// As `runs`, only the agents that the session with exactly this label asked for:
/// its commands, here and on other computers, are none.
pub fn session_runs(
    store: &Store,
    registry: &Registry,
    id: &str,
    session: &str,
    before: Option<(i64, String)>,
    limit: usize,
) -> Result<Vec<RunRecord>> {
    runs_where(store, registry, id, before, limit, |r| {
        r.session.as_deref() == Some(session) && !matches!(r.action, Action::Job | Action::Remote)
    })
}

/// `keep` is asked before the project of a run, which may take a look at its disk.
fn runs_where(
    store: &Store,
    registry: &Registry,
    id: &str,
    before: Option<(i64, String)>,
    limit: usize,
    keep: impl Fn(&RunRecord) -> bool,
) -> Result<Vec<RunRecord>> {
    let id = &registry.find(id, Path::new("/"))?.id;
    let older = |r: &RunRecord| {
        before
            .as_ref()
            .is_none_or(|(at, id)| (r.created_at, &r.id) < (*at, id))
    };
    let own = |r: &RunRecord| registry.of(r).is_some_and(|e| e.id == *id);
    let mut runs = store.page(limit, |r| older(r) && keep(r) && own(r))?;
    runs.iter_mut().for_each(orphaned);
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Mode;
    use serde_json::json;
    use std::{os::unix::fs::MetadataExt, time::Instant};

    /// A directory of its own for a test, gone with it.
    struct Top(PathBuf);
    impl Top {
        fn new(name: &str) -> Self {
            let top =
                std::env::temp_dir().join(format!("oms-projects-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&top);
            fs::create_dir_all(&top).unwrap();
            Self(top.canonicalize().unwrap())
        }
        fn repo(&self, name: &str) -> PathBuf {
            let dir = self.0.join(name);
            fs::create_dir_all(dir.join(".git")).unwrap();
            fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
            dir
        }
    }
    impl Drop for Top {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn entry(id: &str, root: &Path, first_at: i64) -> Entry {
        Entry {
            id: id.into(),
            name: None,
            root: Some(root.into()),
            key: None,
            ident: None,
            was: None,
            mount: Some("/".into()),
            pinned: false,
            archived: false,
            first_at,
            used_at: Some(first_at),
            lost_at: None,
            moved_at: None,
            worktrees: Vec::new(),
            former: Vec::new(),
        }
    }

    fn left(root: &Path, until: i64) -> Former {
        Former {
            root: Some(root.into()),
            key: None,
            until,
        }
    }

    fn registry(projects: Vec<Entry>) -> Registry {
        Registry {
            file: File {
                schema: SCHEMA,
                projects,
                ..File::default()
            },
            ..Registry::default()
        }
    }

    /// What a run has of a remote job of the project `far`.
    fn job(progress: &str, seen: i64, results: &[&str]) -> impl Fn(&mut RunRecord) + use<> {
        let progress = match progress.strip_prefix("ended") {
            Some(code) => json!({"state": "ended", "code": code.parse::<i32>().unwrap()}),
            None => json!({"state": progress}),
        };
        let job = json!({"machine": "lab", "project": "far",
            "place": "far-01234567", "command": "SECRET", "started_at": 1, "seen_at": seen,
            "progress": progress, "head": null, "changed": 0, "commit": null,
            "changed_there": 0, "directory": null, "computer": null, "slurm": null,
            "results": results});
        move |r| {
            let mut job = job.clone();
            job["id"] = r.id.clone().into();
            r.remote = Some(serde_json::from_value(job).unwrap());
            r.cwd = "far".into();
        }
    }

    #[test]
    fn a_path_belongs_to_who_was_there_then() {
        let top = Top::new("owner");
        let (outer, new, tree) = (top.repo("w"), top.repo("new"), top.0.join("w/tree"));
        // Left at 100 by `a` and at 200 by `b`; `c` is there now.
        let shared = top.repo("w/shared");
        let mut a = entry("a", &new, 10);
        a.former = vec![left(&shared, 100), left(&top.0.join("w/gone"), 100)];
        a.worktrees = vec![tree.clone()];
        let mut b = entry("b", &top.0.join("b"), 20);
        b.former = vec![left(&shared, 200)];
        let all = registry(vec![entry("o", &outer, 1), a, b, entry("c", &shared, 200)]);
        for (path, at, id) in [
            (&*shared, 99, Some("a")),
            (&shared.join("deep/er"), 99, Some("a")),
            (&shared, 100, Some("b")),
            (&shared, 200, Some("c")),
            (&shared.join("x/.."), 200, Some("c")),
            // Gone, and the repository around it is there.
            (&top.0.join("w/gone/src"), 99, Some("a")),
            (&top.0.join("w/gone/src"), 100, Some("o")),
            (&tree.join("src"), 500, Some("a")),
            (&top.0.join("w/other"), 500, Some("o")),
            // A name that only starts like it.
            (&top.0.join("b-side"), 500, None),
            (&top.0.join("b/x"), 500, Some("b")),
            (Path::new("w"), 500, None),
        ] {
            let own = all.owner(path, at).map(|e| &*e.id);
            assert_eq!(own, id, "{path:?} at {at}");
        }
        // A worktree inside is no older than the repository it is in, there or not.
        let (here, git) = (shared.join("wt"), shared.join(".git/worktrees/wt"));
        fs::create_dir_all(&git).unwrap();
        fs::create_dir(&here).unwrap();
        fs::write(git.join("gitdir"), here.join(".git").to_str().unwrap()).unwrap();
        fs::write(here.join(".git"), format!("gitdir: {}", git.display())).unwrap();
        let mut a = entry("a", &new, 10);
        a.former = vec![left(&shared, 100)];
        let mut c = entry("c", &shared, 100);
        c.worktrees = vec![here.clone(), shared.join("removed")];
        let all = registry(vec![a, c]);
        for tree in &all.file.projects[1].worktrees {
            assert_eq!(all.owner(tree, 99).unwrap().id, "a", "{tree:?}");
            assert_eq!(all.owner(tree, 100).unwrap().id, "c", "{tree:?}");
        }
        // The key of a remote job tells the path alone, so the time counts there too.
        let mut a = entry("a", &new, 10);
        a.former = vec![left(&shared, 100)];
        a.former[0].key = Some("far-01234567".into());
        let mut c = entry("c", &shared, 100);
        c.key.clone_from(&a.former[0].key);
        let all = registry(vec![c, a]);
        for (at, id) in [(99, "a"), (100, "c")] {
            let mut run = RunRecord::new(
                "m1".into(),
                Action::Remote,
                Mode::Write,
                "t".into(),
                "far".into(),
            );
            run.created_at = at;
            job("ended0", 1, &[])(&mut run);
            assert_eq!(all.of(&run).unwrap().id, id);
        }
        // Of two at one place the first there was counts, unless the user put one there.
        let mut late = entry("late", &new, 11);
        let two = |late: &Entry| registry(vec![late.clone(), entry("first", &new, 10)]);
        assert_eq!(two(&late).owner(&new, 500).unwrap().id, "first");
        assert_eq!(two(&late).find("late", &new).unwrap().id, "first");
        late.moved_at = Some(12);
        assert_eq!(two(&late).owner(&new, 500).unwrap().id, "late");
        assert_eq!(two(&late).entries().count(), 1);
    }

    #[test]
    fn who_is_replaced_was_there_until_last_seen_or_until_the_other_was_made() {
        let top = Top::new("replaced");
        let store = Store::open(&top.0.join("state")).unwrap();
        let (old, new) = (top.repo("old"), top.repo("new"));
        let mut a = entry("a", &old, 1);
        a.ident = Some("1:1".into());
        let Some(born) = registry(vec![]).there(&old).unwrap().born() else {
            return; // This file system does not tell.
        };
        for (lost, until) in [
            (None, born),
            (Some(born - 9), born),
            (Some(born + 9), born + 9),
        ] {
            a.lost_at = lost;
            let mut all = registry(vec![a.clone()]);
            let to = all.there(&new).unwrap();
            all.relink(&store, 0, &to, born + 99).unwrap();
            let e = &all.file.projects[0];
            assert_eq!((e.former[0].until, e.lost_at), (until, None));
        }
    }

    #[test]
    fn a_missing_directory_is_gone_only_while_its_disk_is_there() {
        let top = Top::new("presence");
        let here = top.repo("here");
        let mut all = vec![entry("here", &here, 1), entry("gone", &top.0.join("x"), 1)];
        // Nothing is mounted there any more.
        let mut away = entry("away", &top.0.join("x/y"), 1);
        away.mount = Some(top.0.clone());
        let mut unsure = away.clone();
        unsure.mount = None;
        let mut far = away.clone();
        far.root = None;
        // A file in the way is no answer from a broken disk.
        fs::write(top.0.join("file"), "").unwrap();
        all.extend([away, unsure, far, entry("file", &top.0.join("file/x"), 1)]);
        let known = registry(all);
        let seen: Vec<_> = known
            .file
            .projects
            .iter()
            .map(|e| known.presence(e))
            .collect();
        use Presence::*;
        let expected = [Here, Gone, Unreachable, Unknown, Unknown, Gone];
        assert_eq!(seen, expected.map(|p| (p, false)));
        // Only another Git directory makes it another project, not another number of the
        // device after a restart.
        let inode = |p: &Path| fs::metadata(p).unwrap().ino();
        for (ident, replaced) in [
            (format!("1:{}", inode(&here.join(".git"))), false),
            (format!("1:{}", inode(&here)), false),
            (format!("1:{}", inode(&top.0)), true),
            // A new directory gets the number of a removed one.
            (format!("1:{}:5", inode(&here.join(".git"))), true),
        ] {
            let mut e = entry("here", &here, 1);
            e.ident = Some(ident);
            assert_eq!(known.presence(&e), (Here, replaced));
        }
    }

    #[test]
    fn a_disk_that_hangs_costs_only_its_own_answers() {
        let patience = Duration::from_millis(500);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        let touched = Arc::new(Mutex::new(Vec::new()));
        let touch = {
            let (held, touched) = (held.clone(), touched.clone());
            move |path: &Path| {
                lock(&touched).push(path.to_path_buf());
                if path.starts_with("/home/u/hangs") {
                    let _ = lock(&held).recv();
                }
            }
        };
        let paths = |all: &[&str]| all.iter().map(PathBuf::from).collect::<Vec<_>>();
        // It hangs above the first two, and the others are in the same directory as it.
        let all = paths(&["/home/u/hangs/a", "/home/u/hangs/b/c", "/home/u/x", "/y"]);
        let first = disk::ask_by(all.clone(), touch.clone(), |_| (), patience);
        assert_eq!(first.len(), 2);
        assert!(all[2..].iter().all(|p| first.contains_key(p)));
        // It is not asked again, and nobody waits for it.
        let begun = Instant::now();
        assert_eq!(
            disk::ask_by(all.clone(), touch.clone(), |_| (), patience).len(),
            2
        );
        assert!(begun.elapsed() < patience, "{:?}", begun.elapsed());
        let hung = |p: &&PathBuf| p.starts_with("/home/u/hangs");
        assert_eq!(lock(&touched).iter().filter(hung).count(), 1);
        // Until it answers.
        drop(release);
        let until = Instant::now() + Duration::from_secs(10);
        while disk::ask_by(all.clone(), touch.clone(), |_| (), patience).len() < 4 {
            assert!(Instant::now() < until, "still left alone");
        }
        // One that is only slow gives all its answers, though not within the time of one.
        let slow = |_: &Path| std::thread::sleep(Duration::from_millis(20));
        let many: Vec<_> = (0..40)
            .map(|i| Path::new("/slow").join(i.to_string()))
            .collect();
        assert_eq!(disk::ask_by(many, |_| (), slow, patience).len(), 40);
    }

    #[test]
    fn a_session_counts_only_where_its_directory_is_and_a_live_run_until_now() {
        let top = Top::new("sessions");
        let store = Store::open(&top.0.join("state")).unwrap();
        let session = |dir: &Path, used_at: i64| Session {
            name: "s".into(),
            directory: dir.display().to_string(),
            terminals: 1,
            used_at,
        };
        let (moved, old) = (top.repo("moved"), Path::new("/nowhere-oms/old"));
        let mut a = entry("a", &moved, 10);
        a.former = vec![left(old, 500)];
        registry(vec![a]).save(&store).unwrap();
        let open = [
            session(Path::new("/nowhere-oms/x"), 900),
            session(old, 950),
            session(&top.repo("used"), 800),
        ];
        let known = discover(&store, &open, 1000).unwrap();
        let used: Vec<_> = known.entries().map(|e| (e.shown(), e.used_at)).collect();
        assert_eq!(
            used,
            [("moved".into(), Some(10)), ("used".into(), Some(800))]
        );
        // It is shown with its project all the same.
        let rows = board(&store, &known, "/", open.to_vec(), 1000);
        let row = rows.iter().find(|r| r.id == "a").unwrap();
        assert_eq!(row.now.as_ref().unwrap().sessions.len(), 1);

        let cwd = moved.display().to_string();
        let mut run = RunRecord::new("r1".into(), Action::Job, Mode::Write, "t".into(), cwd);
        (run.status, run.created_at) = (RunStatus::Running, 20);
        run.owner = crate::process::identify(std::process::id() as i32);
        store.make_dir("r1").unwrap();
        store.save(&run).unwrap();
        let known = discover(&store, &[], 1000).unwrap();
        assert_eq!(known.find("a", old).unwrap().used_at, Some(1000));

        // Where no disk answers, nobody says that there is no project, nor whose a run is.
        let mut known = registry(vec![entry("outer", &top.0, 1)]);
        let (dumb, below) = (Path::new("/dumb"), moved.join("sub"));
        lock(&known.spots).extend([(dumb.into(), None), (below.clone(), None)]);
        let mut seen = evidence(&store, &[], 1000).unwrap().0;
        assert_eq!(seen.len(), 1);
        let mut other = evidence(&store, &[], 1000).unwrap().0;
        (seen[0].path, other[0].path) = (dumb.into(), below);
        seen.extend(other);
        known.take(&store, seen, 1000).unwrap();
        assert_eq!((known.unanswered(), known.file.projects.len()), (1, 1));
        assert!(known.file.runs.is_empty());
    }

    #[test]
    fn a_full_registry_makes_room_only_from_what_nobody_misses() {
        let top = Top::new("full");
        let store = Store::open(&top.0.join("state")).unwrap();
        let gone = |i: usize| Path::new("/nowhere-oms").join(i.to_string());
        let mut all: Vec<_> = (0..MOST)
            .map(|i| entry(&format!("p{i}"), &gone(i), 100 + i as i64))
            .collect();
        all[0].pinned = true;
        all[1].name = Some("mine".into());
        all[2].root = Some(top.repo("here"));
        // The fourth still has a run.
        let run = |id: &str, dir: &Path, at: i64| {
            let (task, cwd) = ("t".into(), dir.display().to_string());
            let mut r = RunRecord::new(id.into(), Action::Ask, Mode::ReadOnly, task, cwd);
            (r.status, r.created_at) = (RunStatus::Succeeded, at);
            store.make_dir(id).unwrap();
            store.save(&r).unwrap();
        };
        run("r1", &gone(3), 50);
        let new = top.repo("new");
        run("r2", &new, 5000);
        registry(all).save(&store).unwrap();
        let known = discover(&store, &[], 6000).unwrap();
        let has = |id: &str| known.file.projects.iter().any(|e| e.id == id);
        assert_eq!((known.file.projects.len(), known.left_out()), (MOST, 0));
        assert!((0..4).all(|i| has(&format!("p{i}"))) && !has("p4") && has("p5"));
        assert!(known.owner(&new, 6000).is_some());
        // With none to spare the new one is left out, and that is said.
        run("r3", &new, 5001);
        let mut all = known.file.projects.clone();
        all.retain(|e| e.root.as_ref() != Some(&new));
        all.push(entry("p4", &gone(4), 1));
        all.iter_mut().for_each(|e| e.pinned = true);
        registry(all).save(&store).unwrap();
        let known = discover(&store, &[], 6000).unwrap();
        assert_eq!((known.file.projects.len(), known.left_out()), (MOST, 1));
        assert!(known.owner(&new, 6000).is_none());
    }

    #[test]
    fn the_inbox_names_what_waits_and_nothing_of_the_work() {
        let top = Top::new("inbox");
        let store = Store::open(&top.0.join("state")).unwrap();
        let (repo, now) = (top.repo("repo"), crate::now());
        let mut serial = 0;
        let mut run =
            |ago: i64, status: RunStatus, action: Action, with: &dyn Fn(&mut RunRecord)| {
                serial += 1;
                let cwd = repo.join("SECRET").display().to_string();
                let id = format!("r{serial}");
                let mut r = RunRecord::new(id.clone(), action, Mode::Write, "SECRET".into(), cwd);
                (r.status, r.created_at) = (status, now - ago);
                r.finished_at = (!status.is_live()).then_some(now - ago);
                with(&mut r);
                store.make_dir(&id).unwrap();
                store.save(&r).unwrap();
            };
        let patch = |r: &mut RunRecord| r.patch = Some("SECRET".into());
        use RunStatus::*;
        run(40 * DAY, Succeeded, Action::Delegate, &patch);
        run(30, Succeeded, Action::Delegate, &|r| {
            patch(r);
            r.verified = Some(
                serde_json::from_value(json!({
                "command": "SECRET", "passed": false, "exit_code": 1, "tail": "SECRET"}))
                .unwrap(),
            );
        });
        run(30, Succeeded, Action::Delegate, &|r| {
            patch(r);
            r.applied_at = Some(now);
        });
        run(90, Failed, Action::Ask, &|_| ());
        run(80, Failed, Action::Job, &|_| ());
        run(70, TimedOut, Action::Ask, &|_| ());
        run(60, Interrupted, Action::Ask, &|_| ());
        run(2 * DAY, Failed, Action::Ask, &|_| ());
        // Of this process, so that it is no orphan.
        let owner = crate::process::identify(std::process::id() as i32);
        run(50, Waiting, Action::Ask, &|r| {
            (r.resume_at, r.owner) = (Some(now + 9), owner.clone())
        });
        run(50, Running, Action::Ask, &|r| r.owner.clone_from(&owner));
        // Unknown stays unknown: nothing says that its connection is lost.
        run(
            45,
            Starting,
            Action::Remote,
            &job("unknown", now - DAY, &[]),
        );
        run(44, Starting, Action::Remote, &job("unknown", now - 9, &[]));
        run(
            43,
            Succeeded,
            Action::Remote,
            &job("ended0", now, &["out/*"]),
        );
        run(42, Succeeded, Action::Remote, &job("ended0", now, &[]));
        run(41, Failed, Action::Remote, &job("ended1", now, &["out/*"]));
        run(40, Running, Action::Ask, &|_| ());
        let asking = |answered: Option<&str>| {
            serde_json::from_value(json!({"question":
                {"id": "q", "text": "SECRET", "needs_user": true, "answered_by": answered}}))
            .unwrap()
        };
        run(39, Succeeded, Action::Ask, &|r| {
            r.notes = Some(asking(None))
        });
        run(38, Succeeded, Action::Ask, &|r| {
            r.notes = Some(asking(Some("r1")))
        });
        run(37, Failed, Action::Ask, &|r| {
            r.error = Some(Failure::new(FailureKind::QuotaExhausted, "SECRET"))
        });
        run(36, Starting, Action::Remote, &|r| {
            job("running", now - 9, &[])(r);
            r.remote.as_mut().unwrap().machine = "shut".into();
        });
        let shut =
            json!({"at": now - 5, "state": "unreachable", "detail": "SECRET", "since": now - 7});
        fs::write(store.machines().join("shut"), shut.to_string()).unwrap();
        let goal = json!({"cwd": repo, "state": "paused", "until": null, "objective": "SECRET",
            "id": "g", "ci": false, "items": [], "turns": 0, "max_turns": 9, "tokens": 0,
            "idle": 0, "same": 0, "check_secs": 1, "checks": [], "started_at": 1});
        fs::write(store.cache().join("goal-1"), goal.to_string()).unwrap();
        let known = discover(&store, &[], now).unwrap();
        let (all, total, decisions) = inbox(&store, &known, now);
        let seen: Vec<_> = all
            .iter()
            .map(|w| (w.kind, w.run.as_deref().unwrap_or("-")))
            .collect();
        assert_eq!(
            seen,
            [
                ("goal_paused", "-"),
                ("verification_failed", "r2"),
                ("question", "r17"),
                ("patch_review", "r1"),
                ("orphaned", "r16"),
                ("agent_failed", "r19"),
                ("command_failed", "r15"),
                ("interrupted", "r7"),
                ("timed_out", "r6"),
                ("command_failed", "r5"),
                ("agent_failed", "r4"),
                ("usage_reset", "r9"),
                ("connection_lost", "r20"),
                ("collection_partial", "r13"),
            ]
        );
        assert_eq!((total, decisions), (all.len(), 4));
        let why = all.iter().find(|w| w.run.as_deref() == Some("r19"));
        assert_eq!(why.unwrap().why, Some(json!("quota_exhausted")));
        // As old as what they tell: the records were written just now.
        let at = |kind: &str| all.iter().find(|w| w.kind == kind).unwrap().at;
        assert_eq!(at("connection_lost"), now - 7);
        assert!(at("orphaned") >= now && at("usage_reset") >= now);
        let own = &known.owner(&repo, now).unwrap().id;
        assert!(
            all.iter()
                .all(|w| (w.project == "repo") == (w.project_id.as_ref() == Some(own)))
        );
        assert_eq!(
            all.iter()
                .filter(|w| w.project == "far" && w.project_id.is_some())
                .count(),
            3
        );
        assert!(!serde_json::to_string(&all).unwrap().contains("SECRET"));
        let rows = board(&store, &known, "/", Vec::new(), now);
        // The same four, by project: one meaning in the list and in the inbox.
        assert_eq!((rows.len(), rows[0].waiting), (2, 4));
        assert!(!serde_json::to_string(&rows).unwrap().contains("SECRET"));
    }

    #[test]
    fn each_loss_of_a_connection_is_one_item() {
        use machines::State::{Available, LoginRequired, Unknown, Unreachable};
        let top = Top::new("lost");
        let store = Store::open(&top.0.join("state")).unwrap();
        let now = crate::now();
        let known = registry(Vec::new());
        let (task, cwd) = ("t".into(), top.0.display().to_string());
        let mut run = RunRecord::new("m1".into(), Action::Remote, Mode::Write, task, cwd);
        // It was seen last when it was asked for in vain, as whoever follows it notes that.
        job("running", now + 5, &[])(&mut run);
        (run.status, run.created_at) = (RunStatus::Running, now - DAY);
        store.make_dir("m1").unwrap();
        store.save(&run).unwrap();
        let lost = || {
            let all = inbox(&store, &known, now).0;
            let all = all.iter().filter(|w| w.kind == "connection_lost");
            all.map(|w| w.at).collect::<Vec<_>>()
        };
        let met = |state| machines::met(&store, "lab", state, None);
        assert!(lost().is_empty());
        // One that an OMS from before noted, without its beginning.
        let old = json!({"at": now - 50, "state": "unreachable", "detail": null});
        fs::write(store.machines().join("lab"), old.to_string()).unwrap();
        assert_eq!(lost(), [now - 50]);
        for state in [Unreachable, Unknown, LoginRequired] {
            met(state);
            assert_eq!(
                lost(),
                if state == Unknown {
                    vec![]
                } else {
                    vec![now - 50]
                }
            );
        }
        met(Available);
        assert!(lost().is_empty());
        met(Unreachable);
        assert!(lost()[0] >= now);
        // One that was over before the job began.
        job("running", now, &[])(&mut run);
        run.remote.as_mut().unwrap().started_at = crate::now() + 1;
        store.save(&run).unwrap();
        assert!(lost().is_empty());
    }

    #[test]
    fn a_run_that_ended_while_the_records_were_read_is_no_orphan() {
        let top = Top::new("settled");
        let store = Store::open(&top.0.join("state")).unwrap();
        let mut run = RunRecord::new(
            "r1".into(),
            Action::Ask,
            Mode::ReadOnly,
            "t".into(),
            "/".into(),
        );
        run.status = RunStatus::Running;
        store.make_dir("r1").unwrap();
        store.save(&run).unwrap();
        let read = |run: &RunRecord| settled(&store, run.clone()).map(|run| run.status);
        assert_eq!(read(&run), Some(RunStatus::Orphaned));
        let mut ended = run.clone();
        ended.status = RunStatus::Succeeded;
        store.save(&ended).unwrap();
        assert_eq!(read(&run), Some(RunStatus::Succeeded));
        fs::remove_dir_all(store.dir("r1")).unwrap();
        assert_eq!(read(&run), None);
    }
}
