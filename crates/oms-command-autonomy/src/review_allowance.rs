//! Opt-in whole-goal final reviewer allowance (I-05 first prerequisite).
//!
//! A version-1 contract reserves every required final-review seat for one exact
//! owner, goal and frozen policy, apart from worker, candidate review and repair
//! units. The durable form is append-only progress rows folded per owner; the
//! caller holds the progress lock across fold, decision and append, so
//! concurrent claims see each other's commitments. Units share the
//! `budget_units` vocabulary of `goal::spent_attempts`/`candidate::spent`, whose
//! row kinds these never match, and nothing here changes their cycle cap.
//!
//! Each non-final-review unit lives in exactly one [`Usage`] bucket; the
//! reserved seats belong to the reservation before and after settlement, so
//! nothing is counted twice or refunded. Checks take `&` inputs and never
//! charge. Feasibility is reserved, not a live provider slot: the caller
//! reobserves capacity before the actual review.
use crate::{Error, Result, require, value};
use oms_command_plan::candidate_review::model_family;
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const VERSION: u64 = 1;
pub const RESERVED: &str = "autopilot-final-review-allowance-reserved";
pub const SETTLED: &str = "autopilot-final-review-allowance-settled";
/// Settlement outcome that returns an unknown charge before any spawn.
const RELEASED: &str = "released";
/// Served families `candidate_review::model_family` can prove.
pub const FAMILIES: [&str; 3] = ["anthropic", "google", "openai"];
const MAX_UNITS: u64 = 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contract {
    pub owner_id: String,
    pub goal_sha256: String,
    pub policy_sha256: String,
    /// Whole-goal lifetime allowance including the final-review seats.
    pub budget_units: u64,
    /// One unit and one distinct independent family per required seat.
    pub final_review_seats: u64,
    /// Approved independent whole-change reviewer families (sorted, unique).
    pub reviewer_families: Vec<String>,
}

impl Contract {
    pub fn to_value(&self) -> Value {
        json!({"version":VERSION,"owner_id":self.owner_id,"goal_sha256":self.goal_sha256,
            "policy_sha256":self.policy_sha256,"budget_units":self.budget_units,
            "final_review_seats":self.final_review_seats,"reviewer_families":self.reviewer_families})
    }

    pub fn parse(v: &Value) -> Result<Self> {
        value::keys(
            v,
            &[
                "version",
                "owner_id",
                "goal_sha256",
                "policy_sha256",
                "budget_units",
                "final_review_seats",
                "reviewer_families",
            ],
            &[],
        )?;
        require(
            v["version"] == VERSION,
            "unsupported final review allowance version",
        )?;
        let families = v["reviewer_families"]
            .as_array()
            .ok_or_else(|| Error::new(2, "reviewer families must be a list"))?
            .iter()
            .map(|f| f.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| Error::new(2, "reviewer families must be strings"))?;
        let contract = Self {
            owner_id: value::text(v, "owner_id").into(),
            goal_sha256: value::text(v, "goal_sha256").into(),
            policy_sha256: value::text(v, "policy_sha256").into(),
            budget_units: value::integer(&v["budget_units"], 1, MAX_UNITS, "budget units")?,
            final_review_seats: value::integer(&v["final_review_seats"], 1, 3, "seats")?,
            reviewer_families: families,
        };
        contract.check()?;
        Ok(contract)
    }

    fn check(&self) -> Result<()> {
        let families = self.reviewer_families.iter().map(String::as_str);
        require(
            value::id(&self.owner_id, 160)
                && value::digest(&self.goal_sha256)
                && value::digest(&self.policy_sha256)
                && (1..=MAX_UNITS).contains(&self.budget_units)
                && (1..=3).contains(&self.final_review_seats)
                && self.final_review_seats <= self.budget_units
                && self.reviewer_families.windows(2).all(|w| w[0] < w[1])
                && families.clone().all(|f| FAMILIES.contains(&f))
                && u64::try_from(self.reviewer_families.len())
                    .is_ok_and(|n| n >= self.final_review_seats),
            "malformed final review allowance contract",
        )
    }

    pub fn sha256(&self) -> Result<String> {
        Ok(value::hash(value::canonical(&self.to_value())?))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Retained,
    InFlight,
    Fallback,
    Repair,
    Integrator,
}

/// A writer family that contributed or may contribute to the goal tree;
/// `None` is unknown authorship, which never counts as independent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    pub role: Role,
    pub family: Option<String>,
}

impl Author {
    pub fn from_route(role: Role, provider: &str, model: &str) -> Self {
        Self {
            role,
            family: model_family(provider, model).map(str::to_owned),
        }
    }
}

/// Current goal projection excluding final-review seats.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Settled worker, candidate review and repair units.
    pub spent_units: u64,
    /// Outcome unknown; the commitment is retained.
    pub unknown_units: u64,
    /// Reserved or dispatched, including existing candidate reservations.
    pub active_units: u64,
    /// Future permitted bounds already admitted (pending seats, repair).
    pub future_units: u64,
    pub writers: Vec<Author>,
}

impl Usage {
    pub fn committed(&self) -> Option<u64> {
        self.spent_units
            .checked_add(self.unknown_units)?
            .checked_add(self.active_units)?
            .checked_add(self.future_units)
    }

    /// Usage after recording an admitted claim as active.
    #[cfg(test)]
    fn with_claim(&self, claim: &Claim) -> Option<Self> {
        let mut next = self.clone();
        next.active_units = next.active_units.checked_add(claim.budget_units)?;
        next.writers.extend(claim.writers.iter().cloned());
        Some(next)
    }
}

/// A new writer claim: its full unit bound (worker plus its own candidate
/// review/repair bound) and every family it may use, including fallbacks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub budget_units: u64,
    pub writers: Vec<Author>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decline {
    ContractChanged,
    FinalReviewSettled,
    InvalidClaim,
    ArithmeticOverflow,
    BudgetExhausted { needed: u64, budget: u64 },
    FinalReviewAllowance { needed: u64, budget: u64 },
    UnknownWriterFamily(Role),
    NoIndependentReviewer { required: u64, eligible: u64 },
}

impl Decline {
    pub fn code(&self) -> &'static str {
        match self {
            Self::ContractChanged => "final-review-contract-changed",
            Self::FinalReviewSettled => "final-review-already-settled",
            Self::InvalidClaim => "writer-claim-invalid",
            Self::ArithmeticOverflow => "allowance-arithmetic-overflow",
            Self::BudgetExhausted { .. } => "goal-budget-exhausted",
            Self::FinalReviewAllowance { .. } => "final-review-allowance-insufficient",
            Self::UnknownWriterFamily(_) => "writer-family-unknown",
            Self::NoIndependentReviewer { .. } => "independent-reviewer-unavailable",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Blocked,
    Unknown,
}

impl Outcome {
    fn text(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Blocked => "blocked",
            Self::Unknown => "unknown",
        }
    }
    fn parse(raw: &str) -> Result<Self> {
        Ok(match raw {
            "passed" => Self::Passed,
            "blocked" => Self::Blocked,
            "unknown" => Self::Unknown,
            _ => return Err(Error::new(2, "unknown final review outcome")),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    pub settlement_id: String,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reservation {
    pub contract: Contract,
    pub contract_sha256: String,
    pub supersedes: Option<String>,
    pub settlement: Option<Settlement>,
}

fn conflict(message: &str) -> Error {
    Error::new(3, message)
}

impl Reservation {
    /// Folds this owner's rows in order. An unknown settlement may be
    /// reconciled once to a terminal outcome under the same id, and a stale
    /// unknown replay of that id is a no-op; the charge is the full seat count
    /// either way.
    pub fn fold(rows: &[Value], owner_id: &str) -> Result<Option<Self>> {
        let mut current: Option<Self> = None;
        for row in rows.iter().filter(|row| row["owner_id"] == owner_id) {
            match value::text(row, "kind") {
                RESERVED => {
                    value::keys(
                        row,
                        &[
                            "schema",
                            "kind",
                            "owner_id",
                            "contract",
                            "contract_sha256",
                            "supersedes",
                        ],
                        &["ts"],
                    )?;
                    let contract = Contract::parse(&row["contract"])?;
                    let sha = contract.sha256()?;
                    let supersedes = row["supersedes"].as_str().map(str::to_owned);
                    require(
                        row["schema"] == 1
                            && contract.owner_id == owner_id
                            && row["contract_sha256"] == sha
                            && (row["supersedes"].is_null() || supersedes.is_some()),
                        "malformed final review allowance reservation",
                    )?;
                    if let Some(previous) = &current {
                        require(
                            previous.settlement.is_none()
                                && supersedes.as_deref() == Some(previous.contract_sha256.as_str())
                                && contract.goal_sha256 == previous.contract.goal_sha256,
                            "final review allowance contract changed without a checked successor",
                        )?;
                    } else {
                        require(
                            supersedes.is_none(),
                            "final review allowance successor has no original reservation",
                        )?;
                    }
                    current = Some(Self {
                        contract,
                        contract_sha256: sha,
                        supersedes,
                        settlement: None,
                    });
                }
                SETTLED => {
                    value::keys(
                        row,
                        &[
                            "schema",
                            "kind",
                            "owner_id",
                            "contract_sha256",
                            "settlement_id",
                            "outcome",
                        ],
                        &["ts", "dispatch_operation_id"],
                    )?;
                    let reservation = current
                        .as_mut()
                        .ok_or_else(|| conflict("final review settlement has no reservation"))?;
                    let settlement_id = value::text(row, "settlement_id");
                    let dispatch = &row["dispatch_operation_id"];
                    require(
                        row["schema"] == 1
                            && row["contract_sha256"] == reservation.contract_sha256
                            && value::id(settlement_id, 160)
                            && (dispatch.is_null()
                                || dispatch.as_str().is_some_and(|d| value::id(d, 160))),
                        "malformed final review settlement",
                    )?;
                    if row["outcome"] == RELEASED {
                        reservation.release(settlement_id)?;
                    } else {
                        reservation.settle(Settlement {
                            settlement_id: settlement_id.into(),
                            outcome: Outcome::parse(value::text(row, "outcome"))?,
                        })?;
                    }
                }
                _ => {}
            }
        }
        Ok(current)
    }

    /// Returns `None` if accepted without change (replay).
    fn settle(&mut self, next: Settlement) -> Result<Option<()>> {
        match &self.settlement {
            None => {}
            Some(prior)
                if *prior == next
                    || prior.settlement_id == next.settlement_id
                        && next.outcome == Outcome::Unknown =>
            {
                return Ok(None);
            }
            Some(prior)
                if prior.settlement_id == next.settlement_id
                    && prior.outcome == Outcome::Unknown => {}
            Some(_) => return Err(conflict("final review allowance was already consumed")),
        }
        self.settlement = Some(next);
        Ok(Some(()))
    }

    /// Row to append for first binding, or `None` on re-entry with the same
    /// contract (the original reservation and settlement stand).
    pub fn bind_row(rows: &[Value], contract: &Contract) -> Result<Option<Value>> {
        contract.check()?;
        match Self::fold(rows, &contract.owner_id)? {
            Some(existing) if existing.contract == *contract => Ok(None),
            Some(_) => Err(conflict(
                "final review allowance policy or seats changed; supply a checked successor contract",
            )),
            None => Ok(Some(reserve_row(contract, None)?)),
        }
    }

    /// A successor contract must name the digest it supersedes, keep owner
    /// and goal, precede settlement and stay feasible for current usage.
    #[cfg(test)]
    fn replace_row(
        rows: &[Value],
        next: &Contract,
        supersedes: &str,
        usage: &Usage,
    ) -> Result<Value> {
        next.check()?;
        let current = Self::fold(rows, &next.owner_id)?
            .ok_or_else(|| conflict("no final review allowance to supersede"))?;
        require(
            current.contract_sha256 == supersedes
                && current.settlement.is_none()
                && current.contract.goal_sha256 == next.goal_sha256
                && current.contract != *next,
            "final review allowance successor does not match its reservation",
        )?;
        let candidate = Self {
            contract: next.clone(),
            contract_sha256: next.sha256()?,
            supersedes: Some(supersedes.into()),
            settlement: None,
        };
        candidate
            .admit_final_review(usage)
            .map_err(|d| conflict(d.code()))?;
        reserve_row(next, Some(supersedes))
    }

    /// Clears an unknown charge of exactly this review. Only a refusal
    /// confirmed before any provider process started may release it.
    fn release(&mut self, settlement_id: &str) -> Result<()> {
        require(
            self.settlement.as_ref().is_some_and(|prior| {
                prior.settlement_id == settlement_id && prior.outcome == Outcome::Unknown
            }),
            "only an unknown charge of the same final review is released",
        )?;
        self.settlement = None;
        Ok(())
    }

    /// Row releasing the unknown charge of `settlement_id` after a confirmed
    /// pre-spawn refusal; a passed, blocked or other charge is refused.
    pub fn release_row(&self, settlement_id: &str) -> Result<Value> {
        self.clone().release(settlement_id)?;
        Ok(
            json!({"schema":1,"kind":SETTLED,"owner_id":self.contract.owner_id,
            "contract_sha256":self.contract_sha256,"settlement_id":settlement_id,
            "outcome":RELEASED,"ts":value::now()}),
        )
    }

    /// Row to append for the final review settlement, or `None` on replay.
    pub fn settle_row(&self, settlement_id: &str, outcome: Outcome) -> Result<Option<Value>> {
        require(value::id(settlement_id, 160), "malformed settlement id")?;
        let mut next = self.clone();
        Ok(next
            .settle(Settlement {
                settlement_id: settlement_id.into(),
                outcome,
            })?
            .map(|()| {
                json!({"schema":1,"kind":SETTLED,"owner_id":self.contract.owner_id,
                    "contract_sha256":self.contract_sha256,"settlement_id":settlement_id,
                    "outcome":outcome.text(),"ts":value::now()})
            }))
    }

    /// Read-only check before every new writer claim or launch.
    pub fn admit_writer(
        &self,
        frozen: &Contract,
        usage: &Usage,
        claim: &Claim,
    ) -> std::result::Result<(), Decline> {
        if *frozen != self.contract {
            return Err(Decline::ContractChanged);
        }
        if self.settlement.is_some() {
            return Err(Decline::FinalReviewSettled);
        }
        if claim.budget_units == 0 || claim.writers.is_empty() {
            return Err(Decline::InvalidClaim);
        }
        let budget = self.contract.budget_units;
        let alone = usage
            .committed()
            .and_then(|n| n.checked_add(claim.budget_units))
            .ok_or(Decline::ArithmeticOverflow)?;
        let needed = alone
            .checked_add(self.contract.final_review_seats)
            .ok_or(Decline::ArithmeticOverflow)?;
        if alone > budget {
            return Err(Decline::BudgetExhausted {
                needed: alone,
                budget,
            });
        }
        if needed > budget {
            return Err(Decline::FinalReviewAllowance { needed, budget });
        }
        self.eligible(usage.writers.iter().chain(&claim.writers))
            .map(drop)
    }

    /// Read-only check before the final review; returns the families still
    /// eligible for its seats.
    pub fn admit_final_review(&self, usage: &Usage) -> std::result::Result<Vec<String>, Decline> {
        if self.settlement.is_some() {
            return Err(Decline::FinalReviewSettled);
        }
        let budget = self.contract.budget_units;
        let needed = usage
            .committed()
            .and_then(|n| n.checked_add(self.contract.final_review_seats))
            .ok_or(Decline::ArithmeticOverflow)?;
        if needed > budget {
            return Err(Decline::FinalReviewAllowance { needed, budget });
        }
        self.eligible(usage.writers.iter())
    }

    fn eligible<'a>(
        &self,
        writers: impl Iterator<Item = &'a Author>,
    ) -> std::result::Result<Vec<String>, Decline> {
        let mut used = BTreeSet::new();
        for author in writers {
            // A provider name or unproven label must not pass as independent.
            used.insert(
                author
                    .family
                    .as_deref()
                    .filter(|f| FAMILIES.contains(f))
                    .ok_or(Decline::UnknownWriterFamily(author.role))?,
            );
        }
        let eligible = self
            .contract
            .reviewer_families
            .iter()
            .filter(|f| !used.contains(f.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        let count = u64::try_from(eligible.len()).map_err(|_| Decline::ArithmeticOverflow)?;
        if count < self.contract.final_review_seats {
            return Err(Decline::NoIndependentReviewer {
                required: self.contract.final_review_seats,
                eligible: count,
            });
        }
        Ok(eligible)
    }
}

fn reserve_row(contract: &Contract, supersedes: Option<&str>) -> Result<Value> {
    Ok(
        json!({"schema":1,"kind":RESERVED,"owner_id":contract.owner_id,"contract":contract.to_value(),
        "contract_sha256":contract.sha256()?,"supersedes":supersedes,"ts":value::now()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn contract(budget: u64, seats: u64, families: &[&str]) -> Contract {
        Contract {
            owner_id: "ap_fixture".into(),
            goal_sha256: value::hash("fixture-goal"),
            policy_sha256: value::hash("fixture-policy"),
            budget_units: budget,
            final_review_seats: seats,
            reviewer_families: families.iter().map(|f| (*f).into()).collect(),
        }
    }
    fn author(role: Role, family: &str) -> Author {
        Author {
            role,
            family: Some(family.into()),
        }
    }
    fn worker(units: u64, family: &str) -> Claim {
        Claim {
            budget_units: units,
            writers: vec![author(Role::InFlight, family)],
        }
    }
    fn bound(c: &Contract) -> (Vec<Value>, Reservation) {
        let rows = vec![Reservation::bind_row(&[], c).unwrap().unwrap()];
        let r = Reservation::fold(&rows, &c.owner_id).unwrap().unwrap();
        (rows, r)
    }

    #[test]
    fn two_writer_goal_declines_worker_that_would_starve_final_review() {
        let c = contract(6, 1, &FAMILIES);
        let (_, r) = bound(&c);
        // Codex and Claude writers each spent a worker and a candidate review unit.
        let usage = Usage {
            spent_units: 4,
            writers: vec![
                author(Role::Retained, "openai"),
                author(Role::Retained, "anthropic"),
            ],
            ..Usage::default()
        };
        let claim = worker(2, "openai");
        assert!(usage.committed().unwrap() + claim.budget_units <= c.budget_units);
        assert_eq!(
            r.admit_writer(&c, &usage, &claim),
            Err(Decline::FinalReviewAllowance {
                needed: 7,
                budget: 6
            })
        );
        assert_eq!(r.admit_final_review(&usage), Ok(vec!["google".into()]));
        assert_eq!(r.admit_writer(&c, &usage, &worker(1, "openai")), Ok(()));
    }

    #[test]
    fn concurrent_admissions_cannot_consume_reserved_allowance() {
        let c = contract(10, 2, &FAMILIES);
        let (_, r) = bound(&c);
        // Stand-in for the progress lock the integrator holds over fold+append.
        let usage = Arc::new(Mutex::new(Usage::default()));
        let admitted = std::thread::scope(|s| {
            (0..8)
                .map(|_| {
                    s.spawn(|| {
                        let mut guard = usage.lock().unwrap();
                        let claim = worker(3, "openai");
                        let ok = r.admit_writer(&c, &guard, &claim).is_ok();
                        if ok {
                            *guard = guard.with_claim(&claim).unwrap();
                        }
                        ok
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .filter_map(|h| h.join().ok())
                .filter(|ok| *ok)
                .count()
        });
        let usage = usage.lock().unwrap();
        assert_eq!((admitted, usage.active_units), (2, 6));
        assert_eq!(
            r.admit_final_review(&usage),
            Ok(vec!["anthropic".into(), "google".into()])
        );
    }

    #[test]
    fn read_only_checks_never_charge_and_unknown_keeps_commitment() {
        let c = contract(4, 1, &FAMILIES);
        let (rows, r) = bound(&c);
        let usage = Usage {
            active_units: 2,
            writers: vec![author(Role::InFlight, "openai")],
            ..Usage::default()
        };
        let before = usage.clone();
        for _ in 0..3 {
            assert_eq!(r.admit_writer(&c, &usage, &worker(1, "openai")), Ok(()));
            assert!(r.admit_final_review(&usage).is_ok());
        }
        assert_eq!(
            (usage, Reservation::fold(&rows, "ap_fixture").unwrap()),
            (before, Some(r.clone()))
        );
        let unknown = Usage {
            unknown_units: 2,
            active_units: 0,
            writers: vec![author(Role::InFlight, "openai")],
            ..Usage::default()
        };
        assert_eq!(
            r.admit_writer(&c, &unknown, &worker(2, "openai"))
                .unwrap_err()
                .code(),
            "final-review-allowance-insufficient"
        );
        let overflow = Usage {
            spent_units: u64::MAX,
            unknown_units: 1,
            ..Usage::default()
        };
        assert_eq!(
            r.admit_writer(&c, &overflow, &worker(1, "openai")),
            Err(Decline::ArithmeticOverflow)
        );
        assert_eq!(
            r.admit_final_review(&overflow),
            Err(Decline::ArithmeticOverflow)
        );
    }

    #[test]
    fn final_review_consumes_once_and_replay_is_noop() {
        let c = contract(4, 1, &FAMILIES);
        let (mut rows, r) = bound(&c);
        rows.push(r.settle_row("final_1", Outcome::Unknown).unwrap().unwrap());
        let r = Reservation::fold(&rows, "ap_fixture").unwrap().unwrap();
        assert_eq!(r.settle_row("final_1", Outcome::Unknown).unwrap(), None);
        rows.push(r.settle_row("final_1", Outcome::Passed).unwrap().unwrap());
        let r = Reservation::fold(&rows, "ap_fixture").unwrap().unwrap();
        assert_eq!(r.settle_row("final_1", Outcome::Passed).unwrap(), None);
        assert_eq!(r.settle_row("final_1", Outcome::Unknown).unwrap(), None);
        // A replayed duplicate row folds to the same state.
        rows.push(rows.last().unwrap().clone());
        assert_eq!(
            Reservation::fold(&rows, "ap_fixture").unwrap(),
            Some(r.clone())
        );
        assert!(r.settle_row("final_1", Outcome::Blocked).is_err());
        // Only an unknown charge of the same review is released.
        assert!(r.release_row("final_1").is_err());
        let (mut fresh, f) = bound(&c);
        assert!(f.release_row("final_1").is_err());
        fresh.push(f.settle_row("final_1", Outcome::Unknown).unwrap().unwrap());
        let f = Reservation::fold(&fresh, "ap_fixture").unwrap().unwrap();
        assert!(f.release_row("final_2").is_err());
        fresh.push(f.release_row("final_1").unwrap());
        let f = Reservation::fold(&fresh, "ap_fixture").unwrap().unwrap();
        assert_eq!(f.settlement, None);
        // A duplicated release row no longer finds its unknown charge.
        fresh.push(fresh.last().unwrap().clone());
        assert!(Reservation::fold(&fresh, "ap_fixture").is_err());
        // A reviewer family shared with any actual writer is refused.
        let (_, google) = bound(&contract(4, 1, &["google"]));
        let shared = Usage {
            writers: vec![
                author(Role::Retained, "openai"),
                author(Role::Fallback, "google"),
            ],
            ..Usage::default()
        };
        assert_eq!(
            google.admit_final_review(&shared),
            Err(Decline::NoIndependentReviewer {
                required: 1,
                eligible: 0
            })
        );
        let mut extra = rows.clone();
        extra.last_mut().unwrap()["extra"] = 1.into();
        assert!(Reservation::fold(&extra, "ap_fixture").is_err());
        assert!(r.settle_row("final_2", Outcome::Passed).is_err());
        assert_eq!(
            r.admit_writer(&c, &Usage::default(), &worker(1, "openai")),
            Err(Decline::FinalReviewSettled)
        );
        assert_eq!(
            r.admit_final_review(&Usage::default()),
            Err(Decline::FinalReviewSettled)
        );
    }

    #[test]
    fn reentry_keeps_owner_and_budget_and_contract_change_needs_successor() {
        let c = contract(6, 1, &FAMILIES);
        let (mut rows, r) = bound(&c);
        rows.push(json!({"schema":1,"kind":"autopilot-cycle","owner_id":"ap_fixture"}));
        assert_eq!(Reservation::bind_row(&rows, &c).unwrap(), None);
        assert_eq!(
            Reservation::fold(&rows, "ap_fixture").unwrap(),
            Some(r.clone())
        );
        assert_eq!(Reservation::fold(&rows, "ap_other").unwrap(), None);

        let mut seats = c.clone();
        seats.final_review_seats = 2;
        let mut policy = c.clone();
        policy.policy_sha256 = value::hash("fixture-policy-2");
        for changed in [&seats, &policy] {
            assert_eq!(Reservation::bind_row(&rows, changed).unwrap_err().code, 3);
            assert_eq!(
                r.admit_writer(changed, &Usage::default(), &worker(1, "openai")),
                Err(Decline::ContractChanged)
            );
            let mut forged = rows.clone();
            forged.push(reserve_row(changed, None).unwrap());
            assert!(Reservation::fold(&forged, "ap_fixture").is_err());
        }

        let usage = Usage {
            spent_units: 4,
            writers: vec![author(Role::Retained, "openai")],
            ..Usage::default()
        };
        assert!(Reservation::replace_row(&rows, &seats, &value::hash("wrong"), &usage).is_err());
        // Successor must still afford its seats against current usage.
        let mut unaffordable = seats.clone();
        unaffordable.budget_units = 5;
        assert!(
            Reservation::replace_row(&rows, &unaffordable, &r.contract_sha256, &usage).is_err()
        );
        rows.push(Reservation::replace_row(&rows, &seats, &r.contract_sha256, &usage).unwrap());
        let next = Reservation::fold(&rows, "ap_fixture").unwrap().unwrap();
        assert_eq!(next.supersedes.as_deref(), Some(r.contract_sha256.as_str()));
        assert_eq!(next.contract, seats);

        let mut settled = rows.clone();
        settled.push(
            next.settle_row("final_1", Outcome::Passed)
                .unwrap()
                .unwrap(),
        );
        let mut later = seats.clone();
        later.budget_units = 9;
        assert!(Reservation::replace_row(&settled, &later, &next.contract_sha256, &usage).is_err());
    }

    #[test]
    fn exhausted_writer_families_hold() {
        let c = contract(100, 1, &FAMILIES);
        let (_, r) = bound(&c);
        let usage = Usage {
            spent_units: 2,
            writers: vec![
                author(Role::Retained, "openai"),
                author(Role::Repair, "anthropic"),
            ],
            ..Usage::default()
        };
        let integrator = Claim {
            budget_units: 1,
            writers: vec![author(Role::Integrator, "google")],
        };
        assert_eq!(
            r.admit_writer(&c, &usage, &integrator),
            Err(Decline::NoIndependentReviewer {
                required: 1,
                eligible: 0
            })
        );
        let fallback = Claim {
            budget_units: 1,
            writers: vec![
                author(Role::InFlight, "openai"),
                author(Role::Fallback, "google"),
            ],
        };
        assert_eq!(
            r.admit_writer(&c, &usage, &fallback).unwrap_err().code(),
            "independent-reviewer-unavailable"
        );
        let all = usage.with_claim(&integrator).unwrap();
        assert_eq!(
            r.admit_final_review(&all),
            Err(Decline::NoIndependentReviewer {
                required: 1,
                eligible: 0
            })
        );
        let unknown = Claim {
            budget_units: 1,
            writers: vec![Author::from_route(
                Role::InFlight,
                "codex",
                "provider-default",
            )],
        };
        assert_eq!(
            r.admit_writer(&c, &usage, &unknown),
            Err(Decline::UnknownWriterFamily(Role::InFlight))
        );
        let provider_name = Claim {
            budget_units: 1,
            writers: vec![author(Role::InFlight, "codex")],
        };
        assert_eq!(
            r.admit_writer(&c, &Usage::default(), &provider_name),
            Err(Decline::UnknownWriterFamily(Role::InFlight))
        );
        assert_eq!(
            Author::from_route(Role::Retained, "claude", "opus")
                .family
                .as_deref(),
            Some("anthropic")
        );
    }

    #[test]
    fn contract_parse_is_strict_and_canonical() {
        let c = contract(6, 2, &["anthropic", "google"]);
        let v = c.to_value();
        assert_eq!(Contract::parse(&v).unwrap(), c);
        assert_eq!(
            c.sha256().unwrap(),
            value::hash(value::canonical(&v).unwrap())
        );
        for (key, bad) in [
            ("extra", json!(1)),
            ("version", json!(2)),
            ("final_review_seats", json!(3)),
            ("reviewer_families", json!(["google", "anthropic"])),
            ("reviewer_families", json!(["anthropic", "mistral"])),
            ("budget_units", json!(1)),
            ("goal_sha256", json!("short")),
        ] {
            let mut v = v.clone();
            v[key] = bad;
            assert!(Contract::parse(&v).is_err(), "{key} accepted");
        }
    }
}
