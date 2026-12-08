# Phase 1 — single-project autonomous execution completion

Status: implementation coordination specification, not implemented runtime.
Source baseline: [main 45412fc8](https://github.com/eightmm/oh-my-setting/commit/45412fc89d6d9946ad648e9e09a42ea83de3b6b4), inspected 2026-12-06.
Priority decision: complete single-project autonomy before adaptive policy (Phase 2); defer portfolio, cross-host and new external adapters. This document orders existing work rather than creating another scheduler, ledger, or competing CR/DL specifications.

## 1. Target and explicit non-goals

A user authorizes one goal, repository, scope, verification, bounded execution and a delivery mode. A Main Lead approves concrete proposal digests and resolves semantic decisions on the user's behalf within that authority. OMS executes the resulting deterministic steps, reconciles interruptions, preserves work and evidence, and reports a terminal result or an actionable hold. Do not require the user to confirm each worker, retry, or read-only observation. New scope, exhausted limits, new publication/merge authority, unsafe recovery, and ambiguous side effects are real boundaries, not reasons to ask routine questions.

Phase 1 must work through existing public CLI entrypoints with a supervising Main. Restarting a controller must resume the same approved operation without a new agent decision where canonical proof is sufficient. It does NOT promise an always-on Main after all processes exit; a resident headless Main and its authorization/deadline/stop contract are distinct from this milestone. See [resident design](RESIDENT-PROJECT-IMPLEMENTATION.md). Reuse existing tick/wake functionality only where its current authority permits. No new daemon, UI, generic agent bus, external tracker, portfolio controller, native provider permission bypass, default automatic merge, or API dependency.

Phase 2 may improve routing, review fan-out and reasoning/cost policies using the evidence emitted here. Do not implement an adaptive model selector or unconstrained auto-escalation in Phase 1.

## 2. Source truth and remaining work

| Boundary | Current source at baseline | Decision |
|---|---|---|
| Autonomous entry | [engine guide](AUTONOMOUS-PROJECT-ENGINE.md), [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs), [goal.rs](../crates/oms-command-autonomy/src/goal.rs) | Keep autopilot / goal-drive / plan-run, canonical proposal/Plan and owner lifetime budgets. |
| Parallel dispatch | [parallel.rs](../crates/oms-command-autonomy/src/parallel.rs) | Existing independent path/resource slots, reviewed scope occupancy and serial integration; no new pool. Default autopilot max-writers remains 1 until evidence supports change. |
| Candidate gate | [peer review.rs:39–42](https://github.com/eightmm/oh-my-setting/blob/45412fc89d6d9946ad648e9e09a42ea83de3b6b4/crates/oms-command-peer/src/review.rs#L39-L42), [runner.rs](../crates/oms-command-autonomy/src/runner.rs) | Native candidate request refuses before reviewer launch; reviewed worker patch may proceed to landing/repair. Implement [#778](https://github.com/eightmm/oh-my-setting/pull/778) CR-01–04, with seeded repair from merged [#849](https://github.com/eightmm/oh-my-setting/pull/849). |
| Delivery recovery | [receipt.rs:2859–2865](https://github.com/eightmm/oh-my-setting/blob/45412fc89d6d9946ad648e9e09a42ea83de3b6b4/crates/oms-command-autonomy/src/receipt.rs#L2859-L2865), [receipt.rs:3080–3143](https://github.com/eightmm/oh-my-setting/blob/45412fc89d6d9946ad648e9e09a42ea83de3b6b4/crates/oms-command-autonomy/src/receipt.rs#L3080-L3143) | Resume rewrites reviewing/publishing to approved; publication intent is local. Implement [#779](https://github.com/eightmm/oh-my-setting/pull/779) DL-00–04, starting with durable prepare/publish reconciliation. |
| Landing | [delivery.rs](../crates/oms-command-landing/src/delivery.rs), [reconcile.rs](../crates/oms-command-landing/src/reconcile.rs) | Draft-ready path now records request and reobserves exact identity/CI. Do not reimplement. Pinned PR receipt reconciliation from [#854](https://github.com/eightmm/oh-my-setting/pull/854) is available on main (c187ea0c9, `reconcile.rs`); [#784](https://github.com/eightmm/oh-my-setting/pull/784) cancellation is an open PR being landed in this sweep; installation deferred on uncovered merge/full-CI gap remains [#767](https://github.com/eightmm/oh-my-setting/issues/767). |
| Discovery | [discovery.rs](../crates/oms-command-autonomy/src/discovery.rs), [services_control.rs](../crates/oms/src/services_control.rs) | Requests metrics/reviews/ci, native adapter accepts only acceptance. CI slice [#782](https://github.com/eightmm/oh-my-setting/pull/782) is an open PR being landed in this sweep; then bounded reviews and metrics from their producer owners; [#771](https://github.com/eightmm/oh-my-setting/issues/771). |
| Verification reuse | [verify.rs](../crates/oms-command-autonomy/src/verify.rs) | Existing explicit Acceptance reuse: same-run opt-in, byte/digest/context checks. Do not replace it with a HEAD-only cache or weaken final fresh post-review acceptance. |
| Metrics | [commands.rs](../crates/oms-command-panel/src/commands.rs), [desktop_board.rs](../crates/oms-command-panel/src/desktop_board.rs), [metrics.rs](../crates/oms-panel-core/src/metrics.rs) | Display-limited attempts.recent is not full history; retained metrics [#785](https://github.com/eightmm/oh-my-setting/pull/785) is an open PR being landed in this sweep; do not make a new metrics database. |
| Ownership | [Main policy](TEAM-ORCHESTRATION-MAIN-POLICY.md), [Plan engine](../crates/oms-command-plan/src/engine.rs) | Main Lead delegates through managed workers; Plan owns claims, lease and state. Native children only with demonstrated host isolation. |

#778 and #779 are open documentation-only drafts, not implementations. #782, #784, #785 are open code PRs being revised and landed in this sweep; until each merges, do not treat it as merged, and verify it on the actual integration tree. #854 is merged on main as c187ea0c9 (pinned PR receipt reconciliation). Check current main and PR status again at implementation start. #768/#752/#767/#771 remain the tracking issues; no duplicate issue queue is needed. Earlier generic audit documents may predate current fixes.

## 3. Execution model: deterministic progression, semantic decisions only as needed

Reuse the existing path:

    confirmed PROJECT.md -> checked proposal -> Plan DAG
       -> reserve / claim -> bounded worker -> candidate review
       -> (one bounded repair -> fresh candidate review)
       -> serial patch admission / commit -> next task/window
       -> full goal acceptance -> independent whole-change review
       -> fresh post-review acceptance -> authorized delivery -> terminal

Main supplies an exact proposal/decision and scope. Rust validates and advances. Use existing plan actions rather than exposing generic shell or direct ledger writes. A successful worker exit is neither candidate acceptance nor task completion; advisory findings and reviewer votes are not mechanical verification.

### 3.1 Stage routing and recoverability

The following conceptual stages are NOT new public schema names. Map them onto current Plan, goal, adaptive, publication and landing receipts. Add a minimal versioned field only if an existing producer cannot express an essential distinction; preserve legacy frozen semantics. Do not create a second canonical state machine.

| Logical stage / authoritative source | On new operation | On resume |
|---|---|---|
| proposal / existing autopilot proposal receipt | exact approved digest before apply | reuse checked proposal, do not re-propose merely because Main restarted |
| task dispatch / Plan lease + goal reservation + supervised operation | reserve within owner before external work | inspect same lease/operation; recover only with positive cleanup/non-start evidence |
| candidate review / CR proof + review intent | construct exact admitted tree and choose eligible independent reviewer | consume exact recorded verdict; unknown launch/response holds, no blind resend |
| repair / original lease + finding/repair intent | parent-authorized one-shot repair from exact candidate | reconcile same repair; invalidate old review on new candidate |
| local land / Plan and commit intent | recheck scope, base, candidate proof, owner and required verifier | reconcile original commit/receipt; never commit twice |
| goal review and acceptance / final snapshot + existing proof | validate all required tasks/criteria; review then fresh acceptance | reobserve retained exact evidence; do not rerun workers or accept stale review |
| publication prepared/requested / producer-owned intent and observation | persist preparation identity and then exact publication intent before side effect | observe same intended branch/PR first; recover prepare or publish result, no create-only replay |
| merge / landing request + CI evidence | only explicitly authorized; exact head, base and PR | reconcile merge-requested even if response lost, never merge different head |
| installation / update receipt | only when explicitly part of the authorized OMS deployment contract | retry exact eligible merge SHA with required full CI; otherwise pending/held |
| terminal / contract + canonical evidence | local-only, publish-only or authorized delivery complete | status is read-only and no provider or side-effect call |

Resume must route from the *most advanced safely proven stage* before entering the generic goal-drive loop. Current receipt.rs resets reviewing/publishing to approved and starts a new drive; fix this in DL-00/CR integration rather than adding a second controller. A read-only recovery check is allowed after base drift but cannot grant mutation authority. Check owner, receipt CAS, operation identity and relevant current snapshot before every mutating action. Release controller locks around external waits only where the existing fencing and reentry semantics prove exclusive mutation; never hold global locks through LLM or network waits.

### 3.2 Illustrative internal Rust interface (not existing API)

Use a small pure next-action classifier inside the existing autonomy receipt/goal owner, only if it reduces duplicate branches; otherwise extract the equivalent typed helper. Callers must acquire the current canonical producer snapshot, validate versions/identity, and consume results using existing CAS/lease fences. No independent persisted enum or broad command dispatcher.

    enum NextStep {
        ApplyReviewedProposal,
        DrivePlan,
        ReconcileWorker,
        ReviewCandidate,
        ReconcileCandidateReview,
        RepairOnce,
        IntegrateReviewedCandidate,
        VerifyGoal,
        ReconcileFinalReview,
        FreshPostReviewAcceptance,
        PreparePublication,
        ReconcilePublication,
        ReconcileAuthorizedLanding,
        ReconcileAuthorizedInstall,
        Hold(HoldReason),
        Complete(CompletionKind),
    }

    // Proposed signature; exact types depend on the existing owner.
    fn next_step(
        contract: &FrozenContractView,
        evidence: &CanonicalEvidenceView,
    ) -> Result<NextStep>;

    // Proposed examples of logical distinctions (not a schema migration).
    enum CompletionKind { Local, Published, Landed }
    enum HoldReason {
        AwaitMainDecision, AwaitUserAuthority, BudgetExhausted,
        ScopeOrBaseChanged, UnknownEffect, FailedVerification,
        ReviewBlocked, WaitingExternalEvidence, ExplicitStop,
    }

An install outcome is separate from merged/landed and is required for completion only if the existing authorized delivery contract requested installation. Pending install must never be shown as successful install. Existing publish-only semantics stay publish-only; do not require ready/merge/installation for them. If legacy receipts cannot prove a new invariant, preserve their legacy behavior or explicitly hold for missing evidence rather than upgrading their assurance silently.

Prefer exhaustive matching, typed outcome discrimination, immutable evidence references and explicit transitions over parsing human-readable output to infer completion. New decision fields must not depend on untrusted provider text. Avoid broad refactors of receipt.rs; preserve producer ownership and public CLI syntax.

## 4. Implementation queue and dependency graph

These coordination IDs map to existing owner work, not new independent features. Implementation PRs must be code + nearest regression, separate from this documentation PR.

| Packet | Scope / main owner | Depends on | Completion / existing references |
|---|---|---|---|
| AE-00 | Integration baseline: freeze test workload, call/phase counter vocabulary and current receipt semantics; record merged #854 (c187ea0c9) and the landed or still-open state of #784/#782/#785 against main | current main | scoped existing regressions, no runtime refactor; record baseline or unavailable |
| AE-01 | CR-01: indexed candidate producer and common strict validator; actual Panel consumer | #849, CR-01 spec | [#778](https://github.com/eightmm/oh-my-setting/pull/778), real producer verdict + wrong identity refusal |
| AE-02 | CR-02/03: canonical Plan gate and durable repair; connect autonomy runner and direct entrypoints | AE-01 | #778, fresh proof after one-shot repair, no gate bypass |
| AE-03 | CR-04: serial two-task and parallel base-drift E2E | AE-02 | #778, verify composed tree; no unsafe reuse |
| AE-04 | DL-00: durable prepare and publish recovery, stage-specific resume | freeze identity contract with AE-01/02 | [#779](https://github.com/eightmm/oh-my-setting/pull/779), exact PR reconciliation, no new drive or provider call after publication |
| AE-05 | DL-01/02: explicit landing recovery and cancellation, reusing the pinned PR receipt reconciliation from #854 on main | AE-04, merged #854 (c187ea0c9), #784 revalidated on current main | #779, #752; merge only authorized and exact observed head |
| AE-06 | DL-03/04: deferred installation reconciliation for authorized OMS update | AE-05, #767 design | #779, #767; exact merge SHA, eligible full CI and idempotent install |
| AE-07 | bounded discovery projections; CI (#782), retained metrics (#785), reviews | relevant independent PRs rebased | #771; producer-owned coverage, no stale/empty success; integration with discovery planner |
| AE-08 | integrated E2E and optimization proof | AE-03/04/05, AE-07; AE-06 for install mode | serial and parallel fixture, interruption matrix, measured counters and host pilot report |

Critical path: AE-01 -> AE-02 -> AE-03 -> integrated AE-08. AE-04 can be developed on a separate branch after shared exact identity contracts are frozen; integrate after CR so the final local completion path is unambiguous. AE-05/06 follow delivery sequentially. AE-07 and review of existing code drafts can proceed concurrently if overlapping adapter/service files are explicitly allocated. Do not stack conflicting changes to receipt.rs without a named integrator and an exact integration tree. Do not merge any draft on old CI alone. Do not let optional install mode block local/publish-only completion, but do not claim that mode is complete without AE-06.

### First implementation assignment (not another design pass)

Start from latest main; read the actual CR-01 spec in #778 and the current peer review CLI, Plan indexed patch admission, and Panel review consumer. Open a code PR for CR-01: implement candidate admission into an isolated private checkout and producer-owned strict review proof, validate in the actual consumer, extend existing peer/native fixtures. Do not implement CR-02/03 or new policy in the same PR unless required to preserve current authority; if a canonical bypass is discovered, hold the new strict mode until CR-02 is implemented. No fake verdicts, no broad Plan migration, no raw provider command outside supported supervised adapters.

## 5. Correctness gates and recovery matrix

### Candidate and integration

- Candidate identity must include repository/state root, Plan/task/lease/operation, exact patch/artifact digests, expected base and resulting indexed tree, required review policy/independent reviewer provenance, and any proof identity mandated by CR-01/02. A digest alone is not authority.
- Review exact candidate content in a managed read-only context; no worker-controlled reviewer or trust in claimed family. Unknown effective permission/independence is a hold for a required gate. Preserve existing legacy/shadow/off contracts, do not silently enable or bypass a gate.
- On repair, retain the original review and finding reference, reserve under original run/lease; after change, require new proof. A failed test or advisory review must not be used to fake a blocking verdict. Transport unknown is not a semantic FAIL.
- Serialize write admission; independent work may execute concurrently on frozen bases, but a review of one candidate does not approve an arbitrary rebased/composed tree. Follow #778's strict revalidation/re-review rules, then verify the combined tree. Do not infer independence from paths alone when shared resources/verification contracts conflict.
- Required whole-change review and final fresh acceptance remain distinct from per-task candidate review. All required criteria and tasks must be satisfied according to canonical Plan, not merely a green test command.

### Delivery and recovery

- Persist intent before each irreversible effect using existing producer receipt/owner CAS and immutable request binding. Do not retry create/push/merge/install simply because stdout, callback or process disappeared.
- Recover a prepare-created-before-response intent through the producer; reconcile publish-created-before-save PR by exact repository, remote, branch, head, base, PR number when known and authorization. Multiple/mismatched matches or uncertainty hold.
- Preserve cancellation (130), contention/retry signals and unknown outcomes; do not classify cancellation as success, generic failure or license to fall back. Do not refund unresolved provider operations or clear consumed reservations on resume.
- Record user stop as durable; no tick/wake may implicitly restart stopped work. Budget exhaustion or scope change must not be escaped by creating a new owner or clearing history. Healthy independent retained results should survive other failures without authorizing new claims.
- Merge and self-update are different effects. A landed PR with deferred installation remains visible as pending; exact eligible update only after required full CI. No unrelated repository installation, no new auto-update behavior without the existing authorization.

### Evidence and discovery

Expose CI, review, metrics via existing producers, bounded by current discovery section caps. Include source revision/root, observation time, coverage/completeness and unknown/unavailable reason; avoid raw transcripts or credentials. A valid empty result is not the same as a missing or corrupt ledger. Historical reviews and CI are advisory unless exact current authority checks pass. Use the same retained history projection for metrics; avoid UI slice counts. Do not make a planner call solely because a discovery section is absent. If the missing information is needed for a required decision, hold or acquire it through its normal owner.

## 6. Optimization policy (correctness first)

Phase 1 optimizes redundant deterministic work, not reviewer quality or model selection.

| Bottleneck | Minimal change | Safety / measured acceptance |
|---|---|---|
| Repeated Main polling | use existing bounded waits/notifications and typed next action; coalesce unchanged observations | no new agent call solely to re-read unchanged state; stop/revocation interrupts waits |
| Repeated worker/repair/review after resume | exact retained intent/proof and stage routing | zero duplicate side effects or provider dispatch in exact recovery fixture; unknown holds |
| Oversized context | use existing compiled context, graph/task packet, retained finding excerpts; pass only relevant source and evidence identities | no full transcript replay; required evidence never dropped to meet cap |
| Unnecessary acceptance invocations | instrument current goal loop, retain necessary baseline and final checks; reuse only existing explicitly opted-in same-run context eligibility | no HEAD-only reuse, changed context forces fresh, final post-review acceptance remains fresh; improve call counts only where policy permits |
| Serial work | keep existing max-writers and path/resource admission; test 1 vs 2 independent writers, review backlog bound | reviewed scopes held until integration; no oversubscription, no nondeterministic merge ordering |
| Repeated ledger scans | reuse existing snapshot/cache with generation checks within read scope; producer-owned bounded projection | no cached write authorization; avoid repeated full scans where unchanged generation proves reuse |
| Slow CI/network | read exact observed run/status once per appropriate bounded interval using existing backoff; resume same receipt | no skipping required CI or using stale commit/PR state |
| Excessive debate | default to frozen required independent review policy; Council only if contract/parent needs it | no unconditional 3-provider fan-out; no downgrading existing gate or changing frozen route |

Keep the existing default writer count 1. A two-writer preset is an operator choice for independent tasks only after tests. Do not automatically tune worker count or reviewer effort until Phase 2 has paired outcome/cost evidence. If optimizing verifier reuse, review verify.rs and its service adapters first; a previous verifier result never proves a new candidate or changed tree.

### Measurement contract

Use opt-in benchmark fixtures over the SAME goal, task graph, seed/deterministic fake-provider outputs, source tree, verification and delivery mode. Baseline is current main and integration version, with exact commit/fixture IDs and environment. Measure cold and warm runs separately. Do not add a new public telemetry schema solely for benchmarks; use existing attempt/usage/CI receipts, fixture counters and monotonic wall measurements, adding bounded producer-owned counters only where needed.

Record:
- completed tasks, accepted goals, holds and failure reasons; duplicate dispatch/commit/PR/install effects;
- planner/worker/reviewer/repair calls (logical and physical when known), unknown calls and provider wall time;
- verifier invocations by baseline/task/integration/final purpose; exact reuse hits, misses and reason;
- maximum simultaneous writers and pending reviews, blocked intervals, candidate/combined-tree verification;
- controller and total wall time, subprocess starts, bytes read or retained where measurable, output truncation;
- known token usage by provider/role and basis, coverage and unresolved usage; estimated price and actual cost separately if available.

Hard acceptance: zero incorrect success, duplicate effects, unauthorized writes, limit violations or stale review admissions in deterministic fault fixtures. Existing required verification and review policy must not regress. For a known completed local resume or exact already-published receipt, expect zero *additional* worker/planner/semantic-review calls; required fresh machine verification and read-only reconciliation may still run if the contract requires them. For two independent tasks, observe both writers overlapping with the same final correctness criteria and deterministic serial admission. No universal wall-clock or token reduction percentage is asserted; report paired results and keep an optimization only if its targeted counter or measured distribution improves without a correctness regression. If a cost/usage source is missing, report unknown, not zero. Hard token/dollar caps are not claimed for ordinary autopilot; preserve existing owner attempt limits, provider deadlines, reservations and campaign soft-admission distinctions.

## 7. Required test plan

Extend existing tests rather than making a parallel test infrastructure: [autonomy_contract.rs](../crates/oms-command-autonomy/tests/autonomy_contract.rs), [parallel_run.rs](../crates/oms-command-autonomy/tests/parallel_run.rs), [combined_verification.rs](../crates/oms-command-autonomy/tests/combined_verification.rs), [landing_contract.rs](../crates/oms-command-landing/tests/landing_contract.rs), [panel_parity.rs](../crates/oms-command-panel/tests/panel_parity.rs), [peer_contract.rs](../crates/oms-command-peer/tests/peer_contract.rs), [native_entry_contract.rs](../crates/oms/tests/native_entry_contract.rs), and existing module-level receipt/service tests.

| Fixture | Required assertions |
|---|---|
| A: two-task serial local | approved proposal, independent candidate gate, repair if required, two done tasks, final independent whole-goal review and fresh acceptance, no publish |
| B: reject then repair | one exact same-lease repair, new candidate, old proof refused, independent pass and allowed local commit; blocked on second failure |
| C: two independent workers | bounded concurrency, reviewed paths/resources occupied, exact base drift handling, combined tree verification; conflicting task not dispatched together |
| D: publication-only happy path | one authorized draft PR, exact receipt bound, no ready/merge/install, no extra worker/reviewer after replay |
| E: fault matrix | interrupt after reserve, worker launch/result, review intent/verdict, repair intent, commit intent, prepare side effect, publish side effect, merge request, install pending; reconcile exact known effects, hold ambiguous effects, preserve budgets |
| F: invalid input and authority | stale owner/lease/base/head/patch/review; malformed, missing or bounded-out evidence; same key/different payload; missing independent reviewer; no new permission |
| G: limits and cancellation | exhausted attempts, provider timeout, unknown cleanup, cancellation 130, no fallback after cancel, explicit stop never wakes; existing healthy evidence remains inspectable |
| H: discovery | missing/corrupt vs valid empty, partial/tail/cap, separate state root, stale status, cancellation; old failures not lost to recent=100 display window |
| I: upgrade compatibility | legacy receipts retain frozen review/delivery mode, no silent upgrade, no lost evidence; local and publish-only behavior preserved |
| J: exact authorized landing/install | fake GitHub transport + real local Git objects; draft-ready/CI change, merge response lost, full CI pending then eligible exact install; unauthorized paths never mutate |

Use fake providers and fake GitHub transport in default CI. Crash injection at every material persistence/side-effect boundary should assert physical call counts, canonical receipt outcome and cleanup, not only exit code. At least one native entrypoint integration case must span the actual producer and consumer, not merely a prebuilt JSON proof. Keep hosted CI Linux-only; no new paid provider job or broad matrix.

Before a code PR: run nearest tests, affected gate and final root verifier with repository toolchain. Example existing entrypoints:

    cargo +1.99.1 test --locked --offline -p oms-command-autonomy
    cargo +1.99.1 test --locked --offline -p oms-command-landing --test landing_contract
    cargo +1.99.1 test --locked --offline -p oms --test native_entry_contract native_autopilot
    bash scripts/check.sh --affected --ci-parity --changed-from <base> --changed-to HEAD
    ./verify

Replace placeholders with actual pinned revisions. Verify exact integration tree after concurrent work, not individual green branches only. Record commands, exit codes, exact head/tree and affected/full scope. No fabricated test passes. Hosted CI and deterministic fake-provider E2E do not prove actual provider capability or long-running behavior.

### Live pilot (separate authorization and evidence)

After fixture pass, a small non-sensitive throwaway repository with two independent bounded tasks and an explicit acceptance command is sufficient for the first real-provider pilot. Start with one Main and managed workers, one eligible independent reviewer, one writer, local-only delivery. Measure real calls, token coverage and progress; interrupt after a retained result, resume, inspect no duplicate call. Then repeat with two eligible writers if authorized. Repeat on other provider/host combinations only as actually needed, and do not claim unsupported permissions. Publishing and merge/install need separate explicit authorization and a suitable test repository. No paid calls, credentials, actual external mutations or scheduled operations are authorized by this specification alone.

## 8. Phase exit criteria and Phase 2 handoff

Phase 1 local/publish release candidate requires AE-01–05 + AE-07 + integrated AE-08 passing on the exact current integration SHA, without requiring the optional install effect for local/publish-only goals. Claim authorized install mode only after AE-06 passes. Distinguish:
1. **Source wired:** real producer and consumer entrypoints linked.
2. **Fixture verified:** native boundary, real Git objects, exact evidence, fault matrix and exact-head CI.
3. **Live verified:** named provider/host and workload executed with retained evidence, including restart; do not generalize to all providers or always-on execution.

Required outcome: one goal can complete with no routine human prompt, bounded resources, exact independent candidate/goal review, correct integrated result, and contract-specific delivery or an explicit recoverable hold. A hold is not a success. No terminal state may be inferred solely from process exit, PR existence, UI display, agreement or old CI.

Phase 2 inputs: attributable role/model usage with coverage; per-stage timing/calls; failure class and rework; candidate/whole-goal review outcomes; observed resource contention; actual acceptance and delivery outcomes. Use this evidence to evaluate adaptive reasoning, worker counts, route selection and Council triggers with paired runs. Do not change default policy based on token totals alone.

## 9. Agent handoff and PR discipline

Main Lead assigns CR-01 to one implementation Lead/Worker first; another provider may independently review only within the existing contract. Independent work: land open #784/#782/#785 in this sweep (#854 is already on main); AE-04 design boundary verification may run in parallel, code integration waits for shared identity contract. Report per packet:
- current base, implementation PR and prerequisite status;
- exact source/callers changed and owner reused;
- canonical schema/version and legacy compatibility if changed;
- successful and failing regressions, CI exact head/tree, any unrun checks;
- fixture call/side-effect counts, measured results or explicitly unavailable;
- blockers, scope boundaries and next allowed action.

Use existing scoped branch convention and verification gates. Keep docs changes separate from implementation, avoid generic new abstractions, and preserve the single Rust CLI. Review complete diff and combine required evidence before any merge. This coordination document grants no authority to merge, install, release, expand scope, change provider account, or run costly live jobs.

Document-only authoring validation: source inspection and reference review; runtime implementation and local native OMS land/root verifier have not been executed for this specification. Any hosted checks for this document are evidence of documentation checks only.
