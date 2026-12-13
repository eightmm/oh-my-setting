//! Shared spend projection. Callers supply canonical operation/intent snapshots
//! under their admission lock; this pure calculation grants no launch authority.
use super::usage::{AccountedCall, Cost, Phase, Projection};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
pub struct Limit {
    pub max: u64,
    pub per_call: u64,
}
#[derive(Clone, Copy, Debug)]
pub struct Policy {
    pub tokens: Option<Limit>,
    pub cost_microusd: Option<Limit>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Commitment {
    pub tokens: u64,
    pub cost_microusd: u64,
    pub conflicts: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid(&'static str),
    Conflict,
    Overflow,
    Exhausted(&'static str),
}
impl Error {
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Conflict | Self::Exhausted(_) => 3,
            _ => 2,
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) => write!(f, "invalid usage budget: {message}"),
            Self::Conflict => write!(f, "conflicting provider usage receipts"),
            Self::Overflow => write!(f, "usage arithmetic overflow"),
            Self::Exhausted(key) => write!(f, "{key} admission budget exhausted"),
        }
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;

impl Policy {
    pub fn validate(&self) -> Result<()> {
        if self.tokens.is_none() && self.cost_microusd.is_none() {
            return Err(Error::Invalid("at least one total cap is required"));
        }
        for limit in [self.tokens, self.cost_microusd].into_iter().flatten() {
            if limit.per_call == 0 || limit.per_call > limit.max {
                return Err(Error::Invalid(
                    "cap requires a positive per-call reservation within the cap",
                ));
            }
        }
        Ok(())
    }
    pub fn check_after(&self, after: Commitment) -> Result<()> {
        self.validate()?;
        if after.conflicts != 0 {
            return Err(Error::Conflict);
        }
        for (limit, used, key) in [
            (self.tokens, after.tokens, "tokens"),
            (self.cost_microusd, after.cost_microusd, "cost_microusd"),
        ] {
            if limit.is_some_and(|limit| used > limit.max) {
                return Err(Error::Exhausted(key));
            }
        }
        Ok(())
    }
    /// A fresh logical operation has no physical identity yet. Its escrow is
    /// later replaced by the first physical claim, rather than added twice.
    pub fn admit_next_logical(&self, current: Commitment) -> Result<()> {
        self.check_after(current)?;
        let reserve = |used: u64, limit: Option<Limit>, key| -> Result<u64> {
            match limit {
                Some(limit) => used
                    .checked_add(limit.per_call)
                    .ok_or(Error::Exhausted(key)),
                None => Ok(used),
            }
        };
        self.check_after(Commitment {
            tokens: reserve(current.tokens, self.tokens, "tokens")?,
            cost_microusd: reserve(current.cost_microusd, self.cost_microusd, "cost_microusd")?,
            ..current
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationState {
    Active,
    Settled,
    RefusedBeforeInvocation,
}
#[derive(Clone, Copy, Debug)]
pub struct Operation<'a> {
    pub id: &'a str,
    pub state: OperationState,
}
/// An outstanding physical intent, including one published before its receipt.
/// Equal call/operation identities join once; a changed operation is a conflict.
#[derive(Clone, Copy, Debug)]
pub struct PhysicalClaim<'a> {
    pub call_id: &'a str,
    pub operation_id: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Main,
    Planner,
    Worker,
    CandidateReview,
    FinalReview,
    Consultation,
    Council,
    Repair,
    Fallback,
}

/// Canonical owner snapshot. A retry on another provider still belongs to
/// the same operation and role.
#[derive(Clone, Copy, Debug)]
pub struct ScopedOperation<'a> {
    pub owner_id: &'a str,
    pub role: Role,
    pub operation: Operation<'a>,
}

#[derive(Clone, Copy, Debug)]
pub struct ScopedClaim<'a> {
    pub owner_id: &'a str,
    pub role: Role,
    pub claim: PhysicalClaim<'a>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RoleLimits {
    pub calls: Option<u64>,
    pub tokens: Option<u64>,
    pub cost_microusd: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ScopedPolicy<'a> {
    pub owner_id: &'a str,
    pub spend: Policy,
    pub max_calls: u64,
    /// Each distinct final-review operation can occupy one required seat.
    /// Its retries spend calls while leaving the other seats available.
    pub final_review_seats: u64,
    pub role_limits: BTreeMap<Role, RoleLimits>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoleCommitment {
    /// Distinct operations holding an escrow or at least one physical call.
    pub operations: u64,
    /// Each physical call counts once. An operation without calls holds one
    /// slot until a pre-invocation refusal is proven.
    pub calls: u64,
    pub tokens: u64,
    pub cost_microusd: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopedSummary {
    pub total: Summary,
    pub by_role: BTreeMap<Role, RoleCommitment>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dimension {
    pub measured: u64,
    pub reports: u64,
    pub settled: u64,
    pub active_reserved: u64,
    pub unresolved_reserved: u64,
    pub committed: u64,
    pub unknown_operations: u64,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub tokens: Dimension,
    pub cost_microusd: Dimension,
    pub physical_calls: u64,
    pub intent_only_calls: u64,
    pub conflicts: u64,
    pub provider_estimate_calls: u64,
}
impl Summary {
    pub fn commitment(&self) -> Commitment {
        Commitment {
            tokens: self.tokens.committed,
            cost_microusd: self.cost_microusd.committed,
            conflicts: self.conflicts,
        }
    }
}
fn add(to: &mut u64, n: u64) -> Result<()> {
    *to = to.checked_add(n).ok_or(Error::Overflow)?;
    Ok(())
}
impl Dimension {
    fn observe(
        &mut self,
        active: bool,
        known: bool,
        measured: u64,
        reserved: u64,
        reports: u64,
    ) -> Result<u64> {
        add(&mut self.measured, measured)?;
        add(&mut self.reports, reports)?;
        let commitment = if !active && known {
            measured
        } else {
            measured.max(reserved)
        };
        add(&mut self.committed, commitment)?;
        if active {
            add(&mut self.active_reserved, commitment)?;
        } else if known {
            add(&mut self.settled, measured)?;
        } else {
            add(&mut self.unresolved_reserved, commitment)?;
        }
        if !known {
            add(&mut self.unknown_operations, 1)?;
        }
        Ok(commitment)
    }
}
fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 160
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
}

pub fn project(
    policy: &Policy,
    usage: &Projection,
    operations: &[Operation<'_>],
    claims: &[PhysicalClaim<'_>],
) -> Result<Summary> {
    calculate(
        policy,
        usage,
        operations.iter().copied(),
        claims.iter().copied(),
        |_, _| Ok(()),
    )
}
/// Tests the complete after-projection, including a fresh retry's own claim.
/// It never reserves resources, writes an intent or invokes an executor.
pub fn admit_candidate(
    policy: &Policy,
    usage: &Projection,
    operations: &[Operation<'_>],
    claims: &[PhysicalClaim<'_>],
    candidate: PhysicalClaim<'_>,
) -> Result<Summary> {
    if !operations
        .iter()
        .any(|op| op.id == candidate.operation_id && op.state == OperationState::Active)
    {
        return Err(Error::Invalid("candidate operation is not active"));
    }
    let after = calculate(
        policy,
        usage,
        operations.iter().copied(),
        claims.iter().copied().chain([candidate]),
        |_, _| Ok(()),
    )?;
    policy.check_after(after.commitment())?;
    Ok(after)
}

impl RoleCommitment {
    fn accumulate(&mut self, other: Self) -> Result<()> {
        add(&mut self.operations, other.operations)?;
        add(&mut self.calls, other.calls)?;
        add(&mut self.tokens, other.tokens)?;
        add(&mut self.cost_microusd, other.cost_microusd)
    }
}

impl ScopedPolicy<'_> {
    fn validate(&self) -> Result<()> {
        if !identifier(self.owner_id) || self.final_review_seats > self.max_calls {
            return Err(Error::Invalid("invalid owner or final review allowance"));
        }
        for cap in self.role_limits.values() {
            if (cap.tokens.is_some() && self.spend.tokens.is_none())
                || (cap.cost_microusd.is_some() && self.spend.cost_microusd.is_none())
            {
                return Err(Error::Invalid("role limit requires a per-call reservation"));
            }
        }
        // The required seats must fit even before the first operation. Use the
        // same per-call reservations and role caps as candidate admission.
        match self.check_after(&ScopedSummary::default()) {
            Err(Error::Exhausted(_)) => {
                Err(Error::Invalid("caps cannot fund required final review"))
            }
            result => result,
        }
    }

    fn check_after(&self, after: &ScopedSummary) -> Result<()> {
        let review = after
            .by_role
            .get(&Role::FinalReview)
            .copied()
            .unwrap_or_default();
        let remaining = self.final_review_seats.saturating_sub(review.operations);
        let floor = |limit: Option<Limit>| {
            remaining
                .checked_mul(limit.map_or(0, |limit| limit.per_call))
                .ok_or(Error::Overflow)
        };
        let allowance = RoleCommitment {
            calls: remaining,
            tokens: floor(self.spend.tokens)?,
            cost_microusd: floor(self.spend.cost_microusd)?,
            ..Default::default()
        };
        let mut total = allowance;
        for used in after.by_role.values() {
            total.accumulate(*used)?;
        }
        if total.calls > self.max_calls {
            return Err(Error::Exhausted("calls"));
        }
        self.spend.check_after(Commitment {
            tokens: total.tokens,
            cost_microusd: total.cost_microusd,
            conflicts: after.total.conflicts,
        })?;
        for (role, cap) in &self.role_limits {
            let mut used = after.by_role.get(role).copied().unwrap_or_default();
            if *role == Role::FinalReview {
                used.accumulate(allowance)?;
            }
            for (limit, amount, key) in [
                (cap.calls, used.calls, "role calls"),
                (cap.tokens, used.tokens, "role tokens"),
                (cap.cost_microusd, used.cost_microusd, "role cost_microusd"),
            ] {
                if limit.is_some_and(|max| amount > max) {
                    return Err(Error::Exhausted(key));
                }
            }
        }
        Ok(())
    }
}

/// Projects one owner's complete operation and claim snapshots. Usage may
/// cover other owners. Receipts for included operations require an explicit
/// matching claim because a receipt alone does not attest an owner or role.
/// A zero-call consultation observation adds no operation or claim of its own.
/// The returned totals describe current commitments, excluding future seats.
pub fn project_scoped(
    policy: &ScopedPolicy<'_>,
    usage: &Projection,
    operations: &[ScopedOperation<'_>],
    claims: &[ScopedClaim<'_>],
) -> Result<ScopedSummary> {
    calculate_scoped(policy, usage, operations, claims, None)
}

/// Checks the hypothetical after-state, including outstanding final-review
/// seats. An overspend in any role blocks admission, including final review.
/// Competing candidates must be rechecked against the caller's latest
/// serialized snapshot.
pub fn admit_scoped_candidate(
    policy: &ScopedPolicy<'_>,
    usage: &Projection,
    operations: &[ScopedOperation<'_>],
    claims: &[ScopedClaim<'_>],
    candidate: ScopedClaim<'_>,
) -> Result<ScopedSummary> {
    let after = calculate_scoped(policy, usage, operations, claims, Some(candidate))?;
    policy.check_after(&after)?;
    Ok(after)
}

fn calculate_scoped(
    policy: &ScopedPolicy<'_>,
    usage: &Projection,
    operations: &[ScopedOperation<'_>],
    claims: &[ScopedClaim<'_>],
    candidate: Option<ScopedClaim<'_>>,
) -> Result<ScopedSummary> {
    policy.validate()?;
    let mut bindings = BTreeMap::new();
    for op in operations {
        if op.owner_id != policy.owner_id {
            return Err(Error::Conflict);
        }
        if bindings.insert(op.operation.id, op).is_some() {
            return Err(Error::Invalid("duplicate scoped operation identity"));
        }
    }
    let all = claims.iter().copied().chain(candidate);
    for scoped in all.clone() {
        let op = bindings
            .get(scoped.claim.operation_id)
            .ok_or(Error::Invalid("claim operation is missing"))?;
        if scoped.owner_id != op.owner_id || scoped.role != op.role {
            return Err(Error::Conflict);
        }
    }
    if candidate
        .is_some_and(|c| bindings[c.claim.operation_id].operation.state != OperationState::Active)
    {
        return Err(Error::Invalid("candidate operation is not active"));
    }
    let recorded: BTreeSet<_> = claims
        .iter()
        .map(|s| (s.claim.operation_id, s.claim.call_id))
        .collect();
    let mut by_role = BTreeMap::<Role, RoleCommitment>::new();
    let total = calculate(
        &policy.spend,
        usage,
        operations.iter().map(|s| s.operation),
        all.map(|s| s.claim),
        |id, used| {
            by_role
                .entry(bindings[id].role)
                .or_default()
                .accumulate(used)
        },
    )?;
    for call in &usage.calls {
        let id = &call.receipt.identity;
        if bindings.contains_key(id.operation_id.as_str())
            && !recorded.contains(&(id.operation_id.as_str(), id.call_id.as_str()))
        {
            return Err(Error::Invalid("receipt lacks a scoped physical claim"));
        }
    }
    Ok(ScopedSummary { total, by_role })
}

fn calculate<'a>(
    policy: &Policy,
    usage: &'a Projection,
    operations: impl Iterator<Item = Operation<'a>>,
    claims: impl Iterator<Item = PhysicalClaim<'a>>,
    mut account: impl FnMut(&str, RoleCommitment) -> Result<()>,
) -> Result<Summary> {
    policy.validate()?;
    let mut by_operation = BTreeMap::new();
    for operation in operations {
        if !identifier(operation.id)
            || by_operation
                .insert(
                    operation.id,
                    (
                        operation.state,
                        BTreeMap::<&str, Option<&AccountedCall>>::new(),
                    ),
                )
                .is_some()
        {
            return Err(Error::Invalid("invalid or duplicate operation identity"));
        }
    }
    let mut identities = BTreeMap::new();
    for call in &usage.calls {
        let identity = &call.receipt.identity;
        if !identifier(&identity.call_id)
            || !identifier(&identity.operation_id)
            || identities
                .insert(identity.call_id.as_str(), identity.operation_id.as_str())
                .is_some()
        {
            return Err(Error::Invalid(
                "invalid or duplicate physical call identity",
            ));
        }
        if let Some((_, calls)) = by_operation.get_mut(identity.operation_id.as_str()) {
            calls.insert(identity.call_id.as_str(), Some(call));
        }
    }
    for claim in claims {
        if !identifier(claim.call_id) || !identifier(claim.operation_id) {
            return Err(Error::Invalid("invalid physical claim identity"));
        }
        if identities
            .get(claim.call_id)
            .is_some_and(|operation| *operation != claim.operation_id)
        {
            return Err(Error::Conflict);
        }
        identities.insert(claim.call_id, claim.operation_id);
        let (_, calls) = by_operation
            .get_mut(claim.operation_id)
            .ok_or(Error::Invalid("claim operation is missing"))?;
        calls.entry(claim.call_id).or_insert(None);
    }
    let mut summary = Summary::default();
    for (id, (state, calls)) in by_operation {
        add(&mut summary.physical_calls, calls.len() as u64)?;
        let refused = calls.is_empty() && state == OperationState::RefusedBeforeInvocation;
        let mut commitment = RoleCommitment {
            operations: u64::from(!refused),
            calls: (calls.len() as u64).max(u64::from(!refused)),
            ..Default::default()
        };
        let active = state == OperationState::Active;
        let complete = refused
            || !calls.is_empty()
                && calls.values().all(|call| {
                    call.is_some_and(|call| call.receipt.phase == Phase::Final && !call.conflict)
                });
        for call in calls.values().flatten() {
            if call.conflict {
                add(&mut summary.conflicts, 1)?;
            }
            if matches!(call.receipt.cost, Cost::ProviderEstimate(_)) {
                add(&mut summary.provider_estimate_calls, 1)?;
            }
        }
        add(
            &mut summary.intent_only_calls,
            calls.values().filter(|call| call.is_none()).count() as u64,
        )?;
        for (limit, dimension, tokens, committed) in [
            (
                policy.tokens,
                &mut summary.tokens,
                true,
                &mut commitment.tokens,
            ),
            (
                policy.cost_microusd,
                &mut summary.cost_microusd,
                false,
                &mut commitment.cost_microusd,
            ),
        ] {
            let reserve = limit.map_or(0, |limit| limit.per_call);
            let mut measured = 0;
            let mut liability = 0;
            let mut reports = 0;
            for call in calls.values() {
                let amount = call.and_then(|call| {
                    if tokens {
                        call.tokens
                    } else {
                        call.cost_microusd
                    }
                });
                if let Some(amount) = amount {
                    add(&mut measured, amount)?;
                    add(&mut reports, 1)?;
                }
                let final_ =
                    call.is_some_and(|call| call.receipt.phase == Phase::Final && !call.conflict);
                add(
                    &mut liability,
                    match (final_, amount) {
                        (true, Some(amount)) => amount,
                        (_, amount) => amount.unwrap_or(0).max(reserve),
                    },
                )?;
            }
            if calls.is_empty() || active {
                liability = liability.max(reserve);
            }
            *committed = dimension.observe(
                active,
                complete && reports == calls.len() as u64,
                measured,
                liability,
                reports,
            )?;
        }
        account(id, commitment)?;
    }
    Ok(summary)
}
