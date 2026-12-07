# Cross-Agent Consultation

Use a project grant for automatic advice or the user's explicit authority for
a threaded consultation. Ask when its judgment
can change the next action. Preserve the
requested council participants; save tokens by removing redundant context,
not independent viewpoints. Reuse a live thread when only a message is needed.

## Project-authorized automatic advice

When conflicting evidence or a design choice could change the next action,
check `oms consult --auto-status`. If the grant is enabled, send one brief
question. Choose a provider from the grant for its relevant perspective, or
omit `--to` to use the first eligible peer. Include the current Plan task ID
when applicable so the work panel can attribute the call to that revision.
Honor an explicit request to work solo. Verify the answer against the source.
In the task result, note the decision the answer changed, the check you ran
and its outcome. If you discarded the advice, record why. During a pilot,
link this decision to the request in the existing Work Journal. For example,
after a passing check that produced a repository-relative evidence file:

```bash
oms journal observe --repo . --source-type oms-run --event-type annotation \
  --source-id "consult-$REQUEST_ID" --source-file "$CHECK_ARTIFACT" \
  --decision "Task $TASK_ID: $DECISION_AND_REASON" --outcome "$CHECK_RESULT" \
  --verification-status passed
```

Add `--operation-id` when the attempt supplies its actual operation ID.
Use the observed status for a failed, skipped or unverified check. The journal
records the owner's assessment. Completion and review use their existing gates.

```bash
oms consult --auto --to claude --request-id parser-order --task-id parser --prompt "Which ordering preserves the public parser contract?"
```

The operator provisions the checkout once, from their terminal, using
`oms consult --allow-auto --share-project --to PROVIDER:model=MODEL --max-calls N`.
This allows the approved peer to read a disposable checkout including tracked
edits. It receives the bounded question without the calling conversation or
shared memory. Reuse the same request ID on recovery. If the grant is disabled,
spent or awaiting reconciliation, continue the work locally. Only the operator
can replace the budget. Use `oms consult --disable-auto` to revoke it.

For a current Plan task with two relevant specialists, the owner can choose
both from the grant with `oms consult --auto --to WORKER --peer-if-needed PEER
--task-id TASK --request-id ID --prompt GOAL`. The first worker can finish in
one call or request one bounded question to the peer. A peer request consumes
two more calls, including a fresh read-only turn on the original worker model
with the peer answer. The owner checks both routes before the first call and
holds a return slot before asking the peer. A failed helper or expired worker
receipt releases that slot.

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

For a debate, raise the wall clock before launching — seats doing real
verification die at the default 15m wall and their round is lost (a dropped seat's
last answer still rides the synthesis, but it cannot rebut anyone):

```bash
OMS_PEER_TIMEOUT=900 oms peer-ask --repo-context --debate 2 \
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
Its suggested operation wait is zero to keep the serial connection available.
For a remaining narrow disagreement, use an authorized `consult --to PROVIDER
--thread ID` with the claim, counterevidence and question instead of repeating
the whole council. Preserve requested participants when another full round is
requested. There is no separate sequential mode, persistent provider session,
token streaming, or automatic client wakeup.

A council's synthesized consensus is the decision within the user's goal:
dispatch its implementation without another approval round, and judge disputed
points from evidence. Publication, destructive, paid and out-of-scope contract
changes keep their own authority.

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

## Consult during work, not only at gates

Consult when another model's independent view changes what you do next:

- A design choice with more than one defensible answer, before you build on it.
- A failure you have already retried once — a second model reads the same
  evidence differently.
- An unfamiliar subsystem: ask what breaks before editing it.
- Conflicting evidence between docs, code, and test behavior.

Do not consult to confirm work that is already verified, to relay a question the
repo answers, or in a loop — one consult, then act on it.

## Conversations, not one-shot questions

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
