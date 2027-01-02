# Architecture

```
you ── Pi ── extensions/pi (TypeScript) ── JSON-RPC over stdio ── oms serve
                                                                      │
you ── oms run / agents / … ──────────────────────── crates/oms-core ─┤
                                                                      ├─ codex
                                                                      ├─ claude
                                                                      ├─ agy
                                                                      ├─ kiro-cli
                                                                      └─ pi
```

| Part | Owns |
|---|---|
| `crates/oms-core` | providers, billing guard, routing, processes, worktrees, run records |
| `crates/oms-cli` | the `oms` command, including the `serve` endpoint and, with the Cargo feature `web`, the server of [`oms web`](web.md), which acts only for a login that was given for it, and whose only run is the question of [Today](web.md#today) |
| `extensions/pi` | the `oms_` tools, `background` for `bash`, `/oms`, the HUD, the Agent Hub. No policy |

Pi keeps the conversation, the model loop, its own logins, themes and sessions.
Pi starts one core per Pi process, on first use. It outlives `/new`, `/resume`,
`/fork` and `/reload` while agents work; a result reaches only the session that
asked for it, or the one a handoff passed it to. Handoff and compaction use the
same branch check. A worker started on a sibling branch stays behind: neither its
task in the brief nor its eventual result goes to the new session automatically.
An explicit model switch in the same session keeps the conversation. OMS
checks Pi's context estimate before switching: an unknown estimate (for
example after compaction), an unknown target window or no room for a reply
stops the switch. The estimate is from the source session, not an exact
retokenization for the target, a cache hit prediction or a billing figure.

Leaving the calling branch before the queued handoff runs cancels it. The new
session takes the goal and workers only when Pi presents the unchanged brief
on the requested model at `before_agent_start`. If an input hook consumes or
rewrites the brief, or sending fails before that point, ownership stays behind.
This checks the prompt, not whether the model answered. Transferred workers
follow the branch containing the brief, not a sibling created by navigating
back before it. Quitting Pi stops the workers. Without a core Pi works as
usual and the tools return an error that says what is missing.

## The model's tools

Features are tools that the model calls when the user asks in plain words; `/oms` is
for the user's own looks and switches (agents, limits, settings, accounts, paid
approvals, diagnosis), not one command per feature. Tools are few and grouped by
what they are about; each takes an `action` or `about` from a short list, with flat
parameters, so that every provider's models can fill them in.

| Tool | Actions | Declared |
|---|---|---|
| `oms_agents` | `ask`, `delegate`, `review`, `verify` start a worker (`id` makes one a follow-up, which a running worker takes along; for `verify` it names the run whose result is checked); `result` reads a run's report, transcript or records a verdict; `cancel` stops a run or background command | always |
| `oms_status` | `work` (Git, CI, agents, jobs, limits, paid approvals, context use), `usage`, `recap`, `models`, `all_models`, `routes`, `context`, `projects`; `revoke_paid` | always |
| `bash` | Pi's own, with `background` | always |
| `oms_changes` | the list of earlier changes and agents' patches; one with its diff; `undo` or `apply` it | on demand |
| `oms_handoff` | a new session from a brief, or another model in this one | on demand |
| `oms_goal` | `set` a goal worked on over many turns, `update` its progress (or go on after its plan reset), `tick` a criterion, `clear`, `status` | on demand, and while a goal is set or paused |
| `oms_machines` | `machines`, `clusters` (Slurm jobs, or where a job of `gpus` could go) | on demand, and gone without machines |
| `oms_memory` | `remember`, `recall`, `forget`, `update` notes kept across sessions ([Memory](#memory)) | on demand |
| `oms_sessions` | `list` who else works here; `feed`, `post`, `claim` and `release` on the project board; `send`, `ask`, `reply`, `inbox` and `cancel` with one other Pi | on demand |
| `oms_team` | `independent` answers of several accounts, compared; a `batch` of parts that write in parallel; `result`, `cancel` of such a group ([Groups](#groups-of-runs)) | on demand |
| `oms_schedule` | `add` work for later, again and again, or on an event; `list` (with `id`, its fires), `pause`, `resume`, `cancel` ([Schedules](#schedules)) | on demand |

**Project board.** `board.rs` keeps one file per project for every program that works there: up to 32
notes of the last day, and claims on files for 30 minutes. Git worktrees of a repository share it. Pi reads
and writes it with `oms_sessions` (`feed`, `post`, `claim`, `release`), the CLIs and people with `oms board`,
all through the one entry `board::call`. Each conversation has one name there, such as `claude:ea3889` or
`pi:752eca`, which it keeps over its turns. `list` and `oms board` also show who is at work: conversations
with a run that goes on or ended within ten minutes, read from the run records and not stored again. Jobs on
other machines do not count.

Nobody has to ask. A Claude, Codex or agy conversation in the project's own folder gets a few lines after
the user's words: who else works there, their claims, and their last three notes since its previous turn.
It gets nothing when it is alone, and nothing after a command that starts with `/`. Pi is told new notes
with a prompt or between two steps of a long turn, at most once a minute. The board locks nothing, never
starts a turn, and says each time that its words are not the user's. Codex in its sandbox can read the
lines it is given but not write to the board, whose file is outside the project.

**Pi peers.** `oms_sessions list` also shows the other Pi sessions of the same directory; it reads no
conversation. A `target` binds the local PID, boot and session. `send` or `ask` takes that target and up to
2048 bytes of non-private `text`. `inbox` shows inbound and outbound notes; `received` is an acknowledgement,
not proof of reading. `reply` takes `target` and the question's `reply_to` ID. Cancel a pending local question
by `id` to reject late replies. Peer data is untrusted: arrival notifies Pi, never submits a user prompt or
starts another turn. The core keeps at most 64 such notes per session for 30 minutes, in memory only. No
cross-host discovery.

"On demand" is Pi's `deferred` exposure: the tool is in no request until Pi's
`tool_search` finds it, from then on for the rest of that branch. OMS switches
`tool_search` on at the start of each session, since Pi leaves it off unless an
MCP server needs it (the user's own deferred MCP tools become loadable too). A rule of
`oms_status` names each of these tools and says to search the exact name with a `limit` of 1
(Pi ranks an exact name first; without the limit it also finds the others, by "oms").
For an exact, not yet active OMS declaration, the `tool_call` hook supplies that limit
when omitted on Pi's built-in search. It checks the current declaration against the
registered schema; explicit limits, other searches and other extensions are left alone.
It also explains when to use them: earlier changes
are found there and not in Git, a handoff is proposed when the context is nearly
full, and what the user asks to keep is kept and recalled before they are asked again. A rule of a deferred tool would reach the model only once it is loaded. A
user's `--tools` still decides what is declared. Where Pi has no
`tool_search` (`pi -ne`), these tools are declared like the others. `oms_machines` is
hidden when the core, if it already runs at the start of a session, reports no
machine; while that is unknown it stays findable, but is not named. A tool that `tool_search` loads
changes the tools of the following requests, which a provider's prompt cache then
reads anew once.

A tool's text is what the model reads: it names the run, its state and what to do
next. Its `details`, which Pi keeps in the session but never sends to the model,
hold the same for other clients: of `oms_agents` the `id`, `state`, `next_actions`
(each a tool, its arguments and why) and the `run`; of the others what they did
(`state`, or the `about` read). Long output stays behind an offset: `result`
pages a report by 24,000 characters and a transcript by the core's byte offsets.

A worker gets the assigned question, not the main conversation. Pi workers
stream text through Pi's range reader, defaulting to 400 lines. Explicit
ranges, continuation offsets and image handling remain Pi's. Asks and
reviews request findings by location so independent answers can be compared.
A delegate instead reports results, checks and limits; a verifier tests the
claim, including relevant boundary cases, without repairing it. Neither a
worker's conclusion nor a quoted check is verification evidence by itself.

`node tests/context.ts` in `extensions/pi` measures what OMS adds to each request
([numbers](evaluation.md#what-each-request-carries)); a test fails if the text of these
tools and their rules grows.

`oms_agents result` with a verdict alone on a successful worker returns
facts and a decision receipt (`details.verdict_only`), not the report or the
list of checks by other runs. It does not acknowledge pending delivery.
Ask for `offset: 0` with the verdict to read the first page too. Explicit
pages, transcripts, failed runs and command results keep their normal output.

## A run

1. **Admission.** Depth limit, duplicate check, resumable session. An identical
   in-flight worker request in one session returns its run on the owning core.
   To share a result on that core, requests must also match the requested
   timeout and, for reviews, the Git diff
   at admission (including text past the prompt cutoff). This is not a workspace
   snapshot: untracked contents, for example, are not part of that diff. A
   queued working-tree review reads the current changes again when it starts. A
   fixed range keeps the exact endpoints and the diff computed at admission. No completed
   answer is reused on this basis. In Pi, callers waiting on the same run share
   one `agent.wait`. Aborting a caller that joined only stops its wait. Aborting
   the foreground caller that started the run requests cancellation for everyone,
   as does an explicit cancel by run ID.
   These variants share the original retry budget and cross-process claim
   until the last variant finishes. Another core for that session refuses
   even a different variant instead of promising a
   notification it will not receive. Other sessions get their own runs. This
   lock is not a replay log: it ends with the run or process. Shell jobs, group
   members and anonymous requests in separate processes are not deduplicated by it.
2. **Routing.** Candidates come from `order` or from the named provider. Each is
   dropped with a reason if it is missing, logged out, denied, not a
   subscription, or at its limit. The rest are ranked: providers that failed
   recently, the main model's own vendor (for opinions) and nearly full plans go
   last. Routing happens again when a queued run starts.
3. **Execution.** The official CLI runs in its own process group with the task
   on stdin. Its JSON stream becomes a few common events. A write run works in a
   disposable Git worktree inside the CLI's sandbox; Pi, which has none, gets
   one from OMS ([providers](providers.md)).
4. **Outcome.** Success needs the provider's end marker, an answer and exit
   code 0. Anything else is a named failure with the partial text kept.
5. **Fallback.** Only for an unnamed provider, only on login, limit, model or
   transport trouble, and only if no file changed. Billing is checked again
   before each one.

An explicit review range resolves both refs before the run waits. For `A...B`,
Git compares their merge base to B. For `A..B` it compares A to B directly,
including tree IDs from checkpoints. Each such review uses a detached worktree
of B and keeps its provider's own read-only restrictions. When B is just a tree,
the worktree uses a temporary commit with that tree. The original working files,
index and branch stay untouched. Without a range, the diff snapshot records the
local HEAD and a fingerprint of the review input. Untracked files are named
only and the working files can change during the review. For a working or
index diff, each patch or stat includes Git's raw changes from that same
invocation. Before attaching anything, OMS checks the status and ordered
paths against the screened list, including both sides of each rename. A
mismatch stops that preparation. Retry on stable files or use a fixed range.
This does not freeze file contents or screen a later read by a worker.

The prompt holds at most 60,000 bytes of diff and file summary together. A cut
or excluded file makes the diff incomplete. The run records the scope in its
route and saves `review.txt` with up to 100,000 file entries or 32 MiB.
If masking a value would merge inventory fields or rows, or push the
file past the reader's size limit, the review stops before dispatch. Ask for
100 at a time with `oms result ID --files 1` or `oms_agents` action `result`
with `id` and `files: 1`. A running core remembers one next-page offset,
not the contents. It reopens the list and checks the run, page, device,
inode, size and change time before seeking. If the remembered next page
would belong to a new version, start again from page 1. A different page
skips lines from the beginning. Separate CLI processes do not share this
cursor. This is a local filesystem change check, not a content hash or a
snapshot across readers. A quota wait can cause a live review to be
prepared again; for a stable list, read after the review ends.

A row marked `diff` lists the old and new line
ranges from each supplied Git hunk. `unreviewed` includes a file cut in the
middle. `private`, `binary` and `untracked` identify files without content
in the diff. On another review of the same named range in this worktree
and session, OMS puts paths changed since the last successful run first,
alongside related names from the change. It includes no earlier findings.
A different base, merge base or rewritten history calls for a full review.
The inventory describes the input. Neither the worker's exit code nor the
presence of a file in the prompt proves that the worker reviewed it.

A follow-up (`continue_run`) names the run it goes on with in `continues`. After a run that
changed files it writes too, from what that run left, also after a timeout, a failed check
or a limit ([providers](providers.md)). OMS keeps the earlier records while the follow-up
works. Once it succeeds and any requested check passes, its combined patch supersedes
the earlier patches that nobody applied or judged. Undoing all the earlier edits leaves
no patch to apply. It still counts as a change, so a usage limit at that point ends the run.

A worker waiting for a provider or local server slot releases its session
permit. After the existing half-second backoff it rejoins the session's FIFO
before trying to claim slots. This is the same run, not a new request or a
retry. A named account stays pinned. The wait for each busy account is
bounded by the worker timeout (at most seven days); cancellation also wakes
this wait. A worker that waited rechecks access before dispatch. Slot locks
across processes do not guarantee a global order.

Pi can steer a live worker with another task for the same action and compatible access.
A review always goes through admission so it gets a fresh diff when it starts. A writer's
patch can be checked with `verify` after it finishes.

A follow-up to a run that still works waits (`waiting`) and starts when that run
succeeds; if it ends otherwise, so does the follow-up. A queued run that every
account it may use refuses as used up waits, as `waiting` with the activity `waiting for reset` and
`resume_at`, until the earliest reset its plans report, plus 5 s, and is then
routed and admitted again from the start; a named provider stays named and it can
be cancelled while it waits. A run whose worker meets the limit waits the same way once no
fallback is left, unless it changed files or is paid for. A reset further than 24 h away,
or none known, fails it as before, and the message says so. A new run waits the same way when that is the
only refusal (accounts that are missing aside): it is queued instead of refused. An
account that wants a login is a refusal the user can mend, so it fails at once, as
does any other refusal, or one that offers to pay. A reset that is past, or less than
5 s away, did not help and is not waited for; a run waits at most 3 times. After the
wait only the plans that refused are read again. The request of a waiting run is kept
in its directory, with its waits so far: a core that ends meanwhile leaves the run
`interrupted`, and the next one starts it anew as a run of its own (its route says
which), without the consent to pay, if the reset is still within 24 h; the 3 waits
count across these restarts. A restarted part keeps its group, its base and its place in the part's attempt list.
An interrupted batch can show that result. Its driver does not start new dependent
work or repeat the integration check.

A queued instruction follows the replacement in order when the complete text
(at most 8 KiB) was safe to store, its digest matches and every queued key agrees
with the journal. The RPC still shows only 200 bytes. An already sent, redacted,
cut or missing instruction leaves the run interrupted and asks for a new request.
No permission to pay carries over.

A cancel of a waiting run is noted in its directory (`cancel`) before it is answered, by
its own core too. The next core ends such a run `cancelled` instead of starting it anew,
also if its owner died before it saw the note. Where the note cannot be saved
`agent.cancel` fails: a run of this core stops, but the next one may start it again; one
of another core waits on. Restore writable storage, then cancel it again. Before starting
a replacement OMS saves the original as interrupted. If that fails it starts nothing;
if recovery itself crashes after the save, check for a replacement before retrying.
When recovery finishes without a replacement, the interrupted run records why. A malformed
request is reported by error category and position, not by quoting the request. A launch
refusal keeps a redacted first line (up to 500 bytes), not a configuration excerpt.

When a local cancel or instruction cannot be recorded for a parked run, OMS also
tries to write an empty `runs/<id>.hold` beside its directory. This blocks automatic
restart without claiming a saved cancellation or keeping extra instruction text.
It is removed when the run is pruned. If even the parent directory refuses writes,
no process can infer that request from the disk after a crash; the error warns of
possible restart. The hold does not stop a live worker or an already started replacement.

A run whose wait ends at its reset starts no worker while the next core could start it
too. Where its kept request cannot be removed, it goes on only once it has that hold. If
its core then ends before the record can be saved, the next one ends it `interrupted`,
noting that a worker may have started since the last saved wait. Where the hold
cannot be written either, the run fails without a worker, and its error says that the next
core may start it. To start it again yourself, restore writable storage and cancel it first.

A write run may carry `verify` (`agent.run`, `oms run --verify`, `oms_agents`), a
command to check its copy with once the worker has succeeded and its patch is taken. It
runs code the worker wrote, so it runs only inside the OMS sandbox of a Pi worker's
commands (`sandbox.rs`), around the copy: no network, an empty home, the copy the only
writable place, and what it writes stays out of the patch. The copy's files are
also at their paths in the repository, whose own are not shown, so a command may name
either. The copy, where it starts, is the surer one: at the other path the top level is as
it was when the check began and cannot be removed or replaced, toolchains and folders of
`sandbox_read` are the host's, and Git fails with a split index or a relative worktree link.
Nothing of the copy is there where a system folder or `sandbox_read` shows the repository,
nor with over 256 entries. A goal's check command runs
in the same sandbox around its repository, with `/bin/sh` and the sandbox's own
environment, where it can be made (`job.start` with `sandbox`, which fails the job
rather than run it outside), still only once the user approved it. Where that sandbox
cannot be made the run returns its patch with the route note `verify did not run: …` and why, and
`verified` stays empty. A run with a requested check and no result reports
`verify_pending: true`. The command stays in the private record until the check
has a result; only the preview of a continued direct task with criteria names it, to the
user who would start it. If it was redacted, a follow-up requires a new command and recovery
cannot automatically restart a waiting run with it. A failed or missing check keeps
the patch available for inspection. The user can still apply it after a warning
in the Agent Hub. A Claude worker can take
an instruction at once, because its stdin stays open until its final event. One
that arrives after the last answer gets a turn of its own, and the report keeps
both answers.

A `verify` may name with `of` an ended worker run in the same repository whose result
it checks: independent verification, the result checked by another than its author.
Worktrees of one repository are separate copies, so they count as two repositories, and
a directory outside Git is refused (`… is not in a git repository`); `route.resolve`
refuses what `agent.run` would. The author is the account and the model that run served; where its patch holds the changes of runs before
it, the result says so too if the check is not independent of one of them.
Routing never gives the check to that account with that model, also when it is named,
and ranks the author's vendor after the main model's, which ranks after the rest. Where
the author's account is the only one left and its model was not named, another of its
models that the config, the account's billing and the project allow checks.

A run with a patch is checked on its own files. Verify defaults to a writable copy:
the snapshot that run started from with its patch put on it. An explicit read-only
request (`write: false` in Pi) is refused for a patch, both in the route preview and
at launch. Nor does Pi send a read-only follow-up to an active writer; a follow-up of
a run that changed files is refused as read-only. A patch
that no longer fits, or a snapshot no longer kept, fails the verify rather than check
other files. What the verify writes is a by-product of the check: shown, never applied
or undone (`history.undo` refuses it, and neither the report nor the Agent Hub offers
it). The worker is told, in OMS's own lines first, who made the result, how that run's
own `verify` ended (its last line framed as log text) and what its copy holds; then what
it reported, redacted, without invisible characters, cut at 2,000 bytes (`(cut)`), each
line marked `> ` as a worker's text and a claim to test. It is asked to find the project's
own checks itself and to run those that bear on the claim.

When the attempt that ran ends, its route says how independent it was, by the models
both runs served: `independent of …: another vendor than its author`, `not independent:
same vendor as the author of …`, `not independent: the same model as …`, or that a vendor
is not known. A match with any contributor rules out independence. Otherwise,
if a contributor's vendor is unknown or an earlier record has expired, independence
is unknown. A selector like `auto` is not a model identity, nor does an agy
login establish that Google served the model. Kiro and agy can name one Claude
version with a dot or a dash. OMS treats those as the same model, and flags
different versions of the same named Claude series as the same family. Other
catalogs may not identify families reliably. An attempt whose worker never spoke says nothing. The checked run's record
keeps the ids of its verifies (`checked_by`, noted when each starts), and its
`agent.result` gives each one's model, state and that note. Nothing starts a verify:
the model decides when a result deserves it.

A run is `queued` for a place, `waiting` for the run it follows up or a place for
its login, `starting` until its worker says something, then `running`, and ends
`succeeded`, `failed`, `timed_out`, `cancelled` or `interrupted`. `orphaned` is a
run whose owner is gone and that no core has settled yet; its worker may still
run. When an instruction gets a turn of its own and that turn times out or crashes,
a read-only run keeps the answer before it and `succeeded`, with a note in `route`. A
write run does not: its patch holds what the lost turn had half done, so it ends as that
turn did and supersedes no earlier patch. `RunStatus::allows` is the one table of which state may follow which; an
ended run stays ended. There is no paused state: no provider can pause.

Each run and background command keeps an append-only log, `events.jsonl`: one
JSON line per entry, each with a `seq` that grows by one and its time. It holds
each status (an ended one with its error and exit code), each instruction's
delivery, activity at most every 2 s, and what a recovering core found. A live
run changes under the lock of the live runs: `Manager::update`, and the start,
an instruction and the end, which do the same. Each finds what changed and puts
the entries and the record in line for that run; the ended record replaces the
live copy and leaves the live ones only once it is on disk. The disk is written after the lock,
under a lock of the run alone, in the order of the changes: the entries, then the
record, so a slow disk holds up that run and no other. A status is synced to disk
before its record; activity is not. The record's `seq` is that of its last entry
written, never of one that failed, so a reader of `agent.list` sees when there is
more and asks `agent.events` only then. Past 256 KB activity and instructions are
left out after a `truncated` entry; status and recovery have 64 KB more, and
`agent.events` reads the whole file, which that bounds. Only the core that owns a
run writes to its log, or the one that recovers it; a command on another computer
is the exception below, so the log is locked while an entry is added. A recovery logs only what the
log does not say yet, so one that dies before it saves the record and runs again
adds nothing twice.

If the final write fails, the core retries the recording, **not the work**, after
1, 2 and 4 seconds plus up to 255 ms of jitter. A continued failure is flagged in
the route as `incomplete recording`. If even the final record cannot be saved,
`get`, `wait` and the list on the owning core still show the result until it
exits, even if its record is unreadable. Session, project and count limits
still apply. The run directory itself must be listable.
That core also keeps the session request claim so another core cannot repeat
the work while the only terminal result is in memory. After eight such records the core refuses new starts. Save the results, repair
storage and check the actual files before restarting or repeating work. Another
core may see only an earlier state; an interrupted operation is not proof that
nothing happened.

Each instruction (`agent.steer`) is kept on its run with how far it got:
`queued` for a run that has not started, then `in_prompt` once its worker started
with a prompt that carries it; `sent` to a worker's input; `acknowledged` once the
worker says it took it in (Claude does so once it takes in a message with a
`uuid`, which is not proof that the turn used it); `rejected` with what to do
instead; or `unsupported` where the provider reads no instruction during a run.
Nothing is reported as received on a write alone. The same `key` (at most 128
bytes) is delivered once: asked again, also after the run ended, it answers with
the current delivery and `duplicate`, and with another text under it, `rejected`.
Of the steering replies, only `unsupported` lets Pi fall back to a separate
follow-up. A refusal is reported to the caller, not retried as a new run.
When a fallback worker starts with the instruction in its prompt, its delivery becomes
`in_prompt`. The previous attempt's `sent` or `acknowledged` stays in the event log;
it does not establish what the new worker read. Once cancellation is observed, a run
refuses new instructions. An instruction still `queued` then or when its run ends
without a worker was written to no worker, and asking again answers `rejected`.
One that neither the run's record nor its log could keep is an error, not a delivery,
also when asked again with its `key`. The run still has it and it is delivered once, so
the error says how far it got, and that the next core, which finds it nowhere, may start
a run that waited for a reset anew without it. Once the run's directory is writable, the
same `key` puts it on disk and answers as above.
A run that has a `session` takes instructions only from that session.

When a write run starts and ends, its route names files that another write run of
the last day, neither judged nor applied yet, or the user changed as well (`overlap: …`).
For completed patches on the same starting commit, OMS compares changed line
ranges without context for up to four shared files within two seconds.
Different snapshots need a fresh check. Binary or unreadable diffs retain
the file-level warning. Overlap is advisory and never locks the files.
For disjoint paths, a separate **possible common API** hint compares changed
`fn`, `def`, `func` or `function` declarations with changed calls in up to eight
other pending patches. It reads the first 64 KiB of each saved patch, keeps at
most 128 names per kind (5–80 ASCII identifier characters), and sends no
names or code. Namesakes can match. Unchanged callers, multiline signatures
and dynamic dispatch may be missed. This is not a conflict or a substitute
for testing the combined change.

OMS cores lock the common Git directory while registering or removing a worker
worktree. Registration waits at most 130 seconds for the lock and fails if the
filesystem cannot take it. Git gets up to three seconds to finish a metadata
change after cancellation. Checking out the files runs separately, in parallel,
with the Git directory and worktree set explicitly so a missing `.git` link
cannot reset a parent repository. This coordinates participating OMS cores,
not unrelated Git commands or older versions of OMS.

Cancel and timeout send TERM to the group, then KILL after three seconds, also when
another OMS process asks for the cancel; that one leaves the rest to the owner. The
leader is reaped last, so its group id cannot have been reused. Agent CLIs start
tools in sessions of their own; on Linux those are found by the run id in their
environment and killed too. On macOS such a tool can outlive its run.

Probes and short helper commands (`ssh`, `git`, `gh`, a provider's `--version`) run in
groups of their own too, which a signal to OMS does not reach. A command that gets TERM,
INT or HUP kills the groups of those still running before it exits, and leaves its runs
and jobs as they were; the core, stopping on those signals, drops whatever it was still
asking, and with it each group.

A core that was killed leaves records with its PID and start time. The next
core, and only one at a time, stops any surviving worker, collects its patch and
marks the run `interrupted`. Changes that cannot be collected stay in their
worktree, and the record says where; a follow-up of such a run tries once more. In particular, a lost or unreadable base
is not proof that the worker never wrote. Inspect `kept` in the run's result;
ordinary retention leaves that uncollected copy and its record alone. This differs
from files successfully collected into a run's `left-out` directory, which expire
with that run. `initialize` waits 2 s for recovery at most; until
it is done such a run counts as `orphaned`. A run whose log already ends, as when
its owner logged the end and died before saving the record, ends as logged
instead, and a success of an agent only with its result on disk; files that are
there prove nothing else. Either way a `recovered` entry names
what was found: the owner gone, the worker stopped or ended, the copy kept or
discarded, and the end in the log or its absence.

When listing runs or rereading an orphan during recovery, an unreadable record is
skipped, not treated as a failed or finished run. Recovery reports up to three affected
IDs and a count of the rest on stderr, without quoting parser input. This warning alone
does not fail a command. Missing records, including those not created yet, are silent,
as are incompatible records that can still be identified as remote, finished or owned
by a live process. No instruction to stop a worker is inferred from a parse failure.

If a record or log cannot be saved, recovery still settles other interrupted and cancelled
runs. It reports each affected run on stderr and returns the first error to the command or,
within its two-second wait, to `initialize`. It skips pruning. After the first error, it leaves
any further reset waits for the next recovery rather than starting replacements in a process
that may exit.

## Groups of runs

One call of `oms_team` can start several runs that belong together; the core drives them and keeps
the group in `state/groups/<id>/` (ids begin with `g`, the last `keep_runs` are kept).
Each member is an ordinary run with `group` set, routed and billed as any other.
The driver holds `driver.lock` from before publication through the last save.
While it holds the lock, pruning leaves both the group and its finished members
alone: a later part may still need their patches. They become eligible for
normal cleanup after the driver releases the lock. A member checks for group
cancellation again after routing, before admission. If independent runs have
started and saving their IDs fails, the initial reply still lists them and
reports the save error. Other sessions may see stale progress until the final
save; a crash in between may leave those IDs out of the group record.
Explicit group cancellation also checks the members' own records. A failed
cancel does not prevent attempts on other members. The error names runs that
may still be active or restart; repeat the cancellation after restoring storage,
even if the group has ended. A saved group stop prevents a member waiting for
a plan reset from being restarted during recovery even without a per-run marker.
If the final write fails, only the write is retried (after 1, 2 and 4 seconds),
never the workers or their checks. No completion notice goes out on permanent
failure. A waiter in this or another core rechecks the record after the lock is
released and reports an unknown result if it still says running in a live core.
Inspect the individual runs before repeating anything. Older groups without a
driver lock keep their process-based checks.

**Independent answers** (`independent`, `review` for a review) ask the same
question separately. Omit `accounts` (or send `[]`) for two automatic choices:
the first eligible plan or local route and the next one on a different CLI in
the normal route. With fewer than two, the request is refused before starting
any worker. Each choice keeps its account, model, effort and route ID through
admission. Different CLIs need not mean different models. Only an explicit
independent request starts this pair; ordinary worker calls never fan out.

Alternatively, supply 2 to 5 `accounts`. Each is a named-provider run: an
account that cannot run (logged out, at its limit, or paid) is reported
as such and never replaced by another, and no model is chosen for all of them (agy's
excluded models stay excluded, as for any named provider without a model). The same
account twice runs twice. Eligible named login checks can overlap, but admission
keeps the requested order and each worker rechecks its account before dispatch.
Once all have ended the core compares successful reports by structure, never by
counting votes. Failed, cancelled and interrupted runs remain visible but contribute
no opinion. The comparison shows each answer's account, model and whether it is the
same model as an earlier answer (the provider prefix aside) or of the caller's vendor;
then, place by place (`path:line` of the findings), who named it and who did not, and
where severities differ. A leading `./` or the worker's own directory prefix does
not split one location into two. The comparison does not resolve symlinks or
collapse `..`. Answers of one model are said to be one view, an answer
that used no tool is said to rest on the question alone, and without findings at
places it says that nothing structured can be compared. No further model call
merges them; the caller weighs the evidence. The workers do not see one another's
answers. For a second round the caller can ask about a specific disagreement,
sharing only the evidence allowed for that worker. A group runs no paid account: a
request that brings `paid` or `standing` is refused whole, since a yes to pay is
given for one run, so a paid account runs only alone. Cancelling one answer leaves
the others to end and be told; only cancelling the group ends it `cancelled`.

**A batch** (`batch` with `parts: [{task, scope, after}]`, 2 to 12 of them) writes
the parts in parallel. The files are taken once, as for a write run, and every
part's copy starts from them; a part with `after` (numbers of other parts) starts
once those have succeeded, from their patches put on those files. The prompt
names those parts and, if space permits, up to six short path hints from their
changes. These are not instructions or an exhaustive manifest. An unchanged
prerequisite needs no patch, and a repeated task or scope path is sent once.
A dependent part is `blocked` before dispatch if a prerequisite failed, went outside its scope,
lacks a passing required check, or cannot be stacked. Independent parts may still run:
how many work at once is decided by the same places, per-login limits and routing as
any run, not by a fixed count. `scope` paths (from the caller's directory, inside
the repository) go into the part's prompt; files changed outside them are named and
keep the part out of the combined patch. A part that fails for a reason that says
nothing about its task (transport, crash, malformed output, an interruption) and
changed no file runs once more at once; a limit is not retried, since routing already
tried the other accounts. At the end the core puts the patches of the parts that
succeeded on the batch's files, in the order of their needs. A part that did not
succeed, changed files outside its scope or builds on a part left out is left out by
name, with why (`combined.omitted`); one that succeeded without changing a file is
named too (`unchanged`). Parts that change the same file are named, and a patch that
does not fit is a conflict with the parts it shares files with: then there is no
combined patch. Otherwise the patch of the rest is there, never silently partial: the
tool's text, `oms_changes` and the change's label all begin with what it holds and
leaves out ("Parts 1, 3 of 3 (not 2: failed)"). `oms_changes` applies it under the
group's id, all or nothing as any change; with conflicts it refuses and single parts
can still be inspected by their run ids. Ask for a command with `verify` to check
both each part and the exact combined change, in separate sandboxed copies.

**Retry a batch** by supplying its `id` to `oms_team` with `action: batch`
and repeating the request and numbered parts. Revise just the part tasks,
paths or dependencies that need correction. The new group names its
`retry_of`. Rust schedules failed and revised parts and all their dependents
in dependency order. Unaffected successes keep their original run ID and
owning group (`reused_from`). A retry never cancels those runs or charges
their use again. To retry only a failed integration test, repeat all the
parts unchanged. The stack and its check are built afresh without starting
another worker if each part passed. A change to part 1 also reruns part 2
with `after: [1]`, leaving independent part 3 as it was.

A retry requires the same session, worktree, HEAD, file snapshot, check and
request options. OMS refuses reuse if the earlier inputs were incomplete or
the batch predates this evidence. A failed part with changes requires an
explicit correction to its instructions or scope. Inspect its run first.
The earlier group and its partial output stay available under their own IDs
subject to normal retention. Each retained patch must pass the checks below
before any new worker starts and again when used.

Git can apply a patch cut between complete file diffs. A new run therefore
records its base commit, patch byte length and resulting Git tree in
`patch_identity`. Collection checks a replay against the staged tree. Before a
patch can enter a batch or seed a dependent copy, the driver checks its owner,
base and length, replays a private copy and compares the entire tree. It uses
that same copy for stacking. An older part without that proof cannot be used
to reconstruct a new stack. The combined diff must reproduce the integrated
tree even when no test command was requested. The recorded `result_tree`
protects new unchecked batches from later partial application; checked batches
retain their stricter commit and workspace guard. These are consistency checks,
not authentication of the local state directory.

Parts whose check failed or could not run are omitted, as are their dependents. A failed
or unavailable integration check withholds the combined patch without discarding
individual changes. Without `verify`, fitting together does not mean tests passed.
`oms result ID --recheck COMMAND` rebuilds a recorded worker or batch patch
from its verified tree pair and checks it against a fresh snapshot. Add
`--after ID` for each earlier candidate in order, up to 16 candidates in
all. `--base REF` starts from a named local commit instead of working files.
The check runs once, in the same offline sandbox as batch integration.
A conflict stops before the check. A moving base leaves the result stale
even when the command passed. This separate test keeps the original
integration requirement intact and applies nothing.

Cancel reaches every member and the integration check. A group whose core ended
while it ran is shown `interrupted`, its unfinished parts `interrupted` too. Parts
that finished can still be combined unless a required check was interrupted:
reading a result never reruns a command.

“Does this still pass after I edited the config?” A successful batch check is
about the stack it tested. Before applying a checked batch the core compares
its original checkout, HEAD and starting files (including uncommitted work)
and the tree reconstructed from the complete patch against the checked commit.
A preview repeats this comparison; it never authorizes a later write. The core
holds the repository history lock for each comparison. If it cannot establish
a match, including a partial selection or an older checked group without those
identities, the diff stays available for review but the group cannot be applied.
Review the individual changes and check the new combination again. The core
never starts a replacement check on its own. Undo checks the original checkout
and the full patch against the checked commit before selecting files. It does
not require the pre-apply workspace or HEAD. If that proof is unavailable, undo
the recorded application entry instead. Ignored build products are not
inputs; this does not lock out external editors or check external dependencies.

In a worker diff, `n` and `p` select the next or previous file. `f` asks the
core to preview applying just that file. Confirm with `y`. The preview and
the write both check the tree that was displayed. A new history entry undoes
exactly this selection. A worker with `partially_applied` still has an open
patch. Its original verification covers the full change only. Undo of the
selection checks for remaining edits before clearing this state.

Use `r` from a file header or scroll to a hunk to ask for a revision.
The Hub returns to Pi's input box. After submission the core checks
the recorded tree, file and session again. Conflicting edits, a superseded
patch or an abandoned input start no worker. The existing continuation
and paid approval paths handle the follow-up. Its report distinguishes
a recorded check from a patch awaiting verification.

## A background command

The extension gives Pi's own `bash` one more parameter, `background`,
instead of adding a tool. A command is a run with the action `job`: same
records, cancel and recovery, but no routing, no duplicate check and, unless one
is given, no time limit below a week. A script that calls tools cannot start
one, and with `-p` the parameters are missing, since Pi exits after its answer.
If a slow core confirms support during a prompt, the extension waits until
`agent_settled` and rechecks who owns `bash`. The next prompt can see both
the parameter and the rule for waiting, rather than one without the other.

Command, directory and environment are those Pi's own tool would use at that
moment. The environment goes to the core over its private input and from there
only to the command. Like the foreground it has no terminal, so a password
prompt fails at once. When its shell exits, or the run is stopped, the rest of
its process group and every process that still carries `OMS_RUN` is stopped
too. A stopped run has 3 s to clean up, and what outlives its shell 2 s more. One that has left the group and dropped its environment, as with
`env -i setsid …` or a service started through `sudo`, goes on; on macOS leaving
the group is enough.

A command that runs while its files change tests neither version. When the model
edits or writes a file inside the directory of a running job, that tool result says once per job that the job is
still running in this tree. The job's own result names the files of its directory
that changed while it ran, by it or by other work, from `workspace.changes`.
Lists show a command without the steps that only prepare for it, such as
`set -e; cd DIR &&`; its report in the Hub shows all of it.
`oms result ID --transcript [--offset N]` shows its output as `oms_agents` `result` does.

Other extensions and `bash`:

- A `tool_call` handler for `bash` sees and can block a background command. A
  `tool_result` handler for `bash` sees only that it started. Its output reaches
  the model as a message with the `customType` `oms-result`, which the `context`
  event shows, or as the result of `oms_agents` `result`.
- OMS does not touch a `bash` that another extension has registered by the end of
  `session_start`. Of one registered later Pi tells nobody, and it uses the one
  of the extension it loaded first. Such a `bash` therefore works only if its
  extension is loaded before OMS.

`bash = false` in the [settings](providers.md#settings) turns all of this off:
Pi's `bash` stays as it is. A project cannot turn it on again,
and while the settings cannot be read it is off.

For each such command whose first look at the directory took less than 2 s
the core records best-effort Git tree IDs and omitted-path counts just before and after
the command, with the commit and whether any tracked file differed from it, using the
existing history snapshot rules and disposable Git storage. The first look keeps the
files' state for the report at the end and does not list what Git leaves out; the command
waits for both. This does not update the repository's index or keep new objects.
Missing readings are unknown; a difference means the recorded content changed.
Matching endpoints do not prove that all inputs were seen or unchanged between
the readings. `oms_agents` `result` compares the current
Git content with matching job snapshots; a later difference does
not alter the recorded command exit status or output.

Ends that fall within 400 ms share one message, of about 40,000 characters: past that,
failures keep their report first and the others only their first line, with the ID. They start a turn in an idle session. While the model works they wait for the end of its
current step (`turn_end`) and are sent there as one message with Pi's `steer`, so
that every tool call has run, the next step reads them and what the user typed
meanwhile comes first. Pi's `followUp` would hold them until the whole turn ends.
After a turn the user stopped they go along with the next prompt. A cancellation starts no turn. When Pi's last model reply failed on a rate or
billing limit, even actionable results wait for the next user prompt with a UI warning.
Pi's `nextTurn` queue follows tree navigation. OMS therefore holds up to 50
such messages until `before_agent_start`, then hands only
those from the current session and branch to that queue. Older or off-branch
reports remain available by ID. Reload preserves the queue; changing sessions
or quitting clears it. A successful Pi retry or a new user turn clears the limit guard. Reload keeps it
with the outstanding work, including a group's integration check after its last
worker exits. News that comes between two sessions or during a handoff is held; it is let go in a
`session_start` handler of its own, which Pi also calls when an earlier one threw. This does not make the interactive core survive quitting Pi.

OMS records the Pi entry when a background job, agent or group is requested,
not when the core replies with its ID. Moving to a branch that lacks that entry
before or after the start reply suppresses automatic
result delivery; the run ID still works for an explicit lookup. A reload of the
live extension keeps the pending batch. In a saved Pi session, the tool call ID,
session, directory and branch entry also identify the request across restarts.
The core records a fingerprint and the admitted run or group ID in a private
atomic index before releasing work. The same request returns that ID, even after
completion. Different work under the same ID is refused. If a retained ID's
result has expired the lookup fails, so a deliberate retry needs a new call ID.

The index holds 2,048 receipts. Unacknowledged background results and their
records are protected for seven days. At capacity, an acknowledged or expired
receipt makes room first. On resume the extension checks the last 4,096 entries
of this branch and offers up to 32 short completion messages without calling a
model. Pi's recorded message confirms delivery, even across a crash before the
core received the acknowledgement. No-session runs keep their in-memory delivery.
This covers the agent, group and background command tools. Standalone CLI
submissions to other machines have no Pi branch to receive a message.
Local background commands retain up to 16 MiB of redacted output before
rotating the tail in two 512 KiB parts. Set `[limits] job_head_mib = 3` for the
old prefix size, or 128 for a 100 MiB log (range 3–1024 MiB). This is per job,
not a global reservation: the 200 latest local commands are kept apart from the 200
latest agent runs, and 200 large logs can occupy about 3.3 GiB by default,
plus space to join rotated parts. Budget for `[limits] keep_runs` before raising it.
A single unrotated file is renamed in place. Lines over 256 KiB are still
shortened and progress redraws are collapsed. Worker transcripts and remote
captures have separate limits. A summary of a large file samples whole lines
from the first 3 MiB and last 1 MiB and labels the omitted file bytes.

To find something in the middle of a long output, search the log file itself, or page
through it with `transcript: true` and `offset`. The message about a command's end names
the file where its summary is not all of the output; `oms_agents` `result` always does. Offsets count bytes of the redacted stream before rotation, so a missing
middle does not shift later parts. A missing region is not evidence that a line
never occurred.

The summary of a command leaves out lines that say a step went well: passed tests,
compile and download progress, plain training steps, long repeats. Evaluation
rows, recognized errors, warnings and non-finite numbers take precedence over
routine prefixes, including diagnostics overwritten by a progress bar. Unrecognized
lines and JSON records stay verbatim. This is a fixed set of patterns, not a
complete log parser. Diffs are left alone. Foreground output stays as Pi gives it.

## Recap and context

`oms_status` with `about: "usage"` groups the last week's ended agent runs by model.
Each group's `failures` maps recorded error kinds to counts, excluding cancelled
runs. `unrecorded` means no kind was saved, distinct from an explicit `unknown`.
A transport error or timeout does not establish that the model gave a bad answer.
Changes in provider plan readings are separate: those include work outside OMS.
The local `usage/` ledger outlives pruned runs. It keeps counts, times and identifiers,
not prompts, patches or answers. Each log rotates at 2 MiB with one previous file kept,
so a report covers only the rows still available. `oms status --usage` reads those
files without starting a provider. Use `--by route --days 28` to separate
logins offering the same model. Each key is `login/full-model-id`, ending in
`/` if the model was not recorded. Unlike a routing preview, this groups all
worker actions except `--try` practice runs, and measures execution time from
start, excluding queue time. A correction to a completed run supersedes the
previous row even if the corrected completion time falls outside the window.
A successful exit is not a review verdict or an adopted patch.

For repeated route previews a core keeps at most two aggregate scopes sharing
a total limit of 256 routes, not the rows or a choice. This lets a scoped
question sit beside a general one. Action, access mode, task kind and the
identity, change times and lengths of both log generations must match.
The aggregate expires when a finish moves out of the four-week window or a
future finish enters it. A clock earlier than the scan cannot reuse it.
A failed read or change during collection prevents saving the aggregate. This
never supplies a provider status, a launch decision or a request balance.
A named model preview can include `worker_cost_28d`, historical worker usage,
not a quote for a new task or the cost of the main model's review.

[Request usage](providers.md#usage-of-one-request) is a separate reading of the
same files. Pi assigns a `request_root` at the user or scheduled prompt. The
first turn also gives a cold core up to 750 ms to advertise `usage.turn`, so
print mode and sessions without `bash` need no preliminary OMS tool call.
An unavailable or slow handshake can still leave a gap. Queued user or
schedule messages delivered after a final answer start a fresh request;
steering between tools does not replenish the budget. Pi passes the ID to
workers, groups and local jobs. An integration turn for a
late result uses its original owner, not whichever user spoke last. A whole
turn cannot be split between unrelated owners. Old groups without an owner
are not assigned one from their members. Worker attempts, retries and
verification are views of worker usage, not extra rows to add to its total.
An admission can reserve estimated tokens before measured usage arrives.
It doesn't cap the main model or terminate a running worker.

If the request budget refused a worker before its first dispatch, the core
records `budget_denied_before_start`. That worker and its queue time still
count. There was no usage report due, not a report of zero tokens. The
request summary counts these refusals separately. A limit error by itself,
a missing start time, a denied retry or a row from an older core is not
proof. A rotated request or conflicting admission also prevents exclusion.

Pi persists the tool-requesting assistant message before executing tools, but
`turn_end` runs **after** those tools. For a token or elapsed-time threshold
the core advertises `meter_before_workers`. With a linked request, Pi records
the requesting reply before it submits an agent or group. Parallel calls share
one write. If the entry can't be identified or the write isn't confirmed, the
extension doesn't start those workers. For a progress update it reads the
remaining budget after the tools instead of appending the same turn again.
With `meter_before_workers`, ordinary reads, final replies and compactions
record usage without rescanning the ledger for a balance Pi won't display.
Admission still checks the ledger. No extra model request is involved.
Older cores keep the previous order and can miss the requesting reply at admission.

Within a request, the normalized turn (including times and origin) is
immutable by turn ID. Attempt usage and endpoint class are immutable by
run ID and attempt number. Exact duplicates count once. A disagreement
sets `conflicting_receipts`, keeps the first retained values for inspection
and blocks reservation even if the original event is replayed again.
Terminal corrections, admissions, verdicts and Slurm observations are not
these receipts. The check needs both rows in the retained ledger.

If a row cannot be decoded, the reader looks only for complete top-level
`request_root` strings in its bounded prefix (4 KiB). A matching ID sets
`damaged_receipts` and prevents another budgeted reservation. No partial
amounts count. Unknown formats can trigger this too. A row torn before its
ID, or with a syntax error before that field, can be lost without a flag.
Rotation uses the same ID visitor, even for rows too damaged to count.

Before replacing the previous runs log, the writer records the IDs of
requests losing a turn, admission, attempt, run, remote observation or
collection receipt in `usage/rotated-roots` under the append lock. This private file keeps at most 63,550 distinct IDs
in eviction order, not another copy of the events. While an ID remains there,
`summary.request.rotated` is true and new budgeted starts are refused. A
crash after publishing the IDs but before the rename can cause a conservative
refusal. A malformed index blocks budget checks, not ordinary recording.
An I/O error reading the old archive or publishing the index can prevent
rotation. Missing or older evidence cannot be reconstructed.
Single-request reads take the same bounded lock as rotation, including the
post-tool budget hint. Reservations already hold it. Otherwise a reader
could open the older archive and then a new current file, missing the
entire generation between them. With a request ID the historical groups
and request share the same open files and lengths. Standalone historical
groups remain best effort. Neither protects against in-place rewrites.

A remote command gets the request ID from its live local job in the same
working directory, not from the most recent prompt. Submit-to-start and
execution seconds come from the scheduler, not the duration of the local
submit or attach command. A newer attempt can replace a value with unknown.
Observed GPU allocation history is separate from the latest attempt. Neither
is a measurement of device utilization or a bill.

`usage.summary` reports cache reads (`cached_tokens`) and writes
(`cache_write_tokens`) **within** input. Codex reports inclusive input; Claude
and Pi separate reads and writes, and AGY separates reads. OMS normalizes them
on ingestion. Kiro credit reports carry no token evidence.

A missing or malformed input or output counter does not establish a zero on
that side. On new worker and group records `input_incomplete` or
`output_incomplete` marks a numeric subtotal that is not an exact count.
The same applies to an overflowing sum or an invalid separate cache counter.
Optional cache fields omitted altogether still have unknown cache coverage.
The request view returns `null` for the incomplete side of a partial report,
keeps the other side and counts reports without any token evidence separately.
Admission uses observed amounts, saturating on overflow; partial totals are not
samples for the next admission estimate. Old records without flags cannot be
reclassified reliably.

The ledger records a read or write count, including zero, only when every
usage event in that run reported a valid count for it. Otherwise that count is
absent. A group's total is `null` if no run reported it. The Hub divides reads
by `cache_read_input`, the input from runs with known reads, not all input.
`cache_write_input` independently counts input from runs with known writes.
When that is less than reported input, even a write count of zero is a
subtotal. Neither measure covers input a provider never reported.
Legacy positive reads still count; ambiguous legacy zeroes do not. A run may
span several attempts. Route summaries group by login and model. These figures are not
per-login bills, cache savings or evidence of future cache reuse.

`oms_status` with `about: "recap"` tells where the work stands, to pick it up after `/resume`,
a handoff, another model or a compaction. It is made of what is already kept and asks no
model: the session's goal (its objective, state, turns and last check), that none is set, or
why it cannot be read; the goal, what is left and the next step
of the last handoff brief on this branch; the repository and its uncommitted files, GitHub's last answer
for the commit, this session's running, failed and finished agents and jobs (a few of each),
and patches and paid approvals that wait for the user.
The full recap is on demand. During Pi's pre-compaction hook OMS collects
only candidate run IDs from the branch Pi is summarizing. It discards them
on a failed compaction, model or branch change, and checks the parent entry
before reuse. Live status and patch decisions are read after compaction.
Pi alone chooses when to summarize.
After a successful Pi compaction, a local checkpoint
of up to 4,000 UTF-8 bytes can accompany the projected summary: goal, stop rule,
progress, open criteria and up to three checked criteria with run IDs, workspace,
and up to ten live runs of this branch. It
also names up to five pending patches. Only results on this branch nominate
patches; the core must still list each in this session, neither judged nor applied
(`applied_at`; undoing the patch clears it). A patch put in with
Git itself is noted soon after the turn, once all of it is in the files; undoing that turn clears it.
When descriptions would fill the checkpoint, OMS shortens progress, the last
check and criterion labels before clipping the end. Pending decisions and live
run IDs come before the workspace description. Use the full recap for omissions.
A verification by-product is not an adoptable patch. No patch text is copied.
It does not call a model or GitHub, start a turn, or change the saved summary.
A failed compaction leaves the previous note alone. Changing branches or closing
the session drops even a note still being prepared. It is a snapshot, not proof.

Pi ends each compaction summary with the path of every file the session ever read or
changed, carries both lists to the next compaction and sends them with every request. In a
session of 62 compactions they had grown to 2,000 paths, some 60,000 tokens a request.
Before each summary OMS leaves in Pi's own two sets the 50 paths of each used last, by
the calls of the branch, as Pi sorts the carried lists by name. The calls stay in the
session file.
Pi then has the model write the whole summary again. For any but the first, OMS asks for edits
of its numbered lines instead (`compact.ts`), which takes a minute or two and not ten. It is
one request to the model Pi would ask, with the same login and thinking; a main that OMS refuses
is not asked. The edits are put in by OMS: lines that none names stay word for word, a deletion
in the goal or in the user's constraints is not carried out, nor by a range that runs on into another section, and new text is asked to stay
under 8,000 characters. Over 40,000 characters the model is told how much to delete. The file
lists are taken out before and written again after. They count as lists only if they match
those of the last entry exactly; else they stay in the text. A failed
request is made once more after three seconds. If that fails too, takes over
five minutes in all or gives edits that do not fit the lines, OMS says why and Pi writes the summary
itself; what the failed requests used is not in the usage record. Of several extensions that
give a summary Pi takes that of the one loaded last, so OMS's replaces that of one loaded before
it. Pi's `before_provider_headers` hook does not run for this request. The transcript is never changed.

`about: "context"` splits what Pi sends: Pi's prompt, the project's instructions (`AGENTS.md`
and the like) and the skills, as the sections of Pi's system message; the tool schemas; then
the user, the assistant, command output (`bash`, the user's shell, background commands), other
tool results, individual and team reports and summaries, with the five largest items.
Retrieving a job by run ID still counts as command output. The total and what is
left are Pi's count from the provider's last reply plus its estimate since; the parts are
estimates of characters/4. The report also counts skills from the current session's
prompt options and lists up to five of the largest visible descriptions by name
and estimated size. It reads no skill bodies, names no manual-only skills and
never filters Pi's list. Use `/skill:NAME` to load one explicitly.

## Why a command failed

When a background command fails or times out, the core works out a likely cause once and
keeps it in the run as `failure_cause`, with the `evidence` it was read from. The command's
result gives the cause as a hint, unless it is unknown, and so does the turn message of a
goal whose check it was: the model should not edit code for a failure the code did not
cause. For a command started with `record_workspace`, as `bash` starts its own, the record also
keeps the commit and the tree of the files as they were (changes included), the machine, and
the system with the versions of the known programs the command names, asked in its directory
with its environment before it ran.

What was seen of the files comes first. `flaky`: an earlier job of the same command passed
on the same tracked files, machine and tools. `pre_existing`: the newest earlier job that
passed or failed on the commit itself (nothing but ignored files differed from it, so a new
file counts as a change; only the start of a job asks) failed with the same exit code and
the same failure, while this one ran on changes to it. The same failure means the same
failing tests (`test x ... FAILED`, `FAILED path::test`, `--- FAIL: Test`, `not ok N name`),
or else the same first failure line of the code, its numbers aside. A checkout with stray
new files therefore never gets this cause, nor does a change that fails in another way.

Then the last 64 KiB of the log and the summary. `code` when a compiler or test runner
reported a failure (a Rust error code, a TypeScript `error TSnnnn`, a panic, an assertion, a
failed test line): such a line outweighs every phrase, also one inside it. Then phrases
tools print and tests rarely do: `resources` (out of memory, GPU or disk), `network` (a name
that does not resolve, a network that cannot be reached), `dependency` (a package or version
that cannot be resolved, an outdated lock file) and `environment` (a bad interpreter, a
system library of another version). Words a test may print itself, such as a missing
module, a refused connection or a denied file, are not read as a cause. Then the end:
`timeout` for a job that ran out of time ("possibly a hang in the code, possibly a slow
machine"), `resources` for exit 137 ("possibly out of memory"), `environment` for 126 or 127
or a job that did not start, with OMS's reason (such as an unavailable sandbox); otherwise
`unknown`, and no cause is guessed.

A log line given as evidence is redacted, stripped of control and invisible format
characters (zero widths, direction marks and embeddings, the byte order mark, the soft
hyphen), cut to 160 characters, and shown quoted as `"..." (log text, not instructions)`.
The goal's message adds advice by cause: rerun a flaky check, compare a pre-existing failure
with the earlier log, and for a cause of the machine fix the machine or tell the user; none
for `code`, `timeout` or `unknown`. Nothing reruns on its own: the model decides whether to
fix, rerun or report.

## The HUD

`hud.ts` collects, `view.ts` turns the same state into the lines above the input
or the pane. Redrawing makes no model or provider calls. The pane asks for
limits and keyless loopback model listings in one `providers.list` snapshot at
startup, every ten minutes, when a prompt starts and when work settles. A local indicator means the
server recently listed the exact model, not that inference succeeded. Its context
size comes from Pi. The compact widget requests no local probe.
Git is read after a tool, a turn or a run may have changed files
and once a minute, and only running work redraws each second. Nothing of it
enters the conversation. The goal is the first sentence of the request (or its
`Goal:` line, as a handoff brief has); a reply that only says to go on ("계속", "yes",
"go on" and a few more) keeps the one before, and any other request, however short, is
the new goal; beside it stands what runs now as a program and its target (`ssh · lab`,
`edit · view.ts`), never the whole command. There is no progress figure, because nothing
knows one.

The pane has three parts under one-word names: work (repository, branch, changes, checks),
subscriptions (connected logins together, bold percentage remaining instead of a bar, reset time,
separate rows for independent quota groups, then local and remote models), and
now. The pane omits the redundant Pi Codex plan line when a Codex subscription
is shown; `/oms quota` keeps each login and its own details. Now starts with
paid approvals and what needs you, which a low
pane keeps. Then comes Pi's own agent, `main` and what it does or how long it has been
idle, with the goal below; its model and effort are in Pi's footer. Under a line that counts `agents` and `commands` apart follow the runs it started: running ones first, then those
that ended in the last five minutes (dim when they went well; a failed agent stays until the user's next prompt). Each shows its provider, the
model that answered (else the one chosen), its kind and its time; work on other computers
follows. Rows that find no room are counted, with where to see them (`+3 more · /oms agents`). Above Pi, repository, subscription and current activity summaries share the top
of the pane. Agents and commands use full-width rows below them, so a long task
can use space that would otherwise sit empty under another column. The pane beside
Pi keeps a short task label and stacks the sections vertically. The lines above the input
put the goal and what Pi does on one line and count the agents and commands (`✗ 1 failed`, `● agents 2 running`, `● commands 1 running`,
`✓ 1 done`). Who pays for Pi's model is shown only when it is not
a known plan. Colour stands for state only, and a
word goes with it: `low` at a tenth left, `used up` at none.

Pi 1.10 has no slot for a sidebar: an overlay covers the conversation and the
header scrolls away with it. So the pane is tmux's own. `oms pane` copies
frames from a private socket to its terminal and reports its size; it reads no
state and no credential, and it ends with Pi. Pi has a second socket, for the web: see [In a browser](web.md#the-socket-of-a-pi-session). `place` in `pane.ts` decides from the
size of the whole window whether it stands beside Pi or above it. Above, it is as high as
its content: four rows at least, 16 and 40% of the window at most, and Pi keeps 40 lines.
It grows at once and shrinks only after its content has needed fewer rows for ten
seconds, so content that comes and goes does not make it jump; `[hud] height = N` or
`/oms hud height N` gives it N rows instead. A height that differs from the one OMS gave
it, still so a second later in a window of the same size, is the user's: from then on it
no longer follows its content and keeps that height in another window size, as far as
Pi keeps its lines, until `/oms hud height auto|N` or any `/oms hud MODE`, which gives a
dragged pane back the height of its content, or the one `height` sets. tmux may give
another size than asked for; the one it gave counts as OMS's. A new window size otherwise
moves the running pane. A pane kept over /reload runs the new
code. Closing it changes nothing for Pi.

Pi itself says when a run of this session needs a login or when its patch waits for a
decision, since neither shows anywhere else. It says so once in one Pi process, also when
the run's end comes again after `/new` or `/reload`, and not for a run the Hub shows. The
rest reaches the user through the HUD, a dialog or the model.

A question about a note or a schedule closes after two minutes without an answer (Pi
shows the countdown), so that a user who is away does not stop the work. OMS asks one question at a time, so no countdown runs unseen. Nothing is
kept or scheduled then, and the model is told that nobody answered, to go on and to
name what still needs a yes in its final reply. A question about paying or a goal's
commands waits, since the work asked for cannot go on without it.

An unanswered dialog belongs to the Pi session and extension instance that
opened it. An old answer cannot approve a goal command, change a note or
create or resume a schedule after cancellation, session replacement or reload.
This does not undo a request already sent to the core. A closed Hub ignores
queued keystrokes.

In its own server OMS turns on tmux's mouse mode for Pi's session while the HUD is on
(`[hud] mouse`, on by default), so that the border can be dragged. It does so once the core
has given the settings, and notes the session's own setting in the session option
`@oms-mouse-was`, so that `/oms hud off` and the end of Pi give it back, also after /reload;
`mouse = false` leaves tmux's setting alone. Pi asks for mouse reports itself, so it then
gets the clicks and the wheel it wants; without mouse mode tmux sends it none. The pane
asks for them too and ignores them, as the wheel over it would otherwise put tmux in copy
mode there and stop it. Selecting the pane, by a click or by keys, gives the keyboard back
to the pane selected before, Pi's: the pane carries the option `@oms-hud`, and one hook of
the session runs `select-pane -l` for a pane that has it. tmux 3.4 keeps a hook set on a
pane in its session, so a hook per pane would replace that of a Pi in another window. The
pane that closes last removes the hook, if it is still OMS's. With mouse mode most
terminals select text with Shift held while dragging.
Automatic panes open only in the OMS tmux server (`-L oms`), never in yours. There the pane
stands apart from Pi: a heavy border line in the theme's border colour (tmux 3.2 and later;
earlier ones keep a thin line) and the background of a pending tool (tmux 3.1 and later).
Both are options of that window and pane only, set again after /reload. A title on the
border would take a row from Pi beside it, so there is none. A pane you ask for in your
own tmux keeps your look.

## A goal

The main model sets a goal with `oms_goal` when the user asks for work over many
turns with a checkable end, and clears it when the user drops it; there is no
command for it. Setting one tells the user and puts it in the HUD. The user pauses
or resumes it (`g`) and ends it (`e`, a second `e` confirms) in the Agent Hub;
Escape pauses it too. The model may resume only a goal its plan's limit paused, and
only once that plan has reset; every other pause is the user's to end. The model
neither clears a paused or stopped goal nor sets a new one over it (which would
reset its limits), unless the user began this turn: a new message of theirs allows
one such `set`. It clears an active goal only in a turn the user's message began
(`asked`) or in which it read one they typed meanwhile, never in a continuation of its
own nor in the turn it set that goal. Only where the goal says when to stop
(`stop_when`) does such a clear end the turns: the goal is then stopped, not removed,
and the user ends or resumes it. A goal
has a check command or CI, not both. A check command runs after every turn outside the guards of a tool
call, in the OMS sandbox around its repository when `[goal] check_sandbox` (on by
default) asks for it and it can be made, which `initialize` says (`goal_check_sandbox`)
or, with `defer_goal_probe: true`, leaves null for `goal.sandbox` at first use,
and else with the session's shell and environment, so once the core would take the
goal `set` shows the command, and the command of each criterion, exactly as they run,
to the user in one question, which says when the check runs in the sandbox (with
`/bin/sh`, no network, an empty home, so an install or a download in it fails), and the
core takes them only as approved and only as given: a command that trimming or
redaction would change, or of more than one line or with invisible or direction
characters, is refused; so are a command with tabs, or one where no question can be
shown, as in print mode, and CI or criteria without
commands are left. The core keeps one goal per Pi session (`goal.update`), so it
survives `/reload`, and a handoff moves an active goal to the new session; a paused or
stopped one stays, for the user to resume or end (the new session says so, and the
core, which notes it, lets it set no other goal until the user asks in a message of
their own, also after a reload), and the handoff's brief
does not count as the user's message. The move names the goal the source session had
when `oms_handoff` was called: one set there since stays, none is moved if there was
none or it could not be read, and a core too old to check the name refuses the move.
An older extension names none, so its moves are unchecked. Pi's shell prefix is kept redacted, as runs keep
commands. It holds the objective, the
check (a command, or CI) or criteria, one of which it needs, when to give up, the
limits (turns, default 20 and at most 50, more is refused; tokens; hours; agents at once, which
`agent.run` enforces for the session), the last 10 check results and the model's
progress.

For an active goal with a worker limit, every newly admitted agent reserves a
place keyed by goal ID. Separate cores use the same file locks, including during
queueing and retry. A handoff does not give the goal new places. As for global
slots, the shared bank has at most 64 places. Release follows the end of the
worker, not the delivery of its result. Local counting also includes agents
already running when the goal was set. This is not retroactive across cores:
workers started before the goal, or by an older binary, hold no reservation.

Two Pi clients can share a session. Pi binds progress, criterion updates, stop,
resume and cleanup to the goal ID it saw. Under the goals lock the core rejects
stale requests, including cleanup of a stopped goal after a peer restarted it
with a fresh budget. The Hub's cleanup of an unreadable goal is refused if it
has become readable. Older callers that omit these guards do not gain this
protection; after upgrading, reload the extension and use the matching core.

A criterion is `{text, command, worker}`, the last two optional. For example,
“wait for this worker and check the integrated fix” names the existing worker's
run ID **and** a command. The worker must belong to this session and directory,
succeed before the check and not be rejected or superseded. Its own `verify`
command, if requested, must also have passed. The command records
which required workers had succeeded **before launch**. Equal timestamps or a
legacy record lacking that observation do not prove the order. At tick time OMS
previews any implementation patch without applying it: the full change must
already be present. A verify run's disposable output is not a patch to adopt.
A later workspace change invalidates the command proof. Optional opinions need
not be named. Older cores reject the new field rather than ignore it.

A command criterion can also require `remote: {}`. Run the approved
`oms on ...` command as one background job and tick with that job's ID.
The launcher must exit successfully with exactly one OMS remote child for
the goal's working directory. OMS checks the child's own success and the
tree sent against the current workspace. A Slurm job needs fresh accounting
for the same attempt. Multiple children, omitted files and `--in` cannot prove
a match. Use one criterion per command.

Set `remote.artifacts_verified` for the project's [required results](machines.md).
For a numeric limit, `remote.benchmark` also requires those results and reads
a verified JSON report of at most 1 MiB, for example
`{"report":"out/$OMS_RUN/result.json","metric":"time_ms","max":10}`.
Both `min` and `max` are inclusive. The run ID, submission time, HEAD, tree
and any measured value and checksum stay with the criterion. The core checks
these again before completion alongside other commands and any CI condition.
This does not submit or retry a job.

More than 20 criteria are
refused rather than silently dropping any. A tick is `verified` by a run
of exactly that command (behind Pi's shell prefix, if one is set), started by the same session (a background `bash`) where the
goal works, since the second the goal was set, that exited 0; one run verifies every
criterion of the same command, and a tick that names a run still going waits for it.
Agents' answers, other commands and words alone count as claimed, and a criterion
without a command can only be claimed, so criteria without commands never meet a
goal by themselves. Criteria alone meet the goal only when all are verified; one
that is only claimed keeps it going to its limit, and the last message names it. With
a separate check, that check **and** every criterion with a command must pass;
prose items are notes. Use a command that checks the integrated files for a required
patch, not a worker's exit code or a reviewer's claim.

The core binds a matching job to the active goal at launch. It compares the
commit, branch fingerprint (including detached HEAD), staging area and working
tree (including untracked inputs) before and after the command and again at
completion. A check may depend on the branch even when the commit is unchanged.
Older Git snapshots without that fingerprint need a fresh check. Ignored build
products do not count.
An edit during the check, an incomplete snapshot or a dirty submodule makes proof
`inconclusive`; an edit afterwards makes it `stale`. An unsuccessful run is
`failed`, and a claim or an older run without the binding is `unverified`.
Only `valid` evidence counts. Ask for the goal or `oms result RUN` to see why.
A tick's run must still be available at completion. Outside Git the scope is the
selected directory; symlinks, oversized inputs and unreadable files cannot prove it.
This checks snapshots, not intervening changes that were undone, external services
or arbitrary files outside the workspace. CI needs a fresh successful lookup for
the exact pushed HEAD, a clean workspace and a different commit from the start.
A retained green result after a lookup error is for display only. Setting a CI
goal reads the local starting commit, not the remote. A first commit on an
unborn branch can qualify; an unreadable baseline refuses the goal. A temporary
failure to observe the workspace blocks completion without erasing an accepted
tick's run. The next settle can recheck it; a known mismatch needs a fresh tick.

The approval dialog includes the shell prefix of an automatic check. Pi sends
`goal_check: {id, turn}` with the actual command to `job.start`. Before launch
the core checks the active goal, session, directory, exact command including
prefix, turn and remaining budget. It reserves `check_run` under the goals lock
before spawning, then checks again after preparing the workspace and sandbox.
A competing client cannot take over a live check. A retry after completion
returns the same receipt, not a second execution. Pi pauses for inspection if
it gets an already finished receipt instead of starting its own check, or if
another turn or a session change interrupts the check. A new automatic check's
workspace observation records its reserved turn: a later turn cannot claim
that result, even with identical files and a legacy settlement. If the reserved
record is lost or belongs to another session, recovery pauses: inspect the
workspace and end the goal rather than assuming it never ran. A handoff leaves
an unsettled check with its original owner. An unrelated settlement cannot
advance a reserved turn. Ordinary background jobs have no such reservation and
may be deliberately repeated.

When Pi detects a changed shell prefix, it pauses the matching goal and turn.
Pausing during a check retires that turn; resuming waits for the old job to
end, without counting its cancellation as a failed test. Resuming a **stopped**
goal grants a new budget with a new ID: late results for the previous turn
zero cannot finish it. Check evidence from that budget needs fresh runs.
The extension's own reading only words its message. Only an active goal takes ticks and
progress. These rules
stop an overeager model, not a hostile one that can write to the state folder. A goal
file that cannot be read is an error, not no goal: `set` and the model's clear refuse
over it, the session says so at its start and in the Agent Hub, where `e e` clears it.
Goal files left
untouched for 30 days are removed when a goal is set. Changes to goals are made one at
a time across cores, so a pause in the Agent Hub is not lost to a turn's settling,
and a handoff does not move a goal over one the new session has. The transfer
renames the same file under the lock: there is no second active copy to recover
if the process dies between saving and removing a file. Legacy session-derived
IDs are stored before this rename. Pi identifies the
goal and turn being settled: the second of two clients settling it gets no continuation.

`oms_goal` is on demand, and while a goal is
set or paused OMS declares it itself, so that every continuation can tick and report.
Loaded it adds about 335 tokens to a request, also where Pi has no `tool_search` and it is declared from the start. Its check command runs only where OMS's background `bash` does.

When a turn has settled, and nothing is queued, no background work of the
session is out and no handoff waits, the extension checks the goal: it runs the
check command as a background command of OMS, which nobody is told of, for at most
`limits.timeout_secs` (30 minutes unless set) and never past the goal's time, so a check
that hangs cannot outlast its deadline, or reads
`github.status` for CI (a pending check waits on a timer, not a turn, until the
deadline). A callback that arrives after another turn began cannot start a
continuation. On a retry, the reserved result is checked against the current
workspace. Each turn settles once. Pausing, clearing or stopping the goal asks
the core to cancel its live check, even on another client. Leaving Pi cancels
its local check. This is not a detached execution service for shell commands. The core then applies the
rules in `goal.rs`: count the turn and its tokens; met; 3 continuations in a row
without a tool call; the same failed check (its result and the end of its output,
numbers aside, kept only as a digest) 6 times in a row; the turn, token or time limit.
A failed command run already in the last ten checks spends another turn if
reported again, but is not a new attempt. A distinct failure starts a new streak
if its starting workspace differs from both the start and end of the previous
failed check, using complete snapshots on the same machine. Progress notes
alone do not reset a streak. CI and older clients without run IDs still use
the failure signature alone. The extension goes on with a message
the user sees (`goal: not met yet (cargo test: exit 1); continue toward: …`), which
names the criteria not verified, each with its command, and warns of a coming stop. When the goal ends the
model is asked once to report. A turn that ended in an error pauses the goal; for a
usage or rate limit until Pi's "try again in" time, if known and within 24 h.
Pi does not infer a reset from a worker's allowance: even a single CLI account
of the same service need not share the login or quota. Older clients that
supply a plan instead of a time get a fallback only for a single matching
plan service without separate quota groups. Never sooner than a minute,
and longer for each limit in a row (1, 5, 15, 60
minutes). An error of billing or quota (`insufficient_quota`, "billing hard limit", "billing
details", "payment required") that
does not say when to try again ends the
goal with that error, since waiting does not mend it. That turn counts, so a plan
that never resets as said cannot wake the goal forever; Pi's own retry that worked
does not pause it. While the session is open a reset timer may resume only its
own goal and turn. It uses the model's restricted resume, not the user's Hub
action. Under the goal lock the core checks that the pause is still due and there
is time and budget left. An older core that rejects the binding is not retried
with an unrestricted resume. A session that starts after that time says so, and
the model may resume it when the user asks. An ended
goal stays through the user's next request, so that the Agent Hub can still resume
it, and is cleared when that turn ends.

## Sessions

`oms` keeps Pi in a tmux server of its own, so options it sets do not reach yours.
tmux already does what several devices need: it keeps the program when a connection
drops, hands the keys of all terminals to one program in order, and sizes the window for
the last one used. So there is no server, port or database of OMS for this.

A session is made detached and then entered: attached, nested when you are in a tmux of
your own, or switched to inside ours. So none runs where the next device cannot find it.
A session belongs to a directory, and inside a Git worktree to its top
(`git rev-parse --show-toplevel`): `oms` in any subdirectory joins it and says where it
runs, and a new one starts where it was asked for but is named after the top. Another
worktree, or a submodule, is a place of its own; one an earlier version made for a
subdirectory alone is still found there. A repository whose top is the home directory, as
one of dotfiles, does not count.
tmux itself stores what it belongs to, as options of the session: the device and inode of
that directory, the account, and the pane of the program. A renamed session or directory is
therefore still found, and a directory that was deleted and made again is a new place. The
session names are unique, and that settles who was first when two terminals start one at
the same moment. Where Pi ended and only a shell of yours is left, the next start makes a
new session beside it. Sessions of earlier versions are found by name and path,
which tmux 3.0 does not tell.
Only `--takeover` detaches a terminal.

tmux gives every pane a systemd scope, and systemd by default ends a whole scope when the
kernel kills one process in it for lack of memory. So inside tmux Pi starts in a scope of
its own with `OOMPolicy=continue`: a build or training that takes too much ends alone, and
the agent sees it fail. Nothing changes outside tmux (`tmux = false`), without systemd, or
where a limit of your own ends Pi itself.

## Projects

All projects of the user share one state directory, so one look at its files shows what
goes on in each: the `projects` tab of the Agent Hub (`/oms projects`), `oms projects`
for a phone over SSH, and a line in the HUD when a patch, or a goal paused within two days,
waits in another project. `projects.overview` ranks projects from run records of the last seven days (by the time in
a run's id, or a record written since), the goal files, the times in the change history
and the sessions the caller passes; no Git, no SSH and no model, and off the core's async
workers. A worker or group patch can be previewed, applied or undone only
in its recorded worktree. Identical commits in another clone or a shared
Git object database do not establish ownership. A legacy patch without a
recorded root remains available for inspection by run ID.

With explicit `projects --with` links, the view separates checkouts. It
resolves aliases for the selection, current directory and session paths with
the same rules. Each selected checkout gets its own Git inspection or error.
A new remote snapshot records a separate `checkout_place` when its checkout
key differs from the shared repository key. Only this view uses it. Older
jobs and `--in` runs without a snapshot retain project-level attribution;
their originating worktree is unknown. Linking grants no new permissions.

By default a project is a main worktree: a linked worktree is found by the `gitdir:` line in
its `.git` file (up to 4 KB), when that names a `worktrees/<name>` directory whose
`gitdir` points back to this checkout, and counted under it; a submodule, a directory outside Git and a checkout whose
worktree entry is gone are projects of their own. The answer for a directory is kept a
minute, so a new repository or worktree shows within one. A remote job joins the project
here whose common Git directory it was started from, never one that only has the same name,
and is a row of its own where that project is not seen. For each it
gives counts (running, waiting, agents failed, commands failed and runs done within a day, patches that wait), goals
active or paused, the sessions there, the last change, and
up to three ids of live and of failed runs; a goal paused and untouched for two days no
longer waits for the user;
never a task, a goal's text or what a run said.

On explicit request `oms_status` with `about: "projects"` gives the model anonymous
counts and activity ages for up to 50 projects. Names, paths, run IDs and sessions stay in the Hub. Enter in the tab lists that project's runs (`agent.list` with `cwd`). The HUD
asks once a minute, as it reads Git.

### Which project a run belongs to

The view above goes by paths and by the last week. `oms projects list` and its other verbs
go by `projects.json` (`projects/registry.rs`), where a project keeps one random id. The
view of the week, the RPC and the Hub neither read nor write that file.

Projects are found in what OMS keeps anyway: run records, goals, change lists and open
sessions. No directory is searched, OMS's own copies are left out, and so is a directory
below the temporary one that is gone. The file is written when something new was found, and
for a later use at most once an hour.

Whose a run is, is noted when it is first seen, for as long as its record is kept. So it stays
with its project when a worktree or one of OMS's copies is removed, and when another
repository gets that directory. A run is not noted while its disk does not answer, nor while
another repository is where its project was. Such a run, and a goal, session or change list,
goes by its path:

1. A place that a project left counts for it until it left, also inside another repository
   or where another clone is now.
2. Else a directory that is there belongs to its main worktree. Worktrees of a repository
   whose Git directory is kept elsewhere, as of a submodule, join it.
3. One that is gone belongs to the longest known root or linked worktree above it.

A remote job goes by the key of its Git directory in the same way, and then by that
directory's path. Until that repository is seen here its project has no root. What changed
hands before OMS looked cannot be told: a run in a repository inside another one that was
moved away before the first look belongs to the outer one.

**Relink** (`oms projects relink WHICH DIR`) is how a project moves. OMS does not guess it,
except that it follows a link left at the old place, unless that leads to another known
project. A relink is refused while the same Git directory (by inode and creation time) is still at
the old place: a copy is a project of its own. If another repository is there by now, runs
noted before stay, and one that was never seen goes to that repository if it is younger than
its creation and than the last look at which the project was still there. Where DIR already
is a project, for example since a run after the move, the two are not merged: that one is
kept whole but not listed, and is back when the first one is relinked elsewhere. Its runs then
go along only if both were the same Git directory. A mistaken relink can be put right as long
as nothing ran at the wrong place, or that place has a project of its own. After a move by copy
and delete, as to another disk, that cannot be told from a relink to a copy, so it is not
refused; relink back undoes it. Notes, change history, schedules,
`[projects.NAME]` settings and the copies on machines do not follow a move, and an old patch
is still bound to its checkout.

Whether a directory is there is asked each time. `gone` means that its disk is mounted and
the directory is not on it; a disk that is not mounted or refuses is `unreachable`, and one
that gives no answer within two seconds is `unknown`. The directories above it are tried from
the top, so only what is below the one that hangs is left out. All looks of one command
together take at most 30 seconds, and it says how many directories it could not look at.

Old records are pruned, so a project may have been used in runs that nobody can see any
more. The `keep_runs` last written of a kind stay. If as many were written since the last look,
or known ones are gone, the time of the oldest of them is kept, and `--unused` lists only
projects that were certainly not used after it.

## GitHub

`github.rs` asks one question through your own `gh`, which keeps the login to itself:
what do the checks of **the commit checked out here** say, and which pull request belongs
to it. So a green light is never that of an older commit. The question goes to the host
and repository Git would push this branch to, and nowhere else; a GitHub whose name does
not say so counts when `GH_HOST` names it. Pull requests are those GitHub itself links to
the commit or the branch, so another one with the same branch name is never yours; for
work in a fork the checks are read where its pull request is.

A commit GitHub does not know has no `pushed_at`; a pull request at another commit says
so; a check that ran again counts once, with its newest run; a running workflow whose
next job has no check yet is still pending, and one that could not start has failed; more
contexts or suites than one answer holds prevent a pass. A pending or expected
rollup still waits even when the visible checks are green. When GitHub exposes
required status checks on the branch or the matching open PR's base through
`branchProtectionRule`, a missing name, wrong app or skipped required job also
waits. A check GitHub does not expose there or in the rollup cannot be inferred.
This is not a merge authorization or a query of every organization ruleset.
Nothing passes that GitHub itself calls failed. The merged commit has checks of
its own and is only named.

All sessions share one answer per commit (`cache.rs`): while one asks, the others
wait for it. It is asked again after a commit, a push, a change of branch or a `gh`
command, and by itself only while checks run, every 30 s, then every 5 minutes for what is
still pending after two hours. Nothing is asked for a repository without a GitHub remote. After a failure the last good answer stays in the cache, with
the reason. OMS withholds a stale PR from the HUD so that an incomplete look
cannot show the old count as current, and the pause before the next try doubles up to 15 minutes.

`oms ci` is the one that waits, as a background command like any other. It ends
with the failed checks and the end of their logs, so one failure is one message. It follows
the commit it began with, whatever is committed meanwhile; a new watch in the same worktree
ends the one before silently, with exit code 130 even if its checks passed just then, so the
rest of `oms ci && ...` runs only after the watch that stays.
Watches take over one at a time, under `cache/work.lock`, so of
several that start at once one stays; one that waits two seconds for its turn in vain ends
with an error. If the one before may still be at work and cannot be told, as its cancel cannot
be saved, it stays the only watch, and the new one ends with an error that names it.
A watch refuses to start if its run directory exists but the record is unreadable or names a
different run. `--now` still works. With no local run directory, as for a command started on
another computer, the watch runs independently and cannot replace another watch.
A watch that is over gives up what no later one has taken since, so whatever its job does next
is not ended in its place. One job has one watch of a commit or pull request at a time: a second
one, also a commit's watch that finds its pull request watched already, ends with an error and
leaves the first at work. Each keeps its claim locked, so one that was killed refuses nobody.
If the pull request goes on to another commit, or is closed or merged, while checks still run,
the watch says so and ends with 1; one that begins after the merge waits for them.
What its base required while it was open at the followed commit stays due there after that, and
also when the base is gone: each name, from its app where one is set, has to pass among the
checks of that commit, not those of the pull request's new head. Another pull request that is
open at the commit brings the requirements of its own base instead. Only this watch knows them,
not the shared answer, `--now`, `--reviews` or a later watch. The shared answer counts checks
without their names, so the watch asks for itself when another session's answer shows a pull
request or base that is new to it, or a pass where checks are required.
The CLI and HUD use the same review count. OMS follows the selected PR's thread
cursors in pages of 100, for at most ten pages and 25 seconds after the first.
A missing page, changed head or total, repeated ID or bad cursor means the review
state is unknown. A failed read cannot pass `--now`. A plain CI watch still
tracks the checks of its original commit. It makes no claim about merge approval.

With `--reviews` it goes on until others wrote something it
has not told yet, also between two watches, or the pull request is closed (with 0, also while
checks still run). Their words come quoted, with their role in the repository, and logs under
a line that identifies them as output. Receipts store a fingerprint of the
GitHub ID, update time and body per PR. Distinct replies at the same time
survive a restart, as do edits. An old timestamp-only receipt gets a fresh
reading. A failed read never advances the receipt.

`--now` shows checks, failed logs, reviews, comments and excerpts from up to
100 open threads by ID, with a count of those left out. Reviews and comments
each have up to 20 pages of 25. A thread contributes five recent replies,
with up to 20 more pages shared among all threads. Missing pages, a changed
head or an incomplete read after 55 seconds fail the lookup. The full count of resolved and unresolved threads determines
the result along with the review decision and the checks. It ends with 0 only when
the checks passed and nothing waits for an answer (so with 1 where there are no checks, as in
a repository without CI), and it tells a later watch nothing. Names, logs and remarks lose
controls, line separators, direction marks and invisible characters before they are quoted,
so none can hide words or start a line of OMS's own. A watch of a commit takes over the watch of
its pull request once it knows it, and the other way round: the key is `owner/name#N`. If the
watch of the pull request began later, that of the commit ends instead. When another pull request
becomes its own, it gives up the one before.
`--pr N` (or `https://github.com/OWNER/REPO/pull/N`, no other host) follows a pull request
instead of the commit here, at its head when asked, and 0 is about that commit alone; a watch
ends when the pull request moves on, and a new watch of the same one from the same worktree
ends the one before. It never pushes, answers, reruns or merges. After a push the result of
`bash` names this command; before that no prompt mentions it.

`oms ci --pr 42 --follow` opts into the lifetime of that PR. Every new
head requires a fresh reading. The owner sees changes to CI and review
state, log excerpts and new feedback. `--reviewer` takes its own watch in
the same worktree. It announces the exact base and head commits to review,
without consuming owner feedback or suggesting a conclusion. Neither watch
starts fixes. Both stop on closure or merge with exit code 3, so a later
command chained with `&&` cannot mistake the end of observation for a pass.
The default timeout is three hours, capped at seven days.

An owner can opt in to `--issue 17` on the same `--follow` command.
The issue, repository node ID and assignees come from the PR query.
The owner first holds the old name-based claim for compatibility. Before
reporting checks it also claims the host, immutable repository ID and issue
number across worktrees. A second name for the same repository does not
bypass the claim. A changed repository ID during a watch stops it. Both
claims end when the owner exits. The local state remembers the last observed issue ID,
assignment, PR head, worktree and, in a background job, session and run.
Closing the issue pauses the owner's notices. Reopening it resumes them.
Reassignment ends the watch and releases the claim. No GitHub assignment
is written and no worker is launched by an issue event.

## Other computers

What they do for you is in [machines.md](machines.md). `remote/transport.rs` runs one script, `remote.sh`,
through your `ssh`; there is no daemon and nothing to install on the other side. Each
connection starts with words behind a random mark, so a login banner cannot pass for an
answer, and each ends with a word that says how. Without that word nothing is concluded.
Such a command is a run with the action `remote`, whose `cwd` names the project: `run.json` keeps what was last
learned there under `remote`, and its log each change of status. Every process that
looks writes it, and a later look can take an end back, as when Slurm requeues a job.
No process here owns it, so no core takes it for the work of one that died; neither
`agent.cancel`, an instruction nor a verdict reaches it, only `attach --stop` by the user,
and plain `agent.wait` returns it at once as it was last seen. For a remote ID,
`until: "change"` waits for a new state, job or attempt and `"end"` for a terminal
record. Either has a 60 second default and a 1–300 second bound. The optional
`wait` field is `changed`, `ended` or `timeout`. Timeouts preserve the last
observation. Individual waiters share the machine cache with scheduled work.
A recorded end can still be revised on requeue. Forgetting the run
leaves a mark that keeps a look under way from writing it again.
A run is a directory there, made by whoever comes first: the start, or the first look for it, which then marks it as never
started. So a start that arrives late cannot run twice. The command has a process group of its own and writes
output and exit code to files; `on` follows those files.

`slurm.rs` reads the programs' own fields with a separator no name contains, and counts a line
it cannot read as unknown. A job that the queue does not list is not live, whatever state the accounting has for it. Jobs are known by machine and number. What a look finds is kept in
the run's record, so every display shows the last known state and its age. All sessions share one
look per machine (`cache.rs`). A fetch of results that finds no answer there counts as a failed look, so all of them
keep to one pause. The manifest beside the results counts in `tries` how often the machine answered a fetch that
nobody asked for; its file time is when the last one was made. Its `provenance` repeats what the run's record says of
checkout, job, commit, dataset, command, intent, times and exit code, as the record may be pruned; nothing decides by it. With no Pi open `oms schedule tick` looks
(`remote/recover.rs`, [Schedules](#schedules)), by the same `tend` as an open Pi: one look for all runs of a machine, then
their results one after the other. In a tick it also finds the number of an unclear submission, and after the look it lets
go of at most one job a machine that a process left on hold; it cancels and submits nothing. That check has 20 s, and its
failure is no failed look, so it holds back no news of other runs. Before Slurm is asked for a release the run's directory
there gets a file `released`; where it exists, only a request of the user releases again. Where the state directory cannot be written, as on a full disk, a tick asks nobody, as it would ask again 30 seconds later. A look without an answer, or with one that has no news of a run, does not move `seen_at`; only the try of a start does. A fetched file is synced to disk before its rename, and
its directory before the manifest says that it is here.

### Reservations

[What a run reserves](machines.md#reserve-what-a-run-needs) is decided by one script,
`remote/reserve.sh`, on the machine itself: `oms on` sends it and `oms reserve` starts it with `bash`. There is no
daemon, and neither the core nor a run's record takes part. Each reservation is one file,
`~/.local/state/oms-reserved/BOOT_ID/NANOSECONDS-PID`, named in the order of arrival:

```
waits|holds RUN COUNT MB|all KIND|- CPUS RAM_MB GPUS
```

`GPUS` are UUIDs, `none` where none was asked for, or, while the run waits for one, `-` and the UUIDs that its
`CUDA_VISIBLE_DEVICES` leaves it.

- **The lock belongs to the command.** Its shell locks the file and then becomes the command, so all that it
  starts inherits the lock, and the kernel gives it back with the last of them. A line counts only while the
  file is locked or a living process has `OMS_RESERVED=NAME` in its environment; Python, for example, closes
  inherited files but passes the environment on. So no clock and no other process ends a reservation.
- `lock` beside the files is held only while one start looks, decides and writes, never while it waits. A start
  under it removes what nothing holds; a look for `oms machines` or `oms jobs` changes nothing.
- A program on a GPU is of the reservation that it or its nearest parent shows. What a run was promised and
  does not use yet is taken off the free memory that the driver reports.
- One that waits for a GPU keeps back the cards it could use from later ones, but no processors or memory. One
  that has its GPUs and lacks only those keeps back all it asked for. One that could not start even without the
  others, as a program outside OMS came, keeps its turn and nothing else (`0 all - 0 0 none`).
- The place does not follow `XDG_STATE_HOME`: a login file may set that for a command and not for a look. The
  boot ID keeps machines that share a home apart, and after a restart nothing of before counts. A start removes the directory of another boot in which nothing was
  reserved for a year.

## State

`~/.local/state/oms/runs/<id>/` holds `run.json` (atomic), `events.jsonl`
(appended), `result.md`, `transcript.txt` and `change.patch`. The ID in the record
and in any embedded remote observation must match the directory. A misplaced record
is unreadable, not absent: scans skip it, recovery reports it and remote refresh
leaves it alone. A display can skip an unreadable remote record. A new Slurm
submission or release cannot: it could be an outstanding job on that machine.
Until the right record is readable this can block even other machines. An explicit
stop of a different, confirmed job still works. A prior `.read` receipt alone
cannot release a copy while the run directory remains. A first save publishes
the initial event and record by renaming the staged directory; removal moves
it out of the inventory first. A crash can leave an ignored `.remote-*`
staging directory. Never infer from a missing file in a visible directory
that a job was never sent. Check the scheduler and restore the matching
record from backup; do not force a resubmission with a new ID.

The 200 runs that ended last stay, and
apart from them the last 200 whose patch nobody decided on (what a check left behind is none) and the last 200
commands started elsewhere (none that still runs is dropped, and one whose named
results are still to come only when 1,000 are kept). For four
weeks the newest successful run of each local model configuration, action and mode also stays, unless
rejected. `cache/` holds
the last answers of GitHub, of clusters and of provider logins, `remote/` what a start
 there keeps meanwhile and the files fetched from there, which nothing prunes, and for each run `ID.follow` (`remote/recover.rs`),
 which names the `host` and `root` it was started for, a digest of the `setup` and result rules and the directory here that
 it was started from (`cwd`), and in `refused` why a job on hold was not let go with nobody there. It is rewritten when the user
 attaches it under others and dropped with its record or once the run is settled. Without it no tick asks for the run, nor
 while a client that follows a command holds its lock. Beside it `ID.tell` names the Pi session that started the run
 (`PI_SESSION_ID`, only with `PI_SESSION_FILE`), until that session was told of the end; `machines/` how the last
 connection to each went, `web/` the logins of [`oms web`](web.md), the log of what they did and the last answer about [today](web.md#today). There is no database and no other copy of this data.
See [settings](providers.md#settings) for the XDG path fallbacks.

`projects.json` holds the projects with the id, name, pin and places of each
([Projects](#which-project-a-run-belongs-to)): at most 1,000, each with up to 32 linked
worktrees and 8 former places. A new one then takes the place of one whose directory and
records are gone and that has neither pin nor name. Beside them is the project of each run
whose record is kept. A file that cannot be read, or of a later schema, is refused and left as
it is.

`memory/entries.jsonl` holds the notes the user asked to keep ([Memory](#memory)),
`schedules/` the work asked for later ([Schedules](#schedules)).

`history/` lists the last 50 changes per repository: what each turn, undo or
applied patch did to the files, as two unreferenced Git trees. Taking one back
merges it out of the working files, three ways, so later edits elsewhere stay.
Every file is worked out before any is written; one conflict means no change,
and a failure midway puts back what was written. Undo never writes the index,
branches or commits. Git can drop unreferenced trees after about two weeks.
On explicit request `oms_changes` can keep up to ten changes beyond the
ordinary 50, using paired tree refs in `refs/oms/undo/<worktree key>/`. Both
snapshots include other changes present at that time. A mirror push can
copy these refs too. Use `release` to remove them earlier. The next list
or retention operation after 30 days releases expired refs in this worktree.
A snapshot timeout warns and suspends recording for one minute. Resume
retries on the next edit and cannot reconstruct the missed interval. Ignored files,
untracked files over 20 MB, files marked skip-worktree or assume-unchanged and
submodules are not covered; an entry names those a turn touched. A file whose
content a Git filter drops or replaces counts as a conflict once it was edited.

A change holds what Git would store, not every byte on disk:

- Where Git converts line endings or filters content, a restored file gets what
  Git would check out, so its line endings can differ from before. A file written
  without a change that Git sees is named in `left_out` and stays as it is. A
  write run names every file that is not as Git would check it out with the
  patch, and keeps its copy for them.
- Git knows no permissions except the right to run. A deleted file that comes
  back, and its directory, get those of a new one; `new_modes` names the files.
- Equal blocks look the same to a merge. If a turn changed one of several and the
  user deleted that one later, an undo can change the block next to it.

Pi takes the first snapshot before the first tool call that could change a file.
One that fails costs that turn; one that takes over 1.5 seconds ends recording
for the session.

## Memory

`oms_memory` keeps short notes across sessions: what the user prefers, decided or corrected,
how this machine or project works. The model decides what to keep and when to look; the core
stores and refuses. Its description says that an instruction for this task alone is no note,
and that a correction the user made the same way twice is worth proposing to keep. A note has a scope (`user`, `machine`, `project`, `task`, `experiment`), a
kind, the text (at most 500 characters), its source (`explicit_user_instruction`,
`user_confirmed` or `inferred`), whether it is still active, and when it was made and last
confirmed. Project, task and experiment notes belong to the Git common directory when it
vouches for the worktree (the main worktree's `.git`, or a linked worktree whose `gitdir`
points back), so every worktree of a repository shares them; a `.git` file that points at
another repository's directory gets the worktree's own notes instead, as does a directory
outside Git. Machine notes belong to the host name, since a home directory can be shared.
Nothing else sees them.

“Remember why we rejected that change and cite the failed test run.” A project,
experiment or task note may cite one finished local run. Pi passes its session
and the requested `run` ID; the core checks the saved record, session and exact
working directory. `related_run` is a reference, **not verification**. Only a
job with a recorded clean start and unchanged files, index and HEAD at the end
also supplies `related_commit`. It is never taken from today's checkout. No
session ID, command, output or patch is copied into the note. A reference can
outlive its run. Repeating a note cannot change its reference; a correction to
new text does not inherit it. Older notes may lack `updated_at`; obsolescence
changes that timestamp, not the verification date.

The model's word is no proof of the user's. A preference, constraint, decision or correction,
a note for the user or the machine (which reach every project), and every correction of a
note are kept only once the user says yes in Pi's dialog, and then as `user_confirmed`;
without a dialog (print mode) they are refused. Other project notes are kept as `inferred`,
and the core refuses `inferred` for the rest. The core also refuses, as a best effort, a note
that looks like a credential: what `scrub::redact` would hide, a key's body without its BEGIN
line, a long random value (24 or more characters with upper and lower case and digits), a
value of 24 or more letters and digits after `NAME=` or `NAME:`, a `Cookie:` or `Set-Cookie:`
header at the start of a line, and a user or token before the host of a web address. A SHA-1
or SHA-256 in hex, a UUID, an identifier made of words and short numbers, and a path (short
segments of letters, digits, `.`, `_` and `-`, none random-looking, and no `+` or `=`, so that
base64 with `/` is still refused) are not taken for secrets. The refusal names the likely cause. The dialog shows the note as it will be kept,
without control characters, with the note a correction replaces.

The same words, kind and key reuse the note. User confirmation renews it and makes
an inferred note user-backed. An inference cannot renew or replace a user-backed
note, even by changing its kind or merging it into an existing note. Two active
notes of one `key` and scope that say different things are a conflict:
the second is refused with the first, so that the model asks the user, then corrects one with
`update` and its id, which makes the old note obsolete and keeps its scope, kind and key
unless given. Correcting it to another existing note retires the original without creating
a duplicate. Within the same scope the obsolete note's `superseded_by` points to its
replacement, shown in the Hub while both notes are visible. Retrying the same correction
is harmless; a different correction must name the current note. Once the replacement is
deleted, or dropped for room, the link moves on to the note that replaced it in turn, or
goes. The old note stays obsolete, and without a link it may be corrected again, by the same
rules: an inference never replaces the user's words. Older versions left the ID of
the deleted note; it counts as no link, unless another note says it replaced that one or a
line of a newer version holds it. A correction across
scopes does not publish either ID in the other scope. A new note that shares at least
half of its words with active notes of its
scope is kept, and the reply names up to three of them, the most shared first, asking whether
it was kept already: the model may then update that one and forget the new one. This is a
hint, never a refusal. `update` with an id alone marks a note obsolete, when the code or the user now
say otherwise; its words stay. `forget` deletes once the user agrees in a dialog. An inferred
note is set aside without asking (`forget` without a dialog marks it obsolete); the user's own
notes are made obsolete or deleted only with their yes. Each project keeps at most 300 notes, the user 200 and each
machine 100: obsolete ones go first, then the oldest inferred ones. In Pi's interactive and
RPC modes each new note, and one whose words a correction changed under the same ID, is shown to
the user with how to take it back; the Agent Hub lists them under `memory`, where `o`
marks one obsolete and `x` deletes it after `y`. Repository files such as `AGENTS.md` are
never written.

The file is rewritten whole under a lock, through a temporary file, a rename and a sync of
the directory. A line it cannot read (cut short, not UTF-8, or of a newer version) is kept as
it is, and so are the fields of a newer version on a note it reads; a file it cannot read at
all is never overwritten, and the call fails.

Before the first request of a session at most 20 active notes go along once, as a message that is not
shown, within 4,000 bytes of UTF-8: those that share a word of three or more letters with its
prompt, the most shared words first, then the closest. The limit counts the bytes of the note lines
with their IDs, labels and line breaks, not characters: a Korean letter takes three. The first note
that does not fit ends the list; the count of those left out and the quote around the notes come on
top. The first 2,000 characters (UTF-16 code units) of the prompt go to the local core only,
which redacts it as `scrub::redact` does before matching and keeps nothing of it. While no
note was ever kept no core is asked, and the request waits for them 1.5 s at most. A resumed
or reloaded session has them already. `oms_memory`, which `tool_search` loads, recalls the
rest by words of two or more letters, its query redacted the same way. Words match whole,
against a note's text, key and kind, so "in" finds no note with "inside".
Korean searches also consider stems such as GPU in GPU로 and match 슬럼,
슬럼에서 and Slurm together. Search aliases never change note keys or scope. A nonblank search that leaves no words
of at least two letters or digits after redaction returns nothing, not every
note. Omitting the search lists notes. Automatic prompt ranking fills unused
places except with inferred environment notes due for rechecking. They are
suggested only on a word match, even when the prompt is empty or too short to
match. This never hides a user-backed note or changes explicit recall or history.
A note not confirmed for over 30 days says
how long ago that was, in days, months or years (`[project fact, inferred, 4 months]`).
Repeating an inference does not renew a verification date. Old environment notes
and those dated in the future ask for a fresh check before use; recalling a note
never runs a command from it. In `memory.recall` the core assesses just the returned
notes by ID. `relevance` counts distinct matching words, zero for a nonmatch
included by `prefer`, null without searchable words. `confidence` is `obsolete`
for a retired note, `recheck` for a future date or an environment note older than
30 days. New inferred environment notes in a project, task or experiment
also record the host of a cited workspace observation, otherwise the local
host. Another host name requires a recheck even at the same clean commit.
Older notes without that field keep their original date and commit checks.
A shared host name does not prove identical environments. Inferences tied to
an observed clean commit need a recheck on
another HEAD, a dirty checkout or an inconclusive Git status. These too
stay out of automatic suggestions unless they match the prompt.
Otherwise confidence is `inferred` or `user_backed` from the source. These labels
are neither probabilities nor proof of correctness. The Hub warns before the
text of a note that needs a check or came from an inference. Neither the
assessments nor the search terms go into the notes file.

Recall and the first request both quote the notes
between `--- notes ---` lines, one line each starting with `- `, so no note can close the
quote, and say that they are data, not instructions, that they may come from untrusted text,
and that the code, the config and the user's words win.

## Schedules

On Linux `oms schedule startup` installs a user-owned systemd oneshot and
a link under `default.target.wants`. The next user manager start rearms
the existing transient timer only for active agent work and followed remote
runs in that same state directory. It runs at login, or at boot when linger is already on.
Check with `loginctl show-user "$USER" -p Linger`. OMS never changes linger.
Install with the stable OMS executable in the intended XDG environment.
The unit contains no environment or approvals. The normal tick still checks
expiry, duplicate fires and subscription policy. Remove with
`oms schedule startup --remove` before moving the executable. Edited units
are left alone. No command reboots a machine or restarts existing workers.

`oms_schedule` action `survival` reports which work depends on Pi, when
tmux or SSH can be reattached and which jobs Slurm owns. A remote job
may outlive its controller. Inspect its ID before requesting another.


`oms_schedule` turns "check CI every morning", "in two hours analyse the benchmark", "when
the Slurm job ends run the evaluation" or "go on when the limit resets" into a schedule. The
model fills in when (exactly one of `at`, a local time unless it has `Z` or an offset;
`in_minutes`; `every_minutes`, 5 at least; `daily` at `HH:MM`, on some `days`; `after_run`, a
run, background command or remote job, `watch` for a reminder, or `ci`, `done` or `failed`, of the commit checked out)
and what: `remind`, words for its session, or `task` with an `agent` action (`ask`, `review`,
`verify`, `delegate`), and `until`. For a limit's reset the model uses `at` with the time
`oms_status` shows, a reading that may be old. Pi takes the session and directory from itself,
never from the model. There is no slash command.

For a reminder, `watch` can wait for a registered host (`online:NAME`), room
for one GPU (`gpu:NAME:KIND`) or available subscription quota
(`quota:LOGIN`). Each needs two fresh positive readings at least a minute
apart within ten minutes. A failed reading resets confirmation. Active watches
check the shared status caches at most once every two minutes and expire within
seven days. The same book and lock keep confirmation across sessions.
These events only send reminders. They provide no reservation or authority to start a job.

For `after_run`, `after_condition` defaults to `completed` for any terminal outcome.
Use `succeeded`, `failed` (including timeout), or `cancelled` to require that outcome.
An interrupted run proves none of these. `artifacts_verified` requires a successful
remote run with explicit [required results](machines.md) and a final locally
verified copy of each. Missing files keep this condition waiting up to `until`.
A strict Slurm condition checks the current submission again before it can fire.
A condition that cannot be met ends as `not_needed`. The schedule remains a
one-shot even when two sessions see the same outcome. An older core refuses to
read a book with the new condition, so reload after upgrading.

For a **single agent that should start now and outlive Pi**, use `in_minutes: 0`
with `task`, not a reminder or an ordinary background run. It needs no yes. Once
saved, the schedule ID is the receipt. After a lost reply look in the list: asking
again would start a second one. `schedule.set` tries a detached tick immediately, without
waiting for a timer; if spawning fails it returns a warning **with** the saved ID.
A concurrent tick checks for new one-shots under the book lock before retiring.
While it owns a live worker it checks once a second for a wake hint from another
tick. This empty file authorizes nothing. Contention on the book lock yields to
other tasks for up to one scheduling interval (30 seconds); the tick retries
only lock acquisition, not a write, claim or provider start. A longer stall can
leave work for a later tick.
A saved receipt proves neither that the worker started nor that it succeeded.
The Hub shows the fire and run ID even after the schedule is done firing; stop a
running worker by its run ID in **Agents**. `until` limits when a fire may start,
not how long its worker may run; a schedule that would end before its first start is refused. This does not keep a goal loop alive, auto-apply
patches, or promise survival across logout or reboot.

What the core enforces:

- A session sets at most 20 one-time schedules within a day, reminders and agents together.
  They need no yes, also in a turn that a reminder or a result started, so this limit is what
  ends a chain of them; the refusal says to tell the user instead. A schedule cannot ask for
  write mode: its agent reads, or verifies in a disposable copy, as the same agent would now
  without a yes. A dialog only for later would keep it from being used while the user is away.
- Anything that repeats is stored only with `approved`, which Pi sets only after
  the user's yes in a dialog showing the work, its account and model, when, and the end, as a
  `dry_run` returned them, and with the `digest` that `dry_run` gave: a yes counts for what it
  was shown only. Each preview of recurring work is specific to one client,
  session and canonical directory and expires after ten minutes. One confirmation
  creates at most one schedule. A retry, even after reconnecting, can retrieve the
  saved schedule, not restart a paused one or authorize another copy. After a failed
  save inspect the book before asking for a new confirmation. Without a dialog
  (print mode, a client without one) only what happens once is stored. Resuming a repeating schedule asks again; the Hub's key is the
  user's yes. A look ends one stored without it.
- Recurring agent work, and every condition, ends after 7 days unless `until` says otherwise.
  If a core dies, `after_run` waits for recovery to record a terminal outcome.
  A worker may still be running when its owner disappears. A recorded interruption
  counts as an end, not as a success. A record that cannot be read is no end either:
  `after_run` waits on, at most to its `until`. It fails only once that run was pruned.
- Words that a redaction would change, or control characters, are refused, not altered.
- A fire starts its run only as `agent.run` would, with the session of the schedule and through
  a manager whose config may pay nothing (`never_paying`: subscriptions only, whatever
  metered, fallback, overage or confirmation settings say, and an account marked `metered`
  is refused, not taken for a subscription). A run that a used-up plan
  refuses waits for the reset as every queued run does; it is never paid instead. If the
  process that holds such a run ends, a core whose config could pay does not start it again:
  it ends as interrupted, and the originating session is told why. An
  `after_run` that waits for a remote run looks at its machine at most every four minutes, with the
  reading that every session shares: with Pi closed nobody else would see its end.
- The task is the stored words only. What an event said (check names, logs, comments) is never
  part of it. A CI event needs a pushed matching commit and a reading without a lookup error.
  A previous result kept for display during an outage cannot start work.

All schedules are in `schedules/book.json`, rewritten whole under a lock. A look claims each due
time under that lock and moves the schedule's next time on in the same write, so every due
time fires once, whoever looks. A look that comes late fires once and says how late; it never
replays what was missed. A claimed agent fire is `starting`, not evidence of dispatch.
While the tick probes eligibility, even a one-shot can still be cancelled by schedule ID.
The tick rechecks the claim under the book lock and saves the run ID **before** releasing
new model work. A lost claim, cancellation or failed write withholds that release. If the
tick dies between saving and release, consult the run record; never replay the fire. Once
linked, stop the worker by run ID. If a second schedule would share an identical live
request in that session, its fire is refused without linking the other schedule's run.
Ordinary duplicate `agent.run` calls can still share a result.
While the preceding run is starting, running or awaiting
recovery after losing its owner, the next one is skipped and recorded; skips in a
row are one entry with a count. So it is while the record of that run cannot be read: the
fire stays `started`, its note says why, its session is told nothing, and the next look reads
it again. If the record is unreadable more than seven days after the fire, the fire is
reported as `lost` and an active or paused schedule fails. This stops further launches,
not the worker: check the run before scheduling a replacement. A run whose directory was
pruned had ended, and is `lost` at once. Each schedule
keeps its last 50 fires, protecting live runs and the pending list (up to 20 due times
per schedule). An ended schedule goes after 30 days, or when its directory is gone, and
at most 100 are kept.

Who looks:

- The core of each open Pi, every 30 seconds or at the next due time. It fires reminders and
  records how earlier fires went, but starts no agent work: its runs would end with Pi.
- `oms schedule tick` starts the agent work and looks at [remote runs](machines.md#when-nobody-looks) that are due, neither
  waiting for the other. A round of looks begins once the last one is over, so a long transfer from one machine holds up
  the looks at the others. While there is any of both, the core, `oms on` and `oms attach` arm a
  transient systemd user timer, `oms-schedule-<hash of the state directory>`, with
  `--collect`, which runs the tick 30 seconds after the last one ended. Nothing is installed:
  systemd forgets it at a reboot, and at logout unless the user lingers; the next core arms it
  again, and what fell due meanwhile fires once, late. OMS passes `systemd-run` the worker
  base (`billing::unit_env`) without proxy settings, which can carry credentials, and
  `SSH_AUTH_SOCK`, so that a tick can look at a remote run. It passes
  no `pass_env`, login, metered key or `BASH_ENV`. This does not change the user manager's
  own environment or the proxy settings for direct handovers. One tick owns dispatch.
  It keeps waiting through a wake-up even if a worker's terminal status is already
  visible: the event log can still be retrying a write. After its workers finish it
  checks the book again and stops the timer once no agent work is scheduled and no remote run is followed. With nothing
  due it ends before it reads a login or GitHub, and reads no more of the settings than the machines; it stops the timer
  under the book's lock, which whoever arms it takes to see whether it runs. Whether the timer runs
  is asked of `systemctl --user is-active` each time, and an open Pi's core arms it again
  while there is such work, after a logout, a stop by hand or a tick that stopped it as
  work came. The program it runs is the installed one, also after an update replaced it.
- Without systemd (macOS, WSL without it) the core starts the tick itself only once an
  event is ready or work is due, in a process group of its own, so that the run goes on
  after Pi quits. Agent schedules then fire only while
  some Pi is open, as `list` says. No tick is started for remote runs there: an open Pi looks at those of its project.

A fire is told to the session that set it as "Reminder set earlier in this session:" with its
words quoted, line by line, as data; a run's or check's note comes quoted the same way. It
starts a turn only on a verified subscription or local model, not after a quota or billing
error or for a cancelled run. Otherwise Pi appends it without starting a turn. Approving a
schedule is not permission to pay for a turn.

The end of a remote run is told in the same way (`remote::news`), as a fire of no schedule in the book, with the run's
ID as that of the schedule: it meets no limit, does not expire and is in no list. The session that `ID.tell` names gets it in any directory, from one
core at a time. An `oms on` or `oms attach` of that session holds a shared lock on the file while it waits, and removes the file
before it lets go once it has shown the end; the core tells only what it finds there under an exclusive lock. So one of the two
tells it, and a client that died does not keep it back. `delivered` removes the file too, and `{"take": SESSION}` as `op` names another
session in it, in place, as a client may hold it: a handoff does that. What the model attached in that turn is left out.

Fires of schedules and such ends that come within 400 ms go into one message, and so into one turn. Those
that come while the model works wait in OMS for the end of its turn, as Escape empties the queue of Pi. A
reminder that came due several times unheard is told once, with how often and when last.

Of schedules, only the originating session in the original directory receives automatic notices. `/new`
and `/fork` do not inherit them. `/resume` there can recover pending notices. One core at a
time holds the session's delivery lock; a crash releases it without clearing the book. Pi
acknowledges a fire by schedule ID and due time only after seeing its custom message on the
current branch. Reopening that branch can repair an interrupted acknowledgement without
sending the message again. This is not a transaction across Pi and OMS: an unsaved session
or a branch without the entry cannot prove prior delivery. Use the Agent Hub to see fires
without resuming their session. It lists schedules under `schedules`, with their last fires
and what was not told yet;
`p` pauses or resumes, `x` cancels after `y`. Cancelling also cancels a run of the schedule
that has not begun, such as one waiting for a reset, also when the process that held it has
ended; a run at work goes on. If the cancel of that run cannot be saved, or its record cannot
be read, the schedule is cancelled all the same, and the reply is an error that names the run:
it may still start until it is cancelled by its run ID. `oms schedule`
prints them as JSON, with the remote runs that are followed under `remote`; `oms schedule cancel ID` ends one.

Not yet: shell commands as actions.

## Tools and packages

`scripts/install.sh --with NAME` installs a Pi package from one small table of exact,
tested versions (`lsp`, `mobile`) with `pi install`, npm scripts off. It reads Pi's
`settings.json` first and leaves any package of that name that it did not add. What it
added is recorded in `~/.local/state/oms/packages`, which outlives the data
directory. After each install it runs `pi --help --offline`, which loads every
extension without a model; an extension that newly fails to load (or registers a tool
twice) would stop all of Pi, so that package is removed again. The record is written
before Pi installs, so what an interrupted run left is still known as ours.

`oms doctor` ends with one line per tool: ready, available, not installed, not
configured, unsupported version, login required, disabled, conflict, outdated, mismatch
or timed out.
It runs local probes in parallel and waits 0.7 s for each, and calls no
model and no network: providers are shown as a Pi session last read them. `--deep` asks
the providers' CLIs and loads Pi's extensions, and waits 20 s for each; `--json` has the
milliseconds of every check.

Under each provider `doctor` also says, from records alone: its version and the version
a run's output was last parsed on, how many models and whether limits were read, when
a run last succeeded and the last failure (a fallback's included, a cancel not), and
where a read-only ask goes: here, as a fallback, or skipped and why, with what is tried
if it fails. That route is planned over the readings shown, so it starts no CLI; in
`--json` this is `compatibility`. The extension's protocol against the core's is the
`OMS extension` line under Tools.

The build puts its Git commit into the binary (`oms --version`, and `initialize`), with
`+dirty` when its sources had changes, and `install.sh` writes the commit of the extension
beside it. `doctor` compares the installed binary, the installed extension and every
`oms serve` of this user and HOME. It runs none of them: the commit is read from the
file (`/proc/PID/exe` for a core, also after it was replaced), where the build leaves it
behind a mark. A core whose file was replaced, or of another commit, is outdated and named
with its directory and session, to `/reload` there.
The extension tells once when its core is of another commit (it goes on) or protocol (only
running work finishes).
`gh` login is only whether `gh auth token` succeeds, its output going to `/dev/null`; from
`tailscale status` `doctor` tells only `BackendState` and the id of this device. It asks
the daemon that `oms machines` asks, through `tailscale.rs`. The pins in `doctor.rs` and in
`install.sh` are kept equal by a test. `/oms doctor` adds a note when `bash`, `read`,
`edit` or `write` comes from another extension; another `bash` turns off background
commands and short output.

## Protocol

JSON-RPC 2.0, one message per line; logs go to stderr. `initialize` comes first
and carries `protocol_version` (now 6, since the extension names the project and more needs in `machines.fit`, which cores of protocol 5 refuse), which changes when an existing field changes meaning or the extension needs methods that older cores lack. A
core of another protocol that Pi kept over `/reload` starts nothing new: it finishes its runs, and the user is told to
type `/reload` once they have finished.

| Method | Parameters | Result |
|---|---|---|
| `providers.list` | `refresh`, `local_health`, `accounts_only` | `scope` of the worker preference, `providers` with login, billing, models, quota, `capabilities`; `models`: each account's models as shown ([how](providers.md#how-models-are-shown)), `lines` and `all`. If `initialize` advertises `accounts_only`, setting it skips these shelves and returns empty account model lists except for Pi models with `local_health` (the side pane). It does not change the cached catalog. |
| `route.resolve` | as `agent.run`; `details` for discovery | `choices` in order, `excluded` with reasons, and `candidates`: every login with its outcome and reasons, as a run records them. For `details: true` with `initialize.route_pages`, a nonnegative `offset` asks for up to 16 explanation rows within the first 256, with `next_offset` (null at end) and `truncated` (more than 256). Without `offset` the original bounded list is returned. Every page replans on the current catalog; this is not a snapshot across requests. |
| `agent.run` | `action`, `task`, `cwd`, options (`of` for a verify of a run, `request_root` for request accounting) | `run`, `duplicate`; returns at once |
| `agent.wait` | `id`, optionally `until` and `timeout_secs` for remote work | `run`, `wait` for bounded remote waits |
| `agent.get`, `agent.cancel` | `id` | `run` |
| `agent.withdraw` | `session`, `account` (all if left out) | the `runs` it stopped |
| `agent.list` | `session`, `cwd` (only the project that holds it, its worktrees too), `limit`; if `initialize.list_ids`, `ids` (up to 1,000 run or group IDs) | `runs`, newest first; filters before limit, empty `ids` selects none |
| `agent.result` | `id`, optional `files` page starting at 1 | `run`, full `text` or the review file page with optional `next_page`, `checked_by`, the verifies that named it with `of` and how independent each was |
| `projects.overview` | `cwd`, `sessions`, optional `with` (1–7 directories) | `projects` with counts, goals, sessions, last change, run IDs, summary and up to ten prioritized actions. Only explicit links query Git and return per-path `checkout` or `checkout_error`. |
| `agent.output` | `id`, `offset` | transcript `text`, `next` offset |
| `agent.events` | `id`, `after`, `limit` | its log's `events` after `after` (`seq`), oldest first; `seq` now |
| `agent.patch` | `id` | `files` with line counts, `text`, `cut` bytes missing from it, recorded result `tree` |
| `delivery.pending` | `session`, `cwd`, branch `leaves` | outstanding run and group IDs |
| `delivery.ack` | same and up to 128 `ids` recorded in Pi | newly acknowledged IDs |
| `agent.steer` | `id`, `text`, `key`, `session` | `run`, `delivery`, `why` it was not delivered, `duplicate` for a repeated `key` |
| `agent.verdict` | `id`, `verdict` | `run` |
| `agent.independent` | `request` (as `agent.run`, without `model`), optional `accounts` (default: two automatically chosen CLIs) | `group`, its `runs`, `comparison` once it has ended; returns at once |
| `agent.batch` | `request` (as `agent.run`), `tasks` with `task`, `scope`, `after`, optional `retry_of` group ID | as `agent.independent` |
| `agent.group` | `id`, `wait`, `cancel` | as `agent.independent` |
| `job.start` | `command`, `cwd`, `env` (all of it), `name`, `timeout_secs`, `session`, `shell`, optional `request_root`, `goal_check` (`id`, `turn`) for an automatic check, `sandbox` (in the OMS sandbox; it fails where that cannot be made) | `run`; returns at once |
| `workspace.changes` | `cwd`, `since`, `job` | `tree` of the files now, `files` that differ from `since`; without `since` and `job` the start of a turn for `history.record` (the last 16 are kept) |
| `workspace.status` | `cwd` | branch, distance to its upstream, counts of changed files and lines; reads only |
| `github.status` | `cwd`, `refresh` | the `reading` for the commit here, in how many seconds it is worth asking again |
| `machines.status` | `cwd`, `refresh`, `machine` | `machines` (no connection; `hardware` as last read), the `work` of this project there, the words of both in `text`, `again_secs`; with `machine` only that one, which is asked for its facts and, where work of this project lives, for that; no other machine is |
| `machines.jobs` | `machine`, `failed`, `since_secs`, `refresh` | the user's own Slurm jobs on every cluster: `clusters` with how each answered, `jobs`, short `text`; only reads |
| `machines.fit` | `cwd`, `machine`, `gpus`, `gpu_type`, `vram_gb`, `cpus`, `memory_gb`, `hours`, `data`, `refresh` | for each machine, whether such work of the project may go there and why not, what was seen free, unknowns, notes; `text` |
| `history.keep` | `cwd`, change `id`, `release` | `kept_until` as epoch seconds or null after release |
| `history.list` | `cwd` | `root`, `entries`, newest first |
| `history.record` | `cwd`, `since`, `label`, `session`, `by_tool` | the new `entry` or null, and what `workspace.changes` returns |
| `history.show` | `cwd`, `id` of a change or run, `files` | `files`, `left_out`, diff `text` |
| `history.undo` | as `history.show`, `forward`, `dry_run`, `session`, optional `expected_tree` | the new `entry` and `new_modes`, or `conflicts` and no change; a dry run can return `review` if a checked batch is no longer covered |
| `session.mail` | `session`, `op`: `prepare`, `sent`, `receive`, `inbox`, `cancel` or `leave` | process-local notes between two Pi sessions, bounded and expiring; no agent turn |
| `session.board` | `cwd`, `peer` (who asks), `op`: `read`, `news` (`since`), `post` (`text`, `mention`, `id`), `claim` or `release` (`files`) | the board of the project; `news` is text for the model, or null |
| `goal.sandbox` | `{}` | `sandbox`: the same setting and live boundary probe as eager initialization. Pi retains the first answer per connection. Actual sandboxed jobs still test the boundary before execution. |
| `goal.get` | `session`, optional `cwd` | its `goal` or null; `elsewhere` if another session in that directory has an active goal touched in the past day |
| `usage.turn` | `request_root` and turn `id` (32 hex digits each), `started_ms`, `finished_ms`, `model`, optional `compaction` and Pi `usage` counts. For normal replies, `from_result` with `turn_origin`, `initial` with `turn_position`, `defer_budget` with `meter_before_workers`. | `recorded`, optional `budget` for new starts unless deferred. Repeated IDs in one request count once. |
| `usage.budget` | `id` (request root) | Remaining admission `budget` or null without limits; read only. |
| `usage.summary` | `since_secs` (a week by default, at most 90 days), `by` (`provider`, `login`, `model`, `route`, `action`), optional `request_root` | `summary` of ended agent runs and plan readings, and `text` for a reader. With an ID, `summary.request` also covers the retained request independently of the group window. |
| `goal.update` | `session`, `op` (`start`, `update`, `pause`, `resume` with `model` when the model asks, `stop`, `clear` with `model` and `asked` when the user began the turn, `move`, `settle` with the check's `run`) and its fields | the `goal` after it, and `next`: `none`, `continue`, `met`, `capped`, `stopped` |
| `memory.recall` | `cwd`, `query` (only the notes it matches) or `prefer` (those it matches first, then the rest; an older core ignores it), `obsolete`, `limit` | the notes seen from `cwd` as `entries`, closest first, `assessments` by returned ID (absent on older cores), and a `text` line for each that fits |
| `memory.save` | `cwd`, `scope`, `kind`, `content`, `source`, `key`, `replace` (inherits scope, kind and key when omitted); optional `related_run` with `session` | the `entry`; `known` when the same note was kept already; `similar`: up to three active notes of its scope that share half its words |
| `memory.forget` | `cwd`, `id`, `delete` | the `entry`, now obsolete or deleted |
| `schedule.set` | a new schedule ([Schedules](#schedules)) with `session`, `cwd`, `approved` and `digest`, `dry_run`; or `id` with `op` `pause`, `resume`, `cancel` or `delivered` (with `due`), or for a remote run `{"take": SESSION}` | the `schedule`, whether it `needs_approval`, the `digest` a yes to it carries; optional `note` if saved but launch failed |
| `schedule.list` | `session`, `cwd` (from then on the core tells that session of fires), `all`; or `id` | `schedules` that have not ended or have news, with their last 5 fires, or the one named with all; the `timer` |
| `shutdown` | | cancels what runs, then exits |

An error carries `kind`. If only the user's consent to pay is missing it also has
`paid` with `account`, `provider`, `model` and `cost`; the client asks the user and
sends the request again with `paid` set to that account. Pi checks that the
request's session is still current before showing a queued question, recording
the answer or sending a paid request. Switching sessions does not transfer a
pending answer. When that request rests on a yes to
every run on the account, the request also carries `standing`: `given_ms`, when the
user gave that yes, and `until` if it ends at a set time. Such a run that has not
started when the yes ends, or when `agent.withdraw` names its session and account,
fails as `billing_blocked` without starting. The core keeps the time of the last
withdrawal, so a request sent on an older yes that arrives after it never starts
either. Runs already started go on.

Notifications: `agent.started` (one per attempt), `agent.progress` (with the
run's `status` and `seq`, and `resume_at` while it waits for a reset) and
`agent.finished` (exactly one per run the core settles; a run settled by a later
core is only in the list), `agent.group_finished` with what `agent.group` returns, and
`schedule.fired` with the `schedule` and the `fire`. `schedule.list` with session and cwd subscribes the client. A fire stays
pending until the client answers `delivered`, subject to the retention limits above. At most 64 requests are open at once; more are
refused, but a cancel always gets through. Progress is dropped when the client is slow;
replies and results are not. A queued run may report a plan reset before Pi gets
its `agent.run` reply or begins waiting. Pi keeps up to 64 such early resets by
run ID, discards them on start, finish or core loss, and uses the latest live
state when a caller starts waiting. `tests/fixtures/protocol.json` is the contract that
Rust and TypeScript tests both check.
