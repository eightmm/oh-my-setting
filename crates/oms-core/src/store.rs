//! One directory per run: `run.json` (atomic), `result.md`, `transcript.txt`
//! and `change.patch`. Files are private to the user.
use crate::{
    process,
    types::{Failure, FailureKind, Result, RunRecord},
};
use std::{
    fs,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

const MAX_TRANSCRIPT: u64 = 4 * 1024 * 1024;
/// A command says what matters at its end, so its log keeps the first part and
/// then two files that take turns as the last part.
const JOB_HEAD: u64 = 3 * 1024 * 1024;
const JOB_TAIL: u64 = 512 * 1024;
const PARTS: [&str; 3] = ["transcript.txt", "tail.old", "tail.new"];

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
}

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    Ok(())
}

/// Readers see the old or the new file, never a partial one.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    static SERIAL: AtomicU32 = AtomicU32::new(0);
    let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("tmp-{}-{serial}", std::process::id()));
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_data()))
        .and_then(|()| fs::rename(&temp, path));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    Ok(written?)
}

impl Store {
    pub fn open(state: &Path) -> Result<Self> {
        for dir in ["runs", "worktrees", "slots", "history"] {
            private_dir(&state.join(dir))?;
        }
        Ok(Self { root: state.into() })
    }

    /// Sortable by creation time and unique across processes.
    pub fn new_id(&self) -> Result<String> {
        for serial in 0..1000u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_micros());
            let id = format!("r{:x}{:03x}", nanos, (std::process::id() + serial) & 0xfff);
            if fs::DirBuilder::new()
                .mode(0o700)
                .create(self.dir(&id))
                .is_ok()
            {
                return Ok(id);
            }
        }
        Err(Failure::new(
            FailureKind::Unknown,
            "cannot create a run directory",
        ))
    }

    pub fn dir(&self, id: &str) -> PathBuf {
        self.root.join("runs").join(id)
    }
    pub fn worktree(&self, id: &str) -> PathBuf {
        self.root.join("worktrees").join(id)
    }
    pub fn patch(&self, id: &str) -> PathBuf {
        self.dir(id).join("change.patch")
    }

    fn checked(&self, id: &str) -> Result<PathBuf> {
        let dir = self.dir(id);
        let plain = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
        if plain && dir.is_dir() {
            Ok(dir)
        } else {
            Err(Failure::invalid(format!("unknown run `{id}`")))
        }
    }

    pub fn save(&self, run: &RunRecord) -> Result<()> {
        let text = serde_json::to_vec_pretty(run)
            .map_err(|e| Failure::new(FailureKind::Unknown, e.to_string()))?;
        write_atomic(&self.dir(&run.id).join("run.json"), &text)
    }
    pub fn load(&self, id: &str) -> Result<RunRecord> {
        let text = fs::read(self.checked(id)?.join("run.json"))?;
        serde_json::from_slice(&text)
            .map_err(|e| Failure::new(FailureKind::Unknown, format!("run {id}: {e}")))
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

    /// Newest first. An unreadable record is skipped, not fatal.
    pub fn list(&self) -> Result<Vec<RunRecord>> {
        let mut ids: Vec<_> = fs::read_dir(self.root.join("runs"))?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        Ok(ids.iter().filter_map(|id| self.load(id).ok()).collect())
    }

    /// A cancel request that also reaches a run owned by another process.
    pub fn request_cancel(&self, id: &str) -> Result<()> {
        self.checked(id)?;
        self.put(id, "cancel", "")
    }
    pub fn cancel_requested(&self, id: &str) -> bool {
        self.dir(id).join("cancel").exists()
    }

    /// Live runs whose owner is gone.
    pub fn orphans(&self) -> Result<Vec<RunRecord>> {
        let mut runs = self.list()?;
        runs.retain(|r| r.status.is_live() && !r.owner.as_ref().is_some_and(process::is_alive));
        Ok(runs)
    }

    /// One of `count` places that all cores of this user share, or None while
    /// every one is taken. Like the lock below it ends with its process.
    pub fn slot(&self, name: &str, count: usize) -> Result<Option<fs::File>> {
        for at in 0..count.clamp(1, 64) {
            if let Some(file) = self.lock(&format!("slots/{name}-{at}"))? {
                return Ok(Some(file));
            }
        }
        Ok(None)
    }

    /// Held until the returned file is dropped; None when another process
    /// holds it. The kernel releases it if that process dies.
    pub fn claim_recovery(&self) -> Result<Option<fs::File>> {
        self.lock("recovery.lock")
    }

    /// Where `history` keeps what it knows about repositories.
    pub fn history(&self) -> PathBuf {
        self.root.join("history")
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

    /// Best effort: two processes may do this at once, and an old record that
    /// cannot be removed must not stop anything else.
    pub fn prune(&self, keep: usize) {
        let runs = self.list().unwrap_or_default();
        for run in runs.iter().skip(keep).filter(|r| !r.status.is_live()) {
            let _ = fs::remove_dir_all(self.dir(&run.id));
            // Present only if its changes could not be collected.
            let _ = fs::remove_dir_all(self.worktree(&run.id));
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
            in_key: false,
            tail: None,
        })
    }

    /// A transcript that also keeps the end of a long output.
    pub fn open_log(&self, id: &str) -> Result<Transcript> {
        let mut log = self.open_transcript(id)?;
        log.tail = Some(Tail {
            dir: self.dir(id),
            file: None,
            size: 0,
            cut: false,
        });
        Ok(log)
    }

    /// Joins the parts of an ended job's log and returns where it is.
    pub fn seal(&self, id: &str) -> Result<PathBuf> {
        let [whole, ends @ ..] = PARTS.map(|name| self.dir(id).join(name));
        let mut log = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(&whole)?;
        for end in ends.iter().filter(|p| p.exists()) {
            std::io::copy(&mut fs::File::open(end)?, &mut log)?;
            fs::remove_file(end)?;
        }
        Ok(whole)
    }

    /// Text from `offset`, or the last part when none is given or the log has
    /// become shorter, and the next offset to read from.
    pub fn transcript(&self, id: &str, offset: Option<u64>) -> Result<(String, u64)> {
        const PAGE: u64 = 64 * 1024;
        let dir = self.checked(id)?;
        let mut parts = Vec::new();
        for file in PARTS
            .iter()
            .filter_map(|n| fs::File::open(dir.join(n)).ok())
        {
            parts.push((file.metadata()?.len(), file));
        }
        let size = parts.iter().map(|(size, _)| size).sum::<u64>();
        let start = offset
            .filter(|at| *at <= size)
            .unwrap_or(size.saturating_sub(PAGE));
        let mut skip = start;
        let mut bytes = Vec::new();
        for (size, mut file) in parts {
            if skip >= size {
                skip -= size;
                continue;
            }
            file.seek(SeekFrom::Start(std::mem::take(&mut skip)))?;
            file.take(PAGE - bytes.len() as u64)
                .read_to_end(&mut bytes)?;
        }
        // Stop at the last full line, so a page never splits a character.
        if let Some(end) = bytes.iter().rposition(|b| *b == b'\n') {
            bytes.truncate(end + 1);
        }
        let next = start + bytes.len() as u64;
        Ok((String::from_utf8_lossy(&bytes).into_owned(), next))
    }
}

pub struct Transcript {
    file: fs::File,
    size: u64,
    /// Streamed text arrives line by line, so a private key spans calls.
    in_key: bool,
    tail: Option<Tail>,
}

impl Transcript {
    /// Best effort: losing a log line must not fail the run. Returns the line as
    /// it may be shown.
    pub fn line(&mut self, text: &str) -> Option<String> {
        if self.size > MAX_TRANSCRIPT {
            return None;
        }
        if self.in_key {
            let end = text.contains("-----END ");
            let body = |b: u8| b.is_ascii_alphanumeric() || b"+/=:,- ".contains(&b);
            self.in_key = !end && text.trim().bytes().all(body);
            if end || self.in_key {
                return None;
            }
        }
        self.in_key = text.contains("-----BEGIN ")
            && text.contains("PRIVATE KEY-----")
            && !text.contains("-----END ");
        let mut text = crate::scrub::redact(text).into_owned();
        text.push('\n');
        if let Some(tail) = &mut self.tail
            && self.size + text.len() as u64 > JOB_HEAD
        {
            // From now on every line goes there, also a short one.
            self.size = JOB_HEAD;
            let _ = tail.push(&text, &mut self.file);
            return Some(text);
        }
        self.size += text.len() as u64;
        if self.size > MAX_TRANSCRIPT {
            text.push_str("[transcript limit reached]\n");
        }
        let _ = self.file.write_all(text.as_bytes());
        Some(text)
    }
}

impl Transcript {
    /// Shows readers the end of a long log, which is not written line by line.
    pub fn flush(&mut self) {
        if let Some(file) = self.tail.as_mut().and_then(|tail| tail.file.as_mut()) {
            let _ = file.flush();
        }
    }
}

/// The last part of a long log: when the newer file is full it replaces the older.
struct Tail {
    dir: PathBuf,
    file: Option<BufWriter<fs::File>>,
    size: u64,
    cut: bool,
}

impl Tail {
    fn push(&mut self, text: &str, head: &mut fs::File) -> std::io::Result<()> {
        if self.size > 0 && self.size + text.len() as u64 > JOB_TAIL {
            let [old, new] = [PARTS[1], PARTS[2]].map(|name| self.dir.join(name));
            if !self.cut && old.exists() {
                self.cut = true;
                head.write_all("[… the middle of this output was not kept …]\n".as_bytes())?;
            }
            fs::rename(&new, old)?;
            (self.file, self.size) = (None, 0);
        }
        let file = match &mut self.file {
            Some(file) => file,
            None => self.file.insert(BufWriter::new(
                fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .mode(0o600)
                    .open(self.dir.join(PARTS[2]))?,
            )),
        };
        self.size += text.len() as u64;
        file.write_all(text.as_bytes())
    }
}
