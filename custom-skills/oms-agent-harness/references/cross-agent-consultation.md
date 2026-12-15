# Cross-Agent Consultation

Use native tools directly. Another provider can help when a failure recurs,
evidence conflicts or an independent check could change the next step.
Honor solo requests. An advisory hint creates no obligation to call anyone.
Use an enabled checkout grant for automatic questions. Threaded consultation,
multi-provider comparisons and write delegation have separate authority and
data-sharing requirements.

## Project-authorized automatic advice

Check `oms consult --auto-status`. If the grant is disabled, exhausted or
unsettled, keep working locally where possible. No Plan, role or panel is
required. A request can optionally name an existing Plan revision with
`--task-id TASK`. Omit `--to` for routing among eligible granted peers by
availability and recorded health, or specify a granted provider.

```bash
oms consult --auto --async --request-id parser-order --prompt "Which ordering preserves the public parser contract?"
# Continue independent work. Read the answer later in the same session.
oms consult --result --request-id parser-order
```

- Use a distinct stable request ID per question. Supply the same `--session ID`
  on both commands when no native session ID is available. Use a brief of at
  most 4096 bytes. An automatic peer can read tracked files and local tracked
  changes in a disposable worktree. The calling conversation stays private.
- Supported hooks can report a ready result at a later event. After a resume
  or compaction, check `--auto-status` as needed. A pending receipt is enough
  to continue local work. Avoid tight polling. Reading the settled answer
  acknowledges delivery. Verify any finding against the source before acting.
- Use `oms consult --cancel --request-id ID` from the same session for a
  background request. An identical submission can recover a queued request.
  Reconcile unknown outcomes before further calls. Never resubmit an ambiguous
  call under a new ID.
- For a related question use a new request ID with `--follow-up OLD_ID`.
  This passes one prior answer as untrusted evidence to the same target for
  the same task revision. Omit `--async` for a synchronous answer.
- Only the user can enable or replace a grant from their terminal. The grant
  pins approved routes and a shared call limit. Codex, Claude and Pi can
  pin an account. Pi requires explicit API billing consent and a backend/model
  selector. Antigravity has no account selector. Failures and
  cancellations count. `oms consult --disable-auto` revokes new automatic
  calls and requests cancellation of background calls.

For optional follow-up questions within a call, use
`oms consult --auto --async --peer-if-needed auto --request-id ID --prompt GOAL`
with two distinct granted providers and depth 2. Optional `--to PROVIDER`
selects the first responder. A direct answer uses one call. A question to the
second peer uses two more calls including a reserved return turn on the first
model. With depth 3 and a third eligible provider, the second responder
can ask one further question. This costs two more calls, including its own
return. No provider can be revisited except on a reserved return.
The goal is limited to 3072 bytes. This path also accepts `--task-id`
when the work belongs to a Plan. Only the final outcome generates a notice.
MCP exposes the same request through `oms_peer_start` with `kind=auto` and
`peer_if_needed=auto`.

## Threaded consultation

```bash
oms consult --to codex "question"      # one pinned peer, with context
oms consult --all "question"           # every installed peer, in parallel
```

An unpinned call picks a provider other than the caller, attaches the active
task, injects the running conversation, and may retry another provider after a
failed or unusable answer. Pin `--to PROVIDER` for a one-peer budget or when
context must stay with one target; this disables automatic cross-provider
retry. Consult records question and answer and prints the answer.
Shared memory holds prior conclusions, so it is opt-in (`--memory`): a second
opinion anchored on the first one is not a second opinion. A pinned provider
still receives the current conversation by default. For an independent read,
use `--new-thread` to avoid replaying prior turns; use `--thread ID` only to
continue a discussion. Artifacts land
under `.oms/artifacts/consult`.

For independent answers to the same conceptual or planning question, use the
symmetric council instead of a diff review:

```bash
oms peer-ask --prompt "Compare the two designs for this constraint."
```

Choose the smallest context: none for a concept, `--repo-context` for repository
state, `--diff` for an uncommitted change, or a local summary of specific files.
Use `--debate 1` only when answers materially disagree. Every later call is
fresh: pass bounded current positions, evidence, changes and disagreements
for all seats, including itself, plus full-answer paths. Structured excerpts
share space across sections; freeform answers use bounded full quotes.
Truncation is explicit. Read original answers when the excerpt is insufficient.
`OMS_DEBATE_ROUND_BYTES` defaults to 65536 across all seats in each later
round, including questions, references and instructions. Preparation fails
before any seat starts if these cannot fit; shorten redundant context or
explicitly raise the budget, never remove a requested participant.
The debate stops early when every active seat explicitly reports no change;
that does not prove consensus. Byte limits are not a total billed-token cap:
native instructions, tool reads, retries and optional synthesis also cost tokens.
Reported prompt bytes exclude these costs and are not measured token savings.
Automatic consumers can use `--require-complete` to require every final seat's
successful, usable answer. A dropped rebuttal then fails even if its earlier
answer remains in the synthesis; quoted status text cannot satisfy this check.
If policy forbids direct provider calls, use `--export-only` and import with
`oms artifact-index import`.

For an authorized debate with named participants, keep each requested seat
and fit the round count to the available budget.

```bash
oms peer-ask --repo-context --debate 2 \
  --providers codex,claude,antigravity \
  --thread topic-slug --prompt "..."
```

`--providers` also pins models per seat (`codex:model=NAME`); same-provider
seats share one model family, which the reported family count makes explicit.

## Live council and focused follow-up

Use `peer-ask --thread ID` for completed-turn delivery: each answer publishes
without waiting for slower seats. Opening answers and any `--debate N` rounds
stay parallel; every seat sees the same prior-round evidence and bounded
round-start notes. Post corrections with `oms_peer_start kind=message`; they
apply to the next configured round, not calls already running. Notes do not
start more calls or grant authority. Read turns using thread cursors, not full
transcript replay or tight polling.
MCP `kind=ask` returns a ready thread; `debate_rounds=0..3` defaults to zero.
The suggested zero wait lets you read individual turns before the round ends.
For a remaining narrow disagreement, use an authorized `consult --to PROVIDER
--thread ID` with the claim, counterevidence and question instead of repeating
the whole council. Preserve requested participants when another full round is
requested. There is no separate sequential mode, persistent provider session,
token streaming, or automatic client wakeup.

Check the evidence behind any consensus. The user retains control over
publication, destructive changes, paid calls and scope expansion.

## Advisor that reads your history

`oms advise` is the decision-point advisor (VERDICT/RISKS/MISSING/NEXT).
Another provider is not necessarily another model family; same-family advice
adds evidence, not independence. Add
`--session` to attach a mechanical digest of the current session, so the
advisor judges the decision against what actually happened instead of only
your summary of it — the same read Claude Code's native advisor gets, from
any CLI:

```bash
oms advise --session --prompt "Decision: … Evidence: … Planned next: …"
```

It digests the caller's own session, taken from `CODEX_THREAD_ID` or
`CLAUDE_CODE_SESSION_ID` when set and otherwise the newest session matching the
repo; when two live sessions share one worktree without that variable, pin
yours with `--session-id ID`. A sensitive-looking digest is
refused by default because it crosses to another provider; `--allow-sensitive`
overrides that refusal, though agent-call's outbound scrub still applies and
can block the call. Any capture miss fails the call instead of silently
thinning the prompt.

## Continuing a conversation

A threaded consult joins a thread, so the next question starts from what was already
said and any provider can pick it up in a later session.

```bash
oms thread list                     # open conversations, newest first
oms thread show --id ID             # full transcript
oms thread new --topic "..."        # start a separate conversation
oms thread close --id ID --summary "decided X"
```

`--thread ID` also works on `oms agent-call`,
`oms peer-ask`, `oms peer-delegate`, and `oms advise`, so a council answer, a
delegated patch outcome, and an advisor verdict all land in the same
conversation instead of in three unrelated artifacts. Naming a thread that does
not exist creates it.

Record your own decisions in the thread when they close a question a peer
answered — the next agent then sees the conclusion, not only the debate:

```bash
oms thread append --role decision --text "going with map-style; codex's DDP
concern handled by per-worker sharding"
```

## Boundaries

- Consults are read-only. For a write, use `oms peer-delegate` (isolated
  worktree, reviewable patch).
- Turns are replayed into other providers' prompts, so the same sensitive-content
  gate as shared memory applies: no secrets, private paths, or cluster details.
  A refused turn does not fail the call; the artifact still holds the full text.
- Threads are repo-local state under `.oms/threads/`, never committed. `oms gc`
  sweeps closed threads; open ones are kept.
- The caller still owns the decision. A peer answer is evidence, not authority,
  and never widens scope, authority, or verification.
