//! Externally observed native sessions. No Plan, provider start or state writes.
use super::{id, matched_seed, numeric, paired_summary};
use crate::value::*;
use crate::{Result, error, require};
use oms_command_runs::statistics::mean;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const AXIS: &str = "native_collaboration";
const ARMS: [&str; 4] = ["A", "B", "C", "D"];
// Provider counters overlap (e.g. cached input). Sum a dimension across
// providers only with complete coverage, never add dimensions to infer a bill.
const COUNTERS: [&str; 6] = [
    "physical_ms",
    "input_tokens",
    "output_tokens",
    "cache_read_tokens",
    "cache_write_tokens",
    "reasoning_tokens",
];
const OBSERVED: &[&str] = &[
    "confirmed_findings",
    "false_positive_findings",
    "unresolved_blockers",
    "tool_calls",
    "lost_tasks",
    "duplicate_work",
    "time_to_progress_ms",
    "time_to_useful_result_ms",
    "nested_calls",
    "collaboration_reinstructions",
    "duplicate_executions",
    "runtime_overhead_ms",
    "peer_submit_ms",
    "peer_result_ms",
];
const METRICS: &[&str] = &[
    "verified_task_success",
    "hidden_test_pass",
    "functional_correctness",
    "result_utilization_rate",
    "useful_evidence_rate",
    "task_success",
    "verification",
    "regression",
    "elapsed_seconds",
    "first_response_ms",
    "human_interventions",
    "calls",
    "tokens",
    "cost_usd",
    "peer_calls",
    "peer_request_count",
    "successful_responses",
    "delivered_responses",
    "acknowledged_requests",
    "adopted_requests",
    "verified_adoptions",
    "useful_rate",
    "unnecessary_rate",
    "resolved_blockers",
    "recovery_attempts",
    "recovered",
    "recovery_rate",
    "external_calls",
    "concurrent_external_calls",
    "concurrent_useful_rate",
    "opportunities",
    "opportunity_call_rate",
    "opportunity_applied_rate",
    "after_30m_task_success",
    "after_2h_task_success",
    "after_30m_verified_task_success",
    "after_2h_verified_task_success",
];

fn count(value: &Value) -> Result<u64> {
    u64::try_from(value.int()?).map_err(|_| error("expected a nonnegative count"))
}

fn amount(value: &Value) -> Result<f64> {
    finite(value)
        .filter(|v| *v >= 0.0)
        .ok_or_else(|| error("invalid measurement"))
}

pub(super) fn validate_fixture(raw: &Value) -> Result<()> {
    let f = raw.get("matched_fixture");
    keys(
        f,
        &["arm_axis", "arm_order", "version", "source", "controls"],
        &[],
    )?;
    let order = f.get("arm_order").strings()?;
    require(
        f.get("version").is_int(1)
            && matches!(f.text("source"), "mock" | "live")
            && order.len() == ARMS.len()
            && ARMS.iter().all(|arm| order.contains(arm))
            && rows(raw.get("seeds")).len() <= 256,
        "invalid native collaboration fixture",
    )?;
    let c = f.get("controls");
    if let Some(mode) = c.opt("budget_mode") {
        require(
            matches!(mode.str()?, "equal_wall" | "equal_total" | "natural"),
            "invalid budget mode",
        )?;
    }
    if let Some(category) = c.opt("task_category") {
        id(category.str()?)?;
    }
    if let Some(isolation) = c.opt("require_clean_baseline") {
        require(
            matches!(isolation, Value::Bool(_)),
            "invalid baseline policy",
        )?;
    }
    if let Some(phase) = c.opt("phase") {
        require(
            matches!(phase.str()?, "smoke" | "held_out"),
            "invalid study phase",
        )?;
        if phase.str()? == "held_out" {
            require(
                hex(c.text("smoke_report_digest"), 64),
                "held-out runs require a smoke report digest",
            )?;
        }
    }
    for name in [
        "task_digest",
        "scope_digest",
        "permissions_digest",
        "model_config_digest",
        "verifier_digest",
    ] {
        require(hex(c.text(name), 64), format!("invalid {name}"))?;
    }
    if let Some(checkpoint) = c.opt("mock_checkpoint") {
        require(
            f.text("source") == "mock",
            "mock checkpoint requires mock observations",
        )?;
        let fields = [
            "edits_sha256",
            "failure_sha256",
            "context_sha256",
            "remaining_budget_sha256",
        ];
        keys(checkpoint, &fields, &[])?;
        for field in fields {
            digest(checkpoint.get(field))?;
        }
    }
    if let Some(criteria) = c.opt("opportunity_criteria_sha256") {
        digest(criteria)?;
    }
    let prompt = raw.get("controlled_variables").opt("prompt");
    require(
        prompt.is_none_or(|p| {
            p.str()
                .is_ok_and(|s| !s.trim().is_empty() && sha(s) == c.text("task_digest"))
        }) && !c.text("usage_basis").trim().is_empty(),
        "prompt digest mismatch or missing usage basis",
    )?;
    let size = c.text("starting_revision").len();
    require(
        matches!(size, 40 | 64)
            && hex(c.text("starting_revision"), size)
            && hex(c.text("starting_tree"), size),
        "invalid starting snapshot",
    )?;
    let caps = c.get("budgets");
    for key in ["wall_seconds", "calls", "tokens"] {
        require(count(caps.get(key))? > 0, format!("invalid cap {key}"))?;
    }
    amount(caps.get("cost_usd"))?;
    if let Some(cap) = caps.opt("physical_ms") {
        require(count(cap)? > 0, "invalid physical time cap")?;
    }
    Ok(())
}

fn rate(n: usize, total: usize) -> Value {
    numeric((total != 0).then(|| n as f64 / total as f64))
}

const WINDOWS: [&str; 4] = ["pre_compaction", "post_compaction", "after_30m", "after_2h"];

#[derive(Default, Clone, Copy)]
struct Window {
    opportunities: usize,
    called: usize,
    applied: usize,
    external: usize,
    peers: usize,
}

// A logical root can have several physical attempts but at most one
// decision and one associated opportunity. Never lend its attempts to
// the anonymous timing match used by older observations.
struct Request<'a> {
    completed: bool,
    retrieved: bool,
    opportunity: Option<&'a str>,
    latest_start: Option<u64>,
    adopted: Option<bool>,
    verified_adoption: bool,
}

fn requests(row: &Value) -> Result<BTreeMap<String, Request<'_>>> {
    let mut requests = BTreeMap::new();
    let Some(records) = row.get("metrics").opt("peer_requests") else {
        return Ok(requests);
    };
    let cell = pick(row, &["contract_digest", "source", "arm", "seed", "run_id"]);
    for record in records.array()? {
        keys(
            record,
            &["origin", "completed", "retrieved"],
            &["opportunity_sha256", "successful", "delivered"],
        )?;
        let origin = record.get("origin");
        let ids = ["session_sha256", "grant_sha256", "root_sha256"];
        keys(origin, &ids, &[])?;
        for id in ids {
            digest(origin.get(id))?;
        }
        let (Value::Bool(completed), Value::Bool(retrieved)) =
            (record.get("completed"), record.get("retrieved"))
        else {
            return Err(error("invalid peer receipt"));
        };
        let request = Request {
            completed: *completed,
            retrieved: *retrieved,
            opportunity: record.opt("opportunity_sha256").map(digest).transpose()?,
            latest_start: None,
            adopted: None,
            verified_adoption: false,
        };
        let key = hash(&a([cell.clone(), origin.clone()]))?;
        require(
            (!retrieved || *completed) && requests.insert(key, request).is_none(),
            "invalid or duplicate peer request",
        )?;
    }
    Ok(requests)
}

impl Request<'_> {
    fn observe(&mut self, row: &Value, call: &Value, latest: u64) -> Result<()> {
        self.latest_start = Some(self.latest_start.map_or(latest, |t| t.min(latest)));
        let Some(decision) = call.opt("decision") else {
            return Ok(());
        };
        let fields = ["request_sha256", "attempt_sha256", "outcome", "basis"];
        if decision.text("basis") == "verification" {
            keys(decision, &fields, &["verification", "verifier_digest"])?;
            require(
                matches!(decision.get("verification"), Value::Bool(_))
                    && decision.get("verification") == row.get("metrics").get("verification")
                    && decision.get("verifier_digest")
                        == row.get("controls").get("verifier_digest"),
                "unmatched peer verification",
            )?;
        } else {
            keys(decision, &fields, &[])?;
        }
        let adopted = match decision.text("outcome") {
            "adopted" => true,
            "rejected" => false,
            _ => return Err(error("invalid peer decision")),
        };
        require(
            self.retrieved
                && self.adopted.is_none()
                && call.get("result_used") == &b(adopted)
                && ["request_sha256", "attempt_sha256", "basis"]
                    .iter()
                    .all(|key| decision.get(key) == call.get(key))
                && call.text("evidence_sha256") == hash(decision)?,
            "unmatched or duplicate peer decision",
        )?;
        self.adopted = Some(adopted);
        self.verified_adoption = adopted
            && decision.text("basis") == "verification"
            && decision.get("verification") == &b(true)
            && row.text("outcome") == "verified"
            && row.get("metrics").get("regression") == &b(false);
        Ok(())
    }
}

fn request_decisions(requests: &BTreeMap<String, Request<'_>>) -> Result<Value> {
    let (mut completed, mut retrieved, mut judged, mut adopted) = (0, 0, 0, 0);
    for request in requests.values() {
        require(
            request.opportunity.is_none() && (!request.completed || request.latest_start.is_some()),
            "missing peer observation",
        )?;
        completed += usize::from(request.completed);
        retrieved += usize::from(request.retrieved);
        judged += usize::from(request.adopted.is_some());
        adopted += usize::from(request.adopted == Some(true));
    }
    Ok(object([
        ("completed", number(completed)),
        ("retrieved", number(retrieved)),
        ("judged", number(judged)),
        ("adopted", number(adopted)),
        ("coverage", rate(judged, completed)),
        ("adoption_rate", rate(adopted, judged)),
    ]))
}

fn peer_metrics(
    row: &Value,
    out: &mut Value,
    enabled: bool,
    mut remaining: BTreeMap<&str, u64>,
) -> Result<()> {
    let m = row.get("metrics");
    let calls = m.get("peer_calls").array()?;
    let mut requests = requests(row)?;
    let mut attempts = BTreeSet::new();
    require(
        (enabled || (calls.is_empty() && requests.is_empty()))
            && calls.len() as u64 <= count(out.get("calls"))?,
        "unexpected peer calls",
    )?;
    let end = count(m.get("elapsed_seconds"))?;
    let compaction = match m.get("first_compaction_second") {
        Value::Null => None,
        v => Some(count(v)?),
    };
    require(
        compaction.is_none_or(|t| t <= end),
        "invalid compaction time",
    )?;
    let include = |t| {
        [
            compaction.is_some_and(|c| t < c),
            compaction.is_some_and(|c| t >= c),
            t >= 1800,
            t >= 7200,
        ]
    };
    let mut windows = [Window::default(); WINDOWS.len()];
    let mut all = Window::default();
    let primary = match m.get("primary_provider") {
        Value::Null => None,
        v => {
            let name = v.str()?;
            require(
                remaining.get(name).is_some_and(|n| *n > 0),
                "missing primary usage",
            )?;
            Some(name)
        }
    };
    let mut intervals = Vec::new();
    let mut providers_known = true;
    let mut timing_known = true;
    let mut starts_known = true;
    let mut useful = 0;
    let mut unnecessary = 0;
    let mut evidence = 0;
    let mut used = 0;
    let mut usage_known = true;
    let mut resolved = 0u128;
    let mut usable = Vec::new();
    let mut unused = Vec::new();
    for call in calls {
        match call.text("quality") {
            "useful" => useful += 1,
            "unnecessary" => unnecessary += 1,
            "unknown" => (),
            _ => return Err(error("invalid peer assessment")),
        }
        let blockers = count(call.get("resolved_blockers"))?;
        resolved += u128::from(blockers);
        match call.get("result_used") {
            Value::Bool(applied) => used += usize::from(*applied),
            Value::Null => usage_known = false,
            _ => return Err(error("invalid result utilization")),
        }
        if call.opt("evidence_sha256").is_some() || call.opt("basis").is_some() {
            require(
                hex(call.text("evidence_sha256"), 64)
                    && match call.text("basis") {
                        "blocker" => blockers > 0,
                        "verification" | "hypothesis" | "completion" => true,
                        _ => false,
                    },
                "invalid peer evidence",
            )?;
            evidence += usize::from(call.text("quality") == "useful");
        }
        // A delayed peer request can start in a different window from the
        // opportunity that prompted it. Never substitute the opportunity time.
        let second = match call.get("second") {
            Value::Null => None,
            v => Some(count(v)?),
        };
        require(second.is_none_or(|t| t <= end), "peer call outside session")?;
        let finish = match call.get("finished_second") {
            Value::Null => None,
            v => {
                let finish = count(v)?;
                require(
                    finish <= end && second.is_none_or(|t| t <= finish),
                    "invalid peer completion time",
                )?;
                Some(finish)
            }
        };
        // A known finish bounds an unknown start without assigning a time window.
        let latest = second.or(finish).unwrap_or(end);
        if call.opt("request_sha256").is_some()
            || call.opt("attempt_sha256").is_some()
            || call.opt("decision").is_some()
        {
            keys(
                call,
                &[
                    "request_sha256",
                    "attempt_sha256",
                    "quality",
                    "resolved_blockers",
                ],
                &[
                    "provider",
                    "second",
                    "finished_second",
                    "result_used",
                    "basis",
                    "evidence_sha256",
                    "decision",
                ],
            )?;
            let request = requests
                .get_mut(digest(call.get("request_sha256"))?)
                .ok_or_else(|| error("unmatched peer request"))?;
            require(
                attempts.insert(digest(call.get("attempt_sha256"))?),
                "duplicate physical peer attempt",
            )?;
            request.observe(row, call, latest)?;
        } else if matches!(call.get("result_used"), Value::Bool(false)) {
            unused.push(latest);
        } else {
            usable.push(latest);
        }
        if let Some(t) = second {
            for (window, hit) in windows.iter_mut().zip(include(t)) {
                window.peers += usize::from(hit);
            }
        }
        starts_known &= second.is_some();
        if call.get("provider") == &Value::Null {
            providers_known = false;
            continue;
        }
        let provider = call.get("provider").str()?;
        let available = remaining
            .get_mut(provider)
            .ok_or_else(|| error("missing peer usage"))?;
        *available = available
            .checked_sub(1)
            .ok_or_else(|| error("peer calls exceed provider usage"))?;
        let Some(primary) = primary else {
            providers_known = false;
            continue;
        };
        if primary != provider {
            all.external += 1;
            if let Some((start, finish)) = second.zip(finish).filter(|(a, b)| a < b) {
                intervals.push((start, finish, call.text("quality")));
            }
            if let Some(t) = second {
                for (window, hit) in windows.iter_mut().zip(include(t)) {
                    window.external += usize::from(hit);
                }
            } else {
                timing_known = false;
            }
        }
    }
    out.set("peer_calls", number(calls.len()))?;
    out.set("resolved_blockers", number(resolved))?;
    if providers_known {
        out.set("external_calls", number(all.external))?;
        // Count each overlapping call once, even when it spans several
        // shorter calls. Coarse or incomplete timestamps are not evidence.
        if intervals.len() == all.external {
            intervals.sort_unstable();
            let mut through = 0;
            let mut overlap = 0;
            let mut useful = 0;
            let mut assessed = true;
            for (i, &(start, finish, quality)) in intervals.iter().enumerate() {
                if start < through || intervals.get(i + 1).is_some_and(|next| next.0 < finish) {
                    overlap += 1;
                    useful += usize::from(quality == "useful");
                    assessed &= quality != "unknown";
                }
                through = through.max(finish);
            }
            out.set("concurrent_external_calls", number(overlap))?;
            if assessed {
                out.set("concurrent_useful_rate", rate(useful, overlap))?;
            }
        }
    }
    if usage_known {
        out.set("result_utilization_rate", rate(used, calls.len()))?;
    }
    if useful + unnecessary == calls.len() {
        out.set("useful_evidence_rate", rate(evidence, useful))?;
        out.set("useful_rate", rate(useful, calls.len()))?;
        out.set("unnecessary_rate", rate(unnecessary, calls.len()))?;
    }

    let mut opportunities = BTreeSet::new();
    let mut triggered = Vec::new();
    for event in m.get("opportunities").array()? {
        let t = count(event.get("second"))?;
        require(t <= end, "opportunity outside session")?;
        let state = event.text("state");
        require(
            matches!(state, "local" | "called" | "applied"),
            "invalid opportunity state",
        )?;
        require(
            event
                .opt("source")
                .is_none_or(|s| s.str().is_ok_and(|s| s == "common")),
            "use observer_notices for observer-only diagnostics",
        )?;
        let opportunity = event.opt("opportunity_sha256").map(digest).transpose()?;
        if let Some(id) = opportunity {
            require(opportunities.insert(id), "duplicate opportunity")?;
        }
        if let Some(key) = event.opt("request_sha256") {
            keys(
                event,
                &["request_sha256", "opportunity_sha256", "second", "state"],
                &["source"],
            )?;
            let request = requests
                .get_mut(digest(key)?)
                .ok_or_else(|| error("unmatched opportunity"))?;
            require(
                state != "local"
                    && opportunity.is_some()
                    && request.opportunity.take() == opportunity
                    && request.latest_start.is_some_and(|latest| latest >= t)
                    && (state != "applied" || request.adopted == Some(true)),
                "incompatible linked opportunity",
            )?;
        } else if state != "local" {
            triggered.push((t, state == "applied"));
        }
        for (window, _) in std::iter::once((&mut all, true))
            .chain(windows.iter_mut().zip(include(t)))
            .filter(|(_, hit)| *hit)
        {
            window.opportunities += 1;
            window.called += usize::from(state != "local");
            window.applied += usize::from(state == "applied");
        }
    }
    if let Some(records) = m.opt("peer_requests") {
        let decisions = request_decisions(&requests)?;
        for (field, metric) in [
            ("successful", "successful_responses"),
            ("delivered", "delivered_responses"),
        ] {
            let mut total = 0;
            let mut known = attempts.len() == calls.len();
            for receipt in records.array()? {
                match receipt.get(field) {
                    Value::Bool(true) if receipt.get("completed") == &b(true) => total += 1,
                    Value::Bool(false) => (),
                    Value::Null => known = false,
                    _ => return Err(error("invalid peer response observation")),
                }
            }
            if known {
                out.set(metric, number(total))?;
            }
        }
        if attempts.len() == calls.len() {
            out.set("peer_request_count", number(requests.len()))?;
            out.set("acknowledged_requests", decisions.get("retrieved").clone())?;
            out.set("adopted_requests", decisions.get("adopted").clone())?;
            out.set(
                "verified_adoptions",
                number(requests.values().filter(|r| r.verified_adoption).count()),
            )?;
        }
        out.set("request_decisions", decisions)?;
    }
    // Check feasibility without inferring attribution. Latest opportunities have
    // the fewest candidates. Preserve usable results for applied opportunities
    // whenever a call known to be unused can satisfy a plain call instead.
    usable.sort_unstable();
    unused.sort_unstable();
    triggered.sort_unstable();
    for (event, applied) in triggered.into_iter().rev() {
        if !applied && unused.last().is_some_and(|t| *t >= event) {
            unused.pop();
        } else {
            require(
                usable.pop().is_some_and(|t| t >= event),
                "opportunity without a compatible peer call at or after the event",
            )?;
        }
    }
    out.set("opportunities", number(all.opportunities))?;
    out.set("opportunity_call_rate", rate(all.called, all.opportunities))?;
    out.set(
        "opportunity_applied_rate",
        rate(all.applied, all.opportunities),
    )?;

    // Only the pre-compaction interval can close before the session ends.
    let mut reached = include(end);
    reached[0] = compaction.is_some_and(|c| c > 0);
    for ((name, w), observed) in WINDOWS.into_iter().zip(windows).zip(reached) {
        out.set(
            &format!("{name}_call_rate"),
            rate(w.called, w.opportunities),
        )?;
        out.set(
            &format!("{name}_applied_rate"),
            rate(w.applied, w.opportunities),
        )?;
        if observed {
            out.set(&format!("{name}_opportunities"), number(w.opportunities))?;
            if starts_known {
                out.set(&format!("{name}_peer_calls"), number(w.peers))?;
            }
            if providers_known && timing_known {
                out.set(&format!("{name}_external_calls"), number(w.external))?;
            }
            if name.starts_with("after_") {
                for metric in ["task_success", "verified_task_success"] {
                    if let Some(value) = out.opt(metric) {
                        out.set(&format!("{name}_{metric}"), value.clone())?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn measurements(row: &Value, enabled: bool, caps: &Value) -> Result<Option<Value>> {
    let m = row.get("metrics");
    let mut out = object([(
        "task_success",
        number(u8::from(row.text("outcome") == "verified")),
    )]);
    for name in [
        "verification",
        "regression",
        "hidden_test_pass",
        "functional_correctness",
    ] {
        match m.get(name) {
            Value::Bool(v) => out.set(name, number(u8::from(*v)))?,
            Value::Null => (),
            _ => return Err(error("expected boolean or unknown outcome")),
        }
    }
    if let (Value::Bool(verified), Value::Bool(regression)) =
        (m.get("verification"), m.get("regression"))
    {
        out.set(
            "verified_task_success",
            number(u8::from(
                row.text("outcome") == "verified" && *verified && !*regression,
            )),
        )?;
    }
    for name in ["elapsed_seconds", "human_interventions"] {
        out.set(name, number(count(m.get(name))?))?;
    }
    if let Some(ms) = m.opt("first_response_ms").filter(|v| **v != Value::Null) {
        out.set("first_response_ms", number(amount(ms)?))?;
    }
    if m.get("recovery_attempts") != &Value::Null || m.get("recovered") != &Value::Null {
        let attempts = count(m.get("recovery_attempts"))?;
        let recovered = count(m.get("recovered"))?;
        require(recovered <= attempts, "invalid recovery counts")?;
        out.set("recovery_attempts", number(attempts))?;
        out.set("recovered", number(recovered))?;
        if attempts > 0 {
            out.set("recovery_rate", number(recovered as f64 / attempts as f64))?;
        }
    }
    let providers = m.get("providers").object()?;
    require(!providers.is_empty(), "provider coverage required")?;
    let mut usage_counts = BTreeMap::new();
    let dimensions = [&COUNTERS[..], &["quota_used_percent"]].concat();
    let mut calls = 0u64;
    let mut cost = 0.0;
    let mut cost_complete = true;
    for (provider, usage) in providers {
        let name = std::str::from_utf8(provider).map_err(error)?;
        id(name)?;
        keys(usage, &["calls", "tokens", "cost_usd"], &dimensions)?;
        if usage.get("quota_used_percent") != &Value::Null {
            require(
                amount(usage.get("quota_used_percent"))? <= 100.,
                "invalid provider quota percentage",
            )?;
        }
        let physical = count(usage.get("calls"))?;
        usage_counts.insert(name, physical);
        calls = calls
            .checked_add(physical)
            .ok_or_else(|| error("call count overflow"))?;
        match usage.get("cost_usd") {
            Value::Null => cost_complete = false,
            v => cost += amount(v)?,
        }
    }
    require(calls > 0 && cost.is_finite(), "invalid provider totals")?;
    out.set("calls", number(calls))?;
    // A partial sum can disprove a cap. Only complete totals can support a delta.
    let mut over_cap = false;
    for key in std::iter::once("tokens").chain(COUNTERS) {
        let (mut total, mut complete) = (0u128, true);
        for (_, usage) in providers {
            match usage.get(key) {
                Value::Null => complete = false,
                value => total += u128::from(count(value)?),
            }
        }
        if matches!(key, "tokens" | "physical_ms")
            && let Some(cap) = caps.opt(key)
        {
            over_cap |= total > u128::from(count(cap)?);
        }
        if complete {
            out.set(key, number(total))?;
        }
    }
    for &key in OBSERVED {
        if m.get(key) != &Value::Null {
            let value = count(m.get(key))?;
            require(
                match key {
                    "collaboration_reinstructions" => value <= count(m.get("human_interventions"))?,
                    "duplicate_executions" => value <= calls,
                    "nested_calls" => value <= m.get("peer_calls").array()?.len() as u64,
                    "time_to_progress_ms" | "time_to_useful_result_ms" => {
                        value
                            <= count(m.get("elapsed_seconds"))?
                                .saturating_add(1)
                                .saturating_mul(1000)
                            && (key != "time_to_useful_result_ms"
                                || enabled && !m.get("peer_calls").array()?.is_empty())
                    }
                    _ => true,
                },
                "inconsistent observed counts",
            )?;
            out.set(key, number(value))?;
        }
    }
    peer_metrics(row, &mut out, enabled, usage_counts)?;
    if over_cap
        || count(m.get("elapsed_seconds"))? > count(caps.get("wall_seconds"))?
        || calls > count(caps.get("calls"))?
        || cost > amount(caps.get("cost_usd"))?
    {
        return Ok(None);
    }
    if cost_complete {
        out.set("cost_usd", number(cost))?;
    }
    Ok(Some(out))
}

fn hold_reason(row: &Value, hold: &Value) -> Result<Value> {
    require(row.text("outcome") == "held", "unexpected hold detail")?;
    match hold.text("reason") {
        "configuration_drift" => {
            keys(
                hold,
                &["reason"],
                &["observed_features", "observed_controls_sha256"],
            )?;
            let mut changed = false;
            if let Some(features) = hold.opt("observed_features") {
                for (name, value) in features.object()? {
                    let name = std::str::from_utf8(name).map_err(error)?;
                    let expected = row.get("features").get(name);
                    require(
                        matches!((expected, value), (Value::Bool(a), Value::Bool(b)) if a != b),
                        "invalid feature difference",
                    )?;
                    changed = true;
                }
            }
            if let Some(actual) = hold.opt("observed_controls_sha256") {
                require(
                    digest(actual)? != hash(row.get("controls"))?,
                    "unchanged controls",
                )?;
                changed = true;
            }
            require(changed, "missing configuration difference")?;
        }
        "interrupted" | "unmeasurable" | "budget_exceeded" => keys(hold, &["reason"], &[])?,
        _ => return Err(error("invalid hold reason")),
    }
    Ok(hold.get("reason").clone())
}

fn arm_index(name: &str) -> Result<usize> {
    ARMS.iter()
        .position(|a| *a == name)
        .ok_or_else(|| error("unknown arm"))
}

fn features(arm: usize) -> Value {
    object([
        ("session", b(arm >= 1)),
        ("peer", b(arm >= 2)),
        ("observer", b(arm == 3)),
    ])
}

// Profile observations come from the operator's isolated launch harness.
// A missing observation cannot establish that the baseline was uncontaminated.
fn baseline_hold(row: &Value) -> Result<Option<&'static str>> {
    let Some(profile) = row.opt("oms_surfaces") else {
        return Ok(
            (row.get("controls").get("require_clean_baseline") == &b(true))
                .then_some("unmeasurable"),
        );
    };
    let keys_to_check = ["rules", "skills", "mcp", "hooks", "injection", "wrapper"];
    keys(profile, &[], &keys_to_check)?;
    let mut absent = false;
    let mut contaminated = false;
    for key in keys_to_check {
        match profile.get(key) {
            Value::Bool(true) => contaminated = true,
            Value::Bool(false) => (),
            Value::Null => absent = true,
            _ => return Err(error("invalid baseline observation")),
        }
    }
    Ok(if contaminated {
        Some("configuration_drift")
    } else {
        absent.then_some("unmeasurable")
    })
}

// A single arm/seed is one sample, regardless of physical peer attempts.
// Identity is observed independently of the model configuration requested.
fn route_history(cells: &[Value]) -> Result<Value> {
    let mut history = BTreeMap::<String, (usize, usize)>::new();
    for cell in cells {
        if let Some(identity) = cell.opt("route_sha256") {
            let stats = history.entry(digest(identity)?.into()).or_default();
            if let Some(v) = cell.get("metrics").opt("verified_task_success") {
                stats.0 += 1;
                stats.1 += usize::from(v.is_int(1));
            }
        }
    }
    Ok(a(history.into_iter().map(|(identity, (n, successes))| {
        object([
            ("route_sha256", string(identity)),
            ("n", number(n)),
            ("verified_success_rate", rate(successes, n)),
        ])
    })))
}

fn route_observation(row: &Value, cell: &mut Value) -> Result<()> {
    let Some(route) = row.opt("route") else {
        return Ok(());
    };
    keys(route, &["actual"], &["shadow"])?;
    let actual = route.get("actual");
    let fields = [
        "provider",
        "served_model_sha256",
        "version_sha256",
        "effort_sha256",
    ];
    keys(actual, &fields, &[])?;
    require(
        actual.get("provider").str()? == row.get("metrics").get("primary_provider").str()?,
        "route does not match primary usage",
    )?;
    for key in &fields[1..] {
        digest(actual.get(key))?;
    }
    let identity = hash(actual)?;
    if let Some(shadow) = route.opt("shadow") {
        keys(
            shadow,
            &["route_sha256", "samples", "evidence_sha256", "reason"],
            &[],
        )?;
        digest(shadow.get("evidence_sha256"))?;
        let samples = count(shadow.get("samples"))?;
        require(
            matches!(
                shadow.text("reason"),
                "insufficient_evidence" | "quality" | "latency" | "cost" | "independence"
            ),
            "invalid shadow reason",
        )?;
        let changed = digest(shadow.get("route_sha256"))? != identity;
        require(
            !changed
                || (shadow.text("reason") != "insufficient_evidence"
                    && (samples > 0 || shadow.text("reason") == "independence")),
            "unsupported shadow change",
        )?;
        cell.set("shadow", merge(shadow, &object([("changed", b(changed))]))?)?;
    }
    cell.set("route_sha256", string(identity))?;
    cell.set("actual_route", actual.clone())
}

pub(super) fn evaluate_fixture(contract: &Value, results: &Value) -> Result<Value> {
    let f = contract.get("matched_fixture");
    let controls = f.get("controls");
    let controls_bytes = canonical(controls)?;
    let caps = controls.get("budgets");
    let seeds = rows(contract.get("seeds"));
    let registered = seeds
        .iter()
        .map(matched_seed)
        .collect::<Result<BTreeSet<_>>>()?;
    let mut seen = BTreeSet::new();
    let mut cells: [BTreeMap<String, Value>; 4] = Default::default();
    // Hash one new, separately supplied record only after verifying every
    // previous seal. Never repair or replay an existing observation.
    let capture = results.opt("capture");
    if capture.is_some() {
        keys(results, &["observations", "capture"], &[])?;
    }
    let sealed = results.get("observations").array()?;
    for (row, seal) in sealed
        .iter()
        .map(|item| (item.get("record"), Some(item.text("sha256"))))
        .chain(capture.map(|row| (row, None)))
    {
        let record_digest = hash(row)?;
        let name = row.text("arm");
        let arm = arm_index(name)?;
        let key = matched_seed(row.get("seed"))?;
        id(row.text("run_id"))?;
        require(
            seal.is_none_or(|expected| expected == record_digest)
                && row.text("contract_digest") == contract.text("contract_digest")
                && row.text("source") == f.text("source")
                && canonical(row.get("controls"))? == controls_bytes
                && registered.contains(&key),
            "unmatched native observation",
        )?;
        require(
            seen.insert(row.text("run_id")) && !cells[arm].contains_key(&key),
            "duplicate run or matched cell",
        )?;
        let expected = features(arm);
        require(
            arm == 0 || row.opt("oms_surfaces").is_none(),
            "baseline evidence requires A",
        )?;
        require(
            canonical(row.get("features"))? == canonical(&expected)?,
            "incorrect observed features",
        )?;
        let outcome = row.text("outcome");
        require(
            matches!(outcome, "verified" | "failed" | "held"),
            "invalid task outcome",
        )?;
        let mut cell = pick(row, &["seed", "outcome", "run_id"]);
        if let Some(hold) = row.opt("hold") {
            cell.set("reason", hold_reason(row, hold)?)?;
        } else if outcome != "held"
            && arm == 0
            && let Some(reason) = baseline_hold(row)?
        {
            cell.set("outcome", string("held"))?;
            cell.set("reason", string(reason))?;
        } else if outcome != "held" {
            if let Some(values) = measurements(row, arm >= 2, caps)? {
                if let Some(notices) = row.get("metrics").opt("observer_notices") {
                    let notices = count(notices)?;
                    require(arm == 3 || notices == 0, "unexpected observer notices")?;
                    cell.set("observer_notices", number(notices))?;
                }
                if controls.text("budget_mode") == "equal_total"
                    && ["tokens", "physical_ms", "cost_usd"]
                        .iter()
                        .any(|key| caps.opt(key).is_some() && values.opt(key).is_none())
                {
                    cell.set("outcome", string("held"))?;
                    cell.set("reason", string("unmeasurable"))?;
                } else {
                    route_observation(row, &mut cell)?;
                    cell.set("metrics", values)?;
                    cell.set("providers", row.get("metrics").get("providers").clone())?;
                }
            } else {
                cell.set("outcome", string("held"))?;
                cell.set("reason", string("budget_exceeded"))?;
            }
        }
        if seal.is_none() {
            return merge(
                &pick(&cell, &["seed", "run_id", "outcome", "reason"]),
                &object([("arm", string(name)), ("sha256", string(record_digest))]),
            );
        }
        cells[arm].insert(key, cell);
    }
    if let Some(preview) = results.opt("preview") {
        require(matches!(preview, Value::Bool(_)), "invalid preview")?;
    }
    if results.get("preview") == &b(true) {
        let mut missing = Vec::new();
        let order = f.get("arm_order").strings()?;
        for seed in seeds {
            let key = matched_seed(seed)?;
            for &name in &order {
                let arm = arm_index(name)?;
                if !cells[arm].contains_key(&key) {
                    missing.push(object([
                        ("arm", string(name)),
                        ("seed", seed.clone()),
                        ("features", features(arm)),
                    ]));
                }
            }
        }
        return Ok(object([
            ("schema", number(1)),
            ("source", f.get("source").clone()),
            ("contract_digest", contract.get("contract_digest").clone()),
            ("controls_digest", string(hash(controls)?)),
            (
                "starting_revision",
                controls.get("starting_revision").clone(),
            ),
            ("starting_tree", controls.get("starting_tree").clone()),
            ("budget_mode", controls.get("budget_mode").clone()),
            (
                "per_cell_caps",
                pick(
                    caps,
                    &["wall_seconds", "calls", "tokens", "physical_ms", "cost_usd"],
                ),
            ),
            ("missing", a(missing)),
        ]));
    }
    let mut metrics: Vec<_> = METRICS
        .iter()
        .copied()
        .chain(COUNTERS)
        .chain(OBSERVED.iter().copied())
        .map(String::from)
        .collect();
    for name in WINDOWS {
        for suffix in [
            "opportunities",
            "call_rate",
            "applied_rate",
            "external_calls",
            "peer_calls",
        ] {
            metrics.push(format!("{name}_{suffix}"));
        }
    }
    let mut arms = empty();
    let mut measured: [BTreeMap<String, Value>; 4] = Default::default();
    for (i, name) in ARMS.iter().enumerate() {
        let mut reports = vec![];
        for seed in seeds {
            let key = matched_seed(seed)?;
            let cell = cells[i].remove(&key).unwrap_or_else(|| {
                object([("seed", seed.clone()), ("outcome", string("missing"))])
            });
            if let Some(m) = cell.opt("metrics") {
                measured[i].insert(key, object([("exit", number(0)), ("metrics", m.clone())]));
            }
            reports.push(cell);
        }
        let mut summary = empty();
        for metric in &metrics {
            let mut values = measured[i]
                .values()
                .filter_map(|r| finite(r.get("metrics").get(metric)))
                .collect::<Vec<_>>();
            let mut stats = object([
                ("n", number(values.len())),
                ("mean", numeric(mean(&values))),
            ]);
            if metric == "elapsed_seconds" || metric.ends_with("_ms") {
                values.sort_unstable_by(f64::total_cmp);
                let n = values.len();
                let (median, p95) = if n == 0 {
                    (None, None)
                } else {
                    (
                        mean(&values[(n - 1) / 2..=n / 2]),
                        Some(values[(95 * n).div_ceil(100) - 1]),
                    )
                };
                stats.set("median", numeric(median))?;
                stats.set("p95", numeric(p95))?;
            }
            summary.set(metric, stats)?;
        }
        let history = route_history(&reports)?;
        arms.set(
            name,
            object([
                ("cells", a(reports)),
                ("metrics", summary),
                ("route_history", history),
            ]),
        )?;
    }
    let mut comparisons = empty();
    for (left, right) in [(0, 1), (0, 2), (0, 3), (1, 2), (2, 3)] {
        let mut report = empty();
        for metric in &metrics {
            report.set(
                metric,
                paired_summary([&measured[left], &measured[right]], seeds, metric)?,
            )?;
        }
        // Compare only measured pairs. Held or missing cells never become failures.
        let mut counts = [0usize; 4];
        let mut deltas = Vec::new();
        for pair in report.get("verified_task_success").get("pairs").array()? {
            let index = 2 * usize::from(pair.get("baseline").is_int(1))
                + usize::from(pair.get("treatment").is_int(1));
            counts[index] += 1;
            deltas.push(pair.get("treatment_minus_baseline").int()? as f64);
        }
        let interval = if deltas.len() >= 2 {
            oms_command_runs::metrics::bootstrap(&deltas, contract.text("contract_digest"))
        } else {
            None
        };
        report.set(
            "verified_transitions",
            object([
                ("neither", number(counts[0])),
                ("treatment_only", number(counts[1])),
                ("baseline_only", number(counts[2])),
                ("both", number(counts[3])),
                (
                    "bootstrap_ci95",
                    interval.map(|v| a(v.map(number))).unwrap_or(Value::Null),
                ),
            ]),
        )?;
        if (left, right) == (1, 2) && controls.opt("mock_checkpoint").is_some() {
            report.set(
                "checkpoint_outcomes",
                object([
                    ("neither", number(counts[0])),
                    ("consultation_only", number(counts[1])),
                    ("local_only", number(counts[2])),
                    ("both", number(counts[3])),
                ]),
            )?;
        }
        comparisons.set(&format!("{}-{}", ARMS[right], ARMS[left]), report)?;
    }
    Ok(object([
        ("schema", number(1)),
        ("arm_axis", string(AXIS)),
        ("source", f.get("source").clone()),
        ("task_category", controls.get("task_category").clone()),
        ("budget_mode", controls.get("budget_mode").clone()),
        ("contract_digest", contract.get("contract_digest").clone()),
        ("arms", arms),
        ("comparisons", comparisons),
    ]))
}
