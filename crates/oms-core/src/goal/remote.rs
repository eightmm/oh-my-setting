//! A successful launcher is evidence about its shell only. For remote
//! criteria also identify its single child and the files of that attempt.
use super::{Goal, Manager, Seen, Verification};
use crate::{
    config::Project,
    machines, remote,
    types::{Action, Failure, Result, RunStatus},
};
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap},
    sync::LazyLock,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteCheck {
    #[serde(default)]
    pub artifacts_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benchmark: Option<Threshold>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Threshold {
    pub report: String,
    pub metric: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RemoteProof {
    pub(super) run: String,
    attempt: Option<i64>,
    head: String,
    tree: String,
    value: Option<f64>,
    checksum: Option<String>,
}

#[derive(Default)]
pub(super) struct Readings {
    children: HashMap<String, String>,
    confirmed: HashMap<String, i64>,
}

/// A tick searches retained runs once. Later checks follow the stored ID.
/// Ask Slurm once per machine, outside the goal lock, before accepting evidence.
pub(super) async fn read(
    manager: &Manager,
    goal: &Goal,
    ticking: Option<&str>,
    settling: bool,
) -> Readings {
    let mut readings = Readings::default();
    if let Some(id) = ticking
        && manager.get(id).is_ok_and(|job| {
            job.action == Action::Job
                && job.status == RunStatus::Succeeded
                && job.cwd == goal.cwd
                && job.goal() == Some(&goal.id)
        })
    {
        let rows = remote::records(&manager.store);
        let mut found = rows.iter().filter(|r| r.launcher.as_deref() == Some(id));
        if let Some(child) = found.next()
            && found.next().is_none()
        {
            readings.children.insert(id.into(), child.id.clone());
        }
    }
    if settling {
        for item in goal
            .items
            .iter()
            .filter(|i| i.remote.is_some() && i.recheckable())
        {
            if let (Some(job), Some(proof)) = (&item.run, &item.proof) {
                readings.children.insert(job.clone(), proof.run.clone());
            }
        }
    }
    if readings.children.is_empty() {
        return readings;
    }
    let Ok(project) = Project::load(goal.cwd.as_ref()) else {
        return Readings::default();
    };
    let Ok(cfg) = manager.recovery_config() else {
        return Readings::default();
    };
    let mut jobs = BTreeSet::new();
    readings.children.retain(|id, child| {
        let Ok(r) = remote::load(&manager.store, child) else {
            return false;
        };
        if r.launcher.as_ref() != Some(id)
            || machines::allowed(&cfg, &r.machine, project.bars(&r.machine)).is_err()
        {
            return false;
        }
        if r.slurm.is_some() && !r.live() {
            jobs.insert(child.clone());
        }
        true
    });
    if !jobs.is_empty() {
        readings.confirmed =
            remote::confirmed(&manager.store, &cfg, jobs, true, remote::SOON).await;
    }
    readings
}

impl RemoteCheck {
    pub(super) fn validate(&self) -> Result<()> {
        if let Some(t) = &self.benchmark {
            super::transition::exact("report", &t.report)?;
            super::transition::exact("metric", &t.metric)?;
            if !t.report.contains("$OMS_RUN")
                || t.metric.len() > 200
                || t.min.is_none() && t.max.is_none()
                || t.min.zip(t.max).is_some_and(|(a, b)| a > b)
            {
                return Err(Failure::invalid(
                    "benchmark requires a declared $OMS_RUN report, a metric and an inclusive min or max",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn check(
        &self,
        manager: &Manager,
        seen: &Seen,
        launcher: &str,
    ) -> std::result::Result<RemoteProof, Verification> {
        use Verification::{Failed, Inconclusive, Stale};
        let now = seen.point.as_ref().ok_or(Inconclusive)?;
        let id = seen.remote.children.get(launcher).ok_or(Inconclusive)?;
        let store = &manager.store;
        let r = remote::load(store, id).map_err(|_| Inconclusive)?;
        if r.launcher.as_deref() != Some(launcher)
            || r.id != *id
            || r.live()
            || r.left_out != 0
            || r.changed_there != 0
            || now.omitted != 0
        {
            return Err(Inconclusive);
        }
        let head = r.head.as_ref().ok_or(Inconclusive)?;
        let tree = r.tree.as_ref().ok_or(Inconclusive)?;
        if Some(head) != now.head.as_ref() || *tree != now.tree {
            return Err(Stale);
        }
        let attempt = r.attempt();
        if r.slurm.is_some() && attempt.is_none_or(|at| seen.remote.confirmed.get(id) != Some(&at))
        {
            return Err(Inconclusive);
        }
        if r.cancelled || r.progress != remote::Progress::Ended(0) {
            return Err(Failed);
        }
        if (self.artifacts_verified || self.benchmark.is_some()) && !r.artifacts_verified(store) {
            return Err(Inconclusive);
        }
        let mut proof = RemoteProof {
            run: id.clone(),
            attempt,
            head: head.clone(),
            tree: tree.clone(),
            value: None,
            checksum: None,
        };
        if let Some(t) = &self.benchmark {
            let file = t.report.replace("$OMS_RUN", id);
            let (_, sum, text) =
                remote::required_text(store, &r, &file, 1 << 20).ok_or(Inconclusive)?;
            let value = number(&text, &t.metric).ok_or(Inconclusive)?;
            if t.min.is_some_and(|n| value < n) || t.max.is_some_and(|n| value > n) {
                return Err(Failed);
            }
            proof.checksum = Some(sum);
            proof.value = Some(value);
        }
        Ok(proof)
    }
}

/// The number at `metric`, by its whole name, dotted path or under `metrics`, in a report
/// that does not say it is unfinished or failed.
fn number(text: &str, metric: &str) -> Option<f64> {
    fn field<'a>(json: &'a Value, path: &str) -> Option<&'a Value> {
        json.get(path).or_else(|| {
            let (first, rest) = path.split_once('.')?;
            field(json.get(first)?, rest)
        })
    }
    // Python writes NaN where JSON has none. Only the number read has to be finite.
    static WORDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"("(?:[^"\\]|\\.)*")|-?Infinity|NaN"#).expect("static pattern")
    });
    let text = WORDS.replace_all(text, |found: &Captures| {
        found.get(1).map_or("null", |s| s.as_str()).to_owned()
    });
    let json: Value = serde_json::from_str(&text).ok()?;
    let status = json["status"].as_str().unwrap_or_default().trim();
    let unfinished = [
        "failed",
        "error",
        "cancelled",
        "canceled",
        "timeout",
        "timed_out",
        "out_of_memory",
        "partial",
        "incomplete",
        "running",
        "pending",
        "interrupted",
    ];
    if json["final"] == false || unfinished.iter().any(|s| status.eq_ignore_ascii_case(s)) {
        return None;
    }
    let value = match field(&json, metric).or_else(|| field(&json, &format!("metrics.{metric}")))? {
        Value::String(s) => s.trim().parse().ok()?,
        v => v.as_f64()?,
    };
    Some(value).filter(|v: &f64| v.is_finite())
}

#[test]
fn a_report_gives_its_number_only_when_it_is_finished_and_finite() {
    for (text, value) in [
        (r#"{"ms": 4, "note": "a \"NaN\""}"#, Some(4.)),
        (
            r#"{"metrics": {"ms": "4.5"}, "loss": NaN, "low": -Infinity}"#,
            Some(4.5),
        ),
        (r#"{"metrics.ms": 3}"#, Some(3.)),
        (r#"{"metrics": {"ms": 1}, "ms": NaN}"#, None),
        (r#"{"ms": "inf"}"#, None),
        (r#"{"ms": 4, "status": "Running"}"#, None),
        (r#"{"ms": 4, "final": false}"#, None),
        (r#"{"ms": 4"#, None),
        (r#"{"time_ms": 4}"#, None),
    ] {
        assert_eq!(number(text, "ms"), value, "{text}");
    }
    assert_eq!(number(r#"{"run": {"ms": 2}}"#, "run.ms"), Some(2.));
}
