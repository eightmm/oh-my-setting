//! What is followed while nobody looks: for which place, and by which result rules, the
//! user follows a run, and until when it is asked for by itself. A name in the settings can
//! come to mean another machine meanwhile, and one that does not know a run would settle it
//! as lost.

use super::{Event, Link, PACE, Record, accounting, fetch::retry_in, load, tend};
use crate::{
    config::{Config, Paths},
    machines::{self, State},
    store::{self, Store, plain_id, write_atomic},
    types::{Failure, Instruction, Result},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::File, path::PathBuf, time::Duration};

/// Looks in a row that nobody answered, after which a machine is given up: eight days at the
/// longest pause. Not days, which would also pass while this computer is off.
const DEAF: u32 = 700;
/// Seconds without news after which a run is given up that its machine answers without.
const SILENT: i64 = 7 * 86_400;
/// How long a mark may be without its record: a start has died then.
const STARTS: Duration = Duration::from_secs(60);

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

fn granted(store: &Store, id: &str) -> Option<Grant> {
    serde_json::from_slice(&std::fs::read(file(store, id)).ok()?).ok()
}

/// The user started or attached it: this place and these rules hold for it from now on.
/// Written only when that changes. The run itself goes on without.
pub(super) fn grant(
    link: &Link<'_>,
    cfg: &Config,
    record: &Record,
    on: &mut (dyn FnMut(Event) + Send),
) {
    let write = || -> Result<()> {
        let now = Grant::of(link, cfg, record)?;
        if granted(link.store, &record.id).as_ref() == Some(&now) {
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
    let then = granted(link.store, &record.id)?;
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
    let cfg = std::cell::LazyCell::new(|| {
        Paths::from_env().and_then(|paths| Config::for_machines(&paths))
    });
    let mut all = Vec::new();
    for entry in std::fs::read_dir(store.remote())
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|n| n.strip_suffix(".follow")) else {
            continue;
        };
        if !plain_id(id) || matches!(store.known(id), Ok(None)) {
            // A start writes its mark first and its record right after.
            if store::age(&entry).is_none_or(|age| age > STARTS) {
                revoke(store, id);
            }
            continue;
        }
        // One that cannot be read now may be read later.
        let Ok(record) = load(store, id) else {
            continue;
        };
        let (live, owed) = (record.live(), retry_in(store, &record));
        if !live && owed.is_none() {
            revoke(store, id);
            continue;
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
        all.push(Followed {
            id: record.id,
            machine: record.machine,
            next_secs,
            why,
            live,
        });
    }
    all.sort_by(|a, b| a.id.cmp(&b.id));
    all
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
    if Grant::of(&link, cfg, record).ok() != granted(store, id) {
        return Err(format!(
            "the settings of {name} or the results it names changed since; {again}"
        ));
    }
    if !link.same_device(record) {
        return Err(format!(
            "nobody can tell whether {name} is still the device it was started on"
        ));
    }
    let numbered = record.numbered();
    if let Some(slurm) = record.slurm.as_ref().filter(|s| numbered && s.held)
        && record.live()
    {
        let what = match slurm.stopping {
            true => "cancels it, as you stopped it",
            false => "checks and releases it",
        };
        return Err(format!("on hold; `oms attach {id}` {what}"));
    }
    let look = accounting::last_look(&link);
    let met = machines::last(store, name).filter(|l| l.state == State::Available);
    let met = met.map_or(0, |l| l.at);
    if look.failures >= DEAF && met * 1000 <= look.tried_at {
        return Err(format!(
            "{name} did not answer {DEAF} times in a row; {again}"
        ));
    }
    let now = crate::now();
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
    Ok((wait.max(accounting::resting(&link)).max(0), error))
}

fn unheard(name: &str, again: &str) -> String {
    let days = SILENT / 86_400;
    format!("{name} answers and has not known it for {days} days; {again}")
}

/// Seconds to the soonest look at any of them; none when nothing waits.
pub fn next(store: &Store) -> Option<i64> {
    followed(store).iter().filter_map(|f| f.next_secs).min()
}

/// One round for all that is due, one machine beside the other. It asks no model, and
/// submits, releases or ends nothing. Dropped, it closes its connections.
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
