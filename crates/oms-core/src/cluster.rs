//! The user's own Slurm jobs on every registered cluster, also those OMS did not
//! submit, and what each cluster has free. Only read: nothing here submits, holds,
//! releases, requeues or cancels, and a job OMS did not submit never becomes one of
//! its own. A job is known by its machine and number, never the number alone.
use crate::{
    cache::{self, Reading},
    config::{Config, Machine},
    machines::{self, State},
    remote::{self, Contact, Link},
    scrub,
    slurm::{self, Gpus, Listed, Nodes, Phase},
    store::Store,
    types::{Failure, FailureKind, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use tokio::time::Instant;

/// The accounting is never asked about more than this.
pub const LONGEST: i64 = 7 * 86_400;
pub const DAY: i64 = 86_400;
/// How old a reading may be for anybody; for a question of the user, `SOON`.
const PACE: i64 = 60;
const SOON: i64 = 15;

/// What one look at a cluster found, kept for every session.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Seen {
    queue: Vec<Listed>,
    history: Vec<Listed>,
    /// Lines of the queue that nobody can read.
    odd: usize,
    accounting: Accounting,
    /// What `sinfo` showed, when it was asked.
    nodes: Option<Nodes>,
    /// Why it showed nothing, when it failed or was slow.
    nodes_error: Option<String>,
    /// `squeue` is not there.
    no_slurm: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accounting {
    #[default]
    Answered,
    /// The cluster keeps none: ended jobs cannot be shown.
    Off,
    /// It did not answer this time.
    NoAnswer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Unreachable,
    LoginRequired,
    /// No answer within the time given to each machine.
    Slow,
    Expired,
    Disabled,
    NoSlurm,
    /// The login worked and Slurm did not answer, which says nothing about the jobs.
    SlurmError,
}

/// How a cluster answered.
#[derive(Clone, Debug, Serialize)]
pub struct Cluster {
    pub name: String,
    pub status: Status,
    pub detail: Option<String>,
    /// When the jobs shown for it were read; older than now after a failure.
    pub observed_at: Option<i64>,
    pub accounting: Option<Accounting>,
}

/// One job, a task of an array, or a part of a heterogeneous job.
#[derive(Clone, Debug, Serialize)]
pub struct Row {
    pub machine: String,
    pub id: String,
    pub task: Option<String>,
    pub part: Option<String>,
    pub name: String,
    /// Slurm's own word.
    pub state: String,
    /// running, waiting, failed, broken, cancelled, done or unknown.
    pub phase: &'static str,
    pub reason: Option<String>,
    pub partition: String,
    /// Of one task.
    pub gpus: Option<u64>,
    pub gpu_type: Option<String>,
    pub elapsed: String,
    /// Seconds to its time limit, while it runs.
    pub left: Option<u64>,
    pub exit: Option<(i32, i32)>,
    /// Only the queue names it.
    pub output: Option<String>,
    pub submitted_at: Option<i64>,
    /// The OMS command that submitted it; none for a job of the user's own.
    pub oms: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Overview {
    pub clusters: Vec<Cluster>,
    pub jobs: Vec<Row>,
    /// Seconds of the accounting that were asked about.
    pub since: i64,
}

/// Which machines, and how patient to be.
pub struct Ask<'a> {
    pub machine: Option<&'a str>,
    pub since: i64,
    /// For a question of the user: a younger reading.
    pub refresh: bool,
    /// For each machine; one that takes longer is heard the next time.
    pub wait: Duration,
    /// The user asks, from a process that ends with its answer: nothing from before
    /// the question will do, no pause after failures holds it back, and a read given
    /// up is not counted as a failure, since nothing finishes it.
    pub now: bool,
}

fn phase(p: Phase) -> &'static str {
    match p {
        Phase::Running => "running",
        Phase::Waiting => "waiting",
        Phase::Failed => "failed",
        Phase::Broken => "broken",
        Phase::Cancelled => "cancelled",
        Phase::Done => "done",
        Phase::Unknown => "unknown",
    }
}

/// One connection: the queue, the accounting of the last `since` seconds and, with
/// `nodes`, what the nodes have.
async fn read(
    store: &Store,
    name: &str,
    machine: &Machine,
    since: i64,
    nodes: bool,
) -> Result<Seen> {
    let since = since.to_string();
    let vars = [
        ("DO", "mine"),
        ("PROJECT", "-"),
        ("ID", "-"),
        ("SINCE", &*since),
        ("NODES", if nodes { "1" } else { "" }),
    ];
    let (mut seen, mut end, mut sinfo) = (Seen::default(), None, None);
    let mut said = |line: &str| {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "unaccounted" => seen.accounting = Accounting::Off,
            "blind" => seen.accounting = Accounting::NoAnswer,
            "end" => end = rest.trim().parse::<i32>().ok(),
            "sinfo" => sinfo = rest.trim().parse::<i32>().ok(),
            _ => {}
        }
    };
    let link = Link::new(store, name, machine);
    let trouble = |kind, why: String| Err(Failure::new(kind, why));
    let names = ["queue", "history", "nodes"];
    let (contact, mut texts) = link.parts(&vars, &names, Duration::MAX, &mut said).await?;
    match contact {
        Contact::Said => {}
        Contact::Refused(State::LoginRequired, why) => {
            return trouble(FailureKind::AuthRequired, why);
        }
        Contact::Refused(_, why) | Contact::Broke(why, _) => {
            return trouble(FailureKind::TransportError, why);
        }
    }
    let queue = texts.remove("queue").unwrap_or_default();
    match end {
        Some(0) => {}
        // `exec` found no `squeue`.
        Some(127) => {
            seen.no_slurm = true;
            return Ok(seen);
        }
        Some(_) => {
            let why = format!("squeue: {}", scrub::tail(queue.trim(), 300));
            return trouble(FailureKind::CommandFailed, why);
        }
        None => return trouble(FailureKind::TransportError, "no clear answer".into()),
    }
    let (rows, odd) =
        slurm::listed(&queue).map_err(|e| Failure::new(FailureKind::CommandFailed, e))?;
    seen.queue = rows;
    seen.odd = odd;
    seen.history = slurm::accounted(&texts.remove("history").unwrap_or_default());
    let nodes = texts.remove("nodes").unwrap_or_default();
    match sinfo.map(|code| slurm::sinfo(code, &nodes)) {
        Some(Ok(nodes)) => seen.nodes = Some(nodes),
        Some(Err(why)) => seen.nodes_error = Some(why),
        None => {}
    }
    Ok(seen)
}

fn key(name: &str, machine: &Machine, since: i64) -> String {
    let since = since.to_string();
    let setup = machine.setup.as_deref().unwrap_or_default();
    cache::name("cluster", &[name, machine.host(name), &since, setup])
}

/// A machine that is not asked, and why.
fn closed(machine: &Machine) -> Option<(Status, String)> {
    let (state, why) = machines::closed(machine)?;
    let status = match state {
        State::Disabled => Status::Disabled,
        _ => Status::Expired,
    };
    Some((status, why))
}

/// The status in words, as `login required`.
fn said(status: Status) -> String {
    let word = serde_json::to_value(status).unwrap_or_default();
    word.as_str().unwrap_or_default().replace('_', " ")
}

fn status(error: &Failure) -> Status {
    match error.kind {
        FailureKind::AuthRequired => Status::LoginRequired,
        FailureKind::CommandFailed => Status::SlurmError,
        FailureKind::Timeout => Status::Slow,
        _ => Status::Unreachable,
    }
}

/// Asks these machines at once, each within `wait`; a reading younger than a minute,
/// of any session, will do. Machines that may not be used are not asked.
async fn gather<'a>(
    store: &Store,
    chosen: impl Iterator<Item = (&'a String, &'a Machine)>,
    since: i64,
    ask: &Ask<'_>,
    nodes: bool,
) -> Vec<(Cluster, Option<Seen>)> {
    let (age, now, wait) = (if ask.refresh { SOON } else { PACE }, ask.now, ask.wait);
    let mut looks = Vec::new();
    for (name, machine) in chosen {
        let cluster = |status, detail| Cluster {
            name: name.clone(),
            status,
            detail,
            observed_at: None,
            accounting: None,
        };
        if machine.scheduler.is_none() {
            let why = "no scheduler = \"slurm\" in the configuration".to_string();
            looks.push(Err(cluster(Status::NoSlurm, Some(why))));
        } else if let Some((status, why)) = closed(machine) {
            looks.push(Err(cluster(status, Some(why))));
        } else {
            let (store, name, machine) = (store.clone(), name.clone(), machine.clone());
            let key = key(&name, &machine, since);
            let task = tokio::spawn({
                let (key, name) = (key.clone(), name.clone());
                async move {
                    let fresh = move |seen: &Seen, old: i64| {
                        // A failure of `sinfo` is an answer too.
                        let asked = seen.nodes.is_some() || seen.nodes_error.is_some();
                        old < age && (asked || !nodes)
                    };
                    let read = async |_| read(&store, &name, &machine, since, nodes).await;
                    cache::shared(&store, &key, now, fresh, read).await
                }
            });
            looks.push(Ok((name, key, task)));
        }
    }
    let until = Instant::now() + wait;
    let mut all = Vec::new();
    for look in looks {
        let (name, key, task) = match look {
            Ok(look) => look,
            Err(cluster) => {
                all.push((cluster, None));
                continue;
            }
        };
        let reading: std::result::Result<Reading<Seen>, Failure> =
            match tokio::time::timeout_at(until, task).await {
                Ok(Ok(reading)) => reading,
                Ok(Err(e)) => Err(Failure::new(FailureKind::Unknown, e.to_string())),
                // It goes on; the next question finds its answer.
                Err(_) => {
                    let text = format!("no answer within {} s", wait.as_secs());
                    let error = Failure::new(FailureKind::Timeout, text);
                    // Its pause keeps a login that hangs from being tried at every question,
                    // where the read goes on.
                    let kept = match now {
                        true => cache::peek::<Seen>(store, &key).map(|mut kept| {
                            kept.error = Some(error.clone());
                            kept
                        }),
                        false => cache::gave_up::<Seen>(store, &key, error.clone()),
                    };
                    kept.ok_or(error)
                }
            };
        let (seen, observed_at, error) = match reading {
            Ok(r) => (r.value, r.observed_at, r.error),
            Err(error) => (None, 0, Some(error)),
        };
        let (status, detail) = match (&error, &seen) {
            (Some(error), _) => (
                status(error),
                Some(scrub::tail(&error.message, 300).to_string()),
            ),
            (None, Some(s)) if s.no_slurm => (Status::NoSlurm, Some("squeue is not there".into())),
            (None, _) => (Status::Ok, None),
        };
        let cluster = Cluster {
            name,
            status,
            detail,
            observed_at: seen.as_ref().map(|_| observed_at),
            accounting: seen.as_ref().filter(|s| !s.no_slurm).map(|s| s.accounting),
        };
        all.push((cluster, seen));
    }
    all
}

/// Records by machine and Slurm's number, the newest first: numbers come round again.
type Ours = BTreeMap<(String, String), Vec<remote::Record>>;

/// OMS's own jobs there, with the records that submitted them.
fn submitted(store: &Store) -> Ours {
    let mut ours = Ours::new();
    for r in remote::records(store) {
        if let Some(job) = r.slurm.as_ref().and_then(|s| s.job.clone()) {
            ours.entry((r.machine.clone(), job)).or_default().push(r);
        }
    }
    ours
}

fn rows(name: &str, seen: &Seen, ours: &Ours) -> Vec<Row> {
    let mut known = BTreeSet::new();
    let queued = seen.queue.iter();
    let all = queued.chain(&seen.history).filter(|l| {
        // The queue first: the accounting may lag behind it.
        known.insert((l.job.id.clone(), l.job.task.clone(), l.part.clone()))
    });
    let row = |l: &Listed| {
        let job = &l.job;
        let running = job.phase() == Phase::Running;
        let used = slurm::seconds(&job.elapsed);
        Row {
            machine: name.into(),
            id: job.id.clone(),
            task: job.task.clone(),
            part: l.part.clone(),
            name: job.name.clone(),
            state: job.state.clone(),
            phase: phase(job.phase()),
            reason: job.reason.clone(),
            partition: job.partition.clone(),
            gpus: job.gpus,
            gpu_type: job.gpu_type.clone(),
            elapsed: job.elapsed.clone(),
            left: job
                .limit
                .zip(used)
                .filter(|_| running)
                .map(|(l, u)| l.saturating_sub(u)),
            exit: job.exit,
            output: job.output.clone(),
            submitted_at: job.submitted_at,
            oms: ours
                .get(&(name.to_string(), job.id.clone()))
                .and_then(|all| all.iter().find(|r| r.owns(job)))
                .map(|r| r.id.clone()),
        }
    };
    all.map(row).collect()
}

/// The user's own jobs on the Slurm machines that were asked for: what waits and
/// runs, and what ended in the last `since` seconds.
pub async fn jobs(store: &Store, cfg: &Config, ask: &Ask<'_>) -> Result<Overview> {
    if let Some(name) = ask.machine {
        machines::known(cfg, name)?;
    }
    // In whole hours, so that callers with other windows share a reading.
    let since = (ask.since.clamp(0, LONGEST) + 3599) / 3600 * 3600;
    let chosen = cfg
        .machines
        .iter()
        .filter(|(name, machine)| match ask.machine {
            Some(wanted) => *name == wanted,
            None => machine.scheduler.is_some(),
        });
    let looked = gather(store, chosen, since, ask, false).await;
    let ours = submitted(store);
    let mut jobs = Vec::new();
    for (cluster, seen) in &looked {
        if let Some(seen) = seen {
            jobs.extend(rows(&cluster.name, seen, &ours));
        }
    }
    // A job of OMS that was taken for ended and waits or runs again, requeued: so says
    // only a reading newer than what its record last learned.
    for row in jobs
        .iter()
        .filter(|r| matches!(r.phase, "running" | "waiting"))
    {
        let cluster = looked.iter().find(|(c, _)| c.name == row.machine);
        let at = cluster.and_then(|(c, _)| c.observed_at);
        let ended = |r: &&remote::Record| {
            if row.oms.as_ref() != Some(&r.id) || r.live() {
                return false;
            }
            // The local timestamps have only second precision. Break a tie
            // only with a newer Slurm submission of the same task.
            at.is_some_and(|at| {
                at > r.seen_at
                    || (at == r.seen_at
                        && r.slurm
                            .iter()
                            .flat_map(|s| &s.rows)
                            .filter(|j| j.task == row.task)
                            .filter_map(|j| j.submitted_at)
                            .max()
                            .zip(row.submitted_at)
                            .is_some_and(|(old, new)| new > old))
            })
        };
        if let Some(record) = ours.values().flatten().find(|r| ended(r)) {
            let _ = remote::reopen(store, &record.id, &row.state);
        }
    }
    let order = |r: &Row| match r.phase {
        "running" => 0,
        "waiting" => 1,
        _ => 2,
    };
    jobs.sort_by_key(|r| (order(r), std::cmp::Reverse(r.submitted_at)));
    let clusters = looked.into_iter().map(|(c, _)| c).collect();
    Ok(Overview {
        clusters,
        jobs,
        since,
    })
}

/// A time for a reader: `90 s`, `5 min`, `3 h` or `2 days`.
pub fn span(secs: i64) -> String {
    match secs {
        s if s < 120 => format!("{s} s"),
        s if s < 7200 => format!("{} min", s / 60),
        s if s < 2 * DAY => format!("{} h", s / 3600),
        s => format!("{} days", s / DAY),
    }
}

fn gpus(count: Option<u64>, kind: Option<&str>) -> String {
    match (count, kind) {
        (Some(0), _) => String::new(),
        (Some(n), Some(kind)) => format!(", {n} {kind} GPU{}", if n == 1 { "" } else { "s" }),
        (Some(n), None) => format!(", {n} GPU{}", if n == 1 { "" } else { "s" }),
        (None, _) => ", GPUs not counted".into(),
    }
}

impl Cluster {
    pub fn line(&self, jobs: &[Row], since: i64) -> String {
        let order = [
            "running",
            "waiting",
            "failed",
            "broken",
            "cancelled",
            "done",
            "unknown",
        ];
        let here = || jobs.iter().filter(|r| r.machine == self.name);
        let count = |p: &'static str| (here().filter(|r| r.phase == p).count(), p);
        let counts = order.into_iter().map(count).filter(|(n, _)| *n > 0);
        let counts: Vec<_> = counts.map(|(n, p)| format!("{n} {p}")).collect();
        let counts = match counts.is_empty() {
            true => "no jobs".to_string(),
            false => counts.join(", "),
        };
        let at = |t: i64| span(crate::now() - t);
        let detail = self.detail.as_deref().unwrap_or_default();
        let text = match (self.status, self.observed_at) {
            (Status::Ok, _) => format!("ok, {counts}"),
            (Status::NoSlurm, _) => format!("no Slurm ({detail})"),
            (Status::Expired | Status::Disabled, _) => format!("not asked: {detail}"),
            (status, Some(t)) => {
                let status = said(status);
                format!("{status} ({detail}); as read {} ago: {counts}", at(t))
            }
            (status, None) => {
                let status = said(status);
                format!("{status} ({detail}); nothing known of its jobs")
            }
        };
        let accounting = match self.accounting {
            Some(Accounting::Off) => "; it keeps no accounting, so ended jobs are not shown",
            Some(Accounting::NoAnswer) => {
                "; its accounting did not answer, so ended jobs are missing"
            }
            _ => "",
        };
        let ended = match since {
            s if s > 0 && self.status == Status::Ok && accounting.is_empty() => {
                format!(" (ended: last {})", span(s))
            }
            _ => String::new(),
        };
        format!("{}: {text}{ended}{accounting}", self.name)
    }
}

impl Row {
    pub fn line(&self) -> String {
        let mut id = self.id.clone();
        if let Some(task) = &self.task {
            id += &format!("_{task}");
        }
        if let Some(part) = &self.part {
            id += &format!("+{part}");
        }
        let mut out = format!(
            "{} {id} {} {}",
            self.machine,
            scrub::head(&self.name, 40),
            self.state
        );
        if let Some(reason) = &self.reason {
            out += &format!(" ({reason})");
        }
        out += &format!(
            ", {}{}",
            self.partition,
            gpus(self.gpus, self.gpu_type.as_deref())
        );
        if self.phase != "waiting" {
            out += &format!(", {}", self.elapsed);
        }
        if let Some(left) = self.left {
            out += &format!(", {} left", span(left as i64));
        }
        if let Some((code, signal)) = self.exit.filter(|e| *e != (0, 0)) {
            out += &match signal {
                0 => format!(", exit {code}"),
                s => format!(", exit {code} signal {s}"),
            };
        }
        if let Some(oms) = &self.oms {
            out += &format!(", OMS {oms}");
        }
        if let Some(file) = &self.output {
            out += &format!(", log {file}");
        }
        out
    }
}

impl Overview {
    /// At most `most` jobs; the rest are counted.
    pub fn lines(&self, failed: bool, most: usize) -> Vec<String> {
        let mut out: Vec<_> = self
            .clusters
            .iter()
            .map(|c| c.line(&self.jobs, self.since))
            .collect();
        let shown = self
            .jobs
            .iter()
            .filter(|r| !failed || matches!(r.phase, "failed" | "broken"));
        let shown: Vec<_> = shown.collect();
        out.extend(shown.iter().take(most).map(|r| format!("  {}", r.line())));
        if shown.len() > most {
            out.push(format!("  and {} more", shown.len() - most));
        }
        out
    }
}

/// What a job would need.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Want {
    pub gpus: u64,
    pub gpu_type: Option<String>,
    pub hours: Option<u64>,
}

/// What can be said about one machine for a job: whether OMS may send it there, why
/// not, what was seen, and what nobody could tell.
#[derive(Clone, Debug, Serialize)]
pub struct Fit {
    pub name: String,
    /// None when that cannot be told.
    pub eligible: Option<bool>,
    pub why: Vec<String>,
    /// Partitions with GPUs of the kind asked for, as seen.
    pub free: Vec<Gpus>,
    pub unknown: Vec<String>,
}

/// What the user's limits say before anything is asked.
fn limits(store: &Store, name: &str, machine: &Machine, want: &Want) -> (Vec<String>, Vec<String>) {
    let (mut why, mut unknown) = (Vec::new(), Vec::new());
    if let Some((_, reason)) = closed(machine) {
        why.push(reason);
        return (why, unknown);
    }
    let Some(limits) = &machine.submit else {
        why.push(format!(
            "OMS may not submit there: no [machines.{name}.submit]"
        ));
        return (why, unknown);
    };
    if want.gpus > limits.max_gpus {
        why.push(format!("over max_gpus = {}", limits.max_gpus));
    }
    if want.hours.is_some_and(|h| h > limits.max_hours) {
        why.push(format!("over max_hours = {}", limits.max_hours));
    }
    let live = remote::records(store).into_iter();
    let live = live.filter(|r| r.live() && r.machine == name);
    let mut rows = Vec::new();
    for submitted in live.filter_map(|r| r.slurm) {
        if !submitted.complete_rows() {
            unknown.push("resources held by an incompletely observed OMS job".into());
        }
        rows.extend(submitted.rows);
    }
    if limits.account.is_some() {
        unknown.push("allocation available to the configured Slurm account".into());
    }
    let tasks = rows.iter().fold(0u64, |n, r| n.saturating_add(r.tasks()));
    if tasks >= limits.max_jobs {
        why.push(format!(
            "OMS has {tasks} jobs there, and max_jobs = {}",
            limits.max_jobs
        ));
    }
    match slurm::held_gpus(rows.iter()) {
        Some(used) if want.gpus <= limits.max_gpus && used > limits.max_gpus - want.gpus => why
            .push(format!(
                "OMS jobs there hold {used} GPUs, and max_gpus = {}",
                limits.max_gpus
            )),
        None => unknown.push("how many GPUs OMS's jobs there hold".into()),
        Some(_) => {}
    }
    (why, unknown)
}

/// Where a job could go, as observations for whoever decides: no scheduling and no
/// promise of a start. Machines that the user's limits rule out are not asked.
pub async fn fit(store: &Store, cfg: &Config, want: &Want, ask: &Ask<'_>) -> Vec<Fit> {
    let mut all = Vec::new();
    let mut open = Vec::new();
    for (name, machine) in cfg.machines.iter().filter(|(_, m)| m.scheduler.is_some()) {
        let (why, unknown) = limits(store, name, machine, want);
        let fit = Fit {
            name: name.clone(),
            eligible: Some(false),
            why,
            free: Vec::new(),
            unknown,
        };
        if fit.why.is_empty() {
            open.push(name.clone());
        }
        all.push(fit);
    }
    let open = cfg.machines.iter().filter(|(name, _)| open.contains(name));
    // The same reading as the list of jobs, so that one look serves both.
    for (cluster, seen) in gather(store, open, DAY, ask, true).await {
        let fit = all.iter_mut().find(|f| f.name == cluster.name);
        let fit = fit.expect("listed above");
        match (cluster.status, seen) {
            (Status::Ok, Some(seen)) => judge(fit, &cfg.machines[&cluster.name], &seen, want),
            (status, _) => {
                let status = said(status);
                let detail = cluster
                    .detail
                    .map(|d| format!(" ({d})"))
                    .unwrap_or_default();
                fit.eligible = None;
                fit.unknown.push(format!("{status}{detail}"));
            }
        }
    }
    rank(&mut all, want);
    all
}

// Partitions may contain the same nodes. Never add their capacities together.
fn by_partition(gpus: &[Gpus], count: impl Fn(&Gpus) -> u64) -> BTreeMap<&str, Option<u64>> {
    let mut totals = BTreeMap::new();
    for g in gpus {
        let n = totals.entry(g.partition.as_str()).or_insert(Some(0u64));
        *n = n.and_then(|v| v.checked_add(count(g)));
    }
    totals
}

fn rank(all: &mut [Fit], want: &Want) {
    all.sort_by_cached_key(|fit| {
        let status = match fit.eligible {
            Some(true) => 0,
            None => 1,
            Some(false) => 2,
        };
        let free = by_partition(&fit.free, |g| g.free)
            .into_values()
            .flatten()
            .max()
            .unwrap_or(0);
        (
            status,
            free < want.gpus,
            std::cmp::Reverse(free),
            fit.name.clone(),
        )
    });
}

fn judge(fit: &mut Fit, machine: &Machine, seen: &Seen, want: &Want) {
    let allowed = machine
        .submit
        .as_ref()
        .map(|s| s.partitions.clone())
        .unwrap_or_default();
    let places = match allowed.is_empty() {
        true => "any partition".to_string(),
        false => format!("partitions {}", allowed.join(", ")),
    };
    if let Some(why) = &seen.nodes_error {
        fit.eligible = None;
        fit.unknown
            .push(format!("partitions unknown: sinfo: {why}"));
        return;
    }
    let nodes = seen.nodes.clone().unwrap_or_default();
    let mut gpus: Vec<_> = nodes
        .gpus
        .into_iter()
        .filter(|g| allowed.is_empty() || allowed.contains(&g.partition))
        .collect();
    // Every partition in question was seen, so what none of them has is not there.
    let all_seen = !gpus.is_empty()
        && allowed
            .iter()
            .all(|p| gpus.iter().any(|g| &g.partition == p));
    gpus.retain(|g| g.total > 0);
    if gpus.is_empty() {
        if all_seen && want.gpus > 0 {
            fit.why.push(format!("no GPUs in {places}"));
        } else {
            fit.eligible = None;
            fit.unknown.push(format!("sinfo names no GPUs in {places}"));
        }
        return;
    }
    let mut uncertain = false;
    if let Some(kind) = &want.gpu_type {
        let kinds: BTreeSet<_> = gpus.iter().map(|g| g.kind.clone()).collect();
        uncertain = kinds.contains("");
        gpus.retain(|g| g.kind.eq_ignore_ascii_case(kind));
        if gpus.is_empty() && uncertain {
            fit.eligible = None;
            fit.unknown.push(format!("GPU kind is unnamed in {places}"));
            return;
        }
        if gpus.is_empty() {
            let kinds: Vec<_> = kinds
                .into_iter()
                .map(|k| if k.is_empty() { "unnamed".into() } else { k })
                .collect();
            fit.why.push(format!(
                "no {kind} GPUs in {places}; seen: {}",
                kinds.join(", ")
            ));
            return;
        }
    }
    if let Some(hours) = want.hours {
        gpus.retain(|g| {
            if g.limit == "UNLIMITED" {
                return true;
            }
            match slurm::seconds(&g.limit) {
                Some(t) => t / 3600 >= hours,
                None => {
                    uncertain = true;
                    false
                }
            }
        });
        if gpus.is_empty() && !uncertain {
            fit.why
                .push(format!("time limit under {hours} h in {places}"));
            return;
        }
    }
    let totals = by_partition(&gpus, |g| g.total);
    uncertain |= totals.values().any(Option::is_none);
    let enough: BTreeSet<_> = totals
        .into_iter()
        .filter(|(_, n)| n.is_some_and(|n| n >= want.gpus))
        .map(|(p, _)| p.to_owned())
        .collect();
    gpus.retain(|g| enough.contains(&g.partition));
    if gpus.is_empty() {
        if uncertain {
            fit.eligible = None;
            fit.unknown
                .push(format!("GPU capacity or time limit in {places}"));
        } else {
            fit.why.push(format!(
                "no single partition with {} matching GPUs in {places}",
                want.gpus
            ));
        }
        return;
    }
    fit.eligible = fit.unknown.is_empty().then_some(true);
    let mine: Vec<_> = seen.queue.iter().filter(|l| l.job.live()).collect();
    let (running, waiting) = mine.iter().fold((0, 0), |(r, w), l| match l.job.phase() {
        Phase::Running => (r + 1, w),
        _ => (r, w + 1),
    });
    if running + waiting > 0 {
        fit.unknown.push(format!(
            "you have {running} running and {waiting} waiting there"
        ));
    }
    // Said after the verdict: a list of who is admitted may well name the user.
    for p in nodes.partitions.iter().filter(|p| p.open == Some(false)) {
        if gpus.iter().any(|g| g.partition == p.name) {
            let name = &p.name;
            fit.unknown
                .push(format!("partition {name} admits only some accounts or QoS"));
        }
    }
    fit.free = gpus;
}

impl Fit {
    pub fn line(&self) -> String {
        let mut parts: Vec<String> = self.free.iter().map(Gpus::line).collect();
        parts.extend(self.unknown.iter().cloned());
        let verdict = match self.eligible {
            Some(true) if self.why.is_empty() => "eligible".to_string(),
            None if self.why.is_empty() => "unknown".to_string(),
            _ => format!("not eligible: {}", self.why.join("; ")),
        };
        match parts.is_empty() {
            true => format!("{}: {verdict}", self.name),
            false => format!("{}: {verdict}; {}", self.name, parts.join("; ")),
        }
    }
}

/// The short text an agent gets.
pub fn verdicts(want: &Want, all: &[Fit]) -> Vec<String> {
    let kind = want
        .gpu_type
        .as_deref()
        .map(|k| format!(" {k}"))
        .unwrap_or_default();
    let hours = want
        .hours
        .map(|h| format!(" for {h} h"))
        .unwrap_or_default();
    let mut out = vec![format!(
        "Where a job of {}{kind} GPUs{hours} could go. Eligibility is potential capacity within OMS limits. Observed free GPUs do not guarantee an allocation or a start:",
        want.gpus
    )];
    if all.is_empty() {
        out.push("  no machine with scheduler = \"slurm\" is registered".into());
    }
    out.extend(all.iter().map(|f| format!("  {}", f.line())));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_distinguishes_capacity_availability_and_missing_evidence() {
        let want = Want {
            gpus: 4,
            gpu_type: Some("A100".into()),
            hours: Some(2),
        };
        let card = |partition: &str, total, free, limit: &str| Gpus {
            partition: partition.into(),
            kind: "a100".into(),
            total,
            free,
            limit: limit.into(),
            ..Default::default()
        };
        let candidate = |name: &str, nodes: Option<Vec<Gpus>>, unknown: Vec<String>| {
            let mut fit = Fit {
                name: name.into(),
                eligible: Some(false),
                why: vec![],
                free: vec![],
                unknown,
            };
            judge(
                &mut fit,
                &Machine::default(),
                &Seen {
                    nodes: nodes.map(|gpus| Nodes {
                        gpus,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                &want,
            );
            fit
        };
        let split = candidate(
            "split",
            Some(vec![
                card("a", 2, 2, "UNLIMITED"),
                card("b", 2, 2, "UNLIMITED"),
            ]),
            vec![],
        );
        assert_eq!(split.eligible, Some(false));
        assert!(split.free.is_empty());
        let mut all = [
            split,
            candidate("busy", Some(vec![card("a", 8, 1, "UNLIMITED")]), vec![]),
            candidate("ready-b", Some(vec![card("a", 8, 4, "02:00:00")]), vec![]),
            candidate("ready-a", Some(vec![card("a", 8, 4, "UNLIMITED")]), vec![]),
            candidate(
                "unknown-account",
                Some(vec![card("a", 8, 8, "UNLIMITED")]),
                vec!["account allocation".into()],
            ),
            candidate("missing", None, vec![]),
            candidate("unknown-time", Some(vec![card("a", 8, 8, "N/A")]), vec![]),
            candidate("short", Some(vec![card("a", 8, 8, "01:00:00")]), vec![]),
        ];
        rank(&mut all, &want);
        assert_eq!(
            all.map(|f| (f.name, f.eligible)),
            [
                ("ready-a".into(), Some(true)),
                ("ready-b".into(), Some(true)),
                ("busy".into(), Some(true)),
                ("unknown-account".into(), None),
                ("missing".into(), None),
                ("unknown-time".into(), None),
                ("short".into(), Some(false)),
                ("split".into(), Some(false)),
            ]
        );
    }
}
