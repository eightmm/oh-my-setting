# Native runtime audit after #969

2026-12-15. Release comparison from `c06999f3e` to `8233ac5b9`. The separate cleanup is `7ccf91f38`. This is a targeted review of reachable consumers and their fixtures. It cannot establish that third-party scripts never use a public command. Paths below are relative to `crates/<crate>/src` unless qualified. See the [separate change proposals](RUNTIME-BOUNDARIES.md).

## Findings

| Area | Decision | Callers, consumers and limits |
|---|---|---|
| W01 Native overlap | SIMPLIFY | In oms-command-panel, commands.rs calls native_panel::default_main. A selected native session uses native_process, register_call and fence_call before spawn. The native host edits and plans. oms-command-autonomy::owns still routes explicit plan-run, autopilot and goal-drive. The oms registry removed agent-plan from FRONTDOOR in #969. Keep its explicit dispatch and stored plans. |
| W02 Hierarchy | KEEP | The direct launch branch checks repository and panel custody. It has no worker dispatch or mandatory Plan step. Optional native_assignment::claimed_by and native_result::guard_lead protect existing assignments. oms-command-plan/team.rs bounds admission locks. Removing these role references would affect active reservations and recovery. |
| W03 Shared execution | CONSOLIDATE | oms-command-peer/peer.rs routes automatic consult to auto_consult::run. MCP peer.rs grant_args sends consult arguments and grant_task binds the grant and request. Local auto_consult/a2a.rs dispatch uses automatic and background::receive. Keep one charge and replay path. Ordinary peer-ask can carry a thread, advise takes one advisor and consult supports several targets. Retain their distinct validation. |
| W04 Context and hooks | SIMPLIFY | oms-command-hooks/routing.rs calls collaboration. observer::process reads the session projection and checks advisory_peer only for a candidate. Both the hook and explicit report use route_health. Only detailed health inspects recent seat evidence. Local executability and account binding cannot prove live quota. Keep skill references on demand. |
| W05 Long sessions | KEEP | observer::observe_if prioritizes new notices. An announced unread answer yields only to a distinguishable task. Unknown ownership stays conservative. background::project covers reserved returns, advisory_peer rechecks the grant after waiting, and resume refuses unsafe replay of a claimed brief. Compaction preserves bounded signals. Delivery still needs a supported callback. |
| W06 Research evidence | KEEP | oms-runtime/external.rs validates SSH bindings before observe can call ssh_adapter::run. oms-command-slurm-submit::execute owns submission. oms-command-state/capsule.rs sends CompletedCapsule to oms-command-runs::record_capsule with captured inputs, duration and metrics. store.rs compares existing digest bytes and usage::experiment_jobs_in filters attribution. Preserve uncertain outcomes, parent allocations and submission identities. Companion ledger errors leave a saved capsule. |
| W07 Redundant code | REMOVE | Two private operation_value bodies in native_assignment and native_result converted the same JSON refs for operation events. Use the parent orchestrator function. ledger::arg and reconcile::take had identical index, OsString and missing-value behavior. Share the private runs parser for ledger, reconcile and usage. No changes to serialization, CLI or installation. |
| W08 Standards | DEFER | oms-context/rpc.rs supplies bounded frame handling to lifecycle mcp_probe and peer acp. The local A2A adapter accepts a restricted request set. tests/a2a.rs exercises card, task identity and cancellation loss. External discovery, forwarding and broader ACP execution still lack a verified target and authority. Keep transport-specific deadlines and ownership. |

The duplicate search compared private free-function bodies over 70 characters before inline test modules in the peer, hooks, MCP server, panel, runtime and runs sources. It found the two pairs above. This heuristic misses renamed locals and methods. No unused public verb, installer field or test was demonstrated safe to retire. Reverting the cleanup commit restores both pairs without changing persisted data.

## Matched measurements

| Measure | #968 | #969 | Cleanup |
|---|---:|---:|---:|
| Production Rust lines | 442225 | 442351 | 442345 |
| Test Rust lines | 299494 | 299722 | 299722 |
| Workspace members | 52 | 52 | 52 |
| External lockfile package versions | 113 | 113 | 113 |
| Public verbs / front page | 68 / 13 | 68 / 12 | 68 / 12 |
| Config JSON files / keys | 10 / 1041 | 10 / 1041 | 10 / 1041 |
| Repository + global instructions, bytes | 10326 | 10368 | 10368 |
| UserPromptSubmit median ms | 170.86 | 162.21 | 164.29 |
| PostToolUse median ms | 134.57 | 129.00 | 129.03 |
| PostToolUseFailure median ms | 224.08 | 216.86 | 221.22 |

Count tracked Rust physical lines including comments and blanks. Assign tests and benches directories, tests.rs, *_tests.rs and inline test items to tests. Inline counts approximate block ends by matching indentation after test or cfg(test) attributes. Count workspace members from Cargo metadata, packages with a source in Cargo.lock and recursive object keys including repeats in config JSON. AGENTS.md stayed at 3404 UTF-8 bytes. Global rules grew from 6922 to 6964. Eight custom skill entry files total 23885 bytes at release. Their contents are optional. Host-injected tokens and compaction summaries were not measured.

Use equivalent pre-squash trees 25abfe79c and df22f0857 plus the cleanup commit. Alternate traversal direction across nine rounds on one Linux host. Each build uses a debug binary through native dispatch, a fresh tmpfs Git checkout, an empty home, no grant and the same synthetic Claude session. Feed a formatting request to skill-router, a successful formatting check to telemetry-hook and its failure to fail-ledger-hook. Time each process with a monotonic clock. A separate traced round counted 5, 0 and 9 additional execve attempts respectively in every build, zero connect calls, no stdout and no Plan or Room directories. Shared-host load and dispatch overhead are included. The small differences do not establish a speedup or production latency.

## Verification boundary

The release passed [PR CI](https://github.com/eightmm/oh-my-setting/actions/runs/49505464331) and [main CI](https://github.com/eightmm/oh-my-setting/actions/runs/49506847594) on identical trees. Panel and runs cleanup tests covered 413 panel units, 9 model cases, 16 parity cases and 24 runs units. The detached peer contract checks requester custody and replay. The matched checkpoint fixture distinguishes verified C versus B outcomes including voluntary zero-call cases. Reading a result alone provides no adoption evidence. No real model quality, remote cluster, external A2A or live intervention effect was measured.
