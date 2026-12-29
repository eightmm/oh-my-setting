//! Jobs of the user on a Slurm cluster, read from the output of its own programs.
//! Every field may be missing: what Slurm does not say is not made up here.
use crate::{config::Submit, remote::facts::gb, scrub};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

const SEPARATOR: char = '\u{1f}';

/// One row of the queue: a job, a task of an array, or all its tasks that still wait.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    /// What the whole array shares; the number `sbatch` gave.
    pub id: String,
    pub task: Option<String>,
    pub name: String,
    /// Slurm's own word.
    pub state: String,
    /// Why it waits.
    pub reason: Option<String>,
    pub partition: String,
    pub nodes: u64,
    pub cpus: u64,
    /// Of one task. None when the cluster does not count them.
    pub gpus: Option<u64>,
    /// Only explicit allocated GPUs and reported runtime of one ended task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocated_gpu_seconds: Option<u64>,
    /// The kind Slurm names, as `a100`; none where it names none. Records written
    /// before it was kept have none.
    #[serde(default)]
    pub gpu_type: Option<String>,
    pub memory: Option<String>,
    pub elapsed: String,
    /// Seconds; none for no limit.
    pub limit: Option<u64>,
    pub submitted_at: Option<i64>,
    #[serde(default)]
    pub started_at: Option<i64>,
    #[serde(default)]
    pub ended_at: Option<i64>,
    /// Since when Slurm counts its wait. It does not count that of a job on hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accrued_at: Option<i64>,
    pub exit: Option<(i32, i32)>,
    /// Slurm reports the batch and the highest step status separately.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_exit: Option<(i32, i32)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_steps: Vec<(String, String, (i32, i32))>,
    pub account: Option<String>,
    pub directory: String,
    pub output: Option<String>,
    /// Only when they go to a file of their own.
    pub errors: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    Running,
    Waiting,
    Failed,
    /// Slurm may start it again by itself.
    Broken,
    Cancelled,
    Done,
    Unknown,
}

/// What one of Slurm's words for the state of a job says.
pub fn phase(state: &str) -> Phase {
    match state {
        "RUNNING" | "COMPLETING" | "CONFIGURING" | "SUSPENDED" | "STOPPED" | "SIGNALING"
        | "STAGE_OUT" | "RESIZING" | "EXPEDITING" => Phase::Running,
        "PENDING" | "REQUEUED" | "REQUEUE_HOLD" | "REQUEUE_FED" | "SPECIAL_EXIT"
        | "RESV_DEL_HOLD" => Phase::Waiting,
        "COMPLETED" => Phase::Done,
        "CANCELLED" => Phase::Cancelled,
        "NODE_FAIL" | "PREEMPTED" | "BOOT_FAIL" => Phase::Broken,
        "FAILED" | "TIMEOUT" | "OUT_OF_MEMORY" | "DEADLINE" | "REVOKED" => Phase::Failed,
        _ => Phase::Unknown,
    }
}

impl Job {
    /// A successful batch may still contain a failed srun step. A nonzero
    /// aggregate can only be excused by evidence of the optional step.
    pub(crate) fn step_failure(
        &self,
        optional: &[u32],
    ) -> Result<Option<(i32, String)>, &'static str> {
        let derived = self
            .derived_exit
            .filter(|_| self.exit.is_some())
            .ok_or("step accounting unknown")?;
        let required = self
            .failed_steps
            .iter()
            .find(|(step, _, _)| !step.parse::<u32>().is_ok_and(|id| optional.contains(&id)));
        if let Some((step, state, (code, signal))) = required {
            return Ok(Some((
                *code,
                format!("step {step} {state} ({code}:{signal})"),
            )));
        }
        if derived != (0, 0)
            && !self
                .failed_steps
                .iter()
                .any(|(_, _, code)| *code == derived)
        {
            return Ok(Some((
                derived.0,
                format!("DerivedExitCode {}:{}", derived.0, derived.1),
            )));
        }
        Ok(None)
    }

    pub fn phase(&self) -> Phase {
        phase(&self.state)
    }
    /// Whether it still waits for whoever submitted it on hold.
    pub fn held(&self) -> bool {
        let held = self.reason.as_ref().is_some_and(|r| r.contains("Held"));
        self.state == "PENDING" && held
    }
    pub fn live(&self) -> bool {
        matches!(self.phase(), Phase::Running | Phase::Waiting)
    }
    /// When it started and ended. Before that Slurm prints what it expects.
    fn timed(mut self, started: &str, ended: &str) -> Self {
        let phase = self.phase();
        let began = !matches!(phase, Phase::Waiting | Phase::Unknown);
        let over = began && phase != Phase::Running;
        self.started_at = started.parse().ok().filter(|_| began);
        self.ended_at = ended.parse().ok().filter(|_| over);
        self.allocated_gpu_seconds = self.gpus.and_then(|n| n.checked_mul(self.task_seconds()?));
        self
    }
    /// Actual start minus submission on the scheduler's clock, not a
    /// projected start. A time before the current submission is not a wait.
    pub(crate) fn queue_seconds(&self) -> Option<i64> {
        if !self.finished_task() {
            return None;
        }
        self.started_at?
            .checked_sub(self.submitted_at.filter(|s| *s > 0)?)
            .filter(|s| *s >= 0)
    }
    /// One terminal task, not the elapsed clock of a live or grouped row.
    fn finished_task(&self) -> bool {
        !matches!(
            self.phase(),
            Phase::Running | Phase::Waiting | Phase::Unknown
        ) && self.tasks() == 1
    }
    pub(crate) fn task_seconds(&self) -> Option<u64> {
        self.finished_task().then(|| seconds(&self.elapsed))?
    }
    /// How many tasks one row stands for, as in `1-3,7%2`.
    pub fn tasks(&self) -> u64 {
        let Some(task) = &self.task else { return 1 };
        // A list too long for one line is cut with `...`: more than can be counted.
        ranges(task)
            .try_fold(0u64, |total, range| {
                let (first, last, step) = range?;
                total.checked_add(u64::from((last - first) / step) + 1)
            })
            .unwrap_or(u64::MAX / 1_000_000)
    }
}

/// Slurm array indices are unsigned 32-bit numbers. Do not expand a range
/// just to count its tasks for submission limits.
fn ranges(task: &str) -> impl Iterator<Item = Option<(u32, u32, u32)>> + '_ {
    let list = task.split('%').next().unwrap_or_default();
    list.split(',').map(|part| {
        let (range, step) = part.split_once(':').unwrap_or((part, "1"));
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let (first, last, step) = (first.parse().ok()?, last.parse().ok()?, step.parse().ok()?);
        (first <= last && step > 0).then_some((first, last, step))
    })
}

/// Only for observations already bounded by their total task count.
pub(crate) fn indices(task: &str) -> impl Iterator<Item = u32> + '_ {
    ranges(task)
        .flatten()
        .flat_map(|(first, last, step)| (first..=last).step_by(step as usize))
}

/// `1-02:03:04`, `02:03:04`, `03:04` and, as a limit, `UNLIMITED`.
pub fn seconds(text: &str) -> Option<u64> {
    let (days, rest) = text.split_once('-').unwrap_or(("0", text));
    let parts = rest.split(':').map(|p| p.parse().ok());
    let parts = parts.collect::<Option<Vec<u64>>>()?;
    if !(2..=3).contains(&parts.len()) || parts[1..].iter().any(|&n| n >= 60) {
        return None;
    }
    let part = parts
        .iter()
        .try_fold(0u64, |n, p| n.checked_mul(60)?.checked_add(*p))?;
    days.parse::<u64>()
        .ok()?
        .checked_mul(86_400)?
        .checked_add(part)
}

/// `3:0`, or before 23.02 the raw status.
fn exit(text: &str) -> Option<(i32, i32)> {
    match text.split_once(':') {
        Some((code, signal)) => Some((code.parse().ok()?, signal.parse().ok()?)),
        None => text.parse().ok().map(|raw: i32| (raw >> 8, raw & 0x7f)),
    }
}

/// `cpu=2,mem=300M,gres/gpu=2,gres/gpu:a100=2`.
fn counted<'a>(tres: &'a str, what: &str) -> Option<&'a str> {
    let pairs = tres.split(',').filter_map(|p| p.split_once('='));
    pairs
        .filter(|(name, _)| *name == what)
        .map(|(_, n)| n)
        .next()
}

fn plain(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(300).collect()
}

fn known(text: &str) -> Option<String> {
    let none = ["", "N/A", "(null)", "None", "Unknown", "None assigned"];
    (!none.contains(&text)).then(|| plain(text))
}

/// Where the output goes. Up to 23.11 `squeue` names the wrong file for a task of
/// an array without `-o`.
fn output(pattern: &str, job: &Job, raw: &str) -> Option<String> {
    let pattern = known(pattern)?;
    let task = job.task.as_deref();
    let default = format!("/slurm-{raw}.out");
    let pattern = match (pattern.strip_suffix(&default), task) {
        (Some(dir), Some(_)) => format!("{dir}/slurm-%A_%a.out"),
        _ => pattern,
    };
    let task = task.filter(|t| t.bytes().all(|b| b.is_ascii_digit()));
    let mut out = String::new();
    let mut rest = pattern.chars();
    while let Some(c) = rest.next() {
        match (c, c == '%') {
            (_, true) => match rest.next()? {
                'j' => out += raw,
                'A' => out += &job.id,
                'a' => out += task?,
                'x' => out += &job.name,
                '%' => out.push('%'),
                _ => return None,
            },
            (c, _) => out.push(c),
        }
    }
    // Slurm 26.05 leaves a relative name as it was given.
    let whole = Path::new(&job.directory).join(out);
    Some(whole.to_string_lossy().into())
}

/// The rows of `squeue`, and how many lines were none: a job's name can hold any byte.
pub fn queue(text: &str) -> Result<(Vec<Job>, usize), String> {
    let (all, odd) = listed(text)?;
    Ok((all.into_iter().map(|l| l.job).collect(), odd))
}

/// The rows of `squeue` as [`queue`] reads them, each with what [`Listed`] adds.
pub fn listed(text: &str) -> Result<(Vec<Listed>, usize), String> {
    if let Some(error) = text.lines().find(|l| l.starts_with("squeue: ")) {
        return Err(plain(error));
    }
    let (mut all, mut odd) = (Vec::new(), 0);
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<_> = line.split(SEPARATOR).collect();
        let count = |t: &str| t.parse::<u64>().unwrap_or(0);
        let number = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
        let &[
            id,
            task,
            raw,
            whole_of,
            state,
            partition,
            nodes,
            most_nodes,
            cpus,
            tres,
            node,
            whole,
            each,
            elapsed,
            limit,
            submitted,
            started,
            ended,
            accrued,
            code,
            account,
            reason,
            directory,
            out,
            err,
            name,
            "",
        ] = &parts[..]
        else {
            odd += 1;
            continue;
        };
        if !number(id) || !number(raw) {
            odd += 1;
            continue;
        }
        let asked = [node, whole, each].iter().any(|t| t.contains("gpu"));
        let gpus = counted(tres, "gres/gpu").and_then(|n| n.parse().ok());
        // `-N 1-4`: Slurm counts the fewest nodes as long as it waits, and may give all.
        let (nodes, most_nodes) = (count(nodes), count(most_nodes));
        let gpus = gpus.map(|n: u64| match state == "PENDING" && node.contains("gpu") {
            true => n * most_nodes.max(nodes) / nodes.max(1),
            false => n,
        });
        // A part of a heterogeneous job has a number of its own, which `sbatch` never said.
        let part = number(whole_of) && whole_of != "0";
        let mut job = Job {
            id: if part { whole_of } else { id }.into(),
            task: known(task),
            name: plain(name),
            state: plain(state),
            partition: plain(partition),
            nodes,
            cpus: cpus.parse().unwrap_or(0),
            gpus,
            gpu_type: gpu_type(&[tres, node, whole, each]),
            memory: counted(tres, "mem").map(plain),
            elapsed: plain(elapsed),
            limit: seconds(limit),
            submitted_at: submitted.parse().ok(),
            accrued_at: accrued.parse().ok(),
            account: known(account),
            directory: plain(directory),
            ..Job::default()
        }
        .timed(started, ended);
        // No GPU request can count as zero for placement, not as measured usage.
        job.gpus = job.gpus.or((!asked).then_some(0));
        if job.phase() == Phase::Waiting {
            job.reason = known(reason);
        } else if !job.live() {
            job.exit = exit(code);
        }
        job.output = output(out, &job, raw);
        job.errors = output(err, &job, raw).filter(|_| err != out);
        // The parts of a heterogeneous job are numbered on from its first.
        let part = match (raw.parse::<u64>(), whole_of.parse::<u64>()) {
            (Ok(raw), Ok(first)) if first != 0 && raw >= first => Some((raw - first).to_string()),
            _ => None,
        };
        all.push(Listed { job, part });
    }
    Ok((all, odd))
}

/// One row of `sacct`: the id without its suffix, whether that was a part's, the
/// resources, and the job.
fn row(line: &str) -> Option<(&str, bool, &str, Job)> {
    let parts: Vec<_> = line.split(SEPARATOR).collect();
    let &[
        id,
        state,
        partition,
        nodes,
        cpus,
        tres,
        elapsed,
        limit,
        submitted,
        started,
        ended,
        code,
        directory,
        name,
        ref rest @ ..,
    ] = &parts[..]
    else {
        return None;
    };
    if rest.len() > 1 {
        return None;
    }
    // `7+1` is a part of a heterogeneous job, `7_1` a task of an array.
    let is_part = id.contains('+');
    let (id, task) = match id.split_once(['_', '+']) {
        Some((id, task)) => (id, Some(task.trim_matches(['[', ']']).to_string())),
        None => (id, None),
    };
    let job = Job {
        id: plain(id),
        name: plain(name),
        // `CANCELLED by 1000`.
        state: plain(state.split(' ').next().unwrap_or_default()),
        partition: plain(partition),
        nodes: nodes.parse().unwrap_or(0),
        cpus: cpus.parse().unwrap_or(0),
        gpus: counted(tres, "gres/gpu").and_then(|n| n.parse().ok()),
        gpu_type: gpu_type(&[tres]),
        memory: counted(tres, "mem").map(plain),
        elapsed: plain(elapsed),
        limit: seconds(limit),
        submitted_at: submitted.parse().ok(),
        exit: exit(code),
        derived_exit: rest.first().and_then(|s| exit(s)),
        directory: plain(directory),
        task,
        ..Job::default()
    }
    .timed(started, ended);
    Some((id, is_part, tres, job))
}

/// The rows of `sacct`, the last attempt of each job. Empty where a cluster keeps
/// no accounts.
pub fn history(text: &str) -> Vec<Job> {
    let mut last = BTreeMap::new();
    // With -D each allocation is followed by its own steps. Replacing a
    // requeued allocation also drops all evidence of its previous steps.
    for line in text.lines() {
        let Some((raw, _)) = line.split_once(SEPARATOR) else {
            continue;
        };
        let Some((_, _, _, job)) = row(line) else {
            continue;
        };
        let Some((parent, step)) = raw.split_once('.') else {
            last.insert(raw, job);
            continue;
        };
        let Some(batch) = last.get_mut(parent) else {
            continue;
        };
        if step == "extern" {
            continue;
        }
        match (job.phase(), job.exit) {
            (Phase::Done, Some((0, 0))) => {}
            (Phase::Running | Phase::Waiting | Phase::Unknown, _) | (_, None) => {
                batch.derived_exit = None
            }
            (_, Some(code)) if batch.failed_steps.len() < 64 => {
                batch.failed_steps.push((plain(step), job.state, code));
            }
            _ => batch.derived_exit = None,
        }
    }
    last.into_values().collect()
}

/// A missing count or overflow cannot justify a recommendation or a release.
pub(crate) fn held_gpus<'a>(mut jobs: impl Iterator<Item = &'a Job>) -> Option<u64> {
    jobs.try_fold(0u64, |n, j| n.checked_add(j.gpus?.checked_mul(j.tasks())?))
}

/// What a submission may not do. `jobs` are all of OMS there that wait or run,
/// with the new one, as Slurm itself understood them.
pub fn beyond(limits: &Submit, id: &str, jobs: &[&Job]) -> Option<String> {
    let new: Vec<_> = jobs.iter().filter(|j| j.id == id).collect();
    if new.is_empty() {
        return Some("Slurm does not show it, so nothing about it could be checked".into());
    }
    for job in &new {
        let most = limits.max_hours.saturating_mul(3600);
        if job.limit.is_none_or(|l| l > most) {
            return Some(format!(
                "its time limit is over max_hours = {}",
                limits.max_hours
            ));
        }
        if let Some(account) = limits
            .account
            .as_ref()
            .filter(|a| job.account.as_ref() != Some(a))
        {
            return Some(format!("it is not charged to account {account}"));
        }
        let fits = |p: &str| limits.partitions.iter().any(|l| l == p);
        if !limits.partitions.is_empty() && !job.partition.split(',').all(fits) {
            let all = limits.partitions.join(", ");
            return Some(format!("partition {} is not one of {all}", job.partition));
        }
    }
    let Some(total) = jobs.iter().try_fold(0u64, |n, j| n.checked_add(j.tasks())) else {
        return Some("too many jobs to count".into());
    };
    if total > limits.max_jobs {
        return Some(format!(
            "that would be {total} jobs at once, and max_jobs = {}",
            limits.max_jobs
        ));
    }
    match held_gpus(jobs.iter().copied()) {
        None => Some(match jobs.iter().find(|j| j.gpus.is_none()) {
            Some(j) => format!("this cluster does not say how many GPUs job {} gets", j.id),
            None => "too many GPUs to count".into(),
        }),
        Some(n) if n > limits.max_gpus => Some(format!(
            "that would be {n} GPUs, and max_gpus = {}",
            limits.max_gpus
        )),
        Some(_) => None,
    }
}

/// A row of the user's own view: a job with the part of a heterogeneous job, where
/// it is one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub job: Job,
    pub part: Option<String>,
}

/// The first kind of GPU named, as in `gres/gpu:a100=2`, `gres/gpu:a100:1`,
/// `gres:gpu:a100:2` or `gres/gpu:6000ada`. `gres/gpu=2` and `gres/gpu:2` name none.
fn gpu_type(texts: &[&str]) -> Option<String> {
    let items = texts.iter().flat_map(|t| t.split(','));
    items
        .filter_map(|item| {
            let rest = ["gres/gpu:", "gres:gpu:", "gpu:"]
                .iter()
                .find_map(|p| item.strip_prefix(p))?;
            let kind = rest.split(['=', ':', '(']).next()?;
            // A model may be only a number, as `3090`; then more follows.
            let count = kind.bytes().all(|b| b.is_ascii_digit())
                && !rest[kind.len()..].starts_with([':', '=']);
            (!count).then(|| plain(kind))
        })
        .next()
}

/// The rows of `sacct` as [`history`] reads them, each with what [`Listed`] adds:
/// only jobs that ended. What waits and runs is the queue's to say; a requeued task
/// of an array waits in both, and only `squeue` knows the range it belongs to.
pub fn accounted(text: &str) -> Vec<Listed> {
    let mut all = BTreeMap::new();
    // Where no job names one, the accounting may only not track them.
    let tracked = text.contains("gres/gpu");
    for (_, is_part, tres, job) in text.lines().filter_map(row) {
        let ended = matches!(
            job.phase(),
            Phase::Done | Phase::Failed | Phase::Broken | Phase::Cancelled
        );
        if !ended {
            continue;
        }
        let (task, part) = match is_part {
            true => (None, job.task.clone()),
            false => (job.task.clone(), None),
        };
        // What was given to it, and no GPU among it.
        let gpus = job.gpus.or((tracked && !tres.is_empty()).then_some(0));
        let job = Job { task, gpus, ..job };
        let key = (job.id.clone(), job.task.clone(), part.clone());
        all.insert(key, Listed { job, part });
    }
    all.into_values().collect()
}

/// GPUs of one kind in one partition, as `sinfo -N` shows its nodes. Free is what is
/// not given to a job on a node that takes jobs; whether a job starts is up to Slurm.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gpus {
    /// Empty for a machine without Slurm.
    pub partition: String,
    pub kind: String,
    pub nodes: u64,
    pub total: u64,
    pub free: u64,
    /// The most that are free on one node.
    pub most_on_one: u64,
    pub limit: String,
}

/// Counts by model on one node. Socket and device lists are not model names.
fn cards(text: &str) -> Option<BTreeMap<&str, u64>> {
    let mut counts = BTreeMap::new();
    for entry in text.split(',').filter_map(|s| s.strip_prefix("gpu:")) {
        // Cards without a type are `gpu:4` in one field and `gpu:(null):1` in the other.
        let entry = entry.strip_prefix("(null):").unwrap_or(entry);
        let spec = entry.split('(').next()?;
        let (kind, count) = spec.rsplit_once(':').unwrap_or(("", spec));
        let n = counts.entry(kind).or_insert(0u64);
        *n = n.checked_add(count.parse().ok()?)?;
    }
    Some(counts)
}

impl Gpus {
    pub fn line(&self) -> String {
        let kind = match self.kind.as_str() {
            "" => String::new(),
            kind => format!(" {kind}"),
        };
        if self.partition.is_empty() {
            return format!("{} of {}{kind} GPUs free", self.free, self.total);
        }
        format!(
            "{}: {} of {}{kind} GPUs free on {} nodes, at most {} on one, limit {}",
            self.partition, self.free, self.total, self.nodes, self.most_on_one, self.limit
        )
    }
}

/// GPUs of one kind on one node; the kind is empty where Slurm names none.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cards {
    pub kind: String,
    pub total: u64,
    pub free: u64,
}

/// Nodes of a partition that are alike. A partition that is down, like a node that takes
/// no jobs, has nothing free.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Node {
    pub cpus_idle: Option<u64>,
    pub cpus: Option<u64>,
    pub memory_mb: Option<u64>,
    /// Memory that no job was given.
    pub free_mb: Option<u64>,
    /// None when nobody can read what Slurm says of them.
    pub gpus: Option<Vec<Cards>>,
    /// Busy, idle or asleep: it takes jobs again by itself. One that is down, drained
    /// or reserved does not.
    pub serves: bool,
    /// So many are like this.
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Partition {
    pub name: String,
    pub up: bool,
    pub limit: String,
    /// Of all its nodes; None when one of them does not say.
    pub cpus_idle: Option<u64>,
    pub cpus: Option<u64>,
    /// The least of a node.
    pub memory_mb: Option<u64>,
    /// False when only some accounts, groups or QoS are admitted.
    pub open: Option<bool>,
    pub nodes: Vec<Node>,
}

impl Partition {
    /// Count the nodes in this view, before grouping or after placement filters.
    pub(crate) fn summarize(&mut self) {
        let sum = |of: fn(&Node) -> Option<u64>| {
            self.nodes
                .iter()
                .try_fold(0u64, |acc, n| acc.checked_add(of(n)?.checked_mul(n.count)?))
        };
        (self.cpus_idle, self.cpus) = (sum(|n| n.cpus_idle), sum(|n| n.cpus));
        self.memory_mb = self.nodes.iter().map(|n| n.memory_mb).min().flatten();
    }

    /// `then` marks what is of an earlier time.
    pub fn line(&self, then: &str) -> String {
        let number = |n: Option<u64>| n.map_or("unknown".into(), |n| n.to_string());
        format!(
            "partition {}{}: {} of {} CPUs idle{then}, {} a node, limit {}",
            self.name,
            if self.up { "" } else { " (not up)" },
            number(self.cpus_idle),
            number(self.cpus),
            self.memory_mb.map_or("unknown".into(), |mb| gb(mb << 10)),
            self.limit,
        )
    }
}

/// A node that takes no job until somebody sees to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Off {
    pub node: String,
    /// Slurm's word, without its marks.
    pub state: String,
    pub partitions: Vec<String>,
    /// How many it would have.
    pub gpus: Option<u64>,
}

impl Off {
    pub fn line(&self) -> String {
        let gpus = match self.gpus {
            Some(n) if n > 0 => format!(", {n} GPUs"),
            _ => String::new(),
        };
        let within = self.partitions.join(", ");
        format!("{} is {} ({within}{gpus})", self.node, self.state)
    }
}

/// Of what works in a computer or a cluster: how much is free, and all. None is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub cpus: Option<(u64, u64)>,
    pub memory_mb: Option<(u64, u64)>,
    pub gpus: Option<(u64, u64)>,
}

/// What `sinfo -N` showed of a cluster, and what `scontrol` added.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nodes {
    /// Of all nodes that take jobs, each counted once however many partitions it is in.
    pub room: Room,
    pub off: Vec<Off>,
    pub gpus: Vec<Gpus>,
    pub partitions: Vec<Partition>,
}

/// What one line of `scontrol show partition -o` says beyond `sinfo`.
struct Rules {
    /// All are admitted.
    open: bool,
    /// The most a job may have of one node.
    cpus: Option<u64>,
    memory_mb: Option<u64>,
}

fn rules(text: &str) -> BTreeMap<String, Rules> {
    let one = |line: &str| {
        let pairs = || line.split_whitespace().filter_map(|w| w.split_once('='));
        let (_, name) = pairs().find(|(key, _)| *key == "PartitionName")?;
        let limited = pairs().any(|(key, value)| match key {
            // `sinfo` shows no partition of groups that the user is not in.
            "AllowAccounts" | "AllowQos" => value != "ALL",
            _ => key.starts_with("Deny") && !["", "(null)"].contains(&value),
        });
        let most = |of| pairs().find(|(key, _)| *key == of)?.1.parse().ok();
        let rules = Rules {
            open: !limited,
            cpus: most("MaxCPUsPerNode"),
            memory_mb: most("MaxMemPerNode"),
        };
        Some((plain(name), rules))
    };
    text.lines().filter_map(one).collect()
}

/// The answer to `sinfo`, by the code it ended with: what it shows, or why nothing.
pub fn sinfo(code: i32, text: &str) -> Result<Nodes, String> {
    match code {
        0 => Ok(nodes(text)),
        124 => Err("no answer in 8 s".into()),
        _ => {
            let words = scrub::redact(text.trim());
            let words = plain(&words.split_whitespace().collect::<Vec<_>>().join(" "));
            let words = words.strip_prefix("sinfo: ").unwrap_or(&words);
            Err(match words {
                "" => format!("exit code {code}"),
                _ => words.into(),
            })
        }
    }
}

pub fn nodes(text: &str) -> Nodes {
    let (rows, settings) = text.split_once('\u{1d}').unwrap_or((text, ""));
    let rules = rules(settings);
    let mut all: BTreeMap<(String, String), Gpus> = BTreeMap::new();
    let mut partitions: BTreeMap<String, Partition> = BTreeMap::new();
    let mut off: BTreeMap<String, Off> = BTreeMap::new();
    let mut whole: BTreeMap<&str, Room> = BTreeMap::new();
    for line in rows.lines() {
        let parts: Vec<_> = line.split(SEPARATOR).collect();
        let &[
            name,
            available,
            state,
            cpus,
            memory,
            allocated,
            gres,
            used,
            limit,
            node,
            "",
        ] = &parts[..]
        else {
            continue;
        };
        let states = ["idle", "mixed", "allocated", "completing"];
        let up = available == "up";
        let word = state.trim_end_matches(['*', '~', '#', '%', '!', '+', '-', '$', '@', '^']);
        let sleeps = ["planned", "powered_down", "powering_down", "powering_up"];
        let serves =
            (states.contains(&word) || sleeps.contains(&word)) && !state.ends_with(['*', '$']);
        let usable =
            up && states.contains(&word) && !state.ends_with(['*', '-', '$', '@', '^', '%', '!']);
        let name = plain(name.trim_end_matches('*'));
        // A reserved one works, only not for everybody.
        if !serves && word != "reserved" {
            let gpus = cards(gres)
                .and_then(|all| all.values().try_fold(0u64, |n, &more| n.checked_add(more)));
            let state = match word {
                word if state.ends_with('*') && word != "down" => "not responding",
                word => word,
            };
            let node = plain(node);
            let one = off.entry(node.clone()).or_insert(Off {
                node,
                state: plain(state),
                partitions: Vec::new(),
                gpus,
            });
            one.partitions.push(name.clone());
        }
        let number = |t: &str| t.parse::<u64>().ok();
        // As `squeue` and `sacct` say it.
        let limit = if limit == "infinite" {
            "UNLIMITED"
        } else {
            limit
        };
        // Allocated, idle, other and total.
        let cpus: Vec<_> = cpus.split('/').map(number).collect();
        let count = |at: usize| cpus.get(at).copied().flatten();
        let memory = number(memory);
        let free_mb = memory
            .zip(number(allocated))
            .map(|(all, given)| all.saturating_sub(given));
        if up && (serves || (word == "reserved" && !state.ends_with(['*', '$']))) {
            // Nothing of one that is kept for others or for a job to come, or that sleeps, is free.
            let free = |n: u64| if usable { n } else { 0 };
            let gpus = cards(gres).zip(cards(used)).and_then(|(all, used)| {
                let sum = |of: BTreeMap<_, u64>| of.into_values().try_fold(0, u64::checked_add);
                let (all, told) = (sum(all)?, !used.is_empty());
                // Missing usage is not evidence of free GPUs.
                (told || all == 0).then_some((free(all.saturating_sub(sum(used)?)), all))
            });
            // Where Slurm does not share out memory, it says 0 of a node at work.
            let kept = allocated != "0" || count(0) == Some(0);
            let room = Room {
                cpus: count(1).map(free).zip(count(3)),
                memory_mb: free_mb.filter(|_| kept).map(free).zip(memory),
                gpus,
            };
            whole.insert(node, room);
        }
        let partition = partitions.entry(name.clone()).or_insert_with(|| Partition {
            name: name.clone(),
            up,
            limit: plain(limit),
            cpus_idle: None,
            cpus: None,
            memory_mb: None,
            open: rules.get(&name).map(|r| r.open),
            nodes: Vec::new(),
        });
        if partition.limit != limit {
            partition.limit = "unknown".into();
        }
        partition.nodes.push(Node {
            cpus_idle: if usable { count(1) } else { Some(0) },
            cpus: count(3),
            memory_mb: memory,
            free_mb: if usable { free_mb } else { Some(0) },
            gpus: None,
            serves,
            count: 1,
        });
        let Some(mut available) = cards(gres) else {
            continue;
        };
        let mut here = Vec::new();
        if available.is_empty() {
            available.insert("", 0); // Says that the partition has none.
        }
        let used = cards(used).unwrap_or_default();
        let typed = used.keys().all(|kind| available.contains_key(kind));
        for (kind, total) in available {
            let place = all
                .entry((name.clone(), plain(kind)))
                .or_insert_with(|| Gpus {
                    partition: name.clone(),
                    kind: plain(kind),
                    limit: plain(limit),
                    ..Default::default()
                });
            if place.limit != limit {
                place.limit = "unknown".into();
            }
            // No model attribution: conservatively subtract all reported usage
            // from each possible kind. Missing usage is not evidence of free GPUs.
            let busy = if typed {
                used.get(kind).copied()
            } else {
                used.values().try_fold(0u64, |n, &m| n.checked_add(m))
            };
            let free = if usable {
                total.saturating_sub(busy.unwrap_or(total))
            } else {
                0
            };
            place.nodes += 1;
            let Some(sum) = place.total.checked_add(total) else {
                return Nodes::default();
            };
            place.total = sum;
            place.free += free;
            place.most_on_one = place.most_on_one.max(free);
            if total > 0 {
                let kind = plain(kind);
                here.push(Cards { kind, total, free });
            }
        }
        if let Some(node) = partition.nodes.last_mut() {
            node.gpus = Some(here);
        }
    }
    for p in partitions.values_mut() {
        p.summarize();
        // A job gets no more of a node than the partition gives, however large it is.
        if let Some(rules) = rules.get(&p.name) {
            let cap = |has: &mut Option<u64>, most: Option<u64>| {
                *has = has.map(|n| most.map_or(n, |most| n.min(most)));
            };
            for node in &mut p.nodes {
                cap(&mut node.cpus, rules.cpus);
                cap(&mut node.cpus_idle, rules.cpus);
                cap(&mut node.memory_mb, rules.memory_mb);
                cap(&mut node.free_mb, rules.memory_mb);
            }
        }
        p.nodes.sort();
        p.nodes.dedup_by(|next, kept| {
            next.count = kept.count;
            let same = next == kept;
            if same {
                kept.count += 1;
            } else {
                next.count = 1;
            }
            same
        });
    }
    // One that does not say how much it has leaves the sum unknown.
    let sum = |of: fn(&Room) -> Option<(u64, u64)>| {
        whole.values().map(of).reduce(|sum, one| {
            let ((free, all), (more, of)) = sum.zip(one)?;
            Some((free.checked_add(more)?, all.checked_add(of)?))
        })?
    };
    let room = Room {
        cpus: sum(|r| r.cpus),
        memory_mb: sum(|r| r.memory_mb),
        gpus: sum(|r| r.gpus),
    };
    Nodes {
        room,
        off: off.into_values().collect(),
        gpus: all.into_values().collect(),
        partitions: partitions.into_values().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows as 21.08 and 23.11 print them, with `~` for the separator.
    fn read(rows: &[&str]) -> (Vec<Job>, usize) {
        queue(&rows.join("\n").replace('~', "\u{1f}")).unwrap()
    }

    #[test]
    fn rows_of_the_queue_are_read_for_what_they_say() {
        let (jobs, odd) = read(&[
            "18~N/A~18~0~PENDING~gpu~1~0~2~cpu=2,mem=300M,node=1,billing=2,gres/gpu=2,gres/gpu:a100=2~gres/gpu:a100:2~N/A~N/A~0:00~1-02:00:00~1797000000~1797000500~1797094100~N/A~0:0~acct~Resources~/work~/work/logs/%x-%j.out~/work/logs/%x-%j.out~name with|pipe~",
            "24~1-3,7%2~24~0~PENDING~main~1~0~1~cpu=1,mem=10M,node=1~N/A~N/A~N/A~0:00~10:00~1797000000~N/A~N/A~N/A~0:0~acct~JobArrayTaskLimit~/work~/work/%x-%A_%a.out~/work/%x-%A_%a.out~arr~",
            // A task of an array without -o: 23.11 names slurm-26.out, which does not exist.
            "24~0~26~0~FAILED~main~1~0~1~cpu=1~N/A~N/A~N/A~0:28~UNLIMITED~1797000000~1797000100~1797000128~N/A~768~acct~NonZeroExitCode~/work~/work/slurm-26.out~/work/%A_%a.err~arr~",
            "9~N/A~9~0~RUNNING~gpu~1~0~1~cpu=1,mem=1M~gres/gpu:1~N/A~N/A~0:28~10:00~1797000000~1797000100~1797000700~N/A~0:0~acct~None~/work~/work/%N.out~/work/%N.out~x~",
            // 26.05 names what is relative as it was given.
            "31~N/A~31~0~COMPLETED~cpu~1~0~2~cpu=2~N/A~N/A~N/A~0:01~2:00~1797000000~1797000100~1797000101~N/A~0:0~acct~None~/work~slurm-%j.out~logs/%x.err~y~",
            "4~N/A~4~RUNNING~gpu~1~1~cpu=1~N/A~N/A~N/A~0:28~10:00~1797000000~N/A~N/A~0:0~acct~None~/work~/w~two",
            "lines~of one name~",
        ]);
        assert_eq!(odd, 2);
        let [wait, group, task, silent, short] = &jobs[..] else {
            panic!("{jobs:?}")
        };
        let files = [&short.output, &short.errors].map(|f| f.as_deref());
        assert_eq!(
            files,
            [Some("/work/slurm-31.out"), Some("/work/logs/y.err")]
        );
        assert_eq!(
            (wait.gpus, wait.limit, wait.tasks()),
            (Some(2), Some(93_600), 1)
        );
        assert_eq!(wait.allocated_gpu_seconds, None);
        assert_eq!((task.gpus, task.allocated_gpu_seconds), (Some(0), None));
        assert_eq!(wait.reason.as_deref(), Some("Resources"));
        let file = wait.output.as_deref();
        assert_eq!(file, Some("/work/logs/name with|pipe-18.out"));
        assert_eq!(wait.errors, None);
        assert_eq!(task.errors.as_deref(), Some("/work/24_0.err"));
        assert_eq!((group.tasks(), &group.output), (4, &None));
        let mut range = group.clone();
        range.task = Some("1-7:3,9%2".into());
        assert_eq!(range.tasks(), 4);
        assert_eq!(indices("1-7:3,9%2").collect::<Vec<_>>(), [1, 4, 7, 9]);
        for bad in ["1-7:0", "1-5,...", "0-18446744073709551615"] {
            range.task = Some(bad.into());
            assert!(range.tasks() > 16_384, "not a countable range: {bad}");
        }
        assert_eq!((task.phase(), task.exit), (Phase::Failed, Some((3, 0))));
        assert_eq!(task.output.as_deref(), Some("/work/slurm-24_0.out"));
        assert_eq!((task.limit, &task.reason), (None, &None));
        // GPUs were asked for and the cluster does not count them.
        assert_eq!((silent.gpus, &silent.output), (None, &None));
        // What Slurm only expects is no start and no end.
        let times = [wait, silent, task].map(|j| (j.started_at, j.ended_at));
        let start = Some(1_797_000_100);
        assert_eq!(
            times,
            [(None, None), (start, None), (start, Some(1_797_000_128))]
        );
        let failed = "x\nsqueue: error: Invalid job format specification: Foo";
        assert!(queue(failed).is_err());

        let limits: Submit =
            toml::from_str("max_gpus = 4\nmax_hours = 30\npartitions = [\"gpu\"]").unwrap();
        assert_eq!(beyond(&limits, "18", &[wait]), None);
        let no = |id: &str, jobs: &[&Job]| beyond(&limits, id, jobs).unwrap();
        assert!(no("18", &[wait, group]).contains("5 jobs at once"));
        assert!(no("24", &[group]).contains("partition main"));
        assert!(no("9", &[silent]).contains("does not say how many GPUs job 9 gets"));
        assert!(no("7", &[wait]).contains("does not show it"));
        assert_eq!(seconds("18446744073709551615-00:00:00"), None);
        assert_eq!(seconds("01:99:00"), None);
        let mut overflow = wait.clone();
        overflow.gpus = Some(u64::MAX);
        assert!(no("18", &[wait, &overflow]).contains("too many GPUs to count"));
    }

    /// As 21.08 and 24.11 gave them, for jobs that no limit of one part alone would stop.
    #[test]
    fn all_parts_and_all_nodes_count() {
        let (jobs, odd) = read(&[
            "126~N/A~126~126~PENDING~gpu~1~0~1~cpu=1,mem=100M,node=1,billing=1,gres/gpu=2~gres:gpu:a100:2~N/A~N/A~0:00~5:00~1797524594~N/A~N/A~N/A~0~acct~JobHeldUser~/home/u/t~/home/u/t/slurm-126.out~/home/u/t/slurm-126.out~wrap~",
            "127~N/A~127~126~PENDING~gpu~1~0~1~cpu=1,mem=100M,node=1,billing=1,gres/gpu=2~gres:gpu:a100:2~N/A~N/A~0:00~10:00:00~1797524594~N/A~N/A~N/A~0~acct~JobHeldUser~/home/u/t~/home/u/t/slurm-127.out~/home/u/t/slurm-127.out~wrap~",
            "123~N/A~123~0~PENDING~gpu~1~4~1~cpu=1,mem=100M,node=1,billing=1,gres/gpu=2~gres/gpu:2~N/A~N/A~0:00~5:00~1797524588~N/A~N/A~N/A~0:0~acct~Priority~/home/u/t~/home/u/t/slurm-%j.out~/home/u/t/slurm-%j.out~range~",
        ]);
        assert_eq!(odd, 0);
        let [first, second, range] = &jobs[..] else {
            panic!("{jobs:?}")
        };
        assert!(first.held() && !range.held());
        assert_eq!(range.gpus, Some(8));
        let limits: Submit = toml::from_str("max_gpus = 3\nmax_hours = 30").unwrap();
        let both = beyond(&limits, "126", &[first, second]).unwrap();
        assert!(both.contains("4 GPUs"), "{both}");
        let limits: Submit = toml::from_str("max_gpus = 4\nmax_hours = 4").unwrap();
        let long = beyond(&limits, "126", &[first, second]).unwrap();
        assert!(long.contains("time limit"), "{long}");
    }

    /// As 23.11 shows an array whose tasks 0 and 1 were requeued: `sacct -X` lists them
    /// as waiting, without anything given to them, and `squeue` as part of its range.
    /// Each waiting task is shown once, by the queue.
    #[test]
    fn requeued_tasks_of_an_array_wait_in_the_queue_only() {
        let queue = "147015~0-1,4-6~147015~0~PENDING~gpu~1~0~4~cpu=4,mem=32G,node=1,billing=4,gres/gpu=1~gres/gpu:6000ada:1~N/A~N/A~0:00~1-00:00:00~1797000000~N/A~N/A~N/A~0:0~acct~JobArrayTaskLimit~/w~/w/slurm-%A_%a.out~/w/slurm-%A_%a.out~sweep~";
        let (rows, odd) = listed(&queue.replace('~', "\u{1f}")).unwrap();
        assert_eq!(odd, 0);
        let row = &rows[0].job;
        let seen = (
            row.task.as_deref(),
            row.gpus,
            row.gpu_type.as_deref(),
            row.tasks(),
        );
        assert_eq!(seen, (Some("0-1,4-6"), Some(1), Some("6000ada"), 5));
        assert_eq!(row.reason.as_deref(), Some("JobArrayTaskLimit"));
        let accounts = [
            "147015_0~PENDING~gpu~1~4~~00:00:00~1-00:00:00~1797000000~N/A~N/A~0:0~/w~sweep",
            "147015_1~PENDING~gpu~1~4~~00:00:00~1-00:00:00~1797000000~N/A~N/A~0:0~/w~sweep",
            "147015_2~RUNNING~gpu~1~4~cpu=4,mem=32G,node=1,billing=4,gres/gpu=1,gres/gpu:6000ada=1~02:00:00~1-00:00:00~1797000000~N/A~N/A~0:0~/w~sweep",
            "147015_3~COMPLETED~gpu~1~4~cpu=4,mem=32G,node=1,billing=4,gres/gpu=1,gres/gpu:6000ada=1~03:00:00~1-00:00:00~1797000000~N/A~N/A~0:0~/w~sweep",
            "147015_[4-6]~PENDING~gpu~1~4~~00:00:00~1-00:00:00~1797000000~N/A~N/A~0:0~/w~sweep",
            "147016~PREEMPTED~gpu~1~4~cpu=4,gres/gpu=1,gres/gpu:6000ada=1~00:10:00~1-00:00:00~1797000000~N/A~N/A~0:0~/w~other",
        ];
        let ended = accounted(&accounts.join("\n").replace('~', "\u{1f}"));
        let ended: Vec<_> = ended
            .iter()
            .map(|l| (&*l.job.id, l.job.task.as_deref(), l.job.gpu_type.as_deref()))
            .collect();
        assert_eq!(
            ended,
            [
                ("147015", Some("3"), Some("6000ada")),
                ("147016", None, Some("6000ada"))
            ]
        );
    }

    /// As 23.11 and 24.11 write the GPUs given to a job; a bare count names no kind.
    #[test]
    fn the_kind_of_gpu_is_kept_where_slurm_names_it() {
        let kinds = [
            (
                "cpu=8,mem=64G,node=1,billing=8,gres/gpu=4,gres/gpu:tesla=4",
                Some("tesla"),
            ),
            ("gres/gpu:a100:1", Some("a100")),
            ("cpu=2,gres/gpu:6000ada", Some("6000ada")),
            ("cpu=2,mem=1G,node=1,gres/gpu=2", None),
            ("gres/gpu:2", None),
            ("gres/gpu:2(IDX:0-1)", None),
            ("gres/gpu:3090:2", Some("3090")),
            ("cpu=2,gres/gpu=1,gres/gpu:3090=1", Some("3090")),
            ("cpu=2,mem=1G", None),
        ];
        for (tres, kind) in kinds {
            assert_eq!(gpu_type(&[tres]).as_deref(), kind, "{tres}");
        }
        let row = "7~COMPLETED~gpu~1~8~cpu=8,gres/gpu=4,gres/gpu:tesla=4~00:10:00~01:00:00~1797000000~N/A~N/A~0:0~/w~x";
        let job = &history(&row.replace('~', "\u{1f}"))[0];
        assert_eq!(
            (job.gpus, job.gpu_type.as_deref()),
            (Some(4), Some("tesla"))
        );
        // A record kept before the kind was.
        let old: Job = serde_json::from_str(r#"{"id":"7","task":null,"name":"x","state":"RUNNING","reason":null,"partition":"gpu","nodes":1,"cpus":1,"gpus":2,"memory":null,"elapsed":"0:01","limit":null,"submitted_at":null,"exit":null,"account":null,"directory":"/w","output":null}"#).unwrap();
        assert_eq!((old.gpus, old.gpu_type), (Some(2), None));
    }

    /// The user's own view: parts of a heterogeneous job, tasks of an array, kinds of GPU.
    #[test]
    fn every_row_of_the_user_is_told_apart() {
        let rows = [
            "126~N/A~126~126~RUNNING~gpu~1~0~1~cpu=1,mem=100M,node=1,billing=1,gres/gpu=2,gres/gpu:a100=2~gres:gpu:a100:2~N/A~N/A~1:00~5:00~1797524594~N/A~N/A~N/A~0:0~acct~None~/home/u/t~/home/u/t/slurm-126.out~/home/u/t/slurm-126.out~het~",
            "127~N/A~127~126~RUNNING~gpu~1~0~1~cpu=1,mem=100M,node=1,billing=1,gres/gpu=1~gres/gpu:1~N/A~N/A~1:00~5:00~1797524594~N/A~N/A~N/A~0:0~acct~None~/home/u/t~/home/u/t/slurm-127.out~/home/u/t/slurm-127.out~het~",
            "300~4~304~0~PENDING~gpu~1~0~1~cpu=1,mem=1G,node=1~N/A~gres/gpu:v100:1~N/A~0:00~1:00:00~1797524594~N/A~N/A~N/A~0:0~acct~QOSMaxGRESPerUser~/w~/w/%x_%A_%a.out~/w/%x_%A_%a.out~sweep~",
        ];
        let (all, odd) = listed(&rows.join("\n").replace('~', "\u{1f}")).unwrap();
        assert_eq!(odd, 0);
        let parts: Vec<_> = all
            .iter()
            .map(|l| (&*l.job.id, l.part.as_deref(), l.job.gpu_type.as_deref()))
            .collect();
        assert_eq!(
            parts,
            [
                ("126", Some("0"), Some("a100")),
                ("126", Some("1"), None),
                ("300", None, Some("v100"))
            ]
        );
        assert_eq!(all[2].job.reason.as_deref(), Some("QOSMaxGRESPerUser"));
        assert_eq!(all[2].job.output.as_deref(), Some("/w/sweep_300_4.out"));

        let rows = [
            "40+0~COMPLETED~gpu~1~2~cpu=2,gres/gpu=1,gres/gpu:a100=1~00:10:00~01:00:00~1797000000~N/A~N/A~0:0~/w~het",
            "40+1~FAILED~cpu~1~2~cpu=2~00:10:00~01:00:00~1797000000~N/A~N/A~1:0~/w~het",
            "41_[6-10]~PENDING~gpu~1~1~~00:00:00~01:00:00~1797000000~N/A~N/A~0:0~/w~arr",
            "41_5~TIMEOUT~gpu~1~1~cpu=1,gres/gpu=1~01:00:12~01:00:00~1797000000~N/A~N/A~0:15~/w~arr",
            "42~OUT_OF_MEMORY~gpu~1~1~cpu=1~00:00:30~01:00:00~1797000000~N/A~N/A~0:125~/w~big",
        ];
        let all = accounted(&rows.join("\n").replace('~', "\u{1f}"));
        let seen: Vec<_> = all
            .iter()
            .map(|l| {
                (
                    &*l.job.id,
                    l.job.task.as_deref(),
                    l.part.as_deref(),
                    l.job.phase(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("40", None, Some("0"), Phase::Done),
                ("40", None, Some("1"), Phase::Failed),
                ("41", Some("5"), None, Phase::Failed),
                ("42", None, None, Phase::Failed),
            ]
        );
        assert_eq!(all[0].job.gpu_type.as_deref(), Some("a100"));
        let counts: Vec<_> = all.iter().map(|l| l.job.gpus).collect();
        assert_eq!(counts, [Some(1), Some(0), Some(1), Some(0)]);
        // An accounting that names none anywhere may only not track them.
        let row = "7~COMPLETED~gpu~1~8~cpu=8,node=1~00:10:00~01:00:00~1797000000~N/A~N/A~0:0~/w~x";
        assert_eq!(history(&row.replace('~', "\u{1f}"))[0].gpus, None);

        // As 23.11 prints `sinfo -N`: a node drained, one without GPUs, a partition of
        // two kinds and one that is down.
        let rows = [
            "gpu*~up~mixed~2/6/0/8~64000~1000~gpu:a100:4(S:0-1)~gpu:a100:1(IDX:0)~1-00:00:00~n1~",
            "gpu*~up~idle~0/8/0/8~32000~0~gpu:a100:4(S:0-1)~gpu:a100:0(IDX:N/A)~1-00:00:00~n2~",
            "wake~up~idle^~0/8/0/8~64000~0~gpu:a100:4~gpu:a100:0(IDX:N/A)~1-00:00:00~n3~",
            "gpu*~up~drained~0/0/8/8~64000~0~gpu:a100:4(S:0-1)~gpu:a100:0(IDX:N/A)~1-00:00:00~n4~",
            "gpu*~up~idle~0/8/0/8~64000~0~gpu:v100:2~gpu:v100:0(IDX:N/A)~1-00:00:00~n5~",
            "cpu~up~idle~N/A~N/A~N/A~(null)~gpu:0~7-00:00:00~n6~",
            "off~down~idle~0/8/0/8~64000~0~gpu:a100:4~gpu:a100:0(IDX:N/A)~1-00:00:00~n7~",
            "both~up~idle~0/8/0/8~64000~0~gpu:a:2,gpu:b:4~gpu:a:0,gpu:b:0~1-00:00:00~n8~",
        ];
        let settings = "\u{1d}\nPartitionName=gpu AllowGroups=ALL AllowAccounts=ALL AllowQos=ALL MaxCPUsPerNode=4 MaxMemPerNode=UNLIMITED\n\
                        PartitionName=cpu AllowGroups=ALL AllowAccounts=lab AllowQos=ALL\n\
                        PartitionName=off AllowAccounts=ALL DenyQos=low";
        let read = nodes(&(rows.join("\n").replace('~', "\u{1f}") + "\n" + settings));
        let parts: Vec<_> = read
            .partitions
            .iter()
            .map(|p| {
                let nodes: u64 = p.nodes.iter().map(|n| n.count).sum();
                (&*p.name, p.up, nodes, p.cpus_idle, p.cpus, p.open)
            })
            .collect();
        assert_eq!(
            parts,
            [
                ("both", true, 1, Some(8), Some(8), None),
                ("cpu", true, 1, None, None, Some(false)),
                ("gpu", true, 4, Some(22), Some(32), Some(true)),
                ("off", false, 1, Some(0), Some(8), Some(false)),
                // It restarts: nothing is free there now, and it comes back by itself.
                ("wake", true, 1, Some(0), Some(8), None),
            ]
        );
        assert_eq!(read.partitions[2].memory_mb, Some(32000));
        let off: Vec<_> = read.off.iter().map(Off::line).collect();
        assert_eq!(off, ["n4 is drained (gpu, 4 GPUs)"]);
        // One that is down in two partitions, a silent one, and one held for others.
        let at = |partition: &str, state: &str, node: &str| {
            format!("{partition}~up~{state}~0/0/8/8~1~0~gpu:a:2~gpu:a:0~1:00~{node}~\n")
        };
        let ill = at("cpu*", "down*", "s4") + &at("gpu", "down*", "s4") + &at("gpu", "idle*", "s5");
        let ill = ill + &at("gpu", "reserved", "s6") + &at("gpu", "mixed-", "s7");
        let off = nodes(&ill.replace('~', "\u{1f}")).off;
        let off: Vec<_> = off.iter().map(Off::line).collect();
        assert_eq!(
            off,
            [
                "s4 is down (cpu, gpu, 2 GPUs)",
                "s5 is not responding (gpu, 2 GPUs)"
            ]
        );
        // Each node with its own GPUs, and nodes that are alike as one entry.
        let card = |kind: &str, total, free| {
            let kind = kind.into();
            Some(vec![Cards { kind, total, free }])
        };
        let own = read.partitions[2].nodes.iter();
        let own: Vec<_> = own.map(|n| (n.free_mb, n.gpus.clone())).collect();
        assert_eq!(
            own,
            [
                (Some(0), card("a100", 4, 0)),
                (Some(32000), card("a100", 4, 4)),
                (Some(63000), card("a100", 4, 3)),
                (Some(64000), card("v100", 2, 2)),
            ]
        );
        // No job gets more of a node than its partition gives; one that is drained does
        // not come back by itself.
        let own = read.partitions[2].nodes.iter();
        let own: Vec<_> = own.map(|n| (n.cpus, n.cpus_idle, n.serves)).collect();
        assert_eq!(
            own,
            [
                (Some(4), Some(0), false),
                (Some(4), Some(4), true),
                (Some(4), Some(4), true),
                (Some(4), Some(4), true),
            ]
        );
        assert!(read.partitions[4].nodes[0].serves);
        assert_eq!(read.partitions[1].nodes[0].gpus, Some(vec![]));
        let many = vec![rows[1]; 1000].join("\n").replace('~', "\u{1f}");
        let many = &nodes(&many).partitions[0];
        assert_eq!((many.nodes.len(), many.nodes[0].count), (1, 1000));
        assert_eq!(many.cpus_idle, Some(8000));
        assert_eq!(
            sinfo(1, "sinfo: error:\n  no controller\n"),
            Err("error: no controller".into())
        );
        assert_eq!(sinfo(124, ""), Err("no answer in 8 s".into()));
        // Neither an unnamed GPU with socket metadata nor a second model
        // on the same node may supply extra GPUs of the first model.
        let mixed = "gpu~up~mixed~1/1/0/2~1~0~gpu:a:2,gpu:b:4~gpu:a:1(IDX:0),gpu:b:0~01:00:00~n~\n\
                     other~up~idle~0/2/0/2~1~0~gpu:3(S:0-1)~gpu:(null):1(IDX:0)~infinite~n~"
            .replace('~', "\u{1f}");
        let rows = nodes(&mixed).gpus;
        assert_eq!(
            rows.iter()
                .map(|r| (r.kind.as_str(), r.total, r.free))
                .collect::<Vec<_>>(),
            [("a", 2, 1), ("b", 4, 4), ("", 3, 2)]
        );
        assert_eq!(
            rows[2].line(),
            "other: 2 of 3 GPUs free on 1 nodes, at most 2 on one, limit UNLIMITED"
        );
        let all = read.gpus;
        let seen: Vec<_> = all
            .iter()
            .map(|g| {
                (
                    &*g.partition,
                    &*g.kind,
                    g.nodes,
                    g.total,
                    g.free,
                    g.most_on_one,
                )
            })
            .collect();
        assert_eq!(
            seen,
            [
                ("both", "a", 1, 2, 2, 2),
                ("both", "b", 1, 4, 4, 4),
                ("cpu", "", 1, 0, 0, 0),
                ("gpu", "a100", 3, 12, 7, 4),
                ("gpu", "v100", 1, 2, 2, 2),
                ("off", "a100", 1, 4, 0, 0),
                ("wake", "a100", 1, 4, 0, 0)
            ]
        );
    }

    #[test]
    fn the_accounts_give_the_last_attempt() {
        let rows = [
            "4~NODE_FAIL~gpu~1~2~cpu=2~00:01:00~00:30:00~1797000000~N/A~N/A~0:0~/work~long",
            "4~CANCELLED by 1000~gpu~1~2~cpu=2,gres/gpu=2~00:02:00~00:30:00~1797000000~N/A~N/A~0:15~/work~long",
            "9_5~COMPLETED~main~1~1~cpu=1~00:00:07~00:05:00~1797000000~1797000100~1797000107~0:0~/work~arr",
            "sacct: error: Slurm accounting storage is disabled",
        ];
        let jobs = history(&rows.join("\n").replace('~', "\u{1f}"));
        assert_eq!(jobs.len(), 2);
        assert_eq!((jobs[0].phase(), jobs[0].gpus), (Phase::Cancelled, Some(2)));
        assert_eq!((&*jobs[1].id, jobs[1].task.as_deref()), ("9", Some("5")));
        let times = (jobs[1].started_at, jobs[1].ended_at);
        assert_eq!(times, (Some(1_797_000_100), Some(1_797_000_107)));
    }
}
