//! Externally observed native sessions. No Plan, provider start or state writes.
use super::{id, matched_seed, numeric, paired_summary};
use crate::value::*;
use crate::{Result, error, require};
use oms_command_runs::statistics::mean;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const AXIS: &str = "native_collaboration";
const ARMS: [&str; 4] = ["A", "B", "C", "D"];
const METRICS: &[&str] = &[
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
    "useful_rate",
    "unnecessary_rate",
    "resolved_blockers",
    "recovery_attempts",
    "recovered",
    "recovery_rate",
    "external_calls",
    "opportunities",
    "opportunity_call_rate",
    "opportunity_applied_rate",
    "after_30m_task_success",
    "after_2h_task_success",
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
    for name in [
        "task_digest",
        "scope_digest",
        "permissions_digest",
        "model_config_digest",
        "verifier_digest",
    ] {
        require(hex(c.text(name), 64), format!("invalid {name}"))?;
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
}

fn peer_metrics(
    m: &Value,
    out: &mut Value,
    enabled: bool,
    mut remaining: BTreeMap<&str, u64>,
) -> Result<()> {
    let calls = m.get("peer_calls").array()?;
    require(
        (enabled || calls.is_empty()) && calls.len() as u64 <= count(out.get("calls"))?,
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
    let mut providers_known = true;
    let mut timing_known = true;
    let mut useful = 0;
    let mut unnecessary = 0;
    let mut resolved = 0u128;
    let mut latest_starts = Vec::with_capacity(calls.len());
    for call in calls {
        match call.text("quality") {
            "useful" => useful += 1,
            "unnecessary" => unnecessary += 1,
            "unknown" => (),
            _ => return Err(error("invalid peer assessment")),
        }
        resolved += u128::from(count(call.get("resolved_blockers"))?);
        // A delayed peer request can start in a different window from the
        // opportunity that prompted it. Never substitute the opportunity time.
        let second = match call.get("second") {
            Value::Null => None,
            v => Some(count(v)?),
        };
        require(second.is_none_or(|t| t <= end), "peer call outside session")?;
        // An unknown start could follow any opportunity in this run. Never
        // assign it to a measured time window.
        latest_starts.push(second.unwrap_or(end));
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
    }
    if useful + unnecessary == calls.len() {
        out.set("useful_rate", rate(useful, calls.len()))?;
        out.set("unnecessary_rate", rate(unnecessary, calls.len()))?;
    }

    let mut triggered = Vec::new();
    for event in m.get("opportunities").array()? {
        let t = count(event.get("second"))?;
        require(t <= end, "opportunity outside session")?;
        let state = event.text("state");
        require(
            matches!(state, "local" | "called" | "applied"),
            "invalid opportunity state",
        )?;
        if state != "local" {
            triggered.push(t);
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
    // Match the latest opportunities first. This establishes that distinct
    // calls at or after each event are possible without inferring attribution.
    latest_starts.sort_unstable();
    triggered.sort_unstable();
    require(
        triggered.len() <= latest_starts.len()
            && triggered
                .iter()
                .rev()
                .zip(latest_starts.iter().rev())
                .all(|(event, start)| event <= start),
        "opportunity without a peer call at or after the event",
    )?;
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
            if providers_known && timing_known {
                out.set(&format!("{name}_external_calls"), number(w.external))?;
            }
            if name.starts_with("after_") {
                out.set(
                    &format!("{name}_task_success"),
                    out.get("task_success").clone(),
                )?;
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
    for name in ["verification", "regression"] {
        match m.get(name) {
            Value::Bool(v) => out.set(name, number(u8::from(*v)))?,
            Value::Null => (),
            _ => return Err(error("expected boolean or unknown outcome")),
        }
    }
    for name in ["elapsed_seconds", "human_interventions"] {
        out.set(name, number(count(m.get(name))?))?;
    }
    if let Some(ms) = m.opt("first_response_ms").filter(|v| **v != Value::Null) {
        out.set("first_response_ms", number(amount(ms)?))?;
    }
    if !matches!(
        (m.opt("recovery_attempts"), m.opt("recovered")),
        (Some(Value::Null), Some(Value::Null))
    ) {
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
    let mut calls = 0u64;
    let mut units = 0u128;
    let mut cost = 0.0;
    let mut units_complete = true;
    let mut cost_complete = true;
    for (provider, usage) in providers {
        let name = std::str::from_utf8(provider).map_err(error)?;
        id(name)?;
        keys(usage, &["calls", "tokens", "cost_usd"], &[])?;
        let physical = count(usage.get("calls"))?;
        usage_counts.insert(name, physical);
        calls = calls
            .checked_add(physical)
            .ok_or_else(|| error("call count overflow"))?;
        match usage.get("tokens") {
            Value::Null => units_complete = false,
            v => units += u128::from(count(v)?),
        }
        match usage.get("cost_usd") {
            Value::Null => cost_complete = false,
            v => cost += amount(v)?,
        }
    }
    require(calls > 0 && cost.is_finite(), "invalid provider totals")?;
    out.set("calls", number(calls))?;
    peer_metrics(m, &mut out, enabled, usage_counts)?;
    // A partial sum can disprove a cap. Only complete totals can support a delta.
    if count(m.get("elapsed_seconds"))? > count(caps.get("wall_seconds"))?
        || calls > count(caps.get("calls"))?
        || units > u128::from(count(caps.get("tokens"))?)
        || cost > amount(caps.get("cost_usd"))?
    {
        return Ok(None);
    }
    if units_complete {
        out.set("tokens", number(units))?;
    }
    if cost_complete {
        out.set("cost_usd", number(cost))?;
    }
    Ok(Some(out))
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
    for item in results.get("observations").array()? {
        let row = item.get("record");
        let name = row.text("arm");
        let arm = ARMS
            .iter()
            .position(|a| *a == name)
            .ok_or_else(|| error("unknown arm"))?;
        let key = matched_seed(row.get("seed"))?;
        id(row.text("run_id"))?;
        require(
            item.text("sha256") == hash(row)?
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
        let expected = object([
            ("session", b(arm >= 1)),
            ("peer", b(arm >= 2)),
            ("observer", b(arm == 3)),
        ]);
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
        if outcome != "held" {
            if let Some(values) = measurements(row, arm >= 2, caps)? {
                cell.set("metrics", values)?;
                cell.set("providers", row.get("metrics").get("providers").clone())?;
            } else {
                cell.set("outcome", string("held"))?;
                cell.set("reason", string("budget_exceeded"))?;
            }
        }
        cells[arm].insert(key, cell);
    }
    let mut metrics: Vec<_> = METRICS.iter().copied().map(String::from).collect();
    for name in WINDOWS {
        for suffix in [
            "opportunities",
            "call_rate",
            "applied_rate",
            "external_calls",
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
            let values = measured[i]
                .values()
                .filter_map(|r| finite(r.get("metrics").get(metric)))
                .collect::<Vec<_>>();
            summary.set(
                metric,
                object([
                    ("n", number(values.len())),
                    ("mean", numeric(mean(&values))),
                ]),
            )?;
        }
        arms.set(name, object([("cells", a(reports)), ("metrics", summary)]))?;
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
        comparisons.set(&format!("{}-{}", ARMS[right], ARMS[left]), report)?;
    }
    Ok(object([
        ("schema", number(1)),
        ("arm_axis", string(AXIS)),
        ("source", f.get("source").clone()),
        ("contract_digest", contract.get("contract_digest").clone()),
        ("arms", arms),
        ("comparisons", comparisons),
    ]))
}
