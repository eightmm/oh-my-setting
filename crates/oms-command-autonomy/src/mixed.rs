//! Opt-in mixed-provider execution envelope (B4/I-05 package 1).
//!
//! A fresh autopilot owner freezes one versioned policy in
//! `contract.mixed_execution`: two writer tuples (task N runs on writer N)
//! and one read-only whole-goal reviewer tuple. The proposal carries the
//! owner, policy digest and each exact task definition's tuple before Main
//! reviews its bytes; the canonical Plan records the typed admission bound to
//! the owner-contract and applied proposal digests, and refuses any claim of
//! a marked task without the exact reserved operation.
//!
//! Serial admission resolves the writer tuple and the live final reviewer,
//! folds the C2 allowance under `PROGRESS`, then appends a reservation before
//! the conditional Plan claim and binds the issued lease afterwards. A crash
//! or refused CAS between those records leaves an open reservation that holds
//! every later admission. Version 1 permits no repair, second review, replan,
//! milestone or publication.
//!
//! Package 2 binds the writer transport. The claim records the exact reserved
//! route on the Plan task; the launch proves that same operation unstarted,
//! resolves the frozen entry and account natively ([`TRANSPORT_UNBOUND`] when
//! the resolver cannot), and carries the route through Start and spawn, where
//! Plan and peer compare it with what physically reaches the CLI. Authorship
//! is accepted only from positive served-family evidence of that physical
//! call ([`SERVED_UNPROVEN`] otherwise). An unknown cut keeps custody and
//! budget ([`ATTEMPT_UNKNOWN`]); nothing ever launches a replacement.
//! Each writer route declares its served-model capability ([`ServedReport`],
//! route-scoped through [`crate::Services::served_report`]). A route that
//! cannot report is refused when the policy is frozen and again before any
//! reservation ([`SERVED_UNPROVABLE`]), so it never consumes budget or holds
//! later writers, and is held before spawn ([`SERVED_UNPROVEN`]). The
//! capability never stands in for evidence: every contributing physical call
//! still needs its own matching served report, and absence holds.
//! Records hold account and endpoint labels only, never credentials.
//!
//! The whole-goal final review is charged once, then dispatched with the
//! account home its preflight checked, and settles only from evidence joined
//! to that call (`charged_review`). Accepted conservative residuals:
//! a deterministic refusal raised inside the `peer-review` child (after the
//! controller invoked it) keeps the allowance consumed and the outcome held
//! as [`REVIEW_UNKNOWN`], never success and never zero cost.
//! An interrupted or failed release of a confirmed pre-spawn refusal likewise
//! leaves the charge consumed and held as unknown; it is never resent.
use crate::review_allowance::{Author, Claim, Contract, Reservation, Role, Usage};
use crate::storage::{Context, PROGRESS};
use crate::{Error, ModelRoute, Result, StrictRouteRequest, StrictRouteShadow, require, value};
use oms_command_plan::candidate_review::model_family;
use oms_command_plan::{Action, Request};
use serde_json::{Value, json};

pub const VERSION: u64 = 1;
pub const KIND: &str = "oms-mixed-execution-policy";
/// Worker plus its two candidate-review seats; v1 books no repair bound.
pub const WRITER_UNITS: u64 = 3;
pub const BOUND: &str = "autopilot-mixed-writer-bound";
pub const TRANSPORT_UNBOUND: &str = "mixed-transport-unbound";
pub const SERVED_UNPROVEN: &str = "mixed-served-family-unproven";
pub const ATTEMPT_UNKNOWN: &str = "mixed-attempt-unknown";
pub const ROUTE_CHANGED: &str = "mixed-writer-route-changed";
pub const REPAIR_UNBOOKED: &str = "mixed-repair-unbooked";
/// Reserve-time decline code (a safe terminal id); the freeze error and the
/// decline detail name the provider as `writer-served-family-unprovable:<provider>`.
pub const SERVED_UNPROVABLE: &str = "writer-served-family-unprovable";
/// Whether one writer route's own stream reports the served model of each
/// physical call. Route-scoped: a harness such as Pi differs per backend.
/// Only [`ServedReport::Reported`] admits a writer; per-call evidence is
/// still required at authorship.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServedReport {
    /// The stream names the served model per call (Claude `stream-json`
    /// assistant rows).
    Reported,
    /// A decoder exists, but the installed CLI has not been shown to emit
    /// the field it needs; live activation stays blocked.
    Unattested(&'static str),
    /// The real CLI cannot report the served model on this route.
    Unreported(&'static str),
}

impl ServedReport {
    pub fn reported(self) -> bool {
        self == Self::Reported
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::Reported => "the route reports its served model per call",
            Self::Unattested(reason) | Self::Unreported(reason) => reason,
        }
    }
}

/// The native served-model capability of one writer route, from what each
/// installed adapter emits (gap map of 2026-12-11), not from what OMS can
/// decode in fixtures.
pub fn served_report(provider: &str, selector: &str) -> ServedReport {
    match (provider, model_family(provider, selector)) {
        ("claude", Some("anthropic")) => ServedReport::Reported,
        ("claude", _) => {
            ServedReport::Unreported("a Claude route reports only an Anthropic-family served model")
        }
        ("codex", _) => ServedReport::Unreported(
            "Codex exec --json events carry no model and its rollouts hold only the client-resolved model",
        ),
        ("antigravity", _) => ServedReport::Unreported(
            "its Google adapters stamp the requested selector, not the served model",
        ),
        ("pi", Some("anthropic")) => ServedReport::Unattested(
            "Pi's Anthropic adapter emits responseModel only on substitution, so an exact serve carries no served model",
        ),
        ("pi", Some("openai")) => ServedReport::Unattested(
            "Pi's installed OpenAI catalog routes through Responses, which drops the served model; only a configured Completions model reports it",
        ),
        ("pi", _) => ServedReport::Unreported(
            "Pi's Google and other adapters stamp the requested selector, not the served model",
        ),
        _ => ServedReport::Unreported("no served-model decoder exists for this provider route"),
    }
}

const CYCLE: &str = "autopilot-cycle";
const CANDIDATE_ROWS: [&str; 2] = [
    "autopilot-candidate-review-reserved",
    "autopilot-candidate-repair-reserved",
];
const PROVIDERS: [&str; 3] = ["codex", "claude", "antigravity"];
const TUPLE_KEYS: [&str; 11] = [
    "tuple_id",
    "entry_id",
    "provider",
    "model",
    "selector",
    "effort",
    "account",
    "endpoint",
    "role",
    "access",
    "destinations",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tuple {
    pub tuple_id: String,
    pub entry_id: String,
    pub provider: String,
    pub model: String,
    /// Exact native selector the launcher must pass.
    pub selector: String,
    pub effort: String,
    /// Account and endpoint binding labels, never secrets.
    pub account: String,
    pub endpoint: String,
    pub role: String,
    pub access: String,
    /// Authorized data destinations for task content.
    pub destinations: Vec<String>,
}

impl Tuple {
    fn parse(v: &Value, role: &str, access: &str) -> Result<Self> {
        value::keys(v, &TUPLE_KEYS, &[])?;
        let destinations = v["destinations"]
            .as_array()
            .ok_or_else(|| Error::new(2, "tuple destinations must be a list"))?
            .iter()
            .map(|d| d.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| Error::new(2, "tuple destinations must be strings"))?;
        let tuple = Self {
            tuple_id: value::text(v, "tuple_id").into(),
            entry_id: value::text(v, "entry_id").into(),
            provider: value::text(v, "provider").into(),
            model: value::text(v, "model").into(),
            selector: value::text(v, "selector").into(),
            effort: value::text(v, "effort").into(),
            account: value::text(v, "account").into(),
            endpoint: value::text(v, "endpoint").into(),
            role: value::text(v, "role").into(),
            access: value::text(v, "access").into(),
            destinations,
        };
        for text in [
            &tuple.tuple_id,
            &tuple.entry_id,
            &tuple.account,
            &tuple.endpoint,
        ] {
            require(value::id(text, 80), "tuple ids and labels must be safe ids")?;
        }
        for model in [&tuple.model, &tuple.selector] {
            require(!model.is_empty(), "tuple model and selector are required")?;
            crate::verify::model(model)?;
            require(
                !model.contains('"') && !model.chars().any(char::is_control),
                "tuple model and selector must not contain quotes or controls",
            )?;
        }
        if role == "worker" || !tuple.effort.is_empty() {
            crate::verify::effort(&tuple.effort)?;
        }
        require(
            PROVIDERS.contains(&tuple.provider.as_str())
                && tuple.role == role
                && tuple.access == access
                && tuple.family().is_some()
                && model_family(&tuple.provider, &tuple.selector) == tuple.family()
                && !tuple.destinations.is_empty()
                && tuple.destinations.len() <= 8
                && tuple.destinations.windows(2).all(|w| w[0] < w[1])
                && tuple.destinations.iter().all(|d| value::id(d, 80)),
            "tuple provider, role, access, family or destinations are invalid",
        )?;
        Ok(tuple)
    }

    fn to_value(&self) -> Value {
        json!({"tuple_id":self.tuple_id,"entry_id":self.entry_id,"provider":self.provider,
            "model":self.model,"selector":self.selector,"effort":self.effort,
            "account":self.account,"endpoint":self.endpoint,"role":self.role,
            "access":self.access,"destinations":self.destinations})
    }

    pub fn family(&self) -> Option<&'static str> {
        model_family(&self.provider, &self.model)
    }

    fn assignment(&self) -> Value {
        json!({"provider":self.provider,"model":self.model,"reasoning_effort":self.effort})
    }

    /// The exact route the Plan records on the reserved claim and every
    /// Start and spawn of that lease must carry.
    pub fn route(&self, operation: &str) -> Value {
        json!({"version":1,"operation_id":operation,"tuple_id":self.tuple_id,
            "provider":self.provider,"model":self.model,"selector":self.selector,
            "effort":self.effort,"account":self.account,"access":self.access})
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// Whole-goal C2 allowance, including the final-review seat.
    pub budget_units: u64,
    pub final_review_seats: u64,
    /// Task N of the reviewed proposal runs on writer N.
    pub writers: Vec<Tuple>,
    pub reviewer: Tuple,
}

impl Envelope {
    pub fn parse(v: &Value) -> Result<Self> {
        value::keys(
            v,
            &[
                "version",
                "kind",
                "budget_units",
                "final_review_seats",
                "writers",
                "reviewer",
            ],
            &[],
        )?;
        require(
            v["version"] == VERSION && v["kind"] == KIND,
            "unsupported mixed execution policy version",
        )?;
        let writers = v["writers"]
            .as_array()
            .ok_or_else(|| Error::new(2, "mixed writers must be a list"))?
            .iter()
            .map(|w| Tuple::parse(w, "worker", "write"))
            .collect::<Result<Vec<_>>>()?;
        let envelope = Self {
            budget_units: value::integer(&v["budget_units"], 1, 10, "mixed budget units")?,
            final_review_seats: value::integer(&v["final_review_seats"], 1, 1, "review seats")?,
            writers,
            reviewer: Tuple::parse(&v["reviewer"], "reviewer", "read")?,
        };
        let families = envelope
            .writers
            .iter()
            .filter_map(Tuple::family)
            .collect::<std::collections::BTreeSet<_>>();
        let ids = envelope
            .writers
            .iter()
            .chain([&envelope.reviewer])
            .map(|t| t.tuple_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        require(
            envelope.writers.len() == 2
                && families.len() == 2
                && ids.len() == 3
                && envelope
                    .reviewer
                    .family()
                    .is_some_and(|f| !families.contains(f)),
            "mixed policy v1 needs two distinct writer families and one independent reviewer",
        )?;
        Ok(envelope)
    }

    pub fn to_value(&self) -> Value {
        json!({"version":VERSION,"kind":KIND,"budget_units":self.budget_units,
            "final_review_seats":self.final_review_seats,
            "writers":self.writers.iter().map(Tuple::to_value).collect::<Vec<_>>(),
            "reviewer":self.reviewer.to_value()})
    }

    pub fn sha256(&self) -> Result<String> {
        Ok(value::hash(value::canonical(&self.to_value())?))
    }

    /// The frozen writer routes judged before any write exists.
    pub fn frozen_writers(&self) -> Vec<(String, String)> {
        self.writers
            .iter()
            .map(|t| (t.provider.clone(), t.model.clone()))
            .collect()
    }

    pub fn writer(&self, tuple_id: &str) -> Option<&Tuple> {
        self.writers.iter().find(|t| t.tuple_id == tuple_id)
    }

    /// The C2 contract this owner reserves for its final review.
    pub fn allowance(&self, owner: &str, goal_sha256: &str) -> Result<Contract> {
        Ok(Contract {
            owner_id: owner.into(),
            goal_sha256: goal_sha256.into(),
            policy_sha256: self.sha256()?,
            budget_units: self.budget_units,
            final_review_seats: self.final_review_seats,
            reviewer_families: self.reviewer.family().into_iter().map(Into::into).collect(),
        })
    }
}

fn scan_decoded(value: &Value) -> Result<()> {
    match value {
        Value::String(text) => crate::planning::scan(text.as_bytes())?,
        Value::Array(items) => {
            for item in items {
                scan_decoded(item)?;
            }
        }
        Value::Object(items) => {
            for (key, item) in items {
                crate::planning::scan(key.as_bytes())?;
                scan_decoded(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The first writer route whose declared capability cannot report its
/// served family, with the provider and the capability's reason.
fn unprovable_writer(ctx: &Context<'_>, envelope: &Envelope) -> Option<(String, &'static str)> {
    envelope.writers.iter().find_map(|t| {
        let report = ctx.services.served_report(&t.provider, &t.selector);
        (!report.reported()).then(|| (t.provider.clone(), report.reason()))
    })
}

/// Reads and checks one explicit policy file for a fresh owner.
pub(crate) fn load(ctx: &Context<'_>, path: &std::path::Path) -> Result<Value> {
    let raw = ctx.bytes(path, 64 * 1024)?;
    crate::planning::scan(&raw)?;
    let decoded = value::parse(&raw)?;
    scan_decoded(&decoded)?;
    let envelope = Envelope::parse(&decoded)?;
    if let Some((provider, reason)) = unprovable_writer(ctx, &envelope) {
        return Err(Error::new(
            2,
            format!(
                "{SERVED_UNPROVABLE}:{provider}: {reason}, so its authorship could never be proved; mixed policy refused before freeze"
            ),
        ));
    }
    Ok(json!({"version":VERSION,"policy":envelope.to_value(),"policy_sha256":envelope.sha256()?}))
}

/// The frozen envelope and its digest, if this owner opted in.
pub fn frozen(row: &Value) -> Result<Option<(Envelope, String)>> {
    let Some(frozen) = row["contract"].get("mixed_execution") else {
        return Ok(None);
    };
    value::keys(frozen, &["version", "policy", "policy_sha256"], &[])?;
    let envelope = Envelope::parse(&frozen["policy"])?;
    let sha = envelope.sha256()?;
    require(
        frozen["version"] == VERSION && frozen["policy_sha256"] == sha,
        "frozen mixed execution policy digest differs",
    )?;
    Ok(Some((envelope, sha)))
}

/// Receipt invariants of envelope v1: serial candidate-gated local
/// completion with exactly two initial tasks inside the C2 and cycle caps.
pub(crate) fn check_contract(row: &Value) -> Result<()> {
    let Some((envelope, _)) = frozen(row)? else {
        return Ok(());
    };
    let contract = &row["contract"];
    require(
        contract["candidate_review_version"] == oms_command_plan::candidate_review::VERSION
            && contract["review_mode"] == "gate"
            && contract["collaboration"] == "off"
            && contract["max_writers"] == 1
            && contract["initial_tasks"] == 2
            && contract["draft_pr"] == false
            && contract.get("land").is_none()
            && contract.get("milestones").is_none()
            && contract["max_cycles"]
                .as_u64()
                .is_some_and(|max| envelope.budget_units <= max),
        "mixed execution v1 requires unattended gate, serial writers, two tasks, local completion and a budget within max-cycles",
    )?;
    require(
        row["providers"]["worker"] == envelope.writers[0].provider
            && row["providers"]["reviewer"] == envelope.reviewer.provider,
        "mixed execution providers differ from the frozen tuples",
    )
}

fn task_sha(task: &Value) -> Result<String> {
    Ok(value::hash(value::canonical(task)?))
}

/// Binds the planner's tasks, in order, to the frozen writer tuples and
/// stamps owner and policy before the proposal bytes are reviewed.
pub(crate) fn stamp(row: &Value, proposal: &mut Value) -> Result<()> {
    let (envelope, sha) = frozen(row)?.ok_or_else(|| Error::new(2, "owner has no mixed policy"))?;
    let tasks = proposal["tasks"]
        .as_array_mut()
        .filter(|tasks| tasks.len() == envelope.writers.len())
        .ok_or_else(|| Error::new(3, "mixed proposal needs exactly one task per writer"))?;
    let mut bound = vec![];
    for (task, tuple) in tasks.iter_mut().zip(&envelope.writers) {
        task["assignment"] = tuple.assignment();
        bound
            .push(json!({"id":task["id"],"tuple_id":tuple.tuple_id,"task_sha256":task_sha(task)?}));
    }
    proposal["mixed_execution"] =
        json!({"version":VERSION,"owner_id":row["owner_id"],"policy_sha256":sha,"tasks":bound});
    Ok(())
}

/// A mixed owner accepts only its own exact stamp; any other owner refuses one.
pub fn validate_proposal(row: &Value, proposal: &Value) -> Result<()> {
    let Some((envelope, sha)) = frozen(row)? else {
        return require(
            proposal.get("mixed_execution").is_none(),
            "mixed execution proposal requires its frozen owner",
        );
    };
    let stamp = &proposal["mixed_execution"];
    value::keys(
        stamp,
        &["version", "owner_id", "policy_sha256", "tasks"],
        &[],
    )?;
    let tasks = proposal["tasks"].as_array().cloned().unwrap_or_default();
    let stamped = stamp["tasks"].as_array().cloned().unwrap_or_default();
    require(
        stamp["version"] == VERSION
            && stamp["owner_id"] == row["owner_id"]
            && stamp["policy_sha256"] == sha
            && proposal["spec_sha256"] == row["spec_sha256"]
            && value::text(proposal, "id_prefix").is_empty()
            && tasks.len() == envelope.writers.len()
            && stamped.len() == tasks.len(),
        "mixed proposal owner, policy, spec or task count differs from the frozen owner",
    )?;
    for ((task, bound), tuple) in tasks.iter().zip(&stamped).zip(&envelope.writers) {
        value::keys(bound, &["id", "tuple_id", "task_sha256"], &[])?;
        require(
            bound["id"] == task["id"]
                && bound["tuple_id"] == tuple.tuple_id
                && bound["task_sha256"] == task_sha(task)?
                && task["assignment"] == tuple.assignment(),
            "mixed proposal task definition differs from its stamped tuple",
        )?;
    }
    Ok(())
}

/// Typed Plan admission binding the owner-contract and applied proposal digests.
pub(crate) fn admission(
    row: &Value,
    proposal_sha: &str,
    proposal: &Value,
) -> Result<Option<Value>> {
    let Some((envelope, sha)) = frozen(row)? else {
        return Ok(None);
    };
    validate_proposal(row, proposal)?;
    let tasks = proposal["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(&envelope.writers)
        .map(|(task, tuple)| {
            json!({"id":task["id"],"tuple_id":tuple.tuple_id,"provider":tuple.provider,
                "model":tuple.model,"reasoning_effort":tuple.effort})
        })
        .collect::<Vec<_>>();
    Ok(Some(json!({"version":1,"owner_id":row["owner_id"],
        "contract_sha256":crate::receipt::contract_digest(row),"policy_sha256":sha,
        "proposal_sha256":proposal_sha,"tasks":tasks})))
}

/// After apply the canonical Plan must carry this owner's exact admission.
pub(crate) fn check_admissions(ctx: &Context<'_>, row: &Value, required: bool) -> Result<()> {
    if frozen(row)?.is_none() {
        return Ok(());
    }
    let path = value::text(&row["proposal"], "path");
    let sha = value::text(&row["proposal"], "sha256");
    if path.is_empty() {
        return Ok(());
    }
    let plan = ctx.plan_value()?;
    let Some(recorded) = plan["mixed_admissions"].get(sha) else {
        return require(
            !required,
            "approved mixed proposal lacks its canonical Plan admission",
        );
    };
    let proposal = value::parse(&ctx.store.read(path, crate::storage::MAX_FILE)?)?;
    require(
        Some(&recorded["admission"]) == admission(row, sha, &proposal)?.as_ref(),
        "canonical mixed admission differs from the frozen owner or proposal",
    )
}

fn mixed_rows<'a>(rows: &'a [Value], owner: &str) -> impl Iterator<Item = &'a Value> {
    let owner = owner.to_owned();
    rows.iter().filter(move |row| {
        row["kind"] == CYCLE && row["contract_id"] == owner.as_str() && row.get("mixed").is_some()
    })
}

fn bound<'a>(rows: &'a [Value], owner: &str, operation: &str) -> Option<&'a Value> {
    rows.iter().find(|row| {
        row["kind"] == BOUND && row["owner_id"] == owner && row["operation_id"] == operation
    })
}

fn candidate_units(row: &Value) -> u64 {
    row["budget_units"]
        .as_u64()
        .filter(|units| (1..=2).contains(units))
        .unwrap_or(10)
}

/// Exact join for a mixed attempt: its reservation and the issued lease.
pub(crate) fn bound_cycle(rows: &[Value], owner: &str, task: &Value) -> Option<u64> {
    let operation = task["mixed_operation_id"].as_str()?;
    let lease = value::text(task, "lease_id");
    let bind = bound(rows, owner, operation)?;
    (!lease.is_empty() && bind["lease_id"] == lease && bind["task_id"] == task["id"])
        .then(|| {
            mixed_rows(rows, owner)
                .find(|row| row["mixed"]["operation_id"] == operation)
                .and_then(|row| row["cycle"].as_u64())
        })
        .flatten()
}

/// Projects every unit once: worker units move unknown -> active -> spent
/// as the reservation binds and the task leaves its claim; each writer's
/// booked candidate seats are future until a candidate row spends them.
pub fn project_usage(
    rows: &[Value],
    owner: &str,
    plan: &Value,
    envelope: &Envelope,
) -> Result<Usage> {
    let mut usage = Usage::default();
    let mut reserved = std::collections::BTreeSet::new();
    for row in mixed_rows(rows, owner) {
        let mixed = &row["mixed"];
        let id = value::text(row, "task_id");
        let tuple = envelope
            .writer(value::text(&mixed["tuple"], "tuple_id"))
            .filter(|t| mixed["tuple"] == t.to_value() && mixed["budget_units"] == WRITER_UNITS)
            .ok_or_else(|| Error::new(3, "mixed reservation names an unapproved tuple"))?;
        reserved.insert(id.to_owned());
        let task = &plan["tasks"][id];
        let state = value::text(task, "state");
        let operation = value::text(mixed, "operation_id");
        let worker = if bound(rows, owner, operation).is_none() {
            if task["mixed_operation_id"] == operation && matches!(state, "claimed" | "running") {
                &mut usage.active_units
            } else {
                &mut usage.unknown_units
            }
        } else if matches!(state, "claimed" | "running") {
            &mut usage.active_units
        } else if matches!(state, "review" | "landing" | "done") {
            &mut usage.spent_units
        } else {
            &mut usage.unknown_units
        };
        *worker += 1;
        let seats = WRITER_UNITS - 1;
        let actual = rows
            .iter()
            .filter(|r| {
                r["owner_id"] == owner
                    && CANDIDATE_ROWS.contains(&value::text(r, "kind"))
                    && r["binding"]["task_id"] == id
            })
            .map(candidate_units)
            .sum::<u64>();
        usage.spent_units += actual;
        usage.future_units += seats.saturating_sub(actual);
        usage.writers.push(Author::from_route(
            if state == "done" {
                Role::Retained
            } else {
                Role::InFlight
            },
            &tuple.provider,
            &tuple.model,
        ));
    }
    usage.spent_units += rows
        .iter()
        .filter(|r| r["kind"] == CYCLE && r["contract_id"] == owner && r.get("mixed").is_none())
        .count() as u64;
    usage.spent_units += rows
        .iter()
        .filter(|r| {
            r["owner_id"] == owner
                && CANDIDATE_ROWS.contains(&value::text(r, "kind"))
                && !reserved.contains(value::text(&r["binding"], "task_id"))
        })
        .map(candidate_units)
        .sum::<u64>();
    for (id, task) in plan["tasks"].as_object().into_iter().flatten() {
        if task["state"] == "done" && !reserved.contains(id) {
            usage.writers.push(Author {
                role: Role::Retained,
                family: None,
            });
        }
    }
    Ok(usage)
}

/// A reservation stops holding later admissions only once its exact lease
/// binding is recorded and the Plan task joined to that operation and lease
/// has left its claim. Plan state alone never settles an unbound operation.
fn settled(rows: &[Value], owner: &str, plan: &Value, reservation: &Value) -> bool {
    let operation = value::text(&reservation["mixed"], "operation_id");
    let id = value::text(reservation, "task_id");
    let task = &plan["tasks"][id];
    bound(rows, owner, operation).is_some_and(|bind| {
        bind["task_id"] == id
            && !value::text(bind, "lease_id").is_empty()
            && task["lease_id"] == bind["lease_id"]
            && task["mixed_operation_id"] == operation
            && matches!(
                value::text(task, "state"),
                "review" | "landing" | "done" | "cancelled"
            )
    })
}

pub enum Admission {
    /// Refused before any claim; `code` is the hold reason.
    Declined { code: String, detail: String },
    /// Reserved, claimed and bound; launch stays closed in this package.
    Claimed { cycle: u64, operation_id: String },
}

fn declined(code: &str, detail: impl Into<String>) -> Result<Admission> {
    Ok(Admission::Declined {
        code: code.into(),
        detail: detail.into(),
    })
}

/// Positive live proof that the frozen read-only reviewer is eligible now:
/// the resolved route itself must carry the frozen family and reach a frozen
/// data destination. The native resolver's own allowlist is not trusted here.
/// `writers` are the judged (provider, model) routes: frozen tuples before
/// any write, verified served calls before the final review. `Ok(Err(why))`
/// names the refusal, including an unresolved strict route's own reason.
pub(crate) fn reviewer_eligible(
    ctx: &Context<'_>,
    reviewer: &Tuple,
    writers: &[(String, String)],
) -> Result<std::result::Result<(), String>> {
    let route = ModelRoute {
        provider: reviewer.provider.clone(),
        model_class: String::new(),
        primary: reviewer.selector.clone(),
        fallback: String::new(),
        effort: reviewer.effort.clone(),
        fallback_effort: String::new(),
    };
    if writers.is_empty() {
        return Ok(Err("no judged writer route".into()));
    }
    for (provider, model) in writers {
        let family = model_family(provider, model);
        if family.is_none() || family == reviewer.family() {
            return Ok(Err(format!(
                "writer {provider}/{model} has no known family or shares the reviewer family"
            )));
        }
        let strict = ctx.services.resolve_strict_route(
            &ctx.repo,
            &StrictRouteRequest {
                role: "reviewer",
                route: &route,
                account: Some(&reviewer.account),
                judged_writer: Some((provider, model)),
                pinned_family: reviewer.family(),
            },
            ctx.interrupted,
        );
        let refusal = match strict {
            Ok(Some(StrictRouteShadow::Resolved(v))) => {
                let exact = v["configured"]["id"] == reviewer.entry_id.as_str()
                    && v["resolved"]["provider"] == reviewer.provider.as_str()
                    && v["resolved"]["model"] == reviewer.selector.as_str()
                    && v["resolved"]["account"] == reviewer.account.as_str()
                    && v["resolved"]["access"] == "read"
                    && model_family(
                        value::text(&v["resolved"], "provider"),
                        value::text(&v["resolved"], "model"),
                    )
                    .is_some_and(|family| reviewer.family() == Some(family))
                    && reviewer
                        .destinations
                        .iter()
                        .any(|d| v["resolved"]["provider"] == d.as_str());
                (!exact).then(|| {
                    "resolved reviewer route differs from the frozen entry, selector, account, read access, family or destinations".to_owned()
                })
            }
            Ok(Some(StrictRouteShadow::Unresolved(reason))) => {
                Some(format!("strict reviewer route unresolved: {reason}"))
            }
            Ok(None) => Some("no strict reviewer route applies".into()),
            Err(e) if e.code == 130 => return Err(e),
            Err(e) => Some(format!("strict reviewer route refused: {}", e.message)),
        };
        if let Some(reason) = refusal {
            return Ok(Err(format!(
                "judged against {provider}/{model}: {}",
                one_line(&reason, 240)
            )));
        }
    }
    Ok(Ok(()))
}

/// A bounded single-line rendering of host-supplied text for a park detail.
fn one_line(text: &str, max: usize) -> String {
    let mut line = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>();
    if line.chars().count() > max {
        line = line.chars().take(max).chain("...".chars()).collect();
    }
    line
}

fn writer_route_current(ctx: &Context<'_>, tuple: &Tuple) -> Result<bool> {
    let mut assignment = tuple.assignment();
    assignment["workload"] = "standard".into();
    Ok(
        match ctx
            .services
            .resolve_route(&ctx.repo, &assignment, "worker", ctx.interrupted)
        {
            Ok(route) => {
                route.provider == tuple.provider
                    && route.primary == tuple.model
                    && route.effort == tuple.effort
            }
            Err(e) if e.code == 130 => return Err(e),
            Err(_) => false,
        },
    )
}

/// Serial admission of one marked task: decide and reserve under
/// `PROGRESS`, claim through Plan CAS outside it, then bind the issued lease.
pub(crate) fn reserve_writer(
    ctx: &Context<'_>,
    receipt: &Value,
    task_id: &str,
    max: u64,
) -> Result<Admission> {
    let (envelope, policy) =
        frozen(receipt)?.ok_or_else(|| Error::new(2, "owner has no mixed policy"))?;
    // An owner frozen before this check existed is refused here, before any
    // reservation could hold later writers. Terminal reasons are safe ids,
    // so the provider travels in the detail.
    if let Some((provider, reason)) = unprovable_writer(ctx, &envelope) {
        return declined(
            SERVED_UNPROVABLE,
            format!(
                "{SERVED_UNPROVABLE}:{provider}: {reason}; its served model family cannot be proved; no reservation made"
            ),
        );
    }
    let owner = value::text(receipt, "owner_id");
    let contract_sha = crate::receipt::contract_digest(receipt);
    let snapshot = ctx.plan()?.load()?;
    let raw_task = snapshot.task(task_id)?;
    let task_sha = oms_command_plan::json::hash(raw_task)?;
    let task = value::from_plan(raw_task)?;
    let marker = &task["mixed_admission"];
    // Checked before any reservation: the claim refuses the same drift,
    // and a refused claim would leave an open hold behind.
    if !snapshot.mixed_definition_intact(task_id)?
        || marker["owner_id"] != owner
        || marker["contract_sha256"] != contract_sha
        || marker["policy_sha256"] != policy
        || marker["proposal_sha256"] != receipt["proposal"]["sha256"]
    {
        return declined(
            "mixed-admission-stale",
            "task admission or reviewed definition differs from the live owner, contract, policy or proposal",
        );
    }
    let Some(tuple) = envelope.writer(value::text(marker, "tuple_id")) else {
        return declined("mixed-admission-stale", "admitted tuple is not frozen");
    };
    if !writer_route_current(ctx, tuple)? {
        return declined(
            "mixed-writer-route-changed",
            "writer tuple no longer resolves to its frozen route",
        );
    }
    if let Err(why) = reviewer_eligible(ctx, &envelope.reviewer, &envelope.frozen_writers())? {
        return declined(
            "final-reviewer-ineligible",
            format!("frozen final reviewer has no live eligible bound route ({why})"),
        );
    }
    let contract = envelope.allowance(owner, value::text(receipt, "spec_sha256"))?;
    let claim = Claim {
        budget_units: WRITER_UNITS,
        writers: vec![Author::from_route(
            Role::InFlight,
            &tuple.provider,
            &tuple.model,
        )],
    };
    let operation = value::random("op_")?;
    // The Plan is read before, never under, the reservation lock; the claim
    // below still fences this exact task SHA.
    let plan = ctx.plan_value()?;
    let cycle = {
        let _lock = ctx.lock(PROGRESS)?;
        let mut rows = ctx.rows(PROGRESS)?;
        if let Some(open) = mixed_rows(&rows, owner).find(|row| !settled(&rows, owner, &plan, row))
        {
            let operation = value::text(&open["mixed"], "operation_id");
            let claimed = bound(&rows, owner, operation).is_some();
            return declined(
                if claimed {
                    TRANSPORT_UNBOUND
                } else {
                    "mixed-reservation-open"
                },
                format!(
                    "mixed operation {operation} (task {}) is still open and blocks every later writer; reconcile it first",
                    value::text(open, "task_id")
                ),
            );
        }
        if let Some(row) = Reservation::bind_row(&rows, &contract)? {
            ctx.append(PROGRESS, &row)?;
            rows.push(row);
        }
        let reservation = Reservation::fold(&rows, owner)?
            .ok_or_else(|| Error::new(3, "final review allowance reservation missing"))?;
        let usage = project_usage(&rows, owner, &plan, &envelope)?;
        if let Err(decline) = reservation.admit_writer(&contract, &usage, &claim) {
            return declined(decline.code(), format!("{decline:?}"));
        }
        let spent = crate::goal::spent_attempts(ctx)?;
        if spent >= max {
            return declined("cycles-exhausted", "goal lifetime cycle budget exhausted");
        }
        let cycle = spent + 1;
        ctx.append(
            PROGRESS,
            &json!({"schema":1,"kind":CYCLE,"ts":value::now(),"contract_id":owner,
                "run_id":ctx.run_id,"cycle":cycle,"task_id":task_id,"lease_id":"",
                "mixed":{"version":VERSION,"operation_id":operation,"owner_id":owner,
                    "contract_sha256":contract_sha,"proposal_sha256":receipt["proposal"]["sha256"],
                    "policy_sha256":policy,"plan_id":plan["plan_id"],
                    "work_ref":ctx.git(&["symbolic-ref","--quiet","HEAD"])?,
                    "base_sha":ctx.git(&["rev-parse","HEAD"])?,"task_sha256":task_sha,
                    "tuple":tuple.to_value(),"budget_units":WRITER_UNITS}}),
        )?;
        cycle
    };
    let authority = json!({"version":1,"owner_id":owner,"contract_sha256":contract_sha,
        "policy_sha256":policy,"proposal_sha256":receipt["proposal"]["sha256"],
        "tuple_id":tuple.tuple_id,"task_id":task_id,"task_sha256":task_sha,
        "operation_id":operation});
    let issued = {
        crate::checkpoint(ctx.interrupted)?;
        let _gate = ctx.gates.map(crate::storage::Gates::plan);
        ctx.plan()?
            .with_mixed_claim(Some(value::plan(&authority)?))
            .with_mixed_route(Some(value::plan(&tuple.route(&operation))?))
            .execute(
                &Request::new(Action::Claim)
                    .with("id", task_id)
                    .with("provider", &tuple.provider)
                    .with("expected-task-sha256", &task_sha)
                    .flag("json"),
            )
    };
    let issued = match issued {
        Ok(out) if out.code == 0 => value::parse(&out.stdout)?,
        Ok(out) => {
            return declined(
                "mixed-claim-refused",
                String::from_utf8_lossy(&out.stderr).into_owned(),
            );
        }
        Err(e) if e.code == 130 => return Err(e.into()),
        Err(e) => return declined("mixed-claim-refused", e.message),
    };
    let _lock = ctx.lock(PROGRESS)?;
    ctx.append(
        PROGRESS,
        &json!({"schema":1,"kind":BOUND,"ts":value::now(),"owner_id":owner,
            "operation_id":operation,"task_id":task_id,"lease_id":issued["lease_id"],
            "lease_epoch":issued["lease_epoch"],"task_sha256":issued["task_sha256"]}),
    )?;
    Ok(Admission::Claimed {
        cycle,
        operation_id: operation,
    })
}

/// A reserved mixed attempt proved unstarted and bound to its exact route.
pub(crate) struct Attempt {
    pub cycle: u64,
    pub task_id: String,
    pub tuple: Tuple,
    /// Canonical route recorded on the Plan claim.
    pub route: Value,
}

pub(crate) enum Launch {
    Held { code: String, detail: String },
    Ready(Box<Attempt>),
}

fn held(code: &str, detail: impl Into<String>) -> Result<Launch> {
    Ok(Launch::Held {
        code: code.into(),
        detail: detail.into(),
    })
}

/// The open bound operation of this owner, if any: its task id and whether
/// the Plan still shows it claimed under the bound lease.
pub(crate) fn open_attempt(ctx: &Context<'_>, receipt: &Value) -> Result<Option<(String, bool)>> {
    if frozen(receipt)?.is_none() {
        return Ok(None);
    }
    let owner = value::text(receipt, "owner_id");
    let rows = ctx.rows(PROGRESS)?;
    let plan = ctx.plan_value()?;
    for row in mixed_rows(&rows, owner) {
        if settled(&rows, owner, &plan, row) {
            continue;
        }
        let operation = value::text(&row["mixed"], "operation_id");
        let Some(bind) = bound(&rows, owner, operation) else {
            continue;
        };
        let id = value::text(row, "task_id");
        let task = &plan["tasks"][id];
        let claimed = task["state"] == "claimed"
            && task["mixed_operation_id"] == operation
            && !value::text(bind, "lease_id").is_empty()
            && task["lease_id"] == bind["lease_id"];
        return Ok(Some((id.to_owned(), claimed)));
    }
    Ok(None)
}

/// Read-only projection of this owner's first open operation, which holds
/// every later writer admission: its task, lease, Plan state, why it is open
/// and the mixed tasks it blocks. `None` when nothing is open.
pub(crate) fn blocking(ctx: &Context<'_>, receipt: &Value) -> Result<Option<Value>> {
    if frozen(receipt)?.is_none() {
        return Ok(None);
    }
    let owner = value::text(receipt, "owner_id");
    let rows = ctx.rows(PROGRESS)?;
    let plan = ctx.plan_value()?;
    let Some(open) = mixed_rows(&rows, owner).find(|row| !settled(&rows, owner, &plan, row)) else {
        return Ok(None);
    };
    let operation = value::text(&open["mixed"], "operation_id");
    let id = value::text(open, "task_id");
    let task = &plan["tasks"][id];
    let reason = match bound(&rows, owner, operation) {
        None => "mixed-reservation-open",
        Some(bind) => {
            let claimed = task["state"] == "claimed"
                && task["mixed_operation_id"] == operation
                && !value::text(bind, "lease_id").is_empty()
                && task["lease_id"] == bind["lease_id"];
            let started = rows
                .iter()
                .any(|r| r["kind"] == "autopilot-worker-call" && r["operation_id"] == operation)
                || crate::runner::operation_calls(ctx, id, operation)?
                    .is_none_or(|calls| !calls.is_empty());
            if claimed && !started {
                TRANSPORT_UNBOUND
            } else {
                ATTEMPT_UNKNOWN
            }
        }
    };
    // Tasks still awaiting their own writer admission.
    let reserved = mixed_rows(&rows, owner)
        .map(|row| value::text(row, "task_id"))
        .collect::<std::collections::BTreeSet<_>>();
    let blocks = plan["tasks"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(other, t)| {
            !reserved.contains(other.as_str())
                && t["mixed_admission"]["owner_id"] == owner
                && !matches!(value::text(t, "state"), "done" | "cancelled")
        })
        .map(|(other, _)| other.clone())
        .collect::<Vec<_>>();
    Ok(Some(json!({"operation_id":operation,"task_id":id,
        "tuple_id":open["mixed"]["tuple"]["tuple_id"],"provider":open["mixed"]["tuple"]["provider"],
        "task_state":task["state"],"lease_id":task["lease_id"],"reason":reason,
        "blocks":blocks,
        "detail":format!("mixed operation {operation} (task {id}) is open: {reason}; custody and budget are retained and every later mixed writer admission is held until it is reconciled")})))
}

/// Before any launch: the claimed task, its reservation, lease binding and
/// recorded Plan route name one operation and the frozen tuple; no worker
/// intent or physical call exists for that operation; the native resolver
/// binds exactly that entry and account now; the final reviewer is still
/// eligible; and the writer's provider can prove its served family.
pub(crate) fn prepare_launch(ctx: &Context<'_>, receipt: &Value, task_id: &str) -> Result<Launch> {
    let (envelope, policy) =
        frozen(receipt)?.ok_or_else(|| Error::new(2, "owner has no mixed policy"))?;
    let owner = value::text(receipt, "owner_id");
    let rows = ctx.rows(PROGRESS)?;
    let plan = ctx.plan_value()?;
    let task = &plan["tasks"][task_id];
    let operation = value::text(task, "mixed_operation_id");
    let reservation = mixed_rows(&rows, owner)
        .filter(|row| row["mixed"]["operation_id"] == operation)
        .collect::<Vec<_>>();
    let Some(tuple) = envelope.writer(value::text(&task["mixed_admission"], "tuple_id")) else {
        return held(ATTEMPT_UNKNOWN, "claimed mixed task names no frozen tuple");
    };
    let cycle = bound_cycle(&rows, owner, task);
    let exact = !operation.is_empty()
        && reservation.len() == 1
        && reservation[0]["task_id"] == task_id
        && reservation[0]["mixed"]["policy_sha256"] == policy.as_str()
        && reservation[0]["mixed"]["tuple"] == tuple.to_value()
        && task["state"] == "claimed"
        && task["provider"] == tuple.provider.as_str()
        && task["mixed_route"] == tuple.route(operation)
        && cycle.is_some();
    if !exact {
        return held(
            ATTEMPT_UNKNOWN,
            format!("mixed task {task_id} lacks its exact reserved, bound and claimed operation"),
        );
    }
    let started = rows
        .iter()
        .any(|r| r["kind"] == "autopilot-worker-call" && r["operation_id"] == operation)
        || crate::runner::operation_calls(ctx, task_id, operation)?
            .is_none_or(|calls| !calls.is_empty());
    if started {
        return held(
            ATTEMPT_UNKNOWN,
            format!(
                "mixed operation {operation} may have reached a provider; custody and budget are retained without a replacement launch"
            ),
        );
    }
    let resolved = ctx.services.resolve_mixed_route(
        &ctx.repo,
        &crate::services::MixedRouteRequest {
            entry_id: &tuple.entry_id,
            provider: &tuple.provider,
            selector: &tuple.selector,
            effort: &tuple.effort,
            account: &tuple.account,
            role: &tuple.role,
            access: &tuple.access,
            destinations: &tuple.destinations,
            judged_writers: &[],
            pinned_family: None,
        },
        ctx.interrupted,
    );
    let resolved = match resolved {
        Ok(v) => v,
        Err(e) if e.code == 130 => return Err(e),
        Err(e) => return held(TRANSPORT_UNBOUND, e.message),
    };
    if !route_matches(&resolved, tuple) {
        return held(
            ROUTE_CHANGED,
            "native resolver bound a different entry, selector, effort, account or access",
        );
    }
    let report = ctx.services.served_report(&tuple.provider, &tuple.selector);
    if !report.reported() {
        return held(
            SERVED_UNPROVEN,
            format!(
                "{} cannot prove its served model family per call ({}); its mixed launch stays held",
                tuple.provider,
                report.reason()
            ),
        );
    }
    if let Err(why) = reviewer_eligible(ctx, &envelope.reviewer, &envelope.frozen_writers())? {
        return held(
            "final-reviewer-ineligible",
            format!("frozen final reviewer has no live eligible bound route ({why})"),
        );
    }
    Ok(Launch::Ready(Box::new(Attempt {
        cycle: cycle.unwrap_or_default(),
        task_id: task_id.to_owned(),
        tuple: tuple.clone(),
        route: tuple.route(operation),
    })))
}

/// The resolver's exact physical tuple and entry equal the frozen writer.
fn route_matches(v: &Value, tuple: &Tuple) -> bool {
    let resolved = &v["resolved"];
    v["configured"]["id"] == tuple.entry_id.as_str()
        && resolved["provider"] == tuple.provider.as_str()
        && resolved["model"] == tuple.selector.as_str()
        // A fixed-effort reviewer resolves no physical effort.
        && match &resolved["effort"] {
            Value::Null => tuple.effort.is_empty(),
            effort => effort == tuple.effort.as_str(),
        }
        && resolved["account"] == tuple.account.as_str()
        && resolved["access"] == tuple.access.as_str()
        && value::digest(value::text(v, "policy_sha256"))
        && model_family(
            value::text(resolved, "provider"),
            value::text(resolved, "model"),
        )
        .is_some_and(|family| tuple.family() == Some(family))
        && tuple.destinations.contains(&tuple.provider)
}

/// Producer-checked authorship of a mixed Review before candidate admission
/// or integration: the producer index row Plan retained and digest-pinned at
/// Review (never the mutable JSONL) succeeded for the reserved operation,
/// carries the claimed route and the reserved family as served by the
/// provider stream, and names the one served physical call. Every closed
/// physical call of the operation must be that call with the tuple's
/// identity: an extra call (a fallback included) has no served evidence of
/// its own. Returns the served physical call id. Evidence only: the route's
/// declared capability is never consulted here.
pub(crate) fn check_authorship(ctx: &Context<'_>, task: &Value) -> Result<String> {
    let route = &task["mixed_route"];
    let operation = value::text(route, "operation_id");
    let id = value::text(task, "id");
    let family = model_family(
        value::text(route, "provider"),
        value::text(route, "selector"),
    );
    let result = &task["delegate_result"];
    let reference = &result["index"];
    let row = ctx
        .store
        .read(value::text(reference, "path"), 64 * 1024)
        .ok()
        .filter(|raw| {
            result["kind"] == "native-delegate-review"
                && value::digest(value::text(reference, "sha256"))
                && value::hash(raw) == value::text(reference, "sha256")
        })
        .and_then(|raw| value::parse(&raw).ok())
        .unwrap_or(Value::Null);
    let call = value::text(&row, "served_call_id");
    let served = !operation.is_empty()
        && !call.is_empty()
        && row["kind"] == "delegate"
        && row["operation_id"] == operation
        && row["exit"] == 0
        && row["state"] == "review"
        && row["task_id"] == id
        && row["plan_binding"]["mixed"] == *route
        && row["patch_sha256"] == result["patch"]["sha256"]
        && family.is_some_and(|family| row["served_family"] == family);
    let unproven = |detail: &str| {
        Err(Error::new(
            2,
            format!("{SERVED_UNPROVEN}: task {id} {detail}; candidate held"),
        ))
    };
    if !served {
        return unproven("lacks positive served-family evidence for its reserved physical call");
    }
    let calls = crate::runner::operation_calls(ctx, id, operation)?.unwrap_or_default();
    let identical = |identity: &oms_command_telemetry::store::usage::Identity| {
        identity.call_id == call
            && identity.provider == value::text(route, "provider")
            // The producer records the `default` alias as unnamed.
            && identity.account.as_deref().unwrap_or("default") == value::text(route, "account")
            && identity.selected_model.as_deref() == Some(value::text(route, "selector"))
    };
    if calls.is_empty() || !calls.iter().all(identical) {
        return unproven("has a physical call without its own served-family evidence");
    }
    Ok(call.to_owned())
}

/// Final-review hold codes; each is a safe terminal id.
pub const REVIEW_UNPROVEN: &str = "mixed-final-review-authors-unproven";
pub const REVIEW_UNBOUND: &str = "mixed-final-review-unbound";
pub const REVIEW_UNKNOWN: &str = "mixed-final-review-unknown";
pub const REVIEW_STALE: &str = "mixed-final-review-subject-changed";
pub const REVIEW_INPUT: &str = "mixed-final-review-input-invalid";
pub const REVIEW_RELEASED: &str = "mixed-final-review-released-before-spawn";

/// Every writer route that physically authored this owner's tree, from
/// verified evidence only: each reserved task that reached the tree passes
/// [`check_authorship`] and contributes its served physical call. Any other
/// closed call of the operation (a fallback included), any unproven or
/// unreserved contributor, or a reserved task without a retained candidate,
/// yields `Err(detail)`.
fn verified_writers(
    ctx: &Context<'_>,
    owner: &str,
    rows: &[Value],
    plan: &Value,
) -> Result<std::result::Result<Vec<(String, String)>, String>> {
    let mut writers = vec![];
    let mut reserved = std::collections::BTreeSet::new();
    for row in mixed_rows(rows, owner) {
        let id = value::text(row, "task_id");
        let operation = value::text(&row["mixed"], "operation_id");
        reserved.insert(id.to_owned());
        let mut task = plan["tasks"][id].clone();
        match value::text(&task, "state") {
            "cancelled" => continue,
            "review" | "landing" | "done" => {}
            state => return Ok(Err(format!("mixed task {id} is still {state}"))),
        }
        if task["mixed_operation_id"] != operation {
            return Ok(Err(format!("mixed task {id} is not joined to {operation}")));
        }
        task["id"] = id.into();
        let served = match check_authorship(ctx, &task) {
            Ok(served) => served,
            Err(e) => return Ok(Err(e.message)),
        };
        let calls = crate::runner::operation_calls(ctx, id, operation)?.unwrap_or_default();
        if calls.is_empty() {
            return Ok(Err(format!("mixed task {id} has no closed physical call")));
        }
        for call in calls {
            // Served evidence joins one call; any other contributor's family
            // would only be its requested model, which is never assumed.
            if call.call_id != served {
                return Ok(Err(format!(
                    "{SERVED_UNPROVEN}: mixed task {id} has a physical call without its own served-family evidence"
                )));
            }
            let model = call.selected_model.unwrap_or_default();
            if model_family(&call.provider, &model).is_none() {
                return Ok(Err(format!(
                    "mixed task {id} has a physical call of unknown family"
                )));
            }
            writers.push((call.provider, model));
        }
    }
    for (id, task) in plan["tasks"].as_object().into_iter().flatten() {
        if task["state"] == "done" && !reserved.contains(id) {
            return Ok(Err(format!(
                "task {id} reached the tree without a reservation"
            )));
        }
    }
    if writers.is_empty() {
        return Ok(Err("no verified writer authored the goal".into()));
    }
    writers.sort();
    writers.dedup();
    Ok(Ok(writers))
}

pub(crate) enum FinalReview {
    Held {
        code: String,
        detail: String,
    },
    /// Admitted against the verified authors and not yet consumed: the caller
    /// resolves every pre-dispatch input and the producer preflight first,
    /// then [`consume_final_review`] charges the allowance before any spawn.
    Admitted {
        settlement_id: String,
        reviewer: Box<Tuple>,
        writers: Vec<(String, String)>,
    },
    /// Replay of this owner's consumed final review of the same subject.
    Settled(crate::review_allowance::Outcome),
}

fn review_held(code: &str, detail: impl Into<String>) -> Result<FinalReview> {
    Ok(FinalReview::Held {
        code: code.into(),
        detail: detail.into(),
    })
}

fn review_held_some(code: &str, detail: impl Into<String>) -> Result<Option<FinalReview>> {
    review_held(code, detail).map(Some)
}

/// The exact subject one final review judges: the reviewed commit and tree,
/// the Plan bytes, the frozen verifier, purpose and covered criteria.
pub(crate) struct ReviewSubject<'a> {
    pub verify: &'a str,
    pub covers: &'a [String],
    pub purpose: &'a str,
}

/// A clean working tree on a resolvable frozen base, or why not: the
/// producer reviews the working tree against that base, so the subject is
/// the committed tree only when nothing is uncommitted or untracked.
fn subject_ready(ctx: &Context<'_>, receipt: &Value) -> Result<std::result::Result<(), String>> {
    if let Err(e) = ctx.clean() {
        return Ok(Err(e.message));
    }
    let base = value::text(&receipt["contract"], "base_sha");
    if base.is_empty()
        || base.starts_with('-')
        || ctx
            .git(&["rev-parse", "--verify", &format!("{base}^{{commit}}")])
            .is_err()
    {
        return Ok(Err("the frozen review base is not a commit".into()));
    }
    Ok(Ok(()))
}

/// `final_<contract>_<subject>`: a settlement replays only for the same
/// frozen allowance and the same reviewed base, tree, Plan and verifier.
fn final_contract(
    ctx: &Context<'_>,
    receipt: &Value,
    subject: &ReviewSubject<'_>,
) -> Result<(Envelope, Contract, String, String)> {
    let (envelope, _) =
        frozen(receipt)?.ok_or_else(|| Error::new(2, "owner has no mixed policy"))?;
    let contract = envelope.allowance(
        value::text(receipt, "owner_id"),
        value::text(receipt, "spec_sha256"),
    )?;
    let prefix = format!("final_{}_", &contract.sha256()?[..32]);
    let base = value::text(&receipt["contract"], "base_sha");
    let digest = value::hash(value::canonical(&json!({
        "base": ctx.git(&["rev-parse", "--verify", &format!("{base}^{{commit}}")])?,
        "head": ctx.git(&["rev-parse", "HEAD"])?,
        "tree": ctx.git(&["rev-parse", "HEAD^{tree}"])?,
        "plan_sha256": value::hash(ctx.store.read(crate::storage::ACTIVE, 8 * crate::storage::MAX_FILE)?),
        "verify_sha256": value::hash(subject.verify),
        "purpose": subject.purpose,
        "covers": subject.covers,
    }))?);
    let id = format!("{prefix}{}", &digest[..32]);
    Ok((envelope, contract, prefix, id))
}

fn replayed(reservation: &Reservation, prefix: &str, id: &str) -> Option<Result<FinalReview>> {
    let settlement = reservation.settlement.as_ref()?;
    Some(if settlement.settlement_id == id {
        Ok(FinalReview::Settled(settlement.outcome))
    } else if settlement.settlement_id.starts_with(prefix) {
        review_held(
            REVIEW_STALE,
            "the consumed final review judged a different tree, Plan or verifier; the one allowance is spent",
        )
    } else {
        review_held(
            "final-review-already-settled",
            "the allowance was consumed by another settlement",
        )
    })
}

/// Before the one bound final review, without consuming anything: replay a
/// consumed allowance of this exact subject; prove the actual author set;
/// judge the reserved reviewer against it; bind the exact reviewer tuple
/// natively for read access.
pub(crate) fn prepare_final_review(
    ctx: &Context<'_>,
    receipt: &Value,
    subject: &ReviewSubject<'_>,
) -> Result<FinalReview> {
    if let Err(detail) = subject_ready(ctx, receipt)? {
        return review_held(REVIEW_INPUT, detail);
    }
    let (envelope, _, prefix, id) = final_contract(ctx, receipt, subject)?;
    let owner = value::text(receipt, "owner_id");
    let rows = ctx.rows(PROGRESS)?;
    if let Some(replay) = Reservation::fold(&rows, owner)?
        .as_ref()
        .and_then(|r| replayed(r, &prefix, &id))
    {
        return replay;
    }
    // Only the whole-goal review may spend the single allowance.
    if subject.purpose != "goal" {
        return review_held(
            "mixed-intermediate-review-unsupported",
            format!(
                "a mixed owner has one final review; {} review is not bound",
                subject.purpose
            ),
        );
    }
    let plan = ctx.plan_value()?;
    let writers = match verified_writers(ctx, owner, &rows, &plan)? {
        Ok(writers) => writers,
        Err(detail) => return review_held(REVIEW_UNPROVEN, detail),
    };
    let reviewer = &envelope.reviewer;
    if let Err(why) = reviewer_eligible(ctx, reviewer, &writers)? {
        return review_held(
            "final-reviewer-ineligible",
            format!(
                "reserved reviewer shares a verified writer family or has no live bound route ({why})"
            ),
        );
    }
    let resolved = ctx.services.resolve_mixed_route(
        &ctx.repo,
        &crate::services::MixedRouteRequest {
            entry_id: &reviewer.entry_id,
            provider: &reviewer.provider,
            selector: &reviewer.selector,
            effort: &reviewer.effort,
            account: &reviewer.account,
            role: &reviewer.role,
            access: &reviewer.access,
            destinations: &reviewer.destinations,
            judged_writers: &writers,
            pinned_family: reviewer.family(),
        },
        ctx.interrupted,
    );
    match resolved {
        Ok(v) if route_matches(&v, reviewer) => {}
        Ok(_) => {
            return review_held(
                ROUTE_CHANGED,
                "native resolver bound a different reviewer entry, selector, effort, account or access",
            );
        }
        Err(e) if e.code == 130 => return Err(e),
        Err(e) => return review_held(TRANSPORT_UNBOUND, e.message),
    }
    Ok(FinalReview::Admitted {
        settlement_id: id,
        reviewer: Box::new(reviewer.clone()),
        writers,
    })
}

/// Charges the allowance once as unknown under the lock, after every
/// pre-dispatch input and the producer preflight passed: replay, a changed
/// contract or a failed admission still holds without a charge. `None` is
/// a fresh charge recording `dispatch`, the fresh operation id the one
/// dispatch carries; the caller must then dispatch once with it.
pub(crate) fn consume_final_review(
    ctx: &Context<'_>,
    receipt: &Value,
    subject: &ReviewSubject<'_>,
    settlement_id: &str,
    dispatch: &str,
    writers: &[(String, String)],
) -> Result<Option<FinalReview>> {
    if let Err(detail) = subject_ready(ctx, receipt)? {
        return review_held_some(REVIEW_INPUT, detail);
    }
    let (envelope, contract, prefix, id) = final_contract(ctx, receipt, subject)?;
    if id != settlement_id {
        return review_held_some(
            REVIEW_STALE,
            "the review subject changed between admission and dispatch",
        );
    }
    let owner = value::text(receipt, "owner_id");
    let plan = ctx.plan_value()?;
    let _lock = ctx.lock(PROGRESS)?;
    let rows = ctx.rows(PROGRESS)?;
    let Some(reservation) = Reservation::fold(&rows, owner)? else {
        return review_held_some(
            "final-review-allowance-missing",
            "no final review allowance was reserved",
        );
    };
    if let Some(replay) = replayed(&reservation, &prefix, &id) {
        return replay.map(Some);
    }
    if reservation.contract != contract {
        return review_held_some(
            "final-review-contract-changed",
            "the reserved allowance differs from the frozen owner",
        );
    }
    let reviewer = &envelope.reviewer;
    let mut usage = project_usage(&rows, owner, &plan, &envelope)?;
    usage.writers = writers
        .iter()
        .map(|(provider, model)| Author::from_route(Role::Retained, provider, model))
        .collect();
    match reservation.admit_final_review(&usage) {
        Err(decline) => return review_held_some(decline.code(), format!("{decline:?}")),
        Ok(families)
            if !reviewer
                .family()
                .is_some_and(|f| families.iter().any(|e| e == f)) =>
        {
            return review_held_some(
                "independent-reviewer-unavailable",
                "the reserved reviewer family is not eligible for the verified authors",
            );
        }
        Ok(_) => {}
    }
    if let Some(mut row) = reservation.settle_row(&id, crate::review_allowance::Outcome::Unknown)? {
        row["dispatch_operation_id"] = dispatch.into();
        ctx.append(PROGRESS, &row)?;
    }
    Ok(None)
}

/// After the producer returns: the tree is still clean and the subject is
/// still the one charged, so a verdict may settle that settlement id.
pub(crate) fn subject_current(
    ctx: &Context<'_>,
    receipt: &Value,
    subject: &ReviewSubject<'_>,
    settlement_id: &str,
) -> Result<bool> {
    Ok(subject_ready(ctx, receipt)?.is_ok()
        && final_contract(ctx, receipt, subject)?.3 == settlement_id)
}

/// A verdict settles only the charged call: the producer run is the one
/// run of the per-seat index row carrying this dispatch's fresh operation id
/// (`dispatch`, recorded with the charge before spawn), and the verdict must
/// be that run's single seat with the reserved reviewer's provider and exact
/// selector. A verdict another run left in the directory, even under the
/// same settlement id, or a producer that sent no reviewer call, never
/// settles it.
pub(crate) fn charged_review(
    ctx: &Context<'_>,
    packet: &Value,
    dispatch: &str,
    reviewer: &Tuple,
) -> Result<()> {
    let run = value::text(packet, "run");
    let seats = packet["verdict"]["seats"].as_array().map(Vec::as_slice);
    let artifact = match seats {
        Some([seat]) if seat["provider"] == reviewer.provider.as_str() => {
            value::text(seat, "artifact")
        }
        _ => "",
    };
    let index = ctx
        .source
        .read(".oms/artifacts/index.jsonl", crate::storage::MAX_LEDGER)?;
    let rows = index
        .split(|b| *b == b'\n')
        .filter(|b| !b.is_empty())
        .map(value::parse)
        .collect::<Result<Vec<_>>>()?;
    let calls = rows
        .iter()
        .filter(|r| r["kind"] == "review" && r["operation_id"] == dispatch)
        .collect::<Vec<_>>();
    require(
        !artifact.is_empty()
            && matches!(calls.as_slice(), [call]
                if call["run"] == run
                    && call["provider"] == reviewer.provider.as_str()
                    && call["model"] == reviewer.selector.as_str()
                    && std::path::Path::new(value::text(call, "artifact")).file_name()
                        == Some(std::ffi::OsStr::new(artifact))),
        "review verdict is not backed by this charged reviewer call",
    )
}

/// Returns the unknown charge of `settlement_id` after a refusal confirmed
/// before any provider process started; nothing else is ever released.
pub(crate) fn release_final_review(
    ctx: &Context<'_>,
    receipt: &Value,
    settlement_id: &str,
) -> Result<()> {
    let owner = value::text(receipt, "owner_id");
    let _lock = ctx.lock(PROGRESS)?;
    let rows = ctx.rows(PROGRESS)?;
    let reservation = Reservation::fold(&rows, owner)?
        .ok_or_else(|| Error::new(3, "final review allowance reservation missing"))?;
    ctx.append(PROGRESS, &reservation.release_row(settlement_id)?)
}

/// Reconciles the consumed allowance once; unknown is a replay no-op.
pub(crate) fn settle_final_review(
    ctx: &Context<'_>,
    receipt: &Value,
    settlement_id: &str,
    outcome: crate::review_allowance::Outcome,
) -> Result<()> {
    let owner = value::text(receipt, "owner_id");
    let _lock = ctx.lock(PROGRESS)?;
    let rows = ctx.rows(PROGRESS)?;
    let reservation = Reservation::fold(&rows, owner)?
        .ok_or_else(|| Error::new(3, "final review allowance reservation missing"))?;
    if let Some(row) = reservation.settle_row(settlement_id, outcome)? {
        ctx.append(PROGRESS, &row)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoded_scan_covers_nested_values_and_keys() {
        let sensitive = ["tok", "en", "\"", "=fixture"].concat();
        assert!(scan_decoded(&json!({"outer": [sensitive]})).is_err());
        let mut object = serde_json::Map::new();
        object.insert(sensitive, Value::Null);
        assert!(scan_decoded(&json!([object])).is_err());
    }
}
