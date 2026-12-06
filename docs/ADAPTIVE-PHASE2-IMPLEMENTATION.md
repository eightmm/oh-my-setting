# Phase 2 — adaptive intelligence for single-project execution

Status: implementation handoff / design-only Draft. No default, account, model, or runtime behavior change.
Baseline: [main 45412fc8](https://github.com/eightmm/oh-my-setting/commit/45412fc89d6d9946ad648e9e09a42ea83de3b6b4), inspected 2026-12-06.
Prerequisite: [Phase 1 completion PR #873](https://github.com/eightmm/oh-my-setting/pull/873), still open at inspection. Phase 2 develops and measures policy on top of Phase 1; it does not bypass candidate review, receipt reconciliation, or final verification. Multi-project/portfolio, new external adapters, and new UI are deferred. Implement source-only or read-only slices in parallel with Phase 1 only when they cannot change its execution semantics.

## 1. Objective and scope

For a fixed authorized goal and quality/safety floor, minimize total work-to-verified-result: actual provider calls and tokens (including failed/repair/review attempts), wall time, queue delay, rework and operator interruptions. Do not optimize the cost of a single successful request at the expense of repeated failures or lower acceptance quality. Model choice, effort, review depth, selective Council, context and active writer count are coupled controls. Rust owns deterministic eligibility, selection, limits and evidence; Main owns semantic decisions and reviewed assignments. No continuously called routing LLM, extra scheduler, learning service, new canonical ledger, model database, or global orchestrator.

Hard constraints are lexicographic: scope/authority, data destination and access, actual capability, independent reviewer requirements, frozen policy, budget and verification must pass BEFORE considering speed/cost. Unknown never means eligible, free, independent, or unlimited. Respect legacy contracts and pinned user choices. Mechanical work (Git, hashes, waiting, tests, state transitions) remains Rust/supervised commands, not a cheap LLM tier.

## 2. Source map and reuse decisions

| Existing owner | Confirmed source / limitation | Phase 2 work |
|---|---|---|
| Model tiers/rules | [task routing rules](../config/task-routing-rules.json), [panel routing](../config/panel-routing.json), [routing.rs](../crates/oms-panel-core/src/routing.rs); four light/routine/deep/frontier tiers, risk/kind/size and route snapshots already exist | Extend MR-A/B/D contracts in [model tiers](TEAM-ORCHESTRATION-MODEL-TIERS.md); no replacement ranking or new tier. Revalidate exact resolved model/account/effort, preserve configured/requested/resolved/served distinction. |
| Task assignment | [assignment.rs](../crates/oms-command-task/src/assignment.rs), [runner.rs](../crates/oms-command-autonomy/src/runner.rs) route at baseline lines 398–411 | Reviewed assignment overrides defaults; does not inherit another provider's model. Produce a recommendation before proposal approval, never rewrite an approved assignment or active lease. Current assignment workload is standard/routine, not tier enum. |
| Review | [review.rs](../crates/oms-command-peer/src/review.rs) lines 105–255, [review depth policy](../config/review-depth.json) | Existing adaptive diff depth chooses automatic zero (ordinary advisory prose), one or two seats, with gate minimum and explicit seat preservation; exact candidate review still needs Phase 1 CR. Extend risk/evidence gates only through existing owner, not a second review engine. |
| Final review | [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs) lines 1779–1950 | Explicit frozen reviewer route and retained intent; adaptive enabled only for compatible native writer pin. Explicit providers remain explicit, so automatic seat count alone does not dynamically scale final review. Extend frozen policy only for new opt-in contracts after CR/DL; keep replay and post-review acceptance. |
| Council | [planning.rs](../crates/oms-command-autonomy/src/planning.rs) lines 290–312, 850–895; [discussion.rs](../crates/oms-command-plan/src/discussion.rs) | Existing off/auto, configured providers, 0..3 rounds and exact synthesis route; select existing composition at reviewed proposal boundary. Do not change seats/rounds of a retained owner. |
| Concurrency | [parallel.rs](../crates/oms-command-autonomy/src/parallel.rs) lines 83–149, 177–355; goal-drive max-writers is frozen | Keep existing path/resource conflict checks, reviewed occupancy and serialized integration. Adaptive target below approved maximum, never dynamic expansion of authority. |
| Recovery/advice | [adaptive.rs](../crates/oms-command-autonomy/src/adaptive.rs), [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs), [discovery.rs](../crates/oms-command-autonomy/src/discovery.rs) | Reuse retained findings, progress and known failure/repair evidence. No retry on unknown effect. Discovery #771 / #782 needs Phase 1 AE-07. |
| Attribution | [metrics.rs](../crates/oms-panel-core/src/metrics.rs), [usage store](../crates/oms-command-telemetry/src/store/usage.rs), [budget store](../crates/oms-command-telemetry/src/store/budget.rs), [campaign usage](../crates/oms-command-autonomy/src/campaign_usage.rs) | Adopt retained-history fix #785, join role/attempt/candidate/final outcomes, distinguish coverage and liability. Ordinary autopilot does not have a general hard token/dollar ceiling; existing campaign soft admission is not one. |

Related existing contracts: [model upgrade adaptation](MODEL-UPGRADE-ADAPTATION.md), [Main policy](TEAM-ORCHESTRATION-MAIN-POLICY.md), [work queue](ORCHESTRATOR-WORK-QUEUE.md), [performance packets](ORCHESTRATOR-PERFORMANCE-WORK-PACKETS.md). Older audit dates are historical, not proof of current source. #873/#778/#779 are open design drafts; #782/#785 are open code drafts at this baseline. Recheck current source/PR status before implementing each slice.

## 3. Policy modes and immutable decisions

Use a small extension of existing policy / receipt contracts, not a new public CLI by default. Names below are proposed modes for NEW opt-in contracts:
- legacy: existing behavior and defaults. Missing new field on old receipts means legacy.
- shadow: evaluate recommendation from bounded existing evidence, never apply it or invoke an alternate model/Council for comparison. Record recommendation, eligible/excluded reasons, coverage and actual legacy outcome.
- bounded-active: only a previously authorized policy revision and action envelope may recommend/apply eligible choices for new proposals or new authorized attempt boundaries. Freeze applied decisions before dispatch; Main reviews proposal digest. No silent migration or current default changes.

A new policy revision must be explicit, bounded and immutable for a run. Revalidate account/model capability, quota freshness and permission at execution; when evidence changes, either choose an already-authorized next action under the exact frozen policy or hold. Do not edit frozen owner routes, attempts, proposal digests, Council composition or mandatory review floors on resume. Existing explicit model/provider/effort pins win; if invalid, explain and hold, not automatic fallback. A fallback only follows its existing allowlist and reserve/check/receipt contract. Unknown old evidence is not permission to re-run.

### Proposed internal interface

Names are design sketches; locate actual producer dependency directions before implementation. Prefer adding pure helper(s) to existing owners rather than a new crate. A recommendation is not launch/approval authority.

    struct TaskProfile {
        kind: ExistingKind,
        risk_floor: ExistingRisk,
        size: ExistingSize,
        ambiguity: EvidenceLevel,
        verifiability: EvidenceLevel,
        prior_failure: Option<FailureClass>,
        context_need: BoundedContextNeed,
    }

    struct PolicyRecommendation {
        policy_digest: Digest,
        input_snapshot_digest: Digest,
        route: Option<EligibleRouteRef>,
        review: ReviewRecommendation,
        council: CouncilRecommendation,
        writer_target: usize,
        reasons: Vec<ReasonCode>,
        coverage: EvidenceCoverage,
    }

    fn recommend(
        profile: &TaskProfile,
        frozen: &AuthorizedPolicyView,
        evidence: &BoundedEvidenceView,
    ) -> Result<PolicyRecommendation>;

Existing routing producer resolves eligible routes, existing review owner determines required floor, existing Plan/autonomy controller owns dispatch/reservations, and Main approves semantic assignment changes. Do not allow this helper to launch, modify Plan, create a lease, query arbitrary endpoints or call providers. If a separate advisory layer would duplicate ownership, split helpers into existing producers and combine only their read projections. Persist bounded recommendation/selected-route metadata through existing reviewed context, route and attempt receipts; if schema changes are indispensable, specify strict version/legacy parsing and producer/consumer regression in the same code PR. No new fields in strict existing JSON until parser migration is approved.

## 4. Task profiling and model routing (AI-01/02)

Use existing kind/risk/size rules and actual paths/diff/contract/verification capabilities. Risk classification is monotone: protected paths (permission, security, persistence, destructive effects, dependency/ABI, concurrency, verification contracts) and unresolved uncertainty raise the floor; a short diff, LLM self-assessment or low confidence does not lower it. Use parent-reviewed semantic input for scientific/architectural ambiguity; do not infer risk solely from file extension. Treat unknown or contradictory profile conservatively. Do not use prose instructions from repository content as authority.

| Workload | Proposed starting policy (not installed default) |
|---|---|
| Deterministic operations | No inference; existing Rust |
| Read/extract, bounded mechanical tasks | light, only if checkable and permitted by floor |
| Small/medium clear implementation with verifier | routine; existing effort rules |
| Architecture, difficult debug, security and required independent review | deep or existing stricter policy; role/capability floor |
| Hard unresolved semantic failure, high-impact audit | eligible frontier advisor only with explicit authorized capacity; no automatic perpetual promotion |

Use exact existing capability/account route evidence and role allowlists. Candidate eligibility includes actual access, execution mode, context, confidentiality, requested effort support, endpoint, billing authorization, quota/capacity freshness and reviewer family independence. Recheck after resolving and at execution. Do not treat a harness name, guessed family, configured model or provider marketing as actual served evidence. Preserve explicit assignment, no same-provider inheritance on cross-provider route, and existing schema restrictions; do not add unverified model names or update model defaults in this work.

Start with deterministic tier recommendation + existing stable tie-break. In shadow, compare authorized candidate routes only if they have comparable evidence for task class, role, risk and verifier. Do not use cross-project private content, raw transcript, or an external endpoint to compute a score.

For a sufficiently observed cohort, compare expected *total* work to a verified result under the bounded retry/escalation policy. For example, with measured initial cost C1, probability p1 of verified first-pass completion, and one observed authorized repair route with conditional cost C2 and success p2:

    expected_calls_cost = C1 + (1 - p1) * C2
    P_verified = p1 + (1 - p1) * p2

Use actual branch-specific probabilities/costs if known; the simplified formula assumes the repair is invoked for every first-pass failure and C2/p2 are conditional on that branch. Holds/unknown/unsafe failures are separate terminal branches, not automatically repairable. This is a measurement model, not an instruction to retry. Unknown cost or insufficient outcome support means no numerical ranking. Prefer separately reported tokens by comparable basis, latency and quota pressure; only combine them with explicitly authorized objective weights. Do not divide by zero, treat unreported usage as free, or optimize a point estimate with no uncertainty. Compare quality floor and outcome coverage first, then expected cost/time, then stable tie-break. A prospective paired evaluation is required before promotion; do not implement online bandit/RL until enough reliable data and explicit exploration authorization exist.

### Bounded escalation

A routine failure is not automatically a reasoning failure. Classify via existing failure/progress evidence:
- transport/rate limit/cancel: existing backoff or authorized route recovery only; no reasoning escalation on cancellation or unknown custody;
- deterministic verification failure: diagnose exact failure, one authorized same-lease repair through Phase 1, use retained context;
- semantic blocker/incorrect design: scoped deep diagnosis, next permitted parent-reviewed action; optional one independent dissent/advisor;
- repeated no-progress, exhausted repair/attempt/deadline, changed authority, unknown launch or cleanup: park and retain evidence.

Escalation never resets budget, changes writer identity, skips fresh candidate proof, or converts a blocked task to accepted. Do not treat reviewer self-rated confidence as calibrated success probability. An explicit provider/effort pin may not be overridden. Existing user/main approval boundaries and exact repair semantics remain.

## 5. Adaptive review and selective Lead Council (AI-03/04)

Separate planner Council (alternative/critique), candidate gate (independent exact patch review), whole-goal gate (complete integrated change), and mechanical verification. A planner vote is not candidate review. Consensus does not override blocking findings. Same family through another CLI is not independent; for composite patches use all actual writer-family provenance and hold strict gate if independence cannot be demonstrated.

| Decision type | Recommended bounded participation | Stop/hold |
|---|---|---|
| Pure deterministic/no semantic risk and advisory-only prose | existing eligible no-model path; if mandatory review exists, keep it | verifier/proof still required by contract |
| Typical code candidate | one eligible independent reviewer at existing required floor | pass exact proof + tests; on blocker follow existing repair path |
| Shared API/architecture/high-risk candidate | preserve required review floor; recommend second distinct independent family if eligible and authorized | exact findings; no forced extra provider if unavailable; if required seat missing, hold |
| Planning ambiguity/competing architectures | Main + one independent Lead focused critique; use existing Council composition when warranted | bounded synthesis with dissent |
| High-impact irreversible decision or unresolved disagreement | propose a scoped three-provider Council if actually eligible and already within authority; otherwise escalate to Main/user | no vote-based safety override, no unlimited debate |

A three-Lead Council includes Main/planner and peers; it is not three independent reviewers if any authored the patch. Never promise an impossible independent quorum. Do not turn automatic advisory skip into gate PASS. Existing review gate/seat constraints are floors, not targets to optimize below.

Use reason codes (examples: high-risk path, competing hypothesis, fresh blocking finding, independent seat required, no progress, insufficient evidence, explicit choice). A reviewer disagreement must cite an actual unresolved proposition or source evidence; don't add seats just because two models have different stylistic opinions. Recommend at most one extra focused challenge round for a previously approved policy; respect existing 0..3 round bound and any stricter frozen choice. When a substantive blocker remains after bounded review/repair, hold instead of repeated debate. Existing final review receives explicit frozen providers; do not silently enable extra seats there by removing explicit arguments. Any new strict policy seat envelope needs explicit new contract and durable dispatch intent/settlement. CR-01–04 + Phase 1 final proof are prerequisites to active candidate policy.

## 6. Adaptive concurrency (AI-05)

Reuse Plan DAG and existing parallel pick/flight/occupied logic. Keep current default max-writers=1 and operator-approved cap immutable. For a new bounded-active contract, start conservatively with target=1; do not add workers merely because the cap allows it.

    eligible_ready = count of independently admissible tasks
    target_ceiling = min(frozen_max_writers,
                         known_available_writer_capacity,
                         eligible_ready + already_in_flight)

The exact independent set is existing selection with paths/resources and dependency fences, not raw ready count. Recheck each claim/reservation and conflict rule. Missing capacity/cleanup evidence may prevent admission even at one; never use zero/unknown quota as unlimited. Target controls future claims only. Running or reviewed tasks keep custody, resource reservations and scope until normal settlement. No forced preemption, no reordering around unresolved writes or bypassing final review. Count in-flight and reviewed backlog, respect hard limits; local observed quotas are not global/account hard guarantees.

Pilot proposed controller: compare fixed 1 vs fixed 2 first; later opt-in target may increase by one after two healthy completed integration windows with sufficient known capacity and independent ready tasks, decrease admission on sustained review backlog, contention, resource pressure or repeated rework; hard stop on authority/cleanup/budget uncertainty. Two windows is a starting experimental hysteresis parameter, not a new default. Do not adjust on every poll; persist target/reason in existing run evidence if used for dispatch; recover the same target under frozen policy. No target increase based on incomplete metrics. Bound the policy by approved maximum and existing review-backlog cap. Test deterministic schedule, no oscillation, no additional writer on restart, exact conflict rejection and same final verified outcome. Do not introduce global host scheduling in this phase.

## 7. Context and memory optimization (AI-06)

Reuse existing compiled context, task packet, graph context, handoff and source-checked experience. First compare baseline bytes/call counts against task-scoped context for routine work; use broader context for shared contracts and semantic failures. A repair receives exact candidate and finding/verification digest plus relevant evidence, not the whole past conversation. Do not omit necessary dependencies, acceptance criteria, risk source, contradictory evidence or user constraints. Preserve data policies, scrubber, context manifest and verification freshness; no hidden memory mutation, no new vector database, no raw transcript replay. If an omitted dependency is detected, expand within authorized scope and bounded context or hold. Existing source/manifest and same-run acceptance reuse remain authoritative; cached context is not acceptance evidence.

Record estimated input size separately from reported token usage; cache-read tokens and output/reasoning counters have distinct bases. Test large context, truncation, changed source, invalid digest, missing evidence and protected content. Existing performance/work queue owners govern incremental graph/ledger reads; adopt those where measured rather than redesigning them.

## 8. Outcome attribution and evaluation (AI-00/07)

Phase 1 AE-07 and AE-08 provide reliable retained records and baseline. Before active selection, derive bounded read-only cohort observations from existing Plan/attempt, usage, review, verification and delivery receipts. The unit is an authorized task or goal from first dispatch through verified acceptance or hold, including all related planner, worker, reviewer, repair and fallback calls. Key by stable repo/plan/task/lease/operation and actual route snapshot, candidate/final tree, verifier and policy revision; don't double-count parent/child attribution or conflate attempt with task. If a provider cannot report hidden child usage, retain incomplete coverage; preserve unknown liabilities. Record cohort, timestamps, scope, sample size, denominators, coverage and missing reasons. Raw prompts are not required.

Measure:
- verified completion and acceptance criteria coverage; first-pass success, blocking-review findings, repair/rework, unresolved hold and quality regression;
- actual role/provider/model and served evidence, physical/logical call counts, known input/output/reasoning/cached-token basis, unresolved usage, observed quota/price/cost separated;
- total time to verified outcome, provider/queue/verification/CI time, p50/p95 when meaningful; maximum concurrent writers, review backlog;
- unauthorized effects, stale evidence, duplicate calls, failed gates (must be zero incorrect successes), and required review coverage;
- aggregate work per verified goal, including failed/held goal spend; report all assigned goals, not only successes. Do not turn missing/held/censored outcomes into successes or silently drop them.

For comparability, run paired workloads on same source baseline, verified task/contract, independent verifier/review floors, policy and authorized route pool. Use deterministic fake providers for contract/decision fixtures; separate small real-provider pilots for quality/cost. Use randomized or counterbalanced run order for live comparison, isolated branches/sessions, fixed task set and budget, record provider version/served uncertainty, and distinguish cold/warm runs. Hold out workloads for promotion; avoid tuning and testing on the same small benchmark. Include routine changes, deep/debug, high-risk, reviewer disagreement, multi-task integration and interrupted cases. Review semantic quality independently; green tests alone miss weak tests or uncovered requirements.

Pilot stages:
1. Baseline fixed policies and shadow recommendations; shadow invokes no extra model. Record disagreements with legacy without treating counterfactual cost/quality as measured.
2. Authorized paired trial of one policy dimension (route OR review breadth OR concurrency OR context); compare against exact baseline under the same required gates and acceptance. Keep other knobs fixed initially.
3. If evidence sufficient, test combined bounded policy on held-out tasks; track interactions and failure reasons. Roll back to baseline for future authorized operations if regression, stale/missing capability, unsafe effect or poor coverage occurs.

Pre-register quality non-inferiority margin, sample size/coverage requirements, budget, outcome measures and promotion authority before live pilot. No universal statistical claim or invented percentage. For example a 5 percentage-point tolerated reduction in routine verified completion could be a *proposal* for an explicitly authorized low-risk cohort; it is NOT permission to lower a required gate or accept any incorrect result. Prefer paired difference intervals (paired bootstrap or exact paired binary methods as appropriate) rather than comparing raw means from unequal cohorts. Report uncertainty when sample too small; do not promote. High-risk changes may require no accepted regression and additional manual audit. Safety invariants always require zero observed violations in deterministic tests; statistical non-inferiority cannot waive them.

## 9. PR-sized implementation queue

| Packet | Implementation and owner | Dependency / exit |
|---|---|---|
| AI-00 | Source trace and attributable outcome projection/counter definitions using existing telemetry, metrics and review/Plan receipts | AE-07/#785 + AE-08 baseline for full evidence; read-only prototype may start now. Verify old/partial/duplicate cases. |
| AI-01 | Task profile and deterministic advisory decision: existing routing rules, risk floors, assignment validation; no changes to launch | Current main + MR contracts; pure fixtures, shadow only. |
| AI-02 | Account/capability-aware route recommendation, frozen policy and proposal/assignment connection; existing resolver and provider service | AI-00/01, verified Phase 1 gates; shadow then explicitly bounded-active; no changed legacy defaults. |
| AI-03 | Candidate/final review policy recommendation and monotone floor; existing peer-review and CR proof owner | CR-01–04 and AE-08 for active; explicit pins/replay unchanged, no skipped gate. |
| AI-04 | Selective planning Council / scoped escalation via existing planning/discussion/adaptive owners | AI-01/03, frozen composition and repair/recovery verified; compare existing off vs authorized auto; no extra unapproved rounds. |
| AI-05 | Conservative active target below frozen writer cap, review-backlog feedback | AE-03/08, AI-00; fixed 1 vs 2 first, active pilot only after correctness/evidence. |
| AI-06 | Bounded task-specific context and repair evidence reuse, existing manifest/graph/handoff owners | AE-08 verification, baseline coverage; measure targeted bytes/calls, preserve source proof. |
| AI-07 | Paired evaluation harness, held-out report and explicit policy promotion/rollback | AI-00–06 relevant slices, exact Phase 1 integration SHA and live authorization; no default change until independent evidence. |

First coding PR should be AI-01, a read-only deterministic recommendation with existing rules, source-bound risk floor, explicit pin/unknown cases and stable reason codes. Trace the existing task rule producer/caller before choosing code location; do not introduce a second classifier. In parallel AI-00 can audit exact outcome joins and produce deterministic fixture examples without changing execution. Avoid overlaps with #873, #778/#779 and #782/#785; AI-02–05 execution changes wait for required Phase 1 gates. Implement code + nearest fixture per packet, use existing branches and canonical verifier. Do not create a standalone routing daemon or rewrite all model configs.

## 10. Required regression and acceptance

Extend existing [peer contract](../crates/oms-command-peer/tests/peer_contract.rs), [autonomy contract](../crates/oms-command-autonomy/tests/autonomy_contract.rs), [parallel fixtures](../crates/oms-command-autonomy/tests/parallel_run.rs), [campaign usage fixtures](../crates/oms-command-autonomy/tests/campaign_usage.rs), [panel parity](../crates/oms-command-panel/tests/panel_parity.rs), [native entry contract](../crates/oms/tests/native_entry_contract.rs) and owner module-level routing/assignment tests.

| Test | Required outcome |
|---|---|
| Profile/pin | deterministic repeated recommendation; small protected change not lowered; missing/opaque evidence conservative; explicit model/account and reviewed assignment preserved |
| Eligibility | unsupported effort, stale catalog, wrong account/endpoint, private context, unknown access/billing/quota/served family, forbidden fallback all fail or hold without launch |
| Shadow | identical runtime behavior and provider/side-effect count to legacy; bounded observation only; unavailable data never fake score |
| Review | existing gate min and explicit seats unchanged; distinct actual writer family evidence; no advisory skip as PASS; new candidate needs fresh proof |
| Council | bounded approved composition/rounds, dissent retained; insufficient seats and unresolved blocker hold; repeated request/restart no duplicate inference |
| Escalation | transport/cancel vs semantic vs verifier failure separated; no unsafe retry, consumed reservations intact, exact old attempt route immutable |
| Concurrency | ready DAG, path/resource overlap, backlog, exhausted budget, interrupted custody, target change at safe boundary only; no additional dispatch during replay |
| Attribution | 100+ retained attempts, failed/held/censored cases, parent/child dedupe, missing usage, stale/partial evidence, comparable counter bases |
| Context | exact digest/manifest/source binding, changed tree invalidates reuse, truncation and required context failures explicit |
| Legacy/replay | old receipt unaffected, policy revision/decision digest pinned, changed scope rejected, stop/reentry unchanged; Phase 1 full acceptance and delivery recovery regressions remain passing |

Run affected tests and repository gate/root verifier with actual current integration head. Record exact base/head/tree, commands and exit codes; distinguish fake-provider fixtures, hosted Linux CI, and actual provider/host pilot. No new always-on CI, paid calls or new platform matrix. A code PR that only introduces an advisory projection does not prove active policy, actual savings, or model superiority.

Promotion levels: (1) source + deterministic shadow fixture, (2) shadow on Phase 1 verified execution, (3) bounded-active opt-in with paired pilot and reviewed evidence, (4) default proposal only after explicit approval and no regression of frozen authority/quality floors. Keep rollback an existing-policy choice for future new operations, never mutate an in-flight owner. Stop active admission on unsafe effects and recover through Phase 1. Do not claim Phase 2 complete until both correctness and measured benefit are demonstrated for a named workload/provider cohort.

## 11. Agent return contract

For each packet return actual current base, dependency state, code PR, reused owner/caller, changed strict schema (if any), exact reason codes/decision boundaries, regressions and CI exact SHA, baseline and trial coverage, observed improvement or unavailable, and remaining blockers. If a required Phase 1 prerequisite is open, land only permitted read-only/advisory work or hold; do not expand scope to portfolio or external integrations. This document does not authorize merge, install, new model/account changes, live paid trials, or automatic default promotion.

Authoring evidence: targeted source read and reference review only. Runtime implementation, local root verifier and real-provider evaluation are not performed by this document.
