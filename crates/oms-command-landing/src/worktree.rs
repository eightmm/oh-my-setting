//! Managed scratch registration. The marker precedes Git registration and is
//! removed last; `.git` and the registry backpointer must describe one checkout.
use crate::{Context, Error, Output, Result, cli::Options, git::Git, parent, require, storage};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

pub(crate) fn common(git: &Git<'_>) -> Result<PathBuf> {
    let p = PathBuf::from(git.text(&["rev-parse", "--git-common-dir"])?);
    Ok(std::fs::canonicalize(if p.is_absolute() {
        p
    } else {
        git.repo.join(p)
    })?)
}
pub(crate) fn registry_lock(git: &Git<'_>) -> Result<oms_lock::Guard> {
    storage::lock(&common(git)?.join("worktrees"), git.interrupted)
}
fn root() -> Result<PathBuf> {
    let p = oms_reference::repository::Resolver::from_env()?.managed_root;
    require(
        p.is_absolute(),
        "delegate worktree root must be an absolute path",
    )?;
    Ok(p)
}
fn marker(dir: &Path) -> Result<BTreeMap<String, String>> {
    let raw = storage::read(dir, Path::new(".oh-my-setting-tmp"), false)?;
    require(raw.len() <= 16 * 1024, "scratch marker is too large")?;
    let text = std::str::from_utf8(&raw).map_err(|_| Error::new(2, "invalid scratch marker"))?;
    let mut fields = BTreeMap::new();
    for l in text.lines() {
        if let Some((k, v)) = l.split_once('=') {
            require(
                fields.insert(k.into(), v.into()).is_none(),
                "duplicate scratch marker field",
            )?;
        }
    }
    require(
        fields
            .get("kind")
            .is_some_and(|s| s == "oh-my-setting-temp")
            && fields.get("temporary").is_some_and(|s| s == "1"),
        "not a scratch marker",
    )?;
    Ok(fields)
}
fn value<'a>(fields: &'a BTreeMap<String, String>, key: &str) -> Result<&'a str> {
    fields
        .get(key)
        .map(String::as_str)
        .ok_or_else(|| Error::new(2, "incomplete scratch marker"))
}
fn owner(c: &Context<'_>, o: &Options) -> Result<u32> {
    if o.has("owner-pid") {
        let p = o
            .get("owner-pid")
            .parse::<u32>()
            .map_err(|_| Error::new(2, "--owner-pid must be a positive process id"))?;
        require(
            p > 0
                && p != std::process::id()
                && oms_command_operations::lock::pid_alive(i64::from(p)),
            "owner process is not running or cannot outlive this call",
        )?;
        return Ok(p);
    }
    let mut pid = rustix::process::getppid()
        .map(|p| p.as_raw_nonzero().get() as u32)
        .ok_or_else(|| Error::new(2, "cannot find a session owner"))?;
    let mut last = None;
    for _ in 0..16 {
        if pid <= 1 {
            break;
        }
        let out = crate::git::process(
            c.cwd,
            vec![
                "ps".into(),
                "-o".into(),
                "ppid=".into(),
                "-o".into(),
                "comm=".into(),
                "-p".into(),
                pid.to_string().into(),
            ],
            None,
            std::time::Duration::from_secs(5),
            c.interrupted,
            &[],
        )?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut parts = text.split_whitespace();
        let next = parts.next().and_then(|s| s.parse::<u32>().ok());
        let name = parts
            .next()
            .unwrap_or("")
            .rsplit('/')
            .next()
            .unwrap_or("")
            .trim_start_matches('-');
        if ![
            "bash", "sh", "zsh", "dash", "ksh", "mksh", "fish", "env", "timeout", "nohup",
        ]
        .contains(&name)
            && !name.is_empty()
        {
            return Ok(pid);
        }
        last = Some(pid);
        if let Some(next) = next {
            pid = next;
        } else {
            break;
        }
    }
    last.ok_or_else(|| Error::new(2, "cannot find a session process to own the worktree"))
}
/// Root, common directory and `worktree list --porcelain` of one marker
/// `repo` value; `None` records a repository that failed to resolve.
type RepoFacts = BTreeMap<String, Option<(PathBuf, PathBuf, String)>>;
fn repo_facts<'a>(
    c: &Context<'_>,
    facts: &'a mut RepoFacts,
    raw: &str,
) -> Result<&'a (PathBuf, PathBuf, String)> {
    if !facts.contains_key(raw) {
        let resolved = Git::root(Path::new(raw), c.interrupted).and_then(|repo| {
            let git = Git::new(&repo, c.interrupted);
            let common = common(&git)?;
            let listing = git.text(&["worktree", "list", "--porcelain"])?;
            Ok((repo, common, listing))
        });
        // An interrupted lookup says nothing about the repository: do not record it.
        match resolved {
            Err(error) if c.interrupted.load(std::sync::atomic::Ordering::Relaxed) => {
                return Err(error);
            }
            resolved => facts.insert(raw.to_owned(), resolved.ok()),
        };
    }
    facts[raw]
        .as_ref()
        .ok_or_else(|| Error::new(2, "scratch repository does not resolve"))
}
/// `facts` lets `list` resolve each repository once instead of once per entry.
fn validate(
    interrupted: &AtomicBool,
    base: &Path,
    dir: &Path,
    fields: &BTreeMap<String, String>,
    existing: bool,
    facts: Option<&RepoFacts>,
) -> Result<(PathBuf, PathBuf)> {
    let physical = std::fs::canonicalize(dir)?;
    require(
        physical.parent() == Some(base)
            && !std::fs::symlink_metadata(dir)?.file_type().is_symlink()
            && std::fs::metadata(dir)?.uid() == rustix::process::getuid().as_raw(),
        "scratch directory is outside the owned delegate root",
    )?;
    let leaf = physical.file_name().unwrap().to_string_lossy();
    require(
        leaf.starts_with("oh-my-setting-scratch."),
        "not a scratch worktree",
    )?;
    let suffix = leaf.rsplit('.').next().unwrap();
    let worktree = PathBuf::from(value(fields, "worktree")?);
    require(
        worktree == physical.join(format!("wt-{suffix}")) || worktree == physical.join("wt"),
        "marker does not describe the scratch worktree",
    )?;
    let raw = value(fields, "repo")?;
    let known = match facts {
        Some(facts) => Some(
            facts
                .get(raw)
                .and_then(Option::as_ref)
                .ok_or_else(|| Error::new(2, "scratch repository does not resolve"))?,
        ),
        None => None,
    };
    let repo = match known {
        Some((repo, _, _)) => repo.clone(),
        None => Git::root(Path::new(raw), interrupted)?,
    };
    let git = Git::new(&repo, interrupted);
    if existing {
        require(
            std::fs::canonicalize(&worktree)? == worktree
                && !std::fs::symlink_metadata(&worktree)?
                    .file_type()
                    .is_symlink(),
            "unsafe scratch worktree path",
        )?;
        let pointer = storage::read(&worktree, Path::new(".git"), false)?;
        let pointer = std::str::from_utf8(&pointer)
            .map_err(|_| Error::new(2, "invalid .git pointer"))?
            .trim();
        let pointer = pointer
            .strip_prefix("gitdir: ")
            .ok_or_else(|| Error::new(2, "scratch .git must be a registry pointer"))?;
        let gitmeta = std::fs::canonicalize(worktree.join(pointer))?;
        let common_path = match known {
            Some((_, common_path, _)) => common_path.clone(),
            None => common(&git)?,
        };
        require(
            gitmeta.parent() == Some(common_path.join("worktrees").as_path()),
            "scratch gitmeta leaves the worktree registry",
        )?;
        let back = storage::read(&gitmeta, Path::new("gitdir"), false)?;
        require(
            Path::new(
                std::str::from_utf8(&back)
                    .map_err(|_| Error::new(2, "invalid registry backpointer"))?
                    .trim(),
            ) == worktree.join(".git"),
            "marker and Git registration disagree",
        )?;
        require(
            common(&Git::new(&worktree, interrupted))? == common_path,
            "scratch belongs to another Git common directory",
        )?;
        let listing = match known {
            Some((_, _, listing)) => std::borrow::Cow::Borrowed(listing.as_str()),
            None => std::borrow::Cow::Owned(git.text(&["worktree", "list", "--porcelain"])?),
        };
        require(
            listing.lines().any(|l| {
                l.strip_prefix("worktree ")
                    .is_some_and(|p| Path::new(p) == worktree)
            }),
            "scratch is not registered",
        )?;
    }
    Ok((repo, worktree))
}
const HYGIENE_STAMP: &str = ".oms-scratch-hygiene.stamp";
const HYGIENE_INTERVAL_SECS: u64 = 3600;

fn claim_hygiene_slot(base: &Path, now: u64) -> bool {
    let Ok(root) = storage::root(base) else {
        return false;
    };
    let options = oms_safe_fs::MutationOptions {
        read: oms_safe_fs::ByteReadOptions {
            missing_ok: true,
            max_bytes: 64,
        },
        create_parent: false,
        max_output: 64,
        ..oms_safe_fs::MutationOptions::default()
    };
    root.atomic_mutate(
        Path::new(HYGIENE_STAMP),
        options,
        |current| -> std::result::Result<Vec<u8>, ()> {
            let last = std::str::from_utf8(current)
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok());
            if let Some(last) = last
                && now.saturating_sub(last) < HYGIENE_INTERVAL_SECS
            {
                return Err(());
            }
            Ok(format!("{now}\n").into_bytes())
        },
    )
    .is_ok()
}

fn cleanup_args(source: &Path, exe: &Path) -> Vec<String> {
    let mut args = Vec::new();
    if let Some((source, rev)) = oms_safe_fs::staged_dispatch_args(source, exe) {
        args.extend(["--oms-dispatch".into(), source, rev, "--".into()]);
    }
    args.extend(["cleanup".into(), "--apply".into()]);
    args
}

fn spawn_background_cleanup(source: &Path, exe: &Path, repo: &Path) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    std::process::Command::new(exe)
        .args(cleanup_args(source, exe))
        .current_dir(repo)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
}

fn hygiene_pass_with(
    is_child: bool,
    interrupted: &std::sync::atomic::AtomicBool,
    base: &Path,
    repo: &Path,
    now: u64,
    spawn: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Vec<u8> {
    if is_child || interrupted.load(std::sync::atomic::Ordering::Relaxed) {
        return Vec::new();
    }
    if !claim_hygiene_slot(base, now) {
        return Vec::new();
    }
    if spawn(repo).is_ok() {
        b"scratch-worktree: background cleanup started\n".to_vec()
    } else {
        Vec::new()
    }
}

fn hygiene_pass(c: &Context<'_>, base: &Path, repo: &Path) -> Vec<u8> {
    hygiene_pass_with(
        crate::child(),
        c.interrupted,
        base,
        repo,
        crate::timestamp(),
        |repo| {
            let exe = std::env::current_exe()?;
            spawn_background_cleanup(c.source, &exe, repo)
        },
    )
}

pub(crate) fn execute(c: &Context<'_>, o: &Options) -> Result<Output> {
    parent()?;
    let action = o.action("");
    require(
        ["add", "remove", "list"].contains(&action),
        "scratch-worktree requires add, remove or list",
    )?;
    require(!o.has("base") || action == "add", "--base applies to add")?;
    require(
        !o.has("owner-pid") || action == "add",
        "--owner-pid applies to add",
    )?;
    require(
        !o.has("force") || action == "remove",
        "--force applies to remove",
    )?;
    let base = root()?;
    if action == "add" {
        require(o.words.len() == 1, "unexpected scratch-worktree argument")?;
        let repo = c.repo(o)?;
        let git = Git::new(&repo, c.interrupted);
        git.safe()?;
        let sha = git.commit(o.value("base", "HEAD"))?;
        let pid = owner(c, o)?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&base)?;
        require(
            !std::fs::symlink_metadata(&base)?.file_type().is_symlink(),
            "delegate root must not be a symbolic link",
        )?;
        if std::env::var_os("OMS_DELEGATE_WORKTREE_ROOT").is_none() {
            std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700))?;
        }
        let base = std::fs::canonicalize(&base)?;
        let suffix = oms_command_plan::storage::random_hex(8)?;
        let dir = base.join(format!("oh-my-setting-scratch.{suffix}"));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let worktree = dir.join(format!("wt-{suffix}"));
        let mut body = format!(
            "kind=oh-my-setting-temp\npid={pid}\nrepo={}\nworktree={}\ntemporary=1\n",
            repo.display(),
            worktree.display()
        );
        if let Some(start) = oms_command_operations::lock::process_start(pid) {
            body += &format!("process-start={start}\n");
        }
        storage::replace(&dir, Path::new(".oh-my-setting-tmp"), None, body.as_bytes())?;
        let _registry = registry_lock(&git)?;
        if let Err(e) = git.raw(&[
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--quiet"),
            OsStr::new("--detach"),
            worktree.as_os_str(),
            OsStr::new(&sha),
        ]) {
            if !worktree.exists() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            return Err(e);
        }
        drop(_registry);
        let stderr = hygiene_pass(c, &base, &repo);
        return Ok(Output {
            code: 0,
            stdout: format!("{}\n", worktree.display()).into_bytes(),
            stderr,
        });
    }
    if !base.exists() {
        return if action == "list" {
            Ok(Output::default())
        } else {
            Err(Error::new(2, "delegate root does not exist"))
        };
    }
    let base = std::fs::canonicalize(base)?;
    if action == "list" {
        require(o.words.len() == 1, "unexpected scratch-worktree argument")?;
        let filter = if o.has("repo") {
            Some(c.repo(o)?)
        } else {
            None
        };
        let mut facts = RepoFacts::new();
        let mut candidates = Vec::new();
        let mut entries: Vec<_> = std::fs::read_dir(&base)?.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if !entry
                .file_name()
                .to_string_lossy()
                .starts_with("oh-my-setting-scratch.")
            {
                continue;
            }
            let Ok(fields) = marker(&entry.path()) else {
                continue;
            };
            let Ok(pid) = value(&fields, "pid").unwrap_or("").parse::<u32>() else {
                continue;
            };
            if !oms_command_operations::lock::pid_alive(i64::from(pid)) {
                continue;
            }
            if let Some(start) = fields.get("process-start")
                && oms_command_operations::lock::process_start(pid).is_some_and(|s| s != *start)
            {
                continue;
            }
            crate::check(c.interrupted)?;
            if let Ok(raw) = value(&fields, "repo") {
                let _ = repo_facts(c, &mut facts, raw);
            }
            crate::check(c.interrupted)?;
            candidates.push((entry.path(), fields, pid));
        }
        let next = AtomicUsize::new(0);
        let mut slots = vec![None; candidates.len()];
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..candidates.len().min(8) {
                let (base, facts, candidates, next, filter) =
                    (&base, &facts, &candidates, &next, &filter);
                let interrupted = c.interrupted;
                handles.push(scope.spawn(move || {
                    let mut results = Vec::new();
                    while !interrupted.load(Ordering::Relaxed) {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some((path, fields, pid)) = candidates.get(index) else {
                            break;
                        };
                        if let Ok((repo, worktree)) =
                            validate(interrupted, base, path, fields, true, Some(facts))
                            && filter.as_ref().is_none_or(|p| p == &repo)
                        {
                            results.push((
                                index,
                                format!(
                                    "{}\towner={pid}\trepo={}\n",
                                    worktree.display(),
                                    repo.display()
                                ),
                            ));
                        }
                    }
                    results
                }));
            }
            for handle in handles {
                for (index, line) in handle.join().expect("scratch validation worker panicked") {
                    slots[index] = Some(line);
                }
            }
        });
        crate::check(c.interrupted)?;
        let out = slots.into_iter().flatten().collect::<String>();
        return Ok(Output::text(out));
    }
    require(
        o.words.len() == 2,
        "remove requires one scratch worktree path",
    )?;
    let target = c.cwd.join(&o.words[1]);
    let target = if target.exists() {
        std::fs::canonicalize(target)?
    } else {
        let p = std::fs::canonicalize(target.parent().unwrap())?;
        p.join(target.file_name().unwrap())
    };
    let dir = if target
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .starts_with("oh-my-setting-scratch.")
    {
        target.clone()
    } else {
        target.parent().unwrap().to_owned()
    };
    let fields = marker(&dir)?;
    let exists = Path::new(value(&fields, "worktree")?).exists();
    let (repo, worktree) = validate(c.interrupted, &base, &dir, &fields, exists, None)?;
    require(
        target == dir || target == worktree,
        "requested path disagrees with its scratch marker",
    )?;
    if o.has("repo") {
        require(
            c.repo(o)? == repo,
            "scratch worktree belongs to another repository",
        )?;
    }
    let extra = std::fs::read_dir(&dir)?
        .flatten()
        .any(|e| e.path() != worktree && e.file_name() != ".oh-my-setting-tmp");
    require(
        !extra || o.has("force"),
        "scratch residue has additional or unrecognized children; refusing",
    )?;
    let git = Git::new(&repo, c.interrupted);
    let _registry = registry_lock(&git)?;
    if exists {
        let mut args = vec![OsStr::new("worktree"), OsStr::new("remove")];
        if o.has("force") {
            args.push(OsStr::new("--force"));
        }
        args.push(worktree.as_os_str());
        git.raw(&args)?;
    } else {
        let common = common(&git)?;
        if common.join("worktrees").exists() {
            for entry in std::fs::read_dir(common.join("worktrees"))?.flatten() {
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let raw = storage::read(&entry.path(), Path::new("gitdir"), true)?;
                if raw.strip_suffix(b"\n").unwrap_or(&raw)
                    == worktree.join(".git").as_os_str().as_encoded_bytes()
                {
                    std::fs::remove_dir_all(entry.path())?;
                }
            }
        }
    }
    if !extra {
        std::fs::remove_file(dir.join(".oh-my-setting-tmp"))?;
        std::fs::remove_dir(&dir)?;
    }
    drop(_registry);
    let roots = oms_command_operations::cargo_slot::cargo_slot_roots();
    let release = oms_command_operations::cargo_slot::release_cargo_slots(&worktree, &roots);
    let mut stderr = Vec::new();
    for error in release.errors {
        stderr.extend_from_slice(
            format!("scratch-worktree: cargo slot cleanup warning: {error}\n").as_bytes(),
        );
    }
    Ok(Output {
        code: 0,
        stdout: format!("removed: {}\n", worktree.display()).into_bytes(),
        stderr,
    })
}

/// Independent exact-commit checkout: no source registry/index mutation.
pub(crate) struct Sandbox {
    _temporary: storage::Temp,
    pub path: PathBuf,
}
impl Sandbox {
    pub fn new(
        repo: &Path,
        sha: &str,
        interrupted: &std::sync::atomic::AtomicBool,
    ) -> Result<Self> {
        Git::new(repo, interrupted).transport_safe()?;
        let temporary = storage::Temp::new("oh-my-setting-land")?;
        let path = temporary.path.join("worktree");
        let git = Git::new(temporary.path.as_path(), interrupted);
        git.raw(&[
            OsStr::new("clone"),
            OsStr::new("--quiet"),
            OsStr::new("--no-local"),
            OsStr::new("--no-hardlinks"),
            OsStr::new("--no-checkout"),
            OsStr::new("--"),
            repo.as_os_str(),
            path.as_os_str(),
        ])?;
        let clone = Git::new(&path, interrupted);
        clone.raw(&[
            OsStr::new("fetch"),
            OsStr::new("--quiet"),
            OsStr::new("--no-tags"),
            OsStr::new("--"),
            repo.as_os_str(),
            OsStr::new(sha),
            OsStr::new("+refs/remotes/*:refs/remotes/*"),
        ])?;
        clone.run(&["checkout", "--quiet", "--detach", sha])?;
        Ok(Self {
            _temporary: temporary,
            path,
        })
    }
}
pub(crate) fn cleanup(c: &Context<'_>, o: &Options) -> Result<Output> {
    require(o.words.is_empty(), "unexpected cleanup argument")?;
    if o.has("apply") {
        parent()?;
    }
    let repo = Git::root(c.cwd, c.interrupted).unwrap_or_else(|_| c.cwd.to_owned());
    let report = c.services.cleanup(&repo, o.has("apply"), c.interrupted)?;
    let mut out = format!(
        "# oh-my-setting cleanup\n\nmode: {}\n\n",
        if o.has("apply") { "apply" } else { "dry-run" }
    );
    if let Some(lines) = report.get("text").text() {
        out += lines;
    }
    out += &branch_sweep(c, &repo)?;
    Ok(Output::text(out))
}
pub(crate) fn branch_sweep(c: &Context<'_>, repo: &Path) -> Result<String> {
    let git = Git::new(repo, c.interrupted);
    let base = [
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
        "refs/heads/main",
        "refs/heads/master",
    ]
    .into_iter()
    .find(|b| git.commit(b).is_ok());
    let Some(base) = base else {
        return Ok("branches: no base available\n".into());
    };
    let used = git.text(&["worktree", "list", "--porcelain"])?;
    let mut out = String::new();
    for branch in git
        .text(&["for-each-ref", "--format=%(refname)", "refs/heads/oms/"])?
        .lines()
    {
        let short = branch.trim_start_matches("refs/heads/");
        let status = if used.lines().any(|l| l == format!("branch {branch}")) {
            "in use"
        } else if git.succeeds(&["merge-base", "--is-ancestor", branch, base])? {
            "safe to delete"
        } else if !git
            .text(&["cherry", base, branch])?
            .lines()
            .any(|l| l.starts_with('+'))
        {
            "landed by equivalent commits"
        } else {
            "still unique"
        };
        out += &format!("{short}: {status}\n");
        if ["safe to delete", "landed by equivalent commits"].contains(&status) {
            out += &format!("  git branch -D -- '{}'\n", short.replace('\'', "'\\''"));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn cleanup_args_use_staged_dispatch_when_available() {
        let base = storage::Temp::new("oms-wt-hygiene-args").unwrap();
        let rev = "a".repeat(40);
        let payload = base.path.join("target/oms-native").join(&rev);
        std::fs::create_dir_all(&payload).unwrap();
        let exe = payload.join("oms");
        std::fs::write(payload.join("manifest.json"), b"{}").unwrap();
        std::fs::write(&exe, b"").unwrap();
        let source = std::fs::canonicalize(&base.path).unwrap();
        assert_eq!(
            cleanup_args(&base.path, &exe),
            vec![
                "--oms-dispatch".to_owned(),
                source.to_string_lossy().into_owned(),
                rev,
                "--".into(),
                "cleanup".into(),
                "--apply".into(),
            ]
        );
        assert_eq!(
            cleanup_args(&base.path, &base.path.join("cargo-built")),
            vec!["cleanup", "--apply"]
        );
    }

    #[test]
    fn claim_hygiene_slot_rate_limits_within_hour() {
        let base = storage::Temp::new("oms-wt-hygiene-ut").unwrap();
        let stamp = base.path.join(HYGIENE_STAMP);
        assert!(claim_hygiene_slot(&base.path, 10_000));
        assert_eq!(std::fs::read_to_string(&stamp).unwrap(), "10000\n");
        assert!(!claim_hygiene_slot(
            &base.path,
            10_000 + HYGIENE_INTERVAL_SECS - 1
        ));
        assert_eq!(std::fs::read_to_string(&stamp).unwrap(), "10000\n");
        let next = 10_000 + HYGIENE_INTERVAL_SECS;
        assert!(claim_hygiene_slot(&base.path, next));
        assert_eq!(
            std::fs::read_to_string(&stamp).unwrap(),
            format!("{next}\n")
        );
    }

    #[test]
    fn hygiene_pass_rate_limits_and_reports_background_start() {
        let base = storage::Temp::new("oms-wt-hygiene-ut").unwrap();
        let repo = base.path.join("repo");
        let flag = AtomicBool::new(false);
        let mut calls = 0usize;

        let err = hygiene_pass_with(false, &flag, &base.path, &repo, 10_000, |r| {
            assert_eq!(r, repo);
            calls += 1;
            Ok(())
        });
        assert_eq!(err, b"scratch-worktree: background cleanup started\n");
        assert_eq!(calls, 1);

        let err = hygiene_pass_with(false, &flag, &base.path, &repo, 10_060, |_| {
            calls += 1;
            Ok(())
        });
        assert!(err.is_empty());
        assert_eq!(calls, 1);

        let err = hygiene_pass_with(
            false,
            &flag,
            &base.path,
            &repo,
            10_000 + HYGIENE_INTERVAL_SECS,
            |_| {
                calls += 1;
                Ok(())
            },
        );
        assert_eq!(err, b"scratch-worktree: background cleanup started\n");
        assert_eq!(calls, 2);
    }

    #[test]
    fn hygiene_pass_skips_harness_child_and_interrupted() {
        let base = storage::Temp::new("oms-wt-hygiene-ut").unwrap();
        let flag = AtomicBool::new(false);
        let mut calls = 0usize;

        let err = hygiene_pass_with(true, &flag, &base.path, &base.path, 10_000, |_| {
            calls += 1;
            Ok(())
        });
        assert!(err.is_empty());
        assert_eq!(calls, 0);
        assert!(!base.path.join(HYGIENE_STAMP).exists());

        flag.store(true, std::sync::atomic::Ordering::SeqCst);
        let err = hygiene_pass_with(false, &flag, &base.path, &base.path, 10_000, |_| {
            calls += 1;
            Ok(())
        });
        assert!(err.is_empty());
        assert_eq!(calls, 0);
        assert!(!base.path.join(HYGIENE_STAMP).exists());
    }

    #[test]
    fn hygiene_pass_ignores_spawn_failure() {
        let base = storage::Temp::new("oms-wt-hygiene-ut").unwrap();
        let flag = AtomicBool::new(false);
        let missing = base.path.join("missing-oms");

        let err = hygiene_pass_with(false, &flag, &base.path, &base.path, 10_000, |repo| {
            spawn_background_cleanup(&base.path, &missing, repo)
        });
        assert!(err.is_empty());
        assert!(base.path.join(HYGIENE_STAMP).is_file());
    }
}
