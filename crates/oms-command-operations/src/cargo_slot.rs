//! Temporary-worktree Cargo target isolation with bounded per-repository slot locks.
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

pub struct CargoSlot {
    _guard: oms_lock::Guard,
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

pub fn acquire_cargo_slot(repo: &Path, tree: &Path, provider: &str) -> Option<CargoSlot> {
    if !(is_cargo_repo(repo) || is_cargo_repo(tree)) || cargo_slot_opted_out() {
        return None;
    }
    let base = slot_root(provider)?.join(slot_key(repo));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(&base).ok()?;
    let mut settings = oms_lock::Settings::from_env().ok()?;
    settings.cwd = repo.to_owned();
    for slot in 0..CARGO_SLOTS {
        let slot_dir = base.join(format!("slot-{slot}"));
        let _ = builder.create(&slot_dir);
        let lock = oms_lock::Lock::for_file(&slot_dir.join("slot.lock"), settings.clone()).ok()?;
        if let Ok(guard) = lock.try_acquire() {
            let target_dir = slot_dir.join("target");
            if builder.create(&target_dir).is_ok() {
                return Some(CargoSlot {
                    _guard: guard,
                    target_dir,
                });
            }
        }
    }
    None
}

/// Release Cargo slot key directories for a repository path across the provided roots.
pub fn release_cargo_slots(repo: &Path, roots: &[PathBuf]) -> CargoSlotReleaseReport {
    let mut report = CargoSlotReleaseReport::default();
    let mut candidates = vec![(slot_key(repo), repo.to_owned())];
    if let Ok(canonical) = std::fs::canonicalize(repo)
        && canonical != repo
    {
        let canonical_key = slot_key(&canonical);
        if !candidates.iter().any(|(key, _)| key == &canonical_key) {
            candidates.push((canonical_key, canonical));
        }
    }
    let mut seen_roots = Vec::with_capacity(roots.len());
    for root in roots {
        let Some(canonical_root) = resolve_slot_root(root, &mut report) else {
            continue;
        };
        if seen_roots.iter().any(|seen| seen == &canonical_root) {
            continue;
        }
        seen_roots.push(canonical_root.clone());
        let raw_root = raw_root_for_lock(root, &canonical_root);
        for (key, candidate_repo) in &candidates {
            release_canonical_key_dir(&canonical_root, raw_root, key, candidate_repo, &mut report);
        }
    }
    report
}

fn is_real_dir(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(!meta.file_type().is_symlink() && meta.file_type().is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn resolve_slot_root(root: &Path, report: &mut CargoSlotReleaseReport) -> Option<PathBuf> {
    if root.as_os_str().is_empty() {
        return None;
    }
    match is_real_dir(root) {
        Ok(true) => {}
        Ok(false) => return None,
        Err(e) => {
            report.errors.push(format!("stat {}: {e}", root.display()));
            return None;
        }
    }
    let Ok(canonical) = std::fs::canonicalize(root) else {
        return None;
    };
    match is_real_dir(&canonical) {
        Ok(true) => Some(canonical),
        Ok(false) => None,
        Err(e) => {
            report
                .errors
                .push(format!("stat {}: {e}", canonical.display()));
            None
        }
    }
}

fn raw_root_for_lock<'a>(root: &'a Path, canonical_root: &Path) -> Option<&'a Path> {
    (root.is_absolute()
        && root != canonical_root
        && !root
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir)))
    .then_some(root)
}

fn try_acquire_slot_lock(
    slot_lock: &Path,
    key_dir: &Path,
    settings: oms_lock::Settings,
    guards: &mut Vec<oms_lock::Guard>,
    report: &mut CargoSlotReleaseReport,
) -> bool {
    let lock = match oms_lock::Lock::for_file(slot_lock, settings) {
        Ok(lock) => lock,
        Err(e) => {
            report
                .errors
                .push(format!("lock {}: {e}", slot_lock.display()));
            return false;
        }
    };
    match lock.try_acquire() {
        Ok(guard) => {
            guards.push(guard);
            true
        }
        Err(oms_lock::Error::Busy) => {
            report.skipped_busy.push(key_dir.to_owned());
            false
        }
        Err(e) => {
            report
                .errors
                .push(format!("try_acquire {}: {e}", slot_lock.display()));
            false
        }
    }
}

#[cfg(test)]
fn release_key_dir(root: &Path, key: &str, repo: &Path, report: &mut CargoSlotReleaseReport) {
    if !is_slot_key_name(key) || root.as_os_str().is_empty() {
        return;
    }
    let Some(canonical_root) = resolve_slot_root(root, report) else {
        return;
    };
    release_canonical_key_dir(
        &canonical_root,
        raw_root_for_lock(root, &canonical_root),
        key,
        repo,
        report,
    );
}

fn release_canonical_key_dir(
    canonical_root: &Path,
    raw_root: Option<&Path>,
    key: &str,
    repo: &Path,
    report: &mut CargoSlotReleaseReport,
) {
    if !is_slot_key_name(key) || canonical_root.as_os_str().is_empty() {
        return;
    }
    let key_dir = canonical_root.join(key);
    if key_dir.parent() != Some(canonical_root) || key_dir.file_name() != Some(OsStr::new(key)) {
        return;
    }
    match is_real_dir(&key_dir) {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => {
            report
                .errors
                .push(format!("stat {}: {e}", key_dir.display()));
            return;
        }
    }

    let mut settings = match oms_lock::Settings::from_env() {
        Ok(settings) => settings,
        Err(e) => {
            report
                .errors
                .push(format!("lock settings for {}: {e}", key_dir.display()));
            return;
        }
    };
    if repo.is_absolute() {
        settings.cwd = repo.to_owned();
    }

    let mut builder = std::fs::DirBuilder::new();
    builder.mode(0o700);
    let mut guards = Vec::with_capacity(if raw_root.is_some() {
        CARGO_SLOTS * 2
    } else {
        CARGO_SLOTS
    });

    for slot in 0..CARGO_SLOTS {
        let slot_name = format!("slot-{slot}");
        let slot_dir = key_dir.join(&slot_name);
        match builder.create(&slot_dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                report
                    .errors
                    .push(format!("create {}: {e}", slot_dir.display()));
                return;
            }
        }
        if !try_acquire_slot_lock(
            &slot_dir.join("slot.lock"),
            &key_dir,
            settings.clone(),
            &mut guards,
            report,
        ) {
            return;
        }
        if let Some(raw_root) = raw_root {
            let raw_lock = raw_root.join(key).join(&slot_name).join("slot.lock");
            if !try_acquire_slot_lock(&raw_lock, &key_dir, settings.clone(), &mut guards, report) {
                return;
            }
        }
    }

    match is_real_dir(&key_dir) {
        Ok(true) => {}
        Ok(false) => return,
        Err(e) => {
            report
                .errors
                .push(format!("stat {}: {e}", key_dir.display()));
            return;
        }
    }
    match std::fs::remove_dir_all(&key_dir) {
        Ok(()) => report.removed.push(key_dir),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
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
            release_key_dir(&root_a, bad, &link_repo, &mut direct_report);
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
        std::fs::create_dir_all(key_dir.join("slot-1/target")).unwrap();
        std::fs::write(key_dir.join("slot-0/target/a.txt"), b"a").unwrap();
        std::fs::write(key_dir.join("slot-1/target/b.txt"), b"b").unwrap();

        let mut settings = oms_lock::Settings::from_env().unwrap();
        settings.cwd = repo.clone();
        let lock = oms_lock::Lock::for_file(&key_dir.join("slot-1/slot.lock"), settings).unwrap();
        let guard = lock.try_acquire().unwrap();

        let report = release_cargo_slots(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert_eq!(report.skipped_busy, vec![key_dir.clone()]);
        assert!(key_dir.join("slot-0/target/a.txt").is_file());
        assert!(key_dir.join("slot-1/target/b.txt").is_file());

        drop(guard);

        let report = release_cargo_slots(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![key_dir.clone()]);
        assert!(!key_dir.exists());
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

        let report = release_cargo_slots(&repo, std::slice::from_ref(&link_root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(
            real_root
                .join(&key)
                .join("slot-0/target/keep.txt")
                .is_file()
        );
    }

    #[test]
    fn release_skips_key_when_unlisted_slot_lock_is_held() {
        let tmp = TempDir::new();
        let root = tmp.0.join("root");
        let repo = tmp.0.join("repo");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let key_dir = root.join(slot_key(&repo));
        std::fs::create_dir_all(key_dir.join("slot-0/target")).unwrap();
        std::fs::write(key_dir.join("slot-0/target/a.txt"), b"a").unwrap();
        assert!(!key_dir.join("slot-1").exists());

        let mut settings = oms_lock::Settings::from_env().unwrap();
        settings.cwd = repo.clone();
        let lock = oms_lock::Lock::for_file(&key_dir.join("slot-1/slot.lock"), settings).unwrap();
        let guard = lock.try_acquire().unwrap();

        let report = release_cargo_slots(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert_eq!(report.skipped_busy, vec![key_dir.clone()]);
        assert!(key_dir.join("slot-0/target/a.txt").is_file());

        drop(guard);

        let report = release_cargo_slots(&repo, std::slice::from_ref(&root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![key_dir.clone()]);
        assert!(!key_dir.exists());
    }

    #[test]
    fn release_resolves_symlinked_ancestor_root_and_preserves_siblings() {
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

        std::fs::create_dir_all(real_root.join(&repo_key).join("slot-0/target")).unwrap();
        std::fs::write(
            real_root.join(&repo_key).join("slot-0/target/artifact.txt"),
            b"repo",
        )
        .unwrap();
        std::fs::create_dir_all(real_root.join(&other_key).join("slot-0/target")).unwrap();
        std::fs::write(
            real_root.join(&other_key).join("slot-0/target/keep.txt"),
            b"keep",
        )
        .unwrap();

        let mut settings = oms_lock::Settings::from_env().unwrap();
        settings.cwd = repo.clone();
        let raw_lock_target = ancestral_root.join(&repo_key).join("slot-1/slot.lock");
        let lock = oms_lock::Lock::for_file(&raw_lock_target, settings).unwrap();
        let guard = lock.try_acquire().unwrap();

        let report = release_cargo_slots(&repo, std::slice::from_ref(&ancestral_root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert_eq!(report.skipped_busy, vec![real_root.join(&repo_key)]);
        assert!(
            real_root
                .join(&repo_key)
                .join("slot-0/target/artifact.txt")
                .is_file()
        );

        drop(guard);

        let report = release_cargo_slots(&repo, std::slice::from_ref(&ancestral_root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
        assert_eq!(report.removed, vec![real_root.join(&repo_key)]);
        assert!(!real_root.join(&repo_key).exists());
        assert!(
            real_root
                .join(&other_key)
                .join("slot-0/target/keep.txt")
                .is_file()
        );

        let outside = tmp.0.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();
        let key_link = real_root.join(&repo_key);
        std::os::unix::fs::symlink(&outside, &key_link).unwrap();

        let report = release_cargo_slots(&repo, std::slice::from_ref(&ancestral_root));
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(outside.join("keep.txt").is_file());
        assert!(
            std::fs::symlink_metadata(&key_link)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let broken_link = tmp.0.join("broken-cache");
        std::os::unix::fs::symlink(tmp.0.join("missing-target"), &broken_link).unwrap();
        let broken_root = broken_link.join("oh-my-setting/cargo-slots");
        let report = release_cargo_slots(&repo, &[broken_root]);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.removed.is_empty(), "{:?}", report.removed);
        assert!(report.skipped_busy.is_empty(), "{:?}", report.skipped_busy);
    }
}
