//! Reminders from the same readings as jobs, machines and provider status.
//! Nothing in a watched observation authorizes or starts work.
use super::{Manager, Schedule, Seen, State, When};
use crate::{
    cluster,
    config::{Config, Project},
    machines, provider,
    quota::Overage,
    remote,
    types::{Failure, Result},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, OnceLock},
};
use tokio::{
    task::JoinSet,
    time::{Instant, timeout_at},
};

const PACE: i64 = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Sample {
    checked: i64,
    positive: Option<i64>,
}

pub(super) enum Event<'a> {
    Machine(&'a str),
    Gpu(&'a str, &'a str),
    Quota(&'a str),
}

pub(super) fn parse(event: &str) -> Result<Event<'_>> {
    if event.chars().any(char::is_control) {
        return Err(Failure::invalid("watch takes a single line"));
    }
    let parts: Vec<_> = event.splitn(4, ':').map(str::trim).collect();
    match parts.as_slice() {
        ["online", name] if !name.is_empty() => Ok(Event::Machine(name)),
        ["gpu", name, kind]
            if !name.is_empty()
                && kind.chars().any(char::is_alphanumeric)
                && !kind.contains(',') =>
        {
            Ok(Event::Gpu(name, kind))
        }
        ["quota", id] if !id.is_empty() => Ok(Event::Quota(id)),
        _ => Err(Failure::invalid(
            "watch online:NAME, gpu:NAME:KIND or quota:LOGIN",
        )),
    }
}

pub(crate) fn validate(m: &Manager, cwd: &Path, event: &str) -> Result<()> {
    let event = super::words("watch", event, 200)?;
    match parse(&event)? {
        Event::Gpu(name, _) | Event::Machine(name) => {
            machines::allowed(&m.cfg, name, Project::load(cwd)?.bars(name))?;
        }
        Event::Quota(id) => {
            let login = m
                .kept_status(id)
                .ok_or_else(|| Failure::invalid("unknown login to watch"))?;
            if Project::load(cwd)?.denies(&login.provider, "") {
                return Err(Failure::invalid("this project denies that provider"));
            }
        }
    }
    Ok(())
}

async fn positive(
    m: &Manager,
    cwd: &Path,
    event: &str,
    access: &OnceLock<Option<Config>>,
) -> Option<i64> {
    validate(m, cwd, event).ok()?;
    let granted = || access.get_or_init(|| m.recovery_config().ok()).as_ref();
    match parse(event).ok()? {
        Event::Machine(name) => {
            let machine = granted()?.machines.get(name)?;
            let r = remote::facts::probe(&m.store, name, machine, false)
                .await
                .ok()?;
            (r.error.is_none() && r.value?.incomplete.is_none()).then_some(r.observed_at)
        }
        Event::Gpu(name, kind) => {
            let ask = cluster::Ask {
                machine: Some(name),
                since: cluster::DAY,
                refresh: false,
                wait: remote::SOON,
                now: false,
            };
            let want = cluster::Want {
                gpus: 1,
                gpu_type: Some(kind.into()),
                ..Default::default()
            };
            let fit = cluster::fit(&m.store, granted()?, cwd, &want, &ask)
                .await
                .ok()?
                .pop()?;
            fit.observed_at.filter(|_| fit.ready())
        }
        Event::Quota(id) => {
            let status = m.statuses(&[id], false).await.pop()?;
            let q = status.quota?;
            let now = crate::now();
            (status.state == provider::State::Available
                && status.billing == provider::Billing::Subscription
                && !q.kept
                && q.overage == Overage::Disabled
                && q.fullest(None, now)?.used_percent < 100.
                && q.active(None, now).all(|w| w.cause().is_none()))
            .then_some(q.observed_at)
        }
    }
}

fn waiting(s: &Schedule, now: i64) -> bool {
    s.sample
        .is_none_or(|sample| now.saturating_sub(sample.checked) >= PACE)
}

/// At most MOST active schedules, one shared deadline even with an offline machine.
pub(super) async fn observe(m: &Arc<Manager>, all: &[Schedule]) -> HashMap<String, Option<i64>> {
    let now = crate::now();
    let mut readings = HashMap::new();
    let mut tasks = JoinSet::new();
    let access = Arc::new(OnceLock::new());
    let end = Instant::now() + remote::SOON;
    for s in all {
        let When::Watch { event } = &s.when else {
            continue;
        };
        if s.state != State::Active || s.until.is_none_or(|u| u <= now) || !waiting(s, now) {
            continue;
        }
        let (m, id, cwd, event) = (m.clone(), s.id.clone(), s.cwd.clone(), event.clone());
        readings.insert(id.clone(), None);
        let access = access.clone();
        tasks.spawn(async move { (id, positive(&m, Path::new(&cwd), &event, &access).await) });
    }
    while let Ok(Some(result)) = timeout_at(end, tasks.join_next()).await {
        if let Ok((id, at)) = result {
            readings.insert(id, at);
        }
    }
    readings
}

/// The lock is held here. Two sessions observing the same reading can never
/// confirm one another. A failed probe also advances the check time.
pub(super) fn due(s: &mut Schedule, seen: &Seen) -> Option<i64> {
    let now = seen.now;
    if !waiting(s, now) {
        return None;
    }
    let before = s.sample.and_then(|r| r.positive);
    let positive = seen
        .watched
        .get(&s.id)?
        .filter(|&at| at >= s.created_at && at <= now && now.saturating_sub(at) <= PACE);
    s.sample = Some(Sample {
        checked: now,
        positive,
    });
    let at = positive?;
    before
        .filter(|&first| (60..=600).contains(&at.saturating_sub(first)))
        .map(|_| now)
}
