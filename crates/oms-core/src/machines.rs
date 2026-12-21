//! The computers the user registered, and what is known of them without asking
//! them: Tailscale's word, and how the last connection went. Nothing here connects.
use crate::{
    cache,
    config::{Config, Machine, Role, Scheduler, Submit},
    process::{self, Spec},
    store::{Store, write_atomic},
    types::{Failure, FailureKind, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// Seconds that Tailscale's answer counts.
const FRESH: i64 = 60;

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
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Tailnet {
    backend_state: String,
    #[serde(rename = "Self")]
    own: Option<Peer>,
    peer: Option<BTreeMap<String, Peer>>,
}

#[derive(Deserialize)]
struct Peer {
    #[serde(rename = "DNSName", default)]
    name: String,
    #[serde(rename = "TailscaleIPs")]
    addresses: Option<Vec<String>>,
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "LastSeen", default)]
    last_seen: String,
}

impl Peer {
    fn is(&self, wanted: &str) -> bool {
        let wanted = wanted.trim_end_matches('.').to_lowercase();
        let name = self.name.trim_end_matches('.').to_lowercase();
        let first = name.split('.').next().unwrap_or_default();
        name == wanted || first == wanted || self.addresses.iter().flatten().any(|a| *a == wanted)
    }
}

impl Tailnet {
    fn sees(&self, wanted: &str) -> Net {
        if self.backend_state != "Running" {
            return Net::Unknown;
        }
        if self.own.as_ref().is_some_and(|me| me.is(wanted)) {
            return Net::Local;
        }
        let mut found = self.peer.iter().flatten().filter(|(_, p)| p.is(wanted));
        match (found.next(), found.next()) {
            (Some((_, peer)), None) if peer.online => Net::Online,
            // Without a time it only says that nobody told.
            (Some((_, peer)), None) if peer.last_seen.as_str() > "0002" => Net::Offline {
                since: peer.last_seen.clone(),
            },
            _ => Net::Unknown,
        }
    }
}

/// Asks the local Tailscale about machines of the user's configuration. Its answer
/// also holds a login link, an e-mail address and every other device, so nothing
/// but these machines' state leaves this function.
async fn tailnet(wanted: &BTreeSet<String>) -> Result<BTreeMap<String, Net>> {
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
    let status: Tailnet = serde_json::from_str(&out)
        .map_err(|_| Failure::new(FailureKind::MalformedOutput, "unknown answer"))?;
    let seen = wanted.iter().map(|w| (w.clone(), status.sees(w)));
    Ok(seen.collect())
}

/// Whether work may go to a machine: registered, not switched off, not over, and
/// not barred by the project. `barred` is what the project's own file says.
pub fn allowed<'a>(cfg: &'a Config, name: &str, barred: bool) -> Result<&'a Machine> {
    let machine = known(cfg, name)?;
    let no = |why: &str| Err(Failure::invalid(format!("{name}: {why}")));
    if !machine.enabled {
        return no("switched off in the configuration (enabled = false)");
    }
    if machine.expired(crate::now()) {
        let day = machine.until.as_deref().unwrap_or_default();
        return no(&format!("its use ended on {day}"));
    }
    if barred {
        return no("this project's machine policy keeps its code off this machine");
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

/// The registered machines, those of `project` first. `started` names the
/// machines of earlier commands.
pub async fn list(
    store: &Store,
    cfg: &Config,
    project: Option<&str>,
    started: &BTreeSet<String>,
) -> Vec<View> {
    let wanted: BTreeSet<String> = cfg
        .machines
        .values()
        .filter_map(|m| m.tailscale.clone())
        .collect();
    let net = if wanted.is_empty() {
        Some(BTreeMap::new())
    } else {
        let names: Vec<_> = wanted.iter().map(String::as_str).collect();
        let key = cache::name("tailscale", &names);
        let fresh = |_: &BTreeMap<String, Net>, age| age < FRESH;
        let reading = cache::shared(store, &key, false, fresh, async |_| tailnet(&wanted).await);
        let reading = reading.await.ok().filter(|r| r.error.is_none());
        reading.and_then(|r| r.value)
    };
    let uses = project.and_then(|p| cfg.projects.get(p));
    let mut all: Vec<_> = cfg
        .machines
        .iter()
        .map(|(name, machine)| {
            let network = match (&machine.tailscale, &net) {
                (None, _) => Net::NotConfigured,
                (Some(_), None) => Net::Unavailable,
                (Some(id), Some(seen)) => seen.get(id).cloned().unwrap_or(Net::Unknown),
            };
            let last = last(store, name);
            let state = if !machine.enabled {
                State::Disabled
            } else if machine.expired(crate::now()) {
                State::Expired
            } else if matches!(network, Net::Offline { .. }) {
                State::Offline
            } else {
                last.as_ref().map_or(State::Registered, |l| l.state)
            };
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
        let mut net: Tailnet = serde_json::from_str(text).unwrap();
        assert_eq!(net.sees("desk"), Net::Local);
        assert_eq!(net.sees("LAB.tail.example"), Net::Online);
        assert_eq!(net.sees("100.64.0.2"), Net::Online);
        let since = "2026-01-02T00:00:00Z".to_string();
        assert_eq!(net.sees("gone"), Net::Offline { since });
        for unsure in ["mute", "twin", "other"] {
            assert_eq!(net.sees(unsure), Net::Unknown, "{unsure}");
        }
        assert_eq!(net.sees("twin.two.example"), Net::Online);
        net.backend_state = "Stopped".into();
        assert_eq!(net.sees("lab"), Net::Unknown);
        // As it answers before the first login.
        let out = r#"{"BackendState":"NeedsLogin","Self":{"DNSName":"","TailscaleIPs":null},"Peer":null}"#;
        let net: Tailnet = serde_json::from_str(out).unwrap();
        assert_eq!(net.sees("lab"), Net::Unknown);
    }
}
