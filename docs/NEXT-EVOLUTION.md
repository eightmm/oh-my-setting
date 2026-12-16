# Native execution and optional collaboration

Comparison with `8d34edc70` (#970). This is a targeted review of dispatch, consumers,
stored evidence and regression tests. It does not certify every branch or installation.
The test column identifies the checks to run. See the PR for run status.

## Changes and limits

| ID | Previous | Final | Implementation or retained path | Tests | Remaining |
| --- | --- | --- | --- | --- | --- |
| A01 | DUPLICATED | CONSOLIDATED | models and lifecycle doctor use model_probe for version, flags and scoped Codex cache | project_parity, native_lifecycle | Refresh after a login change in the same home |
| A02 | PARTIAL | IMPROVED | Broker and doctor share visible paged model/list, exact pins and default effort | fake app server and generated schema | Actual turn, interrupt and resume events unverified |
| A03 | PARTIAL | PARTIAL | Claude help records advertised flags without inventing effort levels | provider probes | Alias resolution and teams depend on host evidence |
| A04 | PARTIAL | IMPROVED | AGY print validates optional stream events and single-turn usage | peer_contract, providers | Persistent stream input and live wire unverified |
| A05 | PARTIAL | PARTIAL | Pi help evidence, existing public-only gateway and account checks | provider tests | No live RPC switching |
| A06 | PARTIAL | IMPROVED | Catalog evidence and consultation policy separate from served identity and terminal usage | provider tests, native_entry_contract | No universal served effort |
| B01 | DUPLICATED | CONSOLIDATED | Shared Codex effort validation and catalog, separate panel role and grant policy | harness and doctor | Distinct write and review authorities retained |
| B02 | MISSING | IMPLEMENTED | Optional intent on automatic consult and MCP auto start | native_entry_contract, MCP definitions | Explicit peers keep exact routes |
| B03 | PARTIAL | IMPROVED | Existing authorized health and quota ordering, intent only on matching seats | bridge_route_tests | No cost estimates from missing data |
| B04 | PARTIAL | IMPROVED | Codex default and optional approved low/high choice within a provider | project_parity, seat_keys | No cross-model scale |
| B05 | PARTIAL | PARTIAL | Private detail returns intent and policy | detached_peer replay | No full exclusion list |
| C01 | IMPLEMENTED | ALREADY IMPLEMENTED | Observer processes task, failure and scope events. A session may consult earlier | observer | Cannot infer internal hypotheses |
| C02 | IMPLEMENTED | ALREADY IMPLEMENTED | native_panel run starts native CLI, assignments remain scoped | native entry | Hidden subagents unobserved |
| C03 | IMPLEMENTED | IMPROVED | Session-bound delivery, optional intent replay check across MCP and CLI | detached_peer | No wakeup emulation |
| C04 | IMPLEMENTED | ALREADY IMPLEMENTED | worker_peer and auto_consult preserve root budget, return and commit | peer_contract | Nested use optional |
| C05 | PARTIAL | IMPROVED | Journal groups decision text by peer evidence reference, displays verification separately | native entry, lossless_json | A reference alone proves no benefit |
| C06 | PARTIAL | PARTIAL | Distinct handoffs can record identical verdicts with different checks | detached_peer | Human or agent adjudication |
| C07 | IMPLEMENTED | ALREADY IMPLEMENTED | Observer checks grants, active roots, cooldown and recent notices | observer | Cannot infer whether advice would help |
| D01 | PARTIAL | IMPROVED | Release traces below | isolated checkout | No real account or contended workload |
| D02 | DUPLICATED | CONSOLIDATED | state Options reuses exact current directory in one invocation | host_services | Other repos resolve independently |
| D03 | PARTIAL | IMPROVED | Shorter global instructions, purpose examples on demand | installer and docs | Native tokenizer and host additions unknown |
| D04 | IMPLEMENTED | ALREADY IMPLEMENTED | graph run_with_host context, journal and project sources on demand | graph tests | Relevance depends on evidence |
| D05 | IMPLEMENTED | ALREADY IMPLEMENTED | hooks resume and precompact handoff keep existing ownership and unread receipts | hooks and native entry | Host callback gaps remain |
| E01 | PARTIAL | IMPROVED | Run adapter links seed and validated config/data digests to decisions | lossless_json | Optional metadata |
| E02 | PARTIAL | IMPROVED | Independent negative decisions remain distinct | journal decisions | No permanent exclusion |
| E03 | PARTIAL | IMPROVED | Full metric digest comparison and optional condition_sha256 | seeds_contracts_and_group_reruns | Operator defines relevant inputs |
| E04 | PARTIAL | IMPROVED | Ledger contract carries evaluation conditions alongside capsule and Slurm attribution | runs, slurm fixtures | No actual research run |
| E05 | IMPLEMENTED | ALREADY IMPLEMENTED | Summary handoff and scoped local journal | handoff and native entry | External transfer untested |
| F01 | PARTIAL | IMPROVED | Optional six-surface clean baseline policy | runtime_contract | Requires trustworthy observations |
| F02 | MISSING | IMPLEMENTED | Twelve synthetic smoke cases in six categories | native_study | Hidden tasks require separate curation |
| F03 | PARTIAL | IMPROVED | Paired controls, resource modes, unmeasurable holds | runtime_contract | No proof of hidden model state |
| F04 | PARTIAL | IMPROVED | Optional quality, intervention and peer response observations | runtime_contract | Missing remains unknown |
| F05 | PARTIAL | IMPROVED | Paired bootstrap, transitions, latency quantiles | runtime_contract | Small samples exploratory |
| F06 | PARTIAL | PARTIAL | Preview missing cells, validate capture, export, existing trusted-local timeout | native_study, runtime_contract | Operator owns isolation, reservations, spending and cleanup |
| G01 | MISSING | PARTIAL | Actual route digest per arm with verified outcomes | runtime_contract | Within-study evidence only |
| G02 | MISSING | PARTIAL | Compare supplied shadow route and actual route without executing | runtime_contract | No automatic suggestion generator |
| G03 | DEFERRED | DEFERRED | Existing selection remains authoritative | insufficient evidence fixture | No independent live sample |
| H01 | DUPLICATED | CONSOLIDATED | Removed parallel catalog parsers, shared resolution and context lookup | providers and state | Distinct transport ownership preserved |
| H02 | IMPLEMENTED | ALREADY IMPLEMENTED | Frontdoor retains native launch, explicit workflows below | registry, native entry | External callers unknown |
| H03 | PARTIAL | PARTIAL | Existing configuration retained, no new mandatory fields | installer, runs | No proof remaining keys are obsolete |
| H04 | PARTIAL | IMPROVED | Board refresh distinguishes closed, superseded, mismatched and unconfirmed custody | worker_coalesces | No automatic restart |
| H05 | IMPLEMENTED | ALREADY IMPLEMENTED | MCP auto, CLI and local A2A reuse grant receipts. ACP remains read only | native entry, peer_contract | External A2A deferred |
| I01 | IMPLEMENTED | IMPROVED | Replay prevents changed intent, ambiguous stream never triggers fallback | detached_peer, providers | External exactly-once unprovable |
| I02 | PARTIAL | IMPROVED | Stream error, cancellation, missing terminal and malformed identity fail closed | AGY frames | Provider-specific diagnostics vary |
| I03 | IMPLEMENTED | ALREADY IMPLEMENTED | Account, read-only checkout, scoped write and publication gates retained | native entry, landing, scrub | No real account exercise |

## Retained boundaries

KEEP direct native edits, explicit review, scoped delegation, consultation, session handoff
and messaging. HIDE FROM DEFAULT Council, provider leads, Autopilot, Plan Run,
Goal Drive, Agent Plan and Agent Task. The registry exposes Board and Room by explicit
layout and the native launch path does not start either automatically. SIMPLIFY guidance
for peer-ask and advise while retaining conversation and failure-context consumers.
Do not merge grant selection into panel presets. Panel assignment carries write leases.
The provider registry, optional role contracts and panel presets still have separate readers.
No public command or serialized historical record was removed.

For rollback revert the affected implementation and its fixtures together.
Keep historical grants, receipts and journal entries. Stop using new optional fields
with older binaries. Refresh the catalog explicitly after restoring an older cache format.

## Size and release measurements

From #970 to `9695985ae` on Linux, Rust 1.99.1. Tracked Rust physical lines,
including examples, grew from 442,345 to 443,284 outside tests and from
299,722 to 300,281 in tests. Counts use tests and benches paths, test file
suffixes and a heuristic for inline test blocks. Workspace members 52, sourced
lock packages 113, public verbs 68 (12 in the short list), ten config JSON
files with 1,041 recursive object keys and eight custom skills stayed constant.
Global instructions fell from 6,964 to 6,760 bytes. Repository instructions
remain 3,404 bytes. On-demand skill files total 23,885 bytes and MCP tool
source grew from 35,474 to 35,780 bytes. These are file sizes. Host rendering,
injected tokens and tokenizer differences were not measured.

Installed baseline vs local release dispatcher, 75,201,560 → 75,319,504 bytes.
Each run used an isolated temporary home and Git repository on tmpfs, system Git
and no provider executable on PATH. Empty has no commit, small has 12 committed
files, dirty modifies one, history has 2,048 files plus 4,096 synthetic journal
lines. Each hook received a Claude-style Bash formatting check with a distinct
tool use ID. The failure event supplied exit status 1. One first observation
(no OS cache flush), then 21 warm observations per hook, nearest rank in ms.
CPU is median user plus system time, RSS median child high water in KiB may
include launcher memory. One separate strace sample counts read, extra execve,
connect and flock syscalls. Output is maximum stdout bytes including wrappers.
Each cell shows before → after. No contention duration, real quota, active
grant, pending peer, live callback or end-to-end productivity measurement.
The failure path removes a Git invocation. Small timing differences on a
shared host and p99 from 21 samples do not establish a general speedup.

| Profile | Hook | First | p50 | p95 | p99 | CPU | RSS | Reads | Exec | Connect | Locks | Output |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| empty | UserPromptSubmit | 57.89 → 56.74 | 43.28 → 43.72 | 45.72 → 49.29 | 47.44 → 56.42 | 43.20 → 43.64 | 14360 → 14834 | 376 → 374 | 2 → 2 | 0 → 0 | 2 → 2 | 0 → 0 |
| empty | PreToolUse | 35.82 → 39.47 | 36.16 → 39.13 | 38.08 → 41.91 | 38.23 → 42.57 | 36.06 → 38.55 | 14360 → 14444 | 312 → 311 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| empty | PostToolUse | 36.11 → 39.31 | 35.92 → 37.09 | 36.83 → 45.31 | 36.99 → 46.83 | 35.84 → 36.86 | 14360 → 14444 | 304 → 303 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| empty | PostToolUseFailure | 113.39 → 117.67 | 113.23 → 113.84 | 115.33 → 119.26 | 115.38 → 120.26 | 47.11 → 46.91 | 14360 → 15490 | 443 → 429 | 9 → 8 | 0 → 0 | 4 → 4 | 0 → 0 |
| empty | SessionStart | 56.26 → 56.97 | 55.40 → 55.57 | 59.40 → 57.98 | 69.30 → 58.39 | 55.40 → 55.63 | 15184 → 17706 | 2939 → 2957 | 8 → 7 | 0 → 0 | 2 → 2 | 164 → 164 |
| empty | SessionEnd | 36.93 → 36.91 | 36.08 → 37.27 | 37.52 → 40.76 | 38.52 → 43.79 | 35.95 → 37.09 | 14840 → 14764 | 305 → 304 | 0 → 0 | 0 → 0 | 2 → 2 | 0 → 0 |
| empty | Stop | 47.61 → 52.64 | 45.50 → 47.38 | 48.25 → 50.48 | 49.38 → 51.13 | 45.28 → 47.23 | 14840 → 15036 | 880 → 886 | 3 → 3 | 0 → 0 | 2 → 2 | 0 → 0 |
| empty | PreCompact | 39.61 → 41.83 | 41.04 → 42.18 | 42.21 → 43.56 | 42.56 → 43.96 | 40.97 → 42.00 | 14840 → 14764 | 819 → 825 | 1 → 1 | 0 → 0 | 0 → 0 | 0 → 0 |
| small | UserPromptSubmit | 162.31 → 165.10 | 36.24 → 37.05 | 37.28 → 39.46 | 38.14 → 40.10 | 36.16 → 36.94 | 14840 → 14764 | 319 → 318 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| small | PreToolUse | 37.16 → 38.87 | 36.20 → 38.65 | 38.62 → 40.38 | 39.13 → 41.31 | 36.08 → 38.59 | 14840 → 14764 | 312 → 311 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| small | PostToolUse | 36.30 → 36.51 | 36.10 → 37.40 | 37.22 → 39.33 | 37.45 → 39.42 | 36.02 → 37.16 | 14840 → 14764 | 304 → 303 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| small | PostToolUseFailure | 94.00 → 92.96 | 92.98 → 92.14 | 94.53 → 95.89 | 95.63 → 96.02 | 45.87 → 45.33 | 14840 → 15508 | 441 → 427 | 7 → 6 | 0 → 0 | 4 → 4 | 0 → 0 |
| small | SessionStart | 54.94 → 55.65 | 54.04 → 54.14 | 57.33 → 56.20 | 58.43 → 56.67 | 54.13 → 54.27 | 14840 → 17076 | 2900 → 2949 | 8 → 7 | 0 → 0 | 2 → 2 | 164 → 164 |
| small | SessionEnd | 36.16 → 37.62 | 36.29 → 36.75 | 38.84 → 38.36 | 40.29 → 39.07 | 36.02 → 36.62 | 15328 → 15164 | 305 → 304 | 0 → 0 | 0 → 0 | 2 → 2 | 0 → 0 |
| small | Stop | 41.42 → 40.52 | 41.15 → 41.97 | 43.33 → 43.23 | 43.90 → 45.35 | 41.11 → 41.81 | 15328 → 15164 | 826 → 835 | 1 → 1 | 0 → 0 | 0 → 0 | 0 → 0 |
| small | PreCompact | 40.48 → 40.75 | 41.18 → 40.74 | 42.42 → 42.15 | 42.71 → 44.41 | 41.14 → 40.72 | 15328 → 15164 | 809 → 821 | 1 → 1 | 0 → 0 | 0 → 0 | 0 → 0 |
| dirty | UserPromptSubmit | 162.06 → 160.72 | 36.18 → 37.06 | 37.38 → 38.99 | 37.99 → 39.06 | 36.09 → 37.00 | 15328 → 15164 | 319 → 318 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| dirty | PreToolUse | 37.45 → 37.67 | 36.54 → 36.95 | 38.57 → 39.05 | 39.16 → 40.43 | 36.43 → 36.87 | 15328 → 15164 | 312 → 311 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| dirty | PostToolUse | 37.68 → 36.53 | 36.13 → 37.66 | 37.56 → 39.97 | 37.78 → 41.12 | 36.04 → 37.42 | 15328 → 15164 | 304 → 303 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| dirty | PostToolUseFailure | 94.93 → 94.89 | 93.08 → 93.04 | 93.96 → 94.80 | 95.23 → 94.82 | 46.00 → 46.54 | 15328 → 15584 | 440 → 427 | 7 → 6 | 0 → 0 | 4 → 4 | 0 → 0 |
| dirty | SessionStart | 58.54 → 61.58 | 54.09 → 58.52 | 56.72 → 62.32 | 58.92 → 67.52 | 54.27 → 58.81 | 15328 → 16940 | 2900 → 2949 | 8 → 7 | 0 → 0 | 2 → 2 | 164 → 164 |
| dirty | SessionEnd | 37.03 → 37.36 | 36.01 → 38.19 | 37.35 → 42.24 | 38.16 → 42.32 | 35.95 → 37.85 | 15328 → 15168 | 305 → 304 | 0 → 0 | 0 → 0 | 2 → 2 | 0 → 0 |
| dirty | Stop | 40.25 → 44.94 | 41.22 → 43.53 | 42.72 → 45.45 | 47.78 → 54.22 | 41.10 → 43.40 | 15328 → 15168 | 824 → 832 | 1 → 1 | 0 → 0 | 0 → 0 | 0 → 0 |
| dirty | PreCompact | 41.23 → 43.91 | 40.92 → 41.64 | 43.63 → 44.16 | 44.50 → 47.38 | 40.91 → 41.69 | 15328 → 15168 | 813 → 817 | 1 → 1 | 0 → 0 | 0 → 0 | 0 → 0 |
| history | UserPromptSubmit | 179.80 → 178.44 | 36.03 → 37.06 | 37.58 → 38.19 | 37.66 → 38.79 | 35.98 → 36.98 | 15328 → 15168 | 319 → 318 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| history | PreToolUse | 36.24 → 38.46 | 36.02 → 37.18 | 36.73 → 39.43 | 38.49 → 39.76 | 35.90 → 37.08 | 15328 → 15168 | 312 → 311 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| history | PostToolUse | 36.90 → 36.52 | 36.01 → 37.50 | 37.86 → 39.27 | 40.10 → 39.40 | 35.95 → 37.28 | 15328 → 15168 | 304 → 303 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 |
| history | PostToolUseFailure | 108.43 → 108.46 | 110.55 → 108.57 | 112.64 → 109.94 | 113.95 → 113.15 | 54.86 → 53.27 | 15328 → 15676 | 4521 → 4506 | 7 → 6 | 0 → 0 | 4 → 4 | 0 → 0 |
| history | SessionStart | 57.34 → 57.63 | 54.41 → 56.38 | 56.79 → 60.02 | 66.56 → 60.19 | 54.48 → 56.73 | 15328 → 17244 | 2903 → 2938 | 8 → 7 | 0 → 0 | 2 → 2 | 164 → 164 |
| history | SessionEnd | 36.49 → 37.00 | 36.08 → 37.39 | 37.92 → 39.27 | 38.35 → 39.83 | 35.97 → 37.17 | 15328 → 15448 | 305 → 304 | 0 → 0 | 0 → 0 | 2 → 2 | 0 → 0 |
| history | Stop | 43.32 → 40.95 | 41.02 → 42.37 | 42.38 → 43.73 | 43.45 → 46.74 | 40.91 → 42.12 | 15328 → 15448 | 826 → 836 | 1 → 1 | 0 → 0 | 0 → 0 | 0 → 0 |
| history | PreCompact | 38.52 → 42.88 | 41.33 → 41.88 | 42.79 → 43.73 | 44.83 → 44.96 | 41.18 → 41.91 | 15328 → 15448 | 813 → 820 | 1 → 1 | 0 → 0 | 0 → 0 | 0 → 0 |
