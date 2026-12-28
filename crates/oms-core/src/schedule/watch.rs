//! Reminders from the same readings as jobs, machines and provider status.
//! Nothing in a watched observation authorizes or starts work.
use super::{Manager, Schedule, Seen, State, When};
use crate::{
    bench, cluster,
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
    Regression(&'a str, &'a str),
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
        ["regression", bench, metric] if !bench.is_empty() && !metric.is_empty() => {
            Ok(Event::Regression(bench, metric))
        }
        _ => Err(Failure::invalid(
            "watch online:NAME, gpu:NAME:KIND, quota:LOGIN or regression:BENCH:METRIC",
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
        Event::Regression(..) => {}
    }
    Ok(())
}

fn regressed(records: &[bench::Record], name: &str, metric: &str, since: i64) -> Option<bool> {
    let rows = records
        .iter()
        .rev()
        .filter(|r| r.name == name && r.covers(metric));
    let mut later = rows.clone().filter(|r| r.started_at > since);
    let mut earlier = rows.filter(|r| r.started_at <= since);
    let old = earlier.next()?;
    let baseline = old.value?;
    let (first, second) = (later.next()?, later.next()?);
    if old.kind.is_none()
        || first.started_at == second.started_at
        || bench::same_reading(first, second)
    {
        return None;
    }
    Some([first, second].iter().all(|r| {
        bench::judge_pair(old, r).0 == bench::Level::Comparable
            && r.value.is_some_and(|v| {
                if old.lower {
                    v > baseline
                } else {
                    v < baseline
                }
            })
    }))
}

async fn positive(
    m: &Manager,
    cwd: &Path,
    event: &str,
    since: i64,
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
        Event::Regression(name, metric) => {
            let (_, key) = bench::project(cwd).await.ok()?;
            let rows = bench::load(&m.store, &key);
            regressed(&rows, name, metric, since)?.then(crate::now)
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
        let (m, id, cwd, event, since) = (
            m.clone(),
            s.id.clone(),
            s.cwd.clone(),
            event.clone(),
            s.created_at,
        );
        readings.insert(id.clone(), None);
        let access = access.clone();
        tasks.spawn(async move {
            (
                id,
                positive(&m, Path::new(&cwd), &event, since, &access).await,
            )
        });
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
    if let When::Watch { event } = &s.when
        && matches!(parse(event), Ok(Event::Regression(..)))
    {
        return Some(now); // already two separate measurements
    }
    before
        .filter(|&first| (60..=600).contains(&at.saturating_sub(first)))
        .map(|_| now)
}

#[test]
fn regression_requires_two_distinct_worse_comparable_readings_after_registration() {
    let record = |at: i64, value: f64| -> bench::Record {
        serde_json::from_value(serde_json::json!({
            "name":"b","metric":"time","value":value,"lower":true,"command":"run",
            "machine":"local","commit":"x","changed":0,"started_at":at,"secs":1,"exit":0,
            "kind":"speed","conditions":{"gpu_count":"1","gpu_model":"A100","precision":"f32","seed":"1"}
        })).unwrap()
    };
    let mut rows = vec![record(1, 3.), record(3, 4.)];
    let worse = |rows: &[bench::Record]| regressed(rows, "b", "time", 2) == Some(true);
    assert!(!worse(&rows));
    rows.push(record(3, 5.));
    assert!(!worse(&rows));
    rows[2].started_at = 4;
    assert!(worse(&rows));
    for i in [1, 2, 0] {
        rows[i].partial = true;
        assert!(!worse(&rows), "partial reading {i} caused an alert");
        rows[i].partial = false;
    }
    let mut latest = rows[2].clone();
    latest.started_at = 5;
    latest.partial = true;
    rows.push(latest);
    assert!(
        !worse(&rows),
        "must not look through an incomplete latest result"
    );
    rows.pop();
    rows[2].conditions.insert("seed".into(), "2".into());
    assert!(!worse(&rows));
    rows[2] = record(5, 2.);
    assert!(!worse(&rows));
    rows[2] = record(6, 5.);
    rows[2]
        .conditions
        .insert("gpu_model".into(), "A1000".into());
    assert!(!worse(&rows));
}
