use crate::{
    Context, Error, Output, Result, V,
    cli::Args,
    fail, json, now, obj, out, peer, process,
    providers::{self, Target},
    safety, storage,
};
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::io::{IsTerminal, Read, Seek, SeekFrom};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(crate) use oms_command_operations::cargo_slot::CargoTargetGuard;

pub(crate) mod background;
mod settle;

/// Rollout bridge held for one critical section, as for the Plan store (#943):
/// the legacy lock is taken first (exact pre-migration path, so writers that
/// take only it still exclude us), then the `oms_lock::Lock::for_store` lock
/// (so writers under differing `OMS_LOCK_DIR` exclude each other). The legacy
/// acquisition is removed once legacy-only writers have drained.
pub(crate) struct BridgeLocks {
    // Fields drop in declaration order: the store lock is released first.
    store: oms_lock::Guard,
    legacy: oms_lock::Guard,
}

impl BridgeLocks {
    pub(crate) fn new(legacy: oms_lock::Guard, store: oms_lock::Guard) -> Self {
        Self { store, legacy }
    }
    pub(crate) fn check(&self) -> std::result::Result<(), oms_lock::Error> {
        self.legacy.check()?;
        self.store.check()
    }
}

pub(crate) struct Worktree {
    pub path: PathBuf,
    pub base: String,
    pub owner: PathBuf,
}

#[derive(PartialEq, Eq)]
struct GitFileGeneration {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    protection: (u32, u32, u32, u64),
}
impl GitFileGeneration {
    fn read(meta: &std::fs::Metadata) -> Option<Self> {
        (meta.is_file() && meta.nlink() == 1).then(|| Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
            protection: (meta.mode(), meta.uid(), meta.gid(), meta.nlink()),
        })
    }

    fn same_file(&self, other: &Self) -> bool {
        (self.device, self.inode, self.size, self.protection)
            == (other.device, other.inode, other.size, other.protection)
    }
}

struct GitFileWitness {
    path: PathBuf,
    opened: Option<(std::fs::File, GitFileGeneration)>,
}
impl GitFileWitness {
    fn open(path: PathBuf, optional: bool) -> Result<Self> {
        use rustix::fs::OFlags;
        let opened = match std::fs::File::options()
            .read(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC).bits() as i32)
            .open(&path)
        {
            Ok(file) => {
                let generation =
                    GitFileGeneration::read(&file.metadata()?).ok_or_else(worktree_git_changed)?;
                Some((file, generation))
            }
            Err(error) if optional && error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let witness = Self { path, opened };
        witness.recheck()?;
        Ok(witness)
    }

    fn recheck(&self) -> Result<()> {
        match (&self.opened, self.path.symlink_metadata()) {
            (Some((file, expected)), Ok(named))
                if GitFileGeneration::read(&named).as_ref() == Some(expected)
                    && GitFileGeneration::read(&file.metadata()?).as_ref() == Some(expected)
                    && self.path.canonicalize()? == self.path =>
            {
                Ok(())
            }
            (None, Err(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(worktree_git_changed()),
        }
    }

    fn digest(&self, check: &impl Fn() -> Result<()>) -> Result<([u8; 32], GitFileGeneration)> {
        const LIMIT: u64 = 64 * 1024 * 1024;
        let (file, expected) = self.opened.as_ref().ok_or_else(worktree_git_changed)?;
        let stamp = || GitFileGeneration::read(&file.metadata()?).ok_or_else(worktree_git_changed);
        let before = stamp()?;
        if !before.same_file(expected) || before.size > LIMIT {
            return Err(worktree_git_changed());
        }
        let mut reader = file.try_clone()?;
        reader.seek(SeekFrom::Start(0))?;
        let mut reader = reader.take(LIMIT + 1);
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 8192];
        loop {
            check()?;
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
        }
        if LIMIT + 1 - reader.limit() != before.size || stamp()? != before {
            return Err(worktree_git_changed());
        }
        Ok((digest.finalize().into(), before))
    }
}

fn worktree_git_changed() -> Error {
    Error::new(
        2,
        "Plan worker Git generation changed before Start; preserved for inspection",
    )
}

pub(crate) struct StartCheckout {
    directory: (u64, u64),
    admin: PathBuf,
    admin_generation: (u64, u64),
    files: Vec<GitFileWitness>,
}

fn physical_directory_generation(path: &Path) -> Result<(u64, u64)> {
    let info = path.symlink_metadata()?;
    if !info.is_dir() || path.canonicalize()? != path {
        return fail("Plan worker checkout does not have its expected physical path");
    }
    Ok((info.dev(), info.ino()))
}

fn git_output_path(bytes: &[u8]) -> Result<&Path> {
    let name = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if name.is_empty() || name.contains(&b'\r') || name.contains(&b'\n') || name.contains(&0) {
        return Err(worktree_git_changed());
    }
    Ok(Path::new(OsStr::from_bytes(name)))
}
fn candidate_file(
    root: &rustix::fd::OwnedFd,
    path: &Path,
    digest: &mut Sha256,
    context: &Context<'_>,
) -> Result<()> {
    use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
    storage::relative(path)?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let mut directory = None;
    let mut parts = path.components().peekable();
    let name = loop {
        let part = parts.next().ok_or_else(worktree_git_changed)?.as_os_str();
        if parts.peek().is_none() {
            break part;
        }
        directory = Some(
            fs::openat(
                directory.as_ref().unwrap_or(root),
                part,
                flags | OFlags::DIRECTORY,
                Mode::empty(),
            )
            .map_err(std::io::Error::from)?,
        );
    };
    let directory = directory.as_ref().unwrap_or(root);
    let stat =
        || fs::statat(directory, name, AtFlags::SYMLINK_NOFOLLOW).map_err(std::io::Error::from);
    let before = stat()?;
    let stamp = |stat: &fs::Stat| {
        (
            stat.st_dev,
            stat.st_ino,
            stat.st_mode,
            stat.st_size,
            stat.st_mtime,
            stat.st_mtime_nsec,
            stat.st_ctime,
            stat.st_ctime_nsec,
        )
    };
    digest.update(before.st_mode.to_le_bytes());
    digest.update(before.st_size.to_le_bytes());
    match FileType::from_raw_mode(before.st_mode) {
        FileType::RegularFile => {
            let fd =
                fs::openat(directory, name, flags, Mode::empty()).map_err(std::io::Error::from)?;
            if stamp(&fs::fstat(&fd).map_err(std::io::Error::from)?) != stamp(&before)
                || before.st_size < 0
            {
                return fail("candidate tracked file changed while opening");
            }
            let mut file = std::fs::File::from(fd).take(before.st_size as u64 + 1);
            let mut buffer = [0; 32 * 1024];
            loop {
                crate::check(context.interrupted)?;
                let read = file.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                digest.update(&buffer[..read]);
            }
            if file.limit() != 1 {
                return fail("candidate tracked file size changed while reading");
            }
        }
        FileType::Symlink => {
            let target =
                fs::readlinkat(directory, name, Vec::new()).map_err(std::io::Error::from)?;
            digest.update(target.as_bytes());
        }
        _ => return fail("candidate checkout contains an unsupported tracked file type"),
    }
    if stamp(&stat()?) != stamp(&before) {
        return fail("candidate tracked file changed during capture");
    }
    Ok(())
}

const WORKTREE_ADMIN_LOCK: &str = ".oms/tmp/worktree-admin.lock";

impl Worktree {
    pub(crate) fn create(repo: &Path, base: &str, context: &Context<'_>) -> Result<Self> {
        if base.is_empty() || base.starts_with('-') {
            return fail("invalid worktree base");
        }
        let resolved = process::git(
            context,
            repo,
            &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
        )?;
        let base = String::from_utf8_lossy(&resolved).trim().to_owned();
        let name = crate::id("peer-")?;
        let directory = Path::new(".oms/tmp").join(&name);
        let owner_path = directory.join("owner.json");
        let _owner_guard = storage::lock(repo, &owner_path, context.interrupted)?;
        storage::write_locked(
            repo,
            &owner_path,
            &_owner_guard,
            json(&obj([
                ("schema", 1usize.into()),
                ("base", base.clone().into()),
                ("id", name.into()),
            ]))?,
            false,
            context.interrupted,
        )?;
        let path = repo.join(directory).join("tree");
        let value = path
            .to_str()
            .ok_or_else(|| Error::new(2, "worktree path is not UTF-8"))?;
        // Concurrent peer-ask / peer-delegate calls share one git worktree admin
        // directory; serialize add/remove across processes on this repository.
        let _admin_guard =
            storage::lock(repo, Path::new(WORKTREE_ADMIN_LOCK), context.interrupted)?;
        process::git(
            context,
            repo,
            &[
                "-c",
                "core.hooksPath=/dev/null",
                "worktree",
                "add",
                "--detach",
                value,
                &base,
            ],
        )?;
        Ok(Self {
            path,
            base,
            owner: repo.into(),
        })
    }
    pub(crate) fn identity(&self, context: &Context<'_>) -> Result<()> {
        Self::check_identity(&self.path, &self.base, &|args| {
            process::git(context, &self.path, args)
        })
    }
    fn check_identity(
        path: &Path,
        base: &str,
        git: &impl Fn(&[&str]) -> Result<Vec<u8>>,
    ) -> Result<()> {
        let found = git(&["rev-parse", "--show-toplevel"])?;
        if Path::new(String::from_utf8_lossy(&found).trim()).canonicalize()?
            != path.canonicalize()?
        {
            return fail("worker worktree identity changed; preserved for inspection");
        }
        let head = git(&["rev-parse", "HEAD"])?;
        if String::from_utf8_lossy(&head).trim() != base {
            return fail("worker changed HEAD; worktree preserved for inspection");
        }
        Ok(())
    }
    pub(crate) fn check_bound_base(
        path: &Path,
        base: &str,
        git: impl Fn(&[&str]) -> Result<Vec<u8>>,
    ) -> Result<()> {
        Self::check_identity(path, base, &git)?;
        let staged = git(&[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--cached",
            "--ignore-submodules=none",
            "--name-only",
            "-z",
            base,
            "--",
        ])?;
        if !staged.is_empty() {
            return fail(
                "Plan worker index differs from its issued base; worktree preserved for inspection",
            );
        }
        Ok(())
    }
    pub(crate) fn bound_start_generation(&self) -> Result<(u64, u64)> {
        physical_directory_generation(&self.path)
    }

    pub(crate) fn prove_start_checkout(
        &self,
        generation: (u64, u64),
        base: &str,
        git: impl Fn(&[&str]) -> Result<Vec<u8>>,
        check: impl Fn() -> Result<()>,
    ) -> Result<StartCheckout> {
        check()?;
        if self.bound_start_generation()? != generation {
            return Err(worktree_git_changed());
        }
        let link = GitFileWitness::open(self.path.join(".git"), false)?;
        let output = git(&["rev-parse", "--absolute-git-dir"])?;
        let admin = git_output_path(&output)?.to_owned();
        let admin_generation = physical_directory_generation(&admin)?;
        let head = GitFileWitness::open(admin.join("HEAD"), false)?;
        let mut head_bytes = Vec::new();
        (&head.opened.as_ref().ok_or_else(worktree_git_changed)?.0)
            .take(66)
            .read_to_end(&mut head_bytes)?;
        if head_bytes.strip_suffix(b"\n") != Some(base.as_bytes()) {
            return Err(worktree_git_changed());
        }
        let index = GitFileWitness::open(admin.join("index"), true)?;
        let shared = git(&["rev-parse", "--shared-index-path"])?;
        let shared = if shared.is_empty() {
            None
        } else {
            let named = git_output_path(&shared)?;
            let name = named.file_name().ok_or_else(worktree_git_changed)?;
            let path = admin.join(name);
            if !name.as_bytes().starts_with(b"sharedindex.")
                || self.path.join(named).canonicalize()? != path
            {
                return Err(worktree_git_changed());
            }
            let file = GitFileWitness::open(path, false)?;
            let (digest, _) = file.digest(&check)?;
            Some((file, digest))
        };
        Self::check_bound_base(&self.path, base, git)?;
        let mut files = vec![link, head, index];
        if let Some((mut file, expected)) = shared {
            // Git freshens a split index's timestamp even on a read. Accept
            // that change only for unchanged content through the same inode.
            let (actual, generation) = file.digest(&check)?;
            if actual != expected {
                return Err(worktree_git_changed());
            }
            file.opened.as_mut().ok_or_else(worktree_git_changed)?.1 = generation;
            file.recheck()?;
            files.push(file);
        }
        Ok(StartCheckout {
            directory: generation,
            admin,
            admin_generation,
            files,
        })
    }

    pub(crate) fn recheck_start_checkout(&self, witness: &StartCheckout) -> Result<()> {
        if self.bound_start_generation()? != witness.directory
            || physical_directory_generation(&witness.admin)? != witness.admin_generation
        {
            return Err(worktree_git_changed());
        }
        for file in &witness.files {
            file.recheck()?;
        }
        Ok(())
    }
    /// Identity independent of index stat-cache rewrites by read commands.
    pub(crate) fn candidate_identity(&self, context: &Context<'_>) -> Result<String> {
        self.identity(context)?;
        let directory = self.bound_start_generation()?;
        let link = GitFileWitness::open(self.path.join(".git"), false)?;
        let output = process::git(context, &self.path, &["rev-parse", "--absolute-git-dir"])?;
        let admin = git_output_path(&output)?;
        let generation = physical_directory_generation(admin)?;
        let head = GitFileWitness::open(admin.join("HEAD"), false)?;
        let check = || crate::check(context.interrupted);
        let (link_digest, _) = link.digest(&check)?;
        let (head_digest, _) = head.digest(&check)?;
        link.recheck()?;
        head.recheck()?;
        let detached: [u8; 32] = Sha256::digest(format!("{}\n", self.base).as_bytes()).into();
        if head_digest != detached {
            return fail("candidate checkout is no longer detached at its exact base");
        }
        Ok(storage::hash(
            format!("{directory:?} {generation:?} {admin:?} {link_digest:?} {head_digest:?}")
                .as_bytes(),
        ))
    }

    pub(crate) fn candidate_snapshot(&self, context: &Context<'_>) -> Result<String> {
        use rustix::fs::{Mode, OFlags, open};
        let identity = self.candidate_identity(context)?;
        let mut digest = Sha256::new();
        digest.update(identity.as_bytes());
        let output = process::git(context, &self.path, &["rev-parse", "--git-common-dir"])?;
        let common = self.path.join(git_output_path(&output)?).canonicalize()?;
        let exclude = GitFileWitness::open(common.join("info/exclude"), true)?;
        if exclude.opened.is_some() {
            digest.update(exclude.digest(&|| crate::check(context.interrupted))?.0);
        }
        // An extra value keeps --get-all successful even with no configured value.
        let config = process::git(
            context,
            &self.path,
            &[
                "-c",
                "core.excludesFile=",
                "config",
                "--null",
                "--get-all",
                "core.excludesFile",
            ],
        )?;
        digest.update(config.len().to_le_bytes());
        digest.update(config);
        for args in [
            &["rev-parse", "HEAD"][..],
            &["write-tree"],
            &["ls-files", "-v", "-z"],
            &["ls-files", "--others", "--exclude-standard", "-z"],
        ] {
            let bytes = process::git(context, &self.path, args)?;
            digest.update(bytes.len().to_le_bytes());
            digest.update(bytes);
        }
        let entries = process::git(context, &self.path, &["ls-files", "--stage", "-z"])?;
        digest.update(entries.len().to_le_bytes());
        digest.update(&entries);
        let root = open(
            &self.path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?;
        for entry in entries
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
        {
            let tab = entry
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or_else(worktree_git_changed)?;
            let path = Path::new(OsStr::from_bytes(&entry[tab + 1..]));
            candidate_file(&root, path, &mut digest, context)?;
        }
        exclude.recheck()?;
        if self.candidate_identity(context)? != identity {
            return fail("candidate checkout identity changed during capture");
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    fn staged_patch(&self, context: &Context<'_>) -> Result<Vec<u8>> {
        process::git(
            context,
            &self.path,
            &[
                "-c",
                "diff.external=",
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--binary",
                "--full-index",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--cached",
                &self.base,
                "--",
            ],
        )
    }

    fn prepare_bound_repair(&self, captured: &[u8], context: &Context<'_>) -> Result<()> {
        self.identity(context)?;
        if self.staged_patch(context)? != captured {
            return fail(
                "Plan worker index changed after patch capture; worktree preserved for inspection",
            );
        }
        // Keep the captured edits while handing the next invocation a base index.
        process::git(context, &self.path, &["read-tree", "--reset", &self.base])?;
        Ok(())
    }

    fn pristine(&self, context: &Context<'_>) -> Result<()> {
        self.identity(context)?;
        let state = process::git(
            context,
            &self.path,
            &[
                "-c",
                "core.fsmonitor=false",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored=matching",
            ],
        )?;
        if !state.is_empty() {
            return fail("context snapshot changed; worktree preserved for inspection");
        }
        Ok(())
    }
    pub(crate) fn remove(self, context: &Context<'_>) -> Result<()> {
        self.identity(context)?;
        let path = self
            .path
            .to_str()
            .ok_or_else(|| Error::new(2, "invalid worktree path"))?;
        let admin_guard = storage::lock(
            &self.owner,
            Path::new(WORKTREE_ADMIN_LOCK),
            context.interrupted,
        )?;
        process::git(
            context,
            &self.owner,
            &["worktree", "remove", "--force", path],
        )?;
        drop(admin_guard);
        self.reclaim_wrapper();
        Ok(())
    }
    /// Best effort after a clean removal: drop `owner.json` and the emptied
    /// `.oms/tmp/peer-<id>` wrapper using descriptor-anchored `O_NOFOLLOW`
    /// handles. Any symlink or unexpected entry leaves the wrapper untouched.
    fn reclaim_wrapper(&self) {
        use rustix::fs::{
            AtFlags, Dir, FileType, Mode, OFlags, fstat, open, openat, statat, unlinkat,
        };
        let Some(wrapper) = self.path.parent() else {
            return;
        };
        let Some(id) = wrapper.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        if !id.starts_with("peer-")
            || wrapper.parent() != Some(self.owner.join(".oms/tmp").as_path())
        {
            return;
        }
        let Ok(oms) = open(
            &self.owner,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .and_then(|root_fd| {
            openat(
                &root_fd,
                ".oms",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
        })
        .and_then(|oms_fd| {
            openat(
                &oms_fd,
                "tmp",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
        }) else {
            return;
        };
        let Ok(before) = statat(&oms, id, AtFlags::SYMLINK_NOFOLLOW) else {
            return;
        };
        if FileType::from_raw_mode(before.st_mode) != FileType::Directory {
            return;
        }
        let Ok(wrapper_fd) = openat(
            &oms,
            id,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) else {
            return;
        };
        let Ok(opened) = fstat(&wrapper_fd) else {
            return;
        };
        if opened.st_dev != before.st_dev || opened.st_ino != before.st_ino {
            return;
        }
        let Ok(stream) = Dir::read_from(&wrapper_fd) else {
            return;
        };
        let mut names = Vec::new();
        for entry in stream {
            let Ok(entry) = entry else { return };
            let name = entry.file_name();
            if [b".".as_slice(), b"..".as_slice()].contains(&name.to_bytes()) {
                continue;
            }
            names.push(name.to_owned());
        }
        let owner_present = names.iter().any(|n| n.as_bytes() == b"owner.json");
        if names.len() > usize::from(owner_present) {
            return;
        }
        if owner_present {
            let Ok(st) = statat(&wrapper_fd, c"owner.json", AtFlags::SYMLINK_NOFOLLOW) else {
                return;
            };
            if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile
                || unlinkat(&wrapper_fd, c"owner.json", AtFlags::empty()).is_err()
            {
                return;
            }
        }
        drop(wrapper_fd);
        let _ = unlinkat(&oms, id, AtFlags::REMOVEDIR);
    }

    pub(crate) fn cargo_env(
        &self,
        provider: &str,
        env: &mut Vec<(OsString, OsString)>,
    ) -> CargoTargetGuard {
        oms_command_operations::cargo_slot::cargo_env(&self.owner, &self.path, provider, env)
    }
}

pub(crate) fn transition(
    repo: &Path,
    attempt: &str,
    state: &str,
    refs: V,
    context: &Context<'_>,
) -> Result<V> {
    let event = oms_command_operations::new_event(
        attempt,
        0usize.into(),
        "attempt.state_changed",
        obj([
            ("from_state", V::Null),
            ("to_state", state.into()),
            (
                "actor",
                obj([("kind", "harness".into()), ("name", "peer".into())]),
            ),
            ("refs", refs),
        ]),
    )?;
    Ok(oms_command_operations::append_lifecycle(
        repo,
        event,
        context.interrupted,
    )?)
}

pub(crate) fn provider_trace(row: &V) -> Option<(OsString, OsString)> {
    let header = format!(
        "00-{}-{}-{}",
        row.get("trace_id").text()?,
        row.get("span_id").text()?,
        row.get("trace_flags").text()?
    );
    oms_context::trace::parse_traceparent(&header)?;
    Some(("OMS_TRACEPARENT".into(), header.into()))
}
#[allow(dead_code)]
pub(crate) fn verify(
    command: &str,
    cwd: &Path,
    context: &Context<'_>,
) -> Result<process::Completed> {
    verify_env(command, cwd, &[], context)
}

pub(crate) fn verify_env(
    command: &str,
    cwd: &Path,
    environment: &[(OsString, OsString)],
    context: &Context<'_>,
) -> Result<process::Completed> {
    process::invoke_env(
        context,
        cwd,
        vec![
            "bash".into(),
            "--noprofile".into(),
            "--norc".into(),
            "-c".into(),
            command.into(),
        ],
        None,
        environment.to_vec(),
        1800,
        true,
    )
}
pub(crate) fn verification(args: &Args, repo: &Path, read: bool) -> Result<Option<String>> {
    if args.has("verify") && args.has("no-verify") {
        return fail("--verify and --no-verify are mutually exclusive");
    }
    if args.has("verify") {
        return Ok(Some(args.required("verify")?.into()));
    }
    if read || args.has("no-verify") {
        return Ok(None);
    }
    let bytes = storage::read(repo, Path::new("scripts/check.sh"), true)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    let body = String::from_utf8_lossy(&bytes);
    if body.lines().any(|l| {
        l.trim_start().starts_with("fast)") || l.contains(" fast ") && l.contains("Usage:")
    }) {
        Ok(Some("bash scripts/check.sh fast".into()))
    } else {
        fail("check.sh has no declared fast mode; give --verify CMD or --no-verify")
    }
}
fn graph_failure_reason(stderr: &[u8]) -> &'static str {
    let text = String::from_utf8_lossy(stderr);
    if text.contains("account proof service unavailable") {
        "graph-command-failed:group-proof-unavailable"
    } else if text.contains("unsafe plan ownership, permissions or links")
        || text.contains("exact private mode")
    {
        "graph-command-failed:unsafe-state-permissions"
    } else if text.contains("symbolic link") {
        "graph-command-failed:symlinked-state-path"
    } else if text.contains("file lock: InvalidSettings")
        || text.contains("file lock: InvalidTarget")
    {
        "graph-command-failed:lock-settings"
    } else if text.contains("file lock: Busy") {
        "graph-command-failed:lock-busy"
    } else if text.contains("file lock:") {
        "graph-command-failed:lock-failed"
    } else if text.contains("Python parser helper") {
        "graph-command-failed:python-helper-untrusted"
    } else if text.contains("auto-build skipped") {
        "graph-command-failed:autobuild-bound-exceeded"
    } else if text.contains("project extraction cache")
        || text.contains("invalid graph cache file")
        || text.contains("project SQLite")
    {
        "graph-command-failed:cache-failed"
    } else if text.contains("source changed during") {
        "graph-command-failed:source-changed"
    } else if text.contains("OMS_PROJECT_GRAPH_STATE") {
        "graph-command-failed:invalid-state-dir"
    } else if text.contains("harness child") {
        "graph-command-failed:harness-child-refused"
    } else if text.contains("plan write")
        || text.contains("plan read")
        || text.contains("plan storage")
        || text.contains("cannot open plan repository")
        || text.contains("graph state")
    {
        "graph-command-failed:state-storage-failed"
    } else {
        "graph-command-failed"
    }
}

fn graph_context_projection(code: i32, bytes: &[u8], stderr: &[u8]) -> String {
    let unavailable = |reason: &str| {
        format!(
            "{{\"schema\":1,\"kind\":\"oms-delegate-graph-context\",\"delivery_status\":\"error\",\"retrieval\":{{\"status\":\"error\",\"reason\":\"{reason}\"}},\"worker_snapshot_bound\":false,\"text\":\"Graph orientation unavailable; search source directly. Missing matches do not prove missing code.\"}}"
        )
    };
    if code != 0 {
        return unavailable(graph_failure_reason(stderr));
    }
    if bytes.len() > 128 * 1024 {
        return unavailable("graph-result-exceeds-limit");
    }
    let Ok(mut result) = V::parse(bytes) else {
        return unavailable("malformed-graph-result");
    };
    let status = result.get("retrieval").get("status").text().unwrap_or("");
    if result.get("schema") != &V::Num("1".into())
        || !["matched", "no-match", "partial"].contains(&status)
        || result.get("text").text().is_none()
        || result
            .get("project_graph_revision")
            .text()
            .is_none_or(|s| s.is_empty())
        || !matches!(result.get("truncated"), V::Arr(_))
        || !matches!(result.get("omitted"), V::Arr(_))
    {
        return unavailable("malformed-graph-result");
    }
    let delivery = if status == "matched"
        && (!result.get("truncated").array().is_empty()
            || !result.get("omitted").array().is_empty()
            || result.get("files").array().iter().any(|file| {
                matches!(file.get("incomplete_spans"), V::Num(n) if n.parse::<u64>().is_ok_and(|n| n > 0))
            }))
    {
        "partial"
    } else {
        status
    };
    let delivery = delivery.to_owned();
    result.set("kind", "oms-delegate-graph-context");
    result.set("delivery_status", delivery);
    result.set(
        "source_scope",
        "parent working-tree orientation; not verification or a bound worker snapshot",
    );
    result.set("worker_snapshot_bound", false);
    match result.json(false) {
        Ok(encoded) if encoded.len() <= 16 * 1024 => {
            String::from_utf8(encoded).unwrap_or_else(|_| unavailable("malformed-graph-result"))
        }
        _ => unavailable("graph-projection-exceeds-limit"),
    }
}

fn build_graph_context(
    repo: &Path,
    question: &str,
    groups: Option<oms_command_plan::services::GroupResolver>,
    interrupted: &std::sync::atomic::AtomicBool,
    helper: Result<Option<PathBuf>>,
) -> Result<String> {
    crate::check(interrupted)?;
    let helper = helper?;
    let argv: Vec<OsString> = vec![
        "project".into(),
        "map".into(),
        "--signatures".into(),
        "--json".into(),
        "--task".into(),
        question.into(),
        "--max-bytes".into(),
        "10000".into(),
        "--repo".into(),
        repo.as_os_str().to_owned(),
    ];
    let _groups = oms_command_graph::with_group_resolver(groups);
    let (code, stdout, stderr) =
        oms_command_graph::run_with_helper(&argv, repo, interrupted, helper.as_deref());
    crate::check(interrupted)?;
    Ok(graph_context_projection(code, &stdout, &stderr))
}

static INTERACTIVE_BUFFERED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// In-process callers that consume the returned stdout can opt out of live
/// per-turn NDJSON streaming; the CLI default writes each turn as it completes.
pub fn buffer_interactive_stdout(buffered: bool) {
    INTERACTIVE_BUFFERED.store(buffered, std::sync::atomic::Ordering::SeqCst);
}

fn emit_turn_line(sink: &mut String, line: &[u8]) {
    if INTERACTIVE_BUFFERED.load(std::sync::atomic::Ordering::SeqCst) {
        sink.push_str(&String::from_utf8_lossy(line));
        sink.push('\n');
    } else {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(line);
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    }
}

/// Reads the next turn from stdin; `None` on EOF or an explicit finish, without
/// waiting for the writer to close the pipe.
fn next_interactive_turn() -> Result<Option<String>> {
    use std::io::BufRead;
    let mut stdin = std::io::stdin().lock();
    loop {
        let mut raw = String::new();
        let n = stdin
            .read_line(&mut raw)
            .map_err(|e| Error::new(2, format!("failed reading interactive turns: {e}")))?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('{')
            && let Ok(v) = V::parse(trimmed.as_bytes())
        {
            if v.get("action").text() == Some("finish") || v.get("finish") == &V::Bool(true) {
                return Ok(None);
            }
            if let Some(prompt) = v.get("prompt").text() {
                if prompt.trim().is_empty() {
                    continue;
                }
                return Ok(Some(prompt.trim().to_owned()));
            }
        }
        return Ok(Some(trimmed.to_owned()));
    }
}

fn brief_label(question: &str) -> String {
    for raw in question.lines() {
        let trimmed = raw
            .trim()
            .trim_start_matches('#')
            .trim()
            .trim_start_matches("Goal:")
            .trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("goal:") {
            let clean: String = trimmed
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect();
            if !clean.is_empty() {
                return clean;
            }
        }
    }
    "peer-delegate".into()
}

/// A write labelled with a mixed-marked Plan task starts only through that
/// task's reserved Plan launch; any other provider or binding is refused
/// before a worktree or provider exists. An unreadable Plan preserves the
/// pre-guard behavior; Plan Start still requires the mixed launch authorization.
fn refuse_unbound_mixed_task(
    repo: &Path,
    requested_repo: &Path,
    task_id: &str,
    context: &Context<'_>,
) -> Result<()> {
    if task_id.is_empty() {
        return Ok(());
    }
    let read = || -> Option<serde_json::Value> {
        let hint = if std::env::var_os("OMS_STATE_REPO").is_none_or(|v| v.is_empty()) {
            match context.executor.plan_delegate_services() {
                Some(services) => services.query_state_root(repo, requested_repo).ok()?,
                None => None,
            }
        } else {
            None
        };
        let request = oms_command_plan::Request::new(oms_command_plan::Action::Status);
        let plan_context = oms_command_plan::Context::from_environment_at(
            &request,
            repo,
            context.cwd,
            hint.as_deref(),
        )
        .ok()?;
        let raw = storage::read(
            &plan_context.state_repo,
            Path::new(".oms/plan/tasks.json"),
            true,
        )
        .ok()?;
        serde_json::from_slice(&raw).ok()
    };
    let Some(plan) = read() else {
        return Ok(());
    };
    let task = &plan["tasks"][task_id];
    if !task["mixed_admission"].is_null() || !task["mixed_operation_id"].is_null() {
        return fail(format!(
            "mixed-launch-unauthorized: task {task_id} is a mixed writer task; a write for it starts only through its reserved Plan launch"
        ));
    }
    Ok(())
}

fn bound_task_id(args: &Args) -> Option<String> {
    for key in ["plan-task", "task-id"] {
        let value = args.get(key).trim();
        if !value.is_empty() {
            return Some(value.to_owned());
        }
    }
    None
}

fn active_task_id(packet: &[u8]) -> Option<&[u8]> {
    if oms_command_task::packet::metadata(packet, "status").map(oms_command_task::packet::trim)
        == Some(b"closed")
    {
        return None;
    }
    oms_command_task::packet::metadata(packet, "task_id")
        .map(oms_command_task::packet::trim)
        .filter(|id| !id.is_empty())
}

fn should_attach_task_packet(args: &Args, read: bool, packet: &[u8]) -> bool {
    if args.has("no-task") || packet.is_empty() {
        return false;
    }
    if args.has("task") {
        return true;
    }
    if read {
        return false;
    }
    let Some(bound) = bound_task_id(args) else {
        return false;
    };
    active_task_id(packet).is_some_and(|active| active == bound.as_bytes())
}

fn valid_worktree_prefix_start(bytes: &[u8], at: usize) -> bool {
    if at == 0 || bytes[..at].ends_with(b"://") {
        return true;
    }
    let prev = bytes[at - 1];
    prev.is_ascii_whitespace() || b"\"'`([{<=:,;".contains(&prev)
}

fn valid_worktree_prefix_end(bytes: &[u8], end: usize) -> bool {
    if end == bytes.len() {
        return true;
    }
    let next = bytes[end];
    next == b'/' || next.is_ascii_whitespace() || b"\"'`)]}>:;,?#".contains(&next)
}

fn worktree_rewrite_roots(worktree: &Path, requested_repo: &Path, repo: &Path) -> Vec<PathBuf> {
    let mut roots = vec![worktree.to_path_buf()];
    if let Ok(physical) = worktree.canonicalize() {
        roots.push(physical);
    }
    if let Ok(rel) = worktree.strip_prefix(repo) {
        let cleaned_requested: PathBuf = requested_repo
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .collect();
        for ancestor in cleaned_requested.ancestors() {
            if ancestor.as_os_str().is_empty() {
                break;
            }
            if ancestor.canonicalize().ok().as_deref() == Some(repo) {
                roots.push(ancestor.join(rel));
                break;
            }
        }
    }
    roots
}

/// A gate review artifact links the reviewer's temporary tree by absolute
/// path. Those anchors become repo-relative (exact `roots` first, so a root
/// with spaces keeps its anchors) and any other private line is withheld, so
/// the claims can be handed to a worker past the outbound scan.
fn review_claims(raw: &[u8], roots: &[PathBuf]) -> Result<Vec<u8>> {
    let tree = r"/\.oms/tmp/peer-[0-9a-f]+/tree/";
    let mut prefixes = vec![r#"/[^\s`'"()\[\]<>]*?"#.to_owned()];
    for root in roots {
        for root in [
            root.clone(),
            root.canonicalize().unwrap_or_else(|_| root.clone()),
        ] {
            if let Some(root) = root.to_str().filter(|r| r.len() > 1) {
                prefixes.insert(0, regex::escape(root.trim_end_matches('/')));
            }
        }
    }
    let mut text = raw.to_vec();
    for prefix in prefixes {
        let pattern = regex::bytes::Regex::new(&format!("{prefix}{tree}"))
            .map_err(|_| Error::new(2, "review tree pattern"))?;
        text = pattern.replace_all(&text, &b"./"[..]).into_owned();
    }
    Ok(safety::redact_outbound(&text)?.0)
}
fn rewrite_worktree_paths(bytes: &[u8], roots: &[PathBuf]) -> Vec<u8> {
    let mut prefixes: Vec<Vec<u8>> = Vec::new();
    let mut push_path = |path: &Path| {
        if !path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return;
        }
        let cleaned: PathBuf = path
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .collect();
        let mut raw = cleaned.as_os_str().as_bytes();
        while raw.len() > 1 && raw.ends_with(b"/") {
            raw = &raw[..raw.len() - 1];
        }
        if raw.len() > 1 && raw.starts_with(b"/") {
            prefixes.push(raw.to_vec());
        }
    };
    for root in roots {
        push_path(root);
        if let Ok(physical) = root.canonicalize() {
            push_path(&physical);
        }
    }
    prefixes.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    prefixes.dedup();
    if prefixes.is_empty() {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/'
            && valid_worktree_prefix_start(bytes, i)
            && let Some(prefix) = prefixes.iter().find(|p| {
                bytes[i..].starts_with(p) && valid_worktree_prefix_end(bytes, i + p.len())
            })
        {
            out.push(b'.');
            i += prefix.len();
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// `seeded` adds the exact-path restrictions of a retained-candidate repair;
/// every other delegation keeps its original fence.
fn protected_or_out_of_scope(
    name: &str,
    plan: Option<&crate::plan_delegate::BoundDelegate>,
    scope: &[String],
    seeded: bool,
) -> bool {
    seeded && (name.is_empty() || name.starts_with('"') || name.chars().any(|c| c.is_control()))
        || name.starts_with(".git/")
        || name == ".git"
        || name.starts_with(".oms/")
        || name == ".oms"
        || plan.is_some_and(|bound| bound.forbidden(name).unwrap_or(true))
        || !scope.is_empty()
            && !scope
                .iter()
                .any(|s| oms_contract_markdown::scope::matches(name, s).unwrap_or(false))
}

/// Bound on the path inventory of one retained candidate.
const SEED_LISTING_LIMIT: usize = 1024 * 1024;
const SEED_PATH_LIMIT: usize = 4096;

/// Every path a retained candidate touches, on both sides of a rename or copy.
/// `git apply --numstat -z` names one side of such an entry; the reverse
/// listing names the other, so the union is the whole inventory.
fn seed_paths(patch: &[u8], repo: &Path, context: &Context<'_>) -> Result<Vec<String>> {
    seed_inventory(patch, |argv, input| {
        process::git_input(context, repo, argv, Some(input))
    })
}
fn seed_inventory(
    patch: &[u8],
    run: impl Fn(&[&str], Vec<u8>) -> Result<Vec<u8>>,
) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for reverse in [false, true] {
        let mut argv = vec!["apply", "--numstat", "-z", "--binary"];
        if reverse {
            argv.push("-R");
        }
        for name in parse_numstat(&run(&argv, patch.to_vec())?)? {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    if names.len() > SEED_PATH_LIMIT {
        return fail("seed patch changes too many paths");
    }
    Ok(names)
}
fn parse_numstat(listed: &[u8]) -> Result<Vec<String>> {
    if listed.len() > SEED_LISTING_LIMIT {
        return fail("seed patch listing exceeds its bound");
    }
    let mut names = Vec::new();
    let mut rest = listed;
    while !rest.is_empty() {
        let end = rest
            .iter()
            .position(|b| *b == 0)
            .ok_or_else(|| Error::new(2, "seed patch listing is malformed"))?;
        let text = std::str::from_utf8(&rest[..end])
            .map_err(|_| Error::new(2, "seed patch path is not UTF-8"))?;
        rest = &rest[end + 1..];
        let mut parts = text.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            return fail("seed patch listing is malformed");
        };
        let count = |n: &str| n == "-" || (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if path.is_empty() || !count(added) || !count(removed) {
            return fail("seed patch listing is malformed");
        }
        names.push(path.to_owned());
    }
    if names.is_empty() {
        return fail("seed patch changes no path");
    }
    Ok(names)
}

impl Worktree {
    /// Seed a genuine new checkout with the exact retained candidate. The
    /// original Start generation proof is rechecked immediately before the
    /// first write; the index then returns to base so the spawn fence is
    /// unchanged and the worker's captured patch is the change from base.
    fn seed(&self, patch: &[u8], start: &StartCheckout, context: &Context<'_>) -> Result<()> {
        self.seed_with(
            start,
            || self.identity(context),
            || {
                process::git_input(
                    context,
                    &self.path,
                    &["apply", "--index", "--binary", "--whitespace=nowarn"],
                    Some(patch.to_vec()),
                )
                .map(drop)
            },
        )?;
        self.prepare_bound_repair(patch, context)
    }
    /// Logical probes run first; the physical generation is rechecked last, with
    /// nothing but the write itself between that check and the first edit.
    fn seed_with(
        &self,
        start: &StartCheckout,
        probe: impl FnOnce() -> Result<()>,
        write: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        probe()?;
        self.recheck_start_checkout(start)?;
        write()
    }
}

const CARRIED: [&str; 4] = [
    "carried-patch",
    "carried-patch-sha256",
    "carried-patch-base",
    "carried-patch-attempt",
];
const CARRIED_LIMIT: usize = 16 * 1024 * 1024;

/// A panel continuation's retained patch: the exact bytes named by their
/// digest, within scope, for a standalone write delegation only. Validated
/// before any worktree exists.
fn carried_patch(
    args: &Args,
    scope: &[String],
    repo: &Path,
    read: bool,
    planned: bool,
    context: &Context<'_>,
) -> Result<Option<Vec<u8>>> {
    if !CARRIED.iter().any(|key| args.has(key)) {
        return Ok(None);
    }
    if !CARRIED
        .iter()
        .all(|key| args.has(key) && !args.get(key).is_empty())
    {
        return fail("--carried-patch requires --carried-patch-sha256, -base and -attempt");
    }
    if read || planned || args.has("interactive") || args.has("context-manifest") {
        return fail(
            "--carried-patch seeds only a standalone write delegation without --interactive or --context-manifest",
        );
    }
    let base = args.get("carried-patch-base");
    if !(7..=64).contains(&base.len())
        || !base
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || !storage::identifier(args.get("carried-patch-attempt"))
    {
        return fail("--carried-patch-base and -attempt must be a Git object id and attempt id");
    }
    let bytes = storage::file(&args.path("carried-patch", context.cwd))?;
    if bytes.is_empty() || bytes.len() > CARRIED_LIMIT {
        return fail("carried patch is empty or exceeds 16 MiB");
    }
    if storage::hash(&bytes) != args.get("carried-patch-sha256") {
        return fail("carried patch bytes do not match --carried-patch-sha256");
    }
    if seed_paths(&bytes, repo, context)?
        .iter()
        .any(|name| protected_or_out_of_scope(name, None, scope, true))
    {
        return fail("carried patch changes a protected or out-of-scope path");
    }
    Ok(Some(bytes))
}

fn scopes(args: &Args) -> Result<Vec<String>> {
    let scope = args
        .all("scope")
        .into_iter()
        .map(|s| oms_command_room::normalize_scope(&s).map_err(|e| Error::new(2, e.to_string())))
        .collect::<Result<Vec<_>>>()?;
    for pattern in &scope {
        oms_contract_markdown::scope::validate_pattern(pattern)
            .map_err(|e| Error::new(2, e.to_string()))?;
    }
    Ok(scope)
}

pub(crate) fn run(args: &Args, context: &Context<'_>) -> Result<Output> {
    run_bound(args, context, None)
}

fn run_bound(
    args: &Args,
    context: &Context<'_>,
    background: Option<&background::Binding<'_>>,
) -> Result<Output> {
    safety::parent()?;
    let requested_repo = args.path("repo", context.cwd);
    let repo = storage::repository(context, &requested_repo)?;
    let live = !peer::dry(args, "peer-delegate") && !args.has("export-only");
    // Held from the replay lookup through the index append and settlement.
    let operation_guard = if live {
        settle::claim(&repo, context.interrupted)?
    } else {
        None
    };
    // A Plan-bound result is looked up before the lease is prepared: Start
    // already moved its task past `claimed`, and the durable row decides.
    if live
        && args.has("plan-binding")
        && let Some(row) = settle::indexed(&repo, context.interrupted)?
    {
        return plan_replay(&repo, args, row, context);
    }
    let mut resolved = args.clone();
    let mut plan = crate::plan_delegate::BoundDelegate::prepare(&mut resolved, &repo, context)?;
    let args = &resolved;
    let interactive = args.has("interactive");
    if args.has("expected-context-pack-sha256") && !args.has("context-pack") {
        return fail("--expected-context-pack-sha256 requires --context-pack");
    }
    let orientation = if args.has("context-pack") {
        Some(crate::context_pack::orientation(
            &args.path("context-pack", context.cwd),
            args.has("expected-context-pack-sha256")
                .then(|| args.get("expected-context-pack-sha256")),
        )?)
    } else {
        None
    };
    if let Some(excerpt) = orientation.as_ref().and_then(|pack| pack.reviewed.as_ref()) {
        plan.as_ref()
            .ok_or_else(|| {
                Error::new(
                    2,
                    "reviewed Lead context requires an issued canonical Plan binding",
                )
            })?
            .check_context(excerpt)?;
    }
    let mut target = Target::parse(args.required("to")?)?;
    peer::apply_account(args, std::slice::from_mut(&mut target))?;
    let question = peer::question(args, context)?;
    let directory = peer::directory(args, &repo, "delegate")?;
    let mut read = args.has("read-only");
    if args.has("role")
        && !read
        && std::env::var_os("OMS_DELEGATE_ROLE_WRITE").is_none_or(|v| v != "1")
    {
        let policy = providers::config(context, "role-contracts.json")?;
        read = policy
            .get("roles")
            .get(args.get("role"))
            .get("read_only")
            .truth();
    }
    let command = verification(args, &repo, read)?;
    if !read && plan.is_none() {
        refuse_unbound_mixed_task(
            &repo,
            &requested_repo,
            &crate::dispatch_context::DispatchContext::from_environment(args.get("task-id"))
                .task_id,
            context,
        )?;
    }
    let repair = if args.has("repair") {
        args.limit("repair", 0, 1, 3)?
    } else {
        0
    };
    if !["standard", "routine"].contains(&args.value("workload", "standard")) {
        return fail("--workload requires standard or routine");
    }
    let scope = scopes(args)?;
    if let Some(seed) = plan.as_ref().and_then(|bound| bound.seed()) {
        // Scope is judged on the exact retained bytes before any worktree or Start.
        if seed_paths(&seed.patch, &repo, context)?
            .iter()
            .any(|name| protected_or_out_of_scope(name, plan.as_ref(), &scope, true))
        {
            return fail("retained candidate changes a protected or out-of-scope path");
        }
    }
    let carried = carried_patch(args, &scope, &repo, read, plan.is_some(), context)?;
    let brief_issues = lint(&question);
    if args.has("strict-brief") && !brief_issues.is_empty() {
        return fail(format!("brief lacks {}", brief_issues.join(", ")));
    }
    // Read/write access alone does not select a model. Preserve the route
    // used by existing bindings and explicitly requested delegation presets.
    let role = if plan.is_some()
        || args.has("role")
        || args.has("workload")
        || providers::panel_bound_tuple().is_some()
    {
        if read { "researcher" } else { "worker" }
    } else {
        ""
    };
    let mut route = providers::route(
        context,
        &target,
        args.get("model"),
        args.value("reasoning-effort", "auto"),
        role,
    )?;
    if let Some(plan) = &plan {
        if read {
            return fail("Plan patch delegation cannot change into a read-only role");
        }
        plan.route(args, &route)?;
    }
    route.explicit = !providers::panel_implicit_target() || route.account_pinned;
    route.public_research = read
        && matches!(args.get("role"), "researcher" | "scholar")
        && std::env::var_os("OMS_PANEL_NO_WEB").is_none_or(|value| value != "1");
    providers::bind_account(&mut route, &repo)?;
    let run = peer::run_id()?;
    let artifact = directory.join(format!("{}-delegate-{run}.md", target.provider));
    let patch = directory.join(format!("{}-delegate-{run}.patch", target.provider));
    let base = String::from_utf8_lossy(&process::git(context, &repo, &["rev-parse", "HEAD"])?)
        .trim()
        .to_owned();
    if let Some(binding) = background {
        if base != binding.base || !live || read || plan.is_some() || scope.is_empty() {
            return fail("background delegation lost its pinned revision or write scope");
        }
        if binding.cancelled() {
            return Err(Error::new(130, "cancelled before worktree creation"));
        }
    }
    let mut prompt = crate::request_context::Prompt::framing(
        "You are a delegated worker in an isolated repository worktree. Follow repository contracts. Do not run git commit or git push. Do not recursively delegate. The owner retains review, admission and publication.\nGoal:\n",
    );
    prompt.push_layer("task", &question);
    prompt.push_layer("framing", &format!("\n\nOutput: return patch artifacts and concise changed files, checks, uncertainty and blockers.\nDone when: the authorized task and its required verification are complete, or no work can advance without the owner.\nBase revision: {base}\n"));
    if !args.has("no-task") && (args.has("task") || (!read && bound_task_id(args).is_some())) {
        let packet = storage::read(&repo, Path::new(".oms/task/current.md"), true)?;
        if should_attach_task_packet(args, read, &packet) {
            prompt.untrusted("task", "task", "recorded context", &packet)?;
        }
    }
    if args.has("memory") && !args.has("no-memory") {
        let (code, bytes, _) =
            oms_command_memory::provider_context(&repo, &question, context.interrupted);
        if code != 0 {
            return fail("shared memory context failed");
        }
        prompt.untrusted("retrieved", "memory", "recorded context", &bytes)?;
    }
    if args.has("ml-context") && !args.has("no-ml-context") {
        let digest = crate::ml_context::build(&repo, context)?;
        if !digest.is_empty() {
            prompt.untrusted(
                "retrieved",
                "ML project",
                "context digest",
                digest.as_bytes(),
            )?;
        }
    }
    if let Some(orientation) = &orientation {
        prompt.untrusted(
            "retrieved",
            "parent graph",
            "orientation metadata",
            orientation.orientation.as_bytes(),
        )?;
    } else if args.has("graph-context")
        && !args.has("no-graph-context")
        && !args.has("context-pack")
    {
        let graph_text = build_graph_context(
            &repo,
            &question,
            context.executor.group_resolver(),
            context.interrupted,
            context.executor.graph_helper(),
        )?;
        prompt.untrusted(
            "retrieved",
            "project graph",
            "retrieval status and source orientation",
            graph_text.as_bytes(),
        )?;
    }
    if read {
        prompt.push_str(
            "Read-only investigation: do not modify files. Return evidence and findings.\n",
        );
    }
    if !scope.is_empty() {
        prompt.push_str(&format!("Allowed paths: {}\n", scope.join(", ")));
    }
    if args.has("role") {
        let (code, bytes, _) = oms_command_agent_role::run_with_source(
            &[
                "show".into(),
                "--name".into(),
                args.get("role").into(),
                "--repo".into(),
                repo.as_os_str().into(),
            ],
            &repo,
            context.source,
            context.interrupted,
        );
        if code != 0 {
            return fail("role profile could not be resolved");
        }
        prompt.push_layer("contract", &String::from_utf8_lossy(&bytes));
    }
    if carried.is_some() {
        prompt.push_layer(
            "framing",
            &format!(
                "\nThe checkout already holds the retained patch of prior attempt {} as uncommitted edits. Continue from it; the result is the whole change from base.\n",
                args.get("carried-patch-attempt")
            ),
        );
    }
    if let Some(seed) = plan.as_ref().and_then(|bound| bound.seed()) {
        prompt.push_layer(
            "framing",
            "\nThe checkout already holds the prior reviewed candidate as uncommitted edits. Revise it in place within the allowed paths; the final result must differ from that candidate.\n",
        );
        prompt.untrusted(
            "history",
            "reviewer",
            "review claims",
            &review_claims(&seed.feedback, std::slice::from_ref(&repo))?,
        )?;
        if let Some(advice) = &seed.advice {
            prompt.untrusted("history", "peer", "consultation advice", advice)?;
        }
    } else if args.has("review-artifact") {
        let review = args.path("review-artifact", context.cwd);
        // The reviewed tree sits under the repository holding .oms/artifacts/review.
        let review_roots: Vec<PathBuf> = std::iter::once(repo.clone())
            .chain(
                review
                    .ancestors()
                    .nth(4)
                    .filter(|_| {
                        review.ancestors().nth(3).and_then(Path::file_name)
                            == Some(OsStr::new(".oms"))
                    })
                    .map(Path::to_path_buf),
            )
            .collect();
        prompt.untrusted(
            "history",
            "reviewer",
            "review claims",
            &review_claims(&storage::file(&review)?, &review_roots)?,
        )?;
    }
    safety::outbound_prompt(prompt.as_bytes())?;
    if live
        && plan.is_none()
        && let Some(row) = settle::indexed(&repo, context.interrupted)?
    {
        let task_id =
            crate::dispatch_context::DispatchContext::from_environment(args.get("task-id")).task_id;
        settle::check_replay(
            &repo,
            &row,
            &target.provider,
            &task_id,
            Some(&question),
            None,
        )?;
        return replay(&repo, row, read, |_, _| Ok(()), context);
    }
    let mut header = format!(
        "# OMS peer-delegate\n\n- provider: {}\n- base_sha: {base}\n- access: {}\n\n## Prompt\n\n{prompt}\n",
        target.provider,
        if read { "read" } else { "write" }
    );
    storage::write(
        &repo,
        &artifact,
        header.as_bytes().to_vec(),
        false,
        context.interrupted,
    )?;
    storage::write(&repo, &patch, Vec::new(), false, context.interrupted)?;
    if peer::dry(args, "peer-delegate") || args.has("export-only") {
        let advice = obj([
            ("advisory", true.into()),
            (
                "verdict",
                if read {
                    "researcher"
                } else if question.len() < 600 {
                    "inline"
                } else if !scope.is_empty() && command.is_some() {
                    "worker"
                } else {
                    "researcher"
                }
                .into(),
            ),
            (
                "facts",
                obj([
                    ("brief_bytes", V::Num(question.len().to_string())),
                    ("has_check", command.is_some().into()),
                ]),
            ),
        ]);
        let mut output = format!(
            "{}\n{}\n",
            repo.join(&artifact).display(),
            repo.join(&patch).display()
        );
        if args.has("json") {
            output.push_str(&format!(
                "advice-json: {}\n",
                String::from_utf8_lossy(&advice.json(false)?)
            ));
        }
        return Ok(out(output.into_bytes()));
    }
    if interactive && std::io::stdin().is_terminal() {
        return fail("--interactive requires NDJSON turn input on stdin; no worktree created");
    }
    // An unknown reserved family ("") can never match served evidence.
    let mixed_family = plan.as_ref().and_then(|bound| bound.mixed()).map(|mixed| {
        oms_command_plan::candidate_review::model_family(
            mixed.text("provider"),
            mixed.text("selector"),
        )
        .unwrap_or("")
    });
    // Refused before any worktree or attempt exists.
    if mixed_family.is_some() && (interactive || repair != 0) {
        return fail("mixed writer delegation permits one non-interactive round");
    }
    let worktree = Worktree::create(&repo, &base, context)?;
    let worktree_roots = worktree_rewrite_roots(&worktree.path, &requested_repo, &repo);
    let mut start_witness = None;
    if let Some(bound) = &mut plan {
        let generation = worktree.bound_start_generation()?;
        match bound.start(&worktree, generation, context) {
            Ok(witness) => start_witness = Some(witness),
            Err(error) => {
                // Preserve a checkout whose original contents cannot be proved.
                if worktree
                    .bound_start_generation()
                    .is_ok_and(|seen| seen == generation)
                    && worktree.pristine(context).is_ok()
                    && worktree
                        .bound_start_generation()
                        .is_ok_and(|seen| seen == generation)
                {
                    let _ = worktree.remove(context);
                }
                return Err(error);
            }
        }
    }
    let compiled = if args.has("context-manifest") {
        let prepare = || -> Result<_> {
            worktree.pristine(context)?;
            let compiled = crate::compiled_context::Compiled::build(
                &repo,
                &worktree.path,
                orientation
                    .as_ref()
                    .map_or(&[], |pack| pack.targets.as_slice()),
                context,
            )?;
            worktree.pristine(context)?;
            Ok(compiled)
        };
        let prepared = prepare().and_then(|compiled| {
            let prior = prompt.len();
            prompt.compiled_context(&compiled)?;
            safety::outbound_prompt(prompt.as_bytes())?;
            header.push_str(&prompt[prior..]);
            Ok(compiled)
        });
        match prepared {
            Ok(compiled) => Some(compiled),
            Err(error) => {
                // A status observation does not reserve the snapshot against concurrent writes.
                let retained = format!("context snapshot retained: {}", worktree.path.display());
                storage::write(&repo, &artifact,
                    format!("{header}\n## Context preparation\n\nCompilation or outbound validation failed; no worker started.\n{retained}\n").into_bytes(),
                    true, context.interrupted)
                    .map_err(|e| Error::new(e.code, format!("{}; {retained}", e.message)))?;
                return Err(Error::new(
                    error.code,
                    format!("{}; {retained}", error.message),
                ));
            }
        }
    } else {
        None
    };
    if let Some(bytes) = &carried {
        // `git apply` is atomic: a refused patch leaves the new checkout pristine.
        if let Err(error) = process::git_input(
            context,
            &worktree.path,
            &["apply", "--binary", "--whitespace=nowarn"],
            Some(bytes.clone()),
        ) {
            let _ = worktree.remove(context);
            return fail(format!(
                "carried patch does not apply to {base}; no worker started: {}",
                error.message
            ));
        }
    }
    // Launch environment is resolved before the attempt exists, so its failure
    // never strands a running attempt.
    let mut extra_env = Vec::new();
    let cargo_guard = worktree.cargo_env(&target.provider, &mut extra_env);
    extra_env = crate::usage::operation_env(&extra_env)?;
    if let Some(bound) = &plan {
        extra_env.extend(bound.launch_environment()?);
    }
    process::TeamLocator::append_args(args, &mut extra_env)?;
    let mut attempt_refs = obj([
        ("artifact", artifact.to_string_lossy().into_owned().into()),
        ("patch", patch.to_string_lossy().into_owned().into()),
        (
            "worktree",
            worktree
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
                .into(),
        ),
    ]);
    let dispatch = crate::dispatch_context::DispatchContext::from_environment(args.get("task-id"));
    let task_id = dispatch.task_id.clone();
    dispatch.delegate_refs(
        &mut attempt_refs,
        &route,
        &target.provider,
        read,
        &brief_label(&question),
    );
    let attempt = oms_command_operations::create_attempt(
        &repo,
        &oms_command_operations::StartRequest {
            provider: target.provider.clone(),
            tool: "peer-delegate".into(),
            task_id: task_id.clone(),
            parent_attempt_id: dispatch.parent_attempt_id.clone().unwrap_or_default(),
            refs: attempt_refs,
            ..Default::default()
        },
        context.interrupted,
    )?;
    transition(&repo, &attempt, "starting", obj([]), context)?;
    let working = transition(&repo, &attempt, "working", obj([]), context)?;
    extra_env.extend(provider_trace(&working));
    let heartbeat = process::AttemptHeartbeat {
        repo: repo.clone(),
        attempt: attempt.clone(),
    };
    // Interrupt child processes, keeping the original context available to
    // withhold partial patches, settle the attempt and preserve evidence.
    let mut live_context = context.with_heartbeat(Some(&heartbeat));
    if let Some(binding) = background {
        live_context.interrupted = &binding.stop;
    }
    let cancelled = || background.is_some_and(background::Binding::cancelled);
    let mut code = 1;
    let mut stalled_secs: Option<u64> = None;
    let mut timeout_secs: Option<u64> = None;
    // A panel-bound tuple's capacity failure, kept in the durable index row.
    let mut bound_capacity: Option<String> = None;
    let mut body = header.into_bytes();
    let mut captured = Vec::new();
    let mut written_patch = Vec::new();
    let mut verified = "not_run";
    let mut verify_exit_code: Option<i32> = None;
    let mut needs_keep = args.has("keep-worktree");
    // Whether the native peer result of the last round was complete with its
    // supervision scope cleaned up: the producer's own terminal witness.
    let mut provider_terminal = false;
    // The last round's terminal managed-writer consultation request, if any.
    let mut consult_request: Option<Result<Vec<u8>>> = None;
    let mut outcome_round = 0usize;
    // The separate verifier's own custody witness: `not-started` until it is
    // invoked, `unknown` while running or when supervision is incomplete, and
    // `terminal` only for a complete result with proven cleanup.
    let mut verifier_custody = "not-started";
    let mut repair_skipped = false;
    // Set when no worker was ever sent anything: neither a candidate failure
    // nor a pass.
    let mut setup_failed = false;
    let mut interactive_stdout = String::new();
    extra_env.push(("OMS_ATTEMPT_ID".into(), attempt.clone().into()));
    if !task_id.is_empty() {
        extra_env.push(("OMS_TASK_ID".into(), task_id.clone().into()));
    }
    let mixed_call = mixed_family.map(|_| providers::MixedCall::default());
    for round in 0..=repair {
        if round > 0 && !route.account_pinned {
            route.account.clear();
        }
        crate::check(context.interrupted)?;
        verify_exit_code = None;
        provider_terminal = false;
        consult_request = None;
        verifier_custody = "not-started";
        outcome_round = round;
        stalled_secs = None;
        timeout_secs = None;
        bound_capacity = None;
        let mut bound_verifier_failed = false;
        let mut repair_prompt = None;
        worktree.identity(context)?;
        if interactive && round == 0 {
            let mut turn_history = String::new();
            let timeouts = peer::route_timeouts(args, "peer-delegate", &route)?;
            code = 0;
            let max_turns = args
                .get("max-turns")
                .parse::<usize>()
                .ok()
                .map_or(20, |n| n.clamp(1, 20));
            let mut idx = 0;
            while idx < max_turns {
                let turn_prompt = match next_interactive_turn()? {
                    Some(turn) => turn,
                    None if idx == 0 => String::new(),
                    None => break,
                };
                crate::check(context.interrupted)?;
                worktree.identity(context)?;
                let mut full_prompt = prompt.clone();
                if !turn_history.is_empty() {
                    full_prompt.push_str("\n## Prior Interactive Turns\n");
                    full_prompt.push_layer("history", &turn_history);
                }
                if !turn_prompt.is_empty() {
                    full_prompt.push_layer("framing", &format!("\n## Turn {} Input\n", idx + 1));
                    full_prompt.push_layer("task", &turn_prompt);
                    full_prompt.push_layer("framing", "\n");
                }
                safety::outbound_prompt(full_prompt.as_bytes())?;
                let res = providers::execute_with_fallback_env(
                    &mut route,
                    args.get("fallback-model"),
                    &full_prompt,
                    &worktree.path,
                    !read,
                    timeouts,
                    &repo,
                    &extra_env,
                    &live_context,
                );
                let res = match res {
                    Ok(r) => r,
                    Err(error) => {
                        code = error.code;
                        body.extend_from_slice(
                            format!("\n## Turn {} Error\n\n{}\n", idx + 1, error.message)
                                .as_bytes(),
                        );
                        let line = obj([
                            ("turn", V::Num((idx + 1).to_string())),
                            ("code", V::Num(code.to_string())),
                            ("complete", false.into()),
                            ("error", error.message.into()),
                        ])
                        .json(false)?;
                        emit_turn_line(&mut interactive_stdout, &line);
                        break;
                    }
                };
                if let Some(dur) = res.stalled {
                    stalled_secs = Some(peer::rounded_secs(dur));
                } else if !res.complete && res.code == 124 {
                    timeout_secs = Some(timeouts.wall);
                }
                let turn_code = if !res.complete && res.code == 0 {
                    1
                } else {
                    res.code
                };
                let clean = safety::redact(&res.stdout)?;
                let clean_str = String::from_utf8_lossy(&clean).into_owned();
                body.extend_from_slice(
                    format!("\n## Turn {}\n\n{clean_str}\n", idx + 1).as_bytes(),
                );
                if let Some(secs) = stalled_secs {
                    body.extend_from_slice(
                        format!("\n## Diagnostics\n\nerror: {}\n", peer::stall_message(secs))
                            .as_bytes(),
                    );
                } else if let Some(wall) = timeout_secs {
                    body.extend_from_slice(
                        format!(
                            "\n## Diagnostics\n\nerror: {}\n",
                            peer::timeout_message(wall, 0)
                        )
                        .as_bytes(),
                    );
                }
                turn_history.push_str(&format!(
                    "\nTurn {}: {}\nReply: {}\n",
                    idx + 1,
                    turn_prompt,
                    clean_str.chars().take(4000).collect::<String>()
                ));
                if turn_history.len() > 24 * 1024 {
                    let drop_bytes = turn_history.len() - 24 * 1024;
                    let boundary = turn_history
                        .char_indices()
                        .find(|(pos, _)| *pos >= drop_bytes)
                        .map_or(turn_history.len(), |(pos, _)| pos);
                    turn_history.drain(..boundary);
                }
                let line = obj([
                    ("turn", V::Num((idx + 1).to_string())),
                    ("code", V::Num(turn_code.to_string())),
                    ("complete", res.complete.into()),
                    ("output", clean_str.into()),
                ])
                .json(false)?;
                emit_turn_line(&mut interactive_stdout, &line);
                code = turn_code;
                if turn_code != 0 {
                    break;
                }
                idx += 1;
            }
        } else {
            if round == 0
                && let Some(seed) = plan.as_ref().and_then(|bound| bound.seed())
                && let Err(error) = start_witness
                    .as_deref()
                    .ok_or_else(|| Error::new(2, "seeded repair lacks its Start proof"))
                    .and_then(|start| worktree.seed(&seed.patch, start, context))
            {
                // Start already ran, but no provider has been sent anything.
                code = error.code.max(1);
                needs_keep = true;
                setup_failed = true;
                body.extend_from_slice(
                    format!(
                        "\n## Seed\n\nRetained candidate could not be seeded: {}\n",
                        error.message
                    )
                    .as_bytes(),
                );
                break;
            }
            let timeouts = peer::route_timeouts(args, "peer-delegate", &route)?;
            let terminal_answer = std::cell::RefCell::new(None);
            if let Err(error) = plan.as_ref().map_or(Ok(()), |bound| bound.check(context)) {
                // The binding was refused before any provider launch.
                code = error.code.max(1);
                needs_keep = true;
                setup_failed = round == 0;
                body.extend_from_slice(
                    format!(
                        "\n## Setup\n\nPlan binding refused before provider launch: {}\n",
                        error.message
                    )
                    .as_bytes(),
                );
                break;
            }
            if let Some(refusal) = bound_tuple_refusal(&route, !read) {
                code = 2;
                needs_keep |= plan.is_some();
                setup_failed = round == 0;
                body.extend_from_slice(format!("\n## Setup\n\n{refusal}\n").as_bytes());
                break;
            }
            if cancelled() {
                break;
            }
            let result = match &mixed_call {
                Some(call) => providers::execute_with_fallback_output(
                    &mut route,
                    "",
                    &prompt,
                    &worktree.path,
                    !read,
                    timeouts,
                    &repo,
                    &extra_env,
                    providers::OutputMode::Mixed(call),
                    &live_context,
                ),
                None => providers::execute_with_fallback_output(
                    &mut route,
                    args.get("fallback-model"),
                    &prompt,
                    &worktree.path,
                    !read,
                    timeouts,
                    &repo,
                    &extra_env,
                    providers::OutputMode::Terminal(&terminal_answer),
                    &live_context,
                ),
            };
            let mut result = match result {
                Ok(r) => r,
                Err(error) => {
                    code = error.code;
                    needs_keep |= plan.is_some();
                    body.extend_from_slice(
                        format!("\n## Output\n\n{}\n", error.message).as_bytes(),
                    );
                    break;
                }
            };
            code = result.code;
            provider_terminal = result.complete && result.cleanup_complete == Some(true);
            bound_capacity = providers::bound_capacity(&result);
            // Only an unseeded, non-mixed managed writer's terminal answer field
            // can ask; a seeded repair has already spent the one question. An
            // empty or absent terminal answer asks nothing, whatever it narrated.
            if !read
                && provider_terminal
                && mixed_call.is_none()
                && plan.as_ref().is_some_and(|bound| bound.seed().is_none())
                && let Some(answer) = terminal_answer.take()
            {
                consult_request = crate::managed_consult::request(answer.as_bytes()).transpose();
                if consult_request.is_some() {
                    result.stdout = crate::managed_consult::withhold(&answer);
                }
            }
            if code == 0 && mixed_authorship_unproven(mixed_family, mixed_call.as_ref()) {
                // Authorship is held before any Plan Review or integration.
                code = 3;
                needs_keep = true;
                body.extend_from_slice(
                    b"\nmixed-served-family-unproven: the provider stream did not report the reserved writer family; candidate held\n",
                );
            }
            if let Some(dur) = result.stalled {
                stalled_secs = Some(peer::rounded_secs(dur));
            } else if !result.complete && result.code == 124 {
                timeout_secs = Some(timeouts.wall);
            }
            if !result.complete {
                if code == 0 {
                    code = 1;
                }
                if plan.is_some() {
                    needs_keep = true;
                    body.extend_from_slice(
                        b"\nPlan worker delivery is unknown; worktree retained for reconciliation.\n",
                    );
                }
            }
            body.extend_from_slice(
                format!(
                    "\n## Output\n\n{}\n",
                    String::from_utf8_lossy(&safety::redact(&result.stdout)?)
                )
                .as_bytes(),
            );
            if let Some(secs) = stalled_secs {
                body.extend_from_slice(
                    format!("\n## Diagnostics\n\nerror: {}\n", peer::stall_message(secs))
                        .as_bytes(),
                );
            } else if let Some(wall) = timeout_secs {
                body.extend_from_slice(
                    format!(
                        "\n## Diagnostics\n\nerror: {}\n",
                        peer::timeout_message(wall, 0)
                    )
                    .as_bytes(),
                );
            } else if let Some(note) = &bound_capacity {
                body.extend_from_slice(format!("\n## Diagnostics\n\nerror: {note}\n").as_bytes());
            }
        }
        if cancelled() {
            break;
        }
        worktree.identity(context)?;
        process::git(
            context,
            &worktree.path,
            &[
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "add",
                "-A",
                "--",
            ],
        )?;
        let seeded = plan.as_ref().is_some_and(|bound| bound.seed().is_some());
        // Both sides of a rename or copy are checked, not only its destination.
        let diff = [
            "diff",
            "--cached",
            "--no-renames",
            "--name-only",
            "-z",
            &base,
            "--",
        ];
        let names = process::git(context, &worktree.path, &diff)?;
        for name in names.split(|b| *b == 0).filter(|s| !s.is_empty()) {
            let name = std::str::from_utf8(name)
                .map_err(|_| Error::new(2, "changed path is not UTF-8"))?;
            if protected_or_out_of_scope(name, plan.as_ref(), &scope, seeded) {
                needs_keep = true;
                code = 1;
                body.extend_from_slice(
                    b"\nWorker changed a protected or out-of-scope path; patch withheld.\n",
                );
                break;
            }
        }
        if code == 0 || !names.is_empty() {
            captured = worktree.staged_patch(context)?;
        }
        if code == 0
            && let Some(bound) = plan.as_ref().filter(|bound| bound.seed().is_some())
        {
            match bound.seeded_change(&captured, context) {
                Ok(true) => {}
                Ok(false) => {
                    code = 1;
                    body.extend_from_slice(
                        b"\nSeeded repair produced no new change from the retained candidate; success withheld.\n",
                    );
                }
                Err(error) => {
                    code = 1;
                    body.extend_from_slice(
                        format!(
                            "\nSeeded repair could not be compared with the retained candidate: {}\n",
                            error.message
                        )
                        .as_bytes(),
                    );
                }
            }
        }
        if read && !captured.is_empty() {
            code = 1;
            needs_keep = true;
            body.extend_from_slice(b"\nRead-only worker changed files; worktree retained.\n");
        }
        written_patch = if needs_keep && code != 0 {
            Vec::new()
        } else {
            captured.clone()
        };
        if background.is_none() {
            storage::write(
                &repo,
                &patch,
                written_patch.clone(),
                true,
                context.interrupted,
            )?;
        } else if cancelled() {
            break;
        }
        if code == 0
            && !captured.is_empty()
            && let Some(command) = &command
        {
            transition(&repo, &attempt, "verifying", obj([]), context)?;
            verifier_custody = "unknown";
            let checked = verify_env(command, &worktree.path, &extra_env, &live_context);
            if cancelled() {
                verified = "cancelled";
                break;
            }
            let checked = checked?;
            if checked.complete && checked.cleanup_complete == Some(true) {
                verifier_custody = "terminal";
            }
            code = checked.code;
            if !checked.complete && code == 0 {
                code = 1;
            }
            let boundary = worktree.identity(context).is_ok()
                && process::git(
                    context,
                    &worktree.path,
                    &[
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--binary",
                        "--full-index",
                        "--src-prefix=a/",
                        "--dst-prefix=b/",
                        &base,
                        "--",
                    ],
                )
                .is_ok_and(|after| after == captured);
            if !boundary {
                code = 125;
                needs_keep = true;
                body.extend_from_slice(b"\nVerifier changed the pinned tracked state; worktree retained and success withheld.\n");
            }
            verify_exit_code = Some(code);
            bound_verifier_failed = checked.complete && !matches!(code, 0 | 124);
            verified = if code == 0 { "passed" } else { "failed" };
            let clean = safety::redact(&checked.stdout)?;
            body.extend_from_slice(
                format!(
                    "\n## Verification\n\n{}\n\nexit: {code}\n",
                    String::from_utf8_lossy(&clean)
                )
                .as_bytes(),
            );
            let will_repair = round < repair
                && code != 0
                && !matches!(code, 3 | 126 | 127 | 130)
                && !needs_keep
                && (plan.is_none() || bound_verifier_failed);
            if will_repair {
                let rewritten = rewrite_worktree_paths(&checked.stdout, &worktree_roots);
                let prepared = safety::untrusted_outbound(
                    "verifier",
                    "verification output",
                    &rewritten,
                )
                .and_then(|untrusted| {
                    let mut next = prompt.clone();
                    if !next.ends_with('\n') {
                        next.push('\n');
                    }
                    next.push_str(&untrusted);
                    next.push_str(
                        "\nRepair the rejected changes and verification failure within the original scope.\n",
                    );
                    safety::outbound_prompt(next.as_bytes())?;
                    Ok(next)
                });
                match prepared {
                    Ok(next) => {
                        transition(&repo, &attempt, "working", obj([]), context)?;
                        repair_prompt = Some(next);
                    }
                    Err(_) => {
                        code = 3;
                        needs_keep |= plan.is_some();
                        repair_skipped = true;
                        body.extend_from_slice(
                            b"\nRepair round skipped because the verification output could not be made safe.\n",
                        );
                    }
                }
            }
        }
        storage::write(&repo, &artifact, body.clone(), true, context.interrupted)?;
        if code == 0
            || matches!(code, 3 | 126 | 127 | 130)
            || needs_keep
            || (plan.is_some() && !bound_verifier_failed)
        {
            break;
        }
        if plan.is_some() && round < repair {
            worktree.prepare_bound_repair(&captured, context)?;
        }
        if let Some(next) = repair_prompt {
            prompt = next;
        } else if round < repair {
            prompt.push_str(
                "\nRepair the rejected changes and verification failure within the original scope.\n",
            );
        }
    }
    drop(cargo_guard);
    if background.is_some() {
        // The async candidate remains empty throughout verification. A cancel
        // acknowledged here cannot race an already published partial patch.
        if cancelled() {
            code = 130;
            needs_keep = true;
            written_patch.clear();
        }
        storage::write(
            &repo,
            &patch,
            written_patch.clone(),
            true,
            context.interrupted,
        )?;
    }
    let no_change = !setup_failed && !read && captured.is_empty();
    if no_change && !args.has("allow-no-change") && dispatch.panel.is_some() {
        code = 6;
    }
    // A setup failure is never a candidate outcome, so no timeout or stall
    // classification applies to it.
    let index_state = if code == 0 {
        "review"
    } else if code == 130 {
        "cancelled"
    } else if setup_failed {
        "failed"
    } else if code == 124 && stalled_secs.is_some() {
        "stalled"
    } else if code == 124 {
        "timed_out"
    } else {
        "failed"
    };
    // The request is bound to this exact result through its index row, whose
    // digest the candidate binding carries; a malformed one is never bound.
    let consult_ref = match consult_request.filter(|_| code == 0) {
        Some(Ok(bytes)) => {
            let path = artifact.with_extension("consult.json");
            let sha256 = storage::hash(&bytes);
            storage::write(&repo, &path, bytes, true, context.interrupted)?;
            Some(obj([
                ("path", path.to_string_lossy().into_owned().into()),
                ("sha256", sha256.into()),
            ]))
        }
        Some(Err(error)) => {
            body.extend_from_slice(
                format!(
                    "\nManaged consultation request rejected: {}\n",
                    error.message
                )
                .as_bytes(),
            );
            None
        }
        None => None,
    };
    body.extend_from_slice(format!("\n## Exit\n\n{code}\n\n- outcome: {}\n- verification: {verified}\n- admission: pending\n",if setup_failed{"setup_failed"}else if no_change{"no_change"}else if code==0{"review"}else{"failed"}).as_bytes());
    let artifact_sha256 = storage::hash(&body);
    let patch_sha256 = storage::hash(&written_patch);
    storage::write(&repo, &artifact, body, true, context.interrupted)?;
    // An overflow may have moved the run off the account bound at start.
    let account = providers::panel_account(&route);
    let mut index = obj([
        ("schema", 1usize.into()),
        ("event_id", crate::id("evt_")?.into()),
        ("kind", "delegate".into()),
        ("ts", now().into()),
        ("artifact_id", crate::id("art_")?.into()),
        ("attempt_id", attempt.clone().into()),
        (
            "operation_id",
            extra_env
                .iter()
                .rev()
                .find(|(k, _)| k == "OMS_OPERATION_ID")
                .unwrap()
                .1
                .to_string_lossy()
                .into_owned()
                .into(),
        ),
        ("task_id", task_id.into()),
        ("provider", target.provider.into()),
        ("model", route.model.into()),
        ("artifact", artifact.to_string_lossy().into_owned().into()),
        ("artifact_sha256", artifact_sha256.into()),
        ("patch", patch.to_string_lossy().into_owned().into()),
        ("patch_sha256", patch_sha256.into()),
        ("base_sha", base.into()),
        ("exit", V::Num(code.to_string())),
        ("verification", verified.into()),
        (
            "verify_exit",
            verify_exit_code.map_or(V::Null, |n| V::Num(n.to_string())),
        ),
        ("state", index_state.into()),
        ("admit", "pending".into()),
        ("no_change", no_change.into()),
    ]);
    if let Some(note) = &bound_capacity {
        index.set("bound_capacity", note.as_str());
    }
    if setup_failed {
        index.set("failure_class", "setup");
    }
    if let Some(compiled) = &compiled {
        compiled.index(&mut index);
    }
    if let Some(call) = &mixed_call {
        // Unknown authorship records no served family at all.
        if let Some(family) = call.served_family.get() {
            index.set("served_family", family);
        }
        index.set("served_call_id", V::from(call.call_id.borrow().as_str()));
    }
    if let Some(plan) = &plan {
        index.set("plan_binding", plan.issued()?);
        // The post-Start binding lets a replay publish this exact Review
        // without re-deriving the running task's digest.
        if let Some((_, started)) = extra_env
            .iter()
            .find(|(key, _)| key == "OMS_DELEGATE_PLAN_BINDING")
        {
            index.set("plan_start_binding", V::parse(started.as_bytes())?);
        }
        if let Some(reference) = consult_ref {
            index.set("consult_request", reference);
        }
        if let Some(seed) = plan.seed() {
            index.set("seed_patch_sha256", seed.sha256.as_str());
            index.set("seed_event_id", seed.event_id.as_str());
            if code != 0 {
                // Typed producer disposition for the exact operation and round.
                index.set("provider_terminal", provider_terminal);
                index.set("verifier_custody", verifier_custody);
                index.set("outcome_round", V::Num(outcome_round.to_string()));
            }
        }
    }
    if carried.is_some() {
        index.set("carried_patch_sha256", args.get("carried-patch-sha256"));
        index.set("carried_patch_attempt", args.get("carried-patch-attempt"));
    }
    // The artifact above and this row are durable before any outcome is
    // exposed; a replay of the operation settles from this exact row.
    settle::preflight(&repo, &attempt)?;
    if let Some(guard) = &operation_guard {
        guard.check().map_err(|_| {
            Error::new(
                2,
                "operation lock ownership changed before its result was indexed",
            )
        })?;
    }
    settle::append(&repo, &index, context.interrupted)?;
    settle::settle(&repo, &attempt, &index, &account, context.interrupted)?;
    // A read-only result has nothing to admit, so once its index row is written
    // it is complete, as a peer call is; left in review it waits on a decision
    // nobody owes and hides it from --from-task findings. The result is already
    // recorded, so a failed close only leaves the attempt in review.
    let close_failed =
        read && code == 0 && settle::close(&repo, &attempt, &account, context.interrupted).is_err();
    let plan_review = if code == 0 {
        plan.as_ref().map_or(Ok(()), |bound| {
            bound.review(
                &index,
                extra_env
                    .iter()
                    .rev()
                    .find(|(key, _)| key == "OMS_OPERATION_ID")
                    .and_then(|(_, value)| value.to_str())
                    .unwrap_or(""),
                &attempt,
                context,
            )
        })
    } else {
        Ok(())
    };
    let mut note = String::new();
    if close_failed {
        note.push_str("warning: read-only result recorded but its attempt stays in review\n");
    }
    if repair_skipped {
        note.push_str(
            "error: repair round skipped because the verification output could not be made safe\n",
        );
    }
    if code == 124 {
        if let Some(secs) = stalled_secs {
            note.push_str(&format!("error: {}\n", peer::stall_message(secs)));
        } else if let Some(wall) = timeout_secs {
            note.push_str(&format!("error: {}\n", peer::timeout_message(wall, 0)));
        }
    }
    // A failed seeded checkout, or one whose native Review is refused, is
    // retained until the owner proves exact closure.
    let seeded_kept = plan.as_ref().is_some_and(|bound| bound.seed().is_some())
        && (code != 0 || plan_review.is_err());
    if needs_keep || seeded_kept {
        note.push_str(&format!("worktree retained: {}\n", worktree.path.display()));
    } else if let Err(e) = worktree.remove(context) {
        note.push_str(&format!("worktree cleanup deferred: {}\n", e.message));
    }
    plan_review?;
    let next = if code == 0 && !written_patch.is_empty() {
        let repo_arg = shell_arg(&repo);
        let patch_arg = shell_arg(&patch);
        format!(
            "next: oms patch-land --repo {repo_arg} --patch {patch_arg} (or oms patch-admit --repo {repo_arg} --patch {patch_arg})\n"
        )
    } else {
        String::new()
    };
    Ok((
        code,
        format!(
            "{interactive_stdout}{}\n{}\n{next}",
            repo.join(artifact).display(),
            repo.join(patch).display()
        )
        .into_bytes(),
        note.into_bytes(),
    ))
}

/// Settles a replayed operation from its one durable, checked indexed result.
/// No worktree, attempt or provider call is created, and nothing is re-run.
fn replay(
    repo: &Path,
    row: V,
    read: bool,
    publish: impl FnOnce(&V, &str) -> Result<()>,
    context: &Context<'_>,
) -> Result<Output> {
    let attempt = row.get("attempt_id").text().unwrap_or_default().to_owned();
    let appended = settle::settle(repo, &attempt, &row, "", context.interrupted)?;
    let code = match row.get("exit") {
        V::Num(n) => n.parse::<i32>().ok(),
        _ => None,
    }
    .ok_or_else(|| Error::new(2, "indexed delegate result has no exit code"))?;
    let mut note = format!(
        "replayed: indexed result {} of attempt {attempt} {}; nothing re-run\n",
        row.get("event_id").text().unwrap_or_default(),
        if appended {
            "settled"
        } else {
            "was already settled"
        }
    );
    if read && code == 0 && settle::close(repo, &attempt, "", context.interrupted).is_err() {
        note.push_str("warning: read-only result recorded but its attempt stays in review\n");
    }
    if code == 0 {
        publish(&row, &attempt)?;
    }
    let artifact = Path::new(row.get("artifact").text().unwrap_or_default());
    let patch = Path::new(row.get("patch").text().unwrap_or_default());
    let next = if code == 0 && row.get("no_change") == &V::Bool(false) && !read {
        let repo_arg = shell_arg(repo);
        let patch_arg = shell_arg(patch);
        format!(
            "next: oms patch-land --repo {repo_arg} --patch {patch_arg} (or oms patch-admit --repo {repo_arg} --patch {patch_arg})\n"
        )
    } else {
        String::new()
    };
    Ok((
        code,
        format!(
            "{}\n{}\n{next}",
            repo.join(artifact).display(),
            repo.join(patch).display()
        )
        .into_bytes(),
        note.into_bytes(),
    ))
}

/// Replays a Plan-bound operation whose task may already be `running` or in
/// Review. The row must carry the caller's exact issued binding; its Plan
/// Review is published only through the post-Start binding the producer
/// recorded, or accepted when Plan already retains it for this operation.
fn plan_replay(repo: &Path, args: &Args, row: V, context: &Context<'_>) -> Result<Output> {
    use oms_command_plan::{Action, DelegateBinding, Request, json as plan_json};
    let domain = crate::plan_delegate::domain;
    if args.all("plan-task").len() != 1 || args.all("plan-binding").len() != 1 {
        return fail("plan lease requires one --plan-task and its issued --plan-binding");
    }
    let issued =
        DelegateBinding::parse(args.required("plan-binding")?.as_bytes()).map_err(domain)?;
    if issued.task_id() != args.required("plan-task")? {
        return fail("Plan delegation task differs from its issued lease binding");
    }
    let provider = Target::parse(args.required("to")?)?.provider;
    let binding = V::parse(&issued.encode().map_err(domain)?)?;
    settle::check_replay(repo, &row, &provider, issued.task_id(), None, Some(binding))?;
    let publish = |row: &V, _: &str| -> Result<()> {
        let services = context.executor.plan_delegate_services().ok_or_else(|| {
            Error::new(
                2,
                "plan lease integration requires the owning native Plan adapter",
            )
        })?;
        let plan = crate::plan_delegate::open_plan_before(
            repo,
            &crate::native::state_repo(repo)?,
            context.cwd,
            services,
            context.interrupted,
            std::time::Instant::now() + std::time::Duration::from_secs(20),
        )?;
        let operation = row.get("operation_id").text().unwrap_or_default();
        if plan.check_delegate_review(&issued, operation).is_ok() {
            return Ok(());
        }
        let started = row.get("plan_start_binding");
        if !started.truth() {
            return fail(
                "replayed Plan result has no recorded Start binding; its Plan Review needs the owner",
            );
        }
        let started = DelegateBinding::parse(&started.json(false)?).map_err(domain)?;
        let path = |field: &str| repo.join(row.get(field).text().unwrap_or_default());
        let request = Request::new(Action::Review)
            .with("id", started.task_id())
            .with("lease-id", started.lease_id())
            .with("artifact", path("artifact").as_os_str())
            .with("patch", path("patch").as_os_str());
        let proof = plan_json::parse(&row.json(false)?).map_err(domain)?;
        plan.execute_bound_task(&request, &started, Some(&proof))
            .map_err(domain)?;
        Ok(())
    };
    replay(repo, row, false, publish, context)
}

/// A strict panel launch tuple this route cannot match is refused here, before
/// the provider layer would refuse it, so the run records a typed setup
/// failure instead of a provider outcome.
fn bound_tuple_refusal(route: &providers::Route, write: bool) -> Option<String> {
    let bound = providers::panel_bound_tuple()?;
    let actual = providers::bound_tuple_sha256(
        &route.provider,
        &route.model,
        &route.effort,
        if write { "write" } else { "read" },
        route.account_pinned.then_some(route.account.as_str()),
    );
    (actual != bound).then(|| {
        format!("bound tuple {bound} does not match launch tuple {actual}; no request was sent")
    })
}

fn shell_arg(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-+:@".contains(&b))
    {
        raw.into_owned()
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}
fn lint(body: &str) -> Vec<&'static str> {
    if body.len() < 240 {
        return Vec::new();
    }
    let lower = body.to_lowercase();
    let mut issues = Vec::new();
    for (label, words) in [
        ("goal", &["goal:", "objective:", "purpose:"][..]),
        ("scope", &["scope:", "constraints:", "out of scope:"][..]),
        ("output", &["output:", "return ", "deliverable:"][..]),
        (
            "stop condition",
            &["done when:", "stop if:", "success criteria:"][..],
        ),
    ] {
        if !words.iter().any(|w| lower.contains(w)) {
            issues.push(label);
        }
    }
    if !body.contains('/') && !cached_regex!(r"\b[\w-]+\.(rs|py|sh|md|json|toml)\b").is_match(body)
    {
        issues.push("file pointers");
    }
    issues
}

/// A successful mixed writer whose served family was not positively
/// reported as the reserved one has unknown authorship.
fn mixed_authorship_unproven(
    expected: Option<&'static str>,
    call: Option<&providers::MixedCall>,
) -> bool {
    expected.is_some_and(|expected| {
        expected.is_empty() || call.is_none_or(|call| call.served_family.get() != Some(expected))
    })
}

#[cfg(test)]
mod mixed_authorship_tests {
    use super::*;

    #[test]
    fn mixed_writer_success_without_its_served_family_is_held() {
        let call = providers::MixedCall::default();
        assert!(!mixed_authorship_unproven(None, None));
        assert!(mixed_authorship_unproven(Some("claude"), None));
        assert!(mixed_authorship_unproven(Some("claude"), Some(&call)));
        call.served_family.set(Some("gpt"));
        assert!(mixed_authorship_unproven(Some("claude"), Some(&call)));
        call.served_family.set(Some("claude"));
        assert!(!mixed_authorship_unproven(Some("claude"), Some(&call)));
        // An unknown reserved family never proves authorship.
        call.served_family.set(Some(""));
        assert!(mixed_authorship_unproven(Some(""), Some(&call)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn graph_helper_verification_error_is_returned() {
        let stop = AtomicBool::new(false);
        let err = build_graph_context(
            Path::new("."),
            "probe",
            None,
            &stop,
            Err(Error::new(2, "graph verification failed")),
        )
        .unwrap_err();
        assert_eq!(err.code, 2);
        assert!(err.message.contains("graph verification failed"));
    }

    fn git(repo: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn repo(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oms-peer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
        git(&dir, &["init", "-q"]);
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "base"]);
        dir
    }

    #[test]
    fn graph_context_keeps_no_match_coverage_and_does_not_change_discovery() {
        const NESTED_INNER: &str = "OMS_TEST_GRAPH_NESTED_INNER";
        let repo = repo("graph-context");
        std::fs::write(
            repo.join("lib.rs"),
            "pub fn graph_context_probe() -> usize { 42 }\n",
        )
        .unwrap();
        git(&repo, &["add", "lib.rs"]);
        git(&repo, &["commit", "-qm", "graph fixture"]);
        let stop = AtomicBool::new(false);
        let matched =
            build_graph_context(&repo, "graph_context_probe", None, &stop, Ok(None)).unwrap();
        let parsed = V::parse(matched.as_bytes()).unwrap();
        assert_eq!(
            parsed.get("delivery_status").text(),
            Some("matched"),
            "{matched}"
        );
        assert!(
            parsed
                .get("text")
                .text()
                .unwrap()
                .contains("fn graph_context_probe")
        );
        assert_eq!(parsed.get("worker_snapshot_bound"), &V::Bool(false));
        let manifest = repo.join(".oms/project-graph/manifest.json");
        let before = std::fs::read(&manifest).unwrap();
        let missing =
            build_graph_context(&repo, "unmatchedzzzzfixture", None, &stop, Ok(None)).unwrap();
        let parsed = V::parse(missing.as_bytes()).unwrap();
        assert_eq!(
            parsed.get("retrieval").get("status").text(),
            Some("no-match")
        );
        assert_eq!(std::fs::read(&manifest).unwrap(), before);
        let partial = graph_context_projection(
            0,
            br#"{"schema":1,"project_graph_revision":"fixture","retrieval":{"status":"matched"},"text":"fn wanted()","truncated":["lib.rs"],"omitted":["more.rs"]}"#,
            b"",
        );
        let parsed = V::parse(partial.as_bytes()).unwrap();
        assert_eq!(parsed.get("delivery_status").text(), Some("partial"));
        assert_eq!(parsed.get("omitted").array()[0].text(), Some("more.rs"));
        let incomplete = graph_context_projection(
            0,
            br#"{"schema":1,"project_graph_revision":"fixture","retrieval":{"status":"matched"},"text":"fn wanted()","files":[{"path":"lib.rs","incomplete_spans":1}],"truncated":[],"omitted":[]}"#,
            b"",
        );
        assert_eq!(
            V::parse(incomplete.as_bytes())
                .unwrap()
                .get("delivery_status")
                .text(),
            Some("partial")
        );
        for (code, bytes, stderr, expected_reason) in [
            (
                1,
                b"private diagnostic".as_slice(),
                b"private diagnostic".as_slice(),
                "graph-command-failed",
            ),
            (
                2,
                b"".as_slice(),
                b"graph: file lock: InvalidSettings\n".as_slice(),
                "graph-command-failed:lock-settings",
            ),
            (
                2,
                b"".as_slice(),
                b"graph: plan storage: native private-group account proof service unavailable\n"
                    .as_slice(),
                "graph-command-failed:group-proof-unavailable",
            ),
            (
                0,
                b"not-json".as_slice(),
                b"".as_slice(),
                "malformed-graph-result",
            ),
        ] {
            let projection = graph_context_projection(code, bytes, stderr);
            let parsed = V::parse(projection.as_bytes()).unwrap();
            assert_eq!(parsed.get("retrieval").get("status").text(), Some("error"));
            assert_eq!(
                parsed.get("retrieval").get("reason").text(),
                Some(expected_reason)
            );
            assert!(!projection.contains("private diagnostic"));
        }

        if std::env::var_os(NESTED_INNER).is_none() {
            use std::os::unix::fs::PermissionsExt;
            fn private_group(
                gid: u32,
            ) -> oms_command_plan::Result<oms_command_plan::services::GroupMembership> {
                let uid = rustix::process::getuid().as_raw();
                Ok(oms_command_plan::services::GroupMembership {
                    gid,
                    explicit_member_uids: vec![uid],
                    primary_member_uids: vec![uid],
                })
            }

            let outer = crate::delegate::tests::repo("graph-outer");
            std::fs::create_dir_all(outer.join(".oms/tmp/group")).unwrap();
            std::fs::write(outer.join(".oms/.gitignore"), b"*\n").unwrap();
            let nested = outer.join(".oms/tmp/group/nested");
            std::fs::create_dir_all(&nested).unwrap();
            git(&nested, &["init", "-q"]);
            std::fs::write(
                nested.join("lib.rs"),
                "pub fn graph_context_probe() -> usize { 7 }\n",
            )
            .unwrap();
            git(&nested, &["add", "lib.rs"]);
            git(&nested, &["commit", "-qm", "nested graph fixture"]);
            let nested_state = nested.join(".oms/project-graph");
            std::fs::create_dir_all(&nested_state).unwrap();
            std::fs::set_permissions(&nested, std::fs::Permissions::from_mode(0o775)).unwrap();
            std::fs::set_permissions(nested.join(".oms"), std::fs::Permissions::from_mode(0o775))
                .unwrap();
            std::fs::set_permissions(&nested_state, std::fs::Permissions::from_mode(0o775))
                .unwrap();

            let without_resolver =
                build_graph_context(&nested, "graph_context_probe", None, &stop, Ok(None)).unwrap();
            assert_eq!(
                V::parse(without_resolver.as_bytes())
                    .unwrap()
                    .get("retrieval")
                    .get("reason")
                    .text(),
                Some("graph-command-failed:group-proof-unavailable"),
                "{without_resolver}"
            );
            let with_resolver = build_graph_context(
                &nested,
                "graph_context_probe",
                Some(private_group),
                &stop,
                Ok(None),
            )
            .unwrap();
            assert_eq!(
                V::parse(with_resolver.as_bytes())
                    .unwrap()
                    .get("delivery_status")
                    .text(),
                Some("matched"),
                "{with_resolver}"
            );

            let plain_nested = outer.join(".oms/tmp/plain");
            std::fs::create_dir_all(&plain_nested).unwrap();
            std::fs::write(
                plain_nested.join("lib.rs"),
                "pub fn plain_nested_probe() -> usize { 9 }\n",
            )
            .unwrap();
            let plain_matched =
                build_graph_context(&plain_nested, "plain_nested_probe", None, &stop, Ok(None))
                    .unwrap();
            assert_eq!(
                V::parse(plain_matched.as_bytes())
                    .unwrap()
                    .get("delivery_status")
                    .text(),
                Some("matched"),
                "{plain_matched}"
            );
            assert!(!outer.join(".oms/project-graph").exists());

            let nested_abs_tmp = outer.join(".oms/tmp/abs");
            std::fs::create_dir_all(&nested_abs_tmp).unwrap();
            std::fs::create_dir_all(outer.join(".oms/tmp/rel")).unwrap();
            let alias_parent = outer.join(".oms/tmp/alias-target");
            std::fs::create_dir_all(&alias_parent).unwrap();
            let alias_tmp = outer.join(".oms/tmp/alias-link");
            std::os::unix::fs::symlink(&alias_parent, &alias_tmp).unwrap();

            for tmp_arg in [
                nested_abs_tmp.as_os_str(),
                OsStr::new(".oms/tmp/rel"),
                alias_tmp.as_os_str(),
            ] {
                let out = std::process::Command::new("bash")
                    .current_dir(&outer)
                    .args([
                        "--noprofile",
                        "--norc",
                        "-c",
                        "umask 002; exec \"$@\"",
                        "--",
                    ])
                    .arg(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "delegate::tests::graph_context_keeps_no_match_coverage_and_does_not_change_discovery",
                        "--nocapture",
                    ])
                    .env(NESTED_INNER, "1")
                    .env("TMPDIR", tmp_arg)
                    .env_remove("OMS_LOCK_DIR")
                    .output()
                    .unwrap();
                let combined = format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                assert!(out.status.success(), "TMPDIR={tmp_arg:?}\n{combined}");
                assert!(combined.contains("1 passed;"), "{combined}");
            }
            let _ = std::fs::remove_dir_all(&outer);
        }

        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(build_graph_context(&repo, "probe", None, &stop, Ok(None)).is_err());
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn remove_reclaims_wrapper_only_after_clean_removal() {
        let repo = repo("wrapper");
        let stop = AtomicBool::new(false);
        let native = process::Native;
        let context = Context {
            cwd: &repo,
            source: &repo,
            interrupted: &stop,
            executor: &native,
            heartbeat: None,
        };
        let tree = Worktree::create(&repo, "HEAD", &context).unwrap();
        let wrapper = tree.path.parent().unwrap().to_owned();
        assert!(wrapper.join("owner.json").is_file());
        // A changed HEAD preserves everything, wrapper included.
        git(
            &tree.path,
            &["commit", "-q", "--allow-empty", "-m", "drift"],
        );
        let drifted = Worktree {
            path: tree.path.clone(),
            base: tree.base.clone(),
            owner: tree.owner.clone(),
        };
        assert!(drifted.remove(&context).is_err());
        assert!(tree.path.is_dir() && wrapper.join("owner.json").is_file());
        git(&tree.path, &["reset", "-q", "--hard", &tree.base]);
        tree.remove(&context).unwrap();
        assert!(!wrapper.exists(), "wrapper dir reclaimed");
        assert!(repo.join(".oms/tmp").is_dir());
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn remove_leaves_wrapper_with_unexpected_entries_untouched() {
        const INNER: &str = "OMS_TEST_DELEGATE_EXECUTOR_INNER";
        if std::env::var_os(INNER).is_none() {
            use std::os::unix::fs::PermissionsExt;
            let sandbox =
                std::env::temp_dir().join(format!("oms-peer-fake-env-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&sandbox);
            let bin = sandbox.join("bin");
            let home = sandbox.join("home");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(&home).unwrap();
            let fake_codex = bin.join("codex");
            std::fs::write(&fake_codex, b"#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&fake_codex, std::fs::Permissions::from_mode(0o755)).unwrap();
            let path = std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(
                &std::env::var_os("PATH").unwrap_or_default(),
            )))
            .unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "delegate::tests::remove_leaves_wrapper_with_unexpected_entries_untouched",
                    "--nocapture",
                ])
                // A parent run under an OMS dispatch exports task, Room and attempt variables
                // that would change the attempt refs this test asserts.
                .env_clear()
                .envs(std::env::var_os("TMPDIR").map(|dir| ("TMPDIR", dir)))
                .env(INNER, "1")
                .env("PATH", path)
                .env("HOME", &home)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&sandbox);
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.status.success(), "{combined}");
            assert!(combined.contains("1 passed;"), "{combined}");
            return;
        }

        struct LockProbingExecutor {
            repo: PathBuf,
            saw_busy_during_worktree_add: AtomicBool,
            saw_admin_busy_during_add: AtomicBool,
            saw_admin_busy_during_remove: AtomicBool,
            mutate_tracked: AtomicBool,
            invocations: std::sync::Mutex<Vec<(String, Option<process::AttemptHeartbeat>)>>,
        }
        impl process::Executor for LockProbingExecutor {
            fn execute(
                &self,
                request: process::Invocation,
                interrupted: &AtomicBool,
            ) -> Result<process::Completed> {
                let prog = request
                    .argv
                    .first()
                    .and_then(|a| Path::new(a).file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_owned();
                if prog == "codex"
                    && let Some(beat) = &request.heartbeat
                {
                    let rows = oms_command_operations::read_rows(
                        &oms_command_operations::event_path(&beat.repo),
                    )
                    .unwrap();
                    let attempt = rows
                        .iter()
                        .rev()
                        .find(|r| r.get("attempt_id").text() == Some(&beat.attempt))
                        .unwrap();
                    let header = provider_trace(attempt).unwrap();
                    assert!(request.environment.contains(&header));
                }
                self.invocations
                    .lock()
                    .unwrap()
                    .push((prog.clone(), request.heartbeat.clone()));
                let words: Vec<String> = request
                    .argv
                    .iter()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect();
                if words.windows(2).any(|w| w == ["worktree", "add"])
                    && let Some(tree_arg) = words.iter().find(|w| w.ends_with("/tree"))
                {
                    let owner = Path::new(tree_arg).parent().unwrap().join("owner.json");
                    assert!(owner.is_file(), "owner.json created under held lock");
                    let mut settings = oms_lock::Settings::from_env().unwrap();
                    settings.cwd = self.repo.clone();
                    let lock = oms_lock::Lock::for_file(&owner, settings.clone()).unwrap();
                    assert!(
                        matches!(lock.try_acquire(), Err(oms_lock::Error::Busy)),
                        "owner.json lock must remain held across git worktree add"
                    );
                    self.saw_busy_during_worktree_add
                        .store(true, std::sync::atomic::Ordering::Release);
                    let admin =
                        oms_lock::Lock::for_file(&self.repo.join(WORKTREE_ADMIN_LOCK), settings)
                            .unwrap();
                    assert!(
                        matches!(admin.try_acquire(), Err(oms_lock::Error::Busy)),
                        "worktree-admin.lock must be held across git worktree add"
                    );
                    self.saw_admin_busy_during_add
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                if words.windows(2).any(|w| w == ["worktree", "remove"]) {
                    let mut settings = oms_lock::Settings::from_env().unwrap();
                    settings.cwd = self.repo.clone();
                    let admin =
                        oms_lock::Lock::for_file(&self.repo.join(WORKTREE_ADMIN_LOCK), settings)
                            .unwrap();
                    assert!(
                        matches!(admin.try_acquire(), Err(oms_lock::Error::Busy)),
                        "worktree-admin.lock must be held across git worktree remove"
                    );
                    self.saw_admin_busy_during_remove
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                if prog == "codex" {
                    if self
                        .mutate_tracked
                        .load(std::sync::atomic::Ordering::Acquire)
                    {
                        std::fs::write(request.cwd.join("victim.txt"), b"updated\n").unwrap();
                    }
                    return Ok(process::Completed {
                        code: 0,
                        stdout: b"Answer:\nok\nTradeoffs:\nnone\nEvidence:\nvictim.txt\nRisks:\nnone\nRecommendation:\nship\nVerification:\ntrue\n".to_vec(),
                        stderr: Vec::new(),
                        complete: true,
                        stalled: None,
                        cleanup_complete: Some(true),
                        owned_cleanup: None,
                        elapsed: std::time::Duration::from_millis(1),
                    });
                }
                process::Native.execute(request, interrupted)
            }
        }

        let repo = repo("extra");
        let stop = AtomicBool::new(false);
        let probing = LockProbingExecutor {
            repo: repo.clone(),
            saw_busy_during_worktree_add: AtomicBool::new(false),
            saw_admin_busy_during_add: AtomicBool::new(false),
            saw_admin_busy_during_remove: AtomicBool::new(false),
            mutate_tracked: AtomicBool::new(false),
            invocations: std::sync::Mutex::new(Vec::new()),
        };
        let context = Context {
            cwd: &repo,
            source: &repo,
            interrupted: &stop,
            executor: &probing,
            heartbeat: None,
        };
        let tree = Worktree::create(&repo, "HEAD", &context).unwrap();
        assert!(
            probing
                .saw_busy_during_worktree_add
                .load(std::sync::atomic::Ordering::Acquire)
        );
        assert!(
            probing
                .saw_admin_busy_during_add
                .load(std::sync::atomic::Ordering::Acquire)
        );
        let wrapper = tree.path.parent().unwrap().to_owned();
        std::os::unix::fs::symlink(&repo, wrapper.join("link")).unwrap();
        tree.remove(&context).unwrap();
        assert!(
            probing
                .saw_admin_busy_during_remove
                .load(std::sync::atomic::Ordering::Acquire)
        );
        let mut settings = oms_lock::Settings::from_env().unwrap();
        settings.cwd = repo.clone();
        assert!(
            oms_lock::Lock::for_file(&repo.join(WORKTREE_ADMIN_LOCK), settings)
                .unwrap()
                .try_acquire()
                .is_ok(),
            "worktree-admin.lock must be released after remove"
        );
        assert!(wrapper.join("owner.json").is_file(), "owner.json kept");
        assert!(wrapper.join("link").exists());

        // Concurrent worktree add/remove calls on one repository serialize cleanly.
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..6)
                .map(|_| {
                    let repo_ref = &repo;
                    let stop_ref = &stop;
                    scope.spawn(move || {
                        let ctx = Context {
                            cwd: repo_ref,
                            source: repo_ref,
                            interrupted: stop_ref,
                            executor: &process::Native,
                            heartbeat: None,
                        };
                        for _ in 0..3 {
                            let wt = Worktree::create(repo_ref, "HEAD", &ctx).unwrap();
                            wt.remove(&ctx).unwrap();
                        }
                    })
                })
                .collect();
            for handle in handles {
                handle.join().unwrap();
            }
        });

        // Swapping owner.json with a symlink must leave the target untouched.
        let victim = repo.join("victim.txt");
        std::fs::write(&victim, b"preserve").unwrap();
        let sym_tree = Worktree::create(&repo, "HEAD", &context).unwrap();
        let sym_wrapper = sym_tree.path.parent().unwrap().to_owned();
        std::fs::remove_file(sym_wrapper.join("owner.json")).unwrap();
        std::os::unix::fs::symlink(&victim, sym_wrapper.join("owner.json")).unwrap();
        sym_tree.remove(&context).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"preserve");
        assert!(sym_wrapper.join("owner.json").is_symlink());

        // Live attempts carry AttemptHeartbeat on provider and verify invocations, never on git.
        git(&repo, &["add", "victim.txt"]);
        git(&repo, &["commit", "-qm", "track victim"]);
        probing.invocations.lock().unwrap().clear();
        probing
            .mutate_tracked
            .store(true, std::sync::atomic::Ordering::Release);
        let source = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
        let run_context = Context {
            cwd: &repo,
            source,
            interrupted: &stop,
            executor: &probing,
            heartbeat: None,
        };
        let delegate_args = peer::parse(&[
            "--repo".into(),
            repo.as_os_str().to_owned(),
            "--to".into(),
            "codex".into(),
            "--model".into(),
            "fixture".into(),
            "--no-task".into(),
            "--no-memory".into(),
            "--no-ml-context".into(),
            "--no-graph-context".into(),
            "--verify".into(),
            "true".into(),
            "Update victim.txt".into(),
        ])
        .unwrap();
        let (code, _, err) = run(&delegate_args, &run_context).unwrap();
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let (_, attempts) = oms_command_operations::load_projection(&repo).unwrap();
        let delegate_attempt = attempts
            .iter()
            .find(|row| row.get("tool").text() == Some("peer-delegate"))
            .and_then(|row| row.get("attempt_id").text())
            .unwrap()
            .to_owned();
        let expected_delegate = process::AttemptHeartbeat {
            repo: repo.clone(),
            attempt: delegate_attempt,
        };
        {
            let calls = probing.invocations.lock().unwrap();
            let git_count = calls.iter().filter(|(prog, _)| prog == "git").count();
            assert!(git_count > 0);
            assert!(
                calls
                    .iter()
                    .filter(|(prog, _)| prog == "git")
                    .all(|(_, beat)| beat.is_none())
            );
            let non_git: Vec<_> = calls.iter().filter(|(prog, _)| prog != "git").collect();
            assert_eq!(
                non_git,
                vec![
                    &("codex".to_owned(), Some(expected_delegate.clone())),
                    &("bash".to_owned(), Some(expected_delegate)),
                ]
            );
        }

        probing.invocations.lock().unwrap().clear();
        probing
            .mutate_tracked
            .store(false, std::sync::atomic::Ordering::Release);
        let (ask_code, _, ask_err) = peer::run(
            "peer-ask",
            &[
                "--repo".into(),
                repo.as_os_str().to_owned(),
                "--providers".into(),
                "codex".into(),
                "--model".into(),
                "fixture".into(),
                "--no-task".into(),
                "--no-memory".into(),
                "--no-ml-context".into(),
                "--no-graph-context".into(),
                "Summarize status".into(),
            ],
            &run_context,
        )
        .unwrap();
        assert_eq!(ask_code, 0, "{}", String::from_utf8_lossy(&ask_err));
        let (_, attempts) = oms_command_operations::load_projection(&repo).unwrap();
        let ask_attempt = attempts
            .iter()
            .find(|row| row.get("tool").text() == Some("peer-ask"))
            .and_then(|row| row.get("attempt_id").text())
            .unwrap()
            .to_owned();
        let expected_ask = process::AttemptHeartbeat {
            repo: repo.clone(),
            attempt: ask_attempt,
        };
        {
            let calls = probing.invocations.lock().unwrap();
            assert!(
                calls
                    .iter()
                    .filter(|(prog, _)| prog == "git")
                    .all(|(_, beat)| beat.is_none())
            );
            let non_git: Vec<_> = calls.iter().filter(|(prog, _)| prog != "git").collect();
            assert_eq!(non_git, vec![&("codex".to_owned(), Some(expected_ask))]);
        }

        let _ = std::fs::remove_dir_all(&repo);
    }

    fn git_in(dir: &Path, input: Option<&[u8]>, args: &[&str]) -> Vec<u8> {
        use std::io::Write;
        let mut child = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        if let Some(input) = input {
            stdin.write_all(input).unwrap();
        }
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        out.stdout
    }

    #[test]
    fn seed_inventory_from_real_git_covers_both_sides_of_rename_and_copy() {
        let root = std::env::temp_dir().join(format!("oms-seed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        git_in(&root, None, &["init", "-q"]);
        std::fs::write(root.join("src/a.txt"), "1\n2\n3\n4\n5\n6\n").unwrap();
        std::fs::write(root.join("src/c.txt"), "u\nv\nw\nx\ny\nz\n").unwrap();
        git_in(&root, None, &["add", "-A"]);
        git_in(&root, None, &["commit", "-qm", "base"]);
        git_in(&root, None, &["mv", "src/a.txt", "docs-a.txt"]);
        std::fs::copy(root.join("src/c.txt"), root.join("copy-c.txt")).unwrap();
        std::fs::write(root.join("bin.dat"), b"x\0y").unwrap();
        git_in(&root, None, &["add", "-A"]);
        let patch = git_in(
            &root,
            None,
            &[
                "diff",
                "--cached",
                "--binary",
                "--full-index",
                "-C",
                "--find-copies-harder",
                "HEAD",
            ],
        );
        let text = String::from_utf8_lossy(&patch);
        assert!(text.contains("rename from src/a.txt"), "{text}");
        assert!(text.contains("copy from src/c.txt"), "{text}");
        let run = |argv: &[&str], input: Vec<u8>| Ok(git_in(&root, Some(&input), argv));
        let mut names = seed_inventory(&patch, run).unwrap();
        names.sort();
        assert_eq!(
            names,
            [
                "bin.dat",
                "copy-c.txt",
                "docs-a.txt",
                "src/a.txt",
                "src/c.txt"
            ]
        );
        // A rename or copy leaving the fence on either side is out of scope.
        let scope = ["src/**".to_owned()];
        assert!(
            names
                .iter()
                .all(|n| n.starts_with("src/") == !protected_or_out_of_scope(n, None, &scope, true))
        );
        assert!(
            names
                .iter()
                .any(|n| protected_or_out_of_scope(n, None, &scope, true))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn seed_listing_parser_is_strict_bounded_and_fences_unusual_paths() {
        assert_eq!(
            parse_numstat(b"1\t1\tsrc/a.rs\0-\t-\tb.bin\0").unwrap(),
            ["src/a.rs", "b.bin"]
        );
        for bad in [
            &b""[..],
            b"1\t1\t\0only\0",
            b"garbage\0",
            b"x\t1\tp\0",
            b"1\t1\tp",
        ] {
            assert!(parse_numstat(bad).is_err(), "{bad:?}");
        }
        assert!(parse_numstat(&vec![b'1'; SEED_LISTING_LIMIT + 1]).is_err());
        for name in [
            "\"quoted\"",
            "tab\tname",
            "new\nline",
            ".git/config",
            ".oms/x",
            "",
        ] {
            assert!(protected_or_out_of_scope(name, None, &[], true), "{name:?}");
            // Only a seeded repair adds the exact-path restrictions.
            assert_eq!(
                protected_or_out_of_scope(name, None, &[], false),
                name.starts_with(".git/") || name.starts_with(".oms/"),
                "{name:?}"
            );
        }
        assert!(!protected_or_out_of_scope("src/a.rs", None, &[], true));
    }

    #[test]
    fn seed_rechecks_the_original_start_generation_before_its_first_write() {
        let root = std::env::temp_dir().join(format!("oms-seed-gen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, None, &["init", "-q"]);
        std::fs::write(repo.join("f"), "x\n").unwrap();
        git_in(&repo, None, &["add", "-A"]);
        git_in(&repo, None, &["commit", "-qm", "base"]);
        let base = String::from_utf8(git_in(&repo, None, &["rev-parse", "HEAD"]))
            .unwrap()
            .trim()
            .to_owned();
        let path = root.join("wt");
        git_in(
            &repo,
            None,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                path.to_str().unwrap(),
                &base,
            ],
        );
        let worktree = Worktree {
            path: path.clone(),
            base: base.clone(),
            owner: repo.clone(),
        };
        let git = |args: &[&str]| Ok(git_in(&path, None, args));
        let generation = worktree.bound_start_generation().unwrap();
        let start = worktree
            .prove_start_checkout(generation, &base, git, || Ok(()))
            .unwrap();
        let writes = std::cell::Cell::new(0);
        worktree
            .seed_with(
                &start,
                || Ok(()),
                || {
                    writes.set(writes.get() + 1);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(writes.get(), 1);
        // Drift of the Git admin state, even to the same base, forbids the write.
        git_in(&path, None, &["update-ref", "HEAD", &base]);
        git_in(&path, None, &["checkout", "-q", "--detach", &base]);
        std::fs::write(path.join("g"), "y\n").unwrap();
        git_in(&path, None, &["add", "g"]);
        git_in(&path, None, &["read-tree", "--reset", &base]);
        let drifted = worktree.seed_with(
            &start,
            || Ok(()),
            || {
                writes.set(writes.get() + 1);
                Ok(())
            },
        );
        assert!(drifted.is_err(), "same-path/same-HEAD drift must not pass");
        assert_eq!(writes.get(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn seed_seam_drift_after_the_logical_probes_makes_zero_edits() {
        let root = std::env::temp_dir().join(format!("oms-seed-seam-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git_in(&repo, None, &["init", "-q"]);
        std::fs::write(repo.join("f"), "x\n").unwrap();
        git_in(&repo, None, &["add", "-A"]);
        git_in(&repo, None, &["commit", "-qm", "base"]);
        let base = String::from_utf8(git_in(&repo, None, &["rev-parse", "HEAD"]))
            .unwrap()
            .trim()
            .to_owned();
        std::fs::write(repo.join("f"), "y\n").unwrap();
        let patch = git_in(&repo, None, &["diff", "--binary", "--full-index"]);
        git_in(&repo, None, &["checkout", "-q", "--", "f"]);
        let path = root.join("wt");
        git_in(
            &repo,
            None,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                path.to_str().unwrap(),
                &base,
            ],
        );
        let worktree = Worktree {
            path: path.clone(),
            base: base.clone(),
            owner: repo.clone(),
        };
        let prove = || {
            worktree
                .prove_start_checkout(
                    worktree.bound_start_generation().unwrap(),
                    &base,
                    |args| Ok(git_in(&path, None, args)),
                    || Ok(()),
                )
                .unwrap()
        };
        let apply = || {
            let mut child = std::process::Command::new("git")
                .arg("-C")
                .arg(&path)
                .args(["apply", "--index", "--binary", "--whitespace=nowarn"])
                .stdin(std::process::Stdio::piped())
                .spawn()
                .map_err(|e| Error::new(2, e.to_string()))?;
            std::io::Write::write_all(&mut child.stdin.take().unwrap(), &patch).unwrap();
            child
                .wait()
                .map_err(|e| Error::new(2, e.to_string()))?
                .success()
                .then_some(())
                .ok_or_else(|| Error::new(2, "apply failed"))
        };
        // The real identity probes pass; the generation then drifts at the same HEAD.
        let start = prove();
        let drift = || {
            Worktree::check_identity(&path, &base, &|args| Ok(git_in(&path, None, args)))?;
            git_in(&path, None, &["read-tree", "--reset", &base]);
            Ok(())
        };
        assert!(worktree.seed_with(&start, drift, apply).is_err());
        assert_eq!(std::fs::read(path.join("f")).unwrap(), b"x\n");
        assert!(git_in(&path, None, &["status", "--porcelain"]).is_empty());
        // Without drift the same seam performs the write.
        let start = prove();
        worktree
            .seed_with(
                &start,
                || Worktree::check_identity(&path, &base, &|args| Ok(git_in(&path, None, args))),
                apply,
            )
            .unwrap();
        assert_eq!(std::fs::read(path.join("f")).unwrap(), b"y\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn task_packet_attachment_matches_task_bindings_and_flags() {
        let parse = |raw: &[&str]| {
            let argv: Vec<OsString> = raw.iter().map(OsString::from).collect();
            peer::parse(&argv).unwrap()
        };
        let active =
            b"# Active Agent Task\n\n- task_id: task-459\n- status: active\n\n## Goal\nWork\n";
        let closed =
            b"# Active Agent Task\n\n- task_id: task-459\n- status: closed\n\n## Goal\nWork\n";
        let unnamed = b"# Active Agent Task\n\n- status: active\n\n## Goal\nWork\n";

        assert!(!should_attach_task_packet(&parse(&[]), false, active));
        assert!(!should_attach_task_packet(
            &parse(&["--task-id", "other"]),
            false,
            active
        ));
        assert!(should_attach_task_packet(
            &parse(&["--task-id", "task-459"]),
            false,
            active
        ));
        assert!(should_attach_task_packet(
            &parse(&["--plan-task", "task-459"]),
            false,
            active
        ));
        assert!(!should_attach_task_packet(
            &parse(&["--plan-task", "other"]),
            false,
            active
        ));

        // Read delegations stay opt-in via --task even when bound to the same task.
        assert!(!should_attach_task_packet(
            &parse(&["--task-id", "task-459"]),
            true,
            active
        ));
        assert!(!should_attach_task_packet(
            &parse(&["--plan-task", "task-459"]),
            true,
            active
        ));
        assert!(should_attach_task_packet(&parse(&["--task"]), true, active));

        // Explicit --task / --no-task flags take precedence.
        assert!(should_attach_task_packet(
            &parse(&["--task"]),
            false,
            active
        ));
        assert!(should_attach_task_packet(
            &parse(&["--task"]),
            false,
            closed
        ));
        assert!(should_attach_task_packet(
            &parse(&["--task"]),
            false,
            unnamed
        ));
        assert!(!should_attach_task_packet(
            &parse(&["--task", "--no-task"]),
            false,
            active
        ));
        assert!(!should_attach_task_packet(
            &parse(&["--plan-task", "task-459", "--no-task"]),
            false,
            active
        ));
        assert!(!should_attach_task_packet(
            &parse(&["--task-id", "task-459"]),
            false,
            closed
        ));
        assert!(!should_attach_task_packet(
            &parse(&["--task-id", "task-459"]),
            false,
            unnamed
        ));
        assert!(!should_attach_task_packet(&parse(&["--task"]), false, b""));
    }

    #[test]
    fn help_options_match_parser_spec_and_omit_removed_flags() {
        let help = std::str::from_utf8(peer::help("peer-delegate")).unwrap();
        for removed in ["--apply", "--resume-session", "--observe-plan-binding"] {
            assert!(
                !help.contains(removed),
                "removed/refused flag documented in help: {removed}"
            );
        }
        assert!(
            peer::parse(&["--apply".into()])
                .unwrap_err()
                .message
                .contains("unknown option: --apply")
        );
        assert!(
            peer::parse(&["--resume-session".into(), "s1".into()])
                .unwrap_err()
                .message
                .contains("unknown option: --resume-session")
        );
        assert!(
            peer::parse(&["--observe-plan-binding".into(), "{}".into()])
                .unwrap_err()
                .message
                .contains("unknown option: --observe-plan-binding")
        );

        let options_block = help
            .split_once("\nOptions:\n")
            .and_then(|(_, rest)| rest.split_once("\nEnvironment:\n"))
            .map(|(opts, _)| opts)
            .expect("Options section in peer-delegate help");
        let mut parsed_entries = Vec::new();
        for line in options_block.lines() {
            let Some(header) = line.strip_prefix("  ") else {
                continue;
            };
            if !header.starts_with('-') {
                continue;
            }
            let spec = header.split("  ").next().unwrap().trim();
            if spec == "-h, --help" {
                parsed_entries.push(("-h".to_owned(), false));
                parsed_entries.push(("--help".to_owned(), false));
                continue;
            }
            let tokens: Vec<&str> = spec.split_whitespace().collect();
            let mut idx = 0;
            while idx < tokens.len() {
                let tok = tokens[idx];
                if !tok.starts_with("--") {
                    break;
                }
                let takes_value = tokens.get(idx + 1).is_some_and(|next| {
                    !next.starts_with('-') && next.bytes().all(|b| b.is_ascii_uppercase())
                });
                parsed_entries.push((tok.to_owned(), takes_value));
                idx += if takes_value { 2 } else { 1 };
            }
        }
        assert!(
            parsed_entries.len() >= 40,
            "unexpectedly few options parsed: {}",
            parsed_entries.len()
        );
        for (opt, takes_value) in &parsed_entries {
            if *takes_value {
                assert!(
                    peer::parse(&[opt.as_str().into(), "fixture".into()]).is_ok(),
                    "valued option from --help rejected by parser: {opt}"
                );
                assert!(
                    peer::parse(&[opt.as_str().into()])
                        .unwrap_err()
                        .message
                        .contains("requires a value"),
                    "valued option in --help did not require a value: {opt}"
                );
            } else {
                assert!(
                    peer::parse(&[opt.as_str().into()]).is_ok(),
                    "flag from --help rejected by parser: {opt}"
                );
            }
        }

        // Every --flag reference anywhere in help prose/usage must also be known to the parser.
        for mat in regex::Regex::new(r"--[a-z0-9][a-z0-9-]*")
            .unwrap()
            .find_iter(help)
        {
            let name = &mat.as_str()[2..];
            assert!(
                name == "help"
                    || peer::VALUES.contains(&name)
                    || peer::FLAGS.contains(&name)
                    || background::CONTROLS.contains(&name)
                    || name == background::REQUEST_ID,
                "help mentions unknown option --{name}"
            );
        }
    }

    #[test]
    fn review_claims_relativize_tree_anchors_and_pass_the_outbound_scan() {
        let home = ["/", "ho", "me/person"].concat();
        let raw = format!(
            "1. **Bug** [routing.rs]({home}/.cache/wt/wt-1/.oms/tmp/peer-4c72/tree/crates/x/src/routing.rs#L12)\nsee {home}/notes.txt\n"
        );
        let clean = String::from_utf8(review_claims(raw.as_bytes(), &[]).unwrap()).unwrap();
        assert!(clean.contains("(./crates/x/src/routing.rs#L12)"), "{clean}");
        assert!(clean.contains("[oms-redacted:home-path]"), "{clean}");
        safety::outbound_prompt(clean.as_bytes()).unwrap();
        // A root with spaces keeps its anchor when the root is known.
        let spaced = format!("{home}/my project");
        let raw = format!("- [lib.rs]({spaced}/.oms/tmp/peer-4c72/tree/src/lib.rs#L3) leaks\n");
        let clean =
            String::from_utf8(review_claims(raw.as_bytes(), &[PathBuf::from(&spaced)]).unwrap())
                .unwrap();
        assert_eq!(clean, "- [lib.rs](./src/lib.rs#L3) leaks\n");
    }

    #[test]
    fn rewrite_worktree_paths_preserves_home_worktree_diffs_and_boundaries() {
        let dir = std::env::temp_dir().join(format!("oms-wt-rewrite-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let physical = dir.join("real/tree");
        std::fs::create_dir_all(&physical).unwrap();
        let physical = physical.canonicalize().unwrap();
        let logical_parent = dir.join("linked");
        std::os::unix::fs::symlink(dir.join("real"), &logical_parent).unwrap();
        let logical = logical_parent.join("tree");

        let home_wt = PathBuf::from(["/", "ho", "me/person/.cache/wt/tree"].concat());
        let home_other = ["/", "ho", "me/person/.cargo/bin/rustfmt"].concat();
        let raw = format!(
            "Diff in {}/src/lib.rs at line 4:\nDiff in {}/src/main.rs at line 8:\nDiff in {}/src/mod.rs at line 2:\nfile://{}/src/url.rs:1\nin {}\nsibling {}-other/keep.rs\ntool {home_other}\n",
            home_wt.display(),
            logical.display(),
            physical.display(),
            home_wt.display(),
            home_wt.display(),
            home_wt.display(),
        );
        let rewritten = rewrite_worktree_paths(raw.as_bytes(), &[home_wt, logical]);
        let untrusted =
            safety::untrusted_outbound("verifier", "verification output", &rewritten).unwrap();
        safety::outbound_prompt(untrusted.as_bytes()).unwrap();
        assert!(
            untrusted.contains("Diff in ./src/lib.rs at line 4:\n"),
            "{untrusted}"
        );
        assert!(
            untrusted.contains("Diff in ./src/main.rs at line 8:\n"),
            "{untrusted}"
        );
        assert!(
            untrusted.contains("Diff in ./src/mod.rs at line 2:\n"),
            "{untrusted}"
        );
        assert!(untrusted.contains("file://./src/url.rs:1\n"), "{untrusted}");
        assert!(untrusted.contains("\nin .\n"), "{untrusted}");
        assert!(!untrusted.contains(".-other"), "{untrusted}");
        assert_eq!(
            untrusted.matches("[oms-redacted:home-path]").count(),
            2,
            "{untrusted}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
