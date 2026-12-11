//! Managed scratch registration. The marker precedes Git registration and is
//! removed last; `.git` and the registry backpointer must describe one checkout.
use crate::{
    Context, Error, Output, Result, cli::Options, git::Git, obj, parent, require, storage,
};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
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
type RepoFacts = BTreeMap<String, Option<Arc<(PathBuf, PathBuf, String)>>>;
fn repo_facts(
    interrupted: &AtomicBool,
    facts: &mut RepoFacts,
    raw: &str,
) -> Result<Arc<(PathBuf, PathBuf, String)>> {
    if !facts.contains_key(raw) {
        let resolved = Git::root(Path::new(raw), interrupted).and_then(|repo| {
            let git = Git::new(&repo, interrupted);
            let common = common(&git)?;
            let listing = git.text(&["worktree", "list", "--porcelain"])?;
            Ok((repo, common, listing))
        });
        // An interrupted lookup says nothing about the repository: do not record it.
        match resolved {
            Err(error) if interrupted.load(Ordering::Relaxed) => {
                return Err(error);
            }
            resolved => facts.insert(raw.to_owned(), resolved.ok().map(Arc::new)),
        };
    }
    facts[raw]
        .clone()
        .ok_or_else(|| Error::new(2, "scratch repository does not resolve"))
}
/// `facts` lets `list` resolve each repository once instead of once per entry.
fn validate(
    interrupted: &AtomicBool,
    base: &Path,
    dir: &Path,
    fields: &BTreeMap<String, String>,
    existing: bool,
    facts: Option<&Mutex<RepoFacts>>,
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
        Some(facts) => Some(repo_facts(
            interrupted,
            &mut facts.lock().expect("scratch facts lock poisoned"),
            raw,
        )?),
        None => None,
    };
    let repo = match known.as_deref() {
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
        let common_path = match known.as_deref() {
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
        let listing = match known.as_deref() {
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
        ["add", "remove", "list", "prune"].contains(&action),
        "scratch-worktree requires add, remove, list or prune",
    )?;
    for flag in ["older-than", "max", "apply", "dry-run"] {
        require(
            !o.has(flag) || action == "prune",
            format!("--{flag} applies to prune"),
        )?;
    }
    require(
        !(o.has("apply") && o.has("dry-run")),
        "--apply and --dry-run are mutually exclusive",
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
    if action == "prune" {
        return prune(c, o, &base);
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
        let facts = Mutex::new(RepoFacts::new());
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
    Ok(Output {
        code: 0,
        stdout: format!("removed: {}\n", worktree.display()).into_bytes(),
        stderr: release_slots(&worktree),
    })
}
fn release_slots(worktree: &Path) -> Vec<u8> {
    let roots = oms_command_operations::cargo_slot::cargo_slot_roots();
    let release = oms_command_operations::cargo_slot::release_cargo_slots(worktree, &roots);
    let mut stderr = Vec::new();
    for error in release.errors {
        stderr.extend_from_slice(
            format!("scratch-worktree: cargo slot cleanup warning: {error}\n").as_bytes(),
        );
    }
    stderr
}

const PRUNE_DEFAULT_DAYS: u64 = 7;
const PRUNE_DEFAULT_MAX: usize = 20;
/// Ignored per-tree records that outlive the work; their tree is kept.
const PRUNE_RECORDS: &[&str] = &["plan/tasks.json", "failures.jsonl", "landings.jsonl"];

/// The repository a prune serves: candidates must be registered in its
/// common directory, whatever path their marker recorded.
struct PruneScope {
    root: PathBuf,
    cwd: PathBuf,
    common: PathBuf,
    listing: String,
}
/// A kept tree: path, reason and idle seconds when measured.
type PruneKeep = (PathBuf, String, Option<u64>);
type Proof<T> = std::result::Result<T, String>;
struct PruneCandidate {
    dir: PathBuf,
    worktree: PathBuf,
    fields: BTreeMap<String, String>,
    age: u64,
}

fn prune_line(action: &str, path: &Path, reason: &str, age: Option<u64>) -> Result<String> {
    let mut items = vec![
        ("action", action.into()),
        ("path", path.to_string_lossy().into_owned().into()),
        ("reason", reason.into()),
    ];
    if let Some(age) = age {
        items.push(("age_days", ((age / 86_400) as usize).into()));
    }
    let raw = obj(items).json(false).map_err(|e| Error::new(2, e))?;
    Ok(format!("{}\n", String::from_utf8_lossy(&raw).trim_end()))
}
fn unprovable(what: impl std::fmt::Display) -> String {
    format!("unprovable: {what}")
}
/// `Ok(None)` dead or absent, `Ok(Some(pid))` live, `Err` unproven; the
/// marker's `process-start` tells a reused pid from its original owner.
fn owner_live(fields: &BTreeMap<String, String>) -> std::result::Result<Option<u32>, ()> {
    let Some(raw) = fields.get("pid") else {
        return Ok(None);
    };
    let pid = raw.parse::<u32>().ok().filter(|p| *p > 0).ok_or(())?;
    if !oms_command_operations::lock::pid_alive(i64::from(pid)) {
        return Ok(None);
    }
    match fields.get("process-start") {
        Some(start)
            if oms_command_operations::lock::process_start(pid).is_some_and(|s| s != *start) =>
        {
            Ok(None)
        }
        _ => Ok(Some(pid)),
    }
}
fn gitmeta(worktree: &Path) -> Proof<PathBuf> {
    let pointer = worktree.join(".git");
    let meta = std::fs::symlink_metadata(&pointer).map_err(|e| format!(".git pointer: {e}"))?;
    if !meta.is_file() || meta.len() > 4096 {
        return Err(".git is not a worktree pointer file".into());
    }
    let raw = std::fs::read_to_string(&pointer).map_err(|e| format!(".git pointer: {e}"))?;
    let target = raw
        .trim()
        .strip_prefix("gitdir: ")
        .ok_or(".git is not a worktree pointer file")?;
    std::fs::canonicalize(worktree.join(target)).map_err(|e| format!("worktree registry: {e}"))
}
/// A missing path is `None`; any other stat error leaves the proof unprovable.
fn stat_optional(path: &Path) -> Proof<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unprovable(format!("{}: {e}", path.display()))),
    }
}
/// Seconds since the newest activity Git or OMS leaves on the tree. The
/// registry directory itself is skipped: a read-only `git status` elsewhere
/// creates `index.lock` there and would reset the age.
fn idle_seconds(dir: &Path, worktree: &Path, meta: &Path) -> Proof<u64> {
    let now = std::time::SystemTime::now();
    let mut idle = None::<u64>;
    for path in [
        dir.join(".oh-my-setting-tmp"),
        worktree.to_owned(),
        worktree.join(".oms"),
        worktree.join(".oms/artifacts"),
        meta.join("HEAD"),
        meta.join("index"),
        meta.join("logs/HEAD"),
    ] {
        if let Some(meta) = stat_optional(&path)? {
            let modified = meta
                .modified()
                .map_err(|e| unprovable(format!("{}: {e}", path.display())))?;
            let age = now.duration_since(modified).map_or(0, |d| d.as_secs());
            idle = Some(idle.map_or(age, |i| i.min(age)));
        }
    }
    Ok(idle.unwrap_or(0))
}
/// The first `.git` under `worktree` other than its own pointer, relative to
/// it. Symlinks are not followed; any read error leaves the proof unprovable.
fn nested_git(interrupted: &AtomicBool, worktree: &Path) -> Proof<Option<PathBuf>> {
    let own = worktree.join(".git");
    let fail = |path: &Path, e: std::io::Error| unprovable(format!("{}: {e}", path.display()));
    let mut dirs = vec![worktree.to_owned()];
    while let Some(dir) = dirs.pop() {
        crate::check(interrupted).map_err(|e| unprovable(e.message))?;
        for entry in std::fs::read_dir(&dir).map_err(|e| fail(&dir, e))? {
            let entry = entry.map_err(|e| fail(&dir, e))?;
            let path = entry.path();
            if path == own {
                continue;
            }
            if entry.file_name() == ".git" {
                return Ok(Some(
                    path.strip_prefix(worktree).unwrap_or(&path).to_owned(),
                ));
            }
            if entry.file_type().map_err(|e| fail(&path, e))?.is_dir() {
                dirs.push(path);
            }
        }
    }
    Ok(None)
}
/// Whether a scratch directory belongs to this repository, by evidence that
/// survives a damaged marker: a registration in this repository's listing, a
/// `.git` pointer into its registry, or a marker `repo` naming one of its checkouts.
fn prune_ours(scope: &PruneScope, dir: &Path, repo: Option<&String>) -> bool {
    let listed = || {
        scope
            .listing
            .lines()
            .filter_map(|l| l.strip_prefix("worktree "))
            .map(Path::new)
    };
    if listed().any(|p| p.starts_with(dir)) {
        return true;
    }
    let registry = scope.common.join("worktrees");
    let name = dir.to_string_lossy();
    let suffix = name.rsplit('.').next().unwrap_or("");
    if [format!("wt-{suffix}"), "wt".into()]
        .iter()
        .any(|w| gitmeta(&dir.join(w)).is_ok_and(|m| m.parent() == Some(registry.as_path())))
    {
        return true;
    }
    repo.and_then(|r| std::fs::canonicalize(r).ok())
        .is_some_and(|r| r == scope.root || listed().any(|p| p == r))
}
/// Git-free screening; `None` is a directory of another repository.
fn prune_screen(
    scope: &PruneScope,
    dir: &Path,
    threshold: u64,
) -> Option<std::result::Result<PruneCandidate, PruneKeep>> {
    let fields = match marker(dir) {
        Ok(fields) => fields,
        Err(e) => {
            return prune_ours(scope, dir, None)
                .then(|| Err((dir.to_owned(), unprovable(e.message), None)));
        }
    };
    if !prune_ours(scope, dir, fields.get("repo")) {
        return None;
    }
    let Some(worktree) = fields.get("worktree").map(PathBuf::from) else {
        return Some(Err((
            dir.to_owned(),
            unprovable("incomplete scratch marker"),
            None,
        )));
    };
    let keep = |reason: String, age| Some(Err((worktree.clone(), reason, age)));
    let meta = match gitmeta(&worktree) {
        Ok(meta) => meta,
        Err(reason) => return keep(unprovable(reason), None),
    };
    if meta.parent() != Some(scope.common.join("worktrees").as_path()) {
        return keep(
            unprovable(".git pointer leaves this repository's worktree registry"),
            None,
        );
    }
    match owner_live(&fields) {
        Ok(None) => {}
        Ok(Some(pid)) => return keep(format!("owner process {pid} is running"), None),
        Err(()) => return keep("owner pid is unproven".into(), None),
    }
    if worktree == scope.root
        || scope.root.starts_with(&worktree)
        || scope.cwd.starts_with(&worktree)
    {
        return keep("holds the current checkout".into(), None);
    }
    let age = match idle_seconds(dir, &worktree, &meta) {
        Ok(age) => age,
        Err(reason) => return keep(reason, None),
    };
    if age < threshold {
        return keep("active within the --older-than threshold".into(), Some(age));
    }
    Some(Ok(PruneCandidate {
        dir: dir.to_owned(),
        worktree,
        fields,
        age,
    }))
}
/// `Ok(Some(use))` when a process has its cwd, root, executable or an open
/// file under `dir`. A vanished process holds nothing; any other read error
/// is returned, and the caller decides whether that account can matter.
fn process_holds(process: &Path, dir: &Path) -> std::io::Result<Option<String>> {
    let under = |target: PathBuf| {
        use std::os::unix::ffi::OsStrExt;
        let raw = target.as_os_str().as_bytes();
        let raw = raw.strip_suffix(b" (deleted)").unwrap_or(raw);
        Path::new(OsStr::from_bytes(raw)).starts_with(dir)
    };
    let link = |path: PathBuf| match std::fs::read_link(&path) {
        Ok(target) => Ok(under(target)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    for name in ["cwd", "root", "exe"] {
        if link(process.join(name))? {
            return Ok(Some(name.into()));
        }
    }
    let fds = match std::fs::read_dir(process.join("fd")) {
        Ok(fds) => fds,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    for fd in fds {
        let fd = fd?;
        if link(fd.path())? {
            return Ok(Some(format!("fd {}", fd.file_name().to_string_lossy())));
        }
    }
    Ok(None)
}
/// Prove no process uses `dir`. Processes of another account are skipped only
/// while `dir` is owned by this account with no group or other access, since
/// they cannot enter it (root is the exception this scan cannot see); an
/// unreadable process of this account, or a missing process table, keeps the tree.
/// A table whose `self` does not name this process, or whose scan never saw
/// it, is not this namespace's procfs and keeps the tree too.
fn prune_holders(proc_root: &Path, dir: &Path) -> Proof<()> {
    let uid = rustix::process::getuid().as_raw();
    let owner_only = std::fs::symlink_metadata(dir)
        .map_err(|e| unprovable(format!("{}: {e}", dir.display())))
        .map(|m| m.uid() == uid && m.mode() & 0o077 == 0)?;
    let uid = uid.to_string();
    let scan = |e: std::io::Error| unprovable(format!("cannot scan processes: {e}"));
    let me = std::process::id();
    let mut seen = false;
    let mut blind = None;
    for entry in std::fs::read_dir(proc_root).map_err(scan)? {
        let entry = entry.map_err(scan)?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let status = match std::fs::read_to_string(entry.path().join("status")) {
            Ok(status) => status,
            // ESRCH: the process exited between open and read.
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    || e.raw_os_error() == Some(rustix::io::Errno::SRCH.raw_os_error()) =>
            {
                continue;
            }
            Err(e) => {
                blind.get_or_insert_with(|| format!("process {pid} cannot be inspected: {e}"));
                continue;
            }
        };
        let same = status
            .lines()
            .find_map(|l| l.strip_prefix("Uid:"))
            .map(|ids| ids.split_whitespace().any(|id| id == uid));
        seen |= pid == me && same == Some(true);
        match (process_holds(&entry.path(), dir), same) {
            (Ok(Some(what)), _) => return Err(format!("process {pid} uses the tree ({what})")),
            (Ok(None), Some(_)) => {}
            (Err(_), Some(false)) if owner_only => {}
            (Err(e), _) => {
                blind.get_or_insert_with(|| format!("process {pid} cannot be inspected: {e}"));
            }
            (Ok(None), None) => {
                blind.get_or_insert_with(|| format!("process {pid} has no readable owner"));
            }
        }
    }
    if let Some(reason) = blind {
        return Err(unprovable(reason));
    }
    let named = std::fs::read_link(proc_root.join("self")).ok();
    if !seen || named.as_deref() != Some(Path::new(&me.to_string())) {
        return Err(unprovable("the process table does not show prune itself"));
    }
    Ok(())
}
/// Prove one scratch directory safe to delete now: Git facts first, then the
/// Git-free conditions and the process scan, so the last check precedes removal.
fn prune_proof(
    c: &Context<'_>,
    git: &Git<'_>,
    base: &Path,
    scope: &mut PruneScope,
    dir: &Path,
    threshold: u64,
) -> std::result::Result<(PruneCandidate, String), PruneKeep> {
    let candidate = match prune_screen(scope, dir, threshold) {
        Some(Ok(candidate)) => candidate,
        Some(Err(keep)) => return Err(keep),
        None => {
            return Err((
                dir.to_owned(),
                unprovable("no longer attributable to this repository"),
                None,
            ));
        }
    };
    let age = Some(candidate.age);
    let keep = |reason: String| (candidate.worktree.clone(), reason, age);
    let fail = |e: Error| keep(unprovable(e.message));
    let head_file = |meta: &Path| {
        std::fs::read(meta.join("HEAD")).map_err(|e| keep(unprovable(format!("HEAD: {e}"))))
    };
    let facts = Mutex::new(RepoFacts::from([(
        value(&candidate.fields, "repo").map_err(fail)?.to_owned(),
        Some(Arc::new((
            scope.root.clone(),
            scope.common.clone(),
            scope.listing.clone(),
        ))),
    )]));
    let (_, worktree) = validate(
        c.interrupted,
        base,
        dir,
        &candidate.fields,
        true,
        Some(&facts),
    )
    .map_err(fail)?;
    let meta = gitmeta(&worktree).map_err(|e| keep(unprovable(e)))?;
    let head_before = head_file(&meta)?;
    let tree = Git::new(&worktree, c.interrupted);
    tree.safe().map_err(fail)?;
    let status = tree
        .run(&[
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ])
        .map_err(fail)?;
    if !status.is_empty() {
        return Err(keep("has uncommitted or untracked changes".into()));
    }
    let head = tree.commit("HEAD").map_err(fail)?;
    // Physical ancestry: a local replace ref or graft must not publish `head`.
    let remotes = tree
        .text(&["for-each-ref", "--format=%(refname)", "refs/remotes"])
        .map_err(fail)?;
    let mut unread = None;
    let mut reached = None;
    for remote in remotes.lines() {
        match crate::reconcile::ancestor(&tree, &head, remote).map_err(fail)? {
            Some(true) => {
                reached = Some(remote);
                break;
            }
            Some(false) => {}
            None => unread = unread.or(Some(remote)),
        }
    }
    let reached = match (reached, unread) {
        (Some(reached), _) => reached,
        (None, Some(remote)) => return Err(keep(unprovable(format!("ancestry of {remote}")))),
        (None, None) => return Err(keep("HEAD is not on any remote-tracking ref".into())),
    };
    scope.listing = git
        .text(&["worktree", "list", "--porcelain"])
        .map_err(fail)?;
    // Git-free conditions last, so nothing created during the Git proof escapes them.
    if marker(dir).map_err(fail)? != candidate.fields {
        return Err(keep("scratch marker changed during prune".into()));
    }
    if head_before != head_file(&meta)? {
        return Err(keep("HEAD moved during prune".into()));
    }
    for child in std::fs::read_dir(dir).map_err(|e| fail(e.into()))? {
        let child = child.map_err(|e| fail(e.into()))?;
        if child.path() != worktree && child.file_name() != ".oh-my-setting-tmp" {
            return Err(keep("scratch directory has additional children".into()));
        }
    }
    if scope.listing.lines().any(|l| {
        l.strip_prefix("worktree ")
            .is_some_and(|p| Path::new(p) != worktree && Path::new(p).starts_with(&worktree))
    }) {
        return Err(keep("contains a nested registered worktree".into()));
    }
    match std::fs::read_dir(worktree.join(".oms/tmp")) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return Err(keep("holds .oms/tmp entries".into()));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(keep(unprovable(format!(".oms/tmp: {e}")))),
    }
    for record in PRUNE_RECORDS {
        if stat_optional(&worktree.join(".oms").join(record))
            .map_err(keep)?
            .is_some_and(|m| m.len() > 0)
        {
            return Err(keep(format!("holds .oms/{record}")));
        }
    }
    // Ignored paths hide an unregistered repository or another repository's worktree.
    if let Some(found) = nested_git(c.interrupted, &worktree).map_err(keep)? {
        return Err(keep(format!(
            "contains a nested .git at {}",
            found.display()
        )));
    }
    prune_holders(&c.services.proc_root(), dir).map_err(keep)?;
    Ok((candidate, format!("HEAD is on {reached}")))
}
/// Delete one proven tree without `--force`; the marker is restored when the
/// directory cannot be emptied so a later pass still recognizes the residue.
fn prune_remove(git: &Git<'_>, candidate: &PruneCandidate) -> Result<()> {
    let marker_bytes = storage::read(&candidate.dir, Path::new(".oh-my-setting-tmp"), false)?;
    git.raw(&[
        OsStr::new("worktree"),
        OsStr::new("remove"),
        candidate.worktree.as_os_str(),
    ])?;
    std::fs::remove_file(candidate.dir.join(".oh-my-setting-tmp"))?;
    if let Err(e) = std::fs::remove_dir(&candidate.dir) {
        let _ = storage::replace(
            &candidate.dir,
            Path::new(".oh-my-setting-tmp"),
            None,
            &marker_bytes,
        );
        return Err(e.into());
    }
    Ok(())
}
/// Remove old, dead-owner, clean, unused scratch worktrees of one repository
/// whose HEAD is on a remote-tracking ref; every other tree of the repository
/// is reported with the reason it was kept.
fn prune(c: &Context<'_>, o: &Options, base: &Path) -> Result<Output> {
    require(o.words.len() == 1, "unexpected scratch-worktree argument")?;
    let days = o
        .value("older-than", &PRUNE_DEFAULT_DAYS.to_string())
        .parse::<u64>()
        .map_err(|_| Error::new(2, "--older-than must be a whole number of days"))?;
    let max = o
        .value("max", &PRUNE_DEFAULT_MAX.to_string())
        .parse::<usize>()
        .map_err(|_| Error::new(2, "--max must be a whole number"))?;
    let apply = o.has("apply");
    let root = c.repo(o)?;
    let git = Git::new(&root, c.interrupted);
    git.safe()?;
    // One registry lock spans screening, every proof and every removal.
    let registry = if apply {
        Some(registry_lock(&git)?)
    } else {
        None
    };
    let mut scope = PruneScope {
        cwd: std::fs::canonicalize(c.cwd)?,
        common: common(&git)?,
        listing: git.text(&["worktree", "list", "--porcelain"])?,
        root: root.clone(),
    };
    let threshold = days.saturating_mul(86_400);
    let mut out = String::new();
    let mut candidates = Vec::new();
    let mut kept = 0usize;
    let base = match std::fs::canonicalize(base) {
        Ok(base) => Some(base),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    if let Some(base) = &base {
        let mut entries = std::fs::read_dir(base)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            crate::check(c.interrupted)?;
            if !entry
                .file_name()
                .to_string_lossy()
                .starts_with("oh-my-setting-scratch.")
            {
                continue;
            }
            match prune_screen(&scope, &entry.path(), threshold) {
                None => {}
                Some(Ok(candidate)) => candidates.push(candidate),
                Some(Err((path, reason, age))) => {
                    kept += 1;
                    out += &prune_line("keep", &path, &reason, age)?;
                }
            }
        }
    }
    // Oldest first, so the --max bound spends its proofs on the stalest trees.
    candidates.sort_by(|a, b| b.age.cmp(&a.age).then_with(|| a.dir.cmp(&b.dir)));
    let (mut removable, mut removed, mut deferred) = (0usize, 0usize, 0usize);
    let mut released = Vec::new();
    for candidate in candidates {
        crate::check(c.interrupted)?;
        if removable >= max {
            deferred += 1;
            out += &prune_line(
                "defer",
                &candidate.worktree,
                "--max reached",
                Some(candidate.age),
            )?;
            continue;
        }
        let base = base.as_deref().unwrap_or(Path::new("/"));
        let (fresh, basis) = match prune_proof(c, &git, base, &mut scope, &candidate.dir, threshold)
        {
            Ok(proven) => proven,
            Err((path, reason, age)) => {
                kept += 1;
                out += &prune_line("keep", &path, &reason, age)?;
                continue;
            }
        };
        removable += 1;
        if !apply {
            out += &prune_line("would-remove", &fresh.worktree, &basis, Some(fresh.age))?;
            continue;
        }
        match prune_remove(&git, &fresh) {
            Ok(()) => {
                removed += 1;
                released.push(fresh.worktree.clone());
                out += &prune_line("removed", &fresh.worktree, &basis, Some(fresh.age))?;
            }
            Err(e) => {
                kept += 1;
                let reason = format!("removal failed: {}", e.message);
                out += &prune_line("keep", &fresh.worktree, &reason, Some(fresh.age))?;
            }
        }
    }
    drop(registry);
    let mut stderr = Vec::new();
    for worktree in released {
        stderr.extend(release_slots(&worktree));
    }
    let summary = obj([
        ("action", "summary".into()),
        ("mode", if apply { "apply" } else { "dry-run" }.into()),
        ("older_than_days", (days as usize).into()),
        ("max", max.into()),
        ("removable", removable.into()),
        ("removed", removed.into()),
        ("kept", kept.into()),
        ("deferred", deferred.into()),
    ])
    .json(false)
    .map_err(|e| Error::new(2, e))?;
    out += String::from_utf8_lossy(&summary).trim_end();
    out.push('\n');
    Ok(Output {
        code: 0,
        stdout: out.into_bytes(),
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

    /// The real process table names this process while it holds a file open.
    #[cfg(target_os = "linux")]
    #[test]
    fn prune_holders_sees_an_open_file_in_the_live_process_table() {
        let dir = storage::Temp::new("oms-wt-prune-holder").unwrap();
        let held = std::fs::File::create(dir.path.join("held")).unwrap();
        let found = prune_holders(Path::new("/proc"), &dir.path).unwrap_err();
        let own = format!("process {} uses the tree (fd ", std::process::id());
        assert!(found.starts_with(&own), "{found}");
        drop(held);
        let after = prune_holders(Path::new("/proc"), &dir.path);
        // Other unreadable processes of this account may keep it unprovable.
        assert!(
            after.as_ref().is_ok() || after.as_ref().unwrap_err().starts_with("unprovable"),
            "{after:?}"
        );
    }
}
