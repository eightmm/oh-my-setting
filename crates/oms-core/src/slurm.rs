//! Jobs of the user on a Slurm cluster, read from the output of its own programs.
//! Every field may be missing: what Slurm does not say is not made up here.
use crate::config::Submit;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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
    pub memory: Option<String>,
    pub elapsed: String,
    /// Seconds; none for no limit.
    pub limit: Option<u64>,
    pub submitted_at: Option<i64>,
    pub exit: Option<(i32, i32)>,
    pub account: Option<String>,
    pub directory: String,
    pub output: Option<String>,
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

impl Job {
    pub fn phase(&self) -> Phase {
        match self.state.as_str() {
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
    /// Whether it still waits for whoever submitted it on hold.
    pub fn held(&self) -> bool {
        let held = self.reason.as_ref().is_some_and(|r| r.contains("Held"));
        self.state == "PENDING" && held
    }
    pub fn live(&self) -> bool {
        matches!(self.phase(), Phase::Running | Phase::Waiting)
    }
    /// How many tasks one row stands for, as in `1-3,7%2`.
    pub fn tasks(&self) -> u64 {
        let Some(task) = &self.task else { return 1 };
        let list = task.split('%').next().unwrap_or_default();
        let count = |part: &str| {
            let (range, step) = part.split_once(':').unwrap_or((part, "1"));
            let (first, last) = range.split_once('-').unwrap_or((range, range));
            let (first, last): (u64, u64) = (first.parse().ok()?, last.parse().ok()?);
            Some(last.checked_sub(first)? / step.parse::<u64>().ok()?.max(1) + 1)
        };
        // A list too long for one line is cut with `...`: more than can be counted.
        list.split(',')
            .map(count)
            .sum::<Option<u64>>()
            .unwrap_or(u64::MAX / 1_000_000)
    }
}

/// `1-02:03:04`, `02:03:04`, `03:04` and, as a limit, `UNLIMITED`.
pub fn seconds(text: &str) -> Option<u64> {
    let (days, rest) = text.split_once('-').unwrap_or(("0", text));
    let parts = rest.split(':').map(|p| p.parse().ok());
    let parts = parts.collect::<Option<Vec<u64>>>()?;
    let part = parts.iter().fold(0, |sum, p| sum * 60 + p);
    (2..=3).contains(&parts.len()).then_some(())?;
    Some(days.parse::<u64>().ok()? * 86_400 + part)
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
    Some(out)
}

/// The rows of `squeue`, and how many lines were none: a job's name can hold any byte.
pub fn queue(text: &str) -> Result<(Vec<Job>, usize), String> {
    if let Some(error) = text.lines().find(|l| l.starts_with("squeue: ")) {
        return Err(plain(error));
    }
    let (mut jobs, mut odd) = (Vec::new(), 0);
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
            code,
            account,
            reason,
            directory,
            out,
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
            gpus: gpus.or((!asked).then_some(0)),
            memory: counted(tres, "mem").map(plain),
            elapsed: plain(elapsed),
            limit: seconds(limit),
            submitted_at: submitted.parse().ok(),
            account: known(account),
            directory: plain(directory),
            ..Job::default()
        };
        if job.phase() == Phase::Waiting {
            job.reason = known(reason);
        } else if !job.live() {
            job.exit = exit(code);
        }
        job.output = output(out, &job, raw);
        jobs.push(job);
    }
    Ok((jobs, odd))
}

/// The rows of `sacct`, the last attempt of each job. Empty where a cluster keeps
/// no accounts.
pub fn history(text: &str) -> Vec<Job> {
    let mut last = BTreeMap::new();
    for line in text.lines() {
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
            code,
            directory,
            name,
        ] = &parts[..]
        else {
            continue;
        };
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
            memory: counted(tres, "mem").map(plain),
            elapsed: plain(elapsed),
            limit: seconds(limit),
            submitted_at: submitted.parse().ok(),
            exit: exit(code),
            directory: plain(directory),
            task: task.clone(),
            ..Job::default()
        };
        last.insert((id.to_string(), task), job);
    }
    last.into_values().collect()
}

/// What a submission may not do. `jobs` are all of OMS there that wait or run,
/// with the new one, as Slurm itself understood them.
pub fn beyond(limits: &Submit, id: &str, jobs: &[&Job]) -> Option<String> {
    let new: Vec<_> = jobs.iter().filter(|j| j.id == id).collect();
    if new.is_empty() {
        return Some("Slurm does not show it, so nothing about it could be checked".into());
    }
    for job in &new {
        let most = limits.max_hours * 3600;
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
    let count = |j: &&&Job| j.tasks();
    let total: u64 = jobs.iter().map(|j| count(&j)).sum();
    if total > limits.max_jobs {
        return Some(format!(
            "that would be {total} jobs at once, and max_jobs = {}",
            limits.max_jobs
        ));
    }
    let gpus = jobs.iter().map(|j| Some(j.gpus? * j.tasks()));
    match gpus.sum::<Option<u64>>() {
        None => Some("this cluster does not say how many GPUs a job gets".into()),
        Some(n) if n > limits.max_gpus => Some(format!(
            "that would be {n} GPUs, and max_gpus = {}",
            limits.max_gpus
        )),
        Some(_) => None,
    }
}

/// What the nodes of each partition have, for whoever chooses where to submit.
/// Free is what is not given to a job; whether a job starts is up to Slurm.
pub fn partitions(text: &str) -> Vec<String> {
    let mut all: BTreeMap<(String, String), (u64, u64, u64, String)> = BTreeMap::new();
    for line in text.lines() {
        let parts: Vec<_> = line.split(SEPARATOR).collect();
        let &[name, state, gres, used, limit, ""] = &parts[..] else {
            continue;
        };
        let count = |text: &str| -> u64 {
            let gpus = text.split(',').filter(|g| g.starts_with("gpu"));
            let gpus =
                gpus.filter_map(|g| g.split('(').next()?.rsplit(':').next()?.parse::<u64>().ok());
            gpus.sum()
        };
        let kind = gres.split(',').find(|g| g.starts_with("gpu:"));
        let kind = kind.and_then(|g| g.split(':').nth(1)).unwrap_or("");
        let up = ["idle", "mixed", "allocated", "completing"];
        let usable = up.contains(&state.trim_end_matches(['*', '~', '#', '+', '-', '$', '@']));
        let place = all
            .entry((plain(name.trim_end_matches('*')), plain(kind)))
            .or_default();
        place.0 += 1;
        place.2 += count(gres);
        if usable && !state.ends_with(['*', '-', '$', '@']) {
            place.1 += count(gres).saturating_sub(count(used));
        }
        place.3 = plain(limit);
    }
    let line = |((name, kind), (nodes, free, gpus, limit)): (
        &(String, String),
        &(u64, u64, u64, String),
    )| {
        let gpus = match gpus {
            0 => String::new(),
            _ => format!(", {free} of {gpus} {kind} GPUs not in use"),
        };
        format!("{name}: {nodes} nodes{gpus}, limit {limit}")
    };
    all.iter().map(line).collect()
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
            "18~N/A~18~0~PENDING~gpu~1~0~2~cpu=2,mem=300M,node=1,billing=2,gres/gpu=2,gres/gpu:a100=2~gres/gpu:a100:2~N/A~N/A~0:00~1-02:00:00~1797000000~0:0~acct~Resources~/work~/work/logs/%x-%j.out~name with|pipe~",
            "24~1-3,7%2~24~0~PENDING~main~1~0~1~cpu=1,mem=10M,node=1~N/A~N/A~N/A~0:00~10:00~1797000000~0:0~acct~JobArrayTaskLimit~/work~/work/%x-%A_%a.out~arr~",
            // A task of an array without -o: 23.11 names slurm-26.out, which does not exist.
            "24~0~26~0~FAILED~main~1~0~1~cpu=1~N/A~N/A~N/A~0:28~UNLIMITED~1797000000~768~acct~NonZeroExitCode~/work~/work/slurm-26.out~arr~",
            "9~N/A~9~0~RUNNING~gpu~1~0~1~cpu=1,mem=1M~gres/gpu:1~N/A~N/A~0:28~10:00~1797000000~0:0~acct~None~/work~/work/%N.out~x~",
            "4~N/A~4~RUNNING~gpu~1~1~cpu=1~N/A~N/A~N/A~0:28~10:00~1797000000~0:0~acct~None~/work~/w~two",
            "lines~of one name~",
        ]);
        assert_eq!(odd, 2);
        let [wait, group, task, silent] = &jobs[..] else {
            panic!("{jobs:?}")
        };
        assert_eq!(
            (wait.gpus, wait.limit, wait.tasks()),
            (Some(2), Some(93_600), 1)
        );
        assert_eq!(wait.reason.as_deref(), Some("Resources"));
        let file = wait.output.as_deref();
        assert_eq!(file, Some("/work/logs/name with|pipe-18.out"));
        assert_eq!((group.tasks(), &group.output), (4, &None));
        assert_eq!((task.phase(), task.exit), (Phase::Failed, Some((3, 0))));
        assert_eq!(task.output.as_deref(), Some("/work/slurm-24_0.out"));
        assert_eq!((task.limit, &task.reason), (None, &None));
        // GPUs were asked for and the cluster does not count them.
        assert_eq!((silent.gpus, &silent.output), (None, &None));
        let failed = "x\nsqueue: error: Invalid job format specification: Foo";
        assert!(queue(failed).is_err());

        let limits: Submit =
            toml::from_str("max_gpus = 4\nmax_hours = 30\npartitions = [\"gpu\"]").unwrap();
        assert_eq!(beyond(&limits, "18", &[wait]), None);
        let no = |id: &str, jobs: &[&Job]| beyond(&limits, id, jobs).unwrap();
        assert!(no("18", &[wait, group]).contains("5 jobs at once"));
        assert!(no("24", &[group]).contains("partition main"));
        assert!(no("9", &[silent]).contains("does not say how many GPUs"));
        assert!(no("7", &[wait]).contains("does not show it"));
    }

    /// As 21.08 and 24.11 gave them, for jobs that no limit of one part alone would stop.
    #[test]
    fn all_parts_and_all_nodes_count() {
        let (jobs, odd) = read(&[
            "126~N/A~126~126~PENDING~gpu~1~0~1~cpu=1,mem=100M,node=1,billing=1,gres/gpu=2~gres:gpu:a100:2~N/A~N/A~0:00~5:00~1797524594~0~acct~JobHeldUser~/home/u/t~/home/u/t/slurm-126.out~wrap~",
            "127~N/A~127~126~PENDING~gpu~1~0~1~cpu=1,mem=100M,node=1,billing=1,gres/gpu=2~gres:gpu:a100:2~N/A~N/A~0:00~10:00:00~1797524594~0~acct~JobHeldUser~/home/u/t~/home/u/t/slurm-127.out~wrap~",
            "123~N/A~123~0~PENDING~gpu~1~4~1~cpu=1,mem=100M,node=1,billing=1,gres/gpu=2~gres/gpu:2~N/A~N/A~0:00~5:00~1797524588~0:0~acct~Priority~/home/u/t~/home/u/t/slurm-%j.out~range~",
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

    #[test]
    fn the_accounts_give_the_last_attempt() {
        let rows = [
            "4~NODE_FAIL~gpu~1~2~cpu=2~00:01:00~00:30:00~1797000000~0:0~/work~long",
            "4~CANCELLED by 1000~gpu~1~2~cpu=2,gres/gpu=2~00:02:00~00:30:00~1797000000~0:15~/work~long",
            "9_5~COMPLETED~main~1~1~cpu=1~00:00:07~00:05:00~1797000000~0:0~/work~arr",
            "sacct: error: Slurm accounting storage is disabled",
        ];
        let jobs = history(&rows.join("\n").replace('~', "\u{1f}"));
        assert_eq!(jobs.len(), 2);
        assert_eq!((jobs[0].phase(), jobs[0].gpus), (Phase::Cancelled, Some(2)));
        assert_eq!((&*jobs[1].id, jobs[1].task.as_deref()), ("9", Some("5")));
    }
}
