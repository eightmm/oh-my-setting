//! What is followed while nobody looks: for which place, and by which result rules, the
//! user follows a run, and until when it is asked for by itself. A name in the settings can
//! come to mean another machine meanwhile, and one that does not know a run would settle it
//! as lost.

use super::{
    By, Collected, Event, Link, PACE, Progress, Record, accounting,
    fetch::{brought, collected, retry_in},
    load,
    records::outcome,
    tend,
};
use crate::{
    cluster,
    config::{Config, Paths, Project},
    machines::{self, State},
    projects, scrub,
    store::{self, Store, plain_id, write_atomic},
    types::{Failure, FailureKind, Instruction, Result, RunStatus},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// Looks in a row that nobody answered, after which a machine is given up: eight days at the
/// longest pause. Not days, which would also pass while this computer is off.
const DEAF: u32 = 700;
/// Seconds without news after which a run is given up that its machine answers without. Also
/// how long after its start a job on hold may still be let go with nobody there.
const SILENT: i64 = 7 * 86_400;
/// How long a mark may be without its record: a start has died then.
const STARTS: Duration = Duration::from_secs(60);
/// Seconds that the end of a run waits for its named results before it is told without them.
const RESULTS: i64 = 600;
/// Ends that are told at once.
const MOST_NEWS: usize = 20;

#[derive(PartialEq, Serialize, Deserialize)]
struct Grant {
    /// In plain words, so that a refusal can say what to restore.
    host: String,
    root: String,
    /// A digest of what the machine runs before a command and of the result rules.
    policy: String,
}

fn file(store: &Store, id: &str) -> PathBuf {
    store.remote().join(format!("{id}.follow"))
}

impl Grant {
    fn of(link: &Link<'_>, cfg: &Config, record: &Record) -> Result<Self> {
        let policy = (&link.machine.setup, cfg.results(&record.project));
        let policy = serde_json::to_string(&policy).map_err(|e| Failure::invalid(e.to_string()))?;
        Ok(Self {
            host: link.machine.host(link.name).into(),
            root: link.machine.root.clone(),
            policy: Instruction::digest(&policy),
        })
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Mark {
    #[serde(flatten)]
    grant: Grant,
    /// Where the user started it. A job is let go with nobody there by the rules of the
    /// project there. Without it, as in older marks, by nobody but the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    /// Why it was not let go the last time that nobody was there, since the user attached it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refused: Option<Failure>,
}

fn granted(store: &Store, id: &str) -> Option<Mark> {
    serde_json::from_slice(&std::fs::read(file(store, id)).ok()?).ok()
}

/// When its mark was written last.
pub(super) fn written(store: &Store, id: &str) -> Option<SystemTime> {
    std::fs::metadata(file(store, id)).ok()?.modified().ok()
}

/// Whether only the user can have it tried again, as what stands against it does not pass by
/// itself. A session goes on with one over a limit: it cancels that.
pub(super) fn given_up(store: &Store, id: &str, by: By) -> bool {
    let refused = granted(store, id).and_then(|mark| mark.refused);
    refused.is_some_and(|e| match e.kind {
        FailureKind::PermissionDenied | FailureKind::CommandFailed => true,
        FailureKind::LimitReached => by == By::Timer,
        _ => false,
    })
}

/// Keeps why a job on hold was not let go with nobody there.
pub(super) fn refuse(store: &Store, id: &str, e: &Failure) {
    let held = |r: Record| r.live() && r.slurm.is_some_and(|s| s.held);
    let mark = granted(store, id).filter(|_| load(store, id).is_ok_and(held));
    let Some(mut mark) = mark else { return };
    mark.refused = Some(Failure::new(e.kind, scrub::tail(&e.message, 300)));
    // What cannot be kept is found out again.
    if let Ok(text) = serde_json::to_vec(&mark) {
        let _ = write_atomic(&file(store, id), &text);
    }
}

/// From where a job on hold may be let go with nobody there. Else why not now, and nothing
/// where only the user can change that.
pub(super) fn home(
    store: &Store,
    cfg: &Config,
    record: &Record,
) -> std::result::Result<PathBuf, Option<String>> {
    let cwd = granted(store, &record.id).and_then(|mark| mark.cwd);
    let cwd = PathBuf::from(cwd.ok_or(None)?);
    if given_up(store, &record.id, By::Timer) {
        return Err(None);
    }
    if !cwd.is_dir() {
        // Its disk may not be there yet after a start of this computer.
        return Err(Some("the directory it was started in is not there".into()));
    }
    let project = Project::load(&cwd).map_err(|e| Some(e.message))?;
    let root = cwd.ancestors().find(|dir| dir.join(".git").exists());
    let place = record.checkout_place.as_ref().unwrap_or(&record.place);
    let ours = root.and_then(projects::key).as_ref() == Some(place);
    let machine = machines::allowed(cfg, &record.machine, project.bars(&record.machine));
    let may = machine.is_ok_and(|m| m.submit.is_some());
    (ours && may).then_some(cwd).ok_or(None)
}

/// The user started or attached it: this place and these rules hold for it from now on.
/// `cwd` is where he started it. Written only when that changes. The run itself goes on without.
pub(super) fn grant(
    link: &Link<'_>,
    cfg: &Config,
    record: &Record,
    cwd: Option<&Path>,
    on: &mut (dyn FnMut(Event) + Send),
) {
    let write = || -> Result<()> {
        let old = granted(link.store, &record.id);
        let cwd = cwd.and_then(Path::to_str).map(String::from);
        let now = Mark {
            grant: Grant::of(link, cfg, record)?,
            cwd: cwd.or_else(|| old.as_ref()?.cwd.clone()),
            refused: None,
        };
        if old.as_ref() == Some(&now) {
            return Ok(());
        }
        let now = serde_json::to_vec(&now).map_err(|e| Failure::invalid(e.to_string()))?;
        write_atomic(&file(link.store, &record.id), &now)?;
        // Its name too. Not every file system can.
        let _ = File::open(link.store.remote()).and_then(|d| d.sync_all());
        Ok(())
    };
    if let Err(e) = write() {
        let (id, why) = (&record.id, e.message);
        on(Event::Note(format!(
            "nobody follows {id} once OMS ends: {why}"
        )));
    }
}

/// The host and root it was started on, when its machine's name means others now. None
/// where nothing says so, and for one that has ended and owes nothing any more.
pub(super) fn moved(link: &Link<'_>, record: &Record) -> Option<(String, String)> {
    let then = granted(link.store, &record.id)?.grant;
    let same = then.host == link.machine.host(link.name) && then.root == link.machine.root;
    let open = || record.live() || retry_in(link.store, record).is_some();
    (!same && open()).then_some((then.host, then.root))
}

pub(super) fn revoke(store: &Store, id: &str) {
    let _ = std::fs::remove_file(file(store, id));
}

/// Held by a client that follows a command: nobody else need look at it meanwhile. The
/// kernel lets go of it when the client dies.
pub(super) fn mine(store: &Store, id: &str) -> Option<File> {
    let file = File::options().write(true).open(file(store, id)).ok()?;
    // Shared, as several may follow it. It waits only while `followed` tries it.
    file.lock_shared().ok().map(|()| file)
}

/// Names the Pi session that is told of the end of a run. A client that is about to show it
/// that end holds a lock on this file, so what is there is never replaced by another file.
fn mark(store: &Store, id: &str) -> PathBuf {
    store.remote().join(format!("{id}.tell"))
}

/// The Pi session that runs this. One that Pi does not save, as of a worker, nobody opens again.
fn session() -> Option<String> {
    std::env::var_os("PI_SESSION_FILE")?;
    std::env::var("PI_SESSION_ID").ok().filter(|id| named(id))
}

fn named(session: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_');
    (1..=128).contains(&session.len()) && session.bytes().all(plain)
}

/// Whose it is, read from the open mark: none once somebody removed it.
fn whose(file: &File) -> Option<String> {
    use std::{io::Read, os::unix::fs::MetadataExt};
    let mut text = String::new();
    let there = file.metadata().ok()?.nlink() > 0;
    file.take(256).read_to_string(&mut text).ok()?;
    let line = text.lines().next().unwrap_or_default();
    there.then(|| line.to_string())
}

/// The session that starts a run is told of its end, unless this client shows it first.
pub(super) fn tell(store: &Store, id: &str, on: &mut (dyn FnMut(Event) + Send)) -> Option<File> {
    let session = session()?;
    match write_atomic(&mark(store, id), format!("{session}\n").as_bytes()) {
        Ok(()) => show(store, id),
        Err(e) => {
            on(Event::Note(format!(
                "this session is not told when {id} ends: {e}"
            )));
            None
        }
    }
}

/// Held by a client of that session which waits for the end: only one of the two tells it.
pub(super) fn show(store: &Store, id: &str) -> Option<File> {
    let file = File::open(mark(store, id)).ok()?;
    file.lock_shared().ok()?;
    (whose(&file)? == session()?).then_some(file)
}

/// `held` is of a client that says how the run ended, or in its failure that it never began.
/// Any other failure says nothing of the end, and the session is still told.
pub(super) fn shown(held: Option<&File>, store: &Store, record: &Record, failed: bool) {
    let never = record.progress == Progress::Never;
    if held.is_some() && !record.live() && (!failed || never) {
        heard(store, &record.id);
    }
}

/// Its session knows the end, or nobody is to be told any more.
pub(crate) fn heard(store: &Store, id: &str) {
    let _ = std::fs::remove_file(mark(store, id));
}

/// Whether the session that runs this is told when it ends, and somebody asks for that end.
pub fn tells(store: &Store, id: &str) -> bool {
    show(store, id).is_some() && granted(store, id).is_some()
}

/// Another session goes on with the work of the one that started it.
pub(crate) fn pass_on(store: &Store, id: &str, session: &str) -> Result<()> {
    use std::io::Write;
    if !plain_id(id) || !named(session) {
        return Err(Failure::invalid("take needs a remote run and a session"));
    }
    let mut file = match File::options().write(true).open(mark(store, id)) {
        Ok(file) => file,
        // It was told meanwhile.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    // The line first: a reader between the two finds one name or the other.
    let line = format!("{session}\n");
    file.write_all(line.as_bytes())?;
    Ok(file.set_len(line.len() as u64)?)
}

fn marks(store: &Store) -> impl Iterator<Item = std::fs::DirEntry> {
    std::fs::read_dir(store.remote())
        .into_iter()
        .flatten()
        .flatten()
}

/// Runs that have ended and whose end this session is still to be told, the first ones first.
pub(crate) fn news(store: &Store, session: &str) -> Vec<Record> {
    let mut all = Vec::new();
    for entry in marks(store) {
        let name = entry.file_name();
        let id = name.to_str().and_then(|n| n.strip_suffix(".tell"));
        let Some(id) = id.filter(|id| plain_id(id)) else {
            continue;
        };
        let Ok(file) = File::open(entry.path()) else {
            continue;
        };
        if let Some(r) = untold(store, id, &file, session) {
            // Keep only this page in memory. The other marks stay for the next pass.
            let at =
                all.partition_point(|a: &Record| (a.started_at, &a.id) < (r.started_at, &r.id));
            if at < MOST_NEWS {
                all.insert(at, r);
                all.truncate(MOST_NEWS);
            }
        }
    }
    all
}

/// The end of one, by its open mark. Whose it is and how the run stands count only under the
/// lock: a client that just showed the end removes the mark before it lets go.
pub(super) fn untold(store: &Store, id: &str, file: &File, session: &str) -> Option<Record> {
    file.try_lock().ok()?;
    let record = whose(file).filter(|s| s == session).and_then(|_| {
        let record = load(store, id).ok().filter(|r| !r.live())?;
        // Its named results come right after, unless its machine went away: that is told too.
        let soon = collected(store, &record) == Some(Collected::None);
        (!soon || record.seen_at < crate::now() - RESULTS).then_some(record)
    });
    // A child forked during the scan can hold the descriptor until exec.
    let _ = file.unlock();
    record
}

/// How a run ended, for its session, and what more is known of that. One that somebody else
/// cancelled is as unexpected as a failure.
pub(crate) fn ending(store: &Store, record: &Record) -> (RunStatus, Option<String>) {
    let mut status = record.status();
    let mut why = match status {
        RunStatus::Failed | RunStatus::Interrupted => outcome(record).1.map(|f| f.message),
        _ => record.why.clone(),
    };
    if status == RunStatus::Cancelled && record.slurm.as_ref().is_some_and(|s| !s.stopping) {
        status = RunStatus::Failed;
        let state = why.unwrap_or_else(|| "cancelled".into());
        why = Some(format!("{state}, and OMS knows of no stop by its user"));
    }
    let ran = record.ran_for();
    let ran = ran.map(|secs| format!("It ran for {}.", cluster::span(secs)));
    let note: Vec<_> = (why.into_iter().chain(ran))
        .chain(brought(store, record))
        .collect();
    (status, (!note.is_empty()).then(|| note.join("\n")))
}

/// A run that is asked for by itself, or that would be.
#[derive(Serialize)]
pub struct Followed {
    pub id: String,
    pub machine: String,
    /// Seconds to the next look; none when nobody looks by himself.
    pub next_secs: Option<i64>,
    pub why: Option<String>,
    #[serde(skip)]
    live: bool,
}

/// Every run that was started or attached and is not settled. Drops the marks of those that
/// are. It connects to nothing.
pub fn followed(store: &Store) -> Vec<Followed> {
    let mut all: Vec<_> = scan(store).collect();
    all.sort_by(|a, b| a.id.cmp(&b.id));
    all
}

fn scan(store: &Store) -> impl Iterator<Item = Followed> {
    let cfg = std::cell::LazyCell::new(|| {
        Paths::from_env().and_then(|paths| Config::for_machines(&paths))
    });
    marks(store).filter_map(move |entry| {
        let name = entry.file_name();
        let id = name.to_str()?.strip_suffix(".follow")?;
        if !plain_id(id) || matches!(store.known(id), Ok(None)) {
            // A start writes its mark first and its record right after.
            if store::age(&entry).is_none_or(|age| age > STARTS) {
                revoke(store, id);
                heard(store, id);
            }
            return None;
        }
        // One that cannot be read now may be read later.
        let record = load(store, id).ok()?;
        let (live, owed) = (record.live(), retry_in(store, &record));
        if !live && owed.is_none() {
            revoke(store, id);
            return None;
        }
        let held = || {
            let file = File::options().write(true).open(file(store, id));
            file.is_ok_and(|f| matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)))
        };
        let (next_secs, why) = if live && held() {
            (Some(PACE), Some("a client follows it".into()))
        } else {
            match &*cfg {
                Ok(cfg) => match due(store, cfg, &record, owed) {
                    Ok((secs, why)) => (Some(secs), why),
                    Err(why) => (None, Some(why)),
                },
                Err(e) => {
                    let why = format!("the settings cannot be read: {}", e.message);
                    (Some(PACE), Some(why))
                }
            }
        };
        Some(Followed {
            id: record.id,
            machine: record.machine,
            next_secs,
            why,
            live,
        })
    })
}

/// In how many seconds a run is asked for, and what is wrong with its machine meanwhile; or
/// why nobody asks. `owed` is when the results of one that has ended may be tried.
fn due(
    store: &Store,
    cfg: &Config,
    record: &Record,
    owed: Option<i64>,
) -> std::result::Result<(i64, Option<String>), String> {
    let (id, name) = (&record.id, &record.machine);
    let again = format!("`oms attach {id}` follows it again");
    let machine = cfg.machines.get(name);
    let machine = machine.ok_or_else(|| format!("{name} is not in the settings any more"))?;
    if !machine.enabled {
        return Err(format!("{name} is disabled"));
    }
    let link = Link::new(store, name, machine);
    if record.live()
        && let Some((host, root)) = moved(&link, record)
    {
        return Err(format!(
            "{name} meant {host} (root {root}) when it was started; restore that"
        ));
    }
    let mark = granted(store, id);
    if Grant::of(&link, cfg, record).ok().as_ref() != mark.as_ref().map(|m| &m.grant) {
        return Err(format!(
            "the settings of {name} or the results it names changed since; {again}"
        ));
    }
    if !link.same_device(record) {
        return Err(format!(
            "nobody can tell whether {name} is still the device it was started on"
        ));
    }
    let (numbered, now) = (record.numbered(), crate::now());
    let mut refused = None;
    if let Some(slurm) = record.slurm.as_ref().filter(|s| numbered && s.held)
        && record.live()
    {
        let no = |why: &str, what: &str| Err(format!("on hold{why}; `oms attach {id}` {what}"));
        if slurm.stopping {
            return no("", "cancels it, as you stopped it");
        }
        refused = mark.and_then(|m| m.refused).map(|e| e.message);
        // What may pass, as jobs that fill the limit, is tried at each look, but not for ever.
        if given_up(store, id, By::Timer) || now > record.started_at + SILENT {
            let why = refused.map_or(String::new(), |why| format!(": {why}"));
            return no(&why, "checks it again, and releases or cancels it");
        }
        match home(store, cfg, record) {
            Ok(_) => {}
            Err(None) => return no("", "checks and releases it"),
            Err(why) => return Ok((PACE, why)),
        }
    }
    let look = accounting::last_look(&link);
    let met = machines::last(store, name).filter(|l| l.state == State::Available);
    let met = met.map_or(0, |l| l.at);
    if look.failures >= DEAF && met * 1000 <= look.tried_at {
        return Err(format!(
            "{name} did not answer {DEAF} times in a row; {again}"
        ));
    }
    let wait = match owed {
        Some(wait) => wait,
        // A look asks only for what has a number. This was asked for on its own.
        None if !numbered => {
            if met > record.started_at + SILENT {
                return Err(unheard(name, &again));
            }
            record.seen_at + PACE - now
        }
        None => {
            if look.answered_at > record.seen_at + SILENT {
                return Err(unheard(name, &again));
            }
            look.answered_at + PACE - now
        }
    };
    // It may have answered something else since.
    let error = look.error.filter(|_| met * 1000 <= look.tried_at);
    let wait = wait.max(accounting::resting(&link)).max(0);
    let held = || record.on_hold_again().filter(|_| record.live());
    Ok((wait, error.or(refused).or_else(held)))
}

fn unheard(name: &str, again: &str) -> String {
    let days = SILENT / 86_400;
    format!("{name} answers and has not known it for {days} days; {again}")
}

/// Seconds to the soonest look at any of them; none when nothing waits.
pub fn next(store: &Store) -> Option<i64> {
    // The first due run wakes the timer. Recovery still rechecks every grant.
    let mut next = None;
    for secs in scan(store).filter_map(|run| run.next_secs) {
        if secs == 0 {
            return Some(0);
        }
        next = Some(next.map_or(secs, |n: i64| n.min(secs)));
    }
    next
}

/// One round for all that is due, one machine beside the other. It asks no model, submits,
/// cancels and ends nothing, and lets go only of a job that OMS itself left on hold. Dropped,
/// it closes its connections.
pub(crate) async fn recover(store: Store, cfg: Config) {
    let kept = store.clone();
    let all = crate::blocking(move || {
        // An answer that cannot be kept, as on a full disk, is asked for again at each tick.
        let room = kept.cache().join("room");
        write_atomic(&room, &[0; 1 << 16])?;
        std::fs::remove_file(room)?;
        Ok(followed(&kept))
    });
    let all = match all.await {
        Ok(all) => all,
        Err(e) => return eprintln!("oms: no remote run is looked at: {}", e.message),
    };
    let mut machines = BTreeMap::<String, (bool, Vec<String>)>::new();
    let due = all.into_iter().filter(|f| f.next_secs == Some(0));
    for Followed {
        id, machine, live, ..
    } in due
    {
        let (lives, ids) = machines.entry(machine).or_default();
        *lives |= live;
        ids.push(id);
    }
    let mut turns = tokio::task::JoinSet::new();
    for (name, (live, ids)) in machines {
        let (store, cfg) = (store.clone(), cfg.clone());
        turns.spawn(async move { tend(&store, &cfg, &name, live, &ids, None, PACE).await });
    }
    while turns.join_next().await.is_some() {}
}
