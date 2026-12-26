//! Explicit dependencies and selective retries share the normal submission
//! lock, held-job resource check and ambiguous-submission recovery.
use super::{
    Asked, Config, Failure, Link, Phase, Progress, Project, Record, Result, Store, accounting,
    load, machines, records, slurm,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Parent {
    run: String,
    attempt: Option<i64>,
    condition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resume: Option<Resume>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Resume {
    checkpoint: Checkpoint,
    count: u32,
    pub remaining: u64,
    pub path: String,
    pub hash: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Checkpoint {
    resume: bool,
    checkpoint_id: String,
    step: u64,
    input_fingerprint: String,
    settings_fingerprint: String,
}

impl Resume {
    fn from(store: &Store, prior: &Record, job: &super::Submitted, max_hours: u64) -> Result<Self> {
        let [row] = job.rows.as_slice() else {
            return Err(Failure::invalid("resume requires a single Slurm job"));
        };
        if row.task.is_some()
            || !matches!(row.state.as_str(), "TIMEOUT" | "PREEMPTED")
            || !matches!(prior.progress, Progress::Ended(n) if n != 0)
        {
            return Err(Failure::invalid(
                "resume requires confirmed PREEMPTED or TIMEOUT",
            ));
        }
        let missing =
            || Failure::invalid("need one verified, resumable checkpoint.json in required results");
        let (path, hash, text) = super::fetch::checkpoint(store, prior).ok_or_else(missing)?;
        let checkpoint: Checkpoint = serde_json::from_str(&text).map_err(|_| missing())?;
        let fields = [
            &checkpoint.checkpoint_id,
            &checkpoint.input_fingerprint,
            &checkpoint.settings_fingerprint,
        ];
        if !checkpoint.resume
            || fields.iter().any(|s| {
                s.is_empty()
                    || s.len() > 128
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
                    || crate::scrub::redact(s) != s.as_str()
            })
        {
            return Err(missing());
        }
        let mut remaining = max_hours.saturating_mul(3600);
        let mut count = 1;
        if let Some(before) = job.resume() {
            if before.checkpoint.input_fingerprint != checkpoint.input_fingerprint
                || before.checkpoint.settings_fingerprint != checkpoint.settings_fingerprint
                || before.checkpoint.step >= checkpoint.step
            {
                return Err(Failure::invalid(
                    "checkpoint inputs changed or no forward progress",
                ));
            }
            remaining = remaining.min(before.remaining);
            count = before.count.saturating_add(1);
        }
        let spent = prior
            .ran_for()
            .and_then(|s| u64::try_from(s).ok())
            .ok_or_else(|| Failure::invalid("previous compute time unknown"))?;
        remaining = remaining.saturating_sub(spent);
        if count > 2 || remaining == 0 {
            return Err(Failure::invalid("resume budget exhausted"));
        }
        Ok(Self {
            checkpoint,
            count,
            remaining,
            path,
            hash,
        })
    }
}

impl super::Submitted {
    pub(super) fn resume(&self) -> Option<&Resume> {
        self.parent.as_ref()?.resume.as_ref()
    }
}

pub(super) async fn options(
    store: &Store,
    cfg: &Config,
    asked: &Asked<'_>,
    new: &mut Record,
) -> Result<String> {
    let (condition, id) = match (asked.retry_failed, asked.after, asked.resume_from) {
        (None, None, None) => return Ok(String::new()),
        (None, None, Some(id)) if !asked.again => ("resume", id),
        (Some(id), None, None) if !asked.again => ("retry", id),
        (None, Some(value), None) => value
            .split_once(':')
            .filter(|(mode, _)| {
                matches!(*mode, "afterok" | "afternotok" | "aftercorr" | "verified")
            })
            .ok_or_else(|| {
                Failure::invalid(
                    "use --after afterok:ID, afternotok:ID, aftercorr:ID or verified:ID",
                )
            })?,
        _ => return Err(Failure::invalid("choose one submission condition")),
    };
    let Some(job) = new.slurm.as_mut() else {
        return Err(Failure::invalid("a related job requires --submit"));
    };
    let mut prior = load(store, id)?;
    if prior.place != new.place || prior.repository.is_none() || prior.repository != new.repository
    {
        return Err(Failure::invalid(
            "the predecessor must belong to this repository",
        ));
    }
    if condition != "verified" && new.machine != prior.machine {
        return Err(Failure::invalid(
            "use verified:ID for work on another machine",
        ));
    }
    let barred = Project::load(asked.cwd)?.bars(&prior.machine);
    let machine = machines::allowed(cfg, &prior.machine, barred)?;
    let name = prior.machine.clone();
    let link = Link::new(store, &name, machine);
    accounting::predecessor(&link, &mut prior).await?;
    let parent = Parent {
        run: id.into(),
        attempt: prior.attempt(),
        condition: condition.into(),
        resume: None,
    };
    if matches!(condition, "retry" | "resume")
        && records(store).iter().any(|r| {
            r.progress != Progress::Never
                && r.slurm
                    .as_ref()
                    .and_then(|s| s.parent.as_ref())
                    .is_some_and(|prior| {
                        prior.run == parent.run
                            && prior.attempt == parent.attempt
                            && prior.condition == parent.condition
                    })
        })
    {
        return Err(Failure::invalid(
            "this attempt has already been retried; inspect its retry",
        ));
    }
    let parent = job.parent.insert(parent);
    if condition == "verified" {
        if !prior.artifacts_verified(store) {
            return Err(Failure::invalid(
                "required artifacts are not verified for this run",
            ));
        }
        return Ok(String::new());
    }
    let Some(previous) = &prior.slurm else {
        return Err(Failure::invalid("the predecessor was not a Slurm job"));
    };
    let conflicting = asked.command.split_whitespace().any(|word| {
        let word = word.trim_matches('\'');
        match condition {
            "retry" => word.starts_with("--array") || word.starts_with("-a"),
            _ => word.starts_with("--dep") || word.starts_with("-d"),
        }
    });
    if conflicting {
        return Err(Failure::invalid(
            "remove the duplicate array or dependency option",
        ));
    }
    if matches!(condition, "retry" | "resume") {
        if prior.commit.is_none()
            || prior.commit != new.commit
            || prior.inside != new.inside
            || prior.within.is_some()
            || prior.dataset.as_ref().map(|d| &d.id) != new.dataset.as_ref().map(|d| &d.id)
        {
            return Err(Failure::invalid(
                "retry needs the same code, directory and dataset",
            ));
        }
        if condition == "resume" {
            if prior.command != asked.command
                || prior.requirements != new.requirements
                || prior.tree != new.tree
                || prior.dataset.as_ref().is_some_and(|data| !data.checked)
            {
                return Err(Failure::invalid(
                    "resume requires the same command, settings and verified input",
                ));
            }
            let max_hours = machine.submit.as_ref().map_or(0, |limits| limits.max_hours);
            let resume = Resume::from(store, &prior, previous, max_hours)?;
            parent.resume = Some(resume);
            return Ok(String::new());
        }
        let tasks = failed_tasks(&prior, previous)?;
        return Ok(format!("--array={} ", tasks.join(",")));
    }
    let number = previous
        .job
        .as_deref()
        .ok_or_else(|| Failure::invalid("missing Slurm job number"))?;
    if !number.bytes().all(|b| b.is_ascii_digit())
        || number.is_empty()
        || !matches!(prior.progress, Progress::Running | Progress::Ended(_))
        || previous.held
    {
        return Err(Failure::invalid(
            "predecessor has no confirmed Slurm submission",
        ));
    }
    if condition == "afterok" && matches!(prior.progress, Progress::Ended(code) if code != 0)
        || condition == "afternotok" && prior.progress == Progress::Ended(0)
    {
        return Err(Failure::invalid(
            "predecessor did not meet the requested condition",
        ));
    }
    Ok(format!("--dependency={condition}:{number} "))
}

fn failed_tasks(prior: &Record, previous: &super::Submitted) -> Result<Vec<String>> {
    let unclear =
        || Failure::invalid("retry needs a failed array with complete per-task accounting");
    if !matches!(prior.progress, Progress::Ended(n) if n != 0) || !previous.complete_rows() {
        return Err(unclear());
    }
    let mut ids = BTreeSet::new();
    for row in &previous.rows {
        let task = row.task.as_deref().ok_or_else(unclear)?;
        match row.phase() {
            Phase::Done if row.exit.is_none() => return Err(unclear()),
            Phase::Done
                if row.exit == Some((0, 0))
                    && row
                        .step_failure(&previous.optional_steps)
                        .map_err(Failure::invalid)?
                        .is_none() =>
            {
                continue;
            }
            Phase::Cancelled => continue,
            Phase::Failed | Phase::Broken | Phase::Done => ids.extend(slurm::indices(task)),
            _ => return Err(unclear()),
        }
    }
    if ids.is_empty() || ids.len() > 1024 {
        return Err(Failure::invalid(
            "retry needs 1 to 1024 failed task indices",
        ));
    }
    Ok(ids.into_iter().map(|n| n.to_string()).collect())
}
