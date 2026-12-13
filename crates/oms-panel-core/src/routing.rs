//! Role allocation and runtime account selection. Access is independent of tier.
use crate::value::{array, text};
use crate::{Error, Result, Value, decode, require};
pub use native_model::route_family;
use oms_command_peer::native_model;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

mod enumerate;
pub use enumerate::{
    DEFAULT_CATALOG_MAX_AGE_SECONDS, EnumerationOutcome, EnumerationRequest, FixtureHealth,
    HealthShadow, HealthSkip, MAX_TUPLE_CANDIDATES, PROVIDER_DEFAULT_ACCOUNT, PhysicalRoute,
    PlannedLaunch, PoolRow, ShadowCheck, ShadowStatus, StrictEffortMode, StrictRoute,
    TupleEnumeration, TuplePins, TupleRow, TupleStatus, enumerate_tuples, resolve_strict_route,
    shadow_health_fallback, shadow_strict_route, shadow_unresolved, strict_entry_id,
};

pub const TIERS: &[&str] = &["light", "routine", "deep", "frontier"];
pub const INDEPENDENT: &[&str] = &["reviewer", "verifier", "security-auditor", "critic"];
pub const WRITERS: &[&str] = &[
    "worker",
    "builder",
    "refactorer",
    "documenter",
    "integrator",
    "performance-engineer",
];
pub const ROLES: &[&str] = &[
    "researcher",
    "scholar",
    "worker",
    "builder",
    "refactorer",
    "documenter",
    "release-engineer",
    "reviewer",
    "verifier",
    "security-auditor",
    "architect",
    "critic",
    "integrator",
    "performance-engineer",
    "advisor",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub public_only: bool,
    #[serde(default)]
    pub access: Option<String>,
    /// Schema-3 tier entry label: provenance only. It selects nothing, grants
    /// no authority and never appears on a resolved route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleTier {
    pub tier: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TieBand {
    pub gap: u8,
}
impl Default for TieBand {
    fn default() -> Self {
        Self { gap: 15 }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Council {
    pub extra: Vec<Candidate>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub schema: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub main: BTreeMap<String, Candidate>,
    pub tiers: BTreeMap<String, Vec<Candidate>>,
    pub roles: BTreeMap<String, RoleTier>,
    #[serde(default)]
    pub tie_band: TieBand,
    #[serde(default)]
    pub council: Council,
}
impl Policy {
    pub fn load(path: &Path) -> Result<Self> {
        let parent = path
            .parent()
            .ok_or_else(|| Error::new("routing policy has no parent"))?;
        let root = crate::Store::open(parent)?;
        let bytes = root.read(
            Path::new(
                path.file_name()
                    .ok_or_else(|| Error::new("invalid routing policy path"))?,
            ),
            1024 * 1024,
            false,
        )?;
        Self::parse(&bytes)
    }
    pub fn bundled() -> Result<Self> {
        Self::parse(include_bytes!("../../../config/panel-routing.json"))
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value = decode(bytes, 1024 * 1024)?;
        let policy: Self = serde_json::from_value(value)
            .map_err(|_| Error::new("unsupported panel routing policy"))?;
        require(
            [2, 3].contains(&policy.schema) && policy.tie_band.gap <= 100,
            "unsupported panel routing policy",
        )?;
        require(
            policy
                .profile
                .as_deref()
                .is_none_or(|profile| policy.schema == 3 && profile == "phase2"),
            "unsupported routing profile",
        )?;
        require(
            policy
                .main
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>()
                == BTreeSet::from(["codex", "claude"]),
            "invalid main routes",
        )?;
        for (provider, route) in &policy.main {
            valid_route(route)?;
            require(&route.provider == provider, "invalid main provider")?;
            require(
                route.id.is_none(),
                "candidate ids apply only to tier entries",
            )?;
        }
        require(
            policy
                .tiers
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>()
                == TIERS.iter().copied().collect(),
            "invalid panel tiers",
        )?;
        // Schema 2 keeps one entry per provider. Schema 3 identifies every
        // entry by a policy-wide id (the routine reviewer path merges deep
        // entries) and allows distinct tuples of one provider within a tier.
        let mut ids = BTreeSet::new();
        for routes in policy.tiers.values() {
            require(!routes.is_empty(), "empty panel tier")?;
            let mut providers = BTreeSet::new();
            let mut tuples = BTreeSet::new();
            let mut last_agy = 0;
            for route in routes {
                valid_route(route)?;
                if policy.profile.is_some() && route.provider == "antigravity" {
                    let order = phase2_agy_order(&route.model)?;
                    require(order >= last_agy, "invalid Phase 2 Antigravity order")?;
                    last_agy = order;
                }
                if policy.schema == 2 {
                    require(route.id.is_none(), "candidate ids require routing schema 3")?;
                    require(providers.insert(&route.provider), "duplicate tier provider")?;
                } else {
                    let id = route
                        .id
                        .as_deref()
                        .ok_or_else(|| Error::new("schema 3 tier entries require an id"))?;
                    valid_candidate_id(id)?;
                    require(ids.insert(id), "duplicate candidate id")?;
                    require(
                        tuples.insert(declared_tuple(route)),
                        "duplicate tier candidate tuple",
                    )?;
                }
                require(
                    route.provider != "antigravity" || route.access.as_deref() == Some("read"),
                    "automatic Antigravity routes must be read-only",
                )?;
            }
        }
        require(
            policy
                .roles
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>()
                == ROLES.iter().copied().collect(),
            "roles must map every panel role",
        )?;
        for role in policy.roles.values() {
            require(TIERS.contains(&role.tier.as_str()), "invalid role tier")?;
        }
        let mut extra = BTreeSet::new();
        for route in &policy.council.extra {
            valid_route(route)?;
            if policy.profile.is_some() && route.provider == "antigravity" {
                phase2_agy_order(&route.model)?;
            }
            require(extra.insert(&route.provider), "duplicate council provider")?;
            require(
                route.id.is_none(),
                "candidate ids apply only to tier entries",
            )?;
        }
        Ok(policy)
    }
}
pub(crate) fn phase2_agy_order(model: &str) -> Result<u8> {
    if model == "gemini-pro-orchestrator" {
        return Ok(4);
    }
    match route_family("antigravity", native_model::agy_base_model(model))
        .map(|(family, _)| family)
        .as_deref()
    {
        Some("hydrogen") => Ok(1),
        Some("neon") => Ok(2),
        Some("carbon") => Ok(3),
        _ => Err(Error::new("Antigravity model outside Phase 2 profile")),
    }
}
fn valid_candidate_id(id: &str) -> Result<()> {
    require(
        (1..=64).contains(&id.len())
            && id.as_bytes()[0].is_ascii_lowercase()
            && id
                .bytes()
                .all(|v| v.is_ascii_lowercase() || v.is_ascii_digit() || b".-".contains(&v)),
        "candidate ids must be [a-z][a-z0-9.-] names of at most 64 characters",
    )
}
/// Declared tuple key. Unset access behaves as write and `auto` as the
/// provider default, so those spellings declare the same tuple.
fn declared_tuple(route: &Candidate) -> (&str, &str, &str, &str, bool) {
    (
        &route.provider,
        native_model::fixed_effort_model(&route.provider, &route.model).unwrap_or(&route.model),
        native_model::normalized_effort(&route.effort),
        route.access.as_deref().unwrap_or("write"),
        route.public_only,
    )
}
/// Resolved tuple key without access, which one allocation holds constant.
/// Declaration-only filters do not distinguish tuples; `auto` is the default.
fn resolved_tuple<'a>(
    route: &'a Candidate,
    account: &'a Option<String>,
) -> (&'a str, &'a str, &'a str, Option<&'a str>) {
    (
        &route.provider,
        native_model::fixed_effort_model(&route.provider, &route.model).unwrap_or(&route.model),
        native_model::normalized_effort(&route.effort),
        account.as_deref(),
    )
}
/// Bounded metadata returned by the existing catalog reader. A cached probe
/// or identifier never establishes live model capability, entitlement or price.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ProviderEvidence {
    pub source: String,
    pub read_at: Option<u64>,
    pub reported_probe: Option<String>,
    pub catalog_age_seconds: Option<u64>,
    pub probe_age_seconds: Option<u64>,
    pub harness_version: Option<String>,
    pub effort_mechanism: Option<String>,
    pub provider_reported_efforts: Vec<String>,
    pub model_effort_scales: BTreeMap<String, Vec<String>>,
    pub selectors: BTreeMap<String, BTreeMap<String, String>>,
    pub capability_evidence: Option<CapabilityEvidence>,
}
/// Optional producer-reported scope and lifetime. This record supplies no
/// endpoint selection, authentication, entitlement or launch authority.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CapabilityEvidence {
    pub schema: u64,
    pub source: String,
    pub account_alias: Option<String>,
    pub endpoint: Option<String>,
    pub observed_at: Option<u64>,
    pub expires_at: Option<u64>,
}
impl CapabilityEvidence {
    fn parse(value: &Value) -> Result<Self> {
        let evidence: Self = serde_json::from_value(value.clone())
            .map_err(|_| Error::new("invalid capability evidence"))?;
        require(
            evidence.schema == 1
                && !evidence.source.is_empty()
                && evidence.source.len() <= 256
                && !evidence.source.chars().any(char::is_control),
            "unsupported capability evidence source or schema",
        )?;
        if let Some(account) = &evidence.account_alias {
            require(
                !account.is_empty()
                    && account.len() <= 64
                    && account.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b)
                    }),
                "invalid capability account alias",
            )?;
        }
        if let Some(endpoint) = &evidence.endpoint {
            // Endpoint labels/URLs are display identities. Refuse credentials,
            // query strings and fragments rather than persisting private URLs.
            require(
                !endpoint.is_empty()
                    && endpoint.len() <= 256
                    && endpoint
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._:/-[]".contains(&b))
                    && !endpoint.starts_with('/')
                    && (!endpoint.contains("://")
                        || ["https://", "http://"].iter().any(|prefix| {
                            endpoint
                                .strip_prefix(prefix)
                                .is_some_and(|rest| !rest.is_empty() && !rest.starts_with('/'))
                        })),
                "invalid or private capability endpoint",
            )?;
        }
        require(
            !evidence
                .observed_at
                .zip(evidence.expires_at)
                .is_some_and(|(observed, expiry)| expiry <= observed),
            "capability expiry must follow its observation",
        )?;
        Ok(evidence)
    }
    fn freshness(&self, read_at: Option<u64>) -> CapabilityFreshness {
        match read_at {
            Some(read) if self.account_alias.is_some() && self.endpoint.is_some() => {
                self.freshness_at(read)
            }
            _ => CapabilityFreshness::Unknown,
        }
    }
    /// Lifetime alone at `at`: a missing bound or a later observation is
    /// unknown, never fresh.
    fn freshness_at(&self, at: u64) -> CapabilityFreshness {
        match (self.observed_at, self.expires_at) {
            (Some(observed), Some(expiry)) if observed <= at && observed < expiry => {
                if at < expiry {
                    CapabilityFreshness::ReportedFresh
                } else {
                    CapabilityFreshness::ReportedStale
                }
            }
            _ => CapabilityFreshness::Unknown,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityFreshness {
    ReportedFresh,
    ReportedStale,
    #[default]
    Unknown,
}
impl CapabilityFreshness {
    fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }
}
enum ResolvedEffort<'a> {
    Direct(&'a [String]),
    Selector {
        scale: Option<&'a [String]>,
        effort: &'a String,
    },
    None,
}

pub(crate) fn resolve_route_model(
    evidence: Option<&ProviderEvidence>,
    provider: &str,
    model: &str,
    effort: &str,
) -> std::result::Result<String, &'static str> {
    if provider != "antigravity" || native_model::fixed_effort_model(provider, model).is_some() {
        return Ok(model.to_owned());
    }
    if let Some(evidence) = evidence
        && let Some(effort_map) = evidence.selectors.get(model).filter(|map| !map.is_empty())
    {
        let normalized = native_model::normalized_effort(effort);
        return effort_map
            .get(normalized)
            .cloned()
            .ok_or("model_effort_unavailable");
    }
    if native_model::is_agy_suffixed_selector(model) {
        return Ok(model.to_owned());
    }
    Err("catalog_selector_unknown")
}

fn resolved_effort_support(
    evidence: Option<&ProviderEvidence>,
    provider: &str,
    model: &str,
    effort: &str,
    account: Option<&str>,
) -> native_model::EffortSupport {
    match evidence {
        Some(evidence) => evidence.effort_support(provider, model, effort, account),
        None => native_model::effort_support(provider, model, effort, None),
    }
}

impl ProviderEvidence {
    fn scope_applies(&self, account: Option<&str>, at: Option<u64>) -> bool {
        let Some(scope) = &self.capability_evidence else {
            return true;
        };
        // Native routes do not yet bind an endpoint. Preserve scoped source
        // evidence in snapshots, but do not apply it to an unproved target.
        !(scope.endpoint.is_some()
            || scope
                .account_alias
                .as_deref()
                .is_some_and(|observed| Some(observed) != account)
            || scope
                .observed_at
                .is_some_and(|observed| at.is_none_or(|at| observed > at))
            || scope
                .expires_at
                .is_some_and(|expiry| at.is_none_or(|at| at >= expiry)))
    }

    fn resolve_effort(&self, model: &str) -> ResolvedEffort<'_> {
        if let Some(scale) = self
            .model_effort_scales
            .get(model)
            .filter(|values| !values.is_empty())
        {
            return ResolvedEffort::Direct(scale.as_slice());
        }
        let mut matched = None;
        for (base, efforts) in &self.selectors {
            for (effort, selector) in efforts {
                if selector == model {
                    if matched.is_some() {
                        return ResolvedEffort::None;
                    }
                    matched = Some((base.as_str(), effort));
                }
            }
        }
        let Some((base, effort)) = matched else {
            return ResolvedEffort::None;
        };
        let scale = self
            .model_effort_scales
            .get(base)
            .filter(|values| !values.is_empty())
            .map(Vec::as_slice);
        ResolvedEffort::Selector { scale, effort }
    }

    pub(crate) fn exact_model_efforts(&self, model: &str) -> Option<Vec<String>> {
        match self.resolve_effort(model) {
            ResolvedEffort::Direct(scale) => Some(scale.to_vec()),
            ResolvedEffort::Selector {
                scale: Some(scale),
                effort,
            } => Some(if scale.iter().any(|value| value == effort) {
                vec![effort.clone()]
            } else {
                vec![]
            }),
            ResolvedEffort::Selector { scale: None, .. } | ResolvedEffort::None => None,
        }
    }

    pub(crate) fn effort_support(
        &self,
        provider: &str,
        model: &str,
        effort: &str,
        account: Option<&str>,
    ) -> native_model::EffortSupport {
        self.effort_support_at(provider, model, effort, account, self.read_at)
    }

    /// Capability scope is judged at `at` rather than at the catalog read.
    pub(crate) fn effort_support_at(
        &self,
        provider: &str,
        model: &str,
        effort: &str,
        account: Option<&str>,
        at: Option<u64>,
    ) -> native_model::EffortSupport {
        if native_model::fixed_effort_model(provider, model).is_some() {
            return native_model::EffortSupport::Fixed;
        }
        let normalized = native_model::normalized_effort(effort);
        if normalized.is_empty() {
            return native_model::EffortSupport::ProviderDefault;
        }
        if !self.scope_applies(account, at) {
            return native_model::EffortSupport::Unknown;
        }
        match self.resolve_effort(model) {
            ResolvedEffort::Direct(scale) => {
                native_model::effort_support(provider, model, effort, Some(scale))
            }
            ResolvedEffort::Selector {
                scale,
                effort: selector_effort,
            } => {
                if normalized != selector_effort {
                    native_model::EffortSupport::ReportedUnsupported
                } else {
                    native_model::effort_support(provider, model, effort, scale)
                }
            }
            ResolvedEffort::None => native_model::EffortSupport::Unknown,
        }
    }

    pub fn from_catalog_row(row: &Value) -> Result<Self> {
        let bounded_key = |key: &str, message: &str| -> Result<()> {
            require(
                !key.is_empty() && key.len() <= 256 && !key.chars().any(char::is_control),
                message,
            )
        };
        let bounded_text = |value: Option<&Value>| -> Result<Option<String>> {
            let Some(value) = value.filter(|v| !v.is_null()) else {
                return Ok(None);
            };
            let value = value
                .as_str()
                .ok_or_else(|| Error::new("invalid catalog evidence text"))?;
            require(
                !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control),
                "catalog evidence text exceeds bounds",
            )?;
            Ok(Some(value.into()))
        };
        let efforts = |value: Option<&Value>| -> Result<Vec<String>> {
            let Some(value) = value.filter(|v| !v.is_null()) else {
                return Ok(vec![]);
            };
            let values = value
                .as_array()
                .ok_or_else(|| Error::new("invalid catalog effort evidence"))?;
            require(values.len() <= 16, "catalog effort evidence exceeds bounds")?;
            values
                .iter()
                .map(|v| bounded_text(Some(v))?.ok_or_else(|| Error::new("invalid catalog effort")))
                .collect()
        };
        let age = |key| -> Result<Option<u64>> {
            row.get(key)
                .filter(|v| !v.is_null())
                .map(|v| {
                    v.as_u64()
                        .ok_or_else(|| Error::new("invalid catalog evidence age"))
                })
                .transpose()
        };
        let mut scales = BTreeMap::new();
        if let Some(value) = row.get("model_effort_scales").filter(|v| !v.is_null()) {
            let values = value
                .as_object()
                .ok_or_else(|| Error::new("invalid model effort scales"))?;
            require(values.len() <= 2048, "model effort scales exceed bounds")?;
            for (model, scale) in values {
                bounded_key(model, "invalid model effort identity")?;
                scales.insert(model.clone(), efforts(Some(scale))?);
            }
        }
        let mut selectors = BTreeMap::new();
        if let Some(value) = row.get("selectors").filter(|v| !v.is_null()) {
            let values = value
                .as_object()
                .ok_or_else(|| Error::new("invalid model selectors"))?;
            require(values.len() <= 2048, "model selectors exceed bounds")?;
            for (base, map) in values {
                bounded_key(base, "invalid model selector identity")?;
                let entries = map
                    .as_object()
                    .ok_or_else(|| Error::new("invalid model selector map"))?;
                require(entries.len() <= 16, "model selector map exceeds bounds")?;
                let mut effort_map = BTreeMap::new();
                for (effort, selector) in entries {
                    bounded_key(effort, "invalid model selector effort")?;
                    let selector = bounded_text(Some(selector))?
                        .ok_or_else(|| Error::new("invalid model selector"))?;
                    effort_map.insert(effort.clone(), selector);
                }
                selectors.insert(base.clone(), effort_map);
            }
        }
        Ok(Self {
            source: "oms-models".into(),
            read_at: Some(crate::timestamp()),
            reported_probe: bounded_text(row.get("catalog_probe"))?,
            catalog_age_seconds: age("catalog_age_seconds")?,
            probe_age_seconds: age("snapshot_age_seconds")?,
            harness_version: bounded_text(row.get("version"))?,
            effort_mechanism: bounded_text(row.get("effort_mechanism"))?,
            provider_reported_efforts: efforts(row.get("effort_values"))?,
            model_effort_scales: scales,
            selectors,
            capability_evidence: row
                .get("capability_evidence")
                .filter(|v| !v.is_null())
                .map(CapabilityEvidence::parse)
                .transpose()?,
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CatalogSnapshot {
    pub models_sha256: Option<String>,
    pub count: usize,
    pub resolved_present: Option<bool>,
    pub source: Option<String>,
    /// The current catalog producer supplies no account/endpoint binding.
    pub account_alias: Option<String>,
    pub endpoint: Option<String>,
    pub reported_probe: Option<String>,
    /// Reported file age at read time, not a refresh time or freshness verdict.
    pub catalog_age_seconds: Option<u64>,
    pub read_at: Option<u64>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EffortSupport {
    Fixed,
    ProviderDefault,
    ReportedSupported,
    ReportedUnsupported,
    Unknown,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CapabilitySnapshot {
    pub source: Option<String>,
    pub account_alias: Option<String>,
    pub endpoint: Option<String>,
    pub exact_model_efforts: Option<Vec<String>>,
    pub provider_reported_efforts: Vec<String>,
    pub effort_mechanism: Option<String>,
    pub probe_age_seconds: Option<u64>,
    pub harness_version: Option<String>,
    pub effort_support: EffortSupport,
    /// Freshness applies to the reported scope at selection read time. It does
    /// not establish that the selected route uses that endpoint or account.
    #[serde(default, skip_serializing_if = "CapabilityFreshness::is_unknown")]
    pub freshness: CapabilityFreshness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<CapabilityEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_account_matches: Option<bool>,
}
/// Immutable selection evidence, independent of permission and admission. The
/// launch writer retains this snapshot; later policy/catalog changes do not
/// rewrite an in-flight call. Unreported served identity remains null.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RouteSnapshot {
    pub schema: u64,
    pub policy_schema: Option<u64>,
    pub policy_sha256: Option<String>,
    pub configured: Option<Candidate>,
    pub requested_model: Option<String>,
    pub requested_effort: Option<String>,
    pub requested_account: Option<String>,
    pub selected_account: Option<String>,
    pub account_pinned: bool,
    pub served_account: Option<String>,
    pub resolved: Candidate,
    pub served_model: Option<String>,
    pub served_effort: Option<String>,
    pub served_source: Option<String>,
    pub binding_sha256: String,
    pub catalog: CatalogSnapshot,
    pub capabilities: CapabilitySnapshot,
    pub model_family: Option<String>,
    /// Identifier-derived family is diagnostic, never verified served-family
    /// or composite membership evidence.
    pub family_evidence: String,
    /// No existing catalog row proves single/composite execution or fanout.
    pub execution_profile: Option<String>,
    /// Schema-3 entry position and resolved tuple; absent for schema 2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<CandidateIdentity>,
    /// Profile binding provenance: every enumerated tuple that was not bound,
    /// with its reason, and whether the first preferred tuple was passed over.
    /// Diagnostic only; absent outside a routing profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict_binding: Option<Value>,
}
/// Policy-entry identity is `configured.id` plus its declaring tier and
/// position under `policy_sha256`; `tuple_sha256` names the actual resolved
/// provider/model/effort/access/account. Neither one grants authority;
/// consumers compare them and never launch or widen access from them.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidateIdentity {
    pub tier: String,
    pub index: usize,
    pub tuple_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Route {
    #[serde(flatten)]
    pub candidate: Candidate,
    pub role: String,
    pub kind: String,
    pub owner: String,
    pub workload: String,
    pub access: String,
    pub purpose: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judged_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_reason: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub account_pinned: bool,
    #[serde(default, skip_serializing)]
    pub explicit_target: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<RouteSnapshot>,
}
#[derive(Clone, Debug, Default)]
pub struct RoutingInputs {
    pub installed: Option<BTreeSet<String>>,
    pub catalogs: BTreeMap<String, Vec<String>>,
    pub provider_evidence: BTreeMap<String, ProviderEvidence>,
    pub status: Value,
    pub recent: BTreeMap<String, usize>,
    pub in_flight: BTreeMap<String, usize>,
    pub writer: Option<(String, String)>,
    pub owner_model: Option<String>,
    pub public_repository: bool,
    pub codex_sandbox_blocked: bool,
    pub preferred: Option<String>,
    pub explicit_target: bool,
    pub accounts: Option<Accounts>,
    pub running_accounts: BTreeMap<String, usize>,
    pub requested_account: Option<String>,
    pub requested_model: Option<String>,
    pub requested_effort: Option<String>,
}
impl Route {
    /// Actual resolved tuple identity, independent of the declaring entry.
    pub fn tuple_sha256(&self) -> Result<String> {
        let (provider, model, effort, account) = resolved_tuple(&self.candidate, &self.account);
        let value = serde_json::json!({"provider":provider,"model":model,"effort":effort,"access":self.access,"account":account});
        Ok(crate::digest(&crate::value::encoded(&value)?))
    }
    fn binding_sha256(&self) -> Result<String> {
        let value = serde_json::json!({"candidate":self.candidate,"role":self.role,"kind":self.kind,"owner":self.owner,"workload":self.workload,"access":self.access,"purpose":self.purpose,"judged_family":self.judged_family,"judge_note":self.judge_note,"account":self.account,"account_pinned":self.account_pinned});
        Ok(crate::digest(&crate::value::encoded(&value)?))
    }
    /// Legacy/manual routes retain explicit unknown provenance. A supplied
    /// snapshot must bind the final route; it cannot survive a model/account/
    /// access change or turn a rank into authority.
    pub fn freeze_snapshot(&mut self) -> Result<()> {
        valid_route(&self.candidate)?;
        if self.snapshot.is_none() {
            self.snapshot = Some(self.selection_snapshot(None, None, None, None)?);
        }
        let snapshot = self.snapshot.as_ref().expect("snapshot initialized");
        require(
            self.candidate.id.is_none() && snapshot.resolved.id.is_none(),
            "candidate ids are not route fields",
        )?;
        let configured_id = snapshot.configured.as_ref().and_then(|v| v.id.as_deref());
        match (&snapshot.candidate, configured_id) {
            (None, None) => require(
                snapshot.policy_schema.is_none_or(|v| v == 2),
                "schema 3 snapshots require candidate identity",
            )?,
            (Some(identity), Some(id)) => {
                valid_candidate_id(id)?;
                require(
                    snapshot.policy_schema == Some(3)
                        && TIERS.contains(&identity.tier.as_str())
                        && identity.tuple_sha256 == self.tuple_sha256()?,
                    "candidate identity differs from final route",
                )?;
            }
            _ => {
                return Err(Error::new(
                    "candidate identity differs from configured entry",
                ));
            }
        }
        require(
            snapshot.schema == 1
                && snapshot.resolved == self.candidate
                && snapshot.selected_account == self.account
                && snapshot.account_pinned == self.account_pinned
                && snapshot.binding_sha256 == self.binding_sha256()?,
            "route snapshot differs from final route",
        )?;
        require(
            snapshot.capabilities.effort_support != EffortSupport::ReportedUnsupported,
            "resolved model does not support requested effort",
        )?;
        let capability = &snapshot.capabilities;
        if let Some(evidence) = &capability.evidence {
            CapabilityEvidence::parse(&serde_json::to_value(evidence).map_err(Error::new)?)?;
        }
        require(
            capability.freshness
                == capability
                    .evidence
                    .as_ref()
                    .map_or(CapabilityFreshness::Unknown, |evidence| {
                        evidence.freshness(snapshot.catalog.read_at)
                    })
                && capability.selected_account_matches
                    == capability
                        .evidence
                        .as_ref()
                        .and_then(|v| v.account_alias.as_ref())
                        .zip(self.account.as_ref())
                        .map(|(observed, selected)| observed == selected)
                && match &capability.evidence {
                    Some(evidence) => {
                        capability.account_alias == evidence.account_alias
                            && capability.endpoint == evidence.endpoint
                    }
                    None => capability.account_alias.is_none() && capability.endpoint.is_none(),
                },
            "capability freshness or scope differs from its source evidence",
        )?;
        require(
            snapshot.served_model.is_none()
                && snapshot.served_account.is_none()
                && snapshot.served_effort.is_none()
                && snapshot.served_source.is_none(),
            "launch snapshot cannot reuse served observations",
        )?;
        require(
            serde_json::to_vec(snapshot).map_err(Error::new)?.len() <= 32768,
            "route snapshot exceeds bounds",
        )?;
        Ok(())
    }
    pub fn snapshot_sha256(&self) -> Result<Option<String>> {
        self.snapshot
            .as_ref()
            .map(|snapshot| {
                let value = serde_json::to_value(snapshot).map_err(Error::new)?;
                Ok(crate::digest(&crate::value::encoded(&value)?))
            })
            .transpose()
    }
    fn selection_snapshot(
        &self,
        policy: Option<&Policy>,
        configured: Option<Candidate>,
        source: Option<(&str, usize)>,
        inputs: Option<&RoutingInputs>,
    ) -> Result<RouteSnapshot> {
        let candidate = match (configured.as_ref().and_then(|v| v.id.as_ref()), source) {
            (Some(_), Some((tier, index))) => Some(CandidateIdentity {
                tier: tier.into(),
                index,
                tuple_sha256: self.tuple_sha256()?,
            }),
            _ => None,
        };
        let evidence = inputs.and_then(|v| v.provider_evidence.get(&self.candidate.provider));
        let capability = evidence.and_then(|v| v.capability_evidence.as_ref());
        let catalog = inputs.and_then(|v| v.catalogs.get(&self.candidate.provider));
        let exact_efforts = evidence.and_then(|e| e.exact_model_efforts(&self.candidate.model));
        let effort_support = match resolved_effort_support(
            evidence,
            &self.candidate.provider,
            &self.candidate.model,
            &self.candidate.effort,
            self.account.as_deref(),
        ) {
            native_model::EffortSupport::Fixed => EffortSupport::Fixed,
            native_model::EffortSupport::ProviderDefault => EffortSupport::ProviderDefault,
            native_model::EffortSupport::ReportedSupported => EffortSupport::ReportedSupported,
            native_model::EffortSupport::ReportedUnsupported => EffortSupport::ReportedUnsupported,
            native_model::EffortSupport::Unknown => EffortSupport::Unknown,
        };
        let model_family = route_family(&self.candidate.provider, &self.candidate.model)
            .and_then(|_| model_family(&self.candidate.provider, &self.candidate.model).ok())
            .map(str::to_owned);
        Ok(RouteSnapshot {
            schema: 1,
            policy_schema: policy.map(|p| p.schema),
            policy_sha256: policy
                .map(|p| -> Result<String> {
                    Ok(crate::digest(&crate::value::encoded(
                        &serde_json::to_value(p).map_err(Error::new)?,
                    )?))
                })
                .transpose()?,
            configured,
            requested_model: inputs.and_then(|v| v.requested_model.clone()),
            requested_effort: inputs.and_then(|v| v.requested_effort.clone()),
            requested_account: inputs.and_then(|v| v.requested_account.clone()),
            selected_account: self.account.clone(),
            account_pinned: self.account_pinned,
            served_account: None,
            resolved: self.candidate.clone(),
            served_model: None,
            served_effort: None,
            served_source: None,
            binding_sha256: self.binding_sha256()?,
            catalog: CatalogSnapshot {
                models_sha256: catalog
                    .map(|v| -> Result<String> {
                        Ok(crate::digest(&crate::value::encoded(
                            &serde_json::to_value(v).map_err(Error::new)?,
                        )?))
                    })
                    .transpose()?,
                count: catalog.map_or(0, Vec::len),
                resolved_present: catalog.map(|v| v.contains(&self.candidate.model)),
                source: evidence.map(|v| v.source.clone()),
                account_alias: None,
                endpoint: None,
                reported_probe: evidence.and_then(|v| v.reported_probe.clone()),
                catalog_age_seconds: evidence.and_then(|v| v.catalog_age_seconds),
                read_at: evidence.and_then(|v| v.read_at),
            },
            capabilities: CapabilitySnapshot {
                source: evidence.map(|v| v.source.clone()),
                account_alias: capability.and_then(|v| v.account_alias.clone()),
                endpoint: capability.and_then(|v| v.endpoint.clone()),
                exact_model_efforts: exact_efforts,
                provider_reported_efforts: evidence
                    .map(|v| v.provider_reported_efforts.clone())
                    .unwrap_or_default(),
                effort_mechanism: evidence.and_then(|v| v.effort_mechanism.clone()),
                probe_age_seconds: evidence.and_then(|v| v.probe_age_seconds),
                harness_version: evidence.and_then(|v| v.harness_version.clone()),
                effort_support,
                freshness: capability.map_or(CapabilityFreshness::Unknown, |v| {
                    v.freshness(evidence.and_then(|v| v.read_at))
                }),
                evidence: capability.cloned(),
                selected_account_matches: capability
                    .and_then(|v| v.account_alias.as_ref())
                    .zip(self.account.as_ref())
                    .map(|(observed, selected)| observed == selected),
            },
            family_evidence: if model_family.is_some() {
                "identifier_derived_unverified"
            } else {
                "unknown"
            }
            .into(),
            model_family,
            execution_profile: None,
            candidate,
            strict_binding: None,
        })
    }
}
pub fn kind(role: &str) -> Result<&'static str> {
    match role {
        "worker"
        | "builder"
        | "refactorer"
        | "documenter"
        | "release-engineer"
        | "integrator"
        | "performance-engineer" => Ok("worker"),
        "researcher" | "scholar" => Ok("researcher"),
        "advisor" | "architect" | "critic" => Ok("advisor"),
        "reviewer" | "verifier" | "security-auditor" => Ok("reviewer"),
        _ => Err(Error::new("unsupported panel role")),
    }
}
pub fn model_family(provider: &str, model: &str) -> Result<&'static str> {
    let lower = model.to_ascii_lowercase();
    if lower.starts_with("orchestrator") || lower.starts_with("gemini ") {
        return Ok("google");
    }
    if lower.starts_with("claude ") {
        return Ok("anthropic");
    }
    if lower.starts_with("gpt ") {
        return Ok("openai");
    }
    let base = model.rsplit('/').next().unwrap_or(model);
    if base.starts_with("gpt-") || base.starts_with("o3") || base.starts_with("o4") {
        return Ok("openai");
    }
    if base.starts_with("claude-")
        || (provider == "claude" && matches!(model, "opus" | "sonnet" | "fable" | "haiku"))
    {
        return Ok("anthropic");
    }
    if base.starts_with("gemini-") {
        return Ok("google");
    }
    if model.is_empty() {
        return match provider {
            "codex" => Ok("openai"),
            "claude" => Ok("anthropic"),
            _ => Err(Error::new("model family unverified")),
        };
    }
    Err(Error::new("model family unverified"))
}
pub fn valid_route(route: &Candidate) -> Result<()> {
    if route.provider == "antigravity" {
        require(
            !native_model::agy_excluded_model(&route.model),
            "excluded Antigravity model",
        )?;
        if native_model::is_agy_suffixed_selector(&route.model) {
            let base = native_model::agy_base_model(&route.model);
            let suffix = &route.model[base.len() + 1..];
            native_model::validate_effort(&route.provider, base, suffix).map_err(Error::new)?;
        }
    }
    require(
        route
            .access
            .as_deref()
            .is_none_or(|v| ["read", "write"].contains(&v)),
        "invalid panel route access",
    )?;
    require(
        native_model::valid_role_model(&route.provider, &route.model),
        "role route requires a supported model family or exact adapter model",
    )?;
    native_model::validate_effort(&route.provider, &route.model, &route.effort).map_err(Error::new)
}
pub fn routable_route_model(
    provider: &str,
    configured: &str,
    catalog: &[String],
) -> Result<String> {
    require(
        provider != "antigravity" || !native_model::agy_excluded_model(configured),
        "excluded Antigravity model",
    )?;
    if let Some(fixed) = native_model::fixed_effort_model(provider, configured) {
        require(
            catalog.iter().any(|model| model == fixed),
            "Antigravity requires the exact fixed model in a routable catalog",
        )?;
        return Ok(fixed.into());
    }
    if ["pi", "opencode"].contains(&provider) {
        require(
            catalog.is_empty() || catalog.iter().any(|v| v == configured),
            "exact model is absent from catalog",
        )?;
        return Ok(configured.into());
    }
    let (family, _) = route_family(provider, configured)
        .ok_or_else(|| Error::new("versioned model family required"))?;
    let families: Vec<_> = catalog
        .iter()
        .filter(|v| provider != "antigravity" || !native_model::agy_excluded_model(v))
        .filter_map(|v| route_family(provider, v).map(|f| (v, f)))
        .collect();
    let mut candidates: Vec<_> = families.iter().filter(|(_, f)| f.0 == family).collect();
    if provider == "antigravity" {
        if !native_model::is_agy_suffixed_selector(configured) {
            let base_families: Vec<(&str, (String, Vec<u64>))> = catalog
                .iter()
                .filter(|v| !native_model::agy_excluded_model(v))
                .filter(|v| native_model::fixed_effort_model(provider, v).is_none())
                .filter_map(|v| {
                    let base = native_model::agy_base_model(v);
                    route_family(provider, base).map(|f| (base, f))
                })
                .collect();
            let mut base_candidates: Vec<_> = base_families
                .iter()
                .filter(|(_, f)| f.0 == family)
                .collect();
            if base_candidates.is_empty() {
                require(
                    base_families
                        .iter()
                        .map(|(_, f)| &f.0)
                        .collect::<BTreeSet<_>>()
                        .len()
                        == 1,
                    "configured family absent from routable catalog",
                )?;
                base_candidates = base_families.iter().collect();
            }
            return base_candidates
                .into_iter()
                .max_by(|a, b| a.1.1.cmp(&b.1.1).then(a.0.cmp(b.0)))
                .map(|(base, _)| (*base).to_owned())
                .ok_or_else(|| Error::new("Antigravity requires a routable catalog"));
        }
        if candidates.is_empty() {
            let level = family.rsplit('-').next();
            candidates = families
                .iter()
                .filter(|(_, f)| f.0.rsplit('-').next() == level)
                .collect();
            require(
                candidates
                    .iter()
                    .map(|(_, f)| &f.0)
                    .collect::<BTreeSet<_>>()
                    .len()
                    == 1,
                "configured family absent from routable catalog",
            )?;
        }
        return candidates
            .into_iter()
            .max_by(|a, b| a.1.1.cmp(&b.1.1).then(a.0.cmp(b.0)))
            .map(|(v, _)| (*v).clone())
            .ok_or_else(|| Error::new("Antigravity requires a routable catalog"));
    }
    let mut choice = configured.to_owned();
    for (v, f) in candidates {
        if f.1 > route_family(provider, &choice).unwrap().1 {
            choice = (*v).clone();
        }
    }
    if provider == "codex" {
        let newest = families.iter().map(|(_, f)| f.1[0]).max().unwrap_or(6);
        require(
            route_family(provider, &choice).unwrap().1[0] >= newest,
            "Codex route is a major generation behind catalog",
        )?;
    }
    Ok(choice)
}

fn route_purpose(role: &str, access: &str, purpose: Option<&str>) -> Result<String> {
    if role == "worker" {
        let p = purpose.unwrap_or(if access == "write" {
            "implement"
        } else {
            "explain"
        });
        require(
            ["explain", "investigate", "implement"].contains(&p)
                && (p != "implement" || access == "write")
                && (p != "explain" || access == "read"),
            "worker purpose must match access",
        )?;
        return Ok(p.to_owned());
    }
    require(purpose.is_none(), "purpose applies only to plain workers")?;
    Ok(match role {
        "advisor" => "advise",
        "reviewer" => "review",
        "researcher" | "scholar" => "research",
        r => r,
    }
    .into())
}
/// Family an independent role must not share: the writer's, else the owner's.
fn judged_family(owner: &str, role: &str, inputs: &RoutingInputs) -> Result<Option<String>> {
    if !INDEPENDENT.contains(&role) {
        return Ok(None);
    }
    let (provider, model) = inputs
        .writer
        .as_ref()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .unwrap_or((owner, inputs.owner_model.as_deref().unwrap_or_default()));
    Ok(Some(model_family(provider, model)?.to_owned()))
}
/// Bind one tuple enumerated from `policy` to a frozen route. The tuple is
/// re-resolved from the same request and inputs and must carry the expected
/// policy and tuple digests: a row from another policy, a stale or forged row,
/// or one without a bound account is refused, never reselected. The account
/// is always pinned so the launch names it.
pub fn bind_strict_tuple(
    policy: &Policy,
    policy_sha256: &str,
    request: &EnumerationRequest,
    inputs: &RoutingInputs,
    row: &TupleRow,
    purpose: Option<&str>,
) -> Result<(Route, StrictRoute)> {
    let account = enumerate::bound_account(policy, row)
        .ok_or_else(|| Error::new("account_unbound_before_launch"))?;
    require(
        row.policy_sha256 == policy_sha256,
        "strict tuple was not enumerated from this policy",
    )?;
    // A row never replaces the caller's account pin; it can only match it.
    require(
        request
            .pins
            .account
            .as_deref()
            .is_none_or(|pin| pin == account),
        "strict tuple account differs from the pinned account",
    )?;
    let strict = if request.access == "write" {
        let mut pinned = request.clone();
        pinned.pins.account = Some(account.into());
        StrictRoute::resolve_bound_writer(policy, &pinned, inputs, &row.entry_id, account)?
    } else {
        resolve_strict_route(policy, request, inputs, &row.entry_id, account)?
    };
    require(
        strict.policy_sha256 == policy_sha256
            && strict.identity.tier == row.tier
            && strict.identity.index == row.index
            && row.tuple_sha256.as_ref() == Some(&strict.identity.tuple_sha256),
        "strict tuple was not enumerated from this policy",
    )?;
    let role = request.role.as_str();
    let workload = match &request.tier {
        Some(tier) => tier.clone(),
        None => policy
            .roles
            .get(role)
            .ok_or_else(|| Error::new("unsupported role"))?
            .tier
            .clone(),
    };
    let candidate = Candidate {
        model: strict.resolved.model.clone(),
        effort: native_model::normalized_effort(&strict.configured.effort).into(),
        id: None,
        ..strict.configured.clone()
    };
    let mut route = Route {
        candidate,
        role: role.into(),
        kind: kind(role)?.into(),
        owner: request.owner.clone(),
        workload,
        access: request.access.clone(),
        purpose: route_purpose(role, &request.access, purpose)?,
        judged_family: judged_family(&request.owner, role, inputs)?,
        judge_note: None,
        // The fixed provider default is bound but never launched as an
        // `--account`: the provider has no account isolation to select.
        account: row.account.clone(),
        account_reason: Some(
            if row.account.is_some() {
                "strict_tuple"
            } else {
                "strict_provider_default"
            }
            .into(),
        ),
        account_pinned: row.account.is_some(),
        explicit_target: inputs.explicit_target,
        snapshot: None,
    };
    let mut snapshot = route.selection_snapshot(
        Some(policy),
        Some(strict.configured.clone()),
        Some((&strict.identity.tier, strict.identity.index)),
        Some(inputs),
    )?;
    require(
        snapshot.policy_sha256.as_deref() == Some(policy_sha256),
        "strict tuple was not enumerated from this policy",
    )?;
    snapshot.execution_profile = strict.execution_profile.clone();
    route.snapshot = Some(snapshot);
    route.freeze_snapshot()?;
    Ok((route, strict))
}
pub fn allocate(
    policy: &Policy,
    owner: &str,
    role: &str,
    tier: Option<&str>,
    access: &str,
    purpose: Option<&str>,
    inputs: &RoutingInputs,
) -> Result<Route> {
    allocate_with_account_rank(policy, owner, role, tier, access, purpose, inputs)
        .map(|(route, _)| route)
}

/// Sanitized evidence produced while allocating a route, outside the durable snapshot.
#[derive(Default, Serialize)]
pub struct AllocationEvidence {
    pub candidates: Vec<CandidateEvidence>,
    native_order: Option<&'static str>,
    order_adjustments: Vec<&'static str>,
}

#[derive(Serialize)]
pub struct CandidateEvidence {
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    candidate_id: Option<String>,
    configured_model: String,
    resolved_model: Option<String>,
    resolved_effort: Option<String>,
    catalog_count: Option<usize>,
    resolved_in_catalog: Option<bool>,
    excluded_by: Option<&'static str>,
    rank: Option<usize>,
    provider_quota: QuotaFreshness,
    account_quota: QuotaFreshness,
    registered_quota: Option<QuotaCounts>,
    ranking_quota_scope: Option<&'static str>,
    ranking_used_bucket: Option<u8>,
}

impl CandidateEvidence {
    fn new(candidate: &Candidate) -> Self {
        Self {
            provider: candidate.provider.clone(),
            candidate_id: candidate.id.clone(),
            configured_model: candidate.model.clone(),
            resolved_model: None,
            resolved_effort: None,
            catalog_count: None,
            resolved_in_catalog: None,
            excluded_by: None,
            rank: None,
            provider_quota: QuotaFreshness::Unavailable,
            account_quota: QuotaFreshness::Unavailable,
            registered_quota: None,
            ranking_quota_scope: None,
            ranking_used_bucket: None,
        }
    }
}

pub fn allocate_preview(
    policy: &Policy,
    owner: &str,
    role: &str,
    access: &str,
    inputs: &RoutingInputs,
    evidence: &mut AllocationEvidence,
) -> Result<(Route, Option<AccountRank>)> {
    *evidence = AllocationEvidence::default();
    allocate_ranked(
        policy,
        owner,
        role,
        None,
        access,
        None,
        inputs,
        Some(evidence),
    )
}

/// Return the winning route and the comparator evidence for its proposed account.
pub fn allocate_with_account_rank(
    policy: &Policy,
    owner: &str,
    role: &str,
    tier: Option<&str>,
    access: &str,
    purpose: Option<&str>,
    inputs: &RoutingInputs,
) -> Result<(Route, Option<AccountRank>)> {
    allocate_ranked(policy, owner, role, tier, access, purpose, inputs, None)
}

#[allow(clippy::too_many_arguments)]
fn allocate_ranked(
    policy: &Policy,
    owner: &str,
    role: &str,
    tier: Option<&str>,
    access: &str,
    purpose: Option<&str>,
    inputs: &RoutingInputs,
    mut evidence: Option<&mut AllocationEvidence>,
) -> Result<(Route, Option<AccountRank>)> {
    require(
        policy.profile.is_none(),
        "Phase 2 profile requires strict tuple binding",
    )?;
    crate::identifier(owner)?;
    let board_kind = kind(role)?;
    let workload = tier.unwrap_or(
        policy
            .roles
            .get(role)
            .ok_or_else(|| Error::new("unsupported role"))?
            .tier
            .as_str(),
    );
    require(
        TIERS.contains(&workload) && ["read", "write"].contains(&access),
        "invalid workload/access",
    )?;
    require(
        access != "write" || WRITERS.contains(&role),
        "role is read-only",
    )?;
    let purpose = route_purpose(role, access, purpose)?;
    require(
        role != "researcher" || workload == "light",
        "researchers use the light tier",
    )?;
    if let Some(effort) = &inputs.requested_effort {
        require(
            effort == "auto" || native_model::EFFORTS.contains(&effort.as_str()),
            "invalid requested route effort",
        )?;
        require(
            role != "researcher" || effort == "low",
            "researcher effort must remain low",
        )?;
    }
    let independent = INDEPENDENT.contains(&role);
    let judged_family = judged_family(owner, role, inputs)?;
    let mut candidates = policy
        .tiers
        .get(workload)
        .ok_or_else(|| Error::new("tier missing"))?
        .clone();
    // Declaring tier and position of each merged entry, so an appended deep
    // entry keeps its own provenance.
    let mut sources: Vec<(&str, usize)> = (0..candidates.len()).map(|i| (workload, i)).collect();
    if independent && workload == "routine" {
        for (index, entry) in policy.tiers["deep"].iter().enumerate() {
            if entry.provider == "antigravity" {
                candidates.push(entry.clone());
                sources.push(("deep", index));
            }
        }
    }
    let configured = candidates.clone();
    for candidate in &mut candidates {
        candidate.id = None;
    }
    let now = crate::timestamp();
    if let Some(trace) = evidence.as_deref_mut() {
        trace.candidates = configured.iter().map(CandidateEvidence::new).collect();
        for row in &mut trace.candidates {
            row.provider_quota =
                provider_weekly_reading(&inputs.status, &row.provider, now).freshness;
            row.catalog_count = inputs.catalogs.get(&row.provider).map(Vec::len);
        }
    }
    let mut candidates: Vec<_> = candidates.into_iter().enumerate().collect();
    if let Some(effort) = &inputs.requested_effort {
        for (_, candidate) in &mut candidates {
            candidate.effort = native_model::normalized_effort(effort).into();
        }
    }
    if let Some(req) = &inputs.requested_model {
        for (_, c) in &mut candidates {
            c.model.clone_from(req);
            if inputs.requested_effort.is_none()
                && native_model::fixed_effort_model(&c.provider, req).is_some()
            {
                // A model-only fixed-profile pin does not inherit the previous
                // adjustable tier's effort. An explicit effort still refuses.
                c.effort.clear();
            }
        }
        // Schema 2 declares one entry per tier provider and keeps refusing on
        // its first; schema 3 refuses only when no entry of it is compatible.
        if let Some(pref) = &inputs.preferred {
            let mut checks = candidates
                .iter()
                .filter(|(_, c)| &c.provider == pref)
                .map(|(_, c)| valid_route(c));
            if let Some(Err(error)) = checks.next()
                && (policy.schema < 3 || checks.all(|v| v.is_err()))
            {
                return Err(error);
            }
        }
    }
    candidates.retain(|(index, c)| {
        let excluded_by = if inputs.requested_model.is_some() && valid_route(c).is_err() {
            Some("requested_model_incompatible")
        } else if inputs.explicit_target
            && inputs.preferred.as_ref().is_some_and(|p| &c.provider != p)
        {
            Some("provider_pin")
        } else if !inputs.explicit_target && role != "security-auditor" && is_fable_route(c) {
            Some("explicit_model_required")
        } else if access == "write" && c.access.as_deref() == Some("read") {
            Some("read_only_route")
        } else if (independent || board_kind == "advisor")
            && !["codex", "claude", "antigravity"].contains(&c.provider.as_str())
        {
            Some("independent_native_provider_required")
        } else if role == "researcher"
            && !route_family(&c.provider, &c.model)
                .is_some_and(|f| ["luna", "haiku"].contains(&f.0.as_str()))
        {
            Some("research_model_required")
        } else if !inputs.explicit_target
            && judged_family
                .as_deref()
                .is_some_and(|f| model_family(&c.provider, &c.model).ok() == Some(f))
        {
            Some("judged_family")
        } else if inputs
            .installed
            .as_ref()
            .is_some_and(|v| !v.contains(&c.provider))
        {
            Some("provider_unavailable")
        } else if c.public_only && !inputs.public_repository {
            Some("public_repository_required")
        } else if access == "write" && c.provider == "codex" && inputs.codex_sandbox_blocked {
            Some("write_sandbox_unavailable")
        } else if daily_capped(&inputs.status, c) {
            Some("model_daily_cap")
        } else {
            None
        };
        if let Some(trace) = evidence.as_deref_mut() {
            trace.candidates[*index].excluded_by = excluded_by;
        }
        excluded_by.is_none()
    });
    let alternatives = candidates
        .iter()
        .map(|(_, c)| &c.provider)
        .collect::<BTreeSet<_>>()
        .len()
        > 1
        || judged_family.is_some();
    type Eligible = (
        Candidate,
        Option<u8>,
        Option<String>,
        Option<String>,
        Option<AccountRank>,
        usize,
    );
    let mut eligible: Vec<Eligible> = Vec::new();
    for (index, mut c) in candidates {
        let mut trace = evidence.as_deref_mut().map(|e| &mut e.candidates[index]);
        let mut exclude = |reason| {
            if let Some(row) = trace.as_deref_mut() {
                row.excluded_by = Some(reason);
            }
        };
        if inputs.requested_model.is_none() {
            if c.provider == "antigravity"
                && native_model::fixed_effort_model(&c.provider, &c.model).is_none()
                && !native_model::is_agy_suffixed_selector(&c.model)
                && inputs
                    .provider_evidence
                    .get(&c.provider)
                    .is_none_or(|ev| ev.selectors.is_empty())
            {
                exclude("catalog_selector_unknown");
                continue;
            }
            let catalog = inputs
                .catalogs
                .get(&c.provider)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let Ok(model) = routable_route_model(&c.provider, &c.model, catalog) else {
                exclude("routable_model_unavailable");
                continue;
            };
            c.model = model;
        }
        if valid_route(&c).is_err() {
            exclude("resolved_model_or_effort_incompatible");
            continue;
        }
        if daily_capped(&inputs.status, &c) {
            exclude("model_daily_cap");
            continue;
        }
        // Apply eligibility to the resolved identity as well. A new catalog
        // revision of Fable cannot escape the existing explicit-use restriction.
        if !(inputs.explicit_target || role == "security-auditor") && is_fable_route(&c) {
            exclude("explicit_model_required");
            continue;
        }
        if role == "researcher" {
            c.effort = "low".into();
        }
        match resolve_route_model(
            inputs.provider_evidence.get(&c.provider),
            &c.provider,
            &c.model,
            &c.effort,
        ) {
            Ok(model) => c.model = model,
            Err(reason) => {
                exclude(reason);
                continue;
            }
        }
        if valid_route(&c).is_err() {
            exclude("resolved_model_or_effort_incompatible");
            continue;
        }
        if daily_capped(&inputs.status, &c) {
            exclude("model_daily_cap");
            continue;
        }
        if let Some(row) = trace.as_deref_mut() {
            row.resolved_model = Some(c.model.clone());
            row.resolved_effort = Some(c.effort.clone());
            row.resolved_in_catalog = inputs
                .catalogs
                .get(&c.provider)
                .map(|v| v.contains(&c.model));
        }
        let effort_allowed = |account: Option<&str>| {
            resolved_effort_support(
                inputs.provider_evidence.get(&c.provider),
                &c.provider,
                &c.model,
                &c.effort,
                account,
            ) != native_model::EffortSupport::ReportedUnsupported
        };
        let mut account = None;
        let mut account_reason = None;
        let mut account_rank = None;
        let mut used = weekly_used_at(&inputs.status, &c.provider, now);
        if inputs.requested_account.is_some()
            && !inputs
                .accounts
                .as_ref()
                .is_some_and(|a| a.provider(&c.provider).is_some())
        {
            if let Some(row) = trace.as_deref_mut() {
                row.excluded_by = Some("provider_accounts_unconfigured");
            }
            continue;
        }
        if let Some(accounts) = &inputs.accounts
            && let Some(config) = accounts.provider(&c.provider)
        {
            let readings = account_readings(&inputs.status, &c.provider, accounts, now);
            if let Some(row) = trace.as_deref_mut() {
                let mut counts = QuotaCounts::default();
                for entry in &config.accounts {
                    counts.record(account_weekly_reading(&readings[&entry.id], now).freshness);
                }
                row.registered_quota = Some(counts);
            }
            match accounts.select_ranked(
                &c.provider,
                &c.model,
                &readings,
                &inputs.running_accounts,
                inputs.explicit_target,
                inputs.requested_account.as_deref(),
                now,
                |id| effort_allowed(Some(id)),
            ) {
                Ok((entry, reason, rank)) => {
                    let reading = account_weekly_reading(&readings[&entry.id], now);
                    used = reading.used;
                    if let Some(row) = trace.as_deref_mut() {
                        row.account_quota = reading.freshness;
                    }
                    account = Some(entry.id);
                    account_reason = Some(reason);
                    account_rank = rank;
                }
                Err(_) => {
                    if let Some(row) = trace.as_deref_mut() {
                        row.excluded_by = Some("no_eligible_account");
                    }
                    continue;
                }
            }
        } else {
            let reason = if !effort_allowed(None) {
                Some("exact_effort_unsupported")
            } else if inputs.accounts.as_ref().is_some_and(|accounts| {
                ACCOUNT_PROVIDERS.contains(&c.provider.as_str())
                    && active_account_home(&c.provider)
                        .is_some_and(|home| accounts.home_claimed_by_other(&c.provider, &home))
            }) {
                Some("account_home_conflict")
            } else {
                None
            };
            if let Some(reason) = reason {
                if let Some(row) = trace.as_deref_mut() {
                    row.excluded_by = Some(reason);
                }
                continue;
            }
        }
        if let Some(row) = trace.as_deref_mut() {
            row.ranking_quota_scope = Some(if account.is_some() {
                "account"
            } else {
                "provider"
            });
            row.ranking_used_bucket = used.map(|v| v / 10 * 10);
        }
        if alternatives
            && !inputs.explicit_target
            && inputs.requested_account.is_none()
            && !["pi", "opencode", "antigravity"].contains(&c.provider.as_str())
            && used.is_some_and(|v| v >= 90)
        {
            if let Some(row) = trace {
                row.excluded_by = Some("weekly_cap");
            }
            continue;
        }
        if policy.schema >= 3
            && eligible
                .iter()
                .any(|v| resolved_tuple(&v.0, &v.2) == resolved_tuple(&c, &account))
        {
            if let Some(row) = trace {
                row.excluded_by = Some("duplicate_resolved_tuple");
            }
            continue;
        }
        eligible.push((c, used, account, account_reason, account_rank, index));
    }
    require(
        !eligible.is_empty(),
        if independent {
            "independent review unavailable for judged family"
        } else {
            "no eligible installed provider for tier"
        },
    )?;
    let not_cooling_down = |c: &Candidate| {
        c.provider != "pi" || inputs.status["pi"]["cooldown"].get(&c.model).is_none()
    };
    if eligible.iter().any(|v| not_cooling_down(&v.0)) {
        eligible.retain(|(c, _, _, _, _, index)| {
            let keep = not_cooling_down(c);
            if !keep && let Some(trace) = evidence.as_deref_mut() {
                trace.candidates[*index].excluded_by = Some("model_cooldown");
            }
            keep
        });
    }
    // One reading per provider/account quota source, however many tuples share it.
    let readings: BTreeMap<_, _> = eligible
        .iter()
        .filter(|(c, _, _, _, _, _)| ["codex", "claude"].contains(&c.provider.as_str()))
        .map(|v| ((v.0.provider.as_str(), v.2.as_deref()), v.1))
        .collect();
    let all_known = readings.values().all(Option::is_some);
    let spread = readings
        .values()
        .flatten()
        .max()
        .zip(readings.values().flatten().min())
        .map(|(a, b)| a - b)
        .unwrap_or(0);
    let tied = spread < policy.tie_band.gap;
    let mut native: Vec<_> = eligible
        .iter()
        .filter(|(c, _, _, _, _, _)| ["codex", "claude"].contains(&c.provider.as_str()))
        .cloned()
        .collect();
    if let Some(trace) = evidence.as_deref_mut() {
        trace.native_order = Some(if readings.len() < 2 {
            "policy_order"
        } else if all_known && !tied {
            "weekly_used"
        } else if all_known {
            "activity_within_weekly_tie_band"
        } else {
            "activity_missing_weekly_evidence"
        });
    }
    native.sort_by_key(|(c, used, _, _, _, _)| {
        if all_known && !tied {
            (usize::from(used.unwrap_or(100)), 0, false)
        } else {
            (
                *inputs.in_flight.get(&c.provider).unwrap_or(&0),
                *inputs.recent.get(&c.provider).unwrap_or(&0),
                c.provider == owner,
            )
        }
    });
    let mut ordered_native = native.into_iter();
    for entry in &mut eligible {
        if ["codex", "claude"].contains(&entry.0.provider.as_str()) {
            *entry = ordered_native.next().unwrap();
        }
    }
    // Antigravity tuples share one quota source: every one ranked ahead of
    // the last known native reading moves just after it, keeping its order.
    if let Some(last_known) = eligible.iter().rposition(|(c, u, _, _, _, _)| {
        ["codex", "claude"].contains(&c.provider.as_str()) && u.is_some()
    }) {
        let (group, mut head): (Vec<_>, Vec<_>) = eligible
            .drain(..last_known)
            .partition(|v| v.0.provider == "antigravity");
        if !group.is_empty()
            && let Some(trace) = evidence.as_deref_mut()
        {
            trace
                .order_adjustments
                .push("antigravity_after_known_weekly_use");
        }
        head.push(eligible.remove(0));
        head.extend(group);
        head.append(&mut eligible);
        eligible = head;
    }
    if access == "write" {
        if eligible
            .iter()
            .any(|v| ["pi", "opencode"].contains(&v.0.provider.as_str()))
            && let Some(trace) = evidence.as_deref_mut()
        {
            trace.order_adjustments.push("native_write_priority");
        }
        eligible.sort_by_key(|v| ["pi", "opencode"].contains(&v.0.provider.as_str()));
    }
    if role == "worker"
        && access == "read"
        && purpose == "investigate"
        && eligible.iter().any(|v| v.0.provider != "pi")
    {
        eligible.retain(|v| {
            let keep = v.0.provider != "pi";
            if !keep && let Some(trace) = evidence.as_deref_mut() {
                trace.candidates[v.5].excluded_by = Some("native_investigation_preferred");
            }
            keep
        });
    }
    if independent
        && judged_family
            .as_deref()
            .is_some_and(|v| ["openai", "anthropic"].contains(&v))
    {
        if eligible.iter().any(|v| v.0.provider == "antigravity")
            && let Some(trace) = evidence.as_deref_mut()
        {
            trace
                .order_adjustments
                .push("antigravity_independent_priority");
        }
        eligible.sort_by_key(|v| v.0.provider != "antigravity");
    }
    if !independent && let Some(preferred) = &inputs.preferred {
        if eligible.iter().any(|v| &v.0.provider == preferred)
            && let Some(trace) = evidence.as_deref_mut()
        {
            trace.order_adjustments.push("preferred_provider");
        }
        eligible.sort_by_key(|v| &v.0.provider != preferred);
    }
    if let Some(trace) = evidence {
        for (rank, entry) in eligible.iter().enumerate() {
            trace.candidates[entry.5].rank = Some(rank + 1);
        }
    }
    let (candidate, _, account, account_reason, account_rank, index) = eligible.remove(0);
    let judge_note = if independent
        && inputs.explicit_target
        && model_family(&candidate.provider, &candidate.model).ok() == judged_family.as_deref()
    {
        Some("same-family judge (owner-pinned)".into())
    } else {
        None
    };
    let account_pinned = inputs.requested_account.is_some() && account.is_some();
    // Routine independent review can include two entries from the same
    // provider. Keep the winning entry's provenance after resolution/ranking.
    let configured = configured.into_iter().nth(index);
    let source = sources[index];
    let mut route = Route {
        candidate,
        role: role.into(),
        kind: board_kind.into(),
        owner: owner.into(),
        workload: workload.into(),
        access: access.into(),
        purpose,
        judged_family,
        judge_note,
        account,
        account_reason,
        account_pinned,
        explicit_target: inputs.explicit_target,
        snapshot: None,
    };
    route.snapshot =
        Some(route.selection_snapshot(Some(policy), configured, Some(source), Some(inputs))?);
    route.freeze_snapshot()?;
    Ok((route, account_rank))
}
/// Providers whose provider-level reading comes from the active account home.
/// Claude's row comes from the room main's HUD session, whose home is unproven.
const ACTIVE_HOME_READINGS: &[&str] = &["codex"];
/// Per-account readings, with a fresh provider-level reading lent only to the
/// configured account labelled as the active home when its own is unusable.
fn account_readings(status: &Value, provider: &str, accounts: &Accounts, now: u64) -> Value {
    let row = &status[provider];
    let mut readings = row["accounts"].clone();
    let Some(label) = row["account_label"].as_str().filter(|label| {
        ACTIVE_HOME_READINGS.contains(&provider)
            && accounts
                .provider(provider)
                .is_some_and(|c| c.accounts.iter().any(|e| e.id == *label))
            && account_weekly_used(&readings[*label], now).is_none()
            && row.get("observed_at").is_some_and(|v| !v.is_null())
            && weekly_used_at(status, provider, now).is_some()
            && (readings.is_null() || readings.is_object())
    }) else {
        return readings;
    };
    let mut lent = serde_json::json!({
        "weekly_used": row["weekly_used"],
        "observed_at": row["observed_at"],
    });
    if let Some(reset) = weekly_reset(row) {
        lent["resets_at"] = reset.clone();
    }
    if account_weekly_used(&lent, now).is_some() {
        readings[label] = lent;
    }
    readings
}
pub fn weekly_used(status: &Value, provider: &str) -> Option<u8> {
    weekly_used_at(status, provider, crate::timestamp())
}

fn weekly_used_at(status: &Value, provider: &str, now: u64) -> Option<u8> {
    provider_weekly_reading(status, provider, now).used
}

fn provider_weekly_reading(status: &Value, provider: &str, now: u64) -> QuotaReading {
    let row = &status[provider];
    let max_age = if matches!(provider, "claude" | "antigravity") {
        crate::metrics::READING_FRESH_SECONDS
    } else {
        ACCOUNT_QUOTA_MAX_AGE
    };
    let observed = [
        "weekly_lead_observed_at",
        "weekly_native_observed_at",
        "observed_at",
        "timestamp",
    ]
    .into_iter()
    .find_map(|key| row.get(key).filter(|value| !value.is_null()));
    weekly_reading(row, now, max_age, observed)
}
fn is_fable_route(c: &Candidate) -> bool {
    c.provider == "claude" && route_family(&c.provider, &c.model).is_some_and(|f| f.0 == "fable")
}

fn daily_capped(status: &Value, c: &Candidate) -> bool {
    daily_capped_on(status, c, &crate::now())
}

/// `today` starts with the UTC `YYYY-MM-DD` date being checked.
fn daily_capped_on(status: &Value, c: &Candidate, today: &str) -> bool {
    let Some(caps) = status[&c.provider]["daily_cap"].as_object() else {
        return false;
    };
    let is_today = |v: &Value| {
        v.as_str()
            .is_some_and(|date| date.len() == 10 && today.starts_with(date))
    };
    if caps.get(&c.model).is_some_and(is_today) {
        return true;
    }
    let Some((family, _)) = route_family(&c.provider, &c.model) else {
        return false;
    };
    caps.iter().any(|(capped_model, value)| {
        is_today(value)
            && route_family(&c.provider, capped_model)
                .is_some_and(|(capped_family, _)| capped_family == family)
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub id: String,
    pub home: PathBuf,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderAccounts {
    #[serde(default = "ordered")]
    pub policy: String,
    pub accounts: Vec<Account>,
}

#[derive(Clone, Copy, Debug)]
pub struct AccountRank {
    pub policy: &'static str,
    pub eligible_accounts: usize,
    pub weekly_bucket: Option<u8>,
    pub next_weekly_bucket: Option<u8>,
    pub working_attempts: Option<usize>,
    pub next_working_attempts: Option<usize>,
    pub decided_by: &'static str,
}
fn ordered() -> String {
    "ordered".into()
}
/// Account-isolated providers: each has a proven per-account home variable.
pub const ACCOUNT_PROVIDERS: &[&str] = &["codex", "claude", "pi"];
/// Home variable and default home (relative to `$HOME`) for an account provider.
pub fn account_home_env(provider: &str) -> Option<(&'static str, &'static str)> {
    match provider {
        "codex" => Some(("CODEX_HOME", ".codex")),
        "claude" => Some(("CLAUDE_CONFIG_DIR", ".claude")),
        "pi" => Some(("PI_CODING_AGENT_DIR", ".pi/agent")),
        _ => None,
    }
}
/// The provider's currently active home (environment override or default).
pub fn active_account_home(provider: &str) -> Option<PathBuf> {
    let (var, default) = account_home_env(provider)?;
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(default)))
}
fn standard_account_home(provider: &str) -> Option<PathBuf> {
    let (_, default) = account_home_env(provider)?;
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(default))
}
pub(crate) fn private_home(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().is_some_and(|m| {
        m.is_dir() && m.uid() == rustix::process::getuid().as_raw() && m.mode() & 0o022 == 0
    })
}
#[derive(Clone, Debug, Default)]
pub struct Accounts {
    pub providers: BTreeMap<String, ProviderAccounts>,
}
fn parse_provider(
    settings: &Value,
    homes: &mut BTreeSet<PathBuf>,
    implicit_default: Option<PathBuf>,
) -> Result<ProviderAccounts> {
    require(settings.is_object(), "invalid provider accounts")?;
    let mut settings = settings.clone();
    if settings.get("policy").is_none() {
        settings["policy"] = "ordered".into();
    }
    let mut account: ProviderAccounts =
        serde_json::from_value(settings).map_err(|_| Error::new("invalid provider accounts"))?;
    require(
        ["ordered", "spread"].contains(&account.policy.as_str()),
        "invalid provider account policy/list",
    )?;
    let mut ids = BTreeSet::new();
    let implicit_home = if let Some(home) = implicit_default {
        let home = std::fs::canonicalize(&home).unwrap_or(home);
        ids.insert("default".into());
        require(homes.insert(home.clone()), "duplicate account home")?;
        Some(home)
    } else {
        None
    };
    for entry in &mut account.accounts {
        require(
            !entry.id.is_empty()
                && entry.id.len() <= 64
                && (entry.id.as_bytes()[0].is_ascii_lowercase()
                    || entry.id.as_bytes()[0].is_ascii_digit())
                && entry
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
                && ids.insert(entry.id.clone()),
            "invalid or duplicate account id",
        )?;
        require(entry.home.is_absolute(), "account home must be absolute")?;
        if let Ok(home) = std::fs::canonicalize(&entry.home) {
            entry.home = home;
        }
        require(homes.insert(entry.home.clone()), "duplicate account home")?;
    }
    if let Some(home) = implicit_home
        && private_home(&home)
    {
        account.accounts.insert(
            0,
            Account {
                id: "default".into(),
                home,
            },
        );
    }
    Ok(account)
}
impl Accounts {
    pub fn load(path: &Path) -> Result<Option<Self>> {
        require(
            path.is_absolute(),
            "provider accounts path must be absolute",
        )?;
        let root = crate::Store::open(
            path.parent()
                .ok_or_else(|| Error::new("account path parent unavailable"))?,
        )?;
        let value = root.json(Path::new(path.file_name().unwrap()), 1024 * 1024, true)?;
        let mut sections: Vec<(String, Value, bool)> = Vec::new();
        if let Some(value) = value {
            require(
                value["schema"].as_u64() == Some(1)
                    && value.as_object().is_some_and(|v| {
                        v.keys()
                            .all(|k| ["schema", "providers"].contains(&k.as_str()))
                    })
                    && value["providers"].is_object(),
                "invalid provider accounts schema",
            )?;
            for (name, settings) in value["providers"].as_object().unwrap() {
                require(
                    ACCOUNT_PROVIDERS.contains(&name.as_str()),
                    "provider account isolation is unproved",
                )?;
                sections.push((name.clone(), settings.clone(), false));
            }
        }
        if !sections.iter().any(|(n, _, _)| n == "claude")
            && let Some(file) = root.json(
                Path::new("provider-accounts.claude.json"),
                1024 * 1024,
                true,
            )?
        {
            require(
                file["schema"].as_u64() == Some(1)
                    && file["provider"] == "claude"
                    && file.as_object().is_some_and(|v| {
                        v.keys().all(|k| {
                            ["schema", "provider", "accounts", "policy"].contains(&k.as_str())
                        })
                    })
                    && file["accounts"].is_array(),
                "invalid Claude provider accounts schema",
            )?;
            if !array(&file["accounts"]).is_empty() {
                let mut settings = serde_json::json!({"accounts": file["accounts"]});
                if let Some(policy) = file.get("policy") {
                    settings["policy"] = policy.clone();
                }
                sections.push(("claude".into(), settings, true));
            }
        }
        if sections.is_empty() {
            return Ok(None);
        }
        let mut homes = BTreeSet::new();
        let mut out = Self::default();
        for (name, settings, implicit) in sections {
            let default = if implicit {
                Some(
                    standard_account_home(&name)
                        .filter(|p| p.is_absolute())
                        .ok_or_else(|| Error::new("home unavailable"))?,
                )
            } else {
                None
            };
            let parsed = parse_provider(&settings, &mut homes, default)?;
            require(
                !parsed.accounts.is_empty(),
                "invalid provider account policy/list",
            )?;
            out.providers.insert(name, parsed);
        }
        Ok(Some(out))
    }
    pub fn configured() -> Result<Option<Self>> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| Error::new("home unavailable"))?;
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".config"));
        Self::load(&config.join("oh-my-setting/provider-accounts.json"))
    }
    pub fn provider(&self, provider: &str) -> Option<&ProviderAccounts> {
        self.providers.get(provider)
    }
    fn codex_serves_model(home: &Path, model: &str) -> Result<bool> {
        let root = crate::Store::open(home)?;
        if let Some(models) = root.json(Path::new("models_cache.json"), 4 * 1024 * 1024, true)? {
            let models: Vec<_> = array(&models["models"])
                .iter()
                .map(|v| text(v, "slug"))
                .collect();
            if model != "provider-default"
                && !models.is_empty()
                && !models.iter().any(|v| v == model)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// Pick an account for `provider`. `requested` pins one account (validated,
    /// quota ignored); otherwise rank by bucketed weekly use, then running
    /// count (spread policy, unpinned), then registry order.
    pub fn select(
        &self,
        provider: &str,
        model: &str,
        readings: &Value,
        running: &BTreeMap<String, usize>,
        explicit: bool,
        requested: Option<&str>,
    ) -> Result<(Account, String)> {
        self.select_ranked(
            provider,
            model,
            readings,
            running,
            explicit,
            requested,
            crate::timestamp(),
            |_| true,
        )
        .map(|(account, reason, _)| (account, reason))
    }

    #[allow(clippy::too_many_arguments)]
    fn select_ranked(
        &self,
        provider: &str,
        model: &str,
        readings: &Value,
        running: &BTreeMap<String, usize>,
        explicit: bool,
        requested: Option<&str>,
        now: u64,
        effort_allowed: impl Fn(&str) -> bool,
    ) -> Result<(Account, String, Option<AccountRank>)> {
        let config = self
            .providers
            .get(provider)
            .ok_or_else(|| Error::new("no accounts configured for provider"))?;
        let mut eligible = Vec::new();
        let spread = config.policy == "spread" && requested.is_none();
        for (index, entry) in config.accounts.iter().enumerate() {
            if requested.is_some_and(|r| r != entry.id) || !private_home(&entry.home) {
                continue;
            }
            let used = account_weekly_used(&readings[&entry.id], now);
            if used.is_some_and(|v| v >= 90) && !explicit && requested.is_none() {
                continue;
            }
            if provider == "codex" && !Self::codex_serves_model(&entry.home, model)? {
                continue;
            }
            let bucket = used.map(|v| v / 10 * 10);
            let load = running
                .get(&format!("{provider}:{}", entry.id))
                .or_else(|| running.get(&entry.id))
                .copied()
                .unwrap_or(0);
            eligible.push((
                bucket.unwrap_or(100),
                if spread { load } else { 0 },
                index,
                entry,
                bucket,
            ));
        }
        // The default home must not relabel an incompatible registered account.
        let allow_default = eligible.is_empty() && effort_allowed("default");
        eligible.retain(|(_, _, _, entry, _)| effort_allowed(&entry.id));
        eligible.sort_by_key(|v| (v.0, v.1, v.2));
        if let Some((quota, load, _, entry, bucket)) = eligible.first() {
            let next = eligible.get(1);
            let decided_by = match next {
                _ if requested.is_some() => "requested_account",
                None => "only_eligible",
                Some(next) if next.0 != *quota => "weekly_bucket",
                Some(next) if next.1 != *load => "working_attempts",
                _ => "registry_order",
            };
            return Ok((
                (*entry).clone(),
                if requested.is_some() {
                    "requested account".into()
                } else if explicit {
                    "explicit target".into()
                } else {
                    config.policy.clone()
                },
                Some(AccountRank {
                    policy: if config.policy == "spread" {
                        "spread"
                    } else {
                        "ordered"
                    },
                    eligible_accounts: eligible.len(),
                    weekly_bucket: *bucket,
                    next_weekly_bucket: next.and_then(|next| next.4),
                    working_attempts: spread.then_some(*load),
                    next_working_attempts: next.filter(|_| spread).map(|next| next.1),
                    decided_by,
                }),
            ));
        }
        let has_default = config.accounts.iter().any(|e| e.id == "default");
        if !allow_default
            || has_default
            || requested.is_some() && requested != Some("default")
            || requested.is_none() && !explicit
        {
            return Err(Error::new(if requested.is_some() {
                "requested account unavailable"
            } else {
                "no eligible provider account"
            }));
        }
        let home = if requested == Some("default") {
            standard_account_home(provider)
        } else {
            active_account_home(provider)
        }
        .unwrap_or_default();
        require(
            home.is_absolute() && private_home(&home),
            "default current account home unavailable",
        )?;
        let home = std::fs::canonicalize(&home).unwrap_or(home);
        if self.home_claimed_by_other(provider, &home) {
            return Err(Error::new(if requested.is_some() {
                "requested account unavailable"
            } else {
                "no eligible provider account"
            }));
        }
        if provider == "codex" && !Self::codex_serves_model(&home, model)? {
            return Err(Error::new(if requested.is_some() {
                "requested account unavailable"
            } else {
                "no eligible provider account"
            }));
        }
        Ok((
            Account {
                id: "default".into(),
                home,
            },
            if requested.is_some() {
                "requested account; default home".into()
            } else {
                "explicit target; default current home".into()
            },
            None,
        ))
    }
    pub fn home_claimed_by_other(&self, provider: &str, candidate_home: &Path) -> bool {
        let candidate =
            std::fs::canonicalize(candidate_home).unwrap_or_else(|_| candidate_home.to_path_buf());
        self.providers.iter().any(|(other, cfg)| {
            other != provider
                && cfg.accounts.iter().any(|entry| {
                    std::fs::canonicalize(&entry.home).unwrap_or_else(|_| entry.home.clone())
                        == candidate
                })
        })
    }
    pub fn home(&self, provider: &str, ident: &str) -> Result<&Path> {
        self.providers
            .get(provider)
            .and_then(|c| c.accounts.iter().find(|v| v.id == ident))
            .map(|v| v.home.as_path())
            .ok_or_else(|| Error::new("unknown provider account"))
    }
}
const ACCOUNT_QUOTA_MAX_AGE: f64 = 7.0 * 24.0 * 60.0 * 60.0;

fn weekly_reset(row: &Value) -> Option<&Value> {
    ["weekly_resets_at", "resets_at"]
        .into_iter()
        .find_map(|key| row.get(key).filter(|value| !value.is_null()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum QuotaFreshness {
    Fresh,
    Stale,
    Unavailable,
    Unverified,
}

#[derive(Default, Serialize)]
struct QuotaCounts {
    fresh: usize,
    stale: usize,
    unavailable: usize,
    unverified: usize,
}
impl QuotaCounts {
    fn record(&mut self, state: QuotaFreshness) {
        match state {
            QuotaFreshness::Fresh => self.fresh += 1,
            QuotaFreshness::Stale => self.stale += 1,
            QuotaFreshness::Unavailable => self.unavailable += 1,
            QuotaFreshness::Unverified => self.unverified += 1,
        }
    }
}

struct QuotaReading {
    used: Option<u8>,
    freshness: QuotaFreshness,
}

fn weekly_reading(row: &Value, now: u64, max_age: f64, observed: Option<&Value>) -> QuotaReading {
    use QuotaFreshness::{Fresh, Stale, Unavailable, Unverified};

    let now = now as f64;
    let used = crate::metrics::percent(&row["weekly_used"]);
    let unavailable = |freshness| QuotaReading {
        used: None,
        freshness,
    };
    if used.is_none() {
        return unavailable(Unavailable);
    }
    if row["source"] == "cache stale" {
        return unavailable(Stale);
    }
    if let Some(reset) = weekly_reset(row) {
        match crate::metrics::stamp(reset) {
            None => return unavailable(Unavailable),
            Some(reset) if reset <= now => return unavailable(Stale),
            Some(_) => {}
        }
    }
    let freshness = if let Some(observed) = observed {
        match crate::metrics::stamp(observed) {
            Some(stamp) if (0.0..=now).contains(&stamp) => {
                if now - stamp > max_age {
                    return unavailable(Stale);
                }
                Fresh
            }
            _ => return unavailable(Unavailable),
        }
    } else {
        Unverified
    };
    QuotaReading { used, freshness }
}

fn account_weekly_reading(row: &Value, now: u64) -> QuotaReading {
    weekly_reading(
        row,
        now,
        ACCOUNT_QUOTA_MAX_AGE,
        row.get("observed_at").or_else(|| row.get("timestamp")),
    )
}

pub fn account_weekly_used(row: &Value, now: u64) -> Option<u8> {
    account_weekly_reading(row, now).used
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn account_registry_rejects_non_object_provider_entries() {
        let scratch = crate::git::Scratch::new().unwrap();
        let path = scratch.0.join("provider-accounts.json");
        for entry in [json!(false), json!("invalid"), json!(42), json!([])] {
            std::fs::write(
                &path,
                json!({"schema": 1, "providers": {"claude": entry}}).to_string(),
            )
            .unwrap();
            let error = Accounts::load(&path).unwrap_err();
            assert_eq!(error, Error::new("invalid provider accounts"));
        }
    }

    #[test]
    fn weekly_ranking_excludes_expired_and_unfresh_observations() {
        let now = 1_700_000_000;
        let base = json!({
            "weekly_used": 0, "weekly_resets_at": now + 300,
            "observed_at": now - 600, "source": "HUD cache"
        });
        let claude = |row: &Value| weekly_used_at(&json!({"claude":row}), "claude", now);
        assert_eq!(claude(&base), Some(0));
        for (key, value) in [
            ("weekly_resets_at", json!(now)),
            ("weekly_resets_at", json!("")),
            ("observed_at", json!(now - 601)),
            ("observed_at", json!(now + 1)),
            ("source", json!("cache stale")),
        ] {
            let mut row = base.clone();
            row[key] = value;
            assert_eq!(claude(&row), None, "{row}");
        }
        let mut agy = base;
        agy["weekly_native_observed_at"] = json!(now - 601);
        assert_eq!(
            weekly_used_at(&json!({"antigravity":agy}), "antigravity", now),
            None
        );
        let expires = chrono::DateTime::from_timestamp(i64::try_from(now + 120).unwrap(), 0)
            .unwrap()
            .to_rfc3339();
        assert_eq!(
            account_weekly_used(
                &json!({
                    "weekly_used":0,"observed_at":now - 60,"resets_at":expires
                }),
                now
            ),
            Some(0)
        );
        assert_eq!(
            account_weekly_used(
                &json!({
                    "weekly_used":0,"observed_at":now - 60,"weekly_resets_at":null,"resets_at":now
                }),
                now
            ),
            None
        );
    }

    fn claude_inputs() -> RoutingInputs {
        RoutingInputs {
            installed: Some(["claude".into()].into()),
            catalogs: BTreeMap::from([("claude".into(), vec!["claude-sonnet-5-6".into()])]),
            ..Default::default()
        }
    }

    #[test]
    fn account_ranking_excludes_only_the_account_with_unsupported_effort() {
        use std::os::unix::fs::DirBuilderExt;

        let homes = crate::git::Scratch::new().unwrap();
        let accounts = ["limited", "busy", "spare", "unobserved"]
            .into_iter()
            .map(|id| {
                let home = homes.0.join(id);
                std::fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&home)
                    .unwrap();
                Account {
                    id: id.into(),
                    home,
                }
            })
            .collect();
        let policy = Policy::bundled().unwrap();
        let mut inputs = claude_inputs();
        inputs.accounts = Some(Accounts {
            providers: BTreeMap::from([(
                "claude".into(),
                ProviderAccounts {
                    policy: "spread".into(),
                    accounts,
                },
            )]),
        });
        inputs.requested_effort = Some("high".into());
        inputs.running_accounts.insert("claude:busy".into(), 2);
        inputs.status = json!({"claude":{"accounts":{
            "limited":{"weekly_used":8},
            "busy":{"weekly_used":42},
            "spare":{"weekly_used":47}
        }}});
        let pick = |inputs: &RoutingInputs| {
            allocate_with_account_rank(&policy, "codex", "worker", None, "read", None, inputs)
        };
        assert_eq!(pick(&inputs).unwrap().0.account.as_deref(), Some("limited"));

        inputs.provider_evidence.insert(
            "claude".into(),
            ProviderEvidence::from_catalog_row(&json!({
                "model_effort_scales":{"sonnet":["low","medium"]},
                "capability_evidence":{"schema":1,"source":"fixture","account_alias":"limited"}
            }))
            .unwrap(),
        );
        let (route, rank) = pick(&inputs).unwrap();
        assert_eq!(route.account.as_deref(), Some("spare"));
        assert_eq!(
            route.snapshot.unwrap().capabilities.effort_support,
            EffortSupport::Unknown
        );
        let rank = rank.unwrap();
        assert_eq!(rank.eligible_accounts, 3);
        assert_eq!(rank.decided_by, "working_attempts");

        let now = crate::timestamp();
        let mut preview_inputs = inputs.clone();
        preview_inputs.status["claude"]["weekly_used"] = json!(20);
        preview_inputs.status["claude"]["observed_at"] = json!(now - 10);
        preview_inputs.status["claude"]["accounts"]["limited"]["observed_at"] = json!(now - 10);
        preview_inputs.status["claude"]["accounts"]["spare"]["resets_at"] = json!(now - 1);
        preview_inputs.status["claude"]["accounts"]["busy"] = Value::Null;
        preview_inputs.running_accounts.clear();
        let mut evidence = AllocationEvidence::default();
        let (route, _) = allocate_preview(
            &policy,
            "codex",
            "worker",
            "read",
            &preview_inputs,
            &mut evidence,
        )
        .unwrap();
        assert_eq!(route.account.as_deref(), Some("busy"));
        assert!(route.snapshot.unwrap().served_account.is_none());
        let report = serde_json::to_value(evidence).unwrap();
        let claude = report["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|candidate| candidate["provider"] == "claude")
            .unwrap();
        assert_eq!(claude["rank"], 1);
        assert_eq!(claude["provider_quota"], "fresh");
        assert_eq!(claude["account_quota"], "unavailable");
        assert_eq!(claude["ranking_quota_scope"], "account");
        assert!(claude["ranking_used_bucket"].is_null());
        assert_eq!(
            claude["registered_quota"],
            json!({
                "fresh": 1, "stale": 1, "unavailable": 2, "unverified": 0,
            })
        );
        let json = report.to_string();
        for alias in ["limited", "busy", "spare", "unobserved"] {
            assert!(!json.contains(alias));
        }

        inputs.status["claude"]["accounts"]["busy"]["weekly_used"] = json!(97);
        inputs.status["claude"]["accounts"]["spare"]["weekly_used"] = json!(95);
        let (route, rank) = pick(&inputs).unwrap();
        assert_eq!(route.account.as_deref(), Some("unobserved"));
        assert_eq!(rank.unwrap().weekly_bucket, None);

        inputs.requested_account = Some("limited".into());
        assert!(pick(&inputs).is_err());
        inputs.requested_account = Some("busy".into());
        let (route, _) = pick(&inputs).unwrap();
        assert_eq!(route.account.as_deref(), Some("busy"));
        assert!(route.account_pinned);
    }

    #[test]
    fn explicit_reviewer_provider_is_required_and_unpinned_routing_stays_independent() {
        let policy = Policy::bundled().unwrap();
        let mut inputs = RoutingInputs {
            installed: Some(["claude".into(), "codex".into()].into()),
            catalogs: BTreeMap::from([
                ("claude".into(), vec!["claude-opus-5-5".into()]),
                ("codex".into(), vec!["gpt-6.2-sol".into()]),
            ]),
            preferred: Some("codex".into()),
            explicit_target: true,
            ..Default::default()
        };
        let allocate_reviewer = |inputs: &RoutingInputs| {
            allocate(&policy, "codex", "reviewer", None, "read", None, inputs)
        };
        assert_eq!(
            allocate_reviewer(&inputs).unwrap().candidate.provider,
            "codex"
        );

        let home = std::env::temp_dir().join(format!("oms-routing-account-{}", std::process::id()));
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&home)
            .unwrap();
        inputs.accounts = Some(Accounts {
            providers: BTreeMap::from([(
                "codex".into(),
                ProviderAccounts {
                    policy: "ordered".into(),
                    accounts: vec![Account {
                        id: "snu".into(),
                        home: home.clone(),
                    }],
                },
            )]),
        });
        inputs.requested_account = Some("snu".into());
        let route = allocate_reviewer(&inputs).unwrap();
        assert_eq!(route.candidate.provider, "codex");
        assert_eq!(route.account.as_deref(), Some("snu"));
        assert!(route.account_pinned);
        inputs.requested_account = None;
        inputs.accounts = None;
        std::fs::remove_dir(&home).unwrap();

        inputs.installed = Some(["claude".into()].into());
        assert!(allocate_reviewer(&inputs).is_err());
        inputs.installed = Some(["claude".into(), "codex".into()].into());
        inputs.provider_evidence.insert(
            "codex".into(),
            ProviderEvidence::from_catalog_row(&json!({
                "model_effort_scales": {"gpt-6.2-sol": ["low"]}
            }))
            .unwrap(),
        );
        assert!(allocate_reviewer(&inputs).is_err());
        inputs.provider_evidence.clear();
        inputs.explicit_target = false;
        inputs.preferred = None;
        assert_eq!(
            allocate_reviewer(&inputs).unwrap().candidate.provider,
            "claude"
        );
        inputs.preferred = Some("codex".into());
        assert_eq!(
            allocate_reviewer(&inputs).unwrap().candidate.provider,
            "claude"
        );
        assert!(allocate(&policy, "codex", "reviewer", None, "write", None, &inputs).is_err());
    }
    #[test]
    fn schema_two_remains_strict_and_snapshots_separate_model_identities() {
        let policy = Policy::bundled().unwrap();
        let original = serde_json::to_value(&policy).unwrap();
        for path in ["policy", "candidate", "role", "schema", "id", "effort"] {
            let mut changed = original.clone();
            match path {
                "policy" => changed["execution_profile"] = "composite".into(),
                "candidate" => changed["tiers"]["routine"][0]["served_model"] = "other".into(),
                "role" => changed["roles"]["worker"]["risk"] = "low".into(),
                // Schema 3 is opt-in only through ids on every tier entry.
                "schema" => changed["schema"] = 3.into(),
                "id" => changed["tiers"]["routine"][0]["id"] = "routine-0".into(),
                _ => changed["tiers"]["routine"][0]["effort"] = "native-fixed".into(),
            }
            assert!(
                Policy::parse(&serde_json::to_vec(&changed).unwrap()).is_err(),
                "{path}"
            );
        }
        let mut inputs = claude_inputs();
        inputs.provider_evidence.insert(
            "claude".into(),
            ProviderEvidence::from_catalog_row(&json!({
                "catalog_probe":"failed", "catalog_age_seconds":86401,
                "snapshot_age_seconds":172801, "effort_values":["low","medium","high"]
            }))
            .unwrap(),
        );
        let route = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
        let snapshot = route.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.policy_schema, Some(2));
        assert_eq!(snapshot.configured.as_ref().unwrap().model, "sonnet");
        assert_eq!(snapshot.resolved.model, "sonnet");
        assert_eq!(snapshot.requested_model, None);
        assert_eq!(snapshot.served_model, None);
        assert_eq!(snapshot.served_effort, None);
        assert_eq!(snapshot.capabilities.effort_support, EffortSupport::Unknown);
        assert_eq!(snapshot.catalog.reported_probe.as_deref(), Some("failed"));
        assert_eq!(snapshot.catalog.catalog_age_seconds, Some(86401));
        assert_eq!(snapshot.capabilities.probe_age_seconds, Some(172801));
        assert_eq!(snapshot.catalog.resolved_present, Some(false));
        assert_eq!(snapshot.model_family.as_deref(), Some("anthropic"));
        assert_eq!(snapshot.family_evidence, "identifier_derived_unverified");
        assert_eq!(snapshot.execution_profile, None);
        assert_eq!(snapshot.selected_account, None);
        assert_eq!(snapshot.served_account, None);
        assert_eq!(snapshot.catalog.account_alias, None);
        assert_eq!(snapshot.capabilities.endpoint, None);
        assert_eq!(
            snapshot.capabilities.freshness,
            CapabilityFreshness::Unknown
        );
        // Full-id Claude routes still upgrade against the catalog and preserve stored snapshot bytes.
        let mut pinned_policy = policy.clone();
        pinned_policy.tiers.get_mut("routine").unwrap()[1].model = "claude-sonnet-5-5".into();
        let full_route = allocate(
            &pinned_policy,
            "codex",
            "worker",
            None,
            "read",
            None,
            &inputs,
        )
        .unwrap();
        let full_snapshot = full_route.snapshot.as_ref().unwrap();
        assert_eq!(
            full_snapshot.configured.as_ref().unwrap().model,
            "claude-sonnet-5-5"
        );
        assert_eq!(full_snapshot.resolved.model, "claude-sonnet-5-6");
        assert_eq!(full_snapshot.catalog.resolved_present, Some(true));
        let saved = serde_json::to_value(snapshot).unwrap();
        let old_digest = route.snapshot_sha256().unwrap();
        inputs.requested_model = Some("claude-sonnet-5-5".into());
        inputs.requested_effort = Some("low".into());
        let pinned = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
        let pin = pinned.snapshot.unwrap();
        assert_eq!(pin.configured.unwrap().effort, "medium");
        assert_eq!(pin.requested_effort.as_deref(), Some("low"));
        assert_eq!(pin.requested_model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(pin.resolved.model, "claude-sonnet-5-5");
        assert_eq!(pin.catalog.resolved_present, Some(false));
        assert_eq!(pin.served_model, None);
        let mut rolled_back = policy.clone();
        rolled_back.tiers.get_mut("routine").unwrap()[0].model = "gpt-6.2-terra".into();
        inputs.catalogs.clear();
        inputs.provider_evidence.clear();
        assert_eq!(
            serde_json::to_value(route.snapshot.as_ref().unwrap()).unwrap(),
            saved
        );
        assert_eq!(route.snapshot_sha256().unwrap(), old_digest);
        assert_ne!(
            route.snapshot.as_ref().unwrap().policy_sha256,
            allocate(&rolled_back, "codex", "worker", None, "read", None, &inputs)
                .unwrap()
                .snapshot
                .unwrap()
                .policy_sha256
        );
        let mut loaded: Route =
            serde_json::from_value(serde_json::to_value(&full_route).unwrap()).unwrap();
        loaded.freeze_snapshot().unwrap();
        assert_eq!(loaded.snapshot, full_route.snapshot);
        // Captured from 30c1a329's existing canonical fixture, with its read
        // time pinned to 1000. New unknown fields must preserve stored bytes.
        let previous = concat!(
            r#"{"account_pinned":false,"binding_sha256":"20d176ca3ee026bf1be0066d8089a53265b12d33556454b3a88640491c2c201d","capabilities":{"account_alias":null,"effort_mechanism":null,"effort_support":"unknown","endpoint":null,"exact_model_efforts":null,"harness_version":null,"probe_age_seconds":172801,"provider_reported_efforts":["low","medium","high"],"source":"oms-models"},"catalog":{"account_alias":null,"catalog_age_seconds":86401,"count":1,"endpoint":null,"models_sha256":"10c29b6cd22cedfd053a31874f4994ec5a5bcaeb2c0bde084f95a66dc86ca77d","read_at":1000,"reported_probe":"failed","resolved_present":true,"source":"oms-models"},"configured":{"access":null,"effort":"medium","model":"claude-sonnet-5-5","provider":"claude","public_only":false},"execution_profile":null,"family_evidence":"identifier_derived_unverified","model_family":"anthropic","policy_schema":2,"policy_sha256":"667f37d3f54583628e818455a224c0acdbfc39d2a9e75a51e035f0eb3c94c601","requested_account":null,"requested_effort":null,"requested_model":null,"resolved":{"access":null,"effort":"medium","model":"claude-sonnet-5-6","provider":"claude","public_only":false},"schema":1,"selected_account":null,"served_account":null,"served_effort":null,"served_model":null,"served_source":null}"#,
            "\n"
        );
        loaded.snapshot = Some(serde_json::from_str(previous).unwrap());
        loaded.freeze_snapshot().unwrap();
        assert_eq!(
            crate::value::encoded(
                &serde_json::to_value(loaded.snapshot.as_ref().unwrap()).unwrap()
            )
            .unwrap(),
            previous.as_bytes()
        );
        assert_eq!(
            loaded.snapshot_sha256().unwrap().as_deref(),
            Some("b4330450d6991f266119c046a5969aed883a06e5bd1ff495e7a9f7b601738e48")
        );
    }
    /// Bundled policy migrated to schema 3 with `<tier>-<index>` entry ids.
    fn schema_three() -> Value {
        let mut value = serde_json::to_value(Policy::bundled().unwrap()).unwrap();
        value["schema"] = 3.into();
        for (tier, routes) in value["tiers"].as_object_mut().unwrap() {
            for (index, route) in routes.as_array_mut().unwrap().iter_mut().enumerate() {
                route["id"] = format!("{tier}-{index}").into();
            }
        }
        value
    }
    fn parsed(value: &Value) -> Result<Policy> {
        Policy::parse(&serde_json::to_vec(value).unwrap())
    }
    fn fresh_weekly(used: u8) -> Value {
        let now = crate::timestamp();
        json!({"weekly_used":used,"observed_at":now - 10,"weekly_resets_at":now + 1000,"source":"HUD"})
    }
    #[test]
    fn schema_three_declares_distinct_tuples_with_stable_identity() {
        let legacy = Policy::bundled().unwrap();
        let base = schema_three();
        let policy = parsed(&base).unwrap();
        let inputs = claude_inputs();
        let old = allocate(&legacy, "codex", "worker", None, "read", None, &inputs).unwrap();
        let new = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
        assert_eq!(new.candidate, old.candidate);
        assert_eq!(new.tuple_sha256().unwrap(), old.tuple_sha256().unwrap());
        let (old_snapshot, snapshot) = (old.snapshot.unwrap(), new.snapshot.clone().unwrap());
        assert_eq!(snapshot.binding_sha256, old_snapshot.binding_sha256);
        assert_eq!(old_snapshot.candidate, None);
        assert_eq!(snapshot.policy_schema, Some(3));
        assert_eq!(
            snapshot.configured.as_ref().unwrap().id.as_deref(),
            Some("routine-1")
        );
        assert_eq!(snapshot.resolved.id, None);
        assert_eq!(
            snapshot.candidate,
            Some(CandidateIdentity {
                tier: "routine".into(),
                index: 1,
                tuple_sha256: new.tuple_sha256().unwrap(),
            })
        );
        assert!(serde_json::to_value(&new).unwrap().get("id").is_none());
        // An id labels an entry; renaming it changes provenance, not the route.
        let mut renamed = base.clone();
        renamed["tiers"]["routine"][1]["id"] = "sonnet-medium".into();
        let renamed = allocate(
            &parsed(&renamed).unwrap(),
            "codex",
            "worker",
            None,
            "read",
            None,
            &inputs,
        )
        .unwrap();
        assert_eq!(renamed.candidate, new.candidate);
        let renamed = renamed.snapshot.unwrap();
        assert_eq!(renamed.binding_sha256, snapshot.binding_sha256);
        assert_eq!(renamed.candidate, snapshot.candidate);
        assert_eq!(
            renamed.configured.unwrap().id.as_deref(),
            Some("sonnet-medium")
        );

        let mut distinct = base.clone();
        let routine = distinct["tiers"]["routine"].as_array_mut().unwrap();
        routine
            .push(json!({"id":"sonnet-high","provider":"claude","model":"sonnet","effort":"high"}));
        routine
            .push(json!({"id":"opus-medium","provider":"claude","model":"opus","effort":"medium"}));
        routine.push(json!({"id":"terra-read","provider":"codex","model":"gpt-6.1-terra","effort":"medium","access":"read"}));
        parsed(&distinct).unwrap();
        type Change = fn(&mut Value);
        let cases: [(&str, Change); 9] = [
            ("missing id", |v| {
                v["tiers"]["deep"][0].as_object_mut().unwrap().remove("id");
            }),
            ("malformed id", |v| {
                v["tiers"]["deep"][0]["id"] = "Deep 0".into()
            }),
            ("id reused across tiers", |v| {
                v["tiers"]["deep"][0]["id"] = "routine-0".into();
            }),
            ("exact duplicate tuple", |v| {
                let mut copy = v["tiers"]["routine"][1].clone();
                copy["id"] = "copy".into();
                v["tiers"]["routine"].as_array_mut().unwrap().push(copy);
            }),
            ("unset access is write", |v| {
                v["tiers"]["routine"].as_array_mut().unwrap().push(json!({
                    "id":"write","provider":"claude","model":"sonnet","effort":"medium","access":"write"
                }));
            }),
            ("auto is the provider default", |v| {
                let routine = v["tiers"]["routine"].as_array_mut().unwrap();
                routine
                    .push(json!({"id":"auto","provider":"claude","model":"opus","effort":"auto"}));
                routine.push(json!({"id":"default","provider":"claude","model":"opus"}));
            }),
            ("main id", |v| v["main"]["claude"]["id"] = "main".into()),
            ("council id", |v| {
                v["council"]["extra"][0]["id"] = "extra".into()
            }),
            ("writable antigravity", |v| {
                v["tiers"]["deep"].as_array_mut().unwrap().push(json!({
                    "id":"neon","provider":"antigravity","model":"gemini-4-neon","effort":"high"
                }));
            }),
        ];
        for (label, change) in cases {
            let mut changed = base.clone();
            change(&mut changed);
            assert!(parsed(&changed).is_err(), "{label}");
        }
    }
    #[test]
    fn schema_three_ranks_shared_quota_once_and_keeps_entry_provenance() {
        let mut value = schema_three();
        value["tiers"]["routine"] = json!([
            {"id":"sonnet-medium","provider":"claude","model":"sonnet","effort":"medium"},
            {"id":"sonnet-high","provider":"claude","model":"sonnet","effort":"high"},
        ]);
        let mut inputs = claude_inputs();
        inputs.status = json!({"claude": fresh_weekly(95)});
        // Two tuples of one provider are no alternative to its own weekly cap.
        let mut trace = AllocationEvidence::default();
        let (route, _) = allocate_preview(
            &parsed(&value).unwrap(),
            "codex",
            "worker",
            "read",
            &inputs,
            &mut trace,
        )
        .unwrap();
        let snapshot = route.snapshot.unwrap();
        assert_eq!(
            snapshot.configured.unwrap().id.as_deref(),
            Some("sonnet-medium")
        );
        assert_eq!(trace.native_order, Some("policy_order"));
        assert_eq!(trace.candidates[1].rank, Some(2));

        // Distinct declarations resolving to one actual tuple rank once.
        value["tiers"]["routine"] = json!([
            {"id":"sonnet-5-5","provider":"claude","model":"claude-sonnet-5-5","effort":"medium"},
            {"id":"sonnet-5-6","provider":"claude","model":"claude-sonnet-5-6","effort":"medium"},
        ]);
        allocate_preview(
            &parsed(&value).unwrap(),
            "codex",
            "worker",
            "read",
            &inputs,
            &mut trace,
        )
        .unwrap();
        assert_eq!(
            trace.candidates[0].candidate_id.as_deref(),
            Some("sonnet-5-5")
        );
        assert_eq!(trace.candidates[0].rank, Some(1));
        assert_eq!(
            trace.candidates[1].excluded_by,
            Some("duplicate_resolved_tuple")
        );
        // Declaration-only filters and `auto` versus the provider default do
        // not make a second actual tuple.
        let mut public = claude_inputs();
        public.public_repository = true;
        public.installed = Some(["claude".into(), "codex".into()].into());
        public
            .catalogs
            .insert("codex".into(), vec!["gpt-6.1-terra".into()]);
        let routine = value["tiers"]["routine"].clone();
        for pair in [
            json!([
                {"id":"terra","provider":"codex","model":"gpt-6.1-terra","effort":"medium"},
                {"id":"terra-read","provider":"codex","model":"gpt-6.1-terra","effort":"medium","access":"read"},
            ]),
            json!([
                {"id":"sonnet","provider":"claude","model":"sonnet","effort":"medium"},
                {"id":"sonnet-public","provider":"claude","model":"sonnet","effort":"medium","public_only":true},
            ]),
            json!([
                {"id":"sonnet-auto","provider":"claude","model":"claude-sonnet-5-5","effort":"auto"},
                {"id":"sonnet-default","provider":"claude","model":"claude-sonnet-5-6"},
            ]),
        ] {
            value["tiers"]["routine"] = pair.clone();
            let (route, _) = allocate_preview(
                &parsed(&value).unwrap(),
                "claude",
                "worker",
                "read",
                &public,
                &mut trace,
            )
            .unwrap();
            assert_eq!(trace.candidates[0].rank, Some(1), "{pair}");
            assert_eq!(
                trace.candidates[1].excluded_by,
                Some("duplicate_resolved_tuple"),
                "{pair}"
            );
            let mut default = route.clone();
            default.candidate.effort =
                native_model::normalized_effort(&route.candidate.effort).into();
            assert_eq!(
                default.tuple_sha256().unwrap(),
                route.tuple_sha256().unwrap(),
                "{pair}"
            );
        }
        value["tiers"]["routine"] = routine;
        // A model pin under a preferred provider refuses only when every entry
        // of that provider is incompatible, whatever their declaration order.
        let neon_evidence = ProviderEvidence::from_catalog_row(&json!({
            "model_effort_scales": {"gemini-4-neon": ["high"]},
            "selectors": {"gemini-4-neon": {"high": "gemini-4-neon-high"}}
        }))
        .unwrap();
        let pinned = RoutingInputs {
            installed: Some(["antigravity".into()].into()),
            provider_evidence: BTreeMap::from([("antigravity".into(), neon_evidence)]),
            preferred: Some("antigravity".into()),
            requested_model: Some("gemini-4-neon".into()),
            ..Default::default()
        };
        let entries = [
            json!({"id":"carbon-max","provider":"antigravity","model":"gemini-4-carbon","effort":"max","access":"read"}),
            json!({"id":"neon-high","provider":"antigravity","model":"gemini-4-neon","effort":"high","access":"read"}),
        ];
        for order in [[0, 1], [1, 0]] {
            value["tiers"]["deep"] = json!([
                entries[order[0]],
                entries[order[1]],
                {"id":"sol","provider":"codex","model":"gpt-6.1-sol","effort":"high"},
            ]);
            let (route, _) = allocate_ranked(
                &parsed(&value).unwrap(),
                "codex",
                "worker",
                Some("deep"),
                "read",
                None,
                &pinned,
                Some(&mut trace),
            )
            .unwrap();
            assert_eq!(route.candidate.model, "gemini-4-neon-high");
            assert_eq!(
                route.snapshot.unwrap().configured.unwrap().id.as_deref(),
                Some("neon-high")
            );
            assert_eq!(
                trace.candidates[order.iter().position(|&v| v == 0).unwrap()].excluded_by,
                Some("requested_model_incompatible")
            );
        }
        value["tiers"]["deep"] = json!([entries[0]]);
        assert_eq!(
            allocate(
                &parsed(&value).unwrap(),
                "codex",
                "worker",
                Some("deep"),
                "read",
                None,
                &pinned,
            )
            .unwrap_err()
            .message,
            "Antigravity Neon/Hydrogen does not support the requested effort"
        );

        // Every Antigravity tuple follows known weekly use, not only the first.
        value["tiers"]["deep"] = json!([
            {"id":"carbon","provider":"antigravity","model":"gemini-4-carbon","effort":"high","access":"read"},
            {"id":"neon","provider":"antigravity","model":"gemini-4-neon","effort":"high","access":"read"},
            {"id":"opus","provider":"claude","model":"opus","effort":"high"},
            {"id":"sol","provider":"codex","model":"gpt-6.1-sol","effort":"high"},
        ]);
        let policy = parsed(&value).unwrap();
        let agy_evidence = ProviderEvidence::from_catalog_row(&json!({
            "model_effort_scales": {"gemini-4-carbon": ["high"], "gemini-4-neon": ["high"]},
            "selectors": {
                "gemini-4-carbon": {"high": "gemini-4-carbon-high"},
                "gemini-4-neon": {"high": "gemini-4-neon-high"}
            }
        }))
        .unwrap();
        let mut inputs = RoutingInputs {
            installed: Some(["claude".into(), "codex".into(), "antigravity".into()].into()),
            catalogs: BTreeMap::from([
                (
                    "claude".into(),
                    vec!["claude-opus-5-5".into(), "claude-sonnet-5-6".into()],
                ),
                ("codex".into(), vec!["gpt-6.1-sol".into()]),
                (
                    "antigravity".into(),
                    vec!["gemini-4-carbon-high".into(), "gemini-4-neon-high".into()],
                ),
            ]),
            provider_evidence: BTreeMap::from([("antigravity".into(), agy_evidence)]),
            status: json!({"claude": fresh_weekly(40), "codex": fresh_weekly(10)}),
            ..Default::default()
        };
        let (route, _) =
            allocate_preview(&policy, "codex", "architect", "read", &inputs, &mut trace).unwrap();
        assert_eq!(route.candidate.provider, "codex");
        assert_eq!(
            trace.candidates.iter().map(|v| v.rank).collect::<Vec<_>>(),
            [Some(3), Some(4), Some(2), Some(1)]
        );
        assert_eq!(trace.native_order, Some("weekly_used"));
        assert_eq!(
            trace.order_adjustments,
            ["antigravity_after_known_weekly_use"]
        );
        let snapshot = route.snapshot.as_ref().unwrap();
        assert_eq!(
            snapshot
                .candidate
                .as_ref()
                .map(|v| (v.tier.as_str(), v.index)),
            Some(("deep", 3))
        );

        // Snapshots bind the entry identity to the final route.
        let mut tampered = route.clone();
        tampered.snapshot.as_mut().unwrap().candidate = None;
        assert!(tampered.freeze_snapshot().is_err());
        for strip_configured in [false, true] {
            let mut tampered = route.clone();
            let stripped = tampered.snapshot.as_mut().unwrap();
            stripped.candidate = None;
            if strip_configured {
                stripped.configured = None;
            } else {
                stripped.configured.as_mut().unwrap().id = None;
            }
            assert_eq!(
                tampered.freeze_snapshot().unwrap_err().message,
                "schema 3 snapshots require candidate identity"
            );
        }
        let mut tampered = route.clone();
        tampered
            .snapshot
            .as_mut()
            .unwrap()
            .candidate
            .as_mut()
            .unwrap()
            .tuple_sha256 = "0".repeat(64);
        assert!(tampered.freeze_snapshot().is_err());
        let mut tampered = route.clone();
        tampered.candidate.id = Some("sol".into());
        assert!(tampered.freeze_snapshot().is_err());
        let mut legacy = allocate(
            &Policy::bundled().unwrap(),
            "codex",
            "architect",
            None,
            "read",
            None,
            &inputs,
        )
        .unwrap();
        legacy.snapshot.as_mut().unwrap().candidate = snapshot.candidate.clone();
        assert!(legacy.freeze_snapshot().is_err());

        // The routine reviewer path appends deep Antigravity entries and keeps
        // their own tier and position through filtering and ranking.
        inputs.status["antigravity"] =
            json!({"daily_cap": {"gemini-4-carbon": &crate::now()[..10]}});
        let (route, _) = allocate_ranked(
            &policy,
            "codex",
            "reviewer",
            Some("routine"),
            "read",
            None,
            &inputs,
            Some(&mut trace),
        )
        .unwrap();
        assert_eq!(
            trace
                .candidates
                .iter()
                .map(|v| (v.candidate_id.as_deref().unwrap(), v.excluded_by, v.rank))
                .collect::<Vec<_>>(),
            [
                ("sonnet-5-5", None, Some(2)),
                ("sonnet-5-6", Some("duplicate_resolved_tuple"), None),
                ("carbon", Some("model_daily_cap"), None),
                ("neon", None, Some(1)),
            ]
        );
        let snapshot = route.snapshot.unwrap();
        assert_eq!(route.candidate.model, "gemini-4-neon-high");
        assert_eq!(snapshot.configured.unwrap().id.as_deref(), Some("neon"));
        assert_eq!(
            snapshot.candidate.map(|v| (v.tier, v.index)),
            Some(("deep".into(), 1))
        );
    }
    /// Catalog evidence read one minute before `now`, ten minutes old then.
    fn enum_evidence(now: u64, row: Value) -> ProviderEvidence {
        let mut evidence = ProviderEvidence::from_catalog_row(&row).unwrap();
        evidence.read_at = Some(now - 60);
        evidence.catalog_age_seconds.get_or_insert(600);
        evidence
    }
    fn enum_inputs(now: u64) -> RoutingInputs {
        RoutingInputs {
            installed: Some(["claude".into(), "codex".into(), "antigravity".into()].into()),
            catalogs: BTreeMap::from([
                (
                    "claude".into(),
                    vec!["claude-sonnet-5-6".into(), "claude-opus-5-5".into()],
                ),
                ("codex".into(), vec!["gpt-6.1-terra".into()]),
            ]),
            provider_evidence: BTreeMap::from([
                (
                    "claude".into(),
                    enum_evidence(
                        now,
                        json!({"model_effort_scales":{
                            "claude-sonnet-5-6":["low","medium","high"],
                            "claude-opus-5-5":["medium","high"]
                        }}),
                    ),
                ),
                (
                    "codex".into(),
                    enum_evidence(
                        now,
                        json!({"model_effort_scales":{"gpt-6.1-terra":["medium"]}}),
                    ),
                ),
            ]),
            ..Default::default()
        }
    }
    fn enum_request(role: &str, now: u64) -> EnumerationRequest {
        let mut request = EnumerationRequest::new("codex", role, "read", now);
        request.data_destinations =
            Some(["claude", "codex", "antigravity"].map(String::from).into());
        request
    }
    fn enum_policy(tier: &str, entries: Value) -> Policy {
        let mut value = schema_three();
        value["tiers"][tier] = entries;
        parsed(&value).unwrap()
    }
    fn enum_rows(
        result: &TupleEnumeration,
    ) -> Vec<(&str, TupleStatus, Option<&str>, Option<usize>)> {
        result
            .tuples
            .iter()
            .map(|v| (v.entry_id.as_str(), v.status, v.reason, v.rank))
            .collect()
    }
    fn enum_routine() -> Value {
        json!([
            {"id":"sonnet-medium","provider":"claude","model":"claude-sonnet-5-6","effort":"medium"},
            {"id":"sonnet-high","provider":"claude","model":"claude-sonnet-5-6","effort":"high"},
            {"id":"opus-medium","provider":"claude","model":"claude-opus-5-5","effort":"medium"},
            {"id":"terra","provider":"codex","model":"gpt-6.1-terra","effort":"medium"},
        ])
    }
    #[test]
    fn phase2_profile_is_explicit_and_restricts_agy_candidates() {
        assert_eq!(Policy::bundled().unwrap().schema, 2);
        let mut value = schema_three();
        value["profile"] = "phase2".into();
        value["tiers"]["routine"] = json!([
            {"id":"h","provider":"antigravity","model":"gemini-4-hydrogen","effort":"high","access":"read"},
            {"id":"n","provider":"antigravity","model":"gemini-4-neon","effort":"high","access":"read"},
            {"id":"c","provider":"antigravity","model":"gemini-4-carbon","effort":"high","access":"read"}
        ]);
        let policy = parsed(&value).unwrap();
        let rows = enumerate_tuples(
            &policy,
            &enum_request("worker", crate::timestamp()),
            &RoutingInputs::default(),
        )
        .unwrap();
        assert_eq!(
            rows.tuples
                .iter()
                .map(|row| row.entry_id.as_str())
                .collect::<Vec<_>>(),
            ["h", "n", "c"]
        );
        // The first AGY tuple binds its exact selector and the fixed provider
        // default account: AGY has no account registry, so none is launched.
        let now = crate::timestamp();
        let inputs = RoutingInputs {
            installed: Some(["antigravity".into()].into()),
            catalogs: BTreeMap::from([(
                "antigravity".into(),
                vec!["gemini-4-hydrogen-high".into(), "gemini-4-neon-high".into()],
            )]),
            provider_evidence: BTreeMap::from([(
                "antigravity".into(),
                enum_evidence(
                    now,
                    json!({"selectors":{"gemini-4-hydrogen":{"high":"gemini-4-hydrogen-high"}},
                        "model_effort_scales":{"gemini-4-hydrogen":["high"]}}),
                ),
            )]),
            ..Default::default()
        };
        let request = enum_request("worker", now);
        let rows = enumerate_tuples(&policy, &request, &inputs).unwrap();
        let row = rows.recommended().unwrap();
        let (route, strict) =
            bind_strict_tuple(&policy, &rows.policy_sha256, &request, &inputs, row, None).unwrap();
        assert_eq!(
            (
                row.entry_id.as_str(),
                route.candidate.model.as_str(),
                route.candidate.effort.as_str(),
                route.account.as_deref(),
                route.account_pinned,
                strict.resolved.account.as_str(),
                strict.resolved.effort.as_deref(),
            ),
            (
                "h",
                "gemini-4-hydrogen-high",
                "high",
                None,
                false,
                enumerate::PROVIDER_DEFAULT_ACCOUNT,
                Some("high")
            )
        );
        assert_eq!(
            Some(route.tuple_sha256().unwrap()),
            row.tuple_sha256.clone()
        );
        // Peer recomputes this digest from the launch it is about to run.
        let peer_digest = |route: &Route| {
            oms_command_peer::providers::bound_tuple_sha256(
                &route.candidate.provider,
                &route.candidate.model,
                &route.candidate.effort,
                &route.access,
                route.account.as_deref(),
            )
        };
        assert_eq!(peer_digest(&route), route.tuple_sha256().unwrap());
        // The fixed default is the only AGY account; any other pin binds none.
        let mut pinned = request.clone();
        pinned.pins.account = Some("work".into());
        assert!(
            bind_strict_tuple(&policy, &rows.policy_sha256, &pinned, &inputs, row, None).is_err()
        );
        let mut wrong_order = value.clone();
        wrong_order["tiers"]["routine"]
            .as_array_mut()
            .unwrap()
            .swap(0, 2);
        assert!(parsed(&wrong_order).is_err());
        for model in [
            "gemini-4-argon",
            "gemini-4-other",
            "gemini-pro-orchestrator-argon",
        ] {
            let mut rejected = value.clone();
            rejected["tiers"]["routine"][0]["model"] = model.into();
            assert!(parsed(&rejected).is_err(), "{model}");
        }
        value["schema"] = 2.into();
        assert!(parsed(&value).is_err());
    }
    #[test]
    fn phase2_profile_enumerates_pins_and_binds_registered_accounts() {
        let now = crate::timestamp();
        let mut value = schema_three();
        value["profile"] = "phase2".into();
        value["tiers"]["routine"] = enum_routine();
        let policy = parsed(&value).unwrap();
        let mut inputs = enum_inputs(now);
        inputs.accounts = Some(Accounts {
            providers: BTreeMap::from([(
                "claude".into(),
                ProviderAccounts {
                    policy: "ordered".into(),
                    accounts: ["alpha", "beta"]
                        .map(|id| Account {
                            id: id.into(),
                            home: PathBuf::from("/nonexistent"),
                        })
                        .into(),
                },
            )]),
        });
        let mut request = enum_request("worker", now);
        let rows = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert_eq!(rows.tuples.len(), 7);
        assert_eq!(
            rows.tuples
                .iter()
                .filter(|row| row.provider == "claude")
                .count(),
            6
        );
        request.pins = TuplePins {
            provider: Some("claude".into()),
            model: Some("claude-opus-5-5".into()),
            effort: Some("medium".into()),
            account: Some("beta".into()),
        };
        let rows = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert_eq!(rows.tuples.len(), 1);
        assert_eq!(rows.tuples[0].entry_id, "opus-medium");
        let bound =
            resolve_strict_route(&policy, &request, &inputs, "opus-medium", "beta").unwrap();
        let frozen = serde_json::to_vec(&bound).unwrap();
        assert_eq!(
            serde_json::from_slice::<StrictRoute>(&frozen).unwrap(),
            bound
        );
        assert!(resolve_strict_route(&policy, &request, &inputs, "opus-medium", "alpha").is_err());
        // Binding re-resolves the enumerated row, pins its account and
        // replays to the same frozen snapshot; nothing else is accepted.
        let row = rows.tuples[0].clone();
        let bind = |policy: &Policy, digest: &str, row: &TupleRow| {
            bind_strict_tuple(policy, digest, &request, &inputs, row, None)
        };
        let (route, strict) = bind(&policy, &rows.policy_sha256, &row).unwrap();
        assert_eq!(strict, bound);
        assert_eq!(
            oms_command_peer::providers::bound_tuple_sha256(
                "claude",
                &route.candidate.model,
                &route.candidate.effort,
                "read",
                Some("beta"),
            ),
            route.tuple_sha256().unwrap()
        );
        assert_eq!(
            (
                route.candidate.model.as_str(),
                route.candidate.effort.as_str(),
                route.account.as_deref(),
                route.account_pinned,
                route.purpose.as_str(),
            ),
            ("claude-opus-5-5", "medium", Some("beta"), true, "explain")
        );
        let snapshot = route.snapshot.as_ref().unwrap();
        assert_eq!(
            snapshot.configured.as_ref().unwrap().id.as_deref(),
            Some("opus-medium")
        );
        assert_eq!(
            Some(&snapshot.candidate.as_ref().unwrap().tuple_sha256),
            row.tuple_sha256.as_ref()
        );
        assert_eq!(snapshot.policy_sha256.as_ref(), Some(&rows.policy_sha256));
        let replayed = bind(&policy, &rows.policy_sha256, &row).unwrap().0;
        assert_eq!(
            replayed.snapshot_sha256().unwrap(),
            route.snapshot_sha256().unwrap()
        );
        let mut other = value.clone();
        other["tie_band"]["gap"] = 7.into();
        let other = parsed(&other).unwrap();
        assert!(bind(&other, &rows.policy_sha256, &row).is_err());
        // An old row stays refused under a changed policy even when the
        // caller supplies the new digest and the tuple itself still matches.
        let fresh = enumerate_tuples(&other, &request, &inputs).unwrap();
        assert_eq!(fresh.tuples[0].tuple_sha256, row.tuple_sha256);
        assert!(bind(&other, &fresh.policy_sha256, &fresh.tuples[0]).is_ok());
        assert!(bind(&other, &fresh.policy_sha256, &row).is_err());
        // A row for another account never replaces the caller's pin.
        let mut pinned = request.clone();
        pinned.pins.account = Some("alpha".into());
        assert_eq!(
            bind_strict_tuple(&policy, &rows.policy_sha256, &pinned, &inputs, &row, None)
                .unwrap_err()
                .message,
            "strict tuple account differs from the pinned account"
        );
        assert!(bind(&policy, &"0".repeat(64), &row).is_err());
        for forge in [
            |r: &mut TupleRow| r.account = Some("alpha".into()),
            |r: &mut TupleRow| r.account = None,
            |r: &mut TupleRow| r.tuple_sha256 = Some("0".repeat(64)),
            |r: &mut TupleRow| r.index += 1,
            |r: &mut TupleRow| r.entry_id = "sonnet-medium".into(),
        ] {
            let mut forged = row.clone();
            forge(&mut forged);
            assert!(bind(&policy, &rows.policy_sha256, &forged).is_err());
        }
        // A write tuple binds through the bound-writer resolution.
        let mut write = request.clone();
        write.access = "write".into();
        let written = enumerate_tuples(&policy, &write, &inputs).unwrap();
        let bind_write = |purpose| {
            bind_strict_tuple(
                &policy,
                &written.policy_sha256,
                &write,
                &inputs,
                &written.tuples[0],
                purpose,
            )
        };
        let (route, strict) = bind_write(None).unwrap();
        assert_eq!(
            (
                route.access.as_str(),
                route.purpose.as_str(),
                strict.resolved.access.as_str(),
                route.account.as_deref(),
            ),
            ("write", "implement", "write", Some("beta"))
        );
        assert_eq!(
            Some(
                &route
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .candidate
                    .as_ref()
                    .unwrap()
                    .tuple_sha256
            ),
            written.tuples[0].tuple_sha256.as_ref()
        );
        assert_ne!(written.tuples[0].tuple_sha256, row.tuple_sha256);
        assert!(bind_write(Some("explain")).is_err());
        let mut write_pinned = write.clone();
        write_pinned.pins.account = Some("alpha".into());
        assert!(
            bind_strict_tuple(
                &policy,
                &written.policy_sha256,
                &write_pinned,
                &inputs,
                &written.tuples[0],
                None,
            )
            .is_err()
        );
        inputs
            .provider_evidence
            .get_mut("claude")
            .unwrap()
            .capability_evidence = Some(
            CapabilityEvidence::parse(&json!({
                "schema":1,"source":"fixture","account_alias":"alpha",
                "observed_at":now - 60,"expires_at":now + 60
            }))
            .unwrap(),
        );
        let scoped = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert_eq!(
            scoped.tuples[0].reason,
            Some("capability_account_scope_mismatch")
        );
        assert!(resolve_strict_route(&policy, &request, &inputs, "opus-medium", "beta").is_err());
        assert!(allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());
    }
    #[test]
    fn agy_policy_rejects_excluded_models() {
        assert!(Policy::bundled().is_ok());
        for model in ["gemini-4-argon", "gemini-pro-orchestrator-argon"] {
            let mut tier = schema_three();
            tier["tiers"]["routine"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "id":"excluded","provider":"antigravity","model":model,"access":"read"
                }));
            assert!(parsed(&tier).is_err(), "tier {model}");
            let mut council = schema_three();
            council["council"]["extra"] =
                json!([{"provider":"antigravity","model":model,"access":"read"}]);
            assert!(parsed(&council).is_err(), "council {model}");
        }
    }
    #[test]
    fn agy_catalog_refuses_excluded_models() {
        for model in ["gemini-4-argon-high", "gemini-pro-orchestrator-argon"] {
            assert!(
                routable_route_model("antigravity", "gemini-4-carbon", &[model.into()]).is_err(),
                "{model}"
            );
            assert!(
                routable_route_model("antigravity", model, &[model.into()]).is_err(),
                "{model}"
            );
        }
    }
    #[test]
    fn strict_selector_rejects_inconsistent_and_excluded_routes() {
        let now = crate::timestamp();
        let mut inputs = enum_inputs(now);
        let candidate = |model: &str, effort: &str| Candidate {
            provider: "antigravity".into(),
            model: model.into(),
            effort: effort.into(),
            public_only: false,
            access: Some("read".into()),
            id: Some("test".into()),
        };
        inputs.provider_evidence.insert(
            "antigravity".into(),
            enum_evidence(
                now,
                json!({"selectors":{"gemini-4-carbon":{"high":"gemini-4-carbon-low"}}}),
            ),
        );
        assert!(enumerate::exact_selector(&candidate("gemini-4-carbon", "high"), &inputs).is_err());
        for model in ["gemini-4-neon-max", "gemini-4-hydrogen-ultra"] {
            assert!(
                enumerate::exact_selector(&candidate(model, ""), &inputs).is_err(),
                "{model}"
            );
            assert!(valid_route(&candidate(model, "")).is_err(), "{model}");
        }
        assert!(
            enumerate::exact_selector(&candidate("gemini-4-argon-high", "high"), &inputs).is_err()
        );
        assert!(
            enumerate::exact_selector(&candidate("gemini-pro-orchestrator-argon", ""), &inputs)
                .is_err()
        );
        assert!(
            enumerate::exact_selector(&candidate("gemini-pro-orchestrator", "high"), &inputs)
                .is_err()
        );
        assert_eq!(
            declared_tuple(&candidate("Gemini-Pro-Orchestrator", "")),
            declared_tuple(&candidate("gemini-pro-orchestrator", ""))
        );
    }
    #[test]
    fn strict_route_is_read_only_bound_and_compares_physical_identity() {
        let now = crate::timestamp();
        let policy = enum_policy("routine", enum_routine());
        let mut inputs = enum_inputs(now);
        inputs.accounts = Some(Accounts {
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
        });
        let mut request = enum_request("worker", now);
        request.pins.model = Some("claude-opus-5-5".into());
        let strict =
            resolve_strict_route(&policy, &request, &inputs, "opus-medium", "seat").unwrap();
        let mut later = request.clone();
        later.now += 1;
        let later_strict =
            resolve_strict_route(&policy, &later, &inputs, "opus-medium", "seat").unwrap();
        assert_eq!(strict.evidence_sha256, later_strict.evidence_sha256);
        assert_eq!(strict.observed_at, now);
        assert_eq!(later_strict.observed_at, now + 1);
        assert_eq!(strict.configured.model, "claude-opus-5-5");
        assert_eq!(strict.requested.model.as_deref(), Some("claude-opus-5-5"));
        assert!(strict.served.is_none());
        assert!(strict.matches_physical(&strict.resolved));
        let mut physical = strict.resolved.clone();
        physical.account = "other".into();
        assert!(!strict.matches_physical(&physical));
        physical = strict.resolved.clone();
        physical.model = "claude-sonnet-5-6".into();
        assert!(!strict.matches_physical(&physical));
        assert!(resolve_strict_route(&policy, &request, &inputs, "opus-medium", "other").is_err());
        assert!(resolve_strict_route(&policy, &request, &inputs, "sonnet-medium", "seat").is_err());
        request.access = "write".into();
        assert!(resolve_strict_route(&policy, &request, &inputs, "opus-medium", "seat").is_err());
        let encoded = serde_json::to_vec(&strict).unwrap();
        assert_eq!(
            serde_json::from_slice::<StrictRoute>(&encoded).unwrap(),
            strict
        );
    }
    #[test]
    fn strict_agy_reports_unproved_account_binding() {
        let now = crate::timestamp();
        let policy = enum_policy(
            "routine",
            json!([{"id":"agy","provider":"antigravity","model":"gemini-4-carbon","effort":"high","access":"read"}]),
        );
        let err = resolve_strict_route(
            &policy,
            &enum_request("worker", now),
            &enum_inputs(now),
            "agy",
            "seat",
        )
        .unwrap_err();
        assert!(err.to_string().contains("account_binding_unproved"));
        let mut pinned = enum_request("worker", now);
        pinned.pins.account = Some("seat".into());
        let err =
            resolve_strict_route(&policy, &pinned, &enum_inputs(now), "agy", "seat").unwrap_err();
        assert!(err.to_string().contains("account_binding_unproved"));
    }
    #[test]
    fn strict_agy_effort_is_taken_from_exact_selector() {
        let now = crate::timestamp();
        let policy = enum_policy(
            "routine",
            json!([{"id":"agy","provider":"antigravity","model":"gemini-4-carbon-high","access":"read"}]),
        );
        let mut inputs = enum_inputs(now);
        inputs.accounts = Some(Accounts {
            providers: BTreeMap::from([(
                "antigravity".into(),
                ProviderAccounts {
                    policy: "ordered".into(),
                    accounts: vec![Account {
                        id: "seat".into(),
                        home: PathBuf::from("/nonexistent"),
                    }],
                },
            )]),
        });
        inputs
            .catalogs
            .insert("antigravity".into(), vec!["gemini-4-carbon-high".into()]);
        inputs
            .provider_evidence
            .insert("antigravity".into(), enum_evidence(now, json!({})));
        let strict = resolve_strict_route(
            &policy,
            &enum_request("worker", now),
            &inputs,
            "agy",
            "seat",
        )
        .unwrap();
        assert_eq!(strict.resolved.effort.as_deref(), Some("high"));
        assert!(strict.served.is_none());
    }
    #[test]
    fn strict_shadow_identifies_entry_and_compares_planned_launch() {
        let now = crate::timestamp();
        let policy = enum_policy("routine", enum_routine());
        let mut inputs = enum_inputs(now);
        inputs.accounts = Some(Accounts {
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
        });
        // Identification only: the legacy tuple names one entry or none.
        assert_eq!(
            strict_entry_id(&policy, "worker", "claude", "claude-opus-5-5", "medium").unwrap(),
            "opus-medium"
        );
        for (model, effort) in [("claude-opus-5-5", "high"), ("claude-opus-5-5", "auto")] {
            assert_eq!(
                strict_entry_id(&policy, "worker", "claude", model, effort)
                    .unwrap_err()
                    .to_string(),
                "strict_entry_unmatched"
            );
        }
        let mut twins = enum_routine();
        twins
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"opus-read","provider":"claude",
            "model":"claude-opus-5-5","effort":"medium","access":"read"}));
        let twins = enum_policy("routine", twins);
        assert_eq!(
            strict_entry_id(&twins, "worker", "claude", "claude-opus-5-5", "medium")
                .unwrap_err()
                .to_string(),
            "strict_entry_ambiguous"
        );
        assert!(
            strict_entry_id(
                &Policy::bundled().unwrap(),
                "worker",
                "codex",
                "gpt-6.1-terra",
                "medium"
            )
            .is_err()
        );
        let mut request = enum_request("worker", now);
        assert_eq!(
            shadow_strict_route(
                &policy,
                &request,
                &inputs,
                "claude",
                "claude-opus-5-5",
                "medium"
            )
            .unwrap_err()
            .to_string(),
            "account_unbound_before_launch"
        );
        request.pins.account = Some("seat".into());
        let strict = shadow_strict_route(
            &policy,
            &request,
            &inputs,
            "claude",
            "claude-opus-5-5",
            "medium",
        )
        .unwrap();
        assert_eq!(
            strict,
            resolve_strict_route(&policy, &request, &inputs, "opus-medium", "seat").unwrap()
        );
        let planned = |account: Option<&str>, access: &str| PlannedLaunch {
            provider: "claude".into(),
            model: Some("claude-opus-5-5".into()),
            effort: Some("medium".into()),
            account: account.map(str::to_owned),
            access: access.into(),
        };
        let check = strict.shadow_planned(&planned(Some("seat"), "read"));
        assert_eq!(
            (
                check.status,
                check.observation,
                check.differs.len(),
                check.unknown.len()
            ),
            (ShadowStatus::Match, "planned_launch", 0, 0)
        );
        let check = strict.shadow_planned(&planned(Some("other"), "read"));
        assert_eq!(
            (check.status, check.differs),
            (ShadowStatus::Mismatch, vec!["account"])
        );
        let check = strict.shadow_planned(&planned(None, "read"));
        assert_eq!(
            (check.status, check.unknown),
            (ShadowStatus::Unknown, vec!["account"])
        );
        let check = strict.shadow_planned(&planned(None, "write"));
        assert_eq!(
            (check.status, check.differs, check.unknown),
            (ShadowStatus::Mismatch, vec!["access"], vec!["account"])
        );
        let mut omitted = planned(Some("seat"), "read");
        omitted.model = None;
        omitted.effort = None;
        assert_eq!(
            strict.shadow_planned(&omitted).differs,
            vec!["model", "effort"]
        );
        // Served observation stays distinct from nothing observed.
        let unseen = strict.shadow_served(None);
        assert_eq!(
            (unseen.status, unseen.observation, unseen.unknown),
            (ShadowStatus::Unknown, "not_observed", vec!["served"])
        );
        let served = strict.shadow_served(Some(&strict.resolved));
        assert_eq!(
            (served.status, served.observation),
            (ShadowStatus::Match, "served_receipt")
        );
        let mut drifted = strict.resolved.clone();
        drifted.model = "claude-sonnet-5-6".into();
        let served = strict.shadow_served(Some(&drifted));
        assert_eq!(
            (served.status, served.differs),
            (ShadowStatus::Mismatch, vec!["model"])
        );
        // Antigravity: the selector suffix and the explicit effort argument
        // are both compared; a contradiction is a mismatch, never a match.
        let mut agy = strict.clone();
        agy.resolved = PhysicalRoute {
            provider: "antigravity".into(),
            model: "gemini-4-carbon-high".into(),
            effort: Some("high".into()),
            account: "seat".into(),
            access: "read".into(),
        };
        let agy_launch = |effort: Option<&str>, account: Option<&str>| PlannedLaunch {
            provider: "antigravity".into(),
            model: Some("gemini-4-carbon-high".into()),
            effort: effort.map(str::to_owned),
            account: account.map(str::to_owned),
            access: "read".into(),
        };
        for effort in [None, Some("high")] {
            let check = agy.shadow_planned(&agy_launch(effort, Some("seat")));
            assert_eq!(
                (check.status, check.differs.len()),
                (ShadowStatus::Match, 0)
            );
        }
        for account in [Some("seat"), None] {
            let check = agy.shadow_planned(&agy_launch(Some("low"), account));
            assert_eq!(
                (check.status, check.differs),
                (
                    ShadowStatus::Mismatch,
                    vec!["effort", "effort_contradiction"]
                )
            );
        }
        let mut low = agy.clone();
        low.resolved.effort = Some("low".into());
        assert_eq!(
            low.shadow_planned(&agy_launch(Some("low"), Some("seat")))
                .differs,
            vec!["effort", "effort_contradiction"]
        );
        let evidence = strict
            .shadow_evidence(&planned(Some("seat"), "read"), None)
            .unwrap();
        assert_eq!(evidence["status"], "match");
        assert_eq!(evidence["served"]["observation"], "not_observed");
        assert_eq!(
            serde_json::from_value::<StrictRoute>(evidence["route"].clone()).unwrap(),
            strict
        );
        assert_eq!(shadow_unresolved("x")["status"], "unknown");
    }
    #[test]
    fn strict_shadow_fixed_profile_takes_no_explicit_effort() {
        let policy = enum_policy(
            "routine",
            json!([{"id":"orchestrator","provider":"antigravity","model":"gemini-pro-orchestrator","access":"read"},
                   {"id":"carbon","provider":"antigravity","model":"gemini-4-carbon-high","access":"read"}]),
        );
        assert_eq!(
            strict_entry_id(
                &policy,
                "worker",
                "antigravity",
                "gemini-pro-orchestrator",
                "auto"
            )
            .unwrap(),
            "orchestrator"
        );
        assert!(
            strict_entry_id(
                &policy,
                "worker",
                "antigravity",
                "gemini-pro-orchestrator",
                "high"
            )
            .is_err()
        );
        // A base model plus effort and its exact selector name the same entry.
        for (model, effort) in [("gemini-4-carbon", "high"), ("gemini-4-carbon-high", "")] {
            assert_eq!(
                strict_entry_id(&policy, "worker", "antigravity", model, effort).unwrap(),
                "carbon"
            );
        }
        assert!(
            strict_entry_id(&policy, "worker", "antigravity", "gemini-4-carbon", "low").is_err()
        );
    }
    #[test]
    fn tuple_enumeration_keeps_distinct_tuples_and_filters_exact_pins() {
        use TupleStatus::Eligible;
        let now = crate::timestamp();
        let policy = enum_policy("routine", enum_routine());
        let mut inputs = enum_inputs(now);
        let request = enum_request("worker", now);
        let result = enumerate_tuples(&policy, &request, &inputs).unwrap();
        // Same provider, two models and two efforts: four tuples, one quota pool.
        assert_eq!(
            enum_rows(&result),
            [
                ("sonnet-medium", Eligible, None, Some(1)),
                ("sonnet-high", Eligible, None, Some(2)),
                ("opus-medium", Eligible, None, Some(3)),
                ("terra", Eligible, None, Some(4)),
            ]
        );
        assert_eq!(result.outcome, EnumerationOutcome::Recommended);
        assert_eq!(result.ranking_basis, "policy_order");
        assert_eq!(
            result
                .pools
                .iter()
                .map(|p| (p.provider.as_str(), p.scope, p.tuples))
                .collect::<Vec<_>>(),
            [("claude", "provider", 3), ("codex", "provider", 1)]
        );
        let digests: BTreeSet<_> = result.tuples.iter().map(|v| &v.tuple_sha256).collect();
        assert_eq!(digests.len(), 4);
        // The recommended tuple names the actual tuple legacy allocation resolves.
        let legacy = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
        assert_eq!(
            result.recommended().unwrap().tuple_sha256,
            Some(legacy.tuple_sha256().unwrap())
        );

        // An exact pin filters declared tuples. Legacy allocation rewrites the
        // first entry's model instead, keeping that entry's id and effort.
        let mut pinned = request.clone();
        pinned.pins.model = Some("claude-opus-5-5".into());
        pinned.pins.effort = Some("medium".into());
        let result = enumerate_tuples(&policy, &pinned, &inputs).unwrap();
        assert_eq!(
            enum_rows(&result),
            [("opus-medium", Eligible, None, Some(1))]
        );
        assert_eq!((result.pin_filtered, result.truncated), (3, 0));
        inputs.requested_model = Some("claude-opus-5-5".into());
        let legacy = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
        let snapshot = legacy.snapshot.unwrap();
        assert_eq!(
            snapshot.configured.unwrap().id.as_deref(),
            Some("sonnet-medium")
        );
        assert_eq!(snapshot.resolved.model, "claude-opus-5-5");
        inputs.requested_model = None;
        pinned.pins.effort = None;
        pinned.pins.model = None;
        pinned.pins.provider = Some("codex".into());
        let result = enumerate_tuples(&policy, &pinned, &inputs).unwrap();
        assert_eq!(enum_rows(&result), [("terra", Eligible, None, Some(1))]);
        pinned.pins.provider = None;
        pinned.pins.effort = Some("high".into());
        let result = enumerate_tuples(&policy, &pinned, &inputs).unwrap();
        assert_eq!(
            enum_rows(&result),
            [("sonnet-high", Eligible, None, Some(1))]
        );
        // An undeclared exact selector or effort holds; nothing is manufactured.
        for (model, effort) in [("claude-opus-5-6", None), ("claude-opus-5-5", Some("max"))] {
            pinned.pins.model = Some(model.into());
            pinned.pins.effort = effort.map(str::to_owned);
            let result = enumerate_tuples(&policy, &pinned, &inputs).unwrap();
            assert!(result.tuples.is_empty(), "{model}");
            assert_eq!(result.outcome, EnumerationOutcome::Hold);
            assert_eq!(result.reason, Some("pinned_tuple_unavailable"));
            assert!(!result.legacy_allowed);
            assert!(result.recommended().is_none());
        }
    }
    #[test]
    fn tuple_enumeration_counts_quota_once_per_account_pool() {
        use QuotaFreshness::{Fresh, Stale, Unavailable, Unverified};
        use TupleStatus::{Eligible, Excluded};
        let now = 1_700_000_000;
        let policy = enum_policy(
            "routine",
            json!([
                {"id":"sonnet-medium","provider":"claude","model":"claude-sonnet-5-6","effort":"medium"},
                {"id":"opus-medium","provider":"claude","model":"claude-opus-5-5","effort":"medium"},
                {"id":"terra","provider":"codex","model":"gpt-6.1-terra","effort":"medium"},
            ]),
        );
        let mut inputs = enum_inputs(now);
        // Enumeration reads no account home; these paths never exist.
        inputs.accounts = Some(Accounts {
            providers: BTreeMap::from([(
                "claude".into(),
                ProviderAccounts {
                    policy: "ordered".into(),
                    accounts: ["alpha-seat", "beta-seat"]
                        .map(|id| Account {
                            id: id.into(),
                            home: PathBuf::from("/nonexistent").join(id),
                        })
                        .into(),
                },
            )]),
        });
        let weekly = |used: u8| json!({"weekly_used":used,"observed_at":now - 10,"weekly_resets_at":now + 1000,"source":"HUD"});
        inputs.status = json!({
            "claude": {"accounts": {"alpha-seat": weekly(20), "beta-seat": weekly(95)}},
            "codex": weekly(10),
        });
        let mut request = enum_request("worker", now);
        let result = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert_eq!(
            enum_rows(&result),
            [
                ("sonnet-medium", Eligible, None, Some(1)),
                ("sonnet-medium", Excluded, Some("account_weekly_cap"), None),
                ("opus-medium", Eligible, None, Some(2)),
                ("opus-medium", Excluded, Some("account_weekly_cap"), None),
                ("terra", Eligible, None, Some(3)),
            ]
        );
        assert_eq!(
            result
                .pools
                .iter()
                .map(|p| (p.scope, p.members, p.tuples, p.eligible, p.weekly_used))
                .collect::<Vec<_>>(),
            [
                ("account", 1, 2, 2, Some(20)),
                ("account", 1, 2, 0, Some(95)),
                ("provider", 1, 1, 1, Some(10)),
            ]
        );
        assert_eq!(result.pools[0].quota, Fresh);
        assert_eq!(
            result
                .tuples
                .iter()
                .map(|v| (v.account_index, v.pool))
                .collect::<Vec<_>>(),
            [
                (Some(0), 0),
                (Some(1), 1),
                (Some(0), 0),
                (Some(1), 1),
                (None, 2)
            ]
        );
        let trace = serde_json::to_string(&result).unwrap();
        assert!(!trace.contains("alpha-seat") && !trace.contains("beta-seat"));
        assert_eq!(
            result.recommended().unwrap().account.as_deref(),
            Some("alpha-seat")
        );

        let unpooled = result;

        // Different accounts in one declared pool share one reading: the most
        // used member, so the 95% account cannot hide behind the 20% one.
        request.pools = BTreeMap::from([
            ("claude:alpha-seat".into(), "codex".into()),
            ("claude:beta-seat".into(), "codex".into()),
            ("claude:retired-seat".into(), "codex".into()),
        ]);
        inputs.status["claude"]["accounts"]["retired-seat"] = weekly(100);
        let mut capped = request.clone();
        capped.cap = 1;
        let result = enumerate_tuples(&policy, &capped, &inputs).unwrap();
        assert_eq!(
            enum_rows(&result),
            [("sonnet-medium", Excluded, Some("account_weekly_cap"), None)]
        );
        assert_eq!(
            (
                result.generated,
                result.truncated,
                result.first_truncated.as_deref()
            ),
            (1, 4, Some("sonnet-medium"))
        );
        assert_eq!(result.outcome, EnumerationOutcome::Unavailable);
        let [pool] = result.pools.as_slice() else {
            panic!("expected one emitted pool")
        };
        assert_eq!(
            (
                pool.scope,
                pool.members,
                pool.tuples,
                pool.eligible,
                pool.weekly_used,
                pool.quota
            ),
            ("declared_pool", 2, 1, 0, Some(95), Fresh)
        );
        let trace = serde_json::to_string(&result).unwrap();
        for private in ["alpha-seat", "beta-seat", "retired-seat", "codex"] {
            assert!(!trace.contains(private));
        }
        let mut pinned = capped.clone();
        pinned.pins.account = Some("alpha-seat".into());
        let result = enumerate_tuples(&policy, &pinned, &inputs).unwrap();
        assert_eq!(
            enum_rows(&result),
            [("sonnet-medium", Eligible, None, Some(1))]
        );
        assert_eq!((result.pin_filtered, result.truncated), (3, 1));
        assert_eq!(result.pools[0].weekly_used, Some(95));

        // With Codex emitted first, the hidden member can change quota order
        // or leave too little evidence to break the policy-order tie.
        let mut codex_first = policy.clone();
        codex_first
            .tiers
            .get_mut("routine")
            .unwrap()
            .rotate_right(1);
        let mut partial = inputs.clone();
        partial.status["codex"] = weekly(55);
        let mut two_rows = capped.clone();
        two_rows.cap = 2;
        for (beta, used, freshness, basis, first) in [
            (weekly(25), 25, Fresh, "weekly_used", "sonnet-medium"),
            (weekly(55), 55, Fresh, "policy_order", "terra"),
            (
                json!({"weekly_used":65}),
                65,
                Unverified,
                "policy_order",
                "terra",
            ),
            (Value::Null, 20, Unavailable, "policy_order", "terra"),
            (
                json!({"weekly_used":95, "resets_at":now}),
                20,
                Stale,
                "policy_order",
                "terra",
            ),
        ] {
            partial.status["claude"]["accounts"]["beta-seat"] = beta;
            let result = enumerate_tuples(&codex_first, &two_rows, &partial).unwrap();
            let pool = &result.pools[1];
            assert_eq!((pool.weekly_used, pool.quota), (Some(used), freshness));
            assert_eq!(result.ranking_basis, basis);
            assert_eq!(result.recommended().unwrap().entry_id, first);
        }
        partial.status["claude"]["accounts"] = json!({});
        let result = enumerate_tuples(&policy, &capped, &partial).unwrap();
        assert_eq!(
            (result.pools[0].weekly_used, result.pools[0].quota),
            (None, Unavailable)
        );

        let result = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert_eq!(
            result
                .pools
                .iter()
                .map(|p| (p.scope, p.members, p.tuples, p.eligible, p.weekly_used))
                .collect::<Vec<_>>(),
            [
                ("declared_pool", 2, 4, 0, Some(95)),
                ("provider", 1, 1, 1, Some(10))
            ]
        );
        assert_eq!(result.recommended().unwrap().entry_id, "terra");
        // A declared label can spell an unrelated account key, and two
        // providers can use the same label without sharing evidence.
        let mut separate = request.clone();
        separate.pools = BTreeMap::from([
            ("claude:alpha-seat".into(), "claude:beta-seat".into()),
            ("codex".into(), "claude:beta-seat".into()),
        ]);
        let separate = enumerate_tuples(&policy, &separate, &inputs).unwrap();
        assert_eq!(enum_rows(&separate), enum_rows(&unpooled));
        assert_eq!(
            separate
                .pools
                .iter()
                .map(|p| (p.scope, p.weekly_used))
                .collect::<Vec<_>>(),
            [
                ("declared_pool", Some(20)),
                ("account", Some(95)),
                ("declared_pool", Some(10))
            ]
        );

        // A member without a reading lifts neither the known member's cap nor
        // claims the pool value: the known maximum caps every pool tuple, and
        // an uncapped partial pool shows that lower bound marked unavailable.
        inputs.status["claude"]["accounts"]["alpha-seat"] = Value::Null;
        let result = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert!(
            result.tuples[..4]
                .iter()
                .all(|v| v.reason == Some("account_weekly_cap"))
        );
        assert_eq!(
            (result.pools[0].weekly_used, result.pools[0].quota),
            (Some(95), Unavailable)
        );
        assert_eq!(result.recommended().unwrap().entry_id, "terra");
        inputs.status["claude"]["accounts"]["beta-seat"] = weekly(50);
        let result = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert_eq!(
            (result.pools[0].weekly_used, result.pools[0].quota),
            (Some(50), Unavailable)
        );
        assert_eq!(result.ranking_basis, "policy_order");
        inputs.status["claude"]["accounts"]["alpha-seat"] = weekly(20);
        inputs.status["claude"]["accounts"]["beta-seat"] = weekly(95);

        // A capped account pool is skipped even alone, as account selection
        // skips it; nothing remains to recommend.
        inputs.installed = Some(["claude".into()].into());
        let result = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert!(
            result.tuples[..4]
                .iter()
                .all(|v| v.reason == Some("account_weekly_cap"))
        );
        assert_eq!(result.tuples[4].reason, Some("provider_unavailable"));
        assert_eq!(result.outcome, EnumerationOutcome::Unavailable);
        // Tuples of one provider-level pool are no alternative to its own cap;
        // another pool is.
        let mut provider_level = inputs.clone();
        provider_level.accounts = None;
        provider_level.status["claude"] = weekly(95);
        let result = enumerate_tuples(&policy, &request, &provider_level).unwrap();
        assert_eq!(
            enum_rows(&result)[..2],
            [
                ("sonnet-medium", Eligible, None, Some(1)),
                ("opus-medium", Eligible, None, Some(2)),
            ]
        );
        provider_level.installed = Some(["claude".into(), "codex".into()].into());
        let result = enumerate_tuples(&policy, &capped, &provider_level).unwrap();
        assert_eq!(
            enum_rows(&result),
            [("sonnet-medium", Eligible, None, Some(1))]
        );
        let result = enumerate_tuples(&policy, &request, &provider_level).unwrap();
        assert_eq!(
            enum_rows(&result),
            [
                ("sonnet-medium", Excluded, Some("weekly_cap"), None),
                ("opus-medium", Excluded, Some("weekly_cap"), None),
                ("terra", Eligible, None, Some(1)),
            ]
        );
        // An effort pin names no provider, model or account: caps still apply.
        let mut effort_pin = request.clone();
        effort_pin.pins.effort = Some("medium".into());
        let result = enumerate_tuples(&policy, &effort_pin, &provider_level).unwrap();
        assert_eq!(
            enum_rows(&result),
            [
                ("sonnet-medium", Excluded, Some("weekly_cap"), None),
                ("opus-medium", Excluded, Some("weekly_cap"), None),
                ("terra", Eligible, None, Some(1)),
            ]
        );
        // Quota spread across pools orders tuples outside the tie band.
        inputs.installed = Some(["claude".into(), "codex".into()].into());
        inputs.status["claude"]["accounts"]["beta-seat"] = weekly(60);
        request.pools.clear();
        let result = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert_eq!(result.ranking_basis, "weekly_used");
        assert_eq!(
            result.tuples.iter().map(|v| v.rank).collect::<Vec<_>>(),
            [Some(2), Some(4), Some(3), Some(5), Some(1)]
        );
        // Only an account pin lifts the account cap; an effort or provider pin
        // still skips the capped account.
        inputs.status["claude"]["accounts"]["alpha-seat"] = weekly(95);
        inputs.status["claude"]["accounts"]["beta-seat"] = weekly(85);
        // Effort pin: Codex ranks first by quota; provider pin: Claude only.
        for (provider, effort, first) in [(None, Some("medium"), 2), (Some("claude"), None, 1)] {
            request.pins.provider = provider.map(str::to_owned);
            request.pins.effort = effort.map(str::to_owned);
            let result = enumerate_tuples(&policy, &request, &inputs).unwrap();
            assert_eq!(
                enum_rows(&result)[..4],
                [
                    ("sonnet-medium", Excluded, Some("account_weekly_cap"), None),
                    ("sonnet-medium", Eligible, None, Some(first)),
                    ("opus-medium", Excluded, Some("account_weekly_cap"), None),
                    ("opus-medium", Eligible, None, Some(first + 1)),
                ],
                "{provider:?} {effort:?}"
            );
            assert_eq!(
                result.recommended().unwrap().account.as_deref(),
                (provider.is_some()).then_some("beta-seat")
            );
        }
        request.pins = TuplePins::default();
        inputs.status["claude"]["accounts"]["alpha-seat"] = weekly(20);
        // An account pin filters to that account and never applies the cap.
        inputs.status["claude"]["accounts"]["beta-seat"] = weekly(95);
        request.pins.account = Some("beta-seat".into());
        let result = enumerate_tuples(&policy, &request, &inputs).unwrap();
        assert_eq!(
            enum_rows(&result),
            [
                ("sonnet-medium", Eligible, None, Some(1)),
                ("opus-medium", Eligible, None, Some(2)),
            ]
        );
        assert_eq!(result.pin_filtered, 3);
    }
    #[test]
    fn tuple_enumeration_holds_unknown_or_stale_evidence_without_family_fallback() {
        use TupleStatus::{Eligible, Excluded, Hold};
        let now = crate::timestamp();
        // Fixture-only health decisions cannot bypass route authorization or freshness.
        let shadow_policy = enum_policy("routine", enum_routine());
        let mut shadow_inputs = enum_inputs(now);
        shadow_inputs.accounts = Some(Accounts {
            providers: ["claude", "codex"]
                .into_iter()
                .map(|provider| {
                    (
                        provider.into(),
                        ProviderAccounts {
                            policy: "ordered".into(),
                            accounts: vec![Account {
                                id: "seat".into(),
                                home: PathBuf::from("/nonexistent"),
                            }],
                        },
                    )
                })
                .collect(),
        });
        let mut shadow_request = enum_request("worker", now);
        let enumeration =
            enumerate_tuples(&shadow_policy, &shadow_request, &shadow_inputs).unwrap();
        let route = |row: &TupleRow| PhysicalRoute {
            provider: row.provider.clone(),
            model: row.selector.clone().unwrap(),
            effort: Some(row.effort.clone()),
            account: row.account.clone().unwrap(),
            access: row.access.clone(),
        };
        let incumbent = route(&enumeration.tuples[0]);
        let health = enumeration
            .tuples
            .iter()
            .map(|row| FixtureHealth {
                route: route(row),
                observed_at: now - 1,
                expires_at: now + 10,
                healthy: row.index != 0,
            })
            .collect::<Vec<_>>();
        let decide = |request: &EnumerationRequest, health: &[FixtureHealth], floor| {
            shadow_health_fallback(
                &shadow_policy,
                request,
                &shadow_inputs,
                &incumbent,
                health,
                floor,
            )
            .unwrap()
        };
        let decision = decide(&shadow_request, &health, true);
        assert_eq!(decision.alternate.as_ref().unwrap().entry_id, "sonnet-high");
        assert_eq!(decision.reasons.get("incumbent_unhealthy"), Some(&1));
        assert_eq!(
            decide(&shadow_request, &health, false).reason,
            Some("review_floor_unmet")
        );
        let mut stale = health.clone();
        stale[1].expires_at = now;
        stale[2].expires_at = now;
        stale[3].expires_at = now;
        let decision = decide(&shadow_request, &stale, true);
        assert!(decision.alternate.is_none());
        assert_eq!(decision.reasons.get("health_stale"), Some(&3));
        let mut absent = health.clone();
        absent[1].route.account = "other".into();
        absent[2].healthy = false;
        absent[3].healthy = false;
        let decision = decide(&shadow_request, &absent, true);
        assert!(decision.alternate.is_none());
        assert_eq!(decision.reasons.get("health_unknown"), Some(&1));
        let mut ambiguous = health.clone();
        ambiguous.push(health[1].clone());
        ambiguous[2].healthy = false;
        ambiguous[3].healthy = false;
        assert_eq!(
            decide(&shadow_request, &ambiguous, true)
                .reasons
                .get("health_ambiguous"),
            Some(&1)
        );
        let mut unknown_incumbent = health.clone();
        unknown_incumbent[0].route.account = "other".into();
        assert_eq!(
            decide(&shadow_request, &unknown_incumbent, true).reason,
            Some("health_unknown")
        );
        let mut future_incumbent = health.clone();
        future_incumbent[0].observed_at = now + 1;
        assert_eq!(
            decide(&shadow_request, &future_incumbent, true).reason,
            Some("health_stale")
        );
        let mut healthy_incumbent = health.clone();
        healthy_incumbent[0].healthy = true;
        assert_eq!(
            decide(&shadow_request, &healthy_incumbent, true).reason,
            Some("incumbent_healthy")
        );
        let before = serde_json::to_vec(
            &allocate(
                &shadow_policy,
                "codex",
                "worker",
                None,
                "read",
                None,
                &enum_inputs(now),
            )
            .unwrap(),
        )
        .unwrap();
        shadow_request.data_destinations = Some(["codex".to_owned()].into());
        let mut restricted_health = health.clone();
        restricted_health[3].healthy = false;
        let decision = decide(&shadow_request, &restricted_health, true);
        assert!(decision.alternate.is_none());
        assert_eq!(
            decision.reasons.get("data_destination_unapproved"),
            Some(&3)
        );
        let after = serde_json::to_vec(
            &allocate(
                &shadow_policy,
                "codex",
                "worker",
                None,
                "read",
                None,
                &enum_inputs(now),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            before, after,
            "shadow must not change legacy allocation or bindings"
        );
        shadow_request.pins.account = Some("missing".into());
        let decision = decide(&shadow_request, &health, true);
        assert!(decision.alternate.is_none());
        assert_eq!(decision.reason, Some("incumbent_unavailable"));
        let opus = json!([{"id":"opus-medium","provider":"claude","model":"claude-opus-5-5","effort":"medium"}]);
        let policy = enum_policy("routine", opus.clone());
        let request = enum_request("worker", now);
        let check = |inputs: &RoutingInputs, request: &EnumerationRequest| {
            let result = enumerate_tuples(&policy, request, inputs).unwrap();
            let row = &result.tuples[0];
            (
                row.status,
                row.reason,
                result.outcome,
                result.legacy_allowed,
            )
        };
        let base = enum_inputs(now);
        assert_eq!(
            check(&base, &request),
            (Eligible, None, EnumerationOutcome::Recommended, false)
        );
        // Unknown capability holds; legacy allocation accepts unknown effort.
        let mut inputs = base.clone();
        inputs.provider_evidence.insert(
            "claude".into(),
            enum_evidence(now, json!({"effort_values":["low","medium","high"]})),
        );
        assert_eq!(
            check(&inputs, &request),
            (
                Hold,
                Some("capability_unknown"),
                EnumerationOutcome::Hold,
                true
            )
        );
        let legacy = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
        assert_eq!(
            legacy.snapshot.unwrap().capabilities.effort_support,
            EffortSupport::Unknown
        );
        let mut inputs = base.clone();
        inputs.provider_evidence.insert(
            "claude".into(),
            enum_evidence(
                now,
                json!({"model_effort_scales":{"claude-opus-5-5":["high"]}}),
            ),
        );
        assert_eq!(check(&inputs, &request).1, Some("effort_unsupported"));
        // Unbound, foreign-account, expired or unbounded capability scope never
        // applies; freshness is judged at `now`, not at the catalog read.
        for (scope, reason) in [
            (
                json!({"endpoint":"native-other"}),
                Some("capability_endpoint_unbound"),
            ),
            (
                json!({"account_alias":"other"}),
                Some("capability_account_scope_mismatch"),
            ),
            (
                json!({"observed_at":now - 100,"expires_at":now}),
                Some("capability_stale"),
            ),
            (json!({}), Some("capability_freshness_unknown")),
            (
                json!({"observed_at":now - 100}),
                Some("capability_freshness_unknown"),
            ),
            (
                json!({"observed_at":now + 10,"expires_at":now + 100}),
                Some("capability_freshness_unknown"),
            ),
            // Observed after the catalog read, before `now`, unexpired.
            (json!({"observed_at":now - 30,"expires_at":now + 100}), None),
        ] {
            let mut inputs = base.clone();
            let mut row = json!({"model_effort_scales":{"claude-opus-5-5":["medium"]},
                "capability_evidence":{"schema":1,"source":"fixture"}});
            for (key, value) in scope.as_object().unwrap() {
                row["capability_evidence"][key] = value.clone();
            }
            inputs
                .provider_evidence
                .insert("claude".into(), enum_evidence(now, row));
            assert_eq!(check(&inputs, &request).1, reason, "{scope}");
        }
        // Stale or unknown catalog freshness holds even when the selector is
        // absent: an old catalog cannot prove exclusion. Legacy still routes.
        let mut stale = base.clone();
        stale
            .provider_evidence
            .get_mut("claude")
            .unwrap()
            .catalog_age_seconds = Some(2 * 24 * 60 * 60);
        assert_eq!(
            check(&stale, &request),
            (Hold, Some("catalog_stale"), EnumerationOutcome::Hold, true)
        );
        allocate(&policy, "codex", "worker", None, "read", None, &stale).unwrap();
        stale
            .catalogs
            .insert("claude".into(), vec!["claude-sonnet-5-6".into()]);
        assert_eq!(check(&stale, &request).1, Some("catalog_stale"));
        let mut fresh_absent = base.clone();
        fresh_absent
            .catalogs
            .insert("claude".into(), vec!["claude-sonnet-5-6".into()]);
        assert_eq!(
            check(&fresh_absent, &request).1,
            Some("catalog_unsupported")
        );
        let mut unknown = base.clone();
        unknown
            .provider_evidence
            .get_mut("claude")
            .unwrap()
            .catalog_age_seconds = None;
        assert_eq!(
            check(&unknown, &request).1,
            Some("catalog_freshness_unknown")
        );
        unknown.provider_evidence.clear();
        assert_eq!(
            check(&unknown, &request).1,
            Some("catalog_evidence_missing")
        );
        let mut unknown = base.clone();
        unknown.installed = None;
        assert_eq!(
            check(&unknown, &request).1,
            Some("provider_installation_unknown")
        );
        // Data destination and cost: unknown holds, never approved or free.
        let mut strict = request.clone();
        strict.data_destinations = None;
        assert_eq!(check(&base, &strict).1, Some("data_authorization_unknown"));
        // Refusals legacy allocation would override forbid the fallback.
        strict.data_destinations = Some(["codex".to_owned()].into());
        assert_eq!(
            check(&base, &strict),
            (
                Excluded,
                Some("data_destination_unapproved"),
                EnumerationOutcome::Unavailable,
                false
            )
        );
        let mut strict = request.clone();
        strict.cost_ceiling = Some(100);
        assert_eq!(
            check(&base, &strict),
            (Hold, Some("cost_unknown"), EnumerationOutcome::Hold, false)
        );
        let held = enumerate_tuples(&policy, &strict, &base).unwrap();
        assert_eq!(held.tuples[0].cost, None);
        assert!(serde_json::to_value(&held).unwrap()["tuples"][0]["cost"].is_null());
        let priced = "claude:claude-opus-5-5:medium".to_owned();
        strict.costs.insert(priced.clone(), 150);
        assert_eq!(
            check(&base, &strict),
            (
                Excluded,
                Some("cost_over_budget"),
                EnumerationOutcome::Unavailable,
                false
            )
        );
        strict.costs.insert(priced, 50);
        let result = enumerate_tuples(&policy, &strict, &base).unwrap();
        assert_eq!(result.tuples[0].cost, Some(50));
        assert_eq!(result.tuples[0].status, Eligible);
        // A family alias is not an exact selector; legacy keeps the alias.
        let alias = enum_policy(
            "routine",
            json!([{"id":"sonnet","provider":"claude","model":"sonnet","effort":"medium"}]),
        );
        let result = enumerate_tuples(&alias, &request, &base).unwrap();
        assert_eq!(result.tuples[0].reason, Some("exact_selector_unknown"));
        assert_eq!(result.tuples[0].selector, None);
        assert_eq!(
            allocate(&alias, "codex", "worker", None, "read", None, &base)
                .unwrap()
                .candidate
                .model,
            "sonnet"
        );

        // No silent family fallback: a single-family Antigravity catalog
        // makes legacy resolution substitute Neon for declared Carbon.
        let carbon = enum_policy(
            "deep",
            json!([{"id":"carbon","provider":"antigravity","model":"gemini-4-carbon","effort":"high","access":"read"}]),
        );
        let mut agy = base.clone();
        agy.catalogs
            .insert("antigravity".into(), vec!["gemini-4-neon-high".into()]);
        agy.provider_evidence.insert(
            "antigravity".into(),
            enum_evidence(
                now,
                json!({"model_effort_scales":{"gemini-4-neon":["high"]},
                    "selectors":{"gemini-4-neon":{"high":"gemini-4-neon-high"}}}),
            ),
        );
        let legacy = allocate(&carbon, "codex", "architect", None, "read", None, &agy).unwrap();
        assert_eq!(legacy.candidate.model, "gemini-4-neon-high");
        let architect = enum_request("architect", now);
        let result = enumerate_tuples(&carbon, &architect, &agy).unwrap();
        assert_eq!(
            enum_rows(&result),
            [("carbon", Hold, Some("catalog_selector_unknown"), None)]
        );
        assert!(!result.legacy_allowed);
        // A selector map pointing at another family is refused, not followed.
        agy.provider_evidence.insert(
            "antigravity".into(),
            enum_evidence(
                now,
                json!({"model_effort_scales":{"gemini-4-neon":["high"]},
                    "selectors":{"gemini-4-carbon":{"high":"gemini-4-neon-high"}}}),
            ),
        );
        let result = enumerate_tuples(&carbon, &architect, &agy).unwrap();
        assert_eq!(
            result.tuples[0].selector.as_deref(),
            Some("gemini-4-neon-high")
        );
        assert_eq!(result.tuples[0].reason, Some("family_fallback_refused"));
        // Independent review needs verified, different served family.
        agy.catalogs
            .insert("antigravity".into(), vec!["gemini-4-carbon-high".into()]);
        agy.provider_evidence.insert(
            "antigravity".into(),
            enum_evidence(
                now,
                json!({"model_effort_scales":{"gemini-4-carbon":["high"]},
                    "selectors":{"gemini-4-carbon":{"high":"gemini-4-carbon-high"}}}),
            ),
        );
        let mut reviewer = enum_request("reviewer", now);
        let check_reviewer = |request: &EnumerationRequest| {
            let result = enumerate_tuples(&carbon, request, &agy).unwrap();
            (result.tuples[0].reason, result.tuples[0].family_evidence)
        };
        assert_eq!(
            check_reviewer(&reviewer),
            (Some("family_unverified"), "identifier_derived_unverified")
        );
        let served = "antigravity:gemini-4-carbon-high".to_owned();
        reviewer
            .verified_families
            .insert(served.clone(), "openai".into());
        assert_eq!(check_reviewer(&reviewer).0, Some("served_family_mismatch"));
        reviewer.verified_families.insert(served, "google".into());
        assert_eq!(check_reviewer(&reviewer), (None, "verified"));
    }
    #[test]
    fn tuple_enumeration_is_schema_three_only_bounded_and_traces_duplicates() {
        let now = crate::timestamp();
        let inputs = enum_inputs(now);
        let mut request = enum_request("worker", now);
        let bundled = Policy::bundled().unwrap();
        let before = serde_json::to_value(&bundled).unwrap();
        assert_eq!(
            enumerate_tuples(&bundled, &request, &inputs)
                .unwrap_err()
                .message,
            "tuple enumeration requires routing schema 3"
        );
        assert_eq!(serde_json::to_value(&bundled).unwrap(), before);
        let policy = enum_policy("routine", enum_routine());
        for cap in [0, MAX_TUPLE_CANDIDATES + 1] {
            request.cap = cap;
            assert!(enumerate_tuples(&policy, &request, &inputs).is_err());
        }
        // Three Claude entries × two accounts plus Codex: seven combinations.
        let mut accounts = inputs.clone();
        accounts.accounts = Some(Accounts {
            providers: BTreeMap::from([(
                "claude".into(),
                ProviderAccounts {
                    policy: "ordered".into(),
                    accounts: ["one", "two"]
                        .map(|id| Account {
                            id: id.into(),
                            home: PathBuf::from("/nonexistent").join(id),
                        })
                        .into(),
                },
            )]),
        });
        request.cap = 4;
        let result = enumerate_tuples(&policy, &request, &accounts).unwrap();
        assert_eq!(
            (
                result.declared,
                result.generated,
                result.truncated,
                result.first_truncated.as_deref()
            ),
            (4, 4, 3, Some("opus-medium"))
        );
        let incumbent = PhysicalRoute {
            provider: "claude".into(),
            model: "claude-sonnet-5-6".into(),
            effort: Some("medium".into()),
            account: "one".into(),
            access: "read".into(),
        };
        let health = vec![FixtureHealth {
            route: incumbent.clone(),
            observed_at: now - 1,
            expires_at: now + 1,
            healthy: false,
        }];
        let shadow =
            shadow_health_fallback(&policy, &request, &accounts, &incumbent, &health, true)
                .unwrap();
        assert_eq!(
            (shadow.pin_filtered, shadow.truncated, shadow.reason),
            (0, 3, Some("enumeration_truncated"))
        );
        assert_eq!(shadow.reasons.get("health_unknown"), Some(&3));
        // Pins apply before the cap, so truncation cannot drop the pinned tuple.
        request.cap = 2;
        request.pins.model = Some("gpt-6.1-terra".into());
        let result = enumerate_tuples(&policy, &request, &accounts).unwrap();
        assert_eq!(
            (result.generated, result.truncated, result.pin_filtered),
            (1, 0, 6)
        );
        assert_eq!(result.recommended().unwrap().entry_id, "terra");
        let shadow =
            shadow_health_fallback(&policy, &request, &accounts, &incumbent, &health, true)
                .unwrap();
        assert_eq!(
            (shadow.pin_filtered, shadow.truncated, shadow.reason),
            (6, 0, Some("incumbent_unavailable"))
        );

        // A base entry and an exact suffixed selector resolving to one tuple:
        // the second is reported as a duplicate of the first.
        let deep = enum_policy(
            "deep",
            json!([
                {"id":"carbon","provider":"antigravity","model":"gemini-4-carbon","effort":"high","access":"read"},
                {"id":"carbon-high","provider":"antigravity","model":"gemini-4-carbon-high","effort":"high","access":"read"},
            ]),
        );
        let mut agy = inputs.clone();
        agy.catalogs
            .insert("antigravity".into(), vec!["gemini-4-carbon-high".into()]);
        agy.provider_evidence.insert(
            "antigravity".into(),
            enum_evidence(
                now,
                json!({"model_effort_scales":{"gemini-4-carbon":["high"]},
                    "selectors":{"gemini-4-carbon":{"high":"gemini-4-carbon-high"}}}),
            ),
        );
        let result = enumerate_tuples(&deep, &enum_request("architect", now), &agy).unwrap();
        assert_eq!(result.duplicates, 1);
        assert_eq!(
            enum_rows(&result),
            [
                ("carbon", TupleStatus::Eligible, None, Some(1)),
                (
                    "carbon-high",
                    TupleStatus::Excluded,
                    Some("duplicate_tuple"),
                    None
                ),
            ]
        );
        assert_eq!(result.tuples[1].duplicate_of, Some(0));
        assert_eq!(
            result.tuples[0].execution_profile, None,
            "adjustable selectors claim no execution profile"
        );
        // An excluded row shadows nothing: a write request skips the
        // read-only twin and keeps the writable tuple, as allocation does.
        let twins = enum_policy(
            "routine",
            json!([
                {"id":"terra-read","provider":"codex","model":"gpt-6.1-terra","effort":"medium","access":"read"},
                {"id":"terra","provider":"codex","model":"gpt-6.1-terra","effort":"medium"},
            ]),
        );
        let mut write = EnumerationRequest::new("codex", "worker", "write", now);
        write.data_destinations = request.data_destinations.clone();
        let result = enumerate_tuples(&twins, &write, &inputs).unwrap();
        assert_eq!(
            enum_rows(&result),
            [
                (
                    "terra-read",
                    TupleStatus::Excluded,
                    Some("read_only_route"),
                    None
                ),
                ("terra", TupleStatus::Eligible, None, Some(1)),
            ]
        );
        assert_eq!(result.duplicates, 0);
        let legacy = allocate(&twins, "codex", "worker", None, "write", None, &inputs).unwrap();
        assert_eq!(
            legacy.snapshot.unwrap().configured.unwrap().id.as_deref(),
            Some("terra")
        );
        // A held row shadows nothing either: each twin keeps its own verdict,
        // so a later refusal is never masked as a duplicate.
        let reversed = enum_policy(
            "routine",
            json!([
                {"id":"terra","provider":"codex","model":"gpt-6.1-terra","effort":"medium"},
                {"id":"terra-read","provider":"codex","model":"gpt-6.1-terra","effort":"medium","access":"read"},
            ]),
        );
        let mut unknown = inputs.clone();
        unknown.installed = None;
        let held = (
            TupleStatus::Hold,
            Some("provider_installation_unknown"),
            None,
        );
        for (request, second) in [
            (
                &write,
                (TupleStatus::Excluded, Some("read_only_route"), None),
            ),
            (&enum_request("worker", now), held),
        ] {
            let result = enumerate_tuples(&reversed, request, &unknown).unwrap();
            assert_eq!(
                enum_rows(&result),
                [
                    ("terra", held.0, held.1, held.2),
                    ("terra-read", second.0, second.1, second.2)
                ]
            );
            assert_eq!(result.duplicates, 0);
        }

        // Every time check uses the request's `now`: at a fixed past instant
        // the catalog and quota are fresh and that day's model cap applies,
        // although all three are stale or inapplicable by the wall clock.
        let fixed = 1_700_000_000; // 2023-11-14T22:13:20Z
        let mut past = enum_inputs(fixed);
        past.status = json!({
            "claude": {"daily_cap": {"claude-opus-5-5": "2023-11-14"}},
            "codex": {"weekly_used":10,"observed_at":fixed - 10,"weekly_resets_at":fixed + 1000,"source":"HUD"},
        });
        let mut request = enum_request("worker", fixed);
        request.data_destinations = write.data_destinations.clone();
        let result = enumerate_tuples(&policy, &request, &past).unwrap();
        assert_eq!(
            enum_rows(&result),
            [
                ("sonnet-medium", TupleStatus::Eligible, None, Some(1)),
                ("sonnet-high", TupleStatus::Eligible, None, Some(2)),
                (
                    "opus-medium",
                    TupleStatus::Excluded,
                    Some("model_daily_cap"),
                    None
                ),
                ("terra", TupleStatus::Eligible, None, Some(3)),
            ]
        );
        assert_eq!(result.pools[1].weekly_used, Some(10));
        assert!(!daily_capped(&past.status, &policy.tiers["routine"][2]));
        assert_eq!(
            serde_json::to_value(&result).unwrap(),
            serde_json::to_value(enumerate_tuples(&policy, &request, &past).unwrap()).unwrap()
        );
    }
    #[test]
    fn exact_effort_evidence_and_final_fable_eligibility_are_checked() {
        let policy = Policy::bundled().unwrap();
        let mut inputs = claude_inputs();
        for effort in ["xhigh", "max"] {
            inputs.requested_effort = Some(effort.into());
            let route = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
            assert_eq!(route.candidate.effort, effort);
            assert_eq!(
                route.snapshot.unwrap().capabilities.effort_support,
                EffortSupport::Unknown
            );
        }
        inputs.requested_effort = Some("auto".into());
        let route = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
        assert!(route.candidate.effort.is_empty());
        assert_eq!(
            route.snapshot.unwrap().capabilities.effort_support,
            EffortSupport::ProviderDefault
        );
        inputs.requested_effort = Some("ultra".into());
        assert!(allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());
        inputs.requested_effort = Some("xhigh".into());
        assert!(allocate(&policy, "codex", "researcher", None, "read", None, &inputs).is_err());
        for model in native_model::AGY_FIXED_EFFORT_MODELS
            .into_iter()
            .filter(|model| !native_model::agy_excluded_model(model))
        {
            let mut fixed_inputs = RoutingInputs {
                installed: Some(["antigravity".into()].into()),
                preferred: Some("antigravity".into()),
                explicit_target: true,
                requested_model: Some(model.into()),
                ..RoutingInputs::default()
            };
            let route = allocate(
                &policy,
                "codex",
                "worker",
                Some("deep"),
                "read",
                None,
                &fixed_inputs,
            )
            .unwrap();
            assert!(route.candidate.effort.is_empty());
            let snapshot = route.snapshot.unwrap();
            assert_eq!(snapshot.capabilities.effort_support, EffortSupport::Fixed);
            assert_eq!(snapshot.served_effort, None);
            fixed_inputs.requested_effort = Some("high".into());
            assert!(
                allocate(
                    &policy,
                    "codex",
                    "worker",
                    Some("deep"),
                    "read",
                    None,
                    &fixed_inputs
                )
                .is_err()
            );
            let mut data = serde_json::to_value(&policy).unwrap();
            data["tiers"]["deep"][2] =
                json!({"provider":"antigravity","model":model,"access":"read"});
            let fixed_policy = Policy::parse(&serde_json::to_vec(&data).unwrap()).unwrap();
            fixed_inputs.requested_effort = None;
            fixed_inputs.requested_model = None;
            fixed_inputs
                .catalogs
                .insert("antigravity".into(), vec![model.into()]);
            let route = allocate(
                &fixed_policy,
                "codex",
                "worker",
                Some("deep"),
                "read",
                None,
                &fixed_inputs,
            )
            .unwrap();
            assert_eq!(route.candidate.model, model);
            assert!(route.candidate.effort.is_empty());
        }
        for (provider, model) in [("unknown", "gpt-6.2-sol"), ("claude", "unknown-model")] {
            let candidate = Candidate {
                provider: provider.into(),
                model: model.into(),
                effort: "high".into(),
                public_only: false,
                access: None,
                id: None,
            };
            assert!(valid_route(&candidate).is_err());
            assert_eq!(
                native_model::effort_support(provider, model, "high", None),
                native_model::EffortSupport::Unknown
            );
        }
        inputs.requested_effort = Some("high".into());
        inputs.provider_evidence.insert(
            "claude".into(),
            ProviderEvidence::from_catalog_row(&json!({
                "model_effort_scales":{"sonnet":["low","medium"]},
                "effort_values":["low","medium","high"], "catalog_probe":"ok"
            }))
            .unwrap(),
        );
        assert!(allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());
        for scope in [
            json!({"schema":1,"source":"fixture","account_alias":"other"}),
            json!({"schema":1,"source":"fixture","endpoint":"native-other"}),
        ] {
            inputs
                .provider_evidence
                .get_mut("claude")
                .unwrap()
                .capability_evidence = Some(CapabilityEvidence::parse(&scope).unwrap());
            let route = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
            let snapshot = route.snapshot.unwrap();
            assert_eq!(snapshot.capabilities.effort_support, EffortSupport::Unknown);
            assert_eq!(
                snapshot.capabilities.exact_model_efforts,
                Some(vec!["low".into(), "medium".into()])
            );
        }
        inputs
            .provider_evidence
            .get_mut("claude")
            .unwrap()
            .capability_evidence = None;
        inputs.requested_effort = Some("medium".into());
        let route = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
        assert_eq!(
            route.snapshot.unwrap().capabilities.effort_support,
            EffortSupport::ReportedSupported
        );
        // Daily cap matches by family across full ids and aliases.
        inputs.status =
            json!({"claude":{"daily_cap":{"claude-sonnet-5-6":crate::now()[..10].to_owned()}}});
        assert!(allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());
        inputs.status = json!({"claude":{"daily_cap":{"sonnet":crate::now()[..10].to_owned()}}});
        inputs.requested_model = Some("claude-sonnet-5-6".into());
        assert!(allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());
        inputs.requested_model = None;
        inputs.status = Value::Null;
        inputs
            .provider_evidence
            .get_mut("claude")
            .unwrap()
            .model_effort_scales
            .insert("sonnet".into(), vec!["native-fixed".into()]);
        assert!(allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());
        inputs.requested_effort = Some("max".into());
        assert!(allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());
        inputs.requested_effort = None;
        inputs.provider_evidence.clear();

        // Researcher accepts the bundled `haiku` alias and keeps low effort.
        let researcher =
            allocate(&policy, "codex", "researcher", None, "read", None, &inputs).unwrap();
        assert_eq!(researcher.candidate.model, "haiku");
        assert_eq!(researcher.candidate.effort, "low");

        // Fable alias and full ids are both excluded without an explicit target.
        let mut fable_preview = AllocationEvidence::default();
        assert!(
            allocate(
                &policy,
                "codex",
                "worker",
                Some("frontier"),
                "read",
                None,
                &inputs
            )
            .is_err()
        );
        inputs.requested_model = Some("fable".into());
        assert!(
            allocate(
                &policy,
                "codex",
                "worker",
                Some("frontier"),
                "read",
                None,
                &inputs
            )
            .is_err()
        );
        inputs.requested_model = Some("claude-fable-5-2".into());
        assert!(
            allocate(
                &policy,
                "codex",
                "worker",
                Some("frontier"),
                "read",
                None,
                &inputs
            )
            .is_err()
        );
        inputs.explicit_target = true;
        let explicit = allocate(
            &policy,
            "codex",
            "worker",
            Some("frontier"),
            "read",
            None,
            &inputs,
        )
        .unwrap();
        assert_eq!(explicit.candidate.model, "claude-fable-5-2");
        inputs.requested_model = Some("fable".into());
        let explicit_alias = allocate(
            &policy,
            "codex",
            "worker",
            Some("frontier"),
            "read",
            None,
            &inputs,
        )
        .unwrap();
        assert_eq!(explicit_alias.candidate.model, "fable");
        inputs.requested_model = None;
        inputs.explicit_target = false;
        inputs
            .catalogs
            .insert("claude".into(), vec!["claude-fable-5-2".into()]);
        let auditor = allocate(
            &policy,
            "codex",
            "security-auditor",
            None,
            "read",
            None,
            &inputs,
        )
        .unwrap();
        let snapshot = auditor.snapshot.unwrap();
        assert_eq!(snapshot.configured.unwrap().model, "fable");
        assert_eq!(snapshot.resolved.model, "fable");
        assert_eq!(snapshot.served_model, None);
        // Bundled `fable` is also excluded on a non-auditor role preview with explicit_model_required.
        assert!(
            allocate_preview(
                &policy,
                "codex",
                "worker",
                "read",
                &RoutingInputs {
                    installed: Some(["claude".into()].into()),
                    requested_model: Some("fable".into()),
                    ..Default::default()
                },
                &mut fable_preview,
            )
            .is_err()
        );
        assert_eq!(
            fable_preview
                .candidates
                .iter()
                .find(|candidate| candidate.provider == "claude")
                .unwrap()
                .excluded_by,
            Some("explicit_model_required")
        );

        // Antigravity base route + effort -> exact selector via `selectors`, vs suffixed & Codex.
        let agy_evidence = ProviderEvidence::from_catalog_row(&json!({
            "model_effort_scales": {
                "gemini-4-carbon": ["low", "medium", "high"],
                "gemini-4-neon": ["low", "high"]
            },
            "selectors": {
                "gemini-4-carbon": {
                    "low": "gemini-4-carbon-low",
                    "medium": "gemini-4-carbon-medium",
                    "high": "gemini-4-carbon-high"
                },
                "gemini-4-neon": {
                    "low": "gemini-4-neon-low",
                    "high": "gemini-4-neon-high"
                }
            },
            "effort_values": ["low", "medium", "high"],
            "catalog_probe": "ok"
        }))
        .unwrap();
        let mut agy_inputs = RoutingInputs {
            installed: Some(["antigravity".into()].into()),
            catalogs: BTreeMap::from([(
                "antigravity".into(),
                vec![
                    "gemini-4-carbon-low".into(),
                    "gemini-4-carbon-medium".into(),
                    "gemini-4-carbon-high".into(),
                    "gemini-4-neon-low".into(),
                    "gemini-4-neon-high".into(),
                    "gemini-4-hydrogen-high".into(),
                ],
            )]),
            provider_evidence: BTreeMap::from([("antigravity".into(), agy_evidence.clone())]),
            preferred: Some("antigravity".into()),
            explicit_target: true,
            ..Default::default()
        };
        let agy_route = allocate(
            &policy,
            "codex",
            "worker",
            Some("deep"),
            "read",
            None,
            &agy_inputs,
        )
        .unwrap();
        assert_eq!(agy_route.candidate.model, "gemini-4-carbon-high");
        assert_eq!(agy_route.candidate.effort, "high");
        let agy_snapshot = agy_route.snapshot.as_ref().unwrap();
        assert_eq!(
            agy_snapshot.configured.as_ref().unwrap().model,
            "gemini-4-carbon"
        );
        assert_eq!(agy_snapshot.resolved.model, "gemini-4-carbon-high");
        assert_eq!(
            agy_snapshot.capabilities.effort_support,
            EffortSupport::ReportedSupported
        );
        assert_eq!(
            agy_snapshot.capabilities.exact_model_efforts,
            Some(vec!["high".into()])
        );

        // Routine review may append a second AGY candidate from the deep tier.
        // The routine Neon/medium selector is unavailable, but Carbon/high is
        // eligible. The snapshot must identify Carbon's configured entry.
        let mut routine_policy = policy.clone();
        let mut routine_agy = agy_snapshot.configured.clone().unwrap();
        routine_agy.model = "gemini-4-neon".into();
        routine_agy.effort = "medium".into();
        routine_policy
            .tiers
            .get_mut("routine")
            .unwrap()
            .push(routine_agy);
        let raw = serde_json::to_vec(&routine_policy).unwrap();
        let routine_policy = Policy::parse(&raw).unwrap();
        let mut routine_preview = AllocationEvidence::default();
        let (routine_route, _) = allocate_ranked(
            &routine_policy,
            "codex",
            "reviewer",
            Some("routine"),
            "read",
            None,
            &agy_inputs,
            Some(&mut routine_preview),
        )
        .unwrap();
        let routine_snapshot = routine_route.snapshot.unwrap();
        let configured = routine_snapshot.configured.unwrap();
        assert_eq!(configured.model, "gemini-4-carbon");
        assert_eq!(configured.effort, "high");
        assert_eq!(routine_snapshot.resolved.model, "gemini-4-carbon-high");
        assert_eq!(routine_snapshot.resolved.effort, "high");
        assert!(routine_preview.candidates.iter().any(|row| {
            row.configured_model == "gemini-4-neon"
                && row.excluded_by == Some("model_effort_unavailable")
                && row.rank.is_none()
        }));
        assert!(
            routine_preview
                .candidates
                .iter()
                .any(|row| { row.configured_model == "gemini-4-carbon" && row.rank == Some(1) })
        );

        // Explicit base model + effort resolves to exact selector; snapshot records both.
        agy_inputs.requested_model = Some("gemini-4-carbon".into());
        agy_inputs.requested_effort = Some("medium".into());
        let base_requested = allocate(
            &policy,
            "codex",
            "worker",
            Some("deep"),
            "read",
            None,
            &agy_inputs,
        )
        .unwrap();
        assert_eq!(base_requested.candidate.model, "gemini-4-carbon-medium");
        assert_eq!(base_requested.candidate.effort, "medium");
        let base_snapshot = base_requested.snapshot.as_ref().unwrap();
        assert_eq!(
            base_snapshot.requested_model.as_deref(),
            Some("gemini-4-carbon")
        );
        assert_eq!(base_snapshot.resolved.model, "gemini-4-carbon-medium");
        assert_eq!(
            base_snapshot.capabilities.effort_support,
            EffortSupport::ReportedSupported
        );
        assert_eq!(
            base_snapshot.capabilities.exact_model_efforts,
            Some(vec!["medium".into()])
        );

        // Base model with an effort missing from `selectors` is excluded with `model_effort_unavailable`.
        agy_inputs.requested_model = Some("gemini-4-neon".into());
        agy_inputs.requested_effort = Some("medium".into());
        let mut missing_effort_preview = AllocationEvidence::default();
        assert!(
            allocate_preview(
                &policy,
                "codex",
                "scholar",
                "read",
                &agy_inputs,
                &mut missing_effort_preview,
            )
            .is_err()
        );
        assert_eq!(
            missing_effort_preview
                .candidates
                .iter()
                .find(|candidate| candidate.provider == "antigravity")
                .unwrap()
                .excluded_by,
            Some("model_effort_unavailable")
        );

        // Base route without catalog evidence is excluded with `catalog_selector_unknown`,
        // while a suffixed route behaves as before.
        let no_evidence_base = RoutingInputs {
            installed: Some(["antigravity".into()].into()),
            catalogs: agy_inputs.catalogs.clone(),
            preferred: Some("antigravity".into()),
            explicit_target: true,
            ..Default::default()
        };
        let mut no_evidence_preview = AllocationEvidence::default();
        assert!(
            allocate_preview(
                &policy,
                "codex",
                "scholar",
                "read",
                &no_evidence_base,
                &mut no_evidence_preview,
            )
            .is_err()
        );
        assert_eq!(
            no_evidence_preview
                .candidates
                .iter()
                .find(|candidate| candidate.provider == "antigravity")
                .unwrap()
                .excluded_by,
            Some("catalog_selector_unknown")
        );
        let mut no_evidence_suffixed = no_evidence_base;
        no_evidence_suffixed.requested_model = Some("gemini-4-carbon-high".into());
        no_evidence_suffixed.requested_effort = Some("high".into());
        let suffixed_no_ev = allocate(
            &policy,
            "codex",
            "worker",
            Some("deep"),
            "read",
            None,
            &no_evidence_suffixed,
        )
        .unwrap();
        assert_eq!(suffixed_no_ev.candidate.model, "gemini-4-carbon-high");
        assert_eq!(
            suffixed_no_ev.snapshot.unwrap().capabilities.effort_support,
            EffortSupport::Unknown
        );

        // Selector suffix disagreeing with requested effort is ReportedUnsupported and refused.
        agy_inputs.requested_model = Some("gemini-4-neon-high".into());
        agy_inputs.requested_effort = Some("low".into());
        let mut preview = AllocationEvidence::default();
        assert!(
            allocate_preview(
                &policy,
                "codex",
                "scholar",
                "read",
                &agy_inputs,
                &mut preview,
            )
            .is_err()
        );
        let agy_preview = preview
            .candidates
            .iter()
            .find(|candidate| candidate.provider == "antigravity")
            .unwrap();
        assert_eq!(agy_preview.excluded_by, Some("exact_effort_unsupported"));
        assert!(
            allocate(
                &policy,
                "codex",
                "worker",
                Some("deep"),
                "read",
                None,
                &agy_inputs,
            )
            .is_err()
        );
        let mut mismatched = agy_route.clone();
        mismatched.candidate.model = "gemini-4-neon-high".into();
        mismatched.candidate.effort = "low".into();
        let mismatched_snapshot = mismatched
            .selection_snapshot(Some(&policy), None, None, Some(&agy_inputs))
            .unwrap();
        assert_eq!(
            mismatched_snapshot.capabilities.effort_support,
            EffortSupport::ReportedUnsupported
        );
        assert_eq!(
            mismatched_snapshot.capabilities.exact_model_efforts,
            Some(vec!["high".into()])
        );
        mismatched.snapshot = Some(mismatched_snapshot);
        assert!(mismatched.freeze_snapshot().is_err());

        // Selector absent from selectors stays Unknown.
        agy_inputs.requested_model = Some("gemini-4-hydrogen-high".into());
        agy_inputs.requested_effort = Some("high".into());
        let unknown_selector = allocate(
            &policy,
            "codex",
            "worker",
            Some("deep"),
            "read",
            None,
            &agy_inputs,
        )
        .unwrap();
        let unknown_snapshot = unknown_selector.snapshot.unwrap();
        assert_eq!(
            unknown_snapshot.capabilities.effort_support,
            EffortSupport::Unknown
        );
        assert_eq!(unknown_snapshot.capabilities.exact_model_efforts, None);

        // Scoped capability_evidence still blocks applying selector effort scales.
        agy_inputs.requested_model = Some("gemini-4-carbon-high".into());
        agy_inputs.requested_effort = Some("low".into());
        agy_inputs
            .provider_evidence
            .get_mut("antigravity")
            .unwrap()
            .capability_evidence = Some(
            CapabilityEvidence::parse(&json!({
                "schema": 1,
                "source": "fixture",
                "account_alias": "other"
            }))
            .unwrap(),
        );
        let scoped_agy = allocate(
            &policy,
            "codex",
            "worker",
            Some("deep"),
            "read",
            None,
            &agy_inputs,
        )
        .unwrap();
        let scoped_snapshot = scoped_agy.snapshot.unwrap();
        assert_eq!(
            scoped_snapshot.capabilities.effort_support,
            EffortSupport::Unknown
        );
        assert_eq!(
            scoped_snapshot.capabilities.exact_model_efforts,
            Some(vec!["high".into()])
        );

        // Codex model-keyed scale remains unchanged.
        let mut codex_inputs = RoutingInputs {
            installed: Some(["codex".into()].into()),
            catalogs: BTreeMap::from([("codex".into(), vec!["gpt-6.2-sol".into()])]),
            provider_evidence: BTreeMap::from([(
                "codex".into(),
                ProviderEvidence::from_catalog_row(&json!({
                    "model_effort_scales": {"gpt-6.2-sol": ["low", "medium", "high"]},
                    "selectors": {},
                    "catalog_probe": "ok"
                }))
                .unwrap(),
            )]),
            ..Default::default()
        };
        let codex_route = allocate(
            &policy,
            "claude",
            "worker",
            Some("deep"),
            "read",
            None,
            &codex_inputs,
        )
        .unwrap();
        let codex_snapshot = codex_route.snapshot.unwrap();
        assert_eq!(
            codex_snapshot.capabilities.effort_support,
            EffortSupport::ReportedSupported
        );
        assert_eq!(
            codex_snapshot.capabilities.exact_model_efforts,
            Some(vec!["low".into(), "medium".into(), "high".into()])
        );
        codex_inputs.requested_effort = Some("xhigh".into());
        assert!(
            allocate(
                &policy,
                "claude",
                "worker",
                Some("deep"),
                "read",
                None,
                &codex_inputs,
            )
            .is_err()
        );
    }
    #[test]
    fn capability_freshness_keeps_reported_scope_and_selected_account_separate() {
        let policy = Policy::bundled().unwrap();
        let observed = json!({"schema":1,"source":"fixture-model-list",
            "account_alias":"work","endpoint":"https://models.example.invalid/v1",
            "observed_at":900,"expires_at":1100});
        let snapshot = |observation: Value, read_at: Option<u64>, account: Option<&str>| {
            let mut inputs = claude_inputs();
            let mut evidence =
                ProviderEvidence::from_catalog_row(&json!({"capability_evidence":observation}))
                    .unwrap();
            evidence.read_at = read_at;
            inputs.provider_evidence.insert("claude".into(), evidence);
            let mut route =
                allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
            // This pure projection fixture supplies a selected alias; it does
            // not attest a native account or endpoint producer.
            route.account = account.map(str::to_owned);
            route.snapshot = Some(
                route
                    .selection_snapshot(None, None, None, Some(&inputs))
                    .unwrap(),
            );
            route.freeze_snapshot().unwrap();
            route
        };
        for (read_at, expected) in [
            (Some(1000), CapabilityFreshness::ReportedFresh),
            (Some(1100), CapabilityFreshness::ReportedStale),
            (Some(899), CapabilityFreshness::Unknown),
            (None, CapabilityFreshness::Unknown),
        ] {
            let route = snapshot(observed.clone(), read_at, Some("work"));
            let cap = &route.snapshot.as_ref().unwrap().capabilities;
            assert_eq!(cap.freshness, expected);
            assert_eq!(cap.selected_account_matches, Some(true));
            assert_eq!(cap.account_alias.as_deref(), Some("work"));
            assert_eq!(cap.endpoint.as_deref(), observed["endpoint"].as_str());
            assert_eq!(route.snapshot.as_ref().unwrap().served_account, None);
        }
        let mismatch = snapshot(observed.clone(), Some(1000), Some("other"));
        let cap = &mismatch.snapshot.as_ref().unwrap().capabilities;
        assert_eq!(cap.freshness, CapabilityFreshness::ReportedFresh);
        assert_eq!(cap.selected_account_matches, Some(false));
        assert_eq!(
            snapshot(observed.clone(), Some(1000), None)
                .snapshot
                .unwrap()
                .capabilities
                .selected_account_matches,
            None
        );
        for field in ["account_alias", "endpoint", "observed_at", "expires_at"] {
            let mut incomplete = observed.clone();
            incomplete.as_object_mut().unwrap().remove(field);
            assert_eq!(
                snapshot(incomplete, Some(1000), Some("work"))
                    .snapshot
                    .unwrap()
                    .capabilities
                    .freshness,
                CapabilityFreshness::Unknown,
                "{field} cannot be inferred"
            );
        }
        let mut tampered = mismatch.clone();
        tampered
            .snapshot
            .as_mut()
            .unwrap()
            .capabilities
            .selected_account_matches = Some(true);
        assert!(tampered.freeze_snapshot().is_err());
        for (field, forged) in [
            ("freshness", json!("reported_stale")),
            ("account_alias", json!("other")),
            ("endpoint", json!("https://other.example.invalid")),
        ] {
            let mut tampered = serde_json::to_value(&mismatch).unwrap();
            tampered["snapshot"]["capabilities"][field] = forged;
            let mut tampered: Route = serde_json::from_value(tampered).unwrap();
            assert!(tampered.freeze_snapshot().is_err(), "{field} rebinding");
        }
        let mut unbound = serde_json::to_value(mismatch).unwrap();
        let cap = unbound["snapshot"]["capabilities"].as_object_mut().unwrap();
        for field in ["freshness", "evidence", "selected_account_matches"] {
            cap.remove(field);
        }
        let mut unbound: Route = serde_json::from_value(unbound).unwrap();
        assert!(unbound.freeze_snapshot().is_err());
    }
    #[test]
    fn legacy_composite_and_family_evidence_stay_unknown_without_a_producer() {
        let mut policy = Policy::bundled().unwrap();
        policy.tiers.insert(
            "routine".into(),
            vec![Candidate {
                provider: "pi".into(),
                model: "vendor/Orchestrator".into(),
                effort: "medium".into(),
                public_only: true,
                access: None,
                id: None,
            }],
        );
        let mut inputs = RoutingInputs {
            installed: Some(["pi".into()].into()),
            explicit_target: true,
            ..Default::default()
        };
        assert!(allocate(&policy, "codex", "worker", None, "read", None, &inputs).is_err());
        inputs.public_repository = true;
        let mut route = allocate(&policy, "codex", "worker", None, "read", None, &inputs).unwrap();
        let snapshot = route.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.model_family, None);
        assert_eq!(snapshot.family_evidence, "unknown");
        assert_eq!(snapshot.execution_profile, None);
        assert_eq!(snapshot.capabilities.effort_support, EffortSupport::Unknown);
        assert_eq!(snapshot.catalog.models_sha256, None);
        route.snapshot = None;
        route.freeze_snapshot().unwrap();
        let legacy = route.snapshot.as_ref().unwrap();
        assert_eq!(legacy.policy_sha256, None);
        assert_eq!(legacy.policy_schema, None);
        assert_eq!(legacy.configured, None);
        assert_eq!(legacy.served_model, None);
        assert!(allocate(&policy, "codex", "reviewer", None, "write", None, &inputs).is_err());
    }
    #[test]
    fn snapshots_reject_rebinding_served_replay_and_malformed_evidence() {
        let policy = Policy::bundled().unwrap();
        let route = allocate(
            &policy,
            "codex",
            "worker",
            None,
            "read",
            None,
            &claude_inputs(),
        )
        .unwrap();
        for change in ["account", "model", "effort", "access", "schema", "served"] {
            let mut altered = route.clone();
            match change {
                "account" => altered.account = Some("other".into()),
                "model" => altered.candidate.model = "claude-sonnet-5-7".into(),
                "effort" => altered.candidate.effort = "low".into(),
                "access" => altered.access = "write".into(),
                "schema" => altered.snapshot.as_mut().unwrap().schema = 2,
                _ => {
                    altered.snapshot.as_mut().unwrap().served_model =
                        Some("reported elsewhere".into())
                }
            }
            assert!(altered.freeze_snapshot().is_err(), "{change}");
        }
        let mut legacy = route.clone();
        legacy.snapshot = None;
        legacy.candidate.provider = "pi".into();
        legacy.candidate.model = format!("vendor/{}", "x".repeat(32768));
        assert!(
            legacy
                .freeze_snapshot()
                .unwrap_err()
                .message
                .contains("exceeds bounds")
        );
        let mut snapshot = serde_json::to_value(route.snapshot.unwrap()).unwrap();
        snapshot["new_authority"] = true.into();
        assert!(serde_json::from_value::<RouteSnapshot>(snapshot).is_err());
        let oversized_selectors: serde_json::Map<String, Value> = (0..2049)
            .map(|i| {
                (
                    format!("base-{i}"),
                    json!({"high": format!("base-{i}-high")}),
                )
            })
            .collect();
        let oversized_effort_map: serde_json::Map<String, Value> = (0..17)
            .map(|i| (format!("effort-{i}"), json!(format!("base-effort-{i}"))))
            .collect();
        for row in [
            json!({"catalog_age_seconds":-1}),
            json!({"effort_values":vec!["high";17]}),
            json!({"model_effort_scales":{"model":true}}),
            json!({"selectors":true}),
            json!({"selectors":{"gemini-4-carbon":true}}),
            json!({"selectors":{"gemini-4-carbon":{"high":true}}}),
            json!({"selectors":{"gemini-4-carbon":{"high":null}}}),
            json!({"selectors":{"gemini-4-carbon":{"high":""}}}),
            json!({"selectors":{"gemini-4-carbon":{"high":"bad\nselector"}}}),
            json!({"selectors":{"gemini-4-carbon":{"bad\neffort":"gemini-4-carbon-high"}}}),
            json!({"selectors":{"":{"high":"gemini-4-carbon-high"}}}),
            json!({"selectors":{"gemini-4-carbon":Value::Object(oversized_effort_map)}}),
            json!({"selectors":Value::Object(oversized_selectors)}),
            json!({"version":"bad\nversion"}),
            json!({"capability_evidence":{"schema":2,"source":"fixture"}}),
            json!({"capability_evidence":{"schema":1,"source":"fixture","observed_at":10,"expires_at":10}}),
            json!({"capability_evidence":{"schema":1,"source":"fixture","account_alias":"private/home"}}),
            json!({"capability_evidence":{"schema":1,"source":"fixture","endpoint":concat!("https://user:", "password", "@example.invalid")}}),
            json!({"capability_evidence":{"schema":1,"source":"fixture","endpoint":"https://example.invalid/?private=value"}}),
            json!({"capability_evidence":{"schema":1,"source":"fixture","expires_at":-1}}),
        ] {
            assert!(ProviderEvidence::from_catalog_row(&row).is_err(), "{row}");
        }
    }
}
