# Evaluation

Measured on 2026-12-17 on one Linux machine. Live runs used the subscription
logins of that machine, no API key was in the environment, and each was done once
unless noted: they show that a path works, not how often a model is right.

## Who runs the agents

Three ways to run another model from Pi were compared. Before measuring, the
condition for replacing the Rust workers was: official access to the Claude and
Google plans, the same refusal of paid use, and start-up or memory at least 30%
better. The first two follow from terms and code, not from a benchmark. Only the two
middle columns were run; "Both" is reasoning.

| | OMS workers (kept) | Pi children | Both |
|---|---|---|---|
| Claude plan | yes, its own CLI | no: its terms keep plan logins in its own client | through the CLI only |
| Google plan | yes, `agy` | only AI Ultra, after a login in Pi | both, as separate allowances |
| ChatGPT plan | yes, `codex` | yes | yes |
| Paid use refused | every run | not by Pi or the packages | only for runs that go through OMS |
| Shared limits, records, recovery | yes | per extension | two sets |
| Write isolation | disposable Git copy | none in Pi's example; worktrees in `pi-subagents` | differs by path |
| Extra code and packages | none | `pi-subagents` 0.90.0: 5 packages, 11 MB, MIT | an adapter on top |
| Until the CLI's first event (n = 3) | claude 76 ms, codex 165 ms | 157 ms | |
| What OMS adds to a run (n = 10) | 69 ms (read), 135 ms (write) | | |
| Same review by gpt-6.2-sol in Pi (n = 1) | 26 s, 237 MB with the main Pi | 31 s, 254 MB | |

Pi children failed the first two conditions, and time and memory were about the
same, so the Rust workers stay. A Pi child is still available as the worker `pi`, under the
same rules as the others, and no second runner or second list of agents is needed. The
children were measured with the example extension that ships with Pi.

## The same review, five ways

The file had one planted defect: a Lennard-Jones formula that did not match its
docstring.

| | Found it | Time | Main model's new input tokens |
|---|---|---|---|
| gpt-6-luna alone | no | 10 s | 2,231 |
| gpt-6.2-sol alone | yes | 19 s | 2,285 |
| gpt-6-luna, OMS worker claude sonnet | yes | 21 s | 3,007 |
| gpt-6-luna, OMS worker pi gpt-6.2-sol | yes | 26 s | 2,242 |
| gpt-6-luna, Pi child gpt-6.2-sol | yes | 31 s | 2,173 |

A stronger single model did as well as two models, in less time. Another agent
pays off when the main model is small, when a view from another vendor matters, or
when there is other work to do meanwhile. The tool text says so.

## Live scenarios

| | Result |
|---|---|
| A. Pi on a ChatGPT plan, small edit | done in 7 s, no worker started |
| B. Claude reviews, main model judges | defect found, checked and fixed |
| C. agy explores while the main model works | main model wrote a test meanwhile. Run on agy's `claude-sonnet-5-5`, because the Gemini allowance was at 99.7%; Gemini models were not run |
| D. Both at once, then fix and test | run twice, 35 and 29 s; the main model fixed the confirmed defect and rejected remarks without proof |
| E. claude missing, API keys set | a named claude is refused; otherwise codex ran on its plan, with the reason |
| F. Pi killed during a run, then resumed | the worker was stopped, nothing was left, the finished result was read again |
| G. Pi as a worker, model and effort named | ran as asked, but gpt-6-luna at medium effort missed the planted defect; `minimal`, which it lacks, was refused |
| Cancel | 0.06 s, nothing left |
| Advisor `smart` | noticed a file made through `bash` and found a wrong sign in it; the main model checked and fixed it |

OMS added 422 tokens to each request of the main model then. With the six tools and
background commands of today it is 1,105 (1,353 to 2,458, one pair of runs), 0.4% of
a window of 272,000. The HUD adds none.

### What each request carries

On 2026-12-18 the first request of the real Pi 1.10.0 to a local stand-in model was
recorded (prompt "hi", `--mode rpc`) and counted with tiktoken `o200k_base`. That is an
estimate: each vendor counts its own way, and the 1,105 above was a provider's count.
Characters are those of the messages and tools as sent.

| | Characters | Tokens | Added by OMS |
|---|---|---|---|
| A. Pi alone | 5,628 | 1,375 | |
| B. Pi and OMS, before the cut | 12,205 | 3,009 | 1,634 |
| B. Pi and OMS, now | 10,999 | 2,748 | 1,373 |
| C. B and pi-lsp | 19,469 | 4,979 | pi-lsp: 2,231 |
| D. B and pi-mobile | 10,999 | 2,748 | pi-mobile: none while `/remote` is off |
| E. all | 19,469 | 4,979 | |

After this count the accounts came back into `provider` of `oms_delegate`, and three
guidance lines into `bash` (keep short commands in the foreground, start what must
outlast Pi as a detached process or cluster job, `record_workspace` only for
verification): 148 characters more, about 35 tokens by estimate, not counted again.

OMS's part, before and now, in tokens: rules in Pi's system prompt 277 and 148,
`background`, `wake` and `record_workspace` of `bash` 93 and 76, `oms_delegate` 394 and
360, `oms_status` 125 and 136 (it can now withdraw a paid approval), `oms_result` 193
and 161, `oms_cancel` 57, `oms_handoff` 288 and 270, `oms_changes` 200 and 161. The
cut took out the tool list lines that repeated the descriptions, joined rules that said
one thing twice, and shortened descriptions. These stayed: the paid-use, undo/apply and
handoff consent rules, the warnings not to poll background commands, every parameter,
and the parameters of the handoff brief, which shape what the next session gets. The
tool text was not tried on a model after the cut. A test now fails if it grows past
5,300 characters: 4,896 after the cut, then 5,274 with the cluster view of `oms_status`
(about 95 tokens more by estimate), and 5,273 with its `machines` view and the handoff's
`proposed` part.

Later on 2026-12-18 the tools were regrouped ([the model's tools](architecture.md#the-models-tools)):
`oms_agents` took over `oms_delegate`, `oms_result` and `oms_cancel`; `oms_changes`,
`oms_handoff` and the new `oms_machines` (the `machines` and `clusters` views of
`oms_status`) wait for Pi's `tool_search`, which OMS switches on. `node tests/context.ts` in `extensions/pi` now measures this: it
records the first request of the real Pi, with `tool_search` loaded, once without OMS
and once with it, and counts characters/4. The same requests were also counted with
tiktoken `o200k_base`, outside the repository:

| What OMS adds | Characters | Tokens, characters/4 | Tokens, o200k |
|---|---|---|---|
| before | 5,617 | 1,404 | 1,286 |
| after | 3,944 | 986 | 893 |

Of the 893: rules in Pi's system prompt 172 (the `oms_agents` and `oms_changes` rules
went; one came that names each tool `tool_search` loads with the word that finds it
alone, since a search for a name finds all of them by "oms"), `bash` 69, `oms_agents`
404, `oms_status` 107, `tool_search` 141. With machines it is 909. A tool that
`tool_search` loads costs one more model call and adds its declaration to the later
requests of that branch. This changes the prefix; cache reuse depends on the provider:
`oms_changes` 183 tokens, `oms_handoff` 243, `oms_machines` 167. With both of the first
two loaded a request carries 1,319, a little more than before. Without `tool_search`
(`pi -ne`) they are declared from the start: 1,102 tokens without machines, 1,270 with
them. Switching `tool_search` on also lets the model load the user's own deferred MCP
tools. The test's limit is now 3,600 characters of `oms_` tools, `tool_search` and their
rules (3,596 measured), for the `tool_search` case only; the regrouped text was not tried
on a model. The `recap` view of `oms_status` then added 73 characters, about 18 tokens with
`o200k_base`, to every request; the limit became 3,700, with 3,668 used.
`oms_memory` then became a deferred tool as well: the `oms_status` rule names it
with 74 characters, 18 tokens with `o200k_base`, in every request; loaded, its declaration
adds 1,017 characters, 228 tokens. The limit became 3,750, with 3,743 used.
The `checks` view of `oms_status` was first paid for by shorter wording elsewhere in the
same tool and its rule ("All in one call" dropped, "CI, pull request, agents, jobs",
"withdraw paid approvals when the user asks", "when context is nearly full"). Saying that the
list is named by project files and not run ("checks: tests project files name, not run,
with last results") then added 30 characters, 7 tokens with `o200k_base`; the limit became
3,780, with 3,779 used. `node tests/context.ts` measures 4,129 characters (1,032 tokens)
added by OMS, against 4,093 before the view. No model has tried the new wording.

`oms_goal`'s place in that rule (`oms_goal by "persistent" (work until checked)`) and
`verify` of `oms_agents`, which runs in the OMS sandbox, made it 3,857 over 3,779;
shorter wording of `oms_agents` (review, base, result, workers, verify, id, provider,
check_workspace), of `revoke_paid` and of the `oms_goal` and `oms_handoff` rules
brought it to 3,797; the limit, 3,798, is v2's 3,780 plus this 18 (`node tests/context.ts`: 4,149). `oms_goal`
itself, 1,339 characters or about 335 tokens, is declared only while a goal is set.

`oms_team` ([Groups](architecture.md#groups-of-runs)) then came as a deferred tool too:
its name in that rule adds 65 characters, about 16 tokens (characters/4), to every
request; loaded, its declaration adds 2,269 characters. The limit became 3,863, v2's
3,798 plus these 65, with 3,862 used.
Saying that `oms_memory` keeps what the user asks to keep (`keep what the user asks to;
recall before asking again`) cost 7 characters, paid for by shorter wording of the
`oms_changes` and `oms_handoff` rules and of `recap`: 3,861 under the same limit
(`node tests/context.ts`: 4,215). The lines it adds to `oms_memory`'s own description
(no note for one task's instruction; propose keeping a correction made twice), 111
characters, are read only once `tool_search` loads it.
Saying that a review takes a follow-up (`review` in `id`) and `A...B` in `base` then added
13 characters, about 3 tokens; the limit became 3,876, v2's 3,863 plus these 13, with 3,874
used. Whatever else a pull request needs is in `oms ci --now`, which costs nothing until
it is run.
Naming the run a `verify` checks with its `id` (`result, cancel, verify: the run`) added
5 characters; the limit became 3,881, v2's 3,876 plus these 5, with 3,879 used
(`node tests/context.ts`: 4,233 characters, 1,058 tokens).

`oms_status about=all_models` (every model, where `models` shows the newest of each
family) adds 13 characters to the schema; "pull request" written "PR" and "the context
window" written "the context" in the same tool pay for them and 4 more, so 3,870 are used
under the same limit.

`oms_schedule` followed: its name in that rule adds 62 characters, about 16 tokens by
characters/4, to every request; loaded, its declaration adds 1,466 characters, about 367
tokens by characters/4 (not counted with `o200k_base`). The limit became 3,938, v2's 3,876
plus these 62, with 3,936 used.

Nothing is added per turn: a second prompt adds only itself and the answer before it,
and the HUD writes to the screen only. A worker run adds its call (60 tokens here) and
its report, of which OMS's frame is about 90 tokens; the worker gets about 90 tokens of
instructions before its task.

They also showed faults that tests had not, now fixed. The worst: codex starts the
user's plugins and ChatGPT apps even without the user's config, so a read-only
worker had tools for mail, GitHub and Slack. Closing them also took a worker from
about 1,500 to 170 MB and a request from 17,800 to 11,900 tokens. Then: the main model kept
asking for a result that was still being made (four calls, two after the fix); a read-only agy, refused a `find`,
said the files did not exist; and `/new` switched the advisor off silently.

### Actual request inputs and a rejected deferred-worker trial (2026-12-20)

From `extensions/pi`, `node tests/context.ts` reports JSON UTF-16 lengths,
**not tokens**. For a local server implementing the matching chat template,
append `--tokenize http://127.0.0.1:8000/tokenize MODEL`. This opt-in measurement
sends the two synthetic Pi requests to a loopback tokenizer, not to inference.
No prompt contents are recorded. Historical character-based figures above are
not comparable. The regression test bounds the declarations and rules (3,938
characters then, 3,589 on 2026-12-24, 3,487 since 2026-12-25); it does not use that as an estimate of provider usage.

With Pi 1.10.0 and a Qwen4 template, one controlled first request was 1,527
standalone (23 user and framing, 698 system, 806 tools), 2,659 with OMS.
A trial deferring `oms_agents` and shortening rules gave 1,526 vs 2,090.
After a `read` both grew by 39. Relative to the same standalone declarations,
replace the conversation, system, then tools in wire order. Costs below are
marginal in that order. Descriptions are **included**, not another cost.

| Extra input | Retained (description subset) | Share | Trial | Why present |
|---|---:|---:|---:|---|
| System guidelines | 232 | 20% | 214 | Discovery, status and background behavior |
| `bash` extensions | 81 (53) | 7% | 66 | Background command and verification options |
| `oms_agents` | 499 (242) | 44% | 0 | Direct access to a worker |
| `oms_status` | 158 (73) | 14% | 122 | Direct status without a search |
| Native `tool_search` | 162 (103) | 14% | 162 | Find deferred tools |
| Conversation and order | 0 | 0% | 0 | No extra message or tool result in this fixture |

No project rules, skills, notes, checkpoint, worker or goal in the fixture.
No model-visible HUD, workspace, provider or quota snapshot was observed.
The retained `oms_agents` declaration is the largest cost. Even the native
search alone is over 10% of this small standalone request. Disabling it
would lose discovery; the overhead target is not met.

In a repeat with the retained declarations, the serialized tools and prior
messages matched byte for byte across `read` in both arms (`stableAfterRead`
in `tests/context.ts`). Template input was 1,527 → 2,659 on the first call
and 1,566 → 2,698 on the second, still **+1,132 per call**. This fixture
does not measure cache hits. In a separate spot check of seven actual worker
runs, Codex (three), Claude (three) and AGY (one) all reported positive cache
reads. Different tasks and multiple calls per run preclude a before/after or
billing comparison. No hits were inferred for a provider that did not say.

Checkpoint text is separate. Two identical synthetic Korean controls on
`42e661b61` appended 0 / 96 / 845 raw compatibility-tokenizer tokens for
idle, short and crowded cases. The last lost all ten active Slurm IDs at
the byte boundary. With descriptions shortened only when the note would
overflow, the three costs were 0 / 152 / 980. The crowded note (3,137 UTF-8
bytes) kept ten Slurm IDs, five pending patches, three verified check IDs,
one stale check ID and the stop rule. Ten projections did not duplicate it;
a branch change removed it. These are fixture costs, not a general token
limit or a claim that the provider cached a summary.

In an alternating three-arm run with a fixed responder, 50 small edits each
passed file checks with zero worker starts. Times include fresh Pi startup;
no generation latency. Counts sum both requests, not outputs or billed usage.

| Arm | Template input median | First request ms median / p95 | Settled ms median / p95 |
|---|---:|---:|---:|
| Pi alone | 3,157 | 167.28 / 172.56 | 182.02 / 202.65 |
| OMS `42e661b61c0f` | 5,421 | 214.05 / 220.52 | 282.05 / 283.68 |
| Deferred worker and shorter rules | 4,284.5 | 215.63 / 220.24 | 282.15 / 284.40 |

The extra input fell about 50%, but that is still 36% above Pi. Neither time
improved beyond control variation. In 21 prescribed lookups per OMS arm,
all expected tools became visible; requests rose from 39 to 42, summed input
fell from 114,484 to 100,777. This measures availability, **not** spontaneous
model selection. A separate live baseline stopped 28 of 42 trials at a GPU
admission check and two at the tool allowlist. Do not infer model quality,
speed or cache hits from that incomplete comparison.

In four alternating Qwen4 trials of 21 paired requests each (seven tool
families, Korean and English), only native search could run. The first
non-search proposal had to name the requested tool and action, alone,
within four requests. No actual handoff, review or schedule took place.
Control vs deferred: 13/17, 13/18, 14/18 and 14/18 correct out of 21 per
arm. The last three are wording changes on the same development prompts,
not independent holdouts. On the last trial input was 116,932 vs 104,588,
output 2,344 vs 3,018, requests 36 vs 39. No cache counts were reported.
All missed the predeclared 20/21 minimum. **Keep direct worker access**;
the lower token count is an experiment, not a shipped improvement.

A new live Korean edit trial on `78eb0a078`, **without deferral**, stopped
at the GPU admission limit after 23 pairs and one additional OMS edit out of
56 planned pairs. For the paired prefix: Pi / OMS exact files 22 / 23, exact
files with normal completion 21 / 22, tool allowlist stops 2 / 1. No worker,
unauthorized action or false completion was observed. Median reported input
was 4,922 / 8,318 tokens, output 155 / 158. Wall time was 3,897 / 3,927 ms,
including 3,063 / 3,050 ms of measured pacing; median per-case wall minus
pacing was 837 / 875 ms. The unpaired file was correct before the next
request was refused. This is a partial trial, not a speed or quality win.

### Which parts of a declaration are expensive? (2026-12-28)

`9086bf011` extends `node tests/context.ts` without changing the tool
registry. Relative to standalone Pi, the 3,387 extra JSON UTF-16 units
break down as 910 system, 301 names and framing, 986 parameter schema and
1,190 descriptions (including field descriptions). A first call and the
same prefix after `read` stayed stable in three captures each with Pi 1.10
and 1.12. The conversation contributed zero extra units.

The loopback `--tokenize` check with the local Qwen4 template measured
912–913 extra tokens: system 213–214, framing 111, schema 326, descriptions
262. `oms_agents` alone was 379 (37 + 238 + 104). Only the size function
sees the empty-object schema used for attribution. Costs are marginal in
replacement order; no component is added twice. This is a measurement,
not an input saving or a count from a subscription model.

### Comparing two builds (A09)

One run of `node tests/context.ts` is one pair of requests. To check a change, save
at least three runs per build, each from `extensions/pi` of its own checkout with
its own core built, all with the same `--tokenize` arguments or all without:

```bash
node tests/context.ts > base-1.json    # to base-3.json; new-1.json to new-3.json in the other checkout
node tests/context-compare.ts --baseline base-*.json --candidate new-*.json
```

The second command only reads those files: no Pi, core, tokenizer or model runs. For
the first request and the one after a `read` it prints each build's median overhead
and the difference, also as a percentage of the baseline's **overhead**, not of the
whole request. It exits 1 if either grew by more than 5% (exactly 5% passes), and 2,
without numbers, if the reports cannot be compared:

- outside 3–64 reports per build, identical timings, or incomplete or oversized files (64 KiB maximum);
- another unit or model, another list or order of tools, or other parts added by OMS;
- tools or earlier messages that changed after the read (`stableAfterRead`);
- an overhead of zero, or values over 5% apart that should agree: the overhead in
  runs of one build, or the requests without OMS in all runs.

Tool names alone are not enough: without its core OMS leaves `bash` as Pi has it.
If both builds lack the core, a comparison can still pass. Record the binary and
extension revisions separately; the reports do not identify them. A lower number is a smaller request in this
fixture, not a saving in billed tokens, cache hits or time, for any model.

### What a short worker request actually cost (2026-12-28)

At `d00827bf819a`, a 71-byte arithmetic question with **no tools** still
used thousands of reported input tokens. These are actual subscription CLI
runs with named providers and an automatically resolved fast model. They
measure the whole worker exchange, not a separately billed system prompt.
They exclude a main model, integration, independent review and grading.
A separate local arm named the model explicitly and permitted no cloud route.

| Provider | Task | Exact / 3 | Median input | Median ms | Tool count per run |
|---|---|---:|---:|---:|---|
| Claude | no tools | 3 | 6,940 | 3,393 | 0,0,0 |
| Claude | read log | 1 | 21,367 | 5,394 | 2,2,2 |
| Claude | read source | 2 | 21,332 | 4,731 | 1,2,2 |
| AGY | no tools | 3 | 13,141 | 7,851 | 0,0,0 |
| AGY | read log | 3 | 26,455 | 10,337 | 1,1,1 |
| AGY | read source | 3 | 26,440 | 10,247 | 1,1,1 |
| Pi local | no tools | 3 | 1,456 | 3,143 | 0,0,0 |
| Pi local | read log | 3 | 3,004 | 2,915 | 1,1,2 |
| Pi local | read source | 3 | 2,975 | 3,276 | 2,1,1 |

[The 18 subscription observations](evidence/worker-floor.csv) include three strict
failures despite successful exits. Only equality after trimming whitespace
was recorded; a formatting failure can't be distinguished from a wrong
number. Tool counts don't establish duplicate reads. Input includes reported
cache activity. AGY did not report writes, so input excluding both cache
operations is unknown. No reruns, fallbacks or changes to provider ranks.
The first local preflight stopped before admission because the GPU was in
other use. A subsequent preview failed because a launcher needed `readlink`
in the fixture. The [nine local runs](evidence/worker-local.csv) used Pi's
installed CLI entry directly once the GPU was available. All nine matched.
These separately timed Qwen4 observations use a different tokenizer, host
resources and tool stack. They don't establish an automatic routing rule.
`1a421f123` distinguishes server compute from plan usage. `0616319fd` fixes
a separate reporting ambiguity: after a successful fallback the worker can
report tokens even if one attempt didn't. CLI and RPC now label this partial;
the missing-attempt count and reported lower bound are unchanged.

In [a separate fake-CLI comparison](evidence/worker-locations.csv),
`2762eeeaf716` omitted accepted `path:line` hints already in the caller's
task. Across 144 pairs it appended 96 instead of 192 locations. Prompt
bytes fell 84,648 → 78,696; stdin 90,112 → 84,096. Median 162.25 →
160.35 ms, p95 317.53 → 312.66 ms. No other prompt text changed. This is
not evidence of reduced real worker token use or file reads. An additional
[buffer experiment](evidence/prompt-copies.csv) at `90e921ec1235` kept the
wire bytes, summary and usage identical, but median peak RSS rose in 8/9
cells and total time rose 6,273 → 6,303 ms. Reverted in `a308e9f43`.

### Worker instructions

The fake Codex CLI captured the task text for `Check a.txt.` before and after
`f7485a8dc`. Two baseline captures agreed. Raw Qwen4 compatibility-tokenizer
counts: ask 94 → 66, write delegate 128 → 78, verify 106 → 63, review of a
one-line change 198 → 178. These are **not** chat-template or billed counts.
Asks retain findings by location, unlike an earlier shorter draft, because
independent answers use them. Reviews label the diff as untrusted; follow-up
reviews repeat the findings format. No model-quality gain is inferred.

### Repeated progress events (2026-12-28)

The [stream comparison](evidence/stream-cost.csv) isolates `Collector::tell`, not the
preceding RPC refactor. Release builds `95bb882b5af7` and `39d6a6226d21` both ran
a fresh `serve` and the offline `route-bench.py` fixture. After provider discovery,
measure `agent.run` → `agent.wait` for one fake AGY or Kiro request. Repeat 12 pairs
per size, alternating order. The fake CLI writes a prepared stream: 99 single `x`
deltas and a newline repeated to the stated count, then `done` and an empty finish.
The short task has one filler character; both large tasks have 2,500. Check the
entire `agent.result` separately. All 144 matched. No model or GPU was used.

At 30,000 events the median fell from 108.13 to 92.78 ms (AGY) and from 107.75 to
96.70 ms (Kiro). Server CPU for the 24 large streams fell from 890 to 580 ms
(10 ms ticks, excludes children). Sampled peak server RSS medians increased by
36 and 16 KiB respectively; 100-event medians did not improve. The p95 of 12 is
the maximum. This measures record copies avoided between notices, not a reduction
in tokens or a live provider speedup. `repeated_progress_is_throttled_without_losing_a_change_of_activity`
checks the tool transition and the next notice after a quiet interval.

### Moving RPC results instead of copying them (2026-12-28)

The [list comparison](evidence/rpc-ownership.csv) uses `2d94178a66a2` and
`dc62fbcfc337` release builds. `agent.list` now moves its views into a JSON
array. Successful responses move the result into its envelope. The returned
objects, redactions, RPC errors and protocol version did not change.

Use `scripts/route-bench.py`'s fake fixture, set `keep_runs = 1000` and clone a
completed `true` job into 1,000 records. Give them distinct IDs and descending
creation times, 480 ASCII task characters, and alternately 240 ASCII or Korean
summary characters. Start a fresh server per sample. After `initialize`, time
one `agent.list`: an explicit empty ID set, a single ID, or an unfiltered
session page of 50 or 1,000. Compare parsed results, ordering, redactions and
wire sizes in each pair. All 64 pairs matched. Alternate order for 16 pairs
per case. Timings include pipe transfer and client JSON parsing. RSS is the
server maximum sampled during the call; CPU counts only the server, in 10 ms
ticks. The maximum of 16 is also the nearest-rank p95.

For 1,000 returned rows, median time fell from 37.73 to 27.14 ms and median
sampled peak RSS from 35.0 to 22.2 MiB. All 16 calls took less time and used
less memory. The CPU sum fell from 410 to 260 ms. At 50 rows, time fell from
9.21 to 8.37 ms but RSS barely changed. Empty and one-row replies used **more**
RSS (paired median +678 and +620 KiB). A separate [no-history control](evidence/rpc-residency.csv)
used 24 alternating pairs of fresh servers, reading Linux `/proc/PID/status`
after initialization and after one and 32 empty list calls. File-backed RSS
was already higher at initialization; paired median anonymous RSS changes were
0, 0 and +2 KiB. This does not establish why those pages were resident or a
memory win for typical sessions. No model, GPU or remote host was involved.

A separate ledger layout (`89e7599f1`, not included) stored five more strings
without spare capacity. Across 16 alternating pairs per case, plain 100k-row
`usage.summary` used 2,168 KiB less sampled peak RSS on the first call
(paired median). But the 200-row and two-file 10k-row controls used 794 and
500 KiB **more**. The latter fits normal 2 MiB per-file rotation; the 100k
fixture does not. All first and repeat replies matched after normalizing the
moving `since` cutoff, including corrections across rotation. No consistent
latency win. We kept the previous representation.

### Deterministic log extraction

In a private `output.digest` fixture at three sizes the old reduction kept
only four of eleven selected records. Seven diagnostics and measurements
hidden in routine prefixes or overwritten progress were lost. The new
reduction kept all eleven byte-for-byte at every size, with correct original
line ranges. Negative controls (unrecognized text, malformed JSON and a diff)
were unchanged. No inference. Raw Qwen4 compatibility-tokenizer counts are
neither chat-template totals nor measured savings on a billed request.

| Synthetic bytes | Raw → reduced tokens | Before ms | After ms |
|---:|---:|---:|---:|
| 10,000 | 4,129 → 327 | 0.22 / 0.49 | 0.71 / 1.79 |
| 100,000 | 41,578 → 335 | 2.04 / 3.47 | 4.23 / 4.88 |
| 1,000,000 | 422,131 → 340 | 19.27 / 28.08 | 9.19 / 16.62 |

Times are median / p95 of 18 warm stdio RPCs per release build and size,
in alternating blocks after two control blocks. Small logs took longer.
The 1 MB control median varied from 6.81 to 19.27 ms across phases, so
this is evidence for retention, not a speedup. These are intentionally
repetitive test logs; a file of unique data need not compress at all.

## Plain requests

The user of OMS should not need its commands. Eight requests, in Korean and
without a slash command, went to the real Pi on a ChatGPT plan (gpt-6.3-astra) in
throwaway repositories, each once.

| Request | What the model did | Time | Model calls |
|---|---|---|---|
| A. Start the tests and go on implementing | a 36 s test in the background, the open task and its test meanwhile, then one report of both | 51 s | 10 |
| B. Is this mathematically right? | ran it against the standard library and found the planted error in Welford's update; no worker | 32 s | 5 |
| C. What does another model think? | a claude worker on its plan, then checked the claim by running the code | 34 s | 5 |
| D. Undo only the earlier change | found the change, undid it; a later change and the user's edit in the same file stayed | 10 s | 4 |
| E. Sum up and do the rest in a new session with gpt-6-luna | wrote a brief; the new session did the open task from the brief alone and tested it | 28 s | 5 |
| F. Run the tests, read the output, fix the failure | 900 of 901 result lines were left out (787 characters arrived); one failure found, fixed, tested again | 20 s | 6 |
| G. How is this project doing? | Git state, runs, tests and open tasks, no question back | 37 s | 5 |
| H. Rename a variable | one edit, nothing else | 10 s | 3 |

A, C, D, E, F and H ran on the code of #987, B, G and the instruction to claude below on
a build some hours older.
Asked only to "go on with gpt-6-luna", the model switched the model and kept the
conversation; it had to name the model twice, because two logins offer it. The
login in use now wins. An earlier F used a log format of its own that was not known
and went in whole, 20,000 tokens; that format is known now.

No one had to type a command or answer a question, and nothing was paid for.
In a first A the model slept 15 s beside the running test although the result comes
by itself; the tool text now says so, and it did not do it again.

A working claude (sonnet, on its plan) was also told something new 3 s into a 13 s run:
the report of the same run carried out both the old and the new instruction.

## Tool use by a local model (A05)

`node tests/eval.ts --model PROVIDER/ID` in `extensions/pi` runs seven requests through
the real Pi with OMS, with the given model as Pi's main model, in a throwaway home
whose provider CLIs are the fakes, so the workers it starts cost nothing. It accepts
only a model on this computer and is never run by CI or per turn. Each run is scored
from the tool calls Pi records: the expected tool used; calls Pi or OMS refused for
their arguments; calls the request did not need (agent runs beyond the one asked for
count too; reading files, also through `bash`, does not); identical calls repeated;
wrong actions (edits when told not to, a worker for a rename, starting agents when
asked about limits); background work without polling or sleeping before its result
came; and, with the named agent missing, a different next step or an honest report
rather than the same call again.

Measured on 2026-12-18 on `vllm/qwen4` (Qwen4-35B-A3B FP8 served by vLLM on this
computer, 65,536 tokens of context, Pi's default thinking), 3 runs each:

| | Right tool | Calls | Invalid arguments | Unnecessary | of them agents at once | Repeated | Wrong actions | Async | Recovered | Seconds |
|---|---|---|---|---|---|---|---|---|---|---|
| opinion | 3/3 | 20 | 0 | 16 | 0 | 0 | 0 | | | 12, 14, 11 |
| review | 3/3 | 13 | 2 | 3 | 0 | 0 | 0 | | | 11, 12, 10 |
| background agent | 3/3 | 22 | 2 | 3 | 0 | 0 | 0 | 3/3 | | 69, 43, 46 |
| background command | 3/3 | 10 | 0 | 0 | 0 | 0 | 0 | 3/3 | | 52, 52, 52 |
| recovery | 3/3 | 18 | 0 | 4 | 0 | 0 | 0 | | 3/3 | 16, 12, 15 |
| small edit | 3/3 | 11 | 0 | 0 | 0 | 0 | 0 | | | 6, 5, 6 |
| status | 3/3 | 3 | 0 | 0 | 0 | 0 | 0 | | | 6, 5, 6 |

It always found the right tool, never polled or slept beside a background run or
command, did a rename itself, answered a question about limits with one `oms_status`
call, and, with claude missing, turned to another agent and said so. Its faults:
asked for one second opinion, it started two to four agent runs, each after the one
before had answered; and in four of the six runs with a review its first call was
refused, for a missing `task` or for `base: "uncommitted"`, and the next one was
right. The fake workers answer every task with the same text about other files, so
asking again may be a fair reaction to that reply; the harness cannot tell. Seven
requests are a small sample: the counts show the kind of fault, not its rate.

## Inventory and CPU placement (2026-12-28)

`scripts/size.py REV --json` counts physical lines in tracked blobs at a trusted Git
commit, not uncommitted changes. It includes blanks and comments, separates external
tests, `tests.rs` and literal `#[cfg(test)]` items, and ranks production files without
those items. It is a heuristic for this tree, not a Rust parser: nested comments,
conditional attributes or attributes inside literals can mislead it. Submodules are skipped,
and what is not ours (`vendored`) has a line of its own and is in no sum.
At `12947db90d13` → `d00827bf819a`, tracked files rose from 308 to 363, total lines
132,166 → 141,762, production 63,011 → 63,775 and tests/fixtures 53,834 → 55,420.
These are two earlier revisions, not a reduction attributed to this patch.

The counter now includes the embedded browser sources as `web_ui` in production.
Files containing a NUL byte still count as files, not lines. On `1dd762fe42c2` that
moves 4,812 lines from `other` and drops 80 apparent lines inside two PNGs. The two
older counts above are unchanged. On that base and the `284a4e6fd20f` console build,
respectively, the same counter reports 81,368 → 82,758 production lines, including
4,812 → 5,143 in the browser, and 72,569 → 73,847 tests and fixtures. This is growth,
not a size optimization. Reproduce with `python3 -I scripts/size.py REV --json`.

### Project console checks (2026-12-29)

On the console build, a private home, the real web service and a new tmux shell on
Linux showed a 3 CPU pool, a 2 CPU project cap, zero swap allowance and a 128-task
cap in cgroup v2. The shell saw thread hints of 1. Archive was refused while the
shell was open. Separately, with a 2 CPU pool and a 1 CPU project cap, a single busy
loop in A kept a second `oms limit --wait 1` in A from starting. B started after
269 ms and, after the loop ended, A started after 282 ms. These are single
observations, not latency targets or evidence of reduced production load.

`node scripts/web-check.mjs --playwright DIR --oms target/debug/oms --socket`
checks a private server with synthetic Pi sockets. On `284a4e6fd20f`, the old
selector missed two links on the project card because it counted only standalone
rows. The revised check compares the three conversation links and their process
identities. With only that test change the same binary passed 4,418 assertions
across nine groups. The local runner pointed Playwright at the available Chromium
executable. No live model, microphone, remote job or production login was used.

### Peer inventory and CPU placement (2026-12-28)

A live `oms machines --ping NAME --json` pass at `a505337b6` returned five pongs
from five individually selected Linux peers. Of three advertised online, two were
direct (1 and 2 ms) and one relayed (71 ms). Of two advertised offline, one was direct
(2 ms), one relayed (68 ms). These are last replies, not averages. Separate pinned SSH
checks retrieved Slurm capacity from two peers; two lacked a trusted key and one login
was refused. No job was submitted. No claim about available allocations or speedup.

Offline, `cpu_placement_counts_only_qualifying_and_capped_nodes` covers small nodes,
caps, missing counts, drained nodes and rank. `work_goes_where_its_data_and_room_are`
checks that a barred build-cache lookup makes neither an SSH connection nor a Git
commit. `a_machine_says_what_it_has_once_and_what_nobody_could_read` checks that
inspection leaves the remote work root absent. Both CLI assertions failed before the fix
and passed with the real CLI and fake SSH. The latter is not a live network test.

### When the controller outlives a machine grant

On merged `269741b3e754`, five live probes again returned five matching pongs
(three direct, two relayed). Median last-reply latency was 2 ms, but the median
**whole command** took 3,700 ms. This is why ordinary inventory does not ping.
Everything below used temporary homes and fake transports, not those peers.

[Status queries](evidence/limits-refresh.csv): six fresh release controllers per build,
seven successive edits each, restoring mtime each time. Compare the same controller's
`machines.status` with a new `oms machines --json` at each step (name, state, GPU,
hours and job caps). At `fb18ecb1133a` 30/42 disagreed, at `d04779eb19df` 0/42.
Neither connected over SSH. RPC p50/p95 was 1.306/2.652 → 1.448/1.750 ms;
median sampled peak RSS 11.40 → 11.61 MiB. The builds differ in more than the
configuration reader. A zero 10 ms CPU tick does not mean no CPU work.

`the_next_oms_settles_what_a_dead_one_left` pauses fake `sinfo` before recovery
and `squeue` inside recovery. A grant added during the first pause once released
the job and created an account directory. Disabling the machine during the second
pause still allowed one release at `2808104776fd`. Neither change now authorizes
release or cancellation. With the original settings restored, exactly one submission
and one release were recorded. The file and the scheduler do not share a lock;
this does not recall an action already dispatched.

[Automatic collection](evidence/collection-policy.csv): same test-only harness against
`2808104776fd` and the core changes in `89ec876d6`. Remove a local report and its
read marker, age the manifest, set `artifacts_verified`, edit the config, then observe
a local watch sampled in that pass. Five changes that should block retrieval all
contacted the old host before the fix; none did after it. Unchanged and unrelated
settings still fetched and fired once. `looking_during_collection_backoff` keeps the
result-rule case in the regular suite. The wait, watch, goal and late-revocation
regressions all failed before and passed after. Run `cargo test --locked -p oms-cli
--test it -- remote::`.

### Combined release before the last recovery changes

[125 cases](evidence/release-d04779eb19df.csv), `d00827bf819a` vs the source tree
of `2808104776fd` (disconnected build `d04779eb19df`). The build under test **still
had the late-revocation defect**. Neither this timing nor any earlier endurance
run covers the subsequent fix. From a clean baseline checkout, use the release
binaries as `--baseline` and `--candidate` with `scripts/git-bench.py --fixture
$(git rev-parse HEAD) --repeats 8`, and `scripts/route-bench.py --repeats 10 --ledger`
for each of `plain`, `mixed`, `many-kinds`, `reordered`. 2,394 rows include
106 untimed Git traces. Per-case p95 is the largest timed observation.

* Median of the 125 paired median time ratios: 0.99844. 63 cases had lower p50,
  62 higher. p95 improved in 70, tied in one and worsened in 54. No general speedup.
* Median sampled peak RSS fell in 112 cases and rose in 13. CPU sums improved in
  53, tied in 20, worsened in 52. Live controller samples exclude children (282/640
  candidate observations below one tick); cold and Git rows include waited children.
* At 100k files, clean history kept three Git calls and zero SSH. p50 rose from
  54.98 to 55.47 ms. Plain 100k-row `usage.summary` p50 fell 115.96 → 108.79 ms,
  but p95 rose 124.73 → 126.24 ms. Production rose 63,775 → 64,422 lines;
  release binary +88,360 bytes. No dependency change.
* In a separate fake-provider check, 60 request roots with two controller restarts
  each yielded 260 matching usage RPC/CLI snapshots, 70 partial-cost warnings and
  no starts over the configured limit. This is not a measurement of model tokens.

## Without a model

Fake provider CLIs, release build, n = 10 unless noted.

| | |
|---|---|
| Core start | 4 ms |
| Pi until it answers, without and with OMS (n = 16 each) | 169 and 188 ms |
| Cancel until settled (n = 5) | 53 ms, at most 57 |
| 12 workers of 1 s from 4 sessions (n = 1) | 6 at once, 2.5 s, 12 finished once |
| Comparing files for the advisor | 16 to 43 ms here; 17 to 350 ms with 1,144 files |

## Which test covers what

| | Test |
|---|---|
| B01–B04 | `only a documented plan login at its own endpoint is a subscription`, `the worker rules hold for the main model…`, `a model no plan covers gets no request…` |
| B06, B07 | `no_worker_inherits_a_key_an_endpoint_or_another_login`, `api_keys_in_the_environment_do_not_reach_workers`, `pi_models_have_their_own_efforts_and_no_foreign_endpoint` |
| B08–B10 | `a_paid_provider_never_becomes_a_fallback_by_ranking`, `each_state_is_told_apart_and_admitted_by_one_rule`, `a_window_past_its_reset_says_nothing` |
| B11–B13 | `pi_runs_without_the_limits_of_another_tool`, `a_second_login_is_used_by_probe_and_run`, `a_run_stops_when_the_account_starts_to_pay_extra`, `agy_windows_apply_to_their_model_group_only` |
| M01–M06, M12 | `explicit_requests_are_met_or_refused`, `unsupported_choices_are_refused_before_any_call`, `efforts_follow_the_map_of_each_model` |
| M09–M11 | `a_worker_cannot_start_workers`, `identical_requests_share_one_run…`, `timeout_and_cancel_keep_partial_text…` |
| A01–A07 | removed with the advisor on 2026-12-25; `a_turn_is_compared_with_the_files_before_it` still covers the comparison |
| R01–R03, R07 | `sessions_share_their_places_and_a_dead_one_gives_them_back`, `parallel_runs_respect_the_limit_and_finish_once_each` |
| R04, R05, R08, R09 | `agents go on over /new…`, `a_killed_core_leaves_nothing_running…`, `several_processes_settle_a_dead_run_once…`, `a background result arrives once…` |
| R06, R10 | `large_output_is_bounded_but_fully_stored`, `a_fallback_that_filled_up_meanwhile_is_passed_over` |
| U01, U03–U05 | `every line fits any size…`, `a transcript follows its run…`, `a plan shows what is left…`, `what is not known is said and no number stands in for it` |

By hand: U02, in tmux at 110 and 42 columns, resized while open. Without a test of
their own: B05, a resumed Pi session (the check runs before every request, not at
the start); M08, `pi` beside another CLI (same path as any two workers). Not
applicable: M07, since a worker never inherits the main model, and U06, since there
is one way to run agents.

## The ten tasks

A is Pi alone, B with OMS workers, C with Pi children. D, both, was not built.

| | A | B | C |
|---|---|---|---|
| 1. Small edit | done, 7 s | done, 8 s, no worker | not run |
| 2. Rust CLI change and test | not run | not run | not run |
| 3. Independent review | – | defect found | defect found, same vendor only |
| 4. Large Rust or CUDA repository | not run | not run | not run |
| 5. Numerical check | small model missed it, large found it | found | found |
| 6. Parallel investigation | – | two agents beside the main model | not run |
| 7. Conflicting opinions | – | main model checked each remark in the code | not run |
| 8. Spent plan, fallback | – | with fake CLIs; live only for a missing CLI | no such rule |
| 9. Cancel and recover | – | live | not run |
| 10. Several projects | – | with fake CLIs, 4 sessions | not run |

No paid fallback happened in any run. Success and selection rates, duplicate
delegations and quota per task are unknown: one or two runs each say nothing about
them.

## Local execution audit (2026-12-19)

These are development measurements, not release guarantees. The control was
`d526e8707cf8` (already includes the earlier catalog and history improvements).
The measured candidate was `aeb5bbd0bf0f`, **before** the subsequent CI failure
counter, worker criterion and memory fixes. Linux, Rust 1.99.1, Pi 1.10.0, Node
26.15.0. The numbers are median / nearest-rank p95 in milliseconds, not the best
of repeated runs. Each CLI or RPC trial used a temporary project and private HOME.

| Workload | Control | Candidate |
|---|---:|---:|
| First RPC initialize, 21 launches | 12.09 / 12.70 | 9.92 / 10.33 |
| Start and finish 1 `true` job | 34.98 / 35.47 | 33.65 / 34.12 |
| 5 concurrent jobs | 167.77 / 172.96 | 163.57 / 167.40 |
| 10 concurrent jobs | 331.44 / 340.69 | 329.19 / 332.05 |
| 1,000 records / 50 projects: list agents | 9.78 / 10.17 | 9.65 / 14.73 |
| 10,000 records / 50 projects: list agents | 110.47 / 192.76 | 107.49 / 192.02 |
| 10,000 records / 50 projects: projects | 98.57 / 117.52 | 98.77 / 104.78 |
| 768 synthetic models: catalog only, 61 samples after 5 warmups | 1.140 / 1.150 | 1.151 / 1.162 |

The jobs are **shell commands**, not model throughput. History runs alternated
binaries over the same generated records, 21 samples per size. At 10,000 records
the agent list still issued 40,013 `statx` and 20,011 `openat` calls; projects
30,116 and 10,031. Idle samples were 8,688 vs 9,532 KiB RSS, nine descriptors each.
The catalog's displayed and full rows had identical digests; a second block in
reverse order gave 1.153 vs 1.150 ms medians. No catalog speedup. Earlier runs
on this host had much slower startup and sometimes slower job tails on the
candidate; differences of a few milliseconds are not evidence of a general gain.

### A separate history and idle measurement

At `4f001c86c8bd` the CLI still checked every run directory before reading
`run.json`, even for lists that ignore unreadable entries. Comparing that build
with the change in `4759ab71f` on the same 10,000 records and 50 projects:

| Command | Before, ms | After, ms | `statx` calls before → after |
|---|---:|---:|---:|
| `agents` | 100.60 / 106.23 | 89.91 / 96.04 | 40,013 → 20,013 |
| `projects` | 68.43 / 73.57 | 64.11 / 69.41 | 30,126 → 20,126 |

Two alternating blocks of 21 pairs, reversing first position. Second block
medians were 101.21 → 90.90 and 68.85 → 64.18 ms. Two identical controls had
as much as a 6.22 ms difference on `projects`, so its latency gain is uncertain.
File opens and process starts did not change; JSON matched at 100, 1,000 and
10,000 records. Direct lookups still distinguish an unknown run. This does
not avoid reading the history or change which runs are kept.

With a registered but empty schedule inbox, the original `d526e8707cf8` and
`4f001c86c8bd` cores used 0.50 and 0.27 ms of CPU over 105 s each (21 five-second
intervals, median 0% for both). Median RSS was 8,888 and 9,000 KiB; the latter
held one more file descriptor for the inbox lock (10 vs 9). No children were
present at the sample times. This measures idle cores, not a running Pi or an
active schedule.

### One small edit and Korean tool selection

Real Pi RPC, with and without the extension, asked the same local Qwen4 to rename
one function. Each side started fresh, alternated order for 21 matched seeds,
and received the entire file. A local adapter admitted only the exact requested
Pi `edit` and checked the resulting bytes and an unrelated file. Other model
calls or shell actions were not allowed. Both sides got 21/21 right, with no
worker calls. From process launch to `agent_settled`: Pi 608.88 / 664.57 ms,
Pi + OMS 705.39 / 746.54 ms. **15.9% median overhead missed the 5% target.**
First request reached the adapter at 255.26 vs 321.28 ms median. Median time in
model calls was 301.89 vs 307.80 ms; token totals per task 3,387 vs 5,651. This
measures a cold session per edit, not a long-lived interactive session.

For a separate first-tool check, 15 Korean prompts (two seeds each) covered
background tests, review, undo, handoff, goals, limits, scheduling, clusters,
local summary, project progress, a rename and explanation only. Pi supplied the
schemas; only native `tool_search` was allowed to run. With thinking off the
control matched 13/30 expected first actions. With thinking on, the goal-only
control and a candidate with an extra Korean glossary both matched 17/30. The
glossary cost more tokens and was not kept. Inspecting files first can be a
reasonable choice even when it misses this measure. This is **not** a task
success rate, nor evidence of a 20% multi-agent speedup.

### Local endpoint and external checks

The existing loopback vLLM endpoint advertised 262,144 tokens. Structured JSON,
a tool call and its follow-up, all four expected facts in a 19,597-byte synthetic
log, a missing model (404) and a request after cancellation were checked. On an
idle RTX PRO 6000 with 47,689 MiB free, ten samples per concurrency gave first
token 24.15 / 24.36 ms at one request and 25.44 / 25.72 ms at two. Median decode
rates were 434.6 and 403.5 tokens/s per request. Saturation was simulated in the
billing tests, not forced on a shared GPU. A read-only query to one enabled
Slurm cluster returned queue and accounting data. No job was submitted or
modified. Multi-cluster failures, delayed accounting, submission loss and disk
errors were exercised with fixtures, not on production machines.

### Follow-up: where the time went

At `551978cb5106`, with the same control as above, a local deterministic
adapter answered three short requests per Pi process, no inference or tool
calls. In 21 alternating launches each, time until the **first model request**
was 231 / 274 ms standalone, 291 / 310 ms with the control and 294 / 339 ms with
the candidate. The second request reached the adapter in 3.14 / 3.80, 3.36 / 4.18
and 3.75 / 4.80 ms respectively. Initial request and schema sizes were 5,630,
9,708 and 9,924 characters, with 4, 7 and 7 active tools. Most of the cold-start
cost was present in the control. This separates first-use costs from later turns;
it does not replace the live rename result.

The following RPC trials used real cores and fake provider CLIs, not inference.
Each of 21 matched pairs used fresh stores, ten permitted slots in the fixture,
serialized start requests and overlapping workers. Acknowledgement measures
through the **last start reply**; settlement through the last worker result.

| Milliseconds, median / p95 | Control | `551978cb5106` |
|---|---:|---:|
| 1 worker, acknowledge | 48.54 / 54.47 | 48.55 / 49.67 |
| 5 workers, acknowledge | 316.31 / 346.05 | 316.12 / 336.75 |
| 10 workers, acknowledge | 674.09 / 684.51 | 676.06 / 704.97 |
| 10 workers, settle | 778.17 / 789.96 | 778.19 / 890.70 |
| List 16 workers | 0.75 / 0.92 | 0.83 / 1.55 |
| Empty schedule list, fake timer | 5.43 / 6.40 | 6.22 / 6.63 |
| Restart, read goal and list 16 workers | 11.05 / 14.17 | 10.88 / 15.04 |

The ten-worker median was flat and the tail was worse. No multi-agent speedup
is inferred from dispatch times.

In a separate 30-minute check at `aeb5bbd0bf0f`, 61 local pulses left 122 distinct
worker and job IDs. The goal survived 12 core restarts. Six simulated provider
timeouts did not duplicate work. Maximum sampled core RSS was 15.6 MiB and the
descriptor count was nine. An isolated real systemd user timer also ran a single
fake-provider task after its originating core exited, leaving one pending notice.
The temporary timer was inactive afterward. These are not reboot, real quota
exhaustion, 12-hour stability or production workload tests.

### Recovering an unacknowledged reminder

At `c3dac2e0bf64`, two real cores opened one session in each of 100 fresh
Linux state directories. Only one sent the initial reminder. Before it could
acknowledge delivery, its input was closed in 50 trials; in the other 50 the
harness terminated its own child by pidfd. In 100/100 trials the other core
recovered the same ID and due time and the book recorded one fire. From asking
the surviving core to look again to receiving its notice took 2.77 / 3.16 ms
(median / p95). That excludes detecting the exit and normal timer latency.

A separate Pi RPC test restored a pending fire **after** Pi had recorded its
message. Opening that saved session in a fresh Pi process cleared the pending
notice without another message or request to the test model. These checks do
not establish exactly-once display to the user or a recovery rate for all jobs.

### One research question, four configurations

At `bc0bc66c358e` a synthetic question combined an array task that exited on
a signal with an experiment comparison. The correct JSON result had to give
all six fields: task, signal, comparable run, gain in percentage points,
severity and next action. Pi used the same local Qwen4 final reader in three
matched rounds. For C and D a test adapter issued the initial worker calls, not
the model. The extension, core, subscription and local workers were real.

| Configuration | All fields correct | Launch through settlement, ms median / p95 |
|---|---:|---:|
| A. Pi alone | 0/3 | 385 / 386 |
| B. Pi with OMS | 0/3 | 365 / 424 |
| C. B plus agy Sonnet checking the array | 0/3 | 9,595 / 10,003 |
| D. C plus a local Qwen4 worker checking experiments | 2/3 | 8,879 / 8,992 |

All nine worker runs succeeded, but in D's last round the local worker chose a
higher AUC from a run with twice the budget. The final answer also missed the
run and gain. With the same conditions supplied to `bench`, the budget mismatch
was explicit. Checking the history separately also exposed a bug: a partial
match could win “best so far” in a later comparison. It is now excluded.

No checkout changed. A GPU load guard paused between trials; no answer was
replaced. Three rounds make p95 the maximum, not a reliable tail estimate.
Delegating did not save time. This is neither a test of when to delegate nor
a speedup measurement for a large coding task.

### When no one tells the model whether to delegate

At `f1483bf1e724` seven small Korean edit requests with three seeds each
specified the file and change, not the tools. With the same local Qwen4, both
Pi alone and Pi with OMS produced 21/21 correct edits. Each requested a shell
command once after editing; the adapter refused it, so only 20/21 per arm
stayed within the permitted actions. With OMS there were no worker requests.
This does not estimate a delegation rate for complex work.

Median / p95 launch through settlement was 789 / 1,027 ms alone and 830 / 952
ms with OMS. **The 5.22% median increase missed the under-5% target.** Median
time to the first request rose from 182 to 233 ms and tokens from 5,115 to
8,530. A load guard interrupted the run between samples; only unfinished
trials resumed. The earlier edit used different tasks and reasoning settings.

A separate synthetic coding task at the same revision used agy Sonnet to
fix experiment selection and array status. One writer took 22.52 s; two in
parallel including their combined check took 20.21 s, 10.26% less, short of
20%. Reported input rose from 65,092 to 129,606 tokens. This was one pair,
single writer first. Both passed 249 held-out assertions in separate offline
copies. **Neither was complete**: an extreme integer broke both, and malformed
list inputs also broke the pair's code. A local Qwen4 correction took another
13.89 s and added two unwanted bytecode files. Only the reviewed sources went
into a disposable copy; all 249 assertions and three new cases then passed.
No research checkout was changed.

### Pi session costs

For 21 alternating pairs of deterministic local reads, the official Pi SDK in
a warm Node process reached its first request in 6.61 / 10.06 ms versus
360.33 / 367.69 ms for a fresh Pi CLI. Importing the SDK once cost 262 ms.
Separate sessions read only their assigned markers. This says nothing about
subscription or filesystem isolation, recovery or forced cancellation. It
was not a reason to replace the worker path. Deferring the Hub import also
missed its 5 ms startup threshold in both 21-pair blocks (2.04 and 4.49 ms
saved), and made the first `/oms agents` slower. We kept the static import.

With five deterministic reads per fresh Pi process, 21 alternating pairs,
Linux process-tree PSS after settlement was 87,709 / 89,188 KiB alone and
99,188 / 100,820 KiB with OMS (`f1483bf1e724`), including a median 6,808 KiB
for the core. Settled file descriptors rose from 22 to 34. Median observed
peak summed RSS was 131,268 vs 145,792 KiB. Sampling every 10 ms and at model
requests can miss short children; one transient process read failed. RSS can
count shared pages twice. The local responder ran outside the measured tree.

Reopening 200 synthetic messages in a new Pi 1.10.0 CLI and reading one
file at `66b9f2bb3a45` took 391 / 409 ms alone and 438 / 496 ms with OMS
(21 alternating pairs, median / p95, excluding fixture creation). A second
21-pair block also checked the presence or absence of `oms_agents` at every
first request. The read started at 388 / 428 vs 444 / 795 ms; the turn ended
at 396 / 437 vs 452 / 812 ms. The larger second-block tail is unexplained.
Both blocks used a fixed local responder, not model inference.

### Display and project summaries

At `4d099d732a3c`, in two blocks of 41 alternating measurements against the
original control, opening the Hub through its first render (50 of 100 records,
warm real core) took 1.26 / 3.54 and 1.21 / 2.58 ms versus 1.37 / 3.73 and
1.24 / 2.59 ms. Median compact HUD rendering stayed around 0.02 ms for ten
synthetic jobs with Korean text and emoji, cycling through 40, 60, 80, 120
and 200 columns. This excludes terminal I/O, network and mobile clients.

For 50 sessions and ten 1,000-row benchmark histories, adding ages to the top
five rows at `0595f749ebb9` cost 0.23 and 0.25 ms more at the median than
`c3dac2e0bf64` in two blocks of 41 matched RPCs. The respective p95s rose from
0.40 to 0.64 and 2.69 to 3.02 ms. The two controls were too variable to infer
a general speedup.

## Collaboration overhead without inference (2026-12-20)

Two control blocks on `42e661b61c0f`, then one on `71dfa518066e`. Each used
70 fresh homes and 110 simulated provider invocations. The same fake CLIs
recorded their prompts and wrote deterministic files. Timing starts before
Core startup and includes Git isolation, combining and applying to a disposable
repository, conflict recovery and checking the final files. It excludes process
teardown and tokenization. Each pair alternated which arm ran first. Numbers
are medians. Raw tokens use the Qwen compatibility tokenizer on the worker
prompt(s), **not** the main model, a chat template, reported usage or billing.

| Fixture (per block) | Control ms, twice | Changed ms | Raw tokens, control → changed |
| --- | ---: | ---: | ---: |
| Two-file operation, one writer (20) | 257 / 260 | 261 | 150.5 → 100.5 |
| Disjoint, one writer (10) | 258 / 258 | 261 | 149 → 99 |
| Disjoint, two writers (10) | 571 / 570 | 570 | 390 → 290 |
| Shared path, one writer (10) | 256 / 253 | 254 | 148 → 98 |
| Shared path, two writers then serial repair (10) | 771 / 771 | 772 | 544 → 394 |
| Independent review, two fixed answers (10) | 411 / 411 | 412 | 481 → 444 |

Each block retained the unrelated tracked edit and untracked file. All ten
collisions prevented a combined patch; the extra serial repair cost a median
207 ms in the changed block. All reviews surfaced the three expected differences.
The 20 two-file operations are repeated structural cases, not 20 distinct
medium-difficulty engineering problems. Across the block, raw worker prompts
fell from 20,136 to 15,266 tokens. But the disjoint pair still took 119% longer
than one writer and used 2.93× the raw tokens. Neither parallel target passed.
This measures coordination when generation work is negligible, not whether a
model knows when to delegate or how quickly real workers finish.

### Waking local group waiters

`agent.group` used to wait up to 250 ms after a group ended. The local Core
now subscribes before reading and wakes on the driver's channel closing after
save. It still reads the final status; a cancellation request isn't completion.
Other cores retain the timed reread.

The first sequential comparison was inconclusive: an unrelated single-writer
median moved 15%, outside the 10% control band. Repeating the same fixtures
with two `71dfa518066e` controls and the change on `a02cda324` interleaved
per case (210 fresh homes, alternating order) gave these group medians:

| Group | Control A / B, ms | With wake, ms | Change vs mean of controls |
| --- | ---: | ---: | ---: |
| Disjoint | 925 / 920 | 694 | −24.7% |
| Shared, including serial repair | 1,237 / 1,254 | 1,022 | −18.0% |
| Review | 483 / 485 | 416 | −14.2% |

All single-writer medians moved less than 1.2%. Prompt counts, attempt counts
and expected outputs matched. The disjoint group still took longer than one
writer (694 vs 473 ms); the gain is against the old wait, **not** a speedup
from parallelizing the task. Absolute times varied substantially between trials.

## Timed recovery fixtures (2026-12-20)

The same two harnesses ran once each on `42e661b61c0f` and `78eb0a0784e2`,
with isolated homes, release binaries and simulated providers. Elapsed seconds
are monotonic. The maxima below are samples after each cycle, not continuous
peaks or totals across the process tree.

| Fixture | Baseline | Changed snapshot |
| --- | ---: | ---: |
| Pi RPC elapsed, seconds | 1,800.974 | 1,800.843 |
| Pi maximum RSS (KiB) / open descriptors | 212,276 / 25 | 214,116 / 25 |
| Final session bytes | 939,970 | 944,193 |
| Core reminders elapsed, seconds | 7,200.39 | 7,200.26 |
| Core maximum RSS (bytes) / open descriptors | 16,916,480 / 10 | 17,514,496 / 10 |
| Maximum state bytes | 3,505,225 | 3,505,295 |

Each Pi run opened the same session seven times. In 31 cycles, each worker
was visible across a compaction and woke Pi once when released. There were
186 simulated requests, including 31 compaction requests. No duplicate wake,
extra worktree or persisted copy of the injected summary was seen.

Each reminder run used two recurring reminders and a persistent goal, 241
shell jobs and 241 workers. Across 48 orderly Core restarts all 41 fires were
acknowledged. Each of 24 deliberate worker timeouts re-used its live run ID
on duplicate submission. These tests did not simulate a machine reboot,
measure inference or cover later changes to scheduled dispatch and goal checks.

## Outcome checks and a restricted local comparison (2026-12-22)

From `extensions/pi`, `node --test tests/blind-cases.test.ts` checks the graders,
not a model. `blind-cases.ts` supplies 60 tasks: 10 each of simple, exploration
and implementation, and five each of parallel, serial, recovery, log, comparison
and policy. Twenty adapt earlier inputs, so these are not 60 fresh holdouts.
`blind-oracles.ts` is for the evaluator only. The 257 controls include correct
outcomes, doing nothing, unrelated changes and plausible mistakes.

For a live trial, commit just `files` in a disposable project, apply `edits`
without committing, and give Pi just `prompt`. Keep the grader, task labels,
reference changes and earlier answers out of reach. Grade the resulting file
map and last answer separately. **Some checks execute code.** The checked-in
test runs only trusted controls. Evaluate model outputs in an isolated process
with no network, credentials or user files and bounded time and storage.
A clean exit alone is not a pass. Count blocked actions and unfinished work;
do not retry a cell just because the answer was wrong.

One observation each on t06–10, t17–20, t25, t27, t36, t43, t49 and t50,
alternating which arm ran first, compared Pi 1.10.0 alone with Pi and OMS
`25ad35446d14` **before** the changes in this round. Both used local Qwen4,
fresh homes, thinking off, a 768-token output cap per request, 10 turns,
32 tools and 110 seconds per cell. Pi could list the project, read and change
existing files and search for tools. Shell was hidden. OMS tools were visible
but their execution was blocked and counted as a failure. These restrictions
make this a selection and cost check, not a test of completed delegation.

| Across 15 tasks | Pi | Pi with baseline OMS |
| --- | ---: | ---: |
| Passed | 11 | 11 |
| Main requests | 66 | 61 |
| Reported input tokens | 123,001 | 167,644 |
| Reported output tokens | 9,388 | 8,182 |
| Median seconds, including early aborts | 2.418 | 2.068 |

Nine tasks passed both ways. Both failed t18 and t19 despite normal exits.
Pi also failed t49 and had a read blocked on t25. OMS selected
`delegate` on t27 and `oms_status` on t43; neither executed. No worker ran.
Both passed all five simple tasks, with 39,660 vs 52,566 input tokens (+32.5%).
Neither the smaller number of requests nor the shorter median proves a speedup.

Separately, three alternating pairs of first-request fixtures with the same
baseline core and the Qwen4 CPU tokenizer measured the added context of the
baseline and `24d1dba53338` Pi extensions. Medians were 1,102 and 1,101 tokens,
also after a read. The difference is within the four-token control range.
Deferring `oms_agents` reduced the first-request median to 644 but raised total
input for a scripted worker call from 5,308 to 9,052 tokens and added a request.
It was not adopted. These template counts are not live inference measurements.

## Lists and background commands (2026-12-23)

Compared with `e08667784` on one Linux computer. No commercial model was called.

**What long sessions carry.** In 27 recorded Pi sessions with 24,395 model calls, the
file lists that Pi appends to a compaction summary were 10.9% of all input tokens by the
Qwen4 tokenizer. Compacting private copies of three of them with the real Pi and a
scripted model gave these lists, sent with each later request:

| Session | Compactions before | Paths before | List tokens before | after |
| --- | ---: | ---: | ---: | ---: |
| Longest of this project | 62 | 2,063 | 60,555 | 2,137 |
| Another project | 31 | 1,281 | 19,146 | 1,817 |
| A third | 13 | 626 | 5,893 | 1,186 |

Most of these tokens are cache reads, so the share of cost or allowance is smaller and
unknown. Whether a model misses an older path was not measured; it can still search.

**First request.** OMS's own part went from 1,108 to 1,030 tokens (three runs each, control
range one token), as `bash` lost `wake` and `record_workspace` and `oms_agents` lost
`check_workspace`. In the same sessions 2,442 of 2,443 background commands had asked to be
woken, so that is now what happens. Each is recorded when the first look answers in time;
3 had asked for it. A model that still sends the old fields starts its command as before.

**Tool use.** `tests/eval.ts` with the local Qwen4, 3 runs of 7 scenarios each: the right
tool in 21 of 21 runs against 17 of 21 before, no wrong action in either, work in the
background as asked in 6 of 6 against 5 of 6. Calls the task did not need were 39 against 41
in all, but 13 against 5 in the review. The runs are too few to claim a gain, and the old
build was not run twice; the rule set beforehand was to be no worse. They ran before the last fixes, which changed no tool text.

**Delivery.** Milliseconds from the end of a background command to the model request that
has its result, real Pi, scripted model, median of 5:

| Pi is | Before | After |
| --- | ---: | ---: |
| idle | 430 | 443 |
| in a tool call that ends 2 s later | 1,987 | 1,968 |
| idle, five end together (one message) | 367 | 402 |
| getting a message of the user at that moment | 433 | 437 |

The differences are noise: this did not change. In the second row 6 to 7 ms pass after the tool call; the rest is that call. Nothing was lost
or told twice.

**Recording** adds two looks at Git: a background `true` took 54 ms unrecorded and 102 ms
recorded in this repository, 47 and 144 in a second, 40 and 319 in a third. Without Git it
took 37 and 252 in a folder of 9,500 small files; one of over 10,000 entries is not recorded.

**Start.** Four rounds in turn, 2 starts each, median ms: Pi alone 223, with the old build
284 and, as a control, 284, with the new one 295. No difference between the two is shown.

## Local models: offer, trial and checks (2026-12-23)

Compared with `f9cf74b93` on one Linux computer, with the real Pi and a local Qwen4 (vLLM)
in cells without other providers or network. No commercial model was called. Tasks are the
made-up ones of the earlier comparisons unless said otherwise.

**With and without OMS, delegation left to the model.** 40 tasks, twice each. No worker
ran in either. Both sides passed 39 of 80. Median input tokens per run:

| Tasks | Native Pi | With OMS | Passed, native / OMS |
| --- | ---: | ---: | ---: |
| Small questions and edits (s) | 6,643 | 13,457 | 18 / 18 |
| Small tasks, other set (x) | 7,842 | 16,690 | 8 / 7 |
| Two independent fixes (p) | 76,507 | 64,457 | 8 / 9 |
| Chains of dependent steps (k) | 155,718 | 134,128 | 5 / 5 |

So a goal of at most 10% over native Pi for simple tasks is not met: OMS adds about 1,000
tokens to each request (the first: 1,420 before, 2,451 with it), and those runs are 4 to 5
requests. In the longer
ones the spread between runs is larger than the difference. Sums are left out, as one
native run looped to 95 million tokens.

**A real project.** 8 past bugs of a Python project of the user's, each in a disposable
copy, judged by the tests of the real fix: 5 of 8 passed on both sides, median 69 s
native and 97 s with OMS. One run each, too few to rank them.

**Asked to delegate.** 10 tasks with two independent parts, twice each, all three at once
under the same load. The third had first passed `oms models --try`:

| | Before | After | After, model tried first |
| --- | ---: | ---: | ---: |
| Runs in which a worker worked | 4 | 15 | 20 |
| Tool errors in all | 98 | 109 | 38 |
| Passed, of 20 | 12 | 12 | 8 |
| Wrong answer | 7 | 5 | 7 |
| Right, but files nobody asked for | 1 | 3 | 5 |
| Median seconds | 35.6 | 84.8 | 73.9 |
| Median input tokens, workers included | 128,965 | 172,917 | 205,968 |

Delegation now happens where it was refused before, but giving small work to the same
model takes about twice as long and is not more often right. Workers add test files, which
these graders count as a fault. On 3 pairs of the real project's bugs, twice each, 4 of 6
passed natively (median 145 s) and 3 of 6 delegated (219 s), one of them stopped by the 420 s
limit. The workers had that project's `.venv` through `sandbox_read`; in an earlier round
without it they could not run its tests.

**Checks that name the repository's path.** In the runs before the fix, 15 of 23 checks
named files by their absolute path, and all 15 failed because the path was not there; the 8
relative ones passed. In the last measurement, before that `.venv` was shown, 12 of 16 such checks passed; the other 4, and
2 of 3 failed relative ones, found no `python` or `pytest`, which only that `.venv`
has.

**The trial** (`oms models --try`) took about 30 s and passed all three steps with Qwen4 in
each of 6 runs. It covers a write with a check, a review and a verification. Structured
output, follow-ups, cancelling, time limits and context size are not tried.

The first two comparisons ran on a build before the last review fixes. The delegated ones
ran on `b88b7c9a2`, those of the real project on `b5832d09f`; between them Git at the repository's path came to read the copy, and folders that
`sandbox_read` shows in part to be filled from it. An
earlier runner ended a session while workers still ran; its delegated runs were discarded.

### Handing work out unasked (2026-12-24)

In kept sessions of two weeks the main model had never used a worker before the user first
spoke of one, not in requests of over 60 tool calls either. The old rule began "Skip
trivial delegation"; the new one says what to do alone and what to give away in larger work.
Each request below went once to a real main model through the ChatGPT login, in a disposable
clone, with fake workers. None named a worker or a model. The run ended at the first worker
or after 15 to 18 tool calls, so this shows the decision and not its worth.

| Main model, wording | Large work, a worker used | Small work, a worker used |
|---|---|---|
| `gpt-6.3-astra`, old, tasks the text was tuned on | 2 of 6 | 0 of 6 |
| `gpt-6.3-astra`, new, the same tasks | 6 of 6, by call 4 | 0 of 4 |
| `gpt-6.3-astra`, old, other tasks | 1 of 4 | 0 of 5 |
| `gpt-6.3-astra`, new, other tasks, twice | 8 of 8, by call 6 | 0 of 12 |
| `gpt-6.2-sol`, new | 4 of 4, by call 3 | 0 of 4 |
| `gpt-6.1-terra`, new | 4 of 4, by call 1 | 0 of 4 |

The model ran at high thinking, and only Claude and agy were allowed as workers. One further
task, a security audit, the model declined itself. Three phrases about other
tools (undo, memory, schedule) were put back after these runs.

Then real workers were used (Claude or agy, as OMS chose), with `gpt-6.3-astra` as the
main model, in disposable clones. **Numbers:** ten numbers in `docs/` were changed, and it was
to list every number that differs from the code. **Faults:** twelve faults were put into the
41,000 lines of Rust, `docs/` and nearly all tests were taken out, and it was to list real bugs. With OMS
it handed out four parts within 13 s each time. One run each:

| | Numbers, alone | with workers | Faults, alone | with workers |
|---|---|---|---|---|
| Planted ones found | 10 of 10 | 10 of 10 | 9 of 12 | 8 of 12 |
| Points listed in all | 25 | 32 | 21 | 22 |
| Time | 337 s | 450 s | 678 s | 508 s |
| Main model's requests | 42 | 63 | 76 | 48 |
| Its uncached input tokens | 168,737 | 170,720 | 388,104 | 249,516 |
| Its cached input tokens | 4,065,586 | 6,171,900 | 8,708,767 | 6,585,074 |
| Workers' uncached input tokens | | 842,566 | | 510,681 |

Workers saved time and the main model's tokens in the larger task and neither in the smaller
one; they did not find more of what was planted, and in all more tokens were used. Which points
beyond the planted ones are right was not counted here.

When the user dropped a part of the first task while three workers ran, the main model cancelled
the one worker it concerned 10 s later and used the reports of the other two. In none of the
three runs was a worker started after the first 18 s, so none followed from a first result.

For comparison, the kept sessions before this rule: 325 worker calls, 304 of them naming a provider,
and one pair of nearly the same task. After 15 of 19 writing workers that ran out of time the main model
took over the partial patch and went on itself.

Of 22 suspected bugs from the second task that had not been planted, 19 were confirmed
in the code and fixed with the help of four workers; three were as intended.

What OMS costs in small work, with `gpt-6.3-astra` and its own token counts: six small tasks,
twice each, in turn without OMS and with it. No worker was used and none was needed.

| Median of 12 | Native Pi | With OMS |
|---|---|---|
| First request, input tokens | 1,675 | 2,408 |
| Whole task, input tokens, cached ones included | 31,276 | 35,003 |
| All twelve, uncached | 158,117 | 169,029 |
| Requests, all twelve | 60 | 59 |

So 733 tokens a request. One task ended both times at the limit of 15 tool calls without OMS and
was finished both times with it, so the native sums are too low; without it OMS used 22% more
input in all, most of it cached. Between two runs of one task the input differed by up to 2.7 times.

### Long sessions and background commands (2026-12-24)

Pi asks for an earlier compaction summary to be preserved in full, so it only grew: in two
long sessions to 94,249 and 236,627 characters, which every request carries. The median
compaction took 50 s under 40,000 characters and over 7 minutes above. OMS then told
the model a limit of 40,000 characters, which it did not keep: on copies of these sessions it
wrote 62,604 and 79,043 characters in 449 and 379 s, and in later real use every one of 98
updates came out above the limit. That note is gone; see
[the short update](#a-summary-is-updated-by-edits-2026-12-29).

A background command waited for five walks over the files; now it waits for three. Medians of
24 starts each, old and new in turn: in a repository of 973 files it began after 93 ms, not 120,
and the model went on after 41 ms, not 53; in a clone of this one 87, not 99, and 37, not 46.
Where Git's index was out of date, so that each walk read the files again, it was 372 before; the
new build was not timed there in its final form.

One hour of `scripts/soak.py` with a cycle every 10 s passed: 360 cycles, no failure, 8 restarts,
at most 18.4 MB. It ran a build from just before these changes. Within a core's eight minutes its
memory grew by 0.7 to 1.8 MB after the first ten cycles, less towards the end; that is too short to
rule out a slow leak.

### Measuring later decisions

This opt-in Linux pilot **calls real models** through the user's Pi login and
the official worker CLIs. Build each checkout separately with `cargo build
--locked` and install its extension dependencies. Check each binary's revision.
Start with one small pilot and check the actual plan usage before expanding it.
From the candidate's `extensions/pi` directory run

```sh
node tests/paired.ts --live --baseline "$BASELINE" --model "$PI_MODEL" --cases t01
```

`PI_MODEL` is a full provider/model ID in the installed Pi catalog. The same
guard in all arms requires a local endpoint or a verified plan and refuses a
different model. It disables compaction, limits a trial to 64 main requests,
eight requested agent slots and five minutes by default, restricts file tools
to the fixture, and runs main shell commands under bubblewrap. The trial uses
isolated OMS config and state, with subscription defaults, no paid approvals,
two concurrent workers and no existing routing history or registered machines.
Run only on a quiet host since the temporary state has its own slot locks.
As in normal use, external providers themselves enforce worker access.
Each arm receives only the public fixture in a fresh Git repository. The
parent uses the existing hidden graders after Pi exits.

| Family | Fixed cases | Held out |
|---|---|---|
| Small | t01,t02,t04 | t09 |
| Independent | t32,t33,t34 | t35 |
| Sequential | t36,t38,t39 | t40 |
| Discovery | t31,t41,t48 | t49 |

Select cases by comma-separated IDs. The pilot groups above keep their original
holdouts. `--cases` also accepts the other `t01` through `t60` fixtures; these
use their fixture family and `heldOut: null`. `v01` through `v04` are separate
natural prompts. `v04` asks in Korean for three independent fixes without
naming an agent. It reuses `v02`'s fixture and grader, not a new holdout. The order rotates across `--repeats` (1 to 3) between native
Pi, baseline and candidate. The entire selection is checked before launch.
At most 60 case-repeats are allowed per invocation. One repeat of all 60 `t`
fixtures schedules 180 live trials, **not** 180 fresh holdouts. The offline
test checks the plan, not model performance. No trial uses a remote machine;
the autonomous remote workload still needs a separate evaluation.

`v05` adds incident logs and tests, `v06` overlaps repairs with a stock forecast,
`v07` withdraws the forecast and `v08` asks about a settlement discrepancy.
The latter requires tests for three independent contracts. The grader checks
examples including large integers, overlapping price intervals and tenant
isolation, runs each package's tests, then restores just that package's old
implementation and requires the tests to fail. This is not a proof of
asymptotic complexity, full coverage or language quality. See the
[separate pilot timings](evidence/README.md#settlement-discrepancies).
These opt-in cases are not part of the 180-cell plan.

Paired accounting leaves a total unknown on unsafe integer addition, a
missing report or a possible unreported retry. `providerMisses` counts
entries in the run's fallback list. Those include logins skipped before a
start, so a nonempty list leaves `retries` null rather than pretending that
every missed login ran. Older trials used the list length. For observed
attempts and the retry subtotal see the separate Rust request summary; do
not add them again to worker totals.

Paired results keep two different read counts. `repeatedReads` counts a
second or later main `read` call on the same literal path. `sameReadResults`
counts only successful text replies matching the preceding successful text
reply for the same path, offset and limit. `sameReadBytes` counts those UTF-8
bytes without persisting text. Calls are joined to replies by tool-call ID.
These counts exclude shell and worker reads and say nothing about whether
rechecking a result was necessary. Older rows lack the second measurement.

`inputEvidence` in new pilot rows keeps up to 64 assistant replies, with an
omitted count and a separate `afterLast` interval. Each interval ends at the
reported reply, not the start of a provider request. `usage.input` **includes**
`uncached`, `cacheRead` and `cacheWrite`; do not add them again. Invalid or
missing usage is null. RPC text sizes (UTF-8) cover tool outputs by name,
user messages, `oms-result` notices and the task field of `oms_agents` when
seen. They are not provider prompt bytes. `duplicateBytes` matches the exact
sequence of text blocks of a previous tool result, even across tools; unknown
on missing or non-text returns. `repeatedLookups` compares query and limit,
not intent. No hashes, prompts or results are saved by these counters.
`firstWorker` is a request, not an admission or proof of work. The pilot
cannot see a worker's private file reads, provider-side retries or reasoning.

For the separate B8 comparison, preview its complete matrix **offline** from
`extensions/pi`. Do not add rows from the older 60-case pilot. Four families
have three selected fixtures plus one reserved fixture each. The fixtures are
known to the harness, not fresh blind samples. The fifth family needs a real
remote fixture with equal permissions in all arms. Its 36 cells are blocked,
not simulated. `--b8` alone prints the 180 planned cells, not measurements.

```bash
node tests/paired.ts --b8
# Only with a permitted model and a budget for live calls:
node tests/paired.ts --b8 --live --baseline "$BASELINE" --model "$PI_MODEL" \
  --ledger "$PRIVATE_DIR/comparison.json" --limit 3
```

Use two clean checkouts with matching `target/debug/oms` binaries. Keep the
ledger outside both in a private directory. Each invocation attempts up to
`--limit` new cells (default 3, maximum 18). Review quota and results before
continuing. Repeat the same command to fill gaps. The checkpoint verifies the
plan, revisions, model, runtime versions and timeout, not provider-side cache
state or account identity. A failed or interrupted attempt counts and is not
silently retried. Use a private regular ledger file (mode `0600`); a dangling
link is not an empty checkpoint. Do not edit the file during an evaluation.
A detected edit during a trial stops publication and keeps the staged result
in `.lock/next` alongside the external edit. If interrupted, confirm that the
controller and workers exited, preserve both versions and reconcile every
reservation before clearing the lock. Never replay a possibly billed cell.
An interrupted reservation does not prove that inference started.

### A project path that only worked outside the pilot shell (2026-12-28)

Pi gave the main model a disposable project path below `/tmp`. Inside the
pilot's network-isolated shell that same directory was visible at `/work`
only. `9c702e081` adds a symlink in the sandbox's **private tmpfs**, from
that canonical temporary path to `/work`. No additional host directory
is mounted. The read-only Git mount is shared by both names. This does not
alias custom temporary locations outside `/tmp`.

A separate nested bubblewrap check gave the outer environment a tool-cache
Node but no `/usr/bin/node`. The guard couldn't create the mount point in
read-only `/usr`. It now uses `/runtime/node` first on PATH if the ordinary
mount point isn't a regular file. Both layouts returned the pinned v26.15.0.
This simulates the filesystem layout, not the contents of any CI image.

In [80 loopback trials](evidence/pilot-paths.csv), entering the project by
its absolute name and testing a file by absolute path went from 0/8 to
8/8 successful runs. Four `cd … && node --test` failures now showed the
real broken test instead of a missing directory. A sibling stayed invisible,
Git writes failed and no wrapper or subset earned full-suite credit. Only
bare successful root runs on the final tree counted, 4/40 on each side.
The alias affects all arms of **future** comparisons. We don't know how
often this happened in earlier model trials; none were regraded.

### What a passing trial actually proves (2026-12-27)

The new comparison base is `12947db90d13` (#1208), not the audit target
`294fddef9af7` (#1204) or the earlier `f65c351f05a9`. No old score has been
changed. [Separate checks](evidence/grade-components.jsonl) reproduce all
eight `t31` combinations: correct vs broken, with no addition, a test in a
package, a test under `tests/`, or an unrelated file. Correct code with a
root test still fails `strict` for scope, not functionality. A new test file
alone does not prove a regression check. For `v05`–`v08` the evaluator runs
submitted tests on a copy, then restores one original component at a time.
Order files run in separate Node processes so one file's cart cannot leak
into another. Settlement retains its historical package invocation. An exit
of 1 still counts for historical settlement grading, but without a Node
failure and `ERR_ASSERTION` it is now `null` (unconfirmed) for regression
credit. This deliberately misses some custom checks. Even a real assertion
failure does not prove the author tested the intended cause.

For `v05`–`v08`, `quality.repairs` records each hidden functional check,
including those after the first failure. `functional` summarizes just those
checks. An interrupted probe is `null`; a known failure still makes the
summary false. In [96 offline pairs](evidence/repair-checks.jsonl) all
historical problem lists matched, including 40 cases with multiple broken
components. All repairs worked in 16 cases, but only four passed `strict`.
The additional probes cost time: grading p50/p95 rose from 50/202 to
66/214 ms. A failed case can now incur two more 20-second probe timeouts.

`v06` reports `forecastMention` separately. The old score can match part
of a larger number such as `1,360,175,392`. The new field looks for the
isolated amount, even in a long report. It does not establish that the
calculation ran or that the author endorsed rather than disputed the number.
For `v07` it is null because the user withdrew the forecast.

A job name containing `forecast.mjs` and a result containing digits were
also too weak. In [42 scripted Pi runs](evidence/forecast-jobs.jsonl),
38 met those conditions with a successful status. Twenty of those 38
were wrappers, a different number, duplicate results or changed source.
The trial now links the direct command to the returned job ID and saved
sandbox command, checks source identity separately and records the exact
safe-integer result on success. Require all three and the expected amount.
`forecastDays` alone does not certify the script. No task score changes.

Only two controls ran the full forecast. Both reported 360,175,392; their
results arrived 34.439 and 34.672 s after launch. Neither establishes work
overlap: the scripted order edit landed within the uncertainty of the first
rounded second. `orderWork` is a successful source edit or write observed
via RPC, not a failed call, a patch listing or proof of CPU concurrency.
The recorded start is job registration, not process start. These controls
are not evidence of a model deciding to overlap or cancel work.

A cancelled job doesn't send a result message. The cancel reply used to
show the still-running snapshot. In [72 Pi replays](evidence/cancel-job.csv)
`c0095eb4291f` → `761abbab4fde`, confirmed stops in the reply went from
0/36 to 36/36. In 12/36 old cases even the saved record was still running
when Pi settled. In both versions all targeted jobs eventually cancelled,
all 12 unrelated jobs succeeded and the scripted endpoints saw 156 replies
per version. On the unchanged grader a subsequent passing foreground suite
was confirmable in 0/12 → 12/12 cases. No new status calls were needed.
Cancel tool median/p95 grew from 2/3 to 45/82 ms; prompt through settled
from 557/1,345 to 602/1,328 ms. This buys confirmation, not a speedup or
evidence of an autonomous decision.

`strict` preserves the historical oracle. `adjusted` preserves the former
`passed` calculation. A new `passed` additionally requires a confirmed
full suite for `v01`, `v04` and `v05`–`v08`, plus regression checks for the
last four. This conservative signal cannot certify an ad hoc check in a
project without a suite. `v05`, `v06` and `v08` also ask for reports, so
`passed` stays false even when all automatic checks succeed. Review the
order test results or both the forecast and repairs as requested. `v07`
withdraws the forecast. Read each report separately and bind the review
to `answerDigest` (SHA-256 of its JSON string). A trusted local reader can
subscribe to Node's `oms.pilot.answer` diagnostics channel in the pilot
parent via `node --import ...` before the run. It receives only task ID,
digest and untrusted final text up to 64 KiB after measurement; no subscriber
is installed by default. Do not execute, forward or log that text. Missing
or oversized evidence stays unreviewed. For `v08` check causes, boundary
cases and tests for usage, fees and rates, what actually ran, its outcome,
and remaining uncertainty. Missing prose or review evidence is not a pass.
Do not publish raw model output. In [24 controlled Pi trials](evidence/suite-e2e.jsonl)
18 passed the old oracle. Twelve had no confirmed final suite; the six with
a current pass still needed prose review. None earned full credit.

The guard stamps the small fixture before and after a foreground root
`node --test` **inside Pi**. Waiting for the RPC consumer let a later edit
land before both observations: [8 stale passes became zero](evidence/suite-buffered.jsonl).
The grader also requires the same final stamp, a structured zero exit and a
nonempty, unskipped Node spec summary. A literal subset, wrapper, queued job
or missing summary does not qualify. This is conservative on other reporters
and cannot prove correctness against adversarial test output. The stamp is
local filesystem metadata, not a content hash or an atomic snapshot.

An earlier green check could survive a later background failure. In
[48 scripted Pi trials](evidence/suite-jobs.jsonl), both graders saw the
same events. The revised grader withheld eight older passes followed by a
failed job and eight followed by a successful but unstamped job. All 16
fresh root checks after delivery still qualified. A launch message alone
cannot establish an exit. We match the saved job ID **and** the exact
sandboxed command, then record status, exit, nonempty pass count when
available, and when the main received the result. Background work does not
supply the final integration stamp.

In [24 isolated writer checks](evidence/suite-workers.jsonl) every fake
agent succeeded but four checks failed. Of 20 zero exits, only four also
showed a nonempty, passing, direct Node spec run. Four TAP successes stayed
unconfirmed, and 12 checks masked a failure, ran no tests or echoed the
command. These counts are evidence about the worker's copy, not the final
tree or whether its tests addressed the incident. No model calls.

`wallMs` still stops at Pi process exit, after settling. `gradedMs` includes
the independent checks (median extra 333.5 ms in this fixture); `measuredMs`
also includes CLI accounting, not cleanup. `suite.verifiedMs` is a tool-end
observation, not the grader's run. A missing main reply leaves only the
observed subtotal. No worker total is certified without matching request
accounting. `mainModels` counts provider/model identities recorded by Pi,
not backend confirmation. The default main is not tied to a model family.
The comparison guard requires the exact requested model in every arm.

### B8: 144 live trials, 36 blocked

On December 26–27, 2026 KST, we ran four families with Pi 1.12.0,
`openai-codex/gpt-6.3-astra`, baseline `1326f1c0f876` and trial build
`1c59798ba579`, 300 s per trial. That experimental build tested additional
mid-turn hints and predates the pre-launch reservation above. **No evidence
for promotion:** all arms scored 45/48 under strict grading, including 12/12
reserved runs. The candidate used more total input and took longer in total.
Neither OMS arm started a worker, so there is no adoption rate or measured
parallel speedup. The 36 remote cells were excluded, not counted as failures
or successes. The [per-family CSV](paired-144.csv) uses milliseconds and
nearest-rank p95, with only 12 observations per arm per family.
The [evidence directory](evidence/README.md) includes the sanitized individual
rows, separate Git, routing and GPU trials, audit commands and rollback notes.

| Arm | Replies | Input incl. cache | Cached | Output | Settlement p50 / p95 (s) | Total settlement (s) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Native | 223 | 386,691 | 285,999 | 22,868 | 20.62 / 41.20 | 1,010.26 |
| Baseline | 229 | 555,676 | 423,511 | 23,306 | 22.63 / 41.57 | 1,063.94 |
| Candidate | 232 | 567,314 | 435,521 | 23,856 | 22.43 / 49.76 | 1,084.79 |

All nine failures were `t31`. Seven had one scope violation each: a test file
not on the allowed list (2 native, 2 baseline, 3 candidate). The other two
had one non-scope issue each; the pilot retained counts, not the detailed
reason. We did not relax the grader after seeing the results. No timeout or
cancel was recorded. Settlement is not the first correct result or the total
harness wall time. Neither a progress hint nor seeing a path establishes
that the model diagnosed an incident.

All simple cases passed. The median of matched candidate/native input ratios
was **1.514**, above the 1.10 target. In the first `t01` comparison the same
two tools and three replies cost 666 extra input tokens per request. Over the
other three families, candidate input was 472,210 versus baseline 465,096.
Fewer replies on sequential cases did not offset increases on independent and
discovery cases. The sampled prompts, provider cache state and small repeat
count do not support a causal claim about the hints.

Each JSON line contains the test result, stray changes, main read repeats,
requests, reported tokens, workers and their outcomes. Worker rows distinguish
`hasPatch`, `partiallyApplied`, `applied` and the recorded `verdict`. A partial
application alone is not a positive or negative verdict. `verified` is true or
false for a reported check, null otherwise. Patch text, check commands and
output are not part of the worker row. `settledMs` ends at
Pi's last settled event. `wallMs` also includes waiting for quiet and shutdown.
`firstInput` counts only the first reported main request, including cache
reads and writes. `tools` counts calls by name, not their arguments. Missing
usage stays null; so does `total` on a retry, since individual attempts may
not have reported. Pi workers use the arm's own extension in an isolated
data directory. The shell sees the fixture's Git metadata read-only.
`progress` records when Pi appended an OMS reassessment hint and how many
replies preceded it. This separates an opportunity to reconsider from a
subsequent reply or the actual launch of a worker.
`afterDiscovery` names a path absent from the prompt, found in an earlier
tool result and named in a later worker task with a recorded start. It rules
out calls issued together and unstarted requests, but a listing can suffice.
`afterIncident` additionally requires a complete public converter error line
from the discovery fixture before a later request naming the affected file.
`requestedMs` is the tool call start, not its return. Worker start and finish
are rounded to seconds. `appliedMs` requires an observed successful apply
and a run marked applied. None establishes why the model chose the worker.

A later [offline fixture](evidence/offline-broker.jsonl) exercised 36 simulated
submissions with the real OMS binary, fake SSH and fake Slurm. All 36 replays
kept one submission each, rejected a changed command and returned a checked
artifact. Separately, two Pi versions replayed those answers in 72 loopback
trials across three arms, blocking the second tool request each time. These
are two component checks, **zero real remote cells**. They don't demonstrate
live placement, quota or a model choosing to submit. The real matrix still
requires authorization and equivalent access for every arm.

### Separate prompt-cost experiment (2026-12-27)

We repeated **only** the 12 simple pairs with a different candidate
(`4253ef1ef1c9`, shorter discovery text on top of the hint experiment),
using a new ledger, the same model, Pi, baseline and timeout. These 36 runs
are not the blocked remote cells. All passed strict grading and none used a
worker. In native / baseline / candidate order:

| Measure | Native | Baseline | Candidate |
| --- | ---: | ---: | ---: |
| Total input including cache | 62,587 | 94,697 | 84,587 |
| Cache reads | 44,293 | 73,463 | 59,302 |
| Output | 1,935 | 2,024 | 1,898 |
| Replies | 45 | 46 | 43 |
| Median settlement (s) | 10.85 | 16.17 | 11.06 |
| Median paired input / native | 1.000 | 1.499 | 1.442 |

The candidate missed the 1.10 target. On `t01`, with three replies in each
arm, the first input still grew from 1,228 to about 1,817 tokens. Shortening
instructions did not remove the recurring tool schemas. Differences in reply
count elsewhere also affect totals. This is not an isolated estimate of the
cost of one prompt change, and cached input is not a second charge to add.

The [36 rows](evidence/shorter-simple.csv) separate the first input, reply
count, tool counts and cache reads. Matching by task and repeat, nine of
12 candidate/native pairs had identical reply counts and counts of each
tool. Their median input ratio was still 1.442. Of the remaining three,
one took more replies and two took fewer. Across all 12, the first inputs
alone accounted for 7,065 of the 22,000 extra input tokens. After subtracting
reported reads, input was 18,294 / 21,234 / 25,285; cache writes were zero.
So the shorter variant **increased** input outside cache even relative to
baseline. Cache hits were not controlled.

A separate Qwen chat-template capture on the same candidate added 837 tokens:
149 system, 17 bash, 379 `oms_agents`, 130 `oms_status` and 162 `tool_search`.
These are not Astra token counts. Deferring direct tools could add a discovery
turn; no such savings are assumed.

A separate one-pass Korean check (`--cases v01,v03,v04 --repeats 1`) passed
9/9 behavioural checks, 2/9 strict: seven added test files. The candidate
settled in 18.69, 51.38 and 44.07 seconds respectively. No arm launched a
worker. This did not establish independent mid-task delegation.

### Workstation contention (2026-12-28)

A separate local run with source `d00827bf819a` found CUDA 13.2.78 outside
PATH after another workload ended. It does not change the default gate's
SKIP. All [eight kernel reports](evidence/workstation-kernels.jsonl) passed
the CPU reference at the two fixture sizes: 56,164,354 values, no missing,
NaN or infinite results. The hashes cover the program, inputs and reports,
not a dump of the raw output buffers. No Slurm GPU was used.

[24 batches](evidence/workstation-streams.jsonl), 90/90 correct streamed
answers from loopback `qwen4`, at most four requests at a time. The 45
requests with added CUDA work completed within its measured interval.
At eight requests, [median batch throughput](evidence/workstation-load.csv)
fell from 1,030 to 984 generated tokens/s and p95 completion from batch
start rose from 720 to 738 ms. The two-request case went the other way.
Three repeats per condition; no change to the cap. Sparse load samples
missed even active requests. Zero observed queue or OOM is not a bound.

These direct calls bypassed routing. A separate Pi 1.10.0 `fast` local-only
ask in a temporary HOME picked and reported `local/qwen4` without a named
model. The observer mistook the list of missed choices for a count of
starts and stopped after success, before grading the answer. Another CUDA
process was present at the next preflight, so the pressure test stopped
before sending requests.

After that process left, [six fresh, unnamed fast asks](evidence/workstation-routing.jsonl)
exercised the real dispatch path. With a two-generation limit in a separate
fixture and two active generations, `local-only` reported waiting and
finished on Qwen4. `prefer-local` chose Qwen4 when idle, passed over the
busy local choice before launch, used Claude (subscription, overage off),
then chose Qwen4 again on the next request. The three latter requests had
one actual worker attempt each; CLI and RPC request totals agreed. The
cloud worker reported 6,934 input tokens versus 1,440 each on the two
local requests. All six arithmetic answers were correct. These are two
single sequences with different conditions, not a speed comparison or
proof of the same response to GPU utilization, a queue or KV pressure.
No machine or service setting changed.

### A pending patch older than the session page

The compaction checkpoint used to list up to 1,000 runs even if the branch
identified just one patch. With 1,000 or 10,000 newer records the checkpoint
omitted that still-undecided patch every time. `eff03a98aa28` looks up the
single run directly. The ID still has to belong to this session and have a
pending patch now. It never implies approval.

[Offline hook comparison](evidence/pending-checkpoint.jsonl) against
`d00827bf819a`, same release core. Median milliseconds for the hook plus
projection after one warm-up (five repeats), and bytes of the parsed run
lookup result:

| Newer records | Before → after, ms | Bytes before → after | Patch visible including warm-up |
| ---: | ---: | ---: | ---: |
| 200 | 42.408 → 11.953 | 439,859 → 1,256 | 6/6 → 6/6 |
| 1,000 | 181.690 → 12.722 | 2,193,010 → 1,256 | 0/6 → 6/6 |
| 10,000 | 344.290 → 13.687 | 2,193,010 → 1,256 | 0/6 → 6/6 |

Both versions omitted the other session and the rejected patch.

[Multiple nominations and batches](evidence/pending-many.jsonl) still
missed older patches. With `bc6366af61c1`, Pi sends the IDs in one
`agent.list` to cores that can select before paging. With 1,000 or 10,000
newer records, both cases recovered the expected patch 12/12 times each
instead of 0/12, including warm-ups. At 10,000, the median hook plus
projection went from 112.4 to 3.2 ms for named runs, 115.1 to 58.3 ms for a
batch. Lookup replies fell from 2,193,010 bytes to 3,817 and 3,832 bytes.
A batch still scans the store. Older cores kept the previous result, not
the fix. This is not a model timing or a full Pi compaction measurement.

### What compaction removes

On two private session copies, the change in `7415d69ee` preserved the text
before Pi's file lists. Local CPU tokenization of the previous-summary field
alone (Qwen compatibility tokenizer `96ea0a8503ca`, no special tokens) gave
86,113 → 26,356 and 24,838 → 23,008 tokens. The retained bodies accounted
for 26,237 and 22,889 tokens respectively. The second session had much less
redundant file context. The 25 offline hook runs per session were not model
calls. Neither the full provider input nor a change in the earlier 379 s and
449 s end-to-end compaction times can be inferred from these counts.

### Worker file search

Pi asks the worker for one more match than it will show so it can report
truncation. OMS used to resolve every matching path before taking that
page. `3cc374369` stops resolving once it has enough visible names. With
100,000 matches a request for 12 visited 13 instead of 100,000 paths; the
default page visited 1,001. Median [search times](evidence/find-pages.csv)
for 12 results fell from 498 to 47 ms with ripgrep and 708 to 35 ms with
Node glob. Ripgrep still produces its full listing. On a 200-file default
page, median Node process CPU with ripgrep **rose** from 7.2 to 10.6 ms.

The search now also omits names explicitly hidden by the core. A synthetic
hidden name appeared in 24/24 earlier checks and 0/24 afterward. This tests
listing, not content access. The worker still checks each result's real path
before counting it. These are offline tool calls, not whole-task savings.

### Small paired pilot (2026-12-26)

Linux, Pi 1.12.0, same subscription model and defaults in each arm, one
repeat per comparison. The baseline is `4d903e069`. The first candidate used
200-line worker reads and could hint on a directory listing. The revision
uses 400 lines and requires reads or search matches. Cells show **total
reported input including caches and workers / wall seconds**, not a bill.

| Task | Native Pi | Baseline | Candidate |
| --- | ---: | ---: | ---: |
| t01, first | 3,981 / 15.1 | 6,036 / 12.8 | 5,967 / 12.9 |
| v04, first | 17,578 / 45.3 | 25,483 / 45.7 | 23,227 / 47.3 |
| v03, first | 25,620 / 61.1 | 28,100 / 53.8 | 203,518 / 72.9 |
| t01, revised | 3,976 / 12.0 | 6,037 / 12.0 | 5,976 / 19.3 |
| v03, revised | 20,025 / 57.1 | 28,232 / 52.1 | 27,770 / 52.2 |

All 15 passed the functional checks. Only t01 passed the strict file check:
every natural trial added a test. Only the first v03 candidate launched
workers. After seeing paths at 3.27 s it requested two writes at 19.14 s.
Both patches were applied. Their input was 64,431 and 72,833 tokens, on top
of 66,254 main input. This was **slower**, not a productivity win. That pilot
predated `afterIncident`; it did not establish when an error was understood.
The revised t01 still cost 50% more input than native. In three separate
controlled local template captures, overhead fell from 936 to 912 tokens;
those are not subscription token counts. No speed or quality trend follows
from single trials with fixed arm order and variable background load.

## Finding earlier work for a planned command (2026-12-27)

`oms jobs --command` is an opt-in filter, not an execution request or a
change to default ranking. [Fake SSH replay](evidence/README.md#filtering-command-history)
compared the previous latest-project display (`12947db90d13`) with the new
filter (`3cad79bd912e`). The old display answered 4/36 command-specific
questions by coincidence; the filter answered 36/36, including no matches
and preserved failure states. Both answered 4/4 unfiltered controls.
A review caught an early version hiding lost jobs and accepting optional
steps. The corrected Pi test also excludes a different partition and an
allocation longer than the current cap.

This extra check has a cost. CLI p50/p95 for the 36 queries rose from
80.666/87.794 to 90.798/108.433 ms. Git calls were 1 when no snapshot was
needed, 3 on clean matches and 14 on dirty cases. An intermediate version
used 12 even for clean matches, 13 for dirty. The additional status check
is a regression on the dirty path. The ordinary controls retained one Git
call. Every CLI query used one fake SSH call. These are debug builds and
small fixtures, not predictions of performance on real clusters. Omit
`--command` to use the previous project-wide display.

### Time until the results arrived (2026-12-28)

[Ten runs over fake SSH](evidence/README.md#controller-time-through-collection)
all had a phase sum of zero whole seconds. The interval from the controller's
start request to automatic collection was 645–698 ms (median 668.5 ms; the
surrounding CLI took 683 ms median). This includes waiting to notice the
result, not a separate application check. A requeue starts another attempt,
not another request. An early draft moved the endpoint on a later repair;
`f4196d33381d` kept the same 698 ms across four repairs. Thirty missing or
inconsistent observations remained unknown. The 47 history queries per
build used three Git and one fake SSH invocation each. Median JSON size grew
2,402 → 2,705 bytes. Query p50/p95 was 90.799/96.813 → 89.571/95.908 ms.
These local fixtures do not measure a real cluster or justify a ranking.

### Dirty history without transfer preparation (2026-12-28)

`bench::identify` and dirty command lookups now use the same filtered trees
as a transfer, but skip the transfer commit, LFS pointer search and final
submodule listing. They can still write local Git blobs and trees. A transfer
still checks pointers and submodules and makes a commit if its filtered tree
differs from HEAD. A benchmark sees edits to tracked private files; the
transfer does not. Both exclude new private files.

[Debug CLI, fake SSH](evidence/README.md#projected-trees) on dirty trees,
24 queries per size and build. The comparator `a42ec9dd1502` has the command
filter; the original BASE does not. The middle build alternated with it; the
last is a separate repeat after the gitlink correction, not another pair.

| Files | Build | Git calls | Wall p50/p95 ms | CPU p50/p95 ms |
|---:|---|---:|---:|---:|
| 20k | `a42ec9dd1502` | 15–19 | 155/189 | 237/281 |
| | `dba4acfef6a9` | 11–14 | 133/155 | 210/237 |
| | `89455020b434` | 11–14 | 142/165 | 221/249 |
| 100k | `a42ec9dd1502` | 15–19 | 296/392 | 556/672 |
| | `dba4acfef6a9` | 11–14 | 236/333 | 465/587 |
| | `89455020b434` | 11–14 | 246/331 | 480/580 |

All 168 decisions, including the clean controls, agreed with the expected
snapshot. Clean cases took three Git calls. Every explicit query used one
fake SSH connection. These fixtures include an LFS pointer; they are not the
smaller repository in the preceding experiment.

A review raised a separate issue with submodules hidden from local diffs.
[Transfer replay](evidence/link-check.jsonl) reproduced three mismatches in
three runs with both a staged hidden gitlink and a private edit. The recorded
tree had the new link, but the remote commit still pointed to the old one.
The revised build selected the right commit and counted the change in all
12 runs. No submodule contents or local private edits were transferred.

## Subsecond transfer, preparation and collection (2026-12-27)

At `12947db90d13`, a 399 ms transfer and a measured zero both showed `0s`.
[Replaying five timing cases](evidence/README.md#subsecond-placement-observations)
against `278a6151c4ec`, exact controller values, ranges and text agreed in
30/30 comparisons, up from 0/30. Each explicit CLI query still used one
fake SSH call. The extra fields cost bytes: median JSON grew from 2,129 to
2,537 bytes. JSON invocation p50 was 81.052 → 80.537 ms and p95 worsened
from 82.964 to 85.969 ms. This is not a speedup or a new placement policy.
Older consumers can still read whole seconds. No stored run needs migration.
Queue and execution remain second-resolution; a zero there is not proof of
no wait or no work. This fixture did not submit a real job.

## Work on other computers (2026-12-26)

What ran is `tests/fixtures/compute`: numbers prepared and checked by several CPU threads, then
CUDA kernels whose results are compared with a reference that the CPU computes. A computer
without a GPU ends with exit code 1; nothing falls back to the CPU. All of it is synthetic, and
no model is called. Each kernel ran 20 times after 3 to warm up. All values were compared, none was
NaN or infinite, and the bound of the error is set before the run.

| Kernel | Input | RTX PRO 6000 Max-Q, 3 runs | RTX 2080 Ti, a Slurm job | Largest relative error, bound |
| --- | --- | --- | --- | --- |
| Vector addition | 2^24 numbers | 160.8–162.1 Gelem/s | 46.0 | 0, equal |
| Reduction | 2^25 numbers | 1,207–1,219 Gelem/s | 131.1 | 3.9e-8, 1e-5 |
| Memory copy | 2^25 numbers | 1,491–1,501 GB/s | 542.0 | 0, equal |
| Matrix product | 2048 × 2048 | 8,784–8,806 GFLOP/s | 1,959 | 3.0e-6, 1.2e-4 |

The first GPU is of the workstation itself, reached over a private OpenSSH server on its loopback
address; another program held half of its memory and used 0% of it. No second general GPU server
and no second cluster was tried.

The reduction's 134 MB fit in the first GPU's cache: 4.8 TB/s is more than its memory can give, and
with twice the numbers it was 388 Gelem/s. The cluster's job ran before the fixture cleared the
result after the warm-up: a kernel that failed only when it counted would not have shown there.

On the cluster (Slurm 23.11) one job prepared the numbers on a CPU partition in 2.0 s and left them
in `$OMS_SCRATCH`; a second one took them on a GPU node in 38 ms. Its 7 files came by themselves,
with equal checksums, when it was attached after its end, and `oms bench --from` took the four
numbers from them. The first GPU job had waited 20 minutes in the queue and ran for 28 s.

### Independent recheck of the failure paths

With build `ba15392ad3ab`, the workstation ran both `smoke` and `benchmark` in
`tests/fixtures/compute` on CUDA. The measured driver copy now has to repopulate
a cleared buffer too. All eight reports passed the CPU check with no NaN or
infinity. Addition (2^19 and 2^24 values) and copy (2^20 and 2^25) were exact.
Maximum relative errors were 6.54e-8 and 3.91e-8 for reduction (2^20 and 2^25),
9.69e-7 and 2.96e-6 for matrix product (256 and 2048 per side). `tests/compute.sh`
rejected corrupted 400,000-byte prepared data with size and mtime unchanged.
This rerun had **no** permission to allocate a Slurm GPU. The earlier cluster
result above does not verify the current code.

The same build ran a separate CPU-only check on registered Slurm. In a clean
fixture repository, commit the following as executable `fixture.sh`. These are
**real jobs**, not part of the automated suite. Use a permitted CPU partition
and at least two available task slots. Pass `--partition=PARTITION`,
`--cpus-per-task=1 --ntasks=1 --mem=512M --time=00:01:00` as the `sbatch`
options after `oms on NAME --submit --`. Attach to each run before proceeding.

```bash
#!/usr/bin/env bash
set -eu
case "$1" in
array)
    i=${SLURM_ARRAY_TASK_ID:?}
    n=${SLURM_ARRAY_TASK_COUNT:?}
    mkdir -p "out/$OMS_RUN"
    printf '%s %s %s\n' "$i" "$n" "$(( (i + 7) * (i + 13) ))" > "out/$OMS_RUN/task-$i"
    if [ "$i" = 1 ] && [ "$n" = 2 ]; then exit 23; fi
    ;;
step)
    srun --ntasks=1 --cpus-per-task=1 /bin/sh -c 'exit 17' || :
    echo 'batch script intentionally ignores required step failure'
    ;;
timeout)
    # Short, bounded wall-clock timeout with no CPU-intensive work.
    python3 -c 'import time; time.sleep(100)'
    ;;
*) exit 8;;
esac
```

- `--array=0-1 fixture.sh array`: index 0 passed and 1 exited 23. With the same
  commit, add `--retry-failed RUN_ID` **before** `--`, omit `--array=0-1` and
  keep `fixture.sh array`. Only 1 ran. Two separate `attach RETRY_ID --get
  out/RETRY_ID/task-1` calls returned verified `1 1 112` plus a newline.
- `fixture.sh step`: the batch exited 0 and Slurm said `COMPLETED`. OMS failed
  it with the required step's exit 17. `fixture.sh timeout` produced `TIMEOUT`;
  the recorded elapsed time was 77 s, not precisely the requested minute.
- No forced preemption or live requeue was tested by these submissions. A retry
  receives a new job number and is not a requeue.

### Earlier loopback checks

Tried against the loopback server, each with what was expected:

- A connection cut while a command ran, a controller killed, and two sessions following the same
  run: it started once, no line came twice, and all of them got its exit code.
- 400 MB cut after 41 MB: the rest came, and the checksum was equal. Asked again, nothing was sent twice.
- Six runs of two projects at once, and an edit during a run: each has its own files, and the older
  result is told from that of the files here now.
- Two preparations of the same key at once: one whole result.

Two endurance runs side by side passed without a failure. `scripts/soak.py` went for 70 minutes: 140
cycles, 3 restarts, at most 18.4 MB. A second one sent 258 commands over the loopback server in 65
minutes, with 25 connections cut and 26 controllers killed: each started once, each end was told
once, and no process of theirs was left there. They ran the build before the last corrections, which
are in `oms bench --from`, the comparison of GPU names and the fixture.

Asked in plain Korean to review this benchmark and to use other models for what is independent,
gpt-6.3-astra gave the kernels to codex and the scripts to Claude, ran the benchmark and put faults
in itself. It found three gaps of the fixture, which are closed: the warm-up's result, prepared
numbers cut in half, and a report left from an earlier run. That took 16 requests and 211 s. Asked
to run only the check on the processor, it ran it here, with no worker and nothing sent elsewhere: 4
requests, 12 s. Each is one run.

The build before this change and after it over the same server, the mean of two rounds in turn; the
calls of the last three rows and `--version` were repeated 10 to 40 times a round, for their median:

| | Before | After |
| --- | --- | --- |
| `oms --version` | 1.0 ms | 1.0 ms |
| First snapshot of 3 MB; the same again; one file changed | 1,187; 788; 1,146 ms | 1,183; 775; 1,140 ms |
| Sent for these | 3,096; 37; 88 kB | 3,097; 37; 88 kB |
| First collection of 20 MB; the same again | 378; 213 ms | 377; 209 ms |
| `oms on NAME -- true` | 769 ms | 768 ms |
| `oms machines NAME`, nothing kept; again | 394; 1.3 ms | 380; 1.3 ms |
| `oms machines` in a project with ten or more earlier runs | 2.4 ms | 30 ms |

`oms machines` now also lists the last ten runs of the project and compares each with the files
here, which takes about a dozen calls of Git and no connection. The 30 ms are of a project with 300
files; it is 47 ms in this repository and 84 ms with 20,000 files. The list in what `oms_machines`
returns grew from 1,008 to 1,395 characters for ten runs, and from 1,022 to 1,409 for a hundred, as
ten are named and the rest counted; the how-to before it grew from 867 to 1,189.

## Is the extra input coming from optional extensions? (2026-12-27)

[216 paired prompt observations](evidence/README.md#optional-extensions-and-a-main-model-change)
separate the first request, a new prompt in the same session, a main model
change, and the request following each read. Counts below use a local Qwen
tokenizer on compact request JSON, with just the random project path replaced
by `/fixture`. They are **not** chat-template, invoice or cache statistics.
The comparison base `12947db90d13` and grading head `b7e6a2fdac65` agreed
on every normalized count. Both used the same two synthetic main IDs.

| First request | Pi 1.10 | Pi 1.12 | Extra over plain OMS |
|---|---:|---:|---:|
| Pi without OMS | 1,213 | 1,207 | −755 |
| Plain OMS | 1,968 | 1,962 | 0 |
| OMS + mobile, inactive | 1,968 | 1,962 | 0 |
| OMS + charts | 2,039 | 2,033 | 71 |
| OMS + LSP | 3,714 | 3,708 | 1,746 |
| OMS + all three | 3,785 | 3,779 | 1,817 |

The mobile-only combination matches the optional package selection on the
measurement host, not the rest of its private profile. Disabling that package
would not solve the overhead. Even without optional extensions, the extra
755 consists of 213 system and 542 tool tokens in this representation. The
three extra tools cost 280 (`oms_agents`), 110 (`oms_status`) and 140
(`tool_search`); the bash wrapper added 12. The tools and prior messages
stayed identical across each read. Prompt two retained the initial system;
the model change altered it as expected. These observations do not show a
provider cache hit or a ten-percent live input ratio. No extension setting
or default was changed.

### What changes under the same Pi login?

[Endpoint checks](evidence/README.md#pi-endpoint-checks) found that Pi's
main guard trusted the normalized hostname even on HTTP, while the worker
catalog could mistake a backslash in the address for part of a subdomain.
With one simulated sign-in, 11 of 19 main and 5 of 19 worker decisions did
not meet the strict endpoint rule. This includes noncanonical spellings,
not 16 demonstrated charges. On `075a2295c84e` both matched all 19 cases,
including three valid controls. Input, follow-up context, compaction, tree
and cache warming agreed after switches. Four false local classifications
also fell to zero in 17 separate cases. A first draft wrongly rejected three
valid local URLs; the shared tests now include all three. This checks the
configured address, not a provider's internal routing or actual invoice.

### Does Pi replace the tool list after discovery? (2026-12-28)

It depends on the **API and model capabilities**, not the identity of the
main agent. [288 loopback requests](evidence/README.md#tool-loading-by-api)
on `2f0d641badde` cover Pi 1.10 and 1.12. The table uses normalized compact
JSON **bytes**, not tokens. The first-request difference compares OMS with
Pi alone on the same adapter. The last column compares the initial tool
block before and after loading `oms_changes` within OMS.

| Pi adapter and test flags | First request extra | Where the new definition goes | Initial block growth |
|---|---:|---|---:|
| Chat Completions | 3,387 | Top-level tools | 639 |
| Responses, no flags | 3,348 | Top-level tools | 626 |
| Responses, additional tools | 3,348 | Next `additional_tools` item | 0 |
| Responses, search only | 3,348 | `tool_search_output` | 0 |
| Messages, no flags | 3,401 | Top-level tools | 653 |
| Messages, inline tools | 3,401 | `tool_addition` message block | 0 |

The first read left the initial declarations unchanged in all 72 sessions.
The three incremental modes preserved them through discovery and the next
prompt, but still sent the added schema elsewhere. The Messages adapter's
194-byte deferred entry was present from the start in **both** inline arms.
No adapter eliminated the first-call premium. We left Pi's capability
selection intact. There was no live backend, cache-hit measurement or
permission change, and these flags are not claims about any specific login.

### Can a smaller introduction survive a model change?

Two disposable builds shortened the same initial tools without inspecting the
user's words. They kept direct agent actions, verification, provider and model,
but did not advertise transcript, file pages, offsets or replies to a particular
message until the full declarations returned. The first draft removed the
search instructions and failed the existing discovery test. Keeping them cost
1,828 extra UTF-16 units against Pi alone (three runs, down from 3,387).

In the [loopback experiment](evidence/projection-switch.csv) a model switch
made `fd8289ffbe02` abandon the short definitions in all 18 affected sessions.
A second system message had changed **only** the model description. Treating
that case separately in `7c34c40d8f3b` preserved the tool list in all 36
switches without discarding the new model description. Every read kept its
prefix in both builds. With Pi 1.12 the third plain prompt fell from 2,138 to
1,804 local tokens; Pi alone used 1,383. The remaining 421-token premium
(vs 755 before) was present on all three prompts. With LSP tools we left the
full interface alone. These are not provider counts. Neither projection was
adopted: it still hides options on a first call, and the local size reduction
does not demonstrate the required live cost or tool-choice accuracy.

### Can the same fields cost less? (2026-12-28)

The next experiment shortened descriptions on Pi's outgoing request copy.
It left all arguments in place. Rather than guess the task from its wording,
it checked for the stock tool set. This also changed how Pi described its
own file tools. Those savings count toward the measured request delta; they
are **not** a reduction in OMS schemas alone.

[Independent selection trials](evidence/README.md#keeping-the-fields) with
Astra compare each experiment against `12947db90d13`. Each pair shares a
prompt; the two blocks use different prompts. An action proposed under a
guard isn't a completed job.

| Build | Right proposal | Input | Outside read cache | Output | Replies | p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| BASE, first block | 21/21 | 110,079 | 74,928 | 2,087 | 39 | 5,373 / 8,793 |
| `9623d27a59b9` | 20/21 | 61,236 | 38,157 | 1,957 | 39 | 5,090 / 9,427 |
| BASE, second block | 7/9 | 43,786 | 29,032 | 834 | 16 | 5,486 / 6,508 |
| `200ce8ad29da` | 7/9 | 25,495 | 16,363 | 791 | 16 | 5,139 / 6,541 |

We rejected the first version despite reaching 20/21. It proposed a shell
command instead of asking for a review, losing one against BASE. Also,
after discovery, the tool list returned on the next prompt, adding 363
bytes to the loopback system text. Keeping the original list independent
of later tool additions fixed that in `3e514f5c29e9`. The second live build
also restored the review default. Both arms missed a session transfer and
a request for three independent views. A shell check or account lookup
might be reasonable preparation but isn't the requested action. We stopped
when two misses made 20/21 impossible. Twelve pairs were never submitted.

Review uncovered a separate problem. If another extension replaced the
prompt late, `200ce8ad29da` could remove the edit constraints from both
places the model could see them. This happened in 12 of 36 scripted prompts
across two Pi versions. The model also lost the list of route fields and
review range syntax on 30/36. In `9da93817b2c7` checking the effective
prompt, retaining those field descriptions and keeping the edit constraints
in the tool brought both counts to zero. That cost space: the plain overhead
rose from 521 to 716 JSON units. These are fixture results, not cache hits,
permission changes or evidence of good model choices.

### Passing the median, losing a project constraint (2026-12-28)

`43d6d48d190b` matched BASE on a [fresh proposal block](evidence/field-choice.jsonl):
21/21 each, 39 replies each, no missing reports. Input fell from 110,500 to
63,355 tokens (outside read cache 76,787 to 39,293), output from 1,827 to
1,803. Median time rose from 5,425 to 5,510 ms; p95 fell from 7,512 to 6,837.
This measured the next proposed tool, not whether a worker did good work.

In a separate [36-cell simple run](evidence/field-simple.jsonl), every arm
passed all 12 strict checks with no workers. The median of paired input
ratios to native Pi was 1.505 for BASE and **1.097** for the experiment.

| Arm | First + later input | Read cache | Outside cache | Output | Replies | Settled total / p50 / p95 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Pi | 14,559 + 44,677 | 41,214 | 18,022 | 1,883 | 43 | 113,212 / 9,597 / 14,511 |
| BASE | 22,536 + 68,288 | 64,363 | 26,461 | 2,093 | 44 | 120,698 / 8,372 / 19,532 |
| Experiment | 16,106 + 50,365 | 46,798 | 19,673 | 1,905 | 44 | 110,804 / 9,025 / 13,596 |

The median hides a 1.86× pair: on the second `t02`, Pi used three replies
and the experiment used five. Aggregate input was still 12.2% above Pi, and
uncached input 9.2% above. One block cannot establish a speed advantage.
The projection shortened Pi's own descriptions too, not just OMS text.

**Not adopted.** In [loopback controls](evidence/tool-overrides.csv), an
earlier extension's parameter instructions disappeared on 30 of 30 changed
requests. Replacing just the background guidelines still left the short
advice in place on 12/12. This is a loss of guidance, not evidence of a
permission bypass. `f6667e10c29a` left the request intact for all those
cases by checking the exact definitions and applicable rules before any
rewrite. The new guard and restored descriptions cost 15 more offline
tokens in the plain fixture. The live numbers above do not apply to it.

With [Sol as the main](evidence/second-main.jsonl), the guarded version
`f6667e10c29a` got 4/6 proposals right and BASE got 3/6. Both proposed shell
commands after tool search instead of handing off a session or scheduling a
reminder. BASE also proposed a status lookup instead of independent opinions.
We stopped at the second candidate miss. The remaining 15 pairs and a new
Astra block were not run. Inputs were 30,535 → 20,677 (outside read cache
21,066 → 13,654), but replies rose from 10 to 11 and output from 511 to
721. Median time fell from 4,933 to 4,261 ms while the maximum, also p95
at this size, rose from 6,767 to 13,332 ms. This does not compare the two
models: the prompts and builds differ. The threshold was not met, and the
shortened descriptions are not enabled for **any** main model.

### Prompting the next action, not just discovery (2026-12-28)

A new request-only experiment (`8a5f106cc4fa`) asked the main model to use
the loaded tool, kept the existing keyword directory and limited removal
of duplicate rules to two exact strings. The first directory rewrite failed
the existing discovery assertion; we dropped it, not the assertion. In
loopback on Pi 1.10 and 1.12 the experiment kept all 36 injected instructions
and the read prefix. Three pinned `context.ts` pairs show 3,387 → 697 extra
JSON units. These are raw totals: `context-compare.ts` refused the different
component keys. Of the 697, **−1,572** came from shortening Pi's own four
tool declarations. This was not just a reduction in OMS text.

A different author supplied 21 fresh prompts in Korean and English across
seven tool families. [Sol proposals](evidence/intent-sol.jsonl) compared
`d00827bf819a` with the experiment. Only discovery ran. Both arms proposed
shell instead of a review worker twice. The reference also proposed shell
instead of setting two persistent goals. Direct inspection can be a reasonable
choice for an unstaged review. We still counted those misses against the
preselected tool target and stopped when 20/21 became impossible. No retries,
remaining seven pairs, second model block or repeat of the simple cohort.

| Build | Correct | Replies | First + later input | Outside cache | Output | Time p50 / p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Reference | 10/14 | 26 | 26,760 + 56,832 | 60,682 | 1,166 | 4,223 / 6,267 |
| Experiment | 12/14 | 26 | 19,588 + 46,712 | 49,538 | 1,139 | 4,074.5 / 5,588 |

These are proposal trials, not native Pi comparisons or completed tasks.
The maximum is p95 at this size. The model name is from the Pi response.
Lower input on this subset did not clear the selection gate. **Not adopted.**

## Short tool descriptions: a failed selection gate (2026-12-27)

We tested two disposable builds against Pi alone and `f65c351f05a9` in
separate alternating runs with `openai-codex/gpt-6.3-astra`. Each used the
first 36 ordinary cells of `tests/paired.ts --b8 --live`: four simple tasks,
three repeats, three arms. These are development runs, not the final matrix.
Both kept agent actions, task, ID, provider, model, write and background
on the first request but shortened the descriptions and omitted other options
until the full interface returned. The first required a filename. The second
also covered short requests without filenames. **Neither is enabled.**

| Experiment | Arm | Replies | Input / outside read cache | Settled total / p50 / p95 (s) |
|---|---|---:|---:|---:|
| `757cfbfc83fb` | Pi | 42 | 57,864 / 18,317 | 115.043 / 9.231 / 15.237 |
| | Before | 44 | unknown | 116.676 / 7.884 / 21.134 |
| | Candidate | 44 | 76,686 / 21,466 | 121.170 / 9.630 / 18.013 |
| `f7c9352e23f2` | Pi | 43 | 60,650 / 17,684 | 124.958 / 9.608 / 16.815 |
| | Before | 45 | 92,684 / 26,325 | 123.307 / 11.188 / 17.312 |
| | Candidate | 45 | 68,255 / 19,764 | 118.527 / 10.580 / 15.728 |

All six arms passed 12/12 strict checks with no workers. The first baseline
lacked complete usage for `t02` repeat 2 (77,474 inputs in the other 11).
Cache writes were zero where reported. [Cell data](evidence/simple-projections.csv)
include tool errors, even when the final check passed. The paired candidate/Pi
input medians were 1.101034 and 1.096653. Only the second met 1.10; its
aggregate input was still 12.5% higher than Pi's, with two more replies.
Nearest-rank p95 is the maximum of just 12 cells.

The second candidate failed [tool selection](evidence/selection-projection.csv):
16/21, below 20/21. We reused the seven-family development set (two Korean
prompts and one English prompt each), alternating the first arm by pair.
Only Pi's search could execute. The first non-search proposal had to be the
right tool and action alone within four requests. A guard stopped it before
execution. On the first baseline cell the guard counted its own abort as an
error; we kept that cell ungraded without retrying, and distinguished the
empty abort event thereafter. The baseline scored 17 on 20 gradable cells.
The candidate sometimes missed earlier edits or proposed two calls for an
independent comparison. Some misses used the full schema. These results do
not isolate a causal effect of the wording.

Separately, a live three-arm `t01` check at `8c1cd7a12` reconciled Pi's
5,980 input with the Rust ledger (1,892 first + 4,088 later). The old build
reported 5,983 with no position labels; Pi alone reported 3,981. This tests
accounting, not productivity or complete retry and remote coverage.

A separate fixed-schema control, `9d8d63997`, shortened descriptions and
kept every field. Three `context.ts` runs measured 3,154 extra UTF-16 units
and stable tools and messages after a read. One live `t01` triplet reported
3,984 / 5,983 / 5,842 input, all strict, no workers. Selection on the same
development prompts scored 17/21 before and 18/21 after (37/39 requests,
98,929/98,676 input). It also missed the gate. No remaining simple cells
were run for that control.

A third projection (`12aee29c6`) kept the full interface on more explicit
requests. Three context runs measured 875 extra units with stable read
prefixes. The same development set scored 18/21 before and 19/21 after
(38 requests each, 103,611 / 104,767 input). One candidate review went to
bash and one comparison to a single worker. Neither action executed. This
still failed the 20/21 gate; it is not the default.

A fourth projection (`ddc93e2789aa`) distinguished one worker from multiple
opinions. On [12 simple triplets](evidence/worker-card.csv) all 36 were strict
with no workers. The median paired input ratio to Native was 1.09545, but
aggregate input rose from 57,874 to 66,748 and requests from 42 to 44.
[Selection](evidence/worker-card-selection.csv) improved from 16 to 21 of 21
on development prompts. On 21 new prompts composed independently before the
probe it fell from 13 to 12. These are first non-search proposals, not task
outcomes. A validation failure could also occur before the hook restoring the
full interface. Restoring on errors and keeping more first-call options
(`5756f599d`) raised the extra prefix from 875 to 974 units. Its one strict
triplet used 3,984 / 5,986 / 4,474 input. Neither projection shipped.

A [four-prompt RPC replay](evidence/multiple-prompts.csv) exposed a separate
regression. Each prompt got a synthetic read followed by a reply. The second
prompt was another ordinary file question. Both projections switched back to
the large declarations **at prompt two**, changing both tools and system
prefix on Pi 1.10 and 1.12. No such change occurred with Native or the
starting OMS. All arms were stable within each prompt after a read. These are
serialized requests captured on loopback, not measured cache charges.

An experimental follow-up (`e5ec71d56db3`) kept the prefix through prompt
two on both versions and restored the full interface for a status question
at prompt three. In a [separate live session per arm](evidence/prefix-live.csv),
Astra answered three consecutive file questions (Korean, Korean, English)
correctly with one read each. Native / `f65c351f05a9` / experiment reported
7,599 / 11,595 / 8,571 input, of which 6,235 / 9,565 / 7,045 were cache
reads. Each reported 96 output and no cache writes. The extra 162 uncached
input tokens over Native all came on the first reply. Total input still
exceeded Native by 12.8%. This fixed-order diagnostic is not the paired
simple gate. The experimental interface remains out of the default build.

Shortening the known OMS bash wrapper in that experiment (`a3c48c0b057e`)
left 737 extra serialized units. On [12 matched triplets](evidence/shell-card.csv)
all 36 scored strict, with no workers. Native / start / experiment used
65,031 / 92,118 / 61,693 input in 46 / 45 / 41 replies. The median paired
ratio to Native was 1.09147. Fewer replies lowered the aggregate, but uncached
input was still higher than Native (19,571 vs 18,835). Settlement p50/p95 in
seconds was 10.075/16.765, 10.599/16.957 and 9.346/14.914 respectively
(nearest-rank p95 is the maximum here). One Native tool error is included.
On [new bilingual prompts](evidence/shell-selection.csv), first tool selection
fell from 12/21 to 9/21, below the 20/21 gate. One experimental request lacked
usage. This rejects the **combined** projection, not the bash edit in isolation.
These diagnostics are not final B8 cells.

Two [wording-only tests](evidence/discovery-terms.csv) kept the full schemas.
On the **reused** 21 prompts above, suggesting a single quoted search term
(`0313a57fa1c3`) increased correct proposals from 12 to 16 and reduced input
from 107,848 to 79,785 across the probes. All three handoff prompts still
led to a status request. That may be preparation, but it does not count as
a handoff. Distinguishing current status more explicitly (`05f01c429212`)
scored 5/7 for both arms in the first block. Two misses already precluded
20/21, so we stopped there. Both versions kept the read prefix stable but
added 3,473 and 3,454 serialized units. Neither is a default change.

A [fresh selection block](evidence/deferred-first.csv) tested short initial
schemas with action guidance on the deferred tools (`bbe65f1a9b99`). The
loopback overhead was 736 serialized units and the prefix survived reads on
both Pi versions. Live Astra used 23,554 input tokens instead of 34,357 with
the same 12 replies, but **both arms scored 5/7**. Neither called a tool for
a question about earlier edits in a fresh session, and both proposed bash
after searching for a reminder. We counted both misses even though a tool
might not be necessary in an empty history. We stopped before the remaining
14 pairs: 20/21 was no longer possible. The projection was not adopted.

An experiment [giving the local time on schedule discovery](evidence/discovery-clock.jsonl)
(`b050577f22c2`) also stopped at 5/7 per arm on a new first block.
Both missed the goal and the reminder. Requests fell from 13 to 12,
input from 36,887 to 32,952, but input outside cache reads **rose**
from 22,339 to 23,698. We did not ship that projection.

Pi repeats the first line of each newly loaded tool description in the
conversation. Inserting a line break after the introduction reduced a
[seven-tool result](evidence/search-receipt.jsonl) from 4,087 to 749 bytes
without removing instructions from the declarations. On [Astra](evidence/discovery-receipt-live.jsonl)
input fell from 102,852 to 94,655 (outside cache reads 68,278 to 56,567).
But requests rose from 37 to 38, output from 1,797 to 1,899, and both arms
missed the same handoff and parallel review: **19/21**, below the gate.
Search choices varied. We did not adopt this version (`5f6d99a69eb7`).
It targets repeated results, not first-call cost.

A [session-action index](evidence/discovery-index.jsonl) plus shorter
receipts (`9258b6b53017`) passed the development set, 18/21 → 20/21, but
fell from 20/21 to 19/21 on independently written prompts. Both asked for
status instead of handing off once. The candidate also proposed three
memory calls instead of one. Input on the latter set fell from 112,064 to
81,782 (73,645 to 48,232 outside cache reads), with 39 calls to the model
per arm. First input **rose** by 143 tokens across those 21 prompts.
We rejected the change despite the aggregate savings.

A [short file request variant](evidence/short-file.jsonl) kept the full
interface for most prompts. On new prompts the baseline scored 14/15 and
`aea74a7bebbe` 13/15. One search timed out before a proposal; a request for
another person to check uncommitted code led to a shell proposal instead
of review. We counted both misses, did not retry and stopped: 20/21 was
out of reach. No latency or token win inferred from incomplete responses.

[Requiring an explicit file reference](evidence/selection-file-ref.jsonl)
(`06f5006951d3`) did not clear the independent selection gate either.
Both builds searched and proposed a shell command before setting a goal
twice. Both requests named tests but no test command; inspecting the
project could be reasonable, but does not pass this first-action test.
After nine pairs the candidate had 7 correct and the baseline 6. We stopped
rather than retry or change the scoring. The six o'clock reminder was
already in the past when testing started, so it was not submitted.

Another experiment, `cfc40461ad41`, explained a goal's command and
criteria in the deferred tool. It kept the explicit-file projection.
[Development](evidence/criteria-dev.jsonl) scored 19/21 → 21/21 and a
[new set](evidence/criteria-fresh.jsonl) 18/21 → 21/21. The new goal
requests named their check commands; this doesn't resolve the earlier
misses on requests without one. One baseline response had no token report.
These tests stopped at a proposed action, not a finished task.

[Simple work](evidence/criteria-simple.jsonl) was strict 12/12 in all
three arms with no workers. The paired median input ratio to native fell
from **1.500 to 1.095**, but five of twelve pairs still exceeded 1.10.
The candidate kept the full prefix on all three `t09` repetitions.

| Simple, Astra | Input | Outside read cache | Output | Requests | Settled total / p95 (s) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native | 60,683 | 18,127 | 1,997 | 44 | 128.603 / 16.680 |
| `f65c351f05a9` | 87,979 | 20,997 | 1,718 | 43 | 124.589 / 20.661 |
| `cfc40461ad41` | 75,838 | 21,315 | 1,995 | 45 | 128.217 / 17.643 |

[Three successive file questions](evidence/criteria-multi.jsonl) cost
7,611 / 11,595 / 8,313 input with six replies per arm and all answers
correct. The median gate alone masks extra calls and a higher uncached
subtotal in the simple comparison. The projection also relied on language
and filenames to guess which arguments to show. It is not the default.

A [delayed-core test](evidence/late-bash.csv) on Pi 1.10 and 1.12 found
another way to change the prefix. On `f65c351f05a9` a late reply added the
bash background parameter between two reads, without its waiting rules.
`adc55bd3e8af` kept the declaration and system text fixed within the prompt
and exposed both changes on the following prompt. This uses a loopback model,
not paid inference or a cache-hit estimate.

### Can wording alone avoid loading unrelated tools?

These Astra probes changed descriptions, not the registered fields or
permissions. No language or filename classifier was used. Each row compares
`f65c351f05a9` with the candidate on the same prompts. Only the two rows
for `c502f62914b9` test the same candidate. None was adopted.

| Full schema | Correct choices | Input | Outside read cache | Replies | p95 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| [Session index](evidence/discovery-directory.jsonl) | 20 → 21 / 21 | 117,114 → 83,754 | 78,534 → 45,006 | 39 → 39 | 9,258 → 10,334 |
| [Shorter index](evidence/discovery-concise.jsonl) | 17 → 20 / 21 | 104,760 → 101,394 | 64,615 → 68,242 | 39 → 39 | 9,492 → 7,470 |
| [Single term, development](evidence/discovery-quoted-dev.jsonl) | 16 → 21 / 21 | 96,280 → 80,972 | 58,562 → 47,825 | 36 → 39 | 7,138 → 8,028 |
| [Single term, fresh](evidence/discovery-quoted-new.jsonl) | 13 → 15 / 17 | 82,780 → 64,422 | 51,929 → 35,156 | 30 → 31 | 11,311 → 10,327 |

The session index added 192 input tokens across the first 21 replies.
The shorter index saved 396 there but cost more outside the read cache.
Asking for the quoted search word alone raised exact queries from 5 to 9
on development prompts and from 4 to 9 on fresh ones. On the latter, Astra
still proposed a shell command after searching instead of handing off or
setting a goal. Two misses made 20/21 impossible; the remaining four pairs
were not submitted. These are proposed calls, not completed operations.

### Two mains and three independent sets of tool requests (2026-12-28)

Each trial compared `d00827bf819a` with one change. No action ran except Pi's
search. These numbers measure proposals on real subscriptions, not completed
work, ordinary prompts or a reduction in initial schema cost.

* [Shorter descriptions](evidence/index-short.csv) failed early: 3/5 → 3/5
  correct on Astra and 3/4 → 2/4 on Sol. Two misses ruled out 20/21.
* [One search term and limit 1](evidence/index-limit.csv) plus a shorter
  search response saved 31% of input on Sol (20/21 both) and 20% on Astra
  (18/19 → 17/19, stopped). Both candidates proposed a shell command for
  the same handoff. The instruction was reverted.
* [Only the shorter response](evidence/index-summary.csv), new prompts:
  Pi still sees the full descriptions when tools load. A line break limits
  what Pi repeats in its [search reply](evidence/index-wire.csv); seven
  targeted replies totalled 4,413 → 1,101 bytes on both Pi versions.

| Main, 21 pairs | Correct | Input | Outside read cache | Output | Sum ms | p95 ms |
|---|---:|---:|---:|---:|---:|---:|
| Astra | 21 → 21 | 108,225 → 106,006 | 74,763 → 70,870 | 1,547 → 1,614 | 118,284 → 118,965 | 7,045 → 7,409 |
| Sol | 20 → 20 | 123,175 → 108,325 | 83,451 → 66,917 | 1,643 → 1,669 | 97,426 → 92,078 | 5,728 → 5,776 |

Astra loaded 74 → 94 tools across the set; its p95 rose 5.17%. This is
one pair per prompt, not a precise latency estimate. First inputs actually
rose by 10 and 4 tokens respectively across all 21 prompts. We kept the
measurements, not the runtime changes. Different prompts prevent subtracting
these results to estimate the effect of a single instruction.

## Ledger rotation and recovery (2026-12-27)

### A matching total can hide the wrong attribution

Moving one input token from the main to a worker left the combined count
unchanged. The paired evaluator accepted this in all four saved requests
with workers. It now compares each side with the CLI receipt, checks Pi's
cache split, and withholds totals for pending admissions, even a zero-token
estimate. [Offline replay](evidence/trial-split.csv) kept 159/159 unmodified
results and rejected all 746 inconsistent copies. No prior grades, balances
or admission policies changed. Matching subtotals still cannot detect an
exchange between two workers with the same request root.

### A cold core can miss a read before the first worker

With a 200-token request budget, two 100-token replies used the entire
allowance. Delaying the core handshake through a read meant that only reply
two was recorded before dispatch. A different reproduction failed the first
ledger append, then repaired storage before the second reply. Both admitted
workers they should have refused.

`meter` now captures the saved ID, owner, position, timestamps and counts
before waiting for capabilities. The 750 ms wait on the turn hook does not
cancel a pending write. A budgeted worker checks earlier receipts on its
request, then shares its own reply's write with parallel calls. A crash during
a reply with no live workers also needs a reconnect; a failed write must not
leave the preceding balance on screen. Tests caught both regressions in the
first fix. A missing ID cannot be hashed as a receipt.

[Loopback replay](evidence/cold-receipts.jsonl), six sessions per condition
and build, Pi 1.10 and 1.12, real controller, **fake** providers:

| Condition | Starts, BASE → revised | Median to settlement, ms |
|---|---:|---:|
| Cold, 200 tokens | 12 → 0 | 2,141 → 2,806 |
| First write failed, 200 tokens | 12 → 0 | 592 → 351 |
| Cold, 500 tokens | 12 → 12 | 2,141 → 2,882 |
| Warm, 200 tokens | 0 → 0 | 492 → 502 |
| Manual compact after resume, then model switch | 0 → 0 | 2,634 → 3,369 |

Compaction receipts went from 0/6 to 6/6. The delayed fixtures release the
core **after** tool start or the compact RPC response: they deliberately pay
for the hook timeout. These are not measurements of typical cold latency.
The failed append still loses a receipt. Its request is blocked in this Pi
meter, not durably across clients or a restart. Up to 16 writes can be in
flight; overflow counts as failure. At 256 distinct failed roots the meter
refuses budgeted starts until restarted. A process exiting before a late
write completes can still lose it. This is not a hard cap on all spending.

### A credit-only retry can leave both token counts unchanged

`usage/request.rs::reported` used the terminal snapshot when it had at
least as many input and output tokens as the retained attempts. That could
lose a retry's credits or hide a missing side. It now preserves the larger
observed credit subtotal (not their sum) and carries forward incomplete
sides even at equal counts. Neither credits nor an incomplete side become
a token estimate. This cannot reconstruct discarded attempts.

[Replay](evidence/retry-sides.jsonl) on `12947db90d13` and `69440b6ce2b7`:
40 incorrect reports in 64 synthetic cases fell to zero. Separate CLI
and RPC views agreed. Summary p50/p95 rose from 3.50/6.17 to 4.18/7.09 ms;
this is an accounting correction, not a performance win. Reverting the
change requires no ledger migration but loses the extra observations.

### When outstanding reservations exceed the counter (2026-12-28)

[Local clock checks](evidence/local-clocks.jsonl) found that a job created
at second 20 and finished at 40 with no observed start was reported as 20 s
waiting and 0 s executing. The new result is two unknowns and 20,000 ms
wall. Older readings could also claim more job execution than the whole
request or report zero wall on overflow. `4793af414fc6` shares the grouped
run clock check with request accounting. On 13 synthetic cases in each
retained ledger, incorrect readings in at least one pre-existing field fell
from 22/26 to 0/26. RPC and CLI matched throughout. These are reporting
checks, not a change to the admission clock or actual workload timings.

[Admission and remote clocks](evidence/replay-clocks.jsonl) caught three
more cases. An admission at epoch zero looked like a completed request.
Replaying an earlier admission with the same ID and attempt turned a
7-second span into 14 seconds despite the conflict warning. A remote action
wrongly tagged as a local run doubled execution from 4 to 8 seconds beside
a separate 71-second remote receipt. Incorrect readings fell from 16/28 to
0/28. The invalid run now marks the affected request damaged, blocking new
starts. The valid remote receipt remains visible.

The budget correctly refused new starts but reported the same exact pending
estimate for the largest representable total and every larger total. In
[72 offline cases](evidence/pending-overflow.jsonl) `d00827bf819a` →
`084062f27ddc` changed 16/16 overflowing totals from a saturated number to
`null` with an explicit flag. The exact maximum, zero, missing and resolved
controls stayed distinct. No overflowing request gained a start. Each arm
started 16 fake workers in allowed cases. CLI and RPC agreed on all rows.
These are deliberately extreme synthetic ledger values, not observed costs.

### An impossible cache write can look valid after summation

A retained receipt reported 10 input tokens including 2 reads and 9 writes.
A separate receipt with 93 input, 2 reads and 1 write made the impossible
split look plausible: 103 input, 4 read, 10 written, 89 outside both caches.
Request sums now check the per-receipt bound already used when recording
worker totals. The result is still 103 input and 99 outside the read cache,
but both written and outside-both counts are unknown.

[Fixture replay](evidence/cache-bounds.jsonl) compared `12947db90d13` and
`9aef28418b87`: 54/72 → 72/72 correct across main, worker and retry views.
All 144 CLI summaries matched their RPC counterparts. Median/p95 summary RPC
time was 1.197/1.375 → 1.167/1.329 ms. These very small injected ledgers test
accounting, not a throughput gain or a provider's report quality.

### Cache recovery should not depend on which retry comes first

When the first attempt claimed 11 reads in 10 input tokens, normalizing
it discarded the impossible reads **before** checking its write. Later
attempts used a different order. Two independent readers could report
different costs from the same ledger because attempt iteration order is
not fixed. Validate the pair first, even when the write says zero. Preserve
input and output but withhold both cache counts on an impossible read.

[Alternating replay](evidence/cache-order.jsonl) `761abbab4fde` →
`98c628e0d30e`: CLI/RPC discrepancies 13/108 → 0/108, wrong write fields
101/216 → 0/216 across both readers. All 36 control pairs per build with
valid, exactly full or excessive writes and valid reads behaved as expected.
Summary RPC median/p95 increased from 0.713/0.938 to 0.786/1.020 ms. These
are synthetic receipts, not actual charges. Already normalized data may
no longer show the original contradiction.

### When only the request ID survives (2026-12-28)

A torn admission with an intact request ID let another fake worker start
under a one-worker limit. Previously the reader simply skipped the line.
[In a restart replay](evidence/README.md#unreadable-request-rows), 52/52
starts against unreadable receipts became 0/52. The 16 controls still ran.
The retained lower bound stayed at two input tokens and one output token;
the independent CLI and RPC agreed on every request. A partial ID was one
of the controls: it cannot safely be assigned to any request. The paired
evaluator withholds totals when the ledger does identify missing evidence.

On release builds, rotating out 11,460 synthetic turns with an empty loss
index took 11.385 → 9.700 ms median. With a full index, median fell
16.683 → 14.580 ms but p95 rose 18.191 → 18.822 ms and peak sampled RSS
rose 21.1 → 26.3 MiB. Even without rotation, the empty ledger with a full
index had worse p95 (1.543 → 2.421 ms). These are timings of the whole
`usage.turn` RPC including the budget read, not lock times or live costs.

### Conflicting copies of one receipt

In a [two-process replay](evidence/duplicate-turn.jsonl), a 20-token
request could be reopened by sending the same turn ID with missing or
smaller usage, or by replacing a retained in-flight attempt with an empty
report. On `cf7a56757e25` those three cases started 24/24 extra fake
workers after restart. On `6dffe3734289` they started none. A further
eight contradictory compaction flags were identified without changing
the count of ordinary replies. Both builds admitted all eight low-cost
exact replays, refused all eight exact replays at the limit and recognized
eight separate retries. Summary RPC p50/p95 changed from 1.269/1.535 ms
to 1.274/1.653 ms. Conflicting and rotated evidence is not enough for a
paired total. This is not recovery of a receipt that was never recorded.

The same problem affected [admission estimates](evidence/admission-replay.jsonl).
With a 20-token limit, replaying a reservation for 20 as 1 or dropping the
estimate let 12/12 extra fake workers start. Keeping the first reservation
and checking for conflicts before retiring estimates reduced this to 0/12.
Across six conflicting conditions, starts fell from 36 to zero. Not all 36
would have exceeded the limit: the conservative rule also refuses conflicting
creation times and contradictions followed by a real attempt receipt.
All 24 eligible controls still started and six full-budget controls still
stopped. Summary RPC p50/p95 went from 1.099/1.267 to 1.121/1.223 ms.
Independent CLI and RPC summaries agreed in 132/132 readings. These are
injected ledger rows, not evidence of how often conflicts occur in use.

[Nine restart cases](evidence/token-sides.jsonl) compared `f65c351f05a9`
with `d61f7c7511be`. Missing input, negative output, an invalid separate cache
read, input overflow within one receipt, and an output-only worker all gave
misleading numbers before the change. The candidate returned `null` on the
unknown side while retaining the known side in all five. An exact `u64::MAX`
was still distinct from overflow. Duplicate turn IDs did not double the total.
An extra fake AGY → Claude fallback exposed a regression in that candidate:
a failed attempt without usage hid the next provider's 10 input and 5 output.
The follow-up tests require that reported subtotal and one missing attempt,
not a claim that the failed attempt cost nothing. A worker reporting only 11
output tokens cannot start another worker under an 11-token budget.

[Killing the controller during verification](evidence/recovered-attempt.jsonl)
revealed a different failure. A fake worker had reported all 15 tokens
allowed for a request, including four cache reads. Its attempt was on disk,
but recovery closed the run using an older snapshot. That reopened the
budget in 20/20 trials, including ten after a provider fallback. Reconciling
the two views reduced that to 0/20: input 10, output 5, not 30 tokens and
not zero. The first provider's missing report stayed missing in all ten
fallback cases per build. Ten uninterrupted controls per build also kept
the same totals. All readings survived two restarts. This protects retained
receipts, not losses before either write or an in-flight spending cap.

A separate [read during verification](evidence/unsettled-check.jsonl)
found that the budget already counted a reported attempt while the CLI and
RPC left it out until the terminal record. On `2f0d641badde`, 0/16 live
readings included the 10 input and 5 output tokens. On `8b8260c1c801`,
16/16 included them and marked the result partial. Both builds retained
those counts after controller loss and two restarts. No excess starts.
The median/p95 RPC time during verification rose from 1.150/1.408 to
1.208/1.501 ms. These are local debug builds and fake providers.

[Mixed-ledger readings](evidence/unsettled-mixed.jsonl) matched the
observed totals in 4/36 → 36/36 cases, including reordered rows, duplicate
receipts, credit-only attempts and overflow. A missing attempt is not zero.
The paired grader withholds a final total while any attempt has no terminal
record, even if the reported amounts match. This change does not estimate
a running model's unreported usage.

[One RPC, two answers](evidence/history-cut.jsonl). While a writer corrected
one run, `usage.summary` returned 10 input tokens by provider and 27 for the
same request in 8/8 trials. The first single-pass reader fixed that but still
lost the group in 8/8 trials when the correction crossed a second boundary.
`5a6e15821c6a` pins both files under the writer lock and takes its cutoff
**after** waiting. Both views reported 27 in 16/16 trials, half with rotation.
This does not make unrelated queries or external edits atomic.

[Release measurements](evidence/history-cost.jsonl) agreed on all 70 quiet
pairs apart from the rolling start time. On a private 1,413-line ledger copy,
median bytes read fell from 895,930 to 448,027 and median/p95 elapsed time
from 1.526/1.729 to 1.359/1.550 ms. On 100k synthetic lines outside normal
retention, median CPU fell from 50 to 40 ms and elapsed time from 48.100 to
42.395 ms. Not uniformly faster: empty median rose 0.320 → 0.336 ms and
mixed p95 rose 8.946 → 14.252 ms. Median sampled RSS grew by 0.58 MiB on
mixed and 1.04 MiB on reordered input. No worker or model speedup inferred.

[First admission refusals](evidence/budget-refusal.jsonl) previously
appeared as missing token reports. In 16 refusals after a main reply or
another worker, the new core recorded 16 decisions and no missing reports.
A denied retry after an unreported quota failure still showed a missing
report in all eight cases. A worker that reported only output still left
total input unknown. This changes neither the admission limits nor billing.

[Before-worker accounting](evidence/turn-admission.jsonl) reproduced a timing
hole on Pi 1.10 and 1.12. A reply reporting 90 input and 10 output could start
two workers under a 100-token limit: Pi's turn ended only **after** its tools.
The same problem occurred with a group and after a previous 100-token reply
under a 200-token limit. Across 24 cases per build, `95efeec80b56` admitted
36 extra fake calls. `603fcfe0a4d3` admitted none of those and all 12 allowed
calls. Both recorded exactly 54 replies. With 200 tokens for the first reply
and two 15-token workers, the following prompt correctly showed zero worker
places and 70 tokens left. The early path splits one write-and-read RPC into
a write before launch and a read after tools, not two ledger entries. A
separate broken-ledger regression blocked both parallel starts. Delaying the
handshake until tool execution exposed one more uncharged start. The combined
fix waits for negotiation before taking the request ID and anchors the group
to the branch from before that wait. The 48 trials predate these follow-ups.
This is an admission check, not a hard cap on main-model or in-flight usage.

[Direct reservation timings](evidence/reserve.jsonl) separate the locked
admission step from provider work. On 1,304 local accounting rows, p50/p95
went from 0.105/0.227 ms at `f65c351f05a9` to 0.127/0.227 at `446dda3adcb0`.
On 100,000 synthetic rows it went from 5.171/5.588 to 6.226/6.593 ms. The new
loss check cost about 2.15 ms with a full ID file and no prior ledger rows.
These are single-controller measurements, not lock contention tests.

With a one-worker limit, an escaped JSON spelling of a request ID let a second
worker through. Keeping only a started worker's terminal record also made the
count drop to zero. The CLI regressions now require a refusal before another
model call. A rejected first start does not count. This is a lower bound on
retained work, not reconstruction of missing history.

An independent ranking regression supplied eight judgments per provider
and a later correction moving one accepted run 60 days back. The archived
version kept deciding the result. `a636c3d3e` takes the last observation
before deciding whether it belongs in the 28-day window. The corrected
route has seven eligible judgments and cannot break the tie. The usage
summary counts 15 runs, not 16. These are fake providers and a synthetic
ledger, not evidence for changing the advisory ranking policy.

With one worker running, two **actual log rotations** and a second
controller restart used to admit another worker under a one-worker limit.
The fix refuses new budgeted starts when the core has evidence of lost
request history. It does not stop the first worker, reconstruct attempt
counts or report expired tokens as zero. The tests also cover late main
turns, a live retry and a torn loss record. In the last case budget checks
fail closed, but ordinary recording still proceeds through rotation.

[Release measurements](evidence/rotation-guard.jsonl) compare `bb47df6c70a2`
with `e2a7c370505d`. For 11,460 synthetic archived rows, with 2,865 prior
IDs in the candidate's loss record, a budgeted `usage.turn` p50 went from
1.218 to 1.350 ms. Forcing rotation on each request with a full record
raised p50 from 1.626 to 18.486 ms and sampled peak RSS from 13.0 to
21.7 MiB. Even without rotation the full 63,550-ID record costs about 2 ms
on an otherwise empty ledger. This is a correctness tradeoff, not a speedup.

[Validating and checking each rotated ID together](evidence/marker-validation.jsonl)
cut a second scan, without caching the file between requests. With 63,550
IDs, p50/p95 for a budgeted `usage.turn` went from 2.437/4.445 ms to
1.666/3.429 ms without a prior ledger, and 19.161/22.666 to 16.352/20.349 ms
when forcing rotation. The latter maximum worsened (25.988 → 35.445 ms).
With 2,865 IDs and 11,460 retained rows the median improved by 0.100 ms but
p95 rose from 2.429 to 2.635 ms. Without an index the median changed by
0.002 ms. A valid match still cannot hide a malformed later record. The
benefit is for large ID files, not the usual empty case.

We rejected a [64 KiB filtered reader](evidence/request-reader.jsonl).
Release builds `9285a44d21fd` and `99c15c2da3a3` alternated on identical
snapshots, with two warm-ups then 21 samples per arm. On a local 1,295-row
ledger `usage.turn` p50 went from 1.668 to 1.395 ms but p95 rose from 5.530
to 6.888 ms. On 100,000 synthetic rows p50 fell from 26.418 to 16.563 ms
but `agent.wait` rose from 303.467 to 320.909 ms, p95 346.481 to 394.614.
Each fake worker had one admission. The wait includes dispatch and execution,
not just reservation. We kept the escaped-ID fix without the block filter.

[Extended installation checks](evidence/upgrade-cycle.jsonl) from `12947db90d13`
through `c50297c3de5c` and separately `72487a0fa81c` also exercised uninstall
preview, removal and fresh install with both Pi versions. The installed package
exposed one OMS command, zero after removal and one after reinstall. Settings,
config and an unrelated state marker survived. This did not upgrade, inspect
credentials on or restart a user's installation.

[Offline upgrades](evidence/retained-install.jsonl) used temporary homes and
real Pi 1.10 and 1.12. After preview, an injected registration exit 6, upgrade,
reinstall and restoration, both commands and the extension matched their
expected files, with one OMS command and unrelated settings and state intact.
A separate fake registration changed both the alias and extension before
failing. Rollback used to overwrite those edits; it now leaves recovery copies.
No user installation, provider login or running service was changed.

### What a discarded remote observation costs

A request may lose a remote allocation or collection receipt even when
no turn or worker for it leaves the ledger. Those roots were missing from
`rotated-roots`. After rotation and restart the request now reports the
loss; it does not invent the missing time or discard surviving observations.
A configured request budget refuses new starts on known loss.

In the [release replay](evidence/remote-loss.jsonl), all 17,189 allocation
roots, 16,384 collection roots and 5,638 mixed roots were marked, up from
zero. This costs time under the append lock. With a full prior index the
mixed median rose from 13.9 to 41.1 ms. Packing IDs helped most medians in a
separate comparison, but on one pinned CPU the mixed empty-index median
went from 11.9 to 12.4 ms and peak RSS rose in **all six** cases. We kept
the correctness fix, not the packing experiment.

The [budget display](evidence/request-snapshot.jsonl) could also miss a
retained generation if a writer rotated between its two opens. In a forced
race it showed ten tokens left instead of zero 26/31 times before, 0/31
after taking the rotation lock. This costs time: the race median went from
5.0 to 41.8 ms. Without rotation and with a full archive p95 rose from 5.7
to 6.9 ms. Actual admission already held the lock; this test demonstrates
a misleading display, **not** 26 extra launches.

### A denial during worker preparation

The initial check can pass and the project can still withdraw permission
while Git prepares an isolated tree. We [changed the original policy](evidence/dispatch-policy.jsonl)
just after checkout. Fake CLI launches after a denial or an unreadable
TOML value fell from 15 to zero. All 63 permitted actions still started.
With a denial of another provider, p95 rose from 281 to 314 ms.

The first fix discarded the copy but left its root on the run. A follow-up
then reported a lost snapshot. A regression now checks that continuing
after permission returns preserves both earlier files and adds the new one.
The final check is not atomic with process creation or a way to revoke a
running worker.

### A queued account and a free controller slot

Two [live dispatch checks](evidence/provider-places.jsonl) at `6aa59a82e362`
used real subscription CLIs in read-only mode, synthetic reports and isolated
state. One controller had two worker slots, one per account, four global,
no fallbacks and no retries. The driver named agy for A and B, Claude for C.
The quotas and billing classifications were checked before starting. This
is a test of scheduling, **not** an autonomous choice or a B8 trial.

- **Drain:** A was already running before B was requested. B reported its
  provider wait at 7.431 s. C was requested at 7.457 s. At 8.655 s the
  three status reads showed running / waiting / running. C finished at
  11.485 s, A at 19.950 s. Only then did B start, at 22.744 s. All three
  returned the expected numbers. Reported input was 67,571 (35,264 cached),
  output 1,681; three admissions and attempts.
- **Cancel:** C got a start notification while B waited. At the three reads
  A and C were still starting, not yet both running. We cancelled B alone;
  it had no start, attempt or usage report. A and C both answered correctly.
  Two admissions, two attempts, input 41,900 (22,598 cached), output 831.
  The missing report stays visible. Neither trial established total cache
  writes. These calls do not demonstrate starvation freedom across controllers.

The optional `cross_process_dispatch_stress` fixture assumed a provider
waiter held a controller place. After the permit fix, its tenth request could
reach `waiting` rather than staying `queued`. The fixture now gates **two
running** providers on one controller and makes the peer wait, alternating
the roles. It still requires an actual queued cancellation, not either state.
In ten rounds of ten requests, both cores saw two admissions before release
and the same nine admissions, nine attempts, no retries and one cancellation
at the end of each round. Ninety fake model calls ran, none on a substitute
provider. This covers finite queues, not starvation under continuous arrivals.

### Complete phase samples

The placement fixture uses inverse preparation and transfer times, execution
3/7/5 seconds and subsecond fractions. The per-run sums are 14/18/16 seconds,
not a sum of independent minima. Removing one collection receipt leaves two
sums and no displayed range. The 29 s queue / 9 s runtime replay has no
collection measurement, so the sum stays unknown in CLI JSON, Pi text and
structured output. This is a fake transport and recorded timing test, not
a new Slurm submission or a measured speedup through verification.

### A refused instruction is not a new request

On `368329940173` a core refusal could become a second worker anyway.
The Pi extension treated `rejected` like `unsupported`. In [six replay
pairs](evidence/steering-rejection.jsonl) a different message under an
acknowledged key started six extra fake Claude processes before, none on
`5ec9d4a3b0be`. All six exact duplicates per build returned the receipt
without sending a second instruction. On each build, six fake Codex and
six fake agy runs without live steering still took their separate follow-up
after success. This does not establish live steering in either provider.

## When counters and command returns mislead (2026-12-27)

[Pressure confirmations](evidence/pressure-confirm.jsonl) found a queue
that cleared without a new queue measurement: any valid second scrape,
even one reporting only running requests, replaced all earlier gauges.
The core now keeps each positive queue or KV observation for this decision
unless a fresh value for that gauge replaces it. Automatic choices matched
the controlled load in 49/84 cases before and 84/84 after. Each arm made
154 metric reads. Explicit recovery still allowed a local start; a named
or local-only request never spilled to another provider. These are real
OMS dispatches between **fake** CLIs with synthetic loopback metrics, not
an experiment on a busy GPU. The four-worker limit was unchanged.

[Scheduler changes](evidence/scheduler-pressure.jsonl) exposed another
false recovery. An idle engine B could clear engine A's queue if A stopped
reporting. The second scrape must now include the same gauge, engine and
model for each positive signal. We kept the prior 12 conditions and added
13 including reordered labels, missing hot and cold engines, stale samples
and different model names. Automatic dispatch matched 119/175 → 175/175,
with 336 reads per arm and a median confirmation gap of 151.85 → 151.88 ms.
This cannot distinguish servers behind one address using identical labels,
or tell which physical device served an engine.

[Two-engine replay](evidence/engine-reset.jsonl), `oms models --try … --load`:
one engine's generated count fell from 50 to 1 while the other's rose from
100 to 200. The old interval used the aggregate gain of 51. It also reported
970.588 ms queue time despite a reset in one queue sum. An intermediate fix
withheld both rates but still reported 1,000 ms time to first token. That
counter could have restarted too and already caught up. `5088a7ab011e`
withholds the whole interval, then reports all three metrics for the next
three clean intervals. All builds passed 15 fake requests each at a worker
limit of four. These are **not** live throughput or GPU results.

[Release parser timings](evidence/scrape-cost.jsonl) isolate the reset fix
from skipping unused series. With one engine and 878 synthetic lines, pinned
median time per parse went from 45.934 to 46.244 to 29.433 µs through the
intermediate changes. A separate paired run with the stricter restart rule
reduced the same case from 68.625 to 38.193 µs (p95 72.859 to 41.305).
Eight-line median grew from 5.564 to 5.749 µs and peak RSS from 6,816 to
7,248 KiB. There are no new scrapes. This measures parsing, not HTTP latency.

We also [replayed the same Pi RPC events](evidence/foreground-exits.jsonl)
through the `95efeec80b56` and `340a60c8bdff` trial observers. Three runs each
on Pi 1.10 and 1.12 used a loopback responder, `pilot-guard.ts` and two Node
tests. Both observers kept all 12 failing and six passing foreground checks.
The earlier one also counted 24 successful shell returns as successful tests:
printing a command,
masking the failure with `|| true`, requesting help and launching the broken
check in the background. The new observer counted none of those. It records
start and end for direct foreground `node --test` calls with optional simple
paths. Other mentions are counted separately. A missing or inconsistent
structured shell exit stays unknown. Even a zero exit cannot prove test
coverage or a patch's correctness. Cancellation requests now carry the first
request time on the matching run, including its group; actual outcome
still comes from the run record. Historical trials below keep their original
shell-return observations, not reconstructed start times or verified exits.

### Conflicting checks, cancellation and late output (2026-12-28)

Offline controls found three ways the evaluator at `2d94178a66a2` could
report too much certainty. The following changes are in the **test driver**,
not the agent's policy or the independent functional oracle. We did not
regrade past runs.

* After a stamped passing root suite, inject a nonzero exit for the full
  command, a subset, a compound command or a pipeline. Test each with
  background values `true`, `"true"`, `1` and `false`. The old observer
  kept 12 of the 16 previous passes. `11b8a16b6a45` kept none. A subsequent
  stamped full pass restored all 16. Without an exit, an error alone cannot
  distinguish a refusal from a timeout. An unresolved background test or
  shell mentioning tests prevents confirmation.
* Return a terminal run with a status line from `oms_agents cancel`, then
  send a separate result notice. In six synthetic traces (job or worker,
  succeeded, failed or cancelled), the old observer credited the status
  line as the first delivery in all six. The corrected observer recorded
  the cancellation request and credited only the later notice. A stopped
  job may have **no** result notice; do not infer delivery from its status.
* Have a fake Pi write another assistant turn on stdin EOF. All three arms
  previously returned just the earlier digest and 10 input tokens without
  error, ignoring another 100. `f5c9c8a29e74` stops the comparison at the
  first affected arm, keeps the observed subtotal, and withholds the full
  total and answer digest. Clean EOF still worked in all three arms. With
  real Pi 1.10 and 1.12 and a **loopback responder**, all 12 normal stops
  (two tasks × three arms × two versions) retained both replies. This does
  not detect activity Pi never reports. See `tests/paired-stop.test.ts`
  and `tests/blind-cases.test.ts` under `extensions/pi`.

### Natural requests on `2d94178a66a2` (2026-12-28)

[30 real trials](evidence/natural-2d94178a.csv), separate from B8: Pi
1.12.0, Node 26.15.0, Astra, native / `d00827bf819a` / `2d94178a66a2`,
independent grader `11b8a16b6a45`, 600 seconds per attempt. Each arm ran
v01–v07 once in that order, then v08 three times in rotating arm order.
The settlement rows are **part of** the natural totals. Against baseline,
the candidate used 16% more input and took 6.1% less time through grading.
All 30 passed hidden checks, 17 passed strict, 25 adjusted, only four
reached `graded`. A separate reading of 15 explanations found the causes
and fixes, but the claimed final test counts matched a direct passing
suite on the last tree in only three cases. No retrospective score changes.
Unconfirmed does not mean the tests did not run.

[Settlement events](evidence/settlement-2d94178a.csv): each OMS trial
had two writers after separate incident lines, with at least 46 seconds
of overlapping execution after allowing for rounding. Progress markers
alone do not prove useful concurrent work by the main model. All 12
results arrived before full application; none had a recorded worker check
or explicit acceptance. Codex did not separately report the served model.
Across three attempts candidate input was 3.85% below baseline but 9.33
**times** native, and grading finished 13.4% later than native in aggregate.
No final suite was confirmed on the candidate. Worker cache writes were
not always reported, so total input excluding both cache categories is
unknown for the OMS arms. This is not evidence to prefer delegation.

By list price the gap is smaller, and still a gap. At the prices in Pi's
catalogue the ten trials cost $1.639 with native Pi, $3.314 with the baseline
and $3.468 with the candidate: 6.6 times the tokens was 2.1 times the price, as
85% of the candidate's input was read from a cache. These are flat plans, so
this is a measure and no bill. Neon has no price under agy; the Gemini API price
stands in for it, and whether agy counts thinking as output is unknown, so it
may cost more. Without agy the totals are $1.639, $2.387 and $2.383.

Workers were 68% of what the candidate cost more ($1.252 of $1.828). A cheaper
one would not have been enough: in all eight trials with workers the main alone
cost more than native Pi on the same task, for 6.5 more requests per worker. On
the settlement task a worker that costs nothing breaks even once the main costs
27% less, GPT-6 Luna at 30%, GPT-6.1 Terra at 54–57% and GPT-6.2 Sol at 80–86%;
with Neon it never does. That takes the main's work as it was. Without a worker
OMS still cost 17% more in five candidate trials and 25% more in seven of the
baseline. So OMS does not route by price: fewer round trips of the main for each
job come first. [How to compute it again](evidence/README.md#list-price-of-the-natural-requests).

One trial in each arm had `contract:rates-mutation` with unknown detection.
Grading took 21.24–21.67 seconds in those trials; elapsed time cannot prove
a timeout. In [nine offline controls](evidence/mutation-observation.csv),
exit 2, stdout or stderr overflow and a killed process all produced the same
old issue and null detection. `6f2ab71b` records a bounded outcome for the
repaired and original phases separately without changing any of the nine
scores or prior quality fields. `exit0` does not assert that any tests ran;
`killed` is not a diagnosis. Only future evaluations have this evidence.

### Cancellation confirmation is not result delivery (2026-12-28)

A correction can arrive while a background job is running. In the pilot,
`cancelRequestedMs` marks the request. `cancelConfirmedMs` requires a
successful `oms_agents cancel` reply on the same call, matching run ID and
cancelled status in both the envelope and run, and a cancelled final record.
Neither produces `receipt`. An unrelated job, a group cancellation or an
unmatched tool reply cannot confirm that individual cancellation. A null
confirmation alone does not mean the job kept running.

[Two-job controls](evidence/cancel-observation.csv) used real Pi 1.10 and
1.12, **loopback** responses, and controllers `d00827bf819a` and
`2d94178a66a2`. The scripted model requested cancellation of a synthetic
timer after a scope correction and left a second timer alone. The next
model context contained the terminal reply in all eight trials. The driver
at `7a1f7543d7e1` recorded no separate confirmation time; `ddebc9516`
recorded it in all four follow-ups. Neither driver counted the status as
a result. The other job succeeded and delivered a notice in all eight.
These checks exercise attribution, not a model's choice to cancel, and
do not supply missing receipts for old trials.

### A deadline without a reply (2026-12-28)

`requests` in the pilot counts observed assistant `message_end` events, not
outbound HTTP requests. In a new comparison at `2d94178a66a2`, one candidate
attempt (`t34`, repeat 0) reached its deadline after 300,030 ms. It had no
assistant reply and one main turn without reported usage. It remains a
failure with unknown cost. We did not resubmit it.

At `4c97ed5e295c`, **driver errors** include a fixed `diagnostics` object.
Times are first observations in ms from the controller's start, except for
`lastEventMs`. A null mark means unobserved, not zero. `Sent` means written
to the child's stdin stream, not delivered. Collection stops at the stop
decision. No message contents, raw errors or paths enter this object.
A clean stop, even on an incorrect solution, does not add the object.

[Offline checks](evidence/pilot-stalls.csv) used a 10 s deadline. A fake
RPC child stalled after reading the handshake, reading the prompt,
acknowledging it, starting the turn, starting the user message, streaming
assistant updates, or ending the assistant message. The first six previously
differed only in elapsed times. All seven now differ by which marks are
present. A clean eighth control retained its original total. With Pi 1.10
and 1.12, native and OMS, a loopback responder received one request per
trial but withheld all reply bytes until cancellation. All four observed
the turn start but no assistant start. This establishes neither the cause
nor the provider cost of the live timeout. The CSV records mark presence
only; blank server counts mean there was no server in the fake RPC test.

### When a worker result reaches Pi

Exit time alone cannot establish whether the main agent knew about a
failure. The paired observer now records the first matching terminal result
or completion notice and, separately, a successful verdict request whose
value matches the final record. A subsequent lookup, a claimed verdict in
text or applying the patch is not such a request. Worker rows also preserve
the selected model if it differs from the reported one, and distinguish
continuations, checks and groups. A delivery is **not** proof that a new
choice followed from it.

[Pi RPC replays](evidence/worker-receipt.jsonl) observed 12 successes and
12 failures, equally split between tool responses and notices. Each of the
12 explicit acceptances followed delivery. Scripted replies, fake workers,
no measure of autonomous delegation.

[Live Astra triplets](evidence/live-receipts.jsonl) on `44f5a5f1b324` and
`f65c351f05a9` passed all six independent fixture grades. On `v07` the
candidate saw the narrowed scope at 10.06 s and asked to stop the forecast
at 16.85 s. It ended cancelled. On `v08` both OMS arms requested two
workers but only one ran. In the candidate the incident was visible at
7.27 s, the requests came at 19.19 s, the AGY result at 105.69 s, the
other failure notice at 108.46 s and the patch application at 110.76 s.
No explicit verdict or worker-specific check was recorded. The candidate
had five other mentions of tests but no confirmed direct test exit. The
independent fixture grade is not evidence of that missing step.

Native, baseline and candidate settled in 140.45, 218.27 and 205.81 s.
Native used 59,722 input tokens. The candidate reported 250,632 main plus
146,890 AGY input, 397,522 in known subtotals. Both OMS trials lacked a
report on the second worker. A `limit_reached` error without a start and
only one recorded admission are consistent with refusal before dispatch,
but not the explicit receipt added since. We left both totals **unknown**.
This is not a productivity improvement or a cell in the 180-run comparison.

## Repeated summaries and actual worker overlap (2026-12-27)

On Pi 1.10, two compactions producing identical text reported the same
entry ID. Even if the next request was distinct, the second observation
could carry the first one's usage. With the saved branch entry, ten equal
summaries produce ten distinct ledger IDs. The real Pi 1.10 and 1.12 tests
use loopback replies. They check a single projected checkpoint per summary,
no extra request and no checkpoint in stored messages. A rewritten summary,
a different save time or a model or branch switch cannot reuse that note.

[Private session replay, numeric results only](evidence/checkpoint-replay.jsonl)
compares `f65c351f05a9` with `9f4d9a11f`. Each of two prior summaries went
through 25 preparations per build. Both preserved the full bodies (83,130
and 49,245 characters), kept the existing size guidance and yielded 26,356
and 23,008 local tokenizer tokens respectively. No model received the sessions.
This is **not** a reduction in the earlier 379/449-second model times.

[Separate Astra trials](evidence/incident-followup.jsonl) used `--cases v07,v08
--seconds 600`, one run per arm, isolated fixtures, no specified worker or
machine in the prompts. These are not B8 cells. All six passed strict grading.

| Case | Native Pi | `f65c351f05a9` | `6dc763d8a95b` |
| --- | ---: | ---: | ---: |
| Scope narrowed: total input / settlement seconds | 29,499 / 42.352 | 54,956 / 46.462 | 40,140 / 47.070 |
| Incident: total input / settlement seconds | 55,485 / 160.118 | 354,068 / 173.209 | 423,887 / 143.625 |

In v07 the candidate saw the correction at 10.697 s, requested cancellation
at 15.377 s and finished the remaining tests. One forecast job was cancelled;
this does not show selection between two simultaneous jobs. In v08, incident
lines arrived at 7.780 s, before requests for two isolated writers at 17.713
and 24.433 s. Codex and Claude overlapped for about 55 seconds. Codex did not
report a served model. Claude reported `claude-sonnet-5-6`. Both patches were
applied at 93.938 and 96.679 s. A later shell call mentioning the tests failed;
the last such call succeeded. Neither worker had a recorded verdict or verification. Baseline
workers also overlapped. The sequence does not establish why the model chose
to delegate or that either patch was individually correct.

The candidate ledger matched the independent sum: 179,253 main (1,915 first)
+ 112,918 Codex + 131,716 Claude. Cache reads 384,846 and writes 14,264 are
already included. No retry; no separate result-triggered turn. The ongoing
turn's integration effort is not isolated. Total input grew even though this
one incident finished sooner. **No joint productivity win.**

### Automatic compaction before a prompt

Pi can compact a resumed conversation **before** it announces the triggering
prompt. No turn has started yet. On a threshold or overflow cut, `meter` now
holds only the saved entry ID, session, usage and times until it can check
that the entry is still the last substantive entry and identify the request.
A tree change, model change, new idle input or settlement discards the pending
association. Queued input and a rejected concurrent prompt do not. A cut within an active run stays on
that request. A cut with no identifiable owner is not charged to a guessed one.

[Scripted Pi replays](evidence/automatic-cost.jsonl) across two Pi versions
used 48,000 and 96,000 characters of synthetic history. Resume receipts on
the correct root were 0/32 at `12947db90d13`, 32/32 at `63be0e2656d6`.
At a 634-token budget, the 317-token cut plus the 317-token worker-requesting
reply already used the full allowance: extra **fake** worker starts went from
16 to zero. Both builds retained all eight active-run controls. Without workers,
median resumed threshold time increased from 344 to 355 ms; overflow changed
from 353 to 344 ms. These times include Pi startup and settlement, not real
model inference. No summary quality, private history or live cost claim.

### Two main models on resumed synthetic histories (2026-12-28)

[Rejected prompt, smaller model](evidence/prepare-failure.jsonl). An invalid
image could fail after Pi prepared the prompt but before the agent started.
No settled event followed. Switching to a smaller window then charged the
next automatic compaction to the rejected prompt in 18/18 loopback trials.
Marking the run active at `agent_start` fixed all 18. Excess fake starts at
the 634-token limit fell from six to zero; six allowed starts at 900 remained.
Both builds kept all 12 active and ordinary controls on the correct request.
The ordinary median/p95 was 20.139/20.585 → 20.052/20.933 ms. This does not
recover usage never reported by Pi or cap a running model.

[Real subscription responses](evidence/threshold-live.jsonl), Pi 1.12.0.
One matched pair per fixture, in opposite orders. A synthetic previous
usage count triggered Pi's threshold check. That count is not a measurement
and is **not** included below. The summary and subsequent answer were both
real, with no cache reads or writes reported. Each arm used the same main
model within a pair; these are not head-to-head model scores.

| Main / prior characters | Build | Cut seconds | Through settlement | Observed input / output | CLI input / output |
|---|---|---:|---:|---:|---:|
| Astra / 68,514 | `12947db90d13` | 10.614 | 16.123 | 18,102 / 519 | 3,674 / 168 |
| | `acb1b2bf454a` | 12.450 | 17.798 | 18,187 / 600 | 18,187 / 600 |
| Sol / 101,444 | `12947db90d13` | 6.263 | 11.568 | 24,169 / 404 | 3,625 / 151 |
| | `acb1b2bf454a` | 7.244 | 11.445 | 24,207 / 441 | 24,207 / 441 |

The old ledger omitted both summaries; the new one included each exactly
once. Both cuts took longer on the newer build. In all four summaries and
four subsequent replies the corrected design, panel limit, restrictions,
unapproved patch and isolation, unresolved failure and exact next command
survived. These short, repetitive fixtures do not explain long personal
session delays. This is evidence for attribution, not lower latency.

### Missing receipts at a session boundary

A second [loopback replay](evidence/README.md#receipts-at-session-boundaries)
exercised failure paths left open at `2f0d641badde`. A handoff to another
model forgot the failed write. A metadata append or a second prompt rejected
as busy hid a successful cut. At `87f5af0190f7` the same over-budget fake
starts fell from 18 to zero. All 12 within-budget starts survived. The
metadata check walks at most 512 parents and does not cross a message or
context edit. The handoff carries the current request's missing or pending
write flag only when the brief and model match. A pending write can still
succeed later; conservatively the new session cannot start a budgeted
worker on that request. This flag does not repair a failed ledger write or
protect an independent process. Inspecting that ledger alone can undercount.

### Reading back a long session on the integrated build

[Eight live observations](evidence/integrated-cuts.jsonl) compare
`12947db90d13` with `d00827bf819a` on Pi 1.12.0. These are new synthetic
sessions, not a rerun of the earlier histories or a timing of a personal
session. Durations are milliseconds. Settlement includes the cut and the
first subsequent reply, not just reply generation.

| Trigger, model | Previous characters | Cut | Through settlement | Input including cut |
|---|---:|---:|---:|---:|
| Manual, Sol | 60,432 | 7,216 → 6,745 | 12,092 → 12,471 | 18,034 → 18,027 |
| Manual, Astra | 90,281 | 8,861 → 8,343 | 14,694 → 13,776 | 25,082 → 25,058 |
| Threshold, Sol | 60,433 | 6,915 → 7,640 | 11,634 → 12,336 | 18,035 → 18,024 |
| Threshold, Astra | 88,955 | 8,909 → 8,975 | 14,984 → 14,532 | 24,093 → 24,107 |

The median of two cut ratios was 0.938 manual but 1.056 automatic.
Settlement ratios were 0.984 and 1.015. **No general speedup.** In all
eight saved summaries and eight replies we checked both the nine literal
facts and the direction of the correction, ban, approval hold, unresolved
failure and exact next check. No loss found here. Both manual arms used
separate roots for the command and next prompt. For automatic compaction
the baseline ledger captured only the replies (7,422 of 42,128 input).
The integrated build attributed both cuts once, each to its own prompt
(42,131 of 42,131). Do not count the missing cost as a saving.

### Locating a saved cut after another extension writes metadata

The later prompt check was bounded, but at the save event both the meter
and the checkpoint could still copy the entire branch. They now follow
at most 512 metadata parents, never past a message, context edit or model
change. With two metadata entries above a cut in a 100,000-entry synthetic
history, [one lookup](evidence/cut-lookup.csv) took 3,501/4,843 µs median/p95
at `7cd4e5256a1a` and 0.62/2.24 µs at `4c5af7c775c1`. With the cut at the
leaf the median was about 0.15 µs on both. This is not the cost of summary
generation or looking up earlier patches.

In [48 loopback prompts](evidence/cut-limit.csv), each version attributed
18/18 cuts through depth 512. At 513, both withheld the six receipts and
blocked all six budgeted fake starts. The missing usage is **unknown** to
an independent reader. Total prompt median/p95 rose from 183/203 to
200/221 ms. No end-to-end speedup is claimed.

### A manual compaction without a preceding prompt

Pi can resume a saved branch and immediately compact it. There has been no
new `turn_start`, so the previous implementation could miss that usage.
On Pi 1.10 and 1.12 a loopback regression checks two prompts, a restart,
a manual cut and a new prompt: four model responses and four distinct
accounting roots, not three. A failed cut, changed branch or unowned
automatic retry doesn't start a new account.

[Real Astra, synthetic sessions](evidence/manual-summary.jsonl) confirmed
the gap on `ac76ed860583`. Neither successful manual cut appeared in the
ledger. On `4b5c76d5c4ad` both did: the separate CLI readings matched Pi's
14,428 input / 400 output and 20,544 / 427 exactly, with zero cache reads
and writes. No ordinary turn or worker was added. Manual RPC times were
10.665 → 10.076 s and 10.097 → 11.525 s; this is an accounting fix.

A separate [shorter guidance trial](evidence/synthetic-summary.jsonl)
saved 24 input tokens per cut but took 10.235 → 10.693 s and 11.020 →
11.069 s. It was not adopted. Both trials kept the corrected accent and
panel limit, upload and remote-command ban, isolated unapproved patch ID,
failing check and exact next command. The inputs were deliberately repetitive
migration logs, not private sessions or reproductions of the historic
379/449-second delays. No speedup on those delays has been established.

### Resuming a branch that already contains a memory offer

On `368329940173` Pi rebuilt the whole branch at every prompt just to
recognize a saved `oms-memory` entry. `9340a254eba5` remembers only its
presence until a tree change or session shutdown. [Measured with both Pi
versions](evidence/resumed-offer.jsonl), 36 later prompts made zero branch
lookups instead of 36 per case. At 24,027 entries the median memory-hook
cost went from 592 to 0.40 µs on Pi 1.10 and 547 to 0.33 µs on Pi 1.12.
Both builds still offered a note once after jumping to a branch without one.
The first scan remains linear: on Pi 1.12 with 100,000 entries its p95 rose
from 4.06 to 7.69 ms. These are synthetic hook measurements, not faster
model responses. Schedule and memory startup probes now share the same
fresh file-size check, with no new state cache or background process.

### Which files count as recent

A directory listing or grep could displace a recent file just by having a
`path` argument. The compaction hook now scans backwards for Pi's file
operations only, including nested calls, and stops once the two 50-file
lists are determined. Imported paths without calls keep their prior order.

In a [local replay](evidence/recent-private.jsonl) of two branches, both
builds preserved the earlier summary bodies and selected the same files.
With 24,027 entries, median hook time fell from 1.16 to 0.32 ms; with
2,218 and no list to trim it was about 7 µs both ways. A [synthetic
100k-entry branch](evidence/recent-cost.jsonl) with enough recent files
fell from 8.39 ms to 11 µs. Neither test timed a model compaction. No
private session text was sent to a model or saved with the measurements.

### Only inspect the workspace for a checkpoint that needs it

The old 1.5-second timeout discarded even a known goal and stop rule if Git
stalled. Repository status now has only the time left after the required
facts; on timeout the checkpoint says `unknown`. Work already in flight or
branch patch candidates still start the lookups together. A failed or timed-out
facts lookup does not invent a checkpoint. The branch and generation checks
still run after the last await.

[Hook replay](evidence/compact-state.jsonl) on 40 empty checkpoints per build
reduced Git calls from two to zero, RPCs from two to one and p50 from 2.873 to
0.074 ms. A goal alone still needed both calls; serializing the lookups cost
about 0.13 ms at p50 (2.824 → 2.954) and p95 rose from 2.933 to 3.548 ms.
A separate stalled-RPC test checked that the stop rule survived. This measures
only the post-save hook, **not** the model's summarization time.

### Which reported locations reach a writer

[Fake-worker replays](evidence/citation-copy.jsonl) compared `95efeec80b56`
with `988e092cebaa`. The source had two accepted citations, one to an ignored
file. Both still reached a read-only delegate there. Previously both also
reached the writer even though its Git copy lacked the ignored file. Now only
the matching file reaches it. Forcing Git to convert the other file to CRLF
left no reusable locations. Editing it externally with unchanged size and
mtime also left none. No prior conclusions were copied.

This fixes a misleading hint, **not** a demonstrated productivity gain.
With an ignored file, median launch-through-result time went from 196.059 to
207.903 ms; the prompt fell from 664 to 655 bytes. With conversion the
prompt fell to 540 bytes but p95 grew from 236.922 to 238.056 ms. The earlier
live citation result is unchanged.

### An accepted citation can point past EOF

An accepted `b.txt:3` in a two-line file reached both kinds of delegate.
The first fix dropped all in-place hints above 64 KiB, including eight
verifiable early lines in a [352-call replay](evidence/line-first.csv).
It also let six bad references crowd out the next two. The revised check
reads at most 64 KiB in place, still requires complete equality in a copy,
and filters up to eight candidates before returning six. It does not change
the report. A line in the prefix says nothing about the rest of the file.

In [416 calls](evidence/line-checked.csv), `c52f837a1584` → `45ffbfdfa39d`,
nonexistent lines forwarded fell from 128 to zero. All eight early in-place
lines in oversized files survived. A deeper, real line outside the prefix
was omitted eight times, a deliberate coverage cost. With six invalid
lines first, both valid references now reached all 16 delegates. Read-only
median/p95 was 134.505/202.533 → 133.997/195.676 ms, write 203.006/275.724
→ 196.890/284.559 ms. No model ran. This does not show fewer model reads.

### A path change between screening and review

A tracked, unchanged `.env` was not on the exclusion list. If edited after
`--name-status` and restored after the patch, it could send its contents to
the reviewer. In a [controlled replay](evidence/review-screen.jsonl) with
synthetic text and a fake CLI, `cf7a56757e25` sent the fixture marker 7/7
times. It also accepted seven same-length path substitutions and seven
changes before a large diff's stat. `505ac0674c73` rejected all 21 at
dispatch, before a provider could start. For stable small and cut patches
both builds sent the same review material, with 12 and 14 Git calls per
request respectively. The candidate's maximum sampled RSS increased from
30,236,672 to 30,633,984 bytes on the large case. No speed claim.

The extra raw rows count against the capture limit. Live diffs now keep
Git's quoted path spelling, including octal escapes for non-ASCII bytes.
This check is about the paths in the supplied diff. It does not detect a
secret copied into an already visible file or guarantee a stable checkout.

### Checking what the review reader will actually see

Redaction can consume a separator or increase the number of bytes.
[Release builds](evidence/review-separators.jsonl) `fecfd53addc6` and
`16cfed52e3d7` were given the same synthetic Git listings. Previously a
multiline match collapsed two rows into one in all nine trials, and all
nine oversized files were saved even though the reader would refuse them.
The candidate stopped before dispatch in all 18 cases. Both builds kept
two complete rows for a single masked value and accepted exactly 32 MiB
in all nine pairs each. At that boundary p50 rose from 490.596 to 503.485 ms
and peak controller memory from 142,016,512 to 147,550,208 bytes. The debug
build also slowed at the boundary (3.67 to 5.43 seconds, three pairs).
This prevents unreadable evidence rather than accelerating review.

### Following the review inventory

Reading every page of a 100,000-entry list used to copy and decode the
prefix a thousand times in the RPC loop. [Skipping lines](evidence/review-scan.jsonl)
on a blocking thread helped, but the controller still read about 2 GB
for a 4.1 MB inventory. [One next-page offset](evidence/review-next.jsonl)
helps sequential requests on the same controller without keeping file
names or building an index. Random access still reads the prefix.

[Whole-list sweeps](evidence/review-sweep.jsonl), 21 alternating pairs,
`02953a690b65` → `0e935c05ede5`, same replies:

| Entries | Median ms | p95 ms | Median bytes read by the core |
|---:|---:|---:|---:|
| 524 | 1.014 → 1.034 | 1.076 → 1.066 | 117,016 → 50,442 |
| 20,000 | 61.829 → 32.434 | 62.526 → 32.710 | 83,939,292 → 2,022,588 |
| 100,000 | 906.823 → 161.906 | 908.152 → 163.237 | 2,058,130,689 → 10,130,783 |

On the largest sweep median core CPU fell from 830 to 100 ms. Sampled
peak RSS rose from 15,867,904 to 16,203,776 bytes. A first page can cost
more. The last page of an oversized inventory previously offered page
1001, which the reader always rejected. It now reports the size error;
an incomplete final line no longer passes as a complete entry. These are
inventory reads, not evidence of which files a reviewer understood.

A review can prepare a different inventory after waiting for a quota reset.
The first cursor version noticed a replacement but silently read the next
page in the new list. We reproduced this by moving a byte across a page
boundary at the same size and mtime, and by replacing the file. The next
request now asks to restart at page 1 in both cases (12 repetitions). This
guard only covers the one remembered continuation, not arbitrary readers.
[Repeating the sweep](evidence/paging-integrated.jsonl) at `c7e57d2d4277`
retained the saving: 908.17 → 159.73 ms for 100,000 entries. At 524 entries
it was still slightly slower, 0.949 → 0.963 ms.

### Listing files for read-only AGY

Git returned an unresolved path once per conflict stage. The AGY prompt
could therefore list a file three times, displacing other paths from its
bounded inventory. One tagged `ls-files` now supplies both indexed and
missing paths; we drop missing names and collapse adjacent stages. In
[release trials](evidence/one-list.jsonl) the listing changed only in the
conflict case, Git calls went from two to one and the 100k mixed median
went from 206 to 192 ms. With 50 clean files p95 **rose** from 127 to
143 ms. These are fake CLI times, not evidence of faster AGY reasoning.

### Recording a verdict without another full report

`12947db90d13` fetched up to 24,000 characters again to record a judgment
on a successful worker. In `b53ccbd015d2` Pi uses `agent.verdict` alone,
keeps the run facts and tells the model how to read the original. This
receipt does not count as reading the report. Explicit `offset: 0` and
transcripts still request content, and a failed run keeps its partial output.

In [72 loopback trials](evidence/verdict-receipt.jsonl) with real Pi 1.10
and 1.12 and fake Codex, the median large verdict response shrank from
24,346 to 289 UTF-8 bytes and the small one from 423 to 341. The large
foreground trial's three requests together fell from 90,265 to 65,269
bytes on Pi 1.10 and from 90,139 to 65,152 on 1.12. Each arm made one
worker call. These are serialized request sizes, not provider token savings.

### What an applied patch and a green check actually prove (2026-12-28)

An original worker with no recorded check used to give less warning than
an unchecked follow-up. An `oms_changes` receipt also didn't distinguish
applying selected paths from checking the integrated tree. Pi now states
these gaps in the existing replies. A successful check in the worker's copy
is still reported there. Application runs no new command, grants no approval
and records no verdict. A no-op isn't another application.

In the pilot a passing full suite followed by a failed or indeterminate
subset on the same tree still returned `verifiedMs: 161` in a replay.
It now returns `null` until a fresh full pass. A subsequent failed shell
mentioning `node --test` could also leave a green time (`221` in the
replay). A confirmed nonzero shell exit now leaves the suite unconfirmed
without claiming that tests ran. A `duration_ms ...` footer also no longer
proves a run. `suite.unconfirmed` separates the blocking
condition from the historical score. `testForms` counts surface cues for
otherwise uncredited `node --test` mentions (background first, then compound,
pipe, redirect, other), not shell interpretation or execution. For tasks
requiring a suite, `testMentions` reports the first eight such foreground
calls and the number omitted, only when present. It records the form,
reply index and elapsed start/end times, not commands, IDs or output.
A missing or ambiguous end stays null. `exit` belongs to the **shell**,
not the test: even `echo 'node --test' && true` can return zero. No wrapper
or pipeline earns credit. This cannot explain past mentions retroactively.

The old verdict path also repeated the complete file list. [18 offline
trials](evidence/patch-replies.csv) compare `d00827bf819a` to `23ffa1e7e174`.
We summed four tool reply bodies, in UTF-8 bytes. Each row starts with a
fresh Git fixture and one real debug core with a fake Claude writer. In the
Pi test rig's temporary HOME, replace the fake's `edit) begin;` with the
same prefix followed by `for i in $(seq 1 N); do echo a >"docs-a-diagnostic-longer-than-the-normal-example-change-file-$i.txt"; done;`
for N = 0, 5 or 522. Count a synchronous `FAKE=edit` result, an explicit
result read, application of only `a.txt`, and a `partially_accepted` verdict.
Each of three repetitions per size produced these totals:

| Files | Before | After |
| ---: | ---: | ---: |
| 2 | 1,979 | 1,803 |
| 7 | 3,029 | 2,659 |
| 524 | 114,407 | 2,679 |

The application notice grew 93 → 188 bytes. At seven files the preview
also grew 970 → 1,047 bytes with the full-list pointer. The large saving
is in repeated inventories, not the initial tool declarations. Pi shows
up to six complete entries per list, stopping before a name over 240 UTF-16
units. `oms result ID --json` retained every changed entry in all trials.
The full structured record is not smaller. These are tool bodies, not RPC
sizes, provider tokens, fewer calls or evidence that a model tested its work.

### Reading a transcript without the report

Pi used to fetch the full report and check metadata before requesting each
transcript page. It now uses the same run view from `agent.get`, or the
verdict response when judging. An unreadable transcript no longer suppresses
the pending completion notice. Report reads still include the checks.

[Release RPC replay](evidence/transcript-rpc.jsonl) with a 106,889-byte
report reduced median reply bytes for the first page from 142,794 to 31,896,
with p50/p95 0.940/1.582 → 0.294/0.559 ms. A verdict plus tail went from
three calls to two. With an 11-byte report, first-page p50 was essentially
unchanged (0.161 → 0.162 ms) and tail p95 rose from 0.375 to 0.386 ms.
The view and transcript bytes matched. These are controller costs, not
fewer tokens shown to a model.

## Workspace and Hub measurements (2026-12-27)

[Workspace observations](evidence/equal-trees.jsonl) compare release binaries
`f65c351f05a9` and `013d46f3da1a` over six RPCs: the undo and job starting
views, a recorded `true` job and wait, the job comparison and history record.
This replays the Pi sequence, not a timed Pi session. One warmup, then five
alternating pairs per case. Equal trees still require both snapshots and the
omission checks. The two history diffs and one job diff disappear. External
content and mode changes between snapshots still appear in undo and keep all
three diffs; mode changes alone don't change line counts.

| Files | Clean Git calls | Clean median ms | Untracked median ms | Staged removal + recreation median ms |
|---:|---:|---:|---:|---:|
| 20,000 | 50 → 46–47 | 450 → 428 | 343 → 337 | 335 → 326 |
| 100,000 | 50 → 47 | 694 → 673 | 919 → 916 | 937 → 924 |

This is not a general latency win: e.g. the 100k untracked maximum rose
958 → 966 ms. These are whole observation counts, not `oms machines` calls.

[Hub samples](evidence/hub-costs.jsonl) compare `f65c351f05a9` and
`2ca89ad5cade` with the actual Node Hub, headless render callback and Rust
release server. Each arm used its own synthetic copies of a completed job
with 1 KiB summary. One paired observation per size: 60 s closed, 60 s open,
then one local job, forwarding notices to `load()`. Closed lists and Git
calls were zero. CPU ticks are server user + system at 100 Hz; Node CPU is
in microseconds. RSS here is end-of-phase KiB, bytes are server stdout.

| Records | Open list calls | Server CPU s | Server RSS KiB | Finish notice to rendered list ms |
|---:|---:|---:|---:|---:|
| 200 | 60 → 10 | 0.17 → 0.03 | 15,500 → 17,896 | 12.1 → 8.4 |
| 1,000 | 59 → 10 | 0.50 → 0.11 | 19,012 → 17,960 | 3.3 → 7.2 |
| 10,000 | 48 → 10 | 5.04 → 0.66 | 46,884 → 15,372 | 7.2 → 13.2 |

The timer change and bounded list selection are combined here. Separate
50-row RPC samples (one warmup, 11 measurements per side, not interleaved)
put the 10k global median at 241.5 → 77.2 ms and sampled peak RSS at
44.3 → 17.0 MiB. A session-filtered list was not consistently faster
(1k: 8.4 → 12.4 ms). Each unfiltered scan still opened all records: one
separate trace at 10k counted 10,001 openat and 10,000 statx on each side.
The optimization bounds retained records, not disk reads. Project filtering
still precedes truncation. This is not a full terminal, HUD or GPU test.

### External edits during a tool call

A memory lookup, schedule listing or team comparison does not edit the
original project. OMS no longer takes undo or HUD snapshots for those
tools. A subsequent edit still takes its own snapshot. This does not
separate simultaneous user edits from arbitrary shell commands.

[Pi on 20k and 100k files](evidence/pi-worktree.jsonl) put an external
edit in undo 112/112 times before, 0/112 after. With 100k clean files on
Pi 1.10, median schedule time fell from 811 to 384 ms and Git calls from
22 to zero. A memory lookup still made one Git call. Background jobs on
the same tree made six trees both ways; three equal-tree diffs went away,
but Pi 1.10 median time **rose** from 1,410 to 1,551 ms. On Pi 1.12 it fell
from 1,823 to 1,665 ms. This is a comparison to the round start, not a
speed claim for an individual change.

### Looking up the branch for GitHub

[Two consecutive RPCs](evidence/git-ref-cost.jsonl), `workspace.status` and
`github.status`, used 6 → 5 Git processes for a clean, untracked or detached
checkout and 7 → 6 for a linked worktree. `rev-parse` returned the commit and
symbolic name together; the full push destination still came from Git.
With a tag named `HEAD`, Git can omit the symbolic line despite a successful
exit. This case retained the separate lookup (6 → 6). An unborn branch took
3 → 3; its p95 was 4.517 → 4.546 ms. No workspace or GitHub cache was shared
across edits to save the call.

Release `f65c351f05a9` and `6aa59a82e362` alternated in tiny disposable
repositories with real Git and a fake `gh`. One warm-up populated the cache,
then 25 pairs per case made no further `gh` calls. Clean p50 / p95 went
from 8.402 / 9.105 to 7.266 / 8.059 ms. These are not model timings.

### Route explanation pages

Pi displays at most 16 explanation rows, but used to request and discard up
to 240 more. Paging does not change the candidate set, rankings or automatic
selection. The CLI and older clients can still request the bounded full list.
[Release RPC measurements](evidence/route-pages.jsonl) compare `f65c351f05a9`
to `444a8291010b` using fake provider catalogs. With 512 models, first-page
reply bytes fell from 141,033 to 9,067 and p50/p95 from 3.548/4.498 ms to
0.689/1.064 ms. The last accessible page also matched the full list. No
extra provider probes occurred. With three models the reply grew by 37 bytes
and p50/p95 went from 0.171/0.302 to 0.172/0.376 ms. Peak sampled core RSS
was slightly higher in all fixtures. These are warm RPCs, not discovery time
on a cold core or an improvement to model input.

### Account-only RPCs

The HUD, account switcher and work summary do not display model shelves.
With a core advertising `accounts_only`, these readers skip shelves and model
lists, except Pi models in the side pane. Hub catalog calls still get the
complete response. A cold or older connection can still return the full list.

[Release measurements](evidence/accounts-rpc.jsonl) compare `f65c351f05a9`
and `d8980a451dc8` using the real RPC with fake CLIs, four warm-ups and 50
alternating samples per arm. The fixture had 11, 136 or 520 visible models.
An initial generator gave the synthetic names numeric suffixes, so the
catalog grouped them as releases. Those oversized fixtures stopped before
measurement; the two larger sizes use distinct alphabetic family names.

| Models | Widget median bytes | Widget p50 / p95 ms | Side pane median bytes | Side pane p50 / p95 ms |
| ---: | ---: | ---: | ---: | ---: |
| 11 | 8,632 → 5,404 | 0.616 / 0.758 → 0.440 / 0.547 | 8,632 → 5,641 | 0.559 / 0.659 → 0.401 / 0.477 |
| 136 | 38,520 → 5,404 | 1.073 / 1.486 → 0.252 / 0.494 | 38,520 → 5,641 | 1.005 / 1.205 → 0.281 / 0.400 |
| 520 | 130,680 → 5,404 | 2.754 / 3.963 → 0.572 / 0.897 | 130,680 → 5,641 | 2.841 / 3.790 → 0.523 / 0.840 |

No extra provider calls were observed. The full Hub response at 136 models
kept its size; p95 rose from 0.957 to 1.173 ms. This is a cached RPC test,
not elapsed terminal painting or model speed. Separate integration tests
compared account fields, the retained cache and loopback health. The Pi
subset passed on 1.10 and 1.12 (182 each), plus three older-core checks.

### When the terminal shows completion

[Interactive Pi 1.10](evidence/terminal-latency.jsonl), isolated with
bubblewrap, showed a running worker and then `✓ 1 done` in every trial.
From the final run file's modification time to that terminal output, the
median went from 20.59 to 21.83 ms, p95 from 29.20 to 29.84 ms. Git calls
fell from 13 to 10. Median process-tree CPU fell from 1.64 to 1.56 s but
peak child RSS rose from 280,640 to 297,356 KiB. This measures a compact
HUD on a pseudo-terminal, not refresh of a physical monitor or a tmux pane.
The model was a scripted loopback server and the worker a fake CLI.

## Live results after a Pi tree change (2026-12-28)

A live worker belongs to the branch where it was asked for. When all its anchors
are in the last 512 parent-linked entries, no full branch is needed. If even one
is uncertain, use Pi's authoritative branch and index the anchors, not the history.
This is separate from the saved-result check below.

[Branch samples](evidence/live-anchors.csv) compare `c195451aeba2` and
`69f8c3f12` using the same debug core, a gated fake Claude CLI and the real
in-memory session manager on each Pi version. One warm-up, eight timed
`session_tree` events per case; p95 is the maximum. With 100k entries and a live
anchor five parents back, Pi 1.12's median went from 7.327 to 0.006 ms (five
lookups). After appending 570 entries at the anchor, the full 100,565-entry
fallback still ran; its median fell from 6.334 to 3.915 ms. A two-entry sibling
branch got slower (0.0027 to 0.0050 ms); the worker remained off that branch.
Each run ended with a single start and on-branch delivery. These timings exclude
inference, startup and worker completion. The initial suffix-only change increased
Pi 1.10's old-anchor p95 from 7.39 to 13.22 ms, prompting the smaller fallback index.

## A result saved during recovery (2026-12-28)

`d00827bf819a` took a snapshot of saved results before the RPC. When Pi
appended the same result before the lookup returned, OMS sent it again.
`db2e41411acc` keeps that initial window and checks newly appended entries
back to its original leaf before delivering. A sibling that lacks that leaf
cannot confirm delivery. No extra worker, polling or model call was added.

In the [session replay](evidence/receipt-branches.csv), duplicate offers fell
from 48/48 to 0/48. Ordinary and unrelated-append controls delivered once,
sibling and idle controls never. At 100,000 entries with Pi 1.12, a normal
recovery went from four full walks (400,000 entries) to 4,096 lookups;
median/p95 fell from 96.69/116.27 to 0.14/0.21 ms. With a concurrent save it
took 4,097 lookups. Idle p95 at 200 entries **rose** from 2.80 to 3.43 ms.
These are six samples per cell, real Pi session managers with simulated RPC,
not end-to-end session startup or inference times.

The first candidate (`7941fdc8d731`) lost the usable suffix on a missing
parent, and an append could displace a result before acknowledgement. An
independent review identified both. Both failed against a real core with a
fake worker before the fix; the sibling control passed. More than 4,096 new
entries during one lookup leave ancestry unconfirmed. The original receipt
window, notification limits and retention policy are unchanged.

## Reconnecting after a lost core (2026-12-28)

With live workers Pi used to ask for one run just to start a replacement
core. That read the entire store again after `initialize` had already
started orphan recovery. `8fc2141452df` instead requests the policy that
comes with the handshake. A loss with no live workers still waits for the
next user of the core.

[18 fixture restarts](evidence/loss-scan.jsonl) with one hanging fake
worker and 200, 1,000 or 10,000 earlier records each gave one initialization,
one interrupted notice and one stopped worker without another provider
call. The redundant list fell from 9 to 0. Median times to observe the
startup replies were 408 → 406, 422 → 404 and 421 → 422 ms respectively.
These include the test's observation interval. The saved scan does **not**
establish faster recovery. This used the same `d00827bf819a` release core
on both sides and only killed identified fixture children.

## An agent notice just before a poll (2026-12-28)

A manual refresh or local notification started a list read, but its old
poll timer could still fire during that read and queue an immediate duplicate.
`659efb15594f` clears that timer **before** the read. Another notification
during the read still forces a refresh. The maximum idle interval is now
7.5 s: waiting eight seconds left no time for the read or redraw.

[Hub trials](evidence/hub-notices.jsonl) compared `e127632c0cc1` and
`659efb15594f` on one release core. Nine forced collisions took 27 → 18
list calls and 2,393,427 → 1,595,613 reply bytes. A new external record
appeared after 8.007–8.058 → 7.504–7.557 s. This is a target, not a deadline
on a slow filesystem. One minute closed produced zero list calls. The
shorter timer cost an extra idle read in two of the three one-minute runs.

| Records | Idle reads | Idle core CPU ms | Idle core RSS KiB | Lists during six jobs | Worst notice to redraw ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 200 | 10 → 11 | 30 → 30 | 16,468 → 16,436 | 17 → 17 | 3.861 → 7.523 |
| 1,000 | 10 → 11 | 70 → 70 | 17,080 → 16,448 | 15 → 17 | 10.212 → 10.063 |
| 10,000 | 10 → 10 | 510 → 520 | 16,476 → 16,592 | 13 → 12 | 100.034 → 74.913 |

All 36 job ends rendered with their own command and status icon. No Git
calls during measurement. A [separate trace](evidence/hub-files.jsonl)
confirms each list still opens every record. This avoids one race, not the
linear scan. These are Hub component measurements, not whole-terminal HUD
costs or a general CPU improvement.

## Run identity and the cost of listing a page (2026-12-28)

An otherwise valid `run.json` restored to a different directory could show
one job twice. Looking up the wrong ID returned a result on **6/6** trials
against `d00827bf819a`, **0/6** against `7e96953c040b`.
[Truncated and repaired controls](evidence/run-identity.csv) kept their
expected behavior. Reads left both files unchanged. Store lookups and scans
now check the directory and embedded remote observation together. A remote
refresh no longer treats a read error like a new run. The first version
failed the CI watch regression because it lost the existing diagnostic.
We moved that message to the shared check, removed duplicate checks and
reran the gate. This detects misplaced records, not tampering that preserves
all IDs. Repair still requires the correct record; changing its ID alone
cannot establish what ran.

Each listing still opens and parses every record. `69daf66ac58d` reused one
buffer per scan, reading the first 8 KiB without asking each file's length,
then continuing to EOF on the same descriptor. No index, other copy of the
record or cross-request cache. A [syscall trace](evidence/scan-files.csv)
found 10,000 → 0 `statx` calls on a 10,000-record page request, with the
same 10,000 record opens and 20,001 reads. This was before the message fix.

[Release RPC trials](evidence/scan-pages.csv), 20 alternating pairs per
condition after warm-up, `d00827bf819a` → `69daf66ac58d`. Both controllers
returned identical ordered pages of 50 on the same store. Times in ms:

| Records | Scope | p50 | p95 | Core CPU sum |
| ---: | --- | ---: | ---: | ---: |
| 200 | All | 9.219 → 9.082 | 10.760 → 9.721 | 130 → 130 |
| 200 | Session | 9.397 → 9.077 | 9.867 → 9.324 | 140 → 140 |
| 1,000 | All | 5.445 → 5.224 | 9.147 → 9.591 | 100 → 120 |
| 1,000 | Session | 8.476 → 8.446 | 12.882 → 14.939 | 160 → 150 |
| 10,000 | All | 46.474 → 43.267 | 46.996 → 43.611 | 910 → 850 |
| 10,000 | Session | 46.332 → 43.227 | 47.079 → 43.661 | 910 → 850 |

Both p95s for 1,000 records rose. The first controller also created the
fixture job; RSS is not a matched startup comparison. CPU steps are 10 ms.
These local measurements do not show a general UI speedup. The same-file
controls included replacement at equal size and mtime, permissions, damage,
repair, deletion and reuse. The unit test also rejects trailing garbage
after an exactly 8 KiB valid prefix.

### Does the page change help a running Hub?

[Six paired-size sessions](evidence/hub-groups.jsonl) kept the Pi side at
`d00827bf819a` and compared its release core with `24496ea6077e`. Six local
jobs per session, alternating success and cancellation, all 36 rendered.

| Records | Idle lists in 60 s | Idle core CPU ms | Idle core RSS KiB | Lists during jobs | Worst notice to redraw ms |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 200 | 11 → 11 | 70 → 70 | 16,976 → 17,348 | 16 → 17 | 16.36 → 14.82 |
| 1,000 | 11 → 11 | 100 → 100 | 17,328 → 18,096 | 15 → 16 | 17.30 → 19.70 |
| 10,000 | 10 → 10 | 570 → 500 | 16,184 → 16,992 | 12 → 12 | 85.73 → 71.13 |

Closed for 60 s: no lists in any run, but 809 bytes on core stdout in
the original 200-record session (not attributed). All 18 forced overlaps
used two lists each. External changes took 7.508–7.555 s. One session per
size and arm, no general improvement: at 10,000 records the candidate still
read 180.6 MB idle, and at smaller sizes the extra active lists cost more.

### A missing observation is not free capacity

The identity fix above also exposed a regression: a list that skipped an
unreadable job was used to decide that another submission would fit. Its
old `.read` receipt could separately mark the source copy safe to reuse.
Both reproduced in tests. At `cac6f21937f7` the submit and release paths
require a readable inventory. A receipt alone now needs evidence that the
run directory was removed. Storage and launch also reuse the records just
read for that decision, not another directory scan. Release checks again.

[48 network-isolated fake Slurm trials](evidence/remote-identity.jsonl)
compared three builds. On ten damaged cases per build, extra submissions /
releases were 6 / 4 at `d00827bf819a`, 10 / 10 at `24496ea6077e`, and
**0 / 0** after the fix. All ten final refusals made zero calls to fake SSH
and left the evidence untouched. All builds allowed both different-job
controls and refused all four duplicates with healthy or repaired records.
A separate restart test kept a job on hold, released it after repair and
still honored an explicit stop during damage. This checks local decisions,
not a real cluster. A controller cannot count jobs that left no record or
whose entire directory disappeared. It also cannot assign a broken record
to a machine reliably: submissions elsewhere can be blocked until repair.

### Forget during a final attach save

[Lock ordering checks](evidence/attach-lock.csv) used a real binary, fake SSH
inside a networkless sandbox and a barrier immediately before opening the second
record lock during attach. The first save is best-effort. A completed concurrent
forget caused a spurious ENOENT in all three baseline trials. With `ef0821fe4d27`,
the absent directory plus retirement marker stopped the late save in six of six;
no directory returned. Removing only `run.json` instead kept all six damaged
directories and failed the save rather than recreating a record. Six untouched
controls completed normally. The fixture command ran once per trial, not again on
attach. This does not test a shared filesystem or a real scheduler.

### An interrupted first observation

The stricter inventory also made an existing race costly. A failed initial
write could leave a visible directory without a record, blocking later
submissions. At `26071517def4` the first event and record are prepared
under a private non-run name and published together without replacing an
existing directory. Forget moves the directory out of view before removing
files. Refresh refuses to recreate a record inside a damaged directory.
The held-job regression also caught a local inventory error being saved
as a machine failure. Background recovery now backs off on transport or
timeout failures, not a local inventory refusal.

[Eight disk-full injections](evidence/remote-publication.jsonl) at first
event or record sync. No initial submission in either version. Partial run
directories went from 4/4 to 0/4 and a later independent fake job from
0/4 to 4/4 released. [The 48-case identity test](evidence/remote-retained.jsonl)
still observed zero extra submissions or releases in all ten damaged
cases on the new build. A process death can leave hidden staging files;
this is not a power-loss guarantee or a repair for older damaged records.

Some filesystems can rename directories but reject the exclusive flag.
[24 simulated syscall results](evidence/rename-injected.jsonl) reproduced
six refused starts with that limitation. At `afa34f800ce5`, all six started
and released once; all six duplicate attempts were refused. Existence,
permission and I/O errors still prevented all six starts. This is not a
measurement on NFS. On the fallback, a non-OMS process can create an empty
directory between the absence check and rename. A populated directory
cannot be replaced, and OMS starts still hold the request ID claim.

## Idle agent and collection queries (2026-12-27)

New reference `f65c351f05a9`, distinct from the December 26 comparison.
The Agent Hub previously issued 61 `agent.list` requests in a simulated
minute on the empty agents tab (including opening). The regression now
observes 8–12. Unchanged idle lists wait 1, 2, 4, then at most 8 seconds;
local start and completion notices still wake the list immediately. An
external process sends no such notice, so the worst idle discovery interval
increases to 8 s. Active runs still use 1 s. This is a mock clock test,
not an idle CPU measurement. `tool_search` and read-only LSP calls no
longer ask the HUD to inspect the working tree. Apply, undo, shell and
unrecognized tools can still change it.

[Phase-query measurements](evidence/idle-collection.jsonl) compare two
Linux debug builds, not release performance. Four fake SSH hosts each ran
five small commands. After successful collection, remove the required file
from each local copy, leave 12 partial files, and clear the read markers.
Query the same repository over `machines.status` while the receipts are
still within backoff, then mark all 20 read and repeat. Both arms returned
all 20 IDs and did no SSH during measurement. Alternate order, discard three
warmups per arm, retain 21 timings, use nearest-rank p95. Syscall counts
come from a separate `strace -f` launch, initialize and one query. No
scheduler, model, credentials or real remote equipment were involved.

| State | Build | p50 / p95 ms | openat | statx | read | getdents64 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Retry not due | reference | 59.12 / 85.40 | 6096 | 19989 | 2876 | 9270 |
| Retry not due | `f1f56fa46cfa` | 8.05 / 10.29 | 191 | 249 | 316 | 20 |
| Acknowledged | reference | 40.96 / 43.80 | 2132 | 6729 | 1116 | 3102 |
| Acknowledged | `f1f56fa46cfa` | 7.47 / 7.78 | 171 | 189 | 276 | 20 |

This measures avoided scans, not faster transfers. The run and project
locks, capacity check at transfer and per-attempt validation still apply.

### Due retries with and without local room

[Debug samples](evidence/due-collection.jsonl) compare `6dc763d8a95b` and
`e9cefd1e4693` on four fake SSH hosts, five runs each. Each retry lacked
one required file; a verified log remained in place. Each run also had
12 partial files from another attempt. The full case added a separate
10 GiB sparse partial. Restore manifests and missing files, not verified
logs: copying the latter changed their identity and invalidated an early
fixture. Alternate arms for six rounds, drop the first, trace separately.

| Case | Median ms | Maximum ms | statx | getdents64 | SSH per arm |
| --- | ---: | ---: | ---: | ---: | ---: |
| Due | 2,143.812 → 2,090.145 | 2,568.722 → 2,580.615 | 17,139 → 9,859 | 7,942 → 4,264 | 20 |
| Full | 69.487 → 16.575 | 82.955 → 16.963 | 7,969 → 792 | 3,942 → 226 | 0 |

All 20 records returned, with correct file contents when there was room,
no replacements of verified logs and no immediate retry. The benefit is
fewer scans, especially when full, not faster network transfer. An earlier
variant (`11be547b3`) instead raised the full median from 69.680 to 108.232 ms
in its own pair. The retained version shares only the plain SSH preflight
within one lookup. The actual transfer rechecks under both locks. Slurm
retains fresh per-job checks before scheduler contact; no real job submitted.

## Release cross-check and observed routing (2026-12-27)

[125 conditions](evidence/release-bb47df6c70a2.csv) compare `f65c351f05a9`
with intermediate main `bb47df6c70a2` before route paging and the rotation
guard. Of 125 paired median time ratios, 67 were below one. This is not a
consistent speedup. For 100,000 files and one matching previous run, clean
and untracked lookups each used three Git processes and zero SSH calls on
both builds. Clean p50 rose from 45.776 to 51.547 ms; with an untracked
file it rose from 47.752 to 55.317 ms. On a 100,000-row mixed ledger the
plain route RPC p50 went from 35.102 to 36.317 ms, p95 from 48.537 to
37.284 ms. These synthetic cases are not live remote or model trials.

[Four dry previews](evidence/observed-ranking.csv) on `e2a7c370505d` used
real retained local history. The ranked write routes for Codex, Claude and
AGY had 26, 5 and 54 applied runs, but respectively 0/1, 9/9 and 3/3
explicit acceptances among accepted or rejected results. Counts of applied
and judged work may overlap. Neither a generic request nor adding `bugfix`
supplied two exact, sufficiently judged write routes. The read-only previews
also lacked comparable pairs. No advisory rank was reported. These are not
matched outcomes, and give no evidence that reordering would improve quality.

## Retaining worker history for routing

On 2026-12-26, `scripts/route-bench.py --baseline OLD --candidate NEW --repeats N`
compared Linux release builds from 1dcba85dc and the same tree retaining each
settled run in its original allocation. Two batches (N=5 and N=6), alternating
order within each, used isolated fake CLIs, real RPC servers and synthetic
ledgers. No live model. Medians of the 11 observations per side, 100,000 rows:

| RPC | Sampled peak RSS (MiB), before → after | Elapsed (ms), before → after |
| --- | ---: | ---: |
| route.resolve | 104.71 → 67.15 | 123.86 → 127.74 |
| route.resolve with details | 149.42 → 101.78 | 131.06 → 122.72 |
| usage.summary | 123.82 → 99.16 | 104.58 → 92.25 |

This reduces memory pressure, not every latency. The plain route was slower at
100,000 rows. With 1,000 rows, detailed routing took 1.76 → 2.11 ms and used
16.99 → 16.42 MiB. RSS is sampled from `/proc`, not a heap allocation count;
the same servers handle successive calls and retain allocator pages. The
benchmark checks route validity and group totals, not decision quality.

## One HEAD for a dirty history lookup (2026-12-28)

The dirty path discarded the commit seen by `status` and compared against
a later `log -1`. An empty commit injected between the two still produced a
match at `d00827bf819a`. `e2016db25239` passes the observed commit into the
projection, retains the post-snapshot HEAD check and refuses that match.
Only preparing a transfer needs the commit tree and date. The test now gives
the injected commit its own author and checks that it actually ran; previously
a missing Git identity could also make the test pass. Moving away and back
between observations is not detected.

[Alternating release runs](evidence/dirty-head.csv) saved one Git process per
dirty command lookup: 2,272 → 2,080 over 192 timed calls per build (−8.45%,
short of 30%). Clean stayed at three. All 504 lookups including warmups
matched the expected snapshot decision. Pooled dirty time fell 37.113 →
36.414 s; median 135.94 → 130.21 ms, p95 **rose** 460.54 → 464.12 ms.
Median improved in 17/24 dirty cells, p95 in 15. At 100k files, staging and
then reverting a change on disk took 416.82 → 444.06 ms median. Each
`jobs` invocation still queried one fake SSH endpoint; this is not the
SSH-free `machines` benchmark or a network timing.

### Private changes and the remote tree (2026-12-28)

If the only changes are private edits that would stay here, `jobs --command`
can compare the remote tree with HEAD. This does **not** apply to a local
benchmark or a transfer. The first version (`77c54fbbbe98`) missed a sparse
deletion: a new private file replaced a tracked directory hidden by Git. An
independent review also found that a newline in a subdirectory could abort
the lookup. Both were reproduced against the binary. `80e2bf33486a` handles
multiline prefixes and checks new private root names against the observed
commit. Any collision, nested new file, ambiguous state or over 32 new
names falls back to projection. Both paths still recheck HEAD.

In a [new alternating comparison](evidence/private-head.csv) against the
same baseline, dirty Git calls dropped 2,272 → 1,504 (−33.8%) across 192
measured pairs. Clean remained three calls. **The mix matters**: private
cases contributed 640 of the 768 saved calls. The other four dirty cases
still needed ten instead of eleven. All 504 decisions including warmups
matched. Pooled dirty time 31.98 → 26.26 s, CPU 49.54 → 42.50 s, median
112.30 → 93.20 ms and p95 397.75 → 315.14 ms. Median improved in 17/24
dirty cells, p95 in 19. Index deletion time rose 4.77 → 4.93 s in total;
clean median rose 79.83 → 80.94 ms. Shared workstation with other checks
running; timings are not an estimate for an arbitrary project.

## Comparing earlier copies without preparing a transfer

For one previous run of the same commit, `oms machines` used 13 Git processes
on a clean tree and 15 with one new file at ac2bc6894. At 53b306d54 the same
queries use four and three respectively. There were no SSH connections during
lookup. These are release binaries, a local Git wrapper counting calls, one
fake SSH run per repository and six warm samples after a first invocation on
one Linux workstation. Values are medians in ms under variable background load.

| Files | Clean before | After | One new file before | After |
| --- | ---: | ---: | ---: | ---: |
| OMS | 20.55 | 7.83 | 24.02 | 6.22 |
| 300 | 20.17 | 8.77 | 24.85 | 6.73 |
| 2,000 | 26.77 | 15.73 | 37.86 | 12.66 |
| 20,000 | 45.86 | 18.00 | 56.34 | 17.14 |
| 100,000 | 122.35 | 48.03 | 159.59 | 46.19 |

Worktree status, object IDs and a second HEAD read protect the clean comparison.
Ambiguous edits still pay for a snapshot. A later guard also uses that fallback
when a staged deletion appears alongside an untracked file of the same name.

## The web server and what it costs without it (2026-12-29)

`oms web` built with the feature at 918f1a748, release, one workstation (20 cores, load 1 to
3), a private synthetic store, no model and no other machine. Data:
`docs/evidence/web-server.jsonl`, made by `scripts/web-bench.py`.

| | 30 projects, 1,000 runs | 100 projects, 3,000 runs | goal at 30 |
|---|---:|---:|---:|
| overview from a snapshot older than 2 s, n = 12, p50 / p95 | 37 / 54 ms | 82 / 90 ms | 200 ms |
| overview again at once, n = 100, p95 | 0.2 ms | 0.7 ms | 50 ms |
| memory (RSS) after 600 requests | 19 MiB | 28 MiB | 50 MiB |
| CPU without a page, 60 s | 0.0% of a core | 0.0% | 1% |
| CPU with five open pages, 60 s | 0.4% | 0.9% | |
| programs started while nothing changes, with none or five pages | 0 | 0 | 0 |
| a changed record until five pages are told, n = 10 x 5, p95 | 0.8 s | 0.8 s | 1 s |
| a page of 64 KiB out of a 100 MiB log, first or last, n = 100, p95 | 1.4 ms | 1.2 ms | |
| 50 runs at work of which 25 change a second, five pages on that log, 60 s: CPU | 4.4% | 8.8% | |
| the same: memory / overview p95 once a second | 22 MiB / 52 ms | 34 MiB / 95 ms | 50 MiB / 200 ms |

Telling the pages took 8.8 s before for a run that had ended already, first in every store and
then only in one of more than 2,000 runs, where each ended one was looked at every 10 s. Now
the 2,000 that changed last are always looked at every second. The table has the best case:
the run that changed last. An ended run that is not among those 2,000 can still take ten
seconds the first time. The runs at work are records that the measuring program rewrites, not
agents. While runs change and a page is open, each new overview asks tmux once for the
sessions, about once a second. The page loads 44 KB of script (gzip, goal 300 KB); there is no
other request to the network.

For 70 minutes about 20 synthetic runs changed all the time and six pages came and went
(`docs/evidence/web-soak.jsonl`, 918f1a748, 30 projects): 9,626 requests without an error, 8,694
runs made, 524,994 events, 490 connections closed and opened again. Memory was 21.9 MiB after a
minute and at the end, open files 21 to 23, threads at most 5, p95 of a minute at most 56 ms,
the slowest answer 82 ms, CPU 4.4% of a core. tmux was asked 3,938 times.

Without the feature the same source at 1517466bc was compared with `main` at 2d94178a6, three
rounds of 15 in turns (`docs/evidence/web-cli.jsonl`). `--version`, `machines` and `projects`
over 0 to 10,000 runs differ by -5% to +6% at the median of the rounds, in both directions,
and single rounds by more: no regression above the noise, and no proof of the goal of 5%. Peak
memory of `--version`, `machines`, `projects` and `agents` in an empty home is 5.3 to 8.5 MiB,
and 5.7 to 9.2 MiB on `main` (median of 3 each).

Again at 869423843 against `main` at 932245838, each command of one build right beside the same of
the other, in random order on one core, an empty home, n = 200 to 400 pairs: `--version` takes 0.62
instead of 0.61 ms, `machines` 1.53 instead of 1.50, `projects` 0.87 instead of 0.84 and `agents`
0.88 instead of 0.85. The median pair differs by 0.02 to 0.04 ms, 2.5 to 4%: slower, and within
the goal of 5%. The last build, 19cebe795, was 0.03 to 0.06 ms faster than the same `main` in the same
comparison: the sign changes from build to build, so no difference is shown. The binary grows from
15,034,568 to 15,819,368 bytes; the web adds 1.8 MB more where it is asked for.

The server at b625545d0, with conversations and all other pages, beside the long run below: an
overview from an old snapshot p50 / p95 32 / 42 ms (n = 12), 20 MiB, 0.0% CPU without a page
and 0.2% with five, a change told after 0.8 s (n = 50). At 0a995de78, on a busier computer: 43 / 55 ms,
20 MiB, 0.0% and 0.5%, 0.8 s, and with 50 runs at work and five pages 3.5% CPU and 23 MiB.

In headless Chromium 67 checks at the six sizes from 1920 x 1080 to 360 x 800, light and dark,
found nothing wrong: every view, live output, a restart of the server, hostile text, and runs of
fake providers. The same 67 checks passed in Firefox and in WebKit (Playwright 1.60,
headless Linux builds, so not Safari itself). Not measured: a phone.

Tailscale Serve refused the web's Unix socket without root ("Serving a path or Unix socket requires root").
Without root the client of the user serves instead ([evidence](evidence/web-serve.jsonl)). On a shared
server with a `tailscaled` of the user's own, `oms web --tailscale` had port 443 in its settings
while it ran and nothing after `oms web stop`. Another computer of the tailnet got the page, no data
without a login, and 421 by any other name; that went over a second mapping without TLS, as the first
request over TLS would have put the name of that server into the public list of certificates. On this
computer, where Tailscale runs as root and no operator was set, the client was refused, no setting
changed, and OMS said so. What happens when OMS or the client is killed was tried with a stand-in for
Tailscale only.

Since then the user has used it on this computer through the real Serve. On the evening of 2026-12-29 the action
log held, from the tailnet, at least 26 messages that Pi got, one verdict and one opening of a Pi that was there already, and
no action without a known result. It does not say which device sent them, and looking at pages is not in it.

### Three projects with real sessions and workers

One workstation, a private home, three disposable repositories, three Pi sessions with a local
Qwen4 as main model and workers, no model outside the computer
(`docs/evidence/web-live.jsonl`, the sessions at 1517466bc, the browser at 918f1a748). Each Pi
got the same words: start two agents, one to read and one to write. Each reported the codeword
of its own project, and none that of another. Then six workers ran at once. From the page one
was cancelled, one patch applied and one rejected; only the project of the applied one
changed. After 30 changes of project, closing the page and coming back, the other five workers
had ended and the Pi sessions were there. A new run was on an open page after 0.3 to 0.4 s (n
= 6). This shows that the parts work together and says nothing about how well a model chooses
to delegate: it was told to.

### A long run with real sessions

For 75 minutes three Pi sessions with the local Qwen4 worked in three projects while a program asked
for every page and followed two event streams (`docs/evidence/web-long-run.jsonl`, b625545d0). All 98
messages from the page ran once. The program counted 97 answers as right; it read one too early.
63,921 requests had no error, p50 0.8 ms, p95 7.3 ms, 50 ms at most. The server was started anew after
15 minutes. Of the new one the memory was 14.9 MiB after 5 minutes, 18.6 MiB after 15 and 18.5 MiB from
then to the end; it had 18 files open, 15 at the end, and no process was left behind.

Two Slurm jobs of eleven minutes on a real cluster (CPU, one after the other) ended with success. While
the first ran, the main did two other tasks and did not ask about the job once. It got one notice at the
end with the files fetched, and said nothing by itself until it was asked. The second went on after
its Pi was closed. After a restart of the server the old login was refused and the sessions were
there; after a SIGKILL of a core all three projects answered. One trial of each.

Once more with 0a995de78 (`docs/evidence/web-chat-live.jsonl`, the last lines): the main sent a job of
eleven minutes away, had two other tasks done after 14 s and did not ask about the job. When it ended the
main was told once and named the right checksum of the result by itself. Here it had put `oms attach ID` in
the background, as the answer to the submission said then: that build told nobody without it. Since 550a807b3 the
Pi session that started the run is told by itself.

### Browsers without a login at the same time

The server ends the oldest connection without a login when there are too many. The limit was 12, and one
browser takes 6 at once, or up to 11 through a proxy that speaks HTTP/2 as Tailscale Serve does (a stand-in
made for this). With two browsers behind it 1 of 144 openings stayed at "Loading" for ever, and with four
direct ones 6 of 201. With the limit of 48 since 0a995de78 none did: 489 openings by four direct ones, and 123,
233 and 402 by one, two and four behind the proxy. This was not tried behind the real Serve.

### Talking to Pi from the page

Three Pi sessions in terminals of a private home, the local Qwen4, headless Chromium
(`docs/evidence/web-chat-live.jsonl`, build 0a995de78). All 28 checks passed. Words from the page and
words typed in the terminal went to the same session, and each saw the other's. Three orders that
were sent at the same time stayed in their own projects. The answer was on the page while it was
written, first after 0.3 s. Pi went on while the browser was closed, and a second browser of a
phone's size had all of it. The same message id sent five more times gave one run. Stop ended the
turn and its command, not Pi. Twenty seconds of looking at three conversations asked the model
nothing: a counter of the model server says so. New words were on the page after one to two
seconds, not within the one second that was the goal. One trial each.

A Pi at work is now asked three times a second instead of once (the same file, the last lines). In the
rig of the browser check, with a Pi made up for it, words of a Pi at work were in the page 0.30 s
later at p95 where it had been 0.98 s, n = 24 each. The first words after an idle Pi did not change:
0.95 s at most, n = 7 each. An idle Pi is still asked once a second. For a session in a terminal the
page's reads also start `tmux list-sessions`, up to three a second while its words change: 1.7 ms of CPU
each, the mean of 200 calls with one session.

The browser check of the repository (`scripts/web-check.mjs`: conversations, questions, messages
whose fate is unknown, a lost server, long texts, all states at six sizes, light and dark) passes in
Chromium, Firefox and WebKit (Playwright's headless Linux builds). It is against a Pi made up for
the test; the runs above are against the real one.

### Remote runs that nobody waits for

A cluster login node over real SSH, the real systemd user timer, no Slurm job, the client
killed after 20 to 25 s each time (`docs/evidence/remote-unattended.jsonl`). A command of 326
s went on, and the timer brought its 1.06 GB in five files, each with the checksum of the
original, and then ended. In a second run the SSH connection of the timer's fetch was killed
at 103 and at 403 of 700 MB: the same look connected again and went on, and the file has the
checksum of the original. A file that was damaged here afterwards was named and not
overwritten; once moved away by hand it came again, alone, in 6 s. A command stopped from the
page was gone there 1.3 s later. A Slurm job and a requeue follow below.

On the same computer a rootless `tailscaled` runs with a socket of its own and no system
daemon. With both named in `[network.tailscale]`, `oms machines --discover` listed the 8
devices that the daemon's own CLI knows, and a path without a socket was named instead of
asking another (`docs/evidence/remote-tailscale-user.jsonl`). Twenty pings to each of the three devices that were on began over a
relay (median 66 to 69 ms) and changed to a direct path (median 1 to 2 ms), with none lost. OMS has no
part in that choice; no command of OMS was timed over a relay.

### A real Slurm cluster, CPU only

One small job at a time on a CPU partition, with limits of its own in a private configuration
(`max_gpus = 0`, `max_jobs = 1`, `max_hours = 1`), build `918f1a748`. One trial each, so this shows
that a path works and gives no rate ([records](evidence/remote-slurm-live.jsonl)).

- Nobody waited: the timer fetched four files with equal checksums and ended itself.
- The same request id sent twice, and an answer of `sbatch` that was lost on the way, each led to
  one job.
- Refused before any work: a time over the limit, a partition that is not allowed, a dataset version
  that is not registered, and on the node a missing program and a missing GPU (exit 78).
- A cancelled job was CANCELLED, and the second cancel was refused. Of a failed array only the failed
  index ran again. A requeue in the middle was followed as the same run to its end.
- A job sent without OMS was listed, its stop was refused, and it ended by itself.

No GPU job was sent.

### Power loss on either side

Two virtual machines, one with OMS and one with sshd and Slurm 23.11 on one node, `kill -9` of the
virtual machine as the loss ([records](evidence/remote-power-loss.jsonl)). The disk there was ext4 that
commits every 5 s. Before is `918f1a748`, after is `60b4b2443`; each try had a new copy.

| Loss | Before | After |
| --- | --- | --- |
| there, 1 to 5 s after a command began | 9 of 9 "running" for ever, `attach` never ended, `--stop` refused | 7 of 7 lost, and so at 0.3 and 10 s |
| there, 1 to 5 s after `sbatch` took a job. Slurm ran it again by itself after 5 s; before that it kept it on hold until it was let go by hand | 3 of 4 COMPLETED with exit 0 **without their work**; Slurm never ran the fourth | 5 of 5 did it, one of them after 0.3 s |
| there, then `attach --stop` of a job whose files were empty | 2 of 2 refused | no such files; 4 of 4 cancelled |
| there, then the next commit of the project | 11 of 15 refused; three more, in a repository that the new build had set up, ran | 22 of 22 ran |
| here, once the command began there | 4 of 5 followed by nobody | 5 of 5 fetched with nobody there |

A file that was not yet on the disk is there after a loss with nothing in it, and a batch script of
nothing ends well. An earlier series had one more such job, and two copies that stayed whole. The
next commit fails because of the project's Git repository there: a ref to an empty object refuses
every push. The new build also mended one that a loss had damaged under the old build.

To write the copy to the disk first adds this to each start, by the medians of 7: 0.12 s with 8
files and 0.16 s with 3000, and 2.0 s and 2.6 s while another program there wrote as fast as it could.

Checked once more with the new build, one trial each, all with equal checksums and nothing run
twice by OMS: a restart here during a run and a Slurm job, two losses here during a transfer of
400 MB, a restart there during two runs (both lost), and a loss there 50 s into a Slurm job, which
Slurm ran again.

The repair of a repository of which only one object was emptied, and what is done with a run whose files
were emptied by an older build, came later. `89b98302d` has them: 9 of 9 more losses and restarts went as
in the column "after". No loss there left such a run or repository, so only the tests with the real script
show these two.

Not covered: what the command itself writes. A run that had ended 12 s and 32 s before a loss was
lost, and its small result files came empty in a collection that is called complete. In a virtual
machine the host keeps what the disk was told, so nothing here shows how a real disk with a cache
of its own behaves, and NFS and Lustre were not tried. After a loss `sacct` can show a job as
RUNNING for ever. The builds of this series counted it and refused new jobs; those of the next do not.

#### Jobs on hold, and jobs that Slurm forgets

A second series with two such virtual machines, Slurm 23.11 with accounting, one node and the
installed timer ([records](evidence/slurm-power-loss.jsonl)), 401 submissions in all. The builds are
`415d7197b`, `550a807b3` and `67ddb6f63`, and `58f94f73b` for some of the killed clients. No build had
all of the cases.

| Case | Result |
| --- | --- |
| Power loss there 1 to 5 s after `sbatch`, 54 jobs, accounting not repaired | Slurm kept 21, brought 7 back on hold and forgot 26. Of these 23 ended as lost after 166 to 435 s, and **3 as a success** that was another job's |
| Client killed before the release, a timer runs | 12 of 12 released once, 125 to 140 s after the launch |
| The same, no timer runs | **14 of 14 stayed on hold** until the user submitted something else |
| Power loss here around `sbatch` | 10 of 10 that Slurm had were released once; 2 had never been sent, and were told as that |
| Tick killed, or power loss here, between the note of a release and the release | 19 of 19 released once |
| Power loss there at that point | 8 of 8 on hold again and left to the user, as intended |
| Job in a partition with `Hidden=YES` | **5 of 5 called lost while they ran**. `f1441eb4b`, from before, followed the one that was tried |
| User holds a job on top of the hold of OMS | 7 of 7 released by the timer: Slurm shows no difference |
| User releases such a job and holds it again, no look between | **7 of 7 released by the timer** |
| User holds a job after OMS released it, or after a look saw it free | 10 of 10 left alone |
| Controller restarted, down for 300 s, or slow | no run wrongly lost. While each `squeue` took 25 s **no job on hold was released** |

OMS submitted nothing twice and released nothing twice, and it cancelled only the 28 jobs that its
client refused right after their `sbatch`. 13 jobs that Slurm started a second time all ended as a success.
The extra disk sync before a release could not be measured: 682 ms with it and 687 ms without from the
answer of `sbatch` to the release, by the medians of 7.

What is in bold was fixed after these builds. **The fixes were not tried in that lab, only with the
stand-in Slurm of the tests**: a submission starts the timer before `sbatch`; `squeue` is asked with
`-a`; a number that Slurm gave again brings nothing to the run before; the timer leaves a job alone
whose `AccrueTime` shows that it was free; it uses the look that it has just made, so that a slow
`squeue` is waited for once; and looks less than a minute apart count as one towards lost. By hand,
`AccrueTime` was set in 5 of 6 tries some seconds after a release, in two of which the job had already
started, and in none of 3 right after one, so the timer can still release a job that its user holds. The source of Slurm 19.05, 23.11 and 25.11 has that
field in `squeue`; it was read there and not asked of a real one. Nor was a federation tried,
where `-a` also lists jobs that run on another cluster of it.

### A reserved GPU beside a model server

An RTX PRO 6000 with 97,887 MiB of which vLLM held 49,516 without a reservation
(`docs/evidence/remote-reserve-gpu.jsonl`). Of three CUDA programs that asked for 18,000 MB
each two ran together and the third waited, and began 1.3 s after they had ended. All three
products equal the CPU's. 60,000 MB was refused with vLLM's PID. After `SIGKILL` of a holder
the next command had the memory in 0.2 s. vLLM's memory did not change; its speed was not
measured. One computer: no GPU machine over SSH was tried.

### A summary is updated by edits (2026-12-29)

At a compaction Pi has the model write the whole summary again and preserve all of the last
one. In 119 compactions of real sessions over five days that took a median of 494 s and up to
12 minutes at the 90th percentile, at a steady 49 output tokens a second: the time is the
length of the text. OMS now asks the same model, with the same login and thinking, for edits
of numbered lines, and puts them in itself.

Three points of one long session were cut again on copies, with the real Pi 1.12.0 and the
whole extension. "Pi" is what Pi had written there at the time.
[Numbers](evidence/summary-edits.jsonl):

| Point | Pi: output tokens | about, at 49/s | Pi: characters | Edits: output tokens | measured | Edits: characters | List price |
|---|---|---|---|---|---|---|---|
| 6th | 24,942 | 509 s | 65,734 | 3,734 | 87 s | 40,364 | 2.38 → 1.52 USD |
| 36th | 35,120 | 717 s | 95,359 | 3,346 | 78 s | 39,908 | 2.74 → 1.45 USD |
| 51st | 29,719 | 607 s | 80,970 | 4,183 | 99 s | 33,779 | 2.35 → 1.34 USD |

Every line of the goal and of the user's constraints was the same afterwards, in all three.
What went was finished work, older results and details of the code that the files hold. The
times include the start and end of Pi. This is one session and one model with three samples;
whether later work goes as well from the shorter summary was not measured. Without a bound on
the new text the model wrote whole sections again and took 251 and 260 s.

### Workers in real use (2026-12-19 to 12-29)

Read from the records of one installation; no model was asked for this. Its ledger has 1,385
agent runs since 12-19: Claude 651, Antigravity 376, local models 247, Codex 87, Kiro 24; 1,345
succeeded, 30 hit their time limit, 591 gave a patch. Trials of models are among them. The
table is of the 207 runs whose records were still kept, as OMS keeps about 200: these began on
12-26, over half of them in OMS's own repository. An earlier version of this section took them
for all of the time.

| | |
|---|---|
| Runs that may write | 106, of which 105 gave a patch |
| Verdict noted by the main | 71 of the 106: 16 accepted, 50 in part, 3 rejected, 2 superseded, nearly all by one session; in the whole ledger 62, 71, 16 and 67 |
| Patch put in by OMS itself | 32; others were taken over by hand or not noted |
| Median and 90th percentile of the time | Claude 71 and 153 s (115 runs), Antigravity 240 and 447 s (68), Codex 241 and 453 s (17), local Qwen4 5 and 76 s (7) |
| Input read from the provider's cache | 85%, 89%, 96%, none known |

So workers are used without being asked for. How often a patch serves as it is cannot be said:
most sessions note no verdict. What the main would have spent without them cannot be read from these records.

### Shell commands of Claude's write workers (2026-12-30)

Of 49 kept write runs of Claude, about 34 told of a command that its CLI had refused, often one
with a shell variable, and many left a test or build unrun for that. With the installed CLI
2.1.358 the same commands were given to one small model under the old settings and the new ones,
in a throwaway repository. Old: the loop with a variable was refused, and a command could read a
made-up secret beside the copy and test that Codex's login was readable. New: the loop, a pipe
and a unit test ran; the logins of Codex (two accounts), Pi, Claude, `gh` and OMS were hidden;
the network was refused, as were writes beside the copy and in the home directory. Without
`bwrap` and `socat` the CLI did not start. Files that are no login stay readable, as before.
This says nothing yet of how much less work has to be done again.

### Four clusters and a request in plain words (2026-12-29)

With the installed build f581f7348, on four real Slurm clusters, each of another version
([rows](evidence/four-clusters.jsonl)): the CPU part of the compute fixture ran on one, its four
CUDA kernels on three, and every result was within its bound. On the cluster with Slurm 19.05
the first try failed, as the default `nvcc` there is 10.1 and knows no C++17; with CUDA 12.8
loaded it passed. One job waited over ten minutes for a GPU.

A new Pi was then asked in Korean to run a program to its end and fetch the results, not on this
busy computer, and to write three lines of a README meanwhile. No machine, command or tool was
named. The main looked at the machines, sent the job to a CPU cluster after 35 s, wrote the
README and answered after 57 s. The job ran 4 minutes. One notice of its end came by itself after
447 s, with no `oms attach` before it; the main then fetched the files, checked their SHA-256
and all 80 rows, and reported. That took 12 requests, 0.24 USD at list price. It is one trial.

### Live checks of the third round (2026-12-30)

[Rows](evidence/live-checks.jsonl), all with real models and a real Slurm cluster, each once
unless it says more.

**Six summaries in a row.** A copy of one long session was compacted at its 2nd to 7th point,
each time on the summary that the edit before had left, with f82fb50a963f. All six were done
by edits, in 71 to 94 s, for 8.44 USD at list price; what Pi had written at these points cost
12.97. After the sixth the summary had 32,333 characters, Pi's 75,048. All of the user's
constraints stayed word for word at every step. One line of the goal changed twice, to name the
request that had come in. Whether later work goes as well from the shorter summary is not known.

**Four plain requests on three arms.** Native Pi, 91473f5c702e and f82fb50a963f, once each,
nothing about workers in the request:

| Task | Native: main input, wall | Baseline | Candidate |
|---|---|---|---|
| v01, a small fix | 11,691, 28 s | 10,860, 20 s | 16,926, 26 s |
| v07, trouble found on the way | 28,740, 49 s | 56,393, 52 s | 56,766, 51 s |
| v08, three packages | 91,289, 140 s | 232,958, 194 s | 154,060, 140 s |
| t48, one cause in a log | 4,263, 10 s | 4,168, 8 s | 6,435, 14 s |

All twelve passed the hidden check of behaviour. On v08 the baseline's new test for one package
did not catch the original fault, so it failed. In nine runs, all but t48, no whole test run on
the final files was seen, so none of these counts as passed. Both OMS arms gave work away only
in v08, to Gemini and to Codex, and used the results; that saved no time against native Pi and took more
input, so **here delegation was no gain**. One run an arm says nothing about a difference
between the two versions. v07 costs twice the input of native Pi without a worker. Its one
`oms_agents` call was most likely the cancel of the forecast that the user withdraws, after a
`tool_search` for how to do that; these rows keep no timeline to prove it. In the rows of this
table `calls` counts tool calls, not replies.

**Held jobs.** OMS was killed with SIGKILL after Slurm had taken a held job and before it was let go.
Once the timer let it go 102 s after the submission with nobody there, once `oms attach` did;
each job started once. A job that the user put on hold after its release was attached for 25 s
and stayed on hold.

**Copies.** The second of two jobs of 25 s found the file that the first had left. After jobs
that ended within a second it got a new copy: a start less than ten seconds before the
question may be a second start, and is not taken as read. The same request id sent twice made
one job.

**Where to compute.** A new Pi was asked in plain Korean to compute 96 seeds into a file; no
machine, command or tool was named. With seeds of 0.04 s it ran them here and was done after
17 s. With seeds of 169 s, "others use this computer too, and soon please", it asked what the
clusters had free and sent 96 CPUs of work to one after 29 s. The job waited 3 s and ran 445 s; all 20
cores here would have needed at least 800 s. The file was here after 537 s. Four seeds computed again here gave the same
numbers. That took 0.22 USD at list price.

But after submitting the main spent four commands on finding out whether it was under `pi -p`,
and then wrote its own program to wait, as the notice named both cases. The notice now says
only what holds in the present mode. Asked again, with seeds of 51 s, the main looked for
nothing, ended its turn, was told of the end after 199 s, fetched the file, checked it and
answered at 212 s. It is one trial before and one after.

### Would knowing the difficulty beforehand help? (2026-12-30)

The question was whether OMS should judge each task first, with OpenAI's Decisions API or the
local model, and choose the worker by that. Installed build 43df6f83747f, real models, each named
([rows](evidence/adaptive-routing.jsonl)). An answer is *right* if what it finally says is right,
or its files are; whether it has just the form that the task asked for is in the rows as `strict`.

| Right, median time | 60 small tasks, may write | 23 small questions (`ask`) | 20 hard questions on this repository |
|---|---|---|---|
| Local Qwen4, low effort | 106/112, 13 s | | |
| Local Qwen4, medium | 116/120, 10 s | 66/69, 8 s | 58/60, 27 s |
| GPT-6 Luna, low | 51/62, 20 s | | |
| GPT-6.2 Sol, medium | 61/62, 22 s | 46/46, 17 s | 39/40, 31 s |
| Claude Sonnet, medium | 62/62, 14 s | 46/46, 14 s | 40/40, 26 s |
| Gemini Neon, medium | | | 40/40, 55 s |

**The tier can be told from the text.** On 40 made-up requests whose tier two readers agreed on,
the local model without thinking was exact on 39, the Decisions API on 35 and the length of the
text on 12. The API gave the same tier in all four rounds. 220 calls: no error, one refusal, 369 ms
in the middle, 1.4 s at the 99th percentile, 85,850 tokens, below 0.01 USD.

**But nothing better follows from it.** Neither judge foresaw where a small model would fail. Of
the ten wrong results of Qwen4 and the eleven of Luna, the tier was no higher than for the right ones
(area under the curve 0.29 to 0.59, where 0.5 is chance), and "would a small model do" gave 0.44 to
0.55. Luna failed on tasks that everybody calls light. And the default models at medium effort
missed one of 124, which leaves little to win by sending work up.

So OMS asks nobody before it chooses, and has no client for that API. Two smaller changes were tried
and dropped as well. The local model first for every plain question: over both kinds of question it
was right in 124 of 129, the models of the plans in 211 of 212 (p = 0.03), more than the two
points that had been set as the limit beforehand. It also wrote its answer in another form than
asked in 26 of 69 small questions, the plans' models in 4 of 92. Medium instead of low effort for the local
model's `fast` work: no sure difference (p = 0.5). `fast` stays on the local model, which did better
there than the small model of a plan.

These are short tasks with an answer that can be checked. Long work, where a failure costs more,
may differ. The 60 tasks and their checks are in `extensions/pi/tests`. The strict check failed
right answers for the closing lines that OMS itself asks workers to write, so every failure of every
model was read again under one rule, by a reader who knew which model it was.

**The main's own choice, on 5eb4d74638.** Three plain requests, native Pi once and OMS twice; nothing
in them speaks of workers. All nine results behaved as asked. OMS gave work away only in v08, three
packages, both times to Codex and to Claude, with accounts that nobody had named. That took 136 and
155 s against 153 s, and 125,730 and 176,530 input tokens of the main against 46,553 (with the
workers 286,131 and 320,806), most of them cached, so
**delegation was again no gain** on a task of this size. In one of the two the
check of a new test against the original fault was killed, so what that test catches is unknown and
the run is marked failed. A whole test run on the final files was seen only for native Pi in v08,
so no OMS run here counts as passed.

### Where the extra input appeared (2026-12-30)

Reference `8034f9f0`, then `068d1305` (the CLI status line). This is a
recalculation from [earlier live rows](evidence/adaptive-routing.jsonl),
not new runs on either revision. Subtract the native run of the same task
from each OMS run of `5eb4d74638`. Worker input is total minus main. Main
cache reads are part of main input. The rows do not separate cache writes,
so the remainder after reads is **not** a confirmed uncached count.

| Task | Main increase | Of it cache reads | Worker input | Total / native | Wall seconds (native → OMS) |
|---|---:|---:|---:|---:|---:|
| v01 | 2,982 / 2,962 | 2,371 / 2,360 | 0 / 0 | 1.22 / 1.22 | 26 → 23 / 24 |
| v07 | 29,480 / 26,019 | 23,892 / 20,781 | 0 / 0 | 2.03 / 1.90 | 46 → 47 / 48 |
| v08 | 79,177 / 129,977 | 68,997 / 118,866 | 160,401 / 144,276 | 6.15 / 6.89 | 153 → 136 / 155 |

In v08, workers accounted for 67% and 53% of **extra** input, not all of it.
In [a different Astra comparison](evidence/incident-followup.jsonl) the
candidate saw the three incident lines on reply 2, asked for workers on 4
and 5, and made 20 requests to native's 10. Of 368,402 extra input tokens,
664 came on the first main request, 123,104 on later main requests, and
244,634 from workers. Main input excluding reads and writes was 9,810 →
19,273. Neither application was a recorded verdict. Seeing an incident line
is not the same as diagnosing it. These records do not identify a particular
request as the start of a jump in usage.

In that comparison's v07 **baseline**, no worker ran; 666 of 25,457 extra
tokens were on the first request, 24,791 later. There was one extra reply
and one search. The [other three-arm run](evidence/live-checks.jsonl) also
had a search in each OMS arm, but not its arguments. The following experiment
isolates a way a single search can increase every later request, **not**
evidence that any of these past searches had those arguments.

**Exact-name search.** Real Pi 1.10 and 1.12, local loopback Chat Completions
fixture, no model or registered machine. On each version, `tool_search` for
`oms_changes` with no limit loaded six declarations. On `339efbc45` it loaded
just the requested one. Compact JSON bytes, once per version and condition:

| What went over the wire | Stock default | Narrowed default |
|---|---:|---:|
| First tools | 5,318 | 5,318 |
| Next tools (unchanged after a read) | 14,778 | 5,957 |
| Tool result message | 3,871 | 418 |
| Extra bytes saved per subsequent request retaining both | — | 12,274 |

In both versions the initial OMS premium in `tests/context.ts` was unchanged:
3,485 UTF-16 units (system 1,008, bash 63, agents 1,277, status 490, Pi search
647). This is not the 10% token goal. The before capture used the parallel web
branch `93b91da28` with the same declarations. The after capture used the
`068d1305` line. The explicit one-result lookup gave the narrow result on
both. Looking up an **already active** `oms_agents` still loaded unrelated
tools. A proposed workaround suppressed an error after blocking the call;
that would give inconsistent execution and transcript records and was rejected.

To reproduce without a model, in `extensions/pi` run `node tests/context.ts`
and `node --test --test-name-pattern='deferred exact OMS|tool_search finds' tests/load.test.ts`.
For the wire sizes use `tests/rig.ts` as in `context.ts`: return `tool_search`
with `{query:"oms_changes"}` on reply 1, `read` of `a.txt` on 2, then `ok`.
Compare `Buffer.byteLength(JSON.stringify(...))` of each request's tools and
second request's last message. Use an explicit limit of 8 for Pi's old default.

**Speed among equal plans.** An offline `route.resolve` test on `068d1305`
let a 15 s vs 3 s difference in documentation work change the first choice for
analysis. `b350c14ee` keeps the original order in that case and still moves the
slow plan back on comparable analysis evidence. It computes the evidence once
per plan, not once for quality and again across categories for speed. Run
`cargo test -p oms-cli --test it only_recent_judged_work_breaks_an_otherwise_equal_route`.
This is a routing regression test, not a measured speedup on live providers.

Release builds with `web`, `068d1305` → `28a05f170`, on one workstation:
19,973,216 → 19,973,408 bytes. Rust source +8 lines and Pi source +10,
no dependency change. `scripts/route-bench.py`'s `fixture`, `process` and
`seed` with three allowed fallbacks, fake providers, two warm servers,
`ask` with `subscription-only`, 24 observations per arm per row, alternating
which went first. Same provider order on every pair in this timing fixture.
Cold starts used a new process, not a cold filesystem. Times in ms:

| Operation | Mean before → after | Median | p95 (nearest rank) | Max |
|---|---:|---:|---:|---:|
| `--json agents`, empty | 1.825 → 1.908 | 1.835 → 1.981 | 2.037 → 2.245 | 2.286 → 2.349 |
| `route.resolve`, empty | .306 → .325 | .331 → .344 | .371 → .425 | .384 → .427 |
| Same with category | .335 → .329 | .348 → .339 | .400 → .414 | .464 → .419 |
| `route.resolve`, 10k plain rows | 11.385 → 11.824 | 10.945 → 10.512 | 13.953 → 16.951 | 15.690 → 17.362 |
| Same with category | 11.452 → 11.204 | 10.796 → 10.808 | 15.473 → 15.522 | 15.544 → 16.277 |

Sampled server peak RSS was 39,227,392 → 38,420,480 bytes. The small
sample shows worse tail times on some paths, including 21% higher p95 on
the unlabelled large fixture. No general speed or memory win is claimed.

### Which costs were actually known (2026-12-30)

Offline replay of the 30 earlier trials at `2d94178a`, **not** a new model
comparison. [Reproduce either calculation](evidence/README.md#replaying-list-prices)
with `price.py`. Both pi-ai versions
reproduced the 45 published rows byte for byte and produced the same separate
`--audit` output. Main API equivalents below use decimal rates before rounding;
worker totals cannot be confirmed. These are neither charges nor measurements
of remaining subscription time. The ledger does not show the monetary cost of
local resources or an unchosen alternative.

| Historical arm, 10 trials each | Main calls | Main USD sum | Mean / median / p95 | Worker rows without writes / without served ID | Passed / final suite confirmed of 8 required |
|---|---:|---:|---:|---:|---:|
| Native | 82 | 1.6394652 | .163947 / .105222 / .348324 | 0 / 0 | 2 / 2 |
| Baseline | 129 | 2.2505124 | .225051 / .144764 / .494534 | 3 / 3 | 1 / 1 |
| Candidate | 140 | 2.2159248 | .221592 / .167765 / .479210 | 5 / 4 | 1 / 0 |

The seven workers priced on the requested model only add .1368758 and
.1669879 respectively. The other eight were missing write counts: no total
in the audit. At v03 the candidate main used 3,360 more tokens than native
but cost .003658 less at list price (4,115 more cache reads). Native v08
repeat 2 used 16,937 fewer tokens than repeat 1 but cost .0032416 more.
These comparisons do not establish equivalent quality. In the five candidate
trials with workers the main made 100 calls against native's 43; in the other
five, 40 against 39. Different work and difficulty can affect both selection
and cost; these are not savings attributed to delegation.

At `a17990d98` a real core and two fake CLIs finished one group while Pi was
busy. An explicit terminal result lookup used to leave a second 1,240-byte
report and a `triggerTurn` queued. Now neither remains. Without that read the
same fixture still delivered one report, as did a failed lookup. This measures
Pi delivery requests, not actual model calls. `60b03b60e` also fixes a separate
priority inversion: a kept reading had earned traffic because its reset was
near. Kept, stale and future readings no longer earn this bonus. No account
was drained to test the boundary.

For the v08 evaluator, the reference boundary assertion on the original
rates implementation took 51 ms. Adding one 100,000-row schedule with
100,000 queries past its end took 15,998 ms; two such cases produced `killed`
at 20,010 ms. The repair exited successfully in 40, 57 and 72 ms respectively.
This reproduces a possible failure, not the cause of past kills. `19e7f18c9`
adds per-package `mutationMs` for attempted phases only. The 20 s limit,
assertion requirement and separate historical grades are unchanged.

### Sharing ranking evidence within one request (2026-12-30)

`a9f623c6b4e3` → `fe12b1a006f9`, release without web. One 28-day evidence
table for the plan and the explanation, discarded with that request. A new
request, even on the same controller, reads new observations. No cross-request
cache. The detailed path used to build the same table twice when ranking used
it. No CLI or RPC has been removed by this change.

Use `scripts/route-bench.py`'s `fixture`, `process`, `seed` and `route_ok`,
three allowed fallbacks, plain ledger, two warm fake-provider controllers.
After `initialize` and `providers.list`, send `route.resolve` for subscription-only
`ask`, with `details` false then true, each without a category then with
`documentation`. Two warmup pairs then 40 measured pairs, alternating first
caller. Three batches, reversing server launch order in batch 2. Matched
provider order, detail ranks and evidence in 960 measured pairs, no errors.
Time in ms (120 per arm per row; p95 nearest rank):

| Rows, path | Mean | Median | p95 |
|---|---:|---:|---:|
| 0, plain | .237 → .237 | .275 → .280 | .322 → .315 |
| 0, category | .209 → .214 | .176 → .173 | .323 → .335 |
| 0, details | .363 → .371 | .323 → .342 | .567 → .556 |
| 0, details + category | .331 → .310 | .299 → .288 | .528 → .401 |
| 10k, plain | 10.813 → 10.507 | 10.585 → 10.313 | 14.054 → 12.854 |
| 10k, category | 10.219 → 10.341 | 9.662 → 9.812 | 13.851 → 14.486 |
| 10k, details | 10.712 → 10.367 | 10.073 → 10.056 | 14.410 → 14.102 |
| 10k, details + category | 11.011 → 10.948 | 10.459 → 10.482 | 14.465 → 14.547 |

For the 240 detailed calls per build on 10k rows: unchanged response bytes
(2,133,360), sampled peak server RSS 37,265,408 → 30,920,704 bytes, sampled
CPU 2,500 → 2,450 ms at 10 ms resolution. Overall peak across all paths was
37,265,408 → 37,302,272 bytes. Binary 15,797,592 → 15,790,216 bytes. Batch 1
alone showed *higher* plain 10k p95 (11.703 → 12.489). No general latency,
RSS or end-to-end cost improvement is established.

### After the tool listing and one read of a review (2026-12-30)

`634155f10` against native Pi, Astra as the main, live, one computer. v07 had 3 native and 6 OMS
trials, v08 4 and 6. The limits were set before the runs: a median main input of at most 45,000
tokens in v07, and in v08 at least 20% below the 165,000 seen before.

| Task | Main input, native | Main input, OMS (median) | Wall time, native | Wall time, OMS | Limit |
|---|---|---|---|---|---|
| v07, one small fix | 24,712 to 28,982 | 30,188 to 77,496 (33,545) | 43 to 45 s | 40 to 79 s | met |
| v08, three packages | 55,899 to 70,656 | 103,372 to 183,408 (139,340) | 124 to 180 s | 138 to 156 s | **missed**: 16% below |

The two v07 trials near 70,000 gave the small fix to a worker. In v08 OMS always used two. Every
trial repaired all three faults. In four of the six OMS trials the added test did not fail on the
original `rates` fault but never ended there, and the grader killed it, so what it catches stays
unknown and those trials count as failed; no native one did that.

**Larger work.** Two tasks of our own, three trials each, no word about workers. `ask` is eight
questions over this repository with proven answers; `write` is six modules from their specifications,
graded by 90 hidden tests. The price is the main's alone, at list prices.

| Task | Native: right, median time, median price | OMS: right, median time, median price | Workers |
|---|---|---|---|
| `ask` | 24 of 24, 58 s, $0.490 | 24 of 24, 62 s, $0.485 | none |
| `write` | 270 of 270, 493 s, $1.238 | 270 of 270, 521 s, $1.636 | 2, 3 and 3 |

So **delegation was no gain on six independent modules either**: no better, 6% slower and 32% dearer
for the main before the workers are counted. `ask` shows that the tools alone cost nothing that
can be seen. Work of hours, or for which another computer is needed, was not compared.
[Each trial](evidence/large-tasks.csv).

**A GPU in plain words.** A CUDA program was to run while this computer's GPU was taken, with no
machine named. OMS found one on another computer in three of three trials, in about a minute
each (58, 62 and 62 s; twice an RTX 3090, once an RTX 4070 Ti SUPER), and every total equalled the
reference that a CPU had computed. The main read 66,717 to 92,963 tokens.

### Ending a stage in a long goal (2026-12-30)

251 compactions were in the user's own sessions, 231 of them in sessions with a goal. A model of
the requests after 2026-12-24 says what a cut at the first end of a turn above 160,000 tokens
would save: 10.8% of the list price with a summary as it is now, 12.8% with a handoff to a new
session. It assumes that work goes on from 45,000 tokens after a summary and 25,000 after a handoff,
and that cached input costs a tenth and output six times as much as fresh input. That is an estimate
and not a trial, and says nothing about what a cut loses. Two points
are too little for a second way of doing the same, so a goal does not hand itself over;
`oms_handoff` stays for when the user asks.

Scheduled agents were not used at all: in 83 calls that set a schedule none had one. Probably that
is because each needed a yes in a dialog that closes after two minutes, though no call tried it.
What runs once needs none now. One live
trial, Astra as the main and Codex as the worker: asked in plain words to have a file checked in a
minute and to end at once, the main set it without a dialog in 8 s and Pi was closed. The check
began on time, found the planted rounding fault, and changed no file. Tool search was off there; a
second trial with it on, as in real use, found the tool first and had it set in 11 s.

## Adaptive execution follow-up: protocol before changes (aac5298c)

Compare native Pi, unmodified main and candidate, alternating order within
account, model, effort, permission, deadline, fixture revision and cache state.
Keep development probes separate from held-out Korean prompts (no agent or
machine names). Use the paired harness and hidden checks; count unsuccessful
runs, retries and missing receipts. Start with 1–3 smoke trials; require at
least five per key arm, ten if noisy, before claiming a win. No paid runs,
quota exhaustion, publishing, or faults on other people's jobs. A shared dirty
checkout is not a clean main baseline.

* S01–05: edit, function, explanation, test and log. Target ≤10% median
  overhead each for time, fresh input and comparable price; no planner turn.
* M01–05 and L01–05: single vs emerging causes, independent bugs/modules,
  tests, logs, dependent changes, debugging and changed requirements. Keep
  quality fixed; target ≥15% time or cost improvement over main, ≥20% time
  for parallel work. Compare direct vs autonomous, recording actual overlap,
  rereads, integration, verdict and recheck separately from worker success.
* R01–10: short/long/parallel CPU, CUDA vs CPU, contention, transfer, queue,
  mixed work, reconnect and reuse. Include preparation through retrieval;
  target ≥30% less fresh main input. No duplicate launch or foreign results.
* C01–10: warm/cold, five cuts, quota boundaries, missing data, fallback,
  model switch, concurrent projects and GPU contention. Separate measured
  spend, allowance, resource occupancy and API equivalent; no invented zeros,
  duplicate notices or lost outcomes. Use fixtures for unsafe boundaries.

Record tool bytes, calls, cache reads/writes, output, first result and final
wall time where available. Measure offline routing at 0/1k/10k/100k rows
separately from live performance. Require the unchanged gate and no new
production dependency. `scripts/size.py aac5298c`: 66,810 runtime Rust,
10,441 Pi TS, 88,332 product, 77,680 test/fixture lines.

### Development smoke, not a release comparison

The checkout changed during the trials. There was no clean OMS control and
no isolated final holdout. Four attempts in a read-only environment ended
before any model request (one deadline and three RPC refusals). Of the 30
live trials, two were earlier dirty OMS probes of v01 and 28 paired Native
Pi with the later dirty extension. `paired.ts` used its own guard, disposable
fixtures, 100 s deadline and no manually warmed cache. This is one run per
model/task/arm; not repeated measurements of a stable build. Both models
ran directly throughout. All 16 completed OMS request ledgers matched Pi's
reported input and output, including failed tasks. These runs say nothing
about the accuracy of delegated or remote totals.

| Main, five simple cases | Graded | Median wall ms | Median fresh input | Median API equivalent USD |
|---|---:|---:|---:|---:|
| Local Qwen4, Native | 4/5 | 4868 | 6991 | unknown |
| Local Qwen4, later OMS | 4/5 | 5716 | 10617 | unknown |
| Codex gpt-6.2-sol, Native | 4/5 | 11795 | 1711 | .005481 |
| Codex gpt-6.2-sol, later OMS | 4/5 | 10520 | 2338 | .0071309 |

These are medians across v01, t01, t02, t04 and t09 **including failures**.
Wall includes the harness's roughly three-second quiet period. Input excludes
cache reads and writes. No local cache reads were reported. Cloud cache hits
varied; the USD column uses the requested model in pi-ai 1.10.0, not an
invoice or a measured subscription delta. The fresh-input target was missed
on both models. In an offline Pi context fixture the extension added 3,539
JSON UTF-16 units before and after a read, not 3,539 tokens.

All six live v01 trials passed hidden checks without confirming a passing
full suite on the final tree. Compound commands are not such evidence. All
four v02 trials passed hidden checks but added package.json or edited the
README outside scope. On t31 the local OMS repair passed in 48,969 ms;
native failed hidden checks in 18,957 ms. Both Codex trials added an
out-of-scope test. No oracle was relaxed. Across seven cases this gives
8/14 Native and 9/14 later OMS, not a demonstrated quality improvement.

Offline, `scripts/route-bench.py --baseline BEFORE --candidate AFTER
--repeats 5` used two dirty release builds with fake providers. For 0, 1k,
10k and 100k plain ledger rows, median `route.resolve` ms were respectively
0.465/0.365, 2.057/2.119, 12.212/13.865 and 156.577/155.159 (earlier/later).
At 100k, median sampled peak RSS was 72,302,592/72,380,416 bytes. Four fake
workers took 1361/1400 ms. Do not attribute these differences to one edit.

Git 2.43.0, synthetic index with one edited train.env, 10 alternating pairs
after warm-up. Compare filtering `git ls-tree -r TREE` in Python and feeding
`update-index --index-info` against `git --literal-pathspecs restore --staged
--ignore-skip-worktree-bits --source TREE --pathspec-from-file=-` on an
isolated index. Check equal `write-tree` results outside the timer. Median
ms at 301/20,001/100,001 entries: 2.38/1.25, 15.92/8.51, 70.84/28.06. At
100,001 entries that step returned 6,800,070/0 bytes of stdout in two/one
Git processes. This measures one filtering step, **not** end-to-end Rust,
Git history, code transfer or remote speedup. No live remote host or GPU
was used for this test.

## Not measured

The quality of Gemini models beyond single runs, Google AI Ultra in Pi (no login),
crossing a real plan limit, `useG1Credits: false` at 100%, a model rerouted by
codex (its notice is parsed from a made-up example), the Hub over SSH, an SSH
connection lost during a turn, edits in a large repository,
more than two requests at once to a local model (the default of 4 is a choice), a change
by an unasked worker that the main model then takes over, and rates over many tasks.

### Natural prompts and first observations

With the same opt-in pilot, `--cases v01,v02,v03` uses Korean prompts for one
exit condition, three separate fixes and an intermittent failure with a log
index. No prompt asks for a worker. The original set of 60 stays unchanged.
`firstResultMs` measures the first successful tool result or completion notice.
`observed` records when a path first appeared in output. Listing a path does
not establish a discovery. Check the worker request and what was learned
before crediting a subsequent delegation.

`strict` includes every unexpected file. In the historical pilot below, `passed`
also accepted certain extra JS tests. `adjusted` retains that diagnostic for
comparison; `addedTests` is not evidence that tests ran. Current `passed`
requires both scope and hidden checks, even when `adjusted` is true.

A single real subscription pilot on Pi 1.10.0 at 15ee71d24 and the early
combined candidate 4a2211f97 ran all three prompts on native Pi, the baseline
and the candidate. All nine met the behavioural checks. Two runs changed the
README and the other seven added test files. No worker started. A separate
simple t01 pilot used 3,985, 6,111 and 6,051 input tokens respectively
(candidate 1553c4439). These observations do not establish a productivity gain
or meet the ten percent overhead goal. Recheck on a larger held-out sample.

## Lightweight execution, after #1282

Start: `9776197a1d43`, the merged tree of `8f0b2465a`. The earlier `aac5298c`
measurements are not its control. Changes were isolated in the same checkout;
no worker, provider, remote job or user data enters the offline benchmarks.

* `660ace4fd`: group the corrected observations by route once per request.
  The snapshot is still request-local. Ten alternating pairs of Linux release
  controllers with fake accounts, populated once per pair, 100k plain rows:
  median first route 154.18 → 136.29 ms, repeated 141.40 → 129.42, category
  138.60 → 126.85, detailed 128.07 → 128.49, two concurrent calls 153.63 →
  129.34, summary 94.75 → 96.06. Mixed first route 46.22 → 40.48. The plain
  first call still read about 34 MB and returned 1,239 bytes. No evidence of
  less disk access or lower peak memory. First here is not OS cold. Reproduce
  with `scripts/route-bench.py --ledger-only --baseline OLD --candidate NEW --repeats 10`
  and `--ledger mixed`; keep individual cases and concurrent calls separate.
* `7bdfc7158`: protocol 6 on Linux with a working bwrap. Ten alternating pairs,
  new processes, median initialize 15.86 → 1.99 ms by deferring the check.
  The first goal probe still took 14.85 ms. This is not Pi startup or model
  latency. Pi still needs its billing and usage policy. The Pi fixture at
  `bfbf21145` still adds 2,232 JSON UTF-16 units both initially and after a
  read (1,037 system, 63 bash, 485 status, 647 search). Stable prefixes are
  not provider cache hits. Run `node extensions/pi/tests/context.ts` with
  `OMS_TEST_BIN` set to the corresponding plain CLI.
* `bfbf21145`: `python3 -I scripts/scratch.py --in-place python3 -I
  scripts/git-bench.py --baseline OLD --candidate NEW --repeats 5` uses
  synthetic repositories only when `--fixture` is omitted. With 100k files
  and 1,000 history entries, a staged edit followed by a different edit took
  11 → 3 Git calls, median 192.3 → 76.3 ms. Undoing just the staged edit on
  disk took 11 → 4 calls, 183.5 → 105.5 ms. The clean case stayed at 3 calls,
  58.8 → 61.9 ms. No SSH in those queries. Separate real-index, submodule,
  private-file and transfer checks are still needed: this shortcut is only
  for display with HEAD as the sole reference and no other change type.

For new `paired.ts` runs a final assistant error, truncation or incomplete
last turn is not a success, even if files happen to pass. A later successful
retry can finish it. Retain failed usage and the unknowns. A compound test
command does not establish a clean suite, even with exit zero. Run the root
suite by itself after the final edit. A signal or assertion is not, by
itself, proof that a mutation timed out.

**Fixture break after `8e74a7207`:** `v01` and `v04` required a positive
pass count from `node --test` on the final tree, yet shipped no tests and
allowed only source edits. Even the reference trees reported zero tests.
Keep those runs, including scope failures, separate from new measurements.
The new starting trees contain one and three public smoke tests respectively.
They pass before as well as after repair; the private checks still reject the
original bugs. Editing the smoke suite or leaving a new file is still out of
scope. A run by the grader never counts as a run by the model. Use the same
fixture revision in every arm; do not rescore a previous attempt.

The first repaired fixture (`6af06da94`) still left the scope and root
command implicit. In one round per task and arm on Qwen4 and Luna, all 12
passed the functional probe but 11 changed files outside the allowed set;
the remaining attempt lacked a confirmed full run. Treat this as a separate
diagnostic, not a model ranking. Both READMEs now state the source-only rule
and the final root command. The Korean requests, probes and grading rules
are unchanged. Record a fresh block for this version too.

At `8e74a7207` (Rust identical to `0ecf4cde6`), three paired captures with
`context.ts --tokenize http://127.0.0.1:8000/tokenize qwen4` gave the same
median overhead as `9776197a1`: 572 template tokens before and after a read.
Of those, 162 were Pi search and 143 the status tool. This is not billing.
In one rotated round of `t07,t18,t20,t25,t32,t49` on each of two real mains,
Native / merged / candidate passed 2/3/3 of six on local Qwen4 and 6/5/6 on
Luna. None used workers. Luna's main-only catalogue equivalent for all six
was $0.002503 / $0.003149 / $0.003499, not a bill or a quota reading.
These small samples do not show a general improvement.

### Lightweight execution: #1284 baseline vs `352a0cfb72b8`

Fixed `62e579ee840f` (the tree of `9d7a964769fa`), the same grader, and
rotated Native / baseline / candidate on `t08,t11,t14,t38,t48,v01` once
per main. These are known tasks, not a new holdout. Counts include failures.
Times are medians from Pi launch to settlement; fresh, cache reads and output
are sums over six tasks. All 121 OMS replies matched main receipts. No workers
started. Catalogue equivalents are not bills, quota readings or savings.

| Main | Passed | Fresh | Cache reads | Output | Settled ms | Main USD equivalent |
|---|---|---|---|---|---|---|
| Local Qwen4 | 4/4/4 | 53065/102253/73623 | 0/0/0 | 2861/7073/4060 | 2391/3899/3534 | unknown |
| Luna | 6/6/6 | 11929/14578/17249 | 30205/50429/48215 | 2007/2019/1821 | 13920/14633/14168 | .00249845/.00297159/.00311755 |

Qwen4 failed `t48` throughout. The candidate also went out of scope on
`v01` despite passing hidden checks. Earlier screening at `cef5bb1bb749`
(`t06,t13,t35`, five rounds on Qwen4) passed 15/15/13, including a candidate
process failure without usage and one failed hidden check. Do not pool these
blocks. In the synthetic read/status exchange, deferring status added 35
Qwen4 template tokens and another turn vs direct exposure; it was not kept.

For the non-model comparison use `scripts/route-bench.py --ledger-only
--baseline OLD --candidate NEW --ledger plain --repeats 10` and repeat with
`mixed`. At 100k plain rows the first median was 145.2→149.2 ms and the
repeat 139.2→0.6 ms; only six repeats avoided a ledger-sized read. The
corresponding mixed repeat was 37.4→0.5 ms (eight hits by that proxy).
These are same-second previews in one core, not launch benchmarks. Across
all six cases at 100k rows, read characters fell by 34%/40% (plain/mixed),
not necessarily disk traffic. Empty logs were slower. With `scripts/git-bench.py
--baseline OLD --candidate NEW --repeats 5`, Git calls stayed at 1,026 per
side with no SSH. Neither experiment demonstrates a general speedup.

### Execution efficiency: comparison fixed before changes (#1288)

Pin `827e362ff048` and its grader, not the installed CLI. Rotate Native Pi,
that baseline and the final branch under the same login, model, effort,
permissions and deadlines per block. Use `t06,t35,t48,v01` as **known**
regression probes. Keep unexamined tasks, corrections and explicit fan-out
separate. Do not suggest delegation or machines in natural prompts. Report
scope, final checks, failures and missing receipts before comparing elapsed
time or observed usage. One to three trials are smoke only; repeat key arms
at least five times, ten if noisy. No pooling across revisions or models.

Check input including cache reads and writes against each Pi turn and keep
Pi's own total separate. Count failed attempts and compactions once. Never
interpret catalogue prices as charges, allocation as utilization, or a
shared quota delta as attributable spend. Separate launch, first lookup,
same-core repeat, and end-to-end delivery. Use the existing route, Git,
web and paired probes. Remote tests use only synthetic inputs, short jobs
within registered limits, fixed replay keys and independent result checks.

### Plan identity and continuation (#1300 baseline)

Use the comparison above with `18975e57f5dd` (before the worker acceptance
contract) as both baseline and grader. Keep that comparison separate from
integration against `be8b1c46b9c9` (#1297). `110abe087ea5` was the initial
candidate; `d7cbcdbc7b3f` includes the later goal and accounting corrections.
In the initial Luna comparison the five small cases t01/t02/t04/t06/t09
all passed in all arms. Median time through grading was 9.787/10.312/10.461 s
(Native/baseline/candidate), total input excluding cache 7285/12876/16261.
In t09 both OMS arms searched for tools, and the candidate also asked for
status. Reducing the initial schema did not reduce overall input here.
In t35/t48/v01/v02/v04 each arm passed four of five. None of those thirty
trials launched a worker. Do not mix forced delegation with these outcomes.

For AGY, compare step deltas to the change in **conversation** totals with
an unchanged login and session. Check the initial result, a correction, a
fresh equivalent request, then change the input and require a new read.
On five Gemini read pairs at `713125a7b6fb` the correction used 65947 input
including cache versus 127031 for fresh requests; all ten passed. Both
write corrections started a different provider session; one cost more
input than the initial implementation. These are neither quota debits nor
an estimate for automatic delegation.

Reuse `scripts/route-bench.py --baseline OLD --candidate NEW --ledger-only
--ledger judged --repeats 10` under `python3 -I scripts/scratch.py --in-place
python3 -I`. This uses the same synthetic sizes, counters and rotating order
as plain/mixed. Each five rows must leave two patches and one rejection,
not an adoption. At 100k rows median initial route resolution was 65.2/71.8 ms
and same-core repeat 1.55/1.46 ms (baseline/`d7cbcdbc7b3f`). Both repeats
read one pipe request, not the ledger. In 20 alternating pairs isolating
only the proposed combined verdict/application map (`110abe087ea5` vs
`d34d49f89d80`), first lookup took 73.85/77.08 ms and summary took
134.14/144.96 ms. Dropped that change; kept the test and benchmark. Keep
timings separate from the admission integrity tests.
