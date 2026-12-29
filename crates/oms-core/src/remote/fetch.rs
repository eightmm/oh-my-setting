//! Brings files of a run here, into one directory for each run and attempt. A file is
//! sent once: what came of it before a connection broke is kept aside, and the next one
//! goes on from there. It gets its name only when it is whole and, where Git is there,
//! has the same checksum. No link is ever made here. What a project names as results
//! comes the same way, by itself, once somebody follows a run to its end.

use super::{
    Contact, Dataset, Event, Link, Progress, Record, TRIES, Word, again, load, look, machines,
    transport::settled, word,
};
use crate::{
    config::Config,
    process::{self, Spec},
    scrub,
    store::{Store, plain_id, private_dir, stamp, write_atomic},
    types::{Failure, FailureKind, Result},
    workspace,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, FileTimes},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};
use tokio::time::Instant;

const MOST_FILES: usize = 5000;
/// Connections of one call that break, also when each of them brought something.
const MOST_LINKS: u32 = 500;
/// Bytes that the disk here keeps free.
const SPARE: u64 = 64 << 20;
/// Fetched files here, per project, beyond which nothing more comes by itself. They are
/// the user's, so none is ever deleted for it.
const MOST_KEPT: u64 = 10 << 30;
/// How long a fetch that somebody asked for waits for another one of the same run. What
/// comes by itself waits longer: the other one brings the same.
const TURN: Duration = Duration::from_secs(10);
/// Files that a message names.
const NAMED: usize = 5;
/// Seconds after a run was seen to end in which its results are tried by themselves.
const OWED: i64 = 30 * 86_400;
/// Tries that the machine answered: with the waits between them, 21 hours.
const TRIED: u32 = 9;
const CHANGED: &str = "the file here is not the one that was fetched";
const NOT_OURS: &str =
    "the file here is not the one that was fetched; move it away to fetch it again";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Git gave its content the same hash there and here.
    Checksum,
    /// It is only as long as the one there.
    Size,
    /// It is there, and larger than what may come by itself.
    RemoteOnly,
    /// It did not come, or what is here now is not what came.
    Failed,
}

/// How much of the results that a project names has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Collected {
    #[default]
    None,
    /// It was begun, or something is missing, or may still change.
    Partial,
    /// Each is here, or too large to come by itself.
    Complete,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Row {
    /// Where it is, below the directory here; none when it never came.
    pub name: Option<String>,
    /// Its path there, from the top of the run's directory, or a whole one.
    pub from: String,
    pub size: Option<u64>,
    pub modified_at: Option<i64>,
    pub level: Level,
    /// The name Git gives the content.
    pub checksum: Option<String>,
    pub why: Option<String>,
    pub collected_at: Option<i64>,
    /// The run may have written it again after that.
    pub provisional: bool,
    /// Invalidates an earlier digest even if the writer restored size and mtime.
    #[serde(default)]
    local_stamp: Option<(u64, u64, i64, i64)>,
}

impl Row {
    /// Whether the file in `to` is still the one that came.
    fn intact(&self, to: &Path) -> bool {
        let file = self.name.as_ref().map(|name| to.join(name));
        file.and_then(|f| f.symlink_metadata().ok())
            .is_some_and(|m| self.holds(&m))
    }

    /// The same of a file that is open, so that nothing can take its place meanwhile.
    pub fn holds(&self, m: &fs::Metadata) -> bool {
        m.is_file()
            && self.local_stamp == Some(stamp(m))
            && Some(m.len()) == self.size
            && (Some(m.mtime()), m.mtime_nsec()) == (self.modified_at, 0)
    }

    /// Whether it is what the run printed: that has a name of OMS, or is a log of its job.
    pub fn printed(&self, record: &Record) -> bool {
        let rows = record.slurm.iter().flat_map(|s| &s.rows);
        let mut logs = rows.flat_map(|r| [&r.output, &r.errors]).flatten();
        self.name == Some(format!("oms/{}.out", record.id))
            // The directory there may have another name for Slurm.
            || logs.any(|log| Path::new(log).ends_with(&self.from))
    }

    /// Why nobody gets to read it, however it is here.
    fn withheld(&self, record: &Record) -> Option<String> {
        if workspace::is_private(&self.from) {
            let why = "its name is one that often holds keys, so OMS does not hand it out here";
            return Some(why.into());
        }
        match (self.level, &self.name) {
            (Level::RemoteOnly, _) => Some(format!(
                "it is only on {}, being large; `oms attach {} --get {}` fetches it",
                record.machine,
                record.id,
                super::sh(&self.from)
            )),
            (Level::Failed, _) | (_, None) => {
                let why = self.why.as_deref().unwrap_or("nobody knows why");
                Some(format!("it did not come: {}", scrub::foreign(why, false)))
            }
            _ => None,
        }
    }
}

/// What `run.json` says and the manifest does not. That record may be pruned, the files are
/// not. Nothing decides by it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Provenance {
    pub checkout: Option<String>,
    pub job: Option<String>,
    pub commit: Option<String>,
    pub dataset: Option<Dataset>,
    pub command: String,
    pub intent: Option<String>,
    /// Both by that machine's clock.
    pub began_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub exit_code: Option<i32>,
}

/// What came of a run, kept beside the directory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub run: String,
    #[serde(default)]
    pub tree: Option<String>,
    #[serde(default)]
    pub project: String,
    #[serde(default)]
    pub required: Vec<String>,
    /// When Slurm had last submitted the job.
    pub attempt: Option<i64>,
    pub machine: String,
    /// The run's directory there.
    pub directory: Option<String>,
    /// Runs that used the same copy since, some of them.
    pub later_runs: Vec<String>,
    /// Not told by the files: those that were asked for by name are among them.
    #[serde(default)]
    pub collected: Collected,
    /// Last complete automatic collection, including retries within this call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_ms: Option<u64>,
    /// First complete automatic collection of this attempt, by controller clock.
    /// A later repair can update collection_ms but must not move this endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_ms: Option<i64>,
    /// Tries by themselves in a row that the machine answered; none in a manifest of an
    /// earlier version, which gave up after a day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tries: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Provenance>,
    pub files: Vec<Row>,
}

pub struct Fetched {
    pub directory: PathBuf,
    pub manifest: Manifest,
    /// Which files are not here, and why.
    pub missing: Option<String>,
}

impl Manifest {
    fn of(record: &Record) -> Self {
        Self {
            schema: 2,
            run: record.id.clone(),
            tree: record.tree.clone(),
            project: record.place.clone(),
            required: record.required.clone(),
            attempt: record.attempt(),
            machine: record.machine.clone(),
            directory: record.directory.clone(),
            later_runs: Vec::new(),
            collected: Collected::None,
            collection_ms: None,
            completed_ms: None,
            tries: Some(0),
            provenance: Some(Provenance {
                checkout: record.checkout_place.clone(),
                job: record.slurm.as_ref().and_then(|s| s.job.clone()),
                commit: record.commit.clone(),
                dataset: record.dataset.clone(),
                command: record.command.clone(),
                intent: record.intent.clone(),
                began_at: record.began_at,
                ended_at: record.ended_at,
                exit_code: match record.progress {
                    Progress::Ended(code) => Some(code),
                    _ => None,
                },
            }),
            files: Vec::new(),
        }
    }

    /// Legacy manifests had no project ID, tree or required results. They
    /// can accompany a legacy run but never satisfy new required outputs.
    fn belongs_to(&self, record: &Record) -> bool {
        let project = match self.schema {
            1 => self.project.is_empty() && self.required.is_empty() && self.tree.is_none(),
            2 => self.project == record.place,
            _ => false,
        };
        project
            && self.run == record.id
            && self.machine == record.machine
            && self.attempt == record.attempt()
            && self.tree == record.tree
            && self.required == record.required
    }

    /// Earlier versions recorded no local stamp. A crash can also land between
    /// the final rename and saving that stamp. Check those files in one Git call.
    async fn restore(&mut self, to: &Path) -> Result<()> {
        let candidates = self
            .files
            .iter_mut()
            .filter_map(|row| {
                if row.local_stamp.is_some() || row.checksum.is_none() {
                    return None;
                }
                let path = to.join(row.name.as_ref()?);
                let meta = path.symlink_metadata().ok()?;
                (meta.is_file() && Some(meta.len()) == row.size).then_some((
                    row,
                    path,
                    stamp(&meta),
                ))
            })
            .collect::<Vec<_>>();
        let paths = candidates
            .iter()
            .map(|(_, p, _)| p.as_path())
            .collect::<Vec<_>>();
        let sums = hashes(&paths).await?;
        for ((row, _, mark), sum) in candidates.into_iter().zip(sums) {
            if row.checksum.as_ref() == Some(&sum) {
                row.local_stamp = Some(mark);
            }
        }
        Ok(())
    }
}

/// What has come of a file that is not whole yet.
struct Part {
    file: PathBuf,
    size: u64,
    time: i64,
}

impl Part {
    fn len(&self) -> Option<u64> {
        fs::metadata(&self.file).ok().map(|m| m.len())
    }
}

/// What one connection said.
#[derive(Default)]
struct Heard {
    named: BTreeSet<String>,
    missed: BTreeMap<String, String>,
    /// Patterns that nothing there matches, where that may be right.
    absent: BTreeSet<String>,
    /// Finished files that stay, though something else is there now.
    kept: Vec<String>,
    sums: Vec<(String, String)>,
    later: Vec<String>,
    /// The file that comes now, and how many bytes of it are missing.
    open: Option<(File, u64)>,
    moved: bool,
    trouble: Option<Failure>,
}

struct Files {
    /// The lock of this run's fetches.
    turn: File,
    to: PathBuf,
    aside: PathBuf,
    manifest: Manifest,
    /// By their path there, as all that follows.
    rows: BTreeMap<String, Row>,
    parts: BTreeMap<String, Part>,
    /// Which file has a name here.
    names: BTreeMap<String, String>,
    serial: u32,
    provisional: bool,
    /// Runs that had ended before this one began.
    over: BTreeSet<String>,
    /// What came in this call.
    got: BTreeSet<String>,
    heard: Heard,
}

/// Where a file of a run belongs here: as `tar` had it, without a leading `/` and `..`.
fn local(run: &str, from: &str) -> Option<String> {
    if from.ends_with(&format!("/runs/{run}/out")) {
        return Some(format!("oms/{run}.out"));
    }
    let parts: Vec<_> = Path::new(from).components().collect();
    let odd = |c: &Component| !matches!(c, Component::Normal(_));
    let start = parts.iter().rposition(odd).map_or(0, |at| at + 1);
    let name: PathBuf = parts[start..].iter().collect();
    name.to_str().filter(|n| !n.is_empty()).map(String::from)
}

/// Gives a file that is whole the time it had there, and its name once all of it is on
/// disk: a power loss leaves no damaged file under that name.
fn put(part: &Path, to: &Path, time: i64) -> io::Result<()> {
    let away = Duration::from_secs(time.unsigned_abs());
    let time = match time {
        0.. => SystemTime::UNIX_EPOCH.checked_add(away),
        _ => SystemTime::UNIX_EPOCH.checked_sub(away),
    };
    let time = time.ok_or(io::ErrorKind::InvalidInput)?;
    let file = File::options().write(true).open(part)?;
    file.set_times(FileTimes::new().set_modified(time))?;
    file.sync_all()?;
    let parent = to.parent().ok_or(io::ErrorKind::InvalidInput)?;
    private_dir(parent).map_err(|e| io::Error::other(e.message))?;
    fs::rename(part, to)
}

/// What Git calls the content of these files, with no conversion of line ends.
async fn hashes(files: &[&Path]) -> Result<Vec<String>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let paths = files.iter().map(|f| format!("{}\n", f.display()));
    let (code, out, err) = process::capture(Spec {
        program: "git".into(),
        args: ["hash-object", "--no-filters", "--stdin-paths"]
            .map(Into::into)
            .into(),
        env: process::helper_env(&[]),
        merged: false,
        cwd: "/".into(),
        stdin: paths.collect::<String>().into_bytes(),
        hold_stdin: false,
        timeout: Duration::from_secs(24 * 3600),
    })
    .await?;
    let all: Vec<_> = out.lines().map(String::from).collect();
    if code != 0 || all.len() != files.len() {
        let why = format!("git could not read what came: {}", err.trim());
        return Err(Failure::new(FailureKind::CommandFailed, why));
    }
    Ok(all)
}

impl Files {
    async fn open(store: &Store, record: &Record, provisional: bool, turn: File) -> Result<Self> {
        let to = directory(store, record).0;
        let mut manifest = Manifest::of(record);
        let aside = to.with_extension("part");
        let mut old = manifest_at(&to);
        if let Some(old) = &mut old {
            if !old.belongs_to(record) {
                return Err(Failure::invalid(
                    "result manifest belongs to another run, attempt or project",
                ));
            }
            old.restore(&to).await?;
        }
        if let Some(old) = &old {
            manifest.collected = old.collected;
            manifest.collection_ms = old.collection_ms;
            manifest.completed_ms = old.completed_ms;
            manifest.tries = old.tries;
        }
        let rows = old.into_iter().flat_map(|m| m.files);
        let rows: BTreeMap<_, _> = rows.map(|r| (r.from.clone(), r)).collect();
        let (mut parts, mut serial) = (BTreeMap::new(), 0);
        let list = fs::read(aside.join("list")).unwrap_or_default();
        for line in String::from_utf8_lossy(&list).lines() {
            let mut words = line.splitn(4, ' ');
            let mut next = || words.next().unwrap_or_default();
            if let (Ok(n), Ok(size), Ok(time)) = (next().parse(), next().parse(), next().parse()) {
                serial = n;
                let file = aside.join(n.to_string());
                parts.insert(next().to_string(), Part { file, size, time });
            }
        }
        parts.retain(|_, p| p.len().is_some_and(|n| n <= p.size));
        let half = parts.keys();
        let half = half.filter_map(|f| Some((local(&manifest.run, f)?, f.clone())));
        let whole = rows.values();
        let whole = whole.filter_map(|r| Some((r.name.clone()?, r.from.clone())));
        Ok(Self {
            names: half.chain(whole).collect(),
            turn,
            to,
            aside,
            manifest,
            rows,
            parts,
            serial,
            provisional,
            over: BTreeSet::new(),
            got: BTreeSet::new(),
            heard: Heard::default(),
        })
    }

    /// Whether the file here is still the one that came.
    fn intact(&self, from: &str) -> bool {
        self.rows.get(from).is_some_and(|row| row.intact(&self.to))
    }

    /// What need not be sent: `SIZE TIME BYTES NAME`, and `-` for a file that is whole
    /// here. One that its run could still write is that only for the rest of the call.
    fn have(&self) -> String {
        let mut text = String::new();
        for (from, row) in &self.rows {
            if let (Some(name), Some(size), Some(time)) = (&row.name, row.size, row.modified_at)
                && (!row.provisional || self.got.contains(from))
                && self.to.join(name).symlink_metadata().is_ok()
            {
                text += &format!("{size} {time} - {from}\n");
            }
        }
        for (from, part) in &self.parts {
            if let Some(len) = part.len() {
                text += &format!("{} {} {len} {from}\n", part.size, part.time);
            }
        }
        text
    }

    fn miss(&mut self, from: String, why: &str) {
        let intact = self.intact(&from);
        let row = self.rows.entry(from.clone()).or_insert_with(|| Row {
            name: None,
            from: from.clone(),
            size: None,
            modified_at: None,
            level: Level::Failed,
            checksum: None,
            why: None,
            collected_at: None,
            provisional: false,
            local_stamp: None,
        });
        if !intact {
            row.level = Level::Failed;
        }
        row.why = Some(why.into());
        self.heard.missed.insert(from, why.into());
    }

    /// It is larger than what may still come by itself.
    fn stay(&mut self, from: String, size: u64, time: i64) {
        let why = "larger than what may come by itself".to_string();
        let intact = self.intact(&from);
        if let Some(row) = self.rows.get_mut(&from).filter(|_| intact) {
            row.level = Level::RemoteOnly;
            row.why = Some(format!("{why}; the file here came before the run ended"));
            return;
        }
        let row = Row {
            name: None,
            from: from.clone(),
            size: Some(size),
            modified_at: Some(time),
            level: Level::RemoteOnly,
            checksum: None,
            why: Some(why),
            collected_at: None,
            provisional: self.provisional,
            local_stamp: None,
        };
        self.rows.insert(from, row);
    }

    /// A finished file is never replaced: what is there now may be of another run.
    fn keep(&mut self, from: String, why: Option<String>) {
        let intact = self.intact(&from);
        let Some(row) = self.rows.get_mut(&from).filter(|_| intact) else {
            return self.miss(from, NOT_OURS);
        };
        row.level = match row.checksum {
            Some(_) => Level::Checksum,
            None => Level::Size,
        };
        let note = why.as_ref().map(|why| format!("{from}: {why}"));
        self.heard.kept.extend(note);
        row.why = why;
    }

    fn hear(&mut self, said: Word) {
        self.heard.open = None;
        if self.heard.trouble.is_some() {
            return;
        }
        let from = match &said {
            Word::File(.., from) | Word::Same(from) | Word::Differs(from) => from.clone(),
            Word::Stays(.., from) => from.clone(),
            Word::Bad(why, pattern) if why == "absent" => {
                self.heard.absent.insert(pattern.clone());
                return;
            }
            Word::Bad(_, from) => from.clone(),
            Word::Sum(sum, from) => {
                return self.heard.sums.push((from.clone(), sum.clone()));
            }
            Word::Later(ids) => {
                let ids = ids.split(' ').filter(|id| plain_id(id));
                let ids = ids.filter(|id| !self.over.contains(*id)).take(20);
                self.heard.later = ids.map(String::from).collect();
                return;
            }
            _ => return,
        };
        let odd = from.contains('\u{fffd}') || from.chars().any(char::is_control);
        let from = match odd {
            true => scrub::visible(&from, false),
            false => from,
        };
        self.heard.named.insert(from.clone());
        if self.heard.named.len() > MOST_FILES {
            let why = format!("more than {MOST_FILES} files came");
            self.heard.trouble = Some(Failure::new(FailureKind::MalformedOutput, why));
            return;
        }
        match said {
            _ if odd => self.miss(from, "its name cannot be used here"),
            Word::File(size, time, offset, _) => match self.barred(&from) {
                Some(why) => self.miss(from, &why),
                None => match self.begin(&from, size, time, offset) {
                    Ok(file) => self.heard.open = Some((file, size - offset)),
                    Err(e) => self.heard.trouble = Some(self.unwritten(&e.message)),
                },
            },
            Word::Stays(size, time, _) => self.stay(from, size, time),
            Word::Same(_) => self.keep(from, None),
            Word::Differs(_) => {
                let why = match &self.heard.later[..] {
                    [] => "changed there since".into(),
                    [one] => format!("overwritten there by {one}"),
                    all => format!("overwritten there by one of {}", all.join(", ")),
                };
                self.keep(from, Some(format!("{why}; the file here stays")));
            }
            Word::Bad(why, _) => {
                let why = match &*why {
                    "dangling" => "a link that leads nowhere",
                    "name" => "its name cannot be used here",
                    "unmatched" => "nothing there matches it",
                    _ => "it cannot be read there",
                };
                let whole = self.rows.get(&from).is_some_and(|r| !r.provisional);
                if whole && self.intact(&from) {
                    self.keep(from, Some(format!("{why} now; the file here stays")));
                } else {
                    self.miss(from, why);
                }
            }
            _ => {}
        }
    }

    /// Why this file can have no place here.
    fn barred(&mut self, from: &str) -> Option<String> {
        let Some(name) = local(&self.manifest.run, from) else {
            return Some("its name cannot be used here".into());
        };
        let taken = self.to.join(&name).symlink_metadata().is_ok();
        let owner = self.names.entry(name).or_insert_with(|| from.into());
        if owner != from {
            return Some(format!("it would have the same place here as {owner}"));
        }
        (taken && !self.intact(from)).then(|| NOT_OURS.into())
    }

    /// Opens what is kept of a file, or a new one when all of it comes.
    fn begin(&mut self, from: &str, size: u64, time: i64, offset: u64) -> Result<File> {
        let mut options = File::options();
        options.append(true).create(true).mode(0o600);
        if offset > 0 {
            let part = self.parts.get(from);
            let part = part.filter(|p| (p.size, p.time, p.len()) == (size, time, Some(offset)));
            let part = part.ok_or_else(|| Failure::invalid("it does not fit what is here"))?;
            return Ok(options.open(&part.file)?);
        }
        private_dir(&self.aside)?;
        if let Some(old) = self.parts.remove(from) {
            let _ = fs::remove_file(old.file);
        }
        self.serial += 1;
        // First the list: a line that names no file means nothing, and one that was cut
        // off ends where this one begins.
        let line = format!("\n{} {size} {time} {from}", self.serial);
        let mut list = options.open(self.aside.join("list"))?;
        list.write_all(line.as_bytes())?;
        let file = self.aside.join(self.serial.to_string());
        let open = options.open(&file)?;
        self.parts.insert(from.into(), Part { file, size, time });
        Ok(open)
    }

    fn unwritten(&self, why: &str) -> Failure {
        let why = format!("cannot write what comes to {}: {why}", self.aside.display());
        Failure::new(FailureKind::CommandFailed, why)
    }

    fn take(&mut self, bytes: &[u8]) -> bool {
        if let Some((file, left)) = &mut self.heard.open {
            self.heard.moved = true;
            let written = match left.checked_sub(bytes.len() as u64) {
                Some(rest) => {
                    *left = rest;
                    file.write_all(bytes).map_err(|e| e.to_string())
                }
                None => Err("a file is longer than was said".into()),
            };
            if let Err(why) = written {
                self.heard.trouble = Some(self.unwritten(&why));
            }
        }
        self.heard.trouble.is_none()
    }

    /// Compares what came with what is there and gives it its names. True when some of
    /// it has to come again; the `last` time that is given up.
    async fn settle(&mut self, last: bool) -> Result<bool> {
        let (mut whole, mut bad) = (Vec::new(), Vec::new());
        for (from, sum) in std::mem::take(&mut self.heard.sums) {
            let part = self.parts.get(&from);
            let Some(part) = part.filter(|_| !self.heard.missed.contains_key(&from)) else {
                continue;
            };
            if sum == "changed" || part.len() != Some(part.size) {
                bad.push((from, "it changed there while it was read"));
            } else {
                whole.push((from, sum));
            }
        }
        let summed = whole.iter().filter(|(_, sum)| sum != "-");
        let files: Vec<_> = summed.map(|(from, _)| &*self.parts[from].file).collect();
        let mut ours = hashes(&files).await?.into_iter();
        let mut good = Vec::new();
        for (from, sum) in whole {
            let id = if sum == "-" { None } else { ours.next() };
            // Two kinds of hash, as of two versions of Git, say nothing.
            let same_kind = |id: &&String| id.len() == sum.len();
            if id.as_ref().filter(same_kind).is_some_and(|id| *id != sum) {
                bad.push((from, "what came has another checksum than the file there"));
                continue;
            }
            let Some(part) = self.parts.remove(&from) else {
                continue;
            };
            let checksum = id.filter(|id| *id == sum);
            let row = Row {
                name: local(&self.manifest.run, &from),
                from: from.clone(),
                size: Some(part.size),
                modified_at: Some(part.time),
                level: match checksum {
                    Some(_) => Level::Checksum,
                    None => Level::Size,
                },
                checksum,
                why: None,
                collected_at: Some(crate::now()),
                provisional: self.provisional,
                local_stamp: None,
            };
            good.push((from.clone(), part, row.name.clone().unwrap_or_default()));
            self.rows.insert(from, row);
        }
        // First what they are: a row without a file is fetched again, and a file without
        // a row would be taken for the user's.
        self.save()?;
        // It goes on when nobody waits for it any more, so it keeps the turn itself.
        let (turn, to) = (self.turn.try_clone()?, self.to.clone());
        let placed = crate::blocking(move || {
            let _turn = turn;
            // The directory of all runs, where this one's was made.
            let top = to.parent().unwrap_or(&to);
            let mut dirs = BTreeSet::new();
            let mut placed = Vec::new();
            for (from, part, name) in good {
                let path = to.join(name);
                let done = put(&part.file, &path, part.time);
                let done = done.and_then(|()| path.symlink_metadata());
                let above = path.ancestors().skip(1).take_while(|d| d.starts_with(top));
                dirs.extend(above.map(PathBuf::from));
                placed.push((from, done.map(|meta| stamp(&meta))));
            }
            // The names too, before the manifest counts on them.
            for dir in dirs {
                let _ = File::open(dir).and_then(|d| d.sync_all());
            }
            Ok(placed)
        })
        .await?;
        for (from, done) in placed {
            match done {
                Ok(mark) => {
                    if let Some(row) = self.rows.get_mut(&from) {
                        row.local_stamp = Some(mark);
                    }
                    self.got.insert(from);
                }
                Err(e) => self.miss(from, &format!("it cannot be put in its place: {e}")),
            }
        }
        let again = !bad.is_empty();
        for (from, why) in bad {
            if let Some(part) = self.parts.remove(&from) {
                let _ = fs::remove_file(part.file);
            }
            if last {
                self.miss(from, why);
            }
        }
        Ok(again)
    }

    fn save(&mut self) -> Result<()> {
        self.manifest.files = self.rows.values().cloned().collect();
        self.manifest.later_runs = self.heard.later.clone();
        let text = serde_json::to_vec_pretty(&self.manifest).map_err(io::Error::from)?;
        write_atomic(&self.to.with_extension("json"), &text)
    }

    fn missing(&self) -> Option<String> {
        let (named, missed) = (self.heard.named.len(), &self.heard.missed);
        let here = named - missed.len();
        let mut text = format!("{here} of {named} files are in {}", self.to.display());
        text += &few(missed.iter().map(|(from, why)| format!("{from}: {why}")));
        (!missed.is_empty()).then(|| text + "; the same command goes on")
    }
}

/// The first of what a message names, and how many more there are.
fn few(all: impl ExactSizeIterator<Item = String>) -> String {
    let more = all.len().saturating_sub(NAMED);
    let named = all.take(NAMED);
    let mut text: String = named
        .map(|one| format!("; {}", scrub::redact(&one)))
        .collect();
    if more > 0 {
        text += &format!("; and {more} more");
    }
    text
}

fn home(store: &Store) -> PathBuf {
    store.remote().join("files")
}

/// Where the files of a run's last attempt are kept here, and which attempt that is.
fn directory(store: &Store, record: &Record) -> (PathBuf, Option<i64>) {
    let attempt = record.attempt();
    let id = &record.id;
    let name = attempt.map_or(id.clone(), |at| format!("{id}-{at}"));
    (home(store).join(name), attempt)
}

fn manifest_at(to: &Path) -> Option<Manifest> {
    let text = fs::read(to.with_extension("json")).ok()?;
    serde_json::from_slice(&text).ok()
}

/// What came of a run's last attempt: where it is, how much of its named results is here,
/// and for each file why [`open`] would not give it, if it would not.
pub fn manifest(
    store: &Store,
    record: &Record,
) -> Option<(PathBuf, Manifest, Vec<Option<String>>)> {
    let to = directory(store, record).0;
    let mut manifest = manifest_at(&to).filter(|m| m.belongs_to(record))?;
    manifest.collected = gathered(record, &to, Some(&manifest)).unwrap_or_default();
    let changed = |r: &Row| (!r.intact(&to)).then(|| CHANGED.to_string());
    let why = manifest.files.iter();
    let why = why.map(|r| r.withheld(record).or_else(|| changed(r)));
    let why = why.collect();
    Some((to, manifest, why))
}

/// One file of it, by its path there, if it is still as it came. No link is followed.
pub fn open(store: &Store, record: &Record, from: &str) -> Result<(File, Row)> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let to = directory(store, record).0;
    let manifest = manifest_at(&to).filter(|m| m.belongs_to(record));
    let mut rows = manifest.into_iter().flat_map(|m| m.files);
    let row = rows.find(|r| r.from == from);
    let row =
        row.ok_or_else(|| Failure::invalid(format!("this run has no fetched file `{from}`")))?;
    if let Some(why) = row.withheld(record) {
        return Err(Failure::invalid(why));
    }
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let reach = || {
        let mut fd = open(&to, flags | OFlags::DIRECTORY, Mode::empty()).ok()?;
        for part in Path::new(row.name.as_ref()?) {
            fd = openat(&fd, part, flags, Mode::empty()).ok()?;
        }
        let file = File::from(fd);
        row.holds(&file.metadata().ok()?).then_some(file)
    };
    let file = reach().ok_or_else(|| Failure::invalid(CHANGED))?;
    Ok((file, row))
}

/// Historical evidence for this exact attempt, not proof the files remain here.
pub(crate) fn collection(store: &Store, record: &Record) -> Option<Manifest> {
    if record.results.is_empty() {
        return None;
    }
    manifest_at(&directory(store, record).0)
        .filter(|m| m.collected == Collected::Complete && m.belongs_to(record))
}

/// In how many seconds the named results of a run that has ended may be tried again by
/// themselves, 0 for now; None when they are here or are given up. Each try that the
/// machine answered doubles the wait. One that it did not says nothing about the run: then
/// the machine itself is left alone for a while.
pub(super) fn retry_in(store: &Store, record: &Record) -> Option<i64> {
    let now = crate::now();
    if record.live() || record.results.is_empty() || record.seen_at < now - OWED {
        return None;
    }
    // They came once, and whoever removed them since did not want them back.
    if store.remote().join(format!("{}.read", record.id)).exists() {
        return None;
    }
    let to = directory(store, record).0;
    let manifest = manifest_at(&to);
    let tries = match &manifest {
        // Nothing of this run may take its place.
        Some(m) if !m.belongs_to(record) => return None,
        Some(m) if m.tries.is_none() && record.seen_at < now - 86_400 => return None,
        Some(m) => m.tries.unwrap_or(0),
        None => 0,
    };
    if tries >= TRIED {
        return None;
    }
    let known = to.with_extension("json");
    let tried = known.metadata().and_then(|m| m.modified()).ok();
    let tried = tried.and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
    let next = match tried.map(|at| at.as_secs() as i64) {
        Some(at) => at + (300 << tries.saturating_sub(1)),
        // Whoever followed a command to its end fetches them just now.
        None if record.slurm.is_none() => record.seen_at + 60,
        None => now,
    };
    let here = gathered(record, &to, manifest.as_ref())?;
    (here != Collected::Complete).then_some((next - now).max(0))
}

/// How often the machine has answered.
pub(super) fn tries(store: &Store, record: &Record) -> u32 {
    let known = manifest_at(&directory(store, record).0);
    known.and_then(|m| m.tries).unwrap_or(0)
}

/// A try that failed here counts like one that was answered, unless it was that too and
/// so counts already: `before` is how many there were.
pub(super) fn tried(store: &Store, record: &Record, before: u32) {
    // While another fetch runs, that one counts.
    let Ok(Some(_turn)) = store.lock(&format!("remote/files/{}.lock", record.id)) else {
        return;
    };
    let to = directory(store, record).0;
    let mut manifest = manifest_at(&to).unwrap_or_else(|| Manifest::of(record));
    if !manifest.belongs_to(record) || manifest.tries.unwrap_or(0) != before {
        return;
    }
    manifest.tries = Some(before + 1);
    if manifest.collected == Collected::None {
        manifest.collected = Collected::Partial;
    }
    // Where even that cannot be written, the run stays due.
    if let Ok(text) = serde_json::to_vec_pretty(&manifest) {
        let _ = write_atomic(&to.with_extension("json"), &text);
    }
}

/// Which of these runs there is room for: the preflight of one project's plain SSH retries. named()
/// rechecks under both locks. The sender counts its own partial bytes, so
/// credit just those directories, never a different Slurm submission.
pub(super) fn capacity(store: &Store, place: &str, due: &[String]) -> BTreeSet<String> {
    let root = home(store);
    let mut own: BTreeMap<_, u64> = due.iter().map(|id| (root.join(id), 0)).collect();
    let used = inventory(store, Some(place), None, |path, size| {
        if let Some(n) = own.get_mut(path) {
            *n = n.saturating_add(size);
        }
    })
    .bytes;
    let room = |id: &&String| {
        used < MOST_KEPT
            || (used != u64::MAX
                && own
                    .get(&root.join(id))
                    .is_some_and(|n| used.saturating_sub(*n) < MOST_KEPT))
    };
    due.iter().filter(room).cloned().collect()
}

/// One fetch of a run at a time. A display's look may have begun one just now.
async fn turn(store: &Store, id: &str, wait: Duration) -> Result<File> {
    private_dir(&home(store))?;
    let until = Instant::now() + wait;
    loop {
        if let Some(turn) = store.lock(&format!("remote/files/{id}.lock"))? {
            return Ok(turn);
        }
        if Instant::now() > until {
            return Err(Failure::invalid(format!(
                "another fetch of {id} is under way"
            )));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Usage is keyed by the same repository identity as runs. A missing or old
/// manifest cannot charge an unrelated project. No cleanup follows this scan.
#[derive(Default, Serialize)]
pub struct Inventory {
    pub files: usize,
    pub bytes: u64,
    pub projects: BTreeMap<String, Usage>,
}

#[derive(Default, Serialize)]
pub struct Usage {
    pub files: usize,
    pub bytes: u64,
    pub remaining: u64,
    pub largest: PathBuf,
    pub largest_bytes: u64,
}

pub fn kept(store: &Store) -> Inventory {
    inventory(store, None, None, |_, _| {})
}

/// Count completed and partial directories once. For a retry, exclude its own
/// directory because the sender already deducts that attempt's existing bytes.
fn inventory(
    store: &Store,
    place: Option<&str>,
    current: Option<PathBuf>,
    mut count: impl FnMut(&Path, u64),
) -> Inventory {
    let mut all = Inventory::default();
    for entry in fs::read_dir(home(store)).into_iter().flatten().flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let root = entry.path();
        let to = root.with_extension("");
        if current.as_ref() == Some(&to) {
            continue;
        }
        let project = manifest_at(&to)
            .map(|m| m.project)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let id = to.file_name()?.to_str()?.split('-').next()?;
                plain_id(id)
                    .then(|| load(store, id).ok().map(|r| r.place))
                    .flatten()
            })
            .unwrap_or_else(|| "unknown".into());
        if place.is_some_and(|p| project != p) {
            continue;
        }
        let usage = all.projects.entry(project).or_default();
        let mut dirs = vec![root.clone()];
        let mut size = 0u64;
        while let Some(dir) = dirs.pop() {
            for one in fs::read_dir(dir).into_iter().flatten().flatten() {
                match one.metadata() {
                    Ok(m) if m.is_dir() => dirs.push(one.path()),
                    Ok(m) if m.is_file() => {
                        size = size.saturating_add(m.len());
                        usage.files += 1;
                        all.files += 1;
                    }
                    _ => {}
                }
            }
        }
        count(&to, size);
        if size > usage.largest_bytes {
            usage.largest_bytes = size;
            usage.largest = root;
        }
        usage.bytes = usage.bytes.saturating_add(size);
        usage.remaining = MOST_KEPT.saturating_sub(usage.bytes);
        all.bytes = all.bytes.saturating_add(size);
    }
    all
}

pub(super) fn remaining(store: &Store, record: &Record) -> u64 {
    MOST_KEPT.saturating_sub(
        inventory(
            store,
            Some(&record.place),
            Some(directory(store, record).0),
            |_, _| {},
        )
        .bytes,
    )
}

/// Find the exact, verified checkpoint of the last Slurm attempt. The
/// execution node verifies the remote bytes again before handing them over.
pub(super) fn checkpoint(store: &Store, record: &Record) -> Option<(String, String, String)> {
    record.attempt()?;
    let mut checkpoints = record
        .required
        .iter()
        .filter(|p| p.ends_with("/checkpoint.json"));
    let path = checkpoints.next()?;
    if checkpoints.next().is_some() {
        return None;
    }
    required_text(store, record, path, 65536)
}

/// Read only a declared, verified output. Keep the read bounded even if
/// another process replaces the file after we checked its metadata.
pub(crate) fn required_text(
    store: &Store,
    record: &Record,
    path: &str,
    limit: u64,
) -> Option<(String, String, String)> {
    let (to, attempt) = directory(store, record);
    let m = manifest_at(&to)?;
    if !m.belongs_to(record) || m.tree.is_none() || !record.required.iter().any(|p| p == path) {
        return None;
    }
    let name = Path::new(record.inside.as_deref().unwrap_or_default()).join(path);
    let row = m.files.iter().find(|r| Path::new(&r.from) == name)?;
    if row.level != Level::Checksum
        || row.provisional
        || row.size? > limit
        || record.slurm.is_some() && row.modified_at? < attempt?
        || !row.intact(&to)
    {
        return None;
    }
    let mut text = String::new();
    let file = File::open(to.join(row.name.as_ref()?)).ok()?;
    file.take(limit + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 != row.size? {
        return None;
    }
    let path = Path::new(record.directory.as_deref()?).join(name);
    if !row.intact(&to) {
        return None;
    }
    Some((path.to_str()?.to_owned(), row.checksum.clone()?, text))
}

/// A pattern is best effort. Every explicitly required path needs a final,
/// locally checked copy from this exact submission.
fn required_ok(record: &Record, to: &Path, m: &Manifest) -> bool {
    record.required.iter().all(|path| {
        let inside = record.inside.as_deref().unwrap_or_default();
        let name = Path::new(inside).join(path);
        m.files.iter().any(|r| {
            Path::new(&r.from) == name
                && r.level == Level::Checksum
                && r.checksum.is_some()
                && !r.provisional
                && r.intact(to)
                && (record.slurm.is_none() || m.attempt.is_some_and(|t| r.modified_at >= Some(t)))
        })
    })
}

/// How much of the named results of a run's last attempt has come; none when its
/// project named none as it began, or when it never ran.
pub(super) fn collected(store: &Store, record: &Record) -> Option<Collected> {
    let to = directory(store, record).0;
    gathered(record, &to, manifest_at(&to).as_ref())
}

fn gathered(record: &Record, to: &Path, manifest: Option<&Manifest>) -> Option<Collected> {
    let named = !record.results.is_empty() && record.progress != Progress::Never;
    named.then(|| match manifest {
        None => Collected::None,
        Some(m) if !m.belongs_to(record) || !required_ok(record, to, m) => Collected::Partial,
        Some(m) => m.collected,
    })
}

/// Fetches the log and the named results of a run that has ended. True when none of
/// them is missing here any more: until then its output does not count as read, and
/// its copy waits. That it fails changes nothing about the run: whoever waits is told,
/// and gets the error. `sure` is whether the record is of the job's last run.
pub(super) async fn collect(
    link: &Link<'_>,
    record: &Record,
    sure: bool,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<bool> {
    // What a run may still write is not its result.
    if record.live() {
        return Ok(false);
    }
    match collected(link.store, record) {
        None => return Ok(true),
        Some(Collected::Complete) => {
            brought(link.store, record)
                .into_iter()
                .for_each(|text| on(Event::Note(text)));
            return Ok(true);
        }
        _ => {}
    }
    let id = &record.id;
    let (whole, mut text) = match named(link, record, sure, on).await {
        Ok((whole, text)) => (Ok(whole), text),
        Err(e) => {
            let text = format!("results not fetched yet: {}", e.message);
            (Err(e), text)
        }
    };
    if !matches!(whole, Ok(true)) {
        text += &format!(
            "; `oms attach {id}` tries again, `oms attach {id} --forget` gives them up, \
             and until then their copy there is kept"
        );
    }
    on(Event::Note(text));
    whole
}

/// Where the files are that came of a run, while they are there, and whether some of its
/// named results did not, or are too large to.
pub fn results(store: &Store, record: &Record) -> Option<(PathBuf, bool)> {
    let to = directory(store, record).0;
    let manifest = manifest_at(&to).filter(|m| to.is_dir() && m.belongs_to(record))?;
    let stay = |r: &Row| r.level == Level::RemoteOnly;
    let some = manifest.collected == Collected::Partial
        || manifest.files.iter().any(stay)
        || !required_ok(record, &to, &manifest);
    Some((to, some))
}

/// What is said of named results that are not all here; None when nothing is missing. When
/// they come is not told: that needs a timer or an open Pi.
pub(crate) fn pending(store: &Store, record: &Record) -> Option<String> {
    let read = store.remote().join(format!("{}.read", record.id));
    if record.live()
        || matches!(collected(store, record), None | Some(Collected::Complete))
        || read.exists()
    {
        return None;
    }
    Some(match retry_in(store, record) {
        Some(_) => "results not all here yet".into(),
        None => format!(
            "results did not all come; `oms attach {}` tries again or says why",
            record.id
        ),
    })
}

/// Where all of it is that came before, as when nobody was there to be told.
pub(super) fn brought(store: &Store, record: &Record) -> Option<String> {
    let to = directory(store, record).0;
    let Manifest {
        files: rows,
        collected,
        ..
    } = manifest_at(&to).filter(|m| m.belongs_to(record))?;
    if rows.is_empty() {
        return None;
    }
    if !to.is_dir() && rows.iter().any(|r| r.name.is_some()) {
        return Some(format!(
            "results: they came to {} and are not there any more; `oms attach {} --get PATH` \
             fetches them again",
            to.display(),
            record.id
        ));
    }
    let mut text = format!("results: in {}", to.display());
    let stay = rows.iter().filter(|r| r.level == Level::RemoteOnly);
    let stay: Vec<_> = stay.map(|r| r.from.clone()).collect();
    if !stay.is_empty() {
        text += &format!("; {} too large, only there", stay.len());
        text += &few(stay.into_iter());
    }
    if collected == Collected::Partial {
        text += "; not all of them came";
    }
    Some(text)
}

async fn named(
    link: &Link<'_>,
    record: &Record,
    sure: bool,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<(bool, String)> {
    let mine = turn(link.store, &record.id, TURN * 60).await?;
    if collected(link.store, record) == Some(Collected::Complete) {
        return Ok((true, brought(link.store, record).unwrap_or_default()));
    }
    let key = crate::cache::name("project", &[&record.place]);
    let _project = turn(link.store, &key, TURN).await?;
    let room = remaining(link.store, record);
    if room == 0 {
        return Err(Failure::invalid(format!(
            "{} holds {} GiB of fetched files; inspect this project with `oms storage`",
            record.place,
            MOST_KEPT >> 30
        )));
    }
    let there = record.directory.as_deref();
    let rows = record.slurm.iter().flat_map(|s| &s.rows);
    // A log in the run's directory goes by its name there.
    let logs = rows.flat_map(|r| [&r.output, &r.errors]).flatten();
    let logs = logs.map(|log| {
        let inside = there.and_then(|dir| log.strip_prefix(dir)?.strip_prefix('/'));
        inside.map_or(log.clone(), |name| format!("./{name}"))
    });
    let there = Path::new(there.unwrap_or_default());
    let logs = logs.collect::<Vec<_>>().join("\n");
    let most = room.min(record.results_max_mb << 20).to_string();
    // One that failed may have written none of them. Not every command writes some, but
    // those of a job may only be late: another computer wrote them.
    let strict = match (&record.progress, &record.slurm) {
        (Progress::Ended(0), None) => "absent",
        (Progress::Ended(0), Some(_)) => "unmatched",
        _ => "",
    };
    // The grant can change while waiting for the run or project lock. Check
    // before recording an attempt as well as before each new SSH connection.
    link.check_collection()?;
    let by_itself = Some([&*most, &*logs, strict]);
    let files = bring(link, record, !sure, &record.results, by_itself, mine, on).await?;
    let missed = &files.heard.missed;
    let now = |from: &String| files.heard.named.contains(from) && !missed.contains_key(from);
    let stay = files.rows.values();
    let stay = stay.filter(|r| r.level == Level::RemoteOnly && now(&r.from));
    let stay: Vec<_> = stay
        .map(|r| {
            let size = r.size.unwrap_or(0).div_ceil(1 << 20);
            format!("{} ({size} MB)", there.join(&r.from).display())
        })
        .collect();
    let here = files.heard.named.len() - missed.len() - stay.len();
    let one = if here == 1 { "file" } else { "files" };
    let mut text = format!("results: {here} {one} in {}", files.to.display());
    if !stay.is_empty() {
        text += &format!("; {} too large, only there", stay.len());
        text += &few(stay.into_iter());
    }
    text += &few(missed.iter().map(|(from, why)| format!("{from}: {why}")));
    let absent = files.heard.absent.iter();
    text += &few(absent.map(|pattern| format!("nothing there matches {pattern}")));
    let slurm = record.slurm.as_ref();
    let logs = slurm.map_or(0, |s| s.rows.iter().filter(|r| r.output.is_some()).count());
    if let Some(slurm) = slurm.filter(|s| s.tasks_seen.max(1) > logs as u64) {
        let (some, all) = (logs, slurm.tasks_seen.max(1));
        text += &format!("; the logs of {some} of its {all} tasks");
    }
    if !sure {
        text += "; they may be of another run of the job";
    }
    let whole = files.manifest.collected == Collected::Complete;
    if !required_ok(record, &files.to, &files.manifest) {
        text += "; required results missing or unverified";
    }
    Ok((whole, text))
}

/// Brings files of a run's directory here. What is here already is not sent again, and
/// nothing changes about the run itself.
pub async fn fetch(
    store: &Store,
    cfg: &Config,
    id: &str,
    paths: &[String],
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<Fetched> {
    let record = load(store, id)?;
    let here = brought(store, &record);
    get(store, cfg, record, paths, on).await.map_err(|mut e| {
        e.message += &here.map_or(String::new(), |text| format!("; {text}"));
        e
    })
}

async fn get(
    store: &Store,
    cfg: &Config,
    mut record: Record,
    paths: &[String],
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<Fetched> {
    let id = &*record.id.clone();
    let name = record.machine.clone();
    let link = Link::new(store, &name, machines::known(cfg, &name)?);
    machines::same_device(store, &name, link.machine).await?;
    link.held(&record)?;
    let mine = turn(store, id, TURN).await?;
    // Slurm may have started the job again: then these are files of another attempt.
    let sure = if record.live() {
        let reading = look(&link, true, 0).await?;
        record = load(store, id)?;
        reading.error.is_none()
    } else {
        again(&link, &mut record, on).await?
    };
    let provisional = !sure || record.live();
    if provisional {
        on(Event::Note(
            "it may still write these files, so each call fetches them anew".into(),
        ));
    }
    let files = bring(&link, &record, provisional, paths, None, mine, on).await?;
    Ok(Fetched {
        missing: files.missing(),
        directory: files.to,
        manifest: files.manifest,
    })
}

/// The file of a run that `path` names as `attach --get` would, or by the path of its copy
/// here, fetched now if it has not come; and whether only that run can have written it: other
/// runs use the directory too, as may the user, so its path there has to name the run. None
/// for a file of elsewhere here.
pub async fn file(
    store: &Store,
    cfg: &Config,
    id: &str,
    path: &Path,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<Option<(PathBuf, bool)>> {
    let record = load(store, id)?;
    let to = directory(store, &record).0;
    let whole = |path: &Path| path.canonicalize().unwrap_or(path.into());
    let came = whole(path).strip_prefix(whole(&to)).ok().map(PathBuf::from);
    let mut kept = manifest_at(&to);
    if let Some(m) = &mut kept {
        if !m.belongs_to(&record) {
            return Err(Failure::invalid("result manifest does not match this run"));
        }
        m.restore(&to).await?;
    }
    let copy = kept.as_ref().zip(came).and_then(|(kept, name)| {
        let is = |r: &&Row| r.name.as_deref().map(Path::new) == Some(&name);
        Some(kept.files.iter().find(is)?.from.clone())
    });
    // Also one that somebody put among the results here.
    let elsewhere = copy.is_none() && path.is_file();
    if elsewhere && path.is_absolute() {
        return Ok(None);
    }
    let named = copy.unwrap_or_else(|| path.display().to_string().replace("$OMS_RUN", id));
    let named = named.trim_start_matches("./");
    // From where it ran, then from the top, as there.
    let inside = record.inside.as_deref().unwrap_or_default();
    let below = format!("{inside}/{named}");
    let here = |manifest: &Manifest| {
        let row = |name| manifest.files.iter().find(|r| r.from == name);
        let row = row(below.trim_start_matches('/')).or_else(|| row(named))?;
        let same = row.intact(&to)
            && (record.slurm.is_none()
                || manifest
                    .attempt
                    .is_some_and(|at| row.modified_at >= Some(at)))
            && !row.provisional
            && row.level == Level::Checksum
            && row.checksum.is_some()
            && manifest.belongs_to(&record);
        same.then_some((to.join(row.name.as_ref()?), row.from.contains(id)))
    };
    if let Some(found) = kept.and_then(|kept| here(&kept)) {
        return Ok(Some(found));
    }
    let got = fetch(store, cfg, id, &[named.into()], on).await;
    // One that did not come now leaves the copy of while it ran, which is not its last.
    let came = got.as_ref().ok().filter(|got| got.missing.is_none());
    match came.and_then(|got| here(&got.manifest)) {
        None if !elsewhere => {
            let missing = got?.missing;
            let missing = missing.unwrap_or_else(|| "it is no single file".into());
            let text = format!("{named} did not come: {missing}");
            Err(Failure::invalid(text))
        }
        found => Ok(found),
    }
}

/// `by_itself` is there for results that nobody asked for now: the most bytes that may
/// come, the logs of a job, one a line, and how to call a pattern that nothing matches.
async fn bring(
    link: &Link<'_>,
    record: &Record,
    provisional: bool,
    paths: &[String],
    by_itself: Option<[&str; 3]>,
    turn: File,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<Files> {
    let began_collecting = Instant::now();
    let mut files = Files::open(link.store, record, provisional, turn).await?;
    // Both by the clock there, in whole seconds: one of the same second may have been later.
    let slurm = record.slurm.iter().flat_map(|s| &s.rows);
    let began = slurm.filter_map(|r| r.submitted_at).min();
    if let Some(began) = began.or(record.began_at) {
        let before = |r: &Record| {
            r.machine == record.machine && !r.live() && r.ended_at.is_some_and(|at| at < began)
        };
        let before = super::records(link.store).into_iter().filter(before);
        files.over = before.map(|r| r.id).collect();
    }
    // The user follows this one himself: its tries begin anew.
    let anew = by_itself.is_some() && link.collection.is_none();
    if anew {
        files.manifest.tries = Some(0);
    }
    // A machine that does not answer moves no other time than that of the first try.
    if anew || by_itself.is_some() && files.manifest.collected == Collected::None {
        files.manifest.collected = Collected::Partial;
        files.save()?;
    }
    let mut counted = by_itself.is_none();
    let home = home(link.store);
    let [bytes, logs, strict] = by_itself.unwrap_or_default();
    let required = record.required.join("\n");
    let (mut tries, mut links, mut pause) = (0, 0, Duration::from_secs(2));
    let (mut met, mut last) = (false, false);
    loop {
        files.heard = Heard::default();
        let have = files.have();
        let disk = rustix::fs::statvfs(&home).map_err(io::Error::from)?;
        let room = disk.f_bavail.saturating_mul(disk.f_frsize);
        let room = room.saturating_sub(SPARE).to_string();
        let most = MOST_FILES.to_string();
        let vars = [
            ("DO", "get"),
            ("PROJECT", &*record.place),
            ("ID", &*record.id),
            ("HAVE", &have),
            ("ROOM", &room),
            ("FILES", &most),
            ("MOST", bytes),
            ("LOGS", logs),
            ("REQUIRED", &required),
            ("STRICT", strict),
        ];
        let mut ended = None;
        let shared = Mutex::new(&mut files);
        let mut said = |line: &str| {
            let mut files = shared.lock().unwrap();
            if !std::mem::replace(&mut counted, true) {
                files.manifest.collected = Collected::Partial;
                files.manifest.tries = Some(files.manifest.tries.unwrap_or(0) + 1);
                files.heard.trouble = files.save().err();
            }
            match word(line) {
                end @ (Word::End(_) | Word::No(_) | Word::Never) => ended = Some(end),
                other => files.hear(other),
            }
        };
        let mut bytes = |more: &[u8]| shared.lock().unwrap().take(more);
        let contact = link.contact(&vars, paths, &mut said, &mut bytes).await?;
        files.heard.open = None;
        // What went wrong here is why the connection ended.
        if let Some(trouble) = files.heard.trouble.take() {
            return Err(trouble);
        }
        let failed = |why: String| Failure::new(FailureKind::TransportError, why);
        let why = match contact {
            Contact::Said => {
                if settled(contact, ended)? != Progress::Ended(0) {
                    return Err(failed("no clear answer".into()));
                }
                if !files.settle(last).await? || last {
                    break;
                }
                last = true;
                continue;
            }
            Contact::Refused(_, why) if !met => return Err(failed(why)),
            Contact::Refused(_, why) => why,
            Contact::Broke(why, heard) => {
                met |= heard;
                why
            }
        };
        links += 1;
        tries += 1;
        if files.heard.moved {
            (tries, pause) = (0, Duration::from_secs(2));
        }
        if tries >= TRIES || links >= MOST_LINKS {
            let kept = match files.parts.is_empty() {
                true => "",
                false => "; what has come is kept, and the same command goes on from there",
            };
            return Err(failed(format!("{why}{kept}")));
        }
        on(Event::Note(format!("{why}; connecting again")));
        tokio::time::sleep(pause).await;
        pause *= 2;
    }
    private_dir(&files.to)?;
    if by_itself.is_some() {
        // What an earlier try did not find, and this one did not miss.
        let named = &files.heard.named;
        files
            .rows
            .retain(|from, row| row.name.is_some() || named.contains(from));
        if files.heard.missed.is_empty() && !provisional {
            files.manifest.collected = Collected::Complete;
        }
    }
    if !record.required.is_empty() {
        files.manifest.files = files.rows.values().cloned().collect();
        if !required_ok(record, &files.to, &files.manifest) {
            files.manifest.collected = Collected::Partial;
        }
    }
    let collected = by_itself.is_some() && files.manifest.collected == Collected::Complete;
    if collected {
        if files.manifest.collection_ms.is_none() {
            files
                .manifest
                .completed_ms
                .get_or_insert_with(crate::millis);
        }
        files.manifest.collection_ms = began_collecting.elapsed().as_millis().try_into().ok();
    }
    files.save()?;
    if collected
        && let Some(ms) = files.manifest.collection_ms
        && (record.slurm.is_none() || record.attempt().is_some_and(|at| at > 0))
    {
        crate::usage::request::collected(link.store, &record.id, record.attempt(), ms);
    }
    if files.parts.is_empty() {
        let _ = fs::remove_dir_all(&files.aside);
    }
    for note in files.heard.kept.iter().take(NAMED) {
        on(Event::Note(scrub::redact(note).into_owned()));
    }
    if !files.heard.later.is_empty() && !files.got.is_empty() {
        let later = files.heard.later.join(", ");
        on(Event::Note(format!(
            "these runs used the same directory at the same time or since, so files may be theirs: {later}"
        )));
    }
    Ok(files)
}
