# Native task command

This workspace crate implements the active `agent-task` packet over the
existing `.oms/task/current.md` and adjacent `archive/` records. The root
CLI routes it through `ControlServices::task` and `run_with_io`; installation
is owned by the native lifecycle component.
There is no Python or Bash implementation bridge. Bash is invoked only for
the user's stored Verify command, with its declared `bash -c` semantics.
The packet is a resume note; `agent-plan` owns execution tasks, claims and
review state. Closing archives the packet and observes the journal without
copying the outcome into shared memory by default. Explicit
`OMS_AGENT_TASK_CLOSE_MEMORY=1` queues a `task_close` proposal for memory review;
it becomes eligible for provider context only after acceptance.

## Public command and internal consumers

`owns`, `usage`, `run_with_services`, and `run_with_io` cover `path`, `init`,
`show`, `context`, `status`, `update`, `append`, `verify`, `rotate`, and `close`.
The [command help](src/usage.txt) describes the available options,
including status JSON, stdin append, source-session hashes, same-repository
`--issue` binding, all loop fields, goal-replacement consent and verification
skip reasons. `run` is a read-only convenience: mutation requires the real
injected services.

The native writer preserves unknown packet bytes and section ordering.
`packet` exposes the pure metadata, section, append, pruning, receipt, stale
and verification-contract operations for native callers.

| Native API | Consumer |
| --- | --- |
| `projection::progress_tail`, `lifecycle::lifecycle` | Bounded progress history for task status |
| `assignment::{validate,resolve,validate_collaboration}` | Plan proposal validation, reviewed assignment resolution and panel recommendations |
| `parent_guard` | The autonomy command checks the same mutation boundary as the task CLI |
| `observe::{scan_text,version,fingerprint,lock_digest,note_lines}` | Verification output, tool versions and lockfile fingerprints |

The [runtime](../oms-runtime/src/projection.rs) reads its task envelope from
the task packet and the canonical status snapshot. Original JSON
number spellings, unknown object fields and WTF-8 strings are retained by the
JSON adapters. Assignment validation rejects controls and transport aliases;
an explicit assignment overrides all route defaults, including empty models;
only when it has no `model` key and names the operator's provider do its absent
`model`, `fallback_model` and `reasoning_effort` keys come from the operator route.
No adapter authorizes acceptance, provider launches or task execution.

## Parent service contracts

`services::Services` is an explicit in-process dependency, supplied to
`run_with_io` by the parent CLI. Its methods return the crate's typed `Result`.
No implementation in this crate duplicates another domain's writers.

| Method | Arguments and required producer/result |
| --- | --- |
| `state_repository` | Fresh physical work root and interruption flag; return the registered canonical state root using native scratch-worktree validation. |
| `begin_reference` | State root and actual packet path; start the real local `agent-task` operation and return its owned `ReferenceOperation`. |
| `ReferenceOperation::validate` | Under the canonical packet lock: operation name, original argument bytes, target, before/proposed packet bytes and source-session hash. Validate live managed-reference spellings, capture ownership/indexes and evidence namespaces before any publication. |
| `ReferenceOperation::finish` | Actual exit status after releasing the packet lock. Preserve terminal no-write refusals. A failed or interrupted operation must remain unresolved; Drop must stop/reap only its owned monitor generation. |
| `observe_journal` | `JournalObservation` with repo, actual source path and typed update/verify/close operation; only close supplies passed/not-verified from pre-archive freshness. Inject `oms-command-journal`'s native source observer. It derives the existing journal payload, stable source ID, correlation, decision, blocker and next-action fields, and owns journal admission, dedupe, locks and projections. |
| `promote_memory` | `MemoryOutcome`: project repo, agent bytes, canonical outcome text, `task_close` source tag, task identity and actual pre-close verification status. Inject `oms-command-memory`'s native project-append API. It owns memory source/provenance, scrub, locking and indexing. |
| `observe_failure` | Actual command bytes, exit and bounded summary; record a nonzero verify failure after its outcome note, or resolve the command's failure only after the successful verification receipt is accepted. Return only intended advisory stderr bytes. |
| `observe_verify` | Repo and at most the last 16 MiB of actual merged command output; call the native `observe` adapters and return advisory note lines and zero-test runner names. Version collection uses the parent's bounded read-only process owner; `fingerprint` takes a concrete version-probe callback. Failure drops observations, never fabricates a verdict. |
| `skill_contracts` | Repo; return read-only name/command hint rows. These commands are never executed at close. |

Reference/state service absence refuses mutation. Missing journal/memory
producers produce the existing explicit degradation warnings; they never claim
that an event or memory note was recorded. Journal suppression and recursion
guards retain the shell environment contract. Verify-observer service wiring
and version collection, failure-ledger and skill-contract producers remain
parent connections. Output recognition, arbitrary-size counts, native uname,
lock hashing (8 MiB per file, 64 files) and note assembly are implemented here.

`run_with_io` streams merged command stdout/stderr to its output writer, in
the explicitly selected repository directory, even when the default task
belongs to an enclosing Git root. User commands inherit stdin/environment.
The parent supplies interruption plus an optional observed HUP/INT/TERM
number. The crate forwards that signal to the owned process group, permits
500 ms for termination, then kills/reaps remaining owned processes. It never
installs handlers or changes global cwd/environment. No deadline is invented
for the user's verification command.

## Durability, concurrency and interruption

| Written record | Second call / interruption residue |
| --- | --- |
| Current packet, metadata, section or note | Uses `oms-lock`'s exact legacy file-lock spelling and `oms-safe-fs` atomic replacement. Concurrent cooperating calls serialize and re-read. A kill before publication leaves the old complete packet and possibly a private staging file; after rename it leaves the complete new packet. Publication/durability errors require reconciliation, not blind retry. |
| Append receipt | Note and raw-input digest receipt publish together. Exact replay preserves packet bytes, even at 256 receipts. Conflicting, duplicate, malformed or excess receipts refuse before publication. A second call cannot publish only the note or only its receipt. |
| `.oms/.gitignore` | Best-effort exclusive initialization with the canonical `*` body. Existing files are preserved. A kill can leave created private directories or its own staging file. |
| Archive | Closed metadata is atomically published before a descriptor-relative no-replace rename. Concurrent calls cannot overwrite an archive; a name collision takes a numeric suffix. A kill can leave a complete closed current packet before rename, or a complete archived packet after it. Both directories are fsynced where supported. |
| Rotation successor | Archive publication precedes new current-packet publication. A kill between them leaves the prior closed archive with no current packet. No successor is implied until its own publication succeeds. A replacement note is a separate operation with a task-identity comparison; interruption may leave that note absent and returns failure. |
| Verification | Snapshot sets active under lock, then the user command runs unlocked. Outcomes compare task identity; successful receipts also recheck command digest and fresh Git state. Rotation or a changed contract cannot give its successor a pass. Interruption leaves active state and no successful receipt. A successful run preserves the source's two Verification bullets before setting verified. |
| Memory and journal | These are written only by the injected native producers. Opt-in memory proposals precede close/archive, and journal close follows archive. A kill between those domains can leave memory without an archive, or an archive without its journal observation; their existing producers own dedupe/reconciliation. This crate does not claim cross-domain atomicity. |
| Reference lifecycle/monitor | Owned entirely by the injected reference service; a kill or unproven monitor shutdown must preserve unresolved operation evidence. Membership or an operation record grants no new authority. |

Failure-ledger observation is advisory. A zero exit reaches resolution only
after task identity, Verify command and Git-state checks and final receipt
publication succeed. Rotation, a changed contract or repository, or refused
publication leaves the command's failures unresolved; skipped verification
does not observe the failure ledger. A failure to observe the ledger cannot
grant or revoke task verification. Interruption after receipt publication can
leave the advisory failure unresolved because these writes are not one
transaction. Resolution retains the existing command-fingerprint scope;
task/attempt-specific recovery lineage remains unproven.

Canonical packet reads refuse symlinks, multiple hard links, foreign owners,
non-regular files, changed generations and records over 32 MiB. The existing
scrubber checks note/section inputs and context, including matching ambient
values. Context retains its 6000-byte default body budget, per-section shares,
newest accumulating entries and stable truncation marker. Loop note/current
caps retain their environment overrides; zero note bytes appends no bullet,
zero current-bullet cap disables pruning, and zero context bytes emits no body.

## Compatibility detail and integration boundary

On an unborn Git repository, [state_fingerprint](src/git.rs) produces the
single line `unborn`. Other unresolved Git references return errors. A
malformed receipt remains stale until the task passes a new verification.
Unsafe or unavailable Plan evidence yields an unknown lifecycle.

The [root dispatch](../oms/src/main.rs) uses [task services](../oms/src/services_control.rs)
for reference ownership, journal observation and opt-in memory proposals.
Other hosts must supply the same service contracts. The
[task contract tests](tests/task_contract.rs) cover the packet lifecycle,
verification failures, issue binding and stale status.
