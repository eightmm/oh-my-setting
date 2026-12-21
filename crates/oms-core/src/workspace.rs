//! Git access. A write worker gets a disposable worktree holding a snapshot of
//! the caller's current files; its result is a patch the caller may apply.
use crate::{
    process::{self, Spec},
    types::{Failure, FailureKind, Result, WorkspacePoint},
};
use serde::Serialize;
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::Metadata,
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Most of a change a reviewer is shown; the list of files comes in full.
const MAX_DIFF: usize = 60_000;
/// How a file in Git LFS looks to whoever lacks its content.
pub(crate) const LFS: &[u8] = b"version https://git-lfs";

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

impl WorkspacePoint {
    pub(crate) fn changed(&self, other: &Self) -> bool {
        self.tree != other.tree
            || self.head != other.head
            || self.branch != other.branch
            || self.index != other.index
    }
}

/// No repository: the directory itself is the scope. No ignore rules to
/// guess. Don't follow links or silently take a small subset of a large tree.
pub(crate) async fn directory_point(cwd: &Path) -> Option<WorkspacePoint> {
    let root = cwd.to_owned();
    let (names, modes, count) = tokio::task::spawn_blocking(move || {
        // A failed Git read is not permission to narrow a checkout to cwd.
        // An empty directory called .git in a shared parent isn't a repository.
        if root.ancestors().any(|d| {
            let git = d.join(".git");
            git.is_file()
                || ["HEAD", "objects"]
                    .iter()
                    .any(|p| git.join(p).try_exists().unwrap_or(true))
        }) {
            return None;
        }
        let mut dirs = vec![root.clone()];
        let mut files = Vec::new();
        let mut total = 0;
        let mut budget = 10_000_usize;
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).ok()? {
                budget = budget.checked_sub(1)?;
                let entry = entry.ok()?;
                let meta = entry.metadata().ok()?;
                if entry.file_name() == ".git" {
                    return None;
                }
                let path = entry.path();
                let name = path.strip_prefix(&root).ok()?.to_str()?;
                if name.contains(['\n', '\r']) {
                    return None;
                }
                if meta.is_dir() {
                    files.push((format!("{name}/"), meta.mode() & 0o111));
                    dirs.push(path);
                    continue;
                }
                if !meta.is_file() || meta.len() > MAX_FILE {
                    return None;
                }
                total += meta.len();
                if total > MAX_UNTRACKED {
                    return None;
                }
                files.push((name.to_owned(), meta.mode() & 0o111));
            }
        }
        files.sort_unstable();
        let mut names = String::new();
        let mut modes = String::new();
        let mut count = 0;
        for (name, mode) in files {
            if !name.ends_with('/') {
                // A leading quote has special meaning to --stdin-paths.
                names.push_str("./");
                names.push_str(&name);
                names.push('\n');
                count += 1;
            }
            modes.push_str(&format!("{mode}:{name}\n"));
        }
        Some((names, modes, count))
    })
    .await
    .ok()??;
    let hashes = git_with(
        cwd,
        &["hash-object", "--no-filters", "--stdin-paths"],
        &[],
        names.into_bytes(),
    )
    .await
    .ok()?;
    if hashes.lines().count() != count {
        return None;
    }
    let tree = git_with(
        cwd,
        &["hash-object", "--stdin"],
        &[],
        (modes + "\0" + &hashes).into_bytes(),
    )
    .await
    .ok()?;
    Some(WorkspacePoint {
        tree: tree.trim().into(),
        index: Some("directory".into()),
        branch: None,
        head: None,
        omitted: 0,
        clean: false,
    })
}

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
    git_full(cwd, args, env, stdin).await.map(|(out, _)| out)
}

/// The output and what Git said on stderr although it succeeded.
async fn git_full(
    cwd: &Path,
    args: &[impl AsRef<std::ffi::OsStr>],
    env: &[(&str, &Path)],
    stdin: Vec<u8>,
) -> Result<(String, String)> {
    let mut vars: Vec<(String, String)> = process::own_env()
        .into_iter()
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
    full.extend(args.iter().map(|a| a.as_ref().to_owned()));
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
        Ok((out, err))
    } else {
        Err(Failure::new(
            FailureKind::InvalidRequest,
            format!(
                "git {}: {}",
                args.first()
                    .map_or("".into(), |a| a.as_ref().to_string_lossy()),
                err.trim()
            ),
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
    let (private, all): (Vec<&str>, Vec<&str>) = all
        .lines()
        .filter(|file| !gone.contains(file))
        .partition(|file| private(file));
    let shown = all[..all.len().min(300)].join("\n") + "\n";
    let mut shown = crate::scrub::head(&shown, 8 * 1024).to_string();
    if shown.lines().count() < all.len() {
        shown.push_str("\n[more files are not listed]\n");
    }
    shown.push_str(&secret_note(&private));
    Some(shown)
}

fn plain<'a>(args: &[&'a str]) -> Vec<&'a str> {
    [&PLAIN_NAMES[..], args].concat()
}

/// What a worker is told about files that stay out of its brief.
fn secret_note(names: &[&str]) -> String {
    if names.is_empty() {
        return String::new();
    }
    let names: Vec<String> = names.iter().map(|n| readable(n)).collect();
    let names = crate::scrub::head(&names.join(", "), 4 * 1024).to_string();
    format!("\nLeft out because they may hold secrets; do not read them: {names}\n")
}

/// The change under review, for a reviewer that has no shell: what is not
/// committed, everything since a commit or branch, `A..B`, or `A...B`: B since it
/// parted from A, as a pull request is seen.
pub async fn diff(cwd: &Path, base: Option<&str>) -> Result<Option<String>> {
    let Some(root) = root(cwd).await else {
        return match base {
            Some(_) => Err(Failure::invalid("`base` needs a git repository")),
            None => Ok(None),
        };
    };
    let mut upto = None;
    let commit = async |name: &str| {
        let wanted = format!("{name}^{{commit}}");
        let args = ["rev-parse", "--verify", "-q", "--end-of-options", &wanted];
        let found = git(&root, &args, &[])
            .await
            .map_err(|_| Failure::invalid(format!("base `{name}` is not a commit or branch here")));
        found.map(|c| c.trim().to_string())
    };
    let parted = async |a: &str, b: &str, named_a: &str, named_b: &str| {
        let found = git(&root, &["merge-base", a, b], &[]).await;
        let none = || {
            Failure::invalid(format!(
                "`{named_a}` and `{named_b}` have no history in common"
            ))
        };
        found.map(|c| c.trim().to_string()).map_err(|_| none())
    };
    let from = match base {
        Some(range) if range.contains("...") => {
            let (a, b) = range.split_once("...").unwrap_or_default();
            let (from, to) = (commit(a).await?, commit(b).await?);
            upto = Some(tree(&root, &to).await?);
            parted(&from, &to, a, b).await?
        }
        // Two fixed states, such as before and after a turn.
        Some(range) if range.contains("..") => {
            let (a, b) = range.split_once("..").unwrap_or_default();
            upto = Some(tree(&root, b).await?);
            tree(&root, a).await?
        }
        Some(base) => {
            // Where the branches parted, so that others' later work stays out.
            parted(&commit(base).await?, "HEAD", base, "HEAD").await?
        }
        None => {
            let args = ["rev-parse", "--verify", "-q", "HEAD"];
            let head = git(&root, &args, &[]).await;
            if head.is_ok() { "HEAD" } else { "--cached" }.to_string()
        }
    };
    let range: Vec<&str> = [from.as_str()].into_iter().chain(upto.as_deref()).collect();
    // Names as Git quotes them, which keeps any name exact, renames with their source.
    let names = [&["diff", "--name-status", "--find-renames"][..], &range].concat();
    let names = git(&root, &names, &[]).await?;
    let new = match upto {
        Some(_) => String::new(),
        None => {
            let args = ["ls-files", "--others", "--exclude-standard"];
            git(&root, &args, &[]).await?
        }
    };
    let mut private: Vec<&str> = Vec::new();
    for line in names.lines() {
        // A renamed or copied secret is one under the new name too.
        let pair: Vec<&str> = line.split('\t').skip(1).collect();
        if pair.iter().any(|name| self::private(name)) {
            private.extend(pair);
        }
    }
    let (secret_new, new): (Vec<&str>, Vec<&str>) = new.lines().partition(|n| self::private(n));
    private.extend(secret_new);
    let mut skip: Vec<OsString> = vec!["--".into()];
    for name in &private {
        let mut spec = OsString::from(":(top,literal,exclude)");
        spec.push(unquote(name));
        skip.push(spec);
    }
    let range: Vec<OsString> = range.iter().map(OsString::from).collect();
    let args = |what: &[&str]| -> Vec<OsString> {
        let mut all: Vec<OsString> = plain(what).into_iter().map(Into::into).collect();
        // A submodule's own changes would show its files, secrets and all.
        all.push("--submodule=short".into());
        all.extend(range.iter().cloned());
        all.extend(skip.iter().cloned());
        all
    };
    let show = ["diff", "--no-ext-diff", "--no-textconv", "--no-color"];
    let mut diff = git_full(&root, &args(&show), &[], Vec::new()).await?.0;
    if diff.len() > MAX_DIFF {
        let stat = args(&["diff", "--stat=1000"]);
        let stat = git_full(&root, &stat, &[], Vec::new()).await?.0;
        let stat = crate::scrub::head(&stat, 16 * 1024);
        let cut = crate::scrub::head(&diff, MAX_DIFF.saturating_sub(stat.len())).len();
        diff = format!(
            "Every changed file (`git diff --stat`):\n{stat}\n\
             The diff is cut after {cut} of {} bytes; read the files for the rest.\n\n{}",
            diff.len(),
            &diff[..cut]
        );
    }
    let mut text = String::new();
    if upto.is_none() {
        let status = git(
            &root,
            &plain(&["--no-optional-locks", "status", "--short"]),
            &[],
        )
        .await?;
        if !status.trim().is_empty() {
            let status = crate::scrub::head(&status, 8 * 1024);
            text.push_str(&format!("`git status --short`:\n{status}\n"));
        }
    }
    text.push_str(&diff);
    if !new.is_empty() {
        let new: Vec<String> = new.iter().map(|n| readable(n)).collect();
        text.push_str("\nUntracked files (read them directly):\n");
        text.push_str(crate::scrub::head(&(new.join("\n") + "\n"), 8 * 1024));
    }
    let mut seen = std::collections::HashSet::new();
    private.retain(|name| seen.insert(*name));
    text.push_str(&secret_note(&private));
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
    /// Lines since the last commit, without untracked files.
    pub added: u64,
    pub deleted: u64,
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
    let Some(root) = root(cwd).await else {
        return Ok(Changes::default());
    };
    let alternates = if objects.is_some() {
        let args = [
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ];
        let path = git(&root, &args, &[]).await?;
        // Git interprets a colon as an alternate directory separator.
        if path.trim_end().contains(':') {
            return Err(Failure::invalid(
                "cannot observe a Git object path containing a colon",
            ));
        }
        Some(PathBuf::from(path.trim_end()))
    } else {
        None
    };
    let mut env = vec![("GIT_INDEX_FILE", index)];
    if let (Some(objects), Some(alternates)) = (objects, alternates.as_deref()) {
        env.push(("GIT_OBJECT_DIRECTORY", objects));
        env.push(("GIT_ALTERNATE_OBJECT_DIRECTORIES", alternates));
    }
    let look = async {
        let (now, mut left_out) = snapshot_in(&root, index, &env).await?;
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
    snapshot_in(root, index, &[("GIT_INDEX_FILE", index)]).await
}

async fn snapshot_in(
    root: &Path,
    index: &Path,
    env: &[(&str, &Path)],
) -> Result<(String, Vec<String>)> {
    // A copy of the real index knows which files did not change.
    if copy_index(&own_index(root).await?, index).is_err()
        && git(root, &["rev-parse", "--verify", "-q", "HEAD"], &[])
            .await
            .is_ok()
    {
        git(root, &["read-tree", "HEAD"], env).await?;
    }
    let skipped = stage(root, env, true).await?;
    let tree = git(root, &["write-tree"], env).await?;
    Ok((tree.trim().to_string(), skipped))
}

async fn own_index(root: &Path) -> Result<PathBuf> {
    let own = git(root, &["rev-parse", "--git-path", "index"], &[]).await?;
    Ok(root.join(own.trim_end()))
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

/// A name for a reader: quoted only where special characters make it necessary.
fn readable(name: &str) -> String {
    let special = |c: char| c.is_control() || c == '"' || c == '\\';
    match unquote(name).to_str() {
        Some(plain) if !plain.contains(special) => plain.into(),
        _ => name.into(),
    }
}

/// The code of a project as it goes to another machine.
pub struct Sendable {
    pub repo: PathBuf,
    /// The commit that is checked out, and the one that holds the files as they are.
    pub head: String,
    pub commit: String,
    /// Files in which they differ.
    pub changed: usize,
    /// Files that stay here.
    pub left_out: Vec<String>,
    /// Repositories inside it, which arrive as empty directories.
    pub submodules: Vec<String>,
    /// Where in the repository the caller is.
    pub inside: PathBuf,
}

/// `is_private` for a name as Git prints it, quoted or not.
fn private(name: &str) -> bool {
    is_private(&unquote(name).to_string_lossy())
}

/// Names that hold secrets more often than code. Only new files are judged by
/// them: one that is in Git already is everywhere the project is.
fn is_private(name: &str) -> bool {
    let lower = name.to_lowercase();
    let mut dirs = lower.split('/').rev().skip(1);
    if dirs.any(|dir| dir == ".ssh" || dir == ".gnupg") {
        return true;
    }
    let file = lower.rsplit('/').next().unwrap_or(&lower);
    let ending = [
        ".pem",
        ".key",
        ".p12",
        ".pfx",
        ".keystore",
        ".netrc",
        ".pgpass",
        ".jks",
        ".kdbx",
        ".tfvars",
        ".env",
        ".envrc",
        ".pypirc",
        ".git-credentials",
        ".ppk",
        ".tfstate",
        ".tfstate.backup",
    ];
    let start = [
        "id_rsa",
        "id_dsa",
        "id_ecdsa",
        "id_ed25519",
        "credentials",
        "service-account",
        "service_account",
        "secrets",
        ".npmrc",
        ".vault-token",
        "kubeconfig",
    ];
    let env = file.starts_with(".env.") && !file.ends_with(".example");
    env || ending.iter().any(|e| file.ends_with(e)) || start.iter().any(|s| file.starts_with(s))
}

pub async fn sendable(cwd: &Path, index: &Path) -> Result<Sendable> {
    let repo = root(cwd).await;
    let repo = repo.ok_or_else(|| Failure::invalid("this is no git repository"))?;
    let base = frozen(&repo, index).await?;
    base.ensure_head(&repo).await?;
    let Base {
        commit,
        head,
        skipped: mut left_out,
    } = base;
    let args = [
        "diff-tree",
        "-r",
        "--no-renames",
        "--name-status",
        &head,
        &commit,
    ];
    let names = git(&repo, &args, &[]).await?;
    let mut changed = names.lines().count();
    let new = names.lines().filter_map(|l| l.strip_prefix("A\t"));
    let private: Vec<_> = new.filter(|name| private(name)).collect();
    let mut sent = commit;
    if !private.is_empty() {
        let env = [("GIT_INDEX_FILE", index)];
        let list = (private.join("\n") + "\n").into_bytes();
        let args = ["update-index", "--force-remove", "--stdin"];
        git_with(&repo, &args, &env, list).await?;
        let tree = git(&repo, &["write-tree"], &env).await?;
        let date = git(&repo, &["log", "-1", "--format=%ct"], &[]).await?;
        changed -= private.len();
        sent = match changed {
            0 => head.clone(),
            _ => commit_tree(&repo, tree.trim(), &head, date.trim()).await?,
        };
        left_out.extend(private.into_iter().map(Into::into));
    }
    let links = git(&repo, &["ls-tree", "-r", &sent], &[]).await?;
    let links = links.lines().filter(|l| l.starts_with("160000 "));
    let links = links.filter_map(|l| Some(readable(l.split_once('\t')?.1)));
    let inside = std::fs::canonicalize(cwd)?;
    let inside = inside.strip_prefix(&repo).unwrap_or(Path::new(""));
    Ok(Sendable {
        head,
        commit: sent,
        changed,
        left_out: left_out.iter().map(|name| readable(name)).collect(),
        submodules: links.collect(),
        inside: inside.into(),
        repo,
    })
}

/// The directory name of the repository, also from one of its linked worktrees,
/// and where its objects are.
pub async fn project(cwd: &Path) -> Option<(String, PathBuf)> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let common = git(cwd, &args, &[]).await.ok()?;
    let common = PathBuf::from(common.trim_end());
    let named = match common.file_name()?.to_str()? {
        ".git" => common.parent()?,
        _ => &common,
    };
    let name = named.file_name()?.to_str()?.to_string();
    Some((name, common))
}

/// What is at a path below `root`. Behind a link there is nothing for Git.
pub(crate) fn found(root: &Path, path: &Path) -> Option<Metadata> {
    let mut above = path.ancestors().skip(1).filter(|p| *p != Path::new(""));
    let linked = above.any(|dir| root.join(dir).is_symlink());
    (!linked).then(|| std::fs::symlink_metadata(root.join(path)).ok())?
}

/// When a file was last written, moved or given other permissions.
fn touched(meta: &Metadata) -> SystemTime {
    UNIX_EPOCH + Duration::new(meta.ctime().max(0) as u64, meta.ctime_nsec() as u32)
}

/// A directory as Git lists it.
fn as_dir(name: &str) -> String {
    match name.strip_suffix('"') {
        Some(open) => format!("{open}/\""),
        None => format!("{name}/"),
    }
}

/// The files as they are now as a commit that nothing refers to: HEAD itself when
/// nothing differs, and the same one again for the same files.
async fn frozen(repo: &Path, index: &Path) -> Result<Base> {
    let args = ["log", "-1", "--format=%H %T %ct"];
    let head = git(repo, &args, &[]).await?;
    let mut head = head.split_whitespace();
    let mut next = || head.next().unwrap_or_default().to_string();
    let (head, tree, date) = (next(), next(), next());
    let (now, skipped) = snapshot(repo, index).await?;
    let commit = if now == tree {
        head.clone()
    } else {
        commit_tree(repo, &now, &head, &date).await?
    };
    Ok(Base {
        commit,
        head,
        skipped,
    })
}

async fn commit_tree(repo: &Path, tree: &str, parent: &str, date: &str) -> Result<String> {
    let date = format!("@{date} +0000");
    let env: Vec<_> = [
        ("NAME", "oms-v2"),
        ("EMAIL", "oms-v2@localhost"),
        ("DATE", &date),
    ]
    .iter()
    .flat_map(|(what, value)| {
        ["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_{what}"), Path::new(*value)))
    })
    .collect();
    let env: Vec<_> = env.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let args = [
        "-c",
        "commit.gpgSign=false",
        "commit-tree",
        tree,
        "-p",
        parent,
    ];
    let args = [&args[..], &["-m", "oms-v2 snapshot"]].concat();
    let made = git(repo, &args, &env).await?;
    Ok(made.trim().into())
}

/// Brings the index `env` names to what is on disk and returns the names it
/// leaves out. Unlike `git add` this also takes files outside a sparse checkout,
/// and one that is gone again is no error.
async fn stage(repo: &Path, env: &[(&str, &Path)], limited: bool) -> Result<Vec<String>> {
    let args = ["diff-files", "--name-status", "--ignore-submodules=dirty"];
    let changed = git(repo, &args, env).await?;
    let unmerged = match changed.lines().any(|line| line.starts_with("U\t")) {
        true => git(repo, &["ls-files", "--unmerged"], env).await?,
        false => String::new(),
    };
    let links = unmerged.lines().filter(|l| l.starts_with("160000 "));
    let links: Vec<_> = links.filter_map(|l| l.split_once('\t')).collect();
    let (mut take, mut gone, mut open) = (Vec::new(), HashSet::new(), Vec::new());
    for (status, name) in changed.lines().filter_map(|line| line.split_once('\t')) {
        let path = unquote(name);
        let at = || found(repo, &path);
        // A directory in the place of a file is listed below, with what is in it.
        // Only a submodule that is checked out stays. One path can have two lines.
        let away = match status {
            "D" => true,
            "A" | "T" => at().is_none_or(|meta| meta.is_dir()),
            "U" => at().is_none_or(|meta| meta.is_dir() && !repo.join(&path).join(".git").exists()),
            _ => false,
        };
        if away {
            if status == "U" && at().is_some() && links.iter().any(|link| link.1 == name) {
                open.push(name);
            }
            gone.insert(name);
        } else {
            take.push(name);
        }
    }
    take.retain(|name| !gone.contains(name));
    let lines = |names: Vec<&str>| (names.join("\n") + "\n").into_bytes();
    if !gone.is_empty() {
        // `--remove` refuses a file whose directory is a link now.
        let args = ["update-index", "--force-remove", "--stdin"];
        git_with(repo, &args, env, lines(gone.into_iter().collect())).await?;
    }
    // Nobody can resolve a submodule that is not checked out: our side stays.
    let ours = links.iter().filter(|(_, name)| open.contains(name));
    let ours = ours.filter_map(|(about, name)| Some((about.strip_suffix(" 2")?, name)));
    let ours: String = ours.map(|(id, name)| format!("{id} 0\t{name}\n")).collect();
    if !ours.is_empty() {
        let args = ["update-index", "--index-info"];
        git_with(repo, &args, env, ours.into_bytes()).await?;
    }
    let list = git(repo, &["ls-files", "--others", "--exclude-standard"], env).await?;
    let (mut skip, mut total) = (Vec::new(), 0);
    for name in list.lines() {
        // A nested repository is listed as a directory; Git cannot snapshot it.
        let path = repo.join(unquote(name));
        let size = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => std::fs::File::open(&path).ok().map(|_| meta.len()),
            Ok(meta) if meta.is_symlink() => Some(0),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            _ => None,
        };
        match size {
            Some(size) if size <= MAX_FILE || !limited => {
                total += size;
                take.push(name);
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
        let (_, said) = git_full(repo, &args, env, lines(take)).await?;
        if !said.trim().is_empty() {
            // Git ignores a name it refuses, such as a link `.gitmodules`.
            let args = ["ls-files", "--others", "--modified", "--exclude-standard"];
            let rest = git(repo, &args, env).await?;
            let there = |name: &&str| found(repo, &unquote(name)).is_some();
            skip = rest.lines().filter(there).map(Into::into).collect();
        }
    }
    skip.extend(open.into_iter().map(as_dir));
    Ok(skip)
}

/// For a comparison without what Git fills in for `$Id$`, anew for each content.
fn parts(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let id = |part: &[u8]| part.starts_with(b"Id:") && !part.contains(&b'\n');
    let parts = text.split(|byte| *byte == b'$');
    parts.map(move |part| if id(part) { b"Id" } else { part })
}

/// Names the tracked files `written` holds for although the index `env` names
/// does not show what is in them: first those Git does not look at, then those
/// where it converts or drops what was written.
pub(crate) async fn uncovered(
    root: &Path,
    env: &[(&str, &Path)],
    since: SystemTime,
    mut written: impl FnMut(&Path, bool) -> bool,
) -> Result<(Vec<String>, Vec<String>)> {
    let list = git(root, &["ls-files", "-v", "--stage"], env).await?;
    let (mut marked, mut names, mut ids) = (Vec::new(), String::new(), Vec::new());
    for line in list.lines() {
        let (about, name) = line.split_once('\t').unwrap_or_default();
        let path = unquote(name);
        let meta = std::fs::symlink_metadata(root.join(&path));
        let Some(meta) = meta.ok().filter(|meta| !meta.is_dir()) else {
            continue;
        };
        if !written(&path, touched(&meta) > since) {
            continue;
        }
        match about.strip_prefix("H ").and_then(|a| a.split(' ').nth(1)) {
            Some(id) if meta.is_file() => {
                names.push_str(&format!("{name}\n"));
                ids.push((name, id));
            }
            Some(_) => {}
            // Skip-worktree or assume-unchanged.
            None => marked.push(name.to_string()),
        }
    }
    let mut converted = Vec::new();
    if !ids.is_empty() {
        let args = ["hash-object", "--no-filters", "--stdin-paths"];
        let raw = git_with(root, &args, &[], names.into_bytes()).await;
        let raw = raw.unwrap_or_default();
        let raw = raw.lines().chain(std::iter::repeat(""));
        let differ = ids.iter().zip(raw).filter(|((_, id), raw)| id != raw);
        converted.extend(differ.map(|((name, _), _)| name.to_string()));
    }
    Ok((marked, converted))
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

/// Git accepts a patch truncated between files. Replay it into a separate index
/// and compare the entire tree, including modes and binary content.
pub(crate) async fn check_patch(
    repo: &Path,
    base: &str,
    patch: &Path,
    index: &Path,
    expected: &str,
) -> Result<()> {
    let env = [("GIT_INDEX_FILE", index)];
    patched(repo, base, patch, &env).await?;
    let actual = git(repo, &["write-tree"], &env).await?;
    if actual.trim() != expected.trim() {
        return Err(Failure::invalid(
            "the patch does not reproduce the complete tree",
        ));
    }
    Ok(())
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
        git(
            &repo,
            &["worktree", "add", "--quiet", "--detach", &at_text, &base],
            &[],
        )
        .await?;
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
        let args = ["worktree", "remove", "--force", "--force", &path];
        let removed = git(from, &args, &[]).await.is_ok();
        let _ = std::fs::remove_dir_all(at);
        if !removed {
            // It refuses half a copy, but not one that is gone.
            let _ = git(from, &args, &[]).await;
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
        let args = ["worktree", "remove", "--force", &path];
        if git(&self.path, &args, &[]).await.is_err() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_hold_secrets_are_known_also_quoted_or_in_a_key_directory() {
        for name in [
            "a/.env",
            "\"q\\\"d/.env\"",
            "\"caf\\351/.env\"",
            "x.ppk",
            "infra/terraform.tfstate",
            "k8s/kubeconfig",
            ".vault-token",
            ".ssh/config",
            "home/.gnupg/pubring.kbx",
            ".netrc",
        ] {
            assert!(private(name), "{name}");
        }
        for name in [".env.example", "src/env.rs", "ssh/config", "notes.txt"] {
            assert!(!private(name), "{name}");
        }
    }

    /// A copy is named after its run, and one run's end stops what carries its name.
    fn own(tmp: &Path) -> PathBuf {
        tmp.join(tmp.file_name().unwrap())
    }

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

        let copy = Checkout::create(&repo.join("sub"), &own(&tmp), None)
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
        // What a Git that was killed here leaves behind.
        std::fs::create_dir(tmp.join("p.tmp")).unwrap();
        for lock in ["p.index.lock", "p.tmp/index.lock", "p.tmp/check.lock"] {
            std::fs::write(tmp.join(lock), "").unwrap();
        }
        let change = copy.change(&patch).await.unwrap();
        assert!(!tmp.join("p.tmp").exists());
        assert_eq!(
            change.files,
            ["M\ta", "M\tcrlf", "M\tlatin1", "A\tlong", "A\tmade"]
        );
        assert_eq!(change.left_out, ["skip"]);
        let whole = std::fs::read(&patch).unwrap();
        for size in [0, whole.len() / 2, whole.len() - 1] {
            std::fs::write(&patch, &whole[..size]).unwrap();
            assert!(
                check_patch(
                    &copy.path,
                    &copy.base,
                    &patch,
                    &tmp.join("check"),
                    &change.identity.as_ref().unwrap().tree
                )
                .await
                .is_err(),
                "cut at {size}"
            );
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
        let mut copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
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

    #[tokio::test]
    async fn what_a_patch_cannot_carry_is_named() {
        let tmp = std::env::temp_dir().join(format!("oms-v2-lost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        // Not `lfs`: where Git LFS is installed its own settings would win.
        sh(
            &repo,
            "git init -q; git config user.name t; git config user.email t@example.invalid
            printf '* text=auto\\nwin* eol=crlf\\nid ident\\nbig* filter=big\\n' > .gitattributes
            git config filter.big.clean 'f=$(cat); case $f in version*) echo \"$f\";;
                *) echo version https://git-lfs; echo \"$f\" | sha256sum;; esac'
            ln -s win link; echo '$Id$' > id; echo moved > moved; echo ren > ren.bat
            for f in big big2 big3 file kept edit.bat mode.bat run.bat seen.bat tree win win2 win3 win4; do
                echo 1 > $f; done; git add .; git commit -qm i; git config filter.big.smudge false",
        );
        let copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        // Git converted these itself.
        let change = copy.change(&tmp.join("p")).await.unwrap();
        assert_eq!((change.files, change.left_out), (vec![], vec![]));
        // Repositories in the place of files, names Git refuses, and line
        // endings it converts away, also after its index took note of them.
        sh(
            &copy.path,
            "for f in file link; do rm $f; git init -q $f; echo 1 > $f/f; git -C $f add .
                git -C $f -c user.name=t -c user.email=t@example.invalid commit -qm i; done
            rm tree; git worktree add -q --detach tree; echo 2 > kept; mv moved new
            ln -s kept .gitmodules; echo 1 > 'git~1'
            for f in run.bat seen.bat mode.bat; do printf '1\\r\\n' > $f; done; git status > /dev/null
            chmod +x mode.bat; printf '1\\r\\n2\\r\\n' > edit.bat; rm ren.bat; printf 'ren\\r\\n' > to.bat",
        );
        // Written, but with what Git would check out, or what the patch holds;
        // the last one only if Git were to look at it.
        sh(
            &copy.path,
            "cp win w; cat w > win; rm w; echo 2 > win2; git checkout -q win2
            printf '1\\r\\n2\\r\\n' > win3; printf '1\\n2\\n' > win4; echo 2 >> id; echo content > big
            grep -q 'Id: ' id; git update-index --assume-unchanged big2; echo content > big2
            grep -q git-lfs big3; echo 1 > big3",
        );
        let again = Checkout::reopen(&copy.path, copy.base.clone());
        for copy in [&copy, &again] {
            let mut change = copy.change(&tmp.join("p")).await.unwrap();
            change.files.sort();
            let files = [
                "D\tfile",
                "D\tlink",
                "D\ttree",
                "M\tbig",
                "M\tedit.bat",
                "M\tid",
                "M\tkept",
                "M\tmode.bat",
                "M\twin3",
                "M\twin4",
                "R100\tmoved\tnew",
                "R100\tren.bat\tto.bat",
            ];
            assert_eq!(change.files, files);
            change.left_out.sort();
            let left = [
                ".gitmodules",
                "big2",
                "edit.bat",
                "file/",
                "git~1",
                "link/",
                "mode.bat",
                "run.bat",
                "seen.bat",
                "to.bat",
                "tree/",
            ];
            assert_eq!(change.left_out, left);
        }
        // A tracked file that became something Git refuses to take.
        sh(
            &copy.path,
            "rm .gitmodules; echo 1 > .gitmodules; git add .gitmodules",
        );
        sh(&copy.path, "rm .gitmodules; ln -s kept .gitmodules");
        let change = copy.change(&tmp.join("p")).await.unwrap();
        assert!(change.left_out.iter().any(|f| f == ".gitmodules"));
        copy.remove().await;
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[tokio::test]
    async fn new_python_cache_files_are_shelved_not_adopted_or_lost() {
        let tmp = std::env::temp_dir().join(format!("oms-v2-pyc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        std::fs::create_dir_all(repo.join("pkg/__pycache__")).unwrap();
        sh(
            &repo,
            "git init -q; git config user.name t; git config user.email t@example.invalid
            echo x=1 > pkg/n.py; echo tracked > pkg/__pycache__/m.cpython-312.pyc
            git add -f .; git commit -qm i
            echo user > pkg/__pycache__/u.cpython-312.pyc",
        );
        let copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
        sh(
            &copy.path,
            "test -f pkg/__pycache__/u.cpython-312.pyc
            echo new > pkg/__pycache__/m.cpython-312.pyc
            echo gen > pkg/__pycache__/n.cpython-312.pyc
            git add -f pkg/__pycache__/n.cpython-312.pyc
            echo legacy > pkg/n.pyc; echo deliberate > lib.pyc; echo x=2 > pkg/n.py",
        );
        let patch = tmp.join("p");
        let change = copy.change(&patch).await.unwrap();
        assert_eq!(
            change.files,
            [
                "A\tlib.pyc",
                "M\tpkg/__pycache__/m.cpython-312.pyc",
                "M\tpkg/n.py"
            ]
        );
        assert_eq!(
            change.left_out,
            ["pkg/__pycache__/n.cpython-312.pyc", "pkg/n.pyc"]
        );
        let shelf = tmp.join("shelf");
        assert!(copy.shelve(&change.left_out, &shelf).await.is_ok());
        assert_eq!(
            sh(&shelf, "cat pkg/n.pyc pkg/__pycache__/n.cpython-312.pyc"),
            "legacy\ngen\n"
        );
        sh(&repo, "git apply ../p; test ! -e pkg/n.pyc; test ! -e pkg/__pycache__/n.cpython-312.pyc
            grep -q user pkg/__pycache__/u.cpython-312.pyc; grep -q new pkg/__pycache__/m.cpython-312.pyc");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[tokio::test]
    async fn a_conflict_whose_file_became_something_else_is_no_trouble() {
        let tmp = std::env::temp_dir().join(format!("oms-v2-conflict-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        sh(
            &repo,
            "git init -q; git checkout -qb ours; git config user.name t; git config user.email t@example.invalid
            mkdir d; echo 1 > d/f; echo 1 > both; echo 1 > gone; echo 1 > split; git add .; git commit -qm 1
            git switch -qc theirs; echo 2 > d/f; echo 2 > both; echo 2 > gone
            rm split; mkdir split; echo 2 > split/x; git add .; git commit -qm 2
            git switch -q ours; echo 3 > d/f; echo 3 > both; git rm -q gone; echo 3 > split; git commit -qam 3",
        );
        let merge =
            "git -c user.name=t -c user.email=t@example.invalid merge theirs > /dev/null || true";
        let nest = |name: &str| {
            format!(
                "rm {name}; git init -q {name}; echo q > {name}/q; git -C {name} add .
                git -C {name} -c user.name=t -c user.email=t@example.invalid commit -qm q"
            )
        };
        let copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
        for (script, files, left) in [
            (
                "rm both; mkdir both; echo x > both/a".into(),
                "both/a d/f gone split/x",
                "",
            ),
            (
                "rm gone; mkdir gone; echo x > gone/a".into(),
                "both d/f gone/a split/x",
                "",
            ),
            ("mv d e; ln -s e d".into(), "both d e/f gone split/x", ""),
            (nest("both"), "d/f gone split/x", "both/"),
            (nest("gone"), "both d/f gone split/x", "gone/"),
            (
                format!("echo 1 > new; git add -N new; {}", nest("new")),
                "both d/f gone split/x",
                "new/",
            ),
            ("rm both gone".into(), "d/f split/x", ""),
        ] {
            let clean = format!("git reset -q --hard {}; git clean -qffd", copy.base.trim());
            sh(&copy.path, &format!("{clean}; {merge}; {script}"));
            let index = tmp.join("index");
            let seen = changes(&copy.path, None, &index).await.unwrap();
            let change = copy.change(&tmp.join("p")).await.unwrap();
            assert_eq!(change.left_out.join(" "), left, "{script}");
            let git = format!(
                "export GIT_INDEX_FILE=$PWD/../staged; git read-tree {}; git apply --cached ../p",
                copy.base
            );
            // Git calls its own copy of our side `split~HEAD`, or keeps it there.
            let list = format!("{git}; git ls-files | grep -v '^split~' | tr '\\n' ' '");
            assert_eq!(sh(&copy.path, &list).trim(), files, "{script}");
            let tree = sh(&copy.path, &format!("{git}; git write-tree"));
            assert_eq!(seen.tree.as_deref(), Some(tree.trim()), "{script}");
        }
        // In the caller's files it may stay unresolved.
        sh(
            &repo,
            &format!("{merge}; rm both; mkdir both; echo x > both/a"),
        );
        let other = Checkout::create(&repo, &tmp.join("other"), None)
            .await
            .unwrap();
        assert!(other.path.join("both/a").exists());
        other.remove().await;
        copy.remove().await;
        // A copy starts with empty submodules, so there Git cannot merge them.
        sh(
            &repo,
            "git reset -q --hard; git clean -qffd
            at() { for s in $1; do git update-index --add --cacheinfo 160000,$(printf %040d $2),$s; done; }
            at 'sub su\\b' 1; git commit -qm 4; git switch -qc left; at 'sub su\\b' 2; echo 4 > x; git add x
            git commit -qm 5; git switch -q ours; at sub 3; git update-index --force-remove 'su\\b'; git commit -qm 6",
        );
        let copy = Checkout::create(&repo, &own(&tmp), None).await.unwrap();
        sh(
            &copy.path,
            "git merge left > /dev/null 2>&1 || true; git status --short | grep -q 'UU sub'",
        );
        let again = Checkout::reopen(&copy.path, copy.base.clone());
        for copy in [&copy, &again] {
            let change = copy.change(&tmp.join("p")).await.unwrap();
            assert_eq!(change.files, ["A\tx"]);
            assert_eq!(change.left_out, ["\"su\\\\b/\"", "sub/"]);
            let seen = changes(&copy.path, None, &tmp.join("index")).await.unwrap();
            assert_eq!(seen.left_out, change.left_out);
        }
        copy.remove().await;
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
