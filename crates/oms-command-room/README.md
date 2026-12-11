# oms-command-room

The native room adapter exposes `owns`, `run` and `run_with_services`, backed by
`Room`. `owns` accepts malformed argv for this command family. Room creation is
`new` at the CLI and `Room::create` in process. Membership, scope declarations,
updates cursors and acknowledgments confer no approval or admission authority.

`tests/room_contract.rs` exercises ownership/help, creation/show/join/send,
`updates --after` boundary semantics, explicit idempotent acknowledgment, scope
validation/clear and `LocalServices::state_repository`. Every scenario runs in
an isolated child environment and a unique canonicalized initialized Git
repository. Its empty operations read guard is a test fixture only.

## Wave 3 integration

`Services` is the parent-owned boundary for canonical shared repository
resolution, provider names, current Claude identity, a consistent operations
projection and app delivery. `LocalServices` uses a fixed Git root query and
native provider normalization; no Python/script runtime is called. It refuses
recognized managed scratch roots outside a child session and inherited Git
redirection. Current Claude identity, operations and delivery remain unavailable
by default. Production must supply real producers via `run_with_services`.
Operations guards must fence concurrent lifecycle writes through publication,
with room-before-producer lock ordering. The tests keep those unavailable
services fail-closed and inject an empty read guard for local lifecycle cases.

The installed native `oms room` entry and panel room calls now supply the
compiled collaboration services. Operations are projected through the canonical
producer while holding its writer lock, in original creation order; the guard
also checks the snapshot before room publication. Shared-state resolution uses
the same explicit state-root contract as the control plane.

`bind --participant MAIN --native-session ID --attempt ATTEMPT` is an explicit
Main resume. It keeps the participant, its enrollment, ownership, scopes and
acknowledgments, and only rebinds the native session to the working panel
attempt. Under the participant's delivery lock and then the Room append lock it
validates the current binding, the exact terminal previous attempt and one newer
working attempt for this participant, Room and provider, each with its session
digest. The operations guard remains pinned through publication. Joined
descendants refuse the resume, and so does any attempt of this Main started in a
sealed predecessor Room: a resume never spans a rollover; launch a fresh Main or
use `oms panel --swap-main PROVIDER`. Unread mail then reaches the resumed attempt once,
acknowledged mail stays consumed, and the previous attempt delivers nothing even
though it shares the participant and native session. Replay is idempotent and a
rollover carries the binding. Desktop ownership then follows the bound attempt
alone: its terminal predecessors do not veto, while its own end or absence does,
and a newer attempt started before the rebind proves nothing. Plan accepts the
resume `bind` as the participant's canonical lineage within one Room. This
release proof grants no usage settlement, whole-tree cleanup, team admission or
publication authority. Stored `main-resume` events, which moved the Main to a new
participant, stay readable; new ones are refused.

Delivery reads one fresh snapshot of the resolved Room. `deliver` rechecks the
selected participant's enrollment, native consumer, provider, role and resumed
attempt there and withholds delivery, without a cursor, when any changed or when
a resumed participant is bound to an attempt other than the caller's own
`OMS_PANEL_MAIN_ATTEMPT`. The hook holds the participant's delivery lock from that
snapshot through cursor publication. Locks are always taken in one order: the
session cursor lock, then the participant delivery lock, then the Room writer
lock. Normal delivery settles a sealed rollover first and refuses an
uncarried successor; `show --exact` still reads it. A rollover seals only after
the successor reflects the predecessor as read under its writer lock.

Call completion reaches Main as mail. `record_call_result` appends the
panel's sealed `call-result` and, in the same locked batch, a `result-<call>`
handoff from the call to its parent Main whose text (`Call exit=N task=...
verify=... artifact=...`) derives only from that event. Replaying the sealed
event appends nothing, so the panel's pending retry (next dispatch, or a
lifecycle tick that runs the wake callback) delivers once after a kill between
seal and append. Ordinary delivery fencing then picks the reader: a resumed
attempt, never its predecessor, and after a rollover the successor's Main,
never the sealed Room. `updates` and `ack` apply the same fence with the
caller's `OMS_PANEL_MAIN_ATTEMPT`. The notice stays unread, and the call's
status `read` false, until Main acks it; a rollover carries it under the same
id even after the call left (replayed as join, notice, leave), and a reader
whose cursor already passed it in the predecessor does not get it again. Delivery is
at-least-once under that stable notice id: an unacked notice may reach the
same attempt again after a rollover, and readers dedupe by id. A
call whose parent has left keeps only the structured result.

Room publication uses the existing native Codex/Claude notification producers.
Codex targets its saved receiver; Claude requires the enrolled recipient and
explicit `--wakeup` authority, and its intent rechecks the captured native
receiver under the append lock. Submission, uncertainty, turn identity, persistence
and UI-observation fields pass through unchanged. An acknowledgment is not proof
that an agent consumed the text or that the user approved it. The library's
`LocalServices` defaults, and a bare binary without validated source metadata,
still refuse integrations that have no producer. Tests do not send live messages.

Panel result notification uses the saved Codex receiver without granting Claude
wakeup authority. Panel publication finalization retrieves the exact raw receipt
through the plan producer's existing gate/push/CI and target-reachability checks,
using the required SHA-256; a commit alone never becomes a receipt.

No room production writes changed in W2. Existing room logs use locked append;
a second caller revalidates under the lock. A kill can leave an incomplete tail,
which subsequent writes refuse pending reconciliation. The CURRENT pointer uses
atomic publication; interruption can leave its private temporary file. Updates
are reads, not acknowledgments; repeated ack deduplicates consumed identities.
Test fixtures use unique temporary roots and non-panicking removal; a killed
test may leave its private temporary repository.

## Scoped append and polling optimizations

`append_batch_at` stages carry rows and validates each against earlier staged
rows while retaining producer guards through one locked append write and data
sync. A validation failure publishes no staged rows. Concurrent cooperating
writers revalidate after acquiring the same lock. A kill during publication can
leave a complete prefix or incomplete final turn; prior bytes are preserved and
incomplete evidence still requires reconciliation.

Cached snapshots read only appended JSONL on growth after checking the first
256 bytes and prior cursor boundary. A polling reader retains its descriptor:
unchanged ticks perform metadata checks without byte reads, JSON parsing or
new delivery allocations. Replacement, truncation or changed boundaries reload
the stream; cursors still refuse stale generations. The 50 ms poll cadence and
read-only cursor contract are unchanged. Polling never creates log/cache files.

Outbound scans reuse one bounded process-environment snapshot via `OnceLock`.
Append scans original text before truncation and avoids a redundant text scan
when the published text is identical; metadata and changed text still pass the
clean-content boundary. Embedders must establish their environment before the
first outbound scan.

The `src/storage.rs` unit module measures idle and incremental read bytes and covers
replacement, malformed tails and file-size boundaries. the `src/core.rs` unit module
covers staged refusal and append idempotence; these are the previously untested
private storage/batch paths. Existing `tests/room_contract.rs` remains intact.
