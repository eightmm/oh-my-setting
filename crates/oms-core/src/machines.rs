//! The computers the user registered, and what is known of them without asking
//! them: Tailscale's word, and how the last connection went. Nothing here connects.
use crate::{
    cache,
    config::{Config, Machine, Role, Scheduler, Submit},
    process::{self, Spec},
    quota,
    remote::facts,
    store::{Store, write_atomic},
    types::{Failure, FailureKind, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// Seconds that Tailscale's answer counts.
const FRESH: i64 = 30;
const MOST_DEVICES: usize = 10_000;

/// What may be expected of a machine now. `last` in [`View`] says since when.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// The last connection worked.
    Available,
    /// Nothing has connected yet.
    Registered,
    /// Tailscale does not see it.
    Offline,
    Unreachable,
    LoginRequired,
    Disabled,
    Expired,
    /// No longer in the configuration, although commands were started there.
    Archived,
    Unknown,
}

/// How the network sees it, which says nothing about a login there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum Net {
    /// This computer itself.
    Local,
    Online,
    Offline {
        since: String,
    },
    /// Its name belongs to another device now, the one with this identity.
    Replaced {
        id: String,
    },
    Unknown,
    NotConfigured,
    /// Tailscale is not here or does not answer.
    Unavailable,
}

/// How a connection went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    pub at: i64,
    pub state: State,
    /// What `ssh` said when it did not work.
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct View {
    pub name: String,
    pub state: State,
    pub network: Net,
    pub role: Role,
    pub scheduler: Option<Scheduler>,
    /// What OMS may submit there; none without it.
    pub submit: Option<Submit>,
    pub last: Option<Last>,
    pub until: Option<String>,
    pub notes: Option<String>,
    /// What this project does there.
    pub uses: Vec<String>,
    /// Its processors, memory and GPUs when it was last looked at; never looked at now.
    pub hardware: Option<String>,
    pub looked_at: Option<i64>,
}

/// `tailscale status --json`. Versions add and drop fields, so each may be missing.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    backend_state: String,
    #[serde(rename = "Self")]
    own: Option<Peer>,
    peer: Option<BTreeMap<String, Peer>>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Peer {
    #[serde(rename = "ID")]
    id: Option<String>,
    #[serde(rename = "DNSName")]
    dns_name: Option<String>,
    host_name: Option<String>,
    #[serde(rename = "OS")]
    os: Option<String>,
    #[serde(rename = "TailscaleIPs")]
    addresses: Option<Vec<String>>,
    online: Option<bool>,
    last_seen: Option<String>,
    #[serde(rename = "UserID")]
    user: Option<u64>,
    tags: Option<Vec<String>>,
    /// Someone else's, here only because a device of the user is shared with them.
    sharee_node: Option<bool>,
}

/// A device of the user's Tailscale network, as Tailscale tells it. What it does not
/// tell is `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// Stays the same when the device gets another name or address.
    pub id: Option<String>,
    pub dns_name: Option<String>,
    pub host_name: Option<String>,
    pub os: Option<String>,
    pub addresses: Vec<String>,
    pub online: Option<bool>,
    pub last_seen: Option<String>,
    /// This computer itself.
    pub local: bool,
    /// Shared with the user by someone else.
    pub foreign: bool,
}

impl Device {
    fn new(peer: Peer, me: Option<u64>, local: bool) -> Self {
        let text = |t: Option<String>| {
            let t: String = t?.chars().filter(|c| !c.is_control()).take(255).collect();
            let t = t.trim_end_matches('.').trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        let tagged = peer.tags.is_some_and(|t| !t.is_empty());
        Self {
            id: text(peer.id),
            dns_name: text(peer.dns_name),
            host_name: text(peer.host_name),
            os: text(peer.os),
            addresses: peer.addresses.unwrap_or_default(),
            online: peer.online,
            // It says year 1 when nobody told.
            last_seen: text(peer.last_seen).filter(|t| t.as_str() > "0002"),
            local,
            foreign: !tagged && me.is_some() && peer.user.is_some() && peer.user != me,
        }
    }
    /// The name to show, and to connect to where MagicDNS works.
    pub fn name(&self) -> &str {
        match (&self.dns_name, &self.host_name) {
            (Some(name), _) => name.split('.').next().unwrap_or(name),
            (None, Some(name)) => name,
            (None, None) => self.addresses.first().map_or("?", String::as_str),
        }
    }
    fn is(&self, wanted: &str) -> bool {
        let same = |name: &str| name.eq_ignore_ascii_case(wanted.trim_end_matches('.'));
        self.id.as_deref() == Some(wanted)
            || self.dns_name.as_deref().is_some_and(same)
            || same(self.name())
            || self.addresses.iter().any(|a| a == wanted)
    }
    fn net(&self) -> Net {
        match (self.local, self.online, &self.last_seen) {
            (true, ..) => Net::Local,
            (_, Some(true), _) => Net::Online,
            // Without a time it only says that nobody told.
            (_, Some(false), Some(since)) => Net::Offline {
                since: since.clone(),
            },
            _ => Net::Unknown,
        }
    }
}

/// What Tailscale says of the network, without the login link, the e-mail addresses
/// and the keys that its answer also holds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tailnet {
    /// `Running`, `Stopped`, `NeedsLogin`, ...
    pub backend: String,
    pub devices: Vec<Device>,
    /// Devices of other people, which only see one of the user's.
    pub others: usize,
}

impl Tailnet {
    fn new(answer: Answer) -> Self {
        // A computer with a tag belongs to no user, and then nobody can tell whose a
        // device is.
        let me = answer.own.as_ref();
        let me = me.filter(|p| p.tags.as_ref().is_none_or(Vec::is_empty));
        let me = me.and_then(|p| p.user);
        let own = answer.own.into_iter().map(|p| Device::new(p, me, true));
        let (theirs, peers): (Vec<_>, Vec<_>) = answer
            .peer
            .into_iter()
            .flat_map(BTreeMap::into_values)
            .partition(|p| p.sharee_node == Some(true));
        let peers = peers.into_iter().map(|p| Device::new(p, me, false));
        let mut devices: Vec<_> = own.chain(peers).take(MOST_DEVICES).collect();
        devices.sort_by(|a, b| (!a.local, a.name()).cmp(&(!b.local, b.name())));
        Self {
            backend: answer.backend_state,
            devices,
            others: theirs.len(),
        }
    }

    fn by_id(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id.as_deref() == Some(id))
    }

    /// The one device that goes by `wanted`, an identity, a name or an address.
    fn find(&self, wanted: &str) -> Option<&Device> {
        let mut found = self.devices.iter().filter(|d| d.is(wanted));
        found.next().filter(|_| found.next().is_none())
    }

    /// `known` is the identity that `wanted` had when it was first seen. A name that has
    /// gone over to another device does not stand for the machine any more.
    fn sees(&self, wanted: &str, known: Option<&str>) -> Net {
        if self.backend != "Running" {
            return Net::Unavailable;
        }
        let known = known.filter(|k| *k != wanted);
        match (self.find(wanted), known) {
            (Some(now), Some(known)) if now.id.as_deref().is_some_and(|id| id != known) => {
                Net::Replaced {
                    id: now.id.clone().unwrap_or_default(),
                }
            }
            (Some(now), _) => now.net(),
            // Renamed, or with another address.
            (None, Some(known)) => self.by_id(known).map_or(Net::Unknown, Device::net),
            (None, None) => Net::Unknown,
        }
    }
}

/// Asks the local Tailscale. Nothing is sent to any other device.
async fn tailnet() -> Result<Tailnet> {
    let (code, out, err) = process::capture(Spec {
        program: "tailscale".into(),
        args: ["status", "--json"].map(Into::into).into(),
        env: process::helper_env(&[]),
        merged: false,
        cwd: "/".into(),
        stdin: Vec::new(),
        hold_stdin: false,
        timeout: Duration::from_secs(5),
    })
    .await?;
    if code != 0 {
        let line = err.lines().next().unwrap_or("it does not answer");
        return Err(Failure::new(FailureKind::TransportError, line));
    }
    let answer: Answer = serde_json::from_str(&out)
        .map_err(|_| Failure::new(FailureKind::MalformedOutput, "unknown answer"))?;
    Ok(Tailnet::new(answer))
}

/// The network as Tailscale last told it, and why it tells nothing now. A failure is
/// kept no longer than an answer: this call is cheap, and a daemon comes back at once.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Heard {
    pub net: Option<Tailnet>,
    pub at: Option<i64>,
    pub error: Option<String>,
}

/// At most [`FRESH`] old, or asked `now`; every session shares it.
pub async fn network(store: &Store, now: bool) -> Result<Heard> {
    let fresh = |_: &Heard, age| age < FRESH;
    let reading = cache::shared(store, "tailnet", now, fresh, async |last| {
        Ok(match tailnet().await {
            Ok(net) => Heard {
                net: Some(net),
                at: Some(crate::now()),
                error: None,
            },
            Err(e) => Heard {
                error: Some(e.message),
                ..last.unwrap_or_default()
            },
        })
    });
    let heard = reading.await?.value;
    heard.ok_or_else(|| Failure::invalid("Tailscale was not asked"))
}

/// What it says now.
async fn current(store: &Store) -> Option<Tailnet> {
    let heard = network(store, false).await.ok()?;
    heard.net.filter(|_| heard.error.is_none())
}

/// Which device a machine's `tailscale` meant when it was first seen.
#[derive(Serialize, Deserialize)]
struct Met {
    wanted: String,
    id: String,
}

pub(crate) fn device(store: &Store, name: &str, wanted: &str) -> Option<String> {
    let text = std::fs::read(store.machines().join(format!("{name}.device"))).ok()?;
    let met: Met = serde_json::from_slice(&text).ok()?;
    (met.wanted == wanted).then_some(met.id)
}

/// How the network sees a machine. The first sight of its device is kept: from then on
/// another device with the same name is not taken for it. A new `tailscale` in the
/// configuration starts anew.
fn seen(store: &Store, name: &str, machine: &Machine, net: Option<&Tailnet>) -> Net {
    let Some(wanted) = &machine.tailscale else {
        return Net::NotConfigured;
    };
    let Some(net) = net else {
        return Net::Unavailable;
    };
    let known = device(store, name, wanted);
    if known.is_none()
        && net.backend == "Running"
        && let Some(id) = net.find(wanted).and_then(|d| d.id.clone())
        && let Ok(text) = serde_json::to_vec(&Met {
            wanted: wanted.clone(),
            id: id.clone(),
        })
    {
        let file = store.machines().join(format!("{name}.device"));
        // How connections to another device went says nothing about this one.
        let same = |old: Vec<u8>| serde_json::from_slice::<Met>(&old).is_ok_and(|m| m.id == id);
        if std::fs::read(&file).is_ok_and(|old| !same(old)) {
            let _ = std::fs::remove_file(store.machines().join(name));
        }
        let _ = write_atomic(&file, &text);
    }
    net.sees(wanted, known.as_deref())
}

/// A device and the registered machine it is.
#[derive(Debug, Serialize)]
pub struct Found<'a> {
    #[serde(flatten)]
    pub device: &'a Device,
    pub name: &'a str,
    pub machine: Option<&'a str>,
    /// A machine without `tailscale` whose `ssh` address is this device's.
    pub looks_like: Option<&'a str>,
}

/// Every device of the network beside the machine it is registered as. Nothing connects
/// to any of them, and nothing is registered.
pub async fn discovered<'a>(store: &Store, cfg: &'a Config, net: &'a Tailnet) -> Vec<Found<'a>> {
    let mut all: Vec<_> = net
        .devices
        .iter()
        .map(|device| Found {
            device,
            name: device.name(),
            machine: None,
            looks_like: None,
        })
        .collect();
    for (name, machine) in &cfg.machines {
        let (known, sure) = match &machine.tailscale {
            Some(wanted) => {
                let known = device(store, name, wanted);
                (
                    known.map_or_else(|| net.find(wanted), |id| net.by_id(&id)),
                    true,
                )
            }
            None => {
                let address = ssh_address(machine.host(name)).await;
                (address.and_then(|a| net.find(&a)), false)
            }
        };
        for found in all.iter_mut().filter(|f| Some(f.device) == known) {
            *(if sure {
                &mut found.machine
            } else {
                &mut found.looks_like
            }) = Some(name);
        }
    }
    all
}

/// The host name that the user's `ssh` settings give; `ssh -G` only reads them.
async fn ssh_address(host: &str) -> Option<String> {
    let (code, out, _) = process::capture(Spec {
        program: "ssh".into(),
        args: ["-G", "--", host].map(Into::into).into(),
        env: process::helper_env(&[]),
        merged: false,
        cwd: "/".into(),
        stdin: Vec::new(),
        hold_stdin: false,
        timeout: Duration::from_secs(5),
    })
    .await
    .ok()?;
    let name = out.lines().find_map(|l| l.strip_prefix("hostname "))?;
    (code == 0).then(|| name.trim().to_string())
}

/// Refuses a machine whose name went to another device, in Tailscale or for `ssh`. When
/// Tailscale says nothing, `ssh` and the host key decide alone, as without it.
pub async fn same_device(store: &Store, name: &str, machine: &Machine) -> Result<()> {
    let Some(wanted) = &machine.tailscale else {
        return Ok(());
    };
    let Some(net) = current(store).await.filter(|n| n.backend == "Running") else {
        return Ok(());
    };
    let other = match seen(store, name, machine, Some(&net)) {
        Net::Replaced { id } => Some(id),
        _ => match device(store, name, wanted) {
            // The device is known by its id, and `ssh` still goes by a name or address.
            Some(known) => {
                let address = ssh_address(machine.host(name)).await;
                let there = address.and_then(|a| net.find(&a)?.id.clone());
                there.filter(|id| *id != known)
            }
            None => None,
        },
    };
    match other {
        Some(id) => Err(Failure::invalid(format!(
            "{name}: another device has its name in Tailscale now; if you mean that one, \
             set tailscale = \"{id}\" in the configuration"
        ))),
        None => Ok(()),
    }
}

/// Why nothing new is started on a machine, by its own entry.
pub fn closed(machine: &Machine) -> Option<(State, String)> {
    if !machine.enabled {
        let why = "switched off in the configuration (enabled = false)";
        return Some((State::Disabled, why.into()));
    }
    machine.expired(crate::now()).then(|| {
        let day = machine.until.as_deref().unwrap_or_default();
        (State::Expired, format!("its use ended on {day}"))
    })
}

/// Said of a machine that the project's own file denies.
pub const BARRED: &str = "this project's machine policy keeps its code off this machine";

/// The machines that a dataset is registered for.
pub fn holders(cfg: &Config, data: &str) -> Vec<String> {
    let all = cfg.machines.iter();
    let all = all.filter(|(_, m)| m.datasets.contains_key(data));
    all.map(|(name, _)| name.clone()).collect()
}

/// The versions that a machine has of the same dataset.
pub fn versions(machine: &Machine, data: &str) -> Vec<String> {
    let set = |name: &str| name.split_once('@').map(|(set, _)| set.to_string());
    let all = machine.datasets.keys().filter(|n| set(n) == set(data));
    all.cloned().collect()
}

/// Whether work may go to a machine: registered, not switched off, not over, and
/// not barred by the project. `barred` is what the project's own file says.
pub fn allowed<'a>(cfg: &'a Config, name: &str, barred: bool) -> Result<&'a Machine> {
    let machine = known(cfg, name)?;
    let no = |why: &str| Err(Failure::invalid(format!("{name}: {why}")));
    if let Some((_, why)) = closed(machine) {
        return no(&why);
    }
    if barred {
        return no(BARRED);
    }
    Ok(machine)
}

pub fn known<'a>(cfg: &'a Config, name: &str) -> Result<&'a Machine> {
    cfg.machines.get(name).ok_or_else(|| {
        let all: Vec<_> = cfg.machines.keys().map(String::as_str).collect();
        Failure::invalid(match all.is_empty() {
            true => format!("no machine `{name}`: [machines] in the configuration is empty"),
            false => format!("no machine `{name}`; there are {}", all.join(", ")),
        })
    })
}

/// Keeps how a connection went, for everybody who shows the machine.
pub fn met(store: &Store, name: &str, state: State, detail: Option<String>) {
    let last = Last {
        at: crate::now(),
        state,
        detail,
    };
    // Only a display depends on it.
    if let Ok(text) = serde_json::to_vec(&last) {
        let _ = write_atomic(&store.machines().join(name), &text);
    }
}

fn last(store: &Store, name: &str) -> Option<Last> {
    serde_json::from_slice(&std::fs::read(store.machines().join(name)).ok()?).ok()
}

/// Not in Tailscale since the last connection, which may have gone another way.
fn away(net: &Net, last: Option<&Last>) -> bool {
    let Net::Offline { since } = net else {
        return false;
    };
    let worked = last.filter(|l| l.state == State::Available);
    worked.is_none_or(|l| quota::epoch(since).is_none_or(|gone| l.at <= gone))
}

/// The registered machines, those of `project` first. `started` names the
/// machines of earlier commands.
pub async fn list(
    store: &Store,
    cfg: &Config,
    project: Option<&str>,
    started: &BTreeSet<String>,
) -> Vec<View> {
    let net = match cfg.machines.values().any(|m| m.tailscale.is_some()) {
        true => current(store).await,
        false => None,
    };
    let uses = project.and_then(|p| cfg.projects.get(p));
    let mut all: Vec<_> = cfg
        .machines
        .iter()
        .map(|(name, machine)| {
            let network = seen(store, name, machine, net.as_ref());
            let last = last(store, name);
            let state = if let Some((state, _)) = closed(machine) {
                state
            } else if away(&network, last.as_ref()) {
                State::Offline
            } else if matches!(network, Net::Replaced { .. }) {
                State::Unknown
            } else {
                last.as_ref().map_or(State::Registered, |l| l.state)
            };
            let kept = facts::kept(store, name, machine);
            let here = uses.iter().flat_map(|u| u.iter());
            let here = here
                .filter(|(_, m)| *m == name)
                .map(|(what, _)| what.clone());
            View {
                name: name.clone(),
                state,
                network,
                role: machine.role,
                scheduler: machine.scheduler,
                submit: machine.submit.clone(),
                last,
                until: machine.until.clone(),
                notes: machine.notes.clone(),
                uses: here.collect(),
                looked_at: kept.as_ref().map(|k| k.observed_at).filter(|at| *at > 0),
                hardware: kept.and_then(|k| k.value).map(|f| {
                    let login = machine.scheduler.map_or("", |_| " on its login node");
                    f.brief() + login
                }),
            }
        })
        .collect();
    all.extend(
        started
            .iter()
            .filter(|n| !cfg.machines.contains_key(*n))
            .map(|name| View {
                name: name.clone(),
                state: State::Archived,
                network: Net::NotConfigured,
                role: Role::default(),
                scheduler: None,
                submit: None,
                last: last(store, name),
                until: None,
                notes: None,
                uses: Vec::new(),
                hardware: None,
                looked_at: None,
            }),
    );
    all.sort_by_key(|v| v.uses.is_empty());
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_is_read_for_what_it_says_and_no_more() {
        let text = r#"{"BackendState":"Running","AuthURL":"https://login.example.invalid/x",
            "Self":{"DNSName":"desk.tail.example.","TailscaleIPs":["100.64.0.1"],"Online":true},
            "Peer":{
              "a":{"DNSName":"lab.tail.example.","TailscaleIPs":["100.64.0.2"],"Online":true},
              "b":{"DNSName":"gone.tail.example.","Online":false,"LastSeen":"2026-01-02T00:00:00Z"},
              "c":{"DNSName":"mute.tail.example.","Online":false,"LastSeen":"0001-01-01T00:00:00Z"},
              "d":{"DNSName":"twin.one.example.","Online":true},
              "e":{"DNSName":"twin.two.example.","Online":true}}}"#;
        let mut net = Tailnet::new(serde_json::from_str(text).unwrap());
        assert_eq!(net.sees("desk", None), Net::Local);
        assert_eq!(net.sees("LAB.tail.example", None), Net::Online);
        assert_eq!(net.sees("100.64.0.2", None), Net::Online);
        let since = "2026-01-02T00:00:00Z".to_string();
        assert_eq!(net.sees("gone", None), Net::Offline { since });
        for unsure in ["mute", "twin", "other"] {
            assert_eq!(net.sees(unsure, None), Net::Unknown, "{unsure}");
        }
        assert_eq!(net.sees("twin.two.example", None), Net::Online);
        assert!(
            !serde_json::to_string(&net)
                .unwrap()
                .contains("login.example")
        );
        net.backend = "Stopped".into();
        assert_eq!(net.sees("lab", None), Net::Unavailable);
        // As it answers before the first login.
        let out = r#"{"BackendState":"NeedsLogin","Self":{"DNSName":"","TailscaleIPs":null},"Peer":null}"#;
        let net = Tailnet::new(serde_json::from_str(out).unwrap());
        assert_eq!(net.sees("lab", None), Net::Unavailable);
    }
}
