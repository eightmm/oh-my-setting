//! Looks at directories that may be on a disk which never answers, as a network share
//! whose server is gone: nothing here waits longer than it is told to.
use super::{GITFILE, clean, common, find, key, under};
use crate::runs::lock;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{RecvTimeoutError, channel},
    },
    time::{Duration, Instant},
};

/// Threads at once, those that hang included.
const THREADS: usize = 8;
/// How long the looks of one call may take together, also on a disk that is only slow.
const LONGEST: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub(super) enum Found {
    There(Arc<Spot>),
    Missing,
    /// Something kept us from looking, as missing rights or a stale share do.
    Refused,
}

/// What is known of a directory that is there.
#[derive(Debug)]
pub(super) struct Spot {
    /// The directory itself, links resolved.
    pub real: PathBuf,
    /// The main worktree of its repository, or the directory itself outside Git.
    pub root: PathBuf,
    /// The linked worktree it is in.
    pub worktree: Option<PathBuf>,
    /// `.git` is a file at `root`: a submodule, or a worktree whose repository moved.
    pub gitfile: bool,
    pub key: Option<String>,
    pub ident: Option<String>,
    /// Of the directory itself.
    own: Option<String>,
    pub mount: Option<PathBuf>,
}

impl Spot {
    /// Whether another repository is here than the one with `ident`. The number of a
    /// device can change with a restart, and a directory can become a repository.
    pub fn replaces(&self, ident: Option<&str>) -> bool {
        let inode = |id: &str| id.rsplit(':').next().map(String::from);
        let Some(then) = ident.and_then(inode) else {
            return false;
        };
        let mut now = [&self.ident, &self.own].into_iter().flatten();
        !now.any(|id| inode(id).as_ref() == Some(&then))
    }
}

pub(super) fn look(path: &Path) -> Found {
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => {}
        // A file is where the directory, or one above it, was.
        Ok(_) => return Found::Missing,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Found::Missing;
        }
        Err(_) => return Found::Refused,
    }
    let (main, linked) = find(&clean(path));
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let (own, root) = (real(path), real(&main));
    let worktree = linked.map(|w| real(&w));
    let ident = |p: &Path| {
        fs::metadata(p)
            .ok()
            .map(|m| format!("{}:{}", m.dev(), m.ino()))
    };
    // The registry is JSON, which has no other names.
    if root.to_str().is_none() || worktree.as_ref().is_some_and(|w| w.to_str().is_none()) {
        return Found::Refused;
    }
    let git = fs::metadata(root.join(".git"));
    Found::There(Arc::new(Spot {
        gitfile: git.is_ok_and(|m| m.is_file() && m.len() <= GITFILE),
        key: key(&root),
        ident: common(&root).and_then(|git| ident(&git)),
        own: ident(&own),
        mount: mount(&root),
        real: own,
        root,
        worktree,
    }))
}

/// The topmost directory above `root` on the same device. The path is kept and not the
/// device, whose number changes.
fn mount(root: &Path) -> Option<PathBuf> {
    let device = |p: &Path| fs::metadata(p).ok().map(|m| m.dev());
    let own = device(root)?;
    let same = root.ancestors().take_while(|p| device(p) == Some(own));
    same.last().map(Path::to_path_buf)
}

/// The mount of a path that was never seen, from the nearest directory above it that is
/// there. None if that one is empty: a disk that is not mounted now may belong on it.
pub(super) fn above(path: &Path) -> Option<PathBuf> {
    let above = path.ancestors().skip(1).find(|p| p.is_dir())?;
    let empty = fs::read_dir(above).ok()?.next().is_none();
    (!empty).then(|| mount(above)).flatten()
}

/// Whether another disk than the one above it is still mounted at `path`.
pub(super) fn mounted(path: &Path) -> bool {
    let device = |p: &Path| fs::metadata(p).ok().map(|m| m.dev());
    let above = path.parent().and_then(device);
    device(path).is_some_and(|own| Some(own) != above)
}

/// What each thread touches now, and since when.
static ASKING: Mutex<BTreeMap<u64, (PathBuf, Instant)>> = Mutex::new(BTreeMap::new());

/// A place among the [`THREADS`].
struct Place(u64);

impl Place {
    fn take() -> Option<Self> {
        let mut asking = lock(&ASKING);
        let next = asking.last_key_value().map_or(0, |(last, _)| last + 1);
        (asking.len() < THREADS).then(|| {
            asking.insert(next, (PathBuf::new(), Instant::now()));
            Self(next)
        })
    }

    fn at(&self, path: &Path) {
        lock(&ASKING).insert(self.0, (path.to_path_buf(), Instant::now()));
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        lock(&ASKING).remove(&self.0);
    }
}

/// `look` at each path, with a limit on the wait for each step and not for all of them.
pub(super) fn ask<T: Send + 'static>(
    paths: Vec<PathBuf>,
    look: impl Fn(&Path) -> T + Send + Sync + 'static,
    patience: Duration,
) -> HashMap<PathBuf, T> {
    let touch = |dir: &Path| {
        let _ = fs::metadata(dir);
    };
    ask_by(paths, touch, look, patience)
}

/// The directories above a path are touched first, one by one from the top. So it is
/// known which one hangs: that costs a thread and the answers below it, and nothing else.
/// Nothing below it is asked again until it answers.
pub(super) fn ask_by<T: Send + 'static>(
    paths: Vec<PathBuf>,
    touch: impl Fn(&Path) + Send + Sync + 'static,
    look: impl Fn(&Path) -> T + Send + Sync + 'static,
    patience: Duration,
) -> HashMap<PathBuf, T> {
    // One call at a time, or each would lose a thread to the same disk.
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = lock(&TURN);
    let until = Instant::now() + LONGEST;
    let work = Arc::new(Mutex::new(VecDeque::from(paths)));
    let (touch, look) = (Arc::new(touch), Arc::new(look));
    let mut answers = HashMap::new();
    while Instant::now() < until {
        let asking = lock(&ASKING);
        let hung = asking.values().filter(|(_, at)| at.elapsed() >= patience);
        let hung: Vec<_> = hung.map(|(path, _)| path.clone()).collect();
        drop(asking);
        lock(&work).retain(|p| !hung.iter().any(|h| under(p, h)));
        if lock(&work).is_empty() {
            break;
        }
        let Some(place) = Place::take() else { break };
        let own = place.0;
        let (work, touch, look) = (work.clone(), touch.clone(), look.clone());
        let (tell, told) = channel();
        let thread = std::thread::Builder::new().name("oms-disk".into());
        let started = thread.spawn(move || {
            let mut touched = HashSet::new();
            loop {
                let Some(path) = lock(&work).pop_front() else {
                    return;
                };
                let above: Vec<_> = path.ancestors().skip(1).collect();
                for dir in above.into_iter().rev() {
                    if touched.insert(dir.to_path_buf()) {
                        place.at(dir);
                        touch(dir);
                    }
                }
                place.at(&path);
                let answer = look(&path);
                // Nobody listens any more to one that hung.
                if tell.send((path, answer)).is_err() {
                    return;
                }
            }
        });
        if started.is_err() {
            break;
        }
        loop {
            let since = lock(&ASKING).get(&own).map(|(_, at)| at.elapsed());
            let left = patience.saturating_sub(since.unwrap_or_default());
            let left = left.min(until.saturating_duration_since(Instant::now()));
            match told.recv_timeout(left) {
                Ok((path, answer)) => _ = answers.insert(path, answer),
                Err(RecvTimeoutError::Timeout) if left.is_zero() => break,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
    }
    answers
}
