//! Runs commands on the user's other machines, through the user's own `ssh`. The
//! code goes there as a commit, into a repository of OMS beside whatever the user
//! has there; a command then lives on its own, and this side only looks.
//!
//! A command has its name before anything is sent. When a connection breaks, the
//! next one asks for that name, so nothing ever starts twice.

use crate::{
    config::{self, Config, Machine, Project},
    machines::{self, State},
    scrub,
    slurm::{self, Job, Phase},
    store::{Store, write_atomic},
    types::{Failure, FailureKind, Result},
    workspace::{self, Sendable},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, hash::Hasher, path::Path, sync::Mutex, time::Duration};
use tokio::time::Instant;

mod accounting;
pub mod facts;
mod fetch;
mod preflight;
mod records;
mod recover;
mod related;
pub mod storage;
mod transport;

use accounting::{
    SURE, again, brief, gone, look, mine, order, resting, resume, settle, submits, turn, vet,
};
pub(crate) use accounting::{confirmed, glance, wait};
use fetch::collect;
pub use fetch::{Collected, Manifest, Row, fetch, file, kept, manifest, open, results};
pub(crate) use fetch::{collection, pending, required_text};
pub use preflight::reserved;
pub(crate) use preflight::reserves;
pub use records::{forget, load, records};
use records::{prune, save};
pub use recover::{Followed, followed, next, tells};
pub(crate) use recover::{ending, heard, news, pass_on, recover};
pub(crate) use transport::Contact;
use transport::{Span, Word, ended, word};

/// How long a broken connection is tried again while nothing answers.
const PATIENCE: Duration = Duration::from_secs(600);

const MOST_ROWS: usize = 20;
const MOST_TEXT: usize = 4 << 20;
/// Logins in a row that lead nowhere. More of them can lock an address out.
const TRIES: u32 = 3;
/// How long a submission waits for its timer: a user manager that hangs stops none.
const ARMING: Duration = Duration::from_secs(5);
/// Seconds between two looks at what lives on a machine.
const PACE: i64 = 120;
/// How long a display waits for an answer.
pub(crate) const SOON: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "code")]
pub enum Progress {
    /// It was sent, and nobody has heard of it.
    Unknown,
    /// It ran when somebody last looked.
    Running,
    Ended(i32),
    /// Gone without an exit code, as after a restart of that machine.
    Lost,
    Never,
}

/// What was started, where, and from which code.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub machine: String,
    /// The repository's directory name.
    pub project: String,
    /// The place of its copies there, which tells it from others of that name.
    pub place: String,
    /// Local checkout key when different from the shared repository. For
    /// explicitly scoped project views only, never used for remote lookup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_place: Option<String>,
    pub command: String,
    /// Controller wall clock on entry, before policy checks and snapshotting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_ms: Option<i64>,
    pub started_at: i64,
    /// Break ties among runs the controller launched during the same second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<i64>,
    /// When `progress` was last learned.
    pub seen_at: i64,
    pub progress: Progress,
    /// The commit that was checked out here, and the files that differed from it.
    pub head: Option<String>,
    pub changed: usize,
    /// What it runs on there: a commit, in a directory, on a computer.
    pub commit: Option<String>,
    /// Files that differ from that commit in a directory of the user's.
    pub changed_there: usize,
    pub directory: Option<String>,
    pub computer: Option<String>,
    /// Its Tailscale id, where the configuration names the machine's `tailscale`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// For a job that was submitted instead of a command that was started.
    pub slurm: Option<Submitted>,
    /// Files and submodules that did not go along.
    #[serde(default)]
    pub left_out: usize,
    /// The same job, which had not ended when the user asked for another.
    #[serde(default)]
    pub again_of: Option<String>,
    /// When it began and ended there, both by that machine's clock.
    #[serde(default)]
    pub began_at: Option<i64>,
    #[serde(default)]
    pub ended_at: Option<i64>,
    /// Why it failed, where more is known than its exit code.
    #[serde(default)]
    pub why: Option<String>,
    /// The directory there that the user named with `--in`; no code was sent then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
    /// The directory within the code that it ran in; None without code of here.
    #[serde(default)]
    pub inside: Option<String>,
    /// Git's directory of the repository here, which tells where it was once it moved.
    #[serde(default)]
    pub repository: Option<String>,
    /// What it was given with `--data`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset: Option<Dataset>,
    /// What its project named as results when it began: a later change of the settings
    /// is not about this run.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required: Vec<String>,
    /// Only when expansion changes paths. For comparing observations, never fetching.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_rules: Option<Box<config::Results>>,
    /// Snapshot preparation and Git push on the controller's monotonic clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparation_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_ms: Option<u64>,
    /// Actual tree sent, which may differ from both HEAD and the private working tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<String>,
    #[serde(default, skip_serializing_if = "none")]
    pub results_max_mb: u64,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requirements: Vec<String>,
    /// A goal's background shell that launched this exact remote command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    /// Digest of the requested execution. The run ID is derived from the
    /// caller's retry key, which never goes on disk or to the other machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
}

/// The dataset of a run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dataset {
    /// `SET@VERSION`.
    pub id: String,
    /// Its own file VERSION named this version when the run began; else nobody knows.
    pub checked: bool,
}

impl std::fmt::Display for Dataset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let unsure = match self.checked {
            true => "",
            false => " (version not checked)",
        };
        write!(f, "{}{unsure}", self.id)
    }
}

fn none(n: &u64) -> bool {
    *n == 0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Submitted {
    /// Slurm's number on that cluster; another cluster may have the same.
    pub job: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    optional_steps: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent: Option<related::Parent>,
    /// Not released yet: nobody has compared it with the user's limits.
    pub held: bool,
    /// Slurm's words, such as `RUNNING` or, for an array, `2 RUNNING, 1 PENDING`.
    pub state: String,
    /// The last rows of the queue about it, some of them.
    pub rows: Vec<Job>,
    /// Lower bound on the number of tasks, before truncating rows for display.
    /// The queue forgets tasks before accounting catches up.
    #[serde(default)]
    tasks_seen: u64,
    /// IDs seen across observations, not just the rows kept for display.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    task_ids: BTreeSet<u32>,
    /// Looks in a row that found nothing certain.
    unsure: u32,
    /// When the last of them was, by the cluster's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unsure_at: Option<i64>,
    /// When Slurm was last asked about it, by the cluster's own clock: what a read
    /// showed is of then, and only a start since then is news.
    #[serde(default)]
    pub asked_at: Option<i64>,
    /// The user stopped it. Of a job on hold that is a wish, and from then on it is only
    /// cancelled; of any other, Slurm took the cancel, or its answer to that was lost.
    #[serde(default)]
    pub stopping: bool,
}

impl Submitted {
    /// A dependency, a resumed checkpoint or excused steps change the work
    /// without necessarily changing the command string.
    pub(crate) fn standalone(&self) -> bool {
        self.parent.is_none() && self.optional_steps.is_empty()
    }

    /// Retained display rows may be truncated, or missing a task between
    /// queue and accounting. A placement query must not change the record.
    pub(crate) fn complete_rows(&self) -> bool {
        let Some(count) = self
            .rows
            .iter()
            .try_fold(0u64, |n, r| n.checked_add(r.tasks()))
        else {
            return false;
        };
        let mut coverage = Self {
            tasks_seen: self.tasks_seen,
            task_ids: self.task_ids.clone(),
            ..Self::default()
        };
        !self.rows.is_empty() && coverage.covers(self.rows.iter(), count)
    }

    /// Can these rows account for every task ever observed? A different task
    /// or an overlapping range must not stand in for a missing one.
    fn covers<'a>(&mut self, rows: impl Iterator<Item = &'a Job>, count: u64) -> bool {
        // Bound both the durable set and the work of expanding Slurm ranges.
        const MOST_TASKS: u64 = 16_384;
        if self.tasks_seen.max(count) > MOST_TASKS {
            self.tasks_seen = self.tasks_seen.max(count);
            return false;
        }
        let ids: BTreeSet<_> = rows
            .filter_map(|r| r.task.as_deref())
            .flat_map(slurm::indices)
            .collect();
        let distinct = ids.len() as u64;
        self.task_ids.extend(ids);
        // A duplicate is not another task. A subsequent complete reading
        // can still resolve the job. Ordinary jobs have no array indices.
        let known = self.task_ids.len() as u64;
        self.tasks_seen = self
            .tasks_seen
            .max(if distinct == 0 { count } else { known });
        if known > MOST_TASKS {
            self.task_ids.clear();
            return false;
        }
        count == self.tasks_seen && (known == 0 || distinct == count)
    }
}

impl Record {
    /// Whether a look can ask for it: a job only by its number.
    fn numbered(&self) -> bool {
        self.slurm.as_ref().is_none_or(|s| s.job.is_some())
    }

    pub(crate) fn status(&self) -> crate::types::RunStatus {
        records::outcome(self).0
    }

    pub fn attempt(&self) -> Option<i64> {
        self.slurm
            .as_ref()?
            .rows
            .iter()
            .filter_map(|r| r.submitted_at)
            .max()
    }

    pub(crate) fn artifacts_verified(&self, store: &Store) -> bool {
        !self.required.is_empty()
            && self.progress == Progress::Ended(0)
            && fetch::collected(store, self) == Some(Collected::Complete)
    }

    pub fn live(&self) -> bool {
        matches!(self.progress, Progress::Running | Progress::Unknown)
    }
    /// How long it ran, by one clock: that machine's, or, where nobody could read
    /// that, this one's until somebody looked.
    pub fn secs(&self) -> i64 {
        let least = (self.seen_at - self.started_at).max(0);
        self.ran_for().unwrap_or(least)
    }

    /// The same where it is known, by the clock there or Slurm's: a job's time in the queue
    /// is no part of it. None before its end, and of one that nobody saw end.
    pub fn ran_for(&self) -> Option<i64> {
        if !matches!(self.progress, Progress::Ended(_)) {
            return None;
        }
        let there = self.ended_at.zip(self.began_at);
        let there = there.map(|(end, start)| (end - start).max(0));
        let rows = self.slurm.iter().flat_map(|s| &s.rows);
        let slurm = rows.filter_map(|j| slurm::seconds(&j.elapsed)).max();
        there.or(slurm.and_then(|s| s.try_into().ok()))
    }

    /// An end before the start is no end.
    fn ran(&mut self, (began, ended): Span) {
        self.began_at = began;
        self.ended_at = ended.filter(|end| began.is_none_or(|start| *end >= start));
    }
    /// Why nobody knows the number of a job whose submission had no answer, by what the
    /// queue `shown`; none for a command. It stays unknown, so that the same job is not
    /// submitted again, until several looks, some time after, found nothing it may be.
    fn missing(&mut self, shown: &str) -> Option<String> {
        let slurm = self.slurm.as_mut()?;
        let what = match shown {
            "none" => {
                slurm.unsure = slurm.unsure.saturating_add(1);
                "Slurm shows no job that may be it"
            }
            "many" => {
                slurm.unsure = 0;
                "Slurm shows jobs that may be it, but not which one is"
            }
            "abroad" => "it may be on another cluster",
            "early" => "Slurm shows none yet",
            _ => "nobody could read the queue",
        };
        slurm.state = "job number unknown".into();
        let gone = slurm.unsure >= SURE;
        self.progress = match gone {
            true => Progress::Lost,
            false => Progress::Unknown,
        };
        let next = match gone {
            true => "see with squeue whether it is there before you submit it again".into(),
            false => format!("`oms attach {}` looks again", self.id),
        };
        Some(format!("sbatch gave no job number: {what}; {next}"))
    }
    /// Its words were redacted where they came in.
    fn because(&mut self, why: &str) {
        self.why = Some(scrub::tail(why, 300).into());
    }
    /// Whether a job that Slurm shows under this record's number is the one it
    /// submitted: numbers come round again, and a cluster set up anew starts over. It
    /// was not submitted before this record began (5 minutes for clocks that differ),
    /// and it is in the directory Slurm named for it before, or else in the one it was
    /// submitted from. Not by a later submit time: Slurm gives a requeued job a new one.
    pub fn owns(&self, job: &Job) -> bool {
        let Some(slurm) = &self.slurm else {
            return false;
        };
        let older = job
            .submitted_at
            .is_some_and(|at| at < self.started_at - 300);
        let rows = &slurm.rows;
        let there = match &rows[..] {
            [] => self.directory.is_none() || job.directory.is_empty() || self.contains(job),
            rows => rows.iter().any(|r| r.directory == job.directory),
        };
        slurm.job.as_deref() == Some(&*job.id) && !older && there
    }
    /// Whether a job is in the directory that this run was given there.
    fn contains(&self, job: &Job) -> bool {
        let root = self.directory.as_deref().filter(|s| !s.is_empty());
        root.is_some_and(|root| Path::new(&job.directory).starts_with(root))
    }
    /// Why a job of this record waits on hold although OMS let it go, and what ends that.
    fn on_hold_again(&self) -> Option<String> {
        let slurm = self.slurm.as_ref().filter(|s| !s.held)?;
        let yours = |r: &Job| r.reason.as_deref() == Some("JobHeldUser");
        let row = slurm.rows.iter().find(|r| yours(r))?;
        Some(format!(
            "it was let go before, so you hold it, or Slurm since a restart: \
             `scontrol release {}` on {} lets it go",
            row.id, self.machine
        ))
    }
}

#[derive(Serialize)]
pub struct Asked<'a> {
    pub request_id: Option<&'a str>,
    pub cwd: &'a Path,
    pub machine: &'a str,
    pub command: &'a str,
    /// Run in this directory there as it is, instead of on this project's code.
    pub within: Option<&'a str>,
    /// The command is what `sbatch` gets.
    pub submit: bool,
    pub optional_steps: &'a [u32],
    pub after: Option<&'a str>,
    pub retry_failed: Option<&'a str>,
    pub resume_from: Option<&'a str>,
    pub requirements: &'a [String],
    /// Also when the same job waits or runs already.
    pub again: bool,
    /// `SET@VERSION`, registered there.
    pub data: Option<&'a str>,
}

/// What happens while a command is followed.
pub enum Event<'a> {
    /// The record changed.
    About(&'a Record),
    Output(&'a [u8]),
    /// Something a reader may want to know, such as a lost connection.
    Note(String),
}

/// Copies of a project keep to one place per machine, whatever worktree they
/// come from; so do its benchmark records.
pub fn place(name: &str, objects: &Path) -> String {
    let mut hash = std::hash::DefaultHasher::new();
    hash.write(objects.as_os_str().as_encoded_bytes());
    let plain = |c: char| {
        if c.is_ascii_alphanumeric() || "._-".contains(c) {
            c
        } else {
            '_'
        }
    };
    let name: String = name.chars().map(plain).take(60).collect();
    let name = name.trim_start_matches(['.', '-']);
    format!("{name}-{:08x}", hash.finish() as u32)
}

/// One word for a shell.
pub fn sh(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_=+:,./@%".contains(&b);
    if !text.is_empty() && text.bytes().all(plain) {
        return text.into();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The words of a command as one line for a shell: a single one is taken as it is.
pub fn line(words: &[String]) -> String {
    match words {
        [line] => line.clone(),
        words => words.iter().map(|w| sh(w)).collect::<Vec<_>>().join(" "),
    }
}

pub struct Link<'a> {
    store: &'a Store,
    name: &'a str,
    machine: &'a Machine,
    /// Only for unattended collection. No project rule is itself a policy.
    collection: Option<(&'a str, Option<&'a config::Results>)>,
    by: By,
}

/// For whom a job on hold is let go or cancelled.
#[derive(Clone, Copy, PartialEq)]
enum By {
    /// The user asks for it now.
    User,
    /// A session of the user is open. It lets go of a job once, as it cannot tell a later hold
    /// of the user from that of OMS.
    Session,
    /// Nobody is there: that also cancels nothing.
    Timer,
}

/// A number nobody else has: it is in names that must not meet.
pub(crate) fn fresh() -> u64 {
    use std::hash::{BuildHasher, RandomState};
    RandomState::new().hash_one(std::process::id())
}

/// A shared core can compare, benchmark and start the same project at once.
/// Give each snapshot its own Git index and discard it also on cancellation.
struct Index(std::path::PathBuf);
impl Drop for Index {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn index(store: &Store) -> Index {
    Index(store.remote().join(format!("{:016x}.index", fresh())))
}

pub(crate) async fn snapshot(store: &Store, cwd: &Path) -> Result<Sendable> {
    workspace::sendable(cwd, &index(store).0).await
}

pub(crate) async fn projected(
    store: &Store,
    cwd: &Path,
    head: &str,
) -> Result<workspace::Projection> {
    let repo = workspace::required_root(cwd).await?;
    workspace::projected(cwd, &repo, &index(store).0, head).await
}

/// The first ten names, and how many more there are.
pub(crate) fn some(names: &[String]) -> String {
    let shown = names[..names.len().min(10)].join(", ");
    match names.len().saturating_sub(10) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Where a dataset is there. Another version does not stand in, and nothing is copied.
fn located(cfg: &Config, name: &str, machine: &Machine, data: &str) -> Result<String> {
    config::dataset(data).map_err(Failure::invalid)?;
    machine.dataset(data).ok_or_else(|| {
        let versions = machines::versions(machine, data);
        let has = match versions.is_empty() {
            true => String::new(),
            false => format!("; it has {}", some(&versions)),
        };
        let holders = machines::holders(cfg, data);
        let on = match holders.is_empty() {
            true => "; it is registered nowhere".into(),
            false => format!("; it is on {}", some(&holders)),
        };
        Failure::invalid(format!(
            "{name}: {data} is not in [machines.{name}.datasets]{has}{on}"
        ))
    })
}

/// Reuse the existing run record as the receipt. Its stable name lets
/// callers find even an unreadable record rather than launching again.
/// Neither the raw retry key nor additional command text is written.
async fn fingerprint(
    key: &str,
    asked: &Asked<'_>,
    machine: &Machine,
    set_path: &str,
    results: Option<&config::Results>,
    place: &str,
    code: Option<&Sendable>,
) -> Result<(String, String)> {
    use crate::types::Instruction;
    if !(1..=128).contains(&key.len())
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        || scrub::redact(key) != key
    {
        return Err(Failure::invalid(
            "request ID needs 1 to 128 non-secret letters, digits, dots, underscores or hyphens",
        ));
    }
    let id = format!("m{}", Instruction::digest(&format!("remote/request/{key}")));
    let snapshot = match code {
        Some(c) => {
            let branch =
                workspace::git(&c.repo, &["rev-parse", "--symbolic-full-name", "HEAD"], &[])
                    .await?;
            Some((&c.head, &c.commit, branch))
        }
        None => None,
    };
    let config = (
        machine.host(asked.machine),
        &machine.root,
        &machine.tailscale,
        &machine.data,
        &machine.scratch,
        &machine.setup,
        &set_path,
        machine.submit.as_ref().and_then(|s| s.account.as_ref()),
    );
    let spec = serde_json::to_string(&(asked, &place, snapshot, config, results))
        .map_err(|_| Failure::invalid("cannot identify the requested execution"))?;
    Ok((id, Instruction::digest(&spec)))
}

/// Starts a command there and follows it to its end.
pub async fn start(
    store: &Store,
    cfg: &Config,
    asked: &Asked<'_>,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<Record> {
    let requested = crate::millis();
    if asked.optional_steps.len() > 32 || (!asked.optional_steps.is_empty() && !asked.submit) {
        return Err(Failure::invalid(
            "at most 32 optional step indices, only for Slurm",
        ));
    }
    let barred = Project::load(asked.cwd)?.bars(asked.machine);
    let machine = machines::allowed(cfg, asked.machine, barred)?;
    let set_path = match asked.data {
        Some(data) => located(cfg, asked.machine, machine, data)?,
        None => String::new(),
    };
    machines::same_device(store, asked.machine, machine).await?;
    // Two at once would not see each other's jobs.
    let mut _turn = None;
    if asked.submit {
        if machine.submit.is_none() {
            return Err(Failure::invalid(format!(
                "{0}: you have not allowed submitting there; [machines.{0}.submit] with \
                 max_gpus and max_hours in the configuration does",
                asked.machine
            )));
        }
        _turn = Some(turn(store, asked.machine).await?);
    } else if machine.scheduler.is_some() && submits(asked.command) {
        return Err(Failure::invalid(
            "jobs go there with --submit: what follows -- is then what sbatch gets",
        ));
    } else if machine.scheduler.is_some() && preflight::reserves(asked.requirements) {
        return Err(Failure::invalid(format!(
            "{} hands out GPUs, processors and memory through Slurm, and this would run on its \
             login node: use --submit, with what sbatch takes, such as --gpus=N, after --",
            asked.machine
        )));
    }
    let mut preparation_ms = None;
    let code = match asked.within {
        Some(_) => None,
        None => {
            let began = Instant::now();
            let code = snapshot(store, asked.cwd).await.map_err(|e| {
                let hint = "--in DIRECTORY runs a command there without sending code";
                Failure::new(e.kind, format!("{}; {hint}", e.message))
            })?;
            preparation_ms = began.elapsed().as_millis().try_into().ok();
            if !code.left_out.is_empty() {
                on(Event::Note(format!("stays here: {}", some(&code.left_out))));
            }
            match &code.pointers {
                Some(all) if all.is_empty() => {}
                Some(all) => on(Event::Note(format!(
                    "Git LFS files arrive as pointers: {}",
                    some(all)
                ))),
                None => on(Event::Note(
                    "nobody could tell which files are in Git LFS and arrive as pointers".into(),
                )),
            }
            if !code.submodules.is_empty() {
                let names = code.submodules.join(", ");
                on(Event::Note(format!("submodules arrive empty: {names}")));
            }
            Some(code)
        }
    };
    if machine.scheduler.is_some() && !asked.submit {
        on(Event::Note(
            "runs on the login node; --submit is for computation".into(),
        ));
    }
    let repository = workspace::project(asked.cwd).await;
    let (project, place) = match &repository {
        Some((name, objects)) => (name.clone(), place(name, objects)),
        None => ("-".into(), "none".into()),
    };
    let results = cfg.results(&project);
    let (id, intent) = if let Some(key) = asked.request_id {
        let (id, intent) = fingerprint(
            key,
            asked,
            machine,
            &set_path,
            results,
            &place,
            code.as_ref(),
        )
        .await?;
        (id, Some(intent))
    } else {
        (format!("m{:016x}", fresh()), None)
    };
    // Concurrent unkeyed launches used to share just 16 random bits per second.
    // Claim any ID before checking its record; only an explicit key can replay it.
    let claim = store.claim_request(&format!("remote/{id}"))?;
    let known = store.known(&id).map_err(|_| {
        Failure::invalid(format!(
            "cannot read request {id}; inspect it before retrying"
        ))
    })?;
    // A concurrent forget writes the marker before dropping the record.
    // Check it last, so the two operations cannot look like a fresh key.
    if records::retired(store, &id)? {
        return Err(Failure::invalid(format!(
            "request {id} was retired; inspect the earlier execution before using a new ID"
        )));
    }
    if let Some(old) = known {
        let mut prior = old
            .remote
            .filter(|r| {
                intent.is_some()
                    && old.action == crate::types::Action::Remote
                    && r.intent == intent
                    && r.machine == asked.machine
                    && r.place == place
            })
            .ok_or_else(|| {
                Failure::invalid(format!("request ID already used for different work ({id})"))
            })?;
        // A repeated request is no new wish: it lets go of the job at most once, as a session does.
        let link = Link {
            by: By::Session,
            ..Link::new(store, asked.machine, machine)
        };
        link.held(&prior)?;
        on(Event::About(&prior));
        on(Event::Note(format!(
            "request already recorded as {id}; use oms attach {id} for output"
        )));
        let held = recover::show(store, &id);
        let done = if prior.live() && prior.slurm.is_some() {
            // A lost submission response is resolved from the original
            // run's files. The original hold and limits still apply.
            settle(&link, &mut prior, SOON, _turn.take(), Some(asked.cwd), on).await
        } else if prior.slurm.is_some() && matches!(prior.progress, Progress::Ended(_)) {
            accounting::predecessor(&link, &mut prior).await
        } else {
            Ok(())
        };
        recover::shown(held.as_ref(), store, &prior, done.is_err());
        return done.map(|()| *prior);
    }
    // Only what is new: earlier runs were looked at above.
    machines::required(store, asked.machine, machine).await?;
    let expand = |p: &String| p.replace("$OMS_RUN", &id);
    let required: Vec<_> = results
        .iter()
        .flat_map(|r| &r.required)
        .map(expand)
        .collect();
    let patterns = results
        .iter()
        .flat_map(|r| &r.files)
        .map(expand)
        .chain(required.iter().cloned())
        .collect();
    let parent = std::env::var(crate::process::RUN_ENV)
        .ok()
        .and_then(|id| store.load(&id).ok())
        .filter(|r| {
            r.action == crate::types::Action::Job
                && r.status.is_live()
                && std::fs::canonicalize(asked.cwd).is_ok_and(|cwd| cwd == Path::new(&r.cwd))
        });
    let request_root = parent.as_ref().and_then(|r| r.request_root.clone());
    let launcher = parent
        .filter(|r| {
            r.workspace_observation
                .as_ref()
                .is_some_and(|w| w.goal_id.is_some())
        })
        .map(|r| r.id);
    let tree = code.as_ref().map(|c| c.tree.clone());
    let started = crate::millis();
    let mut record = Record {
        preparation_ms,
        transfer_ms: None,
        intent,
        launcher,
        id,
        machine: asked.machine.into(),
        project,
        checkout_place: code
            .as_ref()
            .and_then(|c| crate::projects::key(&c.repo))
            .filter(|key| *key != place),
        place,
        command: scrub::command(asked.command),
        requested_ms: Some(requested),
        started_at: started / 1000,
        started_ms: Some(started),
        seen_at: started / 1000,
        progress: Progress::Unknown,
        head: code.as_ref().map(|c| c.head.clone()),
        changed: code.as_ref().map_or(0, |c| c.changed),
        commit: code.as_ref().map(|c| c.commit.clone()),
        changed_there: 0,
        directory: None,
        computer: None,
        device: Link::new(store, asked.machine, machine).device(),
        slurm: asked.submit.then(|| Submitted {
            optional_steps: asked.optional_steps.to_vec(),
            ..Submitted::default()
        }),
        left_out: code
            .as_ref()
            .map_or(0, |c| c.left_out.len() + c.submodules.len()),
        again_of: None,
        began_at: None,
        ended_at: None,
        why: None,
        within: asked.within.map(String::from),
        inside: code.as_ref().map(|c| c.inside.display().to_string()),
        repository: repository.map(|(_, objects)| objects.display().to_string()),
        dataset: asked.data.map(|id| Dataset {
            id: id.into(),
            checked: false,
        }),
        results: patterns,
        required,
        result_rules: results
            .filter(|r| {
                r.files
                    .iter()
                    .chain(&r.required)
                    .any(|p| p.contains("$OMS_RUN"))
            })
            .cloned()
            .map(Box::new),
        tree,
        results_max_mb: results.map_or(0, |r| r.max_mb),
        cancelled: false,
        requirements: asked
            .requirements
            .iter()
            .map(|r| scrub::redact(r).into_owned())
            .collect(),
    };
    let extra = related::options(store, cfg, asked, &mut record).await?;
    let guard = preflight::guards(asked, record.slurm.as_ref().and_then(Submitted::resume))?;
    if !extra.is_empty() {
        record.command = scrub::command(&format!("{extra}{}", asked.command));
    }
    // What was asked for: without code of here, `commit` is what was found there.
    fn same(r: &Record) -> impl PartialEq {
        let commit = r.commit.clone().filter(|_| r.head.is_some());
        let data = r.dataset.as_ref().map(|d| d.id.clone());
        let (machine, place, command) = (r.machine.clone(), r.place.clone(), r.command.clone());
        ((machine, place, command), (commit, data))
    }
    // An older version did not record where: such a job may be the same.
    let where_ = |r: &Record| r.within.clone().or(r.inside.clone());
    let there = |r: &Record| where_(r).is_none() || where_(r) == where_(&record);
    let all = records::scan(store, asked.submit)?;
    let twin = all
        .iter()
        .find(|r| r.live() && same(r) == same(&record) && there(r));
    if let Some(twin) = twin {
        if !asked.submit {
            // What is known of it may be old, so this is no reason to refuse.
            on(Event::Note(format!(
                "{0} started the same there and was not seen to end; `oms attach {0}` follows \
                 it, --stop ends it",
                twin.id
            )));
        } else if !asked.again {
            return Err(Failure::invalid(format!(
                "the same job was submitted as {} and has not ended; --again submits another",
                twin.id
            )));
        } else {
            record.again_of = Some(twin.id.clone());
        }
    }
    let setup = machine.setup.as_deref().unwrap_or_default();
    let command = match &machine.submit {
        Some(limits) if asked.submit => {
            let account = limits.account.as_ref();
            let account = account.map(|a| format!("--account={} ", sh(a)));
            let account = account.unwrap_or_default();
            format!(
                "printf '\\036'; {}--parsable --hold {account}{extra}{}",
                if guard.is_empty() { "sbatch " } else { &guard },
                asked.command
            )
        }
        _ => format!("{guard}{}", asked.command),
    };
    let job = format!("{setup}\n{command}");
    let inside = code.as_ref().map(|c| c.inside.display().to_string());
    let done = storage::done(store, &all, asked.machine, |place| place == record.place);
    let read = storage::reads(store, &done);
    let vars = [
        ("DONE", done.as_str()),
        ("READ", read.as_str()),
        ("COMMIT", code.as_ref().map_or("", |c| &c.commit)),
        ("IN", asked.within.unwrap_or_default()),
        ("SUB", inside.as_deref().unwrap_or_default()),
        ("JOB", &job),
        ("DATA", machine.data.as_deref().unwrap_or_default()),
        ("SCRATCH", machine.scratch.as_deref().unwrap_or_default()),
        ("SET", asked.data.unwrap_or_default()),
        ("SET_PATH", &set_path),
    ];
    // First the mark: a power loss between the two would leave a run that nobody follows.
    let link = Link::new(store, asked.machine, machine);
    recover::grant(&link, cfg, &record, Some(asked.cwd), on);
    // The check of a goal is read by the goal.
    let held = match record.launcher {
        None => recover::tell(store, &record.id, on),
        Some(_) => None,
    };
    records::save_with_request(store, &record, request_root)?;
    drop(claim);
    if asked.submit {
        // Before Slurm has the job: it is on hold, and with this process killed only the timer
        // lets it go. What goes wrong is said at the end.
        let kept = store.clone();
        let arm = tokio::task::spawn_blocking(move || crate::schedule::rearm(&kept));
        let _ = tokio::time::timeout(ARMING, arm).await;
    }
    prune(store);
    let done = follow(
        &link,
        &mut record,
        Some(First {
            code: code.as_ref(),
            vars: &vars,
        }),
        PATIENCE,
        on,
    )
    .await;
    save(store, &record)?;
    let limits = machine.submit.as_ref().filter(|_| asked.submit);
    let done = match (done, limits) {
        (Ok(()), Some(limits)) => {
            let cwd = Some(asked.cwd);
            vet(&link, &mut record, limits, cwd, true).await
        }
        (Ok(()), None) => {
            finish(&link, cfg, &record, true, true, on).await;
            Ok(())
        }
        (failed, _) => failed,
    };
    recover::shown(held.as_ref(), store, &record, done.is_err());
    done.map(|()| record)
}

/// Its named results come first, and only then its output counts as read: until both
/// are here, no other run gets its copy. `shown` is whether its output reached the
/// user, `sure` whether that was of its last run.
async fn finish(
    link: &Link<'_>,
    cfg: &Config,
    record: &Record,
    shown: bool,
    sure: bool,
    on: &mut (dyn FnMut(Event) + Send),
) {
    if !matches!(collect(link, record, sure, on).await, Ok(true)) {
        // Where it was followed to its end is where the rest is.
        recover::grant(link, cfg, record, None, on);
    } else if shown && sure {
        seen(link.store, record);
    }
}

/// Fetches what a run owes with nobody there to be told. False when its machine did not
/// answer: then nothing else is asked of it either, until its pause is over.
async fn unasked(link: &Link<'_>, record: &Record, sure: bool) -> bool {
    let before = fetch::tries(link.store, record);
    match collect(link, record, sure, &mut |_| {}).await {
        Ok(_) => {}
        Err(e) if matches!(e.kind, FailureKind::TransportError | FailureKind::Timeout) => {
            gone(link, e);
            return false;
        }
        // Whoever changed the settings meanwhile stopped it: that was no try.
        Err(_) if link.check_collection().is_err() => {}
        Err(_) => fetch::tried(link.store, record, before),
    }
    true
}

/// What only a look with its user there has: the project, and which of the results that are
/// `due` it has room for.
struct Here<'a> {
    place: &'a str,
    cwd: &'a Path,
    due: &'a [String],
    room: &'a tokio::sync::OnceCell<BTreeSet<String>>,
}

/// One machine's turn: at most one look for these runs, then what those that have ended owe,
/// one after the other. Without `here` they are of any project and nobody is there: then
/// nothing is cancelled or ended, and only what OMS left on hold is let go. Says in how many
/// seconds it is worth asking again.
async fn tend(
    store: &Store,
    cfg: &Config,
    name: &str,
    live: bool,
    ids: &[String],
    here: Option<Here<'_>>,
    age: i64,
) -> Option<i64> {
    let link = Link {
        by: here.as_ref().map_or(By::Timer, |_| By::Session),
        ..Link::new(store, name, cfg.machines.get(name)?)
    };
    let mut next = None;
    if !live && let rest @ 1.. = resting(&link) {
        return Some(rest);
    }
    if live {
        resume(&link, ids, here.as_ref().map(|h| h.cwd), age).await;
        let reading = match here {
            Some(_) => look(&link, false, age).await.ok(),
            None => brief(&link, age).await,
        };
        let pause = reading.as_ref().and_then(|r| r.retry_secs());
        next = Some(pause.unwrap_or(PACE));
        if reading.is_none_or(|r| r.error.is_some()) {
            return next;
        }
        // Only now, as its check may be slow: what the others came to is known by then.
        if link.by == By::Timer {
            accounting::let_go(&link, ids).await;
        }
    }
    // Refresh just the affected records after a look or requeue.
    for id in ids {
        let Ok(mut record) = load(store, id) else {
            continue;
        };
        let elsewhere = here.as_ref().is_some_and(|h| h.place != record.place);
        if elsewhere || record.machine != name || !link.holds(&record) {
            continue;
        }
        let mut wait = fetch::retry_in(store, &record);
        if wait == Some(0) {
            let before = fetch::tries(store, &record);
            // A Slurm retry can contact the scheduler before the locked transfer, so it
            // needs a fresh check of the room here, as does what no display waits for.
            let room = match &here {
                Some(here) if record.slurm.is_none() => {
                    let room = here.room.get_or_try_init(async || {
                        let (store, place, due) =
                            (store.clone(), here.place.to_string(), here.due.to_vec());
                        crate::blocking(move || Ok(fetch::capacity(&store, &place, &due))).await
                    });
                    match room.await {
                        Ok(room) => room.contains(id),
                        Err(_) => return Some(PACE),
                    }
                }
                _ => {
                    let (store, record) = (store.clone(), record.clone());
                    let room = move || Ok(fetch::remaining(&store, &record) > 0);
                    crate::blocking(room).await.unwrap_or(false)
                }
            };
            if !room {
                // Counted, as nobody is to walk all that is kept again for it so soon.
                if here.is_none() {
                    fetch::tried(store, &record, before);
                }
                continue;
            }
            // The settings may have changed during the transfer before this one.
            let project = record.project.clone();
            let retry = Link {
                collection: Some((&project, cfg.results(&project))),
                ..link
            };
            let asked = crate::now();
            // Nobody has seen its output for that.
            match again(&retry, &mut record, &mut |_| {}).await {
                // Its machine did not answer that, so it is not asked for the files either.
                Ok(false) if let Some(why) = accounting::silent(&link, asked) => {
                    gone(&link, why);
                    return Some(resting(&link));
                }
                Ok(sure) => {
                    if !unasked(&retry, &record, sure).await {
                        return Some(resting(&link));
                    }
                }
                // The record could not be saved here.
                Err(_) => fetch::tried(store, &record, before),
            }
            wait = fetch::retry_in(store, &record);
        }
        next = next
            .into_iter()
            .chain(wait.map(|secs| secs.max(PACE / 6)))
            .min();
    }
    next
}

/// What OMS started for a project elsewhere: all that lives, and what ended in the
/// last day. Machines are asked only about what lives on them, seldom, and once for
/// all sessions; one that takes long is heard the next time. Also says in how many
/// seconds it is worth asking again. The project is told by its [`place`]: another
/// repository may have the same name. A look first settles a submission that a process
/// left unfinished when it ended, and brings the named results of what has ended.
/// With `one`, only that machine is asked and told of.
pub(crate) async fn work(
    store: &Store,
    cfg: &Config,
    recovery: impl Fn(&Record) -> bool,
    cwd: &Path,
    place: &str,
    one: Option<&str>,
    now: bool,
) -> (Vec<Record>, Option<i64>) {
    let of = |r: &Record| r.place == place && one.is_none_or(|name| name == r.machine);
    let age = if now { PACE / 6 } else { PACE };
    // One of another device than the machine is now stays as it was last seen.
    let mut all = records(store);
    let mut names = std::collections::BTreeMap::new();
    let mut next_look = None;
    let mut due = Vec::new();
    // A status refresh can resume a submission or fetch results. A newly
    // configured target or result policy is visible, not a new recovery grant.
    for r in all.iter().filter(|r| of(r)) {
        if !recovery(r) {
            if r.live() {
                next_look = Some(next_look.unwrap_or(PACE).min(PACE));
            }
            continue;
        }
        let Some(machine) = cfg.machines.get(&r.machine) else {
            continue;
        };
        if !machine.enabled {
            continue;
        }
        if !r.live() {
            let Some(delay) = fetch::retry_in(store, r) else {
                continue;
            };
            if delay > 0 {
                next_look = next_look.into_iter().chain([delay.max(PACE / 6)]).min();
                continue;
            }
        }
        // A live command may have ended by the time its record is reloaded.
        if r.slurm.is_none() {
            due.push(r.id.clone());
        }
        let (live, ids) = names
            .entry(r.machine.clone())
            .or_insert_with(|| (false, Vec::new()));
        *live |= r.live();
        ids.push(r.id.clone());
    }
    let cfg = std::sync::Arc::new(cfg.clone());
    let (due, room) = (std::sync::Arc::new(due), std::sync::Arc::default());
    let mut looks = Vec::new();
    for (name, (live, ids)) in names {
        let (store, cfg) = (store.clone(), cfg.clone());
        let (due, room) = (due.clone(), std::sync::Arc::clone(&room));
        let (place, cwd) = (place.to_string(), cwd.to_path_buf());
        looks.push(tokio::spawn(async move {
            let here = Here {
                place: &place,
                cwd: &cwd,
                due: &due,
                room: &room,
            };
            tend(&store, &cfg, &name, live, &ids, Some(here), age).await
        }));
    }
    let until = Instant::now() + SOON;
    let changed = !looks.is_empty();
    for look in looks {
        let pause = match tokio::time::timeout_at(until, look).await {
            Ok(pause) => pause.unwrap_or(Some(PACE)),
            Err(_) => Some(SOON.as_secs() as i64),
        };
        next_look = next_look.into_iter().chain(pause).min();
    }
    let recent = crate::now() - 86_400;
    if changed {
        all = records(store);
    }
    all.retain(|r| of(r) && (r.live() || r.seen_at > recent));
    // What lives, the newest first; then what ended, the last one first.
    all.sort_by_key(|r| {
        (
            !r.live(),
            std::cmp::Reverse(if r.live() { r.started_at } else { r.seen_at }),
        )
    });
    all.truncate(MOST_ROWS);
    (all, next_look)
}

/// Waits for the end of a job and gives the last part of its output. False when that
/// did not come.
async fn outlast(
    link: &Link<'_>,
    record: &mut Record,
    every: Option<i64>,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<bool> {
    let (mut told, mut trouble) = (String::new(), None::<Instant>);
    let (mut first, mut error) = (true, None);
    let normal = every.unwrap_or(60).clamp(1, 3600);
    let mut pause = normal;
    let mut said = String::new();
    loop {
        // Nothing changes any more about one that has ended.
        if record.live() {
            // Somebody asked just now: that also ends the pause after a failure.
            error = look(link, first, pause).await?.error;
            // Give a short job one earlier follow-up. The shared cache must
            // use the interval we actually waited, not the next one.
            let fresh = (0..60).contains(&crate::now().saturating_sub(record.started_at));
            pause = if first && fresh && every.is_none() && error.is_none() {
                15
            } else {
                normal
            };
            first = false;
            *record = load(link.store, &record.id)?;
            link.held(record)?;
        }
        let slurm = record.slurm.clone().unwrap_or_default();
        if slurm.state != told {
            let reason = slurm.rows.iter().find_map(|r| r.reason.clone());
            let reason = reason.map_or(String::new(), |r| format!(" ({r})"));
            on(Event::Note(format!("{}{reason}", slurm.state)));
            if let Some(why) = record.on_hold_again() {
                on(Event::Note(why));
            }
            told = slurm.state;
        }
        if !record.live() {
            break;
        }
        match error.take() {
            None => (trouble, said) = (None, String::new()),
            // Another device has the name: that is no trouble that passes.
            Some(error) if error.kind == FailureKind::InvalidRequest => return Err(error),
            Some(error) => {
                if said != error.message {
                    on(Event::Note(format!("{}; it is asked again", error.message)));
                    said.clone_from(&error.message);
                }
                let since = *trouble.get_or_insert_with(Instant::now);
                if since.elapsed() > PATIENCE * 36 {
                    return Err(error);
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(pause as u64)).await;
    }
    let rows = record.slurm.iter().flat_map(|s| &s.rows);
    let bad = rows.clone().filter(|r| r.phase() != Phase::Done);
    // Why it failed may be in a file of its own.
    let errors = bad.clone().find_map(|r| r.errors.clone());
    let files = [bad.chain(rows).find_map(|r| r.output.clone()), errors];
    if files[0].is_none() {
        let why = "Slurm names the file of its output no more: it is in the directory of the job";
        on(Event::Note(why.into()));
    }
    let mut all = true;
    for file in files.into_iter().flatten() {
        let vars = [
            ("DO", "tail"),
            ("PROJECT", &*record.place),
            ("ID", &*record.id),
            ("FILE", &file),
            ("MOST", "8000"),
        ];
        // The result is known; the output is an extra.
        let mut named = false;
        let mut bytes = |b: &[u8]| {
            if !std::mem::replace(&mut named, true) {
                on(Event::Note(format!("the end of {file}")));
            }
            on(Event::Output(b));
            true
        };
        let mut why = None;
        let mut said = |line: &str| {
            if let Word::No(text) = word(line) {
                why = Some(text);
            }
        };
        let contact = link.contact(&vars, &[], &mut said, &mut bytes).await;
        // On a compute node's own disk, nobody can read it later either.
        if let Some(why) = why {
            on(Event::Note(format!("its output cannot be shown: {why}")));
        }
        all &= matches!(contact, Ok(Contact::Said));
    }
    Ok(all)
}

/// Its output, or the end of a job's, and its named results reached the user here: what
/// it left there may go once its files are as they came.
/// It names where the run was, as it outlives the record.
/// Of a job, also when Slurm had last submitted it, as a requeue submits it anew, and
/// when Slurm was asked for what was read, by the cluster's clock (`-` for unknown).
fn seen(store: &Store, record: &Record) {
    let mut what = format!("{} {}", record.machine, record.place);
    if let Some(slurm) = &record.slurm {
        let submitted = slurm.rows.iter().filter_map(|r| r.submitted_at).max();
        let known = |at: Option<i64>| at.map_or("-".into(), |at| at.to_string());
        what += &format!(" {} {}", known(submitted), known(slurm.asked_at));
    }
    let _ = write_atomic(
        &store.remote().join(format!("{}.read", record.id)),
        what.as_bytes(),
    );
}

/// The record as it stands now: one look if it may still run.
pub async fn now(store: &Store, cfg: &Config, id: &str) -> Result<Record> {
    let record = load(store, id)?;
    if record.live() {
        let machine = machines::known(cfg, &record.machine)?;
        let reading = look(&Link::new(store, &record.machine, machine), true, 0).await?;
        if let Some(error) = reading.error {
            return Err(error);
        }
    }
    load(store, id)
}

/// Follows a command that was started before, from the first byte of its output. Of
/// a job it waits for the end.
pub async fn attach(
    store: &Store,
    cfg: &Config,
    id: &str,
    every: impl Into<Option<i64>>,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<Record> {
    let mut record = load(store, id)?;
    // Said before anything connects: its machine may be away, or gone from the settings.
    let here = fetch::brought(store, &record).filter(|_| !record.live());
    let ended = record.seen_at;
    let ended = matches!(record.progress, Progress::Ended(_)).then_some(ended);
    here.iter().for_each(|text| on(Event::Note(text.clone())));
    let on = &mut |event: Event<'_>| match &event {
        Event::Note(text) if Some(text) == here.as_ref() => {}
        _ => on(event),
    };
    let name = record.machine.clone();
    let machine = machines::known(cfg, &name)?;
    let link = Link::new(store, &name, machine);
    machines::same_device(store, &name, machine).await?;
    link.held(&record)?;
    let held = recover::show(store, id);
    if record.live() {
        recover::grant(&link, cfg, &record, None, on);
    }
    let Some(slurm) = &record.slurm else {
        let done = follow(&link, &mut record, None, PATIENCE, on).await;
        // One read again is no newer for it.
        record.seen_at = ended.unwrap_or(record.seen_at);
        save(store, &record)?;
        if done.is_ok() {
            finish(&link, cfg, &record, true, true, on).await;
        }
        recover::shown(held.as_ref(), store, &record, done.is_err());
        return done.map(|()| record);
    };
    if slurm.job.is_none() || (record.live() && slurm.held) {
        let done = settle(&link, &mut record, PATIENCE, None, None, on).await;
        if done.is_err() {
            recover::shown(held.as_ref(), store, &record, true);
        }
        done?;
    }
    let sure = again(&link, &mut record, on).await?;
    if record.live() {
        // Also one that had ended and that Slurm runs again.
        recover::grant(&link, cfg, &record, None, on);
    }
    on(Event::About(&record));
    let shown = outlast(&link, &mut record, every.into(), on).await?;
    finish(&link, cfg, &record, shown, sure, on).await;
    recover::shown(held.as_ref(), store, &record, false);
    Ok(record)
}

/// Slurm has a job again that was taken for ended, as after a requeue: it lives, and
/// what was read of it before is not its end.
pub fn reopen(store: &Store, id: &str, state: &str) -> Result<()> {
    let mut record = load(store, id)?;
    let live = record.live();
    let Some(slurm) = record.slurm.as_mut().filter(|_| !live) else {
        return Ok(());
    };
    slurm.state = state.into();
    slurm.unsure = 0;
    record.progress = Progress::Running;
    record.seen_at = crate::now();
    record.ran((None, None));
    record.why = None;
    unread(store, id);
    save(store, &record)
}

fn unread(store: &Store, id: &str) -> bool {
    match std::fs::remove_file(store.remote().join(format!("{id}.read"))) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Ends a command there. The user asked for it.
pub async fn stop(store: &Store, cfg: &Config, id: &str) -> Result<Record> {
    let mut record = load(store, id)?;
    let name = record.machine.clone();
    let link = Link::new(store, &name, machines::known(cfg, &name)?);
    machines::same_device(store, &name, link.machine).await?;
    link.held(&record)?;
    let slurm = record.slurm.as_mut();
    if let Some(slurm) = slurm.filter(|s| s.job.is_none() || s.held) {
        let numbered = slurm.job.is_some();
        // Kept before anything is asked: whatever fails now, no later look lets it go.
        slurm.stopping = true;
        save(store, &record)?;
        if !numbered {
            let done = follow(&link, &mut record, None, Duration::ZERO, &mut |_| {}).await;
            save(store, &record)?;
            done.map_err(|mut e| {
                if record.live() {
                    e.message += "; it is cancelled as soon as its number is known";
                }
                e
            })?;
        }
    }
    if let Some(job) = record.slurm.as_ref().and_then(|s| s.job.clone()) {
        mine(&link, &record, &job).await?;
        let (contact, heard) = order(&link, &record, "scancel").await?;
        let sent = match ended(id, contact, heard) {
            Err(e) if e.kind != FailureKind::Interrupted => return Err(e),
            // Its answer may be lost: an end after that is still no surprise to the user.
            sent => sent,
        };
        // Slurm can take its time to show it, and whoever reads the record is to know.
        let kept = load(store, id).and_then(|mut record| {
            if let Some(slurm) = &mut record.slurm {
                slurm.stopping = true;
            }
            save(store, &record)
        });
        sent?;
        kept.map_err(|e| unkept("Slurm took the cancel", &e))?;
        // Said as Slurm shows it after the cancel, not as it was before.
        let seen = look(&link, true, 0).await;
        let mut record = load(store, id)?;
        let live = record.live();
        if let Some(slurm) = record.slurm.as_mut().filter(|_| live) {
            slurm.state = match seen.ok().filter(|s| s.error.is_none()) {
                Some(_) => format!("cancel requested; Slurm still shows {}", slurm.state),
                None => "cancel requested; nobody could check yet".into(),
            };
        }
        return Ok(record);
    }
    let (mut heard, mut span) = (None, (None, None));
    let vars = [("DO", "stop"), ("PROJECT", &*record.place), ("ID", id)];
    let contact = link
        .contact(
            &vars,
            &[],
            &mut |line| match word(line) {
                Word::Ran(times) => span = times,
                Word::Other if line == "stopped" => record.cancelled = true,
                other => heard = Some(other),
            },
            &mut |_| true,
        )
        .await?;
    record.progress = ended(id, contact, heard)?;
    record.ran(span);
    record.why = None;
    record.seen_at = crate::now();
    save(store, &record).map_err(|e| unkept(&format!("{id} has ended there"), &e))?;
    Ok(record)
}

/// What was done there and is not in the record: that is no failure to do it.
fn unkept(done: &str, e: &Failure) -> Failure {
    let why = format!("{done}, but that could not be kept: {}", e.message);
    Failure::new(FailureKind::Interrupted, why)
}

/// What only a start needs.
#[derive(Clone, Copy)]
struct First<'a> {
    code: Option<&'a Sendable>,
    vars: &'a [(&'a str, &'a str)],
}

/// Looks at a command until it has ended. With `first`, starts it before. While nobody
/// can tell how it stands it is asked again for as long as `patience`; without any, once.
async fn follow(
    link: &Link<'_>,
    record: &mut Record,
    first: Option<First<'_>>,
    patience: Duration,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<()> {
    let (id, place) = (record.id.clone(), record.place.clone());
    // A look for a job is shared with whoever else asks, so only a command needs it.
    let _mine = record
        .slurm
        .is_none()
        .then(|| recover::mine(link.store, &id))
        .flatten();
    let (mut start, mut from, mut sent) = (first.is_some(), 0u64, false);
    let (mut pause, mut quiet) = (Duration::from_secs(2), None::<Instant>);
    let (mut tries, mut unsent) = (0, None);
    let mut known = first.is_none();
    loop {
        // Sending the code may have taken long.
        if start
            && sent
            && let Err(e) = machines::required(link.store, link.name, link.machine).await
        {
            record.progress = Progress::Never;
            record.because(&e.message);
            return Err(e);
        }
        let at = from.to_string();
        let mut vars = vec![
            (
                "DO",
                match (record.slurm.is_some(), start) {
                    (false, true) => "run",
                    (false, false) => "follow",
                    (true, true) => "submit",
                    (true, false) => "submitted",
                },
            ),
            ("PROJECT", &*place),
            ("ID", &*id),
            ("FROM", &*at),
            // Without code of here it is in a directory of the user's.
            ("IN", if record.head.is_none() { "?" } else { "" }),
        ];
        if let Some(First { vars: more, .. }) = first.filter(|_| start) {
            vars.extend(more);
        }
        let (mut last, mut met, mut span, mut checked) = (None, None, None, false);
        let events = Mutex::new(&mut *on);
        let began = start;
        let contact = link
            .contact(
                &vars,
                &[],
                &mut |line| match word(line) {
                    Word::At(commit, changed, computer, directory) => {
                        let mut known = record.clone();
                        // The machine already had the commit. A later attach
                        // cannot infer whether an earlier process pushed it.
                        if start && !sent && first.is_some_and(|f| f.code.is_some()) {
                            known.transfer_ms = Some(0);
                        }
                        // A submission is one only once its number is known.
                        if known.slurm.is_none() {
                            known.progress = Progress::Running;
                        }
                        known.seen_at = crate::now();
                        known.commit = (commit != "-").then_some(commit);
                        known.changed_there = changed;
                        known.computer = Some(computer);
                        known.directory = Some(directory);
                        known.why = None;
                        if let Some(dataset) = &mut known.dataset {
                            dataset.checked = checked;
                        }
                        // Saved at once: this process may not live to the end.
                        let _ = save(link.store, &known);
                        (events.lock().unwrap())(Event::About(&known));
                        met = Some(known);
                    }
                    Word::Other if line == "stopped" => record.cancelled = true,
                    Word::Other => {}
                    Word::Ran(times) => span = Some(times),
                    Word::Checked => checked = true,
                    Word::Note(text) => (events.lock().unwrap())(Event::Note(text)),
                    other => last = Some(other),
                },
                &mut |bytes| {
                    from += bytes.len() as u64;
                    (events.lock().unwrap())(Event::Output(bytes));
                    true
                },
            )
            .await?;
        if let Some(now) = met {
            *record = now;
            known = true;
            (start, quiet, tries, pause) = (false, None, 0, Duration::from_secs(2));
        }
        let answered = matches!(contact, Contact::Said);
        // No answer is no news. Of a start it is when it was tried: the end of one refused.
        if answered || began || at != from.to_string() {
            record.seen_at = crate::now();
        }
        if let Some(span) = span {
            record.ran(span);
        }
        let no = |why: String| Err(Failure::new(FailureKind::CommandFailed, why));
        let why = match (contact, last) {
            (Contact::Said, Some(Word::Need(repo))) => {
                let code = first.and_then(|f| f.code).filter(|_| start && !sent);
                let Some(code) = code else {
                    record.progress = Progress::Never;
                    let e = unsent.take().unwrap_or_else(|| {
                        let why = "the code was sent and is not there";
                        Failure::new(FailureKind::CommandFailed, why)
                    });
                    record.because(&e.message);
                    return Err(e);
                };
                sent = true;
                // Another start may have sent the same at the same time, and one of the
                // two fails. Whether the code is there decides.
                let began = Instant::now();
                unsent = link.push(code, &repo).await.err();
                if unsent.is_none() {
                    record.transfer_ms = began.elapsed().as_millis().try_into().ok();
                }
                continue;
            }
            (Contact::Said, Some(Word::End(code))) => {
                record.progress = Progress::Ended(code);
                return Ok(());
            }
            (Contact::Said, Some(Word::Job(job))) => {
                let slurm = record.slurm.get_or_insert_default();
                slurm.job = Some(job);
                slurm.held = true;
                slurm.unsure = 0;
                slurm.state = "on hold".into();
                record.progress = Progress::Running;
                return Ok(());
            }
            (Contact::Said, Some(Word::Lost(shown))) => {
                if let Some(why) = record.missing(&shown) {
                    record.because(&why);
                    return no(why);
                }
                record.progress = Progress::Lost;
                return Ok(());
            }
            // It has run, so whoever does not know it is not where it ran.
            (Contact::Said, Some(Word::Never)) if record.computer.is_some() => {
                let host = record.computer.as_deref().unwrap_or_default();
                return no(format!(
                    "it ran on {host}: another computer answers by this name now, or its \
                     files are gone there"
                ));
            }
            (Contact::Said, Some(Word::Never)) => {
                record.progress = Progress::Never;
                return no("it never started there".into());
            }
            (Contact::Said, Some(Word::Not(why))) => {
                record.progress = Progress::Never;
                record.because(&why);
                return no(why);
            }
            (Contact::Said, Some(Word::No(why))) if start => {
                record.progress = Progress::Never;
                record.because(&why);
                return no(why);
            }
            (Contact::Said, Some(Word::No(why))) => why,
            (Contact::Said, _) => "no clear answer".into(),
            (Contact::Refused(_, why), _) if start => {
                record.progress = Progress::Never;
                record.because(&why);
                return Err(Failure::new(FailureKind::TransportError, why));
            }
            // Of a command that is known to run, a machine that restarts is waited for.
            (Contact::Broke(why, false), _) if !known => {
                tries += 1;
                why
            }
            (Contact::Refused(State::LoginRequired, why), _) => {
                tries += 1;
                why
            }
            (Contact::Refused(_, why) | Contact::Broke(why, _), _) => why,
        };
        // It may run or not. From here on only look; the script settles which it is.
        start = false;
        save(link.store, record)?;
        let since = *quiet.get_or_insert_with(Instant::now);
        if since.elapsed() >= patience || tries >= TRIES {
            // Whoever asks by itself leaves alone a machine that gave no answer.
            let kind = match answered {
                true => FailureKind::CommandFailed,
                false => FailureKind::TransportError,
            };
            return Err(Failure::new(
                kind,
                format!("nobody can tell whether it runs: {why}"),
            ));
        }
        on(Event::Note(format!("{why}; looking again")));
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(60));
    }
}

#[cfg(test)]
mod tests;
