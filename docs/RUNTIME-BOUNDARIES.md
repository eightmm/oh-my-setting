# Runtime boundary proposals after #969

Proposed changes only. See the [caller audit](RUNTIME-AUDIT.md) for the implementation baseline. Each change can ship independently. None requires an installation migration.

## 1. Explain stale Board ownership before suggesting recovery

In `oms-command-panel/src/watch.rs`, `BoardTarget::scope` starts from the requested room. A managed tmux pane selects a unique live sibling matching the session, window, attempt, owner, participant, room and repository. Its room then governs the refresh. In `board_refresh.rs`, `collect` checks `RefreshKey::matches` against the snapshot. Copying a new room ID over the old one could let stale controls operate on an unrelated session.

* First distinguish an empty verified snapshot, a missing sibling and a rejected refresh in the existing terminal status area. Include the last successful refresh time only if recorded. Never show another room's data from a rejected refresh.
* Offer a separate read-only view only after resolving a unique authorized successor from existing room evidence for this repository. With no validated link, leave the owner unchanged and show the stale state. Never infer succession from timestamps or the newest file.
* Keep writes, pane control, termination and account actions bound to the original verified attempt. Rebinding would require a separate explicit action through the existing owner transition with fresh custody checks. No automatic pane restart.
* Exercise zero calls, room turnover, ambiguous successors, reused pane ID, wrong repository, late snapshot and owner exit in the existing watch and refresh fixtures. Assert no mutation, no borrowed controls and no disclosure on mismatch. Revert the presentation change independently of ownership.

## 2. Keep protocol adapters thin

Trace one request through CLI auto consultation, MCP grant Tasks and local A2A. All three already use the same checkout grant. An additional executor would create a replay boundary.

* Before changing projections, extend the existing detached-peer fixture across queued, cancelling, unknown, failed and successful receipts. Test attempts by another session and an old grant with the same request ID. Assert one charge for one direct submission and zero charges for any read or replay.
* Extract only proven identical receipt classification if two adapters diverge. Keep A2A message validation, MCP negotiation, task custody and CLI exit codes in their adapters. Preserve the distinction between notification, ACK, adoption, approval and publication. Keep task cancellation separate from RPC cancellation.
* Consumers include the CLI, MCP result waiters, Board and experiment evidence. No change to task IDs, stored JSON, provider selection or network access. Revert a projection without touching receipts. Defer external discovery until a named endpoint, credential scope and data boundary are approved.

## 3. Measure before moving work out of hooks

The no-grant measurements include Git subprocesses. They do not isolate lock contention or provider eligibility. First attribute each Git invocation to repository discovery, ownership or evidence. If identical read-only discovery repeats in one callback, pass that answer within the callback. Never cache authorization or provider availability across callbacks.

Compare matched input on clean, linked-worktree and nested checkouts with an empty grant, exhausted grant and one eligible fake account. Include a grant change while waiting on the session lock. Require no newly emitted advice, subprocesses or connections in the disabled case, unchanged delivery semantics and fewer redundant reads before shipping. Revert by restoring local reads. Leave tool execution, prompt policy and native memory with the host.
