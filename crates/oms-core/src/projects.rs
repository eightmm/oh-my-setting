//! What goes on in each project of this user, for a view across them: counts, states
//! and run ids only, never a task or what a run said. It reads files and nothing else,
//! no Git, no SSH and no model, so it can be asked for often.
use crate::{
    bench,
    goal::{self, State},
    remote,
    runs::orphaned,
    store::Store,
    types::{Action, Failure, Result as CoreResult, RunRecord, RunStatus},
    workspace,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

pub mod registry;
use registry::Registry;

/// Runs older than this are not read: the view is of what goes on now.
pub const WEEK: i64 = 7 * 86_400;
/// Ended runs and changes count this long.
pub const DAY: i64 = 86_400;
/// Run ids given with each count, the newest first.
const IDS: usize = 3;
/// Only enrich the first few rows after ranking, regardless of project count.
const BENCH_TOP: usize = 5;
/// How long the place of a directory is kept: a new repository or worktree shows within it.
const KEEP_FOR: Duration = Duration::from_secs(60);
/// Places kept at most; beyond that the old ones go.
const KNOWN_MOST: usize = 1024;
/// What of a `.git` file is read: its first line names the gitdir.
const GITFILE: u64 = 4096;
/// A paused goal nobody touched this long no longer waits for the user.
const ABANDONED: i64 = 2 * DAY;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub running: u32,
    pub waiting: u32,
    /// Agents that ended within a day: failed, timed out or interrupted.
    pub failed: u32,
    /// Commands that did, here or on another machine: a test that fails is no failed agent.
    pub commands_failed: u32,
    /// Succeeded within a day.
    pub done: u32,
    /// Write runs whose patch waits for the user's decision.
    pub patches: u32,
}

impl Counts {
    pub fn add(&mut self, more: &Counts) {
        self.running += more.running;
        self.waiting += more.waiting;
        self.failed += more.failed;
        self.commands_failed += more.commands_failed;
        self.done += more.done;
        self.patches += more.patches;
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Ids {
    /// Running or waiting.
    pub live: Vec<String>,
    pub failed: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Goals {
    pub active: u32,
    pub paused: u32,
    /// When the first paused one goes on by itself, if it does.
    pub until: Option<i64>,
}

/// A terminal session of OMS, as `oms sessions` gives it.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub name: String,
    pub directory: String,
    pub terminals: u32,
    pub used_at: i64,
}

#[derive(Debug, Serialize)]
pub struct Attention {
    pub priority: u8,
    pub id: String,
    pub at: i64,
    pub next: &'static str,
    pub line: String,
}

/// What about a run may need the user: how urgent it is, its kind, and what to do.
/// The view of each project and the inbox tell it the same way.
fn matter(run: &RunRecord, recent: bool) -> Option<(u8, &'static str, &'static str)> {
    Some(if waits(run) {
        if run.verified.as_ref().is_some_and(|v| !v.passed) {
            (1, "verification_failed", "inspect failed verification")
        } else {
            (1, "patch_review", "review patch")
        }
    } else if recent && failed(run.status) {
        let kind = match (run.status, run.action) {
            (RunStatus::TimedOut, _) => "timed_out",
            (RunStatus::Interrupted, _) => "interrupted",
            (_, Action::Job | Action::Remote) => "command_failed",
            _ => "agent_failed",
        };
        if run.patch.is_some() {
            (2, kind, "inspect partial patch")
        } else {
            (2, kind, "inspect failure")
        }
    } else if run.status == RunStatus::Waiting && run.resume_at.is_some() {
        (3, "usage_reset", "check usage reset")
    } else if run.status.is_live() {
        if run.remote.is_some() {
            (4, "live", "check remote job")
        } else {
            (4, "live", "view progress")
        }
    } else if recent && run.remote.as_ref().is_some_and(|r| !r.results.is_empty()) {
        (5, "collected", "check collected files")
    } else {
        return None;
    })
}

/// Decisions only. Never copy task text, paths, commands or worker output
/// into another project's summary. Keep the most urgent rows as we scan.
fn observe(g: &mut Gathered, run: &RunRecord, recent: bool, now: i64) {
    let Some((priority, _, next)) = matter(run, recent) else {
        return;
    };
    let at = run.finished_at.unwrap_or(run.created_at);
    g.actions.push(Attention {
        priority,
        id: run.id.clone(),
        at,
        next,
        line: format!("{} · {} · {}", next, ago(now - at), run.id),
    });
    rank(&mut g.actions);
}

fn rank(actions: &mut Vec<Attention>) {
    actions.sort_by_key(|a| (a.priority, a.at));
    actions.truncate(10);
}

#[derive(Debug, Serialize)]
pub struct Project {
    /// The main worktree, or the directory outside Git; the [`key`] of a remote job's
    /// project that is not seen here.
    pub root: String,
    pub name: String,
    pub current: bool,
    /// A patch, or a goal paused within two days, waits for the user.
    pub needs_you: bool,
    /// Of the project and its worktrees together.
    pub counts: Counts,
    pub ids: Ids,
    pub goals: Goals,
    pub sessions: Vec<Session>,
    pub changed_at: Option<i64>,
    /// Changes recorded within a day.
    pub changes: u32,
    /// All of it in one line, for the Hub and the terminal.
    pub summary: String,
    pub actions: Vec<Attention>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<workspace::Overview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout_error: Option<String>,
    /// Linked worktrees with runs, for the summary.
    #[serde(skip)]
    worktrees: u32,
    #[serde(skip)]
    active_at: i64,
}

/// A project's main worktree, and the linked worktree a directory is in, if any.
pub type Place = (PathBuf, Option<PathBuf>);
type Known = HashMap<PathBuf, (Place, Instant)>;

/// Where a directory belongs: the project's main worktree, and the linked worktree
/// it is in, if it is in one. Read from `.git` and the worktree entry's `gitdir`
/// alone, and kept a minute. A path that is not absolute, as a remote job's project
/// name, is no directory here.
pub fn place(cwd: &Path) -> Place {
    if !cwd.is_absolute() {
        return (cwd.to_path_buf(), None);
    }
    let cwd = clean(cwd);
    static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
    let lock = || KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((found, at)) = lock().get_or_insert_default().get(&cwd)
        && at.elapsed() < KEEP_FOR
    {
        return found.clone();
    }
    // Not under the lock: a disk that does not answer would hold up every other look.
    let found = find(&cwd);
    let mut known = lock();
    let known = known.get_or_insert_default();
    if known.len() >= KNOWN_MOST {
        known.retain(|_, (_, at)| at.elapsed() < KEEP_FOR);
        if known.len() >= KNOWN_MOST {
            known.clear();
        }
    }
    known.insert(cwd, (found.clone(), Instant::now()));
    found
}

/// Paths for a command in this checkout, not another worktree of the same project.
/// No directory is created by opening a session or asking for a command.
pub fn output_paths(cwd: &Path) -> [(&'static str, PathBuf); 2] {
    let (main, linked) = find(cwd);
    let root = linked.unwrap_or(main);
    let artifacts = root.join("artifacts");
    [("OMS_PROJECT_ROOT", root), ("OMS_ARTIFACTS", artifacts)]
}

fn find(cwd: &Path) -> Place {
    for dir in cwd.ancestors() {
        let git = dir.join(".git");
        // Followed, so a linked `.git` directory is one.
        let Ok(meta) = fs::metadata(&git) else {
            continue;
        };
        if meta.is_dir() {
            // An empty `.git` left behind is no repository, as Git sees it too.
            if git.join("HEAD").exists() {
                return (dir.to_path_buf(), None);
            }
            continue;
        }
        let own = (dir.to_path_buf(), None);
        let Some(text) = marker(&git, &meta) else {
            return own;
        };
        let Some(line) = text.strip_prefix("gitdir: ") else {
            return own;
        };
        // A linked worktree says `gitdir: <common>/worktrees/<name>`, and that is there;
        // a submodule points elsewhere and is a project of its own.
        let target = dir.join(line.trim());
        let common = target
            .parent()
            .filter(|p| p.file_name().is_some_and(|n| n == "worktrees"))
            .and_then(Path::parent);
        let Some(common) = common.filter(|_| target.is_dir()) else {
            return own;
        };
        // A copied or stale claim must not join a different project's history.
        // Git's relative backlinks are relative to the administrative directory.
        let back = target.join("gitdir");
        let Some(line) = fs::metadata(&back).ok().and_then(|m| marker(&back, &m)) else {
            return own;
        };
        let Ok(here) = fs::canonicalize(dir) else {
            return own;
        };
        if fs::canonicalize(target.join(line)).ok() != Some(here.join(".git")) {
            return own;
        }
        let main = match common.file_name() {
            Some(name) if name == ".git" => common.parent().unwrap_or(common),
            _ => common,
        };
        return (clean(main), Some(dir.to_path_buf()));
    }
    (cwd.to_path_buf(), None)
}

/// Never open a FIFO or mistake a truncated path for the whole marker.
fn marker(path: &Path, meta: &fs::Metadata) -> Option<String> {
    if !meta.is_file() || meta.len() > GITFILE {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(GITFILE + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= GITFILE && text.lines().count() == 1)
        .then(|| text.trim_end_matches(['\r', '\n']).to_owned())
}

/// `a/b/../c` as `a/c`, without asking the file system.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Where `oms web` asks about all projects: that is the work of none and waits for nobody.
/// A copy for a worker, beside it, is of its project.
fn web(store: &Store) -> PathBuf {
    let dir = store.cache().with_file_name("web");
    dir.canonicalize().unwrap_or_else(|_| clean(&dir))
}

/// The project a run belongs to; a remote job's is known by its [`key`] alone.
fn home(run: &RunRecord) -> Place {
    match &run.remote {
        Some(job) => (PathBuf::from(&job.place), None),
        None => place(Path::new(&run.cwd)),
    }
}

/// Git's directory of a project, from its root and without asking Git.
fn common(root: &Path) -> Option<PathBuf> {
    let git = root.join(".git");
    let common = match fs::metadata(&git) {
        // A submodule's, for one, is elsewhere.
        Ok(meta) if meta.is_file() => root.join(marker(&git, &meta)?.strip_prefix("gitdir: ")?),
        Ok(_) => git,
        // A bare repository.
        Err(_) => root.to_path_buf(),
    };
    common.canonicalize().ok()
}

/// What `remote::place` makes of a project: the key of its remote jobs and benchmark
/// records.
pub(crate) fn key(root: &Path) -> Option<String> {
    if !root.is_absolute() {
        return None;
    }
    let common = common(root)?;
    let named = match common.file_name()?.to_str()? {
        ".git" => common.parent()?,
        _ => &common,
    };
    Some(remote::place(named.file_name()?.to_str()?, &common))
}

/// Keeps the runs of the project that holds `cwd`, its worktrees' and its remote
/// jobs' too.
pub fn keep(cwd: &str, runs: &mut Vec<RunRecord>) {
    let root = place(Path::new(cwd)).0;
    let key = key(&root).map(PathBuf::from);
    runs.retain(|r| {
        let home = home(r).0;
        home == root || Some(home) == key
    });
}

#[derive(Deserialize)]
struct Changes {
    root: PathBuf,
    entries: Vec<At>,
}

#[derive(Deserialize)]
struct At {
    at: i64,
}

#[derive(Default)]
struct Gathered {
    actions: Vec<Attention>,
    /// Of a remote job's project, whose root is not known.
    name: Option<String>,
    counts: Counts,
    worktrees: BTreeSet<PathBuf>,
    ids: Ids,
    goals: Goals,
    /// Paused goals touched within [`ABANDONED`].
    waiting: u32,
    sessions: Vec<Session>,
    changed_at: Option<i64>,
    changes: u32,
    active_at: i64,
}

/// Every project with something in the last week, or a session; those that wait
/// for the user first, then the most recently active.
pub fn overview(store: &Store, cwd: &str, sessions: Vec<Session>, now: i64) -> Vec<Project> {
    gather(store, cwd, sessions, now, &BTreeSet::new(), None)
}

// Use the same filesystem identity for the selection and its evidence. A
// missing selection stays a separate row rather than joining its parent.
fn checkout(path: &Path, selection: bool) -> PathBuf {
    let real = path.canonicalize();
    if selection && !real.as_ref().is_ok_and(|p| p.is_dir()) {
        return real.unwrap_or_else(|_| clean(path));
    }
    // Evidence can outlive its subdirectory. Find the owning checkout
    // through an existing ancestor, including a symlink to a worktree.
    let (main, linked) = find(real.as_deref().unwrap_or(path));
    let root = linked.unwrap_or(main);
    if real.is_ok() {
        root
    } else {
        root.canonicalize().unwrap_or_else(|_| clean(&root))
    }
}

/// A request-scoped set. Git is queried only for explicitly linked checkouts.
/// Separate a linked worktree's evidence from its main checkout in this view.
pub async fn linked(
    store: &Store,
    cwd: &str,
    sessions: Vec<Session>,
    paths: &[PathBuf],
) -> CoreResult<Vec<Project>> {
    if paths.is_empty() || paths.len() > 7 {
        return Err(Failure::invalid("link one to seven additional directories"));
    }
    let here = Path::new(cwd);
    let mut roots = BTreeSet::new();
    for path in std::iter::once(here).chain(paths.iter().map(PathBuf::as_path)) {
        roots.insert(checkout(&here.join(path), true));
    }
    let work = store.clone();
    let cwd = cwd.to_string();
    let mut all =
        crate::blocking(move || Ok(gather(&work, &cwd, sessions, crate::now(), &roots, None)))
            .await?;
    for p in &mut all {
        match workspace::overview(Path::new(&p.root)).await {
            Ok(state) if state.name.is_some() => p.checkout = Some(state),
            Ok(_) => p.checkout_error = Some("not a Git checkout".into()),
            Err(e) => p.checkout_error = Some(e.message),
        }
    }
    Ok(all)
}

/// With a registry, all that is of one of its projects comes together, also from before
/// that project moved.
fn gather(
    store: &Store,
    cwd: &str,
    sessions: Vec<Session>,
    now: i64,
    roots: &BTreeSet<PathBuf>,
    registry: Option<&Registry>,
) -> Vec<Project> {
    let separate = !roots.is_empty();
    let scope = |path: &Path, at: i64| {
        if let Some(registry) = registry {
            registry.group(path, at)
        } else if separate && path.is_absolute() {
            checkout(path, false)
        } else {
            place(path).0
        }
    };
    let mut all: BTreeMap<PathBuf, Gathered> = roots
        .iter()
        .map(|r| (r.clone(), Gathered::default()))
        .collect();
    let web = web(store);
    for mut run in store.recent(now - WEEK) {
        if Path::new(&run.cwd).starts_with(&web) {
            continue;
        }
        orphaned(&mut run);
        let (root, worktree) = match run.remote.as_deref() {
            _ if let Some(registry) = registry => match registry.home(&run) {
                Some(home) => home,
                None => continue,
            },
            Some(job) if separate => (
                PathBuf::from(job.checkout_place.as_ref().unwrap_or(&job.place)),
                None,
            ),
            None if separate => (scope(Path::new(&run.cwd), run.created_at), None),
            _ => home(&run),
        };
        let g = all.entry(root).or_default();
        g.name = run.remote.as_ref().map(|job| job.project.clone());
        g.active_at = g.active_at.max(run.finished_at.unwrap_or(run.created_at));
        let recent = run.finished_at.is_some_and(|at| at >= now - DAY);
        count(&mut g.counts, &run, recent);
        observe(g, &run, recent, now);
        g.worktrees.extend(worktree);
        let ids = if run.status.is_live() {
            Some(&mut g.ids.live)
        } else if recent && failed(run.status) {
            Some(&mut g.ids.failed)
        } else {
            None
        };
        if let Some(ids) = ids.filter(|ids| ids.len() < IDS) {
            ids.push(run.id.clone());
        }
    }
    for (aim, touched) in goal::all(store) {
        let g = all.entry(scope(Path::new(&aim.cwd), touched)).or_default();
        match aim.state {
            State::Active => g.goals.active += 1,
            State::Paused => {
                g.goals.paused += 1;
                g.waiting += u32::from(now - touched < ABANDONED);
                g.goals.until = match (g.goals.until, aim.until) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
            }
            State::Met | State::Stopped => {}
        }
    }
    for session in sessions {
        let g = all
            .entry(scope(Path::new(&session.directory), session.used_at))
            .or_default();
        g.active_at = g.active_at.max(session.used_at);
        g.sessions.push(session);
    }
    // Last, as sessions list projects too; a change alone lists none.
    let shown = |root: &Path| registry.is_some() || all.contains_key(&scope(root, now));
    for changes in changes(store, shown) {
        let mut root = scope(&changes.root, now);
        for at in changes.entries.iter().map(|e| e.at) {
            // One list goes on when another project takes the place of one that moved.
            if registry.is_some() {
                root = scope(&changes.root, at);
            }
            let Some(g) = all.get_mut(&root) else {
                continue;
            };
            g.changed_at = g.changed_at.max(Some(at));
            g.changes += u32::from(at >= now - DAY);
        }
    }
    // Scratch work whose folder is gone, such as that of `oms models --try`.
    let scratch = std::env::temp_dir();
    let scratch = scratch.canonicalize().unwrap_or(scratch);
    all.retain(|root, g| {
        let open = !g.ids.live.is_empty() || !g.sessions.is_empty() || g.counts.patches > 0;
        let open = open || g.goals.active + g.goals.paused > 0;
        roots.contains(root)
            || registry.is_some()
            || open
            || !root.starts_with(&scratch)
            || root.exists()
    });
    // A remote job joins its project here, by the key both have and not by a name that
    // another may have too.
    let away: Vec<PathBuf> = all
        .keys()
        .filter(|k| registry.is_none() && k.is_relative())
        .cloned()
        .collect();
    let here = all.keys().filter(|_| !away.is_empty());
    let here: Vec<_> = here.filter_map(|r| Some((key(r)?, r.clone()))).collect();
    for name in away {
        let Some((_, local)) = here.iter().find(|(key, _)| Path::new(key) == name) else {
            continue;
        };
        let away = all.remove(&name).unwrap_or_default();
        let g = all.entry(local.clone()).or_default();
        g.counts.add(&away.counts);
        g.actions.extend(away.actions);
        rank(&mut g.actions);
        g.ids.live.extend(away.ids.live);
        g.ids.failed.extend(away.ids.failed);
        g.active_at = g.active_at.max(away.active_at);
    }
    let here = scope(Path::new(cwd), now);
    if separate {
        all.retain(|root, _| roots.contains(root));
    }
    let mut projects: Vec<Project> = all
        .into_iter()
        .map(|(root, g)| {
            let name = g.name.unwrap_or_else(|| {
                let name = root.file_name().unwrap_or(root.as_os_str());
                name.to_string_lossy().into_owned()
            });
            let mut ids = g.ids;
            ids.live.truncate(IDS);
            ids.failed.truncate(IDS);
            Project {
                current: root == here,
                needs_you: g.counts.patches > 0 || g.waiting > 0,
                root: root.display().to_string(),
                name,
                counts: g.counts,
                worktrees: g.worktrees.len() as u32,
                ids,
                goals: g.goals,
                sessions: g.sessions,
                changed_at: g.changed_at,
                changes: g.changes,
                summary: String::new(),
                actions: g.actions,
                checkout: None,
                checkout_error: None,
                active_at: g.active_at,
            }
        })
        .collect();
    projects.sort_by_key(|p| {
        (
            std::cmp::Reverse(p.needs_you),
            std::cmp::Reverse(p.active_at),
        )
    });
    for (i, p) in projects.iter_mut().enumerate() {
        let there = registry.is_none_or(|r| r.answers(Path::new(&p.root)));
        let bench_at = if i < BENCH_TOP && there {
            bench::activity(store, Path::new(&p.root), now - WEEK, now)
        } else {
            None
        };
        p.summary = summary(p, now, bench_at);
    }
    projects
}

/// What waits for the user first, then what goes on, then what is around it.
fn summary(p: &Project, now: i64, bench_at: Option<i64>) -> String {
    let n = |count: u32, one: &str, many: &str| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    };
    let c = &p.counts;
    let parts = [
        n(c.patches, "patch waits", "patches wait"),
        n(p.goals.paused, "goal paused", "goals paused"),
        n(c.running, "running", "running"),
        n(c.waiting, "waiting", "waiting"),
        n(c.failed, "agent failed", "agents failed"),
        n(c.commands_failed, "command failed", "commands failed"),
        n(c.done, "done", "done"),
        n(p.goals.active, "goal active", "goals active"),
        n(p.sessions.len() as u32, "session", "sessions"),
        p.changed_at
            .map(|at| format!("changed {} ago", ago(now - at))),
        bench_at.map(|at| format!("bench {} ago", ago(now - at))),
        n(p.worktrees, "worktree", "worktrees").map(|w| format!("+{w}")),
    ];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    if parts.is_empty() {
        "quiet".into()
    } else {
        parts.join(" · ")
    }
}

/// Seconds in their largest whole unit: `45s`, `12m`, `3h`, `2d`; below zero as `0s`.
pub fn ago(secs: i64) -> String {
    let secs = secs.max(0);
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h", secs / 3600),
        _ => format!("{}d", secs / 86_400),
    }
}

fn failed(status: RunStatus) -> bool {
    matches!(
        status,
        RunStatus::Failed | RunStatus::TimedOut | RunStatus::Interrupted
    )
}

fn waits(run: &RunRecord) -> bool {
    run.status == RunStatus::Succeeded && run.undecided()
}

fn count(c: &mut Counts, run: &RunRecord, recent: bool) {
    match run.status {
        RunStatus::Queued | RunStatus::Waiting => c.waiting += 1,
        s if s.is_live() => c.running += 1,
        RunStatus::Succeeded if recent => c.done += 1,
        s if recent && failed(s) => match run.action {
            Action::Job | Action::Remote => c.commands_failed += 1,
            _ => c.failed += 1,
        },
        _ => {}
    }
    if waits(run) {
        c.patches += 1;
    }
}

fn seconds(time: SystemTime) -> i64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Histories normally start with their root. Skip the rest after a 4 KiB
/// preview when the project is absent from the overview.
fn changes(store: &Store, shown: impl Fn(&Path) -> bool) -> Vec<Changes> {
    let Ok(all) = fs::read_dir(store.history()) else {
        return Vec::new();
    };
    let all = all.filter_map(|e| e.ok()).map(|e| e.path());
    let lists = all.filter(|p| p.extension().is_some_and(|x| x == "json"));
    let read = |path: PathBuf| {
        use rustix::fs::{Mode, OFlags};
        let flags =
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
        let file = fs::File::from(rustix::fs::open(path, flags, Mode::empty()).ok()?);
        let meta = file.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let mut file = file.take(meta.len());
        // Only skip on a complete root in the writer's usual layout. Older
        // layouts and longer paths use the normal parser on the same file.
        let mut bytes = Vec::new();
        file.by_ref().take(4096).read_to_end(&mut bytes).ok()?;
        if let Some(rest) = bytes.strip_prefix(br#"{"root":"#)
            && let Ok(root) = PathBuf::deserialize(&mut serde_json::Deserializer::from_slice(rest))
            && !shown(&root)
        {
            return None;
        }
        if file.limit() > 0 {
            file.read_to_end(&mut bytes).ok()?;
        }
        serde_json::from_slice(&bytes).ok()
    };
    lists.filter_map(read).collect()
}

/// Whether a run directory has anything since `since`: made since then, by the time
/// in its id, or its record written since then, as a long run's is.
pub(crate) fn young(dir: &Path, id: &str, since: i64) -> bool {
    let micros = id
        .strip_prefix('r')
        .filter(|h| h.len() > 3)
        .and_then(|h| h.get(..h.len() - 3));
    if micros
        .and_then(|h| i64::from_str_radix(h, 16).ok())
        .is_some_and(|m| m / 1_000_000 >= since)
    {
        return true;
    }
    let modified = fs::metadata(dir.join("run.json")).and_then(|m| m.modified());
    modified.map_or(0, seconds) >= since
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Mode, Verdict};

    #[test]
    fn ago_cases() {
        assert_eq!(ago(-5), "0s");
        assert_eq!(ago(0), "0s");
        assert_eq!(ago(59), "59s");
        assert_eq!(ago(60), "1m");
        assert_eq!(ago(3599), "59m");
        assert_eq!(ago(3600), "1h");
        assert_eq!(ago(86399), "23h");
        assert_eq!(ago(86400), "1d");
        assert_eq!(ago(200000), "2d");
    }

    #[test]
    fn projects_count_their_worktrees_goals_changes_and_sessions_from_files_alone() {
        let top = std::env::temp_dir().join(format!("oms-projects-{}", std::process::id()));
        let _ = fs::remove_dir_all(&top);
        let store = Store::open(&top.join("state")).unwrap();
        let top = top.canonicalize().unwrap();
        let s = |p: &Path| p.display().to_string();
        let repo_at = |dir: &Path| {
            fs::create_dir_all(dir.join(".git/worktrees")).unwrap();
            fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        };
        // A repository with a linked worktree (a relative gitdir) and another one (an
        // absolute gitdir); a checkout whose worktree entry is gone, a submodule-like one,
        // a plain directory, and one whose name only starts like the repository's.
        let repo = top.join("repo");
        repo_at(&repo);
        fs::create_dir_all(repo.join("src")).unwrap();
        // Git writes each worktree's `.git` back into the admin directory.
        let back = |admin: &Path, worktree: &Path| {
            fs::write(
                admin.join("gitdir"),
                format!("{}\n", s(&worktree.join(".git"))),
            )
            .unwrap();
        };
        let tree = top.join("repo-fix");
        fs::create_dir_all(repo.join(".git/worktrees/repo-fix")).unwrap();
        fs::create_dir_all(&tree).unwrap();
        fs::write(
            tree.join(".git"),
            "gitdir: ../repo/.git/worktrees/repo-fix\n",
        )
        .unwrap();
        fs::write(
            repo.join(".git/worktrees/repo-fix/gitdir"),
            "../../../../repo-fix/.git\n",
        )
        .unwrap();
        let other = top.join("repo-two");
        fs::create_dir_all(repo.join(".git/worktrees/two")).unwrap();
        fs::create_dir_all(&other).unwrap();
        let absolute = format!("gitdir: {}\n", s(&repo.join(".git/worktrees/two")));
        fs::write(other.join(".git"), absolute).unwrap();
        back(&repo.join(".git/worktrees/two"), &other);
        // A copy of a worktree marker does not transfer its project membership.
        let stale = top.join("stale");
        fs::create_dir_all(&stale).unwrap();
        fs::copy(other.join(".git"), stale.join(".git")).unwrap();
        let gone = top.join("gone");
        fs::create_dir_all(&gone).unwrap();
        let missing = format!("gitdir: {}\n", s(&repo.join(".git/worktrees/gone")));
        fs::write(gone.join(".git"), missing).unwrap();
        let module = top.join("module");
        fs::create_dir_all(&module).unwrap();
        let sub = format!("gitdir: {}\n", s(&repo.join(".git/modules/m")));
        fs::write(module.join(".git"), sub).unwrap();
        let plain = top.join("plain");
        let near = top.join("repoc");
        fs::create_dir_all(&plain).unwrap();
        fs::create_dir_all(&near).unwrap();
        assert_eq!(place(&repo.join("src/./x/..")), (repo.clone(), None));
        assert_eq!(place(&tree), (repo.clone(), Some(tree.clone())));
        assert_eq!(place(&other), (repo.clone(), Some(other.clone())));
        assert_eq!(place(&gone), (gone.clone(), None));
        assert_eq!(place(&module), (module.clone(), None));
        assert_eq!(place(&near), (near.clone(), None));
        assert_eq!(place(&stale), (stale.clone(), None));
        // A remote job's project name is not looked up below the core's own directory.
        assert_eq!(place(Path::new("repo")), (PathBuf::from("repo"), None));
        // A linked `.git` directory is a repository; a FIFO or a huge `.git` is read no
        // further than its start, and neither names a worktree.
        let linked = top.join("linked");
        fs::create_dir_all(&linked).unwrap();
        std::os::unix::fs::symlink(repo.join(".git"), linked.join(".git")).unwrap();
        assert_eq!(place(&linked), (linked.clone(), None));
        let fifo = top.join("fifo");
        fs::create_dir_all(&fifo).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(fifo.join(".git"))
            .status();
        assert!(made.is_ok_and(|s| s.success()));
        assert_eq!(place(&fifo), (fifo.clone(), None));
        let huge = top.join("huge");
        fs::create_dir_all(&huge).unwrap();
        fs::write(huge.join(".git"), "x".repeat(8 << 20)).unwrap();
        assert_eq!(place(&huge), (huge.clone(), None));

        let now = crate::now();
        let mut serial = 0;
        let mut run = |cwd: &Path, status: RunStatus, ago: i64, action: Action| {
            serial += 1;
            // Ids carry their time, as the store makes them.
            let micros = (now - ago) * 1_000_000;
            let id = format!("r{micros:x}{serial:03x}");
            let mut r = RunRecord::new(id, action, Mode::Write, "SECRET TASK".into(), s(cwd));
            r.status = status;
            r.created_at = now - ago;
            r.finished_at = (!status.is_live()).then_some(now - ago + 5);
            // A live one has a core that lives.
            r.owner = status
                .is_live()
                .then(|| crate::process::identify(std::process::id() as i32))
                .flatten();
            r
        };
        let mut patch = run(&tree, RunStatus::Succeeded, 60, Action::Delegate);
        patch.patch = Some("p".into());
        let mut judged = run(&repo, RunStatus::Succeeded, 90, Action::Delegate);
        judged.patch = Some("p".into());
        judged.verdict = Some(Verdict::Accepted);
        // As a remote job of the `repo` whose objects are in `git`.
        let far = |mut r: RunRecord, git: &Path| {
            let place = remote::place("repo", git);
            let job = serde_json::json!({"id": r.id, "machine": "lab", "project": "repo",
                "place": place, "command": "x", "started_at": 1, "seen_at": 1,
                "progress": {"state": "running"}, "head": null, "changed": 0, "commit": null,
                "changed_there": 0, "directory": null, "computer": null, "slurm": null});
            r.remote = Some(serde_json::from_value(job).unwrap());
            r.cwd = "repo".into();
            r
        };
        let remote = run(&repo, RunStatus::Running, 30, Action::Remote);
        let remote = far(remote, &repo.join(".git"));
        let save = |r: RunRecord| {
            store.make_dir(&r.id).unwrap();
            store.save(&r).unwrap();
        };
        for r in [
            run(&repo.join("src"), RunStatus::Running, 10, Action::Delegate),
            run(&repo, RunStatus::Queued, 20, Action::Job),
            run(&tree, RunStatus::Failed, 3600, Action::Delegate),
            run(&other, RunStatus::Succeeded, 70, Action::Delegate),
            run(&repo, RunStatus::Failed, 2 * DAY, Action::Delegate),
            run(&repo, RunStatus::Succeeded, 8 * DAY, Action::Delegate),
            run(&plain, RunStatus::Succeeded, 100, Action::Job),
            run(&near, RunStatus::Failed, 100, Action::Job),
            patch,
            judged,
            remote,
        ] {
            save(r);
        }
        const WHOLE: &str = r#""id":"g","ci":false,"items":[],"turns":0,"max_turns":9,"tokens":0,"idle":0,"same":0,"check_secs":1,"checks":[],"started_at":1"#;
        let goal = |cwd: &Path, state: &str| {
            format!(
                r#"{{"cwd":"{}","state":"{state}","until":{},"objective":"SECRET GOAL",{WHOLE}}}"#,
                s(cwd),
                now + 600
            )
        };
        fs::write(store.cache().join("goal-1"), goal(&tree, "paused")).unwrap();
        fs::write(store.cache().join("goal-2"), goal(&plain, "active")).unwrap();
        fs::write(store.cache().join("goal-3"), goal(&plain, "met")).unwrap();
        // Paused three days ago and left: shown, but no longer waiting for the user.
        fs::write(store.cache().join("goal-4"), goal(&near, "paused")).unwrap();
        fs::write(store.cache().join("goal-1.tmp-1-0"), goal(&tree, "paused")).unwrap();
        let old = SystemTime::now() - Duration::from_secs(3 * 86_400);
        let file = fs::File::options()
            .write(true)
            .open(store.cache().join("goal-4"))
            .unwrap();
        file.set_modified(old).unwrap();
        let history = format!(
            r#"{{"root":"{}","entries":[{{"at":{}}},{{"at":{}}}]}}"#,
            s(&tree),
            now - 2 * DAY,
            now - 50
        );
        fs::write(store.history().join("h.json"), history).unwrap();
        let session = Session {
            name: "fix".into(),
            directory: s(&tree),
            terminals: 1,
            used_at: now - 5,
        };

        let all = overview(&store, &s(&plain), vec![session.clone()], now);
        let rows: Vec<_> = all
            .iter()
            .map(|p| (p.name.as_str(), p.needs_you, p.current))
            .collect();
        assert_eq!(
            rows,
            [
                ("repo", true, false),
                ("plain", false, true),
                ("repoc", false, false)
            ]
        );
        let repo_row = &all[0];
        let counts = Counts {
            running: 2,
            waiting: 1,
            failed: 1,
            commands_failed: 0,
            done: 3,
            patches: 1,
        };
        assert_eq!((&repo_row.counts, repo_row.worktrees), (&counts, 2));
        assert_eq!(
            (repo_row.goals.paused, repo_row.goals.until),
            (1, Some(now + 600))
        );
        assert_eq!((repo_row.changes, repo_row.changed_at), (1, Some(now - 50)));
        assert_eq!(repo_row.sessions.len(), 1);
        assert_eq!((repo_row.ids.live.len(), repo_row.ids.failed.len()), (3, 1));
        assert_eq!((all[1].goals.active, all[1].counts.done), (1, 1));
        assert_eq!(
            repo_row.summary,
            "1 patch waits · 1 goal paused · 2 running · 1 waiting · 1 agent failed · 3 done · 1 session · changed 50s ago · +2 worktrees"
        );
        assert_eq!(all[1].summary, "1 done · 1 goal active");
        assert_eq!(all[2].summary, "1 goal paused · 1 command failed");
        // Counts, states and ids only: no task or goal text leaves.
        let text = serde_json::to_string(&all).unwrap();
        assert!(
            !text.contains("SECRET")
                && !text.contains("\"active_at\"")
                && !text.contains("\"worktrees\""),
            "{text}"
        );
        // A project known only by its session shows its last change too, and one whose
        // goal ended this week is still there. A history is read past its root only for
        // a project that is shown, or where something else comes first.
        let (open, ended) = (top.join("open"), top.join("ended"));
        repo_at(&open);
        repo_at(&ended);
        fs::write(store.cache().join("goal-6"), goal(&ended, "stopped")).unwrap();
        let root = format!(r#""root":"{}""#, s(&open));
        let entries = |ago: i64| format!(r#""entries":[{{"at":{}}}]"#, now - ago);
        for (name, text) in [
            ("first.json", format!("{{{root},{}}}", entries(40))),
            ("last.json", format!("{{{},{root}}}", entries(90))),
        ] {
            fs::write(store.history().join(name), text).unwrap();
        }
        let there = Session {
            directory: s(&open),
            ..session.clone()
        };
        let all = overview(&store, &s(&plain), vec![there], now);
        let said = |dir: &Path| {
            let row = all.iter().find(|p| p.root == s(dir));
            row.map(|p| (p.changes, p.summary.as_str()))
        };
        assert_eq!(said(&open), Some((2, "1 session · changed 40s ago")));
        assert_eq!(said(&ended), Some((0, "quiet")));
        let read = |dir: &Path| changes(&store, |root| root == dir).len();
        assert_eq!((read(&open), read(&plain)), (2, 1));
        // A root longer than the preview still reaches the full parser.
        let long = "x".repeat(4096);
        let saved = format!(r#"{{"root":"{long}",{}}}"#, entries(30));
        fs::write(store.history().join("long.json"), saved).unwrap();
        assert!(
            changes(&store, |_| false)
                .iter()
                .any(|c| c.root == Path::new(&long))
        );
        // A project's run list takes its worktrees and its remote job along, not a
        // directory that only starts like it.
        let listed = |cwd: &str| {
            let mut runs = store.list().unwrap();
            keep(cwd, &mut runs);
            runs.len()
        };
        assert_eq!((listed(&s(&repo)), listed(&s(&near))), (9, 1));

        // A namesake has its own remote jobs, and so has one that is not seen here. A
        // submodule's objects are not below its own directory.
        let twin = top.join("elsewhere/repo");
        repo_at(&twin);
        save(run(&twin, RunStatus::Succeeded, 40, Action::Delegate));
        let lost = top.join("lost/repo/.git");
        for git in [twin.join(".git"), lost.clone()] {
            save(far(run(&twin, RunStatus::Running, 9, Action::Remote), &git));
        }
        let modules = repo.join(".git/modules/m");
        fs::create_dir_all(&modules).unwrap();
        assert_eq!(key(&module), Some(remote::place("m", &modules)));
        let all = overview(&store, &s(&plain), vec![session], now);
        let unseen = remote::place("repo", &lost);
        let live = |root: &str| {
            let row = all.iter().find(|p| p.root == root).unwrap();
            (&*row.name, row.counts.running, listed(root))
        };
        assert_eq!(live(&s(&repo)), ("repo", 2, 9));
        assert_eq!(live(&s(&twin)), ("repo", 1, 2));
        assert_eq!(live(&unseen), ("repo", 1, 1));
        // Same names, distinct histories. Malformed, old and future records
        // do not replace recent activity. Only its age reaches the summary.
        let record = |at: i64| {
            format!(
                r#"{{"name":"SECRET","metric":"runtime","value":1.0,"lower":false,"command":"SECRET COMMAND","machine":"local","changed":0,"started_at":{at},"secs":1,"exit":0}}"#
            )
        };
        let put = |dir: &Path, data: String| {
            let key = crate::remote::place("repo", &dir.join(".git"));
            fs::write(store.bench().join(format!("{key}.jsonl")), data).unwrap();
        };
        put(
            &repo,
            format!(
                "{}\n{}\ngarbage\n{}\n",
                "x".repeat(100_000),
                record(now - 7200),
                record(now + 1)
            ),
        );
        put(&twin, record(now - 3 * DAY));
        let all = overview(&store, &s(&plain), vec![], now);
        let row = |path: &Path| &all.iter().find(|p| p.root == s(path)).unwrap().summary;
        assert!(row(&repo).contains("bench 2h ago"));
        assert!(row(&twin).contains("bench 3d ago"));
        assert!(!row(Path::new(&unseen)).contains("bench"));
        assert!(!serde_json::to_string(&all).unwrap().contains("SECRET"));
        let activity = || bench::activity(&store, &repo, now - WEEK, now);
        put(&repo, record(now - WEEK - 1));
        assert_eq!(activity(), None);
        put(&repo, format!("{}\n{}", record(now), "x".repeat(100_000)));
        assert_eq!(activity(), None, "do not read past the tail");
        let path = |dir: &Path| {
            store.bench().join(format!(
                "{}.jsonl",
                crate::remote::place("repo", &dir.join(".git"))
            ))
        };
        fs::remove_file(path(&repo)).unwrap();
        std::os::unix::fs::symlink(path(&twin), path(&repo)).unwrap();
        assert_eq!(activity(), None, "do not follow another project's file");
        let sessions = (0..BENCH_TOP + 1)
            .map(|i| {
                let dir = top.join(format!("rank{i}/repo"));
                repo_at(&dir);
                put(&dir, record(now));
                Session {
                    name: format!("rank{i}"),
                    directory: s(&dir),
                    terminals: 1,
                    used_at: now - i as i64,
                }
            })
            .collect();
        let ranked = overview(&store, &s(&plain), sessions, now);
        assert!(
            ranked
                .iter()
                .take(BENCH_TOP)
                .any(|p| p.summary.contains("bench"))
        );
        assert!(
            ranked
                .iter()
                .skip(BENCH_TOP)
                .any(|p| p.root.contains("/rank"))
        );
        assert!(
            ranked
                .iter()
                .skip(BENCH_TOP)
                .all(|p| !p.summary.contains("bench"))
        );
        let _ = fs::remove_dir_all(&top);
    }
}
