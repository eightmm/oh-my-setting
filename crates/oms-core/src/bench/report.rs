//! One command or fetched report can yield several measurements.
use super::{Failure, Kind, MOST_TAIL, Record, Result, parse_meta, read_fields, settle};
use crate::scrub;
use serde_json::Value;
use std::{collections::BTreeSet, io::Read, path::PathBuf};

pub struct Metric {
    pub name: String,
    pub lower: bool,
    pub kind: Option<Kind>,
    unit: Option<String>,
}

pub fn metrics(names: &[String], lower: bool, kind: Option<Kind>) -> Result<Vec<Metric>> {
    if names.len() > 32 {
        return Err(Failure::invalid("at most 32 metrics from one report"));
    }
    let mut seen = BTreeSet::new();
    let mut all = Vec::new();
    for text in names {
        let bad =
            || Failure::invalid("use distinct --metric NAME[:lower|higher[:UNIT[:speed|quality]]]");
        let mut parts = text.split(':');
        let name = parts.next().unwrap_or_default();
        if name.trim().is_empty()
            || text.len() > 200
            || text.contains(char::is_control)
            || !seen.insert(name)
        {
            return Err(bad());
        }
        let lower = match parts.next() {
            Some("lower") => true,
            Some("higher") => false,
            None => lower,
            _ => return Err(bad()),
        };
        let unit = parts
            .next()
            .filter(|s| !s.is_empty())
            .map(|s| format!(" {s}"));
        let kind = match parts.next() {
            Some("speed") => Some(Kind::Speed),
            Some("quality") => Some(Kind::Quality),
            None => kind,
            _ => return Err(bad()),
        };
        if parts.next().is_some() {
            return Err(bad());
        }
        all.push(Metric {
            name: name.to_owned(),
            lower,
            kind,
            unit,
        });
    }
    Ok(all)
}

/// Parse one bounded snapshot, even for a batch. A path on this machine
/// alone cannot establish a remote run's identity or measured values.
pub struct Report {
    path: PathBuf,
    json: Value,
    own: bool,
}

impl Report {
    pub fn read(path: PathBuf, own: bool) -> std::result::Result<Self, String> {
        let shown = path.display();
        const LIMIT: u64 = (16 * MOST_TAIL) as u64;
        let invalid = |why: String| format!("{shown} {why}: no value recorded");
        let mut text = String::new();
        let file =
            std::fs::File::open(&path).map_err(|e| invalid(format!("cannot be read ({e})")))?;
        file.take(LIMIT + 1)
            .read_to_string(&mut text)
            .map_err(|e| invalid(format!("cannot be read ({e})")))?;
        if text.len() as u64 > LIMIT {
            return Err(invalid("exceeds 16 MiB".into()));
        }
        let json = parse_meta(&text).map_err(invalid)?;
        Ok(Self { path, json, own })
    }

    fn measure(
        &self,
        record: &mut Record,
        picks: &[(String, String)],
    ) -> std::result::Result<Option<f64>, String> {
        let (conditions, value) = read_fields(&self.json, &record.metric, picks)
            .map_err(|why| format!("{} {why}: no value recorded", self.path.display()))?;
        record.conditions.extend(conditions);
        if !self.own {
            return Ok(None);
        }
        let id = |key: &str| {
            self.json[key]
                .as_str()
                .filter(|s| {
                    (1..=64).contains(&s.len())
                        && s.as_bytes()[0].is_ascii_alphanumeric()
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                        && scrub::redact(s) == *s
                })
                .map(String::from)
        };
        record.experiment_id = id("experiment_id");
        record.parent_experiment = id("parent_experiment");
        record.artifact_id = id("artifact_id");
        record.mlflow_run_id = id("mlflow_run_id");
        Ok(value)
    }
}

impl Metric {
    /// In a batch the JSON itself must contain every requested value.
    /// For one reading keep the original support for conditions-only reports.
    pub fn observe(
        &self,
        mut record: Record,
        output: &str,
        report: Option<&std::result::Result<Report, String>>,
        picks: &[(String, String)],
        batch: bool,
    ) -> (Record, Option<String>) {
        record.metric.clone_from(&self.name);
        record.kind = self.kind;
        record.lower = self.lower;

        let meta = report.map(|r| {
            r.as_ref()
                .map_err(Clone::clone)
                .and_then(|r| r.measure(&mut record, picks))
        });
        let printed = || settle(output, &record.metric, record.exit);
        let invalid = matches!(meta, Some(Err(_)));
        let source = if matches!(meta, Some(Ok(Some(_)))) {
            super::ValueSource::Report
        } else {
            super::ValueSource::Output
        };
        let (value, exit, note) = match meta {
            Some(Err(why)) => (None, 1, Some(why)),
            Some(Ok(None)) if batch => {
                (None, 1, Some(format!("{} missing from report", self.name)))
            }
            // measure returns a number only for a report this run owns.
            Some(Ok(Some(value))) => (Some((value, String::new())), 0, None),
            _ => printed(),
        };
        record.failure = value.is_none().then(|| {
            match (record.exit, invalid) {
                (0, true) => "invalid report",
                (0, false) => "missing metric",
                _ => "command failed",
            }
            .to_owned()
        });
        (record.value, record.unit) = value.unzip();
        record.value_source = record.value.map(|_| source);
        record.exit = exit;
        if let (Some(wanted), Some(unit)) = (&self.unit, &mut record.unit) {
            if !unit.is_empty() && unit.trim() != wanted.trim() {
                record.failure = Some("conflicting units".to_owned());
                record.value = None;
                record.value_source = None;
                record.unit = None;
                record.exit = 1;
                return (
                    record,
                    Some(format!("{} has another printed unit", self.name)),
                );
            }
            unit.clone_from(wanted);
        }
        (record, note)
    }
}
