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
pub use checkout::{Base, Change, Checkout, PatchIdentity};
pub use inspection::{Changed, Changes, Overview, changes, counts, overview};
pub(crate) use inspection::{differ, observe};

/// Most of a change a reviewer is shown; the list of files comes in full.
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
    review_input(cwd, base).await.map(|(text, _)| text)
}

pub(crate) async fn review_input(
    cwd: &Path,
    base: Option<&str>,
) -> Result<(Option<String>, Option<String>)> {
    let Some(root) = root(cwd).await else {
        return match base {
            Some(_) => Err(Failure::invalid("`base` needs a git repository")),
            None => Ok((None, None)),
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
    let shown = git_full(&root, &args(&show), &[], Vec::new()).await;
    let huge = matches!(&shown, Err(e) if e.kind == FailureKind::MalformedOutput);
    let mut diff = if huge { String::new() } else { shown?.0 };
    // Keep edits beyond the prompt cutoff distinct for live review admission; one
    // that cannot be read counts as new each time.
    let full = match huge {
        true => Some(crate::cache::name("diff", &[&crate::now().to_string()])),
        false => (diff.len() > MAX_DIFF).then(|| crate::cache::name("diff", &[&diff])),
    };
    if full.is_some() {
        let stat = args(&["diff", "--stat=1000"]);
        let stat = git_full(&root, &stat, &[], Vec::new()).await?.0;
        let stat = crate::scrub::head(&stat, 16 * 1024);
        let cut = crate::scrub::head(&diff, MAX_DIFF.saturating_sub(stat.len())).len();
        let rest = match huge {
            true => "The diff is too large to attach; read the files.\n".into(),
            false => format!(
                "The diff is cut after {cut} of {} bytes; read the files for the rest.\n\n{}",
                diff.len(),
                &diff[..cut]
            ),
        };
        diff = format!("Every changed file (`git diff --stat`):\n{stat}\n{rest}");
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
    Ok(((!text.trim().is_empty()).then_some(text), full))
}

pub(crate) async fn tree(root: &Path, name: &str) -> Result<String> {
    let wanted = format!("{name}^{{tree}}");
    let args = ["rev-parse", "--verify", "-q", "--end-of-options", &wanted];
    let found = git(root, &args, &[]).await;
    found
        .map(|id| id.trim().to_string())
        .map_err(|_| Failure::invalid(format!("`{name}` is not a commit, branch or tree here")))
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
    /// Files and edits that stay here.
    pub left_out: Vec<String>,
    /// The files as they are here, without the new private ones, and how many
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
pub(crate) fn is_private(name: &str) -> bool {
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
    let env = (file.starts_with(".env.") || file.starts_with(".env_"))
        && !example.into_iter().any(|f| f.ends_with(['.', '_']));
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
    let private_new: Vec<_> = new.filter(|name| private(name)).collect();
    let edited: HashSet<_> = names
        .lines()
        .filter_map(|l| l.strip_prefix("M\t").or_else(|| l.strip_prefix("T\t")))
        .filter(|name| {
            let name = unquote(name);
            let name = name.to_string_lossy();
            is_private(&name) && !is_source(&name)
        })
        .collect();
    let env = [("GIT_INDEX_FILE", index)];
    let (mut sent, mut here) = (commit.clone(), commit);
    if !private_new.is_empty() {
        let list = (private_new.join("\n") + "\n").into_bytes();
        let args = ["update-index", "--force-remove", "--stdin"];
        git_with(&repo, &args, &env, list).await?;
        here = git(&repo, &["write-tree"], &env).await?.trim().into();
    }
    if !edited.is_empty() {
        // HEAD's entries go back in their place, names quoted as Git prints them.
        let all = git(&repo, &["ls-tree", "-r", &head], &[]).await?;
        let kept = all.lines().filter(|l| {
            l.split_once('\t')
                .is_some_and(|(_, name)| edited.contains(name))
        });
        let list: String = kept.map(|l| format!("{l}\n")).collect();
        let args = ["update-index", "--index-info"];
        git_with(&repo, &args, &env, list.into_bytes()).await?;
    }
    changed -= private_new.len() + edited.len();
    if !private_new.is_empty() || !edited.is_empty() {
        let tree = git(&repo, &["write-tree"], &env).await?;
        let date = git(&repo, &["log", "-1", "--format=%ct"], &[]).await?;
        sent = match changed {
            0 => head.clone(),
            _ => commit_tree(&repo, tree.trim(), &head, date.trim()).await?,
        };
    }
    left_out.extend(private_new.into_iter().map(Into::into));
    // First what makes the code there differ from the code here, in Git's order.
    let yours = names.lines().filter_map(|l| l.split_once('\t'));
    let yours = yours.filter(|(_, name)| edited.contains(name));
    let yours = yours.map(|(_, name)| format!("{} (your change to it)", readable(name)));
    let left_out: Vec<String> = yours
        .chain(left_out.iter().map(|name| readable(name)))
        .collect();
    let pointers = pointers(&repo, &env).await.ok();
    let links = git(&repo, &["ls-tree", "-r", &sent], &[]).await?;
    let links = links.lines().filter(|l| l.starts_with("160000 "));
    let links = links.filter_map(|l| Some(readable(l.split_once('\t')?.1)));
    let inside = std::fs::canonicalize(cwd)?;
    let inside = inside.strip_prefix(&repo).unwrap_or(Path::new(""));
    Ok(Sendable {
        head,
        commit: sent,
        changed,
        left_out,
        here,
        edited: edited.len(),
        pointers,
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

#[cfg(test)]
mod tests;
