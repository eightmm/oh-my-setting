#![forbid(unsafe_code)]
//! Mixed-transition file locks. See the crate README before selecting an authority.
//! No signal handlers, shell helpers, environment changes or public writer cutover.

#[cfg(not(unix))]
compile_error!("oms-lock supports Unix hosts only");

mod identity;
mod paths;
mod protocol;

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub use protocol::Guard;

/// Explicit selection must match every other writer of the same state domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Like Bash: executable flock on PATH, unless OMS_LOCK_FORCE_MKDIR is 1.
    LegacyAuto,
    Flock,
    Mkdir,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub mode: Mode,
    pub timeout: Duration,
    pub poll_max: Duration,
    pub lock_dir: Option<PathBuf>,
    pub home: PathBuf,
    pub temp_dir: PathBuf,
    pub cwd: PathBuf,
    pub search_path: OsString,
    pub force_mkdir: bool,
}

impl Settings {
    /// Snapshot ambient settings; never changes process globals.
    pub fn from_env() -> Result<Self, Error> {
        let get = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let (timeout, poll_max) = timing_from_env();
        Ok(Self {
            mode: Mode::LegacyAuto,
            timeout,
            poll_max,
            lock_dir: get("OMS_LOCK_DIR").map(PathBuf::from),
            home: get("HOME")
                .map(PathBuf::from)
                .ok_or(Error::InvalidSettings)?,
            temp_dir: get("TMPDIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/tmp")),
            cwd: std::env::current_dir().map_err(|_| Error::Io)?,
            search_path: get("PATH").unwrap_or_default(),
            force_mkdir: get("OMS_LOCK_FORCE_MKDIR").as_deref() == Some(OsStr::new("1")),
        })
    }

    fn selected_mode(&self) -> Mode {
        match self.mode {
            Mode::LegacyAuto if !self.force_mkdir && paths::flock_available(self) => Mode::Flock,
            Mode::LegacyAuto => Mode::Mkdir,
            other => other,
        }
    }

    fn validate(&self) -> Result<(), Error> {
        if self.timeout.is_zero()
            || self.poll_max.is_zero()
            || !self.home.is_absolute()
            || !self.temp_dir.is_absolute()
            || !self.cwd.is_absolute()
        {
            return Err(Error::InvalidSettings);
        }
        Ok(())
    }
}

/// OMS_LOCK_TIMEOUT and OMS_POLL_MAX_SECONDS with the legacy defaults.
fn timing_from_env() -> (Duration, Duration) {
    let seconds = |name: &str, default| {
        Duration::from_secs(legacy_seconds(std::env::var_os(name).as_deref(), default))
    };
    (
        seconds("OMS_LOCK_TIMEOUT", 300),
        seconds("OMS_POLL_MAX_SECONDS", 10),
    )
}

/// Shell unsigned-decimal seconds; empty, zero, malformed or overflow uses default.
pub fn legacy_seconds(raw: Option<&OsStr>, default: u64) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    raw.and_then(|s| {
        let b = s.as_bytes();
        if b.is_empty() || !b.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(b)
            .ok()?
            .parse::<u64>()
            .ok()
            .filter(|v| *v > 0)
    })
    .unwrap_or(default)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidTarget,
    InvalidSettings,
    /// Deadline or nonblocking contention. Map to shell status 75.
    Busy,
    Cancelled,
    Unsafe,
    Changed,
    Io,
    UnsupportedIdentity,
}
impl Error {
    pub fn exit_code(self) -> i32 {
        match self {
            Self::InvalidTarget | Self::InvalidSettings => 2,
            _ => 75,
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "file lock: {self:?}")
    }
}
impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Held,
    Free,
    Unknown,
}
impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Held => "held",
            Self::Free => "free",
            Self::Unknown => "unknown",
        }
    }
}

/// Shared cancellation flag. Cancellation never releases someone else's guard.
#[derive(Debug, Default)]
pub struct Cancellation(AtomicBool);
impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Immutable derivation only; fresh descriptors and permission checks per operation.
#[derive(Debug, Clone)]
pub struct Lock {
    path: PathBuf,
    anchor: Option<PathBuf>,
    mode: Mode,
    settings: Settings,
}
impl Lock {
    /// Exact Bash spelling/cksum authority, including raw Unix bytes.
    /// This does not canonicalize the state leaf: Bash does not do so either.
    pub fn for_file(target: &Path, settings: Settings) -> Result<Self, Error> {
        settings.validate()?;
        let path = paths::derive(target, &settings)?;
        Self::at_path(path, settings)
    }

    /// Low-level authority for a caller that already derives the canonical path.
    /// Runtime Python uses a different runtime-SHA256 name and always Mkdir.
    pub fn at_path(path: PathBuf, settings: Settings) -> Result<Self, Error> {
        settings.validate()?;
        if !path.is_absolute() || path.file_name().is_none() || path.as_os_str().is_empty() {
            return Err(Error::InvalidTarget);
        }
        paths::validate_path(&path)?;
        Ok(Self {
            path,
            anchor: None,
            mode: settings.selected_mode(),
            settings,
        })
    }

    /// Repository-anchored lock: allows canonical path resolution only down to
    /// `anchor`, then walks every component of `relative` without following symlinks.
    pub fn in_root(anchor: PathBuf, relative: &Path, settings: Settings) -> Result<Self, Error> {
        settings.validate()?;
        if !anchor.is_absolute()
            || anchor.as_os_str().is_empty()
            || relative.is_absolute()
            || relative.as_os_str().is_empty()
            || relative.file_name().is_none()
            || relative.as_os_str().as_bytes().contains(&0)
            || !relative
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
        {
            return Err(Error::InvalidTarget);
        }
        paths::validate_path(&anchor)?;
        let path = anchor.join(relative);
        paths::validate_path(&path)?;
        Ok(Self {
            path,
            anchor: Some(anchor),
            mode: settings.selected_mode(),
            settings,
        })
    }

    /// Store-owned lock at `<canonical store_dir>/.oms-locks/<key>`.
    ///
    /// Identity comes only from the physical store directory (`pwd -P`
    /// semantics via `std::fs::canonicalize`), the key and the caller-pinned
    /// protocol. `OMS_LOCK_DIR`, HOME, TMPDIR, PATH, `OMS_LOCK_FORCE_MKDIR` and
    /// the working directory are ignored: any of them can differ between launch
    /// environments (shells, MCP servers, gates, delegated children), and if they
    /// took part in identity two writers of one store could compute different
    /// lock paths and both enter. Only `OMS_LOCK_TIMEOUT` and
    /// `OMS_POLL_MAX_SECONDS` are read, for waiting, never for identity.
    ///
    /// `store_dir` must be absolute and come from the same derivation the store
    /// uses for its data. It is canonicalized once, at construction, and the lock
    /// keeps only that physical path: symlink and `..` aliases of one directory
    /// resolve to one lock. When `store_dir` does not exist yet, its nearest
    /// existing ancestor is canonicalized and the missing components are appended
    /// lexically (`..` there is refused, and so is a dangling symlink at or above
    /// the store, whose spelling would not converge); acquisition creates them and
    /// `.oms-locks` with mode 0700 without following symlinks. Construction and
    /// `probe` never create anything.
    ///
    /// Accepted residuals: a same-uid actor that retargets a symlink in
    /// `store_dir` after construction leaves this lock guarding the old physical
    /// store while the caller's spelling names a new one, undetected. A group
    /// member with write access to a group-writable store directory can rename
    /// `.oms-locks` away under a live holder and admit a second holder.
    ///
    /// `key` is one path component: non-empty, no `/` or NUL, not `.` or `..`,
    /// not ending in `.reclaim-queue` and not containing `.stale.`, because mkdir
    /// recovery derives those sibling names from another key.
    /// `mode` must be `Flock` or `Mkdir` and identical for every writer of the
    /// store; `LegacyAuto` is refused because it consults PATH.
    pub fn for_store(store_dir: &Path, key: &str, mode: Mode) -> Result<Self, Error> {
        if mode == Mode::LegacyAuto {
            return Err(Error::InvalidSettings);
        }
        if key.is_empty()
            || key == "."
            || key == ".."
            || key.contains(['/', '\0'])
            || key.ends_with(protocol::RECLAIM_QUEUE)
            || key.contains(protocol::STALE_INFIX)
        {
            return Err(Error::InvalidTarget);
        }
        if !store_dir.is_absolute() || store_dir.as_os_str().as_bytes().contains(&0) {
            return Err(Error::InvalidTarget);
        }
        let mut existing = store_dir;
        let mut missing = Vec::new();
        let mut retries = 0;
        let anchor = loop {
            match std::fs::canonicalize(existing) {
                Ok(physical) => break physical,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let (Some(Component::Normal(name)), Some(parent)) =
                        (existing.components().next_back(), existing.parent())
                    else {
                        return Err(Error::InvalidTarget);
                    };
                    // lstat the bare name: a trailing `/` or `/.` would follow a dangling link.
                    match std::fs::symlink_metadata(parent.join(name)) {
                        Ok(m) if m.file_type().is_symlink() => return Err(Error::Unsafe),
                        // Created concurrently by another writer: resolve again.
                        Ok(_) if retries < 3 => {
                            retries += 1;
                            continue;
                        }
                        Ok(_) => return Err(Error::Changed),
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(_) => return Err(Error::Io),
                    }
                    missing.push(name);
                    existing = parent;
                }
                Err(_) => return Err(Error::Io),
            }
        };
        let relative: PathBuf = missing
            .into_iter()
            .rev()
            .chain([OsStr::new(".oms-locks"), OsStr::new(key)])
            .collect();
        let (timeout, poll_max) = timing_from_env();
        let root = PathBuf::from("/");
        let settings = Settings {
            mode,
            timeout,
            poll_max,
            lock_dir: None,
            home: root.clone(),
            temp_dir: root.clone(),
            cwd: root,
            search_path: OsString::new(),
            force_mkdir: false,
        };
        Self::in_root(anchor, &relative, settings)
    }

    pub(crate) fn anchor(&self) -> Option<&Path> {
        self.anchor.as_deref()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
    /// Nonmutating: does not create directories, acquire flock, or reclaim.
    pub fn probe(&self) -> Status {
        protocol::probe(self).unwrap_or(Status::Unknown)
    }
    pub fn try_acquire(&self) -> Result<Guard, Error> {
        protocol::acquire(self, None, true)
    }
    pub fn acquire(&self, cancellation: Option<&Cancellation>) -> Result<Guard, Error> {
        self.acquire_with_cancel(|| cancellation.is_some_and(Cancellation::is_cancelled))
    }
    /// Borrows caller cancellation state for acquisition only; no watcher is spawned.
    /// The predicate must be quick and remain true once cancellation is requested.
    /// It uses the same checkpoints and deadline as `acquire`, and cannot release a guard.
    pub fn acquire_with_cancel(&self, cancelled: impl Fn() -> bool + Sync) -> Result<Guard, Error> {
        protocol::acquire(self, Some(&cancelled), false)
    }
    /// Callback status is preserved; panic unwinding drops the guard.
    pub fn with_lock<T>(
        &self,
        cancellation: Option<&Cancellation>,
        action: impl FnOnce(&Guard) -> T,
    ) -> Result<T, Error> {
        let guard = self.acquire(cancellation)?;
        Ok(action(&guard))
    }
}

fn sleep_interval(elapsed: Duration, remaining: Duration, max: Duration) -> Duration {
    let seconds = match elapsed.as_secs() {
        0..=4 => 1,
        5..=29 => 2,
        30..=119 => 5,
        _ => 10,
    };
    Duration::from_secs(seconds).min(remaining).min(max)
}

fn wait_until(end: Instant, cancellation: Option<&(dyn Fn() -> bool + Sync)>) -> Result<(), Error> {
    loop {
        if cancellation.is_some_and(|cancelled| cancelled()) {
            return Err(Error::Cancelled);
        }
        let Some(left) = end.checked_duration_since(Instant::now()) else {
            return Ok(());
        };
        // Wake for cancellation only; no filesystem or process polling here.
        std::thread::sleep(left.min(Duration::from_millis(50)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_backoff_boundaries() {
        let remaining = Duration::from_secs(300);
        let maximum = Duration::from_secs(10);
        for (elapsed, expected) in [
            (0, 1),
            (4, 1),
            (5, 2),
            (29, 2),
            (30, 5),
            (119, 5),
            (120, 10),
        ] {
            assert_eq!(
                sleep_interval(Duration::from_secs(elapsed), remaining, maximum),
                Duration::from_secs(expected)
            );
        }
        assert_eq!(
            sleep_interval(remaining, Duration::ZERO, maximum),
            Duration::ZERO
        );
        assert_eq!(
            sleep_interval(remaining, Duration::from_secs(2), maximum),
            Duration::from_secs(2)
        );
        assert_eq!(
            sleep_interval(remaining, remaining, Duration::from_secs(1)),
            Duration::from_secs(1)
        );
        assert_eq!(paths::cksum(b"abc"), "1219131554-3");
        assert_eq!(paths::cksum(b""), "4294967295-0");
    }
}
