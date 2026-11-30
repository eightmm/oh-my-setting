//! Recorded evidence only. Missing samples never become zero-valued measurements.
use crate::value::text;
use crate::{Error, Result, Value, require};
use oms_command_telemetry::store::{
    MAX_INPUT_BYTES, StoreError,
    usage::{self, Projection},
};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// One strict receipt projection, reused only at the same repository generation.
#[derive(Default)]
pub struct ReceiptTokensCache {
    entry: Option<(ReceiptGeneration, BTreeMap<String, ReceiptAttempt>)>,
}

struct ReceiptGeneration {
    repo: PathBuf,
    chain: Vec<Stat>,
    /// Optional supplemental evidence refreshes the cache but never gates it.
    supplement: Supplement,
}

/// What the generation proves about the optional supplement.
enum Supplement {
    /// Proven absent (ENOENT).
    Missing,
    /// A bounded, owned, single-link regular file with this identity.
    Observed(Stat),
    /// Unsafe, oversized or unreadable: no proof, so never reusable.
    Unproven,
}

impl ReceiptGeneration {
    fn read(repo: &Path) -> Option<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut fd = fs::open(repo, flags, Mode::empty()).ok()?;
        let mut chain = vec![fs::fstat(&fd).ok()?];
        let receipt = Path::new(usage::RECEIPTS);
        for component in receipt.parent()?.components() {
            let std::path::Component::Normal(name) = component else {
                return None;
            };
            fd = fs::openat(&fd, name, flags, Mode::empty()).ok()?;
            chain.push(fs::fstat(&fd).ok()?);
        }
        let leaf = fs::statat(&fd, receipt.file_name()?, AtFlags::SYMLINK_NOFOLLOW).ok()?;
        if FileType::from_raw_mode(leaf.st_mode) != FileType::RegularFile
            || leaf.st_nlink != 1
            || leaf.st_uid != rustix::process::getuid().as_raw()
            || usize::try_from(leaf.st_size).ok()? > MAX_INPUT_BYTES
        {
            return None;
        }
        chain.push(leaf);
        let supplement = match fs::statat(
            &fd,
            Path::new(usage::REASONING).file_name()?,
            AtFlags::SYMLINK_NOFOLLOW,
        ) {
            Err(rustix::io::Errno::NOENT) => Supplement::Missing,
            Ok(stat)
                if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                    && stat.st_nlink == 1
                    && stat.st_uid == rustix::process::getuid().as_raw()
                    && usize::try_from(stat.st_size)
                        .is_ok_and(|size| size <= usage::MAX_REASONING_BYTES) =>
            {
                Supplement::Observed(stat)
            }
            _ => Supplement::Unproven,
        };
        Some(Self {
            repo: repo.to_owned(),
            chain,
            supplement,
        })
    }
}

fn same_stat(before: &Stat, after: &Stat) -> bool {
    before.st_dev == after.st_dev
        && before.st_ino == after.st_ino
        && before.st_size == after.st_size
        && before.st_mtime == after.st_mtime
        && before.st_mtime_nsec == after.st_mtime_nsec
        && before.st_ctime == after.st_ctime
        && before.st_ctime_nsec == after.st_ctime_nsec
        && before.st_nlink == after.st_nlink
        && before.st_mode == after.st_mode
        && before.st_uid == after.st_uid
}

impl ReceiptGeneration {
    fn same_core(&self, other: &Self) -> bool {
        self.repo == other.repo
            && self.chain.len() == other.chain.len()
            && self
                .chain
                .iter()
                .zip(&other.chain)
                .all(|(before, after)| same_stat(before, after))
    }

    /// Reuse requires proof about the supplement on both sides.
    fn reusable(&self, other: &Self) -> bool {
        self.same_core(other)
            && match (&self.supplement, &other.supplement) {
                (Supplement::Missing, Supplement::Missing) => true,
                (Supplement::Observed(before), Supplement::Observed(after)) => {
                    same_stat(before, after)
                }
                _ => false,
            }
    }
}

struct ReceiptSum {
    reported: usize,
    sum: Option<u64>,
}

impl Default for ReceiptSum {
    fn default() -> Self {
        Self {
            reported: 0,
            sum: Some(0),
        }
    }
}

impl ReceiptSum {
    fn observe(&mut self, next: Option<u64>) {
        if let Some(next) = next {
            self.reported += 1;
            self.sum = self.sum.and_then(|sum| sum.checked_add(next));
        }
    }

    fn complete(&self, calls: usize) -> Option<u64> {
        (self.reported == calls).then_some(self.sum).flatten()
    }
}

#[derive(Default)]
struct ReceiptComponents {
    calls: usize,
    input_basis: Option<bool>,
    counters: [ReceiptSum; 4],
}

impl ReceiptComponents {
    fn observe(&mut self, attributed: usage::AttributedUsage, input_basis: Option<bool>) {
        if attributed.input_tokens.is_some() {
            // A missing input affects coverage but introduces no competing basis.
            self.input_basis = if self.counters[0].reported == 0 || self.input_basis == input_basis
            {
                input_basis
            } else {
                None
            };
        }
        self.calls += 1;
        for (sum, tokens) in self.counters.iter_mut().zip([
            attributed.input_tokens,
            attributed.output_tokens,
            attributed.cache_read_tokens,
            attributed.cache_write_tokens,
        ]) {
            sum.observe(tokens);
        }
    }

    fn snapshot(&self) -> Value {
        let [input, output, read, write] = &self.counters;
        let complete = |sum: &ReceiptSum| sum.complete(self.calls);
        let comparable = self.calls == 1 || self.input_basis.is_some();
        let input_reported = if comparable { input.reported } else { 0 };
        json!({
            "input": comparable.then(|| complete(input)).flatten(),
            "output": complete(output), "cache_read": complete(read),
            "cache_write": complete(write), "calls": self.calls,
            "reported": {"input": input_reported, "output": output.reported,
                "cache_read": read.reported, "cache_write": write.reported},
        })
    }
}

#[derive(Default)]
struct ReceiptAccount {
    components: ReceiptComponents,
    total: ReceiptSum,
    reasoning: ReceiptSum,
}

#[derive(Default)]
struct ReceiptProvider {
    components: ReceiptComponents,
    // Aliases describe isolated launch routes of recorded calls. Receipts carry
    // neither current home generations nor provider-reported served identities.
    launch_accounts: BTreeMap<Option<String>, ReceiptAccount>,
}

#[derive(Default)]
struct ReceiptAttempt {
    calls: usize,
    total: ReceiptSum,
    providers: BTreeMap<String, ReceiptProvider>,
}

impl ReceiptAttempt {
    fn snapshot(&self) -> Value {
        let providers: serde_json::Map<_, _> = self
            .providers
            .iter()
            .map(|(name, provider)| {
                let mut components = provider.components.snapshot();
                components["launch_accounts"] = Value::Array(
                    provider
                        .launch_accounts
                        .iter()
                        .map(|(alias, account)| {
                            let mut group = account.components.snapshot();
                            group["alias"] = json!(alias);
                            group["total"] =
                                json!(account.total.complete(account.components.calls));
                            group["reported"]["total"] = json!(account.total.reported);
                            // Reasoning is optional supplemental evidence; any call
                            // without it keeps the account's count unknown.
                            group["reasoning"] =
                                json!(account.reasoning.complete(account.components.calls));
                            group["reported"]["reasoning"] = json!(account.reasoning.reported);
                            group
                        })
                        .collect(),
                );
                (name.clone(), components)
            })
            .collect();
        json!({"total":self.total.complete(self.calls),"reported":self.total.reported,
            "calls":self.calls,"providers":providers})
    }
}

/// The desktop usage drawer reads the same verified ledger generation for
/// lifetime physical-call accounting and its bounded list of attempt details.
pub fn desktop_receipts<'a>(
    repo: &Path,
    attempts: impl IntoIterator<Item = &'a str>,
    stop: &AtomicBool,
) -> Option<(serde_json::Map<String, Value>, Value)> {
    let mut cache = ReceiptTokensCache::default();
    let mut lifetime = Value::Null;
    let by_attempt = cache.refresh(repo, stop, |root| {
        let projection = usage::load(root)?;
        lifetime = provider_receipts(&projection);
        Ok(projection)
    })?;
    let attempts = attempts
        .into_iter()
        .filter_map(|id| Some((id.to_owned(), by_attempt.get(id)?.snapshot())))
        .collect();
    Some((attempts, lifetime))
}

fn provider_receipts(projection: &Projection) -> Value {
    #[derive(Default)]
    struct Provider {
        calls: usize,
        tokens: ReceiptSum,
        cost: ReceiptSum,
        estimate: ReceiptSum,
    }
    let subtotal = |sum: &ReceiptSum| (sum.reported > 0).then_some(sum.sum).flatten();
    let mut groups = BTreeMap::<&str, Provider>::new();
    for call in &projection.calls {
        let group = groups.entry(&call.receipt.identity.provider).or_default();
        group.calls += 1;
        group.tokens.observe(call.tokens);
        match call.receipt.cost {
            usage::Cost::Reported(_) => group.cost.observe(call.cost_microusd),
            usage::Cost::ProviderEstimate(_) => group.estimate.observe(call.cost_microusd),
            _ => {}
        }
    }
    Value::Array(groups.into_iter().map(|(provider,g)|json!({
        "provider":provider,"calls":g.calls,"tokens":subtotal(&g.tokens),"tokenReports":g.tokens.reported,
        "reportedCostMicrousd":subtotal(&g.cost),"reportedCostCalls":g.cost.reported,
        "estimatedCostMicrousd":subtotal(&g.estimate),"estimatedCostCalls":g.estimate.reported
    })).collect())
}

impl ReceiptTokensCache {
    /// Select only requested attempt IDs for a private Board snapshot. The
    /// repository must be the collector's canonical state root.
    pub fn for_attempts<'a>(
        &mut self,
        repo: &Path,
        attempts: impl IntoIterator<Item = &'a str>,
        stop: &AtomicBool,
    ) -> Option<serde_json::Map<String, Value>> {
        let by_attempt = self.refresh(repo, stop, usage::load)?;
        Some(
            attempts
                .into_iter()
                .filter_map(|id| Some((id.to_owned(), by_attempt.get(id)?.snapshot())))
                .collect(),
        )
    }

    fn refresh(
        &mut self,
        repo: &Path,
        stop: &AtomicBool,
        load: impl FnOnce(&Path) -> std::result::Result<Projection, StoreError>,
    ) -> Option<&BTreeMap<String, ReceiptAttempt>> {
        let prior = self.entry.take();
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let before = ReceiptGeneration::read(repo)?;
        let by_attempt = match prior {
            Some((stamp, by_attempt)) if stamp.reusable(&before) => by_attempt,
            _ => {
                let mut by_attempt = BTreeMap::<String, ReceiptAttempt>::new();
                let projection = load(repo).ok()?;
                let mut bound = projection
                    .calls
                    .iter()
                    .map(|call| &call.receipt)
                    .filter(|receipt| receipt.identity.attempt_id.is_some());
                for call in projection.attributed_calls() {
                    let receipt = bound.next()?;
                    if receipt.identity.call_id != call.call_id {
                        return None;
                    }
                    let attempt = by_attempt.entry(call.attempt_id.to_owned()).or_default();
                    attempt.calls += 1;
                    attempt.total.observe(call.usage.total_tokens);
                    let provider = attempt
                        .providers
                        .entry(call.provider.to_owned())
                        .or_default();
                    let basis = receipt.usage.cache_in_input;
                    provider.components.observe(call.usage, basis);
                    let alias = receipt.identity.account.as_deref().filter(|alias| {
                        crate::routing::ACCOUNT_PROVIDERS.contains(&call.provider)
                            && *alias != "default"
                            && oms_command_peer::providers::account_id(alias).is_ok()
                    });
                    let account = provider
                        .launch_accounts
                        .entry(alias.map(str::to_owned))
                        .or_default();
                    account.components.observe(call.usage, basis);
                    account.total.observe(call.usage.total_tokens);
                    account.reasoning.observe(call.usage.reasoning_tokens);
                }
                if bound.next().is_some() {
                    return None;
                }
                by_attempt
            }
        };
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let mut before = before;
        let after = ReceiptGeneration::read(repo)?;
        if !before.same_core(&after) {
            return None;
        }
        // Core usage is proven stable; a supplement that moved or was never
        // proven only drops reasoning and forces a reparse next time.
        if !before.reusable(&after) {
            before.supplement = Supplement::Unproven;
        }
        Some(&self.entry.insert((before, by_attempt)).1)
    }
}

pub fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite() && *v >= 0.0)
}
pub fn percent(value: &Value) -> Option<u8> {
    let n = number(value)?;
    if n > 100.0 {
        None
    } else {
        Some(n.round_ties_even() as u8)
    }
}
pub fn stamp(value: &Value) -> Option<f64> {
    if let Some(v) = number(value) {
        return Some(v);
    }
    let raw = value.as_str()?;
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|v| v.timestamp_millis() as f64 / 1000.0)
        .ok()
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S")
                .ok()
                .map(|v| v.and_utc().timestamp() as f64)
        })
}
pub fn duration(raw: &str) -> Result<f64> {
    let found = regex::Regex::new(r"^([0-9]+(?:\.[0-9]+)?)(s|m|h|d|w)$").map_err(Error::new)?;
    let found = found.captures(raw).ok_or_else(|| {
        Error::new("--since must be a positive finite duration such as 30m, 2h or 7d")
    })?;
    let amount = found[1].parse::<f64>().map_err(Error::new)?;
    let scale = match &found[2] {
        "s" => 1.,
        "m" => 60.,
        "h" => 3600.,
        "d" => 86400.,
        _ => 604800.,
    };
    let seconds = amount * scale;
    require(
        seconds.is_finite() && seconds > 0.,
        "--since duration is outside the supported time range",
    )?;
    Ok(seconds)
}
pub fn five_hour(row: &Value, now: f64) -> Option<(u8, f64)> {
    let used = percent(&row["five_hour_used"])?;
    let reset = stamp(&row["five_hour_resets_at"])?;
    if reset <= now {
        None
    } else {
        Some((100 - used, reset - now))
    }
}
pub fn full_five_hour(row: &Value, now: f64) -> bool {
    // A null short-window field falls back to the row's own provenance.
    let field = |key| row.get(key).filter(|value: &&Value| !value.is_null());
    let observed = field("five_hour_observed_at")
        .or_else(|| field("observed_at"))
        .or_else(|| field("timestamp"));
    field("five_hour_source").unwrap_or(&row["source"]) != "cache stale"
        && number(&row["five_hour_used"]).is_some_and(|used| (100.0..=100.0).contains(&used))
        && stamp(&row["five_hour_resets_at"])
            .is_some_and(|reset| reset > now && reset <= now + 18000.0)
        && observed
            .and_then(stamp)
            .is_some_and(|t| t < now + 1.0 && t >= 0.0 && now - t <= 604800.0)
}
pub fn quota_bar(left: u8, width: usize) -> String {
    let count = ((left.min(100) as usize * width + 50) / 100).min(width);
    format!("{}{}", "#".repeat(count), "-".repeat(width - count))
}
pub fn percentile(values: &[f64], percent: u8) -> Option<f64> {
    if values.is_empty() || percent > 100 || values.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let index = (sorted.len() - 1) as f64 * f64::from(percent) / 100.;
    let lower = index.floor() as usize;
    let upper = index.ceil() as usize;
    Some(sorted[lower] + (sorted[upper] - sorted[lower]) * (index - lower as f64))
}
#[derive(Clone, Debug)]
pub struct MetricInputs<'a> {
    pub attempts: &'a [Value],
    pub artifacts: &'a [Value],
    pub tasks: &'a [Value],
    pub since: Option<&'a str>,
    pub now: f64,
    pub min_samples: usize,
    pub incomplete_reasons: Vec<String>,
}
pub fn aggregate(input: &MetricInputs<'_>) -> Result<Value> {
    require(
        input.now.is_finite() && input.now >= 0. && input.min_samples > 0,
        "invalid metrics clock/sample bound",
    )?;
    let cutoff = input
        .since
        .map(duration)
        .transpose()?
        .map(|v| input.now - v);
    require(
        cutoff.is_none_or(f64::is_finite),
        "--since duration is outside supported range",
    )?;
    let in_window = |v: &Value| cutoff.is_none_or(|c| stamp(v).is_some_and(|v| v >= c));
    let calls: Vec<_> = input
        .attempts
        .iter()
        .filter(|v| {
            !text(v, "task_id").starts_with("preflight-")
                && v["refs"]["panel_role"] == "worker"
                && v["refs"]["panel_access"] == "write"
                && in_window(&v["created_at"])
        })
        .collect();
    let mut by_task: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    let mut by_provider: BTreeMap<String, usize> = BTreeMap::new();
    for call in &calls {
        by_task.entry(text(call, "task_id")).or_default().push(call);
        *by_provider.entry(text(call, "provider")).or_default() += 1;
    }
    let done = calls.iter().filter(|v| v["state"] == "done").count();
    let failed = calls
        .iter()
        .filter(|v| ["failed", "timed_out", "abandoned"].contains(&text(v, "state").as_str()))
        .count();
    let terminal = done + failed;
    let durations: Vec<_> = calls
        .iter()
        .filter_map(|v| {
            if v["terminal"] != true {
                return None;
            }
            let elapsed = stamp(&v["updated_at"])? - stamp(&v["created_at"])?;
            (elapsed >= 0.0).then_some(elapsed)
        })
        .collect();
    let rounds = by_task
        .values()
        .map(|v| v.len().saturating_sub(1))
        .sum::<usize>();
    let reviewed: BTreeSet<_> = input
        .artifacts
        .iter()
        .filter(|v| {
            ["peer-review", "review"].contains(&text(v, "kind").as_str())
                && in_window(&v["timestamp"])
        })
        .filter_map(|v| v["task_id"].as_str())
        .collect();
    let tasks_done = input
        .tasks
        .iter()
        .filter(|v| v["state"] == "done" && in_window(&v["updated_at"]))
        .count();
    let mut incomplete = input.incomplete_reasons.clone();
    if input.attempts.len() >= 1000 {
        incomplete.push("lifecycle history reached bounded acquisition limit".into());
    }
    let rate = (terminal >= input.min_samples).then(|| done as f64 / terminal as f64);
    Ok(
        serde_json::json!({"schema":1,"kind":"oms-panel-metrics","generated_at":crate::now(),"since":input.since,
        "incomplete":!incomplete.is_empty(),"incomplete_reasons":incomplete,"min_samples":input.min_samples,
        "implementation":{"calls":calls.len(),"tasks":by_task.len(),"completed":done,"failed":failed,
            "rework_rounds":rounds,"success_rate":rate,"samples":terminal,"by_provider":by_provider},
        "review":{"tasks_with_recorded_review":reviewed.len()},"plan":{"completed":tasks_done},
        "duration":{"samples":durations.len(),"p50":percentile(&durations,50),"p90":percentile(&durations,90)}}),
    )
}
pub fn metrics_text(report: &Value) -> String {
    format!(
        "Implementation: {} calls, {} completed, {} failed; {} additional rounds{}",
        report["implementation"]["calls"],
        report["implementation"]["completed"],
        report["implementation"]["failed"],
        report["implementation"]["rework_rounds"],
        if report["incomplete"] == true {
            " (partial evidence)"
        } else {
            ""
        }
    )
}
pub fn collect(report: &Value) -> Value {
    let mut rows = serde_json::Map::new();
    for provider in ["codex", "claude", "antigravity", "pi"] {
        let row = &report["provider_status"][provider];
        rows.insert(provider.into(),serde_json::json!({"weekly_used":percent(&row["weekly_used"]),
            "context_left":percent(&row["context_left"]),"source":row.get("source").cloned().unwrap_or("unavailable".into())}));
    }
    Value::Object(rows)
}

pub const READING_FRESH_SECONDS: f64 = 600.0;
const CODEX_WEEK_SECONDS: f64 = 10080.0 * 60.0;
const CODEX_TAIL_BYTES: usize = 256 * 1024;
const MAX_SCAN_ENTRIES: usize = 4096;

/// Collect current local provider usage telemetry (Codex rollout logs, Claude
/// HUD cache, Antigravity OMS artifacts, and configured Codex accounts) for the
/// panel status and usage views without mutating repository state.
pub fn collect_local(
    repo: Option<&std::path::Path>,
    report: &Value,
    main_attempt: Option<&str>,
    now: f64,
) -> Value {
    let rows = repo.and_then(|r| crate::results::index_rows(r).ok());
    collect_local_with(report, main_attempt, now, rows.as_deref())
}
/// `collect_local` over artifact-index rows the caller already read.
pub fn collect_local_with(
    report: &Value,
    main_attempt: Option<&str>,
    now: f64,
    index: Option<&[Value]>,
) -> Value {
    collect_local_with_sources(report, main_attempt, now, index).0
}

/// In-memory evidence for the home that supplied each Codex quota reading.
#[derive(Clone, Default)]
pub struct CodexQuotaSources {
    ambient: Option<String>,
    accounts: BTreeMap<String, String>,
}

impl CodexQuotaSources {
    pub fn ambient_matches(&self, digest: &str) -> bool {
        self.ambient.as_deref() == Some(digest)
    }

    pub fn account_matches(&self, alias: &str, digest: &str) -> bool {
        self.accounts.get(alias).is_some_and(|home| home == digest)
    }
}

/// Collect telemetry and its non-serializable Codex source evidence together.
pub fn collect_local_with_sources(
    report: &Value,
    main_attempt: Option<&str>,
    now: f64,
    index: Option<&[Value]>,
) -> (Value, CodexQuotaSources) {
    let participants = crate::value::array(&report["room"]["participants"]);
    let mut output = serde_json::Map::new();
    let mut sources = CodexQuotaSources::default();

    for provider in ["codex", "claude"] {
        let mut mains: Vec<&Value> = participants
            .iter()
            .filter(|v| v["role"] == "main" && v["provider"] == provider)
            .collect();
        mains.sort_by_key(|row| {
            (
                main_attempt.is_some_and(|id| row["attempt_id"] == id),
                !crate::state::TERMINAL_STATES.contains(&text(row, "state").as_str()),
                text(row, "state") == "working",
                text(row, "attempt_id"),
            )
        });
        let selected = mains.last().copied();
        let mut row = serde_json::Map::new();
        row.insert(
            "source".into(),
            selected
                .filter(|m| m["consumer"].as_str().is_some_and(|c| !c.is_empty()))
                .map(|_| "unavailable".into())
                .unwrap_or_else(|| "no active consumer".into()),
        );

        if provider == "codex" {
            let CodexReadings {
                weekly_used,
                resets_at,
                observed_at,
                shorts,
                home,
            } = codex_readings(None, now, true);
            if let Some(u) = weekly_used {
                row.insert("weekly_used".into(), u.into());
                row.insert("source".into(), "session log".into());
            }
            if !shorts.is_empty() {
                if row.get("weekly_used").is_none() {
                    row.insert("source".into(), "session log".into());
                }
                if let Some(first) = shorts.first()
                    && let Some(obs) = first.get("observed_at").cloned()
                {
                    row.entry("observed_at").or_insert(obs);
                }
                insert_five_hour(&mut row, &shorts);
                row.insert("short_windows".into(), Value::Array(shorts));
            }
            if let Some(r) = resets_at {
                row.insert("weekly_resets_at".into(), r.into());
            }
            if let Some(o) = observed_at {
                row.insert("observed_at".into(), o.into());
            }
            sources.ambient = home;
        }
        account_status(provider, now, &mut row, &mut sources);

        if let Some(main) = selected {
            row.insert("participant".into(), main["participant"].clone());
            if let Some(model) = main.get("model") {
                row.insert("model".into(), model.clone());
            }
            if provider == "claude"
                && let Some(consumer) = main["consumer"].as_str()
            {
                let hud = hud_cache_reading(consumer, now);
                if let Value::Object(map) = hud {
                    for (k, v) in map {
                        row.insert(k, v);
                    }
                }
            }
            if crate::state::TERMINAL_STATES.contains(&text(main, "state").as_str()) {
                row.insert("context_left".into(), Value::Null);
            }
        }
        output.insert(provider.into(), Value::Object(row));
    }
    let mut pi = serde_json::Map::new();
    account_status("pi", now, &mut pi, &mut sources);
    if !pi.is_empty() {
        output.insert("pi".into(), Value::Object(pi));
    }

    let mut agy = serde_json::Map::new();
    agy.insert("context_left".into(), Value::Null);
    agy.insert("weekly_used".into(), Value::Null);
    agy.insert("source".into(), "unavailable".into());
    if let Some(rows) = index {
        let cutoff = now - CODEX_WEEK_SECONDS;
        let mut calls = 0u64;
        let mut input = 0u64;
        let mut input_reports = 0u64;
        let mut cache_read = 0u64;
        let mut cache_read_reports = 0u64;
        let mut out = 0u64;
        let mut output_reports = 0u64;
        for entry in rows {
            let prov = entry["provider"].as_str().unwrap_or_default();
            if prov != "antigravity" && prov != "agy" {
                continue;
            }
            let Some(ts) = stamp(&entry["ts"]) else {
                continue;
            };
            if ts < cutoff {
                continue;
            }
            calls += 1;
            let u = &entry["provider_usage"];
            if u.is_object() {
                if let Some(n) = u["input_tokens"].as_u64() {
                    input += n;
                    input_reports += 1;
                }
                if let Some(n) = u["cache_read_tokens"]
                    .as_u64()
                    .or_else(|| u["cached_tokens"].as_u64())
                {
                    cache_read += n;
                    cache_read_reports += 1;
                }
                if let Some(n) = u["output_tokens"].as_u64() {
                    out += n;
                    output_reports += 1;
                }
            }
        }
        if calls > 0 {
            let opt = |reported, sum| {
                if reported > 0 {
                    Value::from(sum)
                } else {
                    Value::Null
                }
            };
            agy.insert("calls".into(), calls.into());
            agy.insert("input_tokens".into(), opt(input_reports, input));
            agy.insert(
                "cache_read_tokens".into(),
                opt(cache_read_reports, cache_read),
            );
            agy.insert("output_tokens".into(), opt(output_reports, out));
            agy.insert("source".into(), "OMS artifacts".into());
        }
    }
    output.insert("antigravity".into(), Value::Object(agy));
    (Value::Object(output), sources)
}

/// Per-account readings and the active account label for an account-isolated
/// provider. Only Codex session logs carry per-home usage; other providers
/// report availability with `weekly_used: null`.
fn account_status(
    provider: &str,
    now: f64,
    row: &mut serde_json::Map<String, Value>,
    sources: &mut CodexQuotaSources,
) {
    let config = match crate::routing::Accounts::configured() {
        Ok(Some(config)) => config,
        Ok(None) => return,
        Err(e) => {
            row.insert("accounts_error".into(), e.message.into());
            return;
        }
    };
    let Some(config) = config.provider(provider) else {
        return;
    };
    let mut accs = serde_json::Map::new();
    let active_home =
        crate::routing::active_account_home(provider).and_then(|p| std::fs::canonicalize(p).ok());
    if provider == "codex"
        && active_home
            .as_deref()
            .map(|path| crate::digest(path.as_os_str().as_encoded_bytes()))
            != sources.ambient
    {
        sources.ambient = None;
    }
    let mut errs = Vec::new();
    for entry in &config.accounts {
        let resolved = std::fs::canonicalize(&entry.home);
        if active_home
            .as_ref()
            .is_some_and(|h| resolved.as_ref().is_ok_and(|r| r == h))
        {
            row.insert("account_label".into(), entry.id.clone().into());
        }
        match resolved {
            Ok(home_path) if crate::routing::private_home(&home_path) => {
                let CodexReadings {
                    weekly_used,
                    resets_at,
                    observed_at,
                    home,
                    shorts,
                } = if provider == "codex" {
                    codex_readings(Some(&home_path), now, false)
                } else {
                    CodexReadings::default()
                };
                let mut info = serde_json::Map::new();
                info.insert(
                    "weekly_used".into(),
                    weekly_used.map(Value::from).unwrap_or(Value::Null),
                );
                if let Some(u) = weekly_used {
                    info.insert("used".into(), u.into());
                    info.insert("source".into(), "session log".into());
                    if let Some(home) = home {
                        sources.accounts.insert(entry.id.clone(), home);
                    }
                }
                insert_five_hour(&mut info, &shorts);
                if let Some(r) = resets_at {
                    info.insert("resets_at".into(), r.into());
                }
                if let Some(o) = observed_at {
                    info.insert("observed_at".into(), o.into());
                }
                accs.insert(entry.id.clone(), Value::Object(info));
            }
            _ => {
                let msg = "account home unavailable".to_string();
                errs.push(format!("{}: {msg}", entry.id));
                accs.insert(
                    entry.id.clone(),
                    serde_json::json!({"weekly_used": null, "error": msg}),
                );
            }
        }
    }
    row.insert("accounts".into(), Value::Object(accs));
    if !errs.is_empty() {
        row.insert("accounts_error".into(), errs.join("; ").into());
    }
}

fn hud_cache_reading(consumer: &str, now: f64) -> Value {
    if !crate::hex(consumer, 32) {
        return Value::Object(serde_json::Map::new());
    }
    let folder = std::env::var_os("OMS_HUD_CACHE_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("oh-my-setting-hud"));
    let Ok(dir_meta) = std::fs::symlink_metadata(&folder) else {
        return Value::Object(serde_json::Map::new());
    };
    if !dir_meta.is_dir() || dir_meta.file_type().is_symlink() {
        return Value::Object(serde_json::Map::new());
    }
    let path = folder.join(format!("ctx-{}.json", &consumer[..24]));
    let flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::CLOEXEC;
    let Ok(fd) = rustix::fs::open(&path, flags, rustix::fs::Mode::empty()) else {
        return Value::Object(serde_json::Map::new());
    };
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let mut file = std::fs::File::from(fd);
    let Ok(meta) = file.metadata() else {
        return Value::Object(serde_json::Map::new());
    };
    if !meta.is_file() || meta.nlink() != 1 || meta.size() > 8192 {
        return Value::Object(serde_json::Map::new());
    }
    let mut buf = Vec::with_capacity(meta.size() as usize);
    if file.read_to_end(&mut buf).is_err() || buf.len() > 8192 {
        return Value::Object(serde_json::Map::new());
    }
    let Ok(data) = crate::decode(&buf, 8192) else {
        return Value::Object(serde_json::Map::new());
    };
    let Some(ts) = number(&data["ts"]) else {
        return Value::Object(serde_json::Map::new());
    };
    if ts > now {
        return Value::Object(serde_json::Map::new());
    }
    if now - ts > READING_FRESH_SECONDS {
        return serde_json::json!({"source": "cache stale", "observed_at": ts});
    }
    let mut out = serde_json::Map::new();
    out.insert("source".into(), "HUD cache".into());
    out.insert("observed_at".into(), ts.into());
    if let Some(used) = percent(&data["used_percentage"]) {
        out.insert("context_left".into(), (100 - used).into());
    }
    if let Some(fh) = data.get("five_hour") {
        if let Some(used) = percent(&fh["used_percentage"]) {
            out.insert("five_hour_used".into(), used.into());
        }
        if let Some(r) = stamp(&fh["resets_at"]) {
            out.insert("five_hour_resets_at".into(), r.into());
        }
    }
    if let Some(sd) = data.get("seven_day") {
        if let Some(used) = percent(&sd["used_percentage"]) {
            out.insert("weekly_used".into(), used.into());
        }
        if let Some(r) = stamp(&sd["resets_at"]) {
            out.insert("weekly_resets_at".into(), r.into());
        }
    }
    if let Some(usage) = data.get("current_usage").and_then(|v| v.as_object()) {
        let input_t = usage
            .get("input_tokens")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let cache_create = usage
            .get("cache_creation_input_tokens")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let cache_read = usage
            .get("cache_read_input_tokens")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let total = input_t + cache_create + cache_read;
        if total > 0.0 {
            let pct = ((cache_read * 100.0) / total).round().clamp(0.0, 100.0) as u8;
            out.insert("cache_read_share".into(), pct.into());
        }
    }
    Value::Object(out)
}

fn insert_five_hour(row: &mut serde_json::Map<String, Value>, shorts: &[Value]) {
    if let Some(window) = shorts.iter().find(|window| window["minutes"] == 300) {
        row.insert("five_hour_used".into(), window["used"].clone());
        row.insert("five_hour_resets_at".into(), window["resets_at"].clone());
        row.insert(
            "five_hour_observed_at".into(),
            window["observed_at"].clone(),
        );
    }
}

#[derive(Default)]
struct CodexReadings {
    weekly_used: Option<u8>,
    resets_at: Option<f64>,
    observed_at: Option<f64>,
    shorts: Vec<Value>,
    home: Option<String>,
}

fn codex_readings(
    explicit_home: Option<&std::path::Path>,
    now: f64,
    fallback_older: bool,
) -> CodexReadings {
    let default_home = explicit_home.is_none();
    let home = explicit_home
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("CODEX_HOME").map(std::path::PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".codex")));
    let Some(home) = home.and_then(|h| std::fs::canonicalize(h).ok()) else {
        return CodexReadings::default();
    };
    let sessions_root = home.join("sessions");
    let mut remaining = MAX_SCAN_ENTRIES;
    let mut files: Vec<(i128, u64, u64, std::path::PathBuf)> = Vec::new();
    let years = scan_filtered(&sessions_root, 4, true, &mut remaining, |name| {
        name.len() == 4 && name.bytes().all(|b| b.is_ascii_digit())
    });
    for (year, _) in years {
        let months = scan_filtered(&year, 2, true, &mut remaining, |name| {
            matches!(
                name,
                "01" | "02" | "03" | "04" | "05" | "06" | "07" | "08" | "09" | "10" | "11" | "12"
            )
        });
        for (month, _) in months {
            let days = scan_filtered(&month, 2, true, &mut remaining, |name| {
                name.len() == 2 && matches!(name.parse::<u8>(), Ok(1..=31))
            });
            for (day, _) in days {
                let mut found = scan_filtered(&day, usize::MAX, false, &mut remaining, |name| {
                    name.starts_with("rollout-") && name.ends_with(".jsonl")
                });
                for (path, meta) in found.drain(..) {
                    use std::os::unix::fs::MetadataExt;
                    let mtime = meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128;
                    files.push((mtime, meta.ino(), meta.size(), path));
                }
            }
        }
    }
    if files.is_empty() {
        return CodexReadings::default();
    }
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut best_weekly: Option<(u8, f64, Option<f64>)> = None;
    let mut newest_shorts: Vec<Value> = Vec::new();
    let mut source_proven = crate::routing::private_home(&home);
    let mut saw_limits = false;
    // Registered homes use one bounded pass; only ambient discovery probes tails.
    let limit = if fallback_older { 64 } else { 16 };
    for (idx, (mtime, ino, size, path)) in files.into_iter().take(limit).enumerate() {
        if default_home && idx == 0 && now - (mtime as f64 / 1e9) > CODEX_WEEK_SECONDS {
            break;
        }
        let route_matches = || path.canonicalize().is_ok_and(|resolved| resolved == path);
        let before = source_proven && route_matches();
        let Some((limits, observed)) = read_rate_limits(&path, ino, size, mtime) else {
            continue;
        };
        source_proven = before && route_matches();
        let first_limits = !saw_limits;
        saw_limits = true;
        if first_limits {
            let mut by_min = BTreeMap::new();
            for key in ["primary", "secondary"] {
                let w = &limits[key];
                let Some(minutes) = number(&w["window_minutes"]) else {
                    continue;
                };
                if minutes <= 0.0 || minutes == 10080.0 || minutes.fract() != 0.0 {
                    continue;
                }
                if let (Some(u), Some(r)) = (
                    number(&w["used_percent"]).filter(|u| *u <= 100.0),
                    stamp(&w["resets_at"]),
                ) && r > now
                {
                    let m = minutes as u64;
                    by_min.entry(m).or_insert_with(|| {
                        serde_json::json!({
                            "minutes": m,
                            "used": u,
                            "resets_at": r,
                            "observed_at": observed,
                        })
                    });
                }
            }
            newest_shorts = by_min.into_values().collect();
        }
        for key in ["primary", "secondary"] {
            let w = &limits[key];
            if number(&w["window_minutes"]) != Some(10080.0) {
                continue;
            }
            if let (Some(u), Some(r)) = (percent(&w["used_percent"]), number(&w["resets_at"]))
                && r > now
                && best_weekly.is_none_or(|(_, _, prev_obs)| {
                    observed.is_some_and(|o| prev_obs.is_none_or(|po| o > po))
                })
            {
                best_weekly = Some((u, r, observed));
            }
        }
        if first_limits && best_weekly.is_some() {
            break;
        }
    }
    let (weekly_used, resets_at, observed_at) = best_weekly
        .map_or((None, None, None), |(used, reset, observed)| {
            (Some(used), Some(reset), observed)
        });
    let home = (source_proven && (weekly_used.is_some() || !newest_shorts.is_empty()))
        .then(|| crate::digest(home.as_os_str().as_encoded_bytes()));
    CodexReadings {
        weekly_used,
        resets_at,
        observed_at,
        shorts: newest_shorts,
        home,
    }
}

fn scan_filtered(
    dir: &std::path::Path,
    expected_len: usize,
    want_dir: bool,
    remaining: &mut usize,
    pred: impl Fn(&str) -> bool,
) -> Vec<(std::path::PathBuf, std::fs::Metadata)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        if *remaining == 0 {
            return out;
        }
        *remaining -= 1;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if (expected_len != usize::MAX && name_str.len() != expected_len) || !pred(name_str) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if if want_dir {
            meta.is_dir()
        } else {
            meta.is_file()
        } {
            out.push((path, meta));
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out
}

/// Locate a Codex rollout by the same native-session digest the Room stores.
pub fn codex_rollout(consumer: &str) -> Option<std::path::PathBuf> {
    if !crate::hex(consumer, 32) {
        return None;
    }
    let home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".codex")))?;
    let sessions = std::fs::canonicalize(home).ok()?.join("sessions");
    if !std::fs::symlink_metadata(&sessions).ok()?.is_dir() {
        return None;
    }
    let digits = |name: &str| name.bytes().all(|b| b.is_ascii_digit());
    let mut remaining = MAX_SCAN_ENTRIES;
    for (year, _) in scan_filtered(&sessions, 4, true, &mut remaining, digits) {
        for (month, _) in scan_filtered(&year, 2, true, &mut remaining, digits) {
            for (day, _) in scan_filtered(&month, 2, true, &mut remaining, digits) {
                let found = scan_filtered(&day, usize::MAX, false, &mut remaining, |name| {
                    let Some(stem) = name
                        .strip_suffix(".jsonl")
                        .filter(|_| name.starts_with("rollout-"))
                    else {
                        return false;
                    };
                    stem.len()
                        .checked_sub(36)
                        .and_then(|start| stem.get(start..))
                        .is_some_and(|id| &crate::digest(id.as_bytes())[..32] == consumer)
                });
                if let Some((path, _)) = found.into_iter().next() {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// Read only the latest complete turn model from a bound Codex rollout.
pub fn codex_turn_model(path: &std::path::Path, consumer: &str) -> Option<String> {
    codex_turn_observations(path, consumer)?.0
}

pub fn codex_turn_observations(
    path: &std::path::Path,
    consumer: &str,
) -> Option<(Option<String>, Option<u64>, Option<f64>)> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::MetadataExt;
    const MODEL_TAIL: u64 = 1024 * 1024;
    let flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, rustix::fs::Mode::empty()).ok()?;
    let mut file = std::fs::File::from(fd);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return None;
    }
    let mut first = Vec::new();
    use std::io::BufRead;
    std::io::BufReader::new((&mut file).take(CODEX_TAIL_BYTES as u64))
        .read_until(b'\n', &mut first)
        .ok()?;
    if first.last() != Some(&b'\n') {
        return None;
    }
    let meta_row = crate::decode(&first, CODEX_TAIL_BYTES).ok()?;
    let id = meta_row["payload"]["id"].as_str()?;
    if meta_row["type"] != "session_meta" || &crate::digest(id.as_bytes())[..32] != consumer {
        return None;
    }
    let start = meta.len().saturating_sub(MODEL_TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    file.take(MODEL_TAIL).read_to_end(&mut tail).ok()?;
    let first = if start == 0 {
        Some(0)
    } else {
        tail.iter().position(|&b| b == b'\n').map(|at| at + 1)
    };
    let last = tail.iter().rposition(|&b| b == b'\n');
    let Some(complete) = first
        .zip(last)
        .and_then(|(start, end)| tail.get(start..end))
    else {
        return Some((None, None, None));
    };
    let mut model = None;
    let mut total_tokens = None;
    // The usage record's own time; file mtime moves with any later append.
    let mut tokens_at = None;
    for line in complete.rsplit(|&b| b == b'\n') {
        let is_turn = model.is_none() && line.windows(14).any(|s| s == b"\"turn_context\"");
        let is_usage =
            total_tokens.is_none() && line.windows(20).any(|s| s == b"\"token_usage_record\"");
        if !is_turn && !is_usage {
            continue;
        }
        let Ok(row) = crate::decode(line, MODEL_TAIL as usize) else {
            continue;
        };
        if is_turn
            && row["type"] == "turn_context"
            && let Some(value) = row["payload"]["model"].as_str().filter(|value| {
                !value.is_empty()
                    && value.len() <= 120
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
        {
            model = Some(value.to_owned());
        }
        if is_usage
            && row["type"] == "token_usage_record"
            && row["payload"]["thread_id"].as_str() == Some(id)
            && row["payload"]["session_id"].as_str() == Some(id)
        {
            total_tokens = row["payload"]["thread_token_usage"]["total_tokens"].as_u64();
            tokens_at = row["timestamp"]
                .as_str()
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .map(|t| t.timestamp_millis() as f64 / 1000.0);
        }
        if model.is_some() && total_tokens.is_some() {
            break;
        }
    }
    Some((model, total_tokens, tokens_at))
}

fn read_rate_limits(
    path: &std::path::Path,
    expected_ino: u64,
    expected_size: u64,
    expected_mtime: i128,
) -> Option<(Value, Option<f64>)> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::MetadataExt;
    let flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, rustix::fs::Mode::empty()).ok()?;
    let mut file = std::fs::File::from(fd);
    let meta = file.metadata().ok()?;
    let actual_mtime = meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128;
    if !meta.is_file()
        || meta.ino() != expected_ino
        || meta.size() != expected_size
        || actual_mtime != expected_mtime
    {
        return None;
    }
    let start = expected_size.saturating_sub(CODEX_TAIL_BYTES as u64);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((expected_size - start) as usize);
    file.take(CODEX_TAIL_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    let slice = if start > 0 {
        buf.iter()
            .position(|&b| b == b'\n')
            .map(|idx| &buf[idx + 1..])
            .unwrap_or(&[])
    } else {
        &buf[..]
    };
    for line in slice.rsplit(|&b| b == b'\n') {
        if line.is_empty() || !line.windows(13).any(|w| w == b"\"rate_limits\"") {
            continue;
        }
        let Ok(row) = crate::decode(line, CODEX_TAIL_BYTES) else {
            continue;
        };
        let limits = row
            .get("rate_limits")
            .or_else(|| row.get("payload").and_then(|p| p.get("rate_limits")));
        if let Some(lim) = limits
            && lim.is_object()
        {
            return Some((lim.clone(), stamp(&row["timestamp"])));
        }
    }
    None
}

#[cfg(test)]
mod receipt_token_tests {
    use super::*;
    use oms_command_telemetry::store::usage::{Cumulative, Identity, Phase, Usage};

    struct Repo(PathBuf);

    impl Repo {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "oms-receipt-tokens-{}",
                oms_command_plan::storage::random_hex(8).unwrap()
            ));
            fs::mkdir(&path, Mode::from_raw_mode(0o700)).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn registered_home_weekly_survives_newer_rollouts() {
        use std::time::{Duration, UNIX_EPOCH};

        let repo = Repo::new();
        let other = Repo::new();
        let now = 2_000_000_000.0;
        let day = repo.0.join("sessions/2033/05/18");
        std::fs::create_dir_all(&day).unwrap();
        let write = |name: &str, age: u64, row: Value| {
            let file = std::fs::File::create(day.join(format!("rollout-{name}.jsonl"))).unwrap();
            serde_json::to_writer(&file, &row).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(now as u64 - age))
                .unwrap();
        };
        let weekly = |used, observed, reset| {
            json!({
                "timestamp": observed,
                "rate_limits": {"secondary": {
                    "window_minutes": 10080, "used_percent": used, "resets_at": reset
                }}
            })
        };
        write("older", 30, weekly(31, now - 15.0, now + 3600.0));
        write("weekly", 20, weekly(42, now - 20.0, now + 3600.0));
        write("expired", 10, weekly(99, now - 10.0, now));
        for newest in [
            json!({"timestamp": now, "rate_limits": {"primary": {
                "window_minutes": 300, "used_percent": 7, "resets_at": now + 300.0
            }}}),
            json!({"type": "session_meta", "payload": {"id": "new-session"}}),
        ] {
            write("newest", 0, newest);
            let readings = codex_readings(Some(&repo.0), now, false);
            assert_eq!(readings.weekly_used, Some(31));
            assert_eq!(readings.observed_at, Some(now - 15.0));
            assert_eq!(readings.resets_at, Some(now + 3600.0));
            assert_eq!(
                readings.home,
                Some(crate::digest(repo.0.as_os_str().as_encoded_bytes()))
            );
            assert!(
                codex_readings(Some(&other.0), now, false)
                    .weekly_used
                    .is_none()
            );
        }
        for age in 0..16 {
            write(&format!("meta-{age}"), age, json!({"type": "session_meta"}));
        }
        assert!(
            codex_readings(Some(&repo.0), now, false)
                .weekly_used
                .is_none()
        );
    }

    #[test]
    fn codex_readings_discovers_older_created_active_session_and_keeps_short_window() {
        use std::time::{Duration, UNIX_EPOCH};

        let repo = Repo::new();
        let now = 2_000_000_000.0;
        let older_day = repo.0.join("sessions/2033/05/10");
        let newer_day = repo.0.join("sessions/2033/05/18");
        std::fs::create_dir_all(&older_day).unwrap();
        std::fs::create_dir_all(&newer_day).unwrap();

        let write_at = |dir: &Path, name: &str, age: u64, row: Value| {
            let file = std::fs::File::create(dir.join(format!("rollout-{name}.jsonl"))).unwrap();
            serde_json::to_writer(&file, &row).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(now as u64 - age))
                .unwrap();
        };

        // 20 newer-day rollouts that would have stopped directory traversal early under the old limit.
        for i in 0..20 {
            write_at(
                &newer_day,
                &format!("newer-{i:02}"),
                100 + i,
                json!({
                    "timestamp": now - 100.0 - i as f64,
                    "rate_limits": {"secondary": {
                        "window_minutes": 10080, "used_percent": 97, "resets_at": now + 3600.0
                    }}
                }),
            );
        }
        // Long-running session created in an earlier date directory but modified most recently.
        write_at(
            &older_day,
            "active-long",
            5,
            json!({
                "timestamp": now - 5.0,
                "rate_limits": {
                    "primary": {"window_minutes": 300, "used_percent": 12, "resets_at": now + 1800.0},
                    "secondary": {"window_minutes": 10080, "used_percent": 41, "resets_at": now + 7200.0}
                }
            }),
        );

        for fallback in [false, true] {
            let readings = codex_readings(Some(&repo.0), now, fallback);
            assert_eq!(readings.weekly_used, Some(41), "fallback={fallback}");
            assert_eq!(readings.shorts.len(), 1, "fallback={fallback}");
            assert_eq!(readings.shorts[0]["used"].as_f64(), Some(12.0));
            let mut account = serde_json::Map::new();
            insert_five_hour(&mut account, &readings.shorts);
            assert_eq!(five_hour(&Value::Object(account), now), Some((88, 1800.0)));
        }

        write_at(
            &older_day,
            "active-long",
            5,
            json!({
                "timestamp": now - 5.0,
                "rate_limits": {"primary": {"window_minutes": 300, "used_percent": 99.5, "resets_at": now + 1800.0}}
            }),
        );
        let readings = codex_readings(Some(&repo.0), now, false);
        let mut account = serde_json::Map::new();
        insert_five_hour(&mut account, &readings.shorts);
        assert!(!full_five_hour(&Value::Object(account), now));
        // Whole-second clocks still accept a reading stamped earlier in the
        // current second; a null short-window field falls back to the row.
        let row = json!({"five_hour_used": 100, "five_hour_resets_at": now + 60.0,
            "five_hour_observed_at": null, "timestamp": now + 0.5, "five_hour_source": null});
        assert!(full_five_hour(&row, now));
        let mut stale = row.clone();
        stale["source"] = json!("cache stale");
        assert!(!full_five_hour(&stale, now));

        write_at(
            &older_day,
            "active-long",
            5,
            json!({
                "timestamp": now - 5.0,
                "rate_limits": {
                    "primary": {"window_minutes": 300, "used_percent": 12, "resets_at": now + 1800.0},
                    "secondary": {"window_minutes": 10080, "used_percent": 41, "resets_at": now + 7200.0}
                }
            }),
        );

        // A freshly touched session_meta-only rollout does not hide short windows in the next rate_limits file.
        write_at(
            &newer_day,
            "touched-meta",
            1,
            json!({"type": "session_meta"}),
        );
        let readings = codex_readings(Some(&repo.0), now, false);
        assert_eq!(readings.weekly_used, Some(41));
        assert_eq!(readings.shorts.len(), 1);
        assert_eq!(readings.shorts[0]["used"].as_f64(), Some(12.0));
    }

    #[test]
    fn collect_local_keeps_unreported_agy_token_counters_null() {
        let now = 2_000_000_000.0;
        let rows = vec![
            json!({"ts": now - 60.0, "provider": "antigravity", "kind": "ask"}),
            json!({"ts": now - 30.0, "provider": "antigravity", "kind": "delegate"}),
        ];
        let status = collect_local_with(&json!({}), None, now, Some(&rows));
        let agy = &status["antigravity"];
        assert_eq!(agy["calls"], 2);
        assert!(agy["input_tokens"].is_null());
        assert!(agy["cache_read_tokens"].is_null());
        assert!(agy["output_tokens"].is_null());

        let with_usage = vec![
            json!({"ts": now - 60.0, "provider": "antigravity", "kind": "ask"}),
            json!({"ts": now - 30.0, "provider": "antigravity", "kind": "call",
                "provider_usage": {"input_tokens": 120, "cache_read_tokens": 45, "output_tokens": 30}}),
        ];
        let status = collect_local_with(&json!({}), None, now, Some(&with_usage));
        let agy = &status["antigravity"];
        assert_eq!(agy["calls"], 2);
        assert_eq!(agy["input_tokens"], 120);
        assert_eq!(agy["cache_read_tokens"], 45);
        assert_eq!(agy["output_tokens"], 30);
    }

    fn write(
        repo: &Path,
        call: &str,
        attempt: &str,
        provider: &str,
        session: Option<(&str, bool)>,
        usage: Option<Usage>,
    ) {
        write_with_alias(repo, call, attempt, provider, Some("seat"), session, usage);
    }

    fn write_with_alias(
        repo: &Path,
        call: &str,
        attempt: &str,
        provider: &str,
        alias: Option<&str>,
        session: Option<(&str, bool)>,
        usage: Option<Usage>,
    ) {
        let stop = AtomicBool::new(false);
        let mut receipt = usage::begin(
            repo,
            Identity {
                call_id: call.into(),
                operation_id: format!("op-{call}"),
                provider: provider.into(),
                account: alias.map(str::to_owned),
                attempt_id: Some(attempt.into()),
                ..Identity::default()
            },
            session.map(|(id, baseline_unknown)| Cumulative {
                session_id: id.into(),
                baseline_unknown,
            }),
            &stop,
        )
        .unwrap();
        receipt.revision = 1;
        if let Some(usage) = usage {
            receipt.phase = Phase::Final;
            receipt.usage = usage;
        } else {
            receipt.phase = Phase::Unknown;
        }
        usage::record(repo, &receipt, &stop).unwrap();
    }

    #[test]
    fn desktop_provider_totals_preserve_cost_basis_and_partial_coverage() {
        use usage::Cost;
        let repo = Repo::new();
        let stop = AtomicBool::new(false);
        for (call, cost, tokens, resumed) in [
            ("zero", Cost::Reported(0), Some(0), false),
            ("baseline", Cost::ProviderEstimate(60), Some(10), true),
            ("resume", Cost::ProviderEstimate(80), Some(15), true),
            ("missing", Cost::Unknown, None, false),
        ] {
            let mut receipt = usage::begin(
                &repo.0,
                Identity {
                    call_id: call.into(),
                    operation_id: format!("op-{call}"),
                    provider: "codex".into(),
                    ..Default::default()
                },
                resumed.then(|| Cumulative {
                    session_id: "resumed".into(),
                    baseline_unknown: true,
                }),
                &stop,
            )
            .unwrap();
            receipt.revision = 1;
            receipt.phase = if tokens.is_some() {
                Phase::Final
            } else {
                Phase::Unknown
            };
            receipt.cost = cost;
            receipt.usage.total_tokens = tokens;
            usage::record(&repo.0, &receipt, &stop).unwrap();
        }
        let totals = provider_receipts(&usage::load(&repo.0).unwrap());
        assert_eq!(
            totals[0],
            json!({"provider":"codex","calls":4,"tokens":5,"tokenReports":2,
            "reportedCostMicrousd":0,"reportedCostCalls":1,"estimatedCostMicrousd":20,"estimatedCostCalls":1})
        );
    }

    #[test]
    fn receipt_tokens_cover_exact_calls_without_mixing_provider_components() {
        let repo = Repo::new();
        let path = &repo.0;
        let codex = |input, output, read| Usage {
            input_tokens: Some(input),
            output_tokens: Some(output),
            cache_read_tokens: Some(read),
            cache_in_input: Some(true),
            ..Usage::default()
        };
        let claude = Usage {
            input_tokens: Some(6),
            output_tokens: Some(2),
            cache_read_tokens: Some(60),
            cache_write_tokens: Some(3),
            cache_in_input: Some(false),
            ..Usage::default()
        };
        let explicit = |total| Usage {
            total_tokens: Some(total),
            ..Usage::default()
        };
        for (call, attempt, provider, session, usage) in [
            (
                "fresh",
                "mixed",
                "codex",
                Some(("session", false)),
                Some(codex(50, 10, 20)),
            ),
            (
                "resume",
                "mixed",
                "codex",
                Some(("session", true)),
                Some(codex(70, 15, 28)),
            ),
            ("fallback", "mixed", "claude", None, Some(claude.clone())),
            (
                "agy",
                "mixed",
                "antigravity",
                None,
                Some(Usage {
                    input_tokens: Some(4),
                    output_tokens: Some(3),
                    cache_read_tokens: Some(1),
                    total_tokens: Some(10),
                    ..Usage::default()
                }),
            ),
            ("gap", "incomplete", "codex", Some(("session", true)), None),
            (
                "after-gap",
                "incomplete",
                "codex",
                Some(("session", true)),
                Some(codex(80, 20, 30)),
            ),
            (
                "later",
                "later",
                "codex",
                Some(("session", true)),
                Some(codex(87, 22, 31)),
            ),
            (
                "large",
                "overflow",
                "antigravity",
                None,
                Some(explicit(u64::MAX)),
            ),
            (
                "addition",
                "overflow",
                "antigravity",
                None,
                Some(explicit(1)),
            ),
            ("zero", "zero", "antigravity", None, Some(explicit(0))),
            ("inclusive", "basis", "codex", None, Some(codex(4, 2, 1))),
            ("exclusive", "basis", "codex", None, Some(claude.clone())),
            (
                "known-input",
                "unknown-basis",
                "codex",
                None,
                Some(codex(4, 2, 1)),
            ),
            (
                "unknown-input-basis",
                "unknown-basis",
                "codex",
                None,
                Some(Usage {
                    input_tokens: Some(1),
                    output_tokens: Some(2),
                    ..Usage::default()
                }),
            ),
            ("whole", "partial", "codex", None, Some(codex(4, 2, 1))),
            (
                "sparse",
                "partial",
                "codex",
                None,
                Some(Usage {
                    output_tokens: Some(5),
                    ..Usage::default()
                }),
            ),
            ("missing-input", "partial", "codex", None, None),
        ] {
            write(path, call, attempt, provider, session, usage);
        }
        for (call, alias, measurement) in [
            ("a-first", Some("seat-a"), Some(codex(4, 2, 1))),
            ("a-missing", Some("seat-a"), None),
            ("b-zero", Some("seat-b"), Some(codex(0, 0, 0))),
            ("ambient", None, Some(codex(2, 1, 0))),
            ("bad-alias", Some("claude:seat"), Some(codex(1, 1, 0))),
        ] {
            write_with_alias(path, call, "accounts", "codex", alias, None, measurement);
        }
        for (call, alias, session, baseline_unknown) in [
            ("bound-baseline", "seat-a", "named-session", false),
            ("different-account", "seat-b", "named-session", true),
            ("changed-session", "seat-a", "different-session", true),
        ] {
            let attempt = if baseline_unknown {
                "changed-generation"
            } else {
                "baseline"
            };
            write_with_alias(
                path,
                call,
                attempt,
                "codex",
                Some(alias),
                Some((session, baseline_unknown)),
                Some(codex(20, 10, 5)),
            );
        }
        write_with_alias(
            path,
            "unrequested",
            "other-room",
            "codex",
            Some("outside"),
            None,
            Some(explicit(9999)),
        );
        let attempts = [
            "mixed",
            "incomplete",
            "later",
            "overflow",
            "zero",
            "basis",
            "unknown-basis",
            "partial",
            "accounts",
            "changed-generation",
            "foreign",
        ];
        let observed = ReceiptTokensCache::default()
            .for_attempts(path, attempts, &AtomicBool::new(false))
            .unwrap();
        assert!(!observed.contains_key("foreign"));
        assert!(!observed.contains_key("other-room"));
        let mixed = &observed["mixed"];
        let mut provider_only = mixed.clone();
        for components in provider_only["providers"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            components
                .as_object_mut()
                .unwrap()
                .remove("launch_accounts");
        }
        assert_eq!(
            provider_only,
            json!({
                "total":166,"reported":4,"calls":4,
                "providers": {
                    "codex":{"input":70,"output":15,"cache_read":28,"cache_write":null,"calls":2,
                        "reported":{"input":2,"output":2,"cache_read":2,"cache_write":0}},
                    "claude":{"input":6,"output":2,"cache_read":60,"cache_write":3,"calls":1,
                        "reported":{"input":1,"output":1,"cache_read":1,"cache_write":1}},
                    "antigravity":{"input":4,"output":3,"cache_read":1,"cache_write":null,"calls":1,
                        "reported":{"input":1,"output":1,"cache_read":1,"cache_write":0}}
                }
            })
        );
        for (provider, alias, total) in [
            ("codex", json!("seat"), 85),
            ("claude", json!("seat"), 71),
            ("antigravity", Value::Null, 10),
        ] {
            let account = &mixed["providers"][provider]["launch_accounts"][0];
            assert_eq!(account["alias"], alias);
            assert_eq!(account["total"], total);
            assert!(account["reasoning"].is_null());
        }
        let accounts = observed["accounts"]["providers"]["codex"]["launch_accounts"]
            .as_array()
            .unwrap();
        assert_eq!(accounts.len(), 3);
        assert!(accounts[0]["alias"].is_null());
        assert_eq!(accounts[0]["calls"], 2);
        assert_eq!(accounts[0]["total"], 5);
        assert_eq!(accounts[1]["alias"], "seat-a");
        assert_eq!(accounts[1]["calls"], 2);
        assert!(accounts[1]["total"].is_null());
        assert_eq!(accounts[1]["reported"]["total"], 1);
        assert_eq!(accounts[2]["alias"], "seat-b");
        assert_eq!(accounts[2]["input"], 0);
        assert_eq!(accounts[2]["total"], 0);
        let changed = &observed["changed-generation"];
        assert_eq!(changed["calls"], 2);
        assert_eq!(changed["reported"], 0);
        for account in changed["providers"]["codex"]["launch_accounts"]
            .as_array()
            .unwrap()
        {
            assert_eq!(account["calls"], 1);
            assert!(account["input"].is_null());
            assert!(account["total"].is_null());
        }
        assert_eq!(observed["incomplete"]["reported"], 0);
        assert_eq!(observed["incomplete"]["calls"], 2);
        assert!(observed["incomplete"]["total"].is_null());
        assert_eq!(observed["later"]["total"], 9);
        assert_eq!(observed["overflow"]["reported"], 2);
        assert!(observed["overflow"]["total"].is_null());
        assert_eq!(observed["zero"]["total"], 0);
        assert_eq!(observed["basis"]["total"], 77);
        assert!(observed["basis"]["providers"]["codex"]["input"].is_null());
        assert_eq!(observed["basis"]["providers"]["codex"]["output"], 4);
        let sparse = &observed["partial"]["providers"]["codex"];
        assert_eq!(sparse["calls"], 3);
        assert!(sparse["input"].is_null() && sparse["output"].is_null());
        assert!(sparse["cache_read"].is_null());
        assert_eq!(
            sparse["reported"],
            json!({"input":1,"output":2,"cache_read":1,"cache_write":0})
        );
        assert_eq!(
            observed["basis"]["providers"]["codex"]["reported"]["input"],
            0
        );
        let unknown_basis = &observed["unknown-basis"]["providers"]["codex"];
        assert!(unknown_basis["input"].is_null());
        assert_eq!(unknown_basis["reported"]["input"], 0);
        assert_eq!(unknown_basis["output"], 4);
    }

    #[test]
    fn optional_reasoning_projects_per_launch_account_and_refreshes_cache() {
        let repo = Repo::new();
        let stop = AtomicBool::new(false);
        let mut cache = ReceiptTokensCache::default();
        let attempt = "attempt-reasoning";
        let mut receipts = Vec::new();
        // AGY has no launch aliases; a Codex seat in the same attempt never
        // receives guessed reasoning.
        for (call, provider, alias) in [
            ("one", "antigravity", None),
            ("two", "antigravity", None),
            ("three", "codex", Some("seat")),
        ] {
            let mut receipt = usage::begin(
                &repo.0,
                Identity {
                    call_id: call.into(),
                    operation_id: format!("op-{call}"),
                    provider: provider.into(),
                    account: alias.map(str::to_owned),
                    attempt_id: Some(attempt.into()),
                    ..Identity::default()
                },
                None,
                &stop,
            )
            .unwrap();
            receipt.revision = 1;
            receipt.phase = Phase::Final;
            receipt.usage = Usage {
                input_tokens: Some(4),
                output_tokens: Some(3),
                total_tokens: Some(10),
                ..Usage::default()
            };
            receipt.source_sha256 = Some("0f".repeat(32));
            usage::record(&repo.0, &receipt, &stop).unwrap();
            receipts.push(receipt);
        }
        let account = |cache: &mut ReceiptTokensCache, provider: &str| {
            let snapshot = cache.for_attempts(&repo.0, [attempt], &stop).unwrap();
            let [ref account] = snapshot[attempt]["providers"][provider]["launch_accounts"]
                .as_array()
                .unwrap()[..]
            else {
                panic!("expected one {provider} launch account")
            };
            account.clone()
        };
        let agy = account(&mut cache, "antigravity");
        assert!(agy["alias"].is_null() && agy["reasoning"].is_null());
        assert_eq!(agy["reported"]["reasoning"], 0);
        let core = std::fs::read(repo.0.join(usage::RECEIPTS)).unwrap();

        usage::record_reasoning(&repo.0, &receipts[0], 6, &stop).unwrap();
        let agy = account(&mut cache, "antigravity");
        assert!(agy["reasoning"].is_null(), "partial coverage stays unknown");
        assert_eq!(agy["reported"]["reasoning"], 1);
        usage::record_reasoning(&repo.0, &receipts[1], 0, &stop).unwrap();
        let agy = account(&mut cache, "antigravity");
        assert_eq!(
            (agy["reasoning"].clone(), agy["total"].clone()),
            (json!(6), json!(20))
        );
        let codex = account(&mut cache, "codex");
        assert_eq!(codex["alias"], "seat");
        assert!(codex["reasoning"].is_null());
        assert_eq!(std::fs::read(repo.0.join(usage::RECEIPTS)).unwrap(), core);
        assert!(
            cache
                .refresh(&repo.0, &stop, |_| panic!("warm cache reparsed receipts"))
                .is_some()
        );

        // Capture the valid bytes before any damage; they restore the evidence.
        let supplement = repo.0.join(usage::REASONING);
        let good = std::fs::read(&supplement).unwrap();
        assert!(good.ends_with(b"\n"));
        // A torn supplement drops reasoning only; core usage remains available.
        std::fs::write(&supplement, b"{torn").unwrap();
        let agy = account(&mut cache, "antigravity");
        assert!(agy["reasoning"].is_null());
        assert_eq!(agy["total"], 20);

        // A symlinked or unreadable supplement is unproven metadata: core totals
        // still project and reasoning stays unknown.
        let target = repo.0.join("supplement-target");
        std::fs::write(&target, &good).unwrap();
        std::fs::remove_file(&supplement).unwrap();
        std::os::unix::fs::symlink(&target, &supplement).unwrap();
        let agy = account(&mut cache, "antigravity");
        assert!(agy["reasoning"].is_null());
        assert_eq!(agy["total"], 20);
        std::fs::remove_file(&supplement).unwrap();
        std::fs::create_dir(&supplement).unwrap();
        let agy = account(&mut cache, "antigravity");
        assert!(agy["reasoning"].is_null());
        assert_eq!(agy["total"], 20);
        std::fs::remove_dir(&supplement).unwrap();

        // An oversized supplement is unproven, never reused, and drops only
        // reasoning; unproven state never poisons the warm cache afterwards.
        std::fs::write(&supplement, vec![b'\n'; usage::MAX_REASONING_BYTES + 1]).unwrap();
        let agy = account(&mut cache, "antigravity");
        assert!(agy["reasoning"].is_null());
        assert_eq!(agy["total"], 20);
        let mut reparsed = false;
        assert!(
            cache
                .refresh(&repo.0, &stop, |repo| {
                    reparsed = true;
                    usage::load(repo)
                })
                .is_some()
        );
        assert!(reparsed, "an unproven supplement is never reused");

        // Restored valid bytes are observed again; then the proven-missing
        // supplement drops them and warm entries are reusable in both states.
        std::fs::write(&supplement, &good).unwrap();
        let agy = account(&mut cache, "antigravity");
        assert_eq!(agy["reasoning"], 6);
        assert!(
            cache
                .refresh(&repo.0, &stop, |_| panic!("observed supplement reparsed"))
                .is_some()
        );
        std::fs::remove_file(&supplement).unwrap();
        let agy = account(&mut cache, "antigravity");
        assert!(agy["reasoning"].is_null());
        assert_eq!(agy["reported"]["reasoning"], 0);
        assert!(
            cache
                .refresh(&repo.0, &stop, |_| panic!("missing supplement reparsed"))
                .is_some()
        );
    }

    #[test]
    fn receipt_cache_reuses_only_the_proved_generation_and_drops_invalid_data() {
        use std::os::unix::fs::symlink;
        let repo = Repo::new();
        let stop = AtomicBool::new(false);
        let mut cache = ReceiptTokensCache::default();
        let path = repo.0.join(usage::RECEIPTS);
        let attempt = "attempt-one";
        let load = |cache: &mut ReceiptTokensCache| cache.for_attempts(&repo.0, [attempt], &stop);
        assert!(load(&mut cache).is_none());
        let record = |call, total| {
            write(
                &repo.0,
                call,
                attempt,
                "antigravity",
                None,
                Some(Usage {
                    total_tokens: Some(total),
                    ..Usage::default()
                }),
            );
        };
        record("one", 1);
        assert_eq!(load(&mut cache).unwrap()[attempt]["total"], 1);
        let warm = cache.refresh(&repo.0, &stop, |_| panic!("warm cache reparsed receipts"));
        assert_eq!(warm.unwrap()[attempt].snapshot()["total"], 1);

        record("two", 2); // Normal publication replaces the leaf.
        assert_eq!(load(&mut cache).unwrap()[attempt]["total"], 3);
        record("three", 3);
        assert!(
            cache
                .refresh(&repo.0, &stop, |repo| {
                    let snapshot = usage::load(repo);
                    record("four", 4);
                    snapshot
                })
                .is_none()
        );
        assert_eq!(load(&mut cache).unwrap()[attempt]["total"], 10);

        let other = Repo::new();
        assert!(cache.for_attempts(&other.0, [attempt], &stop).is_none());
        assert_eq!(load(&mut cache).unwrap()[attempt]["total"], 10);
        let displaced = path.with_file_name("saved-receipts");
        std::fs::rename(&path, &displaced).unwrap();
        assert!(load(&mut cache).is_none());
        symlink(&displaced, &path).unwrap();
        assert!(load(&mut cache).is_none());
        std::fs::remove_file(&path).unwrap();
        std::fs::hard_link(&displaced, &path).unwrap();
        assert!(load(&mut cache).is_none());
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"{bad receipt}").unwrap();
        assert!(load(&mut cache).is_none());
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(u64::try_from(MAX_INPUT_BYTES).unwrap() + 1)
            .unwrap();
        assert!(
            cache
                .refresh(&repo.0, &stop, |_| panic!("oversized ledger was parsed"))
                .is_none()
        );
        assert!(cache.entry.is_none());
    }
}
