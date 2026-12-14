# oms-command-autonomy

Opt-in commands for `intent`, `plan-from-spec`,
`plan-run`, `autopilot`, `goal-drive`, and the write-free `install-plan` helper.
This Rust 2024 crate has a Rust 1.99.1 floor. Root dispatcher integration
is outside this crate's write scope.

The library does not invoke a shell/Python implementation of an OMS command.
Acceptance and campaign verifier commands explicitly supplied by a contract
remain executable shell programs, run through native bounded supervision.

## Entry points and host wiring

`owns(tool: &str, args: &[OsString]) -> bool` classifies all six command families,
including malformed arguments and help, without filesystem access.

`run(tool, args, cwd, interrupted) -> (i32, Vec<u8>, Vec<u8>)` supplies the local
read-only projections and native supervisor adapter. Provider-dependent work
refuses when its required service is unavailable.

`run_with_services(tool, args, cwd, interrupted, services)` is the host adapter.
Arguments exclude the public verb. File arguments resolve against `cwd`;
source-file intake resolves against the selected repository. `Services` extends
[`oms-command-plan::Services`](../oms-command-plan/src/services.rs), retaining
that producer's approval, lifecycle, room, publication and acceptance interfaces.

| Hook | Required host behavior |
| --- | --- |
| `work_repository`, `state_repository` | Resolve physical execution and canonical state roots, including managed scratch checkouts. |
| `resolve_route` | Return the native registry's exact `ModelRoute` without a provider call. Its class, primary/fallback and effort fields bind unchanged-failure identity. |
| `invoke` | Dispatch the requested native OMS command and preserve exit/stdout/stderr. Honor the invocation's cwd, environment, wall and output bounds. Never fall back to a script backend. |
| `validate_context_pack` | Validate the typed graph orientation pack before any task claim. An optional reviewed Lead excerpt is bounded and tied to one physical project, Room and frozen Plan task. The pack grants no scope. |
| `provider_names` | Return canonical transport names for campaign manifest validation. Local defaults cover Codex, Claude and Antigravity. |
| `read_issue` | One bounded GitHub GET, without linked-content traversal. The local implementation uses `gh api` with a 20-second, 512-KiB bound. |
| `repair_feedback`, `revalidate_repair_feedback` | Native landing feedback observations and fresh exact-PR/head/run-attempt or comment-revision checks. Defaults refuse; evidence never grants task, provider or publication authority. |
| `discovery_section` | Supply native metrics, review and CI projections. Missing sections carry explicit incomplete coverage. |
| `classify_autonomy_failure` | Preserve the existing native failure code and recovery label. A retryable label never authorizes a retry. |
| `external_observation` | Observe one exact CI, SSH, Slurm or experiment identity through its owning producer. Read-only status uses retained state; wait admission and resume refresh bounded native observations without submission. |
| `experience_context` | Return bounded journal facts and eligible memory after current source/head/spec checks. Planning consumes them as advisory observations only. |
| `observe_journal` | Forward durable goal/autopilot observations to the existing native Work Journal producer; observation failures do not replace canonical outcomes. |
| inherited plan services | Supply native approval records, producer locks/projections, acceptance execution, controller identity, and publication products where those plan operations require them. |

`services::invoke_binary` supports a host-supplied native binary prefix, usually
the current `oms` executable. It passes argv without a shell, propagates
interruptions, and enforces byte/deadline bounds. Its private whole-tree reactor
requires exclusive Linux child ownership. A multithreaded host, an existing
supervisor owner, or a macOS host must inject its supported native execution
service rather than silently degrading containment. `LocalServices::new` borrows
the caller's interruption flag.

The invocation producer supplies canonical state, goal run/cycle and autopilot
owner labels as child environment entries. Role timeouts also reach provider
commands through their existing timeout environment interface. Services are
trusted host integrations; no CLI argument selects an alternate backend.

## Modules and authority

| Module | Responsibility |
| --- | --- |
| `cli`, `lib` | Strict option parsing, public family routing, buffered output and exit codes. |
| `value`, `storage` | Duplicate-key refusal, native canonical JSON/digests, descriptor-relative reads, CAS writes, locks and durable JSONL through existing crates. |
| `contract` | Shared adoption/planning acceptance parser, required verifier inputs, scope defaults, stable criteria, section budgets and Roadmap milestones. |
| `intent` | Pinned file/issue source intake; draft/show/adopt/amend; candidate snapshots, pre-passing-check refusal, predecessor archives and amendment recovery. |
| `planning` | Provider/council decomposition, proposal validation, scope/dependency checks, and native atomic proposal apply. |
| `discovery` | Bounded evidence packets and candidate filtering. Speculative, duplicate, rejected-hypothesis and unresolved findings cannot become tasks. Current tracked source citations are checked without executing target code. |
| `selectors`, `verify` | Static suite selectors, verifier-base preconditions, existing native floor lint, acceptance reuse identity and receipt freshness. |
| `runner` | One task, reviewed assignment, exact lease, failure-ledger preflight, isolated delegation, explicit patch landing and one durable same-lease repair. |
| `parallel` | Bounded non-overlapping worker slots; goal windows retain review scopes/resources until serial integration and share the goal's lifetime attempt reservations. |
| `goal` | Fresh acceptance, vacuity/stall checks, lifetime cycle reservations, serial landing and exact-tree Git publication with restartable commit intents. |
| `receipt` | Schema-1 frozen autopilot receipts, exact proposal approval, parked/exhausted refusal, reentry/shadow evidence, one durable remainder reservation, semantic review and optional Draft PR producer calls. |
| `adaptive` | Checked next actions, retained review sources, meaningful criterion/result progress across restarts, explicit external-result consumption and authorized milestone observation. No alternate Plan or acceptance authority. |
| `campaign` | Digest-bound campaign manifests, locked lifetime reservations/settlements, bounded candidate artifacts, isolated verification, consolidation and double-verified handoff evidence. Execution is serial within the declared concurrency ceilings. |
| `campaign_usage` | Optional soft token/cost admission against canonical provider receipts, historical settlement and retained unknown liabilities. |
| `advisory`, `handoff`, `conflicts` | Lifecycle overlays, stall/repair projections, baseline and allocation arithmetic, mechanical handoffs, pickup markers and read-only pairwise conflict previews. These observations grant no authority. |
| `install` | Preview calls to the owning native installation producers; unavailable previews print `not-previewed`. No install or provider-registration command is run. |

Completion, approval, cancellation, proposal SHA/CAS enforcement, acceptance
receipts and retirement remain owned by `oms-command-plan::Plan::execute`.
The crate reexports native completion/decision/retirement APIs, task packet and
consumer APIs, task verification observations/fingerprints, and work-inspection
projections instead of creating alternate authorities for those records.

Exact-tree commits from `goal-drive` and `autopilot` require repository-local
identity configured with `git config --local user.name ...` and
`git config --local user.email ...`. The native Plan Git environment ignores
global/system configuration and inherited Git identity overrides.

## Bounded goal execution

A native session can work and consult peers without invoking these commands.
A fresh local `autopilot` run uses the worker provider for planning unless
`--planner` is set. An explicit planner model or fallback without a provider
and a mixed policy keep the existing Claude default. Review defaults to
`off` for ordinary local runs. Explicit reviewer selection or milestones
retain advisory review. Choose `--review-mode shadow` to request it directly.
Unattended and Draft PR runs retain their gate defaults. Reviewed scope,
acceptance checks and existing frozen run contracts are unchanged.

`goal-drive` and `autopilot` accept `--max-writers 1..16`, defaulting to 1.
Autopilot freezes it in the run contract; legacy receipts without the field stay
serial. Independent workers may execute together, but reviewed outputs keep
their scope/resource occupancy until the goal serially admits and commits them
against the current integration HEAD. A failed worker stops new claims while
preserving healthy results and unresolved leases.

Each task attempt reserves one lifetime cycle before its worker call, including
parallel calls; interrupted reservations remain spent. Standalone `--run-id`
binds the Plan, immutable task contracts, acceptance, work ref, route and limits
across restarts. Acceptance passing cannot close a goal with pending canonical
tasks. Draining an existing review does not spend another worker attempt.
See the [project acceptance matrix](../../docs/AUTONOMOUS-PROJECT-ENGINE.md) for
fixture evidence and live-provider boundaries.

An explicit PROJECT.md `Acceptance reuse: same-run` declaration enables only the
immediate post-drive optimization. After validating the successful canonical
terminal, `receipt` passes that exact value to `Plan::accept_after_drive` in the
same process. Plan rechecks the latest acceptance and terminal, run/cycle/owner
and unchanged inputs against its fresh clock, and requires no pending canonical
tasks. The native host
supplies the actual executing controller identity; a CLI run label or retained
receipt alone cannot recreate the boundary. Review verifiers, post-review
acceptance, retirement and publication stay fresh. Reuse preserves and prints
the original source receipt, while unavailable context or stale proof falls back
to normal supervised acceptance. The project declaration requires stable external
tools/configuration as well as snapshot-pure inputs; environment hashing does
not prove the stability of external state.

## Discussion before decomposition

`plan-from-spec --collaboration auto` defaults to the existing
Codex/Claude/Antigravity council with one rebuttal round. An explicit
`--council-providers claude,codex --council-rounds 0` selects required seats and
zero through three rebuttals; zero requests initial judgments and synthesis.
Providers must be unique native-output transports from Codex, Claude and
Antigravity. Unavailable seats fail instead of being removed. Autopilot accepts
the same options and freezes their schema-1 `council` composition in its run
contract for continuation and remainder planning. Omitted legacy compositions
retain all three seats and one rebuttal. Panel composition is independent.

The caller explicitly requests synthesis on the planner's resolved advisor route. The synthesis and
decomposition share the exact requested model and effort; those settings do not
override the other council seats. Defaults and explicit model names go through
the existing registry and transport checks, without an extra GPT-generation
allowlist. Autopilot retains one implementation transport and a different gated
review provider. The mode remains explicit; omission selects `off`.

The additive `peer-ask --synthesis-json` protocol binds the exact question, run,
complete provider/round matrix, requested synthesis route, native artifact bytes
and output byte ranges. Missing, refused, incomplete or malformed observations
stop before decomposition. Section lint preserves alternatives, evidence,
counterargument, verification, deltas and disagreements for parent review; it
does not prove correctness, consensus or actual served-model independence.

Every decomposition call uses additive `agent-call --output-json`, backed by the
same native output validator and a fresh artifact directory. Only the validated
stdout byte range reaches the task JSON parser. Task-shaped JSON in the prompt,
contract or diagnostics cannot become the proposed work; incomplete, refused,
timed-out and nonzero calls stop first. Decomposition requires a transport with
native terminal evidence. Codex, Claude and Antigravity currently support this
contract. Ordinary peer text output remains available.

The native decision catalog retains a digest-addressed discussion manifest.
The resulting proposal's optional `discussion` reference binds that manifest to
its spec, prior plan, base and allowed envelope. Generation revalidates every
source after decomposition; direct Plan apply, exact replay and autopilot resume
also validate retained bytes without another provider call. Applied tasks retain
the same reference. The proposal also retains the versioned `council` selection;
admission requires its exact required seats and rounds, and resume compares it
with the frozen run. Auto apply/resume require discussion, while legacy proposals without
the field remain usable outside auto mode. Reviewed proposal SHA/CAS and fresh
acceptance remain separate authority boundaries; discussion never applies tasks
or starts an unbounded next cycle.

## Evidence-driven continuation

The normal `autopilot` entry enables checked continuation; there is no additional
`--adaptive` mode. The active Main uses `autopilot status`, reads `next_action`,
and follows its exact argv. On a park, `autopilot decide
--expected-decision-sha256 SHA --action inspect` returns existing discovery and
preserved evidence. `--action propose-revision` may create one bounded `r1-`
proposal when the observed evidence and original budget permit it. The Main
reviews the exact proposal and supplies its SHA to `autopilot run`, using the
existing native Plan transaction. This is Parent agent review within the user's
authority; it does not ask the user to approve every cycle.

Configured native provider fallback remains bounded. An incomplete or unknown
retained review stays an inspection hold; this controller does not add a new
automatic reviewer resend policy. A known-ended worker may resume only under
the frozen `retry-known` choice, unchanged task/lease lineage, native retryable
failure and complete physical cleanup evidence. The resumed worker consumes
another original cycle; late or unknown accounting never refunds earlier cost.

Decision tokens bind receipt bytes, owner, Plan bytes, current head/tree, frozen
spec, review sources and current external observations. Changing any bound
source requires a new status observation. Review runs use unique directories;
their whole-change scope, verifier receipt, verdict, accepted source quotations
and artifact hashes are checked. A mechanical test failure, provider timeout,
incomplete review or changed source is not a verified semantic finding. A valid
blocking finding can inform a corrective proposal but cannot apply it, accept a
task, or change the frozen scope/verifier/provider. A corrective tranche must
actually finish its canonical tasks even if the old acceptance already passes.
The next review and final acceptance are fresh.

Progress is persisted in existing `progress.jsonl`. Exact output identities stay
separate from narrow timestamp/temporary-path normalization. New verified
criteria, canonical completion of related tasks and a newly validated experiment
cell may advance progress. Reissued receipt IDs, unrelated Git changes, task
cancellations and repeated results do not. A newly admitted correction receives
one attempt under its proposal identity without erasing earlier stalls. Cycle
and sole-remainder reservations survive restarts. A crash between reservation
and receipt CAS recovers that exact intent; a dispatched planner with an unknown
outcome is never automatically sent again.

`--milestones ID,ID` freezes an ordered subset of the existing PROJECT Roadmap at
initial proposal. Each selected milestone requires actual criterion evidence and
canonical completion of its tasks. Its checks can establish the subset while
the global goal acceptance still fails. The next milestone goes through a new
exact proposal review under the same owner, scope, provider and lifetime cycle
budget. No new goal is synthesized. The last milestone still needs global
acceptance, criterion coverage and the configured final review.

External waiting is explicit: `decide --action wait --wait-binding FILE
--expected-wait-sha256 SHA` binds one canonical identity; `--action resume`
consumes a newly confirmed exact terminal result. Both use the decision digest.
Pending/running observations grant no launch or completion authority. A terminal
CI result does not accept the goal. A negative experiment result can be useful
diagnostic evidence. Its native `experiment.next_action` can request a missing
registered cell or a separately reviewed hypothesis through the same bounded
planning path, without guessing another arm's command or changing preregistration.
An explicit `decide --action stop` retains evidence and spent budgets; a later
terminal result cannot restart it.

The current Main, handoff and runtime projections expose these continuations.
The existing opt-in tick applies its idle, live-child and daily-cap gates; it does
not create another scheduler. A wake launch carries an exact owner/input-receipt
tuple and durable CLI started/finished observations. Those observations prove
entry/exit only, never provider delivery or task acceptance. Prior journal and
memory facts are advisory inputs to actual initial/remainder planning; stale or
unavailable experience contributes no authority.

## Campaign usage admission

Campaigns may add `usage` inside the existing immutable manifest `budget`:

```json
{
  "max_tokens": 100000,
  "max_cost_microusd": 5000000,
  "per_call": { "tokens": 20000, "cost_microusd": 1000000 }
}
```

At least one total cap is required; each enabled cap requires its matching
positive per-call reservation no larger than the total. Omitting `usage`
preserves the existing lifetime call-count, concurrency and deadline behavior.
These are soft admission limits. They do not enforce a provider hard spending
cap or predict prices, and an admitted call can exceed its reservation.

The campaign ledger lock spans usage projection, admission and reservation.
Provider calls carry the reservation as `OMS_OPERATION_ID` and the campaign
digest as `OMS_GOAL_ID`. Each admission counts settled usage from all previous
attempts, active reservations and unresolved liabilities. Each unknown
physical call in an account retry or fallback retains its own reservation;
measured spend above a reservation is also retained. Once every call supplies
final measured evidence, its exact reported amount replaces the reservation.
A timeout, crash, abandoned controller or unpriced/subscription cost never
refunds a liability. Only a pre-invocation refusal with no calls proves no
provider spend. Later canonical receipt revisions are reconciled on the next
admission or status read; conflicting cumulative observations block admission.
The same projection includes physical intents whose usage receipt was never
acknowledged. They retain their per-call liability after settlement or refusal
and appear separately as `intent_only_calls`; matching receipts are counted once.
Status/file observations confer no launch authority or canonical owner-generation
proof.

Canonical campaign invocations also carry the full saved manifest digest as
`OMS_CAMPAIGN_MANIFEST_SHA256`. Each physical account retry and model fallback
revalidates that exact manifest, active reservation, provider and deadline under
the existing campaign events lock. The shared dispatch writer checks the complete
usage after-projection before publishing its next intent. Logical reservation,
policy parsing and operation-state projection reuse the same saved-ledger
validator. A present binding with missing or invalid referenced state refuses
continuation. Historical
calls without this binding remain included in accounting. The digest is an
observed soft-budget locator; strict team owner generations, account/domain
capacity and native descendant bounds require separate evidence.

`goal-drive --campaign FILE --status` includes `spent.usage`, with measured
amounts and report coverage, historical settled amounts, active and unresolved
reservations, admission commitments and provider estimate counts. Missing
measured cost is `null`. Client-reported costs may be estimates and are not
authoritative billing. The existing provider hard-budget refusal remains
unchanged.

The saved campaign deadline also bounds candidate scratch creation and every
verifier, including the final fresh check. The smaller configured wall and
remaining lifetime applies; expiry cannot yield a solved handoff. Bounded
scratch cleanup remains allowed after expiry. Ordinary autopilot cycle limits
do not implement a total token/cost hard cap.

## Durable effects and interruption

Contract, plan and orchestration mutations require the native parent guard.
Advisory handoff pickup records confer no authority. Records and source paths are
read without following symlinks; existing ownership and permission checks remain
in the shared stores. Proposal apply requires the exact lowercase SHA-256 before
any apply, followed by the plan producer's locked digest/CAS check.

| Written paths or objects | Concurrent call and interruption behavior |
| --- | --- |
| `.oms/intents/*.md`, provenance and amendment bindings | Unique immutable publication prevents clobbering. A stop between paired files can leave an orphan candidate/binding; it grants no adoption or execution authority. |
| `PROJECT.md`, intent archives, publication intents, `amendments.jsonl` | Receipt/intake locks and exact predecessor bytes fence publication. Archive and publication intent precede replacement. A stop after replacement can be reconciled from the exact publication intent without repeating acceptance or losing the predecessor. A partial ledger append refuses mutation until reconciled. |
| Proposal, discovery and candidate-report files | Unique immutable artifacts are published only after validation. Generated proposals never apply themselves; missing review authority refuses. |
| `.oms/plan/tasks.json` and native plan records | The native plan producer owns locks, CAS and replay. A failed worker cleanup releases only this call's exact active lease. Review/repair evidence and another claimant's lease are preserved. |
| `progress.jsonl`, frozen commit patches, Git objects/ref/index | Attempts are recorded before calls. Frozen patches precede commit intents. A standard exclusive `index.lock` fences immutable-tree publication through expected-old ref CAS and exact index synchronization. A stop after ref publication retains an open intent for parent/tree reconciliation. A hard kill can leave Git's lock: it is never stolen automatically. Unreferenced objects and orphan immutable patches confer no publication authority. |
| `autopilot-run.json`, archives, abandonment/approval/reentry/shadow/replan records | A foreground controller lock serializes native controllers, with exact receipt-byte CAS. Frozen fields cannot change. Archive/retirement evidence precedes removal. Parked receipts cannot silently resume; cycle and sole-remainder reservations survive restart. Reentry uses native dead-owner lease recovery. |
| `.oms/plan/adaptive/*.json` and existing progress rows | Immutable evidence binds checked Parent decisions, corrective/milestone intents and consumed external results. Exact reservation prefixes replay without refund; unknown dispatched calls do not resend. Explicit stop remains absorbing for automatic wake. |
| Campaign manifest, `events.jsonl`, artifacts and handoff | Manifest bytes bind the directory digest. A controller lock and ledger lock serialize mutations. Reservations remain spent after a kill; unsettled reservations become abandoned under the next controller, never refunded. Candidate/handoff publication is immutable. Solved/stopped ledgers do not restart. |
| Temporary indices, merge object directories and candidate checkouts | Private indices/merge objects are removed on ordinary exit. Hard-kill leftovers grant no ref/index authority. Managed candidate checkout creation/removal belongs to the injected native scratch producer and its ownership records. |
| `.oms/handoffs/consumed.jsonl` | Advisory pickup records use the shared durable writer under a file lock. Distinct sessions are counted by projection. No pickup hides a handoff or grants resume authority. |
| Work Journal | The existing producer owns its files, deduplication and locks. Observation failure does not undo a completed canonical operation. |
| `.oms/feedback/repairs.jsonl`, `repair-evidence/*.json` | A durable one-attempt claim and bounded untrusted packet precede Repair and dispatch. Event, plan/task, lease, route, head and failure signature bind the claim. Restart never refunds claims or resends an unknown acknowledgement. |

## Opt-in repair from external feedback

The landing observer automatically ingests PR/CI observations through the
existing `ci-status record|tick` entries. It starts no repair. The parent reads
`ci-status feedback --json`, includes exactly one whitespace-delimited
`feedback:<event_id>` token in an existing task's reviewed title, and retains
that task's allowed paths, forbidden paths and mechanical verifier. The title
is part of the native proposal and rendered task brief; external comment text
cannot add this selector or amend the task.

An already reviewed task can consume that event only when its parent invokes
`plan-run --to PROVIDER --id TASK --land --auto-repair`. The consumer checks
the current task digest, scope, live review lease, cancellation and one-repair
cap. It reads fresh GitHub PR head and source revision before claiming work,
again before the existing `plan repair` transition, and immediately before
`peer-delegate`. The delegate receives a bounded packet marked untrusted through
the existing review-artifact boundary, with no repair loop of its own. The
result returns through the existing `patch-land` admission front door. None of
these steps commits, pushes, merges, posts or resolves comments, or increases
publication authority.

Only exact-head comments within the reviewed scope and fresh CI regressions
qualify. CI requires complete exact-attempt job evidence and successful matching
jobs at the PR's current base SHA. Missing comparisons, mixed results, base
failures, cancellation, environment failures, moved heads and edited comments
stop. A repeated failed-check/step signature or spent plan-task cap also stops,
including after restart. A lost provider acknowledgement stays unknown and is
never automatically resent; ordinary native task/worker evidence must be
reconciled before further work. After an acknowledged repair whose admission
is held, its reviewed patch can still use the existing explicit admission path.

Completed tasks stay completed. Feedback on a completed/published PR requires a
separately reviewed task under current authority; the observer never reopens a
done task or creates a repair task from an external instruction.

## Static selectors and installation previews

Selector validation reads suite definitions as data. Inline
`# OPERATOR_SECTION_BEGIN` sections and `tests/operator/*.sh` section files
supply names, with underscores normalized to hyphens. Shell case names come
from `# BEGIN ` markers, removing sentence and parenthetical annotations.
Unknown sections and cases refuse, as do unsafe or non-UTF-8 shell case files.
Selector validation does not execute the target suite.

`install-plan --install` and `--update` retain the `STEP: STATUS: detail`
format. The `native-runtime` step reports readiness as `not-previewed`;
artifact availability belongs to the native installation producer. The preview
neither downloads an interpreter nor writes installation state.

## Verification

The integration suite covers ownership/help and parse errors for all six
families, interruption, native shell selectors, continuation digest binding,
install/update previews, native callback argv, contract parsing, proposal
JSON/digests, frozen receipt validation and budgets, and unavailable service
refusal. Run it with:

```text
cargo +1.99.1 test --manifest-path Cargo.toml -p oms-command-autonomy --test autonomy_contract --locked --offline
cargo +1.99.1 fmt --manifest-path Cargo.toml -p oms-command-autonomy -- --check
cargo +1.99.1 clippy --manifest-path Cargo.toml -p oms-command-autonomy --test autonomy_contract --locked --offline -- -D warnings
```

These commands run from the repository root. Cross-provider execution, native
macOS supervision and end-to-end host integration are not established by these
fixture tests. The owning host must inject native services before selecting
this family for live orchestration. In particular, `Services` extends the
plan producer's interfaces; the default unavailable callbacks grant no provider,
approval, publication, routing, context-validation or controller authority.
Local regression tests exercise decision/source drift, reservation interruption,
restart progress, duplicate evidence, negative experiment observations and the
real CLI boundaries. They do not establish paid-provider or HPC operational
effectiveness; no live provider, SSH, Slurm or GPU run is part of these gates.
