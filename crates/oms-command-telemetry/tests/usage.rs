mod support;
use oms_command_telemetry::store::budget::{
    self, Limit, Operation, OperationState, PhysicalClaim, Policy, Role, RoleLimits, ScopedClaim,
    ScopedOperation, ScopedPolicy,
};
use oms_command_telemetry::store::usage::{
    self, AttributedCall, AttributedUsage, Cost, Cumulative, Identity, Phase, Receipt, Usage,
};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::AtomicBool;
use support::Temp;

fn identity(call: &str) -> Identity {
    Identity {
        call_id: call.into(),
        operation_id: format!("op_{call}"),
        provider: "codex".into(),
        account: Some("account_one".into()),
        goal_id: Some("goal_one".into()),
        ..Identity::default()
    }
}
fn bound_identity(call: &str) -> Identity {
    Identity {
        attempt_id: Some(format!("att_{call}")),
        ..identity(call)
    }
}
fn observe(mut receipt: Receipt, revision: u64, tokens: u64, cost: Cost) -> Receipt {
    receipt.revision = revision;
    receipt.phase = Phase::Final;
    receipt.usage = Usage {
        total_tokens: Some(tokens),
        ..Usage::default()
    };
    receipt.cost = cost;
    receipt
}
fn physical_request(
    identity: Identity,
    write: bool,
) -> oms_command_telemetry::store::physical::Request {
    oms_command_telemetry::store::physical::Request {
        identity,
        cumulative: None,
        write,
        campaign_manifest_sha256: None,
    }
}

fn resource_policy() -> oms_command_telemetry::store::resources::Policy {
    oms_command_telemetry::store::resources::Policy {
        domain: "fixture-domain".into(),
        epoch: "epoch-one".into(),
        host_generation_sha256: "a".repeat(64),
        max_teams: 1,
        max_invocations: 1,
        max_open_processes: 1,
        max_write_wip: 1,
        reviewer_headroom: 0,
    }
}
fn resource_binding(
    policy: &oms_command_telemetry::store::resources::Policy,
) -> oms_command_telemetry::store::resources::Binding {
    oms_command_telemetry::store::resources::Binding {
        policy_sha256: policy.sha256().unwrap(),
        host_generation_sha256: policy.host_generation_sha256.clone(),
        root_owner: "main-one".into(),
        root_generation: "created-one".into(),
        team: None,
        reviewer: false,
        persistent_session: false,
        cleanup_scopes: vec![oms_supervisor::process::Scope::ProcessGroup],
    }
}

#[test]
fn physical_candidates_replace_escrow_and_join_durable_receipts() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let policy = Policy {
        tokens: Some(Limit {
            max: 100,
            per_call: 60,
        }),
        cost_microusd: Some(Limit {
            max: 100,
            per_call: 60,
        }),
    };
    let operations = [Operation {
        id: "op_one",
        state: OperationState::Active,
    }];
    let first = PhysicalClaim {
        call_id: "call_first",
        operation_id: "op_one",
    };
    let retry = PhysicalClaim {
        call_id: "call_retry",
        operation_id: "op_one",
    };
    let empty = usage::Projection::default();
    let logical = budget::project(&policy, &empty, &operations, &[]).unwrap();
    assert_eq!(logical.tokens.committed, 60);
    assert!(policy.admit_next_logical(logical.commitment()).is_err());
    let admitted = budget::admit_candidate(&policy, &empty, &operations, &[], first).unwrap();
    assert_eq!(
        admitted.tokens.committed, 60,
        "first physical claim replaces its escrow"
    );
    assert_eq!(admitted.intent_only_calls, 1);
    assert_eq!(
        budget::admit_candidate(&policy, &empty, &operations, &[first], retry).unwrap_err(),
        budget::Error::Exhausted("tokens")
    );
    let replay =
        budget::admit_candidate(&policy, &empty, &operations, &[first, first], first).unwrap();
    assert_eq!(replay, admitted);
    let receipt = usage::begin(
        &root.0,
        Identity {
            call_id: first.call_id.into(),
            operation_id: first.operation_id.into(),
            ..identity("unused")
        },
        None,
        &stop,
    )
    .unwrap();
    let projection = usage::load(&root.0).unwrap();
    let pending = budget::project(&policy, &projection, &operations, &[first]).unwrap();
    assert_eq!(
        pending.physical_calls, 1,
        "intent and pending receipt join once"
    );
    assert_eq!(pending.intent_only_calls, 0);
    assert_eq!(pending.tokens.committed, 60);
    let two_owners = [
        operations[0],
        Operation {
            id: "op_other",
            state: OperationState::Active,
        },
    ];
    assert_eq!(
        budget::project(
            &policy,
            &projection,
            &two_owners,
            &[PhysicalClaim {
                operation_id: "op_other",
                ..first
            }]
        )
        .unwrap_err(),
        budget::Error::Conflict,
        "a receipt and intent cannot assign one call to different operations"
    );
    let mut final_ = observe(receipt, 1, 20, Cost::Subscription);
    usage::record(&root.0, &final_, &stop).unwrap();
    let projection = usage::load(&root.0).unwrap();
    assert_eq!(
        budget::admit_candidate(&policy, &projection, &operations, &[first], retry).unwrap_err(),
        budget::Error::Exhausted("cost_microusd"),
        "final usage without measured cost retains cost liability"
    );
    final_.revision = 2;
    final_.cost = Cost::Reported(20);
    usage::record(&root.0, &final_, &stop).unwrap();
    let projection = usage::load(&root.0).unwrap();
    let after =
        budget::admit_candidate(&policy, &projection, &operations, &[first], retry).unwrap();
    assert_eq!(after.tokens.committed, 80);
    assert_eq!(after.cost_microusd.committed, 80);
    assert_eq!(after.physical_calls, 2);
    final_.revision = 3;
    final_.usage.total_tokens = Some(10);
    final_.cost = Cost::Reported(10);
    usage::record(&root.0, &final_, &stop).unwrap();
    let projection = usage::load(&root.0).unwrap();
    let corrected =
        budget::admit_candidate(&policy, &projection, &operations, &[first], retry).unwrap();
    assert_eq!(corrected.tokens.committed, 70);
    let settled = [Operation {
        id: "op_one",
        state: OperationState::Settled,
    }];
    let spent = budget::project(&policy, &projection, &settled, &[first]).unwrap();
    assert_eq!(spent.tokens.settled, 10);
    assert_eq!(spent.tokens.committed, 10);
    assert!(budget::admit_candidate(&policy, &projection, &settled, &[first], retry).is_err());
    let unknown = budget::project(&policy, &empty, &settled, &[first]).unwrap();
    assert_eq!(
        unknown.tokens.unresolved_reserved, 60,
        "orphan intent survives missing receipt and terminal operation"
    );
    let refused = [Operation {
        id: "op_one",
        state: OperationState::RefusedBeforeInvocation,
    }];
    assert_eq!(
        budget::project(&policy, &empty, &refused, &[])
            .unwrap()
            .tokens
            .committed,
        0
    );
    assert_eq!(
        budget::project(&policy, &empty, &refused, &[first])
            .unwrap()
            .tokens
            .committed,
        60,
        "an existing physical intent invalidates no-call refusal proof"
    );
}

fn scoped_operation(id: &str, role: Role) -> ScopedOperation<'_> {
    ScopedOperation {
        owner_id: "owner",
        role,
        operation: Operation {
            id,
            state: OperationState::Active,
        },
    }
}
fn scoped_claim<'a>(op: ScopedOperation<'a>, call_id: &'a str) -> ScopedClaim<'a> {
    ScopedClaim {
        owner_id: op.owner_id,
        role: op.role,
        claim: PhysicalClaim {
            call_id,
            operation_id: op.operation.id,
        },
    }
}

#[test]
fn scoped_retries_compete_for_the_last_slot_and_preserve_final_review() {
    let policy = ScopedPolicy {
        owner_id: "owner",
        spend: Policy {
            tokens: Some(Limit {
                max: 50,
                per_call: 10,
            }),
            cost_microusd: None,
        },
        max_calls: 4,
        final_review_seats: 1,
        role_limits: [(
            Role::Worker,
            RoleLimits {
                calls: Some(2),
                ..Default::default()
            },
        )]
        .into(),
    };
    let worker = scoped_operation("work", Role::Worker);
    let repair = scoped_operation("repair", Role::Repair);
    let review = scoped_operation("review", Role::FinalReview);
    let empty = usage::Projection::default();
    let operations = [worker, repair];
    let first = scoped_claim(worker, "first");
    let retry = scoped_claim(worker, "retry");
    let other = scoped_claim(repair, "other");
    let competitor = scoped_claim(repair, "other_retry");
    let admit = |claims: &[ScopedClaim<'_>], candidate| {
        budget::admit_scoped_candidate(&policy, &empty, &operations, claims, candidate)
    };
    let logical = budget::project_scoped(&policy, &empty, &operations, &[]).unwrap();
    let one = admit(&[], first).unwrap();
    assert_eq!(one.by_role, logical.by_role);
    assert_eq!(one.total.tokens.committed, 20);
    let claims = [first, other];
    let last = admit(&claims, retry).unwrap();
    assert_eq!(last.by_role[&Role::Worker].calls, 2);
    assert_eq!(last.by_role[&Role::Worker].tokens, 20);
    assert_eq!(last.total.physical_calls, 3);
    assert_eq!(admit(&[first, other, retry], retry).unwrap(), last);
    assert!(admit(&claims, competitor).is_ok());
    assert_eq!(
        admit(&[first, other, retry], competitor),
        Err(budget::Error::Exhausted("calls"))
    );
    assert_eq!(
        admit(&[first, other, competitor], retry),
        Err(budget::Error::Exhausted("calls"))
    );
    let reviewed = budget::admit_scoped_candidate(
        &policy,
        &empty,
        &[worker, repair, review],
        &[first, other, retry],
        scoped_claim(review, "final"),
    )
    .unwrap();
    assert_eq!(reviewed.total.tokens.committed, 40);
    assert_eq!(reviewed.by_role[&Role::FinalReview].calls, 1);

    let review_retry = scoped_claim(review, "final_retry");
    let review_claims = [scoped_claim(review, "final"), review_retry];
    let two_seats = ScopedPolicy {
        final_review_seats: 2,
        ..policy.clone()
    };
    assert_eq!(
        budget::admit_scoped_candidate(
            &two_seats,
            &empty,
            &[worker, review],
            &review_claims,
            first,
        )
        .unwrap()
        .by_role[&Role::FinalReview]
            .operations,
        1
    );
    assert_eq!(
        budget::admit_scoped_candidate(
            &two_seats,
            &empty,
            &[worker, review],
            &[first, review_claims[0], review_retry],
            retry,
        ),
        Err(budget::Error::Exhausted("calls")),
        "two attempts at the same review cannot consume another seat"
    );
    assert_eq!(
        budget::admit_scoped_candidate(
            &policy,
            &empty,
            &[worker],
            &[first, retry],
            scoped_claim(worker, "third"),
        ),
        Err(budget::Error::Exhausted("role calls")),
    );
    let bounded = Some(Limit {
        max: 25,
        per_call: 10,
    });
    for (tokens, cost_microusd, key) in
        [(bounded, None, "tokens"), (None, bounded, "cost_microusd")]
    {
        let spend = Policy {
            tokens,
            cost_microusd,
        };
        let policy = ScopedPolicy {
            spend,
            ..policy.clone()
        };
        assert_eq!(
            budget::admit_scoped_candidate(&policy, &empty, &[worker], &[first], retry),
            Err(budget::Error::Exhausted(key)),
            "remaining review must fit the spend cap even with a free call slot"
        );
    }
    let overflow = ScopedPolicy {
        spend: Policy {
            tokens: Some(Limit {
                max: u64::MAX,
                per_call: u64::MAX,
            }),
            cost_microusd: None,
        },
        final_review_seats: 2,
        ..policy
    };
    assert_eq!(
        budget::admit_scoped_candidate(&overflow, &empty, &[worker], &[], first),
        Err(budget::Error::Overflow),
    );
}

#[test]
fn scoped_policy_must_fund_required_review_seats_before_projecting_usage() {
    let cap = Some(Limit {
        max: 20,
        per_call: 10,
    });
    let mut policy = ScopedPolicy {
        owner_id: "owner",
        spend: Policy {
            tokens: cap,
            cost_microusd: cap,
        },
        max_calls: 2,
        final_review_seats: 1,
        role_limits: Default::default(),
    };
    let empty = usage::Projection::default();
    let project = |policy: &ScopedPolicy<'_>| budget::project_scoped(policy, &empty, &[], &[]);
    for (seats, calls, tokens, cost_microusd) in [(1, 0, 10, 10), (2, 2, 19, 20), (2, 2, 20, 19)] {
        policy.final_review_seats = seats;
        policy.role_limits.insert(
            Role::FinalReview,
            RoleLimits {
                calls: Some(calls),
                tokens: Some(tokens),
                cost_microusd: Some(cost_microusd),
            },
        );
        assert!(matches!(project(&policy), Err(budget::Error::Invalid(_))));
    }
    policy.role_limits.clear();
    let short = Some(Limit {
        max: 19,
        per_call: 10,
    });
    for (tokens, cost_microusd) in [(short, cap), (cap, short)] {
        policy.spend = Policy {
            tokens,
            cost_microusd,
        };
        assert!(matches!(project(&policy), Err(budget::Error::Invalid(_))));
    }
    policy.spend = Policy {
        tokens: cap,
        cost_microusd: cap,
    };
    policy.role_limits.insert(
        Role::FinalReview,
        RoleLimits {
            calls: Some(2),
            tokens: Some(20),
            cost_microusd: Some(20),
        },
    );
    assert_eq!(project(&policy).unwrap(), budget::ScopedSummary::default());
    policy.spend.cost_microusd = Some(Limit {
        max: u64::MAX,
        per_call: u64::MAX,
    });
    assert_eq!(project(&policy), Err(budget::Error::Overflow));
}

#[test]
fn scoped_consultation_retries_use_their_own_role_limit() {
    let policy = ScopedPolicy {
        owner_id: "owner",
        spend: Policy {
            tokens: Some(Limit {
                max: 100,
                per_call: 10,
            }),
            cost_microusd: Some(Limit {
                max: 50,
                per_call: 5,
            }),
        },
        max_calls: 10,
        final_review_seats: 1,
        role_limits: [
            (
                Role::Consultation,
                RoleLimits {
                    calls: Some(2),
                    ..Default::default()
                },
            ),
            (
                Role::Council,
                RoleLimits {
                    calls: Some(1),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    };
    let usage = usage::Projection::default();
    let consult = scoped_operation("consult", Role::Consultation);
    let observation = ScopedOperation {
        operation: Operation {
            id: "no_invocation",
            state: OperationState::RefusedBeforeInvocation,
        },
        ..consult
    };
    let observed = budget::project_scoped(&policy, &usage, &[observation], &[]).unwrap();
    assert_eq!(observed.total, budget::Summary::default());
    assert_eq!(
        observed.by_role[&Role::Consultation],
        budget::RoleCommitment::default()
    );

    let council = scoped_operation("council", Role::Council);
    let operations = [consult, council, observation];
    let first = scoped_claim(consult, "first");
    let retry = scoped_claim(consult, "retry");
    let seat = scoped_claim(council, "seat");
    let admit = |claims: &[ScopedClaim<'_>], candidate| {
        budget::admit_scoped_candidate(&policy, &usage, &operations, claims, candidate)
    };
    let after = admit(&[first], retry).unwrap();
    assert_eq!(
        after.by_role[&Role::Consultation],
        budget::RoleCommitment {
            operations: 1,
            calls: 2,
            tokens: 20,
            cost_microusd: 10,
        }
    );
    assert_eq!(admit(&[first, retry], retry).unwrap(), after);
    let council_after = admit(&[first, retry], seat).unwrap();
    assert_eq!(council_after.by_role, after.by_role);
    assert_eq!(council_after.total.physical_calls, 3);
    assert_eq!(council_after.by_role[&Role::Council].calls, 1);
    assert_eq!(
        admit(&[first, retry, seat], scoped_claim(consult, "third")),
        Err(budget::Error::Exhausted("role calls"))
    );
    assert_eq!(
        admit(&[first, seat], scoped_claim(council, "second_seat")),
        Err(budget::Error::Exhausted("role calls"))
    );
    assert_eq!(
        admit(&[first], scoped_claim(council, "first")),
        Err(budget::Error::Conflict)
    );
}

#[test]
fn scoped_fallback_joins_receipts_and_retains_each_unknown_dimension() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let cap = Some(Limit {
        max: 100,
        per_call: 10,
    });
    let mut policy = ScopedPolicy {
        owner_id: "owner",
        spend: Policy {
            tokens: cap,
            cost_microusd: cap,
        },
        max_calls: 10,
        final_review_seats: 1,
        role_limits: Default::default(),
    };
    let worker = scoped_operation("worker_op", Role::Worker);
    let fallback = scoped_operation("fallback_op", Role::Fallback);
    let operations = [worker, fallback];
    let first = scoped_claim(fallback, "primary");
    let alternate = scoped_claim(fallback, "alternate");
    let orphan = scoped_claim(fallback, "missing_receipt");
    let claims = [first, alternate, orphan];
    for (call, provider, tokens, cost) in [
        (first, "codex", None, Cost::Reported(4)),
        (alternate, "claude", Some(3), Cost::Subscription),
    ] {
        let mut receipt = usage::begin(
            &root.0,
            Identity {
                call_id: call.claim.call_id.into(),
                operation_id: call.claim.operation_id.into(),
                provider: provider.into(),
                ..identity("unused")
            },
            None,
            &stop,
        )
        .unwrap();
        receipt.revision = 1;
        receipt.phase = Phase::Final;
        receipt.usage.total_tokens = tokens;
        receipt.cost = cost;
        usage::record(&root.0, &receipt, &stop).unwrap();
    }
    let usage = usage::load(&root.0).unwrap();
    let settled = ScopedOperation {
        operation: Operation {
            state: OperationState::Settled,
            ..fallback.operation
        },
        ..fallback
    };
    let after = budget::project_scoped(&policy, &usage, &[settled], &claims).unwrap();
    assert_eq!(after.total.physical_calls, 3);
    assert_eq!(after.total.intent_only_calls, 1);
    assert_eq!(
        after.by_role[&Role::Fallback],
        budget::RoleCommitment {
            operations: 1,
            calls: 3,
            tokens: 23,
            cost_microusd: 24,
        }
    );
    assert_eq!(after.total.tokens.unresolved_reserved, 23);
    assert_eq!(after.total.cost_microusd.unresolved_reserved, 24);
    assert_eq!(after.total.tokens.reports, 1);
    assert_eq!(after.total.cost_microusd.reports, 1);
    assert_eq!(
        budget::project_scoped(
            &policy,
            &usage,
            &[settled],
            &[alternate, orphan, first, first]
        ),
        Ok(after),
    );
    let retry = scoped_claim(fallback, "new_retry");
    for (cap, key) in [
        (
            RoleLimits {
                tokens: Some(32),
                ..Default::default()
            },
            "role tokens",
        ),
        (
            RoleLimits {
                cost_microusd: Some(33),
                ..Default::default()
            },
            "role cost_microusd",
        ),
    ] {
        policy.role_limits.insert(Role::Fallback, cap);
        assert_eq!(
            budget::admit_scoped_candidate(&policy, &usage, &operations, &claims, retry),
            Err(budget::Error::Exhausted(key)),
        );
    }
    for changed in [
        ScopedClaim {
            owner_id: "other",
            ..first
        },
        ScopedClaim {
            role: Role::Worker,
            ..first
        },
        scoped_claim(worker, alternate.claim.call_id),
        scoped_claim(worker, orphan.claim.call_id),
    ] {
        assert_eq!(
            budget::admit_scoped_candidate(&policy, &usage, &operations, &claims, changed),
            Err(budget::Error::Conflict),
        );
    }
    assert_eq!(
        budget::project_scoped(
            &policy,
            &usage,
            &[ScopedOperation {
                owner_id: "other",
                ..fallback
            }],
            &claims
        ),
        Err(budget::Error::Conflict)
    );
    let ambiguous = ScopedOperation {
        role: Role::FinalReview,
        ..fallback
    };
    assert_eq!(
        budget::project_scoped(&policy, &usage, &[fallback, ambiguous], &claims),
        Err(budget::Error::Invalid(
            "duplicate scoped operation identity"
        )),
    );
    assert_eq!(
        budget::project_scoped(&policy, &usage, &[worker], &claims),
        Err(budget::Error::Invalid("claim operation is missing")),
    );
    let missing_claim = Err(budget::Error::Invalid(
        "receipt lacks a scoped physical claim",
    ));
    assert_eq!(
        budget::project_scoped(&policy, &usage, &operations, &[first]),
        missing_claim
    );
    assert_eq!(
        budget::admit_scoped_candidate(&policy, &usage, &operations, &[first], alternate),
        missing_claim,
    );
    assert_eq!(
        budget::admit_scoped_candidate(&policy, &usage, &[settled], &claims, retry),
        Err(budget::Error::Invalid("candidate operation is not active")),
    );
    let review = scoped_operation("review", Role::FinalReview);
    let admit_review = |policy: &ScopedPolicy<'_>| {
        budget::admit_scoped_candidate(
            policy,
            &usage,
            &[settled, review],
            &claims,
            scoped_claim(review, "final"),
        )
    };
    for (limit, expected) in [
        (23, Err(budget::Error::Exhausted("role cost_microusd"))),
        (24, Ok(1)),
    ] {
        policy.role_limits.insert(
            Role::Fallback,
            RoleLimits {
                cost_microusd: Some(limit),
                ..Default::default()
            },
        );
        assert_eq!(
            admit_review(&policy).map(|summary| summary.by_role[&Role::FinalReview].calls),
            expected
        );
    }
}

#[test]
fn physical_claim_conflicts_and_overflow_refuse_projection() {
    let policy = Policy {
        tokens: Some(Limit {
            max: u64::MAX,
            per_call: u64::MAX,
        }),
        cost_microusd: None,
    };
    let operations = [
        Operation {
            id: "one",
            state: OperationState::Active,
        },
        Operation {
            id: "two",
            state: OperationState::Active,
        },
    ];
    let one = PhysicalClaim {
        call_id: "call_one",
        operation_id: "one",
    };
    let two = PhysicalClaim {
        call_id: "call_two",
        operation_id: "one",
    };
    let changed = PhysicalClaim {
        operation_id: "two",
        ..one
    };
    let missing = PhysicalClaim {
        operation_id: "missing",
        ..one
    };
    let empty = usage::Projection::default();
    assert_eq!(
        budget::project(&policy, &empty, &operations, &[one, changed]).unwrap_err(),
        budget::Error::Conflict
    );
    assert_eq!(
        budget::project(&policy, &empty, &operations[..1], &[one, two]).unwrap_err(),
        budget::Error::Overflow
    );
    assert!(budget::project(&policy, &empty, &operations, &[missing]).is_err());
    assert!(budget::project(&policy, &empty, &[operations[0], operations[0]], &[]).is_err());
    assert!(
        Policy {
            tokens: None,
            cost_microusd: None
        }
        .validate()
        .is_err()
    );
    assert!(
        Policy {
            tokens: Some(Limit {
                max: 0,
                per_call: 0
            }),
            cost_microusd: None
        }
        .validate()
        .is_err()
    );
}

#[test]
fn dispatch_reservations_share_exact_flock_and_preserve_partial_publications() {
    use oms_command_telemetry::store::dispatch::{self, Transaction};
    use oms_lock::{Lock, Mode, Settings};
    use std::path::Path;
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let timeout = Duration::from_millis(60);
    let mut settings = Settings::from_env().unwrap();
    settings.mode = Mode::Flock;
    let native =
        Lock::in_root(root.0.clone(), Path::new(dispatch::LOCK), settings.clone()).unwrap();
    let held = native.try_acquire().unwrap();
    settings.mode = Mode::Mkdir;
    let error = Transaction::with_settings(&root.0, settings.clone(), timeout, &stop)
        .err()
        .unwrap();
    assert!(matches!(
        error.source,
        oms_command_telemetry::store::StoreError::Lock(oms_lock::Error::Busy)
    ));
    assert!(!error.publication_uncertain);
    drop(held);
    let tx = Transaction::with_settings(&root.0, settings, timeout, &stop).unwrap();
    assert!(matches!(native.try_acquire(), Err(oms_lock::Error::Busy)));
    assert!(tx.snapshot().unwrap().is_none());
    let seed =
        br#"{"schema":1,"calls":{"legacy":{"state":"unknown"}},"extension":{"retained":true}}"#;
    tx.replace(None, seed).unwrap();
    assert_eq!(tx.snapshot().unwrap().unwrap(), seed);
    let before = std::fs::metadata(root.0.join(dispatch::REGISTRY)).unwrap();
    tx.replace(Some(seed), seed).unwrap();
    assert_eq!(
        std::fs::metadata(root.0.join(dispatch::REGISTRY))
            .unwrap()
            .ino(),
        before.ino()
    );
    let launch = br#"{"schema":2,"member":"call_orphan"}"#;
    let path = tx.artifact("call_orphan", "launch", launch).unwrap();
    let foreign = br#"{"schema":1,"calls":{},"foreign":"preserve"}"#;
    root.write(dispatch::REGISTRY, foreign);
    let error = tx.replace(Some(seed), seed).unwrap_err();
    assert_eq!(
        error.source,
        oms_command_telemetry::store::StoreError::Changed
    );
    assert!(
        error.publication_uncertain,
        "the launch artifact is already visible"
    );
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        foreign
    );
    assert_eq!(std::fs::read(path).unwrap(), launch);
    stop.store(true, Ordering::Release);
    let error = tx.snapshot().unwrap_err();
    assert_eq!(error.exit_code(), 130);
    assert!(error.publication_uncertain);
    drop(tx);
    let error = Transaction::acquire(&root.0, timeout, &stop).err().unwrap();
    assert_eq!(error.exit_code(), 130);
    assert!(!error.publication_uncertain);
    stop.store(false, Ordering::Release);
    let tx = Transaction::acquire(&root.0, timeout, &stop).unwrap();
    // Replacing the lock inode loses the guard; the registry is not at fault.
    let lock = root.0.join(dispatch::LOCK);
    std::fs::rename(&lock, lock.with_extension("moved")).unwrap();
    std::fs::write(&lock, b"").unwrap();
    for error in [
        tx.snapshot().unwrap_err(),
        tx.replace(Some(foreign), seed).unwrap_err(),
    ] {
        assert_eq!(
            error.source,
            oms_command_telemetry::store::StoreError::Lock(oms_lock::Error::Changed)
        );
        assert_eq!(error.file(), Some(dispatch::LOCK));
    }
    drop(tx);
    std::fs::rename(lock.with_extension("moved"), &lock).unwrap();
    let tx = Transaction::acquire(&root.0, timeout, &stop).unwrap();
    let error = tx.replace(Some(seed), seed).unwrap_err();
    assert_eq!(error.file(), Some(dispatch::REGISTRY));
    assert!(
        !error.publication_uncertain,
        "a fresh failed CAS has no publication effect"
    );
    let error = tx
        .replace(Some(foreign), &vec![b' '; dispatch::MAX_REGISTRY + 1])
        .unwrap_err();
    assert!(!error.publication_uncertain);
    root.write(dispatch::REGISTRY, b"");
    assert!(tx.snapshot().is_err());
    assert!(tx.replace(None, seed).is_err());
    assert!(tx.replace(Some(b""), seed).is_err());
    assert!(
        std::fs::read(root.0.join(dispatch::REGISTRY))
            .unwrap()
            .is_empty()
    );
    for malformed in [
        br#"{"schema":2,"calls":{}}"#.as_slice(),
        br#"{"schema":1,"calls":null}"#,
        br#"{"schema":1,"schema":1,"calls":{}}"#,
        br#"{"schema":1,"calls":{"nested":{"x":1,"x":2}}}"#,
        br#"{"schema":1,"calls":{"nested":{"x":NaN}}}"#,
    ] {
        root.write(dispatch::REGISTRY, malformed);
        assert!(tx.snapshot().is_err());
        assert!(tx.replace(Some(malformed), seed).is_err());
        assert_eq!(
            std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
            malformed
        );
    }
    root.write(".oms/artifacts/panel-dispatch/call_empty-launch.json", b"");
    assert!(
        tx.artifact(
            "call_empty",
            "launch",
            br#"{"schema":2,"member":"call_empty"}"#
        )
        .is_err()
    );
    assert!(
        std::fs::read(
            root.0
                .join(".oms/artifacts/panel-dispatch/call_empty-launch.json")
        )
        .unwrap()
        .is_empty()
    );
    std::fs::rename(
        root.0.join(".oms/artifacts"),
        root.0.join(".oms/artifacts-held"),
    )
    .unwrap();
    root.write(dispatch::REGISTRY, foreign);
    let error = tx.replace(Some(foreign), seed).unwrap_err();
    assert!(!error.publication_uncertain);
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        foreign
    );
}

#[test]
fn pending_admission_bounds_receipt_and_ignore_lock_waits() {
    use oms_command_telemetry::store::{StoreError, canonical_index};
    use oms_lock::{Lock, Mode, Settings};
    use std::path::Path;
    use std::time::{Duration, Instant};
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    usage::begin(&root.0, identity("call_initial"), None, &stop).unwrap();
    for (index, relative) in [usage::RECEIPTS, ".oms/.gitignore"].into_iter().enumerate() {
        let target = canonical_index(&root.0, Some(Path::new(relative)), false, false).unwrap();
        let mut settings = Settings::from_env().unwrap();
        settings.mode = Mode::LegacyAuto;
        let lock = Lock::for_file(&target, settings).unwrap();
        let held = lock.try_acquire().unwrap();
        let old = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
        let started = Instant::now();
        let identity = identity(&format!("call_blocked_{index}"));
        let error = usage::begin_before(
            &root.0,
            identity.clone(),
            None,
            &stop,
            started + Duration::from_millis(70),
        )
        .unwrap_err();
        assert!(matches!(error, StoreError::Lock(oms_lock::Error::Busy)));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a nested lock must not reset to the legacy 300s default"
        );
        assert_eq!(std::fs::read(root.0.join(usage::RECEIPTS)).unwrap(), old);
        drop(held);
        let receipt = usage::begin_before(
            &root.0,
            identity,
            None,
            &stop,
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(
            receipt.ordinal,
            index as u64 + 2,
            "refused registration did not consume an ordinal"
        );
    }
    let old = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    assert!(
        usage::begin_before(
            &root.0,
            identity("call_expired"),
            None,
            &stop,
            Instant::now()
        )
        .is_err()
    );
    assert_eq!(
        usage::begin_before(
            &root.0,
            identity("call_cancelled"),
            None,
            &AtomicBool::new(true),
            Instant::now() + Duration::from_secs(2)
        )
        .unwrap_err()
        .exit_code(),
        130
    );
    assert_eq!(std::fs::read(root.0.join(usage::RECEIPTS)).unwrap(), old);
}

#[test]
fn settlement_refuses_to_publish_after_losing_the_dispatch_lock() {
    use oms_command_telemetry::store::{StoreError, dispatch};
    use std::time::{Duration, Instant};
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let receipt = usage::begin(&root.0, identity("call_settling"), None, &stop).unwrap();
    let terminal = observe(receipt, 1, 7, Cost::Unpriced);
    let ledger = root.0.join(usage::RECEIPTS);
    let pending = std::fs::read(&ledger).unwrap();
    let lock = root.0.join(dispatch::LOCK);
    let mut reached = false;
    let outcome = usage::record_checked(
        &root.0,
        &terminal,
        &stop,
        Instant::now() + Duration::from_secs(2),
        // Every earlier check has passed; another admission could now lock
        // the replacement inode and still read the unsettled ledger.
        || {
            std::fs::rename(&lock, lock.with_extension("moved")).unwrap();
            std::fs::write(&lock, b"").unwrap();
            reached = true;
        },
    );
    assert!(reached);
    let error = outcome.unwrap_err();
    assert_eq!(error.source, StoreError::Lock(oms_lock::Error::Changed));
    assert_eq!(error.file(), Some(dispatch::LOCK));
    assert!(!error.publication_uncertain);
    assert_eq!(std::fs::read(&ledger).unwrap(), pending);
}

#[test]
fn physical_intents_replay_without_resending_and_keep_unacknowledged_liability() {
    use oms_command_telemetry::store::{
        dispatch,
        physical::{self, Phase as IntentPhase, Registration},
    };
    use oms_lock::{Lock, Mode, Settings};
    use std::path::Path;
    use std::time::{Duration, Instant};
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let deadline = || Instant::now() + Duration::from_secs(2);
    for changed_operation in [false, true] {
        let existing_root = Temp::new();
        let mut request = identity("call_receipt_only");
        usage::begin(&existing_root.0, request.clone(), None, &stop).unwrap();
        let before = std::fs::read(existing_root.0.join(usage::RECEIPTS)).unwrap();
        if changed_operation {
            request.operation_id = "op_conflicting".into();
        }
        let error =
            physical::begin(&existing_root.0, request, None, false, &stop, deadline()).unwrap_err();
        assert!(
            !error.publication_uncertain,
            "a known receipt-only ID must refuse before publishing another intent"
        );
        assert!(!existing_root.0.join(dispatch::REGISTRY).exists());
        assert_eq!(
            std::fs::read(existing_root.0.join(usage::RECEIPTS)).unwrap(),
            before
        );
    }
    assert!(physical::load(&root.0, &stop).unwrap().is_empty());
    assert!(
        !root.0.join(dispatch::LOCK).exists(),
        "observation does not create a lock or state"
    );
    let invalid =
        physical::begin(&root.0, Identity::default(), None, false, &stop, deadline()).unwrap_err();
    assert!(!invalid.publication_uncertain);
    assert!(!root.0.join(dispatch::REGISTRY).exists());
    root.write(
        dispatch::REGISTRY,
        br#"{"schema":1,"calls":{"legacy":{"state":"unknown"}},"opaque":{"retain":true}}"#,
    );
    let request = identity("call_registered");
    let Registration::New(receipt) =
        physical::begin(&root.0, request.clone(), None, true, &stop, deadline()).unwrap()
    else {
        panic!("fresh registration");
    };
    assert_eq!(receipt.phase, Phase::Pending);
    let intents = physical::load(&root.0, &stop).unwrap();
    assert_eq!(intents.len(), 1);
    assert_eq!(intents[0].identity, request);
    assert_eq!(intents[0].phase, IntentPhase::Ready);
    assert_eq!(intents[0].usage_ordinal, Some(receipt.ordinal));
    assert!(intents[0].write);
    let before = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    let replay = physical::begin(&root.0, request.clone(), None, true, &stop, deadline()).unwrap();
    assert!(matches!(
        replay,
        Registration::Existing {
            phase: IntentPhase::Ready,
            receipt: Some(_)
        }
    ));
    assert_eq!(usage::load(&root.0).unwrap().calls.len(), 1);
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        before
    );
    // An admission decision and a settlement of the ledger it read serialize.
    let terminal = observe(receipt, 1, 7, Cost::Unpriced);
    let ledger = root.0.join(usage::RECEIPTS);
    let pending = std::fs::read(&ledger).unwrap();
    let patience = Duration::from_secs(oms_lock::legacy_seconds(
        std::env::var_os("OMS_TEST_CALL_TIMEOUT").as_deref(),
        30,
    ));
    let (contended, contention) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let mut waiting = None;
        physical::begin_checked(
            &root.0,
            physical_request(identity("call_admitted"), false),
            &stop,
            // Outlasts the bounded wait for the contender inside admission.
            Instant::now() + patience * 2,
            |_, projection| {
                assert_eq!(projection.calls[0].receipt.phase, Phase::Pending);
                let refused = usage::record_before(
                    &root.0,
                    &terminal,
                    &stop,
                    Instant::now() + Duration::from_millis(70),
                )
                .unwrap_err();
                assert_eq!(
                    refused.source,
                    oms_command_telemetry::store::StoreError::Lock(oms_lock::Error::Busy)
                );
                assert_eq!(refused.file(), Some(dispatch::LOCK));
                assert!(!refused.publication_uncertain);
                assert_eq!(std::fs::read(&ledger).unwrap(), pending);
                let busy = physical::begin(
                    &root.0,
                    identity("call_contending"),
                    None,
                    false,
                    &stop,
                    Instant::now() + Duration::from_millis(70),
                )
                .unwrap_err();
                assert_eq!(
                    busy.source,
                    oms_command_telemetry::store::StoreError::Lock(oms_lock::Error::Busy)
                );
                assert_eq!(busy.file(), Some(dispatch::LOCK));
                waiting = Some(scope.spawn(|| {
                    let contended = contended;
                    let give_up = Instant::now() + patience * 2;
                    loop {
                        let attempt = Instant::now() + Duration::from_millis(70);
                        match usage::record_before(&root.0, &terminal, &stop, attempt) {
                            Err(error)
                                if error.source
                                    == oms_command_telemetry::store::StoreError::Lock(
                                        oms_lock::Error::Busy,
                                    )
                                    && Instant::now() < give_up =>
                            {
                                // An expired attempt names no file and proves
                                // nothing. The receiver closes after proof.
                                if error.file() == Some(dispatch::LOCK) {
                                    let _ = contended.send(());
                                }
                            }
                            outcome => return outcome,
                        }
                    }
                }));
                // Admission keeps dispatch until the settlement has been refused by it.
                contention.recv_timeout(patience).unwrap();
                drop(contention);
                Ok(())
            },
        )
        .unwrap();
        assert!(waiting.unwrap().join().unwrap().unwrap());
    });
    let settled = std::fs::read(&ledger).unwrap();
    assert_eq!(&settled[..pending.len()], &pending[..]);
    let rows = std::str::from_utf8(&settled[pending.len()..])
        .unwrap()
        .lines()
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert!(
        rows[0].contains("call_admitted"),
        "admission publishes first"
    );
    assert!(rows[1].contains("call_registered"));
    assert_eq!(usage::load(&root.0).unwrap().calls[0].receipt, terminal);
    assert!(!usage::record(&root.0, &terminal, &stop).unwrap());
    assert_eq!(std::fs::read(&ledger).unwrap(), settled);
    let before = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    assert!(
        physical::begin(&root.0, request, None, false, &stop, deadline()).is_err(),
        "changed access cannot reuse the same physical identity"
    );
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        before
    );
    let target = oms_command_telemetry::store::canonical_index(
        &root.0,
        Some(Path::new(usage::RECEIPTS)),
        false,
        false,
    )
    .unwrap();
    let mut settings = Settings::from_env().unwrap();
    settings.mode = Mode::LegacyAuto;
    let held = Lock::for_file(&target, settings)
        .unwrap()
        .try_acquire()
        .unwrap();
    let blocked = usage::record_before(
        &root.0,
        &terminal,
        &stop,
        Instant::now() + Duration::from_millis(70),
    )
    .unwrap_err();
    assert_eq!(
        blocked.source,
        oms_command_telemetry::store::StoreError::Lock(oms_lock::Error::Busy)
    );
    assert_eq!(blocked.file(), Some(usage::RECEIPTS));
    let orphan = identity("call_orphan");
    let failed = physical::begin(
        &root.0,
        orphan.clone(),
        None,
        false,
        &stop,
        Instant::now() + Duration::from_millis(70),
    )
    .unwrap_err();
    assert!(
        failed.publication_uncertain,
        "the intent survives refused pending registration"
    );
    assert_eq!(failed.file(), Some(usage::RECEIPTS));
    assert!(
        failed
            .to_string()
            .starts_with(&format!("dispatch reservation: {}: ", usage::RECEIPTS))
    );
    assert_eq!(usage::load(&root.0).unwrap().calls.len(), 2);
    let pending = physical::load(&root.0, &stop)
        .unwrap()
        .into_iter()
        .find(|intent| intent.identity == orphan)
        .unwrap();
    assert_eq!(pending.phase, IntentPhase::Reserved);
    assert_eq!(pending.usage_ordinal, None);
    drop(held);
    let raw = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    assert!(matches!(
        physical::begin(&root.0, orphan, None, false, &stop, deadline()).unwrap(),
        Registration::Existing {
            phase: IntentPhase::Reserved,
            receipt: None
        }
    ));
    assert_eq!(std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(), raw);
    let value = oms_json::parse_strict(&raw).unwrap();
    assert_eq!(
        value
            .get("opaque")
            .unwrap()
            .get("retain")
            .unwrap()
            .as_bool(),
        Some(true)
    );
    assert!(value.get("calls").unwrap().get("legacy").is_some());
    let mut future = oms_json::parse_strict(&raw).unwrap();
    // Unsupported producer versions retain the existing history instead of resetting it.
    future
        .as_object_mut()
        .unwrap()
        .get_mut(&oms_json::PyString::from("physical"))
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("schema".into(), oms_json::Value::integer("99").unwrap());
    let future = oms_json::session_call_key_json_bytes(&future).unwrap();
    root.write(dispatch::REGISTRY, &future);
    assert!(physical::load(&root.0, &stop).is_err());
    assert!(
        physical::begin(
            &root.0,
            identity("call_future"),
            None,
            false,
            &stop,
            deadline()
        )
        .is_err()
    );
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        future
    );

    // Account-home evidence is one immutable part of the existing admission,
    // not a second registry or a reason to resend an acknowledged call.
    let scoped = Temp::new();
    let request = Identity {
        account_scope_sha256: Some("a".repeat(64)),
        ..identity("call_scoped")
    };
    let Registration::New(receipt) =
        physical::begin(&scoped.0, request.clone(), None, true, &stop, deadline()).unwrap()
    else {
        panic!("fresh scoped registration");
    };
    let registered = std::fs::read(scoped.0.join(dispatch::REGISTRY)).unwrap();
    let raw_receipt = std::fs::read(scoped.0.join(usage::RECEIPTS)).unwrap();
    let registry = oms_json::parse_strict(&registered).unwrap();
    assert_eq!(
        registry
            .get("physical")
            .unwrap()
            .get("calls")
            .unwrap()
            .get("call_scoped")
            .unwrap()
            .get("schema")
            .unwrap()
            .as_integer()
            .unwrap()
            .as_u64(),
        Some(4)
    );
    assert_eq!(
        oms_json::parse_strict(&raw_receipt)
            .unwrap()
            .get("schema")
            .unwrap()
            .as_integer()
            .unwrap()
            .as_u64(),
        Some(3)
    );
    assert_eq!(
        physical::load(&scoped.0, &stop).unwrap()[0].identity,
        request
    );
    assert_eq!(usage::load(&scoped.0).unwrap().calls[0].receipt, receipt);
    assert!(matches!(
        physical::begin(&scoped.0, request.clone(), None, true, &stop, deadline()).unwrap(),
        Registration::Existing {
            receipt: Some(_),
            ..
        }
    ));
    assert!(!usage::record(&scoped.0, &receipt, &stop).unwrap());
    for scope in [None, Some("b".repeat(64))] {
        let changed = Identity {
            account_scope_sha256: scope,
            ..request.clone()
        };
        assert!(
            physical::begin(&scoped.0, changed.clone(), None, true, &stop, deadline()).is_err()
        );
        let mut changed_receipt = observe(receipt.clone(), 1, 1, Cost::Unknown);
        changed_receipt.identity = changed;
        assert!(usage::record(&scoped.0, &changed_receipt, &stop).is_err());
    }
    assert_eq!(
        std::fs::read(scoped.0.join(dispatch::REGISTRY)).unwrap(),
        registered
    );
    assert_eq!(
        std::fs::read(scoped.0.join(usage::RECEIPTS)).unwrap(),
        raw_receipt
    );
    let text = String::from_utf8(raw_receipt.clone()).unwrap();
    for malformed in [
        text.replace("\"schema\": 3", "\"schema\": 2"),
        text.replace(&format!("\"{}\"", "a".repeat(64)), "null"),
        text.replace(&"a".repeat(64), "invalid"),
    ] {
        assert_ne!(malformed.as_bytes(), raw_receipt);
        scoped.write(usage::RECEIPTS, &malformed);
        assert!(usage::load(&scoped.0).is_err());
    }
    scoped.write(usage::RECEIPTS, &raw_receipt);
    let downgraded = String::from_utf8(registered.clone())
        .unwrap()
        .replace("\"schema\": 4", "\"schema\": 1");
    assert_ne!(downgraded.as_bytes(), registered);
    scoped.write(dispatch::REGISTRY, downgraded);
    assert!(physical::load(&scoped.0, &stop).is_err());
    scoped.write(dispatch::REGISTRY, &registered);
    let campaign = "d".repeat(64);
    let campaign_identity = Identity {
        goal_id: Some(campaign[..16].into()),
        account_scope_sha256: Some("a".repeat(64)),
        ..identity("call_scoped_campaign")
    };
    physical::begin_checked(
        &scoped.0,
        physical::Request {
            campaign_manifest_sha256: Some(campaign.clone()),
            ..physical_request(campaign_identity.clone(), false)
        },
        &stop,
        deadline(),
        |_, _| Ok(()),
    )
    .unwrap();
    let calls = physical::load(&scoped.0, &stop).unwrap();
    let registered_campaign = calls
        .iter()
        .find(|call| call.identity == campaign_identity)
        .unwrap();
    assert_eq!(
        registered_campaign.campaign_manifest_sha256.as_ref(),
        Some(&campaign)
    );
    let before_legacy = std::fs::read(scoped.0.join(usage::RECEIPTS)).unwrap();
    let legacy = identity("call_legacy_after_scoped");
    let Registration::New(legacy_receipt) =
        physical::begin(&scoped.0, legacy.clone(), None, false, &stop, deadline()).unwrap()
    else {
        panic!("fresh legacy registration");
    };
    assert!(
        usage::record(
            &scoped.0,
            &observe(legacy_receipt, 1, 2, Cost::Unknown),
            &stop,
        )
        .unwrap()
    );
    assert!(
        std::fs::read(scoped.0.join(usage::RECEIPTS))
            .unwrap()
            .starts_with(&before_legacy)
    );
    let mixed = usage::load(&scoped.0).unwrap();
    assert_eq!(mixed.calls[0].receipt, receipt);
    assert_eq!(mixed.calls.last().unwrap().receipt.identity, legacy);
    let intents = physical::load(&scoped.0, &stop).unwrap();
    assert!(intents.iter().any(|intent| intent.identity == request));
    assert!(intents.iter().any(|intent| intent.identity == legacy));
}
#[test]
fn resource_domain_reserves_mixed_calls_and_keeps_independent_custody() {
    use oms_command_telemetry::store::{
        dispatch,
        physical::{self, Registration},
        resources::{self, Binding, DecisionEvidence, DecisionTarget, Policy, Team},
    };
    use oms_supervisor::process::{OwnedCleanup, PhysicalCall, Progress, Reactor, Request, Scope};
    use sha2::{Digest, Sha256};
    use std::sync::{Arc, Barrier};
    use std::time::{Duration, Instant};
    fn cleanup(call: &str, scope: Scope) -> OwnedCleanup {
        let mut reactor = Reactor::new();
        let mut request = Request::new(vec!["/bin/sh".into(), "-c".into(), "true".into()]);
        request.scope = scope;
        request.physical_call = Some(PhysicalCall::new(call).unwrap());
        request.deadline = Some(Instant::now() + Duration::from_secs(2));
        request.terminate_grace = Duration::ZERO;
        let job = reactor.start(request).unwrap();
        let until = Instant::now() + Duration::from_secs(4);
        loop {
            match reactor.poll(job, Duration::from_millis(10)).unwrap() {
                Progress::Complete(done) => return done.owned_cleanup().unwrap().clone(),
                Progress::Pending(_) => assert!(Instant::now() < until),
            }
        }
    }
    let stop = AtomicBool::new(false);
    let deadline = || Instant::now() + Duration::from_secs(3);
    let policy = resource_policy();
    let decision_body = br#"{"schema":1,"fixture":"canonical-owner-decision"}"#;
    let decision = DecisionEvidence {
        record: ".oms/plan/tasks.json".into(),
        sha256: format!("{:x}", Sha256::digest(decision_body)),
        revision: "decision-one".into(),
    };
    let legacy = resource_binding(&policy);
    let team = Binding {
        team: Some(Team {
            id: "team-one".into(),
            spec_sha256: "b".repeat(64),
            member: "worker-one".into(),
            member_generation: i128::from(u64::MAX) + 1,
        }),
        ..legacy.clone()
    };
    let root = Temp::new();
    assert!(resources::snapshot(&root.0, &stop).unwrap().is_none());
    assert!(resources::summary(&root.0, &stop).unwrap().is_none());
    assert!(!root.0.join(dispatch::LOCK).exists());
    resources::activate(&root.0, &policy, None, &stop, deadline()).unwrap();
    let initial = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    resources::activate(&root.0, &policy, Some(&initial), &stop, deadline()).unwrap();
    assert!(
        usage::begin(&root.0, identity("call_direct_receipt"), None, &stop).is_err(),
        "an active resource domain must not admit a receipt-only call"
    );
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        initial
    );
    assert!(
        physical::begin(
            &root.0,
            identity("call_unbound"),
            None,
            false,
            &stop,
            deadline()
        )
        .is_err()
    );
    assert!(!root.0.join(usage::RECEIPTS).exists());
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        initial
    );
    resources::reserve_team(&root.0, &team, &stop, deadline()).unwrap();
    let team_reserved = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    resources::reserve_team(&root.0, &team, &stop, deadline()).unwrap();
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        team_reserved
    );
    let mut other_team = team.clone();
    other_team.team.as_mut().unwrap().spec_sha256 = "c".repeat(64);
    assert!(resources::reserve_team(&root.0, &other_team, &stop, deadline()).is_err());
    let barrier = Arc::new(Barrier::new(3));
    let results = std::thread::scope(|scope| {
        let workers = [legacy.clone(), team.clone()]
            .into_iter()
            .enumerate()
            .map(|(index, binding)| {
                let barrier = barrier.clone();
                let repo = &root.0;
                let stop = &stop;
                scope.spawn(move || {
                    barrier.wait();
                    let identity = Identity {
                        account_scope_sha256: Some("d".repeat(64)),
                        ..identity(&format!("call_mixed_{index}"))
                    };
                    let result = physical::begin_bound_checked(
                        repo,
                        physical_request(identity.clone(), true),
                        &binding,
                        stop,
                        deadline(),
                        |_, _| Ok(()),
                    );
                    (identity, binding, result)
                })
            })
            .collect::<Vec<_>>();
        barrier.wait();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        results
            .iter()
            .filter(|(_, _, result)| matches!(result, Ok(Registration::New(_))))
            .count(),
        1
    );
    let (winning, binding, result) = results
        .into_iter()
        .find(|(_, _, result)| result.is_ok())
        .unwrap();
    assert!(matches!(result, Ok(Registration::New(_))));
    let total = resources::occupancy(&root.0, &stop).unwrap().unwrap();
    assert_eq!(
        (
            total.teams,
            total.invocations,
            total.open_processes,
            total.write_wip
        ),
        (1, 1, 1, 1)
    );
    let summary = resources::summary(&root.0, &stop).unwrap().unwrap();
    let detailed = resources::snapshot(&root.0, &stop).unwrap().unwrap();
    assert!(summary.active && detailed.active);
    assert_eq!(summary.policy, detailed.policy);
    assert_eq!(summary.occupancy, detailed.occupancy);
    assert_eq!(detailed.teams.len(), 1);
    assert_eq!(detailed.writes.len(), 1);
    assert_eq!(usage::load(&root.0).unwrap().calls.len(), 1);
    let admitted = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    let mut old_registry = oms_json::parse_strict(&admitted).unwrap();
    let old_resource = old_registry
        .as_object_mut()
        .unwrap()
        .get_mut(&oms_json::PyString::from("resources"))
        .unwrap()
        .as_object_mut()
        .unwrap();
    for collection in ["teams", "write_wip"] {
        for entry in old_resource
            .get_mut(&oms_json::PyString::from(collection))
            .unwrap()
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            entry
                .as_object_mut()
                .unwrap()
                .remove(&oms_json::PyString::from("revision"));
        }
    }
    root.write(
        dispatch::REGISTRY,
        oms_json::session_call_key_json_bytes(&old_registry).unwrap(),
    );
    assert_eq!(
        resources::occupancy(&root.0, &stop).unwrap().unwrap(),
        total
    );
    root.write(dispatch::REGISTRY, &admitted);
    for damage in [
        "downgrade",
        "missing-claims",
        "missing-intents",
        "write-without-writer",
        "legacy-dispatch",
        "resource-version",
    ] {
        let mut value = oms_json::parse_strict(&admitted).unwrap();
        let fields = value.as_object_mut().unwrap();
        match damage {
            "downgrade" => {
                fields.insert("schema".into(), oms_json::Value::integer("1").unwrap());
                fields.remove(&oms_json::PyString::from("resources"));
            }
            "missing-claims" => {
                fields
                    .get_mut(&oms_json::PyString::from("resources"))
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("claims".into(), oms_json::parse_strict(b"{}").unwrap());
            }
            "missing-intents" => {
                fields.remove(&oms_json::PyString::from("physical"));
            }
            "write-without-writer" => {
                let writes = fields
                    .get_mut(&oms_json::PyString::from("resources"))
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .get_mut(&oms_json::PyString::from("write_wip"))
                    .unwrap()
                    .as_object_mut()
                    .unwrap();
                let mut orphan = writes.values().next().unwrap().clone_bounded().unwrap();
                let operation_id = oms_json::PyString::from("operation-without-writer");
                let fields = orphan.as_object_mut().unwrap();
                fields.insert(
                    "operation_id".into(),
                    oms_json::Value::String(operation_id.clone()),
                );
                fields.insert("active".into(), oms_json::Value::Bool(false));
                writes.insert(operation_id, orphan);
            }
            "legacy-dispatch" => {
                fields.insert(
                    "calls".into(),
                    oms_json::parse_strict(br#"{"legacy":{"state":"unknown"}}"#).unwrap(),
                );
            }
            "resource-version" => {
                fields
                    .get_mut(&oms_json::PyString::from("resources"))
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .insert("schema".into(), oms_json::Value::integer("99").unwrap());
            }
            _ => unreachable!(),
        }
        let damaged = oms_json::session_call_key_json_bytes(&value).unwrap();
        root.write(dispatch::REGISTRY, &damaged);
        assert!(dispatch::read_snapshot(&root.0, &stop).is_err(), "{damage}");
        assert!(physical::load(&root.0, &stop).is_err(), "{damage}");
        assert!(resources::snapshot(&root.0, &stop).is_err(), "{damage}");
        let summary_error = resources::summary(&root.0, &stop).expect_err(damage);
        if damage == "write-without-writer" {
            assert_eq!(
                summary_error,
                oms_command_telemetry::store::StoreError::Invalid(
                    "write custody has no physical writer"
                )
            );
        }
        assert!(
            physical::begin(
                &root.0,
                identity("call_after_damage"),
                None,
                false,
                &stop,
                deadline()
            )
            .is_err()
        );
        assert_eq!(
            std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
            damaged
        );
        root.write(dispatch::REGISTRY, &admitted);
    }
    assert!(matches!(
        physical::begin_bound_checked(
            &root.0,
            physical_request(winning.clone(), true),
            &binding,
            &stop,
            deadline(),
            |_, _| panic!("replay never readmits")
        ),
        Ok(Registration::Existing { .. })
    ));
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        admitted
    );
    let mut changed = binding.clone();
    changed.root_generation = "changed-generation".into();
    assert!(
        physical::begin_bound_checked(
            &root.0,
            physical_request(winning.clone(), true),
            &changed,
            &stop,
            deadline(),
            |_, _| Ok(())
        )
        .is_err()
    );
    let call = PhysicalCall::new(&winning.call_id).unwrap();
    resources::fence(&root.0, &binding, &call, &stop, deadline()).unwrap();
    let acknowledgement = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    root.write(usage::RECEIPTS, b"");
    assert!(
        resources::fence(&root.0, &binding, &call, &stop, deadline()).is_err(),
        "ready intent cannot replace its missing usage acknowledgement"
    );
    let mut changed_ordinal = oms_json::parse_strict(&acknowledgement).unwrap();
    changed_ordinal
        .as_object_mut()
        .unwrap()
        .insert("ordinal".into(), oms_json::Value::integer("9").unwrap());
    let mut changed_ordinal = oms_json::session_call_key_json_bytes(&changed_ordinal).unwrap();
    changed_ordinal.push(b'\n');
    root.write(usage::RECEIPTS, &changed_ordinal);
    assert!(resources::fence(&root.0, &binding, &call, &stop, deadline()).is_err());
    root.write(usage::RECEIPTS, &acknowledgement);
    let foreign = cleanup("call_foreign", Scope::ProcessGroup);
    assert!(
        resources::settle_execution(&root.0, &binding, &call, &foreign, 1, &stop, deadline())
            .is_err()
    );
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        admitted
    );
    let receipt_bytes = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let proof = cleanup(&winning.call_id, Scope::ProcessGroup);
    resources::settle_execution(&root.0, &binding, &call, &proof, 1, &stop, deadline()).unwrap();
    assert_eq!(
        std::fs::read(root.0.join(usage::RECEIPTS)).unwrap(),
        receipt_bytes
    );
    let settled = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    resources::settle_execution(&root.0, &binding, &call, &proof, 1, &stop, deadline()).unwrap();
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        settled
    );
    let total = resources::occupancy(&root.0, &stop).unwrap().unwrap();
    assert_eq!(
        (total.invocations, total.open_processes, total.write_wip),
        (0, 0, 1)
    );
    assert!(
        physical::begin_bound_checked(
            &root.0,
            physical_request(identity("call_new_writer"), true),
            &binding,
            &stop,
            deadline(),
            |_, _| Ok(())
        )
        .is_err()
    );
    let retry = Identity {
        call_id: "call_same_operation_retry".into(),
        ..winning.clone()
    };
    physical::begin_bound_checked(
        &root.0,
        physical_request(retry.clone(), true),
        &binding,
        &stop,
        deadline(),
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(
        resources::retire_write_checked(
            &root.0,
            &binding,
            &winning.operation_id,
            1,
            &stop,
            deadline(),
            |_, _| panic!("running custody cannot reach a decision callback")
        )
        .is_err()
    );
    assert_eq!(
        resources::occupancy(&root.0, &stop)
            .unwrap()
            .unwrap()
            .write_wip,
        1
    );
    resources::hold(&root.0, &policy.sha256().unwrap(), &stop, deadline()).unwrap();
    let held_busy = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    assert!(
        resources::reconcile_checked(
            &root.0,
            &held_busy,
            &Policy {
                epoch: "busy-epoch".into(),
                ..policy.clone()
            },
            &stop,
            deadline(),
            |_, _| panic!("held unknown work cannot reach epoch decision checks")
        )
        .is_err()
    );
    assert_eq!(
        resources::fence(
            &root.0,
            &binding,
            &PhysicalCall::new(&retry.call_id).unwrap(),
            &stop,
            deadline()
        )
        .unwrap_err()
        .exit_code(),
        75
    );
    assert!(!resources::snapshot(&root.0, &stop).unwrap().unwrap().active);
    assert!(
        physical::begin_bound_checked(
            &root.0,
            physical_request(identity("call_held"), false),
            &binding,
            &stop,
            deadline(),
            |_, _| Ok(())
        )
        .is_err()
    );
    let proof = cleanup(&retry.call_id, Scope::ProcessGroup);
    resources::settle_execution(
        &root.0,
        &binding,
        &PhysicalCall::new(&retry.call_id).unwrap(),
        &proof,
        1,
        &stop,
        deadline(),
    )
    .unwrap();
    assert_eq!(
        resources::occupancy(&root.0, &stop)
            .unwrap()
            .unwrap()
            .invocations,
        0
    );

    root.write(&decision.record, decision_body);
    let linked_decision = root.0.join(".oms/plan/linked-decision.json");
    std::fs::hard_link(root.0.join(&decision.record), &linked_decision).unwrap();
    assert!(
        resources::retire_write_checked(
            &root.0,
            &binding,
            &winning.operation_id,
            1,
            &stop,
            deadline(),
            |_, _| Ok(decision.clone())
        )
        .is_err(),
        "a matching hash cannot bypass canonical source ownership and single-link checks"
    );
    std::fs::remove_file(linked_decision).unwrap();
    let before_retirement = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    let mut foreign_owner = binding.clone();
    foreign_owner.root_generation = "old-owner-generation".into();
    assert!(
        resources::retire_write_checked(
            &root.0,
            &foreign_owner,
            &winning.operation_id,
            1,
            &stop,
            deadline(),
            |_, _| panic!("stale owner must refuse before checking evidence")
        )
        .is_err()
    );
    let mut forged = decision.clone();
    forged.sha256 = "0".repeat(64);
    assert!(
        resources::retire_write_checked(
            &root.0,
            &binding,
            &winning.operation_id,
            1,
            &stop,
            deadline(),
            |_, _| Ok(forged.clone())
        )
        .is_err()
    );
    assert!(
        resources::retire_write_checked(
            &root.0,
            &binding,
            &winning.operation_id,
            2,
            &stop,
            deadline(),
            |_, _| panic!("stale revision must refuse before checking evidence")
        )
        .is_err()
    );
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        before_retirement
    );
    resources::retire_write_checked(
        &root.0,
        &binding,
        &winning.operation_id,
        1,
        &stop,
        deadline(),
        |_, target| {
            assert!(
                matches!(target, DecisionTarget::Write { operation_id, revision: 1, .. }
                if *operation_id == winning.operation_id)
            );
            Ok(decision.clone())
        },
    )
    .unwrap();
    let retired_write = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    resources::retire_write_checked(
        &root.0,
        &binding,
        &winning.operation_id,
        1,
        &stop,
        deadline(),
        |_, _| Ok(decision.clone()),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        retired_write
    );
    let total = resources::occupancy(&root.0, &stop).unwrap().unwrap();
    assert_eq!(
        (total.teams, total.write_wip),
        (1, 0),
        "member decisions do not retire the Team"
    );
    let mut checks = 0;
    let lost_guard =
        resources::retire_team_checked(&root.0, &team, 1, &stop, deadline(), |_, _| {
            checks += 1;
            if checks == 2 {
                Err(oms_command_telemetry::store::StoreError::Changed)
            } else {
                Ok(decision.clone())
            }
        })
        .unwrap_err();
    assert!(
        lost_guard.publication_uncertain,
        "post-CAS producer failure remains uncertain"
    );
    resources::retire_team_checked(&root.0, &team, 1, &stop, deadline(), |_, _| {
        Ok(decision.clone())
    })
    .unwrap();
    assert_eq!(
        resources::occupancy(&root.0, &stop).unwrap().unwrap(),
        resources::Occupancy::default()
    );
    let retained_usage = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let next_policy = Policy {
        epoch: "epoch-two".into(),
        host_generation_sha256: "d".repeat(64),
        ..policy.clone()
    };
    let drained = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    assert!(
        resources::reconcile_checked(
            &root.0,
            &retired_write,
            &next_policy,
            &stop,
            deadline(),
            |_, _| Ok(decision.clone())
        )
        .is_err(),
        "epoch reconciliation requires exact source bytes"
    );
    resources::reconcile_checked(
        &root.0,
        &drained,
        &next_policy,
        &stop,
        deadline(),
        |_, target| {
            assert!(
                matches!(target, DecisionTarget::PolicyEpoch { current, next }
                if current.epoch == "epoch-one" && next.epoch == "epoch-two")
            );
            Ok(decision.clone())
        },
    )
    .unwrap();
    let evolved = resources::snapshot(&root.0, &stop).unwrap().unwrap();
    let summary = resources::summary(&root.0, &stop).unwrap().unwrap();
    assert!(evolved.active);
    assert_eq!(evolved.policy, next_policy);
    assert!(summary.active);
    assert_eq!(summary.policy, evolved.policy);
    assert_eq!(summary.occupancy, evolved.occupancy);
    assert!(!evolved.teams.is_empty() && !evolved.writes.is_empty());
    assert_eq!(
        physical::load(&root.0, &stop).unwrap().len(),
        2,
        "old physical claims stay readable"
    );
    assert_eq!(
        std::fs::read(root.0.join(usage::RECEIPTS)).unwrap(),
        retained_usage,
        "unknown spend is never refunded"
    );
    resources::hold(&root.0, &next_policy.sha256().unwrap(), &stop, deadline()).unwrap();
    let held_epoch = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    for reused in [
        &policy,
        &Policy {
            epoch: policy.epoch.clone(),
            ..next_policy.clone()
        },
    ] {
        assert!(
            resources::reconcile_checked(
                &root.0,
                &held_epoch,
                reused,
                &stop,
                deadline(),
                |_, _| panic!("old epoch identifiers cannot reach producer checks")
            )
            .is_err()
        );
    }
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        held_epoch
    );
    let third_policy = Policy {
        epoch: "epoch-three".into(),
        ..next_policy.clone()
    };
    resources::reconcile_checked(
        &root.0,
        &held_epoch,
        &third_policy,
        &stop,
        deadline(),
        |_, _| Ok(decision.clone()),
    )
    .unwrap();
    let history =
        oms_json::parse_strict(&std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap()).unwrap();
    let history = history.get("resources").unwrap();
    assert_eq!(
        history
            .get("previous_policies")
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        history
            .get("epoch_decisions")
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(usage::load(&root.0).unwrap().calls.len(), 2);

    let fresh_binding = resource_binding(&third_policy);
    physical::begin_bound_checked(
        &root.0,
        physical_request(identity("call_fresh_epoch"), false),
        &fresh_binding,
        &stop,
        deadline(),
        |_, _| Ok(()),
    )
    .unwrap();
    assert_eq!(
        resources::occupancy(&root.0, &stop)
            .unwrap()
            .unwrap()
            .invocations,
        1
    );

    let sessions = Temp::new();
    let session_policy = Policy {
        max_invocations: 2,
        ..policy.clone()
    };
    resources::activate(&sessions.0, &session_policy, None, &stop, deadline()).unwrap();
    let session_binding = Binding {
        policy_sha256: session_policy.sha256().unwrap(),
        persistent_session: true,
        ..legacy.clone()
    };
    let session_id = identity("call_persistent");
    physical::begin_bound_checked(
        &sessions.0,
        physical_request(session_id.clone(), false),
        &session_binding,
        &stop,
        deadline(),
        |_, _| Ok(()),
    )
    .unwrap();
    let proof = cleanup(&session_id.call_id, Scope::ProcessGroup);
    resources::settle_execution(
        &sessions.0,
        &session_binding,
        &PhysicalCall::new(&session_id.call_id).unwrap(),
        &proof,
        1,
        &stop,
        deadline(),
    )
    .unwrap();
    let total = resources::occupancy(&sessions.0, &stop).unwrap().unwrap();
    assert_eq!((total.invocations, total.open_processes), (0, 1));
    assert!(
        physical::begin_bound_checked(
            &sessions.0,
            physical_request(identity("call_open_cap"), false),
            &session_binding,
            &stop,
            deadline(),
            |_, _| Ok(())
        )
        .is_err()
    );
    let session_call = PhysicalCall::new(&session_id.call_id).unwrap();
    let narrow_proof = cleanup(&session_id.call_id, Scope::Leader);
    assert!(
        resources::close_session(
            &sessions.0,
            &session_binding,
            &session_call,
            &narrow_proof,
            2,
            &stop,
            deadline()
        )
        .is_err(),
        "leader cleanup cannot close a process-group session"
    );
    assert!(
        resources::close_session(
            &sessions.0,
            &session_binding,
            &session_call,
            &proof,
            1,
            &stop,
            deadline()
        )
        .is_err(),
        "session close uses its current independent revision"
    );
    assert!(
        resources::close_session(
            &sessions.0,
            &session_binding,
            &session_call,
            &foreign,
            2,
            &stop,
            deadline()
        )
        .is_err()
    );
    resources::close_session(
        &sessions.0,
        &session_binding,
        &session_call,
        &proof,
        2,
        &stop,
        deadline(),
    )
    .unwrap();
    let closed = std::fs::read(sessions.0.join(dispatch::REGISTRY)).unwrap();
    resources::close_session(
        &sessions.0,
        &session_binding,
        &session_call,
        &proof,
        2,
        &stop,
        deadline(),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(sessions.0.join(dispatch::REGISTRY)).unwrap(),
        closed
    );
    assert_eq!(
        resources::occupancy(&sessions.0, &stop)
            .unwrap()
            .unwrap()
            .open_processes,
        0
    );
    let idle_id = identity("call_idle_session");
    physical::begin_bound_checked(
        &sessions.0,
        physical_request(idle_id.clone(), false),
        &session_binding,
        &stop,
        deadline(),
        |_, _| Ok(()),
    )
    .unwrap();
    sessions.write(&decision.record, decision_body);
    let idle_call = PhysicalCall::new(&idle_id.call_id).unwrap();
    let before_idle = std::fs::read(sessions.0.join(dispatch::REGISTRY)).unwrap();
    assert!(
        resources::idle_session_checked(
            &sessions.0,
            &session_binding,
            &idle_call,
            1,
            &stop,
            deadline(),
            |_, _| Err(oms_command_telemetry::store::StoreError::Changed)
        )
        .is_err()
    );
    assert_eq!(
        std::fs::read(sessions.0.join(dispatch::REGISTRY)).unwrap(),
        before_idle
    );
    resources::idle_session_checked(
        &sessions.0, &session_binding, &idle_call, 1, &stop, deadline(), |_, target| {
            assert!(matches!(target, DecisionTarget::SessionIdle { call, revision: 1, .. } if *call == &idle_call));
            Ok(decision.clone())
        }
    ).unwrap();
    resources::idle_session_checked(
        &sessions.0,
        &session_binding,
        &idle_call,
        1,
        &stop,
        deadline(),
        |_, _| Ok(decision.clone()),
    )
    .unwrap();
    let total = resources::occupancy(&sessions.0, &stop).unwrap().unwrap();
    assert_eq!((total.invocations, total.open_processes), (0, 1));
    let idle_proof = cleanup(&idle_id.call_id, Scope::ProcessGroup);
    resources::close_session(
        &sessions.0,
        &session_binding,
        &idle_call,
        &idle_proof,
        2,
        &stop,
        deadline(),
    )
    .unwrap();

    let strict = Temp::new();
    resources::activate(&strict.0, &policy, None, &stop, deadline()).unwrap();
    let strict_binding = Binding {
        cleanup_scopes: vec![Scope::WholeTree],
        ..legacy.clone()
    };
    let strict_id = identity("call_narrow_proof");
    physical::begin_bound_checked(
        &strict.0,
        physical_request(strict_id.clone(), false),
        &strict_binding,
        &stop,
        deadline(),
        |_, _| Ok(()),
    )
    .unwrap();
    let proof = cleanup(&strict_id.call_id, Scope::ProcessGroup);
    assert!(
        resources::settle_execution(
            &strict.0,
            &strict_binding,
            &PhysicalCall::new(&strict_id.call_id).unwrap(),
            &proof,
            1,
            &stop,
            deadline()
        )
        .is_err()
    );
    assert_eq!(
        resources::occupancy(&strict.0, &stop)
            .unwrap()
            .unwrap()
            .invocations,
        1
    );

    for only_receipt in [false, true] {
        let old = Temp::new();
        if only_receipt {
            usage::begin(&old.0, identity("call_old_receipt"), None, &stop).unwrap();
        } else {
            physical::begin(
                &old.0,
                identity("call_old_main"),
                None,
                true,
                &stop,
                deadline(),
            )
            .unwrap();
        }
        let old_registry = dispatch::read_snapshot(&old.0, &stop).unwrap();
        let old_usage = std::fs::read(old.0.join(usage::RECEIPTS)).unwrap();
        assert!(
            resources::activate(&old.0, &policy, old_registry.as_deref(), &stop, deadline())
                .is_err()
        );
        assert_eq!(
            dispatch::read_snapshot(&old.0, &stop).unwrap(),
            old_registry
        );
        assert_eq!(
            std::fs::read(old.0.join(usage::RECEIPTS)).unwrap(),
            old_usage
        );
    }
}

#[test]
fn resource_partial_registration_and_reviewer_headroom_keep_liability() {
    use oms_command_telemetry::store::{
        dispatch,
        physical::{self, Registration},
        resources::{self, Policy},
    };
    use oms_lock::{Lock, Mode, Settings};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::sync::{Arc, Barrier};
    use std::time::{Duration, Instant};
    let stop = AtomicBool::new(false);
    let deadline = || Instant::now() + Duration::from_secs(3);
    let policy = resource_policy();
    let binding = resource_binding(&policy);
    assert_eq!(Policy::parse(&policy.to_json().unwrap()).unwrap(), policy);
    let unsupported = String::from_utf8(policy.to_json().unwrap())
        .unwrap()
        .replace("repository-host-local-observed", "provider-account-global");
    assert!(Policy::parse(unsupported.as_bytes()).is_err());
    assert!(
        Policy {
            max_invocations: 0,
            ..policy.clone()
        }
        .sha256()
        .is_err()
    );
    let root = Temp::new();
    assert!(resources::activate(&root.0, &policy, None, &stop, Instant::now()).is_err());
    assert!(
        resources::activate(&root.0, &policy, None, &AtomicBool::new(true), deadline()).is_err()
    );
    assert!(!root.0.join(dispatch::REGISTRY).exists());
    resources::activate(&root.0, &policy, None, &stop, deadline()).unwrap();
    root.write(usage::RECEIPTS, b"");
    std::fs::set_permissions(
        root.0.join(".oms/usage"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    std::fs::set_permissions(
        root.0.join(usage::RECEIPTS),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let target = oms_command_telemetry::store::canonical_index(
        &root.0,
        Some(Path::new(usage::RECEIPTS)),
        false,
        false,
    )
    .unwrap();
    let mut settings = Settings::from_env().unwrap();
    settings.mode = Mode::LegacyAuto;
    let held = Lock::for_file(&target, settings)
        .unwrap()
        .try_acquire()
        .unwrap();
    let request = || physical_request(identity("call_partial_resource"), false);
    let failed = physical::begin_bound_checked(
        &root.0,
        request(),
        &binding,
        &stop,
        Instant::now() + Duration::from_millis(70),
        |_, _| Ok(()),
    )
    .unwrap_err();
    assert!(failed.publication_uncertain);
    assert_eq!(
        physical::load(&root.0, &stop).unwrap()[0].phase,
        physical::Phase::Reserved
    );
    assert_eq!(
        resources::occupancy(&root.0, &stop)
            .unwrap()
            .unwrap()
            .invocations,
        1
    );
    assert!(usage::load(&root.0).unwrap().calls.is_empty());
    drop(held);
    let partial = std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap();
    assert!(matches!(
        physical::begin_bound_checked(
            &root.0,
            request(),
            &binding,
            &stop,
            deadline(),
            |_, _| panic!("partial replay cannot resend")
        ),
        Ok(Registration::Existing {
            phase: physical::Phase::Reserved,
            receipt: None
        })
    ));
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        partial
    );
    assert!(
        physical::begin_bound_checked(
            &root.0,
            physical_request(identity("call_after_partial"), false),
            &binding,
            &stop,
            deadline(),
            |_, _| Ok(())
        )
        .is_err()
    );
    assert_eq!(
        std::fs::read(root.0.join(dispatch::REGISTRY)).unwrap(),
        partial
    );

    let reviews = Temp::new();
    let policy = Policy {
        max_invocations: 2,
        max_open_processes: 2,
        reviewer_headroom: 1,
        ..policy.clone()
    };
    let binding = resource_binding(&policy);
    resources::activate(&reviews.0, &policy, None, &stop, deadline()).unwrap();
    let Registration::New(receipt) = physical::begin_bound_checked(
        &reviews.0,
        physical_request(identity("call_worker"), false),
        &binding,
        &stop,
        deadline(),
        |_, _| Ok(()),
    )
    .unwrap() else {
        panic!("worker admission");
    };
    let mut final_ = observe(receipt, 1, 0, Cost::Unknown);
    final_.cleanup_complete = Some(true);
    usage::record(&reviews.0, &final_, &stop).unwrap();
    assert_eq!(
        resources::occupancy(&reviews.0, &stop)
            .unwrap()
            .unwrap()
            .invocations,
        1,
        "a usage boolean cannot release a resource claim"
    );
    let exhausted = physical::begin_bound_checked(
        &reviews.0,
        physical_request(identity("call_worker_overflow"), false),
        &binding,
        &stop,
        deadline(),
        |_, _| Ok(()),
    )
    .unwrap_err();
    assert_eq!(exhausted.exit_code(), 3);
    let reviewer = resources::Binding {
        reviewer: true,
        ..binding.clone()
    };
    physical::begin_bound_checked(
        &reviews.0,
        physical_request(identity("call_reviewer"), false),
        &reviewer,
        &stop,
        deadline(),
        |_, _| Ok(()),
    )
    .unwrap();
    assert_eq!(
        resources::occupancy(&reviews.0, &stop)
            .unwrap()
            .unwrap()
            .invocations,
        2
    );
    assert!(
        physical::begin_bound_checked(
            &reviews.0,
            physical_request(identity("call_reviewer_overflow"), false),
            &reviewer,
            &stop,
            deadline(),
            |_, _| Ok(())
        )
        .is_err()
    );

    let racing = Temp::new();
    let barrier = Arc::new(Barrier::new(3));
    let (activation, receipt) = std::thread::scope(|scope| {
        let repo = &racing.0;
        let policy = &policy;
        let stop = &stop;
        let start = barrier.clone();
        let activate = scope.spawn(move || {
            start.wait();
            resources::activate(repo, policy, None, stop, deadline())
        });
        let start = barrier.clone();
        let receipt = scope.spawn(move || {
            start.wait();
            usage::begin(repo, identity("call_racing_receipt"), None, stop)
        });
        barrier.wait();
        (activate.join().unwrap(), receipt.join().unwrap())
    });
    assert_ne!(
        activation.is_ok(),
        receipt.is_ok(),
        "activation and direct receipt must serialize"
    );
    if activation.is_ok() {
        assert!(usage::load(&racing.0).unwrap().calls.is_empty());
        assert_eq!(
            resources::occupancy(&racing.0, &stop)
                .unwrap()
                .unwrap()
                .invocations,
            0
        );
    } else {
        assert!(resources::snapshot(&racing.0, &stop).unwrap().is_none());
        assert_eq!(usage::load(&racing.0).unwrap().calls.len(), 1);
    }
}

#[test]
fn receipts_are_absolute_idempotent_and_revision_ordered() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let identity = Identity {
        account: None,
        ..bound_identity("call_one")
    };
    let initial = usage::begin(&root.0, identity, None, &stop).unwrap();
    let raw = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let row = oms_context::parse_json(&raw).unwrap();
    assert_eq!(
        support::field(&row, "schema"),
        &oms_context::Json::Number("2".into())
    );
    assert_eq!(
        support::field(&row, "cleanup_complete"),
        &oms_context::Json::Null
    );
    // Schema 1 remains readable with unknown cleanup, and identical recording
    // preserves those historical bytes before schema-2 revisions are appended.
    let mut legacy = oms_json::parse_strict(&raw).unwrap();
    let oms_json::Value::Object(ref mut fields) = legacy else {
        panic!("receipt object");
    };
    fields.remove(&oms_json::PyString::from("cleanup_complete"));
    fields.insert("schema".into(), oms_json::Value::integer("1").unwrap());
    let mut legacy = oms_json::session_call_key_json_bytes(&legacy).unwrap();
    legacy.push(b'\n');
    root.write(usage::RECEIPTS, &legacy);
    assert_eq!(
        usage::load(&root.0).unwrap().calls[0]
            .receipt
            .cleanup_complete,
        None
    );
    assert!(!usage::record(&root.0, &initial, &stop).unwrap());
    assert_eq!(std::fs::read(root.0.join(usage::RECEIPTS)).unwrap(), legacy);
    assert_eq!(usage::load(&root.0).unwrap().calls[0].tokens, None);
    let mut partial = observe(initial.clone(), 2, 40, Cost::Unknown);
    partial.phase = Phase::Partial;
    usage::record(&root.0, &partial, &stop).unwrap();
    assert_eq!(
        usage::load(&root.0).unwrap().attributed_calls()[0].usage,
        AttributedUsage::default()
    );
    let mut final_ = observe(initial.clone(), 4, 100, Cost::Reported(90));
    final_.usage = Usage {
        input_tokens: Some(70),
        output_tokens: Some(30),
        cache_read_tokens: Some(20),
        cache_write_tokens: Some(0),
        cache_in_input: Some(true),
        total_tokens: None,
    };
    assert!(usage::record(&root.0, &final_, &stop).unwrap());
    let before_duplicate = std::fs::metadata(root.0.join(usage::RECEIPTS)).unwrap();
    assert!(!usage::record(&root.0, &final_, &stop).unwrap());
    let after_duplicate = std::fs::metadata(root.0.join(usage::RECEIPTS)).unwrap();
    assert_eq!(before_duplicate.ino(), after_duplicate.ino());
    assert_eq!(
        before_duplicate.modified().unwrap(),
        after_duplicate.modified().unwrap()
    );
    usage::record(
        &root.0,
        &observe(initial.clone(), 3, 80, Cost::Reported(70)),
        &stop,
    )
    .unwrap();
    let current = usage::load(&root.0).unwrap();
    assert_eq!(current.calls[0].tokens, Some(100));
    assert_eq!(current.calls[0].cost_microusd, Some(90));
    assert_eq!(
        current.attributed_calls(),
        [AttributedCall {
            call_id: "call_one",
            attempt_id: "att_call_one",
            provider: "codex",
            usage: AttributedUsage {
                input_tokens: Some(70),
                output_tokens: Some(30),
                cache_read_tokens: Some(20),
                cache_write_tokens: Some(0),
                total_tokens: Some(100),
                reasoning_tokens: None,
            }
        }]
    );
    let spent = budget::project(
        &Policy {
            tokens: Some(Limit {
                max: 1000,
                per_call: 1000,
            }),
            cost_microusd: Some(Limit {
                max: 1000,
                per_call: 1000,
            }),
        },
        &current,
        &[Operation {
            id: "op_call_one",
            state: OperationState::Settled,
        }],
        &[],
    )
    .unwrap();
    assert_eq!(spent.tokens.committed, 100);
    assert_eq!(spent.cost_microusd.committed, 90);
    let before = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let mut reassigned = final_.clone();
    reassigned.revision = 5;
    reassigned.identity.attempt_id = Some("att_other".into());
    assert!(
        usage::record(&root.0, &reassigned, &stop)
            .unwrap_err()
            .to_string()
            .contains("conflicting usage call identity")
    );
    let conflict = observe(initial.clone(), 4, 101, Cost::Reported(90));
    assert!(
        usage::record(&root.0, &conflict, &stop)
            .unwrap_err()
            .to_string()
            .contains("conflicting usage receipt revision")
    );
    assert_eq!(before, std::fs::read(root.0.join(usage::RECEIPTS)).unwrap());
    usage::record(&root.0, &observe(initial, 5, 75, Cost::Reported(0)), &stop).unwrap();
    let corrected = usage::load(&root.0).unwrap();
    assert_eq!(corrected.calls[0].tokens, Some(75));
    assert_eq!(corrected.calls[0].cost_microusd, Some(0));
    assert_eq!(
        corrected.attributed_calls()[0].usage,
        AttributedUsage {
            total_tokens: Some(75),
            ..AttributedUsage::default()
        }
    );
    // The existing read-only telemetry verb exposes the canonical lifetime
    // authority even when the artifact index has no retained rows.
    let report = root.call(&["--json"]);
    assert_eq!(report.0, 0);
    let report = oms_context::parse_json(&report.1).unwrap();
    let lifetime = support::field(&report, "lifetime_provider_usage");
    assert_eq!(
        support::field(lifetime, "tokens"),
        &oms_context::Json::Number("75".into())
    );
    assert_eq!(
        support::field(lifetime, "cost_microusd"),
        &oms_context::Json::Number("0".into())
    );
    let retained = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let metadata = std::fs::metadata(root.0.join(usage::RECEIPTS)).unwrap();
    let storage = support::field(lifetime, "storage");
    for (field, expected) in [
        ("retained_bytes", retained.len()),
        ("receipt_rows", 5),
        ("max_bytes", oms_command_telemetry::store::MAX_INDEX_BYTES),
        (
            "remaining_bytes",
            oms_command_telemetry::store::MAX_INDEX_BYTES - retained.len(),
        ),
    ] {
        assert_eq!(
            support::field(storage, field),
            &oms_context::Json::Number(expected.to_string())
        );
    }
    assert_eq!(
        support::text(support::field(storage, "update_mode")),
        "full-ledger-atomic-replacement"
    );
    let filtered = root.call(&["--by", "role", "--since", "2027-01-01", "--json"]);
    assert_eq!(filtered.0, 0);
    let filtered = oms_context::parse_json(&filtered.1).unwrap();
    assert_eq!(
        support::field(
            support::field(&filtered, "lifetime_provider_usage"),
            "storage"
        ),
        storage,
        "artifact windows do not hide retained receipt revisions"
    );
    let human = root.call(&[]);
    assert_eq!(human.0, 0);
    assert!(String::from_utf8_lossy(&human.1).contains(&format!(
        "usage storage: retained-bytes={} receipt-rows=5",
        retained.len()
    )));
    let after = std::fs::metadata(root.0.join(usage::RECEIPTS)).unwrap();
    assert_eq!(after.ino(), metadata.ino());
    assert_eq!(after.modified().unwrap(), metadata.modified().unwrap());
    assert_eq!(
        std::fs::read(root.0.join(usage::RECEIPTS)).unwrap(),
        retained
    );
}
#[test]
fn cumulative_resume_has_a_baseline_and_separate_account_session_identity() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let session = Cumulative {
        session_id: "session_one".into(),
        baseline_unknown: false,
    };
    let a = usage::begin(
        &root.0,
        bound_identity("call_one"),
        Some(session.clone()),
        &stop,
    )
    .unwrap();
    assert!(
        usage::begin(
            &root.0,
            identity("call_overlap"),
            Some(session.clone()),
            &stop
        )
        .is_err()
    );
    usage::record(
        &root.0,
        &observe(a.clone(), 1, 100, Cost::Reported(1000)),
        &stop,
    )
    .unwrap();
    let b = usage::begin(
        &root.0,
        bound_identity("call_two"),
        Some(Cumulative {
            baseline_unknown: true,
            ..session.clone()
        }),
        &stop,
    )
    .unwrap();
    usage::record(
        &root.0,
        &observe(b.clone(), 1, 150, Cost::Reported(1400)),
        &stop,
    )
    .unwrap();
    let mut other_account = bound_identity("call_three");
    other_account.account = Some("account_two".into());
    let c = usage::begin(&root.0, other_account, Some(session), &stop).unwrap();
    usage::record(&root.0, &observe(c, 1, 25, Cost::Reported(250)), &stop).unwrap();
    let d = usage::begin(
        &root.0,
        bound_identity("call_four"),
        Some(Cumulative {
            session_id: "session_two".into(),
            baseline_unknown: true,
        }),
        &stop,
    )
    .unwrap();
    usage::record(&root.0, &observe(d, 1, 200, Cost::Reported(2000)), &stop).unwrap();
    let calls = usage::load(&root.0).unwrap().calls;
    assert_eq!(
        calls.iter().map(|c| c.tokens).collect::<Vec<_>>(),
        vec![Some(100), Some(50), Some(25), None]
    );
    assert_eq!(calls[1].cost_microusd, Some(400));
    // A late correction changes the old allocation and its following delta,
    // while the session's latest measured total still counts exactly once.
    usage::record(&root.0, &observe(a, 2, 90, Cost::Reported(800)), &stop).unwrap();
    let projection = usage::load(&root.0).unwrap();
    let calls = &projection.calls;
    assert_eq!(calls[0].tokens, Some(90));
    assert_eq!(calls[1].tokens, Some(60));
    assert_eq!(calls[1].cost_microusd, Some(600));
    assert_eq!(
        projection
            .attributed_calls()
            .iter()
            .map(|c| (c.call_id, c.usage.total_tokens))
            .collect::<Vec<_>>(),
        [
            ("call_one", Some(90)),
            ("call_two", Some(60)),
            ("call_three", Some(25)),
            ("call_four", None),
        ]
    );
    usage::record(&root.0, &observe(b, 2, 85, Cost::Reported(700)), &stop).unwrap();
    let calls = usage::load(&root.0).unwrap().calls;
    assert!(calls[1].conflict);
    assert_eq!(calls[1].tokens, None);

    // Reload from durable bytes after every observation. Upgrades, registration
    // changes, missing proof and a later return to an old home cannot bridge a
    // cumulative baseline; the following proven observation may re-anchor it.
    let scoped = Temp::new();
    let cases = [
        ("legacy", None, Phase::Final, 100, Some(100)),
        ("legacy_next", None, Phase::Final, 130, Some(30)),
        ("upgraded", Some('a'), Phase::Final, 200, None),
        ("same_home", Some('a'), Phase::Final, 230, Some(30)),
        ("registered_again", Some('b'), Phase::Final, 500, None),
        ("new_home", Some('b'), Phase::Final, 540, Some(40)),
        ("downgrade", None, Phase::Final, 550, None),
        ("still_unproved", None, Phase::Final, 560, None),
        ("proof_returned", Some('b'), Phase::Final, 600, None),
        ("proof_continued", Some('b'), Phase::Final, 650, Some(50)),
        ("incomplete", Some('b'), Phase::Unknown, 660, None),
        ("after_gap", Some('b'), Phase::Final, 680, None),
        ("reanchored", Some('b'), Phase::Final, 700, Some(20)),
        ("old_home", Some('a'), Phase::Final, 740, None),
        ("reset", Some('a'), Phase::Final, 730, None),
        ("after_reset", Some('a'), Phase::Final, 760, None),
        ("continued", Some('a'), Phase::Final, 780, Some(20)),
    ];
    for (index, (call, scope, phase, total, expected)) in cases.into_iter().enumerate() {
        let receipt = usage::begin(
            &scoped.0,
            Identity {
                account_scope_sha256: scope.map(|scope| scope.to_string().repeat(64)),
                ..bound_identity(call)
            },
            Some(Cumulative {
                session_id: "same_thread".into(),
                baseline_unknown: index != 0,
            }),
            &stop,
        )
        .unwrap();
        let mut receipt = observe(receipt, 1, total, Cost::Reported(total * 10));
        receipt.phase = phase;
        usage::record(&scoped.0, &receipt, &stop).unwrap();
        let projection = usage::load(&scoped.0).unwrap();
        assert_eq!(projection.calls[index].tokens, expected, "ledger: {call}");
        assert_eq!(
            projection.calls[index].cost_microusd,
            expected.map(|value| value * 10),
            "cost: {call}"
        );
        assert_eq!(
            projection.attributed_calls()[index].usage.total_tokens,
            expected,
            "Board: {call}"
        );
    }
}

#[test]
fn cumulative_attribution_does_not_bridge_unobserved_dimensions() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let record = |call: &str,
                  phase,
                  cache_in_input,
                  [input, output, read, write, total]: [Option<u64>; 5]| {
        let identity = if matches!(call, "unbound" | "unbound_gap") {
            identity(call)
        } else {
            bound_identity(call)
        };
        let mut receipt = usage::begin(
            &root.0,
            identity,
            Some(Cumulative {
                session_id: "session_one".into(),
                baseline_unknown: call != "fresh",
            }),
            &stop,
        )
        .unwrap();
        if call == "unknown" {
            let pending = usage::load(&root.0).unwrap();
            assert_eq!(
                pending.attributed_calls().last().unwrap().usage,
                AttributedUsage::default()
            );
        }
        receipt.revision = 1;
        receipt.phase = phase;
        receipt.usage = Usage {
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: read,
            cache_write_tokens: write,
            cache_in_input: Some(cache_in_input),
            total_tokens: total,
        };
        usage::record(&root.0, &receipt, &stop).unwrap();
        receipt
    };
    let inclusive = |call, totals| record(call, Phase::Final, true, totals);
    inclusive("fresh", [60, 20, 40, 5, 90].map(Some));
    inclusive("unbound", [80, 25, 50, 7, 115].map(Some));
    inclusive("no_cache", [Some(95), Some(25), None, Some(9), Some(130)]);
    inclusive("no_total", [Some(105), Some(30), Some(55), Some(10), None]);
    inclusive("complete", [115, 35, 58, 10, 160].map(Some));
    let mut unknown = record(
        "unknown",
        Phase::Unknown,
        true,
        [125, 43, 62, 12, 180].map(Some),
    );
    inclusive("reanchor", [140, 48, 65, 15, 195].map(Some));
    inclusive("resumed", [150, 53, 70, 15, 210].map(Some));
    record(
        "basis_changed",
        Phase::Final,
        false,
        [40, 57, 73, 16, 250].map(Some),
    );
    record(
        "same_basis",
        Phase::Final,
        false,
        [45, 60, 75, 16, 260].map(Some),
    );
    record(
        "unbound_gap",
        Phase::Unknown,
        false,
        [50, 62, 75, 16, 270].map(Some),
    );
    record(
        "after_unbound_gap",
        Phase::Final,
        false,
        [55, 64, 76, 16, 280].map(Some),
    );

    let assert_attribution = || {
        let projection = usage::load(&root.0).unwrap();
        let calls = projection.attributed_calls();
        let expected = [
            ("fresh", [60, 20, 40, 5, 90].map(Some)),
            ("no_cache", [Some(15), Some(0), None, Some(2), Some(15)]),
            ("no_total", [Some(10), Some(5), None, Some(1), None]),
            ("complete", [Some(10), Some(5), Some(3), Some(0), None]),
            ("unknown", [None; 5]),
            ("reanchor", [None; 5]),
            ("resumed", [10, 5, 5, 0, 15].map(Some)),
            ("basis_changed", [None, Some(4), Some(3), Some(1), Some(40)]),
            ("same_basis", [5, 3, 2, 0, 10].map(Some)),
            ("after_unbound_gap", [None; 5]),
        ];
        assert_eq!(calls.len(), expected.len());
        for (call, (id, [input, output, read, write, total])) in calls.iter().zip(expected) {
            assert_eq!(call.call_id, id);
            assert_eq!(call.attempt_id, format!("att_{id}"));
            assert_eq!(
                call.usage,
                AttributedUsage {
                    input_tokens: input,
                    output_tokens: output,
                    cache_read_tokens: read,
                    cache_write_tokens: write,
                    total_tokens: total,
                    reasoning_tokens: None,
                },
                "{id}"
            );
        }
    };
    assert_attribution();
    unknown.revision = 2;
    unknown.phase = Phase::Partial;
    usage::record(&root.0, &unknown, &stop).unwrap();
    assert_attribution();
    unknown.revision = 3;
    unknown.phase = Phase::Pending;
    unknown.usage = Usage::default();
    usage::record(&root.0, &unknown, &stop).unwrap();
    assert_attribution();
}

#[test]
fn cumulative_attribution_withholds_resets_and_contradictory_deltas() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let cases = [
        ("fresh", 50, 20, 10, 90, Some(90)),
        ("cost_decrease", 55, 23, 12, 100, Some(10)),
        ("input_decrease", 4, 25, 4, 110, None),
        ("resume_after_decrease", 10, 30, 6, 120, None),
        ("anchored_after_decrease", 13, 32, 7, 130, Some(10)),
        ("cache_delta_exceeds_input", 14, 33, 11, 140, None),
        ("resume_after_cache", 18, 36, 12, 147, None),
        ("anchored_after_cache", 22, 39, 13, 155, Some(8)),
        ("total_delta_too_small", 30, 45, 14, 165, None),
        ("resume_after_total", 31, 47, 15, 170, None),
        ("anchored_after_total", 32, 48, 16, 175, Some(5)),
        ("repeated_fresh", 33, 49, 17, 180, None),
        ("resume_after_fresh", 35, 50, 18, 190, None),
        ("anchored_after_fresh", 37, 52, 19, 200, Some(10)),
    ];
    for (call, input, output, read, total, _) in cases {
        let receipt = usage::begin(
            &root.0,
            bound_identity(call),
            Some(Cumulative {
                session_id: "session_one".into(),
                baseline_unknown: !matches!(call, "fresh" | "repeated_fresh"),
            }),
            &stop,
        )
        .unwrap();
        let cost = match call {
            "fresh" => 100,
            "cost_decrease" => 90,
            _ => total,
        };
        let mut receipt = observe(receipt, 1, total, Cost::Reported(cost));
        receipt.usage.input_tokens = Some(input);
        receipt.usage.output_tokens = Some(output);
        receipt.usage.cache_read_tokens = Some(read);
        receipt.usage.cache_in_input = Some(true);
        usage::record(&root.0, &receipt, &stop).unwrap();
    }
    let projection = usage::load(&root.0).unwrap();
    assert!(projection.calls[1].conflict, "legacy cost decrease");
    assert!(!projection.calls[2].conflict, "legacy sees growing totals");
    let calls = projection.attributed_calls();
    assert_eq!(calls.len(), cases.len());
    for (call, (id, _, _, _, _, total)) in calls.iter().zip(cases) {
        assert_eq!(call.call_id, id);
        assert_eq!(call.usage.total_tokens, total, "{id}");
        if total.is_none() {
            assert_eq!(call.usage, AttributedUsage::default(), "{id}");
        }
    }

    let scoped = Temp::new();
    for (call, input, output, read, total, expected) in [cases[0], cases[2], cases[3], cases[4]] {
        let receipt = usage::begin(
            &scoped.0,
            Identity {
                account_scope_sha256: Some("a".repeat(64)),
                ..bound_identity(call)
            },
            Some(Cumulative {
                session_id: "session_one".into(),
                baseline_unknown: call != "fresh",
            }),
            &stop,
        )
        .unwrap();
        let mut receipt = observe(receipt, 1, total, Cost::Reported(total * 10));
        receipt.usage.input_tokens = Some(input);
        receipt.usage.output_tokens = Some(output);
        receipt.usage.cache_read_tokens = Some(read);
        receipt.usage.cache_in_input = Some(true);
        usage::record(&scoped.0, &receipt, &stop).unwrap();
        let projection = usage::load(&scoped.0).unwrap();
        let accounted = projection.calls.last().unwrap();
        assert_eq!(accounted.tokens, expected, "scoped ledger: {call}");
        assert_eq!(
            accounted.cost_microusd,
            expected.map(|value| value * 10),
            "scoped ledger cost: {call}"
        );
        assert_eq!(accounted.conflict, call == "input_decrease");
        assert_eq!(
            projection
                .attributed_calls()
                .last()
                .unwrap()
                .usage
                .total_tokens,
            expected,
            "scoped Board: {call}",
        );
    }
}

#[test]
fn cumulative_attribution_fences_only_the_ambiguous_provider_session() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let account_one = ("codex", Some("one"), "one");
    let account_two = ("codex", Some("two"), "one");
    let account_three = ("codex", Some("three"), "one");
    let renamed = ("codex", Some("renamed"), "one");
    let unproved_alias = ("codex", Some("unproved"), "one");
    let legacy_one = ("codex", Some("legacy_one"), "legacy");
    let legacy_two = ("codex", Some("legacy_two"), "legacy");
    let other_provider = ("agy", Some("one"), "one");
    let other_session = ("codex", Some("one"), "two");
    let cases = [
        ("fresh", account_one, true, 20, Some(20)),
        ("other_account", account_two, true, 30, Some(30)),
        ("other_provider", other_provider, true, 40, Some(40)),
        ("other_session", other_session, true, 50, Some(50)),
        ("late_unnamed_fresh", ("codex", None, "one"), true, 55, None),
        ("repeated_fresh", account_one, true, 57, None),
        ("resume_one", account_one, false, 60, None),
        ("resume_two", account_two, false, 65, None),
        ("unproven_fresh", account_three, true, 70, None),
        ("next_one", account_one, false, 75, Some(15)),
        ("next_two", account_two, false, 80, Some(15)),
        ("next_three", account_three, false, 85, Some(15)),
        ("next_provider", other_provider, false, 90, Some(50)),
        ("next_session", other_session, false, 95, Some(45)),
        ("renamed", renamed, false, 100, None),
        ("alias_returned", account_one, false, 115, None),
        ("next_other_account", account_two, false, 90, Some(10)),
        ("after_alias_returned", account_one, false, 120, Some(5)),
        (
            "provider_still_independent",
            other_provider,
            false,
            125,
            Some(35),
        ),
        (
            "session_still_independent",
            other_session,
            false,
            130,
            Some(35),
        ),
        ("named_home_unproved", unproved_alias, false, 140, None),
        ("first_after_unproved", account_one, false, 150, None),
        ("after_rebaseline", account_one, false, 155, Some(5)),
        ("unproved_other_home", account_two, false, 112, None),
        ("known_other_home", account_two, false, 120, Some(8)),
        ("pending_unproved_home", unproved_alias, false, 0, None),
        ("first_after_pending", account_one, false, 160, None),
        ("second_while_pending", account_one, false, 170, None),
        (
            "other_provider_after_gap",
            other_provider,
            false,
            128,
            Some(3),
        ),
        (
            "other_session_after_gap",
            other_session,
            false,
            137,
            Some(7),
        ),
        ("legacy_one_fresh", legacy_one, true, 20, Some(20)),
        ("legacy_two_fresh", legacy_two, true, 21, Some(21)),
        ("legacy_one_resume", legacy_one, false, 28, Some(8)),
    ];
    let publish = |call: &str,
                   (provider, account, session): (&str, Option<&str>, &str),
                   fresh: bool,
                   total: u64| {
        let receipt = usage::begin(
            &root.0,
            Identity {
                provider: provider.into(),
                account: account.map(str::to_owned),
                account_scope_sha256: account.and_then(|alias| {
                    let marker = match alias {
                        "one" | "renamed" => "a",
                        "two" => "b",
                        "three" => "c",
                        "unproved" | "legacy_one" | "legacy_two" => return None,
                        _ => unreachable!("unexpected fixture account"),
                    };
                    Some(marker.repeat(64))
                }),
                ..bound_identity(call)
            },
            Some(Cumulative {
                session_id: session.into(),
                baseline_unknown: !fresh,
            }),
            &stop,
        )
        .unwrap();
        if call == "pending_unproved_home" {
            return Some(receipt);
        }
        let mut receipt = observe(receipt, 1, total, Cost::Reported(total * 10));
        if call == "named_home_unproved" {
            receipt.phase = Phase::Unknown;
        }
        usage::record(&root.0, &receipt, &stop).unwrap();
        None
    };
    let mut unsettled = None;
    for (call, scope, fresh, total, _) in cases {
        if let Some(receipt) = publish(call, scope, fresh, total) {
            unsettled = Some(receipt);
        }
    }
    let projection = usage::load(&root.0).unwrap();
    let calls = projection.attributed_calls();
    assert_eq!(calls.len(), cases.len());
    for (call, (id, _, _, _, total)) in calls.iter().zip(cases) {
        assert_eq!(call.call_id, id);
        assert_eq!(call.usage.total_tokens, total, "{id}");
    }
    for (call, (_, (_, account, _), _, _, total)) in projection.calls.iter().zip(cases) {
        if account.is_some() {
            assert_eq!(
                call.tokens, total,
                "ledger: {}",
                call.receipt.identity.call_id
            );
            assert_eq!(
                call.cost_microusd,
                total.map(|value| value * 10),
                "ledger cost: {}",
                call.receipt.identity.call_id
            );
        }
    }

    let mut settled = unsettled.unwrap();
    let mut partial = settled.clone();
    partial.revision = 2;
    partial.phase = Phase::Partial;
    usage::record(&root.0, &partial, &stop).unwrap();
    let mut stale = settled.clone();
    stale.revision = 1;
    stale.phase = Phase::Unknown;
    usage::record(&root.0, &stale, &stop).unwrap();
    publish("first_after_stale_terminal", account_one, false, 173);
    publish("second_after_stale_terminal", account_one, false, 176);

    settled.revision = 3;
    settled.phase = Phase::Unknown;
    usage::record(&root.0, &settled, &stop).unwrap();
    publish("first_after_settlement", account_one, false, 180);
    publish("after_settlement_rebaseline", account_one, false, 185);
    let projection = usage::load(&root.0).unwrap();
    let board = projection.attributed_calls();
    for (id, expected) in [
        ("first_after_pending", None),
        ("second_while_pending", None),
        ("first_after_stale_terminal", None),
        ("second_after_stale_terminal", None),
        ("first_after_settlement", None),
        ("after_settlement_rebaseline", Some(5)),
    ] {
        let call = projection
            .calls
            .iter()
            .find(|call| call.receipt.identity.call_id == id)
            .unwrap();
        let attributed = board.iter().find(|call| call.call_id == id).unwrap();
        assert_eq!(call.tokens, expected, "ledger: {id}");
        assert_eq!(call.cost_microusd, expected.map(|n| n * 10), "cost: {id}");
        assert_eq!(attributed.usage.total_tokens, expected, "Board: {id}");
    }

    let session = Cumulative {
        session_id: "one".into(),
        baseline_unknown: true,
    };
    let pending = |call, account: &str, scope: &str| {
        usage::begin(
            &root.0,
            Identity {
                provider: "codex".into(),
                account: Some(account.into()),
                account_scope_sha256: Some(scope.repeat(64)),
                ..bound_identity(call)
            },
            Some(session.clone()),
            &stop,
        )
    };
    pending("pending_original", "one", "a").unwrap();
    assert!(
        pending("pending_alias", "renamed", "a")
            .unwrap_err()
            .to_string()
            .contains("resumed session has unresolved provider usage")
    );
    pending("pending_independent_home", "two", "b").unwrap();
}

#[test]
fn cumulative_attribution_fences_later_unproved_overlapping_calls() {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Order {
        SettlesBeforeMeasured,
        PendingAtMeasurement,
        StartsAfterMeasurement,
    }
    use Order::{PendingAtMeasurement, SettlesBeforeMeasured, StartsAfterMeasurement};

    for (case, provider, session, account, known_at_begin, order, expected) in [
        (
            "settled",
            "codex",
            "same",
            Some("other"),
            true,
            SettlesBeforeMeasured,
            None,
        ),
        (
            "pending",
            "codex",
            "same",
            Some("other"),
            true,
            PendingAtMeasurement,
            None,
        ),
        (
            "deferred",
            "codex",
            "same",
            Some("other"),
            false,
            PendingAtMeasurement,
            None,
        ),
        (
            "unnamed",
            "codex",
            "same",
            None,
            true,
            SettlesBeforeMeasured,
            None,
        ),
        (
            "after",
            "codex",
            "same",
            Some("other"),
            false,
            StartsAfterMeasurement,
            Some(20),
        ),
        (
            "other_provider",
            "agy",
            "same",
            Some("other"),
            true,
            SettlesBeforeMeasured,
            Some(20),
        ),
        (
            "other_session",
            "codex",
            "different",
            Some("other"),
            true,
            SettlesBeforeMeasured,
            Some(20),
        ),
    ] {
        let root = Temp::new();
        let stop = AtomicBool::new(false);
        let cumulative = |session: &str, baseline_unknown| Cumulative {
            session_id: session.into(),
            baseline_unknown,
        };
        let begin_proved = |call, fresh: bool| {
            usage::begin(
                &root.0,
                Identity {
                    account_scope_sha256: Some("a".repeat(64)),
                    ..bound_identity(call)
                },
                Some(cumulative("same", !fresh)),
                &stop,
            )
            .unwrap()
        };
        let measure = |pending, total| {
            let mut receipt = observe(pending, 1, total, Cost::Reported(total * 10));
            receipt.usage.input_tokens = Some(total / 2);
            receipt.usage.output_tokens = Some(total / 2);
            receipt.usage.cache_in_input = Some(true);
            usage::record(&root.0, &receipt, &stop).unwrap();
        };
        let begin_unproved = || {
            usage::begin(
                &root.0,
                Identity {
                    provider: provider.into(),
                    account: account.map(str::to_owned),
                    ..bound_identity("unproved")
                },
                known_at_begin.then(|| cumulative(session, true)),
                &stop,
            )
            .unwrap()
        };
        let finish_unproved = |mut pending: Receipt| {
            pending.cumulative = Some(cumulative(session, true));
            measure(pending, 110);
        };
        let check = |expected| {
            let result = usage::load(&root.0).unwrap();
            let measured = &result.calls[1];
            let board = result.attributed_calls()[1];
            assert_eq!(measured.receipt.identity.call_id, "measured");
            assert_eq!(measured.tokens, expected, "ledger total: {case}");
            assert_eq!(
                measured.cost_microusd,
                expected.map(|n| n * 10),
                "ledger cost: {case}"
            );
            assert_eq!(board.usage.total_tokens, expected, "Board total: {case}");
            assert_eq!(
                board.usage.input_tokens,
                expected.map(|n| n / 2),
                "Board input: {case}"
            );
            assert_eq!(
                board.usage.output_tokens,
                expected.map(|n| n / 2),
                "Board output: {case}"
            );
        };

        measure(begin_proved("baseline", true), 100);
        let measured = begin_proved("measured", false);
        match order {
            SettlesBeforeMeasured => {
                finish_unproved(begin_unproved());
                measure(measured, 120);
            }
            PendingAtMeasurement => {
                let pending = begin_unproved();
                measure(measured, 120);
                check(if known_at_begin { None } else { Some(20) });
                finish_unproved(pending);
            }
            StartsAfterMeasurement => {
                measure(measured, 120);
                finish_unproved(begin_unproved());
            }
        }
        check(expected);
        if expected.is_none() {
            measure(begin_proved("rebaseline", false), 130);
            measure(begin_proved("after_rebaseline", false), 138);
            let result = usage::load(&root.0).unwrap();
            let board = result.attributed_calls();
            for (index, expected) in [(3, None), (4, Some(8))] {
                assert_eq!(result.calls[index].tokens, expected, "ledger: {case}");
                assert_eq!(
                    result.calls[index].cost_microusd,
                    expected.map(|n| n * 10),
                    "cost: {case}"
                );
                assert_eq!(board[index].usage.total_tokens, expected, "Board: {case}");
            }
        }
    }
}

#[test]
fn attribution_uses_checked_standalone_totals() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let cases = [
        (
            "claude",
            Usage {
                input_tokens: Some(8),
                output_tokens: Some(5),
                cache_read_tokens: Some(700),
                cache_write_tokens: Some(30),
                cache_in_input: Some(false),
                total_tokens: None,
            },
            Some(743),
        ),
        (
            "agy",
            Usage {
                input_tokens: Some(10),
                output_tokens: Some(10),
                cache_in_input: Some(true),
                total_tokens: Some(42),
                ..Usage::default()
            },
            Some(42),
        ),
        (
            "codex",
            Usage {
                input_tokens: Some(u64::MAX),
                output_tokens: Some(1),
                cache_in_input: Some(true),
                ..Usage::default()
            },
            None,
        ),
    ];
    for (provider, usage, _) in &cases {
        let receipt = usage::begin(
            &root.0,
            Identity {
                provider: (*provider).into(),
                ..bound_identity(provider)
            },
            None,
            &stop,
        )
        .unwrap();
        let mut receipt = observe(receipt, 1, 0, Cost::Unknown);
        receipt.usage = usage.clone();
        usage::record(&root.0, &receipt, &stop).unwrap();
    }
    let projection = usage::load(&root.0).unwrap();
    let calls = projection.attributed_calls();
    assert_eq!(calls.len(), cases.len());
    for (call, (provider, _, total)) in calls.iter().zip(cases) {
        assert_eq!(call.call_id, provider);
        assert_eq!(call.provider, provider);
        assert_eq!(call.usage.total_tokens, total, "{provider}");
    }
}

#[test]
fn cumulative_attribution_derives_only_comparable_totals() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let inclusive = |input, output, total| Usage {
        input_tokens: Some(input),
        output_tokens: Some(output),
        cache_read_tokens: Some(input / 2),
        cache_in_input: Some(true),
        total_tokens: total,
        ..Usage::default()
    };
    let baseline = inclusive(10, 5, None);
    let current = inclusive(14, 7, None);
    let explicit = |usage: &Usage, tokens| Usage {
        total_tokens: Some(tokens),
        ..usage.clone()
    };
    let exclusive = |usage: &Usage, read, write| Usage {
        cache_read_tokens: read,
        cache_write_tokens: write,
        cache_in_input: Some(false),
        ..usage.clone()
    };
    let old_exclusive = exclusive(&baseline, Some(30), Some(4));
    let new_exclusive = exclusive(&current, Some(36), Some(5));
    let cases = [
        ("inclusive", baseline.clone(), current.clone(), Some(6)),
        (
            "exclusive",
            old_exclusive.clone(),
            new_exclusive.clone(),
            Some(13),
        ),
        (
            "matching_prior",
            explicit(&baseline, 15),
            current.clone(),
            Some(6),
        ),
        (
            "matching_current",
            baseline.clone(),
            explicit(&current, 21),
            Some(6),
        ),
        (
            "mismatched_prior",
            explicit(&baseline, 16),
            current.clone(),
            None,
        ),
        (
            "mismatched_current",
            baseline.clone(),
            explicit(&current, 22),
            None,
        ),
        ("basis_switch", baseline, new_exclusive.clone(), None),
        (
            "missing_cache_write",
            exclusive(&old_exclusive, Some(30), None),
            new_exclusive,
            None,
        ),
        (
            "overflowing_snapshot",
            inclusive(u64::MAX - 10, 20, None),
            inclusive(u64::MAX - 9, 21, None),
            None,
        ),
    ];
    for (session, baseline, current, expected) in cases {
        for (baseline_unknown, usage) in [(false, baseline), (true, current)] {
            let call = format!("{session}_{baseline_unknown}");
            let receipt = usage::begin(
                &root.0,
                bound_identity(&call),
                Some(Cumulative {
                    session_id: session.into(),
                    baseline_unknown,
                }),
                &stop,
            )
            .unwrap();
            let mut receipt = observe(receipt, 1, 0, Cost::Unknown);
            receipt.usage = usage;
            usage::record(&root.0, &receipt, &stop).unwrap();
        }
        let projection = usage::load(&root.0).unwrap();
        let calls = projection.attributed_calls();
        let resumed = calls.last().unwrap().usage;
        assert_eq!(resumed.total_tokens, expected, "{session}");
        assert!(resumed.output_tokens.is_some(), "{session}");
    }
}

#[test]
fn cumulative_attribution_uses_initial_fresh_unnamed_usage_once() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let cases = [
        ("unnamed_fresh", None, false, 14, Some(14)),
        ("unnamed_resume", None, true, 20, None),
        ("named_resume", Some("one"), true, 30, None),
        ("named_next", Some("one"), true, 35, Some(5)),
        ("unbound_resume", None, true, 40, None),
        ("named_reanchor", Some("one"), true, 45, None),
        ("named_recovered", Some("one"), true, 55, Some(10)),
        ("unnamed_zero", None, false, 0, Some(0)),
    ];
    for (call, account, baseline_unknown, tokens, _) in cases {
        let identity = if call == "unbound_resume" {
            identity(call)
        } else {
            bound_identity(call)
        };
        let receipt = usage::begin(
            &root.0,
            Identity {
                account: account.map(str::to_owned),
                account_scope_sha256: account.map(|_| "a".repeat(64)),
                ..identity
            },
            Some(Cumulative {
                session_id: if call == "unnamed_zero" {
                    "session_zero"
                } else {
                    "session_one"
                }
                .into(),
                baseline_unknown,
            }),
            &stop,
        )
        .unwrap();
        let mut receipt = observe(receipt, 1, tokens, Cost::Unknown);
        if call == "unnamed_fresh" {
            receipt.usage = Usage {
                input_tokens: Some(10),
                output_tokens: Some(4),
                cache_read_tokens: Some(3),
                cache_in_input: Some(true),
                ..Usage::default()
            };
        }
        usage::record(&root.0, &receipt, &stop).unwrap();
    }
    let projection = usage::load(&root.0).unwrap();
    for (call, (_, account, _, _, total)) in projection.calls.iter().zip(cases) {
        if account.is_some() {
            assert_eq!(
                call.tokens, total,
                "ledger: {}",
                call.receipt.identity.call_id
            );
        }
    }
    let calls = projection.attributed_calls();
    assert_eq!(calls.len(), cases.len() - 1);
    for (call, (id, _, _, _, total)) in calls.iter().zip(
        cases
            .into_iter()
            .filter(|(id, _, _, _, _)| *id != "unbound_resume"),
    ) {
        assert_eq!(call.call_id, id);
        assert_eq!(call.usage.total_tokens, total, "{id}");
    }
}

#[test]
fn cumulative_scope_and_cost_basis_cannot_change_or_mix() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let initial = usage::begin(&root.0, identity("call_one"), None, &stop).unwrap();
    let mut reported = observe(initial.clone(), 4, 100, Cost::Reported(1000));
    reported.cumulative = Some(Cumulative {
        session_id: "session_one".into(),
        baseline_unknown: false,
    });
    // A new provider session can first be identified after its pending registration.
    usage::record(&root.0, &reported, &stop).unwrap();
    let before = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let mut removed = observe(reported.clone(), 5, 100, Cost::Reported(1000));
    removed.cumulative = None;
    let mut reassigned = removed.clone();
    reassigned.cumulative = Some(Cumulative {
        session_id: "session_two".into(),
        baseline_unknown: false,
    });
    let mut changed_baseline = reported.clone();
    changed_baseline.revision = 5;
    changed_baseline
        .cumulative
        .as_mut()
        .unwrap()
        .baseline_unknown = true;
    let stale_per_call = observe(initial, 2, 90, Cost::Reported(900));
    for invalid in [removed, reassigned, changed_baseline, stale_per_call] {
        assert!(
            usage::record(&root.0, &invalid, &stop)
                .unwrap_err()
                .to_string()
                .contains("conflicting cumulative usage identity")
        );
        assert_eq!(before, std::fs::read(root.0.join(usage::RECEIPTS)).unwrap());
    }
    let estimate = observe(reported, 5, 100, Cost::ProviderEstimate(1000));
    assert!(
        usage::record(&root.0, &estimate, &stop)
            .unwrap_err()
            .to_string()
            .contains("conflicting cumulative cost basis")
    );
    let next = usage::begin(
        &root.0,
        identity("call_two"),
        Some(Cumulative {
            session_id: "session_one".into(),
            baseline_unknown: true,
        }),
        &stop,
    )
    .unwrap();
    let estimate = observe(next.clone(), 1, 150, Cost::ProviderEstimate(1400));
    assert!(
        usage::record(&root.0, &estimate, &stop)
            .unwrap_err()
            .to_string()
            .contains("conflicting cumulative cost basis")
    );
    usage::record(
        &root.0,
        &observe(next.clone(), 1, 150, Cost::Unknown),
        &stop,
    )
    .unwrap();
    // Missing cost may still be reconciled by later evidence with the same basis.
    usage::record(&root.0, &observe(next, 2, 150, Cost::Reported(1400)), &stop).unwrap();
    let calls = usage::load(&root.0).unwrap().calls;
    assert_eq!(calls[1].tokens, Some(50));
    assert_eq!(calls[1].cost_microusd, Some(400));
}
#[test]
fn concurrent_begins_and_repeated_final_receipts_do_not_lose_or_double_count_usage() {
    let root = Temp::new();
    std::thread::scope(|scope| {
        for n in 0..8 {
            let repo = &root.0;
            scope.spawn(move || {
                let stop = AtomicBool::new(false);
                let r = usage::begin(repo, identity(&format!("call_{n}")), None, &stop).unwrap();
                let r = observe(r, 1, 7, Cost::Reported(3));
                usage::record(repo, &r, &stop).unwrap();
                assert!(!usage::record(repo, &r, &stop).unwrap());
            });
        }
    });
    let calls = usage::load(&root.0).unwrap().calls;
    assert_eq!(calls.len(), 8);
    assert_eq!(calls.iter().map(|c| c.tokens.unwrap()).sum::<u64>(), 56);
    assert_eq!(
        calls.iter().map(|c| c.receipt.ordinal).collect::<Vec<_>>(),
        (1..=8).collect::<Vec<_>>()
    );
}
#[test]
fn unknown_cost_and_interrupted_completion_remain_explicit() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    for (n, cost) in [Cost::Unknown, Cost::Unpriced, Cost::Subscription]
        .into_iter()
        .enumerate()
    {
        let mut r = usage::begin(&root.0, identity(&format!("call_{n}")), None, &stop).unwrap();
        r = observe(r, 1, 9, cost);
        r.phase = Phase::Unknown;
        r.cleanup_complete = [Some(true), Some(false), None][n];
        usage::record(&root.0, &r, &stop).unwrap();
    }
    let calls = usage::load(&root.0).unwrap().calls;
    assert!(
        calls
            .iter()
            .all(|c| c.cost_microusd.is_none() && c.receipt.phase == Phase::Unknown)
    );
    assert_eq!(
        calls
            .iter()
            .map(|c| c.receipt.cleanup_complete)
            .collect::<Vec<_>>(),
        vec![Some(true), Some(false), None]
    );
    let before = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let mut correction = calls[0].receipt.clone();
    correction.revision += 1;
    correction.cleanup_complete = None;
    assert!(usage::record(&root.0, &correction, &stop).is_err());
    assert_eq!(std::fs::read(root.0.join(usage::RECEIPTS)).unwrap(), before);
    correction.cleanup_complete = Some(true);
    correction.phase = Phase::Final;
    correction.cost = Cost::Reported(1);
    usage::record(&root.0, &correction, &stop).unwrap();
    let mut known_usage = calls[1].receipt.clone();
    known_usage.revision += 1;
    known_usage.phase = Phase::Final;
    usage::record(&root.0, &known_usage, &stop).unwrap();
    assert_eq!(
        usage::load(&root.0).unwrap().calls[1]
            .receipt
            .cleanup_complete,
        Some(false)
    );
    let initial = usage::begin(&root.0, identity("call_interrupted"), None, &stop).unwrap();
    assert!(
        usage::record(
            &root.0,
            &observe(initial, 1, 0, Cost::Reported(0)),
            &AtomicBool::new(true)
        )
        .is_err()
    );
    assert_eq!(
        usage::load(&root.0).unwrap().calls[3].receipt.phase,
        Phase::Pending
    );
    let report = root.call(&["--json"]);
    assert_eq!(report.0, 0);
    let report = oms_context::parse_json(&report.1).unwrap();
    let lifetime = support::field(&report, "lifetime_provider_usage");
    for (key, count) in [
        ("cleanup_confirmed_calls", "1"),
        ("cleanup_incomplete_calls", "1"),
        ("cleanup_unknown_calls", "2"),
    ] {
        assert_eq!(
            support::field(lifetime, key),
            &oms_context::Json::Number(count.into())
        );
    }
}
#[test]
fn decimal_microdollars_do_not_use_floating_point_or_unknown_as_zero() {
    for (text, expected) in [
        ("0", Some(0)),
        ("1.234567", Some(1234567)),
        ("0.00000001", Some(1)),
        ("1e-7", Some(1)),
        ("1.5E2", Some(150000000)),
        ("-1", None),
        ("NaN", None),
        ("18446744073710", None),
    ] {
        assert_eq!(usage::usd_to_microusd(text), expected, "{text}");
    }
}
#[test]
fn malformed_or_conflicting_receipt_history_refuses_accounting() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let receipt = usage::begin(&root.0, identity("call_one"), None, &stop).unwrap();
    let bytes = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    let duplicate = text.replacen("\"call_id\":", "\"call_id\": \"conflict\", \"call_id\":", 1);
    assert_ne!(text, duplicate);
    let conflicting_ordinal = text.replace("\"call_one\"", "\"call_two\"");
    let conflicting_revision = text.replace("\"pending\"", "\"unknown\"");
    let unsupported = text.replace("\"schema\": 2", "\"schema\": 99");
    let invalid_cleanup = text.replace("\"cleanup_complete\": null", "\"cleanup_complete\": 1");
    let premature_cleanup =
        text.replace("\"cleanup_complete\": null", "\"cleanup_complete\": true");
    for modified in [&unsupported, &invalid_cleanup, &premature_cleanup] {
        assert_ne!(modified, &text);
    }
    assert_ne!(text, conflicting_ordinal);
    assert_ne!(text, conflicting_revision);
    let mut oversized = bytes[..bytes.len() - 1].to_vec();
    oversized.resize(oms_command_telemetry::store::MAX_ROW_BYTES, b' ');
    oversized.push(b'\n');
    for malformed in [
        bytes[..bytes.len() - 1].to_vec(),
        duplicate.into_bytes(),
        format!("{text}{conflicting_ordinal}").into_bytes(),
        format!("{text}{conflicting_revision}").into_bytes(),
        format!("{text}\n").into_bytes(),
        oversized,
        unsupported.into_bytes(),
        invalid_cleanup.into_bytes(),
        premature_cleanup.into_bytes(),
    ] {
        root.write(usage::RECEIPTS, &malformed);
        assert!(usage::load(&root.0).is_err());
        let report = root.call(&["--json"]);
        assert_ne!(report.0, 0);
        assert!(
            report.1.is_empty(),
            "invalid history has no capacity estimate"
        );
        assert!(usage::begin(&root.0, identity("call_new"), None, &stop).is_err());
        assert!(
            usage::record(
                &root.0,
                &observe(receipt.clone(), 1, 10, Cost::Reported(1)),
                &stop
            )
            .is_err()
        );
        // An identical receipt must still validate every historical revision.
        assert!(usage::record(&root.0, &receipt, &stop).is_err());
        assert_eq!(
            malformed,
            std::fs::read(root.0.join(usage::RECEIPTS)).unwrap()
        );
    }
    root.write(usage::RECEIPTS, text.replace('\n', "\r\n"));
    assert_eq!(usage::load(&root.0).unwrap().calls.len(), 1);
    assert!(!usage::record(&root.0, &receipt, &stop).unwrap());
    root.write(usage::RECEIPTS, bytes);
    let mut impossible = observe(receipt, 1, 0, Cost::Unknown);
    impossible.usage.input_tokens = Some(10);
    impossible.usage.output_tokens = Some(1);
    assert!(usage::record(&root.0, &impossible, &stop).is_err());
}

#[test]
fn optional_reasoning_evidence_is_exact_bounded_and_never_core_usage() {
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let digest = "ab".repeat(32);
    let pending = usage::begin(&root.0, bound_identity("call_one"), None, &stop).unwrap();
    let mut final_ = observe(pending, 1, 20, Cost::Unknown);
    final_.source_sha256 = Some(digest.clone());
    // Nothing is recorded for an unrecorded or non-matching receipt.
    assert!(usage::record_reasoning(&root.0, &final_, 7, &stop).is_err());
    assert!(!root.0.join(usage::REASONING).exists());
    usage::record(&root.0, &final_, &stop).unwrap();
    let core = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let load = || usage::load(&root.0).unwrap();
    assert_eq!(load().calls[0].reasoning_tokens, None);

    assert!(usage::record_reasoning(&root.0, &final_, 7, &stop).unwrap());
    assert!(!usage::record_reasoning(&root.0, &final_, 7, &stop).unwrap());
    assert!(usage::record_reasoning(&root.0, &final_, 8, &stop).is_err());
    assert_eq!(std::fs::read(root.0.join(usage::RECEIPTS)).unwrap(), core);
    let projected = load();
    assert_eq!(projected.calls[0].reasoning_tokens, Some(7));
    assert_eq!(projected.calls[0].tokens, Some(20), "totals are unchanged");
    assert_eq!(
        projected.attributed_calls()[0].usage.reasoning_tokens,
        Some(7)
    );
    assert_eq!(projected.attributed_calls()[0].usage.total_tokens, Some(20));

    let good = std::fs::read(root.0.join(usage::REASONING)).unwrap();
    let text = String::from_utf8(good.clone()).unwrap();
    // Mismatched identity, torn, duplicate-key, unknown-field and extra-schema
    // supplements leave core usage readable and reasoning unknown.
    let mut unknown = text.trim_end().to_owned();
    unknown.pop();
    let bad = [
        text.replace("call_one", "call_two"),
        text.replace("att_call_one", "att_other"),
        text.replace(&digest, &"cd".repeat(32)),
        text.replace("\"revision\": 1", "\"revision\": 2"),
        text.replacen('{', "{\"schema\":1,", 1),
        format!("{unknown},\"extra\":1}}\n"),
        text.replace("\"schema\": 1", "\"schema\": 2"),
        text.trim_end().to_owned(),
        text.replace("tokens\": 7", "tokens\": -7"),
        format!("{text}{{bad}}\n"),
    ];
    for supplement in bad {
        root.write(usage::REASONING, supplement.as_bytes());
        let projected = load();
        assert_eq!(projected.calls[0].reasoning_tokens, None, "{supplement}");
        assert_eq!(projected.calls[0].tokens, Some(20));
        assert_eq!(projected.attributed_calls()[0].usage.reasoning_tokens, None);
    }
    // Conflicting counts for one exact receipt prove nothing.
    root.write(
        usage::REASONING,
        format!("{text}{}", text.replace("tokens\": 7", "tokens\": 8")).as_bytes(),
    );
    assert_eq!(load().calls[0].reasoning_tokens, None);
    // Zero is a valid observation, distinct from absence.
    root.write(
        usage::REASONING,
        text.replace("tokens\": 7", "tokens\": 0").as_bytes(),
    );
    assert_eq!(load().calls[0].reasoning_tokens, Some(0));
    root.write(usage::REASONING, &good);
    assert_eq!(load().calls[0].reasoning_tokens, Some(7));

    // A later receipt revision, or a non-final/cumulative receipt, is not proven.
    let mut newer = observe(final_.clone(), 2, 30, Cost::Unknown);
    newer.source_sha256 = Some(digest.clone());
    usage::record(&root.0, &newer, &stop).unwrap();
    assert_eq!(load().calls[0].reasoning_tokens, None);
    let mut partial = newer.clone();
    partial.phase = Phase::Partial;
    assert!(usage::record_reasoning(&root.0, &partial, 7, &stop).is_err());
    let mut resumed = newer;
    resumed.cumulative = Some(Cumulative {
        session_id: "session_one".into(),
        baseline_unknown: false,
    });
    assert!(usage::record_reasoning(&root.0, &resumed, 7, &stop).is_err());
}

#[test]
fn reasoning_evidence_is_bounded_nonblocking_and_conflict_free() {
    use oms_command_telemetry::store::{StoreError, canonical_index};
    use oms_lock::{Lock, Mode, Settings};
    use std::path::Path;
    let root = Temp::new();
    let stop = AtomicBool::new(false);
    let digest = "ab".repeat(32);
    let pending = usage::begin(&root.0, bound_identity("call_one"), None, &stop).unwrap();
    let mut final_ = observe(pending, 1, 20, Cost::Unknown);
    final_.source_sha256 = Some(digest.clone());
    usage::record(&root.0, &final_, &stop).unwrap();
    let core = std::fs::read(root.0.join(usage::RECEIPTS)).unwrap();
    let reasoning = || usage::load(&root.0).unwrap().calls[0].reasoning_tokens;
    let supplement = root.0.join(usage::REASONING);

    // A held lock fails fast without writing; core usage is untouched and a
    // later retry records the evidence.
    let target = canonical_index(&root.0, Some(Path::new(usage::REASONING)), false, false).unwrap();
    let mut settings = Settings::from_env().unwrap();
    settings.mode = Mode::LegacyAuto;
    let held = Lock::for_file(&target, settings)
        .unwrap()
        .try_acquire()
        .unwrap();
    let started = std::time::Instant::now();
    let error = usage::record_reasoning(&root.0, &final_, 7, &stop).unwrap_err();
    assert!(
        matches!(error, StoreError::Lock(oms_lock::Error::Busy)),
        "{error:?}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(!supplement.exists());
    assert_eq!(reasoning(), None);
    drop(held);
    assert!(usage::record_reasoning(&root.0, &final_, 7, &stop).unwrap());
    assert_eq!(reasoning(), Some(7));
    let good = std::fs::read(&supplement).unwrap();

    // Cancellation is honoured before any write.
    let cancelled = AtomicBool::new(true);
    std::fs::remove_file(&supplement).unwrap();
    assert!(usage::record_reasoning(&root.0, &final_, 7, &cancelled).is_err());
    assert!(!supplement.exists());

    // An oversized supplement is neither read nor extended; core stays intact.
    let oversized = vec![b'\n'; usage::MAX_REASONING_BYTES + 1];
    root.write(usage::REASONING, &oversized);
    assert_eq!(reasoning(), None);
    assert_eq!(usage::load(&root.0).unwrap().calls[0].tokens, Some(20));
    assert!(usage::record_reasoning(&root.0, &final_, 7, &stop).is_err());
    assert_eq!(std::fs::read(&supplement).unwrap(), oversized);

    // Conflicting duplicates for one call and revision are rejected before
    // identity matching, even when one row matches the receipt exactly.
    let text = String::from_utf8(good.clone()).unwrap();
    let other_attempt = text.replace("att_call_one", "att_other");
    root.write(
        usage::REASONING,
        format!("{text}{other_attempt}").as_bytes(),
    );
    assert_eq!(reasoning(), None);
    root.write(
        usage::REASONING,
        format!("{other_attempt}{text}").as_bytes(),
    );
    assert_eq!(reasoning(), None);
    assert!(usage::record_reasoning(&root.0, &final_, 7, &stop).is_err());
    // Identical repeats stay idempotent.
    root.write(usage::REASONING, format!("{text}{text}").as_bytes());
    assert_eq!(reasoning(), Some(7));

    // An unsafe supplement fails only the optional write; once repaired the
    // same settlement records exactly once.
    std::fs::remove_file(&supplement).unwrap();
    std::fs::create_dir(&supplement).unwrap();
    assert!(usage::record_reasoning(&root.0, &final_, 7, &stop).is_err());
    assert_eq!(reasoning(), None);
    std::fs::remove_dir(&supplement).unwrap();
    assert!(usage::record_reasoning(&root.0, &final_, 7, &stop).unwrap());
    assert_eq!(std::fs::read(&supplement).unwrap(), good);
    assert_eq!(std::fs::read(root.0.join(usage::RECEIPTS)).unwrap(), core);
}
