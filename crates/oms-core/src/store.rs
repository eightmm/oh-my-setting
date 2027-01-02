//! One directory per run: `run.json` (atomic), `events.jsonl` (appended),
//! `result.md`, `transcript.txt` and `change.patch`. Files are private to the user.
use crate::{
    process,
    types::{
        Action, Failure, FailureKind, Happened, ProcessId, Result, RunRecord, RunStatus, TaskEvent,
        Verdict,
    },
};
use std::{
    fs,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

/// How long ago a file was last written; none when nobody can tell.
pub(crate) fn age(entry: &fs::DirEntry) -> Option<std::time::Duration> {
    entry
        .metadata()
        .and_then(|m| m.modified())
        .ok()?
        .elapsed()
        .ok()
}

const MAX_TRANSCRIPT: u64 = 4 * 1024 * 1024;
pub(crate) const REVIEW_BYTES: usize = 32 << 20;
pub(crate) const REVIEW_FILES: usize = 100_000;
/// A command says what matters at its end, so its log keeps the first part and
/// then two files that take turns as the last part.
const JOB_TAIL: u64 = 512 * 1024;
/// The most bytes of output in one answer.
pub const PAGE: u64 = 64 * 1024;
/// As much as a model gets at once.
pub const PART: u64 = 24_000;
const CUT: &str = "[… the middle of this output was not kept …]\n";
/// Size of an event log beyond which activity and instructions are left out;
/// status and recovery have this much more, as a stuck loop may not starve them.
const EVENTS: u64 = 256 * 1024;
const EVENTS_RESERVE: u64 = 64 * 1024;

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    next_review: Arc<Mutex<Option<ReviewPage>>>,
}

/// A file's identity and last inode change, even if size and mtime were restored.
pub(crate) fn stamp(m: &fs::Metadata) -> (u64, u64, i64, i64) {
    (m.dev(), m.ino(), m.ctime(), m.ctime_nsec())
}

/// One cursor, not a file index. Never hold the mutex during I/O.
struct ReviewPage {
    id: String,
    page: usize,
    stamp: (u64, u64, i64, i64),
    size: u64,
    offset: u64,
}

/// Remove the marker while still holding its lock. A crashed process leaves
/// only an unlocked, empty file which the next matching request can reuse.
pub(crate) struct RequestClaim {
    path: PathBuf,
    _lock: fs::File,
}

impl Drop for RequestClaim {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    Ok(())
}

/// Replaces a file of this user alone. Readers see the old or the new one, never a part.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    replace(path, bytes, true)
}

/// As `write_atomic`, and on disk before it returns only when `sync`.
fn replace(path: &Path, bytes: &[u8], sync: bool) -> Result<()> {
    static SERIAL: AtomicU32 = AtomicU32::new(0);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("tmp-{}-{serial}", std::process::id()));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            if sync { f.sync_data() } else { Ok(()) }
        })
        .and_then(|()| fs::rename(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    Ok(written?)
}

fn newest_order(a: &RunRecord, b: &RunRecord) -> std::cmp::Ordering {
    (b.created_at, &b.id).cmp(&(a.created_at, &a.id))
}

pub(crate) fn newest_first(runs: &mut [RunRecord]) {
    runs.sort_unstable_by(newest_order);
}

pub fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

// A misplaced but well-formed record must not redirect recovery, retention
// or a result lookup. Never quote identifiers taken from damaged contents.
fn record_identity(id: &str, run: &RunRecord) -> Result<()> {
    if run.id != id || run.remote.as_ref().is_some_and(|r| r.id != id) {
        return Err(Failure::invalid("it is of another run"));
    }
    Ok(())
}

fn parse_record(id: &str, text: &[u8]) -> Result<RunRecord> {
    let mut run: RunRecord = serde_json::from_slice(text)
        .map_err(|e| Failure::new(FailureKind::Unknown, format!("run {id}: {e}")))?;
    record_identity(id, &run)?;
    // Older records kept the sandbox refusal but lost the command.
    if run.verified.is_none()
        && run.pending_verify.is_none()
        && run
            .route
            .iter()
            .any(|note| note.starts_with("verify did not run: "))
    {
        run.pending_verify = Some(crate::scrub::MARK.into());
    }
    Ok(run)
}

/// What says whether a run needs recovery, also in a record of a later version that this
/// one cannot read as a whole.
#[derive(serde::Deserialize)]
struct Gist {
    action: serde_json::Value,
    status: RunStatus,
    owner: Option<ProcessId>,
}

/// Whether the owner of a live run died. A remote job has no owner here: it runs there.
fn lost(remote: bool, status: RunStatus, owner: Option<&ProcessId>) -> bool {
    status.is_live() && !remote && !owner.is_some_and(process::is_alive)
}

impl Store {
    pub fn open(state: &Path) -> Result<Self> {
        for dir in [
            "runs",
            "worktrees",
            "slots",
            "history",
            "cache",
            "machines",
            "remote",
            "memory",
            "groups",
            "schedules",
            "board",
        ] {
            private_dir(&state.join(dir))?;
        }
        Ok(Self {
            root: state.into(),
            next_review: Arc::default(),
        })
    }

    /// Sortable by creation time and unique across processes.
    pub fn new_id(&self) -> Result<String> {
        Self::allocate('r', |id| self.dir(id))
    }

    #[cfg(test)]
    pub(crate) fn make_dir(&self, id: &str) -> Result<()> {
        if !plain_id(id) {
            return Err(Failure::invalid(format!("not a run id: `{id}`")));
        }
        private_dir(&self.dir(id))
    }
    pub fn dir(&self, id: &str) -> PathBuf {
        self.root.join("runs").join(id)
    }

    /// Like `new_id`, for a group of runs.
    pub fn new_group_id(&self) -> Result<String> {
        Self::allocate('g', |id| self.group_dir(id))
    }

    fn allocate(prefix: char, dir: impl Fn(&str) -> PathBuf) -> Result<String> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_micros());
        for serial in 0..1000u32 {
            let id = format!(
                "{prefix}{nanos:x}{:03x}",
                (std::process::id() + serial) & 0xfff
            );
            match fs::DirBuilder::new().mode(0o700).create(dir(&id)) {
                Ok(()) => return Ok(id),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(Failure::new(
            FailureKind::Unknown,
            "1000 consecutive ID collisions",
        ))
    }
    pub fn group_dir(&self, id: &str) -> PathBuf {
        self.root.join("groups").join(id)
    }
    /// The record of a group, if `id` names one.
    pub fn group_file(&self, id: &str) -> Result<PathBuf> {
        let dir = self.group_dir(id);
        let plain = id.starts_with('g') && plain_id(id);
        if plain && dir.is_dir() {
            Ok(dir.join("group.json"))
        } else {
            Err(Failure::invalid(format!("unknown group `{id}`")))
        }
    }
    /// An exclusive driver survives until the final save attempt. Older groups
    /// have no lock file; waiters still use the recorded owner for those.
    pub(crate) fn group_driven(&self, id: &str) -> Result<Option<bool>> {
        if !id.starts_with('g') || !plain_id(id) {
            return Err(Failure::invalid("invalid group id"));
        }
        let driver = match fs::File::open(self.group_dir(id).join("driver.lock")) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        match driver.try_lock_shared() {
            Ok(()) => Ok(Some(false)),
            Err(fs::TryLockError::WouldBlock) => Ok(Some(true)),
            Err(fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// Never discard parts when storage cannot tell us if the driver is live.
    fn keep_group(&self, id: &str) -> bool {
        match self.group_driven(id) {
            Ok(Some(live)) => live,
            Err(_) => true,
            // A pre-upgrade core can still be combining a group with no lock.
            // A missing record, unlike an unreadable one, may already be pruned.
            Ok(None) => match fs::read(self.group_dir(id).join("group.json")) {
                Ok(text) => serde_json::from_slice::<crate::runs::Group>(&text)
                    .map_or(true, |group| group.id != id || group.owner_live()),
                Err(e) => e.kind() != std::io::ErrorKind::NotFound,
            },
        }
    }

    /// Keeps the groups made last, as `prune` keeps runs.
    pub fn prune_groups(&self, keep: usize) {
        let Ok(dirs) = fs::read_dir(self.root.join("groups")) else {
            return;
        };
        let mut ids: Vec<_> = dirs
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        if ids.len() <= keep {
            return;
        }
        let Ok(pending) = crate::delivery::protected(self) else {
            return;
        };
        for id in ids.iter().skip(keep) {
            if pending.contains(id) {
                continue;
            }
            // Between allocation and the first save there may not be a lock yet.
            if !self.group_dir(id).join("group.json").is_file() || self.keep_group(id) {
                continue;
            }
            let _ = fs::remove_dir_all(self.group_dir(id));
        }
    }
    pub fn worktree(&self, id: &str) -> PathBuf {
        self.root.join("worktrees").join(id)
    }
    pub fn patch(&self, id: &str) -> PathBuf {
        self.dir(id).join("change.patch")
    }

    fn checked(&self, id: &str) -> Result<PathBuf> {
        let dir = self.dir(id);
        if plain_id(id) && dir.is_dir() {
            Ok(dir)
        } else {
            Err(Failure::invalid(format!("unknown run `{id}`")))
        }
    }

    /// A retained patch may outlive the group that owns it. Lock the directory
    /// because run.json can be atomically replaced while its patch is in use.
    pub(crate) fn pin_run(&self, id: &str) -> Result<fs::File> {
        let dir = fs::File::open(self.checked(id)?)?;
        dir.try_lock_shared().map_err(std::io::Error::from)?;
        Ok(dir)
    }

    pub fn save(&self, run: &RunRecord) -> Result<()> {
        self.put_record(run, true)
    }
    /// `sync` is false for what a crash may lose, such as the latest activity.
    pub(crate) fn put_record(&self, run: &RunRecord, sync: bool) -> Result<()> {
        Self::write_record(&self.dir(&run.id), run, sync)
    }
    pub(crate) fn write_record(dir: &Path, run: &RunRecord, sync: bool) -> Result<()> {
        let text = serde_json::to_vec_pretty(run)
            .map_err(|e| Failure::new(FailureKind::Unknown, e.to_string()))?;
        replace(&dir.join("run.json"), &text, sync)
    }
    pub fn load(&self, id: &str) -> Result<RunRecord> {
        parse_record(id, &fs::read(self.checked(id)?.join("run.json"))?)
    }
    /// Only a missing run directory means the record is gone. A read failure alone
    /// says nothing about whether the run is still at work.
    pub fn known(&self, id: &str) -> Result<Option<RunRecord>> {
        match self.load(id) {
            Err(_) if plain_id(id) && !self.dir(id).try_exists()? => Ok(None),
            found => found.map(Some),
        }
    }
    pub fn put(&self, id: &str, name: &str, text: &str) -> Result<()> {
        write_atomic(&self.dir(id).join(name), text.as_bytes())
    }
    pub fn result(&self, id: &str) -> Result<String> {
        match fs::read_to_string(self.checked(id)?.join("result.md")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            other => Ok(other?),
        }
    }

    /// Review inventory as it was at run start. Read at most 100 complete
    /// lines, even if the original worktree or branch no longer exists.
    pub fn review_files(&self, id: &str, page: usize) -> Result<(String, Option<usize>)> {
        use rustix::fs::{Mode, OFlags};
        use std::io::{BufRead, BufReader};
        const PER_PAGE: usize = 100;
        const PAGES: usize = REVIEW_FILES / PER_PAGE;
        if !(1..=PAGES).contains(&page) {
            return Err(Failure::invalid(
                "give a review files page between 1 and 1000",
            ));
        }
        let file = self.checked(id)?.join("review.txt");
        let flags =
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        let mut file = rustix::fs::open(file, flags, Mode::empty())
            .map(fs::File::from)
            .map_err(|e| Failure::invalid(format!("no review files for {id}: {e}")))?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() > REVIEW_BYTES as u64 {
            return Err(Failure::invalid(
                "expected a regular review file list up to 32 MiB",
            ));
        }
        let version = stamp(&meta);
        let offset = {
            let last = crate::runs::lock(&self.next_review);
            match last.as_ref().filter(|c| c.id == id && c.page == page) {
                None => None,
                Some(c) if c.stamp == version && c.size == meta.len() => Some(c.offset),
                // A live review can be prepared again after a quota wait.
                Some(_) => {
                    return Err(Failure::invalid(
                        "review file list changed; restart at page 1",
                    ));
                }
            }
        };
        if let Some(at) = offset {
            file.seek(SeekFrom::Start(at))?;
        }
        let mut input = BufReader::new(&file).take(meta.len() - offset.unwrap_or(0));
        // With no matching cursor, skip earlier pages without copying their lines.
        let skip = if offset.is_some() {
            0
        } else {
            (page - 1) * PER_PAGE
        };
        for _ in 0..skip {
            if input.skip_until(b'\n')? == 0 {
                return Err(Failure::invalid("no such page of review files"));
            }
        }
        let mut text = String::new();
        for _ in 0..PER_PAGE {
            if input.read_line(&mut text)? == 0 {
                if text.is_empty() && page > 1 {
                    return Err(Failure::invalid("no such page of review files"));
                }
                break;
            }
        }
        if !text.is_empty() && !text.ends_with('\n') {
            return Err(Failure::invalid("incomplete review file entry"));
        }
        let more = !input.fill_buf()?.is_empty();
        if more && page == PAGES {
            return Err(Failure::invalid("review file list exceeds 100000 files"));
        }
        let after = file.metadata()?;
        if stamp(&after) != version || after.len() != meta.len() {
            return Err(Failure::invalid("review file list changed while reading"));
        }
        *crate::runs::lock(&self.next_review) = more.then(|| ReviewPage {
            id: id.into(),
            page: page + 1,
            stamp: version,
            size: meta.len(),
            offset: meta.len() - input.limit(),
        });
        Ok((text, more.then_some(page + 1)))
    }

    fn run_ids(&self) -> Result<impl Iterator<Item = String>> {
        Ok(fs::read_dir(self.root.join("runs"))?
            .filter_map(|e| e.ok()?.file_name().into_string().ok()))
    }

    fn newest(
        &self,
        ids: impl Iterator<Item = String>,
        keep: impl Fn(&RunRecord) -> bool,
        mut unread: impl FnMut(String),
        limit: usize,
    ) -> Vec<RunRecord> {
        let mut runs = Vec::new();
        if limit == 0 {
            return runs;
        }
        // Directory order is arbitrary. Read every matching record but keep
        // at most two pages during selection, without allocating from user input.
        let batch = limit.saturating_mul(2);
        // Reuse space, never the record. Read the common case without a
        // length probe. A larger record continues from the same open file.
        const CHUNK: usize = 8192;
        let mut buf = Vec::with_capacity(CHUNK);
        let mut read = |id: &str| -> Result<RunRecord> {
            let mut file = fs::File::open(self.dir(id).join("run.json"))?;
            buf.clear();
            if (&mut file).take(CHUNK as u64).read_to_end(&mut buf)? == CHUNK {
                file.read_to_end(&mut buf)?;
            }
            parse_record(id, &buf)
        };
        for run in ids
            .filter(|id| plain_id(id))
            .filter_map(|id| read(&id).map_err(|_| unread(id)).ok())
            .filter(keep)
        {
            runs.push(run);
            if runs.len() == batch {
                runs.select_nth_unstable_by(limit, newest_order);
                runs.truncate(limit);
            }
        }
        newest_first(&mut runs);
        runs.truncate(limit);
        runs
    }

    /// Newest first. An unreadable record is skipped, not fatal. Ids of remote
    /// jobs are of another kind, so the order is by creation.
    pub fn list(&self) -> Result<Vec<RunRecord>> {
        self.matching(|_| true)
    }

    /// As `list`, without keeping or sorting unrelated records.
    pub(crate) fn matching(&self, keep: impl Fn(&RunRecord) -> bool) -> Result<Vec<RunRecord>> {
        self.page(usize::MAX, keep)
    }

    pub(crate) fn page(
        &self,
        limit: usize,
        keep: impl Fn(&RunRecord) -> bool,
    ) -> Result<Vec<RunRecord>> {
        Ok(self.newest(self.run_ids()?, keep, |_| {}, limit))
    }

    /// The runs with anything since `since`, the newest first; older ones are not read.
    pub fn recent(&self, since: i64) -> Vec<RunRecord> {
        let Ok(ids) = self.run_ids() else {
            return Vec::new();
        };
        self.newest(
            ids.filter(|id| crate::projects::young(&self.dir(id), id, since)),
            |_| true,
            |_| {},
            usize::MAX,
        )
    }

    /// Appends to a run's event log and advances `seq` past what it wrote. Only
    /// the process that owns the run appends, or the one that recovers it.
    pub fn log(&self, id: &str, seq: &mut u64, what: Vec<Happened>) -> Result<()> {
        if what.is_empty() {
            return Ok(());
        }
        let dir = self.dir(id);
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(dir.join("events.jsonl"))?;
        let mut size = file.metadata()?.len();
        let mut text = String::new();
        let mut sync = false;
        // A line that a crash cut short ends here, so the next one stays whole.
        let mut last = [0];
        if size > 0 {
            let mut end = fs::File::open(dir.join("events.jsonl"))?;
            end.seek(SeekFrom::Start(size - 1))?;
            end.read_exact(&mut last)?;
        }
        if size > 0 && last[0] != b'\n' {
            text.push('\n');
        }
        // The marker is made once the entry that says so is written.
        let marker = dir.join("events.truncated");
        let mut cut = marker.exists();
        let mut said_cut = false;
        let mut next = *seq;
        for what in what {
            let kept = matches!(what, Happened::Status { .. } | Happened::Recovered { .. });
            sync |= kept;
            let what = if kept || size < EVENTS {
                what
            } else if !cut {
                (cut, said_cut) = (true, true);
                Happened::Truncated
            } else {
                continue;
            };
            if size >= EVENTS + EVENTS_RESERVE {
                break;
            }
            next += 1;
            let event = TaskEvent {
                seq: next,
                at: crate::now(),
                what,
            };
            let line = serde_json::to_string(&event)
                .map_err(|e| Failure::new(FailureKind::Unknown, e.to_string()))?;
            size += line.len() as u64 + 1;
            text.push_str(&line);
            text.push('\n');
        }
        file.write_all(text.as_bytes())?;
        // Only what was written counts: a record never names an entry that is not there.
        *seq = next;
        if said_cut {
            fs::File::create(marker)?;
        }
        // A status is on disk before the record that follows it; activity need not be.
        if sync {
            file.sync_data()?;
        }
        Ok(())
    }

    /// Entries after `after`, oldest first, at most `limit`. A line that cannot be
    /// read, such as one cut by a crash, is skipped.
    pub fn events(&self, id: &str, after: u64, limit: usize) -> Result<Vec<TaskEvent>> {
        let text = match fs::read_to_string(self.checked(id)?.join("events.jsonl")) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            other => other?,
        };
        let all = text
            .lines()
            .filter_map(|l| serde_json::from_str::<TaskEvent>(l).ok());
        Ok(all.filter(|e| e.seq > after).take(limit).collect())
    }

    /// A cancel request that also reaches a run owned by another process.
    pub fn request_cancel(&self, id: &str) -> Result<()> {
        self.checked(id)?;
        self.put(id, "cancel", "")
    }
    pub fn cancel_requested(&self, id: &str) -> bool {
        self.dir(id).join("cancel").exists()
    }
    /// Whether a later core may start this run again: its request is kept, as while it
    /// waits for a reset. Where nobody can tell, it may.
    pub(crate) fn restarts(&self, id: &str) -> bool {
        let kept = self.dir(id).join("request.json");
        kept.try_exists().unwrap_or(true)
    }

    // If a run's own directory refuses writes, its parent may still be writable.
    // This empty marker inhibits recovery only; it is not a cancellation receipt.
    pub(crate) fn hold_restart(&self, id: &str) -> bool {
        plain_id(id) && write_atomic(&self.dir(id).with_extension("hold"), b"").is_ok()
    }

    pub(crate) fn restart_held(&self, id: &str) -> Result<bool> {
        self.checked(id)?;
        Ok(self.dir(id).with_extension("hold").try_exists()?)
    }

    /// Live runs whose owner died.
    pub(crate) fn scan_orphans(&self, unread: impl FnMut(String)) -> Result<Vec<RunRecord>> {
        Ok(self.newest(
            self.run_ids()?,
            |r| lost(r.action == Action::Remote, r.status, r.owner.as_ref()),
            unread,
            usize::MAX,
        ))
    }

    /// Why the record of a run that may need recovery cannot be read. It says only what and
    /// where, as a parser's own words can quote the task. None where nothing is amiss: the
    /// record is not there yet or any more, can be read by now, or is of a later version
    /// and says that its run needs no recovery.
    pub(crate) fn unreadable(&self, id: &str) -> Option<String> {
        use std::io::ErrorKind::{NotADirectory, NotFound};
        let text = match fs::read(self.dir(id).join("run.json")) {
            Ok(text) => text,
            Err(e) if matches!(e.kind(), NotFound | NotADirectory) => return None,
            Err(e) => return Some(e.to_string()),
        };
        let e = match serde_json::from_slice::<RunRecord>(&text) {
            Ok(run) => return record_identity(id, &run).err().map(|e| e.message),
            Err(e) => e,
        };
        let gist = serde_json::from_slice::<Gist>(&text);
        if gist.is_ok_and(|g| !lost(g.action == "remote", g.status, g.owner.as_ref())) {
            return None;
        }
        let (what, line, column) = (e.classify(), e.line(), e.column());
        Some(format!("{what:?} error at line {line}, column {column}"))
    }

    /// One of `count` places that all cores of this user share, or None while
    /// every one is taken. Like the lock below it ends with its process.
    pub fn slot(&self, name: &str, count: usize) -> Result<Option<fs::File>> {
        for at in 0..count.clamp(1, 64) {
            if let Some(file) = self.slot_at(name, at)? {
                return Ok(Some(file));
            }
        }
        Ok(None)
    }

    pub(crate) fn slot_at(&self, name: &str, at: usize) -> Result<Option<fs::File>> {
        self.lock(&format!("slots/{name}-{at}"))
    }

    /// One live request in a resumed session, even across cores. No task text
    /// goes on disk. Never claim a file opened just before the owner unlinked it.
    pub(crate) fn claim_request(&self, key: &str) -> Result<RequestClaim> {
        let name = format!("slots/{}", crate::cache::name("request", &[key]));
        if let Some(file) = self.lock(&name)?
            && file.metadata()?.nlink() > 0
        {
            return Ok(RequestClaim {
                path: self.root.join(name),
                _lock: file,
            });
        }
        Err(Failure::new(
            FailureKind::LimitReached,
            "another OMS process owns this request in the same session; check its result before starting it again",
        ))
    }

    /// Held until the returned file is dropped; None when another process
    /// holds it. The kernel releases it if that process dies.
    pub fn claim_recovery(&self) -> Result<Option<fs::File>> {
        self.lock("recovery.lock")
    }

    /// Where `usage` keeps what runs and plan readings were.
    pub(crate) fn usage(&self) -> PathBuf {
        self.root.join("usage")
    }
    pub(crate) fn requests(&self) -> PathBuf {
        self.root.join("requests.json")
    }
    /// Where `history` keeps what it knows about repositories.
    pub fn history(&self) -> PathBuf {
        self.root.join("history")
    }

    /// Tells the watch that has this work to end and gives the work to `me`; none when it
    /// is `me` that has to end. One process at a time does all of it, so of several that
    /// start at once each finds the one before it. `first` is the work `me` began with, for
    /// one it learns of only later: a watch that took this one since is the later of the
    /// two and keeps it. So does one that may be at work and cannot be told; the error
    /// names it.
    ///
    /// All watches of a job go by its name, `me`, so the first of two to end would give up
    /// the work of both. That is why a second is refused. The file returned is locked until
    /// its watch closes it or dies: a word that nobody has locked is of one that was killed.
    pub fn take_over(
        &self,
        work: &[&str],
        first: Option<&[&str]>,
        me: &str,
    ) -> Result<Option<fs::File>> {
        let busy = "is starting a watch; start this one again";
        let _turn = self.hold("cache/work.lock", busy)?;
        // Told to end itself, it ends no other.
        if self.cancel_requested(me) {
            return Ok(None);
        }
        let file = |work: &[&str]| self.cache().join(crate::cache::name("work", work));
        let word = format!("cache/{}", crate::cache::name("work", work));
        let old = match fs::read_to_string(file(work)) {
            Ok(old) if old == me && self.lock(&word)?.is_none() => {
                return Err(Failure::invalid(format!(
                    "run {me} already watches this commit or pull request; that watch goes on, \
                     and this one ends"
                )));
            }
            Ok(old) if old != me && plain_id(&old) && !self.cancel_requested(&old) => Some(old),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                let file = file(work);
                let text = format!("cannot tell who watches here: {}: {e}", file.display());
                return Err(Failure::new(FailureKind::Unknown, text));
            }
            _ => None,
        };
        if let Some(old) = old
            && let Some(run) = self.known(&old).map_err(|e| {
                Failure::new(
                    e.kind,
                    format!(
                        "run {old} may go on watching here; cannot read its record ({})",
                        e.message
                    ),
                )
            })?
            && run.status.is_live()
        {
            if run.action != Action::Job {
                return Err(Failure::invalid(format!(
                    "cannot verify the watch job {old}; nothing was cancelled"
                )));
            }
            // Its end may not have been saved, and one whose core is gone tells nobody.
            let alive = |p: &Option<ProcessId>| p.as_ref().is_none_or(process::is_alive);
            let heard = alive(&run.owner) && alive(&run.child);
            let taken = |work| fs::metadata(file(work)).and_then(|m| m.modified()).ok();
            if heard && first.is_some_and(|first| taken(work) > taken(first)) {
                self.request_cancel(me)?;
                return Ok(None);
            }
            if let Err(e) = self.request_cancel(&old)
                && heard
            {
                let text = format!(
                    "run {old} goes on watching here, with the commit it began with, as its \
                     cancel could not be saved ({}), so this watch ends. Cancel that run, then \
                     start this watch again",
                    e.message
                );
                return Err(Failure::new(e.kind, text));
            }
        }
        self.remember("work", work, me)?;
        self.hold(&word, busy).map(Some)
    }

    /// Gives up work that `me` took, as its watch is over while its job may go on. Work
    /// that a later watch has taken since stays with that one.
    pub fn release(&self, work: &[&str], me: &str) -> Result<()> {
        let _turn = self.hold("cache/work.lock", "is starting a watch")?;
        if self.recall("work", work).as_deref() == Some(me) {
            self.forget("work", work)?;
        }
        Ok(())
    }

    /// One word about something, for every process of this user.
    pub fn remember(&self, kind: &str, about: &[&str], word: &str) -> Result<()> {
        let file = self.cache().join(crate::cache::name(kind, about));
        write_atomic(&file, word.as_bytes())
    }
    pub fn recall(&self, kind: &str, about: &[&str]) -> Option<String> {
        fs::read_to_string(self.cache().join(crate::cache::name(kind, about))).ok()
    }
    pub fn forget(&self, kind: &str, about: &[&str]) -> Result<()> {
        match fs::remove_file(self.cache().join(crate::cache::name(kind, about))) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// What was last seen of each machine.
    pub(crate) fn machines(&self) -> PathBuf {
        self.root.join("machines")
    }
    /// Commands that were started on other machines.
    pub(crate) fn remote(&self) -> PathBuf {
        self.root.join("remote")
    }

    /// The notes the user asked to keep.
    pub(crate) fn memory(&self) -> PathBuf {
        self.root.join("memory")
    }

    /// The shared short-lived workspace board across shells and web panes.
    pub fn board(&self) -> PathBuf {
        self.root.join("board")
    }

    /// What the user asked for later, and the timer that fires it.
    pub(crate) fn schedules(&self) -> PathBuf {
        self.root.join("schedules")
    }

    /// Readings that all cores of this user share.
    pub(crate) fn cache(&self) -> PathBuf {
        self.root.join("cache")
    }

    /// [`Store::lock`], waiting up to two seconds for another process to let go. It
    /// blocks; `busy` says what that other process does.
    pub(crate) fn hold(&self, name: &str, busy: &str) -> Result<fs::File> {
        // Short ledger appends often finish within a millisecond. Split only
        // the first 20 ms; keep the same bound for a slow or stuck holder.
        for ms in [1, 3, 6, 10].into_iter().chain([20; 99]) {
            if let Some(turn) = self.lock(name)? {
                return Ok(turn);
            }
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        Err(Failure::invalid(format!("another process {busy}")))
    }

    pub(crate) fn lock(&self, name: &str) -> Result<Option<fs::File>> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.root.join(name))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// The snapshot a run's copy started from, saved once the copy is complete.
    pub fn base(&self, id: &str) -> Option<String> {
        fs::read_to_string(self.dir(id).join("base")).ok()
    }

    /// Notes what a run's new copy started from. An earlier attempt may have had
    /// a copy of its own that is dealt with.
    pub fn copied(&self, id: &str, base: &str) -> Result<()> {
        self.put(id, "base", base)?;
        match fs::remove_file(self.dir(id).join("collected")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Forgets the copy of a run that did nothing in it.
    pub fn uncopied(&self, id: &str) {
        let _ = fs::remove_file(self.dir(id).join("base"));
    }

    /// Notes that nothing more is to be taken from a run's copy.
    pub fn collected(&self, id: &str) -> Result<()> {
        self.put(id, "collected", "")
    }
    pub fn is_collected(&self, id: &str) -> bool {
        self.dir(id).join("collected").exists()
    }

    /// Keeps the runs that ended last: what a long one says at its end names its
    /// files. Best effort: two processes may do this at once, and an old record
    /// that cannot be removed must not stop anything else.
    pub fn prune(&self, keep: usize) {
        // Even counting remote and live runs, there may be nothing to prune.
        let Ok(ids) = self.run_ids() else { return };
        let ids: Vec<_> = ids.collect();
        if ids.len() <= keep {
            return;
        }
        let mut runs = self.newest(ids.into_iter(), |_| true, |_| {}, usize::MAX);
        // A run that a verify still at work checks, or that one still at work goes on
        // with, stays for it to read, and so do those which that one went on with.
        let mut checked: std::collections::HashSet<String> = runs
            .iter()
            .filter(|r| r.status.is_live())
            .flat_map(|r| [r.of.clone(), r.continues.clone()])
            .flatten()
            .collect();
        // The newest is first, so one pass reaches the end of each row.
        for r in runs.iter().filter(|r| r.continues.is_some()) {
            if checked.contains(&r.id) {
                checked.extend(r.continues.clone());
            }
        }
        // A local model is picked by what it has done: the newest success of each of
        // its configurations and actions stays while it is evidence.
        let since = crate::now() - 4 * crate::usage::WEEK;
        let mut proofs = std::collections::HashMap::new();
        for r in &runs {
            if let (Some(config), Some(end)) = (&r.local_config, r.finished_at)
                && r.status == RunStatus::Succeeded
                && r.verdict != Some(Verdict::Rejected)
                && !r.served_mismatch
                && end > since
            {
                // A write run is its own proof, beside a read-only one of the action.
                let kind = (
                    std::mem::discriminant(&r.action),
                    std::mem::discriminant(&r.mode),
                );
                let best = proofs.entry((config, kind)).or_insert((end, &r.id));
                *best = (*best).max((end, &r.id));
            }
        }
        let proofs: std::collections::HashSet<String> =
            proofs.into_values().map(|(_, id)| id.clone()).collect();
        // Remote jobs keep to a count of their own, and so do shell commands below: many
        // short ones must not push out what the agents reported.
        runs.retain(|r| {
            !r.status.is_live()
                && r.action != Action::Remote
                && !checked.contains(&r.id)
                && !proofs.contains(&r.id)
        });
        if runs.len() <= keep {
            return;
        }
        // A completed part may still be needed for a dependency or for
        // combination. Probe once per group, only on the pruning path.
        let Ok(pending) = crate::delivery::protected(self) else {
            return;
        };
        let mut keep_groups = std::collections::HashMap::new();
        runs.retain(|r| {
            !pending.contains(&r.id)
                && !r.group.as_ref().is_some_and(|id| {
                    pending.contains(id)
                        || *keep_groups
                            .entry(id.clone())
                            .or_insert_with(|| self.keep_group(id))
                })
        });
        // The records count in seconds, in which many short runs can end.
        runs.sort_by_cached_key(|r| {
            let saved = fs::metadata(self.dir(&r.id).join("run.json"));
            std::cmp::Reverse(saved.and_then(|m| m.modified()).ok())
        });
        // A patch that waits for the user is counted by itself: later runs must not take it
        // away unseen, and those that nobody ever decides on must not pile up.
        let kind = |r: &RunRecord| match r.action {
            Action::Job => 0,
            _ if r.undecided() => 1,
            _ => 2,
        };
        let old = (0..3).flat_map(|n| runs.iter().filter(move |r| kind(r) == n).skip(keep));
        for run in old {
            // Retrying batches hold a shared lock until their last use of the patch.
            let Ok(dir) = fs::File::open(self.dir(&run.id)) else {
                continue;
            };
            if dir.try_lock().is_err() {
                continue;
            }
            // A failed collection can leave the only copy of a writer's
            // changes here. Retain its record too, so it stays discoverable.
            let copy = self.worktree(&run.id);
            if copy.try_exists().unwrap_or(true) && !self.is_collected(&run.id) {
                continue;
            }
            let _ = fs::remove_dir_all(copy);
            if fs::remove_dir_all(self.dir(&run.id)).is_ok() && plain_id(&run.id) {
                let _ = fs::remove_file(self.dir(&run.id).with_extension("hold"));
            }
        }
    }

    pub fn open_transcript(&self, id: &str) -> Result<Transcript> {
        let file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(self.dir(id).join("transcript.txt"))?;
        Ok(Transcript {
            size: file.metadata()?.len(),
            file,
            lines: Default::default(),
            write_error: None,
            tail: None,
        })
    }

    /// A transcript that also keeps the end of a long output. Until `seal` each
    /// part is a file named by where it begins in the whole output, so an offset
    /// means the same before and after the middle is dropped.
    pub fn open_log(&self, id: &str, head_mib: u64) -> Result<Transcript> {
        let dir = self.dir(id);
        Ok(Transcript {
            file: part(&dir, 0)?,
            size: 0,
            lines: Default::default(),
            write_error: None,
            tail: Some(Tail {
                head: head_mib.clamp(3, 1024) * 1024 * 1024,
                dir,
                file: None,
                at: 0,
                size: 0,
                older: None,
            }),
        })
    }

    /// Joins the parts of an ended job's log and returns where it is.
    pub fn seal(&self, id: &str) -> Result<PathBuf> {
        let dir = self.dir(id);
        let whole = dir.join("transcript.txt");
        let parts = live_parts(&dir)?;
        if !whole.exists() && matches!(parts.as_slice(), [Part { at: 0, .. }]) {
            // A complete prefix is already the final file, including after recovery.
            fs::rename(dir.join("log-0"), &whole)?;
        } else if !whole.exists() {
            let temp = dir.join("transcript.tmp");
            let mut log = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&temp)?;
            let mut end = 0;
            for mut part in parts {
                if part.at > end {
                    log.write_all(CUT.as_bytes())?;
                    self.put(id, "cut", &format!("{end} {}", part.at))?;
                }
                end = part.at + std::io::copy(&mut part.file, &mut log)?;
            }
            fs::rename(&temp, &whole)?;
        }
        for (_, path) in live_files(&dir)? {
            fs::remove_file(path)?;
        }
        Ok(whole)
    }

    fn log_parts(&self, id: &str) -> Result<Vec<Part>> {
        let dir = self.checked(id)?;
        let mut parts = sealed_parts(&dir)?;
        if parts.is_empty() {
            parts = live_parts(&dir)?;
            // The command may have ended while its parts were opened.
            let sealed = sealed_parts(&dir)?;
            if !sealed.is_empty() {
                parts = sealed;
            }
        }
        Ok(parts)
    }

    /// Text from `offset`, or the last part only when no offset is given,
    /// and the next offset to read from. Where the output is no longer kept the
    /// text says so and goes on behind the gap.
    pub fn transcript(&self, id: &str, offset: Option<u64>, limit: u64) -> Result<(String, u64)> {
        let parts = self.log_parts(id)?;
        let end = parts.last().map_or(0, |p| p.at + p.size);
        let mut next = offset.unwrap_or(end.saturating_sub(limit)).min(end);
        let (mut text, mut room) = (Vec::new(), limit);
        for mut part in parts {
            if room == 0 {
                break;
            }
            if part.at > next {
                text.extend_from_slice(CUT.as_bytes());
                next = part.at;
            }
            let skip = next - part.at;
            if skip < part.size {
                part.file.seek(SeekFrom::Start(part.skip + skip))?;
                let some = room.min(part.size - skip);
                let read = part.file.take(some).read_to_end(&mut text)? as u64;
                (next, room) = (next + read, room - read);
            }
        }
        // Stop at the last full line, so a page never splits a character.
        if let Some(end) = text.iter().rposition(|b| *b == b'\n') {
            next -= (text.len() - end - 1) as u64;
            text.truncate(end + 1);
        } else if let Err(e) = std::str::from_utf8(&text)
            && let (None, whole @ 1..) = (e.error_len(), e.valid_up_to())
        {
            next -= (text.len() - whole) as u64;
            text.truncate(whole);
        }
        Ok((String::from_utf8_lossy(&text).into_owned(), next))
    }
}

/// A piece of a log: where it begins in the whole output and in its file.
struct Part {
    at: u64,
    skip: u64,
    size: u64,
    file: fs::File,
}

fn part(dir: &Path, at: u64) -> std::io::Result<fs::File> {
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(dir.join(format!("log-{at}")))
}

fn live_files(dir: &Path) -> Result<Vec<(u64, PathBuf)>> {
    let mut files: Vec<_> = fs::read_dir(dir)?
        .filter_map(|e| {
            let path = e.ok()?.path();
            let at = path.file_name()?.to_str()?.strip_prefix("log-")?;
            Some((at.parse().ok()?, path.clone()))
        })
        .take(9)
        .collect();
    // A prefix and two rotating parts, plus room for a concurrent rotation.
    if files.len() > 8 {
        return Err(Failure::invalid("too many transcript parts"));
    }
    files.sort_unstable();
    Ok(files)
}

fn live_parts(dir: &Path) -> Result<Vec<Part>> {
    let mut parts = Vec::new();
    for (at, path) in live_files(dir)? {
        // One that has just been dropped is a gap like the others.
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let size = file.metadata()?.len();
        if at.checked_add(size).is_none() || parts.last().is_some_and(|p: &Part| p.at + p.size > at)
        {
            return Err(Failure::invalid("invalid transcript part offsets"));
        }
        parts.push(Part {
            at,
            skip: 0,
            size,
            file,
        });
    }
    Ok(parts)
}

/// Those of one finished file, which `cut` says has a gap. Empty while there is
/// none.
fn sealed_parts(dir: &Path) -> Result<Vec<Part>> {
    let path = dir.join("transcript.txt");
    let file = match fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let size = file.metadata()?.len();
    let mut cut = String::new();
    match fs::File::open(dir.join("cut")) {
        Ok(marker) => {
            marker.take(64).read_to_string(&mut cut)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    if cut.is_empty() {
        return Ok(vec![Part {
            at: 0,
            skip: 0,
            size,
            file,
        }]);
    };
    let (from, to) = cut
        .split_once(' ')
        .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)))
        .filter(|&(from, to)| {
            cut.len() < 64
                && from < to
                && from
                    .checked_add(CUT.len() as u64)
                    .is_some_and(|s| s <= size && to.checked_add(size - s).is_some())
        })
        .ok_or_else(|| Failure::invalid("invalid transcript gap"))?;
    let skip = from + CUT.len() as u64;
    let rest = fs::File::open(path)?;
    Ok(vec![
        Part {
            at: 0,
            skip: 0,
            size: from,
            file,
        },
        Part {
            at: to,
            skip,
            size: size.saturating_sub(skip),
            file: rest,
        },
    ])
}

pub struct Transcript {
    file: fs::File,
    size: u64,
    lines: crate::scrub::Lines,
    pub(crate) write_error: Option<std::io::Error>,
    tail: Option<Tail>,
}

impl Transcript {
    /// Best effort: losing a log line must not fail the run. Returns the line as
    /// it may be shown.
    pub fn line(&mut self, text: &str) -> Option<String> {
        if self.write_error.is_some() || (self.tail.is_none() && self.size > MAX_TRANSCRIPT) {
            return None;
        }
        let mut text = self.lines.redact(text)?;
        text.push('\n');
        if let Some(tail) = &mut self.tail
            && self.size + text.len() as u64 > tail.head
        {
            // From now on every line goes there, also a short one.
            self.size = tail.head;
            self.write_error = tail.push(&text).err();
            return Some(text);
        }
        self.size += text.len() as u64;
        if let Some(tail) = &mut self.tail {
            tail.at = self.size;
        }
        if self.tail.is_none() && self.size > MAX_TRANSCRIPT {
            text.push_str("[transcript limit reached]\n");
        }
        self.write_error = self.file.write_all(text.as_bytes()).err();
        Some(text)
    }
}

impl Transcript {
    /// Shows readers the end of a long log, which is not written line by line.
    pub fn flush(&mut self) {
        if self.write_error.is_none()
            && let Some(file) = self.tail.as_mut().and_then(|tail| tail.file.as_mut())
        {
            self.write_error = file.flush().err();
        }
    }
}

/// The last part of a long log: when the newer file is full the older one goes.
struct Tail {
    head: u64,
    dir: PathBuf,
    file: Option<BufWriter<fs::File>>,
    at: u64,
    size: u64,
    older: Option<u64>,
}

impl Tail {
    fn push(&mut self, text: &str) -> std::io::Result<()> {
        if self.size > 0 && self.size + text.len() as u64 > JOB_TAIL {
            // Written out before the next one begins.
            if let Some(mut file) = self.file.take() {
                file.flush()?;
            }
            if let Some(older) = self.older.replace(self.at) {
                fs::remove_file(self.dir.join(format!("log-{older}")))?;
            }
            (self.at, self.size) = (self.at + self.size, 0);
        }
        let file = match &mut self.file {
            Some(file) => file,
            None => self.file.insert(BufWriter::new(part(&self.dir, self.at)?)),
        };
        self.size += text.len() as u64;
        file.write_all(text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::RunStatus;

    #[test]
    fn a_legacy_group_survives_pruning_while_its_owner_is_running() {
        let root = std::env::temp_dir().join(format!("oms-legacy-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let id = store.new_group_id().unwrap();
        let file = store.group_dir(&id).join("group.json");
        let owner = process::identify(std::process::id() as i32).unwrap();
        let mut record = serde_json::json!({
            "id": id, "kind": "independent", "task": "t", "cwd": "/p",
            "status": "running", "created_at": 0, "parts": [], "notes": [], "owner": owner
        });
        fs::write(&file, record.to_string()).unwrap();
        store.prune_groups(0);
        assert!(file.is_file(), "lost a live legacy group");
        fs::write(&file, b"{").unwrap();
        assert!(store.keep_group(&id), "unreadable ownership");
        record["owner"]["started"] = serde_json::json!("a different process");
        fs::write(&file, record.to_string()).unwrap();
        assert!(!store.keep_group(&id), "reused PID");
        record["owner"] = serde_json::json!(owner);
        record["status"] = serde_json::json!("done");
        fs::write(&file, record.to_string()).unwrap();
        store.prune_groups(0);
        assert!(!file.exists() && !store.keep_group(&id));
        fs::remove_dir_all(root).unwrap();
    }

    /// A record of `status` whose owner and process are this test, in a store.
    fn watch(store: &Store, status: RunStatus) -> String {
        let id = store.new_id().unwrap();
        let (action, mode) = (Action::Job, crate::types::Mode::ReadOnly);
        let mut run = RunRecord::new(id.clone(), action, mode, "ci".into(), "/p".into());
        let me = process::identify(std::process::id() as i32);
        (run.status, run.owner, run.child) = (status, me.clone(), me);
        store.save(&run).unwrap();
        id
    }

    #[test]
    fn of_all_watches_of_one_work_the_latest_stays_and_no_two_end_each_other() {
        let root = std::env::temp_dir().join(format!("oms-work-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let watch = || watch(&store, RunStatus::Running);
        let take = |work: &[&str], id: &str| store.take_over(work, None, id).unwrap().is_some();
        let has = |work: &[&str]| store.recall("work", work).unwrap();
        let told = |id: &str| store.cancel_requested(id);

        let work = ["ci", "/at-once"];
        let all: Vec<_> = (0..4).map(|_| watch()).collect();
        let gate = std::sync::Barrier::new(all.len());
        std::thread::scope(|s| {
            for id in &all {
                s.spawn(|| {
                    gate.wait();
                    assert!(take(&work, id));
                });
            }
        });
        let left: Vec<_> = all.into_iter().filter(|id| !told(id)).collect();
        assert_eq!(left, [has(&work)]);

        // The watch of a commit learns late which pull request is its own. It ends one
        // that was there before it began, and leaves the work to one that came since.
        let (commit, pull) = (["ci", "/late"], ["ci", "/late", "o/n#5"]);
        let late = |id: &str| {
            let held = store.take_over(&pull, Some(&commit), id).unwrap();
            held.is_some()
        };
        let (before, slow) = (watch(), watch());
        assert!(take(&pull, &before) && take(&commit, &slow) && late(&slow));
        assert!(told(&before) && !told(&slow));
        let (next, since) = (watch(), watch());
        assert!(take(&commit, &next) && told(&slow));
        // More than a tick of the clock that dates files.
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(take(&pull, &since) && !late(&next));
        assert!(told(&next) && !told(&since));
        // One that was told to end may be slow to notice. It takes no other along.
        assert!(!late(&slow) && !take(&commit, &slow) && !take(&pull, &next));
        assert!(!told(&since));
        assert_eq!((has(&commit), has(&pull)), (next, since));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_watch_ends_none_that_is_over_and_none_goes_unseen_that_may_be_at_work() {
        let root = std::env::temp_dir().join(format!("oms-ended-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let running = || watch(&store, RunStatus::Running);
        let work = ["ci", "/p"];
        let take = |id: &str| store.take_over(&work, None, id).map(|held| held.is_some());
        let has = || store.recall("work", &work).unwrap();

        // One that ended is left alone, and one that was pruned does not come back.
        let (ended, pruned) = (watch(&store, RunStatus::Succeeded), running());
        assert!(take(&ended).unwrap() && take(&pruned).unwrap());
        assert!(!store.cancel_requested(&ended));
        fs::remove_dir_all(store.dir(&pruned)).unwrap();
        let old = running();
        assert!(take(&old).unwrap() && !store.dir(&pruned).exists());

        // While another process is at it, nothing changes, and the wait has an end.
        let turn = store.hold("cache/work.lock", "").unwrap();
        let (me, began) = (running(), std::time::Instant::now());
        let busy = take(&me).unwrap_err().message;
        assert!(
            busy.contains("another process is starting a watch"),
            "{busy}"
        );
        assert!(began.elapsed().as_secs() < 20 && has() == old && !store.cancel_requested(&old));
        drop(turn);

        // Nothing is read-only to root.
        if !rustix::process::geteuid().is_root() {
            let dir = store.dir(&old);
            let mode = |mode| {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
            };
            // Whose record nobody can read may be at work, if no cancel reaches it.
            store.put(&old, "run.json", "{").unwrap();
            mode(0o500);
            let unsure = take(&me).unwrap_err().message;
            assert!(unsure.contains(&format!("run {old} may go on")), "{unsure}");
            assert_eq!(has(), old);
            // One that was told before needs no other word.
            mode(0o700);
            store.request_cancel(&old).unwrap();
            mode(0o500);
            assert!(take(&me).unwrap() && has() == me);
            mode(0o700);
        }

        // A missing record is not a pruned run. A damaged claim must never cancel a worker.
        let worker = running();
        let mut record = store.load(&worker).unwrap();
        record.action = Action::Ask;
        store.save(&record).unwrap();
        store.remember("work", &work, &worker).unwrap();
        let next = running();
        let result = take(&next);
        assert!(
            !store.cancel_requested(&worker),
            "cancelled an unrelated worker"
        );
        assert!(result.is_err());
        fs::remove_file(store.dir(&worker).join("run.json")).unwrap();
        assert!(take(&next).is_err());
        assert_eq!(has(), worker);
        assert!(!store.cancel_requested(&worker));

        // Nor is the work free because nobody can read whose it is.
        let file = store.cache().join(crate::cache::name("work", &work));
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let unread = take(&running()).unwrap_err().message;
        assert!(unread.contains(&file.display().to_string()), "{unread}");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_watch_that_is_over_gives_up_its_own_work_and_none_that_was_taken_since() {
        let root = std::env::temp_dir().join(format!("oms-release-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let (old, new) = (
            watch(&store, RunStatus::Running),
            watch(&store, RunStatus::Running),
        );
        let (commit, pull) = (["ci", "/p"], ["ci", "/p", "o/n#5"]);
        let take = |work: &[&str], id: &str| store.take_over(work, None, id).unwrap().is_some();
        let has = |work: &[&str]| store.recall("work", work);

        // Its job goes on, and the next watch has nothing to end. Each work goes by itself.
        assert!(take(&commit, &old) && take(&pull, &old));
        store.release(&commit, &old).unwrap();
        assert_eq!((has(&commit), has(&pull)), (None, Some(old.clone())));
        assert!(take(&commit, &new) && !store.cancel_requested(&old));

        // One that was taken over while it waited for its turn is late.
        let turn = store.hold("cache/work.lock", "").unwrap();
        std::thread::scope(|s| {
            let late = s.spawn(|| store.release(&pull, &old));
            std::thread::sleep(std::time::Duration::from_millis(100));
            store.remember("work", &pull, &new).unwrap();
            drop(turn);
            late.join().unwrap().unwrap();
        });
        store.release(&commit, &old).unwrap();
        let its = Some(new.clone());
        assert_eq!((has(&commit), has(&pull)), (its.clone(), its.clone()));

        // Nobody has locked that word, as after a watch that was killed. While one lives its
        // job gets no second, nor one that learns of the work late, and is not told to end.
        let held = store.take_over(&pull, None, &new).unwrap();
        for began in [None, Some(&commit[..])] {
            let why = store.take_over(&pull, began, &new).unwrap_err().message;
            assert!(why.contains(&format!("run {new} already watches")), "{why}");
        }
        assert!(held.is_some() && has(&pull) == its && !store.cancel_requested(&new));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn allocation_reports_storage_failure_instead_of_exhausting_collision_retries() {
        let store = Store {
            root: std::env::current_exe().unwrap(),
            next_review: Arc::default(),
        };
        let reason = fs::metadata(store.dir("missing")).unwrap_err().to_string();
        for error in [
            store.new_id().unwrap_err(),
            store.new_group_id().unwrap_err(),
        ] {
            assert!(error.message.contains(&reason), "{error}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_disk_stops_capture_without_claiming_later_bytes() {
        let root = std::env::temp_dir().join(format!("oms-full-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let store = Store::open(&root).unwrap();
        let id = store.new_id().unwrap();
        let mut log = store.open_log(&id, 3).unwrap();
        log.file = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        log.line("first");
        assert_eq!(
            log.write_error.as_ref().unwrap().kind(),
            std::io::ErrorKind::StorageFull
        );
        assert!(log.line("not recorded").is_none());
        drop(log);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_offset_means_the_same_before_and_after_the_middle_is_dropped() {
        const LINE: u64 = 64;
        let root = std::env::temp_dir().join(format!("oms-store-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let id = store.new_id().unwrap();
        const JOB_HEAD: u64 = 3 * 1024 * 1024;
        let mut log = store.open_log(&id, 3).unwrap();
        let first = |offset: u64| {
            let (text, next) = store.transcript(&id, Some(offset), PAGE).unwrap();
            let gap = text.starts_with(CUT);
            let text = text.strip_prefix(CUT).unwrap_or(&text);
            let at = |line: Option<&str>| line.unwrap().trim().parse::<u64>().unwrap() * LINE;
            // Where a page ends the next one begins.
            assert_eq!(at(text.lines().last()) + LINE, next);
            (at(text.lines().next()), gap)
        };
        // Around the end of the first part, in what will be dropped, and near the end.
        let (head, lost, late) = (JOB_HEAD - LINE, JOB_HEAD + 100 * LINE, 6 * 1024 * 1024);
        for n in 0..(7 * 1024 * 1024) / LINE {
            log.line(&format!("{n:>63}"));
            if n * LINE == 4 * 1024 * 1024 - LINE {
                log.flush();
                assert_eq!((first(head), first(lost)), ((head, false), (lost, false)));
            }
        }
        log.flush();
        let live = [0, head, lost, late, late + 100 * LINE].map(first);
        let kept = live[2].0;
        assert!(live[2].1 && kept > lost && kept <= late, "{live:?}");
        assert_eq!((live[0], live[1]), ((0, false), (head, false)));
        assert_eq!(live[4], (late + 100 * LINE, false));
        let whole = store.seal(&id).unwrap();
        assert_eq!(
            store.transcript(&id, Some(u64::MAX), PAGE).unwrap(),
            (String::new(), 7 * 1024 * 1024)
        );
        assert_eq!([0, head, lost, late, late + 100 * LINE].map(first), live);
        // Again, as after a crash in between.
        let text = fs::read_to_string(&whole).unwrap();
        assert_eq!(fs::read_to_string(store.seal(&id).unwrap()).unwrap(), text);
        assert_eq!(text.matches(CUT).count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_full_event_log_keeps_room_for_status_and_says_where_it_cut() {
        let root = std::env::temp_dir().join(format!("oms-events-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let id = store.new_id().unwrap();
        let mut seq = 0;
        let activity = || Happened::Activity {
            text: "x".repeat(1000),
        };
        let status = |to| Happened::Status {
            from: None,
            to,
            error: None,
            exit_code: None,
        };
        store
            .log(
                &id,
                &mut seq,
                vec![status(crate::types::RunStatus::Running)],
            )
            .unwrap();
        // A crash cut this line; the next one starts on its own.
        let file = store.dir(&id).join("events.jsonl");
        fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap()
            .write_all(b"{\"seq\":2,")
            .unwrap();
        for _ in 0..300 {
            store.log(&id, &mut seq, vec![activity()]).unwrap();
        }
        store
            .log(
                &id,
                &mut seq,
                vec![status(crate::types::RunStatus::Succeeded)],
            )
            .unwrap();
        let all = store.events(&id, 0, usize::MAX).unwrap();
        let truncated = all.iter().filter(|e| e.what == Happened::Truncated).count();
        assert_eq!(truncated, 1);
        assert!(fs::metadata(&file).unwrap().len() < EVENTS + EVENTS_RESERVE);
        let last = all.last().unwrap();
        assert_eq!(
            (last.seq, &last.what),
            (seq, &status(crate::types::RunStatus::Succeeded))
        );
        assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
        assert_eq!(store.events(&id, seq - 1, 10).unwrap().len(), 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_run_that_a_live_verify_checks_is_not_pruned() {
        use crate::types::{Action, Mode, RunRecord, RunStatus};
        let root = std::env::temp_dir().join(format!("oms-prune-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = Store::open(&root).unwrap();
        let mut ra = RunRecord::new(
            "ra".into(),
            Action::Delegate,
            Mode::Write,
            "t".into(),
            "/p".into(),
        );
        ra.status = RunStatus::Succeeded;
        let mut rb = RunRecord::new(
            "rb".into(),
            Action::Delegate,
            Mode::Write,
            "t".into(),
            "/p".into(),
        );
        rb.status = RunStatus::Succeeded;
        let mut rv = RunRecord::new(
            "rv".into(),
            Action::Verify,
            Mode::Write,
            "t".into(),
            "/p".into(),
        );
        rv.status = RunStatus::Running;
        rv.of = Some("ra".into());
        for run in [&ra, &rb, &rv] {
            store.make_dir(&run.id).unwrap();
            store.save(run).unwrap();
        }
        // A stray file, a bad record and a valid record under a non-ID must
        // not affect either list order or retention.
        fs::write(store.dir("rf"), "x").unwrap();
        store.make_dir("rbroken").unwrap();
        store.put("rbroken", "run.json", "{").unwrap();
        fs::create_dir(store.dir("bad-id")).unwrap();
        fs::copy(
            store.dir("ra").join("run.json"),
            store.dir("bad-id").join("run.json"),
        )
        .unwrap();
        // A valid record restored to the wrong directory cannot speak for
        // another run or turn its live record into a pruning candidate.
        store.make_dir("rwrong").unwrap();
        let mut misplaced = rb.clone();
        misplaced.id = rv.id.clone();
        store
            .put(
                "rwrong",
                "run.json",
                &serde_json::to_string(&misplaced).unwrap(),
            )
            .unwrap();
        assert!(store.load("rwrong").is_err());
        assert!(store.known("rwrong").is_err());
        assert_eq!(
            store.unreadable("rwrong").as_deref(),
            Some("it is of another run")
        );
        let ids = |runs: Vec<RunRecord>| runs.into_iter().map(|r| r.id).collect::<Vec<_>>();
        assert_eq!(ids(store.list().unwrap()), ["rv", "rb", "ra"]);
        assert_eq!(ids(store.recent(0)), ["rv", "rb", "ra"]);
        assert_eq!(ids(store.matching(|r| r.status.is_live()).unwrap()), ["rv"]);
        assert!(store.page(0, |_| true).unwrap().is_empty());
        assert_eq!(ids(store.page(1, |_| true).unwrap()), ["rv"]);
        assert_eq!(ids(store.page(1, |r| !r.status.is_live()).unwrap()), ["rb"]);
        assert_eq!(ids(store.page(2, |_| true).unwrap()), ["rv", "rb"]);
        // Never stop at the scratch-buffer boundary, even if the prefix
        // alone parses. The next scan must see the shorter replacement.
        let mut text = serde_json::to_string(&rv).unwrap();
        text.push_str(&" ".repeat(8192 - text.len()));
        for (suffix, first) in [("", "rv"), ("  ", "rv"), ("?", "rb")] {
            store
                .put("rv", "run.json", &format!("{text}{suffix}"))
                .unwrap();
            assert_eq!(ids(store.page(1, |_| true).unwrap()), [first]);
        }
        store.save(&rv).unwrap();
        assert_eq!(ids(store.page(1, |_| true).unwrap()), ["rv"]);
        for id in ["rf", "bad-id", "rmissing"] {
            assert_eq!(
                store.load(id).unwrap_err().message,
                format!("unknown run `{id}`")
            );
        }
        // The verify still at work reads `ra`, so pruning keeps it; `rb` goes.
        assert!(store.hold_restart("rb"));
        assert!(store.restart_held("rb").unwrap());
        store.prune(0);
        assert!(!store.dir("rb").with_extension("hold").exists());
        assert!(store.load("ra").is_ok());
        assert!(store.load("rb").is_err());
        assert!(store.load("rv").is_ok());
        // A retry can still be using the earlier run after the verify ends.
        let pin = store.pin_run("ra").unwrap();
        rv.status = RunStatus::Succeeded;
        store.save(&rv).unwrap();
        store.prune(0);
        assert!(store.load("ra").is_ok());
        // A concurrent test may have forked with the descriptor and not yet
        // exec'd. Close alone need not release the lock before this prune.
        pin.unlock().unwrap();
        drop(pin);
        store.prune(0);
        assert!(store.load("ra").is_err());
        // One at work goes on from the whole row before it.
        for (id, before) in [("r1", None), ("r2", Some("r1")), ("r3", Some("r2"))] {
            let mut run = rb.clone();
            (run.id, run.continues) = (id.into(), before.map(Into::into));
            if id == "r3" {
                run.status = RunStatus::Waiting;
            }
            store.make_dir(id).unwrap();
            store.save(&run).unwrap();
        }
        store.prune(0);
        assert!(store.load("r1").is_ok() && store.load("r2").is_ok());

        // What a local model earned outlasts the count: per configuration and
        // action the newest success that was not rejected, for four weeks.
        let now = crate::now();
        for (id, config, end, verdict) in [
            ("la", Some("one"), now - 3, None),
            ("lb", Some("one"), now - 2, None),
            (
                "lc",
                Some("one"),
                now - 1,
                Some(crate::types::Verdict::Rejected),
            ),
            ("ld", Some("two"), now - 5 * crate::usage::WEEK, None),
            ("le", None, now, None),
        ] {
            let mut run = rb.clone();
            run.id = id.into();
            run.local_config = config.map(Into::into);
            run.finished_at = Some(end);
            run.verdict = verdict;
            store.make_dir(id).unwrap();
            store.save(&run).unwrap();
        }
        store.prune(1);
        for (id, kept) in [("lb", true), ("la", false), ("ld", false), ("le", true)] {
            assert_eq!(store.load(id).is_ok(), kept, "{id}");
        }

        // A patch that nobody decided on outlasts later runs, up to the same count of its
        // own. One that was decided on, and what a check left behind, do not.
        store.prune(0);
        let patch = |id: &str, change: fn(&mut RunRecord)| {
            let mut run = rb.clone();
            (run.id, run.patch) = (id.into(), Some("change.patch".into()));
            change(&mut run);
            store.make_dir(id).unwrap();
            store.save(&run).unwrap();
            let file = fs::File::open(store.dir(id).join("run.json")).unwrap();
            let at = std::time::Duration::from_secs(1_700_000_000 + id.as_bytes()[1] as u64);
            file.set_modified(std::time::UNIX_EPOCH + at).unwrap();
        };
        patch("pa", |_| ());
        patch("pb", |r| r.status = RunStatus::TimedOut);
        patch("pc", |_| ());
        patch("pd", |r| r.applied_at = Some(1));
        patch("pe", |r| r.verdict = Some(crate::types::Verdict::Rejected));
        patch("pf", |r| r.of = Some("pc".into()));
        for id in ["pg", "ph"] {
            patch(id, |r| r.patch = None);
        }
        store.prune(2);
        let left: Vec<_> = ["pa", "pb", "pc", "pd", "pe", "pf", "pg", "ph"]
            .into_iter()
            .filter(|id| store.load(id).is_ok())
            .collect();
        assert_eq!(left, ["pb", "pc", "pg", "ph"]);
        fs::remove_dir_all(root).unwrap();
    }
}
