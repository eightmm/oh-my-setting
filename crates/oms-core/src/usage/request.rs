//! Per-user-request reading of the rotating usage ledger. Main turns have
//! separate IDs. Run and attempt rows describe the same worker usage.
use super::{Row, append, identifier, place, record};
use crate::{
    config::RequestLimits,
    provider::Location,
    store::Store,
    types::{Action, Failure, FailureKind, Result, RunRecord, RunStatus, Usage},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    path::Path,
};

// Remember loss, not a second copy of usage. A row per root in order of
// eviction, at most one ledger file's worth. Keep IDs case sensitive.
const ROTATED: &str = "rotated-roots";
const KEEP: usize = super::MOST_BYTES as usize / 33;

/// Check every fixed-width record, even after finding the requested ID.
/// The caller must discard observations if any later record is malformed.
fn rotated(path: &Path, mut visit: impl FnMut(&[u8])) -> io::Result<()> {
    let (file, len) = match super::ledger(path, super::OFlags::RDONLY) {
        Ok(found) => found,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid rotated request IDs");
    if len > super::MOST_BYTES || !len.is_multiple_of(33) {
        return Err(invalid());
    }
    let mut ids = Vec::with_capacity(len as usize + 1);
    file.take(len + 1).read_to_end(&mut ids)?;
    if ids.len() as u64 != len {
        return Err(invalid());
    }
    for row in ids.as_chunks::<33>().0 {
        if row[32] != b'\n' || !row[..32].iter().all(u8::is_ascii_hexdigit) {
            return Err(invalid());
        }
        visit(&row[..32]);
    }
    Ok(())
}

/// Read only complete top-level request IDs. A crash can leave an
/// undecodable suffix after the ID. Never salvage amounts or infer the
/// owner from a nested field, free text or a partial identifier.
fn roots(bytes: &[u8], visit: &mut dyn FnMut(String)) {
    use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
    #[derive(Deserialize)]
    #[serde(field_identifier, rename_all = "snake_case")]
    enum Key {
        RequestRoot,
        #[serde(other)]
        Other,
    }
    struct Roots<'a>(&'a mut dyn FnMut(String));
    impl<'de> Visitor<'de> for Roots<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("usage row")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
            while let Some(key) = map.next_key::<Key>()? {
                if matches!(key, Key::RequestRoot) {
                    if let Some(id) = map.next_value::<Option<String>>()? {
                        (self.0)(id);
                    }
                } else {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(())
        }
    }
    let _ = serde_json::Deserializer::from_slice(bytes).deserialize_map(Roots(visit));
}

/// Under the append lock, publish the loss before replacing the archive.
/// A crash in between can conservatively close a budget. Only the last
/// KEEP distinct roots are protected; no recovery of lost counts.
pub(super) fn before_discard(archive: &Path) -> io::Result<()> {
    let mut lost = HashSet::new();
    let mut order = Vec::new();
    let Some(file) = super::snapshot(archive)? else {
        return Ok(());
    };
    super::scan_open(file, |line| {
        roots(line.map_or_else(|bytes| bytes, str::as_bytes), &mut |id| {
            if order.len() <= KEEP && validate(&id).is_ok() && lost.insert(id.as_bytes().to_vec()) {
                order.push(id);
            }
        });
    })?;
    if order.len() > KEEP {
        return Err(io::Error::other("oversized request archive"));
    }
    if order.is_empty() {
        return Ok(());
    }
    let path = archive.with_file_name(ROTATED);
    let mut ids = Vec::new();
    match rotated(&path, |id| {
        if !lost.contains(id) {
            ids.extend_from_slice(id);
            ids.push(b'\n');
        }
    }) {
        Ok(()) => {}
        // Invalid contents already block budgeted starts. Leave the file
        // untouched for diagnosis but don't stall unrelated usage writes.
        Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(()),
        Err(e) => return Err(e),
    };
    for id in order {
        ids.extend_from_slice(id.as_bytes());
        ids.push(b'\n');
    }
    crate::store::write_atomic(&path, &ids[ids.len().saturating_sub(KEEP * 33)..])
        .map_err(io::Error::other)
}

const INCOMPLETE: &str = "Request budget unavailable: earlier usage rotated out. No new starts.";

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
    from_result: Option<bool>,
    initial: Option<bool>,
    #[serde(default)]
    defer_budget: bool,
    usage: Option<serde_json::Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Turn {
    request_root: String,
    id: String,
    model: Option<String>,
    started_ms: i64,
    finished_ms: i64,
    compaction: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from_result: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    initial: Option<bool>,
    usage: Option<Usage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pi_total: Option<u64>,
}

pub(crate) fn turn(
    store: &Store,
    input: Observation,
    limits: RequestLimits,
) -> Result<serde_json::Value> {
    validate(&input.request_root)?;
    validate(&input.id)?;
    if input.started_ms <= 0 || input.finished_ms < input.started_ms {
        return Err(Failure::invalid("invalid turn times"));
    }
    if input.compaction && input.from_result == Some(true) {
        return Err(Failure::invalid("a compaction is not a result turn"));
    }
    if input.compaction && input.initial.is_some()
        || input.initial == Some(true) && input.from_result == Some(true)
    {
        return Err(Failure::invalid("invalid main turn position"));
    }
    let row = Turn {
        request_root: input.request_root,
        id: input.id,
        model: identifier(&input.model).then_some(input.model),
        started_ms: input.started_ms,
        finished_ms: input.finished_ms,
        compaction: input.compaction,
        from_result: input.from_result,
        initial: input.initial,
        // Same normalization as a Pi worker. Its price table is an estimate.
        usage: input.usage.as_ref().map(crate::provider::pi::tokens),
        pi_total: input
            .usage
            .as_ref()
            .and_then(|u| u.get("totalTokens")?.as_u64())
            .filter(|n| *n > 0),
    };
    let root = row.request_root.clone();
    let recorded = record(store, &Row::Turn(row));
    let mut response = serde_json::json!({"recorded":recorded});
    if recorded
        && !input.defer_budget
        && let Some(text) = budget(store, &root, limits)?
    {
        response["budget"] = text.into();
    }
    Ok(response)
}

/// Pi can record the assistant reply before its workers start, then ask
/// what remains after the tools finish. No second usage row is needed.
pub(crate) fn budget(store: &Store, root: &str, limits: RequestLimits) -> Result<Option<String>> {
    if limits == RequestLimits::default() {
        validate(root)?;
        return Ok(None);
    }
    let summary = read(store, root)?;
    Ok(Some(match summary.unavailable() {
        Some(reason) => reason.to_owned(),
        None => summary.remaining(limits).text(),
    }))
}

/// A single terminal Slurm task; a requeued array member gets a new submit time.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Allocation {
    pub task: Option<u32>,
    pub submitted: i64,
    pub gpu_seconds: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RemoteTimes {
    pub gpu_seconds: Option<u64>,
    pub queue_seconds: Option<u64>,
    pub execution_seconds: Option<u64>,
    pub preparation_ms: Option<u64>,
    pub transfer_ms: Option<u64>,
    pub attempt: Option<i64>,
}

/// Collection can finish after the last status write. Do not replay a stale
/// job status here, or allow a delayed receipt to replace a newer attempt.
pub(crate) fn collected(store: &Store, id: &str, attempt: Option<i64>, collection_ms: u64) {
    if let Ok(run) = store.load(id)
        && run.action == Action::Remote
        && let Some(request_root) = run.request_root
        && validate(&request_root).is_ok()
        && identifier(id)
    {
        record(
            store,
            &Row::Collection {
                request_root,
                id: id.into(),
                attempt,
                collection_ms,
            },
        );
    }
}

/// A requeue can invalidate a previous measurement. Keep the latest, even when unknown.
pub(crate) fn remote(
    store: &Store,
    root: &str,
    id: &str,
    times: RemoteTimes,
    allocations: Vec<Allocation>,
) {
    if validate(root).is_ok() && identifier(id) {
        record(
            store,
            &Row::Remote {
                request_root: root.into(),
                id: id.into(),
                times,
                allocations,
            },
        );
    }
}

pub(crate) fn attempt(
    store: &Store,
    root: &str,
    run: &RunRecord,
    endpoint_location: Option<Location>,
    usage: Option<&Usage>,
) {
    record(
        store,
        &Row::Attempt {
            request_root: root.into(),
            id: run.id.clone(),
            number: run.attempts.len(),
            provider: run.provider.clone(),
            endpoint_location,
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
    input_excluding_cache: Option<u64>,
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
        if !u.has_tokens() {
            self.missing += 1;
            return;
        }
        let sum = |prior: Option<u64>, count: Option<u64>| {
            let before = if self.reports == 0 { 0 } else { prior? };
            before.checked_add(count?)
        };
        self.input = sum(self.input, (!u.input_incomplete).then_some(u.input_tokens));
        self.output = sum(
            self.output,
            (!u.output_incomplete).then_some(u.output_tokens),
        );
        self.cached = sum(self.cached, u.cached_read_tokens());
        self.uncached = self.input.zip(self.cached).map(|(n, c)| n - c);
        // Spare input on another receipt cannot validate this write.
        self.cache_write = sum(self.cache_write, u.valid_write());
        self.input_excluding_cache = self
            .uncached
            .zip(self.cache_write)
            .and_then(|(n, w)| n.checked_sub(w));
        self.reports += 1;
    }
}

/// Dispatch destinations, not proof of where a service ultimately computed.
#[derive(Clone, Default, PartialEq, Debug, Serialize)]
struct Endpoints {
    local: usize,
    remote: usize,
    cloud: usize,
    unknown: usize,
}

#[derive(Clone, Default, PartialEq, Debug, Serialize)]
pub struct Summary {
    request_root: String,
    /// Positive evidence of lost rows; false is not a completeness guarantee.
    rotated: bool,
    conflicting_receipts: bool,
    /// Unreadable rows with a recoverable owner. Earlier damage can hide the ID itself.
    damaged_receipts: bool,
    turns: usize,
    compactions: usize,
    pi_total_tokens: Option<u64>,
    pi_missing_totals: usize,
    pi_total_mismatches: usize,
    workers: usize,
    budget_denied_before_start: usize,
    jobs: usize,
    job_execution_seconds: Option<u64>,
    jobs_missing_execution_seconds: usize,
    remote_runs: usize,
    remote_preparation_ms: Option<u64>,
    remote_missing_preparation_ms: usize,
    remote_transfer_ms: Option<u64>,
    remote_missing_transfer_ms: usize,
    remote_collection_ms: Option<u64>,
    remote_missing_collection_ms: usize,
    remote_queue_seconds: Option<u64>,
    remote_missing_queue_seconds: usize,
    remote_execution_seconds: Option<u64>,
    remote_missing_execution_seconds: usize,
    remote_missing_gpu_seconds: usize,
    remote_gpu_seconds: Option<u64>,
    /// Includes earlier attempts actually observed, never inferred from a requeue.
    remote_observed_gpu_seconds: Option<u64>,
    remote_observed_tasks: usize,
    remote_observed_tasks_missing_gpu_seconds: usize,
    attempts: usize,
    worker_endpoints: Endpoints,
    attempts_missing_tokens: usize,
    cancellations: usize,
    continuations: usize,
    main: Tokens,
    /// Subsets of main. Never infer position from a rotating ledger's first row.
    initial_main: Tokens,
    later_main: Tokens,
    turns_without_position: usize,
    /// Main turns started by a background result, not a claim of adoption.
    integration: Tokens,
    turns_without_origin: usize,
    worker: Tokens,
    /// Retained attempts without a terminal run, already in main_and_workers.
    #[serde(skip_serializing_if = "Option::is_none")]
    unsettled_attempts: Option<Tokens>,
    continuation: Tokens,
    /// Recorded command results, not agent self-reports or integration verdicts.
    fresh_checks: super::Share,
    continuation_checks: super::Share,
    /// Entire worker runs with a failed command. Overlaps other subsets.
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_check_workers: Option<Tokens>,
    /// Subsets of worker usage, never added to the total a second time.
    verification: Tokens,
    retry: Tokens,
    main_and_workers: Tokens,
    compaction: Tokens,
    queue_sum_secs: Option<u64>,
    execution_sum_secs: Option<u64>,
    local_missing_phases: usize,
    /// Wall clock extent of the retained rows. Parallel time counts once.
    wall_ms: Option<i64>,
    /// Actual worker admissions, including in-flight runs where a request
    /// budget reserved a place before starting. No labels or task data.
    admitted_workers: usize,
    admitted_retries: usize,
    /// Only admissions still awaiting attempt or end records. Never included in usage.
    pending_estimated_tokens: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pending_estimates_overflow: bool,
    pending_without_estimate: usize,
    #[serde(skip)]
    first_ms: Option<i64>,
    #[serde(skip)]
    tokens: u64,
    #[serde(skip)]
    admitted: HashSet<String>,
}

/// Sum only observed values. An explicit zero differs from no observation.
fn measured(values: impl Iterator<Item = Option<u64>>) -> (Option<u64>, usize) {
    let mut missing = 0;
    let mut seen = false;
    let mut sum = Some(0u64);
    for value in values {
        if let Some(n) = value {
            seen = true;
            sum = sum.and_then(|s| s.checked_add(n));
        } else {
            missing += 1;
        }
    }
    (if seen { sum } else { None }, missing)
}

pub fn read(store: &Store, root: &str) -> Result<Summary> {
    collect(pin(store, root)?, None)
}

pub(super) struct Pinned<'a> {
    root: &'a str,
    files: [Option<io::Take<std::fs::File>>; 2],
    lost: bool,
}

// Standalone readers release the lock as soon as both files are pinned.
// Admission holds its lock through collection and reservation instead.
pub(super) fn pin<'a>(store: &Store, root: &'a str) -> Result<Pinned<'a>> {
    let _guard = store.hold("usage-runs.lock", "is recording usage")?;
    pin_locked(store, root)
}

// The attempt is logged before collection and verification. Recovery can
// close an older snapshot; rotation can leave only a suffix of attempts.
// Count one whole report when it covers the other, never the sum of both.
fn reported(r: &super::Ran, subtotal: Option<Usage>) -> Usage {
    let terminal = r.usage();
    let Some(observed) = subtotal else {
        return terminal;
    };
    // Credit-only retries and saturated counters need not change either
    // token count. Keep the larger observed credit subtotal, never their sum.
    let credits = r
        .credits
        .into_iter()
        .chain(observed.credits)
        .reduce(f64::max);
    let input_incomplete = r.input_incomplete || observed.input_incomplete;
    let output_incomplete = r.output_incomplete || observed.output_incomplete;
    let (mut covering, part) = if observed.input_tokens <= r.input_tokens
        && observed.output_tokens <= r.output_tokens
    {
        (terminal, observed)
    } else if observed.input_tokens >= r.input_tokens && observed.output_tokens >= r.output_tokens {
        (observed, terminal)
    } else {
        // Neither covers the other. Retain lower bounds for admission only.
        return Usage {
            input_tokens: r.input_tokens.max(observed.input_tokens),
            output_tokens: r.output_tokens.max(observed.output_tokens),
            input_incomplete: true,
            output_incomplete: true,
            credits,
            ..Usage::default()
        };
    };
    // The additional input can only account for that many additional cache
    // reads and writes, together. Never choose a rate for contradictory data.
    let extra = i128::from(covering.input_tokens - part.input_tokens);
    let delta = |all: Option<u64>, some: Option<u64>| {
        all.zip(some)
            .map_or(0, |(a, b)| i128::from(a) - i128::from(b))
    };
    let read = delta(covering.cached_read_tokens(), part.cached_read_tokens());
    let write = delta(covering.valid_write(), part.valid_write());
    let fits = 0..=extra;
    let combined = fits.contains(&read) && fits.contains(&write) && read + write > extra;
    if combined || !fits.contains(&read) {
        covering.cached_tokens_known = Some(false);
    }
    if combined || !fits.contains(&write) {
        covering.cache_write_tokens = None;
    }
    Usage {
        credits,
        input_incomplete,
        output_incomplete,
        ..covering
    }
}

// Turns, admissions and attempt receipts are immutable, unlike terminal corrections
// or Slurm updates. Keep the first retained value for partial reporting.
fn conflicts<K, V: PartialEq>(
    entry: std::collections::hash_map::Entry<'_, K, V>,
    value: V,
) -> bool {
    use std::collections::hash_map::Entry;
    match entry {
        Entry::Occupied(previous) => previous.get() != &value,
        Entry::Vacant(slot) => {
            slot.insert(value);
            false
        }
    }
}

fn pin_locked<'a>(store: &Store, root: &'a str) -> Result<Pinned<'a>> {
    validate(root)?;
    let file = place(store, "runs.jsonl");
    let files = [
        super::snapshot(&file.with_extension("jsonl.1"))?,
        super::snapshot(&file)?,
    ];
    let mut lost = false;
    rotated(&place(store, ROTATED), |id| lost |= id == root.as_bytes())?;
    Ok(Pinned { root, files, lost })
}

pub(super) fn collect(
    Pinned { root, files, lost }: Pinned<'_>,
    mut history: Option<&mut dyn FnMut(Row)>,
) -> Result<Summary> {
    let mut runs = HashMap::new();
    let mut remote = HashMap::new();
    let mut collections = HashMap::new();
    let mut observed = HashMap::new();
    let mut turns = HashMap::new();
    let mut attempts = HashMap::new();
    let mut admissions = HashMap::new();
    let mut begin = i64::MAX;
    // Keep the admission clock independent of what can be reported.
    let mut wall_known = true;
    let mut conflicting_receipts = false;
    let mut damaged_receipts = false;
    let mut damage = |bytes: &[u8]| roots(bytes, &mut |id| damaged_receipts |= id == root);
    // Bounded by the two rotating ledger files.
    for file in files.into_iter().flatten() {
        super::scan_open(file, |line| {
            let line = match line {
                Ok(text) => text,
                Err(bytes) => return damage(bytes),
            };
            // A grouped reading also needs unrelated runs and verdicts. Skip
            // canonical request-only rows only when the ID cannot match.
            if (history.is_none() || super::request_only(line))
                && !line.as_bytes().contains(&b'\\')
                && !line.contains(root)
            {
                return;
            }
            match Row::parse(line) {
                Some(Row::Run(r)) if r.request_root.as_deref() == Some(root) => {
                    if let Some(accept) = &mut history {
                        accept(Row::Run(r.clone()));
                    }
                    runs.insert(r.id.clone(), (r, None));
                }
                Some(Row::Remote {
                    request_root,
                    id,
                    times,
                    allocations,
                }) if request_root == root => {
                    for task in allocations {
                        observed.insert((id.clone(), task.task, task.submitted), task.gpu_seconds);
                    }
                    remote.insert(id, times);
                }
                Some(Row::Collection {
                    request_root,
                    id,
                    attempt,
                    collection_ms,
                }) if request_root == root => {
                    collections.insert((id, attempt), collection_ms);
                }
                Some(Row::Turn(t)) if t.request_root == root => {
                    conflicting_receipts |= conflicts(turns.entry(t.id.clone()), t);
                }
                Some(Row::Admission {
                    request_root,
                    id,
                    number,
                    created,
                    estimated_tokens,
                }) if request_root == root => {
                    if conflicts(
                        admissions.entry((id, number)),
                        Some((created, estimated_tokens)),
                    ) {
                        conflicting_receipts = true;
                    } else {
                        wall_known &= created >= 0 && created.checked_mul(1000).is_some();
                        begin = begin.min(created.saturating_mul(1000));
                    }
                }
                Some(Row::Attempt {
                    request_root,
                    id,
                    number,
                    usage,
                    endpoint_location,
                    ..
                }) if request_root == root => {
                    conflicting_receipts |=
                        conflicts(attempts.entry((id, number)), (usage, endpoint_location));
                }
                Some(row) => {
                    if let Some(accept) = &mut history {
                        accept(row);
                    }
                }
                None => damage(line.as_bytes()),
            }
        })?;
    }
    let mut summary = Summary {
        request_root: root.into(),
        rotated: lost,
        conflicting_receipts,
        damaged_receipts,
        remote_runs: remote.len(),
        remote_observed_tasks: observed.len(),
        attempts: attempts.len(),
        ..Summary::default()
    };
    let s = &mut summary;
    (s.remote_gpu_seconds, s.remote_missing_gpu_seconds) =
        measured(remote.values().map(|r| r.gpu_seconds));
    (s.remote_queue_seconds, s.remote_missing_queue_seconds) =
        measured(remote.values().map(|r| r.queue_seconds));
    (
        s.remote_execution_seconds,
        s.remote_missing_execution_seconds,
    ) = measured(remote.values().map(|r| r.execution_seconds));
    (s.remote_preparation_ms, s.remote_missing_preparation_ms) =
        measured(remote.values().map(|r| r.preparation_ms));
    (s.remote_transfer_ms, s.remote_missing_transfer_ms) =
        measured(remote.values().map(|r| r.transfer_ms));
    (s.remote_collection_ms, s.remote_missing_collection_ms) = measured(
        remote
            .into_iter()
            .map(|(id, r)| collections.remove(&(id, r.attempt))),
    );
    (
        s.remote_observed_gpu_seconds,
        s.remote_observed_tasks_missing_gpu_seconds,
    ) = measured(observed.into_values());
    let local = runs.values().map(|(r, _)| r);
    (s.queue_sum_secs, s.local_missing_phases) =
        measured(local.clone().map(|r| Some(r.phases()?.0 as u64)));
    let execution = |r: &super::Ran| Some(r.phases()?.1 as u64);
    (s.execution_sum_secs, _) = measured(local.clone().map(execution));
    (s.job_execution_seconds, s.jobs_missing_execution_seconds) =
        measured(local.filter(|r| r.action == Action::Job).map(execution));
    (s.pi_total_tokens, s.pi_missing_totals) = measured(turns.values().map(|t| t.pi_total));
    // An admission at epoch zero does not prove a finish at epoch zero.
    let mut end = i64::MIN;
    let unique_first = turns
        .values()
        .filter(|t| t.initial == Some(true))
        .take(2)
        .count()
        == 1;
    for t in turns.values() {
        // Compare before summing: opposite discrepancies can cancel. Pi's
        // total is independent evidence, not another charge or a budget.
        if let (Some(total), Some(u)) = (t.pi_total, &t.usage)
            && u.has_tokens()
            && !u.input_incomplete
            && !u.output_incomplete
            && u.cached_read_tokens().is_some()
            && u.valid_write().is_some()
            && u.input_tokens.checked_add(u.output_tokens) != Some(total)
        {
            summary.pi_total_mismatches += 1;
        }
        wall_known &= t.started_ms > 0 && t.started_ms <= t.finished_ms;
        begin = begin.min(t.started_ms);
        end = end.max(t.finished_ms);
        if t.compaction {
            summary.compactions += 1;
            summary.compaction.add(t.usage.as_ref());
        } else {
            summary.turns += 1;
            summary.main.add(t.usage.as_ref());
            match t.initial {
                Some(true) if unique_first => summary.initial_main.add(t.usage.as_ref()),
                Some(false) => summary.later_main.add(t.usage.as_ref()),
                _ => summary.turns_without_position += 1,
            }
            match t.from_result {
                Some(true) => summary.integration.add(t.usage.as_ref()),
                Some(false) => {}
                None => summary.turns_without_origin += 1,
            }
        }
        summary.report(t.usage.as_ref());
    }
    let mut first = HashMap::new();
    // Only after checking replays can an attempt retire the estimate.
    admissions.extend(attempts.keys().cloned().map(|key| (key, None)));
    for ((id, number), reservation) in &admissions {
        if let Some((_, estimate)) = reservation
            && !runs.contains_key(id)
        {
            if let Some(n) = estimate {
                if !summary.pending_estimates_overflow {
                    summary.pending_estimated_tokens = summary
                        .pending_estimated_tokens
                        .unwrap_or(0)
                        .checked_add(*n);
                    summary.pending_estimates_overflow = summary.pending_estimated_tokens.is_none();
                }
            } else {
                summary.pending_without_estimate += 1;
            }
        }
        first
            .entry(id)
            .and_modify(|n: &mut usize| *n = (*n).min(*number))
            .or_insert(*number);
    }
    summary.admitted_retries = admissions.len().saturating_sub(first.len());
    for ((id, number), (usage, endpoint)) in attempts {
        let counts = &mut summary.worker_endpoints;
        match endpoint {
            Some(Location::Local) => counts.local += 1,
            Some(Location::Remote) => counts.remote += 1,
            Some(Location::Cloud) => counts.cloud += 1,
            None => counts.unknown += 1,
        }
        if !usage.as_ref().is_some_and(Usage::has_tokens) {
            summary.attempts_missing_tokens += 1;
        }
        if number > first[&id] {
            summary.retry.add(usage.as_ref());
        }
        if let Some((_, subtotal)) = runs.get_mut(&id) {
            if let Some(usage) = usage {
                Usage::record(subtotal, usage);
            }
        } else {
            // During verification or a retry there may be no terminal yet.
            // Use these reports for both display and admission, never both
            // these and the terminal subtotal in the same reading.
            summary
                .unsettled_attempts
                .get_or_insert_default()
                .add(usage.as_ref());
            summary.report(usage.as_ref());
        }
    }
    summary.admitted = admissions.into_keys().map(|(id, _)| id).collect();
    for (id, (r, subtotal)) in runs {
        // A terminal row may outlast the attempt and admission. Its start
        // proves one worker, not how many providers ran or retried.
        if r.started.is_some() && r.action != Action::Job {
            summary.admitted.insert(id);
        }
        wall_known &=
            r.created >= 0 && r.created <= r.finished && r.finished.checked_mul(1000).is_some();
        begin = begin.min(r.created.saturating_mul(1000));
        end = end.max(r.finished.saturating_mul(1000));
        summary.cancellations += usize::from(r.status == RunStatus::Cancelled);
        if r.action == Action::Job {
            summary.jobs += 1;
            continue;
        }
        summary.workers += 1;
        summary.continuations += usize::from(r.continues.is_some());
        let usage = reported(&r, subtotal);
        // A refused request still waited, but no report was due. Older
        // rows and contradictory evidence are never proof of a refusal.
        if r.budget_denied_before_start
            && summary.unavailable().is_none()
            && !summary.admitted.contains(&r.id)
            && r.started.is_none()
            && r.login.is_empty()
            && r.fallbacks == 0
            && r.status == RunStatus::Failed
            && r.failure == Some(FailureKind::LimitReached)
            && usage == Usage::default()
        {
            summary.budget_denied_before_start += 1;
            continue;
        }
        summary.worker.add(Some(&usage));
        summary.report(Some(&usage));
        if let Some(passed) = r.verified {
            let checks = if r.continues.is_some() {
                &mut summary.continuation_checks
            } else {
                &mut summary.fresh_checks
            };
            checks.count(passed);
            if !passed {
                summary
                    .failed_check_workers
                    .get_or_insert_default()
                    .add(Some(&usage));
            }
        }
        if r.continues.is_some() {
            summary.continuation.add(Some(&usage));
        }
        if r.action == Action::Verify {
            summary.verification.add(Some(&usage));
        }
    }
    summary.admitted_workers = summary.admitted.len();
    summary.first_ms = (begin != i64::MAX).then_some(begin);
    summary.wall_ms = (wall_known && begin <= end).then(|| end - begin);
    Ok(summary)
}

impl Summary {
    fn unavailable(&self) -> Option<&'static str> {
        if self.damaged_receipts {
            Some("Request budget unavailable: damaged or unsupported receipts. No new starts.")
        } else if self.conflicting_receipts {
            Some("Request budget unavailable: conflicting receipts. No new starts.")
        } else {
            self.rotated.then_some(INCOMPLETE)
        }
    }

    // Admission uses observed amounts, even when one side is incomplete.
    // Saturate here only: overflow cannot give a request a new allowance.
    fn report(&mut self, usage: Option<&Usage>) {
        self.main_and_workers.add(usage);
        if let Some(u) = usage {
            self.tokens = self
                .tokens
                .saturating_add(u.input_tokens)
                .saturating_add(u.output_tokens);
        }
    }

    pub fn text(&self) -> String {
        let count = |n: Option<u64>| n.map_or_else(|| "unknown".into(), |n| n.to_string());
        let used = &self.main_and_workers;
        let duration = self
            .wall_ms
            .map_or_else(|| "unknown".to_string(), |ms| format!("{ms} ms"));
        let remote = if self.remote_runs == 0 {
            String::new()
        } else {
            format!(
                " {} remote runs, task-seconds {} ({} unmeasured), scheduler queue-seconds {} ({} unmeasured), reported allocated GPU-seconds {} ({} unmeasured).",
                self.remote_runs,
                count(self.remote_execution_seconds),
                self.remote_missing_execution_seconds,
                count(self.remote_queue_seconds),
                self.remote_missing_queue_seconds,
                count(self.remote_gpu_seconds),
                self.remote_missing_gpu_seconds
            )
        };
        let e = &self.worker_endpoints;
        let mut notes = String::new();
        if self.rotated {
            notes.push_str(" Earlier request records rotated out.");
        }
        if self.damaged_receipts {
            notes.push_str(
                " Damaged or unsupported receipts: partial counts exclude unreadable rows.",
            );
        }
        if self.conflicting_receipts {
            notes.push_str(" Conflicting receipts: partial counts use the first retained report.");
        }
        if self.pending_estimates_overflow {
            notes.push_str(" Pending estimates overflowed: sum unknown, any configured token limit is exhausted.");
        }
        if self.pi_total_mismatches > 0 {
            notes.push_str(" Pi totals differ from reported token components.");
        }
        let refused = match self.budget_denied_before_start {
            0 => String::new(),
            n => format!(" Request budget refused {n} before start."),
        };
        let unsettled = self
            .unsettled_attempts
            .as_ref()
            .map_or_else(String::new, |u| {
                format!(
                    " Partial: includes attempts without a terminal run ({} reported, {} missing).",
                    u.reports, u.missing
                )
            });
        let missing = if used.missing > 0 {
            format!(
                " Missing token reports: {}; token counts are partial.",
                used.missing
            )
        } else if self.attempts_missing_tokens > 0 {
            " Some attempts lack usage; token counts are partial.".into()
        } else {
            String::new()
        };
        let mut checks = String::new();
        for (label, share) in [
            ("fresh", &self.fresh_checks),
            ("follow-up", &self.continuation_checks),
        ] {
            if share.of > 0 {
                checks.push_str(&format!(
                    " Worker checks ({label}): {}/{} passed.",
                    share.yes, share.of
                ));
            }
        }
        let endpoints = if self.attempts == 0 {
            String::new()
        } else {
            format!(
                " Worker endpoints: {} local, {} user remote, {} cloud, {} unknown (not final processing locations).",
                e.local, e.remote, e.cloud, e.unknown
            )
        };
        format!(
            "Request {} (retained results): {} main turns, {} workers ({} attempts, {} without token counts), {} jobs, wall {}. Reported input {}, cached {}, output {}.{missing}{unsettled}{refused}{remote}{endpoints}{checks}{notes}",
            self.request_root,
            self.turns,
            self.workers,
            self.attempts,
            self.attempts_missing_tokens,
            self.jobs,
            duration,
            count(used.input),
            count(used.cached),
            count(used.output)
        )
    }

    fn remaining(&self, limits: RequestLimits) -> RequestLimits {
        let elapsed = self.first_ms.map_or(0, |at| {
            crate::millis().saturating_sub(at).max(0) as u64 / 1000
        });
        RequestLimits {
            workers: limits
                .workers
                .map(|n| n.saturating_sub(self.admitted_workers as u64)),
            retries: limits
                .retries
                .map(|n| n.saturating_sub(self.admitted_retries as u64)),
            tokens: limits.tokens.map(|n| {
                if self.pending_estimates_overflow {
                    return 0;
                }
                n.saturating_sub(self.tokens)
                    .saturating_sub(self.pending_estimated_tokens.unwrap_or_default())
            }),
            seconds: limits.seconds.map(|n| n.saturating_sub(elapsed)),
        }
    }
}

impl RequestLimits {
    fn text(self) -> String {
        let values = [
            (self.workers, "workers"),
            (self.retries, "retries"),
            (self.tokens, "tokens"),
            (self.seconds, "seconds"),
        ];
        let items = values
            .into_iter()
            .filter_map(|(n, label)| Some(format!("{} {label}", n?)))
            .collect::<Vec<_>>();
        format!(
            "Remaining before new starts (reports and pending estimates): {}.",
            items.join(", ")
        )
    }
}

/// Count and reserve in a single ledger transaction shared by all cores.
/// A cancelled reservation is not refunded. In-flight work keeps its result.
pub(crate) async fn reserve(
    store: Store,
    limits: RequestLimits,
    run: RunRecord,
    estimated_tokens: Option<u64>,
) -> Result<()> {
    let Some(root) = run.request_root else {
        return Ok(());
    };
    crate::blocking(move || {
        let _guard = store.hold("usage-runs.lock", "is recording usage")?;
        let mut summary = collect(pin_locked(&store, &root)?, None)?;
        if let Some(reason) = summary.unavailable() {
            return Err(Failure::new(FailureKind::LimitReached, reason));
        }
        summary
            .first_ms
            .get_or_insert(run.created_at.saturating_mul(1000));
        let remaining = summary.remaining(limits);
        // A parked worker can outlive both ledger files. Skipped logins
        // also populate `attempts`, but only an actual start sets this time.
        let retry = run.started_at.is_some() || summary.admitted.contains(&run.id);
        if remaining.seconds == Some(0)
            || remaining.tokens == Some(0)
            || remaining
                .tokens
                .zip(estimated_tokens)
                .is_some_and(|(left, expected)| expected > left)
            || if retry {
                remaining.retries == Some(0)
            } else {
                remaining.workers == Some(0)
            }
        {
            return Err(Failure::new(
                FailureKind::LimitReached,
                format!(
                    "request budget reached. {}{}",
                    remaining.text(),
                    estimated_tokens.map_or_else(String::new, |n| format!(
                        " Estimated for this start: {n} tokens."
                    ))
                ),
            ));
        }
        let row = Row::Admission {
            request_root: root,
            id: run.id,
            number: run.attempts.len(),
            created: run.created_at,
            estimated_tokens,
        };
        if !append(&place(&store, "runs.jsonl"), &row) {
            return Err(Failure::invalid("could not reserve the request budget"));
        }
        Ok(())
    })
    .await
}
