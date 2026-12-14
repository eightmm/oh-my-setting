# OMS Typed Runtime Core

This guide is for OMS operators and implementers who need to inspect runtime
task state, evidence, context, capabilities, or recovery behavior.
The runtime core projects existing sources into typed read models and small
front doors; existing transaction writers remain authoritative. The core does
not rewrite `peer-delegate`, `patch-admit`, `patch-land`, plan leases, approval
consumption, commit intents or Draft PR intents.

## In this guide

- [Quick start](#quick-start)
- [Boundary](#boundary) and [stable entrypoint](#stable-entrypoint)
- [Task and evidence projections](#effective-taskenvelope)
- [Context and capabilities](#contextmanifest)
- [Backends, capsules, and failures](#execution-backends)
- [Optional Apptainer runtime](#apptainer)
- [Updates, experiments, and telemetry](#stable-and-edge-update-channels)
- [Adapters, migration policy, and verification](#optional-interoperability-adapters)

## Quick start

Use the read surfaces to inspect the current task and next action, then inspect
criterion evidence or build a bounded context pack:

```bash
oms runtime envelope show
oms runtime next
oms runtime evidence show
oms runtime context --target PATH
```

For capability profiles, backend details, capsules, failures, releases, and
experiments, use the commands at the start of their respective sections.

## Boundary

```text
agent skill / MCP / intent router
                |
                v
+----------------------------------------------+
| OMS runtime core (new, read/projection first) |
|                                               |
| TaskEnvelope | EvidenceCoverage | ContextPlan |
| profiles | failure taxonomy | portable state  |
| execution receipts | experiments | telemetry  |
+-----------------------+-----------------------+
                        |
                        v
+----------------------------------------------+
| Existing hardened execution plane             |
|                                               |
| peer-delegate -> patch-admit -> patch-land     |
| plan leases | scopes | approvals               |
| goal-drive | commit intent | Draft PR intent   |
+-----------------------+-----------------------+
                        |
                        v
           existing .oms append-only state
```

The native Rust runtime core has no daemon and no independent authority
database. Project state on disk remains the source of truth. The installed
runtime does not require a system Python interpreter.

A delegated process marked with `OMS_HARNESS_CHILD=1` can use the runtime's
read/probe actions, including install planning, but mutation and execution fail
closed with exit 2. In particular, backend execution, state/output writers,
capability installation, release application, and the direct update lifecycle
remain parent-only. The same boundary covers public auto-update wiring/apply,
doctor repair, uninstall, provider-permission apply/remove, and cleanup apply;
observation-only counterparts remain available: auto-update status/attention,
explicit non-refresh doctor reports (`--tool-lock`, `--surfaces`, `--contract`,
or `--no-model-doctor`), cached `models` output, provider-permission
check/print, and uninstall/cleanup dry-runs. Model-doctor and `models --refresh`
remain parent-owned because they rewrite routing capability state.
This is a cooperative authority boundary carried by the harness environment,
not an operating-system sandbox against a process that deliberately clears
that marker.

## Stable entrypoint

The additive entrypoint is:

```bash
oms runtime ...
```

The [native runtime](../crates/oms-runtime) handles this command.
`scripts/runtime.sh` is a compatibility launcher.

## Effective TaskEnvelope

```bash
oms runtime envelope show
oms runtime envelope write
oms runtime next
```

The envelope projects, without copying authority:

- `PROJECT.md`
- `.oms/task/current.md`
- `.oms/plan/tasks.json`
- current Git state
- unresolved failure receipts
- criterion-level evidence coverage

It returns the effective objective, merged scope, acceptance criteria, budget,
source digests, warnings, and a small set of valid next actions. `write` stores
only a derived snapshot under `.oms/runtime/`; the original files remain
authoritative. When current evidence completes the work, the projection keeps
the two cleanup authorities distinct: it recommends `agent-task close` only
for an active task packet, and the read-only `agent-plan retire --check` when
an all-done plan is the remaining active record.

Compound `agent-task init`, `update`, and `rotate` commands keep one local
reference operation and packet lock while validating each input before its
write. Independent file mutations retain separate operation records.
Each foreground writer owns a native process generation and a private heartbeat
monitor. While that exact scope and process remain valid, the monitor renews
its operation every sixty seconds, including admission report and outcome writes.
This supports the default stale threshold; a shorter explicit threshold can
still expire live work. Closing the scope stops the monitor with bounded waits;
unknown identity or shutdown keeps unresolved evidence and returns failure.

The active goal has an explicit lifecycle that `agent-task status --json`
reports read-only under `lifecycle` as `{state, evidence}`. States:
`pursuing`, `paused`, `achieved`, `unmet`, `budget-limited`, `unknown`.
`achieved` requires `status: verified` and a fresh verification (the stored
Verify command passed on the current tree); a Verification note an agent wrote,
a stale pass or an edited status line stays `pursuing`. When the repo has a
plan, its latest unresolved `goal-drive` park (no passing acceptance row after
it) refines a non-achieved goal: `cycles-exhausted`, `tasks-exhausted` and
`replan-budget-used` are `budget-limited`; `stuck` and the `acceptance-*`
reasons are `unmet`; every other park is `paused` for the parent. The
evidence names the record, the rule, the last verify exit code and the park
reason. No new pause verb, budget or continuation exists.
A goal still being pursued is not replaced silently: `init --goal`, `update
--goal` or `rotate` with a different goal is refused while the packet is
`active` and not TTL-stale. A parent passes `--replace-goal REASON`, and the
new packet's Decisions records the replaced task id and the reason. A verified,
closed or stale packet needs no override. A harness child
(`OMS_HARNESS_CHILD=1` or a delegate depth above 0) cannot run `init`,
`rotate`, `update --goal`, `verify` or `--replace-goal`. `agent-plan init`
keeps its existing replace-and-archive behaviour.

For prompt retries, `agent-task append --dedupe-key HASH` binds a 64-character
lowercase hexadecimal key to the original note digest. The note and receipt
publish together in one atomic packet replacement. An exact replay preserves
packet bytes; a conflicting note is refused. Each packet holds at most 256
keys: existing keys remain replayable at capacity, and a new key requires task
rotation. Hook routing commits its dedupe state only after prompt publication.
Its existing command timeout includes stdin delivery; owned helper process
groups contain background writers on exit or timeout.
Interrupted reference operations remain unresolved until their outcome is
proved, rather than becoming successful completion evidence.

Retired Soul files are not scanned or included in live-state digests. Existing
files remain on disk; the compatibility `executor` field is inactive and
`inspected: false`, and `state.executors` is empty rather than a history listing.

Plan execution recommendations come from `agent-plan status --json.actionable`,
not from the stored `ready` label alone. For a reviewed plan, the same snapshot
also exposes `plan.contract`. When its PROJECT digest/state is unsatisfied,
runtime and inbox replace `execute_ready_task` with the read-only
`inspect_plan_contract`; already-claimed/review/landing work keeps its normal
continuation authority.

Acceptance criteria can carry explicit stable IDs:

```markdown
- [id:api-compatible] Existing public APIs remain compatible.
- [criterion:equivariance] Rotation error remains below 1e-5.
```

Criteria without explicit IDs receive deterministic content-derived IDs.

## EvidenceCoverage

```bash
oms runtime evidence show
oms runtime evidence unbound
oms runtime evidence bind \
  --criterion api-compatible \
  --ref evt_012345 \
  --status verified \
  --depends src/api.py \
  --depends tests/test_api.py
```

The projection reads existing artifact, plan-progress, lifecycle, and task
verification receipts. A binding is append-only and can reference only an
existing receipt. Dependency file digests, or a worktree fingerprint when no
dependencies are declared, turn old passes into `stale` evidence after relevant
changes. Explicit bindings also capture the full normalized criterion statement,
before display truncation. Changing that statement while retaining its ID makes
the binding stale, including for task and plan-task criteria. The criterion
digest does not include unrelated contract prose. Legacy bindings without a
valid criterion digest remain readable, but their otherwise fresh `verified`
claims project as `inconclusive` until rebound; reads never upgrade or rewrite
old receipts.

Schema-3 plans carry an immutable `plan_id`. Automatic task admissions,
explicit `covers`, and bindings for a plan task count only when that lineage
matches; reusing `t1` in a replacement plan cannot inherit the old `t1` pass.
Legacy plans stay byte-identical on reads and receive an ID once, under the
plan lock, immediately before a parent writes plan-scoped evidence. Project
criteria and plan-level acceptance keep their existing reusable contracts.
Plan-bound delegate and landing rows carry the same frozen ID; landing intents
retain it across recovery, even if a replacement plan reuses the task name.
Missing, malformed, or mismatched lineage yields `missing`, never a vacuous
`verified` result.

Task-packet criteria have a separate `active_task_id` lineage. A binding or
explicit `covers` receipt validated for one active task cannot verify a later
packet that reuses the same criterion ID; legacy task-scoped rows without that
lineage are inert. This does not change project criteria, and the successor's
own fresh task-verification gate still verifies its current criteria.

Criterion statuses are:

```text
verified
failed
inconclusive
skipped_with_reason
stale
missing
```

Completion is evidence coverage, not model self-confidence.

## Reviewed plan completion

These operations record reviewed research acceptance and satisfaction.
Existing `finish`, patch
admission/`patch-land`, and committed land/gate/push/CI completion retain their
current evidence and landing rules. These records do not claim a landing for
the original task, and pending research or replacement tasks are not closed
automatically.

| Operation | `completion_kind` |
|---|---|
| `oms agent-plan accept-research` | `research-accepted` |
| `oms agent-plan accept-main-research` | `main-research-accepted` |
| `oms agent-plan satisfy` | `satisfied-by` |

Before writing a new completion kind into a shared plan, publish and verify
the compatible controller, complete its authorized same-SHA installation, and
confirm that every active reader uses that controller. Older readers reject
unknown active completion fields and can block unrelated plan commands. A
source-only trial belongs in disposable state. If a new kind was written too
early, the compatible parent can use the existing `agent-plan block` operation
to preserve the immutable receipt in `completion-reactivated` history and
reopen the task; this DONE transition has no task-level CAS. After reader
migration, acceptance needs fresh current plan/task bundles and approvals.

These completion commands use the same compare-and-swap, lease, state, and bundle flags;
use the exact operation spelling shown above:

```bash
oms agent-plan accept-research \
  --id TASK_ID --lease-id LEASE_ID --expected-state STATE \
  --expected-plan-sha256 PLAN_SHA256 --expected-task-sha256 TASK_SHA256 \
  --completion-bundle REPO_RELATIVE_FILE \
  --expected-completion-bundle-sha256 BUNDLE_SHA256

oms agent-plan satisfy \
  --id TASK_ID --lease-id LEASE_ID --expected-state STATE \
  --expected-plan-sha256 PLAN_SHA256 --expected-task-sha256 TASK_SHA256 \
  --completion-bundle REPO_RELATIVE_FILE \
  --expected-completion-bundle-sha256 BUNDLE_SHA256
```

Replace placeholders with the current task's exact IDs, state, digests, lease,
and bundle digest. `REPO_RELATIVE_FILE` is a path relative to the repository.
The current claimed owner must invoke the parent-only operation from its
verified native main room. The declared task owner and the actual native parent
provider are recorded separately; neither is inferred from a title, model, or
similar source.

Initial native enrollment uses its exact attempt ID as participant when the
participant ref is absent. A resumed main uses its explicit preserved ref;
empty, conflicting or malformed refs are rejected. Historical READ ancestry
and the current caller's unique active ownership are checked separately.

The schema-1 bundle binds current plan/task/state/lease digests and the original
task contract, exact declared owner, parent review summary, and a complete map
of obligations, deliverables, source paths, and evidence. It names a full base
commit and an explicit source envelope manifest with file content digests,
modes, and absences/deletions. The frozen verifier command and its file
identities are included and executed. A nonempty stored verifier must match
exactly; a legacy empty verifier requires explicit reviewed adoption. Source,
evidence, and verifier bindings are checked before and after execution.

Research requires explicit `research-only` classification and the original
artifact's indexed, successful terminal read attempt with its original parent
and artifact digest. Write, failed, and unproven producers are rejected.
Missing legacy lineage requires explicit reviewed adoption of that artifact
and original obligation; adoption cannot override contradictory provenance.
An ancillary zero-byte patch from a proven read is metadata only, never
landing evidence.


Main READ acceptance covers an original report-only research obligation that a
current main independently reviewed. It preserves the report bytes and indexed
producer facts, including failures, and records `main-reviewed-external`
provenance. A failed producer requires an explicit review of that failure;
acceptance does not turn it into a successful child. Missing task or plan
lineage requires exact reviewed adoption of the original index and contract.
Product implementation, repair, landing and publication obligations cannot be
closed by accepting a report. `main-authored` is unsupported without independent
author evidence; a completion approval alone proves review.

A native panel main uses its verified current room and attempt binding. Desktop
mains use two separate commands. First, the main explicitly runs
`oms agent-plan approve-main-research --approve-reviewed-bundle` with the same
CAS and bundle flags. It executes the frozen verifier and checks the report,
source and CAS before and after execution. It leaves the task open and outputs
an immutable approval reference. The main then runs
`oms agent-plan accept-main-research` with those flags plus
`--main-review-approval APPROVAL_PATH` and
`--expected-main-review-approval-sha256 APPROVAL_SHA256`.

Use `const r = await tools.exec_command(<JSON>); text(r.output);` as the
direct approval call. Its JSON object contains string fields `cmd` and
`workdir`, with an optional integer `yield_time_ms` from 250 through 30000.
The command must finish within that tool interval so the original call returns
the completed native output. A later polled or replayed output cannot replace
the original completed approval.

Desktop acceptance requires the same chat's recorded policy approval followed
by its completed approving command, successful native execution and exact
output reference. The marker binds a fresh nonce, the exact task, lease, plan,
bundle, reviewed inputs and controller code. A different local parent may
consume that already approved operation; its UID is recorded separately from
the original approving chat. Copied environment session IDs confer no reviewer
identity. Source, task or lease changes require a fresh approval. Immutable
completion receipts retain historical reviewer proof so later room closure
cannot erase an accepted result. These are local consistency checks within
cooperating OMS storage, not authentication against hostile same-UID code.

Satisfaction requires an independently `done` same-plan successor with real
admitted `patch-land` evidence, or exact committed land receipt proof of passed
gate, push, CI, and target-ref reachability. Current product bytes, modes, and
deletions must match, with complete obligation mapping. Partial coverage,
cycles, satisfaction chains, unrelated or foreign evidence, and no-op patches
are rejected. Archived or cross-plan successors are unsupported.

Success records an immutable content-addressed receipt and digest reference,
preserves history, and marks the task `done` with distinct completion metadata
and Plan labels. Exact replay is idempotent and interrupted receipt publication
can recover; reactivation archives prior completion metadata. No landing fields
are fabricated. Worker exit does not establish completion.

## Parent-reviewed task cancellation

An operator may close rejected or unreproducible work with
`oms agent-plan cancel`. Cancellation is available only to the parent for an
inactive `ready` or `blocked` task. The caller supplies the exact active-plan
and task digests, expected state and lease (`none` for an empty lease), the
explicit `--operator-consent cancel`, a bounded reason, and a repo-relative
decision artifact with its exact SHA-256. Cancellation refuses a changed plan,
task, state, lease, unsafe artifact, malformed marker set, or live worker
marker; a live marker without a task id blocks unless it records read-only
access. `oms agent-plan cancel --all-inactive` cancels every unleased `ready`
or `blocked` task in one write under the same consent, plan digest and
decision artifact. The transition preserves the task's existing artifact, patch, history,
and provenance and records the reviewed digests and decision-artifact digest.
Readers reconstruct the pre-cancellation task from that receipt and reject any
other task-field change. Active-plan reads and retirement validation reopen the
bounded repo-relative decision artifact and verify its exact bytes, so that
artifact must remain available while the cancellation receipt is retained.

`cancelled` is closed for truthful status and superseded-plan retirement, but
is never verified completion: it does not satisfy dependencies, increment the
verified count, or make `all_done` true. Retirement archives the exact plan
bytes and validates cancellation evidence; it does not claim that cancelled
work was implemented.

Versioned capture references bind complete bounded room and lifecycle prefixes
to immutable local objects. Historical receipt reads use those captured facts;
later departure, closure or telemetry cannot rewrite an accepted result. Each
mutation still checks current authority. The actual room and lifecycle writer
locks cover final authority validation through receipt and plan publication;
the verifier runs outside them. Hashes establish local consistency and do not
authenticate missing chronology or coordinated storage rewrites.

## ContextManifest

```bash
oms runtime context \
  --target scripts/example.py \
  --require tests/test_example.py \
  --max-bytes 65536
```

The context planner starts from bounded layers and reuses fresh graph relations.
Partial/filtered graphs supplement, never replace, direct Python import, related
test and bounded symbol-caller discovery. Stale or invalid graphs are ignored;
this compiler does not build or refresh them. Every selected source records:

- path and content digest
- inclusion reason and priority
- bytes before and after selection
- truncation policy

An existing `PROJECT.md` is required context and is selected before ordinary
targets; omission or truncation creates context debt rather than a successful
sufficiency verdict. Missing projects remain supported. Pinned project facts
precede summaries and journal recency, within the same byte budget and source
scrubbing/path checks. No Markdown link is fetched automatically. See
[project intent and context](PROJECT-CONTEXT.md) for document ownership and
detached-worker handoff.

Missing required sources become explicit context debt. Sensitive-looking,
non-UTF-8, external, or over-budget sources are omitted with reasons. The
bundle and manifest are stored under `.oms/runtime/context/`.

This is intentionally not a mandatory compiler for every interactive turn.
It is suited to delegated implementation and review boundaries where context
reproducibility matters.

Ordinary `peer-delegate` calls skip graph preparation. `--graph-context` opts in
when relationships or change impact are unclear; known local scope uses direct
source discovery. The opt-in attaches bounded file/test pointers, not source
bytes. Preparation uses the detached snapshot and a private
cache: a coherent parent graph/manifest can be copied but is never rewritten.
Fresh private copies receive one freshness scan; only stale or missing copies
take the build/refresh path followed by validation.
The worker's default `.oms/project-graph` holds that private cache, allowing
later graph queries and opt-in source bundles to reuse it without another build.
Tracked or unignored cache targets are refused without overwriting existing ignore rules.
Timeout (10 seconds plus one for termination), errors and no matches fall back
to a direct-source inspection instruction. Explicit `--context-pack` takes
precedence; `--no-graph-context`, `OMS_GRAPH_AUTOBUILD=0` and dry runs disable
preparation. No extra provider call or session hook is involved.

Delegation rows record `context_mode` (direct, pack, graph, graph-fallback,
or a bundle combination), `context_prepare_seconds` (whole-second preparation
time) and `context_orientation_bytes`. Join these with existing `prompt_bytes`,
provider usage and verification outcomes; bytes are not tokens or proven savings.
Unavailable usage remains unknown. Pack validation and orientation rendering run
in the native peer command; source bundles retain their separate explicit contract.
Delegation also records a content-free task/verifier/run-cap digest and whether
verification was requested, absent or a dry run. A zero no-verify exit is not
a passed test in context-effectiveness reporting.

`oms peer-delegate --context-manifest` compiles from the worker's detached
`HEAD`, appends that exact bundle to the initial and repair prompts, and records
both the manifest and bundle SHA-256 plus selected-byte and debt counts on the
delegation row. Compilation or outbound-content validation failure stops before
the provider runs; the option never silently degrades to an unscoped prompt. A
valid bounded bundle with nonzero context debt is still delivered, labeled with
the missing/truncated requirement count so the worker can inspect those paths.

## Optional capability profiles

Notion, GitHub, multiple providers, research tooling, HPC commands, and
container support are independent capabilities rather than hard dependencies.

```bash
oms runtime profile list
oms runtime profile check core
oms runtime profile check core council github research
oms runtime profile apply core research
oms runtime profile install-plan core github --primary-provider codex
```

Profiles:

| Profile | Contract |
|---|---|
| `core` | Bash, Git, and any one provider transport listed by the profile |
| `council` | Inherits `core`; at least two registered built-in provider transports |
| `github` | `gh` |
| `notion` | `ntn`, optional Work Journal mirror |
| `research` | `uv`; GPU inspection remains optional |
| `hpc` | Slurm submission/accounting commands |
| `container` | Docker or Podman tooling; does not establish backend execution readiness |
| `remote` | explicit `OMS_REMOTE_ADAPTER`; does not establish backend execution readiness |
| `full` | compatibility profile for the former all-tools install |

The agent-side installer reuses the existing verified tool installer:

```bash
scripts/install-profile.sh --apply \
  --profile core --profile research \
  --primary-provider codex
```

It selects functions from `install-tools.sh`; it does not add a second download
or integrity implementation. A user-local capability receipt is written beside
the normal install receipt. Missing optional adapters disable only their
capability.

## Execution backends

`oms runtime backend` describes execution policy and reports native readiness.
The former `execution-profile` command is removed: use `backend describe PROFILE`
or `backend check PROFILE` (`--adapter` replaces `--remote-adapter`). Check reports
use the runtime JSON schema with `ready`, `missing`, and `details`; an unready
backend exits 3. Checks never install engines, pull images, or run adapters.

In the native implementation, `trusted-local` and explicit `apptainer` have
execution producers. `isolated` and generic `remote` retain declared contracts
but report not ready: their native supervisors are unavailable. Their descriptions
therefore make no `enforced` claims. Installing Docker/Podman or setting an
adapter path does not change that result. The separate `runtime ssh-adapter` and Slurm commands retain
their own execution, reconciliation and collection contracts.

```bash
oms runtime backend describe trusted-local
oms runtime backend check isolated --image oms-runtime:locked
oms runtime backend run trusted-local -- python3 -m unittest
```

The isolated check above exits 3 until a native producer exists; it is a
readiness diagnostic, not a setup recipe.

### `trusted-local`

This is bounded process supervision, not a sandbox. It enforces a wall clock
and process-group termination where supported, but it cannot prove what the
process read or contain writes outside the repository.

### `isolated`

The retained container policy requires a future producer to apply:

- read-only container root
- read-only repository mount
- one explicit writable delegated worktree mount
- network disabled by default
- no host credential or HOME mount
- dropped Linux capabilities
- `no-new-privileges`
- PID, memory, CPU, and tmpfs limits
- bounded log tail and content-free receipt

These are declared requirements, not enforced capabilities of the current
native CLI. The image, container daemon, and host kernel would remain operator
trust boundaries even with such a producer.

### `apptainer`

`oms runtime backend run apptainer` runs an explicitly selected local SIF through
the existing OMS process supervisor. The `isolated`, `trusted-local`, and `remote`
profiles keep their existing meanings. Apptainer is optional and must already be
installed on Linux, including a suitable WSL2 host. macOS reports this profile as
not ready.

```bash
oms runtime backend describe apptainer
oms runtime backend check apptainer --image /opt/images/cpu.sif
oms runtime backend run apptainer --image /opt/images/cpu.sif \
  --timeout-seconds 300 --log results/check.log --receipt results/check.json \
  -- python -c 'print("ready")'
```

The image must be a nonempty regular local file, at most 64 GiB. Symlink image
files, device files, directories, and image URIs refuse. OMS checks the installed
runtime's version and required options and asks `apptainer sif header` to validate
the SIF header. It never pulls, builds, or downloads an image. `--image` is required;
`OMS_ISOLATED_IMAGE` is not used for this profile.

#### Requested execution policy

OMS requests `--containall --cleanenv --no-home --no-eval --userns`, disables the
automatic `hostfs`, `bind-paths`, and `cwd` mounts, drops all capabilities, and uses
`--no-privs`. It does not request fakeroot or switch to privileged execution when
the host refuses a user namespace. The image filesystem is left read-only.

The repository is bound read-only at its physical path. An explicit `--worktree`
selects the only writable project bind and the payload working directory:

```bash
oms runtime backend run apptainer --image /opt/images/cpu.sif \
  --worktree /srv/project-worktree -- python train.py
```

Selecting `--worktree .` explicitly permits writes to the execution repository.
Without that option, the repository stays read-only. OMS refuses ambiguous bind
delimiters, a filesystem root, the whole host home, or an ancestor of that home.
Temporary directories and the contained home follow Apptainer's containment
behavior; they are not additional writable project mounts managed by OMS.

Networking defaults to `--net --network none`. `--allow-network` explicitly
requests host networking. A runtime refusal never triggers a second launch with
networking or other restrictions removed.

The launcher starts with a cleared environment. Minimal host configuration and a
validated local user session are allowed for the runtime itself. Ambient
`APPTAINER*` and `SINGULARITY*` controls are excluded. `--inherit-env NAME` selects
additional container values; names must be identifiers, must pass the existing
sensitive-value filter, and cannot override reserved launcher controls or `HOME`.
Selected values use `APPTAINERENV_` with `--no-eval`, so OMS does not interpolate a
shell command. The container receives `HOME=/tmp`; image-defined environment
still applies.

GPU integration is unimplemented. No NVIDIA, ROCm, CDI, or other accelerator
options are requested. This increment covers CPU execution and Apptainer's
default contained device exposure; it makes no GPU or hardware-isolation claim.

#### Resources and readiness

The existing `--memory-mb`, `--cpus`, and `--pids-limit` values are forwarded as Apptainer
resource requests. These include the existing defaults of 4096 MiB, 2 CPUs, and
512 PIDs. OMS does not silently drop requests if cgroups are unavailable.
`--tmpfs-mb` and `--adapter` are unsupported for this profile and refuse.

Rootless resource control requires suitable cgroups v2 and systemd delegation.
OMS accepts `XDG_RUNTIME_DIR` only as an absolute, private directory owned by the
current user, and accepts `DBUS_SESSION_BUS_ADDRESS` only as
`unix:path=<XDG_RUNTIME_DIR>/bus`, pointing to an owned Unix socket. Remote,
abstract, or additional D-Bus address forms are unsupported. Missing or invalid
session inputs make rootless readiness fail. Host root can run without these
session variables; supplied session variables still require validation.

A successful check establishes executable, option, image-header, and session-input
readiness. It does not prove namespace availability, controller delegation, mount
enforcement, or administrator configuration. Apptainer may still refuse execution.
OMS preserves that exit status and bounded output without a weaker retry.

#### Evidence and limits

The existing supervisor owns the process, wall timeout, cancellation, bounded log,
and exclusive receipt publication. The receipt names the actual profile, chosen
network and mounts, inherited key names, runtime version, and image observation.
`launcher_exit` is the Apptainer process outcome; it does not establish that the
payload started. `exit` is the final OMS outcome.

The image SHA256 is streamed before launch and checked again afterward. File
identity and metadata changes also refuse acceptance. Observed drift changes the
OMS outcome to 125 while retaining the launcher exit, log, and image error. This
is an observation of a local file, not an immutable image pin, signature check, or
proof that a concurrently changing pathname could never be opened. Operators must
keep the selected image stable during execution.

Each hash reads at most the original bounded size plus one byte and checks a
120-second observation budget between reads. A blocking filesystem read cannot be
preempted by that check. The payload wall timeout is separate from preflight and
image observation.

Resource enforcement is recorded as unknown, with the requested flags listed.
The inherited `tmpfs_mb` receipt field is explicitly unsupported and unenforced.
Namespace, kernel, device, and cgroup isolation are not attested merely because an
argument was supplied. Fake-runtime tests exercise OMS invocation and supervision;
they are not evidence of real container or hardware enforcement.

#### Upstream contracts

- [Apptainer exec options](https://apptainer.org/docs/user/latest/cli/apptainer_exec.html)
- [Bind paths and containment](https://apptainer.org/docs/user/latest/bind_paths_and_mounts.html)
- [Environment and evaluation](https://apptainer.org/docs/user/latest/environment_and_metadata.html)
- [Network virtualization](https://apptainer.org/docs/user/latest/networking.html)
- [SIF header command](https://apptainer.org/docs/user/latest/cli/apptainer_sif_header.html)
- [Resource limits and cgroups](https://apptainer.org/docs/user/latest/cgroups.html)
- [Rootless session requirements in Apptainer's cgroups package](https://pkg.go.dev/github.com/apptainer/apptainer/internal/pkg/cgroups#CanUseCgroups)

### `remote`

Generic adapter supervision is not wired into the native CLI. The target
registry below is checkout management; explicit SSH adapter operations are a
separate feature and do not make this generic profile ready.
The experiment-specific remote path below connects those durable SSH operations
to the experiment run ledger; it does not enable generic `backend run remote`.

#### Bounded artifact collection

`oms runtime ssh-adapter collect` keeps its single-file path, byte-limit, optional
SHA256, and resumable chunk contracts. `--timeout-seconds N` sets a monotonic
request budget (default 300 seconds, range 1–86400) for ordinary and resumable
collection. Resumable transfers retain their separate 60-second per-chunk bound;
the request deadline does not restart for each chunk.

Ordinary collection streams to a private temporary file through the native
supervisor; resume uses the same supervisor with a bounded chunk buffer. Both
drain stderr with bounded capture and check interruption while waiting for either
pipe and the SSH child. Cancellation returns 130 and a request
deadline returns 124 after confirmed local cleanup. TERM gets 250 milliseconds;
the polling loop allows two seconds for completion before reporting cleanup
unknown (75), with at most five more seconds for the supervisor's final cleanup
attempt on drop.
This stops the local SSH process group, not an independent remote job or another
transfer's ControlMaster. Blocking local filesystem calls are not preemptible.

Both paths check the destination lock and directory/file identities before the
final descriptor-relative rename. Prepublication failure preserves the previous
destination; ordinary temporary files are removed and verified resume chunks
are retained. A directory durability error after rename explicitly reports that
publication has occurred but durability is unknown; the destination may already
have changed. This command does not create a bundle delivery receipt or perform
automatic cache deletion.

#### Same-path git targets

SSH targets use the same physically resolved home-relative repository path on
both hosts: local `~/git/proj` maps to remote `~/git/proj`. Repositories outside
HOME cannot be registered. New records accept only `~/REL`; optional `--workdir`
must equal that computed path. Legacy absolute records remain listable, but
status/sync return `legacy-absolute` with remove/add guidance.

```bash
oms runtime backend target add cluster --ssh-alias cluster
oms runtime backend target list
oms runtime backend target status cluster
oms runtime backend target sync cluster
oms runtime backend target sync cluster --sha FULL_COMMIT_SHA
oms runtime backend target sync cluster --timeout 3600
oms runtime backend target remove cluster
```

Status makes one SSH call and returns the resolved remote absolute
`workdir`, `exists`, `is_git`, `origin_matches`, `head`, `branch`, `clean`, and
`untracked`. These host paths stay out of portable capsules and outbound logs.
Status is write-free with Git 2.15 or newer, which honors `GIT_OPTIONAL_LOCKS`;
older Git may refresh the index while inspecting it.
Sync moves code only through the project's network origin: push first. It
fetches locally before resolving the requested SHA, then fetches the remote
branch from its own origin and proves the requested SHA is on that branch. A missing checkout is
cloned at its registered path. If the requested SHA is older than the branch
tip, the clone is created and then refused as `behind`, with `before_sha` null.
An existing checkout must have a matching origin,
the same branch, and no tracked or staged modifications. Untracked files are
reported but do not block unless Git would overwrite them. Tracked type changes
are allowed, including directory-to-file replacements, provided the directory
contains no additional ignored or untracked files. Added paths and parent files
that would overwrite ignored or untracked data are refused, including rename
and copy destinations.
Older or divergent SHAs are refused; success requires exact HEAD equality.
A sync that would move HEAD is refused as `active-job`, naming the run in
`active_operation`, while a recorded `ssh-adapter exec --op-id` run (remote
experiments) is still running in that checkout on the current boot. Sync
judges op directories with exec's own reconcile helpers: a run with a result is
finished; otherwise it is live while its runner is alive with its recorded start
time or its command process group verifies the way reconcile verifies it, and
for two minutes after launch before its metadata exists. The check runs before
and again after the remote fetch. It is best effort: exec and sync
share no lock, and plain exec without an op id or scheduler-submitted jobs
leave no record to find.
JSON sync results include `before_sha`, `after_sha`, `ok`, and `reason`.
Full SHAs may be 40 or 64 hex characters; SHA-256 repositories require Git
support on both hosts. Target trees with filenames containing newlines are
refused as unsafe before SSH (exit 2), allowing portable line-based collision
checks without `xargs -0`.

Failure reasons are `unknown-target`, `missing`, `not-git`, `dirty`, `diverged`, `behind`,
`foreign-origin`, `wrong-branch`, `unpushed`, `auth`, `no-network`,
`would-overwrite-ignored`, `would-overwrite-untracked`, `legacy-absolute`,
`active-job`, and `timeout`. An unregistered name returns `unknown-target` and exits 2; `missing` means a registered checkout
is absent. Other target failures exit 3. Invalid command arguments or registry
data exit 2. Legacy records include the full fix command:
`oms runtime backend target remove NAME && oms runtime backend target add NAME --ssh-alias A`.
Origin identity compares
host/owner/repository across SSH and HTTPS, strips `.git`, folds host case, and
also folds GitHub owner/repository case. SSH config aliases compare literally.

Transport uses batch SSH with `-a -o ClearAllForwardings=yes` to disable agent
and configured port forwarding, normal host-key verification, a fixed script,
and quoted positional arguments. Status defaults to 120 seconds; sync defaults
to 1800 seconds. Both accept `--timeout SECONDS`, an integer from 10 through
7200. The selected budget applies to each local Git call and the SSH wait.
Remote clone, fetch, and merge use the same budget with `timeout` when available;
otherwise those remote steps are unbounded. A timeout reports
`reason: timeout` and `state_unknown: true`: the remote sync may still complete
after a timeout. Run `target status` before retrying.
Local Git receives `/dev/null` as stdin, disables terminal prompting, and starts
in a new session without a controlling terminal. OMS does not set
`GIT_SSH_COMMAND`, preserving Git's configured SSH selection, including
`core.sshCommand` and `GIT_SSH` for per-repository deploy keys.
Git subcommands receive `/dev/null` as stdin so they and their hooks cannot
consume the script. A fixed response sentinel separates login banners from
the result; missing or malformed responses fail closed.
Remote Git uses `GIT_OPTIONAL_LOCKS=0` and `GIT_LITERAL_PATHSPECS=1` so filenames
are treated literally; Git 1.8.3 or newer is required.
`OMS_SSH_BIN` overrides the SSH executable for test stubs. Authentication and
network failures are reported without fallback copying or agent forwarding.
There are no staging repositories or alternate checkouts. A timed-out operation
may leave partial Git state; retry refuses unsafe state and never cleans
it automatically. Concurrent syncs rely on Git's own locks and may refuse;
there is no OMS lock or scheduler-job gate. Sync while jobs run can mix code
under them; jobs should record `git rev-parse HEAD` in their outputs.

Delegated children remain limited to `target list`. Status/sync are checkout
management; `backend check remote --target NAME` stays offline and command
execution still reports “SSH target execution is not yet supported”.

The retained generic adapter contract specifies one JSON request on stdin.
A future producer must enforce this contract. The adapter owns authentication,
transport, isolation, cancellation, and cleanup. A response must bind the exact
`operation_id` and set boolean `accepted`. An accepted response must also carry
an integer `exit` in `0..255` and boolean attestation fields
`transport_authenticated`, `filesystem_isolated`, and `cleanup_confirmed`.
Missing, false, malformed, or operation-mismatched isolation attestations fail
closed with a runtime error. OMS still records these values as adapter claims—not
locally enforced facts. See `docs/examples/remote-adapter.sh`.

Every backend receipt separates:

```text
declared capabilities
enforced capabilities
unknown capabilities
```

A policy that is not actually enforced is never reported as a security
property.

## Migrating an existing install to capability profiles

Existing installs change nothing until opted in; see
[MIGRATION.md](MIGRATION.md#capability-profiles).

## Portable continuity capsule

```bash
oms runtime capsule export
oms runtime capsule verify path/to/capsule.json
oms runtime capsule import path/to/capsule.json
oms runtime capsule diff left.json right.json
```

A capsule carries only sanitized continuity:

- objective and scope
- criterion IDs, statuses, and evidence references
- blockers and warnings
- next action IDs
- content digests

It does **not** carry approvals, leases, commands, prompts, transcripts, raw
logs, patches, credentials, environment variables, machine paths, or remote
publication authority. Import is advisory and cannot modify task, plan,
approval, or Git state.

The latest validated import is projected as `continuity.latest_import` in the
TaskEnvelope and appears in `oms state`, `oms inbox`, and the session resume
hint. Its status is `current`, `head-diverged`, `state-diverged`, `unknown`, or
`invalid` after comparing the capsule's source HEAD and state digest with local
canonical state. The imported bytes never enter the canonical state digest or
satisfy an acceptance criterion. Malformed, digest-mismatched, oversized,
missing, or symlinked advisory imports are contained as `status: invalid` with
the non-sensitive reason `local-import-validation-failed`; they never make the
canonical task/evidence projection unavailable.

The capsule and `session-handoff` split one responsibility two ways:
`session-handoff` preserves **provider session continuity** — what one CLI's
session was doing, for the next session of that CLI on the same machine. The
capsule preserves **machine-independent project continuity** — sanitized
objective/criteria/evidence state that survives moving to another machine
entirely. An imported capsule is a reference candidate for the next session,
used only after the current Git state and local evidence are re-verified.

## Failure taxonomy

```bash
oms runtime failure catalog
oms runtime failure classify "verification failed"
```

Canonical codes bind failures to deterministic recovery metadata, including
whether retry, provider fallback, or context escalation is valid. Examples:

```text
provider_capacity       -> one explicit fallback
provider_timeout        -> resize task or budget
context_too_large       -> reduce context
context_insufficient    -> escalate context
contract_invalid        -> repair before provider call
verifier_mutated        -> reject patch
verifier_failed         -> analyze failure
scope_violation         -> reject patch
authority_mismatch      -> verify state
state_conflict           -> refresh and reconcile
remote_outcome_unknown  -> never replay the side effect
budget_exhausted        -> preserve partial state
```

## Stable and edge update channels

```bash
oms runtime release status
oms runtime release resolve edge
oms runtime release apply edge
oms runtime release resolve stable
oms runtime release apply stable
oms runtime release promote \
  --commit <full-commit> \
  --version <version> \
  --expected-manifest-digest <reviewed-digest>
```

`config/update-channels.json` distinguishes a reviewed `stable` commit from an
`edge` channel that follows updates. The default edge ref is `origin/HEAD`, so
it follows the remote's actual default branch without assuming its name is
`main`. An explicitly configured custom edge ref remains the chosen update
source. Applying edge uses the native update transaction, checks that the
fetched target still matches the resolved commit and is a fast-forward, and
preserves tracking for subsequent updates. Its suggested command is
`oms runtime release apply edge`.

Stable stays on the last explicitly promoted commit until a maintainer
promotes another full commit with the exact reviewed manifest digest.
Promotion uses a compare-and-swap check on that manifest and does not apply the
release automatically. Applying stable retains the exact commit pin.

When the manifest is absent, no stable release is invented: stable reports
`configured_ref: null`, `version: null`, `ready: false`, and
`apply_command: null`. Applying this unconfigured stable channel refuses
without fetching or publishing an update. Runtime doctor reports its state
inside the release view without treating the absence of an optional stable
promotion as a failure. An explicitly configured stable ref that cannot be
resolved locally still produces a doctor issue. Existing promotion history
is preserved when a manifest is present.

## ExperimentContract v2

`oms runtime experiment launch` replaces the standalone `research-runner` for
one pre-registered host command. Pass `--contract PATH` or the seven fields
`--question`, `--hypothesis`, `--prediction`, `--baseline`, `--metric`,
`--success`, `--change`, then `-- COMMAND...`. It streams command output and
returns the command's exit code. The registration lands in the ledger as a
`"status": "started"` row before the command runs; the finished row reuses its
id, so an interrupted launch stays visible. A launched `sbatch` records the job
id it prints for `oms run-reconcile`, except a cluster-qualified id (`-M`),
which stays empty because reconcile queries the local cluster. `--metrics` and `--file` select ledger inputs;
relative paths resolve from `--repo`. The existing run-ledger pre-flight gate
defaults to `fast`; set `OMS_RUN_LEDGER_CHECK_MODE=ml-smoke` when the project's
experiment contract requires ML verification. A project implementing only
`ml-smoke` retains that fallback. Recording `bash scripts/check.sh fast` or
`ml-smoke` runs that check once, without a duplicate pre-flight.
`--no-gate` requires a recorded `--reason`. `--dry-run` validates
without launching or writing the ledger. Conflicting contract overrides are
rejected. This is not a multi-arm study and does not infer compute permission.

```bash
oms runtime experiment template --output experiment.json
oms runtime experiment validate experiment.json
oms runtime experiment register experiment.json --id local-channel-ablation
oms runtime experiment run \
  --id local-channel-ablation --arm baseline --seed 0 \
  --metrics metrics-baseline-0.json \
  -- python3 train.py --seed 0 --metrics metrics-baseline-0.json
oms runtime experiment summarize --id local-channel-ablation
oms runtime experiment invariants experiment.json
```

For a collaboration pilot, register the [example peer consultation contract](examples/peer-consult-experiment.json)
after freezing the task manifest, provider versions, budgets and sampling plan.
Assign one seed per task and repetition, and run both arms from fresh copies of the
same revision. Record verified completion as 0 or 1 using the same acceptance
check. An unsuccessful task is a measured 0 when the measurement harness
finishes successfully. A broken harness produces a failed or missing measurement.
Count user relays, elapsed wall time, optional calls and required reviews
separately. Omit total tokens when any provider's usage is unknown.
A successful local-only task has zero optional calls.

The JSON summary includes `paired_metrics` for every declared metric. Each entry
lists the two measurements for the same seed and their treatment-minus-baseline
difference. The mean covers complete pairs only. Missing or failed measurements
are listed by seed and arm. A partial mean leaves the existing experiment verdict
subject to its full primary and no-regression coverage requirements.

### Native collaboration benchmark

See the [evaluation procedure](NATIVE-BENCHMARK.md) for the four smoke tasks,
held-out controls, resource counters and evidence behind peer utility.

The [example contract](examples/native-collaboration.json) defines one ordinary
development request. Pass only its prompt to the agent. Keep the acceptance
checks and treatment labels outside the session. Match repetitions by seed
in separate fresh checkouts. Use one contract per task and data source.

| Arm | Session | Optional peer | Observer | Setup |
|---|---|---|---|---|
| A | false | false | false | Native CLI in a clean profile without OMS |
| B | true | false | false | OMS session tracking, peer access disabled |
| C | true | true | false | Approved peer scope, `OMS_COLLABORATION_AWARENESS=0` |
| D | true | true | true | Same scope with awareness enabled |

Run the offline regression with no provider credentials or external calls.
The [mock replay](../crates/oms-runtime/tests/runtime_contract.rs) builds
observations for a simulated two-hour task and exercises the CLI evaluator.

```bash
cargo test --locked --offline -p oms-runtime --test runtime_contract matched_native_collaboration
```

For a separately authorized live study, change `source` to `live`, replace all
synthetic controls, preregister the arm order and up to 256 seeds, and freeze
the task, revision, tree, scope, primary model, effort, account cohort,
permissions, verifier, usage basis and caps. Include short tasks that need no
advice and tasks expected to take 30 minutes to over two hours. Include
compaction and resume where supported. End runs on acceptance, failure,
unsafe operation or budget exhaustion. Record unavailable configurations as
held. Do not trigger a paid fallback to complete an arm.

```bash
oms runtime experiment validate contract.json
oms runtime experiment evaluate contract.json observations.json
```

`validate` normalizes the ExperimentContract and supplies its digest.
`evaluate` checks the native fixture and compares observations offline. Neither
command starts a session, provisions access or writes benchmark state. The
input is an object containing an `observations` array. Each entry binds a
`record` to its `sha256` using [canonical JSON](../crates/oms-command-plan/src/json.rs).
See the mock replay for the complete record shape.

- Supply the contract digest, source, unique run ID, seed, arm, observed
  `features` booleans (`session`, `peer`, `observer`) and `controls`. Derive
  controls independently from each run. Hash the exact prompt bytes for
  `task_digest`. Omit the optional contract prompt for private tasks.
  Digest checks establish consistency. Independent evidence is required
  to confirm an actual launch and its configuration.
- Record the common acceptance outcome as `verified` or `failed`. Use `held`
  for interrupted or unmeasurable runs. Report test verification and
  regression separately, with elapsed seconds, first response latency,
  human interventions, recovery attempts and successes. Provide
  `recovery_attempts` and `recovered` as counts, or set both to null for
  unobserved recovery. Include each provider's physical calls, tokens and USD
  cost. Use null for missing token or cost measurements.
- Independently label opportunities across all arms using the same evidence
  criteria, including opportunities where the agent continued locally.
  Record each once with an elapsed second and state `local`, `called` or
  `applied`. Link each call to at most one opportunity. Classify every peer
  call as `useful`, `unnecessary` or `unknown` and count distinct resolved
  blockers. Supplying zero calls carries no penalty.
- For cross-provider timing, add `metrics.primary_provider`, plus `provider`
  and `second` to each `metrics.peer_calls` entry. Use the same provider IDs
  as in `metrics.providers` and the elapsed second when the call started.
  For example, a call to a different account on the primary provider counts
  toward peer activity only. When provider identity is missing, external
  call counts are unknown. A missing external start time leaves its window
  counts unknown. Records without these optional fields still work.

Read per-arm sample counts and means alongside matched per-seed deltas in
`comparisons`. B−A measures passive overhead, C−B the effect of peer access
and D−C that of awareness. Rates are averaged per task. Recovery rate includes
only tasks with a recovery attempt. Check `recovery_attempts` and `recovered`
to distinguish zero attempts from missing evidence.

Use `pre_compaction` and `post_compaction` around the first recorded compaction.
An event at the boundary belongs to the latter. `after_30m` and `after_2h`
include events at or beyond 1800 and 7200 seconds respectively. These windows
overlap. For each window, read `*_opportunities` alongside `*_call_rate` and
`*_applied_rate`. Both rates use opportunity time and divide by all opportunities
in that window. An earlier question can lead to a later `*_external_calls`
entry, which uses the actual call start time. A window reached with zero
opportunities has a count of zero and undefined rates. An unobserved window
contributes no sample.

`after_30m_task_success` and `after_2h_task_success` describe the final outcomes
of runs that reached those durations. Matched deltas include only seeds where
both arms reached the threshold. Check overall success and elapsed time too,
since a faster arm may finish before the window. Missing, held and known
over-budget cells remain visible and excluded from pairs. Unknown quality or
partial provider totals leave the affected rates or totals unavailable.
Mock observations cannot be pooled with live observations and give no estimate
of live provider performance.

### Offline writer comparison (AE-08)

The [AE-08 example](examples/ae-08-matched-experiment.json) retains the pilot's
top-level consultation hypothesis. Its typed `matched_fixture` fixes consultation
to `off` in both arms and compares `max_writers` 1 (baseline) with 2 (treatment)
for seeds 0, 1 and 2. The historical counters lack seed, revision and review-floor
bindings, and fixed-2 uses a scripted barrier. Those counters cannot supply
observations for this contract. The [native shadow test](../crates/oms/tests/native_entry_contract.rs#L4647)
produces one synthetic pair for its own contract using seed 0 and the fixture's
measured controls.

From the repository root, validate the example and, if you have observations for
it, evaluate them. Replace `/path/to/observations.json` with an existing JSON
file containing an `observations` array. Both commands are read-only.

```bash
contract=docs/examples/ae-08-matched-experiment.json
oms runtime experiment validate "$contract"
oms runtime experiment evaluate "$contract" /path/to/observations.json
```

Validation prints the normalized contract with digest
`0c829454d6dcceca004f82b749fc3ffdfcaf4c01abe90ed52c9866e08a3bc461`.
Each observation binds a `receipt` to its canonical `receipt_sha256`.
Evaluation accepts at most one receipt per declared arm and integer seed. It
checks the contract digest, arm's writer limit, exact controls and stop rule.
Controls cover the task and scope digests, starting revision and tree,
acceptance criteria, review floor, routes, effort, budgets and consultation.
The receipt's `producer_evidence`
names a source and includes the receipt without `producer_evidence` as its
`record`, with a SHA-256 of that canonical record. These checks establish
consistency. Verifying that the producer followed the declared controls requires
independent evidence.

Read `arms` for outcome counts. With `measurement_valid: true`, verified
completion is 1 for `verified` and 0 for either `failed` or `held`, which the
report counts separately. An absent receipt or invalid measurement counts as
missing. For each metric, `n` counts complete seed pairs. Read the raw
treatment-minus-baseline deltas and their mean alongside `missing_reasons`.
An `all_role_tokens` pair requires the same nonempty usage basis, complete
coverage, finite nonnegative totals for every routed role, no missing roles and
zero unattributed calls in both arms. With no complete pairs, the mean is null.
The deltas describe the supplied receipts only. Causal effects and paid-provider
performance remain unknown (`live_results: "unknown"`). Neither command
registers the contract, authorizes a run or promotes a writer policy.

### Remote experiment runs

A registered experiment can use an approved target and an execution snapshot:

```bash
oms runtime backend target approve cluster
oms runtime exec-snapshot create
# Use the snapshot_sha256 returned above. Code must already be present remotely.
oms runtime experiment run --profile remote \
  --id local-channel-ablation --arm baseline --seed 0 \
  --target cluster --snapshot SNAPSHOT_SHA256 \
  --run-id experiment-run-baseline-0 \
  -- sh -c 'python3 train.py --seed "$OMS_EXPERIMENT_SEED" --metrics "$OMS_EXPERIMENT_METRICS"'
oms runtime experiment reconcile --run-id experiment-run-baseline-0
oms runtime experiment summarize --id local-channel-ablation
```

The command runs in the target's snapshot-checked checkout. OMS supplies
`OMS_EXPERIMENT_METRICS`, `OMS_EXPERIMENT_RUN_ID`, `OMS_EXPERIMENT_ID`,
`OMS_EXPERIMENT_ARM`, `OMS_EXPERIMENT_SEED`, and `OMS_EXEC_SNAPSHOT_SHA256`.
The metrics path is a fresh sidecar in that durable operation's private result
directory. The command must wait for computation to finish and write a regular
JSON metrics object there (at most 64 KiB). Missing, reused, or symlink sidecars
are refused. Training stdout goes to the operation's existing bounded diagnostic
log; the result channel contains one JSON bundle binding metrics to the contract,
run, arm, seed and snapshot. No per-file SCP or archive extraction is involved.

Before SSH, the existing experiment run stream records the launch intent and
consumes one run from the contract budget. An interrupted caller does not free
that budget while its remote operation may still be active. By default the run
ID is derived from the exact contract, target approval fingerprint, snapshot,
arm, seed and command. An explicit `--run-id` must start with `experiment-run-`
and have at most 64 characters. Reusing an ID with different inputs refuses;
repeating an unchanged request reuses the existing durable operation and does
not relaunch an unknown or running command. A deliberate new attempt uses a new
run ID and consumes another run.

The existing SSH owner may return `running` or `unknown` (exit 75). That response
is pending execution evidence, not experimental completion. `experiment
reconcile` queries the recorded operation without accepting a new command. It
validates the target approval fingerprint, execution metadata and result identity
before appending an updated row to the same run stream. Repeated terminal
reconciliation is local. Valid results record `metrics_digest`,
`result_bundle_sha256`, `execution_operation_id` and `execution_receipt`; malformed
or mismatched results are terminal `invalid_result` (exit 3). Summaries use the
existing metric, seed and invariant requirements. A transferred, correctly bound
number still requires the project's scientific checks and parent review.

This path currently requires the project's common checkout. Local-only
`--metrics`, `--allow-existing-metrics`, `--worktree`, `--image`, `--adapter` and
`--timeout-seconds` refuse for remote experiments. It reuses the existing SSH
owner's launch/reconcile waiting behavior; it does not add client-side deadlines,
remote execution time limits, or cancellation semantics. Generic `backend run
remote`, Slurm job submission/monitoring, arbitrary multi-file result manifests,
and GPU isolation are not implemented by this bridge. In particular, a successful
`sbatch` exit is submission evidence only: this command must not be used to mark
the queued job as a completed experiment.

### Contract and comparison semantics

A contract fixes:

- falsifiable question, hypothesis, and prediction
- baseline and one intended independent change
- controlled variables
- exact seeds
- primary and secondary metric directions
- minimum primary improvement
- optional noise band (`success.noise_band`): `{"mode": "fixed", "delta": D}`
  or `{"mode": "baseline_stdev", "z": Z}`. A gain must clear the larger of the
  minimum improvement and the band; `baseline_stdev` uses the spread of the
  repeated baseline seeds, and with fewer than two seeds the verdict stays
  inconclusive. This OMS gate is an adaptation motivated by RRSI's
  stability-aware selection. RRSI's §3.3 rule compares a candidate score with
  the best observed score minus a delta; it does not define this OMS minimum-gain
  threshold over a fixed baseline ([RRSI, §3.3](https://arxiv.org/html/2609.24972v3)).
- no-regression tolerances
- invariant commands
- optional `budget`: `{"runs": N, "gpu_hours": H, "final_evals": K}`, any
  subset. It is part of the contract digest. `experiment summarize` reports
  `runs` as `used`, `reserved`, `remaining` and `limit`. Before a run starts,
  `experiment run` and `experiment launch --contract` take the state lock,
  count used + reserved again and append a `reserved` row (run id, time, pid,
  host) to `.oms/experiments/budget-reservations.jsonl`; only then does the
  command start, so runs started at the same time cannot all pass the
  remaining budget. When the run ends a `settled` row turns the reservation
  into a used run, or `released` when it ended without any record (the ledger
  or the backend failed, a timeout, an interrupt); a command that ran and
  exited non-zero is a recorded run and stays used. A launch counts once the
  run ledger holds its row. Once used + reserved reaches the limit another run
  is refused unless `--reason TEXT` is given; the reason is recorded on the
  reservation and, for `experiment run`, on the run row. A run already going
  is never cancelled. A reservation older than an hour whose process is gone
  (same host, no such pid) is listed under `runs.stale` as `stale
  reservation: ...`, is not counted, and is never deleted; a reservation from
  another host cannot be checked and keeps counting. This is OMS's own usage
  ledger, not a Slurm reservation: it does not hold nodes, and was not checked
  on a real Slurm cluster. `gpu_hours` is the sum of `gpu_hours` in the
  `oms run-reconcile` usage rows of jobs the run ledger tags
  `experiment=ID` (`experiment run`; `experiment launch` carries no id, so its
  jobs are not attributed), `null` when none is reconciled, and reported, not
  enforced. `final_evals` stays `used: null`: no evaluation on a final split
  is recorded on this branch; the `run-ledger` test-split count change
  (branch `oms/run-ledger-test-split-count`) would supply it. Nothing is
  estimated.

`oms runtime experiment sweep plan FILE` enumerates a hyperparameter grid
without running or submitting anything. The file is
`{"grid": {"lr": [0.001, 0.0003], "depth": [4, 6]}, "seeds": [0, 1, 2],
"fixed": {"model": "gnn"}}`. Each combination is one cell whose id
(`cell-<12 hex>`) is derived from its parameters alone, so the same
configuration keeps its id across plans; a value listed twice on an axis is
reported and counted once. `--emit tsv`, `--emit hydra-overrides` or `--emit
sbatch-array` prints the runs (cell x seed) as text for a job script, the last
with a `#SBATCH --array` line and one `INDEX<TAB>CELL_ID<TAB>OVERRIDES` row per
task. The plan notes that the best of N configurations is expected to look
better than it is and that few seeds leave differences inside noise. It is an
enumeration only: there is no search, no pruning, and the two-arm contract and
its verdict are unchanged. Limits: 16 parameters, 5,000 cells, 20,000 runs.

A run refuses a pre-existing metrics file by default so stale output cannot be
silently attributed to a new command. `--allow-existing-metrics` is explicit and
still requires the file fingerprint to change. Summaries are `supported`,
`not_supported`, or `inconclusive`; missing seeds, no-regression metrics, or
required invariant results keep the verdict inconclusive.

This supports an inference-time improvement loop: state a falsifiable
hypothesis, compare a fixed baseline and candidate under the same contract,
verify the resulting execution, then have the parent review and adopt any
change. The comparison is only as strong as its controls and receipts; it does
not create an independent holdout or an operating-system sandbox. Static
invariants describe properties checked by their declared commands, while
executed feedback describes observed outcomes under the recorded run. Model
judgments can help explain or propose a change, but agreement between models
and a model's stated confidence are advisory signals, not substitutes for
either kind of check. Intrinsic model confidence is also not a calibrated
probability of success. These are different evidence sources, not a single
ranked scale. This is an OMS workflow proposal informed by the
[RSI survey](https://arxiv.org/abs/2607.07663), not a claim that OMS has
measured scientific improvement.

Experiment comparison identity includes the normalized `success` criteria and
`invariant_pack` as well as controls, metrics, and seeds. A comparison that
changes its success threshold or invariant definitions is not like-for-like.

## Effectiveness telemetry

```bash
oms runtime benchmark show
oms runtime benchmark snapshot
oms runtime benchmark compare before.json after.json
```

The snapshot uses existing content-free receipts to report evidence coverage,
risk, success rate, durations, token/cost fields when present, context bytes,
skill-evaluation trigger errors and baseline/treatment task-pass deltas.
`success_rate` and verified/failed counts cover explicit verification receipts,
not artifact creation or provider completion. `call_outcomes` reports recorded
provider operation completion separately from `review_outcomes`; each model's
`completion` has the same boundary. A completed call does not prove a correct
answer. Delegations without an explicit verification mode remain unknown for
verification, including legacy rows. Local synthesis and review-outcome copies
do not add provider usage; an explicitly requested provider synthesis does.
Context metrics cover at most the latest 1,000 manifests by `generated_at`,
not hash filename or filesystem modification time. The snapshot reports
`context.sample_limit` and `context.selection`; these are sample totals, not
lifetime totals. Missing, invalid or timezone-less timestamps rank last, with
filename tie-breaking. Reading timestamps scans all manifests, but retains
only the bounded sample in memory.
The legacy `useful_work_efficiency` field is null and excluded from comparisons:
adding seconds, tokens and arbitrary event weights did not measure efficiency.
Compare like-for-like tasks using separate quality, time and cost evidence.
Its `models` table groups attributable
artifact rows by `provider/model`: a transport-confirmed model (Claude
`modelUsage`), an explicitly selected model, or a Codex configured-default
inference, with source counts kept beside the result. Multi-model/fallback
operations remain in operation totals but are excluded from per-model results
because their combined cost, duration, and outcome cannot truthfully belong to
one model. Anonymous provider-default routes also have no row. The table shows
calls, verified/failed counts, success rate, tokens, cost, and mean duration,
so a routing choice can be argued from outcomes rather than from a table
someone maintains. `oms skill-forge eval --record` is the
only writer for those skill metrics; it stores aggregate outcomes and command
digests, not prompts or output. The snapshot explicitly marks metrics that
cannot be inferred mechanically, such as escaped defects, human corrections,
false refusals, reverted lines, and duplicate work. Once recorded through the
existing manual-outcome path, `benchmark compare` includes their deltas beside
the mechanically collected metrics.

Benchmark model totals are null when unmeasured, with per-metric sample counts;
partial input-only usage is not a total-token measurement. `delegation_context`
groups preparation time, orientation/prompt bytes, usage and mechanical check
outcomes by context mode. Its matched cohorts require the same task/verifier/cap
digest, base, provider, attributable model and effort. Missing identity, fallback,
dry-run and no-verify calls cannot support that comparison. Even matched cohorts
are observational, not causal savings or a reason for automatic model routing.
Structured provider usage includes cache tokens exactly once: Codex input
already includes cache, while Claude cache reads/writes are separate. Missing
cache accounting leaves totals unknown; legacy receipts without usage detail
retain their historical token count and are not fully comparable. Provider
process completion alone is not test verification: new no-verify/dry-run
delegations do not increase verified outcomes in model or overall summaries.
The artifact reader shares one output-section selector for tokens, model, cost
and structured usage. Prompt examples, repair prompts and verifier logs are not
measurements. Previously cached rows/snapshots are retained, not retroactively
rewritten. Snapshots label `measurement_basis`; `compare` calculates affected
rate/usage/duration deltas only when both snapshots carry the supported
`provider-calls/explicit-verification-v1` basis. Missing, malformed, unsupported
or different bases preserve the supplied `left` and `right` values and produce
`delta: null` with a reason.

These comparisons also require positive integer sample counts on both sides:
`decided_outcomes` for success rate, each usage/duration metric's `count`,
`skill_evals.count` for its task-pass delta, and `manual_outcomes.count` for manual
metrics. A manual metric also requires a valid `unknown_metrics` list that does
not mark it unknown. Missing or unmeasured coverage produces `delta: null` with
a reason, including a zero total with no outcome or skill-evaluation records.
An observed zero remains comparable, and differing positive sample counts still
permit an observational aggregate delta. Acceptance and context comparisons keep
their existing contracts.

These checks do not establish equivalent tasks or causal improvement. Duration
still uses provider-call samples when available and otherwise falls back to
lifecycle-event samples; the shared snapshot basis does not identify that source
choice. Inspect the underlying receipts before treating time differences as an
effect of the harness. The paired-task protocol remains separate follow-up work.

Skill changes can be evaluated before adoption with the additive candidate
comparison mode, for example:

```bash
oms skill-forge eval oms-example --suite path/to/skill-suite.json \
  --candidate candidates/oms-example --allow-host-commands --json
```

The candidate is compared with the active version using the same suite bytes;
both arms enable the skill. The explicit host-command flag remains required.
The evaluator checks the current and candidate skill bundle bytes, suite bytes,
and `skill-lifecycle` implementation bytes before/after execution. It records
content-free digests and aggregate results, including `comparison.mode`,
`comparison.baseline_sha256`, and `comparison.treatment_sha256`. This does not
freeze external router, task, or verifier commands, and does not establish an
independent evaluator, holdout, or OS sandbox. Evaluation does not install or
promote the candidate: parent review and existing adoption controls still
apply. This staged evaluation follows the motivation of
[SkillsBench](https://arxiv.org/abs/2602.12670); OMS has not measured scientific
or general task improvement from it.

Model-only call, ask, review, or synthesis completion is advisory evidence; a
successful provider operation does not by itself verify a requirement. Use the
existing command-backed verification receipts and parent review/admission path
for execution evidence and adoption. Proposed experience graphs, automatic
skill promotion or evolution archives, and adaptive routing remain future work;
they are not current runtime behavior.

## Optional interoperability adapters

The stdio MCP server keeps its established tools and operations. MCP Tasks is
an opt-in view of existing peer operations and session-bound asynchronous
consultations. [Grant-backed tasks](NATIVE-PROTOCOLS.md) use the same reservation,
cancellation and result acknowledgment as the CLI. It is advertised only for protocol `2026-07-28`, and
only an individual request declaring `io.modelcontextprotocol/tasks` receives
a task handle. There is intentionally no unscoped task listing.

Provider work uses the CLI by default. Antigravity also has an opt-in,
read-only ACP path without model pinning. The OMS app-server read adapter
is retired. Its legacy opt-in fails explicitly, never silently falling back.
Native model discovery and MCP graph presentation are unaffected.

See the harness interoperability reference for the exact opt-ins and wire
boundaries. State, inbox, and runtime profiles remain available through the
existing CLI and MCP tools without a separate HTTP bridge.

Model routing should remain simple until this evidence exists. The core does
not turn provider names into an unvalidated learned scheduler.

## Migration policy

Simple state reducers move to the core only after differential and crash tests
pass. Patch admission, landing, commit publication, and Draft PR intent remain
the final migration candidates.

Non-goals: a standing daemon, a new authoritative database, a micro-DAG for
every tool call, and an always-on multi-agent swarm.

## Verification

Current verification lives in the native Rust suites and the retained capability
installer smoke test:

- [Runtime contracts](../crates/oms-runtime/tests/runtime_contract.rs) cover the
  parser/router, context, backend readiness, budget and capability planning.
- [Native runtime producer tests](../crates/oms/src/services_runtime.rs) cover
  supervision, cancellation, logs/receipts, release and target adapters, including
  the fake-runtime Apptainer fixtures described above.
- [Public entrypoint contracts](../crates/oms/tests/native_entry_contract.rs)
  exercise native dispatch without a Python interpreter.
- [Capability install smoke](../tests/install-profile-smoke.sh) covers the
  capability installer entrypoint.

Use the [affected-check workflow](../CONTRIBUTING.md#verify-and-publish) for a
committed change. These fixture locations describe coverage; they do not establish
that a particular checkout passed CI or that a real Apptainer host enforces every
requested isolation policy.
