//! Opt-in bounded enumeration of schema-3 route tuples. It reads only the
//! supplied policy, routing inputs and request: no clock, filesystem,
//! environment or model call. The result is a recommendation, never launch
//! authority; account homes, served models and entitlement are rechecked by
//! the allocation and launch path. Unknown evidence holds or excludes a tuple
//! with a reason and is never reported as eligible or free.
use super::*;

/// Hard upper bound on generated tuple rows, duplicates included.
pub const MAX_TUPLE_CANDIDATES: usize = 64;
/// Catalog age bound at decision time, unless the request narrows it.
pub const DEFAULT_CATALOG_MAX_AGE_SECONDS: u64 = 24 * 60 * 60;

/// Explicit pins filter declared tuples and never rewrite them. `model`
/// matches the declared base model or the resolved exact selector.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TuplePins {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub account: Option<String>,
}
impl TuplePins {
    fn is_empty(&self) -> bool {
        self.provider.is_none()
            && self.model.is_none()
            && self.effort.is_none()
            && self.account.is_none()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct EnumerationRequest {
    pub owner: String,
    pub role: String,
    pub tier: Option<String>,
    pub access: String,
    pub cap: usize,
    /// Decision time; catalog, capability, quota and daily-cap checks use it.
    pub now: u64,
    pub pins: TuplePins,
    pub catalog_max_age_seconds: u64,
    /// Providers approved to receive this task's data; `None` is unknown.
    pub data_destinations: Option<BTreeSet<String>>,
    /// Shared quota pool label keyed by `provider` or `provider:account`.
    /// Unlisted keys are their own pool.
    pub pools: BTreeMap<String, String>,
    /// Verified served family (`openai`/`anthropic`/`google`) keyed by
    /// `provider:selector`; identifier-derived family stays unverified.
    pub verified_families: BTreeMap<String, String>,
    /// Reported comparable cost keyed by `provider:selector:effort`.
    pub costs: BTreeMap<String, u64>,
    /// When set, unknown cost holds and a higher reported cost excludes.
    pub cost_ceiling: Option<u64>,
}
impl EnumerationRequest {
    pub fn new(owner: &str, role: &str, access: &str, now: u64) -> Self {
        Self {
            owner: owner.into(),
            role: role.into(),
            tier: None,
            access: access.into(),
            cap: MAX_TUPLE_CANDIDATES,
            now,
            pins: TuplePins::default(),
            catalog_max_age_seconds: DEFAULT_CATALOG_MAX_AGE_SECONDS,
            data_destinations: None,
            pools: BTreeMap::new(),
            verified_families: BTreeMap::new(),
            costs: BTreeMap::new(),
            cost_ceiling: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TupleStatus {
    Eligible,
    Hold,
    Excluded,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EnumerationOutcome {
    Recommended,
    Hold,
    Unavailable,
}

/// One enumerated tuple. Account aliases stay out of serialized traces; the
/// registry position and pool index identify them there.
#[derive(Clone, Debug, Serialize)]
pub struct TupleRow {
    pub entry_id: String,
    pub tier: String,
    pub index: usize,
    pub provider: String,
    pub base_model: String,
    pub selector: Option<String>,
    pub effort: String,
    #[serde(skip)]
    pub account: Option<String>,
    pub account_index: Option<usize>,
    pub pool: usize,
    pub execution_profile: Option<&'static str>,
    pub role: String,
    pub access: String,
    pub family: Option<String>,
    pub family_evidence: &'static str,
    pub effort_support: Option<EffortSupport>,
    pub catalog_age_seconds: Option<u64>,
    /// `None` is unknown, never zero.
    pub cost: Option<u64>,
    pub status: TupleStatus,
    pub reason: Option<&'static str>,
    pub duplicate_of: Option<usize>,
    pub rank: Option<usize>,
    /// Same digest as `Route::tuple_sha256` once the exact selector is known.
    pub tuple_sha256: Option<String>,
    /// Digest of the policy this row was enumerated from; a binder refuses a
    /// row whose origin differs from the policy it binds against.
    #[serde(skip)]
    pub policy_sha256: String,
}

/// Shared availability, read once per account/pool however many tuples use it.
#[derive(Clone, Debug, Serialize)]
pub struct PoolRow {
    pub provider: String,
    pub scope: &'static str,
    pub members: usize,
    pub tuples: usize,
    pub eligible: usize,
    /// Most-used known member reading; only a lower bound when `quota` is
    /// stale or unavailable, and then never a ranking input.
    pub weekly_used: Option<u8>,
    pub(super) quota: QuotaFreshness,
}

#[derive(Clone, Debug, Serialize)]
pub struct TupleEnumeration {
    pub schema: u64,
    pub policy_sha256: String,
    pub tier: String,
    pub role: String,
    pub access: String,
    pub cap: usize,
    pub declared: usize,
    pub pin_filtered: usize,
    pub generated: usize,
    pub truncated: usize,
    pub first_truncated: Option<String>,
    pub duplicates: usize,
    pub ranking_basis: &'static str,
    pub pools: Vec<PoolRow>,
    pub tuples: Vec<TupleRow>,
    pub outcome: EnumerationOutcome,
    pub reason: Option<&'static str>,
    /// Explicit pins never fall back; otherwise the caller may use the legacy
    /// allocation when no tuple is recommended.
    pub legacy_allowed: bool,
}
impl TupleEnumeration {
    pub fn recommended(&self) -> Option<&TupleRow> {
        self.tuples.iter().find(|row| row.rank == Some(1))
    }
}

/// Timestamped fixture evidence for one exact physical route and account.
#[derive(Clone, Debug)]
pub struct FixtureHealth {
    pub route: PhysicalRoute,
    pub observed_at: u64,
    pub expires_at: u64,
    pub healthy: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct HealthSkip {
    pub entry_id: String,
    pub tuple_sha256: Option<String>,
    pub reason: &'static str,
}

/// Evidence only: this cannot authorize, change, or issue a launch.
#[derive(Clone, Debug, Serialize)]
pub struct HealthShadow {
    pub outcome: &'static str,
    pub reason: Option<&'static str>,
    pub alternate: Option<TupleRow>,
    pub skips: Vec<HealthSkip>,
    pub reasons: BTreeMap<&'static str, usize>,
    pub pin_filtered: usize,
    pub truncated: usize,
}

fn fixture_route(row: &TupleRow) -> Option<PhysicalRoute> {
    let model = row.selector.clone()?;
    let effort = if row.provider == "antigravity" {
        native_model::agy_selector_effort(&model).map(str::to_owned)
    } else {
        (!row.effort.is_empty()).then(|| row.effort.clone())
    };
    Some(PhysicalRoute {
        provider: row.provider.clone(),
        model,
        effort,
        account: row.account.clone()?,
        access: row.access.clone(),
    })
}

fn fixture_health<'a>(
    route: &PhysicalRoute,
    health: &'a [FixtureHealth],
    now: u64,
) -> std::result::Result<&'a FixtureHealth, &'static str> {
    let mut matches = health.iter().filter(|item| item.route == *route);
    let item = matches.next().ok_or("health_unknown")?;
    if matches.next().is_some() {
        return Err("health_ambiguous");
    }
    if item.observed_at > now || item.expires_at <= now || item.observed_at >= item.expires_at {
        return Err("health_stale");
    }
    Ok(item)
}

/// Evaluate recorded fixture health against the unchanged authorized request.
/// `review_floor_satisfied` must be established by the fixture's plan evidence;
/// absent or unsatisfied evidence must be passed as false.
pub fn shadow_health_fallback(
    policy: &Policy,
    request: &EnumerationRequest,
    inputs: &RoutingInputs,
    incumbent: &PhysicalRoute,
    health: &[FixtureHealth],
    review_floor_satisfied: bool,
) -> Result<HealthShadow> {
    let mut enumeration = enumerate_tuples(policy, request, inputs)?;
    let incumbent_present = enumeration
        .tuples
        .iter()
        .any(|row| fixture_route(row).as_ref() == Some(incumbent));
    let incumbent_health = fixture_health(incumbent, health, request.now);
    let mut skips = Vec::new();
    let mut reasons = BTreeMap::new();
    for row in &mut enumeration.tuples {
        let route = fixture_route(row);
        let reason = if row.status != TupleStatus::Eligible {
            row.reason.or(Some("tuple_ineligible"))
        } else if route.as_ref() == Some(incumbent) {
            Some(match incumbent_health {
                Ok(item) if item.healthy => "incumbent_healthy",
                Ok(_) => "incumbent_unhealthy",
                Err(reason) => reason,
            })
        } else if let Some(route) = route {
            match fixture_health(&route, health, request.now) {
                Ok(item) if item.healthy => None,
                Ok(_) => Some("health_unhealthy"),
                Err(reason) => Some(reason),
            }
        } else {
            Some("route_account_unbound")
        };
        if let Some(reason) = reason {
            *reasons.entry(reason).or_insert(0) += 1;
            skips.push(HealthSkip {
                entry_id: row.entry_id.clone(),
                tuple_sha256: row.tuple_sha256.clone(),
                reason,
            });
            row.rank = None;
        }
    }
    let first_rank = enumeration.tuples.iter().filter_map(|row| row.rank).min();
    if let Some(rank) = first_rank {
        for row in &mut enumeration.tuples {
            if row.rank == Some(rank) {
                row.rank = Some(1);
            }
        }
    }
    let reason = if !incumbent_present {
        Some("incumbent_unavailable")
    } else if !review_floor_satisfied {
        Some("review_floor_unmet")
    } else if enumeration.truncated > 0 {
        Some("enumeration_truncated")
    } else {
        match incumbent_health {
            Err(reason) => Some(reason),
            Ok(item) if item.healthy => Some("incumbent_healthy"),
            Ok(_) if enumeration.recommended().is_none() => Some("no_healthy_alternate"),
            Ok(_) => None,
        }
    };
    let alternate = if reason.is_none() {
        enumeration.recommended().cloned()
    } else {
        None
    };
    Ok(HealthShadow {
        outcome: if alternate.is_some() {
            "fallback"
        } else {
            "hold"
        },
        reason,
        alternate,
        skips,
        reasons,
        pin_filtered: enumeration.pin_filtered,
        truncated: enumeration.truncated,
    })
}

/// Read-only selection for supervised preflight; it grants no authority.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StrictRoute {
    pub schema: u64,
    pub configured: Candidate,
    pub requested: TuplePins,
    pub resolved: PhysicalRoute,
    pub identity: CandidateIdentity,
    pub policy_sha256: String,
    pub evidence_sha256: String,
    /// Decision time, deliberately excluded from the evidence digest.
    pub observed_at: u64,
    pub effort_mode: StrictEffortMode,
    pub execution_profile: Option<String>,
    pub served: Option<PhysicalRoute>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StrictEffortMode {
    NativeFixed,
    ProviderDefault,
    Explicit,
}

/// Values extracted from the would-be physical invocation or receipt.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PhysicalRoute {
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub account: String,
    pub access: String,
}

impl StrictRoute {
    /// Compare only; this neither invokes a provider nor retries another route.
    pub fn matches_physical(&self, physical: &PhysicalRoute) -> bool {
        self.resolved == *physical
    }
    /// Compare with the launch the transport is about to make. A field that
    /// is not yet bound is unknown, never assumed equal. An Antigravity
    /// selector suffix and an explicit effort argument are both read; when
    /// they disagree the launch is a recorded mismatch, never a match.
    pub fn shadow_planned(&self, launch: &PlannedLaunch) -> ShadowCheck {
        let selector = (launch.provider == "antigravity")
            .then(|| {
                launch
                    .model
                    .as_deref()
                    .and_then(native_model::agy_selector_effort)
            })
            .flatten();
        let contradiction = matches!((selector, &launch.effort),
            (Some(suffix), Some(argument)) if suffix != argument);
        let effort = launch
            .effort
            .clone()
            .or_else(|| selector.map(str::to_owned));
        let mut check = self.differences(
            &launch.provider,
            launch.model.as_deref(),
            &effort,
            launch.account.as_deref(),
            &launch.access,
        );
        check.observation = "planned_launch";
        if contradiction {
            if !check.differs.contains(&"effort") {
                check.differs.push("effort");
            }
            check.differs.push("effort_contradiction");
            check.status = ShadowStatus::Mismatch;
        }
        if let (Some(model), Some(account)) = (&launch.model, &launch.account) {
            check.status = if check.differs.is_empty()
                && self.matches_physical(&PhysicalRoute {
                    provider: launch.provider.clone(),
                    model: model.clone(),
                    effort,
                    account: account.clone(),
                    access: launch.access.clone(),
                }) {
                ShadowStatus::Match
            } else {
                ShadowStatus::Mismatch
            };
        }
        check
    }
    /// Compare with a served receipt; `None` (nothing observed) is unknown,
    /// distinct from an observed mismatch.
    pub fn shadow_served(&self, served: Option<&PhysicalRoute>) -> ShadowCheck {
        let Some(served) = served else {
            return ShadowCheck {
                status: ShadowStatus::Unknown,
                observation: "not_observed",
                differs: vec![],
                unknown: vec!["served"],
            };
        };
        let mut check = self.differences(
            &served.provider,
            Some(&served.model),
            &served.effort,
            Some(&served.account),
            &served.access,
        );
        check.observation = "served_receipt";
        check.status = if self.matches_physical(served) {
            ShadowStatus::Match
        } else {
            ShadowStatus::Mismatch
        };
        check
    }
    /// Shadow record for one launch: evidence only, never a gate or a grant.
    pub fn shadow_evidence(
        &self,
        planned: &PlannedLaunch,
        served: Option<&PhysicalRoute>,
    ) -> Result<Value> {
        let planned = self.shadow_planned(planned);
        Ok(
            serde_json::json!({"schema":1,"mode":"shadow","status":planned.status,
            "route":serde_json::to_value(self).map_err(|_| Error::new("invalid strict route"))?,
            "planned":planned,"served":self.shadow_served(served)}),
        )
    }
    fn differences(
        &self,
        provider: &str,
        model: Option<&str>,
        effort: &Option<String>,
        account: Option<&str>,
        access: &str,
    ) -> ShadowCheck {
        let resolved = &self.resolved;
        let mut differs = vec![];
        for (field, same) in [
            ("provider", provider == resolved.provider),
            ("model", model == Some(resolved.model.as_str())),
            ("effort", *effort == resolved.effort),
            ("access", access == resolved.access),
        ] {
            if !same {
                differs.push(field);
            }
        }
        let mut unknown = vec![];
        match account {
            Some(account) if account != resolved.account => differs.push("account"),
            Some(_) => {}
            None => unknown.push("account"),
        }
        ShadowCheck {
            status: if differs.is_empty() {
                ShadowStatus::Unknown
            } else {
                ShadowStatus::Mismatch
            },
            observation: "",
            differs,
            unknown,
        }
    }
}

/// Values the existing transport is about to pass, read before the call.
/// `model: None` means the argument is omitted; `account: None` means the
/// transport binds an account later, so it is unknown here.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PlannedLaunch {
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub account: Option<String>,
    pub access: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShadowStatus {
    Match,
    Mismatch,
    Unknown,
}

/// Shadow comparison result; it never changes, gates or repeats a launch.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ShadowCheck {
    pub status: ShadowStatus,
    /// `planned_launch`, `served_receipt` or `not_observed`.
    pub observation: &'static str,
    pub differs: Vec<&'static str>,
    pub unknown: Vec<&'static str>,
}

/// Shadow record when no strict route could be resolved for a launch.
pub fn shadow_unresolved(reason: &str) -> Value {
    serde_json::json!({"schema":1,"mode":"shadow","status":ShadowStatus::Unknown,"reason":reason})
}

/// Name the one role-tier entry declaring exactly the already-resolved legacy
/// tuple. This identifies the launch; it never picks a different entry.
pub fn strict_entry_id(
    policy: &Policy,
    role: &str,
    provider: &str,
    model: &str,
    effort: &str,
) -> Result<String> {
    require(policy.schema == 3, "strict routes require routing schema 3")?;
    let tier = &policy
        .roles
        .get(role)
        .ok_or_else(|| Error::new("unsupported role"))?
        .tier;
    let effort = native_model::normalized_effort(effort);
    let same = |entry: &Candidate| {
        let declared = native_model::normalized_effort(&entry.effort);
        entry.provider == provider
            && if provider == "antigravity" {
                // A fixed profile takes no effort; an explicit one names no entry.
                native_model::agy_selector(&entry.model, declared)
                    == native_model::agy_selector(model, effort)
                    && (native_model::fixed_effort_model(provider, model).is_none()
                        || effort.is_empty() && declared.is_empty())
            } else {
                entry.model == model && declared == effort
            }
    };
    let mut found = policy.tiers[tier].iter().filter(|entry| same(entry));
    match (found.next(), found.next()) {
        (Some(entry), None) => entry
            .id
            .clone()
            .ok_or_else(|| Error::new("strict entry has no id")),
        (None, _) => Err(Error::new("strict_entry_unmatched")),
        _ => Err(Error::new("strict_entry_ambiguous")),
    }
}

/// Resolve the strict route for an already-resolved legacy launch: identify
/// its entry, then bind only the pinned account. No pin is unknown, never a
/// guess at the account the transport will choose.
pub fn shadow_strict_route(
    policy: &Policy,
    request: &EnumerationRequest,
    inputs: &RoutingInputs,
    provider: &str,
    model: &str,
    effort: &str,
) -> Result<StrictRoute> {
    let entry = strict_entry_id(policy, &request.role, provider, model, effort)?;
    let account = request
        .pins
        .account
        .as_deref()
        .ok_or_else(|| Error::new("account_unbound_before_launch"))?;
    resolve_strict_route(policy, request, inputs, &entry, account)
}

/// Account a routing profile binds for a provider with no account registry:
/// one fixed provider default, never a registry entry or launch `--account`.
pub const PROVIDER_DEFAULT_ACCOUNT: &str = "provider-default";

/// Account a strict binding names for `row`: its registered account, or under
/// a routing profile the fixed provider default for Antigravity, which has no
/// account registry. Outside a profile an unbound row stays unbound.
pub fn bound_account<'a>(policy: &Policy, row: &'a TupleRow) -> Option<&'a str> {
    row.account
        .as_deref()
        .or((policy.profile.is_some() && row.provider == "antigravity")
            .then_some(PROVIDER_DEFAULT_ACCOUNT))
}

/// Resolve only the named eligible policy entry and account, without reselection.
pub fn resolve_strict_route(
    policy: &Policy,
    request: &EnumerationRequest,
    inputs: &RoutingInputs,
    entry_id: &str,
    account: &str,
) -> Result<StrictRoute> {
    require(
        request.access == "read",
        "strict preflight requires read-only access",
    )?;
    resolve_exact_entry(policy, request, inputs, entry_id, account)
}

impl StrictRoute {
    /// Resolve one approved mixed writer tuple by its exact entry and pinned
    /// account for a write launch. The read-only shadow API is unchanged;
    /// this consumer gates a launch, so every refusal stays an error and
    /// fresh evidence can only renew eligibility of that same tuple.
    pub fn resolve_bound_writer(
        policy: &Policy,
        request: &EnumerationRequest,
        inputs: &RoutingInputs,
        entry_id: &str,
        account: &str,
    ) -> Result<StrictRoute> {
        require(
            request.access == "write" && request.pins.account.as_deref() == Some(account),
            "bound writer resolution requires write access and its pinned account",
        )?;
        let route = resolve_exact_entry(policy, request, inputs, entry_id, account)?;
        require(
            route.resolved.access == "write",
            "bound writer entry is not a write route",
        )?;
        Ok(route)
    }

    /// The read-only counterpart of [`Self::resolve_bound_writer`] for a
    /// bound reviewer launch: the exact entry and pinned account under read
    /// access, never a write route or a reselection.
    pub fn resolve_bound_reader(
        policy: &Policy,
        request: &EnumerationRequest,
        inputs: &RoutingInputs,
        entry_id: &str,
        account: &str,
    ) -> Result<StrictRoute> {
        require(
            request.access == "read" && request.pins.account.as_deref() == Some(account),
            "bound reader resolution requires read access and its pinned account",
        )?;
        let route = resolve_exact_entry(policy, request, inputs, entry_id, account)?;
        require(
            route.resolved.access == "read",
            "bound reader entry is not a read route",
        )?;
        Ok(route)
    }
}

/// The exact eligible entry and account lookup shared by the read-only
/// shadow route and the bound writer; never a reselection.
fn resolve_exact_entry(
    policy: &Policy,
    request: &EnumerationRequest,
    inputs: &RoutingInputs,
    entry_id: &str,
    account: &str,
) -> Result<StrictRoute> {
    require(!account.is_empty(), "strict preflight requires an account")?;
    let enumeration = enumerate_tuples(policy, request, inputs)?;
    let missing_account = |rows: &[TupleRow]| {
        rows.iter().any(|row| {
            row.entry_id == entry_id
                && row.provider == "antigravity"
                && bound_account(policy, row).is_none()
        })
    };
    let mut unpinned = request.clone();
    unpinned.pins.account = None;
    if missing_account(&enumeration.tuples)
        || (request.pins.account.as_deref() == Some(account)
            && missing_account(&enumerate_tuples(policy, &unpinned, inputs)?.tuples))
    {
        return Err(Error::new("account_binding_unproved"));
    }
    let row = enumeration
        .tuples
        .iter()
        .find(|row| row.entry_id == entry_id && bound_account(policy, row) == Some(account))
        .ok_or_else(|| Error::new("strict tuple unavailable"))?;
    require(
        row.status == TupleStatus::Eligible,
        "strict tuple is not eligible",
    )?;
    let configured = policy
        .tiers
        .get(&row.tier)
        .and_then(|rows| rows.get(row.index))
        .ok_or_else(|| Error::new("strict candidate unavailable"))?
        .clone();
    let selector = row
        .selector
        .clone()
        .ok_or_else(|| Error::new("exact selector unknown"))?;
    let mode = if row.execution_profile == Some("native_fixed") {
        StrictEffortMode::NativeFixed
    } else if row.effort.is_empty() {
        StrictEffortMode::ProviderDefault
    } else {
        StrictEffortMode::Explicit
    };
    let evidence = inputs
        .provider_evidence
        .get(&row.provider)
        .ok_or_else(|| Error::new("strict evidence unavailable"))?;
    let mut evidence_request =
        serde_json::to_value(request).map_err(|_| Error::new("invalid evidence request"))?;
    if let Some(object) = evidence_request.as_object_mut() {
        object.remove("now");
    }
    let evidence_value = serde_json::json!({"provider_evidence":evidence,"catalog":inputs.catalogs.get(&row.provider),"family":row.family,"family_evidence":row.family_evidence,"request":evidence_request,"status":inputs.status,"installed":inputs.installed});
    let evidence_sha256 = crate::digest(&crate::value::encoded(&evidence_value)?);
    let physical_effort = if row.provider == "antigravity" {
        native_model::agy_selector_effort(&selector).map(str::to_owned)
    } else {
        (mode == StrictEffortMode::Explicit).then(|| row.effort.clone())
    };
    Ok(StrictRoute {
        schema: 2,
        configured,
        requested: request.pins.clone(),
        resolved: PhysicalRoute {
            provider: row.provider.clone(),
            model: selector,
            effort: physical_effort,
            account: account.into(),
            access: row.access.clone(),
        },
        identity: CandidateIdentity {
            tier: row.tier.clone(),
            index: row.index,
            tuple_sha256: row
                .tuple_sha256
                .clone()
                .ok_or_else(|| Error::new("strict tuple digest unavailable"))?,
        },
        policy_sha256: enumeration.policy_sha256,
        evidence_sha256,
        observed_at: request.now,
        effort_mode: mode,
        execution_profile: row.execution_profile.map(str::to_owned),
        served: None,
    })
}

/// Refusals the legacy allocation would override (data destination, budget)
/// or route around by substituting a selector or family.
const NO_LEGACY_FALLBACK: &[&str] = &[
    "data_destination_unapproved",
    "cost_unknown",
    "cost_over_budget",
    "catalog_selector_unknown",
    "selector_effort_mismatch",
    "family_fallback_refused",
    "served_family_mismatch",
    "exact_selector_unknown",
    "excluded_or_missing_selector",
];

type Verdict = Option<(TupleStatus, &'static str)>;
const fn hold(reason: &'static str) -> Verdict {
    Some((TupleStatus::Hold, reason))
}
const fn exclude(reason: &'static str) -> Verdict {
    Some((TupleStatus::Excluded, reason))
}

/// Family of an exact or base identifier; Antigravity effort suffixes are
/// stripped so a selector and its base share one family.
fn base_family(provider: &str, model: &str) -> Option<String> {
    let model = if provider == "antigravity" {
        native_model::agy_base_model(model)
    } else {
        model
    };
    route_family(provider, model).map(|f| f.0)
}

/// Exact selector for a declared entry without version upgrade, catalog-wide
/// fallback or invented identifiers.
pub(super) fn exact_selector(
    entry: &Candidate,
    inputs: &RoutingInputs,
) -> std::result::Result<String, Verdict> {
    let (provider, declared) = (entry.provider.as_str(), entry.model.as_str());
    let effort = native_model::normalized_effort(&entry.effort);
    if provider == "antigravity" {
        if native_model::agy_excluded_model(declared) {
            return Err(exclude("excluded_or_missing_selector"));
        }
        if let Some(fixed) = native_model::fixed_effort_model(provider, declared) {
            return native_model::validate_agy_exact_selector(declared, fixed, effort)
                .map(|()| fixed.into())
                .map_err(|_| exclude("selector_effort_mismatch"));
        }
        if native_model::is_agy_suffixed_selector(declared) {
            let suffix = &declared[native_model::agy_base_model(declared).len() + 1..];
            let mapped = inputs
                .provider_evidence
                .get(provider)
                .and_then(|e| e.selectors.get(native_model::agy_base_model(declared)))
                .and_then(|m| m.get(suffix));
            return if (effort.is_empty() || effort == suffix)
                && mapped.is_none_or(|value| value == declared)
                && native_model::validate_agy_exact_selector(declared, declared, effort).is_ok()
            {
                Ok(declared.into())
            } else {
                Err(exclude("selector_effort_mismatch"))
            };
        }
        let selector = resolve_route_model(
            inputs.provider_evidence.get(provider),
            provider,
            declared,
            effort,
        )
        .map_err(|reason| match reason {
            "model_effort_unavailable" => exclude(reason),
            _ => hold("catalog_selector_unknown"),
        })?;
        if base_family(provider, &selector) != base_family(provider, declared) {
            return Ok(selector);
        }
        native_model::validate_agy_exact_selector(declared, &selector, effort).map_err(exclude)?;
        return Ok(selector);
    }
    // Claude aliases name a family, not a served identifier.
    if route_family(provider, declared).is_some_and(|f| f.1 == [u64::MAX]) {
        return Err(hold("exact_selector_unknown"));
    }
    Ok(declared.into())
}

fn tuple_digest(
    provider: &str,
    selector: &str,
    effort: &str,
    access: &str,
    account: Option<&str>,
) -> Result<String> {
    let value = serde_json::json!({"provider":provider,"model":selector,"effort":effort,"access":access,"account":account});
    Ok(crate::digest(&crate::value::encoded(&value)?))
}

/// Enumerate the tier's schema-3 entries × registered accounts, filter pins
/// before the cap, check evidence per tuple, group quota by account/pool and
/// rank eligible tuples deterministically.
pub fn enumerate_tuples(
    policy: &Policy,
    request: &EnumerationRequest,
    inputs: &RoutingInputs,
) -> Result<TupleEnumeration> {
    require(
        policy.schema == 3,
        "tuple enumeration requires routing schema 3",
    )?;
    require(
        (1..=MAX_TUPLE_CANDIDATES).contains(&request.cap),
        "tuple enumeration cap must be between 1 and 64",
    )?;
    let (role, access, now) = (request.role.as_str(), request.access.as_str(), request.now);
    crate::identifier(&request.owner)?;
    let board_kind = kind(role)?;
    let tier = match &request.tier {
        Some(tier) => tier.as_str(),
        None => policy
            .roles
            .get(role)
            .ok_or_else(|| Error::new("unsupported role"))?
            .tier
            .as_str(),
    };
    require(
        TIERS.contains(&tier) && ["read", "write"].contains(&access),
        "invalid workload/access",
    )?;
    require(
        access != "write" || WRITERS.contains(&role),
        "role is read-only",
    )?;
    require(
        role != "researcher" || tier == "light",
        "researchers use the light tier",
    )?;
    if let Some(effort) = &request.pins.effort {
        require(
            effort == "auto" || native_model::EFFORTS.contains(&effort.as_str()),
            "invalid requested route effort",
        )?;
    }
    let pins = &request.pins;
    let independent = INDEPENDENT.contains(&role);
    let judged_family = if independent {
        let (provider, model) = inputs
            .writer
            .as_ref()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .unwrap_or((
                request.owner.as_str(),
                inputs.owner_model.as_deref().unwrap_or_default(),
            ));
        Some(model_family(provider, model)?.to_owned())
    } else {
        None
    };
    let mut entries: Vec<(&str, usize, &Candidate)> = policy.tiers[tier]
        .iter()
        .enumerate()
        .map(|(index, entry)| (tier, index, entry))
        .collect();
    if independent && tier == "routine" {
        entries.extend(
            policy.tiers["deep"]
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.provider == "antigravity")
                .map(|(index, entry)| ("deep", index, entry)),
        );
    }
    if policy.profile.is_some() {
        let mut agy: Vec<_> = entries
            .iter()
            .copied()
            .filter(|(_, _, entry)| entry.provider == "antigravity")
            .collect();
        agy.sort_by_key(|(_, _, entry)| phase2_agy_order(&entry.model).unwrap_or(u8::MAX));
        let mut ordered = agy.into_iter();
        for entry in &mut entries {
            if entry.2.provider == "antigravity" {
                *entry = ordered.next().expect("same Antigravity entry count");
            }
        }
    }
    let today = chrono::DateTime::<chrono::Utc>::from_timestamp(now as i64, 0)
        .map(|v| v.format("%Y-%m-%d").to_string())
        .unwrap_or_default();

    let mut rows: Vec<TupleRow> = Vec::new();
    let (mut pin_filtered, mut truncated, mut first_truncated) = (0, 0, None);
    for &(entry_tier, index, entry) in &entries {
        let provider = entry.provider.as_str();
        let effort = native_model::normalized_effort(&entry.effort);
        let resolved = exact_selector(entry, inputs);
        let selector = resolved.as_ref().ok().cloned();
        let accounts: Vec<Option<(usize, &str)>> =
            match inputs.accounts.as_ref().and_then(|a| a.provider(provider)) {
                Some(config) => config
                    .accounts
                    .iter()
                    .enumerate()
                    .map(|(i, account)| Some((i, account.id.as_str())))
                    .collect(),
                None => vec![None],
            };
        for account in accounts {
            let account_id = account.map(|v| v.1);
            if pins.provider.as_deref().is_some_and(|p| p != provider)
                || pins
                    .model
                    .as_deref()
                    .is_some_and(|m| m != entry.model && selector.as_deref() != Some(m))
                || pins
                    .effort
                    .as_deref()
                    .is_some_and(|e| native_model::normalized_effort(e) != effort)
                || pins.account.is_some()
                    && pins.account.as_deref()
                        != account_id.or((policy.profile.is_some() && provider == "antigravity")
                            .then_some(PROVIDER_DEFAULT_ACCOUNT))
            {
                pin_filtered += 1;
                continue;
            }
            if rows.len() == request.cap {
                truncated += 1;
                first_truncated.get_or_insert_with(|| entry.id.clone().unwrap_or_default());
                continue;
            }
            let mut row = TupleRow {
                entry_id: entry.id.clone().unwrap_or_default(),
                tier: entry_tier.into(),
                index,
                provider: provider.into(),
                base_model: entry.model.clone(),
                selector: selector.clone(),
                effort: effort.into(),
                account: account_id.map(str::to_owned),
                account_index: account.map(|v| v.0),
                pool: 0,
                execution_profile: native_model::fixed_effort_model(provider, &entry.model)
                    .map(|_| "native_fixed"),
                role: role.into(),
                access: access.into(),
                family: None,
                family_evidence: "unknown",
                effort_support: None,
                catalog_age_seconds: None,
                cost: None,
                status: TupleStatus::Eligible,
                reason: None,
                duplicate_of: None,
                rank: None,
                tuple_sha256: selector
                    .as_deref()
                    .map(|s| tuple_digest(provider, s, effort, access, account_id))
                    .transpose()?,
                policy_sha256: String::new(),
            };
            let verdict = evaluate(
                &mut row,
                entry,
                &resolved,
                request,
                inputs,
                judged_family.as_deref(),
                board_kind,
                &today,
            );
            if let Some((status, reason)) = verdict {
                row.status = status;
                row.reason = Some(reason);
            }
            rows.push(row);
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PoolKey<'a> {
        Provider,
        Account(&'a str),
        Declared(&'a str),
    }

    let mut pool_ids = Vec::new();
    for row in &mut rows {
        let provider = row.provider.as_str();
        let account = row.account.as_deref();
        let member = account.map(|id| format!("{provider}:{id}"));
        let pool = match request.pools.get(member.as_deref().unwrap_or(provider)) {
            Some(label) => PoolKey::Declared(label),
            None => account.map_or(PoolKey::Provider, PoolKey::Account),
        };
        let key = (provider, pool);
        row.pool = pool_ids
            .iter()
            .position(|id| *id == key)
            .unwrap_or_else(|| {
                pool_ids.push(key);
                pool_ids.len() - 1
            });
    }
    let mut provider_accounts = BTreeMap::new();
    let mut pools: Vec<PoolRow> = pool_ids
        .into_iter()
        .map(|(provider, pool)| {
            // Pins and the row cap limit candidates. A declared pool still
            // shares quota with its other registered accounts on this provider.
            let registered = inputs.accounts.as_ref().and_then(|a| a.provider(provider));
            let members = match (pool, registered) {
                (PoolKey::Account(id), _) => BTreeSet::from([Some(id)]),
                (PoolKey::Declared(label), Some(config)) => config
                    .accounts
                    .iter()
                    .filter(|account| {
                        let member = format!("{provider}:{}", account.id);
                        request.pools.get(&member).is_some_and(|v| v == label)
                    })
                    .map(|account| Some(account.id.as_str()))
                    .collect(),
                _ => BTreeSet::from([None]),
            };
            let readings: Vec<_> = members
                .into_iter()
                .map(|member| match (member, &inputs.accounts) {
                    (Some(account), Some(accounts)) => {
                        let readings = provider_accounts.entry(provider).or_insert_with(|| {
                            account_readings(&inputs.status, provider, accounts, now)
                        });
                        account_weekly_reading(&readings[account], now)
                    }
                    _ => provider_weekly_reading(&inputs.status, provider, now),
                })
                .collect();
            // Accounts in one pool share it: the most-used known reading. A
            // member without a reading leaves that a lower bound, which still
            // caps the pool but marks its quota as not known.
            let weekly_used = readings.iter().filter_map(|r| r.used).max();
            let quota = if readings.iter().all(|r| r.used.is_some()) {
                readings
                    .iter()
                    .map(|r| r.freshness)
                    .find(|f| matches!(f, QuotaFreshness::Unverified))
                    .unwrap_or(QuotaFreshness::Fresh)
            } else {
                readings
                    .iter()
                    .map(|r| r.freshness)
                    .find(|f| !matches!(f, QuotaFreshness::Fresh | QuotaFreshness::Unverified))
                    .unwrap_or(QuotaFreshness::Unavailable)
            };
            PoolRow {
                provider: provider.into(),
                scope: match pool {
                    PoolKey::Provider => "provider",
                    PoolKey::Account(_) => "account",
                    PoolKey::Declared(_) => "declared_pool",
                },
                members: readings.len(),
                tuples: 0,
                eligible: 0,
                weekly_used,
                quota,
            }
        })
        .collect();
    for row in &rows {
        pools[row.pool].tuples += 1;
        pools[row.pool].eligible += usize::from(row.status == TupleStatus::Eligible);
    }
    // An account pool at the cap is skipped as account selection does unless
    // the account is pinned. A provider-level pool needs another pool as an
    // alternative (other tuples of the same pool are none) and is kept for an
    // explicit provider, model or account target; an effort pin is none.
    let explicit_provider =
        pins.provider.is_some() || pins.model.is_some() || pins.account.is_some();
    let alternatives = pools.iter().filter(|p| p.eligible > 0).count() > 1;
    for row in &mut rows {
        let pool = &pools[row.pool];
        let capped =
            row.status == TupleStatus::Eligible && pool.weekly_used.is_some_and(|v| v >= 90);
        let verdict = match row.account {
            Some(_) if pins.account.is_none() => Some("account_weekly_cap"),
            None if !explicit_provider
                && alternatives
                && !["pi", "opencode", "antigravity"].contains(&pool.provider.as_str()) =>
            {
                Some("weekly_cap")
            }
            _ => None,
        };
        if capped && let Some(reason) = verdict {
            row.status = TupleStatus::Excluded;
            row.reason = Some(reason);
        }
    }
    // As in allocation, only a row eligible after every check shadows a later
    // one; a held or refused row keeps its own reason. Eligible rows always
    // carry the exact selector.
    for i in 0..rows.len() {
        let row = &rows[i];
        if row.status != TupleStatus::Eligible {
            continue;
        }
        let duplicate_of = rows[..i].iter().position(|first| {
            first.status == TupleStatus::Eligible
                && (
                    &first.provider,
                    &first.selector,
                    &first.effort,
                    &first.account,
                ) == (&row.provider, &row.selector, &row.effort, &row.account)
        });
        if duplicate_of.is_some() {
            rows[i].duplicate_of = duplicate_of;
            rows[i].status = TupleStatus::Excluded;
            rows[i].reason = Some("duplicate_tuple");
        }
    }
    for pool in &mut pools {
        pool.eligible = 0;
    }
    for row in rows.iter().filter(|r| r.status == TupleStatus::Eligible) {
        pools[row.pool].eligible += 1;
    }
    let ranked: Vec<&PoolRow> = pools.iter().filter(|p| p.eligible > 0).collect();
    let known: Vec<u8> = ranked
        .iter()
        .filter(|p| matches!(p.quota, QuotaFreshness::Fresh | QuotaFreshness::Unverified))
        .filter_map(|p| p.weekly_used)
        .collect();
    let by_quota = ranked.len() > 1
        && known.len() == ranked.len()
        && known.iter().max().unwrap() - known.iter().min().unwrap() >= policy.tie_band.gap;
    let mut order: Vec<usize> = (0..rows.len())
        .filter(|&i| rows[i].status == TupleStatus::Eligible)
        .collect();
    // Row position is (entry order, account registry order): a total order.
    order.sort_by_key(|&i| {
        (
            if by_quota {
                pools[rows[i].pool].weekly_used.map_or(10, |v| v / 10)
            } else {
                0
            },
            i,
        )
    });
    for (rank, &i) in order.iter().enumerate() {
        rows[i].rank = Some(rank + 1);
    }
    let first_hold = rows
        .iter()
        .find(|r| r.status == TupleStatus::Hold)
        .and_then(|r| r.reason);
    let (outcome, reason) = if !order.is_empty() {
        (EnumerationOutcome::Recommended, None)
    } else if !pins.is_empty() {
        (
            EnumerationOutcome::Hold,
            Some(first_hold.unwrap_or("pinned_tuple_unavailable")),
        )
    } else if let Some(reason) = first_hold {
        (EnumerationOutcome::Hold, Some(reason))
    } else {
        (EnumerationOutcome::Unavailable, Some("no_eligible_tuple"))
    };
    let legacy_allowed = pins.is_empty()
        && outcome != EnumerationOutcome::Recommended
        && !rows
            .iter()
            .any(|r| r.reason.is_some_and(|v| NO_LEGACY_FALLBACK.contains(&v)));
    let policy_sha256 = crate::digest(&crate::value::encoded(
        &serde_json::to_value(policy).map_err(Error::new)?,
    )?);
    for row in &mut rows {
        row.policy_sha256.clone_from(&policy_sha256);
    }
    Ok(TupleEnumeration {
        schema: 1,
        policy_sha256,
        tier: tier.into(),
        role: role.into(),
        access: access.into(),
        cap: request.cap,
        declared: entries.len(),
        pin_filtered,
        generated: rows.len(),
        truncated,
        first_truncated,
        duplicates: rows.iter().filter(|r| r.duplicate_of.is_some()).count(),
        ranking_basis: if by_quota {
            "weekly_used"
        } else {
            "policy_order"
        },
        pools,
        tuples: rows,
        outcome,
        reason,
        legacy_allowed,
    })
}

/// Hard eligibility first, then evidence; the first failing check names the
/// tuple's status. Evidence fields are recorded on the row as they are read.
#[allow(clippy::too_many_arguments)]
fn evaluate(
    row: &mut TupleRow,
    entry: &Candidate,
    resolved: &std::result::Result<String, Verdict>,
    request: &EnumerationRequest,
    inputs: &RoutingInputs,
    judged_family: Option<&str>,
    board_kind: &str,
    today: &str,
) -> Verdict {
    let (provider, role, access, now) = (
        entry.provider.as_str(),
        request.role.as_str(),
        request.access.as_str(),
        request.now,
    );
    let identifier = row.selector.as_deref().unwrap_or(&entry.model);
    let checked = Candidate {
        model: identifier.into(),
        id: None,
        ..entry.clone()
    };
    let explicit = request.pins.model.is_some() || role == "security-auditor";
    if access == "write" && entry.access.as_deref() == Some("read") {
        return exclude("read_only_route");
    }
    if (INDEPENDENT.contains(&role) || board_kind == "advisor")
        && !["codex", "claude", "antigravity"].contains(&provider)
    {
        return exclude("independent_native_provider_required");
    }
    if role == "researcher" {
        if !route_family(provider, &entry.model)
            .is_some_and(|f| ["luna", "haiku"].contains(&f.0.as_str()))
        {
            return exclude("research_model_required");
        }
        if row.effort != "low" {
            return exclude("research_effort_required");
        }
    }
    if entry.public_only && !inputs.public_repository {
        return exclude("public_repository_required");
    }
    match &inputs.installed {
        None => return hold("provider_installation_unknown"),
        Some(installed) if !installed.contains(provider) => {
            return exclude("provider_unavailable");
        }
        _ => {}
    }
    if access == "write" && provider == "codex" && inputs.codex_sandbox_blocked {
        return exclude("write_sandbox_unavailable");
    }
    if !explicit && (is_fable_route(entry) || is_fable_route(&checked)) {
        return exclude("explicit_model_required");
    }
    if daily_capped_on(&inputs.status, entry, today)
        || daily_capped_on(&inputs.status, &checked, today)
    {
        return exclude("model_daily_cap");
    }
    match &request.data_destinations {
        None => return hold("data_authorization_unknown"),
        Some(approved) if !approved.contains(provider) => {
            return exclude("data_destination_unapproved");
        }
        _ => {}
    }
    // A stale catalog cannot prove absence, so freshness precedes membership.
    let evidence = inputs.provider_evidence.get(provider);
    let Some(evidence) = evidence else {
        return hold("catalog_evidence_missing");
    };
    let age = match (evidence.catalog_age_seconds, evidence.read_at) {
        (Some(age), Some(read)) if read <= now => age.saturating_add(now - read),
        _ => return hold("catalog_freshness_unknown"),
    };
    row.catalog_age_seconds = Some(age);
    if age > request.catalog_max_age_seconds {
        return hold("catalog_stale");
    }
    let selector = match resolved {
        Ok(selector) => selector.as_str(),
        Err(verdict) => return *verdict,
    };
    match inputs.catalogs.get(provider).filter(|v| !v.is_empty()) {
        None => return hold("catalog_unknown"),
        Some(catalog) if !catalog.iter().any(|v| v == selector) => {
            return exclude("catalog_unsupported");
        }
        _ => {}
    }
    if base_family(provider, selector) != base_family(provider, &entry.model) {
        return exclude("family_fallback_refused");
    }
    let derived = model_family(provider, selector).ok();
    let verified = request
        .verified_families
        .get(&format!("{provider}:{selector}"));
    row.family = verified.cloned().or(derived.map(str::to_owned));
    row.family_evidence = match (verified, derived) {
        (Some(_), _) => "verified",
        (None, Some(_)) => "identifier_derived_unverified",
        (None, None) => "unknown",
    };
    if verified.is_some_and(|v| derived.is_some_and(|d| d != v)) {
        return exclude("served_family_mismatch");
    }
    if let Some(judged) = judged_family {
        match verified {
            None => return hold("family_unverified"),
            Some(family) if family == judged => return exclude("judged_family"),
            _ => {}
        }
    }
    if let Some(scope) = &evidence.capability_evidence {
        if scope.endpoint.is_some() {
            return hold("capability_endpoint_unbound");
        }
        if scope
            .account_alias
            .as_deref()
            .is_some_and(|alias| row.account.as_deref() != Some(alias))
        {
            return hold("capability_account_scope_mismatch");
        }
        match scope.freshness_at(now) {
            CapabilityFreshness::ReportedFresh => {}
            CapabilityFreshness::ReportedStale => return hold("capability_stale"),
            CapabilityFreshness::Unknown => return hold("capability_freshness_unknown"),
        }
    }
    let account = row.account.as_deref();
    let support =
        match evidence.effort_support_at(provider, selector, &entry.effort, account, Some(now)) {
            native_model::EffortSupport::Fixed => EffortSupport::Fixed,
            native_model::EffortSupport::ProviderDefault => EffortSupport::ProviderDefault,
            native_model::EffortSupport::ReportedSupported => EffortSupport::ReportedSupported,
            native_model::EffortSupport::ReportedUnsupported => EffortSupport::ReportedUnsupported,
            native_model::EffortSupport::Unknown => EffortSupport::Unknown,
        };
    row.effort_support = Some(support.clone());
    match support {
        EffortSupport::ReportedUnsupported => return exclude("effort_unsupported"),
        EffortSupport::Unknown => return hold("capability_unknown"),
        _ => {}
    }
    row.cost = request
        .costs
        .get(&format!("{provider}:{selector}:{}", row.effort))
        .copied();
    if let Some(ceiling) = request.cost_ceiling {
        match row.cost {
            None => return hold("cost_unknown"),
            Some(cost) if cost > ceiling => return exclude("cost_over_budget"),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod bound_writer_tests {
    use super::*;
    use serde_json::json;

    fn writer_fixture(now: u64) -> (Policy, EnumerationRequest, RoutingInputs) {
        let mut value = serde_json::to_value(Policy::bundled().unwrap()).unwrap();
        value["schema"] = 3.into();
        for (tier, routes) in value["tiers"].as_object_mut().unwrap() {
            for (index, route) in routes.as_array_mut().unwrap().iter_mut().enumerate() {
                route["id"] = format!("{tier}-{index}").into();
            }
        }
        value["tiers"]["routine"] = json!([
            {"id":"opus-high","provider":"claude","model":"claude-opus-5-5","effort":"high"},
        ]);
        let policy = Policy::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
        let mut request = EnumerationRequest::new("claude", "worker", "write", now);
        request.pins.provider = Some("claude".into());
        request.pins.account = Some("seat".into());
        request.data_destinations = Some(["claude".to_owned()].into());
        let mut evidence = ProviderEvidence::from_catalog_row(
            &json!({"model_effort_scales":{"claude-opus-5-5":["medium","high"]}}),
        )
        .unwrap();
        evidence.read_at = Some(now - 60);
        evidence.catalog_age_seconds.get_or_insert(600);
        let inputs = RoutingInputs {
            installed: Some(["claude".into()].into()),
            catalogs: BTreeMap::from([("claude".into(), vec!["claude-opus-5-5".into()])]),
            provider_evidence: BTreeMap::from([("claude".into(), evidence)]),
            accounts: Some(Accounts {
                providers: BTreeMap::from([(
                    "claude".into(),
                    ProviderAccounts {
                        policy: "ordered".into(),
                        accounts: vec![Account {
                            id: "seat".into(),
                            home: PathBuf::from("/nonexistent"),
                        }],
                    },
                )]),
            }),
            ..Default::default()
        };
        (policy, request, inputs)
    }

    #[test]
    fn bound_writer_resolves_only_its_exact_write_entry_and_account() {
        let now = crate::timestamp();
        let (policy, request, inputs) = writer_fixture(now);
        let route =
            StrictRoute::resolve_bound_writer(&policy, &request, &inputs, "opus-high", "seat")
                .unwrap();
        assert_eq!(route.configured.id.as_deref(), Some("opus-high"));
        assert_eq!(
            route.resolved,
            PhysicalRoute {
                provider: "claude".into(),
                model: "claude-opus-5-5".into(),
                effort: Some("high".into()),
                account: "seat".into(),
                access: "write".into(),
            }
        );
        // No other account, unpinned account or other entry is substituted.
        assert!(
            StrictRoute::resolve_bound_writer(&policy, &request, &inputs, "opus-high", "other")
                .is_err()
        );
        let mut unpinned = request.clone();
        unpinned.pins.account = None;
        assert!(
            StrictRoute::resolve_bound_writer(&policy, &unpinned, &inputs, "opus-high", "seat")
                .is_err()
        );
        assert!(
            StrictRoute::resolve_bound_writer(&policy, &request, &inputs, "routine-0", "seat")
                .is_err()
        );
        // The read-only shadow fence is unchanged in both directions.
        assert!(resolve_strict_route(&policy, &request, &inputs, "opus-high", "seat").is_err());
        let mut read = request.clone();
        read.access = "read".into();
        assert!(
            StrictRoute::resolve_bound_writer(&policy, &read, &inputs, "opus-high", "seat")
                .is_err()
        );
        // The bound reader binds the same exact entry read-only, and only that.
        let reader =
            StrictRoute::resolve_bound_reader(&policy, &read, &inputs, "opus-high", "seat")
                .unwrap();
        assert_eq!(reader.resolved.access, "read");
        assert_eq!(reader.resolved.account, "seat");
        assert!(
            StrictRoute::resolve_bound_reader(&policy, &request, &inputs, "opus-high", "seat")
                .is_err()
        );
        assert!(
            StrictRoute::resolve_bound_reader(&policy, &read, &inputs, "opus-high", "other")
                .is_err()
        );
        // An account registry that no longer lists the seat holds the launch.
        let mut moved = inputs.clone();
        moved
            .accounts
            .as_mut()
            .unwrap()
            .providers
            .get_mut("claude")
            .unwrap()
            .accounts[0]
            .id = "seat-2".into();
        assert!(
            StrictRoute::resolve_bound_writer(&policy, &request, &moved, "opus-high", "seat")
                .is_err()
        );
    }
}
