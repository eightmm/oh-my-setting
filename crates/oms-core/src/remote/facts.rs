//! What a machine has, read over one connection and kept. Hardware seldom changes and
//! load always does, so each part has its own time after which it is only history.

use super::{Link, transport::settled, word};
use crate::{
    cache::{self, Reading},
    cluster::span,
    config::Machine,
    scrub,
    slurm::{self, Gpus, Partition},
    store::Store,
    types::{Failure, FailureKind, Result},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

/// Seconds that each part counts as what is there now.
const HARDWARE: i64 = 86_400;
const SOFTWARE: i64 = 6 * 3600;
const STORAGE: i64 = 300;
const LOAD: i64 = 60;
/// For the whole look, less than another session waits for it.
const PATIENCE: Duration = Duration::from_secs(45);
/// Of a kept reading: another shape has another name.
const SCHEMA: &str = "probe4";
const SEPARATOR: char = '\u{1f}';

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuState {
    /// `nvidia-smi` answers.
    Works,
    /// There is no NVIDIA card.
    None,
    /// There is a card, and no `nvidia-smi`.
    NoTool,
    /// `nvidia-smi` is there and fails.
    Fails,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub name: String,
    /// No program computes on it, no run of OMS reserved it and at most 1 GB of its
    /// memory is in use. None when no program is listed and that is not so: in a
    /// container the list can come back empty.
    pub free: Option<bool>,
    /// Memory that a run may still reserve on it: free, and promised to no other run.
    /// None where nobody can tell.
    pub left_mb: Option<u64>,
    /// Split into instances (MIG): a program gets one of them and not the card.
    pub divided: bool,
    pub memory_mb: Option<u64>,
    pub used_mb: Option<u64>,
    pub busy_percent: Option<u64>,
}

impl Card {
    /// Its use, and by how much.
    pub fn usage(&self) -> String {
        let state = match self.free {
            _ if self.divided => "divided into smaller ones (MIG)",
            Some(true) => "free",
            Some(false) => "in use",
            None => "use unknown",
        };
        let memory = self.used_mb.map(|mb| format!(", {} used", gb(mb << 10)));
        let busy = self.busy_percent.map(|p| format!(", {p}% busy"));
        let left = self.left_mb.filter(|_| self.free != Some(true));
        let left = left.map(|mb| format!(", {} can be reserved", gb(mb << 10)));
        [Some(state.into()), memory, left, busy]
            .into_iter()
            .flatten()
            .collect()
    }
}

/// Whether so many kilobytes are `size` GB as memory is sold: a card of 24 GB says
/// 24564 MiB, and a system keeps some of its own.
pub fn holds(kb: u64, size: u64) -> bool {
    u128::from(kb) * 1024 >= u128::from(size) * 1_000_000_000
}

/// A registered dataset as it was found there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Set {
    /// `SET@VERSION`, as the configuration has it.
    pub name: String,
    pub readable: bool,
    /// Its file VERSION is there and says nothing, or cannot be read.
    pub nameless: bool,
    /// The first line of its file VERSION; None without one.
    pub version: Option<String>,
}

impl Set {
    /// Whether it is the version it is registered as; None when it names none.
    pub fn right(&self) -> Option<bool> {
        let (_, wanted) = self.name.split_once('@')?;
        let bare = |v: &str| v.strip_prefix('v').unwrap_or(v).to_string();
        self.version.as_ref().map(|v| bare(v) == bare(wanted))
    }
}

/// A directory of the configuration there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    /// `root`, `data` or `scratch`.
    pub what: String,
    /// `writable`, `read_only`, `missing` or `no_answer`; `root` may be `uncreatable`.
    /// A `missing` root can be made, and its sizes are of where it would be.
    pub state: String,
    pub free_kb: Option<u64>,
    pub total_kb: Option<u64>,
}

/// An account that may be charged, with what Slurm lets it use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    pub partition: Option<String>,
    pub qos: Vec<String>,
}

/// What a machine said of itself. `None` is what it did not say.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Facts {
    pub computer: String,
    pub system: Option<String>,
    pub arch: Option<String>,
    pub cpu: Option<String>,
    pub cores: Option<u64>,
    pub threads: Option<u64>,
    /// Threads that a command of this user may use.
    pub usable: Option<u64>,
    pub memory_kb: Option<u64>,
    pub gpu: GpuState,
    /// Why `nvidia-smi` fails.
    pub gpu_detail: Option<String>,
    pub cards: Vec<Card>,
    pub driver: Option<String>,
    /// The newest CUDA that the driver runs, which says nothing about a toolkit.
    pub driver_cuda: Option<String>,
    /// Programs a command there finds, `nvcc` for the CUDA toolkit, with their versions.
    pub tools: Option<BTreeMap<String, Option<String>>>,
    pub load: Option<f64>,
    pub memory_free_kb: Option<u64>,
    /// Where a container or this login may use less than all of it.
    pub memory_limit_kb: Option<u64>,
    pub rooms: Vec<Room>,
    /// The registered datasets; one that nobody could tell of is not among them.
    pub sets: Vec<Set>,
    /// Of the cluster behind it; the fields above are those of the login node.
    pub partitions: Vec<Partition>,
    pub nodes: Vec<Gpus>,
    #[serde(default)]
    pub off: Vec<slurm::Off>,
    #[serde(default)]
    pub room: slurm::Room,
    /// Why `sinfo` showed neither.
    pub nodes_error: Option<String>,
    pub accounts: Vec<Account>,
    /// The connection ended before all was said.
    pub incomplete: Option<String>,
}

fn whole(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

fn some(text: &str) -> Option<String> {
    let text = scrub::foreign(text.trim(), false);
    (!text.is_empty()).then(|| scrub::head(&text, 200).to_string())
}

impl Facts {
    /// What of a cluster takes no job until somebody sees to it, in at most 10 lines.
    pub fn off(&self) -> Vec<String> {
        let closed = self.partitions.iter().filter(|p| !p.up);
        let closed = closed.map(|p| format!("partition {} is closed", p.name));
        let mut all: Vec<_> = closed
            .chain(self.off.iter().map(slurm::Off::line))
            .collect();
        if all.len() > 10 {
            let more = all.len() - 9;
            all.truncate(9);
            all.push(format!("{more} more"));
        }
        all
    }

    /// How much of it is free: of the nodes behind a login node, or of the computer itself.
    /// There the processors that programs ran or waited for in the last minute are in use.
    pub fn room(&self, cluster: bool) -> slurm::Room {
        if cluster {
            return self.room;
        }
        let load = self.load.filter(|n| n.is_finite() && *n >= 0.);
        let idle = |all: u64| Some((all.saturating_sub(load?.round() as u64), all));
        let memory = self.memory_limit_kb.or(self.memory_kb);
        let free = self
            .cards
            .iter()
            .try_fold(0, |n, c| Some(n + u64::from(c.free?)));
        slurm::Room {
            cpus: self.threads.and_then(idle),
            memory_mb: self
                .memory_free_kb
                .zip(memory)
                .map(|(free, all)| (free >> 10, all >> 10)),
            gpus: free
                .filter(|_| matches!(self.gpu, GpuState::Works | GpuState::None))
                .map(|free| (free, self.cards.len() as u64)),
        }
    }

    /// The models of GPU on a cluster and how many of each a job could have at least: one card
    /// may be in several partitions, so these are not added up.
    pub fn gpus(&self) -> Vec<(&str, u64)> {
        let mut all: Vec<(&str, u64)> = Vec::new();
        for g in &self.nodes {
            match all.iter_mut().find(|(kind, _)| *kind == g.kind) {
                Some((_, free)) => *free = g.free.max(*free),
                None => all.push((&g.kind, g.free)),
            }
        }
        all.sort_by_key(|(_, free)| std::cmp::Reverse(*free));
        all
    }

    fn read(text: &str) -> Self {
        let mut f = Self::default();
        let mut ids = Vec::new();
        let (mut quotas, mut limits) = (Vec::new(), Vec::new());
        for line in text.lines() {
            let parts: Vec<_> = line.split(SEPARATOR).collect();
            match parts[..] {
                ["system", v] => f.system = some(v),
                ["arch", v] => f.arch = some(v),
                ["cpu", v] => f.cpu = some(v),
                ["cores", v] => f.cores = whole(v).filter(|n| *n > 0),
                ["threads", v] => f.threads = whole(v),
                ["usable", v] => f.usable = whole(v),
                ["memory", v] => f.memory_kb = whole(v),
                ["available", v] => f.memory_free_kb = whole(v),
                // `max`, -1 or a huge number where there is none.
                ["quota", quota, period] => quotas.extend(whole(quota).zip(whole(period))),
                ["limit", most, used, cache] => {
                    let taken = whole(used).zip(whole(cache));
                    let taken = taken.map(|(used, cache)| used.saturating_sub(cache));
                    limits.extend(whole(most).map(|most| (most >> 10, taken)));
                }
                ["load", v] => f.load = v.trim().parse().ok(),
                ["gpus", state, detail] => {
                    f.gpu = match state {
                        "works" => GpuState::Works,
                        "none" => GpuState::None,
                        "no_tool" => GpuState::NoTool,
                        "fails" => GpuState::Fails,
                        _ => GpuState::Unknown,
                    };
                    f.gpu_detail = some(detail);
                }
                ["gpu", row] => {
                    let parts: Vec<_> = row.split(',').map(str::trim).collect();
                    if let [id, name, total, used, load, driver, ..] = parts[..] {
                        f.driver = some(driver);
                        ids.push(id.to_string());
                        f.cards.push(Card {
                            name: some(name).unwrap_or_else(|| "unknown".into()),
                            free: None,
                            left_mb: None,
                            divided: false,
                            memory_mb: whole(total),
                            used_mb: whole(used),
                            busy_percent: whole(load),
                        });
                    }
                }
                // These come after all cards.
                ["divided", id] => {
                    if let Some(at) = ids.iter().position(|i| i == id) {
                        f.cards[at].divided = true;
                    }
                }
                ["left", id, mb, free] => {
                    if let Some(at) = ids.iter().position(|i| i == id) {
                        f.cards[at].left_mb = whole(mb);
                        f.cards[at].free = match free {
                            "1" => Some(true),
                            "0" => Some(false),
                            _ => None,
                        };
                    }
                }
                ["cuda", v] => f.driver_cuda = some(v),
                ["tools", "read"] => f.tools = Some(BTreeMap::new()),
                ["tool", name, version] => {
                    let tools = f.tools.get_or_insert_default();
                    tools.extend(some(name).map(|n| (n, some(version))));
                }
                ["room", what, state, free, total] => f.rooms.push(Room {
                    what: what.into(),
                    state: state.into(),
                    free_kb: whole(free),
                    total_kb: whole(total),
                }),
                ["set", name, state, version] => f.sets.extend(some(name).map(|name| Set {
                    name,
                    readable: state != "missing",
                    nameless: state == "nameless",
                    version: some(version),
                })),
                ["account", name, partition, qos] => {
                    f.accounts.extend(some(name).map(|name| Account {
                        name,
                        partition: some(partition),
                        qos: qos.split(',').filter_map(some).collect(),
                    }));
                }
                _ => {}
            }
        }
        let quotas = quotas.into_iter().filter(|(_, period)| *period > 0);
        let quota = quotas.map(|(quota, period)| quota.div_ceil(period)).min();
        f.usable = f.usable.into_iter().chain(quota).min();
        for (most, taken) in limits {
            if f.memory_kb.is_none_or(|all| most >= all) {
                continue;
            }
            f.memory_limit_kb = f.memory_limit_kb.into_iter().chain([most]).min();
            let left = taken.map(|taken| most.saturating_sub(taken >> 10));
            f.memory_free_kb = left.and_then(|left| Some(f.memory_free_kb?.min(left)));
        }
        f
    }

    /// `2 x NVIDIA A100 40 GB`, one entry a kind.
    fn kinds(&self) -> Vec<String> {
        let mut all: BTreeMap<(&str, Option<u64>), usize> = BTreeMap::new();
        for card in &self.cards {
            *all.entry((&card.name, card.memory_mb)).or_default() += 1;
        }
        let line = |((name, memory), n): ((&str, Option<u64>), usize)| {
            let memory = memory.map_or("memory unknown".into(), |mb| gb(mb << 10));
            format!("{n} x {name} ({memory})")
        };
        all.into_iter().map(line).collect()
    }

    /// What to know before building with a toolkit that is newer than the driver there: by
    /// default it leaves kernels for a new GPU to the driver, which refuses them at launch.
    fn too_new(&self, toolkit: &str) -> &'static str {
        let version = |text: &str| {
            let mut parts = text.split(['.', ' ']).map(|n| n.parse::<u32>().ok());
            Some((parts.next()??, parts.next()??))
        };
        let runs = self.driver_cuda.as_deref().and_then(version);
        match version(toolkit).zip(runs) {
            Some((kit, runs)) if kit.0 > runs.0 => {
                ", for a newer driver than this one: what it builds does not run on these GPUs"
            }
            Some((kit, runs)) if kit > runs => {
                ", newer than this driver runs: build on that GPU with `nvcc -arch=native`, as PTX is refused"
            }
            _ => "",
        }
    }

    /// The machine in a few words, of what seldom changes.
    pub fn brief(&self) -> String {
        let mut out = Vec::new();
        out.extend(self.cores.map(|n| format!("{n} cores")));
        out.extend(self.memory_kb.map(|kb| format!("{} memory", gb(kb))));
        out.extend(self.kinds());
        match self.gpu {
            GpuState::NoTool => out.push("an NVIDIA GPU without nvidia-smi".into()),
            GpuState::Fails => out.push("GPU unknown (nvidia-smi fails)".into()),
            GpuState::None => out.push("no NVIDIA GPU".into()),
            GpuState::Works | GpuState::Unknown => {}
        }
        out.join(", ")
    }

    /// For a person or a model. `age` is how many seconds ago it was read.
    pub fn lines(&self, age: i64, cluster: bool) -> Vec<String> {
        let unknown = || "unknown".to_string();
        let number = |n: Option<u64>| n.map_or_else(unknown, |n| n.to_string());
        let old = |most: i64| if age > most { " then" } else { "" };
        let mut out = vec![format!(
            "{}{}, {} {}",
            self.computer,
            if cluster {
                " (login node; its hardware is not the cluster's)"
            } else {
                ""
            },
            self.system.clone().unwrap_or_else(unknown),
            self.arch.clone().unwrap_or_else(unknown),
        )];
        let limited = self.usable.filter(|n| Some(*n) != self.threads);
        out.push(format!(
            "CPU {}: {} cores, {} threads{}, load {}{}",
            self.cpu.clone().unwrap_or_else(unknown),
            number(self.cores),
            number(self.threads),
            limited.map_or(String::new(), |n| format!(", {n} of them yours")),
            self.load.map_or_else(unknown, |l| l.to_string()),
            old(LOAD),
        ));
        out.push(format!(
            "memory {}{}, available {}{}",
            self.memory_kb.map_or_else(unknown, gb),
            (self.memory_limit_kb).map_or(String::new(), |kb| format!(", {} of it yours", gb(kb))),
            self.memory_free_kb.map_or_else(unknown, gb),
            old(LOAD),
        ));
        let detail = self.gpu_detail.as_deref().unwrap_or("no reason given");
        out.push(match self.gpu {
            GpuState::Works => {
                let kinds = self.kinds();
                // Its name where another kind begins.
                let mut last = self.cards.first().filter(|_| kinds.len() < 2);
                let used = self.cards.iter().map(|c| {
                    let same = last.replace(c).is_some_and(|l| l.name == c.name);
                    let name = if same { "" } else { &c.name };
                    let colon = if same { "" } else { ": " };
                    format!("{name}{colon}{}", c.usage())
                });
                format!(
                    "GPU {}, driver {} (runs CUDA up to {}); {}{}",
                    kinds.join(", "),
                    self.driver.clone().unwrap_or_else(unknown),
                    self.driver_cuda.clone().unwrap_or_else(unknown),
                    used.collect::<Vec<_>>().join(" | "),
                    old(LOAD),
                )
            }
            GpuState::None => "no NVIDIA GPU".into(),
            GpuState::NoTool => "an NVIDIA GPU, but no nvidia-smi there".into(),
            GpuState::Fails => format!("GPU unknown, nvidia-smi fails: {detail}"),
            GpuState::Unknown => "GPU unknown".into(),
        });
        match &self.tools {
            None => out.push("its programs are unknown".into()),
            Some(tools) => {
                out.push(match tools.get("nvcc") {
                    Some(v) => {
                        let v = v.clone().unwrap_or_else(unknown);
                        format!("CUDA toolkit {v}{}", self.too_new(&v))
                    }
                    None => "no CUDA toolkit found".into(),
                });
                let tools = tools.iter().filter(|(name, _)| *name != "nvcc");
                let tools = tools.map(|(name, v)| match v {
                    Some(v) => format!("{name} {v}"),
                    None => name.clone(),
                });
                out.push(format!("has {}", tools.collect::<Vec<_>>().join(", ")));
            }
        }
        for room in &self.rooms {
            out.push(match room.state.as_str() {
                "uncreatable" => format!("{} is not there and cannot be made", room.what),
                "missing" if room.what == "root" => format!(
                    "root is not there yet (the first run makes it): {} of {} free{}",
                    room.free_kb.map_or_else(unknown, gb),
                    room.total_kb.map_or_else(unknown, gb),
                    old(STORAGE),
                ),
                "missing" => format!("{} is not there", room.what),
                "no_answer" => format!("{} does not answer", room.what),
                state => format!(
                    "{}: {} of {} free{}{}",
                    room.what,
                    room.free_kb.map_or_else(unknown, gb),
                    room.total_kb.map_or_else(unknown, gb),
                    if state == "read_only" {
                        ", not writable"
                    } else {
                        ""
                    },
                    old(STORAGE),
                ),
            });
        }
        if !self.sets.is_empty() {
            let all = self.sets.iter().map(|s| match (&s.version, s.readable) {
                (_, false) => format!("{} cannot be read", s.name),
                (None, _) if s.nameless => format!("{}: its VERSION names none", s.name),
                (Some(v), _) => format!("{} says it is version {v}", s.name),
                (None, _) => format!("{} is there, version not checked", s.name),
            });
            let all = all.collect::<Vec<_>>().join("; ");
            out.push(format!("datasets{}: {all}", old(STORAGE)));
        }
        out.extend(self.partitions.iter().map(|p| p.line(old(LOAD))));
        let gpus = self.nodes.iter().filter(|g| g.total > 0);
        out.extend(gpus.map(|g| format!("{}{}", g.line(), old(LOAD))));
        let off = self.off();
        if !off.is_empty() {
            out.push(format!("out of service{}: {}", old(LOAD), off.join("; ")));
        }
        out.extend(
            self.nodes_error
                .as_ref()
                .map(|why| format!("partitions unknown: sinfo: {why}")),
        );
        let accounts = self.accounts.iter().take(10).map(|a| {
            let only = a.partition.as_ref().map(|p| format!(" on {p}"));
            let qos = (!a.qos.is_empty()).then(|| format!(" (QoS {})", a.qos.join(", ")));
            format!(
                "{}{}{}",
                a.name,
                only.unwrap_or_default(),
                qos.unwrap_or_default()
            )
        });
        let accounts: Vec<_> = accounts.collect();
        if !accounts.is_empty() {
            out.push(format!("accounts: {}", accounts.join("; ")));
        }
        out.extend(
            self.incomplete
                .as_ref()
                .map(|why| format!("not all was read: {why}")),
        );
        out
    }
}

pub fn ago(secs: i64) -> String {
    match secs {
        ..=1 => "now".into(),
        _ => format!("{} ago", span(secs)),
    }
}

pub(crate) fn gb(kb: u64) -> String {
    let gb = kb as f64 / f64::from(1 << 20);
    if gb >= 10_240.0 {
        format!("{:.0} TB", gb / 1024.0)
    } else if gb >= 10.0 {
        format!("{gb:.0} GB")
    } else {
        format!("{gb:.1} GB")
    }
}

/// Which parts of a reading still say what is there now.
#[derive(Debug, Serialize)]
pub struct Fresh {
    pub hardware: bool,
    pub software: bool,
    pub storage: bool,
    pub load: bool,
}

pub fn fresh(age: i64) -> Fresh {
    Fresh {
        hardware: age < HARDWARE,
        software: age < SOFTWARE,
        storage: age < STORAGE,
        load: age < LOAD,
    }
}

fn key(name: &str, m: &Machine) -> String {
    let or = |t: &Option<String>| t.clone().unwrap_or_default();
    let (data, scratch, setup) = (or(&m.data), or(&m.scratch), or(&m.setup));
    let (host, sets) = (m.host(name), sets(m));
    cache::name(
        SCHEMA,
        &[
            name,
            host,
            &or(&m.tailscale),
            &m.root,
            &data,
            &scratch,
            &setup,
            &sets,
        ],
    )
}

/// `SET@VERSION PATH`, one a line.
fn sets(m: &Machine) -> String {
    let line = |name: &String| Some(format!("{name} {}\n", m.dataset(name)?));
    m.datasets.keys().filter_map(line).collect()
}

/// What is kept of a machine, however old. Nothing connects.
pub fn kept(store: &Store, name: &str, machine: &Machine) -> Option<Reading<Facts>> {
    cache::peek(store, &key(name, machine))
}

pub(super) const HARDWARE_PROBE: &str = include_str!("hardware.sh");
pub(super) const RESERVE: &str = include_str!("reserve.sh");

/// Use the same cgroup and GPU evidence as an SSH machine, without a
/// connection, shell startup files or a GPU probe for CPU-only requests.
pub async fn local(store: &Store, gpu: bool, now: bool) -> Result<Reading<Facts>> {
    use crate::process::{self, Spec};
    let key = if gpu { "local-gpu" } else { "local-cpu" };
    cache::shared(
        store,
        key,
        now,
        |_, age| age < LOAD,
        async |_| {
            let probe = if gpu {
                "hardware\n{ graphics; reservations; } | judge"
            } else {
                "hardware"
            };
            let (code, out, _) = process::capture(Spec {
                program: "bash".into(),
                args: vec!["--noprofile".into(), "--norc".into()],
                env: process::helper_env(&[]),
                merged: false,
                cwd: "/".into(),
                stdin: format!("{HARDWARE_PROBE}{RESERVE}{probe}\n").into_bytes(),
                hold_stdin: false,
                timeout: Duration::from_secs(18),
            })
            .await?;
            if code != 0 {
                return Err(Failure::new(
                    FailureKind::CommandFailed,
                    "local hardware check failed",
                ));
            }
            Ok(Facts::read(&out))
        },
    )
    .await
}

/// What a machine has, from a connection of the last minute or a new one. `now` asks
/// anew. Sessions that ask at once share one connection.
pub async fn probe(
    store: &Store,
    name: &str,
    machine: &Machine,
    now: bool,
) -> Result<Reading<Facts>> {
    let link = Link::new(store, name, machine);
    let usable = |f: &Facts, age| age < LOAD && f.incomplete.is_none();
    cache::shared(
        store,
        &key(name, machine),
        now,
        usable,
        async |old: Option<Facts>| {
            let new = ask(&link).await?;
            match &new.incomplete {
                // The whole answer of before says more, with its age.
                Some(why) if old.is_some_and(|f| f.incomplete.is_none()) => {
                    Err(Failure::new(FailureKind::TransportError, why.clone()))
                }
                _ => Ok(new),
            }
        },
    )
    .await
}

async fn ask(link: &Link<'_>) -> Result<Facts> {
    let m = link.machine;
    let sets = sets(m);
    let vars = [
        ("DO", "look"),
        ("PROJECT", "-"),
        ("ID", "-"),
        ("SLURM", m.scheduler.map_or("", |_| "1")),
        ("DATA", m.data.as_deref().unwrap_or_default()),
        ("SCRATCH", m.scratch.as_deref().unwrap_or_default()),
        ("SETS", &sets),
    ];
    let (mut computer, mut end, mut sinfo) = (String::new(), None, None);
    let mut said = |line: &str| match line.split_once(' ') {
        Some(("here", name)) => computer = name.into(),
        Some(("sinfo", code)) => sinfo = code.parse().ok(),
        _ => end = Some(word(line)),
    };
    let (contact, parts) = link
        .parts(&vars, &["facts", "nodes"], PATIENCE, &mut said)
        .await?;
    let mut facts = Facts::read(parts.get("facts").map_or("", String::as_str));
    let nodes = parts.get("nodes").map_or("", String::as_str);
    match sinfo.map(|code| slurm::sinfo(code, nodes)) {
        Some(Ok(nodes)) => {
            (facts.nodes, facts.partitions, facts.off) = (nodes.gpus, nodes.partitions, nodes.off);
            facts.room = nodes.room;
        }
        Some(Err(why)) => facts.nodes_error = Some(why),
        None => {}
    }
    facts.computer = scrub::plain(&computer).into_owned();
    match settled(contact, end) {
        Ok(_) => Ok(facts),
        // Broken off on the way: what came is still true.
        Err(e) if !facts.computer.is_empty() && facts.arch.is_some() => {
            facts.incomplete = Some(e.message);
            Ok(facts)
        }
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_machine_does_not_say_stays_unknown() {
        let text = "arch~x86_64\ncpu~\ncores~0\nthreads~8\ngpus~works~\n\
            gpu~G1, NVIDIA A100, 40960, 1024, 7, 550.1\ngpu~G2, NVIDIA A100, 40960, 0, [N/A], 550.1\n\
            gpu~G3, RTX 6000, [N/A], 0, 0, 550.1\ngpu~G4, RTX 6000, [N/A], 22528, 0, 550.1\n\
            cuda~12.4\ntool~python3~3.12.1\n\
            set~a@1~readable~v1\nset~b@2~readable~\nset~c@3~missing~\nset~d@4~nameless~\n\
            room~data~missing~~\nroom~root~writable~2097152~20971520\n\
            account~lab~~normal,long\nnew~1~2~3\n\
            left~G1~39000~0\nleft~G2~40000~1\nleft~G3~~1\nleft~G4~~";
        let f = Facts::read(&text.replace('~', "\u{1f}"));
        assert_eq!(
            (f.cores, &f.cpu, f.memory_kb, f.load),
            (None, &None, None, None)
        );
        assert_eq!(
            f.kinds(),
            ["2 x NVIDIA A100 (40 GB)", "2 x RTX 6000 (memory unknown)"]
        );
        assert_eq!((f.cards[1].busy_percent, f.cards[3].free), (None, None));
        let right: Vec<_> = f.sets.iter().map(Set::right).collect();
        assert_eq!(right, [Some(true), None, None, None]);
        let left: Vec<_> = f.cards.iter().map(|c| (c.free, c.left_mb)).collect();
        assert_eq!(
            left[..3],
            [
                (Some(false), Some(39_000)),
                (Some(true), Some(40_000)),
                (Some(true), None)
            ]
        );
        // The script did not come to what is left: nothing is free then.
        let cut = "gpus~works~\ngpu~G1, NVIDIA A100, 40960, 0, 7, 550.1, 40000\ndivided~G1";
        let card = &Facts::read(&cut.replace('~', "\u{1f}")).cards[0];
        assert_eq!((card.free, card.left_mb, card.divided), (None, None, true));
        assert!(holds(24_564 << 10, 24) && !holds(24_564 << 10, 26));
        let now = f.lines(0, false).join("\n");
        for part in [
            "CPU unknown: unknown cores, 8 threads, load unknown",
            "memory unknown, available unknown",
            "driver 550.1 (runs CUDA up to 12.4); NVIDIA A100: in use, 1.0 GB used, 38 GB can be reserved, 7% busy | free, 0.0 GB used | RTX 6000: free, 0.0 GB used, 0% busy | use unknown, 22 GB used, 0% busy",
            "no CUDA toolkit found",
            "data is not there",
            "datasets: a@1 says it is version v1; b@2 is there, version not checked; c@3 cannot be read; d@4: its VERSION names none",
            "root: 2.0 GB of 20 GB free",
            "accounts: lab (QoS normal, long)",
        ] {
            assert!(now.contains(part), "{part}\n{now}");
        }
        let later = f.lines(3600, true).join("\n");
        assert!(
            later.contains("load unknown then") && later.contains("login node"),
            "{later}"
        );
        assert!(later.contains("root: 2.0 GB of 20 GB free then"), "{later}");
        let rows = "gpu~up~mixed~2/2/0/4~64000~0~gpu:a100:4~gpu:a100:1~1-00:00:00~n~";
        let rows = format!("{rows}\n{}", rows.replace("gpu~up~mixed", "old~up~down*"));
        let idle = "~up~idle~0/8/0/8~32000~0~(null)~~UNLIMITED~m~";
        let both = format!(
            "{rows}\ncpu{idle}\nmore{idle}\n{}",
            rows.lines().next().unwrap().replace("gpu~up", "all~up")
        );
        let room = slurm::nodes(&both.replace('~', "\u{1f}")).room;
        assert_eq!(room.cpus, Some((10, 12)), "a node in two partitions is one");
        assert_eq!(
            (room.memory_mb, room.gpus),
            (None, Some((3, 4))),
            "no memory given to a job that runs: it is not shared out"
        );
        let told = |from: &str, to: &str| {
            slurm::nodes(&both.replace(from, to).replace('~', "\u{1f}")).room
        };
        let given = told("64000~0", "64000~16000");
        assert_eq!(given.memory_mb, Some((80_000, 96_000)));
        assert_eq!(told("gpu:a100:1", "N/A").gpus, None);
        let silent = told("0/8/0/8", "N/A");
        assert_eq!((silent.cpus, silent.gpus), (None, room.gpus));
        for kept in ["~mixed-~", "~reserved~"] {
            let kept = told("~mixed~", kept);
            assert_eq!((kept.cpus, kept.gpus), (Some((8, 12)), Some((0, 4))));
        }
        let down = rows.lines().last().unwrap().replace('~', "\u{1f}");
        assert_eq!(slurm::nodes(&down).room, slurm::Room::default());
        let nodes = slurm::nodes(&rows.replace('~', "\u{1f}"));
        let cluster = Facts {
            nodes: nodes.gpus,
            partitions: nodes.partitions,
            off: nodes.off,
            ..Facts::default()
        };
        assert_eq!(
            cluster.gpus(),
            [("a100", 3)],
            "one card in two partitions is one"
        );
        let now = cluster.lines(3600, true).join("\n");
        for part in [
            "partition gpu: 2 of 4 CPUs idle then, 62 GB a node, limit 1-00:00:00",
            "gpu: 3 of 4 a100 GPUs free on 1 nodes, at most 3 on one, limit 1-00:00:00 then",
            "out of service then: n is down (old, 4 GPUs)",
        ] {
            assert!(now.contains(part), "{part}\n{now}");
        }
        let smi = Facts::read("gpus\u{1f}fails\u{1f}no driver");
        assert!(
            smi.lines(0, false)
                .join("\n")
                .contains("nvidia-smi fails: no driver")
        );
        assert!(
            Facts::default()
                .lines(0, false)
                .join("\n")
                .contains("GPU unknown")
        );
    }
}
