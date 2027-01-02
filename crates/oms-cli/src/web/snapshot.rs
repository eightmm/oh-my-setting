//! All projects at one moment, which several pages show parts of. One thread works it out,
//! since that asks file systems that may hang: then it hangs alone, and readers get what it
//! found before.
use super::http::Refusal;
use crate::session;
use hyper::StatusCode;
use oms_core::{
    projects::{
        Session,
        registry::{self, Registry, Row, Waiting},
    },
    scrub,
    store::Store,
    types::{Failure, RunRecord},
};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

/// How long one is good for if nothing is known to have changed.
const FRESH: Duration = Duration::from_secs(2);
const WAIT: Duration = Duration::from_secs(3);
/// Projects are looked for this often: in all records, for what is new, moved or renamed.
const DISCOVER: Duration = Duration::from_secs(60);
/// And this long after the last time, if something runs in none that is known.
const SOON: Duration = Duration::from_secs(3);
/// Runs at work that are listed, and bytes of what each is about.
const LIVE: usize = 50;
const GIST: usize = 300;

/// The last look for projects.
struct Look {
    began: Instant,
    at: i64,
    /// Where something ran before this look that it found no project for.
    outside: BTreeSet<String>,
}

/// The directories of sessions, and of runs since then, that are in no project of the list.
fn outside(store: &Store, registry: &Registry, all: &[Session], since: i64) -> BTreeSet<String> {
    let runs = store.recent(since).into_iter();
    let runs = runs.filter(|r| registry.of(r).is_none());
    let of = |s: &&Session| registry.owner(Path::new(&s.directory), s.used_at).is_none();
    let sessions = all.iter().filter(of).map(|s| s.directory.clone());
    runs.map(|r| r.cwd).chain(sessions).collect()
}

/// What a run is about, in one line: its name, or how its task begins.
pub fn gist(run: &RunRecord) -> String {
    let named = run.name.as_deref().unwrap_or(&run.task);
    let line = named.lines().map(str::trim).find(|l| !l.is_empty());
    scrub::head(line.unwrap_or_default(), GIST).into()
}

/// An agent in the list of its session: of its task only the gist, and nothing it made.
pub fn agent(run: &RunRecord) -> Value {
    let mut row = json!({
        "id": run.id, "session": run.session, "action": run.action, "status": run.status,
        "provider": run.provider, "model": run.model, "group": run.group,
        "created_at": run.created_at, "started_at": run.started_at,
        "finished_at": run.finished_at, "task": gist(run),
        "activity": run.activity.as_deref().map(|a| scrub::head(a, GIST)),
        "verified": run.verified.as_ref().map(|v| json!({"passed": v.passed})),
    });
    if run.undecided() {
        row["undecided"] = json!(true);
    }
    if let Some(served) = run.served_model.as_deref().filter(|s| !s.is_empty()) {
        row["served_model"] = json!(served);
    }
    if run.served_mismatch {
        row["served_mismatch"] = json!(true);
    }
    if let Some(effort) = run.effort.as_deref().filter(|s| !s.is_empty()) {
        row["effort"] = json!(effort);
    }
    if let Some(remote) = run.remote.as_ref().filter(|r| !r.machine.is_empty()) {
        row["remote"] = json!({"machine": remote.machine});
    } else if run.endpoint.as_ref().is_some_and(|s| !s.is_empty()) {
        row["local_endpoint"] = json!(true);
    }
    row
}

pub struct Snapshot {
    pub at: i64,
    pub registry: Registry,
    pub rows: Vec<Row>,
    pub inbox: Vec<Waiting>,
    pub inbox_total: usize,
    /// How many of them want a decision, also of those that are cut off.
    pub decisions: usize,
    /// What the runs that wait or are at work were asked for, by their id.
    pub tasks: BTreeMap<String, String>,
    /// The runs that are at work, the newest first.
    pub live: Vec<Value>,
    /// Recent web CLI chats (Claude Code, Codex, Antigravity) discovered from run records.
    pub chats: Vec<Value>,
    /// When it was ready: one that took long is as good as another then.
    pub done: Instant,
    /// Of what is known to have changed before it began.
    generation: u64,
}

impl Snapshot {
    /// The id of the project of a run. May ask its disk, so not on the loop.
    pub fn of(&self, run: &RunRecord) -> Option<String> {
        self.registry.of(run).map(|e| e.id.clone())
    }

    fn good(&self, generation: u64) -> bool {
        self.generation >= generation && self.done.elapsed() < FRESH
    }
}

#[derive(Default)]
struct State {
    last: Option<Arc<Snapshot>>,
    /// When and why the last failed try gave nothing.
    error: Option<(Instant, Failure)>,
    /// Since when the one that is worked out now is.
    since: Option<Instant>,
    /// The generation that somebody waited for in vain: pages show what was before it.
    owed: Option<u64>,
}

pub struct Board {
    state: Arc<watch::Sender<State>>,
    ask: SyncSender<()>,
    generation: Arc<AtomicU64>,
}

impl Board {
    /// `generation` counts the changes that somebody saw. `late` is called when one is ready
    /// that somebody had to go without.
    pub fn start(
        store: Store,
        generation: Arc<AtomicU64>,
        late: impl Fn() + Send + 'static,
    ) -> Self {
        let state = Arc::new(watch::Sender::default());
        // One more waits at most: it serves all who ask while it does.
        let (ask, asked) = sync_channel(1);
        let _ = ask.try_send(());
        let (to, count) = (state.clone(), generation.clone());
        std::thread::spawn(move || work(&store, &asked, &count, &to, late));
        Self {
            state,
            ask,
            generation,
        }
    }

    /// Something was changed here: the next one is to show it.
    pub fn changed(&self) {
        self.generation.fetch_add(1, SeqCst);
    }

    /// The last one, however old.
    pub fn last(&self) -> Option<Arc<Snapshot>> {
        self.state.borrow().last.clone()
    }

    /// One that shows every change known now; after 3 s the last one there is.
    pub async fn get(&self) -> Result<Arc<Snapshot>, Refusal> {
        let asked = Instant::now();
        let wanted = self.generation.load(SeqCst);
        let mut states = self.state.subscribe();
        // Whoever comes while one hangs has not to wait as well.
        let since = states.borrow_and_update().since;
        let until = since.unwrap_or_else(Instant::now) + WAIT;
        let good = |state: &State| state.last.clone().filter(|s| s.good(wanted));
        if let Some(found) = good(&states.borrow()) {
            return Ok(found);
        }
        loop {
            let _ = self.ask.try_send(());
            if !matches!(timeout_at(until, states.changed()).await, Ok(Ok(()))) {
                break;
            }
            let state = states.borrow_and_update();
            // The next try may have begun before this one saw how the last one ended.
            if let Some((_, e)) = state.error.as_ref().filter(|(at, _)| *at >= asked) {
                // Whatever it is, what was asked for is not wrong because of it.
                return Err(Refusal {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    ..e.clone().into()
                });
            }
            if let Some(found) = good(&state) {
                return Ok(found);
            }
        }
        let mut last = None;
        self.state.send_if_modified(|s| {
            last = s.last.clone();
            if last.as_ref().is_none_or(|l| l.generation < wanted) {
                s.owed = s.owed.max(Some(wanted));
            }
            false
        });
        last.ok_or_else(|| {
            Refusal::busy("the projects are not read yet; a file system may not answer")
        })
    }
}

fn work(
    store: &Store,
    asked: &Receiver<()>,
    generation: &AtomicU64,
    to: &watch::Sender<State>,
    late: impl Fn(),
) {
    let mut last = None;
    while asked.recv().is_ok() {
        let now = generation.load(SeqCst);
        // Asked for while the last one was worked out, which will do.
        if to.borrow().last.as_ref().is_some_and(|s| s.good(now)) {
            continue;
        }
        let began = Instant::now();
        to.send_modify(|s| s.since = Some(began));
        let read = read(store, &mut last, began, now);
        let mut owed = None;
        to.send_modify(|s| {
            s.since = None;
            match read {
                Ok(new) => {
                    owed = s.owed.take_if(|g| *g <= new.generation);
                    s.last = Some(Arc::new(new));
                }
                Err(e) => s.error = Some((Instant::now(), e)),
            }
        });
        if owed.is_some() {
            late();
        }
    }
}

fn read(
    store: &Store,
    last: &mut Option<Look>,
    began: Instant,
    generation: u64,
) -> Result<Snapshot, Failure> {
    let at = oms_core::now();
    let sessions = session::sessions();
    let mut registry = registry::load(store)?;
    let due = last.as_ref().is_none_or(|l| {
        let since = l.began.elapsed();
        let new = || !outside(store, &registry, &sessions, l.at).is_subset(&l.outside);
        since >= DISCOVER || (since >= SOON && new())
    });
    if due {
        let before = outside(store, &registry, &sessions, at - 60);
        registry = registry::discover(store, &sessions, at)?;
        // What began meanwhile may not have been seen.
        let outside = &outside(store, &registry, &sessions, at - 60) & &before;
        *last = Some(Look { began, at, outside });
    }
    let rows = registry::board(store, &registry, "", sessions, at);
    let (inbox, inbox_total, decisions) = registry::inbox(store, &registry, at);
    let waiting = inbox
        .iter()
        .filter_map(|w| store.load(w.run.as_ref()?).ok());
    let tasks = waiting.map(|run| (run.id.clone(), gist(&run))).collect();
    let ids = rows.iter().filter_map(|r| Some((&r.id, r.now.as_ref()?)));
    let ids = ids.flat_map(|(of, now)| now.ids.live.iter().map(move |id| (of, id)));
    let mut live: Vec<_> = ids
        .filter_map(|(of, id)| Some((of, store.load(id).ok()?)))
        .collect();
    live.sort_by_key(|(_, run)| Reverse(run.created_at));
    let live = live.into_iter().take(LIVE).map(|(of, run)| {
        json!({
            "id": run.id, "project_id": of, "action": run.action, "status": run.status,
            "task": gist(&run), "activity": run.activity, "provider": run.provider,
            "model": run.model, "at": run.started_at.unwrap_or(run.created_at),
            "session": run.session,
        })
    });
    let live = live.collect();
    let chats = discover_chats(store, &registry, at);
    Ok(Snapshot {
        at,
        registry,
        rows,
        inbox,
        inbox_total,
        decisions,
        tasks,
        live,
        chats,
        done: Instant::now(),
        generation,
    })
}

const MOST_CHATS: usize = 48;
const CHAT_IDS: usize = 24;

fn parse_chat_session(session: &str) -> Option<(bool, &str, &str, &str)> {
    let (direct, rest) = if let Some(r) = session.strip_prefix("web-project-") {
        (true, r)
    } else {
        (false, session.strip_prefix("web-chat-")?)
    };
    let mut parts = rest.splitn(3, '-');
    let project = parts.next()?;
    let provider = parts.next()?;
    let reference = parts.next()?;
    if project.len() != 9
        || !project.starts_with('p')
        || !project[1..].bytes().all(|b| b.is_ascii_hexdigit())
        || !matches!(provider, "claude" | "codex" | "agy")
        || reference.len() != 24
        || !reference.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some((direct, project, provider, reference))
}

fn discover_chats(store: &Store, registry: &Registry, at: i64) -> Vec<Value> {
    let since = at.saturating_sub(7 * oms_core::projects::DAY);
    let mut grouped: BTreeMap<(String, String, String, bool), Vec<RunRecord>> = BTreeMap::new();
    for run in store.recent(since) {
        let Some(session) = run.session.as_deref() else {
            continue;
        };
        let Some((direct, project, provider, reference)) = parse_chat_session(session) else {
            continue;
        };
        if registry.of(&run).map(|e| e.id.as_str()) != Some(project) {
            continue;
        }
        grouped
            .entry((
                project.to_owned(),
                provider.to_owned(),
                reference.to_owned(),
                direct,
            ))
            .or_default()
            .push(run);
    }
    let mut chats: Vec<(i64, Value)> = grouped
        .into_iter()
        .map(|((project, program, reference, direct), mut runs)| {
            runs.sort_by_key(|r| (r.created_at, r.id.clone()));
            let title: String = gist(&runs[0]).chars().take(120).collect();
            let last = runs.last().expect("non-empty chat group");
            let updated_at = last.created_at;
            let state = if last.status.is_live() {
                "working"
            } else if matches!(
                last.status,
                oms_core::types::RunStatus::Failed | oms_core::types::RunStatus::TimedOut
            ) || last.verified.as_ref().is_some_and(|v| !v.passed)
            {
                "failed"
            } else {
                "idle"
            };
            let start = runs.len().saturating_sub(CHAT_IDS);
            let ids: Vec<&str> = runs[start..].iter().map(|r| r.id.as_str()).collect();
            (
                updated_at,
                json!({
                    "project": project,
                    "program": program,
                    "reference": reference,
                    "direct": direct,
                    "ids": ids,
                    "title": title,
                    "state": state,
                    "updated_at": updated_at,
                }),
            )
        })
        .collect();
    chats.sort_by_key(|(updated_at, _)| Reverse(*updated_at));
    chats.into_iter().take(MOST_CHATS).map(|(_, v)| v).collect()
}
