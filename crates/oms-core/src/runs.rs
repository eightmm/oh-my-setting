//! Worker lifecycle: admission, routing, execution, fallback, cancellation and
//! recovery. Pi and the CLI are both thin callers of [`Manager`].

use crate::config::{Config, Login, Paths};
use crate::provider::{Capabilities, Capability, Status};
use crate::routing::Choice;
use crate::store::Store;
use crate::types::{
    Action, Delivery, Failure, FailureKind, Instruction, ProcessId, Result, RunRecord, RunRequest,
    RunStatus, Verdict,
};
use crate::{history, millis, process, scrub, store, workspace};
use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::task::Poll;
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, mpsc, watch};

mod accounts;
mod admission;
pub mod changes;
mod drive;
mod execute;
mod group;
mod job;
mod journal;
mod locations;
mod recheck;
mod recovery;
pub use recheck::Rechecked;

pub use group::{Group, Report, Task};
use journal::{Seen, Writer, happened};
pub(crate) use recovery::orphaned;

pub const DEPTH_ENV: &str = "OMS_DEPTH";

const MAX_TASK: usize = 256 * 1024;

/// Instructions a worker has not read yet.
const UNREAD: usize = 8;
/// Instructions for one run; more than that is another task.
const MAX_ADDED: usize = 32;

fn instruction(text: &str) -> String {
    // The lead also keeps the CLI from reading it as a slash command.
    format!(
        "Further instruction from the calling agent. Your report must still cover the whole \
             task:\n\n{text}"
    )
}

/// Longest key a caller may give an instruction.
const MAX_KEY: usize = 128;
/// How long an instruction's receipt is awaited before it is reported as sent.
const ACK_WAIT: Duration = Duration::from_secs(1);

/// The longest a refused run, or a paused goal, waits for its plan to reset.
pub const PARK_LIMIT: i64 = 24 * 3600;

/// Login, the model asked for and, for a local model, its catalog configuration.
type Tried = (String, String, Option<String>);

struct Observations {
    loaded: std::time::Instant,
    /// Each by the name it was served as: an alias moves from one release to another.
    models: HashMap<Tried, HashMap<Option<String>, crate::provider::Observed>>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Notice {
    Started {
        run: Box<RunRecord>,
    },
    Progress {
        id: String,
        activity: String,
        status: RunStatus,
        /// Set while a run waits for its plan to reset.
        resume_at: Option<i64>,
        /// The run's `seq` after this change.
        seq: u64,
    },
    Finished {
        run: Box<RunRecord>,
    },
    GroupFinished {
        report: Box<Report>,
    },
    /// A schedule fired, or the run it started ended.
    Fired {
        schedule: Box<crate::schedule::Schedule>,
        fire: crate::schedule::Fire,
    },
}

impl Notice {
    fn progress(run: &RunRecord) -> Self {
        Self::Progress {
            id: run.id.clone(),
            activity: run.activity.clone().unwrap_or_default(),
            status: run.status,
            resume_at: run.resume_at,
            seq: run.seq,
        }
    }
}

struct Live {
    run: RunRecord,
    key: String,
    // Only the owning Core can tell which live variants are interchangeable.
    timeout_and_diff: (Option<u64>, Option<String>),
    claim: Option<Arc<crate::store::RequestClaim>>,
    cancel: watch::Sender<bool>,
    done: watch::Receiver<bool>,
    /// The worker's stdin while it takes instructions. Dropping it ends the
    /// input, and so a worker that waits for more.
    input: Option<mpsc::Sender<Vec<u8>>>,
    /// Instructions so far, for a worker that takes over from a failed one.
    added: Vec<String>,
    /// The account of a run that rests on the user's yes to every run on it.
    standing: Option<String>,
    /// Why it stopped before it started, when that yes was withdrawn.
    withdrawn: Option<String>,
    /// The files its copy starts from, if not those of the moment it starts.
    from: Option<workspace::Base>,
    /// When its activity last went into the event log.
    logged: Option<Instant>,
    writer: Arc<Writer>,
}

/// What a run of a group brings besides its request.
pub(crate) struct Member {
    pub group: String,
    /// Tells it apart from a run of the same request in the group, which is
    /// meant to run as well.
    pub salt: String,
    pub from: Option<workspace::Base>,
}

/// The last reading of a login.
type Cached = tokio::sync::Mutex<Option<Status>>;

pub struct Manager {
    pub cfg: Config,
    pub store: Store,
    paths: Paths,
    me: Option<ProcessId>,
    depth: u32,
    slots: Semaphore,
    live: Mutex<HashMap<String, Live>>,
    /// One lock per login, so that a slow probe holds up only its own.
    logins: Vec<(Login, Cached)>,
    /// Consecutive failures and time of the last one, per login.
    health: Mutex<HashMap<String, (u32, i64)>>,
    /// Readings in a row whose limits could not be read, per login.
    unread: Mutex<HashMap<String, u32>>,
    /// Shared by all probes; other Cores may finish runs between readings.
    verified: Mutex<Option<Observations>>,
    previews: Arc<Mutex<Option<crate::usage::Preview>>>,
    locations: Mutex<VecDeque<locations::Survey>>,
    /// How often an identical request already failed in this process.
    repeats: Mutex<HashMap<String, u32>>,
    /// The last withdrawal of a yes to every run, in milliseconds, by session and
    /// account; `None` stands for every account.
    withdrawals: Mutex<HashMap<(String, Option<String>), i64>>,
    notices: Option<mpsc::Sender<Notice>>,
    closing: AtomicBool,
    /// What the latest snapshots that may start a turn did not hold, by repository
    /// and tree.
    looks: Mutex<VecDeque<((PathBuf, String), history::Start)>>,
    /// Whether an older one had to make room.
    forgot: AtomicBool,
    writing: tokio::sync::Mutex<()>,
    /// Held while the work of a dead core is collected.
    recovering: Arc<tokio::sync::Mutex<()>>,
    /// Read while patches are looked for in the files after a turn.
    pub(crate) noting: Arc<tokio::sync::RwLock<()>>,
    /// Groups this core drives, each with what stops it.
    groups: Mutex<HashMap<String, watch::Sender<bool>>>,
}

/// How far an instruction got; see [`Manager::steer`].
#[derive(Debug, Serialize)]
pub struct Steered {
    pub run: RunRecord,
    pub delivery: Delivery,
    /// Why it was not delivered, and what to do instead.
    pub why: Option<String>,
    /// The same key was given before; nothing was sent again.
    pub duplicate: bool,
}

#[derive(Debug, Serialize)]
pub struct Started {
    pub run: RunRecord,
    /// True when an identical request was already running and is returned as is.
    pub duplicate: bool,
}

/// Runs any number of futures side by side.
pub async fn together<F: Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut all: Vec<_> = futures.map(|f| (Box::pin(f), None)).collect();
    std::future::poll_fn(|cx| {
        let mut open = false;
        for (future, out) in &mut all {
            if out.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *out = Some(value),
                    Poll::Pending => open = true,
                }
            }
        }
        if open { Poll::Pending } else { Poll::Ready(()) }
    })
    .await;
    all.into_iter().filter_map(|(_, out)| out).collect()
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // State behind these locks is valid between statements, so a panic
    // elsewhere does not make it unusable.
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Manager {
    pub fn open(notices: Option<mpsc::Sender<Notice>>) -> Result<Arc<Self>> {
        Self::opened(notices, false)
    }
    /// One whose runs are never paid, whatever the config allows: see [`Config::never_paying`].
    pub fn unpaid(notices: Option<mpsc::Sender<Notice>>) -> Result<Arc<Self>> {
        Self::opened(notices, true)
    }
    fn opened(notices: Option<mpsc::Sender<Notice>>, unpaid: bool) -> Result<Arc<Self>> {
        let paths = Paths::from_env()?;
        let mut cfg = Config::load(&paths)?;
        if unpaid {
            cfg.never_paying();
        }
        let store = Store::open(&paths.state)?;
        cfg.hide_account_keys();
        let depth = std::env::var_os(DEPTH_ENV)
            .map_or(0, |d| d.to_string_lossy().parse().unwrap_or(u32::MAX));
        Ok(Arc::new(Self {
            slots: Semaphore::new(cfg.limits.max_parallel_workers.clamp(1, 64)),
            me: process::identify(std::process::id() as i32),
            logins: cfg
                .logins()
                .into_iter()
                .map(|l| (l, Default::default()))
                .collect(),
            cfg,
            store,
            paths,
            depth,
            live: Mutex::default(),
            health: Mutex::default(),
            unread: Mutex::default(),
            verified: Mutex::default(),
            previews: Arc::default(),
            locations: Mutex::default(),
            repeats: Mutex::default(),
            withdrawals: Mutex::default(),
            notices,
            closing: AtomicBool::new(false),
            looks: Mutex::default(),
            forgot: AtomicBool::new(false),
            writing: Default::default(),
            recovering: Default::default(),
            noting: Default::default(),
            groups: Mutex::default(),
        }))
    }

    pub(crate) fn machine_config(&self) -> Result<Config> {
        Config::for_machines(&self.paths)
    }

    /// Background observations can lose access, never acquire a new target.
    pub(crate) fn recovery_config(&self) -> Result<Config> {
        let mut cfg = self.machine_config()?;
        cfg.machines.retain(|name, m| {
            // Expiry bars new work, not following an existing job.
            m.enabled && self.cfg.machines.get(name) == Some(m)
        });
        Ok(cfg)
    }

    pub fn get(&self, id: &str) -> Result<RunRecord> {
        if let Some(run) = self.update(id, |_| {}) {
            return Ok(run);
        }
        let mut run = self.store.load(id)?;
        orphaned(&mut run);
        Ok(run)
    }

    pub async fn wait(&self, id: &str) -> Result<RunRecord> {
        let done = lock(&self.live).get(id).map(|l| l.done.clone());
        if let Some(mut done) = done {
            let _ = done.wait_for(|d| *d).await;
        }
        self.get(id)
    }

    /// Newest first: this process from memory, everything else from disk.
    pub fn list(&self, session: Option<&str>, limit: usize) -> Result<Vec<RunRecord>> {
        self.list_in(session, None, limit)
    }

    /// As `list`, also only of the project that holds `cwd`, with its worktrees.
    pub fn list_in(
        &self,
        session: Option<&str>,
        cwd: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RunRecord>> {
        self.list_selected(session, cwd, limit, None)
    }

    /// Apply branch nominations before paging. A group names its runs even
    /// after its own report has expired, so it requires the ordinary scan.
    pub(crate) fn list_selected(
        &self,
        session: Option<&str>,
        cwd: Option<&str>,
        limit: usize,
        ids: Option<Vec<String>>,
    ) -> Result<Vec<RunRecord>> {
        let here = |r: &RunRecord| session.is_none() || r.session.as_deref() == session;
        let Some(ids) = ids else {
            return self.matching(cwd, limit, here);
        };
        if ids.len() > 1000 || ids.iter().any(|id| id.len() > 128 || !store::plain_id(id)) {
            return Err(Failure::invalid("expected up to 1000 run or group ids"));
        }
        let ids: HashSet<_> = ids.into_iter().collect();
        if ids.iter().any(|id| id.starts_with('g')) {
            return self.matching(cwd, limit, |r| {
                here(r)
                    && (ids.contains(&r.id) || r.group.as_ref().is_some_and(|g| ids.contains(g)))
            });
        }
        // Same as list: skip unreadable records, prefer live ones.
        let mut runs: Vec<_> = ids
            .iter()
            .filter_map(|id| self.get(id).ok())
            .filter(here)
            .collect();
        if let Some(cwd) = cwd {
            crate::projects::keep(cwd, &mut runs);
        }
        store::newest_first(&mut runs);
        runs.truncate(limit);
        Ok(runs)
    }

    /// Match on fields fixed at admission before applying the display limit.
    fn matching(
        &self,
        cwd: Option<&str>,
        limit: usize,
        keep: impl Fn(&RunRecord) -> bool,
    ) -> Result<Vec<RunRecord>> {
        let project = cwd.map(crate::projects::within);
        let here = |r: &RunRecord| project.as_ref().is_none_or(|of| of(r));
        let mut runs = self.store.page(limit, |r| keep(r) && here(r))?;
        // A failed final save may leave no readable record to overlay. Only
        // the owner has these results, even if an older record reappears.
        let retained: Vec<_> = lock(&self.live)
            .values()
            .filter(|l| *l.done.borrow() && keep(&l.run))
            .map(|l| l.run.clone())
            .collect();
        if !retained.is_empty() {
            runs.retain(|r| !retained.iter().any(|saved| saved.id == r.id));
            // Membership can read the filesystem. Never check it under the live lock.
            runs.extend(retained.into_iter().filter(here));
            store::newest_first(&mut runs);
        }
        runs.truncate(limit);
        for run in &mut runs {
            match self.update(&run.id, |_| {}) {
                Some(live) => *run = live,
                None => orphaned(run),
            }
        }
        Ok(runs)
    }

    fn feed(&self, id: &str, input: Option<mpsc::Sender<Vec<u8>>>) {
        if let Some(live) = lock(&self.live).get_mut(id) {
            live.input = input;
        }
    }

    /// Whether a run was told to stop. Its worker can still take a moment to end, and one
    /// that waits for a place sees a cancel from another process only once it has it.
    fn stopping(&self, id: &str) -> bool {
        self.store.cancel_requested(id)
            || lock(&self.live).get(id).is_some_and(|l| *l.cancel.borrow())
    }

    /// Gives a run another instruction and says how far it got: kept for the
    /// prompt of a run that has not started, sent to a worker that reads during
    /// its turn, or refused with what to do instead, also by a run that is being
    /// stopped. The same `key` is delivered once, also when asked again after the
    /// run ended; a run that has a session takes instructions only from it. One
    /// that the run has but no file could keep is an error each time it is asked:
    /// see `on_record`.
    pub async fn steer(
        &self,
        id: &str,
        text: &str,
        key: Option<&str>,
        session: Option<&str>,
    ) -> Result<Steered> {
        let original = text.trim();
        let text = scrub::redact(original).into_owned();
        let safe = original == text && !text.contains(scrub::MARK) && text.len() <= 8192;
        if text.is_empty() || text.len() > MAX_TASK {
            return Err(Failure::invalid(format!(
                "an instruction must be 1 to {MAX_TASK} bytes"
            )));
        }
        if key.is_some_and(|k| k.is_empty() || k.len() > MAX_KEY) {
            return Err(Failure::invalid(format!(
                "a key must be 1 to {MAX_KEY} bytes"
            )));
        }
        let digest = Instruction::digest(&text);
        let run = self.get(id)?;
        let instead = "a follow-up with continue_run starts when it has ended";
        let refuse = |run: RunRecord, delivery, why: &str| {
            Ok(Steered {
                run,
                delivery,
                why: Some(format!("run {id} {why}; {instead}")),
                duplicate: false,
            })
        };
        // A queued follow-up cannot count on a result. Wait for the final status.
        let stopped = |run: RunRecord| {
            Ok(Steered {
                run,
                delivery: Delivery::Rejected,
                why: Some(format!(
                    "run {id} is being stopped; wait until it has ended before deciding whether to start a new run"
                )),
                duplicate: false,
            })
        };
        // What was delivered under this key before, as it stands now.
        let earlier = |run: &RunRecord, key: &str, stopping: bool| {
            let same = run.instructions.iter().find(|t| t.key == key)?;
            // No worker had it, and none will: nothing was delivered.
            if same.delivery == Delivery::Queued && (stopping || !run.status.is_live()) {
                return None;
            }
            Some(if same.digest == digest {
                Ok(Steered {
                    delivery: same.delivery,
                    run: run.clone(),
                    why: None,
                    duplicate: true,
                })
            } else {
                let why = format!("was given another instruction with the key {key}");
                refuse(run.clone(), Delivery::Rejected, &why)
            })
        };
        if let Some(own) = &run.session
            && session != Some(own.as_str())
        {
            return refuse(run, Delivery::Rejected, "belongs to another session");
        }
        let stopping = run.status.is_live() && self.stopping(id);
        if let Some(key) = key
            && let Some(reply) = earlier(&run, key, stopping)
        {
            return self.on_record(key, reply?);
        }
        if run.action == Action::Remote {
            return refuse(run, Delivery::Unsupported, "runs on another computer");
        }
        if !run.status.is_live() {
            return refuse(run, Delivery::Rejected, "has ended");
        }
        if stopping {
            return stopped(run);
        }
        // A live message bypasses normal routing. Read current restrictions
        // outside the live lock, then check the receiving attempt under it.
        let cwd = run.cwd.clone();
        let project =
            crate::blocking(move || crate::config::Project::load(Path::new(&cwd))).await?;
        let told = instruction(&text);
        let (delivery, key, writer) = {
            let mut all = lock(&self.live);
            let Some(live) = all.get_mut(id) else {
                return refuse(run, Delivery::Rejected, "works in another OMS process");
            };
            let key = key.map_or_else(|| format!("{id}-{}", live.added.len()), Into::into);
            // Looked at again under the lock, so that nothing follows a cancel from here.
            let stopping = *live.cancel.borrow();
            if let Some(reply) = earlier(&live.run, &key, stopping) {
                drop(all);
                return self.on_record(&key, reply?);
            }
            if stopping {
                return stopped(live.run.clone());
            }
            if live.run.project_chat.is_some() {
                return refuse(
                    live.run.clone(),
                    Delivery::Rejected,
                    "requires the project chat",
                );
            }
            if live.added.len() >= MAX_ADDED {
                let why = format!("has had {MAX_ADDED} instructions already");
                return refuse(live.run.clone(), Delivery::Rejected, &why);
            }
            let kind = live
                .run
                .provider
                .as_deref()
                .and_then(|p| self.login(p))
                .map(|(login, _)| login.kind);
            let delivery = match (live.run.status, kind) {
                // Read with the prompt, which is written when the worker starts.
                (RunStatus::Queued | RunStatus::Waiting, _) => Delivery::Queued,
                (_, None) => {
                    return refuse(live.run.clone(), Delivery::Rejected, "is just starting");
                }
                (_, Some(kind)) => {
                    let steers = Capabilities::of(kind).usable(Capability::LiveSteering);
                    let message = steers.then(|| kind.message(&told, &wire_id(id, &key)));
                    let Some(message) = message.flatten() else {
                        let why = format!(
                            "is on {}, which takes no instruction during a run",
                            kind.id()
                        );
                        return refuse(live.run.clone(), Delivery::Unsupported, &why);
                    };
                    let Some(input) = &live.input else {
                        let why = "is just starting or ending";
                        return refuse(live.run.clone(), Delivery::Rejected, why);
                    };
                    if project.denies(kind.id(), live.run.model.as_deref().unwrap_or_default()) {
                        return Err(Failure::new(
                            FailureKind::PermissionDenied,
                            format!(
                                "this project denies further instructions to {} on run {id}",
                                kind.id()
                            ),
                        ));
                    }
                    if input.try_send(message).is_err() {
                        let why = format!("has not read the last {UNREAD} instructions yet");
                        return refuse(live.run.clone(), Delivery::Rejected, &why);
                    }
                    Delivery::Sent
                }
            };
            live.added.push(told);
            let before = Seen::of(&live.run);
            live.run.instructions.push(Instruction {
                key: key.clone(),
                replayable: safe && delivery == Delivery::Queued,
                text: if safe && delivery == Delivery::Queued {
                    text.clone()
                } else {
                    scrub::head(&text, 200).into()
                },
                digest,
                delivery,
                at: crate::now(),
            });
            // Other processes see it, and a retry after a restart finds the key.
            live.writer
                .queue(happened(Some(&before), &live.run, false), &live.run, false);
            (delivery, key, live.writer.clone())
        };
        // Whether that worked is looked at last, in what is on disk by then.
        let _ = self.flush(id, &writer);
        if let Ok(mut log) = self.store.open_transcript(id) {
            log.line(&format!("» {text}"));
        }
        // A worker that confirms reading does so at once, or not at all.
        let until = tokio::time::Instant::now() + ACK_WAIT;
        // From the store once the run has ended, which may be what woke it.
        let state = || {
            let run = self.get(id).ok()?;
            let told = run.instructions.iter().find(|t| t.key == key)?;
            Some((told.delivery, run.clone()))
        };
        while delivery == Delivery::Sent && tokio::time::Instant::now() < until {
            match state() {
                Some((Delivery::Sent, _)) => tokio::time::sleep(Duration::from_millis(20)).await,
                _ => break,
            }
        }
        let (delivery, run) = state().unwrap_or((delivery, self.get(id)?));
        let steered = Steered {
            run,
            delivery,
            why: None,
            duplicate: false,
        };
        self.on_record(&key, steered)
    }

    /// Passes on how far an instruction got if it is on disk. This core delivers one that
    /// is not all the same, but the next one would start a run that waits for a reset
    /// again without it: so that is an error, which says both.
    fn on_record(&self, key: &str, steered: Steered) -> Result<Steered> {
        if steered.why.is_some() {
            return Ok(steered);
        }
        let Err(mut e) = self.noted(&steered.run, key) else {
            return Ok(steered);
        };
        let id = &steered.run.id;
        let got = match steered.delivery {
            Delivery::Queued => "will be in its prompt when it starts",
            Delivery::InPrompt => "was in the prompt its worker started with",
            _ => "was sent to its worker",
        };
        let risk = if self.store.restarts(id) && self.store.hold_restart(id) {
            "Automatic restart is blocked."
        } else {
            "The next OMS process may start a run that waited for its plan to reset anew as first asked, without it."
        };
        e.message = format!(
            "run {id} has this instruction, which {got}, but no file could keep it: {}. \
             {risk} Make {} writable before OMS \
             restarts; then repeat this with the key {key} while the run is live, which records \
             it and does not give it twice, or cancel the run",
            e.message,
            self.store.dir(id).display()
        );
        Err(e)
    }

    /// Stops one run. Cancelling a finished run changes nothing. A remote job is
    /// stopped only by the user, with `oms attach <id> --stop`. An error says what a
    /// cancel that could not be saved leaves open. It waits while a worker of another
    /// process cleans up.
    pub fn cancel(&self, id: &str) -> Result<RunRecord> {
        let (run, theirs) = self.tell(id)?;
        process::stop_others(theirs.as_slice());
        Ok(run)
    }

    /// `cancel` without the wait: with the worker that is left to stop, where the owner is
    /// another process.
    pub(crate) fn tell(&self, id: &str) -> Result<(RunRecord, Option<ProcessId>)> {
        let mark = |own: bool| {
            self.store.request_cancel(id).map_err(|e| {
                let state = if !own {
                    "was not cancelled"
                } else if self.store.hold_restart(id) {
                    "stops here and automatic restart is blocked"
                } else {
                    "stops here, but the next OMS process may start it again"
                };
                let text = format!(
                    "run {id} {state}, as the cancel could not be saved ({}); restore writable \
                     storage, then cancel it again",
                    e.message
                );
                Failure::new(e.kind, text)
            })
        };
        let held = lock(&self.live).get(id).map(|live| {
            live.cancel.send_replace(true);
            live.run.clone()
        });
        if let Some(run) = held {
            // Stopped here in any case. The next core goes by the disk alone.
            if self.store.restarts(id) {
                mark(true)?;
            }
            return Ok((run, None));
        }
        let run = self.store.load(id)?;
        if run.action == Action::Remote {
            return Err(Failure::invalid(format!(
                "{id} runs on another computer; OMS stops it only when the user runs \
                 `oms attach {id} --stop`"
            )));
        }
        if run.status.is_live() {
            // Another process owns it: leave a marker, then stop its worker.
            mark(false)?;
            // Read again: its owner saves the worker first and then looks for the marker.
            let run = self.store.load(id)?;
            if run.owner.as_ref().is_some_and(process::is_alive) {
                let child = run.child.clone();
                return Ok((run, child));
            }
            process::stop_orphan(run.child.as_ref(), id);
        }
        Ok((run, None))
    }

    /// Marks a run started, unless it was cancelled or what it may pay with ended:
    /// checked under the lock that `withdraw` takes, so a run is one or the other.
    fn begin(
        &self,
        id: &str,
        req: &RunRequest,
        change: impl FnOnce(&mut RunRecord),
    ) -> Result<RunRecord> {
        let (mut run, writer) = self.begun(id, req, change)?;
        run.seq = self.flush(id, &writer).0;
        Ok(run)
    }

    fn begun(
        &self,
        id: &str,
        req: &RunRequest,
        change: impl FnOnce(&mut RunRecord),
    ) -> Result<(RunRecord, Arc<Writer>)> {
        let mut live = lock(&self.live);
        let live = live.get_mut(id).expect("run is live until drive returns");
        if *live.cancel.borrow() {
            return Err(Failure::new(FailureKind::Cancelled, "cancelled on request"));
        }
        if let (Some(account), Some(given)) =
            (&live.standing, req.standing.and_then(|s| s.given_ms))
            && live.run.started_at.is_none()
        {
            let session = live.run.session.clone().unwrap_or_default();
            let withdrawals = lock(&self.withdrawals);
            let last = [Some(account.clone()), None]
                .into_iter()
                .filter_map(|on| withdrawals.get(&(session.clone(), on)))
                .max();
            if last.is_some_and(|at| *at >= given) {
                return Err(Failure::new(
                    FailureKind::BillingBlocked,
                    withdrawn_text(account),
                ));
            }
        }
        if let (Some(account), Some(until)) = (&live.standing, req.standing.and_then(|s| s.until))
            && live.run.started_at.is_none()
            && crate::now() >= until
        {
            return Err(Failure::new(
                FailureKind::BillingBlocked,
                format!(
                    "the user's yes to pay for every run on {account} ended before this run could \
                     start, so it was not started. Do not start it again unless the user asks"
                ),
            ));
        }
        let before = Seen::of(&live.run);
        change(&mut live.run);
        live.writer
            .queue(happened(Some(&before), &live.run, false), &live.run, false);
        Ok((live.run.clone(), live.writer.clone()))
    }

    /// The user withdrew a yes to every run on an account, or on all: runs of that
    /// session that rest on it and have not started never do. Returns them.
    pub fn withdraw(&self, session: &str, account: Option<&str>) -> Vec<RunRecord> {
        // Kept for a run that the caller sent before and the core has not taken on yet.
        lock(&self.withdrawals).insert((session.into(), account.map(Into::into)), millis());
        let mut stopped = Vec::new();
        for live in lock(&self.live).values_mut() {
            let Some(on) = &live.standing else { continue };
            if !matches!(live.run.status, RunStatus::Queued | RunStatus::Waiting)
                || live.run.session.as_deref() != Some(session)
                || account.is_some_and(|a| a != on)
            {
                continue;
            }
            live.withdrawn = Some(withdrawn_text(on));
            live.cancel.send_replace(true);
            stopped.push(live.run.clone());
        }
        stopped
    }

    /// Notes on an ended run that a verify checks it, for its result to name. Best
    /// effort: a verify runs whether or not the note is kept.
    fn checked(&self, of: &str, by: &str) {
        let noted = self.decide(of, |author| {
            author.checked_by.push(by.into());
            Ok(())
        });
        if let Err(e) = noted {
            eprintln!(
                "oms: run {of} could not note its verify {by}: {}",
                e.message
            );
        }
    }

    /// Changes what is known of an ended run; another session's core may do so too.
    fn decide(
        &self,
        id: &str,
        change: impl FnOnce(&mut RunRecord) -> Result<()>,
    ) -> Result<RunRecord> {
        let _turn = self
            .store
            .hold("cache/decided.lock", "records a decision")?;
        let mut run = self.store.load(id)?;
        change(&mut run)?;
        self.store.save(&run)?;
        Ok(run)
    }

    pub fn judge(&self, id: &str, verdict: Verdict) -> Result<RunRecord> {
        self.record_verdict(id, verdict, false)
    }

    /// As `judge`, for whoever saw the run undecided: a decision made since stands.
    pub fn judge_open(&self, id: &str, verdict: Verdict) -> Result<RunRecord> {
        self.record_verdict(id, verdict, true)
    }

    fn record_verdict(&self, id: &str, verdict: Verdict, only_open: bool) -> Result<RunRecord> {
        let run = self.decide(id, |run| {
            if run.action == Action::Remote {
                return Err(Failure::invalid(format!(
                    "{id} ran on another computer: no agent's result"
                )));
            }
            if run.status.is_live() {
                return Err(Failure::invalid("the run has no result to judge yet"));
            }
            // The user may have applied or judged it since the caller read it.
            if only_open && run.decided() {
                return Err(Failure::invalid("the run already has a decision"));
            }
            run.verdict = Some(verdict);
            Ok(())
        })?;
        crate::usage::judged(&self.store, id, verdict);
        // What a model has shown is read from the records again.
        *lock(&self.verified) = None;
        Ok(run)
    }

    /// Stops every run of this process and waits until they are settled.
    pub async fn shutdown(&self) {
        self.closing.store(true, Ordering::Relaxed);
        let pending: Vec<_> = lock(&self.live)
            .values()
            .map(|l| {
                l.cancel.send_replace(true);
                l.done.clone()
            })
            .collect();
        let settle = async {
            for mut done in pending {
                let _ = done.wait_for(|d| *d).await;
            }
            let _ = self.noting.write().await;
            let _ = self.writing.lock().await;
            let _ = self.recovering.lock().await;
        };
        // Time for the grace period and for collecting a large change. Beyond
        // it the next core settles the run.
        let _ = tokio::time::timeout(Duration::from_secs(60), settle).await;
    }
}

struct Call<'a> {
    id: &'a str,
    login: &'a Login,
    cached: &'a Cached,
    program: &'a Path,
    choice: &'a Choice,
    prompt: &'a str,
    resume: Option<&'a str>,
    req: &'a RunRequest,
    review: Option<&'a workspace::Target>,
}

static PLACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\w./+-]*\w\.\w+:\d+").expect("static pattern"));

fn withdrawn_text(account: &str) -> String {
    format!(
        "the user withdrew their yes to pay for every run on {account} before this run \
         started, so it was not started. Do not start it again unless the user asks"
    )
}

/// The id an instruction carries to the worker, as the UUID that Claude expects;
/// the same for the same run and key, so a repeated call matches the first. It
/// lives as long as one worker, so it need not stay the same across builds.
fn wire_id(run: &str, key: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let half = |salt: u8| {
        let mut hasher = DefaultHasher::new();
        (salt, run, key).hash(&mut hasher);
        hasher.finish()
    };
    let (a, b) = (half(1), half(2));
    format!(
        "{:08x}-{:04x}-4{:03x}-8{:03x}-{:012x}",
        a >> 32,
        (a >> 16) & 0xffff,
        a & 0xfff,
        b >> 52,
        b & 0xffff_ffff_ffff
    )
}
