//! Build disposable worker copies, collect their patches and preserve uncollected files.

use super::{
    LFS, PATCH, as_dir, check_patch, commit_tree, copy_index, frozen, git, git_with, own_index,
    parts, readable, root, stage, touched, tree, uncovered, unquote,
};
use crate::{
    process,
    types::{Failure, FailureKind, Result},
};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs::TryLockError,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::oneshot,
    time::{Instant, sleep},
};

/// Ignored directories every build or test run fills; nobody asks for them back.
const BUILD_DIRS: &[&str] = &[
    "__pycache__",
    "build",
    "coverage",
    "dist",
    "htmlcov",
    "node_modules",
    "target",
    "venv",
];

/// How long to wait for a turn at the worktrees of a repository: longer than another
/// has it whose Git hangs until its time is up.
const PATIENCE: Duration = Duration::from_secs(130);
/// What Git gets to finish an entry nobody waits for any more.
const GRACE: Duration = Duration::from_secs(3);

/// Adds or removes a worktree of the repository of `cwd`, one at a time over all
/// cores: for each, Git reads the entries of all worktrees, and it fails on one that
/// another Git is just writing or deleting. The lock is on the directory they share,
/// which puts no file into the repository.
async fn worktree(cwd: &Path, args: &[&str]) -> Result<()> {
    let common = git(cwd, &["rev-parse", "--git-common-dir"], &[]).await?;
    let turn = std::fs::File::open(cwd.join(common.trim_end()))?;
    let until = Instant::now() + PATIENCE;
    loop {
        match turn.try_lock() {
            Ok(()) => break,
            Err(TryLockError::Error(e)) => return Err(e.into()),
            Err(TryLockError::WouldBlock) => {}
        }
        if Instant::now() > until {
            return Err(Failure::new(
                FailureKind::LimitReached,
                "another run is still changing the worktrees of this repository; nothing was changed",
            ));
        }
        sleep(Duration::from_millis(5)).await;
    }
    let cwd = cwd.to_owned();
    let args = [&["worktree"], args].concat();
    let args: Vec<String> = args.into_iter().map(Into::into).collect();
    let (mut tell, told) = oneshot::channel();
    // A Git killed at the wrong moment leaves half an entry, on which every later
    // `git worktree` fails, also the one that is to remove it. So Git may finish, and
    // has the turn until then, when the caller is cancelled.
    tokio::spawn(async move {
        let _turn = turn;
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        tokio::select! {
            done = git(&cwd, &args, &[]) => drop(tell.send(done)),
            () = async { tell.closed().await; sleep(GRACE).await } => {}
        }
    });
    let done = told.await;
    done.map_err(|e| Failure::new(FailureKind::Interrupted, e.to_string()))?
        .map(drop)
}

/// Makes what a worker left in `dir` no repository for Git: their settings
/// could run a program when the user runs `git` there. Each `.git` is renamed,
/// and so is the `HEAD` of a folder laid out as a bare repository; one that
/// cannot be renamed, as where the worker made the new name a full folder, is
/// deleted, being the worker's. A `.git` at the top that leads nowhere stops Git
/// from looking further up. Names compare without case, as some file systems do.
fn inert(dir: &Path) -> std::io::Result<()> {
    let named = |name: &std::ffi::OsStr, as_: &str| {
        name.to_str().is_some_and(|n| n.eq_ignore_ascii_case(as_))
    };
    let mut todo = vec![dir.to_path_buf()];
    while let Some(at) = todo.pop() {
        let entries: Vec<_> = std::fs::read_dir(&at)?.collect::<std::io::Result<_>>()?;
        let bare = entries.iter().any(|e| named(&e.file_name(), "HEAD"))
            && entries.iter().any(|e| named(&e.file_name(), "objects"));
        for entry in entries {
            let (path, name) = (entry.path(), entry.file_name());
            if named(&name, ".git") || (bare && named(&name, "HEAD")) {
                let mut renamed = name.clone();
                renamed.push(".left-out");
                if std::fs::rename(&path, at.join(renamed)).is_err() {
                    if entry.file_type()?.is_dir() {
                        std::fs::remove_dir_all(&path)?;
                    } else {
                        std::fs::remove_file(&path)?;
                    }
                }
            } else if entry.file_type()?.is_dir() {
                todo.push(path);
            }
        }
    }
    std::fs::write(dir.join(".git"), "gitdir: /nonexistent/left-out\n")
}

/// Moves back what `shelve` moved, last first.
fn back(moved: &[(PathBuf, PathBuf)]) {
    for (from, dest) in moved.iter().rev() {
        let _ = std::fs::rename(dest, from);
    }
}

/// Identity of a worker's contribution, independent of the patch filename.
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct PatchIdentity {
    pub base: String,
    pub bytes: u64,
    pub tree: String,
}

/// What a worker left behind.
#[derive(Default)]
pub struct Change {
    pub identity: Option<PatchIdentity>,
    pub files: Vec<String>,
    /// Paths it made that no patch can carry.
    pub left_out: Vec<String>,
}

pub struct Checkout {
    /// The caller's repository; unknown for a copy taken over after a crash.
    pub repo: Option<PathBuf>,
    /// Untracked paths of the caller that are not in the copy.
    pub skipped: Vec<String>,
    pub base: String,
    pub path: PathBuf,
    /// Same place inside the copy as the caller's directory in the repository.
    pub cwd: PathBuf,
    /// What was written later is the worker's. By the clock of the file system.
    made: SystemTime,
}

/// The link to the repository is the last file written into a new copy.
fn made(at: &Path) -> SystemTime {
    std::fs::metadata(at.join(".git")).map_or(UNIX_EPOCH, |meta| touched(&meta))
}

/// Files of a repository to start copies from: an unreferenced commit, and the
/// untracked paths it left out.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Base {
    pub commit: String,
    /// The checkout's actual HEAD, not the synthetic commit of uncommitted files.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub head: String,
    pub skipped: Vec<String>,
}

impl Base {
    /// A change of HEAD during the snapshot leaves its baseline uncertain.
    pub(crate) async fn ensure_head(&self, repo: &Path) -> Result<()> {
        if git(repo, &["rev-parse", "--verify", "HEAD"], &[])
            .await?
            .trim()
            != self.head
        {
            return Err(Failure::invalid(
                "HEAD changed while preparing the files; review the base again",
            ));
        }
        Ok(())
    }

    /// Commits the working files of the repository of `cwd`, tracked and
    /// untracked, through the private `index`. The caller's index and refs stay as is.
    pub async fn take(cwd: &Path, index: &Path) -> Result<(PathBuf, Self)> {
        let repo = root(cwd).await.ok_or_else(|| {
            Failure::invalid("write and verify runs need a git repository to isolate changes in")
        })?;
        let snapshot = frozen(&repo, index).await;
        let _ = std::fs::remove_file(index);
        Ok((repo, snapshot?))
    }

    /// This base with `patches` put on it one after another, as far as each
    /// fits, through the private `index`: the new base, and for each patch why it
    /// did not fit. Writes what they change together to `out`, if anything.
    pub async fn stack(
        &self,
        repo: &Path,
        patches: &[&Path],
        index: &Path,
        out: &Path,
    ) -> Result<(Self, Vec<Option<String>>)> {
        let env = [("GIT_INDEX_FILE", index)];
        let stacked = async {
            git(repo, &["read-tree", &self.commit], &env).await?;
            let mut misfits = Vec::new();
            for patch in patches {
                let patch = patch.display().to_string();
                let apply = [
                    "apply",
                    "--cached",
                    "--whitespace=nowarn",
                    "--no-ignore-whitespace",
                ];
                let check = [&apply[..], &["--check", &patch]].concat();
                misfits.push(match git(repo, &check, &env).await {
                    Ok(_) => {
                        git(repo, &[&apply[..], &[&patch]].concat(), &env).await?;
                        None
                    }
                    Err(e) => Some(e.message),
                });
            }
            let tree = git(repo, &["write-tree"], &env).await?;
            Ok::<_, Failure>((tree.trim().to_string(), misfits))
        };
        let stacked = stacked.await;
        let _ = std::fs::remove_file(index);
        let (tree, misfits) = stacked?;
        let before = self::tree(repo, &self.commit).await?;
        if tree == before {
            let _ = std::fs::remove_file(out);
            return Ok((self.clone(), misfits));
        }
        let output = format!("--output={}", out.display());
        let args = [
            &["diff", "--binary", &output][..],
            &PATCH[..],
            &[&before, &tree],
        ]
        .concat();
        git(repo, &args, &[]).await?;
        let checked = check_patch(repo, &before, out, index, &tree).await;
        let _ = std::fs::remove_file(index);
        checked?;
        let date = git(repo, &["log", "-1", "--format=%ct", &self.commit], &[]).await?;
        let commit = commit_tree(repo, &tree, &self.commit, date.trim()).await?;
        Ok((
            Self {
                commit,
                head: self.head.clone(),
                skipped: self.skipped.clone(),
            },
            misfits,
        ))
    }
}

impl Checkout {
    /// Commits the working files, tracked and untracked, to an unreferenced
    /// object through a private index. The caller's index and refs stay as is.
    /// `from` starts the copy from those files instead, taken earlier.
    pub async fn create(cwd: &Path, at: &Path, from: Option<&Base>) -> Result<Self> {
        let index = at.with_extension("index");
        let (
            repo,
            Base {
                commit: base,
                skipped,
                ..
            },
        ) = match from {
            None => Base::take(cwd, &index).await?,
            Some(from) => {
                let repo = root(cwd).await.ok_or_else(|| {
                    Failure::invalid("write runs need a git repository to isolate changes in")
                })?;
                (repo, from.clone())
            }
        };
        let at_text = at.display().to_string();
        let add = [
            "add",
            "--quiet",
            "--detach",
            "--no-checkout",
            &at_text,
            &base,
        ];
        worktree(&repo, &add).await?;
        // The files can take long, as with Git LFS, and need no turn: copies get them
        // side by side, by the command that `git worktree add` itself runs.
        let files = ["reset", "--hard", "--quiet", "--no-recurse-submodules"];
        // Never let reset discover a parent repository if the copy lost its .git link.
        let env = [
            ("GIT_DIR", Path::new(".git")),
            ("GIT_WORK_TREE", Path::new(".")),
        ];
        if let Err(mut e) = git(at, &files, &env).await {
            Self::discard(&repo, at).await;
            e.message = e.message.replacen("git reset:", "git worktree:", 1);
            return Err(e);
        }
        let link = at.join(".git");
        std::fs::write(&link, std::fs::read(&link)?)?;
        let inner = std::fs::canonicalize(cwd)
            .ok()
            .and_then(|c| c.strip_prefix(&repo).map(Path::to_path_buf).ok())
            .unwrap_or_default();
        let cwd = at.join(inner);
        // Git does not keep a directory that holds only ignored files.
        std::fs::create_dir_all(&cwd)?;
        Ok(Self {
            repo: Some(repo),
            skipped: skipped.iter().map(|name| readable(name)).collect(),
            cwd,
            base,
            path: at.into(),
            made: made(at),
        })
    }

    /// Takes over a complete copy left by a dead owner.
    pub fn reopen(at: &Path, base: String) -> Self {
        Self {
            repo: None,
            skipped: Vec::new(),
            base,
            path: at.into(),
            cwd: at.into(),
            made: made(at),
        }
    }

    /// Lists the changed files and, if there are any, has Git itself write the
    /// patch: its bytes must survive line endings and encodings unchanged.
    pub async fn change(&self, patch: &Path) -> Result<Change> {
        let tmp = patch.with_extension("tmp");
        let _ = std::fs::remove_dir_all(&tmp);
        crate::store::private_dir(&tmp)?;
        let change = self.collect(patch, &tmp).await;
        let _ = std::fs::remove_dir_all(&tmp);
        change
    }

    /// The copy's own index stays as it is: a conflict must still be there if a
    /// crash makes another core do this again.
    async fn collect(&self, patch: &Path, tmp: &Path) -> Result<Change> {
        let index = tmp.join("index");
        match copy_index(&own_index(&self.path).await?, &index) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        // Git dies with the run if this core does, so the next one has it alone.
        let run = Path::new(self.path.file_name().unwrap_or_default());
        let env = [("GIT_INDEX_FILE", &*index), (process::RUN_ENV, run)];
        let mut left_out = stage(&self.path, &env, false).await?;
        let mut more = self.left_out(&env).await?;
        more.retain(|name| !left_out.contains(name));
        left_out.append(&mut more);
        let names = ["diff", "--cached", "--name-status", &self.base];
        let mut files = git(&self.path, &names, &env).await?;
        // Compare against the worker's base, not its index: a worker can run
        // `git add .`, and an untracked user file may already be in the base.
        // Suspected cache files stay recoverable on the shelf, not in the patch.
        let cache: Vec<_> = files
            .lines()
            .filter_map(|l| l.strip_prefix("A\t"))
            .filter(|name| python_cache(&self.path, &unquote(name)))
            .collect();
        if !cache.is_empty() {
            let args = ["update-index", "--force-remove", "--stdin"];
            let list = cache.join("\n") + "\n";
            git_with(&self.path, &args, &env, list.into_bytes()).await?;
            left_out.extend(cache.into_iter().map(String::from));
            files = git(&self.path, &names, &env).await?;
        }
        let named: HashSet<_> = left_out.iter().map(|name| unquote(name)).collect();
        let written = |path: &Path, later| later && !named.contains(path);
        let (marked, converted) = uncovered(&self.path, &env, self.made, written).await?;
        left_out.extend(marked);
        left_out.extend(self.lossy(&env, converted, &tmp.join("files")).await);
        let identity = if files.is_empty() {
            None
        } else {
            let output = format!("--output={}", patch.display());
            let args = ["--cached", "--binary", &output, &self.base];
            git(&self.path, &[&["diff"], &PATCH[..], &args].concat(), &env).await?;
            let tree = git(&self.path, &["write-tree"], &env)
                .await?
                .trim()
                .to_string();
            check_patch(&self.path, &self.base, patch, &tmp.join("check"), &tree).await?;
            Some(PatchIdentity {
                base: self.base.clone(),
                bytes: patch.metadata()?.len(),
                tree,
            })
        };
        Ok(Change {
            identity,
            files: files
                .lines()
                .map(|line| {
                    line.split('\t')
                        .map(readable)
                        .collect::<Vec<_>>()
                        .join("\t")
                })
                .collect(),
            left_out: left_out.iter().map(|name| readable(name)).collect(),
        })
    }

    /// Of files Git converts, names those that are not as it would write them for
    /// the index, which it does below `dir`.
    async fn lossy(
        &self,
        env: &[(&str, &Path)],
        mut names: Vec<String>,
        dir: &Path,
    ) -> Vec<String> {
        if names.is_empty() {
            return names;
        }
        let prefix = format!("--prefix={}/", dir.display());
        // Without its filter, a file of Git LFS comes as a pointer. The content is
        // in the store of LFS, which the copy shares with the repository.
        let args = [
            "-c",
            "filter.lfs.smudge=",
            "-c",
            "filter.lfs.process=",
            "-c",
            "filter.lfs.required=false",
            "checkout-index",
            "--force",
            "--stdin",
            &prefix,
        ];
        let list = names.join("\n") + "\n";
        // A file that a filter fails to write keeps its name in the list.
        let _ = git_with(&self.path, &args, env, list.into_bytes()).await;
        names.retain(|name| {
            let path = unquote(name);
            let Ok(out) = std::fs::read(dir.join(&path)) else {
                return true;
            };
            let same = |here: Vec<u8>| parts(&here).eq(parts(&out));
            !out.starts_with(LFS) && !std::fs::read(self.path.join(&path)).is_ok_and(same)
        });
        names
    }

    /// The copy starts without ignored files and with empty submodules, so what
    /// is there now is the worker's.
    async fn left_out(&self, env: &[(&str, &Path)]) -> Result<Vec<String>> {
        let args = [
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "--no-empty-directory",
        ];
        let built = |name: &str| {
            unquote(name).components().any(|part| {
                let part = part.as_os_str().to_string_lossy();
                BUILD_DIRS.contains(&&*part)
                    || part.ends_with(".egg-info")
                    || [".venv", ".tox", ".nox", ".next", ".coverage"].contains(&&*part)
                    || (part.starts_with('.') && part.ends_with("cache"))
            })
        };
        let ignored = git(&self.path, &args, env).await?;
        let mut out: Vec<String> = ignored
            .lines()
            .filter(|name| !built(name) && !name.ends_with(".pyc"))
            .map(Into::into)
            .collect();
        let index = git(&self.path, &["ls-files", "--stage"], env).await?;
        for line in index.lines().filter(|l| l.starts_with("160000 ")) {
            let name = line.split_once('\t').map_or("", |(_, name)| name);
            let dir = std::fs::read_dir(self.path.join(unquote(name)));
            if dir.is_ok_and(|mut entries| entries.next().is_some()) {
                out.push(as_dir(name));
            }
        }
        Ok(out)
    }

    /// Clears away a copy that was never finished.
    pub async fn discard(from: &Path, at: &Path) {
        let path = at.display().to_string();
        let args = ["remove", "--force", "--force", &path];
        let removed = worktree(from, &args).await.is_ok();
        let _ = std::fs::remove_dir_all(at);
        if !removed {
            // It refuses half a copy, but not one that is gone.
            let _ = worktree(from, &args).await;
        }
        let _ = std::fs::remove_file(at.with_extension("index"));
    }

    /// Moves `names`, as a change names what it left out, into `to` at the same
    /// places, then drops the copy. If one cannot move, or cannot be made inert,
    /// those that did go back and the copy stays.
    pub async fn shelve(self, names: &[String], to: &Path) -> std::result::Result<(), Box<Self>> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let private = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(to);
        let private = private
            .and_then(|()| std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o700)));
        if private.is_err() {
            return Err(Box::new(self));
        }
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        for name in names {
            let place = unquote(name);
            let (from, dest) = (self.path.join(&place), to.join(&place));
            // A folder that moved took the names under it along.
            if from.symlink_metadata().is_err() {
                continue;
            }
            let made = dest
                .parent()
                .is_some_and(|p| std::fs::create_dir_all(p).is_ok());
            if !made || std::fs::rename(&from, &dest).is_err() {
                back(&moved);
                return Err(Box::new(self));
            }
            moved.push((from, dest));
        }
        if inert(to).is_err() {
            back(&moved);
            return Err(Box::new(self));
        }
        self.remove().await;
        Ok(())
    }

    pub async fn remove(self) {
        let path = self.path.display().to_string();
        let args = ["remove", "--force", &path];
        if worktree(&self.path, &args).await.is_err() {
            // Git drops the leftover entry of a missing worktree by itself.
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn python_cache(root: &Path, path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str());
    if !matches!(ext, Some("pyc" | "pyo")) {
        return false;
    }
    let parent = path.parent().and_then(Path::file_name);
    let source = root.join(path.with_extension("py"));
    parent.is_some_and(|d| d == "__pycache__")
        || source.symlink_metadata().is_ok_and(|m| m.is_file())
}
