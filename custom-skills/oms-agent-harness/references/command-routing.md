# Command Routing

Choose the narrowest front door.

`oms list` exposes daily work, collaboration, delivery and maintenance.
`oms list --all` includes optional workflows and lower-level tools. Start with
SKILL.md's six work families; choose optional automation only for an explicitly
authorized goal that needs it.

## Orient and resume

| Need | Use | Boundary |
|---|---|---|
| Ranked attention and one next command | `oms inbox --repo .` | When injected state is insufficient; only `--fix-safe` repairs. |
| Missing prior decisions/blockers | Relevant `oms journal show --blockers` or `--today` | Historical observations; current attention comes from `inbox`. |
| Effective goal, next action, or completion evidence | `oms runtime envelope show`, `next`, or `evidence show` | Typed projection; never mutation authority. |
| Full underlying dashboard | `oms state --repo .` | Drill down for source detail. |
| State consistency verdict | `oms state verify --repo .` | Diagnosis only; never repairs state. |

## Diagnose and preserve

| Need | Use | Boundary |
|---|---|---|
| Installation summary | `oms status` | Link identity, tools, update state, and active tasks. |
| Aggregate installation health | `oms doctor` | Managed files, tools, skills, manifests, and provider surfaces. |
| Narrow domain health | `oms project doctor`, `oms models doctor`, or `oms skill-forge doctor` | Diagnose only that project, model-routing, or skill surface. |
| Restorable tracked Git edits | `oms checkpoint` | Same-HEAD tracked snapshot; restore is dry-run unless applied. |
| Private machine or cluster context | `oms snapshot` | Local agent facts, not a Git restore point. |

Start with `inbox`; drill into sources as needed. `doctor` includes model/skill
checks; run narrow diagnostics for more evidence. Installation health and
project integrity remain distinct.

## Ask, review, and delegate

| Need | Use | Do not substitute |
|---|---|---|
| One independent peer | `oms consult`; optionally `--to PROVIDER` | `agent-call` is the lower-level primitive. |
| Several independent positions or a bounded debate | `oms peer-ask` | A repeated consult is not a symmetric council. |
| Findings on an existing diff | `oms peer-review --gate` | `peer-ask --diff` does not provide the same typed review and mechanical gate. |
| High-risk decision, repeated failure, or release go/no-go | `oms advise` | Do not spend an advisor on routine completion. |
| One bounded implementation | `oms peer-delegate --to PROVIDER` | Write workers return a patch, with no commit/push authority. |
| Inside an OMS panel | `oms panel --dispatch` (worker, advisor or reviewer); mail: `oms room updates/send/ack/scope` | Read: `--prompt`/`--brief-file` (reviewer-only `--verify`, required); write adds `--verify --scope`. |
| Existing-agent questions/changes | `oms thread append`, `updates`, `ack` on a scoped live thread | Messages neither spawn providers nor grant authority; see state-memory.md. |
| Isolated clean-HEAD audit with a worker role | `oms peer-delegate --to PROVIDER --read-only` | Report only, never a patch. |

`agent-call` is read-only, not an extra council seat. Select read/write
authority explicitly; `agent-run` was removed. Peer outputs share the artifact
reader; review remains typed.

## Plan and autonomy depth

| Scope already authorized | Use |
|---|---|
| One independent bounded task | `oms peer-delegate` |
| Exactly one ready task in an existing plan | `oms plan-run --to PROVIDER --next` |
| Reviewed task whose stored patch should continue to landing | `oms plan-run --to PROVIDER --id TASK --land` |
| Repeated tasks in an already reviewed plan | `oms goal-drive` |
| Find work from evidence | `oms plan-from-spec --discover`; review tasks and candidate report, then apply with `--expected-proposal-sha256`. Campaign: `oms autopilot propose --discover`. In GitHub project mode pass `--issue REF`. |
| Confirmed `PROJECT.md` through reviewed proposal and bounded drive | `oms autopilot` |

`autopilot -> goal-drive -> plan-run` is an execution hierarchy, not parallel
loops. `agent-plan` owns tasks/leases. Start the required layer; retain
its stop/publication boundary and reviewed task contract.

`agent-task` holds the current resume note: goal, decisions and next step.
It does not replace `agent-plan` execution tasks, claims or review state.
Problem campaigns add candidate groups and evaluation rounds; use them only
when the goal requires comparing several candidate solutions.

Use Execution Graph only for explicit branching or an existing graph run,
not ordinary tasks. GPU/Slurm/experiments stay project-specific.

## Land and maintain

| Need | Use | Boundary |
|---|---|---|
| Gate/PR/CI/merge/update | `oms land` in the background; non-panel sessions receive a relay notice on their next prompt for every outcome, including failure; Panel Main and resumed sessions run `oms land status` once | Committed worktree; GitHub PR by default, merge only with `--merge`; detached job, external receipt; not `patch-land`. |
| Schedule adopted-repo maintenance | `oms tick register`, then `oms tick install` | Hourly sweep; GC requires `OMS_TICK_GC=1`. |

Tick and auto-update share scheduler selection, not timers or ownership.
`cleanup` removes legacy links; `gc` retires repo state; `uninstall` restores
installation ownership. Never widen one deletion scope to another.

## Admit or mutate

- Use `oms patch-admit` for a read-only admission verdict.
- `oms patch-land` admits before mutation and records landing lineage.
- Run both only when a separate preview was actually needed; never replace
  `patch-land` with a manual `git apply`.

## Preserve the right kind of continuity

| Information | Use |
|---|---|
| Current short-lived task handoff | `oms agent-task` |
| Derived prior-session activity | `oms journal` |
| Curated stable facts and recurring pitfalls | `oms agent-memory` |
| Multi-provider question history | `oms thread` through `consult` or peer commands |
| Same-machine provider-session continuation | `oms session-handoff` |
| Sanitized cross-machine project continuity | `oms runtime capsule` |

Stores have distinct retention, provenance, and sensitive-content contracts;
do not merge them or treat one as another's authority.

## Typed runtime and compatibility surfaces

Prefer `oms runtime profile`, `backend`, and `experiment`. `install-profile`
shares the profile engine; `runtime backend` owns preflight and runs. Do not
repeat probes.
`runtime experiment launch` pre-registers one command through run-ledger;
`register/run/summarize` handle comparable multi-arm studies.
Experiment-board owns intent/claims, run-ledger records execution, and runtime
experiment links study evidence. Link IDs; keep stores separate.
