//! Git access. A write worker gets a disposable worktree holding a snapshot of
//! the caller's current files; its result is a patch the caller may apply.
use crate::{
    process::{self, Spec},
    types::{Failure, FailureKind, Result, WorkspacePoint},
};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::Metadata,
    os::unix::{ffi::OsStringExt, fs::MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod checkout;
mod inspection;
mod review;
pub use checkout::{Base, Change, Checkout, PatchIdentity};
pub use inspection::{Changed, Changes, Overview, changes, counts, overview};
pub(crate) use inspection::{differ, observe};
pub use review::diff;
pub(crate) use review::{Review, Target, review_input};

/// Most of a change a reviewer is shown. File names are available by page.
const MAX_DIFF: usize = 60_000;
/// How a file in Git LFS looks to whoever lacks its content.
pub(crate) const LFS: &[u8] = b"version https://git-lfs";

/// An untracked file above this size stays out of a copy: Git would store it in
/// the repository for every run.
pub(crate) const MAX_FILE: u64 = 20 << 20;
const MAX_UNTRACKED: u64 = 200 << 20;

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

pub async fn git(cwd: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<String> {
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

/// For who only looks: Git would ask the server of a partial clone for what it lacks, and keep it.
pub(crate) fn alone() -> [(&'static str, &'static Path); 1] {
    [("GIT_NO_LAZY_FETCH", Path::new("1"))]
}

/// As [`git`], for output of any size: `sink` sees the bytes as they come.
pub(crate) async fn git_pour(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &Path)],
    sink: impl FnMut(&[u8]),
) -> Result<()> {
    match process::pour(spec(cwd, args, env, Vec::new()), sink).await? {
        (0, _) => Ok(()),
        (_, err) => Err(refused(args, &err)),
    }
}

/// The output and what Git said on stderr although it succeeded.
async fn git_full(
    cwd: &Path,
    args: &[impl AsRef<std::ffi::OsStr>],
    env: &[(&str, &Path)],
    stdin: Vec<u8>,
) -> Result<(String, String)> {
    let (code, out, err) = process::capture(spec(cwd, args, env, stdin)).await?;
    match code {
        0 => Ok((out, err)),
        _ => Err(refused(args, &err)),
    }
}

fn refused(args: &[impl AsRef<std::ffi::OsStr>], err: &str) -> Failure {
    let what = args
        .first()
        .map_or("".into(), |a| a.as_ref().to_string_lossy());
    let why = format!("git {what}: {}", err.trim());
    Failure::new(FailureKind::InvalidRequest, why)
}

fn spec(
    cwd: &Path,
    args: &[impl AsRef<std::ffi::OsStr>],
    env: &[(&str, &Path)],
    stdin: Vec<u8>,
) -> Spec {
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
    Spec {
        program: "git".into(),
        args: full,
        env: vars,
        merged: false,
        cwd: cwd.into(),
        stdin,
        hold_stdin: false,
        timeout: Duration::from_secs(120),
    }
}

pub async fn root(cwd: &Path) -> Option<PathBuf> {
    let out = git(cwd, &["rev-parse", "--show-toplevel"], &[])
        .await
        .ok()?;
    Some(PathBuf::from(out.strip_suffix('\n')?))
}

/// The files below a directory that Git does not ignore, one per line, cut where
/// the list gets long. None outside a repository.
pub async fn files(cwd: &Path) -> Option<String> {
    // One index view. A missing path has both an index entry and an R
    // record; conflict stages can repeat a name even with --deduplicate.
    let args = plain(&[
        "ls-files",
        "-t",
        "--cached",
        "--others",
        "--exclude-standard",
        "--deleted",
    ]);
    let list = git(cwd, &args, &[]).await.ok()?;
    let gone: HashSet<_> = list
        .lines()
        .filter_map(|line| line.strip_prefix("R "))
        .collect();
    let (mut private, mut all): (Vec<_>, Vec<_>) = list
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, path)| path))
        .filter(|file| !gone.contains(file))
        .partition(|file| private(file));
    private.dedup();
    all.dedup();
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

pub(crate) async fn tree(root: &Path, name: &str) -> Result<String> {
    resolve(root, name, "tree")
        .await
        .map_err(|_| Failure::invalid(format!("`{name}` is not a commit, branch or tree here")))
}

pub(crate) async fn commit(root: &Path, name: &str) -> Result<String> {
    resolve(root, name, "commit")
        .await
        .map_err(|_| Failure::invalid(format!("base `{name}` is not a commit or branch here")))
}

async fn resolve(root: &Path, name: &str, kind: &str) -> Result<String> {
    let wanted = format!("{name}^{{{kind}}}");
    let args = ["rev-parse", "--verify", "-q", "--end-of-options", &wanted];
    git(root, &args, &[]).await.map(|id| id.trim().to_string())
}

/// Writes the files as they are now into the object store and returns the tree,
/// with the paths that were left out.
pub(crate) async fn snapshot(root: &Path, index: &Path) -> Result<(String, Vec<String>)> {
    let own = own_index(root).await?;
    snapshot_in(root, &own, index, &[("GIT_INDEX_FILE", index)]).await
}

async fn snapshot_in(
    root: &Path,
    own: &Path,
    index: &Path,
    env: &[(&str, &Path)],
) -> Result<(String, Vec<String>)> {
    // A copy of the real index knows which files did not change.
    if copy_index(own, index).is_err()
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
    Ok(root.join(own.strip_suffix('\n').unwrap_or(&own)))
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

/// The code of a project as it goes to another machine.
pub struct Sendable {
    pub repo: PathBuf,
    /// The commit that is checked out, and the one that holds the files as they are.
    pub head: String,
    pub commit: String,
    /// The tree of `commit`, after excluding local-only files and edits.
    pub tree: String,
    /// Files in which they differ.
    pub changed: usize,
    /// Files and edits that stay here.
    pub left_out: Vec<String>,
    /// The tree here, without the new private files, and how many
    /// private files were edited: what tells two runs here apart.
    pub here: String,
    pub edited: usize,
    /// Files that Git LFS has; None when nobody could tell.
    pub pointers: Option<Vec<String>>,
    /// Repositories inside it, which arrive as empty directories.
    pub submodules: Vec<String>,
    /// Where in the repository the caller is.
    pub inside: PathBuf,
}

/// `is_private` for a name as Git prints it, quoted or not.
pub(crate) fn private(name: &str) -> bool {
    is_private(&unquote(name).to_string_lossy())
}

/// Names that hold secrets more often than code or logs.
pub fn is_private(name: &str) -> bool {
    let lower = name.to_lowercase();
    let mut dirs = lower.split('/').rev().skip(1);
    if dirs.any(|dir| [".ssh", ".gnupg", ".kube"].contains(&dir))
        || lower.ends_with(".docker/config.json")
    {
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
        "client_secret",
        "application_default_credentials",
        ".htpasswd",
    ];
    let example = ["example", "sample", "template", "dist"].iter();
    let example = example.filter_map(|e| file.strip_suffix(e));
    // A literal glob in a filename is not an example or a public template.
    let env = file
        .strip_prefix(".env")
        .is_some_and(|tail| tail.starts_with(['*', '?', '[']))
        || ((file.starts_with(".env.") || file.starts_with(".env_"))
            && !example.into_iter().any(|f| f.ends_with(['.', '_'])));
    env || ending.iter().any(|e| file.ends_with(e)) || start.iter().any(|s| file.starts_with(s))
}

/// Source code, whatever its name starts with: an edit of a tracked `secrets.py` goes,
/// or a machine would run its old version.
fn is_source(name: &str) -> bool {
    const KINDS: &str = " py pyi ipynb rs go c h cc cpp cxx hh hpp cu cuh js jsx mjs cjs ts tsx \
        java kt scala rb php pl lua r jl swift m cs sh bash zsh fish sql proto html css vue svelte ";
    let path = Path::new(name);
    let file = path.file_name().and_then(|f| f.to_str());
    let kind = path.extension().and_then(|e| e.to_str());
    !file.is_some_and(|f| f.starts_with(".env"))
        && kind.is_some_and(|e| KINDS.contains(&format!(" {} ", e.to_lowercase())))
}

/// The files of the index that are only the pointers of Git LFS. One with its attribute
/// may well be stored whole.
async fn pointers(repo: &Path, env: &[(&str, &Path)]) -> Result<Vec<String>> {
    const LONGEST: u64 = 1024;
    let args = ["ls-files", "-s", "--", ":(attr:filter=lfs)"];
    let all = git(repo, &args, env).await?;
    let files = || {
        let of = |l: &'_ str| {
            let (entry, name) = l.split_once('\t')?;
            Some((entry.split(' ').nth(1)?.to_string(), readable(name)))
        };
        all.lines().filter_map(of)
    };
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let ids: String = files().map(|(id, _)| id + "\n").collect();
    let sizes = ["cat-file", "--batch-check=%(objectname) %(objectsize)"];
    let sizes = git_with(repo, &sizes, &[], ids.into_bytes()).await?;
    let small = sizes.lines().filter_map(|l| l.split_once(' '));
    let small = small.filter(|(_, size)| size.parse().is_ok_and(|n: u64| n <= LONGEST));
    let small: String = small.map(|(id, _)| format!("{id}\n")).collect();
    let texts = git_with(repo, &["cat-file", "--batch"], &[], small.into_bytes()).await?;
    let lines: Vec<_> = texts.lines().collect();
    let found = lines.windows(2);
    let found = found.filter(|w| w[1].starts_with("version https://git-lfs"));
    let found: HashSet<_> = found.filter_map(|w| w[0].split(' ').next()).collect();
    let mine = files().filter(|(id, _)| found.contains(id.as_str()));
    Ok(mine.map(|(_, name)| name).collect())
}

fn private_edit(name: &str) -> bool {
    let path = unquote(name);
    let name = path.to_string_lossy();
    is_private(&name) && !is_source(&name)
}

/// For remote history only: new private files and ordinary private edits
/// leave HEAD intact there. Locally the edits count. Never infer this from
/// a deletion (even with a replacement), conflict, gitlink or rename.
pub(crate) async fn unchanged_there(cwd: &Path, head: &str, status: &str) -> bool {
    let mut added = Vec::new();
    for line in status.lines().filter(|s| !s.starts_with("# ")) {
        if let Some(name) = line.strip_prefix("? ") {
            let path = unquote(name);
            let Some(name) = path.to_str() else {
                return false;
            };
            if added.len() == 32 || name.contains('/') || !is_private(name) {
                return false;
            }
            added.push(format!(":(literal){name}"));
            continue;
        }
        let mut parts = line.splitn(9, ' ');
        if !matches!(
            (parts.next(), parts.next(), parts.next()),
            (Some("1"), Some(".M" | "M." | "MM"), Some("N..."))
        ) || !parts.nth(5).is_some_and(private_edit)
        {
            return false;
        }
    }
    // A private file can replace a sparse directory. Dropping the file
    // doesn't undo those deletions. Only check literal root entries.
    if added.is_empty() {
        return true;
    }
    let mut args = vec!["ls-tree", "--full-tree", head, "--"];
    args.extend(added.iter().map(String::as_str));
    git(cwd, &args, &[])
        .await
        .is_ok_and(|found| found.is_empty())
}

/// Compare exactly the trees we would use locally and remotely, without
/// making a commit or inspecting what happens to LFS and submodules in transit.
pub(crate) struct Projection {
    pub tree: String,
    pub changed: usize,
    left_out: Vec<String>,
    pub here: String,
    pub edited: usize,
    pub inside: PathBuf,
}

pub(crate) async fn required_root(cwd: &Path) -> Result<PathBuf> {
    root(cwd)
        .await
        .ok_or_else(|| Failure::invalid("this is no git repository"))
}

pub(crate) async fn projected(
    cwd: &Path,
    repo: &Path,
    index: &Path,
    head: &str,
) -> Result<Projection> {
    let (mut here, mut left_out) = snapshot(repo, index).await?;
    ensure_head(repo, head).await?;
    let args = [
        "diff-tree",
        "-r",
        "--no-renames",
        // Count the gitlinks present in these trees, not the visibility of
        // the submodules in this user's working-tree status.
        "--ignore-submodules=none",
        "--name-status",
        head,
        &here,
    ];
    let names = git(repo, &args, &[]).await?;
    let mut changed = names.lines().count();
    let new = names.lines().filter_map(|l| l.strip_prefix("A\t"));
    let private_new: Vec<_> = new.filter(|name| private(name)).collect();
    let edited: Vec<_> = names
        .lines()
        .filter_map(|l| l.strip_prefix("M\t").or_else(|| l.strip_prefix("T\t")))
        .filter(|name| private_edit(name))
        .collect();
    let env = [("GIT_INDEX_FILE", index)];
    if !private_new.is_empty() {
        let list = (private_new.join("\n") + "\n").into_bytes();
        let args = ["update-index", "--force-remove", "--stdin"];
        git_with(repo, &args, &env, list).await?;
        here = git(repo, &["write-tree"], &env).await?.trim().into();
    }
    if !edited.is_empty() {
        // Restore only in the private index. Git reads its own quoted names;
        // neither glob characters nor pathspec magic may select other files.
        let args = [
            "--literal-pathspecs",
            "restore",
            "--staged",
            "--ignore-skip-worktree-bits",
            "--source",
            head,
            "--pathspec-from-file=-",
        ];
        git_with(repo, &args, &env, edited.join("\n").into_bytes()).await?;
    }
    changed -= private_new.len() + edited.len();
    let tree = if edited.is_empty() {
        here.clone()
    } else {
        git(repo, &["write-tree"], &env).await?.trim().into()
    };
    left_out.extend(private_new.into_iter().map(Into::into));
    // First what makes the code there differ from the code here, in Git's order.
    let yours = edited
        .iter()
        .map(|name| format!("{} (your change to it)", readable(name)));
    let left_out: Vec<String> = yours
        .chain(left_out.iter().map(|name| readable(name)))
        .collect();
    let inside = std::fs::canonicalize(cwd)?;
    let inside = inside.strip_prefix(repo).unwrap_or(Path::new("")).into();
    Ok(Projection {
        tree,
        changed,
        left_out,
        here,
        edited: edited.len(),
        inside,
    })
}

pub async fn sendable(cwd: &Path, index: &Path) -> Result<Sendable> {
    let repo = required_root(cwd).await?;
    let revision = revision(&repo).await?;
    let p = projected(cwd, &repo, index, &revision.head).await?;
    let commit = revision.commit(&repo, &p.tree).await?;
    let pointers = pointers(&repo, &[("GIT_INDEX_FILE", index)]).await.ok();
    let links = git(&repo, &["ls-tree", "-r", &commit], &[]).await?;
    let links = links.lines().filter(|l| l.starts_with("160000 "));
    let links = links.filter_map(|l| Some(readable(l.split_once('\t')?.1)));
    Ok(Sendable {
        head: revision.head,
        commit,
        tree: p.tree,
        changed: p.changed,
        left_out: p.left_out,
        here: p.here,
        edited: p.edited,
        pointers,
        submodules: links.collect(),
        inside: p.inside,
        repo,
    })
}

/// Display-only history queries: the status and HEAD of a single Git view.
/// Never use these observations to send code, admit work or apply a patch.
pub(crate) async fn history_status(cwd: &Path) -> Result<(String, String)> {
    let args = [
        "-c",
        "status.relativePaths=false",
        "status",
        "--porcelain=v2",
        "--no-renames",
        "--branch",
        "--no-ahead-behind",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ];
    let status = git(cwd, &args, &[]).await?;
    let head = status
        .lines()
        .find_map(|s| s.strip_prefix("# branch.oid "))
        .filter(|id| *id != "(initial)")
        .ok_or_else(|| Failure::invalid("history needs a Git commit"))?;
    Ok((head.to_owned(), status))
}

/// Resolve tree and subdirectory together, checking HEAD again after status.
pub(crate) async fn history_tree(cwd: &Path, head: &str) -> Result<(String, String)> {
    let seen = git(
        cwd,
        &["rev-parse", "HEAD^{tree}", "HEAD", "--show-prefix"],
        &[],
    )
    .await?;
    // Only the first two records are line-oriented. A directory can
    // itself contain a newline.
    let mut lines = seen.splitn(3, '\n');
    let tree = lines.next().unwrap_or_default();
    if tree.is_empty() || lines.next() != Some(head) {
        return Err(Failure::invalid(
            "HEAD changed during the history query; retry",
        ));
    }
    let prefix = lines.next().unwrap_or_default().trim_end_matches('\n');
    if !prefix.is_empty() && !prefix.ends_with('/') {
        return Err(Failure::invalid("ambiguous Git subdirectory"));
    }
    Ok((tree.into(), prefix.trim_end_matches('/').into()))
}

/// The directory name of the repository, also from one of its linked worktrees,
/// and where its objects are.
pub async fn project(cwd: &Path) -> Option<(String, PathBuf)> {
    let (name, common, _) = project_roots(cwd).await?;
    Some((name, common))
}

/// Keep the working tree separate from the common directory (linked worktrees).
/// `--show-cdup` emits only ../ components, or no record at all in a bare repo.
pub async fn project_roots(cwd: &Path) -> Option<(String, PathBuf, Option<PathBuf>)> {
    let args = [
        "rev-parse",
        "--show-cdup",
        "--path-format=absolute",
        "--git-common-dir",
    ];
    let out = git(cwd, &args, &[]).await.ok()?;
    let out = out.strip_suffix('\n')?;
    let (root, common) = match out.split_once('\n') {
        Some((up, common)) if up.trim_start_matches("../").is_empty() => {
            (Some(cwd.join(up)), common)
        }
        _ => (None, out),
    };
    let common = PathBuf::from(common);
    let named = match common.file_name()?.to_str()? {
        ".git" => common.parent()?,
        _ => &common,
    };
    let name = named.file_name()?.to_str()?.to_string();
    Some((name, common, root))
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

struct Revision {
    head: String,
    tree: String,
    date: String,
}

impl Revision {
    async fn commit(&self, repo: &Path, tree: &str) -> Result<String> {
        if tree == self.tree {
            Ok(self.head.clone())
        } else {
            commit_tree(repo, tree, &self.head, &self.date).await
        }
    }
}

async fn revision(repo: &Path) -> Result<Revision> {
    let args = ["log", "-1", "--format=%H %T %ct"];
    let head = git(repo, &args, &[]).await?;
    let mut head = head.split_whitespace();
    let mut next = || head.next().unwrap_or_default().to_string();
    Ok(Revision {
        head: next(),
        tree: next(),
        date: next(),
    })
}

pub(crate) async fn current_head(repo: &Path) -> Result<String> {
    Ok(git(repo, &["rev-parse", "--verify", "HEAD"], &[])
        .await?
        .trim()
        .into())
}

pub(crate) async fn ensure_head(repo: &Path, head: &str) -> Result<()> {
    if current_head(repo).await? != head {
        return Err(Failure::invalid(
            "HEAD changed while preparing the files; review the base again",
        ));
    }
    Ok(())
}

/// HEAD itself when nothing differs, the same commit for the same files.
async fn frozen(repo: &Path, index: &Path) -> Result<Base> {
    let revision = revision(repo).await?;
    let (now, skipped) = snapshot(repo, index).await?;
    Ok(Base {
        commit: revision.commit(repo, &now).await?,
        head: revision.head,
        skipped,
    })
}

async fn commit_tree(repo: &Path, tree: &str, parent: &str, date: &str) -> Result<String> {
    let date = format!("@{date} +0000");
    let env: Vec<_> = [("NAME", "oms"), ("EMAIL", "oms@localhost"), ("DATE", &date)]
        .iter()
        .flat_map(|(what, value)| {
            ["AUTHOR", "COMMITTER"].map(|who| (format!("GIT_{who}_{what}"), Path::new(*value)))
        })
        .collect();
    let env: Vec<_> = env.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let mut args = vec!["-c", "commit.gpgSign=false", "commit-tree", tree];
    if !parent.is_empty() {
        args.extend(["-p", parent]);
    }
    args.extend(["-m", "oms snapshot"]);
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
/// its place. Return the tree made in the private index, not a re-diff of it.
pub(crate) async fn patched(repo: &Path, base: &str, patch: &Path, index: &Path) -> Result<String> {
    let env = &[("GIT_INDEX_FILE", index)];
    git(repo, &["read-tree", base], env).await?;
    let patch = patch.display().to_string();
    let args = ["apply", "--cached", "--whitespace=nowarn"];
    let args = [&args[..], &["--no-ignore-whitespace", &patch]].concat();
    git(repo, &args, env).await?;
    Ok(git(repo, &["write-tree"], env).await?.trim().into())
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
    if patched(repo, base, patch, index).await? != expected.trim() {
        return Err(Failure::invalid(
            "the patch does not reproduce the complete tree",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
