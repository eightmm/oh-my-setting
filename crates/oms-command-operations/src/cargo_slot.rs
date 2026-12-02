//! Temporary-worktree Cargo target isolation with bounded per-repository slot locks.
use rustix::fs::{self as rfs, AtFlags, FileType, FlockOperation, Mode, OFlags};
use rustix::io::Errno;
use std::collections::HashSet;
use std::ffi::{CString, OsStr, OsString};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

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

fn trim_trailing_slashes(path: &Path) -> &Path {
    let mut bytes = path.as_os_str().as_bytes();
    while bytes.len() > 1 && bytes.ends_with(b"/") {
        bytes = &bytes[..bytes.len() - 1];
    }
    Path::new(OsStr::from_bytes(bytes))
}

fn codex_slot_root() -> PathBuf {
    std::env::temp_dir().join(format!(
        "oms-cargo-slots-{}/cargo-slots",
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
    Some(cache_root.join("oh-my-setting/cargo-slots"))
}

fn slot_root(provider: &str) -> Option<PathBuf> {
    if provider == "codex" {
        Some(codex_slot_root())
    } else {
        cache_slot_root()
    }
}

/// Return the production Cargo slot root directories across providers.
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
        for key in &keys {
            release_key_dir_at(root, root_fd.as_fd(), key, &mut seen_key_dirs, &mut report);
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

fn release_key_dir_at(
    root: &Path,
    root_fd: BorrowedFd<'_>,
    key: &str,
    seen_key_dirs: &mut HashSet<DirId>,
    report: &mut CargoSlotReleaseReport,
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

    let remove_result = remove_dir_contents(key_fd.as_fd());
    drop(key_fd);
    match remove_result.and_then(|()| rfs::unlinkat(root_fd, key, AtFlags::REMOVEDIR)) {
        Ok(()) => report.removed.push(key_dir),
        Err(Errno::NOENT) => {}
        Err(e) => report
            .errors
            .push(format!("remove {}: {e}", key_dir.display())),
    }
    drop(guards);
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

        let report = release_cargo_slots(&link_repo, &[root_a.clone(), root_b.clone()]);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(
            report.removed,
            vec![root_a.join(&link_key), root_b.join(&real_key)]
        );
        assert!(!root_a.join(&link_key).exists());
        assert!(!root_b.join(&real_key).exists());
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
        let real_root = real_cache.join("oh-my-setting/cargo-slots");
        let link_cache = tmp.0.join("link-cache");
        let repo = tmp.0.join("repo");
        let other_repo = tmp.0.join("other-repo");
        std::fs::create_dir_all(&real_root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::os::unix::fs::symlink(&real_cache, &link_cache).unwrap();
        let ancestral_root = link_cache.join("oh-my-setting/cargo-slots");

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
        let broken_root = broken_link.join("oh-my-setting/cargo-slots");
        let report = release_cargo_slots(&repo, &[broken_root]);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
    }

    #[test]
    fn release_dedupes_two_roots_resolving_to_one_directory() {
        let tmp = TempDir::new();
        let real_cache = tmp.0.join("real-cache");
        let real_root = real_cache.join("oh-my-setting/cargo-slots");
        let link_cache = tmp.0.join("link-cache");
        let double_slash_root = PathBuf::from(format!(
            "{}//oh-my-setting/cargo-slots",
            real_cache.display()
        ));
        let repo = tmp.0.join("repo");
        std::fs::create_dir_all(&real_root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::os::unix::fs::symlink(&real_cache, &link_cache).unwrap();
        let ancestral_root = link_cache.join("oh-my-setting/cargo-slots");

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
        let root = xdg_cache.join("oh-my-setting/cargo-slots");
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
    }
}
