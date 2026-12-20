//! Runs commands on the user's other machines, through the user's own `ssh`. The
//! code goes there as a commit, into a repository of OMS beside whatever the user
//! has there; a command then lives on its own, and this side only looks.
//!
//! A command has its name before anything is sent. When a connection breaks, the
//! next one asks for that name, so nothing ever starts twice.
use crate::{
    cache::{self, Reading},
    config::{Config, Machine, Project, Submit},
    machines::{self, State},
    process::{self, End, Spec},
    runs::lock,
    scrub,
    slurm::{self, Job, Phase},
    store::{Store, write_atomic},
    types::{Action, Failure, FailureKind, Happened, Mode, Result, RunRecord, RunStatus},
    workspace::{self, Sendable},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsString,
    hash::Hasher,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{sync::watch, time::Instant};

pub mod storage;

const SCRIPT: &str = include_str!("remote.sh");
/// Nothing may ask, forward, or join a connection that has other settings. `ssh`
/// decides about host keys as the user has set it.
const OPTIONS: [&str; 13] = [
    "-T",
    "-a",
    "-x",
    "-oBatchMode=yes",
    "-oConnectTimeout=15",
    "-oServerAliveInterval=15",
    "-oServerAliveCountMax=4",
    "-oClearAllForwardings=yes",
    "-oRemoteCommand=none",
    "-oPermitLocalCommand=no",
    "-oControlMaster=no",
    "-oControlPath=none",
    "-oLogLevel=ERROR",
];
/// A server that hangs while it checks a login is not covered by the above.
const ANSWER: Duration = Duration::from_secs(90);
const LONGEST: Duration = Duration::from_secs(14 * 24 * 3600);
const PUSH: Duration = Duration::from_secs(1800);
/// The words that end a connection as it should.
const LAST: [&str; 7] = ["end", "need", "no", "never", "lost", "job", "refused"];
/// How long a broken connection is tried again while nothing answers.
const PATIENCE: Duration = Duration::from_secs(600);
const MOST_BYTES: u64 = 200 << 20;
const MOST_RECORDS: usize = 200;
const MOST_ROWS: usize = 20;
const MOST_TEXT: usize = 4 << 20;
/// Logins in a row that lead nowhere. More of them can lock an address out.
const TRIES: u32 = 3;
/// Seconds between two looks at what lives on a machine.
const PACE: i64 = 120;
/// How long a display waits for an answer.
const SOON: Duration = Duration::from_secs(8);
/// Looks that have to agree before something uncertain counts.
const SURE: u32 = 3;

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
    /// The repository's directory name and, with it, the place of its copies there.
    pub project: String,
    place: String,
    pub command: String,
    pub started_at: i64,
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
    /// For a job that was submitted instead of a command that was started.
    pub slurm: Option<Submitted>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Submitted {
    /// Slurm's number on that cluster; another cluster may have the same.
    pub job: Option<String>,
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
    /// When Slurm was last asked about it, by the cluster's own clock: what a read
    /// showed is of then, and only a start since then is news.
    #[serde(default)]
    pub asked_at: Option<i64>,
}

impl Submitted {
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
        !self.rows.is_empty() && self.clone().covers(self.rows.iter(), count)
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
    pub fn live(&self) -> bool {
        matches!(self.progress, Progress::Running | Progress::Unknown)
    }
    /// Whether a job that Slurm shows under this record's number is the one it
    /// submitted: numbers come round again, and a cluster set up anew starts over. It
    /// was not submitted before this record began (5 minutes for clocks that differ),
    /// and it is in the directory Slurm named for it before. Not by a later submit
    /// time: Slurm gives a requeued job a new one.
    pub fn owns(&self, job: &Job) -> bool {
        let Some(slurm) = &self.slurm else {
            return false;
        };
        let older = job
            .submitted_at
            .is_some_and(|at| at < self.started_at - 300);
        let rows = &slurm.rows;
        let elsewhere = !rows.is_empty() && !rows.iter().any(|r| r.directory == job.directory);
        slurm.job.as_deref() == Some(&*job.id) && !older && !elsewhere
    }
}

pub struct Asked<'a> {
    pub cwd: &'a Path,
    pub machine: &'a str,
    pub command: &'a str,
    /// Run in this directory there as it is, instead of on this project's code.
    pub within: Option<&'a str>,
    /// The command is what `sbatch` gets.
    pub submit: bool,
    /// Also when the same job waits or runs already.
    pub again: bool,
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

/// Takes what the script says out of what it passes on.
struct Marked {
    mark: Vec<u8>,
    held: Vec<u8>,
    /// Since the first word of the script.
    open: bool,
}

enum Piece<'a> {
    Said(&'a str),
    Bytes(&'a [u8]),
}

impl Marked {
    fn push(&mut self, bytes: &[u8], mut on: impl FnMut(Piece)) {
        self.held.extend(bytes);
        loop {
            let at = self
                .held
                .windows(self.mark.len())
                .position(|w| w == self.mark);
            let end = at.unwrap_or_else(|| {
                // What may still become a mark waits for the rest of it.
                let most = self.held.len().min(self.mark.len() - 1);
                let start = (0..=most)
                    .rev()
                    .find(|n| self.held.ends_with(&self.mark[..*n]));
                self.held.len() - start.unwrap_or(0)
            });
            if self.open && end > 0 {
                on(Piece::Bytes(&self.held[..end]));
            }
            self.held.drain(..end);
            if at.is_none() {
                return;
            }
            let rest = &self.held[self.mark.len()..];
            let Some(line) = rest.iter().position(|b| *b == b'\n') else {
                return;
            };
            self.open = true;
            on(Piece::Said(&String::from_utf8_lossy(&rest[..line])));
            self.held.drain(..self.mark.len() + line + 1);
        }
    }
}

/// What the login shell there is told. A login file that reads its input would take the
/// start of the script, and the rest might still mean something: then nothing runs.
const SHELL: &str = "exec bash --norc -c 'read -r l; [ \"$l\" = oms ] && exec bash --norc -s; \
                     echo \"a login file there reads what is meant for OMS\" >&2'";
const EATEN: &str = "a login file there reads what is meant for OMS";

/// How one connection ended.
#[derive(Debug, PartialEq)]
pub(crate) enum Contact {
    /// The script said its last word.
    Said,
    /// `ssh` never got in, so nothing can have run there.
    Refused(State, String),
    /// It broke, or it never became clear what happened. False when the script was
    /// never heard.
    Broke(String, bool),
}

/// The last words before the remote shell had a say are `ssh`'s own.
fn refused(stderr: &str) -> Option<State> {
    let line = stderr.lines().rfind(|l| !l.trim().is_empty())?.trim();
    // `user@host: Permission denied (publickey).`, with the name the server goes by.
    let after_host = line.split_once(": ").filter(|(who, _)| who.contains('@'));
    let denied = after_host.is_some_and(|(_, said)| said.starts_with("Permission denied ("));
    let denied = denied || line.ends_with("Too many authentication failures");
    if denied || line == "Host key verification failed." {
        Some(State::LoginRequired)
    } else if line.starts_with("ssh: connect to host ")
        || line.starts_with("ssh: Could not resolve hostname ")
    {
        Some(State::Unreachable)
    } else if line == EATEN {
        Some(State::Unknown)
    } else {
        None
    }
}

pub struct Link<'a> {
    store: &'a Store,
    name: &'a str,
    machine: &'a Machine,
}

impl<'a> Link<'a> {
    pub fn new(store: &'a Store, name: &'a str, machine: &'a Machine) -> Self {
        Self {
            store,
            name,
            machine,
        }
    }

    /// Runs the script there. `said` gets its words, `bytes` what comes between.
    pub(crate) async fn contact(
        &self,
        vars: &[(&str, &str)],
        paths: &[String],
        said: &mut (dyn FnMut(&str) + Send),
        bytes: &mut (dyn FnMut(&[u8]) -> bool + Send),
    ) -> Result<Contact> {
        let mark = format!("oms-v2-{:016x}", fresh());
        let root = sh(&self.machine.root);
        let setup = sh(self.machine.setup.as_deref().unwrap_or_default());
        let mut text = format!("MARK={mark}\nROOT={root}\nSETUP={setup}\n");
        for (name, value) in vars {
            text += &format!("{name}={}\n", sh(value));
        }
        let paths: Vec<_> = paths.iter().map(|p| sh(p)).collect();
        text += &format!("PATHS=({})\n{SCRIPT}", paths.join(" "));
        // Any login shell reads the one word of this. The script itself comes as input: on
        // a command line every user there could read it. It is a function so that nothing
        // of it runs before all of it has arrived, and nothing in it can read the rest.
        let text = format!("oms\nmain() {{\n{text}\n}}\nmain </dev/null\nexit\n");
        let host = self.machine.host(self.name);
        let args = OPTIONS.iter().copied();
        let args = args.chain(["--", host, SHELL]);
        let spec = Spec {
            program: "ssh".into(),
            args: args.map(OsString::from).collect(),
            env: process::helper_env(&[]),
            merged: false,
            cwd: "/".into(),
            stdin: text.into_bytes(),
            hold_stdin: false,
            timeout: LONGEST,
        };
        let (stop, cancel) = watch::channel(false);
        let last = AtomicBool::new(false);
        let heard = AtomicBool::new(false);
        let mut marked = Marked {
            mark: format!("\n{mark} ").into_bytes(),
            held: Vec::new(),
            open: false,
        };
        // The command there outlives a link that breaks; the link itself is a helper.
        let mut helper = None;
        let run = process::stream(
            spec,
            None,
            cancel,
            |id| helper = Some(process::Helper::new(&id)),
            |chunk| {
                let mut go_on = true;
                marked.push(chunk, |piece| match piece {
                    Piece::Said(line) => {
                        heard.store(true, Relaxed);
                        let word = line.split(' ').next().unwrap_or_default();
                        last.store(LAST.contains(&word), Relaxed);
                        said(line);
                    }
                    Piece::Bytes(b) => go_on &= bytes(b),
                });
                go_on
            },
        );
        let watchdog = async {
            tokio::time::sleep(ANSWER).await;
            if !heard.load(Relaxed) {
                let _ = stop.send(true);
            }
            std::future::pending().await
        };
        let exit = tokio::select! {
            exit = run => exit?,
            () = watchdog => unreachable!("it never ends"),
        };
        let words = scrub::redact(exit.stderr.trim()).into_owned();
        if last.load(Relaxed) {
            machines::met(self.store, self.name, State::Available, None);
            return Ok(Contact::Said);
        }
        let heard = heard.load(Relaxed);
        if !heard && let Some(state) = refused(&words) {
            let line = words.lines().last().unwrap_or_default().to_string();
            machines::met(self.store, self.name, state, Some(line.clone()));
            return Ok(Contact::Refused(state, line));
        }
        let why = match exit.end {
            End::Cancelled => "it connects but does not answer".into(),
            _ if words.is_empty() => "the connection ended".into(),
            _ => scrub::tail(&words, 300).to_string(),
        };
        machines::met(self.store, self.name, State::Unknown, Some(why.clone()));
        Ok(Contact::Broke(why, heard))
    }

    /// Brings a commit over, straight from here: no hosting service sees it.
    async fn push(&self, code: &Sendable, repo: &str) -> Result<()> {
        let ssh = format!("ssh {}", OPTIONS.join(" "));
        let env = [
            ("GIT_SSH_COMMAND", ssh.as_str()),
            ("GIT_SSH_VARIANT", "ssh"),
            ("GIT_TERMINAL_PROMPT", "0"),
        ];
        let to = format!("{}:{repo}", self.machine.host(self.name));
        let what = format!("{}:refs/oms/{}", code.commit, code.commit);
        let args = [
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "push.pushOption=",
            "push",
            "--quiet",
            // The user may have set these for pushes to a hosting service. Submodules
            // would even go there.
            "--no-recurse-submodules",
            "--no-follow-tags",
            "--no-signed",
            &to,
            &what,
        ];
        let (status, _, err) = process::capture(Spec {
            program: "git".into(),
            args: args.map(Into::into).into(),
            env: process::helper_env(&env),
            merged: false,
            cwd: code.repo.clone(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: PUSH,
        })
        .await?;
        let hint = match err.contains("bad line length character") {
            true => "; a login file there prints something, also without a terminal",
            false => "",
        };
        match status {
            0 => Ok(()),
            _ => Err(Failure::new(
                FailureKind::TransportError,
                format!(
                    "could not send the code: {}{}",
                    scrub::redact(err.trim()),
                    hint
                ),
            )),
        }
    }

    /// One short look: is it there, and what has it got. The user asked for it.
    pub async fn describe(&self) -> Result<Vec<String>> {
        let slurm = self.machine.scheduler.map_or("", |_| "1");
        let vars = [
            ("DO", "look"),
            ("PROJECT", "-"),
            ("ID", "-"),
            ("SLURM", slurm),
        ];
        let (mut answer, mut heard, mut text) = (String::new(), None, Vec::new());
        let mut said = |line: &str| match line.strip_prefix("here ") {
            Some(line) => answer = line.into(),
            None => heard = Some(word(line)),
        };
        let mut bytes = |more: &[u8]| {
            text.extend(more);
            text.len() < MOST_TEXT
        };
        let contact = self.contact(&vars, &[], &mut said, &mut bytes).await?;
        settled(contact, heard)?;
        let mut words = answer.split(' ');
        let computer = words.next().unwrap_or("?");
        let room = words.next().and_then(|r| r.parse::<u64>().ok());
        let room = room.map(|kb| format!("{} GB free", kb >> 20));
        let room = room.unwrap_or_else(|| "nothing can be written".into());
        let tools: Vec<_> = words.filter(|w| !w.is_empty()).collect();
        let mut out = vec![format!("{computer}, {room}, has {}", tools.join(" "))];
        out.extend(slurm::partitions(&String::from_utf8_lossy(&text)));
        Ok(out)
    }
}

/// A number nobody else has: it is in names that must not meet.
fn fresh() -> u64 {
    use std::hash::{BuildHasher, RandomState};
    RandomState::new().hash_one(std::process::id())
}

/// A remote job is a run of action `remote`: `runs/<id>/run.json` holds it, with
/// what is known there in `remote`, and its event log each change of status. The
/// id is the one it had in `remote/`, so taking an old record over again changes
/// nothing.
fn save(store: &Store, record: &Record) -> Result<()> {
    store.make_dir(&record.id)?;
    let _turn = turn_of(store, &record.id)?;
    // Forgotten while this look was under way: it does not come back.
    if gone(store, &record.id) {
        let _ = std::fs::remove_dir_all(store.dir(&record.id));
        return Ok(());
    }
    let known = match store.load(&record.id) {
        Ok(run) if run.action == Action::Remote => Some(run),
        Ok(_) => return Err(Failure::invalid(format!("{} is no remote job", record.id))),
        Err(_) => None,
    };
    // The log says what was last logged, also when a look died before it saved
    // the record: that is not logged again.
    let logged = store.events(&record.id, 0, usize::MAX)?;
    let last = logged.iter().rev().find_map(|e| match e.what {
        Happened::Status { to, .. } => Some(to),
        _ => None,
    });
    let from = last.or(known.as_ref().map(|r| r.status));
    let mut run = known.unwrap_or_else(|| {
        let (task, cwd) = (record.command.clone(), record.project.clone());
        RunRecord {
            created_at: record.started_at,
            ..RunRecord::new(record.id.clone(), Action::Remote, Mode::Write, task, cwd)
        }
    });
    let (to, error) = outcome(record.progress);
    run.revise(to);
    let ended = !to.is_live();
    run.started_at = Some(record.started_at);
    run.finished_at = ended.then_some(run.finished_at.unwrap_or(record.seen_at));
    run.exit_code = match record.progress {
        Progress::Ended(code) => Some(code),
        _ => None,
    };
    run.error = error;
    run.activity = record
        .slurm
        .as_ref()
        .map(|s| s.state.clone())
        .filter(|s| !ended && !s.is_empty());
    run.remote = Some(Box::new(record.clone()));
    run.seq = run.seq.max(logged.last().map_or(0, |e| e.seq));
    let what = (from != Some(to)).then(|| Happened::Status {
        from,
        to,
        error: run.error.clone().filter(|_| ended),
        exit_code: run.exit_code.filter(|_| ended),
    });
    store.log(&run.id, &mut run.seq, what.into_iter().collect())?;
    store.save(&run)
}

/// Each process that looks writes the record: one at a time, so that a change of
/// status is logged once.
fn turn_of(store: &Store, id: &str) -> Result<std::fs::File> {
    let turn = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(store.dir(id).join("remote.lock"))?;
    turn.lock()?;
    Ok(turn)
}

/// Marks a record that the user forgot.
fn tombstone(store: &Store, id: &str) -> PathBuf {
    store.remote().join(format!("{id}.gone"))
}

fn gone(store: &Store, id: &str) -> bool {
    tombstone(store, id).exists()
}

/// A remote job's status by what its computer said last.
fn outcome(progress: Progress) -> (RunStatus, Option<Failure>) {
    let failed = |kind, text: String| Some(Failure::new(kind, text));
    match progress {
        Progress::Unknown => (RunStatus::Starting, None),
        Progress::Running => (RunStatus::Running, None),
        Progress::Ended(0) => (RunStatus::Succeeded, None),
        Progress::Ended(code) => (
            RunStatus::Failed,
            failed(FailureKind::CommandFailed, format!("exit code {code}")),
        ),
        Progress::Lost => (
            RunStatus::Interrupted,
            failed(
                FailureKind::Interrupted,
                "gone there without an exit code".into(),
            ),
        ),
        Progress::Never => (
            RunStatus::Failed,
            failed(FailureKind::Unknown, "it never started there".into()),
        ),
    }
}

pub fn load(store: &Store, id: &str) -> Result<Record> {
    adopt(store, id);
    let run = store.load(id).ok().filter(|r| r.action == Action::Remote);
    let record = run.and_then(|r| r.remote);
    record
        .map(|r| *r)
        .ok_or_else(|| Failure::invalid(format!("no command `{id}` was started")))
}

/// Newest first.
pub fn records(store: &Store) -> Vec<Record> {
    take_over(store);
    // Their ids start with `m`, those of other runs with `r`: no other record is read.
    let dirs = std::fs::read_dir(store.dir("")).into_iter().flatten();
    let ids = dirs.filter_map(|d| d.ok()?.file_name().into_string().ok());
    let ids = ids.filter(|id| id.starts_with('m'));
    let mut all: Vec<_> = ids.filter_map(|id| load(store, &id).ok()).collect();
    all.sort_by_key(|r| std::cmp::Reverse(r.started_at));
    all
}

/// Takes over every record that an older version kept in `remote/`.
pub fn take_over(store: &Store) {
    let files = std::fs::read_dir(store.remote()).into_iter().flatten();
    let names = files.filter_map(|f| f.ok()?.file_name().into_string().ok());
    for id in names.filter_map(|n| n.strip_suffix(".json").map(String::from)) {
        adopt(store, &id);
    }
}

/// Takes over a record that an older version kept in `remote/<id>.json`. The old
/// file stays where it is, so that an older binary still attached to the job goes
/// on; when that wrote it again and learned more, it is taken over again. A prune
/// removes it once nothing wrote it for a week.
fn adopt(store: &Store, id: &str) {
    let plain = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()) && !gone(store, id);
    let old = store.remote().join(format!("{id}.json"));
    let Some(text) = plain.then(|| std::fs::read(&old).ok()).flatten() else {
        return;
    };
    let Ok(record) = serde_json::from_slice::<Record>(&text) else {
        return;
    };
    let current = store.load(id).ok().and_then(|r| r.remote);
    if current.is_none_or(|c| record.seen_at > c.seen_at) && save(store, &record).is_ok() {
        lock(&ADOPTED).push(id.into());
    }
}

/// Whether the run holds all that the old record of `id` says.
fn taken_over(store: &Store, id: &str) -> bool {
    let old = std::fs::read(store.remote().join(format!("{id}.json")));
    let old = old
        .ok()
        .and_then(|t| serde_json::from_slice::<Record>(&t).ok());
    let run = store.load(id).ok().and_then(|r| r.remote);
    matches!((old, run), (Some(old), Some(run)) if run.seen_at >= old.seen_at)
}

/// Old records this process took over: removed by a later one, never in the same
/// step.
static ADOPTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Ended ones make room; one that may still run is kept, whatever its age.
fn prune(store: &Store) {
    let old = records(store).into_iter().skip(MOST_RECORDS);
    for old in old.filter(|r| !r.live()) {
        let _ = forget(store, &old.id);
    }
    // What an interrupted start or fetch has left, and old records taken over that
    // no older binary wrote for a week.
    let day = Duration::from_secs(86_400);
    for file in std::fs::read_dir(store.remote()).into_iter().flatten() {
        let Ok(file) = file else { continue };
        let name = file.file_name().to_string_lossy().into_owned();
        let old = crate::store::age(&file).is_some_and(|age| age > day);
        let marks =
            name.ends_with(".gone") && crate::store::age(&file).is_some_and(|a| a > day * 7);
        if marks || (old && (name.contains(".index") || name.ends_with(".tar"))) {
            let _ = std::fs::remove_file(file.path());
        }
        let week = crate::store::age(&file).is_some_and(|age| age > day * 7);
        let now = |id: &str| lock(&ADOPTED).iter().any(|r| r == id);
        let taken = name.strip_suffix(".json").filter(|id| !id.contains('.'));
        if week && taken.is_some_and(|id| !now(id) && taken_over(store, id)) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

/// Drops the record. What runs there goes on, and nothing there is deleted.
/// Of a job whose record is gone already and that was read before OMS kept when Slurm
/// was asked, nobody can read it again: the user lets that read count, and its copy go.
pub fn forget(store: &Store, id: &str) -> Result<()> {
    if let Err(missing) = load(store, id) {
        let file = store.remote().join(format!("{id}.read"));
        let text = std::fs::read_to_string(&file).map_err(|_| missing)?;
        let words: Vec<&str> = text.split(' ').map(str::trim).collect();
        if words.get(3).is_some_and(|at| at.parse::<i64>().is_ok()) {
            return Err(Failure::invalid(format!(
                "{id} has no record, and its read needs no word from you"
            )));
        }
        let [machine, place, submitted] = [0, 1, 2].map(|i| words.get(i).copied().unwrap_or("-"));
        let text = format!("{machine} {place} {submitted} {}", storage::VOUCHED);
        return write_atomic(&file, text.as_bytes());
    }
    // First the mark, so that a look under way does not write it again.
    std::fs::write(tombstone(store, id), "")?;
    let _turn = turn_of(store, id)?;
    std::fs::remove_dir_all(store.dir(id))?;
    // Or the next look would take it over again.
    let _ = std::fs::remove_file(store.remote().join(format!("{id}.json")));
    Ok(())
}

/// Starts a command there and follows it to its end.
pub async fn start(
    store: &Store,
    cfg: &Config,
    asked: &Asked<'_>,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<Record> {
    let barred = Project::load(asked.cwd)?.bars(asked.machine);
    let machine = machines::allowed(cfg, asked.machine, barred)?;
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
        _turn = Some(turn(store)?);
    } else if machine.scheduler.is_some() && submits(asked.command) {
        return Err(Failure::invalid(
            "jobs go there with --submit: what follows -- is then what sbatch gets",
        ));
    }
    let id = format!("m{:x}{:04x}", crate::now(), fresh() as u16);
    let code = match asked.within {
        Some(_) => None,
        None => {
            let index = store.remote().join(format!("{id}.index"));
            let code = workspace::sendable(asked.cwd, &index).await;
            let _ = std::fs::remove_file(&index);
            let code = code.map_err(|e| {
                let hint = "--in DIRECTORY runs a command there without sending code";
                Failure::new(e.kind, format!("{}; {hint}", e.message))
            })?;
            if !code.left_out.is_empty() {
                let names = code.left_out[..code.left_out.len().min(10)].join(", ");
                on(Event::Note(format!("stays here: {names}")));
            }
            if !code.submodules.is_empty() {
                let names = code.submodules.join(", ");
                on(Event::Note(format!("submodules arrive empty: {names}")));
            }
            Some(code)
        }
    };
    let (project, place) = match workspace::project(asked.cwd).await {
        Some((name, objects)) => (name.clone(), place(&name, &objects)),
        None => ("-".into(), "none".into()),
    };
    let mut record = Record {
        id,
        machine: asked.machine.into(),
        project,
        place,
        command: scrub::redact(scrub::head(asked.command, 500)).into_owned(),
        started_at: crate::now(),
        seen_at: crate::now(),
        progress: Progress::Unknown,
        head: code.as_ref().map(|c| c.head.clone()),
        changed: code.as_ref().map_or(0, |c| c.changed),
        commit: code.as_ref().map(|c| c.commit.clone()),
        changed_there: 0,
        directory: None,
        computer: None,
        slurm: asked.submit.then(Submitted::default),
    };
    let twin = records(store).into_iter().find(|r| {
        let same = (&r.machine, &r.place, &r.commit, &r.command);
        r.live()
            && same
                == (
                    &record.machine,
                    &record.place,
                    &record.commit,
                    &record.command,
                )
    });
    if let Some(twin) = twin.filter(|_| asked.submit && !asked.again) {
        return Err(Failure::invalid(format!(
            "the same job was submitted as {} and has not ended; --again submits another",
            twin.id
        )));
    }
    let setup = machine.setup.as_deref().unwrap_or_default();
    let command = match &machine.submit {
        Some(limits) if asked.submit => {
            let account = limits.account.as_ref();
            let account = account.map(|a| format!("--account={} ", sh(a)));
            let account = account.unwrap_or_default();
            format!(
                "printf '\\036'; sbatch --parsable --hold {account}{}",
                asked.command
            )
        }
        _ => asked.command.into(),
    };
    let job = format!("{setup}\n{command}");
    let inside = code.as_ref().map(|c| c.inside.display().to_string());
    let done = storage::done(store, asked.machine, |place| place == record.place);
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
    ];
    save(store, &record)?;
    prune(store);
    let link = Link::new(store, asked.machine, machine);
    let done = follow(
        &link,
        &mut record,
        Some(First {
            code: code.as_ref(),
            vars: &vars,
        }),
        on,
    )
    .await;
    save(store, &record)?;
    done?;
    if let Some(limits) = machine.submit.as_ref().filter(|_| asked.submit) {
        vet(&link, &mut record, limits).await?;
    }
    Ok(record)
}

fn turn(store: &Store) -> Result<std::fs::File> {
    let turn = store.lock("remote/submit.lock")?;
    turn.ok_or_else(|| Failure::invalid("another submission is under way"))
}

/// Catches the mistake, not somebody who hides it: a command can do all the user can.
fn submits(command: &str) -> bool {
    let mut words = command.split(|c: char| !c.is_alphanumeric() && !"_-.".contains(c));
    words.any(|w| ["sbatch", "srun", "salloc"].contains(&w))
}

/// Lets a job go that keeps to the user's limits, and cancels one that does not. It
/// was submitted on hold: only Slurm knows what all its options add up to.
async fn vet(link: &Link<'_>, record: &mut Record, limits: &Submit) -> Result<()> {
    let seen = look(link, true, 0).await?;
    let Some(seen) = seen.value.filter(|_| seen.error.is_none()) else {
        let why = seen
            .error
            .map_or(String::new(), |e| format!(": {}", e.message));
        return Err(Failure::new(
            FailureKind::TransportError,
            format!("{} is on hold, as nobody could check it{why}", record.id),
        ));
    };
    let ours = records(link.store);
    let ours = ours
        .iter()
        .filter(|r| r.live() && r.machine == record.machine);
    let ours: Vec<_> = ours
        .filter_map(|r| r.slurm.as_ref()?.job.as_ref())
        .collect();
    // With what that look found out about this one.
    *record = load(link.store, &record.id)?;
    let slurm = record.slurm.get_or_insert_default();
    let job = slurm.job.clone().unwrap_or_default();
    let mut rows = seen.jobs.iter().filter(|j| j.id == job).peekable();
    if rows.peek().is_none() {
        return Err(Failure::new(
            FailureKind::TransportError,
            format!(
                "{} is on hold: Slurm does not show job {job}, so nobody could check it",
                record.id
            ),
        ));
    }
    let tasks = rows.clone().map(Job::tasks).fold(0, u64::saturating_add);
    slurm.covers(rows.clone(), tasks);
    // Somebody let it go, or the answer to that was lost: it may run, and is left alone.
    if rows.any(|row| !row.held()) {
        slurm.held = false;
        return save(link.store, record);
    }
    if !seen.confirms(record, &job) {
        return Err(Failure::invalid(format!(
            "cannot confirm that held job {job} belongs to {}; nothing was released or cancelled",
            record.id
        )));
    }
    let jobs = seen
        .jobs
        .iter()
        .filter(|j| j.live() && ours.contains(&&j.id));
    if let Some(why) = slurm::beyond(limits, &job, &jobs.collect::<Vec<_>>()) {
        control(link, record, "scancel").await?;
        record.progress = Progress::Never;
        save(link.store, record)?;
        return Err(Failure::new(
            FailureKind::LimitReached,
            format!("job {job} was cancelled before it started: {why}"),
        ));
    }
    control(link, record, "scontrol release").await?;
    if let Some(slurm) = &mut record.slurm {
        slurm.held = false;
        slurm.state = "PENDING".into();
        // As it was looked at, except that nobody holds it any more.
        let rows = seen.jobs.into_iter().filter(|j| j.id == job);
        let free = rows.map(|row| Job {
            reason: None,
            ..row
        });
        slurm.rows = free.take(MOST_ROWS).collect();
    }
    record.seen_at = crate::now();
    save(link.store, record)
}

/// Does something to exactly the job that this run submitted.
async fn control(link: &Link<'_>, record: &Record, how: &str) -> Result<()> {
    let job = record.slurm.as_ref().and_then(|s| s.job.as_deref());
    let job = job.ok_or_else(|| Failure::invalid("it has no job number"))?;
    let vars = [
        ("DO", "control"),
        ("PROJECT", &*record.place),
        ("ID", &*record.id),
        ("JOB", job),
        ("HOW", how),
    ];
    let mut heard = None;
    let mut said = |line: &str| heard = Some(word(line));
    let contact = link.contact(&vars, &[], &mut said, &mut |_| true).await?;
    settled(contact, heard).map(drop)
}

/// What one look at a machine found out about what OMS started there.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Found {
    /// Commands that have ended, with the exit code if they left one.
    runs: Vec<(String, Option<i32>)>,
    jobs: Vec<Job>,
    /// Only the prefix came from squeue. Accounting cannot authorize control.
    #[serde(default)]
    queued: usize,
    /// Lines of the queue that nobody can read.
    odd: usize,
    /// The accounting did not answer, so a job that is missing may well have ended.
    blind: bool,
    /// The cluster's clock before it asked Slurm.
    clock: Option<i64>,
}

impl Found {
    /// A recorded number alone may now belong to someone else's job. Require
    /// live queue evidence, and refuse conflicting rows of the same array.
    fn confirms(&self, record: &Record, job: &str) -> bool {
        let Some(root) = record.directory.as_deref().filter(|s| !s.is_empty()) else {
            return false;
        };
        let queue = self.jobs.get(..self.queued).unwrap_or_default();
        let mut live = false;
        for row in queue.iter().filter(|row| row.id == job) {
            if !record.owns(row)
                || row.submitted_at.is_none()
                || !Path::new(&row.directory).starts_with(root)
            {
                return false;
            }
            live |= row.live();
        }
        live
    }
}

/// One connection for all that lives on a machine, shared by every session. A
/// reading younger than `age` seconds will do.
async fn look(link: &Link<'_>, now: bool, age: i64) -> Result<Reading<Found>> {
    let live = || {
        let all = records(link.store).into_iter();
        all.filter(|r| r.live() && r.machine == link.name)
    };
    let read = async |_| {
        let (jobs, runs): (Vec<_>, Vec<_>) = live().partition(|r| r.slurm.is_some());
        let runs: Vec<_> = runs
            .iter()
            .map(|r| format!("{}/runs/{}", r.place, r.id))
            .collect();
        let jobs: Vec<_> = jobs.into_iter().filter_map(|r| r.slurm?.job).collect();
        let slurm = if jobs.is_empty() { "" } else { "1" };
        let (runs, jobs) = (runs.join(" "), jobs.join(" "));
        let vars = [
            ("DO", "state"),
            ("PROJECT", "-"),
            ("ID", "-"),
            ("RUNS", &*runs),
            ("JOBS", &*jobs),
            ("SLURM", slurm),
        ];
        let (mut found, mut ended) = (Found::default(), None);
        let texts = Mutex::new(vec![Vec::new()]);
        let mut said = |line: &str| match word(line) {
            Word::Run(id, code) => found.runs.push((id, code)),
            Word::Clock(at) => found.clock = Some(at),
            Word::Other if line == "blind" => found.blind = true,
            Word::Other if line == "history" => texts.lock().unwrap().push(Vec::new()),
            other => ended = Some(other),
        };
        let mut bytes = |more: &[u8]| {
            let mut texts = texts.lock().unwrap();
            let text = texts.last_mut().expect("the queue comes first");
            text.extend(more);
            text.len() < MOST_TEXT
        };
        let contact = link.contact(&vars, &[], &mut said, &mut bytes).await?;
        let code = settled(contact, ended)?;
        let texts = texts.into_inner().unwrap();
        let text = String::from_utf8_lossy(&texts[0]);
        let failed = |why: String| Failure::new(FailureKind::CommandFailed, why);
        let (jobs, odd) = slurm::queue(&text).map_err(failed)?;
        if code != Progress::Ended(0) {
            return Err(failed(format!("squeue: {}", scrub::tail(text.trim(), 300))));
        }
        found.queued = jobs.len();
        found.jobs = jobs;
        found.odd = odd;
        found.jobs.extend(slurm::history(&String::from_utf8_lossy(
            texts.get(1).map_or(&[][..], |t| t),
        )));
        Ok(found)
    };
    let name = cache::name("machine", &[link.name]);
    let reading = cache::shared(link.store, &name, now, |_, old| old < age, read).await?;
    if let Some(found) = reading.value.as_ref().filter(|_| reading.error.is_none()) {
        // Only records older than the reading learn from it. One that was asked for just
        // now began after the record was written, also within the same second.
        let until = reading.observed_at + i64::from(now);
        for mut record in live().filter(|r| r.seen_at < until) {
            if learn(&mut record, found) {
                record.seen_at = reading.observed_at;
                save(link.store, &record)?;
            }
        }
    }
    Ok(reading)
}

/// Takes over what a look found; false when it says nothing about this one.
fn learn(record: &mut Record, found: &Found) -> bool {
    // Its number alone may be another job's by now.
    let owned: Vec<_> = found.jobs.iter().filter(|j| record.owns(j)).collect();
    let Some(slurm) = &mut record.slurm else {
        let mine = found.runs.iter().find(|(id, _)| *id == record.id);
        if let Some((_, code)) = mine {
            record.progress = code.map_or(Progress::Lost, Progress::Ended);
        }
        return mine.is_some();
    };
    if slurm.job.is_none() {
        return false;
    }
    slurm.asked_at = found.clock.or(slurm.asked_at);
    let rows = owned;
    if rows.is_empty() && found.blind {
        slurm.state = "out of the queue; the accounting does not answer".into();
        return true;
    }
    let count = |jobs: &[Job]| jobs.iter().map(Job::tasks).fold(0, u64::saturating_add);
    let mut states = std::collections::BTreeMap::new();
    for row in &rows {
        let n = states.entry((row.phase(), &*row.state)).or_insert(0u64);
        *n = n.saturating_add(row.tasks());
    }
    let seen = states.values().copied().fold(0, u64::saturating_add);
    let before = std::mem::take(&mut slurm.rows);
    // Older records kept only a high-water count and some rows.
    if slurm.task_ids.is_empty() && !before.is_empty() {
        slurm.covers(before.iter(), count(&before));
    }
    let covered = slurm.covers(rows.iter().copied(), seen);
    slurm.state = match &states.iter().collect::<Vec<_>>()[..] {
        [] => "no longer known to Slurm".into(),
        [((_, state), 1)] => state.to_string(),
        all => {
            let all = all.iter().map(|((_, state), n)| format!("{n} {state}"));
            all.collect::<Vec<_>>().join(", ")
        }
    };
    record.progress = Progress::Running;
    let worst = states.keys().map(|(phase, _)| *phase);
    if !rows.iter().any(|r| r.live()) {
        let mut worst = worst.min().unwrap_or(Phase::Unknown);
        // Failure of one task does not tell us that all its siblings ended.
        if !rows.is_empty()
            && (!covered || states.keys().any(|(phase, _)| *phase == Phase::Unknown))
        {
            slurm.state.push_str("; incomplete accounting");
            worst = Phase::Unknown;
        } else if worst == Phase::Done
            && rows
                .iter()
                .any(|r| r.exit.is_some_and(|exit| exit != (0, 0)))
        {
            worst = Phase::Failed;
        }
        // The accounting may lag behind, and Slurm may start a job again.
        let sure = !matches!(worst, Phase::Unknown | Phase::Broken);
        slurm.unsure = if sure {
            0
        } else {
            slurm.unsure.saturating_add(1)
        };
        if sure || slurm.unsure >= SURE {
            let code = rows
                .iter()
                .filter_map(|r| r.exit)
                .map(|(code, _)| code)
                .max();
            record.progress = match worst {
                Phase::Done => Progress::Ended(0),
                Phase::Unknown => Progress::Lost,
                _ => Progress::Ended(code.filter(|c| *c != 0).unwrap_or(1)),
            };
        }
    } else {
        slurm.unsure = 0;
    }
    // Only the queue names the file of the output, and it forgets a job in minutes.
    let named = |row: &Job| before.iter().find(|b| b.task == row.task)?.output.clone();
    let rows = rows.into_iter().take(MOST_ROWS);
    slurm.rows = rows
        .map(|row| Job {
            output: row.output.clone().or_else(|| named(row)),
            gpu_type: (row.gpu_type.clone())
                .or_else(|| before.iter().find(|b| b.task == row.task)?.gpu_type.clone()),
            ..row.clone()
        })
        .collect();
    // What Slurm last said of it tells its job from another of the same number later.
    if slurm.rows.is_empty() {
        slurm.rows = before;
    }
    true
}

/// What OMS started for a project elsewhere: all that lives, and what ended in the
/// last day. Machines are asked only about what lives on them, seldom, and once for
/// all sessions; one that takes long is heard the next time. Also says in how many
/// seconds it is worth asking again.
pub async fn work(
    store: &Store,
    cfg: &Config,
    project: &str,
    now: bool,
) -> (Vec<Record>, Option<i64>) {
    let of = |r: &Record| r.project == project;
    let age = if now { PACE / 6 } else { PACE };
    let live = records(store).into_iter().filter(|r| r.live() && of(r));
    let names: std::collections::BTreeSet<_> = live.map(|r| r.machine).collect();
    let mut looks = Vec::new();
    for (name, machine) in names.iter().filter_map(|n| cfg.machines.get_key_value(n)) {
        if machine.enabled {
            let (store, name, machine) = (store.clone(), name.clone(), machine.clone());
            looks.push(tokio::spawn(async move {
                let reading = look(&Link::new(&store, &name, &machine), false, age).await;
                reading.ok().and_then(|r| r.retry_secs()).unwrap_or(PACE)
            }));
        }
    }
    let until = Instant::now() + SOON;
    let mut again = None;
    for look in looks {
        let pause = tokio::time::timeout_at(until, look).await;
        let pause = pause.map_or(SOON.as_secs() as i64, |p| p.unwrap_or(PACE));
        again = Some(again.map_or(pause, |a: i64| a.min(pause)));
    }
    let recent = crate::now() - 86_400;
    let mut all = records(store);
    all.retain(|r| of(r) && (r.live() || r.seen_at > recent));
    all.truncate(MOST_ROWS);
    (all, again)
}

/// Waits for the end of a job and gives the last part of its output.
async fn outlast(
    link: &Link<'_>,
    record: &mut Record,
    every: i64,
    // Whether what it shows is of the job's last run, so that it counts as read.
    sure: bool,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<()> {
    let (mut told, mut trouble) = (String::new(), None::<Instant>);
    let mut first = true;
    loop {
        // Somebody asked just now: that also ends the pause after a failure.
        let reading = look(link, std::mem::take(&mut first), every).await?;
        *record = load(link.store, &record.id)?;
        let slurm = record.slurm.clone().unwrap_or_default();
        if slurm.state != told {
            let reason = slurm.rows.iter().find_map(|r| r.reason.clone());
            let reason = reason.map_or(String::new(), |r| format!(" ({r})"));
            on(Event::Note(format!("{}{reason}", slurm.state)));
            told = slurm.state;
        }
        if !record.live() {
            break;
        }
        match reading.error {
            None => trouble = None,
            Some(error) => {
                let since = *trouble.get_or_insert_with(Instant::now);
                if since.elapsed() > PATIENCE * 36 {
                    return Err(error);
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(every as u64)).await;
    }
    let rows = record.slurm.iter().flat_map(|s| &s.rows);
    let bad = rows.clone().filter(|r| r.phase() != Phase::Done);
    let Some(file) = bad.chain(rows).find_map(|r| r.output.clone()) else {
        if sure {
            seen(link.store, record);
        }
        return Ok(());
    };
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
    if let Ok(Contact::Said) = link.contact(&vars, &[], &mut |_| {}, &mut bytes).await
        && sure
    {
        seen(link.store, record);
    }
    Ok(())
}

/// Its output, or the end of a job's, reached the user here: what it left there
/// may go once its files are as they came.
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
    every: i64,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<Record> {
    let mut record = load(store, id)?;
    let name = record.machine.clone();
    let machine = machines::known(cfg, &name)?;
    let link = Link::new(store, &name, machine);
    let known = record.slurm.as_ref().map(|s| s.job.is_some());
    if known != Some(true) {
        let done = follow(&link, &mut record, None, on).await;
        save(store, &record)?;
        done?;
    }
    if record.live() && record.slurm.as_ref().is_some_and(|s| s.held) {
        let limits = machine.submit.as_ref();
        let limits = limits.ok_or_else(|| Failure::invalid("submitting is not allowed there"))?;
        let _turn = turn(store)?;
        vet(&link, &mut record, limits).await?;
    }
    if record.slurm.is_some() {
        let sure = again(&link, &mut record, on).await?;
        outlast(&link, &mut record, every, sure, on).await?;
    }
    Ok(record)
}

/// A job that ended may wait or run again, requeued, or have run again and ended:
/// the queue, and the accounting for what it no longer lists, are asked once. The
/// record changes only for a live job, a later run, or a lost result that
/// accounting can now resolve for the same submission.
/// False when they could not tell: then what is read of it may be of an earlier run.
async fn again(
    link: &Link<'_>,
    record: &mut Record,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<bool> {
    let job = record.slurm.as_ref().and_then(|s| s.job.clone());
    let Some(job) = job.filter(|_| !record.live()) else {
        return Ok(true);
    };
    let vars = [
        ("DO", "state"),
        ("PROJECT", "-"),
        ("ID", "-"),
        ("RUNS", ""),
        ("JOBS", &*job),
        ("SLURM", "1"),
    ];
    let (texts, mut heard, mut blind) = (Mutex::new(vec![Vec::new()]), None, false);
    let mut clock = None;
    let mut said = |line: &str| match word(line) {
        Word::Clock(at) => clock = Some(at),
        Word::Other if line == "blind" => blind = true,
        Word::Other if line == "history" => texts.lock().unwrap().push(Vec::new()),
        Word::Other => {}
        other => heard = Some(other),
    };
    let mut bytes = |more: &[u8]| {
        let mut texts = texts.lock().unwrap();
        let text = texts.last_mut().expect("the queue comes first");
        text.extend(more);
        text.len() < MOST_TEXT
    };
    let contact = link.contact(&vars, &[], &mut said, &mut bytes).await;
    let asked = contact.ok().map(|c| settled(c, heard));
    let texts = texts.into_inner().unwrap();
    let queue = String::from_utf8_lossy(&texts[0]);
    let (Some(Ok(Progress::Ended(0))), Ok((mut jobs, _)), false) =
        (asked, slurm::queue(&queue), blind)
    else {
        on(Event::Note(format!(
            "Slurm could not say whether it ran job {job} again: what follows may be of an earlier run"
        )));
        return Ok(false);
    };
    if let Some(history) = texts.get(1) {
        jobs.extend(slurm::history(&String::from_utf8_lossy(history)));
    }
    let rows = record.slurm.iter().flat_map(|s| &s.rows);
    let before = rows.filter_map(|r| r.submitted_at).max();
    // Slurm gives a requeued job a new submit time.
    let later = |j: &Job| j.submitted_at.zip(before).is_some_and(|(at, b)| at > b);
    let owned = || jobs.iter().filter(|j| record.owns(j));
    let rerun = owned().any(|j| j.live() || later(j));
    // Accounting may have caught up after the last uncertain reading. Do
    // not adopt an older attempt, or assume missing submit times match.
    let resolving = record.progress == Progress::Lost
        && before.is_some()
        && owned().next().is_some()
        && owned().all(|j| j.submitted_at == before && !j.directory.is_empty());
    if !rerun && !resolving {
        // What is read now is of this moment.
        if let Some(slurm) = record.slurm.as_mut().filter(|_| clock.is_some()) {
            slurm.asked_at = clock;
            save(link.store, record)?;
        }
        return Ok(true);
    }
    let mut now = record.clone();
    // A new observation must stand on its own, not inherit the previous
    // attempt's uncertainty count.
    if let Some(slurm) = &mut now.slurm {
        slurm.unsure = 0;
    }
    learn(
        &mut now,
        &Found {
            jobs: owned().cloned().collect(),
            clock,
            ..Found::default()
        },
    );
    if !rerun && !matches!(now.progress, Progress::Ended(_)) {
        return Ok(false);
    }
    now.seen_at = crate::now();
    save(link.store, &now)?;
    unread(link.store, &now.id);
    let state = now.slurm.as_ref().map_or("", |s| &s.state);
    let what = if rerun {
        "Slurm ran this job again"
    } else {
        "Slurm now reports the missing result"
    };
    on(Event::Note(format!("{what}: {state}")));
    *record = now;
    Ok(true)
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
    unread(store, id);
    save(store, &record)
}

fn unread(store: &Store, id: &str) {
    let _ = std::fs::remove_file(store.remote().join(format!("{id}.read")));
}

/// Ends a command there. The user asked for it.
pub async fn stop(store: &Store, cfg: &Config, id: &str) -> Result<Record> {
    let mut record = load(store, id)?;
    let name = record.machine.clone();
    let link = Link::new(store, &name, machines::known(cfg, &name)?);
    if let Some(job) = record.slurm.as_ref().and_then(|s| s.job.clone()) {
        mine(&link, &record, &job).await?;
        control(&link, &record, "scancel").await?;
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
    let mut heard = None;
    let vars = [("DO", "stop"), ("PROJECT", &*record.place), ("ID", id)];
    let contact = link
        .contact(
            &vars,
            &[],
            &mut |line| heard = Some(word(line)),
            &mut |_| true,
        )
        .await?;
    let progress = settled(contact, heard)?;
    record.progress = progress;
    record.seen_at = crate::now();
    save(store, &record)?;
    Ok(record)
}

/// Nothing is cancelled unless Slurm's job of that number is still the one this record
/// submitted: Slurm gives a number again once its job is gone.
async fn mine(link: &Link<'_>, record: &Record, job: &str) -> Result<()> {
    let no = |why: String| Err(Failure::invalid(format!("{why}; nothing was cancelled")));
    if !record.live() {
        return no(format!(
            "{} has ended, and job {job} may be another job by now",
            record.id
        ));
    }
    let seen = look(link, true, 0).await?;
    let Some(found) = seen.value.filter(|_| seen.error.is_none()) else {
        let why = seen
            .error
            .map_or(String::new(), |e| format!(": {}", e.message));
        return Err(Failure::new(
            FailureKind::TransportError,
            format!(
                "nobody could check that job {job} is still this one{why}; nothing was cancelled"
            ),
        ));
    };
    match found.jobs.iter().find(|j| j.id == job && !record.owns(j)) {
        Some(other) => no(format!(
            "job {job} on {} was submitted at {}, and {} began at {}: it is another job",
            record.machine,
            other.submitted_at.unwrap_or_default(),
            record.id,
            record.started_at
        )),
        None if found.confirms(record, job) => Ok(()),
        None => no(format!("cannot confirm a live job {job} for {}", record.id)),
    }
}

/// Brings files of a command's directory here, into a new directory of its own.
pub async fn fetch(store: &Store, cfg: &Config, id: &str, paths: &[String]) -> Result<PathBuf> {
    let record = load(store, id)?;
    let link = Link::new(
        store,
        &record.machine,
        machines::known(cfg, &record.machine)?,
    );
    let to = store.remote().join(format!("{id}-{:04x}", fresh() as u16));
    let pack = to.with_extension("tar");
    let mut file = std::fs::File::create_new(&pack)?;
    let (mut heard, mut room, mut failed) = (None, MOST_BYTES * 2, None);
    let most = MOST_BYTES.to_string();
    let vars = [
        ("DO", "get"),
        ("PROJECT", &*record.place),
        ("ID", id),
        ("MOST", &most),
    ];
    let contact = link
        .contact(
            &vars,
            paths,
            &mut |line| heard = Some(word(line)),
            &mut |bytes| {
                room = room.saturating_sub(bytes.len() as u64);
                failed = file.write_all(bytes).err();
                room > 0 && failed.is_none()
            },
        )
        .await;
    let outcome = async {
        let ended = settled(contact?, heard)?;
        if let Some(e) = failed {
            return Err(e.into());
        }
        if ended != Progress::Ended(0) {
            return Err(Failure::new(
                FailureKind::CommandFailed,
                "they could not all be read",
            ));
        }
        crate::store::private_dir(&to)?;
        let args: [&std::ffi::OsStr; 6] = [
            "-x".as_ref(),
            "-f".as_ref(),
            pack.as_ref(),
            "-C".as_ref(),
            to.as_ref(),
            "--no-same-permissions".as_ref(),
        ];
        let (code, _, err) = process::capture(Spec {
            program: "tar".into(),
            args: args.map(Into::into).into(),
            env: process::helper_env(&[]),
            merged: false,
            cwd: "/".into(),
            stdin: Vec::new(),
            hold_stdin: false,
            timeout: Duration::from_secs(600),
        })
        .await?;
        match code {
            0 => Ok(to.clone()),
            _ => Err(Failure::new(FailureKind::CommandFailed, err)),
        }
    }
    .await;
    let _ = std::fs::remove_file(&pack);
    outcome
}

/// What the script says besides the bytes it passes on.
enum Word {
    /// It knows the command: the commit, files that differ, the computer, the directory.
    At(String, usize, String, String),
    /// It lacks the commit; this is where it goes.
    Need(String),
    End(i32),
    Lost,
    Never,
    No(String),
    /// Slurm did not take the job.
    Not(String),
    /// For whoever waits.
    Note(String),
    /// The number Slurm gave.
    Job(String),
    /// How a command ended that nobody follows.
    Run(String, Option<i32>),
    /// The machine's clock, in Unix seconds.
    Clock(i64),
    Other,
}

fn word(line: &str) -> Word {
    let (what, rest) = line.split_once(' ').unwrap_or((line, ""));
    match what {
        "at" => {
            let mut parts = rest.splitn(4, ' ').map(String::from);
            let mut next = || parts.next().unwrap_or_default();
            let (commit, changed) = (next(), next());
            Word::At(commit, changed.trim().parse().unwrap_or(0), next(), next())
        }
        "need" => Word::Need(rest.into()),
        "end" => rest.trim().parse().map_or(Word::Lost, Word::End),
        "lost" => Word::Lost,
        "never" => Word::Never,
        "no" => Word::No(rest.into()),
        "refused" => Word::Not(rest.into()),
        "note" => Word::Note(rest.into()),
        "job" => Word::Job(rest.trim().into()),
        "clock" => rest.trim().parse().map_or(Word::Other, Word::Clock),
        "run" => {
            let (id, code) = rest.split_once(' ').unwrap_or((rest, ""));
            Word::Run(id.into(), code.trim().parse().ok())
        }
        _ => Word::Other,
    }
}

/// The answer to a question that is asked once.
fn settled(contact: Contact, heard: Option<Word>) -> Result<Progress> {
    let trouble = |why: String| Err(Failure::new(FailureKind::TransportError, why));
    match (contact, heard) {
        (Contact::Said, Some(Word::End(code))) => Ok(Progress::Ended(code)),
        (Contact::Said, Some(Word::Lost)) => Ok(Progress::Lost),
        (Contact::Said, Some(Word::Never)) => Err(Failure::invalid("it never started there")),
        (Contact::Said, Some(Word::No(why))) => Err(Failure::invalid(why)),
        (Contact::Said, _) => trouble("no clear answer".into()),
        (Contact::Refused(_, why) | Contact::Broke(why, _), _) => trouble(why),
    }
}

/// What only a start needs.
#[derive(Clone, Copy)]
struct First<'a> {
    code: Option<&'a Sendable>,
    vars: &'a [(&'a str, &'a str)],
}

/// Looks at a command until it has ended. With `first`, starts it before.
async fn follow(
    link: &Link<'_>,
    record: &mut Record,
    first: Option<First<'_>>,
    on: &mut (dyn FnMut(Event) + Send),
) -> Result<()> {
    let (id, place) = (record.id.clone(), record.place.clone());
    let (mut start, mut from, mut sent) = (first.is_some(), 0u64, false);
    let (mut pause, mut quiet) = (Duration::from_secs(2), None::<Instant>);
    let (mut tries, mut unsent) = (0, None);
    let mut known = first.is_none();
    loop {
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
        ];
        if let Some(First { vars: more, .. }) = first.filter(|_| start) {
            vars.extend(more);
        }
        let (mut last, mut met) = (None, None);
        let events = Mutex::new(&mut *on);
        let contact = link
            .contact(
                &vars,
                &[],
                &mut |line| match word(line) {
                    Word::At(commit, changed, computer, directory) => {
                        let mut known = record.clone();
                        known.progress = Progress::Running;
                        known.seen_at = crate::now();
                        known.commit = (commit != "-").then_some(commit);
                        known.changed_there = changed;
                        known.computer = Some(computer);
                        known.directory = Some(directory);
                        // Saved at once: this process may not live to the end.
                        let _ = save(link.store, &known);
                        (events.lock().unwrap())(Event::About(&known));
                        met = Some(known);
                    }
                    Word::Other => {}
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
        record.seen_at = crate::now();
        let no = |why: String| Err(Failure::new(FailureKind::CommandFailed, why));
        let why = match (contact, last) {
            (Contact::Said, Some(Word::Need(repo))) => {
                let code = first.and_then(|f| f.code).filter(|_| start && !sent);
                let Some(code) = code else {
                    record.progress = Progress::Never;
                    return match unsent.take() {
                        Some(e) => Err(e),
                        None => no("the code was sent and is not there".into()),
                    };
                };
                sent = true;
                // Another start may have sent the same at the same time, and one of the
                // two fails. Whether the code is there decides.
                unsent = link.push(code, &repo).await.err();
                continue;
            }
            (Contact::Said, Some(Word::End(code))) => {
                record.progress = Progress::Ended(code);
                seen(link.store, record);
                return Ok(());
            }
            (Contact::Said, Some(Word::Job(job))) => {
                let slurm = record.slurm.get_or_insert_default();
                slurm.job = Some(job);
                slurm.held = true;
                slurm.state = "on hold".into();
                return Ok(());
            }
            (Contact::Said, Some(Word::Lost)) => {
                record.progress = Progress::Lost;
                if record.slurm.is_some() {
                    let hint = "see with squeue whether it is there before you submit it again";
                    return no(format!("sbatch gave no job number; {hint}"));
                }
                seen(link.store, record);
                return Ok(());
            }
            (Contact::Said, Some(Word::Never)) => {
                record.progress = Progress::Never;
                return no("it never started there".into());
            }
            (Contact::Said, Some(Word::Not(why))) => {
                record.progress = Progress::Never;
                return no(why);
            }
            (Contact::Said, Some(Word::No(why))) if start => {
                record.progress = Progress::Never;
                return no(why);
            }
            (Contact::Said, Some(Word::No(why))) => why,
            (Contact::Said, _) => "no clear answer".into(),
            (Contact::Refused(_, why), _) if start => {
                record.progress = Progress::Never;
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
        if since.elapsed() > PATIENCE || tries >= TRIES {
            return Err(Failure::new(
                FailureKind::TransportError,
                format!("nobody can tell whether it runs: {why}"),
            ));
        }
        on(Event::Note(format!("{why}; looking again")));
        tokio::time::sleep(pause).await;
        pause = (pause * 2).min(Duration::from_secs(60));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ProcessId;
    use RunStatus::*;

    fn store(name: &str) -> Store {
        let root =
            std::env::temp_dir().join(format!("oms-v2-remote-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Store::open(&root).unwrap()
    }
    fn job(id: &str, progress: Progress) -> Record {
        Record {
            id: id.into(),
            machine: "lab".into(),
            project: "p".into(),
            place: "p".into(),
            command: "train".into(),
            started_at: 1,
            seen_at: 1,
            progress,
            head: None,
            changed: 0,
            commit: None,
            changed_there: 0,
            directory: None,
            computer: None,
            slurm: None,
        }
    }
    fn moves(store: &Store, id: &str) -> Vec<RunStatus> {
        let events = store.events(id, 0, usize::MAX).unwrap().into_iter();
        let statuses = events.filter_map(|e| match e.what {
            Happened::Status { to, .. } => Some(to),
            _ => None,
        });
        statuses.collect()
    }

    #[test]
    fn what_a_computer_says_is_a_status_of_the_table() {
        use FailureKind::*;
        for (said, status, kind) in [
            (Progress::Unknown, Starting, None),
            (Progress::Running, Running, None),
            (Progress::Ended(0), Succeeded, None),
            (Progress::Ended(3), Failed, Some(CommandFailed)),
            (
                Progress::Lost,
                RunStatus::Interrupted,
                Some(FailureKind::Interrupted),
            ),
            (Progress::Never, Failed, Some(Unknown)),
        ] {
            let (to, error) = outcome(said);
            assert_eq!((to, error.map(|e| e.kind)), (status, kind), "{said:?}");
        }
    }

    #[test]
    fn partial_accounting_cannot_finish_an_array() {
        let array = || {
            let mut r = job("r1", Progress::Running);
            r.slurm = Some(Submitted {
                job: Some("101".into()),
                ..Default::default()
            });
            r
        };
        let mut record = array();
        let row = |task: &str, state: &str| Job {
            id: "101".into(),
            task: Some(task.into()),
            state: state.into(),
            ..Job::default()
        };
        let observe = |record: &mut Record, jobs| {
            assert!(learn(
                record,
                &Found {
                    jobs,
                    ..Default::default()
                }
            ));
        };
        observe(&mut record, vec![row("0-2%2", "PENDING")]);
        assert!(record.slurm.as_ref().unwrap().complete_rows());
        // Restart after squeue has already forgotten all but the last task.
        observe(&mut record, vec![row("2", "RUNNING")]);
        let mut record: Record =
            serde_json::from_value(serde_json::to_value(record).unwrap()).unwrap();
        let completed = |i| row(i, "COMPLETED");
        observe(&mut record, vec![completed("0"), completed("1")]);
        assert!(record.live(), "sacct omitted task 2");
        observe(
            &mut record,
            vec![completed("0"), completed("1"), row("2", "UNRECOGNIZED")],
        );
        assert!(record.live(), "one unknown state");
        observe(
            &mut record,
            vec![completed("0"), completed("1"), row("2", "REQUEUED")],
        );
        assert!(record.live());
        observe(
            &mut record,
            vec![completed("0"), completed("1"), row("2", "FAILED")],
        );
        assert_eq!(record.progress, Progress::Ended(1));
        let mut conflicting = completed("2");
        conflicting.exit = Some((3, 0));
        observe(
            &mut record,
            vec![completed("0"), completed("1"), conflicting],
        );
        assert_eq!(record.progress, Progress::Ended(3));
        observe(
            &mut record,
            vec![completed("0"), completed("1"), completed("2")],
        );
        assert_eq!(record.progress, Progress::Ended(0));

        // A repeated row, a new task or an overlapping range cannot stand
        // in for an old one, even if the count matches after a restart.
        let mut swapped = array();
        observe(&mut swapped, vec![row("1", "RUNNING"), row("2", "RUNNING")]);
        observe(&mut swapped, vec![completed("1"), completed("3")]);
        assert!(swapped.live(), "task 2 never reached an end");
        let mut swapped: Record =
            serde_json::from_slice(&serde_json::to_vec(&swapped).unwrap()).unwrap();
        observe(&mut swapped, vec![completed("1"), completed("3")]);
        assert!(swapped.live(), "the previous rows now omit task 2 too");
        assert!(!swapped.slurm.as_ref().unwrap().complete_rows());
        observe(&mut swapped, vec![completed("1-3")]);
        assert_eq!(swapped.progress, Progress::Ended(0));

        let mut partial = array();
        observe(&mut partial, vec![row("1-2", "RUNNING")]);
        observe(&mut partial, vec![row("1", "FAILED")]);
        assert!(
            partial.live(),
            "a failed task is not the end of a missing sibling"
        );
        observe(&mut partial, vec![row("1", "FAILED"), completed("2")]);
        assert_eq!(partial.progress, Progress::Ended(1));

        let mut repeated = array();
        observe(&mut repeated, vec![row("1-2", "RUNNING")]);
        observe(&mut repeated, vec![completed("1"), completed("1")]);
        assert!(repeated.live(), "two rows of task 1 stand in for task 2");
        observe(&mut repeated, vec![completed("1-2"), completed("2")]);
        assert!(repeated.live());
        let mut still_missing = repeated.clone();
        observe(&mut still_missing, vec![completed("1-2"), completed("2")]);
        assert_eq!(still_missing.progress, Progress::Lost);
        observe(&mut repeated, vec![completed("1-2")]);
        assert_eq!(repeated.progress, Progress::Ended(0));

        let mut large = array();
        // A task beyond the display cap still belongs to the array.
        observe(
            &mut large,
            (0..30).map(|i| row(&i.to_string(), "RUNNING")).collect(),
        );
        assert_eq!(large.slurm.as_ref().unwrap().rows.len(), MOST_ROWS);
        assert!(!large.slurm.as_ref().unwrap().complete_rows());
        observe(&mut large, vec![completed("0-28,30")]);
        assert!(large.live(), "missing task 29");
        observe(&mut large, vec![completed("0-30")]);
        assert_eq!(large.progress, Progress::Ended(0));
        let mut legacy = array();
        observe(&mut legacy, vec![row("0-30", "PENDING")]);
        let mut saved = serde_json::to_value(legacy).unwrap();
        saved["slurm"]
            .as_object_mut()
            .unwrap()
            .remove("task_ids")
            .unwrap();
        let mut legacy = serde_json::from_value(saved).unwrap();
        observe(&mut legacy, vec![completed("0-29,31")]);
        assert!(
            legacy.live(),
            "use older records' rows when IDs were not saved"
        );

        let mut oversized = array();
        observe(&mut oversized, vec![completed("0-4294967295")]);
        assert!(oversized.live());
        assert!(oversized.slurm.unwrap().task_ids.is_empty());
    }

    #[test]
    fn a_requeued_job_runs_again_and_its_log_says_so() {
        let store = store("requeue");
        for said in [Progress::Running, Progress::Ended(0), Progress::Running] {
            save(&store, &job("m1", said)).unwrap();
        }
        let run = store.load("m1").unwrap();
        assert_eq!(
            (run.status, run.finished_at, run.exit_code),
            (Running, None, None)
        );
        assert_eq!(moves(&store, "m1"), [Running, Succeeded, Running]);
    }

    #[test]
    fn looks_at_once_and_a_look_that_died_log_each_change_once() {
        let store = store("once");
        save(&store, &job("m1", Progress::Running)).unwrap();
        let ended = job("m1", Progress::Ended(0));
        let looks: Vec<_> = (0..8)
            .map(|_| {
                let (store, ended) = (store.clone(), ended.clone());
                std::thread::spawn(move || save(&store, &ended).unwrap())
            })
            .collect();
        for look in looks {
            look.join().unwrap();
        }
        assert_eq!(moves(&store, "m1"), [Running, Succeeded]);
        // A look that logged the end and died before it saved the record.
        let mut run = store.load("m1").unwrap();
        run.status = Running;
        store.save(&run).unwrap();
        save(&store, &ended).unwrap();
        assert_eq!(moves(&store, "m1"), [Running, Succeeded]);
        let run = store.load("m1").unwrap();
        assert_eq!((run.status, run.seq), (Succeeded, 2));
    }

    #[test]
    fn local_pruning_and_recovery_leave_remote_jobs_alone() {
        let store = store("alone");
        save(&store, &job("m1", Progress::Running)).unwrap();
        save(&store, &job("m2", Progress::Ended(0))).unwrap();
        // Even one that names an owner that died is nobody's orphan.
        let mut run = store.load("m1").unwrap();
        run.owner = Some(ProcessId {
            pid: i32::MAX,
            started: "never".into(),
        });
        store.save(&run).unwrap();
        assert!(store.orphans().unwrap().is_empty());
        store.prune(0);
        assert!(store.load("m1").is_ok() && store.load("m2").is_ok());
    }

    #[test]
    fn a_look_under_way_does_not_bring_back_a_forgotten_job() {
        let store = store("gone");
        save(&store, &job("m1", Progress::Running)).unwrap();
        forget(&store, "m1").unwrap();
        save(&store, &job("m1", Progress::Ended(0))).unwrap();
        assert!(!store.dir("m1").exists());
        assert!(records(&store).is_empty());
    }
}
