//! The computers the user registered, and what is known of them without asking
//! them: Tailscale's word, and how the last connection went. Only explicit `ping`
//! sends packets to a peer; it does not open an SSH connection.
use crate::{
    cache, cluster,
    config::{Config, Machine, NetworkPolicy, Project, Role, Scheduler, Submit, Tailscale},
    process::{self, Spec},
    quota,
    remote::{self, Progress, Record, Submitted, facts},
    scrub, slurm,
    store::{Store, write_atomic},
    types::{Failure, FailureKind, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    path::{Path, PathBuf},
    time::Duration,
};

/// Seconds before a device's key ends in which its machine says so.
const KEY_ENDS: i64 = 7 * 24 * 3600;
/// Seconds that Tailscale's answer counts.
const FRESH: i64 = 30;
const MOST_DEVICES: usize = 10_000;
/// Characters of a machine's or a job's line, and of the hardware in it.
const LINE: usize = 400;
const FACTS: usize = 160;
/// And of why Tailscale says nothing.
const WHY: usize = 200;
/// Machines and jobs that [`text`] has lines for.
const MACHINES: usize = 12;
const WORKS: usize = 10;
/// Lines of one machine's detail.
const DETAIL: usize = 40;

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
    /// Tailscale is not here, does not answer or is not connected.
    Unavailable {
        why: String,
    },
}

/// How a connection went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    pub at: i64,
    pub state: State,
    /// What `ssh` said when it did not work.
    pub detail: Option<String>,
    /// The first try in vain after the last one that worked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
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
    /// That its key in Tailscale has expired or is about to, when it is known to.
    pub key_notice: Option<String>,
    pub until: Option<String>,
    pub notes: Option<String>,
    /// What this project does there.
    pub uses: Vec<String>,
    /// Its processors, memory and GPUs when it was last looked at; never looked at now.
    pub hardware: Option<String>,
    pub looked_at: Option<i64>,
    /// Where its datasets are.
    pub data: Option<String>,
    /// This project's code may not be sent there.
    pub barred: bool,
    /// All of the above in the words every reader gets.
    pub line: String,
}

/// `tailscale status --json`. Versions add and drop fields, so each may be missing.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Answer {
    backend_state: String,
    #[serde(rename = "TUN")]
    tun: Option<bool>,
    #[serde(rename = "Self")]
    own: Option<Peer>,
    peer: Option<BTreeMap<String, Peer>>,
    health: Option<Vec<serde::de::IgnoredAny>>,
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
    relay: Option<String>,
    cur_addr: Option<String>,
    last_handshake: Option<String>,
    rx_bytes: Option<u64>,
    tx_bytes: Option<u64>,
    key_expiry: Option<String>,
    expired: Option<bool>,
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
    /// Its relay's region, also while the path is direct.
    pub relay: Option<String>,
    /// The direct address in use. An idle device has none and may be online all the same.
    pub cur_addr: Option<String>,
    pub last_handshake: Option<String>,
    pub rx_bytes: Option<u64>,
    pub tx_bytes: Option<u64>,
    pub key_expiry: Option<String>,
    pub expired: Option<bool>,
    /// This computer itself.
    pub local: bool,
    /// Shared with the user by someone else.
    pub foreign: bool,
    /// Unknown ownership is not evidence of permission. Never reuse it from a cache.
    #[serde(skip)]
    owned: bool,
    /// Someone else's that no list shows. It can share a name and is never a machine.
    #[serde(skip)]
    hidden: bool,
}

impl Device {
    fn new(peer: Peer, me: Option<u64>, local: bool) -> Self {
        let text = |t: Option<String>| {
            let t: String = t?.chars().filter(|c| !c.is_control()).take(255).collect();
            let t = t.trim_end_matches('.').trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        // It says year 1 when nobody told.
        let time = |t| text(t).filter(|t| t.as_str() > "0002");
        let tagged = peer.tags.is_some_and(|t| !t.is_empty());
        Self {
            id: text(peer.id),
            dns_name: text(peer.dns_name),
            host_name: text(peer.host_name),
            os: text(peer.os),
            addresses: peer.addresses.unwrap_or_default(),
            online: peer.online,
            last_seen: time(peer.last_seen),
            relay: text(peer.relay),
            cur_addr: text(peer.cur_addr),
            last_handshake: time(peer.last_handshake),
            rx_bytes: peer.rx_bytes,
            tx_bytes: peer.tx_bytes,
            key_expiry: time(peer.key_expiry),
            expired: peer.expired,
            local,
            hidden: peer.sharee_node == Some(true),
            foreign: !tagged && me.is_some() && peer.user.is_some() && peer.user != me,
            owned: !tagged
                && peer.sharee_node != Some(true)
                && me.is_some_and(|id| id != 0 && Some(id) == peer.user),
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
    fn key_notice(&self, now: i64) -> Option<String> {
        let ends = self.key_expiry.as_deref().and_then(quota::epoch);
        let day = self.key_expiry.as_deref().unwrap_or_default();
        if self.expired == Some(true) || ends.is_some_and(|at| at <= now) {
            Some("its Tailscale key has expired".into())
        } else if ends.is_some_and(|at| at - now <= KEY_ENDS) {
            Some(format!("its Tailscale key expires {day}"))
        } else {
            None
        }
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
    /// How many troubles it tells of itself; their text may name anything.
    pub health: Option<usize>,
    /// Whether this computer's own connections go through it. One in userspace carries
    /// only those that are handed to it. Never reuse it from a cache.
    #[serde(skip)]
    tun: bool,
}

impl Tailnet {
    fn new(answer: Answer, for_ping: bool) -> Self {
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
            // A hidden peer can still make a name or address ambiguous.
            .partition(|p| !for_ping && p.sharee_node == Some(true));
        let peers = peers.into_iter().map(|p| Device::new(p, me, false));
        let mut devices: Vec<_> = own.chain(peers).take(MOST_DEVICES).collect();
        devices.sort_by(|a, b| (!a.local, a.name()).cmp(&(!b.local, b.name())));
        Self {
            backend: answer.backend_state,
            devices,
            others: theirs.len(),
            health: answer.health.map(|all| all.len()),
            tun: answer.tun == Some(true),
        }
    }

    /// Its connection, or why there is none.
    pub fn connected(&self) -> std::result::Result<(), String> {
        match self.backend.as_str() {
            "Running" => Ok(()),
            other => Err(format!("Tailscale is not connected: {other}")),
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

    /// The one device that the daemon itself dials for an address or a name. Like it, takes
    /// a name without a dot for one of this computer's own tailnet.
    fn dialed(&self, host: &str) -> Option<&Device> {
        let host = host.trim_end_matches('.');
        let own = self.devices.iter().find(|d| d.local);
        let own = own.and_then(|d| Some(d.dns_name.as_deref()?.split_once('.')?.1));
        let full = match own {
            Some(own) if !host.contains('.') => format!("{host}.{own}"),
            _ => host.into(),
        };
        let ip = host.parse::<IpAddr>().ok();
        let mut found = self.devices.iter().filter(|d| {
            let there = |a: &String| ip.is_some() && a.parse().ok() == ip;
            d.addresses.iter().any(there)
                || d.dns_name
                    .as_deref()
                    .is_some_and(|n| n.eq_ignore_ascii_case(&full))
        });
        found.next().filter(|_| found.next().is_none())
    }

    /// The device of a machine whose `tailscale` is `wanted`: once seen, only that one.
    fn meant(&self, wanted: &str, known: Option<&str>) -> Option<&Device> {
        known.map_or_else(|| self.find(wanted), |id| self.by_id(id))
    }

    /// `known` is the identity that `wanted` had when it was first seen. A name that has
    /// gone over to another device does not stand for the machine any more.
    fn sees(&self, wanted: &str, known: Option<&str>) -> Net {
        if let Err(why) = self.connected() {
            return Net::Unavailable { why };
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

/// How a failed question is told, wherever it was asked. The client can be wordy, and a
/// machine's line has more to say.
pub fn silent(why: &str) -> String {
    format!("Tailscale does not answer: {}", one_line(why, WHY))
}

/// What a daemon says of this computer alone.
pub async fn own_status(daemon: &Tailscale) -> Result<Tailnet> {
    Ok(Tailnet::new(daemon.status(false).await?, false))
}

/// The network as Tailscale last told it, and why it tells nothing now. A failure is
/// kept no longer than an answer: this call is cheap, and a daemon comes back at once.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Heard {
    pub net: Option<Tailnet>,
    pub at: Option<i64>,
    pub error: Option<String>,
}

/// A cached advertisement, not an SSH result or a grant. Never expose peer
/// addresses, device IDs, daemon errors, keys or unrelated peers to the web.
#[derive(Serialize)]
pub struct Advertisement<'a> {
    state: &'static str,
    os: Option<&'a str>,
    at: Option<i64>,
    stale: bool,
}

impl Heard {
    /// No daemon call, pin creation, or cache update, even on a miss.
    pub fn saved(store: &Store, cfg: &Config) -> Self {
        if cfg.machines.values().any(|m| m.tailscale.is_some())
            && let Some(read) = cache::peek::<Self>(store, &cfg.network.tailscale.key())
            && read.error.is_none()
        {
            return read.value.unwrap_or_default();
        }
        Self::default()
    }

    pub fn advertised(&self, store: &Store, name: &str, wanted: &str) -> Advertisement<'_> {
        let now = crate::now();
        let mut ad = Advertisement {
            state: "unknown",
            os: None,
            at: None,
            stale: true,
        };
        if self.error.is_some() {
            ad.state = "unavailable";
            return ad;
        }
        let (Some(net), Some(at)) = (&self.net, self.at.filter(|t| *t > 0 && *t <= now)) else {
            return ad;
        };
        ad.at = Some(at);
        ad.stale = now - at >= FRESH;
        let pin = device(store, name, wanted);
        let pin = pin.as_deref();
        let network = net.sees(wanted, pin);
        ad.state = match network {
            Net::Replaced { .. } => "replaced",
            Net::Unavailable { .. } => "unavailable",
            Net::Online => "online",
            Net::Local => "local",
            Net::Offline { .. } => "offline",
            _ => "unknown",
        };
        if !matches!(network, Net::Replaced { .. } | Net::Unavailable { .. }) {
            ad.os = net.meant(wanted, pin).and_then(|d| d.os.as_deref());
        }
        ad
    }
}

/// Only the owner policy reads profiles. Keep them out of Tailnet, including Debug and cache.
#[derive(Deserialize)]
struct WebAnswer {
    #[serde(flatten)]
    answer: Answer,
    #[serde(rename = "User", deserialize_with = "profiles")]
    users: BTreeMap<String, Profile>,
}

#[derive(Deserialize)]
struct Profile {
    #[serde(rename = "ID")]
    id: u64,
    #[serde(rename = "LoginName")]
    login: String,
}

/// A plain BTreeMap silently replaces duplicate keys. No ambiguous owner may get a shell.
fn profiles<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeMap<String, Profile>, D::Error> {
    struct Profiles;
    impl<'de> serde::de::Visitor<'de> for Profiles {
        type Value = BTreeMap<String, Profile>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique Tailscale user profiles")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut users = BTreeMap::new();
            while let Some((key, user)) = map.next_entry::<String, Profile>()? {
                if users.len() >= MOST_DEVICES
                    || user.id == 0
                    || key != user.id.to_string()
                    || users.insert(key, user).is_some()
                {
                    return Err(serde::de::Error::custom("invalid Tailscale user map"));
                }
            }
            Ok(users)
        }
    }
    d.deserialize_map(Profiles)
}

impl WebAnswer {
    fn owner(&self, now: i64) -> Option<String> {
        let own = self.answer.own.as_ref()?;
        if self.answer.backend_state != "Running"
            || own.online != Some(true)
            || own.tags.as_ref().is_some_and(|t| !t.is_empty())
            || own.sharee_node == Some(true)
            || own.expired == Some(true)
            || own.key_expiry.as_deref().is_some_and(|t| {
                t != "0001-01-01T00:00:00Z" && quota::epoch(t).is_none_or(|at| at <= now)
            })
        {
            return None;
        }
        let user = self.users.get(&own.user?.to_string())?;
        let login = &user.login;
        if login.is_empty()
            || login.len() > 255
            || !login.bytes().all(|b| b.is_ascii_graphic() && b != b',')
            || self
                .users
                .values()
                .any(|other| other.id != user.id && other.login.trim().eq_ignore_ascii_case(login))
        {
            return None;
        }
        Some(login.clone())
    }
}

async fn network_inner(
    store: &Store,
    daemon: &Tailscale,
    now: bool,
    want_owner: bool,
) -> Result<(Heard, Option<String>)> {
    let key = daemon.key();
    let fresh = |_: &Heard, age| age < FRESH;
    let mut owner = None;
    let reading = cache::shared(store, &key, now, fresh, async |last| {
        let answer = if want_owner {
            daemon.status::<WebAnswer>(true).await.map(|web| {
                owner = web.owner(crate::now());
                web.answer
            })
        } else {
            daemon.status(true).await
        };
        Ok(match answer {
            Ok(answer) => Heard {
                net: Some(Tailnet::new(answer, false)),
                at: Some(crate::now()),
                error: None,
            },
            Err(e) => Heard {
                error: Some(e.message),
                ..last.unwrap_or_default()
            },
        })
    })
    .await?;
    let heard = reading
        .value
        .ok_or_else(|| Failure::invalid("Tailscale was not asked"))?;
    Ok((heard, owner))
}

/// At most [`FRESH`] old, or asked `now`; every session shares it. Nothing is sent to any
/// other device.
pub async fn network(store: &Store, daemon: &Tailscale, now: bool) -> Result<Heard> {
    Ok(network_inner(store, daemon, now, false).await?.0)
}

/// Fresh network status together with this computer's own Tailscale login from the same
/// live daemon reply. The login is never cached and is `None` when no fresh reply was read.
pub async fn web_network(store: &Store, daemon: &Tailscale) -> Result<(Heard, Option<String>)> {
    network_inner(store, daemon, true, true).await
}

/// What it says now, or why it says nothing.
async fn current(store: &Store, daemon: &Tailscale) -> std::result::Result<Tailnet, String> {
    let heard = network(store, daemon, false).await;
    let heard = heard.map_err(|e| silent(&e.message))?;
    match (heard.net, heard.error) {
        (Some(net), None) => Ok(net),
        (_, why) => Err(silent(why.as_deref().unwrap_or("unknown"))),
    }
}

/// Pings of one [`ping`] at most, and seconds that each may wait.
const PINGS: u32 = 5;
const PING_WAIT: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    Pong,
    Timeout,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Direct,
    Derp,
    Unknown,
}

/// What `tailscale ping` saw. None of its text is kept, which holds addresses.
#[derive(Debug, Serialize)]
pub struct Pinged {
    pub device: String,
    /// What the control plane said, which the ping does not depend on.
    pub online: Option<bool>,
    pub result: Reply,
    /// The path of the last pong: a relayed one may become direct.
    pub path: Route,
    pub latency_ms: Option<u64>,
}

/// Every device it knows, asked anew, also those of other people: a hidden one can make a
/// name or address ambiguous too.
async fn whole(daemon: &Tailscale) -> std::result::Result<Tailnet, String> {
    let answer = daemon.status(true).await;
    let net = Tailnet::new(answer.map_err(|e| silent(&e.message))?, true);
    net.connected()?;
    match net.devices.len() < MOST_DEVICES {
        true => Ok(net),
        false => Err("Tailscale knows too many devices to tell one from another".into()),
    }
}

fn peer_addresses(device: &Device) -> impl Iterator<Item = IpAddr> {
    device
        .addresses
        .iter()
        .filter_map(|a| a.parse::<IpAddr>().ok())
        .filter(|ip| match ip {
            IpAddr::V4(v4) => matches!(v4.octets(), [100, 64..=127, ..]),
            IpAddr::V6(v6) => matches!(v6.segments(), [0xfd7a, 0x115c, 0xa1e0, ..]),
        })
}

/// An explicit inventory preview, never a grant. Use a full, fresh answer:
/// cached ownership is unknown, and a hidden peer may make a match ambiguous.
pub async fn inventory(store: &Store, cfg: &Config) -> Result<String> {
    let net = whole(&cfg.network.tailscale)
        .await
        .map_err(Failure::invalid)?;
    let normalize = |s: &str| {
        s.parse::<IpAddr>().map_or_else(
            |_| s.trim_end_matches('.').to_ascii_lowercase(),
            |ip| ip.to_string(),
        )
    };
    let keys = |d: &Device| {
        [Some(d.name()), d.dns_name.as_deref(), d.id.as_deref()]
            .into_iter()
            .flatten()
            .chain(d.addresses.iter().map(String::as_str))
            .map(normalize)
            .collect::<BTreeSet<_>>()
    };
    // One device may have the same host and DNS name. Count devices, not aliases.
    let mut counts = BTreeMap::new();
    for d in &net.devices {
        for key in keys(d) {
            *counts.entry(key).or_insert(0usize) += 1;
        }
    }
    // No ssh -G, DNS lookup, or implicit probe of an unregistered machine.
    let mut taken = BTreeSet::new();
    for (name, m) in &cfg.machines {
        taken.insert(normalize(name));
        taken.insert(normalize(m.host(name)));
        if let Some(wanted) = &m.tailscale {
            taken.insert(normalize(wanted));
            if let Some(id) = device(store, name, wanted) {
                taken.insert(normalize(&id));
            }
        }
    }
    let mut out = String::new();
    for d in &net.devices {
        if !d.owned
            || d.local
            || d.expired == Some(true)
            || d.key_expiry
                .as_deref()
                .and_then(quota::epoch)
                .is_some_and(|at| at <= crate::now())
        {
            continue;
        }
        let (Some(id), Some(ip)) = (&d.id, peer_addresses(d).find(IpAddr::is_ipv4)) else {
            continue;
        };
        let name = d.name().to_ascii_lowercase();
        if keys(d)
            .iter()
            .any(|k| taken.contains(k) || counts.get(k) != Some(&1))
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            || !crate::config::machine_name(&name)
        {
            continue;
        }
        // Both bare key and ID are restricted above; no untrusted text in comments.
        out += &format!(
            "[machines.{name}]\nhost = \"{ip}\"\ntailscale = \"{id}\"\nenabled = false\nnetwork_policy = \"tailscale_required\"\n\n"
        );
    }
    Ok(out)
}

/// Pings one device of the user's network, by the name that discovery shows. Nothing
/// is logged in to or changed.
pub async fn ping(daemon: &Tailscale, wanted: &str) -> Result<Pinged> {
    let net = whole(daemon).await.map_err(Failure::invalid)?;
    let wanted = wanted.trim_end_matches('.');
    let same = |name: &str| name.eq_ignore_ascii_case(wanted);
    let Some(device) = net.find(wanted).filter(|d| {
        !wanted.is_empty()
            && wanted.parse::<IpAddr>().is_err()
            && (same(d.name()) || d.dns_name.as_deref().is_some_and(same))
    }) else {
        return Err(Failure::invalid(
            "not the name of exactly one device; `oms machines --discover` lists them",
        ));
    };
    if device.local || !device.owned {
        return Err(Failure::invalid(
            "only another device of your own is pinged, not this computer or a shared one",
        ));
    }
    // `tailscale ping` can also reach subnet routes. Only pass a unique
    // peer address in Tailscale's own IPv4 or IPv6 range.
    let address = peer_addresses(device)
        .next()
        .ok_or_else(|| Failure::invalid("Tailscale gives no peer address for it"))?;
    if net
        .devices
        .iter()
        .filter(|d| d.addresses.iter().any(|a| a.parse() == Ok(address)))
        .count()
        != 1
    {
        return Err(Failure::invalid("ambiguous Tailscale address"));
    }
    let words = [
        "ping",
        &format!("--c={PINGS}"),
        &format!("--timeout={PING_WAIT}s"),
        &address.to_string(),
    ];
    // Each ping may wait, and a second passes between two.
    let limit = Duration::from_secs(u64::from(PINGS) * (PING_WAIT + 1) + 5);
    let answer = daemon.ask(&words, limit).await;
    let (result, path, latency_ms) = match answer {
        // It ends with a failure where no direct path came about, although it answered.
        Ok((_, out, _)) => pongs(&out, address),
        Err(e) if e.kind == FailureKind::Timeout => (Reply::Timeout, Route::Unknown, None),
        Err(_) => (Reply::Error, Route::Unknown, None),
    };
    Ok(Pinged {
        device: device.name().to_string(),
        online: device.online,
        result,
        path,
        latency_ms,
    })
}

/// Reads `pong from NAME (ADDRESS) via PATH in TIME`; the last pong counts.
fn pongs(out: &str, address: IpAddr) -> (Reply, Route, Option<u64>) {
    let last = out.lines().rev().find(|line| {
        line.strip_prefix("pong from ")
            .and_then(|s| s.split_once(" via "))
            .and_then(|(source, _)| source.strip_suffix(')')?.rsplit_once(" ("))
            .is_some_and(|(_, ip)| ip.parse() == Ok(address))
    });
    let Some(line) = last else {
        let silent = out
            .lines()
            .any(|l| l.starts_with("ping ") && l.ends_with(" timed out"));
        let result = if silent { Reply::Timeout } else { Reply::Error };
        return (result, Route::Unknown, None);
    };
    let Some((via, time)) = line
        .split_once(" via ")
        .and_then(|(_, rest)| rest.rsplit_once(" in "))
    else {
        return (Reply::Pong, Route::Unknown, None);
    };
    let path = if via.starts_with("DERP(") {
        Route::Derp
    } else if via.parse::<SocketAddr>().is_ok() {
        Route::Direct
    } else {
        Route::Unknown
    };
    // Go writes whole milliseconds as `34ms`, `1.234s` or `0s`.
    let ms = match time.strip_suffix("ms") {
        Some(ms) => ms.parse().ok(),
        None => time
            .strip_suffix('s')
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|s| (0.0..60.0).contains(s))
            .map(|s| (s * 1000.0).round() as u64),
    };
    (Reply::Pong, path, ms)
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
fn seen(
    store: &Store,
    name: &str,
    machine: &Machine,
    net: std::result::Result<&Tailnet, &String>,
) -> Net {
    let Some(wanted) = &machine.tailscale else {
        return Net::NotConfigured;
    };
    let net = match net {
        Ok(net) => net,
        Err(why) => return Net::Unavailable { why: why.clone() },
    };
    let known = device(store, name, wanted);
    if known.is_none()
        && net.backend == "Running"
        && let Some(id) = net
            .find(wanted)
            .filter(|d| !d.hidden)
            .and_then(|d| d.id.clone())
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
                (net.meant(wanted, known.as_deref()), true)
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

/// What the user's `ssh` settings give for a host; `ssh -G` only reads them.
async fn ssh_settings(host: &str) -> Option<String> {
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
    (code == 0).then_some(out)
}

fn setting<'a>(all: &'a str, name: &str) -> Option<&'a str> {
    let mut all = all.lines().filter_map(|l| l.split_once(' '));
    let (_, value) = all.find(|(key, _)| *key == name)?;
    Some(value.trim()).filter(|v| *v != "none")
}

/// The host name that they give.
async fn ssh_address(host: &str) -> Option<String> {
    setting(&ssh_settings(host).await?, "hostname").map(Into::into)
}

/// Where this computer connects for a host name: Tailscale knows nothing of `/etc/hosts` or
/// of another name server.
async fn resolved(host: &str) -> std::result::Result<Vec<String>, String> {
    let name = (host.to_string(), 0);
    let ask = tokio::task::spawn_blocking(move || name.to_socket_addrs());
    let answer = tokio::time::timeout(Duration::from_secs(5), ask).await;
    let all = answer.ok().and_then(|a| a.ok()?.ok()).into_iter().flatten();
    let all: Vec<_> = all.map(|a| a.ip().to_canonical().to_string()).collect();
    match all.is_empty() {
        true => Err(format!("`ssh` goes to {host}, which has no address here")),
        false => Ok(all),
    }
}

/// Refuses a machine whose name went to another device, in Tailscale or for `ssh`. When
/// Tailscale says nothing, `ssh` and the host key decide alone, as without it.
pub async fn same_device(store: &Store, name: &str, machine: &Machine) -> Result<()> {
    let Some(wanted) = &machine.tailscale else {
        return Ok(());
    };
    let net = current(store, &machine.daemon).await;
    let Some(net) = net.ok().filter(|n| n.connected().is_ok()) else {
        return Ok(());
    };
    let other = match seen(store, name, machine, Ok(&net)) {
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

/// Refuses what is new for a machine with `tailscale_required`, unless Tailscale, asked
/// now, knows its device and `ssh` goes to that one.
pub async fn required(store: &Store, name: &str, machine: &Machine) -> Result<()> {
    let (Some(NetworkPolicy::TailscaleRequired), Some(wanted)) =
        (machine.network_policy, &machine.tailscale)
    else {
        return Ok(());
    };
    let there = async {
        let daemon = &machine.daemon;
        let net = whole(daemon).await?;
        if let Net::Replaced { id } = seen(store, name, machine, Ok(&net)) {
            return Err(format!(
                "another device has its name in Tailscale now ({id})"
            ));
        }
        let known = device(store, name, wanted);
        let device = net.meant(wanted, known.as_deref());
        let device = device.filter(|d| !d.hidden);
        let device = device.ok_or_else(|| format!("Tailscale does not know `{wanted}`"))?;
        let silent = "`ssh -G` does not say where it goes";
        let ssh = ssh_settings(machine.host(name)).await.ok_or(silent)?;
        let host = setting(&ssh, "hostname").ok_or(silent)?;
        let proxy = setting(&ssh, "proxycommand");
        if setting(&ssh, "proxyjump").is_some() || proxy.is_some_and(|c| !daemon.carries(c)) {
            return Err("`ssh` goes there through another host or program".into());
        }
        // Either this daemon dials the name, or this computer does.
        let ends = match proxy {
            Some(_) => vec![host.to_string()],
            None if net.tun => resolved(host).await?,
            None => {
                return Err(
                    "this Tailscale does not say that it carries this computer's own \
                     connections, so `ssh` needs `ProxyCommand tailscale nc %h %p`"
                        .into(),
                );
            }
        };
        let Some(other) = ends.iter().find(|end| net.dialed(end) != Some(device)) else {
            return Ok(());
        };
        let at = match other == host {
            true => String::new(),
            false => format!(" ({other})"),
        };
        Err(format!(
            "`ssh` goes to {host}{at}, which is not that device ({}) in Tailscale",
            device.name()
        ))
    };
    there.await.map_err(|why: String| {
        Failure::invalid(format!(
            "{name}: nothing new is sent there (network_policy = \"tailscale_required\"): {why}"
        ))
    })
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
    let at = crate::now();
    let before = last(store, name).filter(|l| l.state != State::Available);
    let since = before.map_or(at, |l| l.since.unwrap_or(l.at));
    let last = Last {
        at,
        state,
        detail,
        since: (state != State::Available).then_some(since),
    };
    // Only a display depends on it.
    if let Ok(text) = serde_json::to_vec(&last) {
        let _ = write_atomic(&store.machines().join(name), &text);
    }
}

pub(crate) fn last(store: &Store, name: &str) -> Option<Last> {
    serde_json::from_slice(&std::fs::read(store.machines().join(name)).ok()?).ok()
}

/// Last connection only. Without a live check, don't imply that a machine
/// tied to a Tailscale identity is currently reachable.
pub fn last_seen(store: &Store, name: &str, machine: &Machine) -> (State, Option<Last>) {
    let last = last(store, name);
    let state = match (closed(machine), last.as_ref().map(|l| l.state)) {
        (Some((state, _)), _) => state,
        (_, Some(State::Available)) if machine.tailscale.is_some() => State::Unknown,
        (_, state) => state.unwrap_or(State::Registered),
    };
    (state, last)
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
/// machines of earlier commands; the project's own file is read from `cwd`.
pub async fn list(
    store: &Store,
    cfg: &Config,
    project: Option<&str>,
    started: &BTreeSet<String>,
    cwd: &Path,
) -> Vec<View> {
    // A file that cannot be used lets no code leave, as `oms on` refuses then.
    let policy = Project::load(cwd);
    let barred = |name: &str| policy.as_ref().map_or(true, |p| p.bars(name));
    let net = match cfg.machines.values().any(|m| m.tailscale.is_some()) {
        true => current(store, &cfg.network.tailscale).await,
        // Nobody reads it then.
        false => Err(String::new()),
    };
    let mut all: Vec<_> = cfg
        .machines
        .iter()
        .map(|(name, machine)| {
            let network = seen(store, name, machine, net.as_ref());
            let device = match (&network, &net, &machine.tailscale) {
                // The one that has its name is not it.
                (Net::Replaced { .. }, ..) => None,
                (_, Ok(net), Some(wanted)) if net.connected().is_ok() => {
                    net.meant(wanted, device(store, name, wanted).as_deref())
                }
                _ => None,
            };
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
            let here = project.into_iter().flat_map(|p| cfg.uses(p));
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
                key_notice: device.and_then(|d| d.key_notice(crate::now())),
                until: machine.until.clone(),
                notes: machine.notes.clone(),
                uses: here.collect(),
                looked_at: kept.as_ref().map(|k| k.observed_at).filter(|at| *at > 0),
                hardware: kept.and_then(|k| k.value).map(|f| f.brief()),
                data: machine.data.clone(),
                barred: barred(name),
                line: String::new(),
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
                key_notice: None,
                until: None,
                notes: None,
                uses: Vec::new(),
                hardware: None,
                looked_at: None,
                data: None,
                barred: barred(name),
                line: String::new(),
            }),
    );
    all.sort_by_key(|v| v.uses.is_empty());
    for view in &mut all {
        view.line = line(view);
    }
    all
}

/// One line of at most `most` characters, with nothing a terminal would act on.
pub(crate) fn one_line(text: &str, most: usize) -> String {
    let text = scrub::visible(text, false);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.chars().nth(most) {
        None => text,
        Some(_) => text.chars().take(most - 1).chain(['…']).collect(),
    }
}

fn words(state: State) -> &'static str {
    match state {
        State::Available => "available",
        State::Registered => "not tried yet",
        State::Offline => "offline",
        State::Unreachable => "not reachable",
        State::LoginRequired => "login needed",
        State::Disabled => "switched off",
        State::Expired => "over",
        State::Archived => "no longer in the configuration",
        State::Unknown => "unknown",
    }
}

/// A machine as it is known here.
fn line(m: &View) -> String {
    let now = crate::now();
    let mut state = match (m.state, &m.last) {
        (State::Available, Some(Last { at, .. })) => format!("worked {}", facts::ago(now - at)),
        (State::Available, None) => words(State::Unknown).into(),
        (State::Expired, _) => format!("over since {}", m.until.as_deref().unwrap_or("?")),
        (state, _) => words(state).into(),
    };
    let fine = matches!(m.state, State::Available | State::Disabled | State::Expired);
    if let Some(why) = m.last.as_ref().and_then(|l| l.detail.as_ref())
        && !fine
    {
        state += &format!(" ({why})");
    }
    let mut out = vec![state];
    if m.state != State::Archived {
        let role = match m.role {
            Role::Workstation => "workstation",
            Role::Development => "development",
            Role::SlurmLogin => "slurm-login",
            Role::Compute => "compute",
        };
        out.push(role.into());
    }
    out.extend(match &m.network {
        Net::Local => Some("this computer".into()),
        Net::Online => Some("online in Tailscale".into()),
        Net::Offline { since } => Some(format!("last in Tailscale {since}")),
        Net::Replaced { id } => Some(format!(
            "its Tailscale name belongs to another device now ({id}); set tailscale to that if you mean it"
        )),
        Net::Unavailable { why } => Some(why.clone()),
        Net::Unknown => Some("unknown to Tailscale".into()),
        Net::NotConfigured => None,
    });
    out.extend(m.key_notice.clone());
    // What OMS may submit, not what runs there: the user's own jobs may hold GPUs all the same.
    out.extend(match &m.submit {
        Some(s) => {
            let gpus = match s.max_gpus {
                0 => "CPU-only jobs".into(),
                n => format!("jobs of ≤ {n} GPUs"),
            };
            let within = match s.partitions.is_empty() {
                true => String::new(),
                false => format!(", in {}", s.partitions.join(", ")),
            };
            let (hours, jobs) = (s.max_hours, s.max_jobs);
            Some(format!(
                "Slurm, OMS may submit {gpus}, ≤ {hours} h, ≤ {jobs} at once{within}"
            ))
        }
        None => m.scheduler.map(|_| "Slurm, OMS may submit no jobs".into()),
    });
    if m.barred {
        out.push("this project keeps its code off it".into());
    }
    if m.state != State::Expired {
        out.extend(m.until.as_ref().map(|day| format!("until {day}")));
    }
    if !m.uses.is_empty() {
        out.push(format!("for {}", m.uses.join(", ")));
    }
    if let (Some(what), Some(at)) = (&m.hardware, m.looked_at)
        && !what.is_empty()
    {
        let node = m.scheduler.map_or("", |_| "login node: ");
        let age = format!(" ({})", facts::ago(now - at));
        let room = FACTS - age.chars().count();
        out.push(one_line(&format!("{node}{what}"), room) + &age);
    }
    out.extend(m.data.as_ref().map(|dir| format!("data in {dir}")));
    // Last: they are what may be cut.
    out.extend(m.notes.clone());
    one_line(&out.join("; "), LINE)
}

/// How a job or command there stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Queued,
    Running,
    Succeeded,
    Failed,
    /// Sent and not heard of since, or gone without an exit code.
    Unknown,
}

pub fn phase(record: &Record) -> Phase {
    let waits = |s: &Submitted| {
        let any = |p| s.rows.iter().any(|r| r.phase() == p);
        s.held
            || match s.rows.is_empty() {
                true => s.state == "PENDING",
                false => any(slurm::Phase::Waiting) && !any(slurm::Phase::Running),
            }
    };
    match record.progress {
        Progress::Running if record.slurm.as_ref().is_some_and(waits) => Phase::Queued,
        Progress::Running => Phase::Running,
        Progress::Ended(0) => Phase::Succeeded,
        Progress::Ended(_) | Progress::Never => Phase::Failed,
        Progress::Unknown | Progress::Lost => Phase::Unknown,
    }
}

/// Why a job waits, did not start or did not end well, as Slurm or OMS said it, and nothing
/// of one that runs or went well.
pub fn why(r: &Record) -> Option<String> {
    let slurm = r.slurm.as_ref();
    match (r.progress, slurm) {
        (Progress::Never, _) => {
            let why = r.why.as_ref().map(|why| format!(": {why}"));
            Some(format!("never started{}", why.unwrap_or_default()))
        }
        (Progress::Running, Some(s)) if s.held => Some("on hold, not checked".into()),
        (Progress::Running, _) => {
            let reason = slurm?.rows.iter().find_map(|row| row.reason.as_ref())?;
            Some(format!("waits: {reason}"))
        }
        (Progress::Ended(0), _) => None,
        (Progress::Ended(code), Some(s)) => Some(format!("Slurm: {}, exit {code}", s.state)),
        (Progress::Ended(code), None) => Some(format!("exit {code}")),
        (Progress::Unknown, Some(s)) if !s.state.is_empty() => {
            Some(format!("last heard: {}", s.state))
        }
        (Progress::Unknown, _) => Some("sent, not known whether it started".into()),
        (Progress::Lost, _) => Some("ended, result unknown".into()),
    }
}

/// A job or command in one line. `silent` is the state of its machine when that
/// does not answer.
fn work_line(
    r: &Record,
    silent: Option<State>,
    results: Option<(PathBuf, bool)>,
    pending: Option<String>,
) -> String {
    let slurm = r.slurm.as_ref();
    let mut state = match (r.progress, slurm) {
        (Progress::Never, _) => why(r).unwrap_or_default(),
        (progress, Some(s)) => {
            let job = s.job.as_ref().map(|job| format!("job {job}, "));
            let job = job.unwrap_or_default();
            let said = match s.held {
                true => "on hold, not checked",
                false if s.state.is_empty() => "sent, not known whether it started",
                false => &s.state,
            };
            let lost = match progress {
                Progress::Lost => ", ended, result unknown",
                _ => "",
            };
            format!("{job}{said}{lost}")
        }
        (Progress::Running, None) => "running".into(),
        (Progress::Ended(_), None) => "ended".into(),
        (Progress::Unknown, None) => "sent, not known whether it started".into(),
        (Progress::Lost, None) => "ended, result unknown".into(),
    };
    if let Progress::Ended(code) = r.progress {
        state += &format!(", exit {code}");
    }
    if let Some(secs) = r.ran_for() {
        state += &format!(", after {}", cluster::span(secs));
    }
    // By this computer's clock, which the machine's may differ from.
    let seen = facts::ago(crate::now() - r.seen_at);
    if !r.live() {
        state += &format!("; seen {seen}");
    }
    if r.live() {
        let reason = slurm.and_then(|s| s.rows.iter().find_map(|row| row.reason.as_ref()));
        if let Some(reason) = reason {
            state += &format!(" ({reason})");
        }
        state += &format!("; seen {seen}");
        if let Some(quiet) = silent {
            let quiet = words(quiet);
            state += &format!(", the machine is {quiet} now, which says nothing about the work");
        }
    }
    if let Some(head) = &r.head {
        state += &format!("; commit {}", scrub::head(head, 8));
        if r.changed > 0 {
            // With what it ran on, as another edit of them has the same words.
            let ran = r.commit.as_deref().unwrap_or("unknown");
            let (n, ran) = (r.changed, scrub::head(ran, 8));
            state += &format!(" and {n} uncommitted files, as {ran}");
        }
    }
    if let Some(data) = &r.dataset {
        state += &format!("; with {data}");
    }
    if let Some((dir, some)) = results {
        let what = if some { "some results" } else { "results" };
        state += &format!("; {what} in {}", dir.display());
    }
    if let Some(pending) = pending {
        state += &format!("; {pending}");
    }
    let Record {
        id,
        machine,
        command,
        ..
    } = r;
    one_line(&format!("{id} on {machine}: {state}: {command}"), LINE)
}

/// A job as readers get it: its record, how it stands and its line.
#[derive(Serialize)]
pub struct Row<'a> {
    #[serde(flatten)]
    pub record: &'a Record,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub saved_only: bool,
    pub phase: Phase,
    pub line: String,
}

pub fn row<'a>(store: &Store, record: &'a Record, machines: &[View]) -> Row<'a> {
    let state = machines
        .iter()
        .find(|m| m.name == record.machine)
        .map(|m| m.state);
    let silent = state.filter(|s| !matches!(s, State::Available | State::Registered));
    Row {
        record,
        saved_only: false,
        phase: phase(record),
        line: work_line(
            record,
            silent,
            remote::results(store, record),
            remote::pending(store, record),
        ),
    }
}

/// What this project does on this computer, which is in no machine's line.
pub fn here(cfg: &Config, project: &str) -> Option<String> {
    let uses = cfg.uses(project).filter(|(_, m)| *m == "local");
    let uses: Vec<_> = uses.map(|(what, _)| what.as_str()).collect();
    (!uses.is_empty()).then(|| format!("this project's {}: this computer", uses.join(", ")))
}

/// All that is known of one machine, from a reading of the last minute or over one
/// connection; nothing connects where no work may go.
pub async fn detail(store: &Store, cfg: &Config, name: &str, cwd: &Path) -> Result<Vec<String>> {
    let barred = Project::load(cwd)?.bars(name);
    let machine = allowed(cfg, name, barred)?;
    // Someone waits for it: a failure a moment ago does not keep it from trying.
    let failed = facts::kept(store, name, machine).is_some_and(|k| k.error.is_some());
    let reading = facts::probe(store, name, machine, failed).await?;
    let mut out = Vec::new();
    if let Some(e) = &reading.error {
        out.push(format!("{name} does not answer now: {}", e.message));
    }
    if let Some(facts) = &reading.value {
        let age = (crate::now() - reading.observed_at).max(0);
        out.push(format!("looked at {}:", facts::ago(age)));
        out.extend(facts.lines(age, machine.scheduler.is_some()));
    }
    Ok(out)
}

/// The machines and what was started on them, for a reader with little room.
/// `detail` is what [`detail`] says of the only one of them.
pub fn text(machines: &[View], detail: &[String], work: &[Row], here: Option<String>) -> String {
    let more = |all: usize, most| (all > most).then(|| format!("  and {} more", all - most));
    let mut out: Vec<_> = machines
        .iter()
        .take(MACHINES)
        .map(|m| format!("  {}: {}", m.name, m.line))
        .collect();
    out.extend(more(machines.len(), MACHINES));
    let lines = detail.iter().take(DETAIL);
    out.extend(lines.map(|line| format!("    {}", one_line(line, LINE))));
    out.extend(more(detail.len(), DETAIL));
    out.extend(here.map(|line| format!("  {line}")));
    if !work.is_empty() {
        out.push("Started there, what lives first:".into());
        out.extend(work.iter().take(WORKS).map(|w| format!("  {}", w.line)));
        out.extend(more(work.len(), WORKS));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_live_unambiguous_personal_device_has_a_web_owner() {
        let now = quota::epoch("2026-06-01T00:00:00Z").unwrap();
        let owner = |s: &str| serde_json::from_str::<WebAnswer>(s).ok()?.owner(now);
        let good = r#"{"BackendState":"Running","Self":{"Online":true,"UserID":42},"User":{"42":{"ID":42,"LoginName":"owner@test"}}}"#;
        assert_eq!(owner(good).as_deref(), Some("owner@test"));
        for other in ["Stopped", "NeedsLogin"] {
            assert_eq!(owner(&good.replace("Running", other)), None);
        }
        for field in [
            r#""Tags":["tag:server"]"#,
            r#""ShareeNode":true"#,
            r#""Expired":true"#,
            r#""KeyExpiry":"2026-06-01T00:00:00Z""#,
            r#""KeyExpiry":"invalid""#,
        ] {
            assert_eq!(
                owner(&good.replace("\"Online\"", &format!("{field},\"Online\""))),
                None
            );
        }
        for (from, to) in [
            ("true", "false"),
            ("42", "0"),
            ("\"42\"", "\"042\""),
            ("ID\":42", "ID\":99"),
            ("LoginName", "DisplayName"),
            ("owner@test", "a,b"),
            ("owner@test", "a b"),
            ("owner@test", ""),
        ] {
            assert_eq!(owner(&good.replacen(from, to, 1)), None);
        }
        for extra in [
            r#""42":{"ID":42,"LoginName":"other"}"#,
            r#""7":{"ID":7,"LoginName":"OWNER@test"}"#,
        ] {
            assert_eq!(
                owner(&good.replace("\"42\":", &format!("{extra},\"42\":"))),
                None
            );
        }
    }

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
        let mut net = Tailnet::new(serde_json::from_str(text).unwrap(), false);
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
        let off = |state: &str| Net::Unavailable {
            why: format!("Tailscale is not connected: {state}"),
        };
        assert_eq!(net.sees("lab", None), off("Stopped"));
        // As it answers before the first login.
        let out = r#"{"BackendState":"NeedsLogin","Self":{"DNSName":"","TailscaleIPs":null},"Peer":null}"#;
        let net = Tailnet::new(serde_json::from_str(out).unwrap(), false);
        assert_eq!(net.sees("lab", None), off("NeedsLogin"));
    }

    #[test]
    fn tailscale_tells_more_of_a_device_and_nothing_of_it_means_offline() {
        let text = r#"{"BackendState":"Running","Health":["you@example.invalid must log in"],
            "Self":{"DNSName":"desk.t.example."},
            "Peer":{
              "d":{"DNSName":"far.other.example."},
              "a":{"ID":"nA","DNSName":"idle.t.example.","HostName":"ubuntu","Online":true,"CurAddr":"","Relay":"tok",
                   "LastHandshake":"0001-01-01T00:00:00Z","RxBytes":0,"TxBytes":7,
                   "TailscaleIPs":["100.64.0.2","fd7a:115c:a1e0::2"],"KeyExpiry":"2026-01-08T00:00:00Z"},
              "b":{"ID":"nB","DNSName":"old.t.example.","Online":true,"CurAddr":"192.0.2.1:41641",
                   "LastHandshake":"2020-01-01T00:00:00Z","Expired":true},
              "c":{"DNSName":"mute.t.example."}}}"#;
        let net = Tailnet::new(serde_json::from_str(text).unwrap(), false);
        assert_eq!(net.health, Some(1));
        assert!(!serde_json::to_string(&net).unwrap().contains("you@"));
        for name in ["idle", "old"] {
            assert_eq!(net.sees(name, None), Net::Online, "{name}");
        }
        let idle = net.find("idle").unwrap();
        assert_eq!((&idle.cur_addr, &idle.last_handshake), (&None, &None));
        assert_eq!(idle.relay.as_deref(), Some("tok"));
        assert_eq!((idle.rx_bytes, idle.tx_bytes), (Some(0), Some(7)));
        let at = |time: &str| idle.key_notice(quota::epoch(time).unwrap());
        assert_eq!(at("2025-12-31T23:59:59Z"), None);
        let soon = "its Tailscale key expires 2026-01-08T00:00:00Z";
        assert_eq!(at("2026-01-01T00:00:00Z").as_deref(), Some(soon));
        let over = Some("its Tailscale key has expired");
        assert_eq!(at("2026-01-08T00:00:00Z").as_deref(), over);
        assert_eq!(net.find("old").unwrap().key_notice(0).as_deref(), over);
        let mute = net.find("mute").unwrap();
        assert_eq!((mute.rx_bytes, mute.expired), (None, None));
        assert_eq!(mute.key_notice(crate::now()), None);
        for (host, leads) in [
            ("IDLE.t.example.", true),
            ("idle", true),
            ("100.64.0.2", true),
            ("FD7A:115C:A1E0:0::2", true),
            // What it calls itself, and its id, lead nowhere.
            ("ubuntu", false),
            ("nA", false),
            ("idle.other.example", false),
            // A name of another tailnet needs all its parts.
            ("far", false),
        ] {
            assert_eq!(net.dialed(host) == Some(idle), leads, "{host}");
        }
        assert_eq!(net.dialed("far"), None);
        assert!(net.dialed("far.other.example").is_some());
        let none = Tailnet::new(
            serde_json::from_str(r#"{"BackendState":"Running"}"#).unwrap(),
            false,
        );
        assert_eq!(none.health, None);
    }

    #[test]
    fn a_ping_tells_the_last_path_and_nothing_it_is_unsure_of() {
        let pongs = |out: &str| super::pongs(out, "100.64.0.2".parse().unwrap());
        let relayed = "pong from lab (100.64.0.2) via DERP(nyc) in 1.5s\n";
        assert_eq!(pongs(relayed), (Reply::Pong, Route::Derp, Some(1500)));
        let v6 = format!("{relayed}pong from lab (100.64.0.2) via [2001:db8::1]:41641 in 0s\n");
        assert_eq!(pongs(&v6), (Reply::Pong, Route::Direct, Some(0)));
        let other = "pong from lab (100.64.0.2) via peer-relay(192.0.2.1:1:vni:2) in 3ms\n";
        assert_eq!(pongs(other), (Reply::Pong, Route::Unknown, Some(3)));
        let silent = "ping \"100.64.0.2\" timed out\n";
        assert_eq!(pongs(silent).0, Reply::Timeout);
        assert_eq!(pongs("").0, Reply::Error);
    }

    fn view(extra: impl FnOnce(&mut View)) -> View {
        let mut view = View {
            name: "lab".into(),
            state: State::Offline,
            network: Net::NotConfigured,
            role: Role::SlurmLogin,
            scheduler: Some(Scheduler::Slurm),
            submit: Some(Submit {
                max_gpus: 2,
                max_hours: 4,
                max_jobs: 4,
                partitions: Vec::new(),
                account: None,
            }),
            last: None,
            key_notice: None,
            until: None,
            notes: Some("shared".into()),
            uses: vec!["train".into()],
            hardware: None,
            looked_at: None,
            data: None,
            barred: false,
            line: String::new(),
        };
        extra(&mut view);
        view.line = line(&view);
        view
    }

    #[test]
    fn a_machine_and_its_work_have_one_wording_and_a_bound() {
        let lab = view(|_| {});
        assert_eq!(
            lab.line,
            "offline; slurm-login; Slurm, OMS may submit jobs of ≤ 2 GPUs, ≤ 4 h, ≤ 4 at once; for train; shared"
        );
        let cpu = view(|v| {
            v.submit.as_mut().unwrap().max_gpus = 0;
            (v.barred, v.data) = (true, Some("/data".into()));
            v.hardware = Some("x".repeat(300));
            v.looked_at = Some(crate::now());
            v.notes = Some("n ".repeat(400));
        });
        for part in [
            "OMS may submit CPU-only jobs, ≤ 4 h",
            "this project keeps its code off it",
            "… (now); data in /data; n n",
        ] {
            assert!(cpu.line.contains(part), "{}", cpu.line);
        }
        assert_eq!(cpu.line.chars().count(), LINE);

        let record = |progress: &str, state: &str| -> Record {
            serde_json::from_value(serde_json::json!({
                "id": "m1", "machine": "lab", "project": "repo", "place": "p", "command": "job.sh",
                "started_at": 1, "seen_at": crate::now(), "progress": match progress {
                    "ended" => serde_json::json!({"state": progress, "code": 3}),
                    _ => serde_json::json!({"state": progress}),
                },
                "head": "abc1234def", "changed": 2, "changed_there": 0, "commit": null,
                "slurm": {"job": "101", "held": false, "state": state, "rows": [], "unsure": 0},
            }))
            .unwrap()
        };
        let lab = [lab];
        let running = record("running", "RUNNING");
        let root = std::env::temp_dir().join(format!("oms-lines-{}", std::process::id()));
        let store = Store::open(&root).unwrap();
        let words = |record: &Record, on: &[View]| row(&store, record, on).line;
        assert_eq!(
            words(&running, &lab),
            "m1 on lab: job 101, RUNNING; seen now, the machine is offline now, which says nothing about the work; commit abc1234d and 2 uncommitted files, as unknown: job.sh"
        );
        for (progress, state, want, reason) in [
            ("running", "PENDING", Phase::Queued, None),
            ("running", "2 RUNNING, 1 PENDING", Phase::Running, None),
            (
                "ended",
                "FAILED",
                Phase::Failed,
                Some("Slurm: FAILED, exit 3"),
            ),
            ("never", "", Phase::Failed, Some("never started")),
            (
                "unknown",
                "",
                Phase::Unknown,
                Some("sent, not known whether it started"),
            ),
            ("lost", "", Phase::Unknown, Some("ended, result unknown")),
        ] {
            let record = record(progress, state);
            assert_eq!(phase(&record), want, "{progress} {state}");
            assert_eq!(why(&record).as_deref(), reason, "{progress} {state}");
        }
        let mut held = record("running", "PENDING");
        held.slurm.as_mut().unwrap().rows = vec![slurm::Job {
            reason: Some("Resources".into()),
            ..Default::default()
        }];
        assert_eq!(why(&held).as_deref(), Some("waits: Resources"));
        held.slurm.as_mut().unwrap().held = true;
        assert_eq!(why(&held).as_deref(), Some("on hold, not checked"));
        let lost = words(&record("lost", "gone"), &lab);
        assert!(
            lost.contains("job 101, gone, ended, result unknown; seen now; commit"),
            "{lost}"
        );
        let mut unheard = record("unknown", "");
        unheard.slurm.as_mut().unwrap().job = None;
        let unheard = words(&unheard, &lab);
        assert!(
            unheard.starts_with("m1 on lab: sent, not known whether it started; seen now"),
            "{unheard}"
        );

        let many: Vec<_> = (0..14).map(|_| view(|_| {})).collect();
        let rows: Vec<_> = (0..11).map(|_| row(&store, &running, &many)).collect();
        let here = "this project's benchmark: this computer";
        let all = text(&many, &[], &rows, Some(here.into()));
        assert!(
            all.contains(&format!("\n  and 2 more\n  {here}\nStarted there")),
            "{all}"
        );
        assert!(all.ends_with("\n  and 1 more"), "{all}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
