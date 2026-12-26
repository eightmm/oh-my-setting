//! Per-user-request reading of the rotating usage ledger. Main turns have
//! separate IDs. A worker's attempts are already included in its final row.
use super::{Row, identifier, lines, place, record};
use crate::{
    store::Store,
    types::{Action, Failure, Result, RunRecord, RunStatus, Usage},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub(crate) fn validate(id: &str) -> Result<()> {
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Failure::invalid(
            "expected a 32-character hex request or turn ID",
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Observation {
    request_root: String,
    id: String,
    model: String,
    started_ms: i64,
    finished_ms: i64,
    #[serde(default)]
    compaction: bool,
    usage: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Turn {
    request_root: String,
    id: String,
    model: Option<String>,
    started_ms: i64,
    finished_ms: i64,
    compaction: bool,
    usage: Option<Usage>,
}

pub(crate) fn turn(store: &Store, input: Observation) -> Result<bool> {
    validate(&input.request_root)?;
    validate(&input.id)?;
    if input.started_ms <= 0 || input.finished_ms < input.started_ms {
        return Err(Failure::invalid("invalid turn times"));
    }
    let row = Turn {
        request_root: input.request_root,
        id: input.id,
        model: identifier(&input.model).then_some(input.model),
        started_ms: input.started_ms,
        finished_ms: input.finished_ms,
        compaction: input.compaction,
        // Same normalization as a Pi worker. Its price table is an estimate.
        usage: input.usage.as_ref().map(crate::provider::pi::tokens),
    };
    Ok(record(store, &Row::Turn(row)))
}

pub(crate) fn attempt(store: &Store, root: &str, run: &RunRecord, usage: Option<&Usage>) {
    record(
        store,
        &Row::Attempt {
            request_root: root.into(),
            id: run.id.clone(),
            number: run.attempts.len(),
            provider: run.provider.clone(),
            usage: usage.cloned(),
        },
    );
}

#[derive(Clone, Default, PartialEq, Debug, Serialize)]
struct Tokens {
    reports: usize,
    missing: usize,
    input: Option<u64>,
    output: Option<u64>,
    cached: Option<u64>,
    uncached: Option<u64>,
    cache_write: Option<u64>,
    credits: Option<f64>,
}

impl Tokens {
    fn add(&mut self, usage: Option<&Usage>) {
        let Some(u) = usage else {
            self.missing += 1;
            return;
        };
        if let Some(amount) = u.credits {
            self.credits = Usage::add_credits(self.credits, amount);
        }
        // A credits-only report, and a default initialized Pi usage block,
        // both leave token counts unknown.
        if u.input_tokens == 0 && u.output_tokens == 0 {
            self.missing += 1;
            return;
        }
        let sum = |prior: Option<u64>, count: Option<u64>| {
            let before = if self.reports == 0 { 0 } else { prior? };
            before.checked_add(count?)
        };
        self.input = sum(self.input, Some(u.input_tokens));
        self.output = sum(self.output, Some(u.output_tokens));
        self.cached = sum(self.cached, u.cached_read_tokens());
        self.uncached = self.input.zip(self.cached).map(|(n, c)| n - c);
        self.cache_write = sum(self.cache_write, u.cache_write_tokens);
        self.reports += 1;
    }
}

#[derive(Clone, Default, PartialEq, Debug, Serialize)]
pub struct Summary {
    request_root: String,
    turns: usize,
    compactions: usize,
    workers: usize,
    jobs: usize,
    attempts: usize,
    attempts_missing_tokens: usize,
    cancellations: usize,
    continuations: usize,
    main: Tokens,
    worker: Tokens,
    /// Subsets of worker usage, never added to the total a second time.
    verification: Tokens,
    retry: Tokens,
    main_and_workers: Tokens,
    compaction: Tokens,
    queue_sum_secs: i64,
    execution_sum_secs: i64,
    /// Wall clock extent of the retained rows. Parallel time counts once.
    wall_ms: Option<i64>,
}

pub fn read(store: &Store, root: &str) -> Result<Summary> {
    validate(root)?;
    let mut runs = HashMap::new();
    let mut turns = HashMap::new();
    let mut attempts = HashMap::new();
    // Bounded by the two rotating ledger files. Keep the last observation per ID.
    lines(&place(store, "runs.jsonl"), |line| {
        if !line.contains(root) {
            return;
        }
        match Row::parse(line) {
            Some(Row::Run(r)) if r.request_root.as_deref() == Some(root) => {
                runs.insert(r.id.clone(), r);
            }
            Some(Row::Turn(t)) if t.request_root == root => {
                turns.insert(t.id.clone(), t);
            }
            Some(Row::Attempt {
                request_root,
                id,
                number,
                usage,
                ..
            }) if request_root == root => {
                attempts.insert((id, number), usage);
            }
            _ => {}
        }
    });
    let mut summary = Summary {
        request_root: root.into(),
        attempts: attempts.len(),
        ..Summary::default()
    };
    let (mut begin, mut end) = (i64::MAX, 0);
    for t in turns.values() {
        begin = begin.min(t.started_ms);
        end = end.max(t.finished_ms);
        if t.compaction {
            summary.compactions += 1;
            summary.compaction.add(t.usage.as_ref());
        } else {
            summary.turns += 1;
            summary.main.add(t.usage.as_ref());
        }
        summary.main_and_workers.add(t.usage.as_ref());
    }
    for r in runs.values() {
        begin = begin.min(r.created.saturating_mul(1000));
        end = end.max(r.finished.saturating_mul(1000));
        let start = r.started.unwrap_or(r.finished);
        summary.queue_sum_secs = summary
            .queue_sum_secs
            .saturating_add(start.saturating_sub(r.created).max(0));
        summary.execution_sum_secs = summary
            .execution_sum_secs
            .saturating_add(r.finished.saturating_sub(start).max(0));
        summary.cancellations += usize::from(r.status == RunStatus::Cancelled);
        if r.action == Action::Job {
            summary.jobs += 1;
            continue;
        }
        summary.workers += 1;
        summary.continuations += usize::from(r.continues.is_some());
        let usage = Usage {
            input_tokens: r.input_tokens,
            output_tokens: r.output_tokens,
            cached_tokens: r.cached_tokens.unwrap_or_default(),
            cached_tokens_known: r.cached_tokens.map(|_| true),
            cache_write_tokens: r.cache_write_tokens,
            credits: r.credits,
        };
        summary.worker.add(Some(&usage));
        summary.main_and_workers.add(Some(&usage));
        if r.action == Action::Verify {
            summary.verification.add(Some(&usage));
        }
    }
    for ((_, number), usage) in attempts {
        if usage
            .as_ref()
            .is_none_or(|u| u.input_tokens == 0 && u.output_tokens == 0)
        {
            summary.attempts_missing_tokens += 1;
        }
        if number > 0 {
            summary.retry.add(usage.as_ref());
        }
    }
    summary.wall_ms = (begin <= end).then(|| end.saturating_sub(begin));
    Ok(summary)
}

impl Summary {
    pub fn text(&self) -> String {
        let count = |n: Option<u64>| n.map_or_else(|| "unknown".into(), |n| n.to_string());
        let used = &self.main_and_workers;
        let duration = self
            .wall_ms
            .map_or_else(|| "unknown".to_string(), |ms| format!("{ms} ms"));
        format!(
            "Request {} (retained results): {} main turns, {} workers ({} attempts, {} without token counts), {} jobs, wall {}. Reported input {}, cached {}, output {}. {} missing reports.",
            self.request_root,
            self.turns,
            self.workers,
            self.attempts,
            self.attempts_missing_tokens,
            self.jobs,
            duration,
            count(used.input),
            count(used.cached),
            count(used.output),
            used.missing
        )
    }
}
