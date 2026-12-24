//! Brings files of a run here, into one directory for each run and attempt. A file is
//! sent once: what came of it before a connection broke is kept aside, and the next one
//! goes on from there. It gets its name only when it is whole and, where Git is there,
//! has the same checksum. No link is ever made here.

use super::{
    Contact, Event, Link, Progress, TRIES, Word, again, load, look, machines, settled, word,
};
use crate::{
    config::Config,
    process::{self, Spec},
    scrub,
    store::{Store, plain_id, private_dir, write_atomic},
    types::{Failure, FailureKind, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, FileTimes},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime},
};

const MOST_FILES: usize = 5000;
/// Connections of one call that break, also when each of them brought something.
const MOST_LINKS: u32 = 500;
/// Bytes that the disk here keeps free.
const SPARE: u64 = 64 << 20;
/// Files that a message names.
const NAMED: usize = 5;
const NOT_OURS: &str =
    "the file here is not the one that was fetched; move it away to fetch it again";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Git gave its content the same hash there and here.
    Checksum,
    /// It is only as long as the one there.
    Size,
    /// It did not come, or what is here now is not what came.
    Failed,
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
}

/// What came of a run, kept beside the directory.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub run: String,
    /// When Slurm had last submitted the job.
    pub attempt: Option<i64>,
    pub machine: String,
    /// The run's directory there.
    pub directory: Option<String>,
    /// Runs that used the same copy since, some of them.
    pub later_runs: Vec<String>,
    pub files: Vec<Row>,
}

pub struct Fetched {
    pub directory: PathBuf,
    pub manifest: Manifest,
    /// Which files are not here, and why.
    pub missing: Option<String>,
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
    /// What came in this call.
    got: BTreeSet<String>,
    heard: Heard,
}

/// Where a file belongs here: as `tar` had it, without a leading `/` and `..`.
fn local(from: &str) -> Option<String> {
    let parts: Vec<_> = Path::new(from).components().collect();
    let odd = |c: &Component| !matches!(c, Component::Normal(_));
    let start = parts.iter().rposition(odd).map_or(0, |at| at + 1);
    let name: PathBuf = parts[start..].iter().collect();
    name.to_str().filter(|n| !n.is_empty()).map(String::from)
}

/// Gives a file that is whole the time it had there, and its name.
fn put(part: &Path, to: &Path, time: i64) -> io::Result<()> {
    let away = Duration::from_secs(time.unsigned_abs());
    let time = match time {
        0.. => SystemTime::UNIX_EPOCH.checked_add(away),
        _ => SystemTime::UNIX_EPOCH.checked_sub(away),
    };
    let time = time.ok_or(io::ErrorKind::InvalidInput)?;
    let file = File::options().write(true).open(part)?;
    file.set_times(FileTimes::new().set_modified(time))?;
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
    fn open(to: PathBuf, manifest: Manifest, provisional: bool) -> Self {
        let aside = to.with_extension("part");
        let old = fs::read(to.with_extension("json")).ok();
        let old = old.and_then(|t| serde_json::from_slice::<Manifest>(&t).ok());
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
        let half = parts.keys().filter_map(|f| Some((local(f)?, f.clone())));
        let whole = rows.values();
        let whole = whole.filter_map(|r| Some((r.name.clone()?, r.from.clone())));
        Self {
            names: half.chain(whole).collect(),
            to,
            aside,
            manifest,
            rows,
            parts,
            serial,
            provisional,
            got: BTreeSet::new(),
            heard: Heard::default(),
        }
    }

    /// Whether the file here is still the one that came.
    fn intact(&self, from: &str) -> bool {
        let row = self.rows.get(from);
        let Some((row, name)) = row.and_then(|r| Some((r, r.name.as_ref()?))) else {
            return false;
        };
        self.to.join(name).symlink_metadata().is_ok_and(|m| {
            m.is_file()
                && Some(m.len()) == row.size
                && (Some(m.mtime()), m.mtime_nsec()) == (row.modified_at, 0)
        })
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
        });
        if !intact {
            row.level = Level::Failed;
        }
        row.why = Some(why.into());
        self.heard.missed.insert(from, why.into());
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
            Word::Bad(_, from) => from.clone(),
            Word::Sum(sum, from) => {
                return self.heard.sums.push((from.clone(), sum.clone()));
            }
            Word::Later(ids) => {
                let ids = ids.split(' ').filter(|id| plain_id(id)).take(20);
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
        let Some(name) = local(from) else {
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
                name: local(&from),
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
            };
            good.push((from.clone(), part, row.name.clone().unwrap_or_default()));
            self.rows.insert(from, row);
        }
        // First what they are: a row without a file is fetched again, and a file without
        // a row would be taken for the user's.
        self.save()?;
        for (from, part, name) in good {
            match put(&part.file, &self.to.join(name), part.time) {
                Ok(()) => drop(self.got.insert(from)),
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
        for (from, why) in missed.iter().take(NAMED) {
            text += &format!("; {}", scrub::redact(&format!("{from}: {why}")));
        }
        if missed.len() > NAMED {
            text += &format!("; and {} more", missed.len() - NAMED);
        }
        (!missed.is_empty()).then(|| text + "; the same command goes on")
    }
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
    let mut record = load(store, id)?;
    let name = record.machine.clone();
    let link = Link::new(store, &name, machines::known(cfg, &name)?);
    let home = store.remote().join("files");
    private_dir(&home)?;
    let turn = store.lock(&format!("remote/files/{id}.lock"))?;
    let _turn =
        turn.ok_or_else(|| Failure::invalid(format!("another fetch of {id} is under way")))?;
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
    let rows = record.slurm.iter().flat_map(|s| &s.rows);
    let attempt = rows.filter_map(|r| r.submitted_at).max();
    let to = home.join(attempt.map_or(id.into(), |at| format!("{id}-{at}")));
    let manifest = Manifest {
        schema: 1,
        run: id.into(),
        attempt,
        machine: name.clone(),
        directory: record.directory.clone(),
        later_runs: Vec::new(),
        files: Vec::new(),
    };
    let mut files = Files::open(to, manifest, provisional);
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
            ("ID", id),
            ("HAVE", &have),
            ("ROOM", &room),
            ("FILES", &most),
        ];
        let mut ended = None;
        let shared = Mutex::new(&mut files);
        let mut said = |line: &str| match word(line) {
            end @ (Word::End(_) | Word::No(_) | Word::Never) => ended = Some(end),
            other => shared.lock().unwrap().hear(other),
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
    files.save()?;
    if files.parts.is_empty() {
        let _ = fs::remove_dir_all(&files.aside);
    }
    for note in files.heard.kept.iter().take(NAMED) {
        on(Event::Note(scrub::redact(note).into_owned()));
    }
    if !files.heard.later.is_empty() && !files.got.is_empty() {
        let later = files.heard.later.join(", ");
        on(Event::Note(format!(
            "these runs used the same copy since, so files may be theirs: {later}"
        )));
    }
    Ok(Fetched {
        missing: files.missing(),
        directory: files.to,
        manifest: files.manifest,
    })
}
