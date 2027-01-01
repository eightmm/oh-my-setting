//! Repository overview and change counts from snapshots or existing patches.

use super::{alone, found, git, snapshot_in, tree, unquote};
use crate::types::{Failure, FailureKind, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Serialize)]
pub struct Changes {
    /// The files as they are now; None outside a repository.
    pub tree: Option<String>,
    /// The repository or worktree they are in.
    #[serde(skip)]
    pub root: PathBuf,
    /// What differs from `since`, apart from white space.
    pub files: Vec<Changed>,
    /// Without `since`: what is there but not in `tree`, ignored files included,
    /// and the files Git was told not to look at.
    #[serde(skip)]
    pub left_out: Vec<String>,
    /// A skipped or hidden input, as opposed to an ignored build product.
    #[serde(skip)]
    pub incomplete: bool,
}

#[derive(Debug, Serialize)]
pub struct Changed {
    pub path: String,
    /// None for a binary file.
    pub added: Option<u64>,
    pub deleted: Option<u64>,
}

/// What a status line shows. It reads only: not even Git's index is refreshed.
#[derive(Debug, Default, Serialize)]
pub struct Overview {
    /// The repository's own name, also in a linked worktree; None without files of one.
    pub name: Option<String>,
    pub linked: bool,
    /// None while no branch is checked out.
    pub branch: Option<String>,
    pub commit: Option<String>,
    /// Against the upstream as last fetched; None without one.
    pub ahead: Option<u64>,
    pub behind: Option<u64>,
    /// Files; one can be both staged and changed again.
    pub changed: u64,
    pub staged: u64,
    /// A new directory counts once: looking into it could take long.
    pub untracked: u64,
    pub conflicts: u64,
    /// Lines since the last commit, without untracked files; None where Git lacks a file to
    /// count them.
    pub added: Option<u64>,
    pub deleted: Option<u64>,
    /// A repository without files of its own, whose linked worktrees may have some.
    #[serde(skip)]
    pub bare: bool,
}

pub async fn overview(cwd: &Path) -> Result<Overview> {
    let mut seen = Overview::default();
    let args = [
        "rev-parse",
        "--is-inside-work-tree",
        "--git-dir",
        "--git-common-dir",
    ];
    let out = match git(cwd, &args, &[]).await {
        Ok(out) => out,
        Err(e) if e.message.contains("not a git repository") => return Ok(seen),
        Err(e) => return Err(e),
    };
    let mut lines = out.lines();
    if lines.next() != Some("true") {
        seen.bare = true;
        return Ok(seen);
    }
    // Relative to `cwd`, and `--path-format` is missing before Git 2.31.
    let mut dirs = lines.map(|dir| cwd.join(dir).canonicalize());
    let (Some(Ok(own)), Some(Ok(common))) = (dirs.next(), dirs.next()) else {
        return Err(Failure::new(
            FailureKind::Unknown,
            "Git names no directory of its own",
        ));
    };
    seen.linked = own != common;
    // A bare repository with worktrees has no directory around it, but a name.
    let name = match common.file_name() {
        Some(dir) if dir == ".git" => common.parent().and_then(Path::file_name),
        dir => dir,
    };
    seen.name = name.map(|n| n.to_string_lossy().into_owned());
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "--untracked-files=normal",
    ];
    let state = match git(cwd, &args, &alone()).await {
        // To know a renamed file it may need one that a partial clone lacks. Then that counts twice.
        Err(e) if e.kind == FailureKind::InvalidRequest => {
            git(cwd, &[&args[..], &["--no-renames"]].concat(), &alone()).await?
        }
        state => state?,
    };
    for line in state.lines() {
        let mut words = line.split(' ');
        match words.next() {
            Some("#") => match (words.next(), words.next()) {
                (Some("branch.oid"), Some(id)) if id != "(initial)" => {
                    seen.commit = Some(crate::scrub::head(id, 8).into());
                }
                (Some("branch.head"), Some(name)) if name != "(detached)" => {
                    seen.branch = Some(name.into());
                }
                (Some("branch.ab"), Some(ahead)) => {
                    // Signed, as in `+1 -2`.
                    seen.ahead = ahead.strip_prefix('+').and_then(|n| n.parse().ok());
                    let behind = words.next().and_then(|n| n.strip_prefix('-'));
                    seen.behind = behind.and_then(|n| n.parse().ok());
                }
                _ => {}
            },
            Some("1" | "2") => {
                let state = words.next().unwrap_or_default();
                seen.changed += 1;
                seen.staged += u64::from(!state.starts_with('.'));
            }
            Some("u") => {
                seen.changed += 1;
                seen.conflicts += 1;
            }
            Some("?") => seen.untracked += 1,
            _ => {}
        }
    }
    (seen.added, seen.deleted) = (Some(0), Some(0));
    if seen.changed > 0 && seen.commit.is_some() {
        // `git diff` writes the index where a file was only touched, whatever the locks.
        let args = ["diff-index", "--shortstat", "--no-ext-diff", "-M", "HEAD"];
        let Ok(text) = git(cwd, &args, &alone()).await else {
            (seen.added, seen.deleted) = (None, None);
            return Ok(seen);
        };
        for part in text.trim().split(", ") {
            let count = part.split(' ').next().and_then(|n| n.parse().ok());
            if part.contains("insertion") {
                seen.added = count;
            } else if part.contains("deletion") {
                seen.deleted = count;
            }
        }
    }
    Ok(seen)
}

/// The state of the files, tracked or not, and how it differs from an earlier
/// one. `index` is a path for a temporary file; the caller's index stays as it is.
pub async fn changes(cwd: &Path, since: Option<&str>, index: &Path) -> Result<Changes> {
    changes_with(cwd, since, index, None).await
}

/// Observe a tree ID without retaining any new blobs in the repository.
pub(crate) async fn observe(cwd: &Path, index: &Path, objects: &Path) -> Result<Changes> {
    changes_with(cwd, None, index, Some(objects)).await
}

async fn changes_with(
    cwd: &Path,
    since: Option<&str>,
    index: &Path,
    objects: Option<&Path>,
) -> Result<Changes> {
    // Resolve the worktree, its own index and the shared object store in one Git view.
    let args = [
        "rev-parse",
        "--show-toplevel",
        "--git-path",
        "index",
        "--git-path",
        "objects",
    ];
    let paths = match git(cwd, &args, &[]).await {
        Ok(paths) => paths,
        Err(e)
            if e.message.contains("not a git repository")
                || e.message.contains("must be run in a work tree") =>
        {
            return Ok(Changes::default());
        }
        Err(e) => return Err(e),
    };
    let mut paths = paths.split_terminator('\n');
    let (Some(root), Some(own), Some(shared), None) =
        (paths.next(), paths.next(), paths.next(), paths.next())
    else {
        return Err(Failure::invalid("ambiguous Git paths"));
    };
    let root = PathBuf::from(root);
    let mut env = vec![("GIT_INDEX_FILE", index)];
    let alternates;
    if let Some(objects) = objects {
        alternates = cwd.join(shared).canonicalize()?;
        // Git interprets a colon as an alternate directory separator.
        if alternates.as_os_str().as_encoded_bytes().contains(&b':') {
            return Err(Failure::invalid(
                "cannot observe a Git object path containing a colon",
            ));
        }
        env.push(("GIT_OBJECT_DIRECTORY", objects));
        env.push(("GIT_ALTERNATE_OBJECT_DIRECTORIES", &alternates));
    }
    let look = async {
        let (now, mut left_out) = snapshot_in(&root, &cwd.join(own), index, &env).await?;
        let mut incomplete = !left_out.is_empty();
        if since.is_none() {
            let args = [
                "status",
                "--porcelain",
                "--ignore-submodules=none",
                "--ignored=matching",
                "-uall",
            ];
            let all = git(&root, &args, &env).await?;
            // Against the private, just-staged index, unstaged changes are
            // inputs absent from the tree (e.g. a dirty nested worktree).
            incomplete |= all
                .lines()
                .any(|line| !line.starts_with("!! ") && line.as_bytes().get(1) != Some(&b' '));
            left_out.extend(
                all.lines()
                    .filter_map(|l| Some(l.strip_prefix("!! ")?.into())),
            );
            let all = git(&root, &["ls-files", "-v"], &env).await?;
            let marked = all.lines().filter(|l| !l.starts_with("H "));
            let marked = marked.filter_map(|l| Some(l.split_once(' ')?.1));
            let file = |name: &&str| found(&root, &unquote(name)).is_some_and(|m| !m.is_dir());
            let ignored = left_out.len();
            left_out.extend(marked.filter(file).map(Into::into));
            incomplete |= left_out.len() != ignored;
        }
        Ok::<_, Failure>((now, left_out, incomplete))
    }
    .await;
    let _ = std::fs::remove_file(index);
    let (now, left_out, incomplete) = look?;
    let files = match since {
        Some(since) => differ(&root, &tree(&root, since).await?, &now).await?,
        None => Vec::new(),
    };
    Ok(Changes {
        tree: Some(now),
        root,
        files,
        left_out,
        incomplete,
    })
}

/// Lines a patch adds to and removes from each file.
pub async fn counts(patch: &Path) -> Result<Vec<Changed>> {
    let dir = patch.parent().unwrap_or(Path::new("/"));
    // Inside a repository Git would skip the paths outside of it.
    let env = [("GIT_CEILING_DIRECTORIES", dir.parent().unwrap_or(dir))];
    let args = ["apply", "--numstat", &patch.display().to_string()];
    Ok(numstat(&git(dir, &args, &env).await?).collect())
}

fn numstat(text: &str) -> impl Iterator<Item = Changed> {
    text.lines().map(|line| {
        let mut parts = line.splitn(3, '\t');
        let mut count = || parts.next().and_then(|n| n.parse().ok());
        let (added, deleted) = (count(), count());
        let path = unquote(parts.next().unwrap_or_default());
        Changed {
            path: path.to_string_lossy().into_owned(),
            added,
            deleted,
        }
    })
}

/// The files in which two states differ by more than white space.
pub(crate) async fn differ(root: &Path, since: &str, now: &str) -> Result<Vec<Changed>> {
    if since == now {
        return Ok(Vec::new());
    }
    let args = [
        "diff",
        "--numstat",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "-w",
        "--ignore-blank-lines",
        since,
        now,
    ];
    let moved = |f: &Changed| (f.added, f.deleted) != (Some(0), Some(0));
    Ok(numstat(&git(root, &args, &[]).await?)
        .filter(moved)
        .collect())
}
