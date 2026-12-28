//! Looks at directories that may be on a disk which never answers, as a network share
//! whose server is gone: nothing here waits longer than it is told to.
use super::{GITFILE, clean, common, find, key};
use crate::runs::lock;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc::channel},
    time::{Duration, Instant},
};

/// Threads at once, those that hang included.
const THREADS: usize = 8;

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

struct Asking {
    threads: usize,
    /// What is being asked, and since when.
    disks: Vec<(PathBuf, Instant)>,
}

static ASKING: Mutex<Asking> = Mutex::new(Asking {
    threads: 0,
    disks: Vec::new(),
});

/// A place among the [`THREADS`].
struct Place;

impl Place {
    fn take() -> Option<Self> {
        let mut asking = lock(&ASKING);
        (asking.threads < THREADS).then(|| {
            asking.threads += 1;
            Self
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        lock(&ASKING).threads -= 1;
    }
}

/// `look` at each path. The paths come by the disk they are on: one that hangs costs a
/// thread and its own answers, which are then missing, and is left alone until it answers.
pub(super) fn ask<T: Send + 'static>(
    paths: BTreeMap<PathBuf, Vec<PathBuf>>,
    look: impl Fn(&Path) -> T + Send + Sync + 'static,
    patience: Duration,
) -> HashMap<PathBuf, T> {
    let until = Instant::now() + patience;
    let hangs = |disk: &Path| {
        let asking = lock(&ASKING);
        let mut disks = asking.disks.iter();
        // Another look may have begun just now, and that is no reason.
        disks.any(|(d, since)| d == disk && since.elapsed() >= patience / 2)
    };
    let work: VecDeque<_> = paths.into_iter().filter(|(d, _)| !hangs(d)).collect();
    let most = work.len().min(THREADS);
    let (work, look) = (Arc::new(Mutex::new(work)), Arc::new(look));
    let (tell, told) = channel();
    for started in 0..most {
        let mut place = Place::take();
        // Another look may be at work; one thread of our own is enough to go on.
        while started == 0 && place.is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
            place = Place::take();
        }
        let Some(place) = place else { break };
        let (work, look, tell) = (work.clone(), look.clone(), tell.clone());
        let thread = std::thread::Builder::new().name("oms-disk".into());
        let _ = thread.spawn(move || {
            let _place = place;
            loop {
                let Some((disk, paths)) = lock(&work).pop_front() else {
                    return;
                };
                let since = Instant::now();
                lock(&ASKING).disks.push((disk.clone(), since));
                let heard = paths.into_iter().all(|path| {
                    let answer = look(&path);
                    tell.send((path, answer)).is_ok()
                });
                let mut asking = lock(&ASKING);
                let own = asking
                    .disks
                    .iter()
                    .position(|d| *d == (disk.clone(), since));
                own.map(|at| asking.disks.swap_remove(at));
                drop(asking);
                if !heard {
                    return;
                }
            }
        });
    }
    drop(tell);
    let mut answers = HashMap::new();
    while let Ok((path, answer)) =
        told.recv_timeout(until.saturating_duration_since(Instant::now()))
    {
        answers.insert(path, answer);
    }
    answers
}
