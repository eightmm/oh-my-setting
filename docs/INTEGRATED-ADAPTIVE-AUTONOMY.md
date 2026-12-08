# Integrated adaptive autonomy — Phase 1/2 execution contract

Status: implementation coordination specification (Draft); not runtime implementation.
Source baseline: [main 45412fc8](https://github.com/eightmm/oh-my-setting/commit/45412fc89d6d9946ad648e9e09a42ea83de3b6b4), inspected 2026-12-06.
Parent handoffs: [Phase 1 #873](https://github.com/eightmm/oh-my-setting/pull/873), [Phase 2 #874](https://github.com/eightmm/oh-my-setting/pull/874). Both are open documentation drafts. This document resolves their cross-boundary integration, not a third independent engine or another feature backlog. Existing CR/DL specifications and producer contracts retain detailed authority.

## 1. Product decision

Complete one project, one canonical goal/Plan owner, one integration target, with an authorized Main Lead. Main makes semantic decisions; deterministic scheduling, route eligibility, claim/reservation, verification, custody, recovery and delivery remain in Rust. Reuse autopilot → goal-drive → plan-run → peer-delegate → candidate review → patch-land; add policy selection to the existing dispatch boundary. Provider Leads are optional scoped collaborators, not parallel authorities. All three native providers can supply eligible routes; they need not all be active, write, or deliberate for every task.

Keep portfolio, external adapters, multi-host and UI expansion deferred. No new scheduler, global queue, agent bus, model database, second Plan/usage ledger, automatic merge, permission bypass, default model change or unbounded inference. Main-supervised execution is the first milestone; bounded resident operation without a live Main is a later single-project slice. Existing approved headless resume remains unchanged until its extension is verified.

Phase 1 correctness gates are non-negotiable. Phase 2 policy is a recommendation until explicitly authorized under a versioned new contract. Preserve all legacy modes, exact approved assignments, existing stopped/held operations, and replay semantics. Never lower required review/verification to save tokens.

## 2. Concrete cross-boundary gaps

| Source at baseline | Confirmed limitation | Integrated decision |
|---|---|---|
| [assignment.rs](../crates/oms-command-task/src/assignment.rs), validate_collaboration / validate_collaboration_plan, lines 181–209; [planning.rs](../crates/oms-command-autonomy/src/planning.rs), collaboration_tasks and reviewed apply | auto collaboration rejects implementation provider different from campaign worker; ordinary assignment override already exists | New opt-in frozen worker-route envelope, not removal of the guard. Validate reviewed proposal, apply, restore/reentry and actual admission against the same envelope. |
| [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs), fresh (1210–1295) | planner/worker/reviewer and their routes are fixed; auto resolves these before run | Keep existing defaults and legacy receipts. New contract allows approved per-task route choices, but freezes policy, eligible route set, review requirements and budgets. |
| [routing.rs](../crates/oms-panel-core/src/routing.rs), Policy::parse and allocate_ranked | schema 2 prohibits duplicate tier providers; winner's configured entry recovered by provider alone near 1545 | First fix exact candidate provenance using existing index. Add versioned multiple model/effort candidates only after schema and ranking consumers are ready. |
| [providers.rs](../crates/oms-command-peer/src/providers.rs), resolve_route / route_with_source (278–360); [services_control.rs](../crates/oms/src/services_control.rs), resolve_route (1139 onward) | peer resolves first policy row for named provider and role, while panel has separate candidate/account ranking. Autonomy ModelRoute lacks account and selected candidate identity; AGY transport derives selector separately | Share exact route resolution and final eligibility semantics. Strict execution must consume the same authorized selected tuple; no hidden second route selection. Preserve legacy entrypoints and native transport translation. |
| [parallel.rs](../crates/oms-command-autonomy/src/parallel.rs), pick / execute_with; [engine.rs](../crates/oms-command-plan/src/engine.rs), claim (2272 onward); [runner.rs](../crates/oms-command-autonomy/src/runner.rs), run_task | parallel claim passes default provider; Plan honors explicit assignment; runner resolves again before dispatch; lifetime cycle reservation is separate | Resolve/revalidate a task-specific route before strict claim, reserve under original owner and exact lease/operation, then pass immutable route through runner. Keep existing conflict and integration rules. |
| [receipt.rs](../crates/oms-command-autonomy/src/receipt.rs), adaptive_review_writer / review_once and final review (2997–3014) | final reviewer provider cannot be a done task's provider; single default writer is used for adaptive review. Mixed writers may consume every independent seat | Plan feasible whole-goal reviewer family before dispatch. Track actual authors and fallback/integrator provenance across retained candidates. Do not equate transport or latest task provider with served family. Keep exact candidate gates plus independent whole-change gate. |
| [goal.rs](../crates/oms-command-autonomy/src/goal.rs), reserve_attempt; [budget.rs](../crates/oms-command-telemetry/src/store/budget.rs); [campaign_usage.rs](../crates/oms-command-autonomy/src/campaign_usage.rs) | goal cycles/writers are bounded, campaign has existing usage reservation/projection; ordinary autopilot lacks a general goal-wide provider hard spending cap | Reuse physical-call and soft admission accounting, extend scope to all authorized goal-owned operations; keep limits and unknown liabilities distinct. |
| [services_control.rs](../crates/oms/src/services_control.rs), discovery_section | native metrics/reviews/ci unavailable outside acceptance at baseline | Integrate #782/#785 and missing producers (#771); reuse evidence for policy, not write authority. |
| [tick.rs](../crates/oms-panel-core/src/tick.rs), resume near 1674 | existing headless resume continues an approved contract, not unrestricted new Main judgment | Extend only after exact replay/stop/authority verified; see [resident design](RESIDENT-PROJECT-IMPLEMENTATION.md). |

Detailed prerequisites: [#778 CR-01–04](https://github.com/eightmm/oh-my-setting/pull/778), [#779 DL-00–04](https://github.com/eightmm/oh-my-setting/pull/779), merged [#849](https://github.com/eightmm/oh-my-setting/pull/849) seeded repair, merged [#854](https://github.com/eightmm/oh-my-setting/pull/854) pinned-PR receipt reconciliation (c187ea0c9, after this document's source baseline), open code PRs [#784](https://github.com/eightmm/oh-my-setting/pull/784), [#782](https://github.com/eightmm/oh-my-setting/pull/782), [#785](https://github.com/eightmm/oh-my-setting/pull/785). Their previously observed exact-head CI is not evidence of a combined current integration tree. Recheck before coding. Do not close tracking issues from this document.

## 3. One execution contract, separate owners

The following conceptual Rust types are proposed internal views of existing records; they are not current APIs, new public config, or a request to create a new persisted database. Prefer small typed helpers in owning crates and existing host composition. Resolve dependencies before choosing type location; do not make peer, panel, Plan and autonomy depend cyclically.

    FrozenGoalPolicy {
        owner / reviewed PROJECT.md digest / plan and proposal generation,
        policy_revision_and_digest, allowed_scope, verifier_and_review_floor,
        allowed_routes_by_role, explicit_pins, permitted_fallbacks,
        max_writers, max_attempts, allowed_deadline_and_usage_policy,
        reserved_final_review_policy, delivery_mode, authority_ref,
    }

    SelectedRoute {
        stable_candidate_id, policy_digest,
        provider, configured_model, requested_model_and_effort,
        exact_resolved_model_or_selector, native_effort_mode,
        account_binding, endpoint_and_quota_pool_ref, execution_profile,
        capability_observation_ref, allowed_fallbacks, data_access,
    }

    DispatchBinding {
        owner, plan_id, task_id, reviewed_task_digest,
        lease_id_and_epoch, frozen_base, operation_id,
        selected_route_digest, reservation_ref, verifier_ref,
        required_candidate_review_policy,
    }

    SettledOutcome {
        dispatch_binding_ref, physical_call_receipt_refs,
        served_route_observation, candidate_artifact_and_tree_ref,
        verification_and_review_ref, cleanup_or_unknown,
        known_usage_and_unresolved_liability,
    }

Canonical owners: Plan owns task digest, claim/lease and task completion; autonomy owns goal policy/continuation and original attempt allowance; peer/host owns native route, account, launch and physical receipt; telemetry owns observed usage and existing reservations; review producer owns exact review proof; landing owns commit/publication/merge/install effect; UI and discovery read these owners. Main's recommendation, a snapshot or provider output alone cannot grant any of those authorities. Include configured/requested/resolved/served distinction, source coverage and account scope. A route digest must use canonical typed serialization, not ambiguous delimiter concatenation; preserve legacy ModelRoute::contract identity separately.

New policy is explicit opt-in (legacy / shadow / bounded-active as in #874). Missing fields mean legacy, not automatic upgrade. Freeze policy and approved route envelope before execution. Route decisions are for new authorized operations, never mutation of active attempts. An explicit provider/model/effort/account pin must be honored exactly or held. Catalog refresh cannot silently widen eligibility, new endpoint, cost or write access. Parent-reviewed proposal and execution approval remain required; deterministic choices within a reviewed route envelope need no routine user confirmation.

### 3.1 Provider candidates

Keep four compatibility tiers and independent L0–L6 task levels from #874. Route tuple includes model × native effort × account × execution profile. AGY policy is Hydrogen (light) → Neon (routine) → Carbon (deep/frontier). Standard fixed Orchestrator is a separate composite profile, not a higher effort. Exclude Argon, its fixed variant and derived selectors from new Phase 2 routing, fallback, Council and evaluations. Keep legacy decoding/recovery. Respect per-model catalog, native effort/selector agreement, actual family, data policy and provider isolation; no manufactured AGY suffix or cross-family fallback. Automatic AGY write remains held until adapter conformance proves exact worktree/custody, permissions, supervision, cleanup, usage and CR/DL gates. AGY is valuable as an independent reviewer/advisor before write enablement. No required use of native composite/swarm mode.

## 4. Selection and scheduling are one admission decision

Use existing TaskProfile and rule-based rank. First select ready tasks by Plan dependency and current resource/path exclusions, then enumerate finite approved tuples and filter exact capability/account/role/data eligibility. For strict writes include remaining call/attempt allowance, writer slots, review backlog, and independent reviewer feasibility. Rank only eligible combinations with comparable evidence; stable legacy policy ordering on insufficient data. Shadow calculates only; no alternate provider invocation or Plan change.

The important addition is a *review-feasible dispatch* rather than independent worker and reviewer selection. Define W as all known actual author families of currently retained/integrated candidates that contribute to the exact goal tree (including repairs, fallback and integrators), plus conservative possible families of in-flight operations and proposed write fallback routes. Unknown authorship is not an empty set. R is the approved set of independent whole-change reviewer routes with valid capability, access and budget evidence. A strict write candidate may start only if the resulting W leaves enough eligible distinct required reviewer families in R outside W. If the frozen policy requires multiple reviewer seats, preserve all required seats. Reserve a reviewer family/route eligibility and enough goal admission allowance, not a permanent physical process slot. Reobserve current capacity and authorization before the actual review. This is a feasibility guard, not a promise the reviewer will remain online.

Example first pilot: Codex/Sol and Claude/Sonnet are two eligible writers, AGY/Carbon is a reserved read-only independent whole-goal reviewer. A Codex-written candidate can use an eligible Claude or AGY reviewer before land; a Claude-written candidate can use an eligible Codex or AGY reviewer. If AGY is unavailable or its family is not proven, hold the new mixed-write allocation or choose a permitted write combination that leaves the required independent family. Do not use all three writing families merely because three workers are available. If all three authored the goal and only those families are available, do not claim independent whole-goal review; park for a new authorized solution. Per-candidate reviewers and composite verification cannot silently substitute for the frozen final independence requirement.

Use conservative possible-family sets at dispatch, actual reported family at settlement. If an adapter unexpectedly changes served family, keep usage and candidate as retained evidence, block new admission/land/acceptance as required, and reconcile. An unknown, composite or unobservable writer family is a hold for a strict independent gate, not evidence that a different CLI is independent. A family that only advised is not a writer; a patch contributor must be tracked even if task reassignment later changes provider. Exact patch provenance and tree composition, not agent agreement, decide admissibility.

### 4.1 Admission transaction and custody

Reuse current Plan controller locks, task digest checks, progress reservations, physical intents and supervisor. Avoid a distributed transaction or a second dispatch ledger; use producer-owned intents and recovery across existing durable boundaries. Preserve existing lock order; do not nest Plan under progress lock or hold locks during provider/network waits. Determine actual current lock order in code before changing. Validate lock/CAS scope at every step.

| Step | Durable boundary / action | Failure and resume |
|---|---|---|
| Select | read current owner/task digest/base, compute candidate and reviewer feasibility; no side effects | stale snapshot: recompute if authorized |
| Claim | existing Plan claim CAS using exact approved task and selected provider/route binding | CAS lost: do not launch; reconcile current claim |
| Reserve | existing owner attempt/role budget plus physical/resource admission intent, exact lease/operation and route; persist before launch | claim without reserve: release only positively unstarted exact lease via existing cleanup; reserve with unknown launch: hold liability |
| Dispatch | consume same immutable selected tuple and account; verify current identity and capability, launch via supervised owner; no second default resolver | mismatch/stale/pin invalid: hold, no silent fallback; missing ack: reconcile same intent |
| Result | retain artifact/patch/tree, actual served and usage evidence, cleanup and operation outcome | partial/late result remains evidence, cannot be relabeled accepted |
| Candidate review | #778 CR-01/02 actual indexed candidate + independent reviewer intent/proof | known blocker -> bounded repair; unknown -> hold; never re-review blindly |
| Repair | CR-03/#849 original lease and bounded exact seeded repair; any supported authorized new route transition recorded separately | old proof invalid for changed candidate; cross-provider new attempt only after custody settled and checked task transition |
| Integrate | canonical serial admission and commit, keep occupied scope until settled; combined-tree validation; preserve contributing families | drift requires strict candidate revalidation/re-review per CR; no duplicate commit |
| Goal review / verify | exact final Plan/head/tree and all contributing writers; reserved independent family eligibility and complete criteria; fresh post-review acceptance | no independent seat, incomplete proof or unsafe drift -> hold |
| Delivery | DL-00–04, merged #854 and #784, exact publication/landing/install intents | reconcile prior effects; no worker/reviewer reruns just to recover delivery |

Logical selection may precede claim, but must be revalidated and durably bound before any physical call. If separate existing producer transactions cannot atomically claim and reserve, define explicit claim-only / reserve-only reconciliation with positive no-launch proof and fault tests; no new authority from a missing row. Never reset original attempt budget or create another owner to escape a hold. Unknown operations keep reservations and cannot be reclaimed by TTL alone. Preserve current distinction between worker execution, read-only candidate review and integration; initial two-provider pilot has same serial integration and existing Phase 1 gate.

### 4.2 Minimal resolver bridge

The first code change should be narrow and reversible: preserve the selected configured candidate index from existing eligible tuple in panel allocate_ranked instead of recovering by provider. Extend nearest routing.rs fixture for exact configured/resolved snapshot correspondence (including requested override/catalog resolution); preserve schema 2 duplicate-provider rejection and legacy ranking. Existing routine independent tier extension must also keep original index. Discriminating regression case: allocate_ranked already carries the candidate index in each eligible entry, but takes the winner without it and recovers the configured row with `find(|v| v.provider == candidate.provider)`; for an independent role on the routine tier, when that tier also has an Antigravity row, the appended deep Antigravity row follows it, so an ineligible routine row plus a winning deep row yields a snapshot citing the routine row. The fixture must make the routine Antigravity row ineligible and assert the snapshot cites the deep row. This can be done without Phase 1 completion, changing default selection or enabling new tuples.

Next, factor one strict candidate selection/eligibility view over existing routing and native model adapter; keep peer's legacy fixed route path. The current autonomy service resolves via peer providers, and peer route_with_source finds first provider row; a schema change only in panel does not change this path. Add strict service/consumer using the exact selected route, not a second implicit tier lookup. Use canonical identity across panel and native autonomy, and native selector/account binding at physical launch. If a reviewed exact route cannot be represented by current ModelRoute/assignment, extend versioned owner contract and strict parser with tests, not arbitrary fields in legacy JSON. For legacy CLI same semantics; explicit pins and fallback validation remain. For new mixed-provider auto collaboration, replace single-worker validation only with exact reviewed route-envelope validation at all creation/apply/reentry/Plan and runner entrypoints. Do not delete the guard or change standalone Plan behavior.

## 5. Goal budget, feedback and continuous execution

### 5.1 One goal's budget across roles

Extend existing [usage store](../crates/oms-command-telemetry/src/store/usage.rs), budget and campaign physical-claim projection rather than duplicate accounting. First map goal owner → logical operation → physical call for planner/Main advisory, worker, candidate/final reviewer, Council, repair, fallback. Include attributable interactive Main use where the provider exposes it; mark unobservable Main/native children as incomplete, and exclude opaque paths from claims of full budget control. Keep provider subscription quota separate from measured tokens, cost estimates and actual bills. Time/attempt/call/resource bounds are separate. A native provider may exceed a token estimate within one call; call admission is soft unless actual provider-side enforced limits are proven.

For each supported budget dimension use existing settled usage + active commitment + unresolved commitment. Physical calls replace logical escrow where the existing projection specifies it; never count both twice. Budget remaining after required final review and repair allowance is a constraint for new writes, not a fixed percentage. Per-role allocations are optional policy bounds, not guaranteed spend. Reserve within original owner before each physical call, including fallback or additional Council seat; recheck after concurrent reservations. Unknown usage keeps liability, and if no credible bound can be reserved hold the new strict call. Existing attempt/deadline/cancel constraints remain. Use checked arithmetic and actual existing lock/CAS paths. Do not implement new pricing feeds or hard-dollar guarantees without proof.

### 5.2 Feedback is read-only before active optimization

AE-07/#771 producer coverage plus #785 retained metrics and AI-00 join exact attempt, route, candidate, review, final acceptance and goal outcome. Include all assigned goals, failed/held outcomes, retry/repair cost, review quality and actual/unknown usage. Do not optimize successful-only tokens. Reuse verified memory/handoff context; source-checked experience is advisory, never scope or review authority. Start AI-01/08/09 shadow recommendations with deterministic fixtures; no extra inference or changed selection. Compare fixed policy vs authorized model-effort policy, fixed 1 vs 2 writers and selective Council separately, then combined policy on held-out tasks. Required gates cannot regress. No automatic exploration/default update, fabricated measurements or savings target.

### 5.3 Resident continuation (after core correctness)

Use existing tick/wake headless approved resume. First prove interruption/reentry of the integrated owner under Phase 1 DL/CR without duplicate calls. Later extend [resident contract](RESIDENT-PROJECT-IMPLEMENTATION.md) with one opt-in bounded Main decision at an existing approved semantic boundary when no live Main exists. Bind owner/Room/controller generation, exact decision digest, permitted action set, budget/deadline/stop and physical operation receipt before invoking existing supervised advisor/Main route. Consume only verified decision through existing Parent action, not raw model instructions. Deterministic next actions need no inference. Explicit stop, expired/revoked approval, unknown cleanup or ambiguous side effects never wake; no autonomous new scope or new goal creation. This optional resident slice is not required for initial local/publish-only completion and grants no actual schedule or provider execution authority.

## 6. One implementation queue (existing packets mapped, no duplication)

The IDs below are integration checkpoints, not new independent features. Use #873 AE and #874 AI work packet owners; #778/#779 own CR/DL specifics.

| Checkpoint / workstream | First concrete code PR and dependency | Required exit |
|---|---|---|
| I-00 / B | AI-09 precondition: exact winning configured index in routing.rs, schema 2 parity; parallel with A | no behavior/ranking change; snapshot provenance verified |
| I-01 / A | AE-01/02/03 = CR-01–04 real candidate producer, Plan gate, seeded repair and two-task integration | exact candidate/lease proof, no bypass; whole-goal final review remains |
| I-02 / C | AE-07/AI-00, revalidate #782/#785 and add review/metrics discovery; existing #771 | bounded producer-owned coverage, stable attributable history and failure evidence |
| I-03 / B | AI-01/08–11 shadow; after I-00 versioned tuple parser, exact native resolver service bridge; no active write change | same selected tuple across recommendation and actual strict preflight; all provider-specific exclusions; legacy unchanged |
| I-04 / A | AE-04/05 (DL-00–02) with merged #854 and #784; AE-06 only for authorized install mode; then, after I-01 and I-02 (AE-08 needs AE-03/04/05 and AE-07 per #873), AE-08 fixed-policy end-to-end proof on the exact current integration SHA | reconcile publish/merge/cancel/install accurately; no generic drive replay; Phase 1 fixed-policy goal proven before any active mixed-provider routing |
| I-05 / A+B+C | after I-01 (CR-01–04), I-03 and I-04 (including AE-08). First slice, pulled forward from I-06: goal reviewer-budget reservation reserving the required independent final-review allowance in goal admission; only then exact new worker envelope + review-feasible admission across goal/Plan/parallel/runner and strict final reviewer proof | no mixed worker dispatch without the reservation; fixture: a two-writer goal with budget for another worker call but not for the required independent final review refuses the worker dispatch. Then first serial mixed-provider tasks, then bounded parallel; two writer families plus eligible third reviewer, no family exhaustion |
| I-06 / A+C | after I-05: extend role/physical usage and goal admission to all supported operations (repair, fallback, Council), AI-00/02/05 | no duplicate reservations, unknown liability, budget/review feasibility across all supported operations |
| I-07 / integrated | AI-03–07/12–15, after I-01–06; fixed-policy baseline from I-04's AE-08 | shadow then authorized active pilot with exact current integration SHA; measured benefit not assumed |
| I-08 / conditional | resident single-project continuation; only after I-07 correctness | no live Main recovery/semantic decision with existing fenced authority, stop and bounded budgets |

Development parallelism: A claims CR first, B claims I-00 then read-only/strict resolver fixtures, C claims #782/#785 review and discovery projection. A can develop DL-00 separately after identity boundary frozen. Single named integrator coordinates overlapping autonomy receipt/runner/goal/Plan files; do not create competing refactors. Active mixed-provider integration is one narrow vertical slice only after relevant CR, exact resolver, the fixed-policy AE-08 proof, the goal reviewer-budget reservation and final reviewer proof are available. Revalidate #784, and the merged #854 on the combined tree, before using them. Rebase and run actual combined tree, not green old branches. Keep #873/#874 as parent specs; this companion resolves their ordering and cross-owner handshake, not another queue replacing them. Do not wait on I-08 or portfolio to finish Phase 1.

## 7. First real end-to-end proof and fault matrix

Extend existing [autonomy contract](../crates/oms-command-autonomy/tests/autonomy_contract.rs), [parallel fixtures](../crates/oms-command-autonomy/tests/parallel_run.rs), [combined verification](../crates/oms-command-autonomy/tests/combined_verification.rs), [peer contract](../crates/oms-command-peer/tests/peer_contract.rs), [panel parity](../crates/oms-command-panel/tests/panel_parity.rs), [native entry contract](../crates/oms/tests/native_entry_contract.rs), [landing contract](../crates/oms-command-landing/tests/landing_contract.rs), [campaign usage](../crates/oms-command-autonomy/tests/campaign_usage.rs) and nearest routing/Plan/service fixtures. No new paid CI or separate test infrastructure.

After the fixed-policy AE-08 baseline (I-04), the first mixed-provider fixture uses deterministic fake providers with exact declared capability and served-family evidence, two independent path/resource-disjoint tasks, one Codex worker and one Claude worker with pinned supported model/effort, AGY Carbon read-only independent final reviewer, one authorized local goal. Main approves exact proposal, scheduler reserves final-review feasibility, each candidate undergoes independent review, known blocking finding permits at most one exact repair, serial integration and final fresh verification. Assert actual native entrypoint/producer-to-consumer boundary, route/account/selector/operation identity, exact task results and final tree, no extra calls on replay. Then run two-writer overlapping windows and same verification. Use fake transport for publish-only and explicit authorized landing variants. No actual provider/account availability or cost proven by fixture.

| Fault injected | Required invariant |
|---|---|
| Same provider distinct model/effort candidate, explicit pin/override, changed catalog | selected index/provenance exact, no fallback to first row, no pin rewrite, supported route only |
| Claim race, interruption between claim and reserve, reserve and launch, response lost | no duplicate call or lost custody; exact lease/operation reconciliation; original budgets survive |
| Cross-provider assignment outside envelope, stale task/owner, account/endpoint change | refuse before launch, no scope/authority expansion |
| AGY missing selector, excluded family/fixed variant, wrong effort, unavailable write isolation | reject new strict candidate; legacy frozen recovery intact |
| Reviewer would author goal / all available families consumed / unexpected served family / unknown authorship | no incorrect independent PASS; reserve feasibility before dispatch, hold as appropriate |
| Prior writer changes on repair/reassignment, base drift or composed tree change | retain actual contributors; new exact proof, canonical integration verification |
| Concurrent logical/physical reservation, fallback, unknown child usage, budget exhausted | no double count or unsafe launch; hold unresolved liability; required review allowance protected |
| Two-writer goal with budget for another worker call but not for the required independent final review | worker dispatch refused before claim/launch; no physical call; final-review allowance intact |
| Cancellation, explicit stop, tick/wake, Main exit | preserve 130/stop and authority; no automatic unknown-effect retry or additional wake |
| Crash after review proof, commit, PR prepare, publish, merge request or pending install | replay exact retained producer outcome; no duplicate semantic calls, commit, PR or install |
| Shadow / legacy upgrade | same runtime effects, defaults and required gates; no alternate inference or policy mutation |
| Missing discovery or incomplete measurements | explicit unavailable/partial; no zero cost, fake success or automatic promotion |

Metrics: completed/held goals, all physical/logical calls, time to verified goal, role/model/effort/account coverage, known token usage and unknown liability, repair count, review findings, exact duplicate effects (zero), max concurrent writers and review backlog. Baseline fixed single-worker and same tasks/acceptance; compare fixed mixed then shadow and bounded-active, 1 vs 2 independent writers, only after relevant conformance. Separate deterministic fixtures, hosted exact-head CI and authorized live pilot. No claim that Phase 1 or 2 is complete from this document.

## 8. Coding-agent assignment and return

Next code PRs (not more general design): A CR-01 exact indexed candidate review; B I-00 provenance-only snapshot fix; C review/rebase existing #782/#785 and map review producer. Main/integrator keeps one dependency table in existing Plan/PR workflow; no new canonical task ledger. After B verifies, start I-03 advisory resolver and typed binding. Start I-05 only after A completes I-01 (CR-01–04) and the I-04 fixed-policy AE-08 proof and I-03 verifies; its first change is the goal reviewer-budget reservation, then the narrow mixed-provider vertical slice. Capture blockers and keep safe independent work moving. Before each implementation inspect full current owners/callers/tests, use existing scoped branch convention, affected checks and root verifier; preserve actual base/head/tree and test exit status. Report per packet what changed, why, reused owner, new strict fields and compatibility, exact verification, measured coverage/results or unavailable, and next dependency. No merge, installation, release, actual paid/live provider pilot or schedule is authorized by this specification alone.

Document authoring evidence: targeted source read and reference checks. Runtime code, native OMS land, root verifier, actual provider experiments and integration tests have not been executed for this Draft. Hosted docs CI is separate.
