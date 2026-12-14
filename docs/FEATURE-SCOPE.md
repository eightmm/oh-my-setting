# Feature scope and adoption criteria

OMS supports native CLI sessions with shared evidence, permission checks,
isolated worktrees and optional communication across providers. The CLI chooses
how to plan, edit, use tools and organize its own subagents. Use the
[native collaboration guide](NATIVE-COLLABORATION.md) for the current flow.
The [earlier implementation queue](ORCHESTRATOR-WORK-QUEUE.md) and Team designs
record historical decisions and specific execution contracts. They impose no
startup steps on an ordinary session.

## Core behavior

Keep task scopes, leases, isolated worktrees, exact evidence, approval and
publication receipts. Keep process ownership and interrupted-job reconciliation.
These checks protect different transitions; a shorter menu does not remove them.

Use the panel for the human return path and `inbox` for current project attention.
`status` diagnoses installation state. Runtime projections, the dashboard and HUD
are narrower views over existing producers, not independent authorities.
Reading a message, acknowledging delivery and accepting a patch remain distinct.

`agent-task` is a resume note. `agent-plan` owns execution tasks and claims.
The journal is historical observation, not a second issue tracker. Curated memory
holds stable knowledge; task history and proposed lessons do not become current
instructions just because they were recorded.

## Roles and authority

Any native session can work directly within its permissions. Main identifies the
user-facing session responsible for a Room. It can also edit and run checks when
other sessions are present. Role labels and provider names confer no authority.

| Operation | Required boundary |
|---|---|
| Native editing, planning and subagents | The host's permissions, user scope, credentials and resource limits apply. |
| Automatic consultation | The user grants read access to an isolated checkout and a finite set of native targets and calls. |
| Scoped write delegation | Use a separate worktree and declared paths. Inspect evidence and admit the patch before applying it. |
| Explicit Plan or Team work | Preserve existing claims, leases, assignment scope, review and recovery rules for those tasks. |
| Publication | Check authority for the specific action. A peer answer, accepted patch or panel selection cannot authorize publication. |

### Optional collaboration

Neither a Plan nor an OMS role is required for `oms consult --auto`.
Only the user can enable or replace a grant from their terminal with
`oms consult --allow-auto --share-project --to PROVIDER:model=MODEL --max-calls N`.
The approved model can read tracked files and their local edits. User defaults
for timeouts, concurrency, depth and advisory cooldown apply to future grants.
A checkout grant can override them. Use `--expires-at` to bound new calls.
[`--auto-status`](GRANT-STATUS.md) shows available calls, restrictions and unread results.
Failures and cancellations consume reservations. A call limit cannot guarantee
a provider-side billing ceiling.

`oms consult --auto --async --request-id ID --prompt BRIEF` returns a receipt.
Use `oms consult --result --request-id ID` from the submitting session to read
and acknowledge a result, or `--cancel` to request cancellation. If the host lacks
a session ID, pass the same `--session ID` on submission and retrieval.
`--disable-auto` blocks new automatic calls and requests background cancellation.
A queued request can resume on identical submission. If the runner disappears
after claiming it, the outcome stays unknown. Never retry under a fresh ID
to clear an ambiguous charge.

Supported lifecycle hooks can suggest a peer after repeated command failures
or a successful check after edits. They can also report ready results at a
later event. These hints never require a call or block completion. Delivery
depends on the host event and session identity. OMS does not wake an idle CLI
for these hints.

### Panel direction and execution connection

The [launcher](../crates/oms-command-panel/src/native_panel.rs) starts only the
selected Codex, Claude or AGY session, or Pi through the Codex gateway. Pi
requires both CLIs and the OMS launcher. The selected native session uses its
CLI permissions by default. A bare interactive launch creates no Room or Plan.
Use `oms panel --layout split` to request a Room and tmux Board. The [terminal Board](TERMINAL-PANEL.md) and MCP App
use the same [collaboration projection](../crates/oms-panel-core/src/consultations.rs).
It shows recorded requests, actual caller and target when known and recent
opportunity events. It excludes answer text. A shared provider or an open pane
cannot establish parentage, child activity or completion.

An explicitly requested [provider pane](../crates/oms-command-panel/src/orchestrator.rs)
retains its tmux ownership and process checks. Opening the current native
provider reuses that session where supported. A separate pane can accept an
unbound prompt. The explicit Codex path
`--orchestrator codex --task-id ID --task TEXT` binds an existing Plan task,
lease, attempt, checkout and Room participant before sending input. Reconcile
uncertain delivery against the recorded intent. See [return contracts](#native-assignment-return-contracts)
for the supported result and review paths. Retained sessions and assignments
preserve their original custody and history.

### State ownership

| Information | Existing owner / relationship |
|---|---|
| Resume note; execution tasks and claims | `agent-task`; `agent-plan` respectively |
| Messages and participant lineage | Room/thread; delivery or acknowledgement is not approval |
| Runs and experiments | Run ledger owns executions; experiment-board owns study intent/claims; runtime links evidence |
| History, stable knowledge and continuity | Journal, memory, local handoff and portable capsule retain their different provenance/retention contracts |
| Process, candidate and publication state | Owned cleanup, candidate disposition and exact-tree landing remain separate decisions |
| Source graph and execution graph | Retrieval/index relationships versus an explicitly requested branching workflow |

Share validation and read projections where their contracts agree. Preserve
domain locks, CAS, receipts, generations and unknown states. Fewer files or verbs
alone are not a reason to combine these owners.

Native `state`, `state-verify`, `inbox` and `dashboard` views obtain the canonical
schema-2 runtime envelope through the [state host callback](../crates/oms-command-state/README.md).
The root adapter resolves the selected repository and refreshes the projection
on every snapshot; an unavailable producer is reported as degraded. Library-only
callers without either an explicit runtime snapshot or that callback retain the
bounded source-health fallback with empty criteria/next-actions. Those fallback
fields do not prove that no work or acceptance criteria remain.

## Optional workflows

| Capability | Use it when | Keep the boundary |
|---|---|---|
| Approved-goal autopilot | The owner has approved a bounded multi-step goal | Use the approved Plan and existing runner with separate publication decisions |
| Problem campaigns | Several candidate solutions must be compared using an explicit verifier | Candidate groups and evaluation rounds are not prerequisites for ordinary coding |
| Execution graphs | A real workflow needs explicit branches or a retained graph run | Avoid another scheduler for a linear task |
| Research contracts | Baselines, seeds, comparable metrics or dataset provenance matter | Reuse the run ledger; do not require study registration for ordinary tasks |
| SSH and Slurm | Work must run on a named remote resource | Retain once-only submission, unknown outcomes and explicit reconciliation |
| Fleet views | The owner needs a bounded view across existing jobs | Read and reconcile existing records; do not become a cluster scheduler |
| Campaign usage budgets | Unattended work needs a soft token/spend admission bound | Unknown use is a liability; this is not a provider-side hard spending cap |
| Apptainer CPU backend | A local CPU job uses an explicit existing SIF on a compatible Linux host | Require the host/session capabilities; GPU, Slurm integration and immutable image pinning are separate work |
| Resumable SSH collection | Finalized single-file results need transfer recovery | Require exact size and SHA-256; account for chunk round trips and retained cache space |
| Recipe execution | An existing explicit recipe needs bounded steps, resume or companions | Reuse its current runner; do not make a recipe or another scheduler mandatory for ordinary tasks |
| Codex inference through Pi/Claude | A recurring workflow needs that UI with Codex inference | Keep the bridge experimental and separate from native provider support |

The Apptainer and collection designs originated in
[#242](https://github.com/eightmm/oh-my-setting/pull/242) and
[#243](https://github.com/eightmm/oh-my-setting/pull/243). Native consumers now exist:
[RuntimeServices](../crates/oms/src/services_runtime.rs) connects explicit
Apptainer readiness/execution, and the [SSH adapter](../crates/oms-runtime/src/ssh_adapter.rs)
connects `collect --resume` to its bounded reader. The generic `remote` and
`isolated` backend profiles still report unavailable; a separate SSH adapter
does not complete those profiles. [Recipe execution](../crates/oms-command-state/src/recipe.rs)
also has a native runner and companion path. These source/fixture boundaries
do not establish real host containment, account access or transfer speed, and
optional invocation does not make them default installation requirements.

Research budget fields describe different evidence. Run reservations participate
in admission, but the [experiment producer](../crates/oms-runtime/src/experiment.rs)
can exclude stale dead-owner reservations and release an execution that failed
without a run record. This is not a permanent count of physical consumption or
the campaign's unknown-spend liability policy. GPU-hour projections depend on
reported usage. `final_evals.used`
is unknown where the current producer does not count final-split evaluations;
it must not be presented as an enforced evaluation budget.

## Provider support

Keep existing transports compatible. A registered CLI recipe is not proof of
interactive launch, resume, steering, usage accounting or live compatibility.
Use `oms doctor --providers --check` to verify the source/test references in the
capability table, and inspect each cell's limits. Reference validation does not
execute those providers or establish account entitlement.

New built-in transports need a named recurring workflow, a maintained owner,
explicit capability limits and a native fixture that exercises the claimed
behavior. Prefer the existing explicit custom-adapter boundary for experiments.
Do not remove a transport merely because repository-wide usage data is absent.

Automatic advice supports up to sixteen approved routes. Each pins an exact
model and optionally an effort. Codex, Claude and Pi use `:account=default`
unless the grant pins a registered account. Pi requires an exact backend/model
and explicit API billing consent. Antigravity has no account selector.
An unpinned [automatic call](../crates/oms-command-peer/src/auto_consult/background.rs)
excludes the known caller and ranks eligible targets by discovery, cooldown and
recorded seat health. A follow-up stays with the earlier target. Actual model
availability, quota and effort support still depend on the provider and account.
Role and tier presets remain available for explicitly routed jobs.

Fresh native Codex and Claude launches normally inherit CLI model and effort
settings. Named accounts and the Pi gateway retain launch admission checks.
`--model` and `--reasoning-effort` are separate launch options. Neither option
grants additional permissions or establishes that a remote model was used.

[Main switching](TERMINAL-PANEL.md#swap-the-main) requires verified session and
process custody. Managed Codex supports an idle-composer switch. On Linux an
eligible Claude session supports assisted exit from the Board with readable
process metadata. AGY, Pi and unsupported Claude hosts use a manual handoff.
A quota reading cannot authorize a switch.

## Durable observations and budgets

Feedback observation is optional evidence attached to ordinary CI/comment views.
Its failure must be visible without discarding a valid ordinary view. Consumers
that require fresh, durable feedback still refuse unavailable evidence.

Usage receipts differ: a durable pending receipt identifies each physical call
before invocation. It prevents failed/retried calls disappearing from budget
liabilities. Retain fail-closed accounting until any optional accounting policy
also defines how every budget producer marks required accounting and exposes
unknown receipts. Never replace unavailable usage with zero.

The current usage ledger rewrites its full bounded history. Removing duplicate
validation does not solve that storage growth. Measure retained bytes and update
cost before designing compaction or another storage engine; retain historical
spend, corrections and unresolved calls under any future retention policy.

## Deferred expansion

Bounded external-feedback repair from
[#239](https://github.com/eightmm/oh-my-setting/pull/239) already has an
[opt-in native consumer](../crates/oms-command-autonomy/README.md#opt-in-repair-from-external-feedback).
Its window is an explicitly reviewed task with `--land --auto-repair`, exact
head/event/scope binding, a live review lease and one unused repair attempt.
Observation alone starts no repair. Same-PR failure signatures can block a
later task as well. Broader automatic adoption remains deferred until recurring
eligible cases and saved review work are established; do not weaken duplicate-send
or ownership guards to manufacture usefulness.

The research designs in [#244](https://github.com/eightmm/oh-my-setting/pull/244)
are separate proposals, not a bundled implementation commitment:

| Proposed slice | Evidence needed before implementation |
|---|---|
| Duplex transport and ACP adapter | First scope exists as opt-in `OMS_PROVIDER_ACP=antigravity` read calls; widening (write, resume, model selection, other agents) needs a named workflow the current scope cannot serve |
| Live event observation | A reproducible failure that final output or retained transcript replay cannot diagnose in time |
| Next-dispatch hold policy | A useful observer signal plus explicit owner policy, with no new stop or approval authority |
| Per-call context attribution | A concrete context decision that existing manifests and usage receipts cannot answer |
| Paired task evaluation | A defined same-task comparison, verifier and cost/quality question |

Use existing local evidence before adding telemetry, daemons, stores or paid
benchmark runs. Review each slice independently. Byte reduction is not measured
quality improvement, and static compatibility is not live verification.

## Consolidation decisions

Use the existing authority and lifecycle records for each workflow. Add a
subsystem only where an existing workflow cannot meet a specific need.

| Expansion excluded from the default plan | Sufficient existing path or condition |
|---|---|
| Mandatory role hierarchy or per-task route selection | Native work can proceed directly. Use explicit peer or managed job paths when their isolation or evidence is useful. |
| New authoritative task/approval store, universal router or provider-specific scheduler | Existing Plan/Room/admission owners and caller-specific adapters |
| Reimplement TeamSpec, route snapshots, context compiler, work inspector or duplex supervision | Reuse current producers; implement only the missing consumer or verified semantic correction |
| Maintain a fixed vendor model ranking in every document | One current catalog with explicit selection; frozen model tables are historical evaluation inputs |
| Require every CLI verb to become an MCP tool | Expose a named workflow with bounded schema, permissions and response limits |
| New vector/graph service, LSP dependency or multilingual benchmark before every retrieval fix | Local adversarial acceptance first; measured retrieval need admits GR-12/13 and broader evaluation |
| Bundle/resume/cache deletion, web/mobile controls or all provider-native adapters as MVP prerequisites | Use an existing concrete workflow and its activation conditions; retain optional implementations |
| A generic operation SLA, hard cooldown or automatic model escalation inferred from existing timeout/ranking fields | Separate opt-in policy with a named caller; preserve current per-call and ranking semantics |

The previously reported native preparation before affected planning is corrected
in [check.sh](../scripts/check.sh): plan printing and stage listing do not acquire
a maintenance lease or prepare a native payload, and the ordinary docs-only
path runs reference checks without Cargo. The
[existing planning fixture](../tests/source-distribution-smoke.sh) covers these
boundaries, including direct noncritical crate READMEs. Execution still registers
maintenance protection, and mixed, critical or unknown changes retain broader
coverage. VW-01/03/04 own any remaining classifier or measured verification-cost
work. Source and fixture presence do not establish the result of a hosted CI run;
this review does not rerun runtime checks or add a CI/benchmark subsystem.

## Native assignment return contracts

The optional Codex bound-task path shares a checked
[assignment/return contract](../crates/oms-panel-core/src/native_contract.rs)
between the sender, existing native result capture and Results projection. New
assignments require explicit scope and a parent verifier, freeze exact
Plan/task/lease/epoch/Main/Room/attempt/checkout/base identity, and preserve
registered requirement IDs. A declared role defaults to `worker` and grants no
capabilities. Task ID/title is only the fallback when registered IDs are absent;
inventory coverage does not prove all user prose or task semantics are satisfied.

The [existing capture owner](../crates/oms-panel-core/src/native_results.rs) retains
the typed source plus every referenced patch/verification snapshot. Strict bounded
parsing, decoded outbound checks and directional scope validation precede capture.
Legacy prose reports remain advisory. Same-byte replay is idempotent; a changed
typed report requires the exact previous retained-result digest at the CLI and
manifest boundary, with a separate source revision chain. No report command is run
and no claimed check establishes verification, acceptance or cleanup.

[Main reconciliation](../crates/oms-command-panel/src/native_result.rs) records
`request-revision`, `blocked` or `reviewed` against an exact retained result.
Continuation creates an immutable next round under the same claim/attempt. A
reviewed candidate may enter canonical Plan review, then uses the existing external
patch admission/landing and genuine completion receipts. Canonical done/cancelled
tasks permit administrative assignment/Room retirement without closing the Lead
session or claiming child cleanup.

[Results](../crates/oms-panel-core/src/results.rs) supplies source/manifest templates,
input paths and structured next actions in task, participant and list views, with at
most 20 bounded typed metadata reads. Unimported input presence is advisory; the
existing [tick wake](../crates/oms-panel-core/src/tick.rs) only notifies an eligible
idle Main. Main still chooses import, reconciliation and continuation; approved
goal-drive/autopilot remains the existing bounded automatic executor. Result capture grants no new execution or completion authority.
Claude and AGY canonical tasks use the managed panel route backed by `plan-run`.
Standalone canonical work uses `plan-run` directly. The
[Plan execution guide](TERMINAL-PANEL.md#shared-plan-task-transitions) explains
how to select a ready task and inspect its result.
Explicit unbound conversations receive no canonical task credit. The practical
[two-layer return workflow](TERMINAL-PANEL.md#retain-a-bound-native-report) documents
the public result digest separately from the source digest and remaining limits.

## Native Main succession

[Explicit adoption](../crates/oms-command-panel/src/native_succession.rs) connects a
canonical Main swap to an existing typed native assignment. A bounded
[immutable custody chain](../crates/oms-panel-core/src/native_succession.rs) retains
the original Plan claimant/lease, assignment attempt, packet/report digests, round
and account identity. The producer proves the ordered canonical swap target and
outgoing wrapper/native process absence, then freshly validates successor Main
and the existing ordinary Codex Lead/account/checkout. Same-Room membership alone
does not grant authority. The old Main cannot continue mutating the assignment.

Results provides an exact `--native-adopt` action before import, reconciliation,
revision or continuation by the successor. Same-byte replay is idempotent and a
new round carries the checked custody digest without rewriting its predecessor.
Stable Room participant and Main lifecycle attempt are frozen separately for new
assignments, so the successor can claim a new task after retiring the previous one.
Canonical done/cancelled work permits retirement-only adoption after checkout
advance; it supplies no permission to reopen execution or prove child cleanup.
Adoption adds no claim, input submission, budget reset or acceptance authority.
The existing tick reminder follows the checked successor with fresh process and
session proof. Wake deduplication includes the current Main attempt as well as the
original assignment and input/result digest; daily quota and result identity
are preserved. Retirement-only custody emits administrative guidance only.
