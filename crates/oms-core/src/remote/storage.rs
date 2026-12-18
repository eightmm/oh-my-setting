//! The copies of a project that runs leave on a machine, one or more per commit.
//! Nothing deletes them by itself, since results may lie in them. `storage` shows
//! them; `cleanup` names those that hold nothing of value and, only when asked,
//! removes what the machine itself confirms at that moment, under the lock that
//! every start takes there.
use super::{Contact, Link, Progress, Record, place, records};
use crate::{
    config::Config,
    machines,
    store::Store,
    types::{Failure, Result},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// How long a run whose record was dropped still counts as read.
const FORGOTTEN: std::time::Duration = std::time::Duration::from_secs(90 * 86_400);

pub struct Asked<'a> {
    pub machine: Option<&'a str>,
    /// A repository's directory name.
    pub project: Option<&'a str>,
    /// Measure each copy, a minute at most per copy.
    pub size: bool,
    /// Remove what may go.
    pub remove: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Running,
    Pending,
    /// Ended, and its output reached the user here.
    Read,
    Unread,
    Unknown,
}

/// A run that used a copy.
#[derive(Clone, Debug, Serialize)]
pub struct Use {
    pub id: String,
    pub stage: Stage,
    /// When it was put there.
    pub at: i64,
    pub command: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Copy {
    pub project: String,
    pub path: String,
    pub made_by_oms: bool,
    pub commit: Option<String>,
    pub created: Option<i64>,
    pub last_used: Option<i64>,
    /// Files that differ from the commit or are not in it, without those Git
    /// ignores; none when nobody could tell.
    pub differs: Option<usize>,
    /// Files and directories Git ignores: caches, or results written there.
    pub ignored: Option<usize>,
    pub size_kb: Option<u64>,
    pub runs: Vec<Use>,
    /// Why it stays; none when it may go.
    pub keep: Option<String>,
    pub removed: bool,
    #[serde(skip)]
    name: String,
    #[serde(skip)]
    place: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Place {
    pub machine: String,
    pub reached: bool,
    /// Why nothing is known of it.
    pub problem: Option<String>,
    pub copies: Vec<Copy>,
}

/// One connection per machine; with `remove`, the machine decides again for every
/// copy and removes only what still may go.
pub async fn survey(
    store: &Store,
    cfg: &Config,
    asked: &Asked<'_>,
    note: &mut (dyn FnMut(&str) + Send),
) -> Result<Vec<Place>> {
    let names: Vec<String> = match asked.machine {
        Some(name) => {
            machines::known(cfg, name)?;
            vec![name.into()]
        }
        None => cfg.machines.keys().cloned().collect(),
    };
    let want = match asked.project {
        Some(p) => {
            let named = place(p, std::path::Path::new(""));
            let named = &named[..named.len() - 9];
            if named.is_empty() {
                return Err(Failure::invalid(format!(
                    "`{p}` is no repository's directory name"
                )));
            }
            Some(named.to_string())
        }
        None => None,
    };
    let mut all = Vec::new();
    for name in names {
        let machine = machines::known(cfg, &name)?;
        if !machine.enabled {
            all.push(Place {
                machine: name,
                reached: false,
                problem: Some("switched off in the configuration, so it was not asked".into()),
                copies: Vec::new(),
            });
            continue;
        }
        let link = Link::new(store, &name, machine);
        all.push(one(&link, store, want.as_deref(), asked, note).await);
    }
    Ok(all)
}

async fn one(
    link: &Link<'_>,
    store: &Store,
    want: Option<&str>,
    asked: &Asked<'_>,
    note: &mut (dyn FnMut(&str) + Send),
) -> Place {
    let mine: BTreeMap<String, Record> = records(store)
        .into_iter()
        .filter(|r| r.machine == link.name)
        .map(|r| (r.id.clone(), r))
        .collect();
    let read = |id: &str| store.remote().join(format!("{id}.read")).exists();
    let done = done(store, link.name, |place| match want {
        None => true,
        Some(w) => {
            place.len() == w.len() + 9 && place.starts_with(w) && place[w.len()..].starts_with('-')
        }
    });
    let vouched: BTreeSet<&str> = done.split(' ').collect();
    let vars = [
        ("DO", "storage"),
        ("PROJECT", "-"),
        ("ID", "-"),
        ("WANT", want.unwrap_or_default()),
        ("SIZE", if asked.size { "1" } else { "" }),
        ("REMOVE", if asked.remove { "1" } else { "" }),
        ("DONE", &done),
        ("READ", &read_ago(store, &done)),
    ];
    let mut copies: Vec<Copy> = Vec::new();
    let (mut removed, mut kept) = (BTreeSet::new(), BTreeMap::new());
    let mut last = None;
    let mut said = |line: &str| {
        let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
        match what {
            "copy" => copies.extend(copy(rest)),
            "used" => {
                let mut w = rest.split(' ');
                let (p, n, id, there, at) = (w.next(), w.next(), w.next(), w.next(), w.next());
                let (Some(p), Some(n), Some(id), Some(there)) = (p, n, id, there) else {
                    return;
                };
                let Some(copy) = copies.iter_mut().rfind(|c| c.place == p && c.name == n) else {
                    return;
                };
                let record = mine.get(id);
                // Requeued: it lives again, and what was read of it is not its end.
                let queued = there.strip_prefix("slurm-").filter(|_| record.is_some());
                if let Some(state) = queued {
                    let _ = super::reopen(store, id, state);
                }
                // Slurm started it again after it was read here, or nobody can tell.
                let again = w.next();
                // Its record was dropped, and what it says still counts.
                let dropped = record.is_none() && vouched.contains(id);
                let at = at.and_then(|a| a.parse().ok()).unwrap_or(0);
                copy.last_used = copy.last_used.max(Some(at));
                copy.runs.push(Use {
                    id: id.into(),
                    stage: match again {
                        Some("unknown") => Stage::Unknown,
                        again => stage(record, there, read(id) && again != Some("again"), dropped),
                    },
                    at,
                    command: record.map(|r| r.command.clone()),
                });
            }
            "removed" => {
                removed.insert(rest.to_string());
            }
            "kept" => {
                let mut w = rest.splitn(3, ' ');
                let key = format!("{} {}", w.next().unwrap_or(""), w.next().unwrap_or(""));
                kept.insert(key, w.next().unwrap_or("").to_string());
            }
            "end" | "no" => last = Some(line.to_string()),
            "note" => note(rest),
            _ => {}
        }
    };
    let contact = link.contact(&vars, &[], &mut said, &mut |_| true).await;
    let problem = match (contact, last) {
        (Ok(Contact::Said), Some(last)) => last.strip_prefix("no ").map(String::from),
        (Ok(Contact::Said), None) => Some("no clear answer".into()),
        (Ok(Contact::Refused(_, why) | Contact::Broke(why, _)), _) => Some(why),
        (Err(e), _) => Some(e.message),
    };
    // What became of a copy that was looked at before the connection broke is unknown.
    let reached = problem.is_none();
    for copy in &mut copies {
        copy.keep = keep(copy);
        let key = format!("{} {}", copy.place, copy.name);
        if removed.contains(&key) {
            copy.removed = true;
        } else if let Some(why) = kept.get(&key).filter(|_| copy.keep.is_none()) {
            copy.keep = Some(why.clone());
        } else if asked.remove && copy.keep.is_none() {
            copy.keep = Some("the machine did not confirm its removal".into());
        }
    }
    Place {
        machine: link.name.into(),
        reached,
        problem,
        copies,
    }
}

/// The runs that have ended and whose output reached the user here, of every
/// machine: only what they left may be removed, or taken by another run.
pub(super) fn done(store: &Store, machine: &str, of: impl Fn(&str) -> bool) -> String {
    let here = |m: &str, place: &str| m == machine && of(place);
    let all = records(store);
    let known: BTreeSet<_> = all.iter().map(|r| r.id.clone()).collect();
    let read = |id: &str| store.remote().join(format!("{id}.read")).exists();
    let mut done: Vec<String> = all
        .iter()
        .filter(|r| here(&r.machine, &r.place) && local(r, read(&r.id)) == Stage::Read)
        .map(|r| r.id.clone())
        .collect();
    // Read once, and its record dropped since: it was over, and that stays true. After
    // a while what it left counts as unknown again, so the list stays short.
    let files = std::fs::read_dir(store.remote())
        .into_iter()
        .flatten()
        .flatten();
    for file in files {
        let name = file.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".read").filter(|id| !known.contains(*id)) else {
            continue;
        };
        let age = crate::store::age(&file).unwrap_or(FORGOTTEN);
        let text = std::fs::read_to_string(file.path()).unwrap_or_default();
        let mut words = text.split(' ');
        let (m, place) = (
            words.next().unwrap_or_default(),
            words.next().unwrap_or_default(),
        );
        if age < FORGOTTEN && here(m, place) {
            done.push(id.into());
        }
    }
    done.join(" ")
}

/// How many seconds ago each run of `done` was read here, for those read at all, and
/// of a job when Slurm had last submitted it then: the machine tells whether Slurm
/// started one again since.
pub(super) fn read_ago(store: &Store, done: &str) -> String {
    let ago = |id: &str| {
        let path = store.remote().join(format!("{id}.read"));
        let file = std::fs::metadata(&path).ok()?;
        let ago = file.modified().ok()?.elapsed().map_or(0, |d| d.as_secs());
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let submitted = text
            .split(' ')
            .nth(2)
            .and_then(|t| t.trim().parse::<i64>().ok());
        Some(match submitted {
            Some(at) => format!("{id}@{ago}@{at}"),
            None => format!("{id}@{ago}"),
        })
    };
    let all: Vec<_> = done.split(' ').filter_map(ago).collect();
    all.join(" ")
}

/// `place name own head made changed ignored size path`, the path last as it may
/// hold spaces.
fn copy(rest: &str) -> Option<Copy> {
    let mut w = rest.splitn(9, ' ');
    let place = w.next()?.to_string();
    let name = w.next()?.to_string();
    let own = w.next()? == "1";
    let head = w.next()?;
    let made: i64 = w.next()?.parse().unwrap_or(0);
    let differs = w.next()?.parse().ok();
    let ignored = w.next()?.parse().ok();
    let size_kb = w.next()?.parse().ok();
    let path = w.next()?.to_string();
    // The place is the project's name and a number for where it came from.
    let project = match place.rsplit_once('-') {
        Some((name, tag)) if tag.len() == 8 && tag.bytes().all(|b| b.is_ascii_hexdigit()) => name,
        _ => &place,
    };
    let made = (made > 0).then_some(made);
    Some(Copy {
        project: project.into(),
        path,
        made_by_oms: own,
        commit: (head != "-" && own).then(|| head.into()),
        created: made,
        last_used: made,
        differs: differs.filter(|_| own),
        ignored: ignored.filter(|_| own),
        size_kb,
        runs: Vec::new(),
        keep: None,
        removed: false,
        name,
        place,
    })
}

/// How a run stands as this side knows it.
fn local(record: &Record, read: bool) -> Stage {
    match record.progress {
        Progress::Unknown => Stage::Unknown,
        Progress::Running => match &record.slurm {
            Some(s) if s.held || s.state.contains("PENDING") => Stage::Pending,
            _ => Stage::Running,
        },
        // It never ran, so it has no output.
        Progress::Never => Stage::Read,
        Progress::Ended(_) | Progress::Lost if read => Stage::Read,
        Progress::Ended(_) | Progress::Lost => Stage::Unread,
    }
}

/// With what the machine says: a process it sees, or one it cannot settle.
fn stage(record: Option<&Record>, there: &str, read: bool, dropped: bool) -> Stage {
    // A job that Slurm no longer has has ended too.
    let ended = there.parse::<i32>().is_ok() || there == "gone" || there == "job";
    let settled = ended || there == "refused";
    // What Slurm says now counts more than what was last learned here: a job may
    // have been requeued.
    let queued = there.strip_prefix("slurm-");
    let working = [
        "RUNNING",
        "COMPLETING",
        "CONFIGURING",
        "SUSPENDED",
        "STAGE_OUT",
    ];
    match record.map(|r| local(r, read)) {
        _ if there == "run" => Stage::Running,
        _ if queued.is_some_and(|s| working.contains(&s)) => Stage::Running,
        _ if queued.is_some() => Stage::Pending,
        _ if there == "job?" => Stage::Unknown,
        None if dropped && read && ended => Stage::Read,
        None => Stage::Unknown,
        Some(Stage::Read) if !settled => Stage::Unknown,
        // It ended there while nobody here followed it.
        Some(Stage::Running | Stage::Pending | Stage::Unknown) if ended => Stage::Unread,
        Some(stage) => stage,
    }
}

/// The same rules as the machine's, which has the last word.
fn keep(copy: &Copy) -> Option<String> {
    if !copy.made_by_oms {
        return Some("OMS did not make it".into());
    }
    let short = &copy.name[..copy.name.len().min(12)];
    if !copy.commit.as_deref().is_some_and(|c| c.starts_with(short)) {
        return Some("its checkout is at another commit".into());
    }
    match copy.differs.zip(copy.ignored) {
        None => return Some("nobody could tell whether its files differ from its commit".into()),
        Some((0, 0)) => {}
        // Its size is beside it, for the user to decide.
        Some((0, _)) => return Some("only ignored files (caches or results)".into()),
        Some((n, _)) => {
            let files = if n == 1 {
                "file differs from its commit or is new"
            } else {
                "files differ from its commit or are new"
            };
            return Some(format!("{n} {files}: results, checkpoints or edits"));
        }
    }
    let run = copy.runs.iter().find(|u| u.stage != Stage::Read)?;
    let id = &run.id;
    Some(match run.stage {
        Stage::Running => format!("{id} runs there"),
        Stage::Pending => format!("{id} waits in the queue"),
        Stage::Unread => format!("the output of {id} was not read yet: `oms-v2 attach {id}`"),
        _ => format!("nobody here can tell how {id} stands"),
    })
}
