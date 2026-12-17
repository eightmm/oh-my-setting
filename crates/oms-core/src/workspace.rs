//! Git access. A write worker gets a disposable worktree holding a snapshot of
//! the caller's current files; its result is a patch the caller may apply.
use crate::{
    process::{self, Spec},
    types::{Failure, FailureKind, Result},
};
use serde::Serialize;
use std::{
    ffi::OsString,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_DIFF: usize = 200 * 1024;

/// An untracked file above this size stays out of a copy: Git would store it in
/// the repository for every run.
const MAX_FILE: u64 = 20 << 20;
const MAX_UNTRACKED: u64 = 200 << 20;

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

/// Options that keep a user's settings from making a patch `git apply` refuses.
pub(crate) const PATCH: [&str; 7] = [
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--submodule=short",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "-U3",
];

/// For lists and diffs that are only read.
pub(crate) const PLAIN_NAMES: [&str; 2] = ["-c", "core.quotePath=false"];

pub(crate) async fn git(cwd: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<String> {
    git_with(cwd, args, env, Vec::new()).await
}

pub(crate) async fn git_with(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &Path)],
    stdin: Vec<u8>,
) -> Result<String> {
    let mut vars: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| matches!(k.as_str(), "PATH" | "HOME" | "XDG_CONFIG_HOME" | "LANG"))
        .collect();
    vars.push(("GIT_OPTIONAL_LOCKS".into(), "0".into()));
    // Some answers are read as text.
    vars.push(("LC_ALL".into(), "C".into()));
    vars.extend(
        env.iter()
            .map(|(k, v)| (k.to_string(), v.display().to_string())),
    );
    // Hooks of the repository have no say here.
    let mut full: Vec<OsString> = [
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
        // Every name arrives exactly, in a form Git also reads back.
        "-c",
        "core.quotePath=true",
    ]
    .map(Into::into)
    .into();
    full.extend(args.iter().map(OsString::from));
    let (code, out, err) = process::capture(Spec {
        program: "git".into(),
        args: full,
        env: vars,
        merged: false,
        cwd: cwd.into(),
        stdin,
        hold_stdin: false,
        timeout: Duration::from_secs(120),
    })
    .await?;
    if code == 0 {
        Ok(out)
    } else {
        Err(Failure::new(
            FailureKind::InvalidRequest,
            format!("git {}: {}", args.first().unwrap_or(&""), err.trim()),
        ))
    }
}

pub async fn root(cwd: &Path) -> Option<PathBuf> {
    let out = git(cwd, &["rev-parse", "--show-toplevel"], &[])
        .await
        .ok()?;
    Some(PathBuf::from(out.trim_end()))
}

/// The files below a directory that Git does not ignore, one per line, cut where
/// the list gets long. None outside a repository.
pub async fn files(cwd: &Path) -> Option<String> {
    let list = async |which: &[&str]| {
        let args = [&PLAIN_NAMES[..], &["ls-files"], which].concat();
        git(cwd, &args, &[]).await.ok()
    };
    let all = list(&["--cached", "--others", "--exclude-standard"]).await?;
    let gone = list(&["--deleted"]).await?;
    let gone: std::collections::HashSet<&str> = gone.lines().collect();
    let all: Vec<&str> = all.lines().filter(|file| !gone.contains(file)).collect();
    let shown = all[..all.len().min(300)].join("\n") + "\n";
    let mut shown = crate::scrub::head(&shown, 8 * 1024).to_string();
    if shown.lines().count() < all.len() {
        shown.push_str("\n[more files are not listed]\n");
    }
    Some(shown)
}

/// The change under review, for a reviewer that has no shell: what is not
/// committed, everything since a commit or branch, or `A..B`.
pub async fn diff(cwd: &Path, base: Option<&str>) -> Result<Option<String>> {
    let Some(root) = root(cwd).await else {
        return match base {
            Some(_) => Err(Failure::invalid("`base` needs a git repository")),
            None => Ok(None),
        };
    };
    let mut upto = None;
    let from = match base {
        // Two fixed states, such as before and after a turn.
        Some(range) if range.contains("..") => {
            let (a, b) = range.split_once("..").unwrap_or_default();
            upto = Some(tree(&root, b).await?);
            tree(&root, a).await?
        }
        Some(base) => {
            let commit = format!("{base}^{{commit}}");
            let args = ["rev-parse", "--verify", "-q", "--end-of-options", &commit];
            let commit = git(&root, &args, &[]).await.map_err(|_| {
                Failure::invalid(format!("base `{base}` is not a commit or branch here"))
            })?;
            // Where the branches parted, so that others' later work stays out.
            let args = ["merge-base", commit.trim(), "HEAD"];
            git(&root, &args, &[]).await?.trim().to_string()
        }
        None => {
            let args = ["rev-parse", "--verify", "-q", "HEAD"];
            let head = git(&root, &args, &[]).await;
            if head.is_ok() { "HEAD" } else { "--cached" }.to_string()
        }
    };
    let mut args = PLAIN_NAMES.to_vec();
    args.extend(["diff", "--no-ext-diff", "--no-textconv", "--no-color"]);
    args.push(&from);
    args.extend(upto.as_deref());
    let mut text = git(&root, &args, &[]).await?;
    let new = match upto {
        Some(_) => String::new(),
        None => {
            let args = ["ls-files", "--others", "--exclude-standard"];
            git(&root, &[&PLAIN_NAMES[..], &args].concat(), &[]).await?
        }
    };
    if text.len() > MAX_DIFF {
        let cut = crate::scrub::head(&text, MAX_DIFF).len();
        let rest = text.len() - cut;
        text.truncate(cut);
        text.push_str(&format!(
            "\n[diff cut: {rest} more bytes; read the files]\n"
        ));
    }
    if !new.is_empty() {
        text.push_str("\nUntracked files (read them directly):\n");
        text.push_str(crate::scrub::head(&new, 8 * 1024));
    }
    Ok((!text.trim().is_empty()).then_some(text))
}

pub(crate) async fn tree(root: &Path, name: &str) -> Result<String> {
    let wanted = format!("{name}^{{tree}}");
    let args = ["rev-parse", "--verify", "-q", "--end-of-options", &wanted];
    let found = git(root, &args, &[]).await;
    found
        .map(|id| id.trim().to_string())
        .map_err(|_| Failure::invalid(format!("`{name}` is not a commit, branch or tree here")))
}

#[derive(Debug, Default, Serialize)]
pub struct Changes {
    /// The files as they are now; None outside a repository.
    pub tree: Option<String>,
    /// What differs from `since`, apart from white space.
    pub files: Vec<Changed>,
    /// Without `since`: what is there but not in `tree`, ignored files included.
    #[serde(skip)]
    pub left_out: Vec<String>,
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
    /// Lines since the last commit, without untracked files.
    pub added: u64,
    pub deleted: u64,
}

pub async fn overview(cwd: &Path) -> Result<Overview> {
    let mut seen = Overview::default();
    let args = ["rev-parse", "--git-dir", "--git-common-dir"];
    let dirs = match git(cwd, &args, &[]).await {
        Ok(dirs) => dirs,
        Err(e) if e.message.contains("not a git repository") => return Ok(seen),
        Err(e) => return Err(e),
    };
    let args = ["rev-parse", "--is-inside-work-tree"];
    if git(cwd, &args, &[]).await?.trim() != "true" {
        return Ok(seen);
    }
    // Relative to `cwd`, and `--path-format` is missing before Git 2.31.
    let mut dirs = dirs.lines().map(|dir| cwd.join(dir).canonicalize());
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
    for line in git(cwd, &args, &[]).await?.lines() {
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
    if seen.changed > 0 && seen.commit.is_some() {
        let args = ["diff", "--shortstat", "--no-ext-diff", "HEAD"];
        let text = git(cwd, &args, &[]).await?;
        for part in text.trim().split(", ") {
            let count = part.split(' ').next().and_then(|n| n.parse().ok());
            if part.contains("insertion") {
                seen.added = count.unwrap_or(0);
            } else if part.contains("deletion") {
                seen.deleted = count.unwrap_or(0);
            }
        }
    }
    Ok(seen)
}

/// The state of the files, tracked or not, and how it differs from an earlier
/// one. `index` is a path for a temporary file; the caller's index stays as it is.
pub async fn changes(cwd: &Path, since: Option<&str>, index: &Path) -> Result<Changes> {
    let Some(root) = root(cwd).await else {
        return Ok(Changes::default());
    };
    let env = [("GIT_INDEX_FILE", index)];
    let look = async {
        let (now, mut left_out) = snapshot(&root, index).await?;
        if since.is_none() {
            let args = ["status", "--porcelain", "--ignored=matching", "-uall"];
            let all = git(&root, &args, &env).await?;
            left_out.extend(
                all.lines()
                    .filter_map(|l| Some(l.strip_prefix("!! ")?.into())),
            );
        }
        Ok::<_, Failure>((now, left_out))
    }
    .await;
    let _ = std::fs::remove_file(index);
    let (now, left_out) = look?;
    let files = match since {
        Some(since) => differ(&root, &tree(&root, since).await?, &now).await?,
        None => Vec::new(),
    };
    Ok(Changes {
        tree: Some(now),
        files,
        left_out,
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

/// Writes the files as they are now into the object store and returns the tree,
/// with the paths that were left out.
pub(crate) async fn snapshot(root: &Path, index: &Path) -> Result<(String, Vec<String>)> {
    let env = [("GIT_INDEX_FILE", index)];
    // A copy of the real index knows which files did not change.
    let own = git(root, &["rev-parse", "--git-path", "index"], &[]).await?;
    if copy_index(&root.join(own.trim_end()), index).is_err()
        && git(root, &["rev-parse", "--verify", "-q", "HEAD"], &[])
            .await
            .is_ok()
    {
        git(root, &["read-tree", "HEAD"], &env).await?;
    }
    let skipped = stage(root, &env, true).await?;
    let tree = git(root, &["write-tree"], &env).await?;
    Ok((tree.trim().to_string(), skipped))
}

/// Git looks closer at files as new as the index. A copy with a later time would
/// hide an edit of the same size made in the second of the last commit.
fn copy_index(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    let time = std::fs::metadata(from)?.modified()?;
    std::fs::File::options()
        .write(true)
        .open(to)?
        .set_modified(time)
}

/// A path as Git prints it: plain, or quoted with C escapes.
pub(crate) fn unquote(name: &str) -> PathBuf {
    let Some(body) = name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) else {
        return name.into();
    };
    let mut out = Vec::new();
    let mut rest = body.bytes().peekable();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        out.push(match rest.next() {
            Some(digit @ b'0'..=b'7') => {
                let mut value = u32::from(digit - b'0');
                for _ in 0..2 {
                    value = value * 8 + u32::from(rest.next().unwrap_or(b'0') - b'0');
                }
                value as u8
            }
            Some(b't') => b'\t',
            Some(b'n') => b'\n',
            Some(b'r') => b'\r',
            Some(b'a') => 7,
            Some(b'b') => 8,
            Some(b'f') => 12,
            Some(b'v') => 11,
            Some(other) => other,
            None => break,
        });
    }
    std::ffi::OsString::from_vec(out).into()
}

/// A name for a reader: quoted only where special characters make it necessary.
fn readable(name: &str) -> String {
    let special = |c: char| c.is_control() || c == '"' || c == '\\';
    match unquote(name).to_str() {
        Some(plain) if !plain.contains(special) => plain.into(),
        _ => name.into(),
    }
}

/// Brings the index `env` names to what is on disk and returns the names it
/// leaves out. Unlike `git add` this also takes files outside a sparse checkout,
/// and one that is gone again is no error.
async fn stage(repo: &Path, env: &[(&str, &Path)], limited: bool) -> Result<Vec<String>> {
    let args = ["diff-files", "--name-status", "--ignore-submodules=dirty"];
    let changed = git(repo, &args, env).await?;
    let (mut take, mut gone) = (Vec::new(), Vec::new());
    for (status, name) in changed.lines().filter_map(|line| line.split_once('\t')) {
        let list = if status == "D" { &mut gone } else { &mut take };
        list.extend_from_slice(name.as_bytes());
        list.push(b'\n');
    }
    if !gone.is_empty() {
        // `--remove` refuses a file whose directory is a link now.
        let args = ["update-index", "--force-remove", "--stdin"];
        git_with(repo, &args, env, gone).await?;
    }
    let list = git(repo, &["ls-files", "--others", "--exclude-standard"], env).await?;
    let (mut skip, mut total) = (Vec::new(), 0);
    for name in list.lines() {
        // A nested repository is listed as a directory; Git cannot snapshot it.
        let path = repo.join(unquote(name));
        let size = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => std::fs::File::open(&path).ok().map(|_| meta.len()),
            Ok(meta) if meta.is_symlink() => Some(0),
            _ => None,
        };
        match size {
            Some(size) if size <= MAX_FILE || !limited => {
                total += size;
                take.extend_from_slice(name.as_bytes());
                take.push(b'\n');
            }
            _ => skip.push(name.to_string()),
        }
    }
    if total > MAX_UNTRACKED && limited {
        return Err(Failure::invalid(format!(
            "the untracked files add up to {} MB, too much to copy; \
             ignore or commit the large ones",
            total >> 20
        )));
    }
    if !take.is_empty() {
        let args = ["update-index", "--add", "--remove", "--replace", "--stdin"];
        git_with(repo, &args, env, take).await?;
    }
    Ok(skip)
}

/// Puts a patch on exactly the files it was made from, so that every hunk is in
/// its place. Only the private index `env` names is written.
pub(crate) async fn patched(
    repo: &Path,
    base: &str,
    patch: &Path,
    env: &[(&str, &Path)],
) -> Result<()> {
    git(repo, &["read-tree", base], env).await?;
    let patch = patch.display().to_string();
    let args = ["apply", "--cached", "--whitespace=nowarn"];
    let args = [&args[..], &["--no-ignore-whitespace", &patch]].concat();
    git(repo, &args, env).await.map(drop)
}

/// What a worker left behind.
#[derive(Default)]
pub struct Change {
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
}

impl Checkout {
    /// Commits the working files, tracked and untracked, to an unreferenced
    /// object through a private index. The caller's index and refs stay as is.
    pub async fn create(cwd: &Path, at: &Path) -> Result<Self> {
        let repo = root(cwd).await.ok_or_else(|| {
            Failure::invalid("write and verify runs need a git repository to isolate changes in")
        })?;
        let index = at.with_extension("index");
        let snapshot = async {
            let head = git(&repo, &["rev-parse", "--verify", "HEAD"], &[]).await?;
            let (tree, skipped) = snapshot(&repo, &index).await?;
            let args = [
                "-c",
                "user.name=oms-v2",
                "-c",
                "user.email=oms-v2@localhost",
                "-c",
                "commit.gpgSign=false",
                "commit-tree",
                &tree,
                "-p",
                head.trim(),
                "-m",
                "oms-v2 worker snapshot",
            ];
            let base = git(&repo, &args, &[]).await?;
            Ok::<_, Failure>((base, skipped))
        }
        .await;
        let _ = std::fs::remove_file(&index);
        let (base, skipped) = snapshot?;
        let base = base.trim().to_string();
        let at_text = at.display().to_string();
        git(
            &repo,
            &["worktree", "add", "--quiet", "--detach", &at_text, &base],
            &[],
        )
        .await?;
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
        })
    }

    /// Takes over a complete copy left by a dead owner.
    pub fn reopen(at: &Path, base: String) -> Self {
        // Git that was killed with its owner leaves its lock. The worker could
        // have written the link, so only the place made for this copy counts.
        let link = std::fs::read_to_string(at.join(".git")).unwrap_or_default();
        let admin = Path::new(link.trim_end().strip_prefix("gitdir: ").unwrap_or_default());
        if admin.parent().is_some_and(|dir| dir.ends_with("worktrees"))
            && admin.file_name() == at.file_name()
        {
            let _ = std::fs::remove_file(admin.join("index.lock"));
        }
        Self {
            repo: None,
            skipped: Vec::new(),
            base,
            path: at.into(),
            cwd: at.into(),
        }
    }

    /// Lists the changed files and, if there are any, has Git itself write the
    /// patch: its bytes must survive line endings and encodings unchanged.
    pub async fn change(&self, patch: &Path) -> Result<Change> {
        let mut left_out = stage(&self.path, &[], false).await?;
        left_out.extend(self.left_out().await?);
        let names = ["diff", "--cached", "--name-status", &self.base];
        let files = git(&self.path, &names, &[]).await?;
        if !files.is_empty() {
            let output = format!("--output={}", patch.display());
            let args = ["--cached", "--binary", &output, &self.base];
            git(&self.path, &[&["diff"], &PATCH[..], &args].concat(), &[]).await?;
            self.check(patch).await?;
        }
        Ok(Change {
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

    /// Git reports success for a patch that a full disk cut short.
    async fn check(&self, patch: &Path) -> Result<()> {
        let index = patch.with_extension("index");
        let env = [("GIT_INDEX_FILE", &*index)];
        let whole = patched(&self.path, &self.base, patch, &env).await;
        let _ = std::fs::remove_file(index);
        whole
    }

    /// The copy starts without ignored files and with empty submodules, so what
    /// is there now is the worker's.
    async fn left_out(&self) -> Result<Vec<String>> {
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
        let ignored = git(&self.path, &args, &[]).await?;
        let mut out: Vec<String> = ignored
            .lines()
            .filter(|name| !built(name) && !name.ends_with(".pyc"))
            .map(Into::into)
            .collect();
        let index = git(&self.path, &["ls-files", "--stage"], &[]).await?;
        for line in index.lines().filter(|l| l.starts_with("160000 ")) {
            let name = line.split_once('\t').map_or("", |(_, name)| name);
            let dir = std::fs::read_dir(self.path.join(unquote(name)));
            if dir.is_ok_and(|mut entries| entries.next().is_some()) {
                out.push(format!("{name}/"));
            }
        }
        Ok(out)
    }

    /// Clears away a copy that was never finished.
    pub async fn discard(from: &Path, at: &Path) {
        let path = at.display().to_string();
        let args = ["worktree", "remove", "--force", "--force", &path];
        let removed = git(from, &args, &[]).await.is_ok();
        let _ = std::fs::remove_dir_all(at);
        if !removed {
            // It refuses half a copy, but not one that is gone.
            let _ = git(from, &args, &[]).await;
        }
        let _ = std::fs::remove_file(at.with_extension("index"));
    }

    pub async fn remove(self) {
        let path = self.path.display().to_string();
        let args = ["worktree", "remove", "--force", &path];
        if git(&self.path, &args, &[]).await.is_err() {
            // Git drops the leftover entry of a missing worktree by itself.
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, script: &str) -> String {
        let out = std::process::Command::new("sh")
            .args(["-ec", script])
            .current_dir(dir)
            .output();
        let out = out.unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    #[tokio::test]
    async fn a_worker_copy_has_dirty_files_and_returns_an_applicable_patch() {
        let tmp = std::env::temp_dir().join(format!("oms-v2-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        sh(
            &repo,
            "git init -q; git config user.name t; git config user.email t@example.invalid
            git config diff.noprefix true; git config diff.context 0
            printf 'x\\r\\ny\\r\\n' > crlf; printf 'caf\\351\\n' > latin1
            echo one > a; echo s > sub/s; echo skip > .gitignore; git add .; git commit -qm i
            echo two > a; echo new > fresh; echo x > skip; git add fresh",
        );
        let before = sh(
            &repo,
            "git status --porcelain; git stash list; git for-each-ref",
        );

        let copy = Checkout::create(&repo.join("sub"), &tmp.join("copy"))
            .await
            .unwrap();
        assert!(copy.cwd.ends_with("sub"));
        let read = |f: &str| std::fs::read_to_string(copy.path.join(f)).ok();
        assert_eq!(read("a").as_deref(), Some("two\n"));
        assert_eq!(read("fresh").as_deref(), Some("new\n"));
        assert_eq!(read("skip"), None, "ignored files stay out");
        let patch = tmp.join("p");
        assert!(copy.change(&patch).await.unwrap().files.is_empty());

        std::fs::write(copy.path.join("a"), "three\n").unwrap();
        std::fs::write(copy.path.join("made"), "m\n").unwrap();
        std::fs::write(copy.path.join("crlf"), "x\r\nz\r\n").unwrap();
        std::fs::write(copy.path.join("latin1"), b"caf\xe9 \xe8\n").unwrap();
        std::fs::write(copy.path.join("long"), vec![b'l'; 5 << 20]).unwrap();
        std::fs::write(copy.path.join("skip"), "only copy\n").unwrap();
        std::fs::create_dir(copy.path.join("target")).unwrap();
        std::fs::write(copy.path.join("target/skip"), "built\n").unwrap();
        let change = copy.change(&patch).await.unwrap();
        assert_eq!(
            change.files,
            ["M\ta", "M\tcrlf", "M\tlatin1", "A\tlong", "A\tmade"]
        );
        assert_eq!(change.left_out, ["skip"]);
        let whole = std::fs::read(&patch).unwrap();
        for size in [0, whole.len() / 2, whole.len() - 1] {
            std::fs::write(&patch, &whole[..size]).unwrap();
            assert!(copy.check(&patch).await.is_err(), "cut at {size}");
        }
        std::fs::write(&patch, &whole).unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("a")).unwrap(), "two\n");
        copy.remove().await;
        assert_eq!(
            sh(
                &repo,
                "git status --porcelain; git stash list; git for-each-ref"
            ),
            before
        );
        assert_eq!(sh(&repo, "git worktree list | wc -l").trim(), "1");

        sh(&repo, "git apply ../p; grep -q three a; grep -q m made");
        let bytes = |f: &str| std::fs::read(repo.join(f)).unwrap();
        assert_eq!(bytes("crlf"), b"x\r\nz\r\n");
        assert_eq!(bytes("latin1"), b"caf\xe9 \xe8\n");
        assert_eq!(bytes("long").len(), 5 << 20);
        assert!(diff(&repo, None).await.unwrap().unwrap().contains("three"));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[tokio::test]
    async fn a_turn_is_compared_with_the_files_before_it() {
        let tmp = std::env::temp_dir().join(format!("oms-v2-turn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let (repo, index) = (tmp.join("repo"), tmp.join("index"));
        std::fs::create_dir(&repo).unwrap();
        // No commit yet, and work in progress from before.
        sh(
            &repo,
            "git init -q; git config user.name t; git config user.email t@example.invalid
            printf 'a\\nb\\n' > old; echo staged > staged; git add staged; echo mine > mine",
        );
        let look = async |since: Option<&str>| changes(&repo, since, &index).await.unwrap();
        let before = look(None).await.tree.unwrap();
        let status = "git status --porcelain > ../status";
        sh(&repo, status);
        let same = look(Some(&before)).await;
        assert_eq!(same.tree.as_ref(), Some(&before));
        sh(&repo, "git status --porcelain | cmp - ../status");
        // Made by a shell, staged, committed, or only spaced: all are seen.
        sh(
            &repo,
            "printf ' a\\n\\nb\\n' > old; echo x > new; git add new; git commit -qm c; rm mine
            printf '\\0' > bin",
        );
        let after = look(Some(&before)).await;
        let names: Vec<_> = after.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["bin", "mine", "new"]);
        assert_eq!(after.files[0].added, None);
        let range = format!("{before}..{}", after.tree.unwrap());
        std::fs::write(repo.join("later"), "not part of it").unwrap();
        sh(&repo, "rm new");
        assert_eq!(files(&repo).await.unwrap(), "bin\nlater\nold\nstaged\n");
        let text = diff(&repo, Some(&range)).await.unwrap().unwrap();
        assert!(text.contains("+x") && text.contains("-mine"), "{text}");
        assert!(
            !text.contains("staged") && !text.contains("later"),
            "{text}"
        );
        assert!(diff(&repo, Some("HEAD..nothing")).await.is_err());
        assert!(
            changes(Path::new("/"), None, &index)
                .await
                .unwrap()
                .tree
                .is_none()
        );
        assert!(!index.exists());
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[tokio::test]
    async fn an_overview_counts_without_touching_the_repository() {
        let tmp = std::env::temp_dir().join(format!("oms-v2-over-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("app");
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        assert_eq!(overview(&tmp).await.unwrap().name, None);
        sh(
            &repo,
            "git init -q -b main; git config user.name t; git config user.email t@example.invalid",
        );
        let fresh = overview(&repo).await.unwrap();
        assert_eq!(fresh.branch.as_deref(), Some("main"));
        assert_eq!((fresh.commit, fresh.changed), (None, 0));
        sh(
            &repo,
            "printf 'a\\nb\\n' > old; echo s > sub/s; git add .; git commit -qm i
            git switch -qc topic --track main; echo x > x; git add x; git commit -qm x
            echo c >> old; git add old; echo d >> old; git rm -q sub/s; echo n > '새 파일'
            mkdir new; touch new/a new/b; git config status.showUntrackedFiles no
            git clone -q --bare . ../bare
            git worktree add -q --detach ../copy",
        );
        let index = std::fs::read(repo.join(".git/index")).unwrap();
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        let seen = overview(&repo.join("sub")).await.unwrap();
        assert_eq!(seen.name.as_deref(), Some("app"));
        assert_eq!(seen.branch.as_deref(), Some("topic"));
        assert_eq!((seen.ahead, seen.behind), (Some(1), Some(0)));
        assert_eq!((seen.changed, seen.staged, seen.untracked), (2, 2, 2));
        assert_eq!((seen.added, seen.deleted, seen.linked), (2, 1, false));
        assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), index);
        let copy = overview(&tmp.join("copy")).await.unwrap();
        assert_eq!((copy.name.as_deref(), copy.linked), (Some("app"), true));
        assert_eq!((copy.branch, copy.ahead), (None, None));
        assert_eq!(overview(&tmp.join("bare")).await.unwrap().name, None);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[tokio::test]
    async fn large_nested_and_oddly_named_untracked_files() {
        let tmp = std::env::temp_dir().join(format!("oms-v2-big-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        sh(
            &repo,
            "git init -q; git config user.name t; git config user.email t@example.invalid
            echo a > a; git add .; git commit -qm i
            git init -q nested; echo n > nested/n
            echo odd > '한글 *?.txt'; echo tab > \"$(printf 'a\\tb')\"; ln -s nowhere link",
        );
        let big = std::fs::File::create(repo.join("big")).unwrap();
        big.set_len(MAX_FILE + 1).unwrap();
        let mut copy = Checkout::create(&repo, &tmp.join("copy")).await.unwrap();
        copy.skipped.sort();
        assert_eq!(copy.skipped, ["big", "nested/"]);
        for name in ["한글 *?.txt", "a\tb", "link"] {
            assert!(copy.path.join(name).symlink_metadata().is_ok(), "{name}");
        }
        assert!(!copy.path.join("big").exists());
        // A repository the worker makes is not in the patch.
        sh(
            &copy.path,
            "git init -q tool; cd tool; echo x > x; git add .
            git -c user.name=t -c user.email=t@example.invalid commit -qm t",
        );
        let change = copy.change(&tmp.join("p")).await.unwrap();
        assert_eq!(change.left_out, ["tool/"]);
        copy.remove().await;
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
