//! What goes on in each project of this user, for a view across them: counts, states
//! and run ids only, never a task or what a run said. It reads files and nothing else,
//! no Git, no SSH and no model, so it can be asked for often.
use crate::{
    goal::State,
    runs::orphaned,
    store::Store,
    types::{Action, RunRecord, RunStatus},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};

/// Runs older than this are not read: the view is of what goes on now.
pub const WEEK: i64 = 7 * 86_400;
/// Ended runs and changes count this long.
pub const DAY: i64 = 86_400;
/// Run ids given with each count, the newest first.
const IDS: usize = 3;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub running: u32,
    pub waiting: u32,
    /// Ended within a day: failed, timed out or interrupted.
    pub failed: u32,
    /// Succeeded within a day.
    pub done: u32,
    /// Write runs whose patch waits for the user's decision.
    pub patches: u32,
}

#[derive(Debug, Default, Serialize)]
pub struct Ids {
    /// Running or waiting.
    pub live: Vec<String>,
    pub failed: Vec<String>,
    pub patches: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Goals {
    pub active: u32,
    pub paused: u32,
    /// When the first paused one goes on by itself, if it does.
    pub until: Option<i64>,
}

/// A linked worktree of the project, with what went on in it.
#[derive(Debug, Serialize)]
pub struct Worktree {
    pub path: String,
    pub counts: Counts,
}

/// A terminal session of OMS, as `oms-v2 sessions` gives it.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub name: String,
    pub directory: String,
    pub terminals: u32,
    pub used_at: i64,
}

#[derive(Debug, Serialize)]
pub struct Project {
    /// The main worktree, or the directory outside Git; a remote job's project name
    /// where no project here has that name.
    pub root: String,
    pub name: String,
    pub current: bool,
    /// A patch or a paused goal waits for the user.
    pub needs_you: bool,
    /// Of the project and its worktrees together.
    pub counts: Counts,
    pub worktrees: Vec<Worktree>,
    pub ids: Ids,
    pub goals: Goals,
    pub sessions: Vec<Session>,
    pub changed_at: Option<i64>,
    /// Changes recorded within a day.
    pub changes: u32,
    pub active_at: i64,
    /// All of it in one line, for the Hub and the terminal.
    pub summary: String,
}

/// A project's main worktree, and the linked worktree a directory is in, if any.
pub type Place = (PathBuf, Option<PathBuf>);

/// Where a directory belongs: the project's main worktree, and the linked worktree
/// it is in, if it is in one. Read from `.git` alone, and kept per directory.
pub fn place(cwd: &Path) -> Place {
    let cwd = &clean(cwd);
    static KNOWN: Mutex<Option<HashMap<PathBuf, Place>>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    let known = known.get_or_insert_with(HashMap::new);
    if let Some(found) = known.get(cwd) {
        return found.clone();
    }
    let found = find(cwd);
    known.insert(cwd.to_path_buf(), found.clone());
    found
}

fn find(cwd: &Path) -> Place {
    for dir in cwd.ancestors() {
        let git = dir.join(".git");
        let Ok(meta) = fs::symlink_metadata(&git) else {
            continue;
        };
        // An empty `.git` left behind is no repository, as Git sees it too.
        if meta.is_dir() {
            if git.join("HEAD").exists() {
                return (dir.to_path_buf(), None);
            }
            continue;
        }
        // A linked worktree says `gitdir: <common>/worktrees/<name>`; a submodule
        // points elsewhere and is a project of its own.
        let text = fs::read_to_string(&git).unwrap_or_default();
        let Some(target) = text.lines().next().and_then(|l| l.strip_prefix("gitdir: ")) else {
            return (dir.to_path_buf(), None);
        };
        let target = dir.join(target.trim());
        let common = target
            .parent()
            .filter(|p| p.file_name().is_some_and(|n| n == "worktrees"));
        let Some(common) = common.and_then(Path::parent) else {
            return (dir.to_path_buf(), None);
        };
        let main = match common.file_name() {
            Some(name) if name == ".git" => common.parent().unwrap_or(common),
            _ => common,
        };
        return (clean(main), Some(dir.to_path_buf()));
    }
    (cwd.to_path_buf(), None)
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

/// The project a run belongs to; a remote job keeps only its project's name.
fn root_of(run: &RunRecord) -> PathBuf {
    if run.action == Action::Remote && !run.cwd.starts_with('/') {
        return PathBuf::from(&run.cwd);
    }
    place(Path::new(&run.cwd)).0
}

/// Whether `run` belongs to the project that holds `cwd`.
pub fn holds(cwd: &str, run: &RunRecord) -> bool {
    let root = place(Path::new(cwd)).0;
    let of = root_of(run);
    of == root || (of.is_relative() && root.file_name() == Some(of.as_os_str()))
}

#[derive(Deserialize)]
struct Aim {
    cwd: String,
    state: State,
    until: Option<i64>,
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
    counts: Counts,
    worktrees: BTreeMap<PathBuf, Counts>,
    ids: Ids,
    goals: Goals,
    sessions: Vec<Session>,
    changed_at: Option<i64>,
    changes: u32,
    active_at: i64,
}

/// Every project with something in the last week, or a session; those that wait
/// for the user first, then the most recently active.
pub fn overview(store: &Store, cwd: &str, sessions: Vec<Session>, now: i64) -> Vec<Project> {
    let mut all: BTreeMap<PathBuf, Gathered> = BTreeMap::new();
    for mut run in store.recent(now - WEEK) {
        orphaned(&mut run);
        let root = root_of(&run);
        let worktree = (!root.is_relative())
            .then(|| place(Path::new(&run.cwd)).1)
            .flatten();
        let g = all.entry(root).or_default();
        g.active_at = g.active_at.max(run.finished_at.unwrap_or(run.created_at));
        let recent = run.finished_at.is_some_and(|at| at >= now - DAY);
        let add = |c: &mut Counts| count(c, &run, recent);
        add(&mut g.counts);
        if let Some(path) = worktree {
            add(g.worktrees.entry(path).or_default());
        }
        let id = || run.id.clone();
        let short = |ids: &mut Vec<String>| {
            if ids.len() < IDS {
                ids.push(id());
            }
        };
        if run.status.is_live() {
            short(&mut g.ids.live);
        } else if recent && failed(run.status) {
            short(&mut g.ids.failed);
        }
        if waits(&run) {
            short(&mut g.ids.patches);
        }
    }
    for aim in goals(store) {
        let g = all.entry(place(Path::new(&aim.cwd)).0).or_default();
        match aim.state {
            State::Active => g.goals.active += 1,
            State::Paused => {
                g.goals.paused += 1;
                g.goals.until = match (g.goals.until, aim.until) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
            }
            State::Met | State::Stopped => {}
        }
    }
    for changes in changes(store) {
        let Some(g) = all.get_mut(&place(&changes.root).0) else {
            continue;
        };
        let at = changes.entries.iter().map(|e| e.at);
        g.changed_at = at.clone().max().max(g.changed_at);
        g.changes += at.filter(|at| *at >= now - DAY).count() as u32;
    }
    for session in sessions {
        let g = all
            .entry(place(Path::new(&session.directory)).0)
            .or_default();
        g.active_at = g.active_at.max(session.used_at);
        g.sessions.push(session);
    }
    // A remote job joins the project here of its name.
    let named: Vec<PathBuf> = all.keys().filter(|k| k.is_relative()).cloned().collect();
    for name in named {
        let Some(local) = all
            .keys()
            .find(|k| k.is_absolute() && k.file_name() == Some(name.as_os_str()))
            .cloned()
        else {
            continue;
        };
        let away = all.remove(&name).unwrap_or_default();
        let g = all.entry(local).or_default();
        merge(&mut g.counts, &away.counts);
        g.ids.live.extend(away.ids.live);
        g.ids.failed.extend(away.ids.failed);
        g.active_at = g.active_at.max(away.active_at);
    }
    let here = place(Path::new(cwd)).0;
    let mut projects: Vec<Project> = all
        .into_iter()
        .map(|(root, g)| {
            let name = root.file_name().map_or_else(
                || root.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let mut ids = g.ids;
            ids.live.truncate(IDS);
            ids.failed.truncate(IDS);
            Project {
                current: root == here,
                needs_you: g.counts.patches > 0 || g.goals.paused > 0,
                root: root.display().to_string(),
                name,
                counts: g.counts,
                worktrees: g
                    .worktrees
                    .into_iter()
                    .map(|(path, counts)| Worktree {
                        path: path.display().to_string(),
                        counts,
                    })
                    .collect(),
                ids,
                goals: g.goals,
                sessions: g.sessions,
                changed_at: g.changed_at,
                changes: g.changes,
                active_at: g.active_at,
                summary: String::new(),
            }
        })
        .collect();
    for p in &mut projects {
        p.summary = summary(p, now);
    }
    projects.sort_by_key(|p| {
        (
            std::cmp::Reverse(p.needs_you),
            std::cmp::Reverse(p.active_at),
        )
    });
    projects
}

/// What waits for the user first, then what goes on, then what is around it.
fn summary(p: &Project, now: i64) -> String {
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
        n(c.failed, "failed", "failed"),
        n(c.done, "done", "done"),
        n(p.goals.active, "goal active", "goals active"),
        n(p.sessions.len() as u32, "session", "sessions"),
        p.changed_at
            .map(|at| format!("changed {} ago", ago(now - at))),
        n(p.worktrees.len() as u32, "worktree", "worktrees").map(|w| format!("+{w}")),
    ];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    if parts.is_empty() {
        "quiet".into()
    } else {
        parts.join(" · ")
    }
}

fn ago(secs: i64) -> String {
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
    run.status == RunStatus::Succeeded && run.patch.is_some() && run.verdict.is_none()
}

fn count(c: &mut Counts, run: &RunRecord, recent: bool) {
    match run.status {
        RunStatus::Queued | RunStatus::Waiting => c.waiting += 1,
        s if s.is_live() => c.running += 1,
        RunStatus::Succeeded if recent => c.done += 1,
        s if recent && failed(s) => c.failed += 1,
        _ => {}
    }
    if waits(run) {
        c.patches += 1;
    }
}

fn merge(into: &mut Counts, from: &Counts) {
    into.running += from.running;
    into.waiting += from.waiting;
    into.failed += from.failed;
    into.done += from.done;
    into.patches += from.patches;
}

/// The goals that sessions keep, as far as they can be read.
fn goals(store: &Store) -> Vec<Aim> {
    let Ok(all) = fs::read_dir(store.cache()) else {
        return Vec::new();
    };
    let all = all.filter_map(|e| e.ok());
    let mine = all.filter(|e| e.file_name().to_string_lossy().starts_with("goal-"));
    mine.filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect()
}

/// What each repository's history recorded, read only for its times.
fn changes(store: &Store) -> Vec<Changes> {
    let Ok(all) = fs::read_dir(store.history()) else {
        return Vec::new();
    };
    let all = all.filter_map(|e| e.ok()).map(|e| e.path());
    let lists = all.filter(|p| p.extension().is_some_and(|x| x == "json"));
    lists
        .filter_map(|p| serde_json::from_slice(&fs::read(p).ok()?).ok())
        .collect()
}

/// Whether a run directory has anything since `since`: made since then, by the time
/// in its id, or its record written since then, as a long run's is.
pub(crate) fn young(dir: &Path, id: &str, since: i64) -> bool {
    let micros = id
        .strip_prefix('r')
        .filter(|h| h.len() > 3)
        .map(|h| &h[..h.len() - 3]);
    if micros
        .and_then(|h| i64::from_str_radix(h, 16).ok())
        .is_some_and(|m| m / 1_000_000 >= since)
    {
        return true;
    }
    let modified = fs::metadata(dir.join("run.json")).and_then(|m| m.modified());
    let secs = modified.map_or(Duration::ZERO, |m| {
        m.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
    });
    secs.as_secs() as i64 >= since
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Mode, Verdict};

    #[test]
    fn projects_count_their_worktrees_goals_changes_and_sessions_from_files_alone() {
        let top = std::env::temp_dir().join(format!("oms-projects-{}", std::process::id()));
        let _ = fs::remove_dir_all(&top);
        let store = Store::open(&top.join("state")).unwrap();
        // A repository, a linked worktree of it, a submodule-like checkout and a plain directory.
        let repo = top.join("repo");
        let tree = top.join("repo-fix");
        fs::create_dir_all(repo.join(".git/worktrees/repo-fix")).unwrap();
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::create_dir_all(&tree).unwrap();
        fs::write(
            tree.join(".git"),
            "gitdir: ../repo/.git/worktrees/repo-fix\n",
        )
        .unwrap();
        let module = top.join("module");
        fs::create_dir_all(&module).unwrap();
        fs::write(
            module.join(".git"),
            format!("gitdir: {}\n", repo.join(".git/modules/m").display()),
        )
        .unwrap();
        let plain = top.join("plain");
        fs::create_dir_all(&plain).unwrap();
        assert_eq!(place(&repo.join("src")), (repo.clone(), None));
        assert_eq!(place(&tree), (repo.clone(), Some(tree.clone())));
        assert_eq!(place(&module).0, module);

        let now = crate::now();
        let s = |p: &Path| p.display().to_string();
        let mut serial = 0;
        let mut run = |cwd: &Path, status: RunStatus, ago: i64, action: Action| {
            serial += 1;
            // Ids carry their time, as the store makes them.
            let micros = (now - ago) * 1_000_000;
            let mut r = RunRecord::new(
                format!("r{micros:x}{serial:03x}"),
                action,
                Mode::Write,
                "SECRET TASK".into(),
                s(cwd),
            );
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
        let mut remote = run(&repo, RunStatus::Running, 30, Action::Remote);
        remote.cwd = "repo".into();
        for r in [
            run(&repo.join("src"), RunStatus::Running, 10, Action::Delegate),
            run(&repo, RunStatus::Queued, 20, Action::Job),
            run(&tree, RunStatus::Failed, 3600, Action::Delegate),
            run(&repo, RunStatus::Failed, 2 * DAY, Action::Delegate),
            run(&repo, RunStatus::Succeeded, 8 * DAY, Action::Delegate),
            run(&plain, RunStatus::Succeeded, 100, Action::Job),
            patch,
            judged,
            remote,
        ] {
            store.make_dir(&r.id).unwrap();
            store.save(&r).unwrap();
        }
        let goal = |cwd: &Path, state: &str| {
            format!(
                r#"{{"cwd":"{}","state":"{state}","until":{},"objective":"SECRET GOAL"}}"#,
                s(cwd),
                now + 600
            )
        };
        fs::write(store.cache().join("goal-1"), goal(&tree, "paused")).unwrap();
        fs::write(store.cache().join("goal-2"), goal(&plain, "active")).unwrap();
        fs::write(store.cache().join("goal-3"), goal(&plain, "met")).unwrap();
        let history = format!(
            r#"{{"root":"{}","entries":[{{"at":{}}},{{"at":{}}}]}}"#,
            s(&tree),
            now - 2 * DAY,
            now - 50
        );
        fs::write(store.history().join("h.json"), history).unwrap();
        let sessions = vec![Session {
            name: "fix".into(),
            directory: s(&tree),
            terminals: 1,
            used_at: now - 5,
        }];

        let all = overview(&store, &s(&plain), sessions, now);
        let names: Vec<_> = all
            .iter()
            .map(|p| (p.name.as_str(), p.needs_you, p.current))
            .collect();
        assert_eq!(names, [("repo", true, false), ("plain", false, true)]);
        let repo_row = &all[0];
        let counts = Counts {
            running: 2,
            waiting: 1,
            failed: 1,
            done: 2,
            patches: 1,
        };
        assert_eq!(repo_row.counts, counts);
        let fix = Counts {
            failed: 1,
            done: 1,
            patches: 1,
            ..Counts::default()
        };
        assert_eq!(
            repo_row
                .worktrees
                .iter()
                .map(|w| (w.path.clone(), w.counts.clone()))
                .collect::<Vec<_>>(),
            [(s(&tree), fix)]
        );
        assert_eq!(
            (repo_row.goals.paused, repo_row.goals.until),
            (1, Some(now + 600))
        );
        assert_eq!((repo_row.changes, repo_row.changed_at), (1, Some(now - 50)));
        assert_eq!(repo_row.sessions.len(), 1);
        assert_eq!(
            (
                repo_row.ids.live.len(),
                repo_row.ids.patches.len(),
                repo_row.ids.failed.len()
            ),
            (3, 1, 1)
        );
        assert_eq!((all[1].goals.active, all[1].counts.done), (1, 1));
        assert_eq!(
            repo_row.summary,
            "1 patch waits · 1 goal paused · 2 running · 1 waiting · 1 failed · 2 done · 1 session · changed 50s ago · +1 worktree"
        );
        assert_eq!(all[1].summary, "1 done · 1 goal active");
        // Counts, states and ids only: no task or goal text leaves.
        let text = serde_json::to_string(&all).unwrap();
        assert!(!text.contains("SECRET"), "{text}");
        // The run list of a project takes its worktrees and its remote jobs along.
        let held = store
            .list()
            .unwrap()
            .into_iter()
            .filter(|r| holds(&s(&repo), r))
            .count();
        assert_eq!(held, 8);
        let _ = fs::remove_dir_all(&top);
    }
}
