# MX-04/05 — make the mixed-provider path genuinely executable

Status: implementation handoff, not runtime implementation or authorization to activate paid calls.
Baseline: [main f47ab840](https://github.com/eightmm/oh-my-setting/commit/f47ab840de63e4545067857edbdaf983ca988ba5), checked 2026-12-13 KST. #950 is open at inspection; do not duplicate its budget, result or profile changes. Recheck its exact status, HEAD and shared-file claims before editing.

Canonical parents: [integrated Phase 1/2](INTEGRATED-ADAPTIVE-AUTONOMY.md), [Workstream B](ADAPTIVE-ROUTING-NEXT-WAVE.md), #887, #888. This is the remaining MX delta, not a replacement execution engine.

## What is already shipped and what actually blocks execution

- #934 binds an explicitly chosen schema-3 tuple (model, effort, provider, account and access) before launch; #911/#912 freeze the mixed writer envelope and the single-use launch authorization.
- #941 binds final-review allowance and actual review operation to a clean tree, exact Plan and verifier. #945 checks every physical call and retained evidence digest. Do not relax these invariants.
- [mixed.rs](../crates/oms-command-autonomy/src/mixed.rs) served_report currently permits Claude/Anthropic only. Codex exec JSON and rollouts do not provide an independent served model; AGY adapters echo the requested selector. Pi reports only on substitution for Anthropic, and the installed OpenAI Responses path drops the served model. [pi_served.rs](../crates/oms-command-peer/src/pi_served.rs) already has a strict separate decoder, not an enabled capability.
- #947 native test deliberately holds the unproven second writer. Its in-process PASS fixture is not a native two-family success or live conformance. Keep the hold regression.
- Never infer actual served family from a provider executable name, configured selector, process exit, text assertion or requested model alone.

## MX-04a — exact evidence capability matrix (first PR)

Read the installed adapter protocol/source and retained sanitized captures with version, backend, endpoint class and route identity. Trace the real producer through [providers.rs](../crates/oms-command-peer/src/providers.rs), pi_served.rs, [services_control.rs](../crates/oms/src/services_control.rs), physical receipts, and mixed::check_authorship. Determine per route: reported, requested-pinned (not served), unreported, unattested. Existing pinned review semantics (#922) must remain distinct from writer authorship. Do not add a general model registry or declare capabilities from fixtures. If an authorized existing capture is unavailable, record that coverage as unknown; no paid calls for discovery.

Prefer a provider-native server-reported identity where genuinely available. For Pi, investigate a configured, already authorized server-reporting adapter; do not reroute private project context to public-only endpoints. If Codex/AGY cannot expose served identity, keep strict admission closed; propose an explicitly different lower-assurance contract only as a separately reviewed decision, never silently reinterpret strict proof. Do not modify external provider software or credentials. A capability row must identify producer/version, exact route tuple, report semantics and evidence provenance. Stale/unmatched adapter version or report shape fails closed. No new provider defaults.

## MX-04b — integrate one positively supported second-family route

Only if MX-04a establishes a real supported route: reuse the existing ServedReport and per-call decoder interface; narrow allowlist to the proven adapter/backend/model family and exact approved account. Bind report to operation, physical attempt, candidate, retained stream digest and launch tuple. Complete, matching native response evidence is necessary on all closed physical calls, including fallback/repair/integrator contributors. Unknown or contradictory identity holds; no hidden transport or account substitution. Account home drift, cancellation, unknown post-spawn effects and missing closure retain existing custody.

Tests: extend pi_served / provider decoder tests and existing autonomy mixed fixtures. Positive supported capture; requested-only report, inconsistent backend/model, missing trailer, duplicate/late report, wrong operation, truncated output, stale adapter, mismatched digest, unexpected fallback, multiple physical calls with one unknown, revoked capability. Assert refused before spawn where eligibility is not proven, otherwise held with no acceptance/land.

## MX-05 — strict native vertical exit (after MX-04b)

Extend the existing #947 native fixture and [autonomy_contract.rs](../crates/oms-command-autonomy/tests/autonomy_contract.rs), native integration owner in crates/oms. Two disjoint tasks, two authorized writer families (initially serial), a third feasible independent reviewer family under existing bound read-only review policy. Freeze both writer tuples, exact reviewer tuple, verifier, limits and base. Exercise actual CLI dispatch boundary with contract-faithful synthetic provider adapters (clearly fixture evidence), exact operation/lease and retained per-call proof; then both candidate gates, combined verification, final review and draft/local terminal result. No live remote merge by default.

Acceptance matrix: positive native completion on supported route; independent family exhausted before second writer; reviewer allowance exhausted; family contradiction; pre/post-spawn crash; lost final review response; candidate/base drift; duplicate replay; interrupted operation; second writer fails. Assert no stale proof, duplicate call or unauthorized patch; retained failures/held count; replay creates zero new provider starts after terminal settlement. Explicitly keep original #947 negative fixture. Do not make parallel mixed execution a prerequisite for serial proof; consider it only after validated concurrency/base refresh.

## Live pilot boundary and delivery

A fixture PASS is not live capability. Prepare an operator-reviewed bounded pilot with existing authorized accounts, synthetic repo, no private data, explicit max physical calls and time/token/cost budget, no merge or installation. Run only after separate live authorization; record actual served report coverage, reviewer trust level, failure/hold counts, provider starts, exact SHA and CI. If a second supported family cannot be established, return a typed blocker and leave activation off, rather than claiming completion.

Use one implementation PR per slice; MX-04a can proceed now, MX-04b conditional, MX-05 depends on MX-04b and latest #950 budget semantics. Coordinate with AD work for shared services_control/runner and with #950 for physical accounting. Read AGENTS.md and rules/global-AGENTS.md; use oms scratch-worktree where available. Extend nearest tests, affected CI-parity gate, root ./verify and exact-head hosted CI; report commands/exit codes and skipped coverage. No direct main changes, merge, installation or provider/account mutations. Return PR links, base/head/tree, fixture evidence vs live evidence, residual blockers and the exact supported follow-up.
