//! Temporary-worktree Cargo target isolation with bounded per-repository slot locks.
use rustix::fs::{self as rfs, AtFlags, FileType, FlockOperation, Mode, OFlags};
use rustix::io::Errno;
use std::collections::HashSet;
use std::ffi::{CString, OsStr, OsString};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

const LOCK_FLAGS: OFlags = OFlags::RDWR
    .union(OFlags::CREATE)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct DirId {
    dev: i128,
    ino: i128,
}

impl DirId {
    fn from_stat(stat: &rfs::Stat) -> Self {
        Self {
            dev: i128::from(stat.st_dev),
            ino: i128::from(stat.st_ino),
        }
    }
}

struct SlotLockGuard(#[allow(dead_code)] OwnedFd);

enum SlotLockAttempt {
    Acquired {
        guard: SlotLockGuard,
        slot_fd: OwnedFd,
    },
    Busy,
}

enum SlotLockError {
    Missing,
    NotRegularFile,
    Io { step: &'static str, err: Errno },
}

pub struct CargoSlot {
    _guard: SlotLockGuard,
    target_dir: PathBuf,
}

#[must_use = "slot lock must outlive processes running in the temporary worktree"]
pub struct CargoTargetGuard {
    _slot: Option<CargoSlot>,
}

const CARGO_SLOTS: usize = 12;
const CARGO_SLOT_NAMESPACE_VERSION: &str = "v2";
const DETACHED_RELEASE_PREFIX: &str = ".release-";
static NEXT_RELEASE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CargoSlotReleaseReport {
    pub removed: Vec<PathBuf>,
    pub skipped_busy: Vec<PathBuf>,
    pub errors: Vec<String>,
}

pub fn is_cargo_repo(repo: &Path) -> bool {
    repo.join("Cargo.toml").is_file() || repo.join("rust/Cargo.toml").is_file()
}

pub fn cargo_slot_opted_out() -> bool {
    std::env::var_os("OMS_DELEGATE_ISOLATED_BUILD").as_deref() == Some(OsStr::new("1"))
        || std::env::var_os("OMS_CARGO_SLOT_CACHE").as_deref() == Some(OsStr::new("0"))
}

fn slot_key(repo: &Path) -> String {
    crate::digest(repo.to_string_lossy().as_bytes())[..16].to_owned()
}

fn is_slot_key_name(name: &str) -> bool {
    name.len() == 16
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn next_detached_release_name(key: &str) -> String {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = u128::from(NEXT_RELEASE_SEQ.fetch_add(1, Ordering::Relaxed));
    let stamp = nanos.saturating_add(seq);
    format!("{DETACHED_RELEASE_PREFIX}{key}-{pid}-{stamp}")
}

fn is_detached_release_dir_for_key(name: &str, key: &str) -> bool {
    if !is_slot_key_name(key) {
        return false;
    }
    let Some(rest) = name.strip_prefix(DETACHED_RELEASE_PREFIX) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix(key) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix('-') else {
        return false;
    };
    let Some((pid, nanos)) = rest.split_once('-') else {
        return false;
    };
    !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && !nanos.is_empty()
        && nanos.bytes().all(|b| b.is_ascii_digit())
}

fn try_flock_dir(dir_fd: BorrowedFd<'_>) -> Result<bool, Errno> {
    loop {
        match rfs::flock(dir_fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(true),
            Err(Errno::INTR) => continue,
            Err(Errno::WOULDBLOCK) => return Ok(false),
            Err(err) => return Err(err),
        }
    }
}

fn rename_noreplace_fallback(root_fd: BorrowedFd<'_>, from: &str, to: &str) -> Result<(), Errno> {
    match rfs::statat(root_fd, to, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Err(Errno::EXIST),
        Err(Errno::NOENT) => rfs::renameat(root_fd, from, root_fd, to),
        Err(err) => Err(err),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_noreplace(root_fd: BorrowedFd<'_>, from: &str, to: &str) -> Result<(), Errno> {
    match rfs::renameat_with(root_fd, from, root_fd, to, rfs::RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        Err(err)
            if matches!(err, Errno::NOSYS | Errno::INVAL)
                || err == Errno::NOTSUP
                || err == Errno::OPNOTSUPP =>
        {
            rename_noreplace_fallback(root_fd, from, to)
        }
        Err(err) => Err(err),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn rename_noreplace(root_fd: BorrowedFd<'_>, from: &str, to: &str) -> Result<(), Errno> {
    rename_noreplace_fallback(root_fd, from, to)
}

fn detach_key_dir(root_fd: BorrowedFd<'_>, key: &str) -> Result<String, Errno> {
    for _ in 0..8 {
        let candidate = next_detached_release_name(key);
        match rename_noreplace(root_fd, key, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(Errno::EXIST) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(Errno::EXIST)
}

fn trim_trailing_slashes(path: &Path) -> &Path {
    let mut bytes = path.as_os_str().as_bytes();
    while bytes.len() > 1 && bytes.ends_with(b"/") {
        bytes = &bytes[..bytes.len() - 1];
    }
    Path::new(OsStr::from_bytes(bytes))
}

fn codex_slot_root() -> PathBuf {
    std::env::temp_dir().join(format!(
        "oms-cargo-slots-{CARGO_SLOT_NAMESPACE_VERSION}-{}/cargo-slots",
        rustix::process::geteuid().as_raw()
    ))
}

fn cache_slot_root() -> Option<PathBuf> {
    let cache_root = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".cache"))
        })?;
    Some(cache_root.join(format!(
        "oh-my-setting/cargo-slots-{CARGO_SLOT_NAMESPACE_VERSION}"
    )))
}

fn slot_root(provider: &str) -> Option<PathBuf> {
    if provider == "codex" {
        Some(codex_slot_root())
    } else {
        cache_slot_root()
    }
}

/// Return the production v2 Cargo slot root directories across providers.
/// Legacy unversioned `cargo-slots` roots are intentionally excluded and are not cleaned by this code.
pub fn cargo_slot_roots() -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(2);
    if let Some(cache_root) = cache_slot_root() {
        roots.push(cache_root);
    }
    roots.push(codex_slot_root());
    roots
}

fn try_lock_slot(
    key_fd: BorrowedFd<'_>,
    slot_name: &str,
) -> Result<SlotLockAttempt, SlotLockError> {
    match rfs::mkdirat(key_fd, slot_name, Mode::from_raw_mode(0o700)) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(Errno::NOENT) => return Err(SlotLockError::Missing),
        Err(err) => {
            return Err(SlotLockError::Io {
                step: "create",
                err,
            });
        }
    }
    let slot_fd = match rfs::openat(key_fd, slot_name, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Err(SlotLockError::Missing),
        Err(err) => return Err(SlotLockError::Io { step: "open", err }),
    };
    let slot_stat = rfs::fstat(&slot_fd).map_err(|err| SlotLockError::Io { step: "stat", err })?;

    let lock_fd = match rfs::openat(
        &slot_fd,
        "slot.lock",
        LOCK_FLAGS,
        Mode::from_raw_mode(0o600),
    ) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Err(SlotLockError::Missing),
        Err(err) => return Err(SlotLockError::Io { step: "open", err }),
    };
    let lock_stat = rfs::fstat(&lock_fd).map_err(|err| SlotLockError::Io { step: "stat", err })?;
    if FileType::from_raw_mode(lock_stat.st_mode) != FileType::RegularFile {
        return Err(SlotLockError::NotRegularFile);
    }

    loop {
        match rfs::flock(&lock_fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => break,
            Err(Errno::INTR) => continue,
            Err(Errno::WOULDBLOCK) => return Ok(SlotLockAttempt::Busy),
            Err(err) => return Err(SlotLockError::Io { step: "flock", err }),
        }
    }

    let current_lock = match rfs::statat(&slot_fd, "slot.lock", AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Err(SlotLockError::Missing),
        Err(err) => return Err(SlotLockError::Io { step: "stat", err }),
    };
    if DirId::from_stat(&current_lock) != DirId::from_stat(&lock_stat) {
        return Ok(SlotLockAttempt::Busy);
    }

    let current_slot = match rfs::statat(key_fd, slot_name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Err(SlotLockError::Missing),
        Err(err) => return Err(SlotLockError::Io { step: "stat", err }),
    };
    if DirId::from_stat(&current_slot) != DirId::from_stat(&slot_stat) {
        return Ok(SlotLockAttempt::Busy);
    }

    Ok(SlotLockAttempt::Acquired {
        guard: SlotLockGuard(lock_fd),
        slot_fd,
    })
}

fn acquire_cargo_slot_in_root(root: &Path, repo: &Path) -> Option<CargoSlot> {
    if root.as_os_str().is_empty() {
        return None;
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(root).ok()?;
    let root_fd = rfs::open(trim_trailing_slashes(root), DIR_FLAGS, Mode::empty()).ok()?;
    let key = slot_key(repo);

    for _ in 0..2 {
        match rfs::mkdirat(&root_fd, &key, Mode::from_raw_mode(0o700)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(_) => return None,
        }
        let key_fd = match rfs::openat(&root_fd, &key, DIR_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => continue,
            Err(_) => return None,
        };
        let key_id = DirId::from_stat(&rfs::fstat(&key_fd).ok()?);
        let mut key_changed = false;

        for slot in 0..CARGO_SLOTS {
            let slot_name = format!("slot-{slot}");
            match try_lock_slot(key_fd.as_fd(), &slot_name) {
                Ok(SlotLockAttempt::Acquired { guard, slot_fd }) => {
                    // Acquisition must take the slot flock first (and recheck lock/slot
                    // identities in `try_lock_slot`), then recheck the public key directory
                    // identity via `statat(root_fd, key)`. Because cleanup detaches
                    // `root/<key>` to a private sibling name before unlinking anything, an
                    // acquirer that creates and locks a `slot.lock` inside a detached
                    // directory fails this check and retries with a fresh key directory.
                    let current_key = match rfs::statat(&root_fd, &key, AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(stat) => stat,
                        Err(Errno::NOENT) => {
                            key_changed = true;
                            break;
                        }
                        Err(_) => return None,
                    };
                    if DirId::from_stat(&current_key) != key_id {
                        key_changed = true;
                        break;
                    }
                    match rfs::mkdirat(&slot_fd, "target", Mode::from_raw_mode(0o700)) {
                        Ok(()) | Err(Errno::EXIST) => {}
                        Err(_) => continue,
                    }
                    if rfs::openat(&slot_fd, "target", DIR_FLAGS, Mode::empty()).is_ok() {
                        return Some(CargoSlot {
                            _guard: guard,
                            target_dir: root.join(&key).join(&slot_name).join("target"),
                        });
                    }
                }
                Ok(SlotLockAttempt::Busy) => continue,
                Err(SlotLockError::Missing) => {
                    key_changed = true;
                    break;
                }
                Err(SlotLockError::NotRegularFile | SlotLockError::Io { .. }) => continue,
            }
        }
        if !key_changed {
            break;
        }
    }
    None
}

pub fn acquire_cargo_slot(repo: &Path, tree: &Path, provider: &str) -> Option<CargoSlot> {
    if !(is_cargo_repo(repo) || is_cargo_repo(tree)) || cargo_slot_opted_out() {
        return None;
    }
    let root = slot_root(provider)?;
    acquire_cargo_slot_in_root(&root, repo)
}

/// Release Cargo slot key directories for a repository path across the provided roots.
pub fn release_cargo_slots(repo: &Path, roots: &[PathBuf]) -> CargoSlotReleaseReport {
    release_cargo_slots_inner(repo, roots, |_| {})
}

#[cfg(test)]
fn release_cargo_slots_with_after_detach_hook(
    repo: &Path,
    roots: &[PathBuf],
    after_detach: impl FnMut(&str),
) -> CargoSlotReleaseReport {
    release_cargo_slots_inner(repo, roots, after_detach)
}

fn release_cargo_slots_inner(
    repo: &Path,
    roots: &[PathBuf],
    mut after_detach: impl FnMut(&str),
) -> CargoSlotReleaseReport {
    let mut report = CargoSlotReleaseReport::default();
    let mut keys = vec![slot_key(repo)];
    if let Ok(canonical) = std::fs::canonicalize(repo)
        && canonical != repo
    {
        let canonical_key = slot_key(&canonical);
        if !keys.iter().any(|k| k == &canonical_key) {
            keys.push(canonical_key);
        }
    }
    let mut seen_key_dirs = HashSet::new();
    let mut seen_roots = HashSet::new();
    for root in roots {
        if root.as_os_str().is_empty() {
            continue;
        }
        let root_fd = match rfs::open(trim_trailing_slashes(root), DIR_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => continue,
            Err(e) => {
                report.errors.push(format!("open {}: {e}", root.display()));
                continue;
            }
        };
        let root_is_new = rfs::fstat(&root_fd)
            .ok()
            .is_none_or(|stat| seen_roots.insert(DirId::from_stat(&stat)));
        for key in &keys {
            release_key_dir_at_inner(
                root,
                root_fd.as_fd(),
                key,
                &mut seen_key_dirs,
                &mut report,
                &mut after_detach,
            );
        }
        if root_is_new {
            cleanup_stale_release_dirs_at(root, root_fd.as_fd(), &keys, &mut report);
        }
    }
    report
}

fn remove_dir_contents(dir_fd: BorrowedFd<'_>) -> Result<(), Errno> {
    let mut names = Vec::new();
    {
        let entries = rfs::Dir::read_from(dir_fd)?;
        for entry in entries {
            let entry = entry?;
            let bytes = entry.file_name().to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            names.push(CString::new(bytes).map_err(|_| Errno::INVAL)?);
        }
    }

    for name in names {
        let stat = match rfs::statat(dir_fd, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => continue,
            Err(err) => return Err(err),
        };
        if FileType::from_raw_mode(stat.st_mode) == FileType::Directory {
            let child_fd = match rfs::openat(dir_fd, &name, DIR_FLAGS, Mode::empty()) {
                Ok(fd) => fd,
                Err(Errno::NOENT) => continue,
                Err(err) => return Err(err),
            };
            let child_stat = rfs::fstat(&child_fd)?;
            if DirId::from_stat(&child_stat) != DirId::from_stat(&stat) {
                return Err(Errno::NOTDIR);
            }
            remove_dir_contents(child_fd.as_fd())?;
            drop(child_fd);
            match rfs::unlinkat(dir_fd, &name, AtFlags::REMOVEDIR) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(err) => return Err(err),
            }
        } else {
            match rfs::unlinkat(dir_fd, &name, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(err) => return Err(err),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
fn release_key_dir(root: &Path, key: &str, report: &mut CargoSlotReleaseReport) {
    if !is_slot_key_name(key) || root.as_os_str().is_empty() {
        return;
    }
    let root_fd = match rfs::open(trim_trailing_slashes(root), DIR_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => return,
        Err(e) => {
            report.errors.push(format!("open {}: {e}", root.display()));
            return;
        }
    };
    let mut seen_key_dirs = HashSet::new();
    release_key_dir_at(root, root_fd.as_fd(), key, &mut seen_key_dirs, report);
}

fn remove_detached_dir_at(
    root_fd: BorrowedFd<'_>,
    detached_name: &str,
    detached_fd: OwnedFd,
    expected_id: DirId,
    display_path: &Path,
    stat_path: &Path,
    report: &mut CargoSlotReleaseReport,
) -> bool {
    let remove_result = remove_dir_contents(detached_fd.as_fd());
    drop(detached_fd);
    match remove_result {
        Ok(()) => match rfs::statat(root_fd, detached_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(current) if DirId::from_stat(&current) == expected_id => {
                match rfs::unlinkat(root_fd, detached_name, AtFlags::REMOVEDIR) {
                    Ok(()) => true,
                    Err(Errno::NOENT) => false,
                    Err(e) => {
                        report
                            .errors
                            .push(format!("remove {}: {e}", display_path.display()));
                        false
                    }
                }
            }
            Ok(_) => {
                report.errors.push(format!(
                    "detached {} changed identity before removal",
                    display_path.display()
                ));
                false
            }
            Err(Errno::NOENT) => false,
            Err(e) => {
                report
                    .errors
                    .push(format!("stat {}: {e}", stat_path.display()));
                false
            }
        },
        Err(Errno::NOENT) => false,
        Err(e) => {
            report
                .errors
                .push(format!("remove {}: {e}", display_path.display()));
            false
        }
    }
}

#[cfg(test)]
fn release_key_dir_at(
    root: &Path,
    root_fd: BorrowedFd<'_>,
    key: &str,
    seen_key_dirs: &mut HashSet<DirId>,
    report: &mut CargoSlotReleaseReport,
) {
    release_key_dir_at_inner(root, root_fd, key, seen_key_dirs, report, |_| {});
}

fn release_key_dir_at_inner(
    root: &Path,
    root_fd: BorrowedFd<'_>,
    key: &str,
    seen_key_dirs: &mut HashSet<DirId>,
    report: &mut CargoSlotReleaseReport,
    mut after_detach: impl FnMut(&str),
) {
    if !is_slot_key_name(key) {
        return;
    }
    let key_dir = root.join(key);
    let key_fd = match rfs::openat(root_fd, key, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => return,
        Err(e) => {
            report
                .errors
                .push(format!("open {}: {e}", key_dir.display()));
            return;
        }
    };
    let key_stat = match rfs::fstat(&key_fd) {
        Ok(stat) => stat,
        Err(e) => {
            report
                .errors
                .push(format!("stat {}: {e}", key_dir.display()));
            return;
        }
    };
    let key_id = DirId::from_stat(&key_stat);
    if !seen_key_dirs.insert(key_id) {
        return;
    }

    let mut guards = Vec::with_capacity(CARGO_SLOTS);
    for slot in 0..CARGO_SLOTS {
        let slot_name = format!("slot-{slot}");
        match try_lock_slot(key_fd.as_fd(), &slot_name) {
            Ok(SlotLockAttempt::Acquired { guard, .. }) => guards.push(guard),
            Ok(SlotLockAttempt::Busy) => {
                report.skipped_busy.push(key_dir);
                return;
            }
            Err(SlotLockError::Missing) => return,
            Err(SlotLockError::NotRegularFile) => {
                report.errors.push(format!(
                    "non-regular lock file {}",
                    key_dir.join(&slot_name).join("slot.lock").display()
                ));
                return;
            }
            Err(SlotLockError::Io { step, err }) => {
                report.errors.push(format!(
                    "{step} {}: {err}",
                    key_dir.join(&slot_name).display()
                ));
                return;
            }
        }
    }

    match rfs::statat(root_fd, key, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(current) if DirId::from_stat(&current) == key_id => {}
        Ok(_) | Err(Errno::NOENT) => return,
        Err(e) => {
            report
                .errors
                .push(format!("stat {}: {e}", key_dir.display()));
            return;
        }
    }

    match try_flock_dir(key_fd.as_fd()) {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => {
            report
                .errors
                .push(format!("flock {}: {e}", key_dir.display()));
            return;
        }
    }

    let detached_name = match detach_key_dir(root_fd, key) {
        Ok(name) => name,
        Err(e) => {
            report
                .errors
                .push(format!("rename {}: {e}", key_dir.display()));
            return;
        }
    };

    let detached_path = root.join(&detached_name);
    let detached_fd = match rfs::openat(root_fd, &detached_name, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(e) => {
            report
                .errors
                .push(format!("open {}: {e}", detached_path.display()));
            return;
        }
    };
    let detached_stat = match rfs::fstat(&detached_fd) {
        Ok(stat) => stat,
        Err(e) => {
            report
                .errors
                .push(format!("stat {}: {e}", detached_path.display()));
            return;
        }
    };
    if DirId::from_stat(&detached_stat) != key_id {
        report.errors.push(format!(
            "detached {} changed identity before removal",
            key_dir.display()
        ));
        return;
    }

    after_detach(&detached_name);

    if remove_detached_dir_at(
        root_fd,
        &detached_name,
        detached_fd,
        key_id,
        &key_dir,
        &detached_path,
        report,
    ) {
        report.removed.push(key_dir);
    }
    drop(key_fd);
    drop(guards);
}

fn cleanup_stale_release_dirs_at(
    root: &Path,
    root_fd: BorrowedFd<'_>,
    keys: &[String],
    report: &mut CargoSlotReleaseReport,
) {
    let scan_fd = match rfs::openat(root_fd, ".", DIR_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => return,
        Err(e) => {
            report.errors.push(format!("open {}: {e}", root.display()));
            return;
        }
    };
    let mut stale_names = Vec::new();
    let entries = match rfs::Dir::read_from(scan_fd.as_fd()) {
        Ok(entries) => entries,
        Err(e) => {
            report.errors.push(format!("read {}: {e}", root.display()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                report.errors.push(format!("read {}: {e}", root.display()));
                return;
            }
        };
        let Ok(name) = std::str::from_utf8(entry.file_name().to_bytes()) else {
            continue;
        };
        if keys
            .iter()
            .any(|key| is_detached_release_dir_for_key(name, key))
        {
            stale_names.push(name.to_owned());
        }
    }
    drop(scan_fd);

    for name in stale_names {
        let stale_path = root.join(&name);
        let stale_fd = match rfs::openat(root_fd, &name, DIR_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => continue,
            Err(e) => {
                report
                    .errors
                    .push(format!("open {}: {e}", stale_path.display()));
                continue;
            }
        };
        match try_flock_dir(stale_fd.as_fd()) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                report
                    .errors
                    .push(format!("flock {}: {e}", stale_path.display()));
                continue;
            }
        }
        let stale_id = match rfs::fstat(&stale_fd) {
            Ok(stat) => DirId::from_stat(&stat),
            Err(e) => {
                report
                    .errors
                    .push(format!("stat {}: {e}", stale_path.display()));
                continue;
            }
        };
        match rfs::statat(root_fd, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(current) if DirId::from_stat(&current) == stale_id => {}
            Ok(_) | Err(Errno::NOENT) => continue,
            Err(e) => {
                report
                    .errors
                    .push(format!("stat {}: {e}", stale_path.display()));
                continue;
            }
        }
        let walk_fd = match rfs::openat(root_fd, &name, DIR_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT | Errno::NOTDIR | Errno::LOOP) => continue,
            Err(e) => {
                report
                    .errors
                    .push(format!("open {}: {e}", stale_path.display()));
                continue;
            }
        };
        let walk_stat = match rfs::fstat(&walk_fd) {
            Ok(stat) => stat,
            Err(e) => {
                report
                    .errors
                    .push(format!("stat {}: {e}", stale_path.display()));
                continue;
            }
        };
        if DirId::from_stat(&walk_stat) != stale_id {
            continue;
        }
        let _ = remove_detached_dir_at(
            root_fd,
            &name,
            walk_fd,
            stale_id,
            &stale_path,
            &stale_path,
            report,
        );
        drop(stale_fd);
    }
}

/// Never inherit the caller's `CARGO_TARGET_DIR` into a temporary tree: older
/// source mtimes let later real-checkout builds reuse temp-tree binaries.
pub fn cargo_env(
    repo: &Path,
    tree: &Path,
    provider: &str,
    env: &mut Vec<(OsString, OsString)>,
) -> CargoTargetGuard {
    let caller_has_target = std::env::var_os("CARGO_TARGET_DIR").is_some_and(|v| !v.is_empty());
    let cargo_repo = is_cargo_repo(repo) || is_cargo_repo(tree);
    let opted_out = cargo_slot_opted_out();
    let slot = acquire_cargo_slot(repo, tree, provider);
    env.retain(|(k, _)| k != "CARGO_TARGET_DIR");
    if let Some(slot) = &slot {
        env.push((
            "CARGO_TARGET_DIR".into(),
            slot.target_dir.as_os_str().to_owned(),
        ));
    } else if caller_has_target || (cargo_repo && !opted_out) {
        env.push((
            "CARGO_TARGET_DIR".into(),
            tree.join("target").into_os_string(),
        ));
    }
    CargoTargetGuard { _slot: slot }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    // Retry busy skips while a parallel fork holds an inherited slot.lock flock before exec.
    fn release_cargo_slots_after_drop(repo: &Path, roots: &[PathBuf]) -> CargoSlotReleaseReport {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let report = release_cargo_slots(repo, roots);
            let only_skipped_busy = !report.skipped_busy.is_empty()
                && report.errors.is_empty()
                && report.removed.is_empty();
            if !only_skipped_busy || Instant::now() >= deadline {
                return report;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(crate::uuid("oms-cargo-slot-").unwrap());
            std::fs::create_dir_all(&path).unwrap();
            Self(std::fs::canonicalize(&path).unwrap_or(path))
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct ChildGuard(Option<Child>);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[test]
    fn release_removes_repo_and_canonical_keys_and_preserves_siblings_and_non_hex() {
        let tmp = TempDir::new();
        let root_a = tmp.0.join("root-a");
        let root_b = tmp.0.join("root-b");
        let real_repo = tmp.0.join("real-repo");
        let link_repo = tmp.0.join("link-repo");
        let other_repo = tmp.0.join("other-repo");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        std::fs::create_dir_all(&real_repo).unwrap();
        std::os::unix::fs::symlink(&real_repo, &link_repo).unwrap();

        let link_key = slot_key(&link_repo);
        let real_key = slot_key(&real_repo);
        let other_key = slot_key(&other_repo);
        assert_ne!(link_key, real_key);
        assert_ne!(link_key, other_key);
        assert_ne!(real_key, other_key);

        std::fs::create_dir_all(root_a.join(&link_key).join("slot-0/target")).unwrap();
        std::fs::write(
            root_a.join(&link_key).join("slot-0/target/artifact.txt"),
            b"link",
        )
        .unwrap();
        std::fs::create_dir_all(root_b.join(&real_key).join("slot-0/target")).unwrap();
        std::fs::write(
            root_b.join(&real_key).join("slot-0/target/artifact.txt"),
            b"real",
        )
        .unwrap();
        std::fs::create_dir_all(root_a.join(&other_key).join("slot-0/target")).unwrap();
        std::fs::write(
            root_a.join(&other_key).join("slot-0/target/keep.txt"),
            b"keep",
        )
        .unwrap();

        let non_hex = ["not-a-hex-key-dir", "0123456789ABCDEF", "0123456789abcde"];
        for name in non_hex {
            let dir = root_a.join(name).join("slot-0/target");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("keep.txt"), b"keep").unwrap();
        }

        let stale_link = format!(".release-{link_key}-12345-67890");
        let stale_other = format!(".release-{other_key}-12345-67890");
        let stale_non_matching = ".release-keep-me";
        std::fs::create_dir_all(root_a.join(&stale_link).join("slot-0/target")).unwrap();
        std::fs::write(
            root_a.join(&stale_link).join("slot-0/target/stale.txt"),
            b"stale",
        )
        .unwrap();
        std::fs::create_dir_all(root_a.join(&stale_other).join("slot-0/target")).unwrap();
        std::fs::write(
            root_a.join(&stale_other).join("slot-0/target/keep.txt"),
            b"keep",
        )
        .unwrap();
        std::fs::create_dir_all(root_a.join(stale_non_matching)).unwrap();
        std::fs::write(root_a.join(stale_non_matching).join("keep.txt"), b"keep").unwrap();

        let report = release_cargo_slots(&link_repo, &[root_a.clone(), root_b.clone()]);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(
            report.removed,
            vec![root_a.join(&link_key), root_b.join(&real_key)]
        );
        assert!(!root_a.join(&link_key).exists());
        assert!(!root_b.join(&real_key).exists());
        assert!(!root_a.join(&stale_link).exists());
        assert!(
            root_a
                .join(&stale_other)
                .join("slot-0/target/keep.txt")
                .is_file()
        );
        assert!(root_a.join(stale_non_matching).join("keep.txt").is_file());
        assert!(
            root_a
                .join(&other_key)
                .join("slot-0/target/keep.txt")
                .is_file()
        );
        for name in non_hex {
            assert!(root_a.join(name).join("slot-0/target/keep.txt").is_file());
        }

        let mut direct_report = CargoSlotReleaseReport::default();
        for bad in [
            "not-a-hex-key-dir",
            "0123456789ABCDEF",
            "0123456789abcde",
            "../escape",
        ] {
            release_key_dir(&root_a, bad, &mut direct_report);
        }
        assert!(direct_report.removed.is_empty());
        assert!(direct_report.errors.is_empty());
        for name in non_hex {
            assert!(root_a.join(name).join("slot-0/target/keep.txt").is_file());
        }
    }

    #[test]
    fn release_skips_key_when_any_slot_lock_is_held() {
        let tmp = TempDir::new();
        let root = tmp.0.join("root");
        let repo = tmp.0.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let key_dir = root.join(slot_key(&repo));
        std::fs::create_dir_all(key_dir.join("slot-0/target")).unwrap();
        std::fs::write(key_dir.join("slot-0/target/a.txt"), b"a").unwrap();

        let slot0 = acquire_cargo_slot_in_root(&root, &repo).unwrap();
        assert_eq!(slot0.target_dir, key_dir.join("slot-0/target"));

        let slot1 = acquire_cargo_slot_in_root(&root, &repo).unwrap();
        assert_eq!(slot1.target_dir, key_dir.join("slot-1/target"));
        std::fs::write(key_dir.join("slot-1/target/b.txt"), b"b").unwrap();

        drop(slot0);

        let report = release_cargo_slots(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert_eq!(report.skipped_busy, vec![key_dir.clone()]);
        assert!(key_dir.join("slot-0/target/a.txt").is_file());
        assert!(key_dir.join("slot-1/target/b.txt").is_file());

        drop(slot1);

        let report = release_cargo_slots_after_drop(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![key_dir.clone()]);
        assert!(!key_dir.exists());
    }

    #[test]
    fn release_is_blocked_by_holder_via_double_slash_root() {
        let tmp = TempDir::new();
        let normal_root = tmp.0.join("root");
        let double_slash_root = PathBuf::from(format!("{}//root", tmp.0.display()));
        let repo = tmp.0.join("repo");
        std::fs::create_dir_all(&normal_root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();

        let slot = acquire_cargo_slot_in_root(&double_slash_root, &repo).unwrap();
        let key_dir = normal_root.join(slot_key(&repo));
        std::fs::write(key_dir.join("slot-0/target/artifact.txt"), b"busy").unwrap();

        let report = release_cargo_slots(&repo, std::slice::from_ref(&normal_root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert_eq!(report.skipped_busy, vec![key_dir.clone()]);
        assert!(key_dir.join("slot-0/target/artifact.txt").is_file());

        drop(slot);

        let report = release_cargo_slots_after_drop(&repo, std::slice::from_ref(&normal_root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![key_dir.clone()]);
        assert!(!key_dir.exists());
    }

    #[test]
    fn release_is_blocked_by_holder_via_symlinked_ancestor() {
        let tmp = TempDir::new();
        let real_cache = tmp.0.join("real-cache");
        let real_root = real_cache.join("oh-my-setting/cargo-slots-v2");
        let link_cache = tmp.0.join("link-cache");
        let repo = tmp.0.join("repo");
        let other_repo = tmp.0.join("other-repo");
        std::fs::create_dir_all(&real_root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::os::unix::fs::symlink(&real_cache, &link_cache).unwrap();
        let ancestral_root = link_cache.join("oh-my-setting/cargo-slots-v2");

        let repo_key = slot_key(&repo);
        let other_key = slot_key(&other_repo);
        assert_ne!(repo_key, other_key);

        std::fs::create_dir_all(real_root.join(&other_key).join("slot-0/target")).unwrap();
        std::fs::write(
            real_root.join(&other_key).join("slot-0/target/keep.txt"),
            b"keep",
        )
        .unwrap();

        let slot = acquire_cargo_slot_in_root(&ancestral_root, &repo).unwrap();
        std::fs::write(
            real_root.join(&repo_key).join("slot-0/target/artifact.txt"),
            b"repo",
        )
        .unwrap();

        let report = release_cargo_slots(&repo, std::slice::from_ref(&real_root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert_eq!(report.skipped_busy, vec![real_root.join(&repo_key)]);
        assert!(
            real_root
                .join(&repo_key)
                .join("slot-0/target/artifact.txt")
                .is_file()
        );

        drop(slot);

        let slot = acquire_cargo_slot_in_root(&real_root, &repo).unwrap();
        let report = release_cargo_slots(&repo, std::slice::from_ref(&ancestral_root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert_eq!(report.skipped_busy, vec![ancestral_root.join(&repo_key)]);

        drop(slot);

        let report = release_cargo_slots_after_drop(&repo, std::slice::from_ref(&ancestral_root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![ancestral_root.join(&repo_key)]);
        assert!(!real_root.join(&repo_key).exists());
        assert!(
            real_root
                .join(&other_key)
                .join("slot-0/target/keep.txt")
                .is_file()
        );

        let broken_link = tmp.0.join("broken-cache");
        std::os::unix::fs::symlink(tmp.0.join("missing-target"), &broken_link).unwrap();
        let broken_root = broken_link.join("oh-my-setting/cargo-slots-v2");
        let report = release_cargo_slots(&repo, &[broken_root]);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
    }

    #[test]
    fn release_dedupes_two_roots_resolving_to_one_directory() {
        let tmp = TempDir::new();
        let real_cache = tmp.0.join("real-cache");
        let real_root = real_cache.join("oh-my-setting/cargo-slots-v2");
        let link_cache = tmp.0.join("link-cache");
        let double_slash_root = PathBuf::from(format!(
            "{}//oh-my-setting/cargo-slots-v2",
            real_cache.display()
        ));
        let repo = tmp.0.join("repo");
        std::fs::create_dir_all(&real_root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::os::unix::fs::symlink(&real_cache, &link_cache).unwrap();
        let ancestral_root = link_cache.join("oh-my-setting/cargo-slots-v2");

        let slot = acquire_cargo_slot_in_root(&real_root, &repo).unwrap();
        let key = slot_key(&repo);
        std::fs::write(
            real_root.join(&key).join("slot-0/target/artifact.txt"),
            b"busy",
        )
        .unwrap();

        let report = release_cargo_slots(
            &repo,
            &[
                real_root.clone(),
                ancestral_root.clone(),
                double_slash_root.clone(),
            ],
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert_eq!(report.skipped_busy, vec![real_root.join(&key)]);
        assert!(
            real_root
                .join(&key)
                .join("slot-0/target/artifact.txt")
                .is_file()
        );

        drop(slot);

        let report = release_cargo_slots_after_drop(
            &repo,
            &[real_root.clone(), ancestral_root, double_slash_root],
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![real_root.join(&key)]);
        assert!(!real_root.join(&key).exists());
    }

    #[test]
    fn release_is_blocked_by_holder_with_different_tmpdir() {
        if let Some(repo_arg) = std::env::var_os("OMS_CARGO_SLOT_TEST_HOLD_REPO") {
            let repo = PathBuf::from(repo_arg);
            let slot =
                acquire_cargo_slot(&repo, &repo, "claude").expect("child acquire_cargo_slot");
            let mut stdout = std::io::stdout().lock();
            writeln!(stdout, "OMS_CARGO_SLOT_READY").unwrap();
            stdout.flush().unwrap();
            let mut buf = Vec::new();
            let _ = std::io::stdin().lock().read_to_end(&mut buf);
            drop(slot);
            return;
        }

        let tmp = TempDir::new();
        let xdg_cache = tmp.0.join("xdg-cache");
        let child_tmp = tmp.0.join("child-tmp");
        let root = xdg_cache.join("oh-my-setting/cargo-slots-v2");
        let repo = tmp.0.join("repo");
        let other_repo = tmp.0.join("other-repo");
        std::fs::create_dir_all(&xdg_cache).unwrap();
        std::fs::create_dir_all(&child_tmp).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join("Cargo.toml"),
            "[package]\nname = \"probe\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let other_key = slot_key(&other_repo);
        std::fs::create_dir_all(root.join(&other_key).join("slot-0/target")).unwrap();
        std::fs::write(
            root.join(&other_key).join("slot-0/target/keep.txt"),
            b"keep",
        )
        .unwrap();

        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "cargo_slot::tests::release_is_blocked_by_holder_with_different_tmpdir",
                "--nocapture",
            ])
            .env("OMS_CARGO_SLOT_TEST_HOLD_REPO", &repo)
            .env("TMPDIR", &child_tmp)
            .env("XDG_CACHE_HOME", &xdg_cache)
            .env_remove("OMS_DELEGATE_ISOLATED_BUILD")
            .env_remove("OMS_CARGO_SLOT_CACHE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut child_guard = ChildGuard(Some(child));

        let stdout = child_guard.0.as_mut().unwrap().stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        let mut ready = false;
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap() > 0 {
            if line.trim() == "OMS_CARGO_SLOT_READY" {
                ready = true;
                break;
            }
            line.clear();
        }
        assert!(ready, "child failed to signal ready");

        let key_dir = root.join(slot_key(&repo));
        assert!(key_dir.join("slot-0/target").is_dir());

        let report = release_cargo_slots(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert_eq!(report.skipped_busy, vec![key_dir.clone()]);
        assert!(key_dir.join("slot-0/target").is_dir());

        let mut child = child_guard.0.take().unwrap();
        drop(child.stdin.take());
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "child exited with {:?}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );

        let report = release_cargo_slots_after_drop(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![key_dir.clone()]);
        assert!(!key_dir.exists());
        assert!(
            root.join(&other_key)
                .join("slot-0/target/keep.txt")
                .is_file()
        );
    }

    #[test]
    fn release_does_not_follow_symlink_key_or_symlink_root() {
        let tmp = TempDir::new();
        let root = tmp.0.join("root");
        let repo = tmp.0.join("repo");
        let outside = tmp.0.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();

        let key = slot_key(&repo);
        let key_link = root.join(&key);
        std::os::unix::fs::symlink(&outside, &key_link).unwrap();

        let report = release_cargo_slots(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(outside.join("keep.txt").is_file());
        assert!(
            std::fs::symlink_metadata(&key_link)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let real_root = tmp.0.join("real-root");
        let link_root = tmp.0.join("link-root");
        std::fs::create_dir_all(real_root.join(&key).join("slot-0/target")).unwrap();
        std::fs::write(real_root.join(&key).join("slot-0/target/keep.txt"), b"keep").unwrap();
        std::os::unix::fs::symlink(&real_root, &link_root).unwrap();
        let link_root_slash = PathBuf::from(format!("{}/", link_root.display()));

        let report = release_cargo_slots(&repo, &[link_root, link_root_slash]);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(
            real_root
                .join(&key)
                .join("slot-0/target/keep.txt")
                .is_file()
        );

        let slot_symlink_key = real_root.join(&key);
        std::os::unix::fs::symlink(&outside, slot_symlink_key.join("slot-1")).unwrap();
        let report = release_cargo_slots(&repo, std::slice::from_ref(&real_root));
        assert!(!report.errors.is_empty());
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(outside.join("keep.txt").is_file());

        let stale_link_name = format!(".release-{key}-12345-67890");
        let stale_link_path = root.join(&stale_link_name);
        std::os::unix::fs::symlink(&outside, &stale_link_path).unwrap();
        let report = release_cargo_slots(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(outside.join("keep.txt").is_file());
        assert!(
            std::fs::symlink_metadata(&stale_link_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn release_detaches_key_dir_before_deleting_so_concurrent_acquire_survives() {
        let tmp = TempDir::new();
        let root = tmp.0.join("root");
        let repo = tmp.0.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();

        let key = slot_key(&repo);
        let key_dir = root.join(&key);
        std::fs::create_dir_all(key_dir.join("slot-0/target")).unwrap();
        std::fs::write(key_dir.join("slot-0/target/stale.txt"), b"stale").unwrap();
        let old_key_id = DirId::from_stat(&rfs::stat(&key_dir).unwrap());

        let mut detached_seen: Option<String> = None;
        let mut concurrent_slot: Option<CargoSlot> = None;
        let report = release_cargo_slots_with_after_detach_hook(
            &repo,
            std::slice::from_ref(&root),
            |detached_name| {
                assert!(!is_slot_key_name(detached_name));
                assert!(is_detached_release_dir_for_key(detached_name, &key));
                assert_eq!(
                    DirId::from_stat(&rfs::stat(root.join(detached_name)).unwrap()),
                    old_key_id
                );
                detached_seen = Some(detached_name.to_owned());

                let slot = acquire_cargo_slot_in_root(&root, &repo)
                    .expect("concurrent acquire should get fresh key dir");
                let fresh_key_id = DirId::from_stat(&rfs::stat(&key_dir).unwrap());
                assert_ne!(fresh_key_id, old_key_id);
                assert!(!slot.target_dir.join("stale.txt").exists());
                std::fs::write(slot.target_dir.join("survives.txt"), b"fresh").unwrap();
                concurrent_slot = Some(slot);
            },
        );

        let detached_name = detached_seen.expect("after_detach hook should have run");
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![key_dir.clone()]);
        assert!(!root.join(&detached_name).exists());

        let slot = concurrent_slot.expect("concurrent slot should be held");
        assert!(slot.target_dir.is_dir());
        assert_eq!(
            std::fs::read(slot.target_dir.join("survives.txt")).unwrap(),
            b"fresh"
        );

        let busy_report = release_cargo_slots(&repo, std::slice::from_ref(&root));
        assert!(busy_report.errors.is_empty(), "{:?}", busy_report.errors);
        assert!(busy_report.removed.is_empty(), "{:?}", busy_report.removed);
        assert_eq!(busy_report.skipped_busy, vec![key_dir.clone()]);
        assert_eq!(
            std::fs::read(slot.target_dir.join("survives.txt")).unwrap(),
            b"fresh"
        );

        drop(slot);

        let report = release_cargo_slots_after_drop(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![key_dir.clone()]);
        assert!(!key_dir.exists());

        if rustix::process::geteuid().as_raw() != 0 {
            for slot in 0..CARGO_SLOTS {
                let slot_dir = key_dir.join(format!("slot-{slot}"));
                std::fs::create_dir_all(&slot_dir).unwrap();
                std::fs::write(slot_dir.join("slot.lock"), b"").unwrap();
            }
            std::fs::create_dir_all(key_dir.join("slot-0/target")).unwrap();
            std::fs::write(key_dir.join("slot-0/target/keep.txt"), b"keep").unwrap();
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).unwrap();
            let err_report = release_cargo_slots(&repo, std::slice::from_ref(&root));
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert!(!err_report.errors.is_empty());
            assert!(err_report.removed.is_empty(), "{:?}", err_report.removed);
            assert!(key_dir.join("slot-0/target/keep.txt").is_file());
        }
    }

    #[test]
    fn cargo_slot_roots_use_versioned_namespace() {
        let uid = rustix::process::geteuid().as_raw();
        let expected_codex = std::env::temp_dir().join(format!(
            "oms-cargo-slots-{CARGO_SLOT_NAMESPACE_VERSION}-{uid}/cargo-slots"
        ));
        let legacy_codex = std::env::temp_dir().join(format!("oms-cargo-slots-{uid}/cargo-slots"));
        assert_eq!(codex_slot_root(), expected_codex);

        let roots = cargo_slot_roots();
        assert!(roots.contains(&expected_codex));
        assert!(!roots.contains(&legacy_codex));
        if let Some(cache_root) = cache_slot_root() {
            assert!(cache_root.ends_with(format!(
                "oh-my-setting/cargo-slots-{CARGO_SLOT_NAMESPACE_VERSION}"
            )));
            assert!(roots.contains(&cache_root));
            assert!(
                !roots
                    .iter()
                    .any(|r| r.ends_with("oh-my-setting/cargo-slots"))
            );
        }
    }
}
