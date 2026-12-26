//! Read-only operations over the current repository's benchmark records.
use super::{Failure, Level, Record, Result, pair};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub fn select(rows: &mut Vec<Record>, filters: &[String]) -> Result<()> {
    if filters.len() > 16 {
        return Err(Failure::invalid("at most 16 benchmark filters"));
    }
    for filter in filters {
        let (key, value) = pair(filter)?;
        if !matches!(
            key.as_str(),
            "run"
                | "attempt"
                | "experiment"
                | "commit"
                | "tree"
                | "machine"
                | "dataset"
                | "dataset_version"
                | "seed"
                | "date"
                | "metric"
                | "project"
                | "source"
        ) {
            return Err(Failure::invalid(format!("unknown benchmark filter {key}")));
        }
        rows.retain(|r| {
            let field = match key.as_str() {
                "run" => r.id(),
                "attempt" => return r.attempt.is_some_and(|n| n.to_string() == value),
                "experiment" => r.experiment_id.as_deref(),
                "commit" => return r.commit.as_ref().is_some_and(|id| id.starts_with(&value)),
                "tree" => return r.tree.as_ref().is_some_and(|id| id.starts_with(&value)),
                "machine" => Some(r.machine.as_str()),
                "date" => {
                    return time::OffsetDateTime::from_unix_timestamp(r.started_at)
                        .is_ok_and(|t| t.date().to_string() == value);
                }
                "metric" => Some(r.metric.as_str()),
                "project" => r.repository.as_deref(),
                "source" => r.source.as_deref().and_then(|p| p.to_str()),
                _ => r.conditions.get(&key).map(String::as_str),
            };
            field == Some(value.as_str())
        });
    }
    Ok(())
}

pub const CSV: &str = "project,name,run,attempt,experiment,mlflow_run_id,commit,tree,machine,job,started_at,secs,metric,value,unit,lower,exit,partial,conditions,manifest";

pub fn csv(r: &Record) -> String {
    // Keep untrusted labels inert in spreadsheet readers. Numbers are formatted
    // separately so that a negative value remains a number.
    let cell = |s: &str| {
        let prefix = if s.trim_start().starts_with(['=', '+', '-', '@']) {
            "'"
        } else {
            ""
        };
        format!("\"{prefix}{}\"", s.replace('"', "\"\""))
    };
    let opt = |s: &Option<String>| cell(s.as_deref().unwrap_or_default());
    [
        opt(&r.repository),
        cell(&r.name),
        cell(r.id().unwrap_or_default()),
        r.attempt.map(|n| n.to_string()).unwrap_or_default(),
        opt(&r.experiment_id),
        opt(&r.mlflow_run_id),
        opt(&r.commit),
        opt(&r.tree),
        cell(&r.machine),
        opt(&r.job),
        r.started_at.to_string(),
        r.secs.to_string(),
        cell(&r.metric),
        r.value.map(|n| n.to_string()).unwrap_or_default(),
        opt(&r.unit),
        r.lower.to_string(),
        r.exit.to_string(),
        r.partial.to_string(),
        cell(&serde_json::to_string(&r.conditions).unwrap_or_default()),
        cell(
            r.manifest
                .as_deref()
                .and_then(|p| p.to_str())
                .unwrap_or_default(),
        ),
    ]
    .join(",")
}

#[derive(Serialize)]
pub struct Verdict {
    /// Kept alongside the legacy boolean so a withheld result is not a loss.
    pub status: &'static str,
    pub passed: bool,
    pub details: Vec<String>,
}

fn measurement<'a>(rows: &'a [Record], key: &str) -> Result<BTreeMap<&'a str, &'a Record>> {
    let (id, attempt) = match key.split_once('@') {
        Some((id, at)) => (
            id,
            Some(
                at.parse::<i64>()
                    .map_err(|_| Failure::invalid("use ID@ATTEMPT"))?,
            ),
        ),
        None => (key, None),
    };
    let mut seen = BTreeMap::new();
    let mut attempts = BTreeSet::new();
    for row in rows
        .iter()
        .filter(|r| r.id() == Some(id) && (attempt.is_none() || attempt == r.attempt))
    {
        attempts.insert(row.attempt);
        if attempts.len() > 1 || seen.insert(row.metric.as_str(), row).is_some() {
            return Err(Failure::invalid("more than one reading, use ID@ATTEMPT"));
        }
    }
    if seen.is_empty() {
        return Err(Failure::invalid(format!(
            "no measurement {key} in this benchmark"
        )));
    }
    Ok(seen)
}

/// Each metric must be comparable, meet every goal, and stay within the
/// allowed loss in its own units. The default permits no loss.
pub fn assess(
    rows: &[Record],
    baseline: &str,
    candidate: &str,
    targets: &[String],
) -> Result<Verdict> {
    if baseline == candidate {
        return Err(Failure::invalid("the two measurement IDs must differ"));
    }
    let before = measurement(rows, baseline)?;
    let after = measurement(rows, candidate)?;
    if before
        .values()
        .next()
        .is_some_and(|one| after.values().any(|other| std::ptr::eq(*one, *other)))
    {
        return Err(Failure::invalid(
            "the same measurement cannot serve both roles",
        ));
    }
    if targets.len() > 32 {
        return Err(Failure::invalid("at most 32 benchmark targets"));
    }
    let mut goals = BTreeMap::new();
    let bad =
        || Failure::invalid("use METRIC=min:VALUE, max:VALUE, gain:PERCENT or tolerance:VALUE");
    for target in targets {
        let (metric, spec) = target.split_once('=').ok_or_else(bad)?;
        let (op, text) = spec.split_once(':').ok_or_else(bad)?;
        let limit = text
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(bad)?;
        if !matches!(op, "min" | "max" | "gain" | "tolerance")
            || (matches!(op, "gain" | "tolerance") && limit < 0.0)
            || goals
                .entry(metric)
                .or_insert_with(BTreeMap::new)
                .insert(op, limit)
                .is_some()
        {
            return Err(bad());
        }
    }
    let mut passed = true;
    let mut eligibility = Level::Comparable;
    let mut details = Vec::new();
    let metrics: BTreeSet<_> = before
        .keys()
        .chain(after.keys())
        .chain(goals.keys())
        .copied()
        .collect();
    for metric in metrics {
        let (Some(&a), Some(&b)) = (before.get(metric), after.get(metric)) else {
            details.push(format!("{metric} missing from one or both measurements"));
            eligibility = eligibility.min(Level::Unknown);
            passed = false;
            continue;
        };
        let (level, why) = super::judge_pair(a, b);
        let values = a.value.zip(b.value).filter(|_| level == Level::Comparable);
        let Some((old, new)) = values else {
            eligibility = eligibility.min(level);
            let reason = format!("{} ({})", level.words(), why.join(", "));
            details.push(format!("{metric} {reason}"));
            passed = false;
            continue;
        };
        let change = if b.lower { old - new } else { new - old };
        let limit = |op: &str| goals.get(metric)?.get(op).copied();
        let gain = 100.0 * (change / old.abs());
        let ok = change.is_finite()
            && change >= -limit("tolerance").unwrap_or(0.0)
            && limit("min").is_none_or(|v| new >= v)
            && limit("max").is_none_or(|v| new <= v)
            && limit("gain").is_none_or(|v| gain.is_finite() && gain >= v);
        passed &= ok;
        let state = if ok { "passed" } else { "missed target" };
        details.push(format!(
            "{metric} {old} -> {new}{} ({state})",
            b.unit.as_deref().unwrap_or("")
        ));
    }
    let status = match eligibility {
        Level::Incomparable => "incomparable",
        Level::Unknown | Level::PartiallyComparable => "insufficient_evidence",
        Level::Comparable if passed => "passed",
        Level::Comparable => "failed",
    };
    Ok(Verdict {
        status,
        passed,
        details,
    })
}
