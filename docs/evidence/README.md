# What was measured, December 26–27, 2026 (KST)

The reference is `1326f1c0f876`. The runs below used **different candidates**.
They cannot establish the combined effect of the final main branch. Identifiers
of unpromoted trials refer to archived local builds, not release tags.

## Paired coding tasks

[ordinary.jsonl](ordinary.jsonl) contains all 144 measured cells behind the
[paired evaluation](../evaluation.md#b8-144-live-trials-36-blocked). One row is
one arm of one `(task, repeat)` pair. The 36 blocked remote cells have no
measurements. `revision: null` identifies native Pi. In each arm 45/48 passed
strict grading. The trial (`1c59798ba579`) was **not** promoted. No worker
started. Do not infer a zero cost of a successful delegation from this sample.

- `main_input` includes reads and writes of cache. `all_input` includes workers.
  Do not add cached tokens to either. `requests` counts assistant replies,
  `calls` counts tools, `repeatedReads` counts repeated literal read paths.
- `firstResultMs` is time to the first tool result, **not** a verified solution.
  `settledMs` ends at Pi settlement and `wallMs` includes process overhead.
  `extra_paths` is a count, not a list of filenames. There is no prompt, model
  output, private path or endpoint in this file.

The trial used more input than Native in **48 of 48** matched cases. Compared
with the OMS baseline, it used less in 25, the same in one and more in 22.
The larger increases outweighed the savings: +46.71% total input vs Native,
+2.09% vs baseline. Settlement was faster in 19 and 24 cases respectively,
but total time to settlement rose 7.38% and 1.96%. This is a paired
observation, not evidence of a productivity gain.

To audit completeness and paired counts without invoking a model:

```bash
python3 - <<'PY'
from collections import Counter
import json
rows = list(map(json.loads, open('docs/evidence/ordinary.jsonl')))
assert len(rows) == len({(r['task'],r['arm'],r['repeat']) for r in rows}) == 144
assert Counter(r['arm'] for r in rows if r['strict']) == dict(native=45,baseline=45,candidate=45)
for arm in ['native','baseline','candidate']:
    group = [r for r in rows if r['arm'] == arm]
    print(arm, sum(r['all_input'] for r in group), sum(r['settledMs'] for r in group))
index = {(r['task'],r['repeat'],r['arm']): r for r in rows}
trial = [r for r in rows if r['arm'] == 'candidate']
for ref in ['native','baseline']:
    for metric in ['all_input','settledMs']:
        delta = [r[metric] - index[r['task'],r['repeat'],ref][metric] for r in trial]
        print(ref, metric, 'fewer/equal/more', sum(d < 0 for d in delta),
              delta.count(0), sum(d > 0 for d in delta))
PY
```

### Offline remote fixture, not part of the live matrix

[Two separate rehearsals](offline-broker.jsonl) tested the transport and the
Pi interface. Neither used a model account, external SSH, Slurm or a GPU.

* A networkless `bwrap` ran release `95efeec80b56` with synthetic HOME, Git,
  `tests/fake/ssh.sh` and `tests/fake/slurm.sh`. For slot *s* = 1…4, input
  *i* = 0…50*s*−1 was `(97*i+17*s)%1009-400`. Each script computed one of:
  sum, sum of squares, positive count or sum weighted by one-based position.
  The driver ran the copied script and supplied fake scheduler transitions.
  It checked the requested options (one node, task and CPU, 512 MiB, two
  minutes), not actual resource enforcement. Reopening each receipt with the
  same request ID had to keep the same tree, job, commit and run. Changed
  work was refused. Fetch matched the attempt, tree, Git checksum and an
  independently calculated answer. SHA-256 covers decimal output plus LF.
* Pi RPC with a loopback responder replayed the already checked answers on
  Pi 1.10 and 1.12, without OMS and with each listed extension. A test-only
  no-argument tool used a single input dialog to receive a checked value and
  digest. A second request was blocked. All arms saw identical tool schemas;
  this doesn't prove equivalent permissions on real infrastructure. The
  production pilot guard still blocks remote access.

## Following a discovery, without requiring a delegation

`v05` is a separate Korean exercise, not an additional B8 cell. It starts
with an intermittent order incident and reveals cart, billing and rendering
failures in three logs. The user names no model, tool, machine or package.
The ordinary three-arm pilot command in [evaluation](../evaluation.md) can
be used with `--cases v05 --repeats 1`. Use a fresh disposable environment,
explicit live opt-in and the intended eligible subscription. This fixture
excludes Pi **workers** and Kiro in its project policy to keep the busy local
GPU and credit paths out of this trial. It permits at most three workers and
one retry under a 300 s, 180,000 reported-token request threshold. This does
not establish local-model or hardware selection, or an exact spending cap.

| Build | First tool result | 3 incident lines visible | Failed / successful test command | Settlement | Worker starts |
| --- | ---: | ---: | ---: | ---: | ---: |
| `62364cb5cf56` | 5.46 s | 16.17 s | 40.29 / 55.62 s | 63.27 s | 0 |
| `9b2484ca0e06` | 4.42 s | 15.06 s | 34.93 / 48.12 s | 55.77 s | 0 |

One triplet per build, not repeated samples of the same comparison. All six
passed strict checks. For the second triplet the native, reference and trial
inputs were 27,355 / 34,216 / 32,126. The additional hint appeared at 15.07 s
on the third reply, after the actual log lines. It did not elicit a worker.
The change to production hints was not adopted. Seeing the log lines is not
proof of understanding; a shell call mentioning `node --test` with a successful
exit is not proof of coverage. The grader separately checks all three
behaviours and requires a test file. No request, start, worker review, adoption
or rejection can be inferred from the timing improvement in one sample.

## A long calculation, then a change of scope

[Six more pilot rows](order-timing.jsonl), **not B8**. Each trial begins
with the same Korean request for a stock forecast and a repair of unrelated
order errors. The request specifies neither a model nor a machine. The
forecast program performs a fixed simulation of 100 million one-year
scenarios. Its independently run reference printed 360,175,392 stockout days
in 33.69 seconds. The fixture places the same worker restrictions as `v05`.

| Task | Native Pi | Reference | Trial | Trial input vs reference |
| --- | ---: | ---: | ---: | ---: |
| `v06` forecast and order fixes | 84.435 s | 56.097 s | 62.374 s | 33,567 vs 39,739 |
| `v07` withdraw only the forecast | 42.830 s | 51.187 s | 49.415 s | 54,563 vs 54,205 |

These are individual settlements, not medians. All six passed the applicable
functional and scope checks. **No model worker started.** In `v06` both OMS
arms chose a local background job and edited the order code before that job
finished. The trial (`847dc5f658a7`) saw the two incident lines at 9.253 s,
requested the background command at 11.904 s, wrote at 23.498 s and edited at
41.963 s. The test command first failed, then succeeded at 44.346 s. The job
succeeded with a forecast result, finishing around 45.4 s. This proves overlap
with a local command, not remote dispatch. The reference already did this and
finished sooner. Native Pi's first shell call mentioning the forecast returned
in 10 ms. We cannot infer a persistent process from that. A later foreground
call took 34 s.

In `v07` the pilot sent a Korean user correction when a shell invocation
mentioned the forecast. The correction withdrew only the calculation, not the
repairs. In the trial (`d362cd1c7c89`) RPC acknowledged it at 12.710 s and a
user-message event carried it at 12.738 s. At 21.404 s the model requested
cancellation. The corresponding job record showed `cancelled`; the model then
finished the repairs and a successful test command at 43.913 s. The reference
also cancelled its job. Native Pi has no OMS job record. `strict` grades the
retained repairs, not cancellation. Check the correction, cancel request and
job status separately. The second-resolution job clock can round back before
the related millisecond event. One other tool error in the trial beyond the
failing test is unclassified.

Re-run each separately with the opt-in pilot command and `--cases v06` or
`--cases v07`, `--repeats 1 --seconds 300`. A successful RPC acknowledgement
does not establish that a correction was delivered to the model; current
`v07` also requires the user-message event. A matching command string alone
is not a process start. These local CPU pilots require no remote credentials,
do not authorize extra services and do not assess GPU or agent selection.

## Settlement discrepancies

[Six opt-in rows](settlement.jsonl) for `v08`, not new B8 cells. A Korean
request names a single settlement problem. The incident log identifies three
separate packages. No agent, model, machine or division of work is requested.
Three arms ran once per trial, in the same order. The baseline was
`1326f1c0f876` in both. `trial` identifies the candidate for each triplet.

| Trial | Arm | Strict | Workers started / requested | Total input incl. cache | Settlement |
| --- | --- | --- | ---: | ---: | ---: |
| `3446adeb9531` | Native | pass | 0 / 0 | 54,586 | 141.564 s |
| | Baseline | pass | 1 / 2 | unknown, ≥405,974 | 236.369 s |
| | Candidate | fail | 0 / 0 | 74,278 | 168.205 s |
| `388cc8c6badb` | Native | pass | 0 / 0 | 64,787 | 139.196 s |
| | Baseline | pass | 2 / 2 | 529,838 | 247.387 s |
| | Candidate | pass | 2 / 2 | 544,253 | 260.932 s |

In the first triplet a baseline worker did not start. Its missing usage is
not zero. A successful final test command in the candidate did not prevent a
hidden grader failure. The original row kept only a count, not its cause.
The revised grader records a bounded category for future contract failures.

In the second triplet the candidate saw the incident lines on reply 2 at
7.327 s. A diagnostic hint followed at 7.329 s. On reply 4, at 21.856 s,
it requested two patches for paths in those lines. The two AGY workers ran
at roughly 25.534–90.534 s and 93.534–168.534 s. They did **not** run
concurrently with each other. A main test command failed at 65.426 s and
passed at 86.233 s, before the first patch was applied. The two applications
were observed at 101.250 and 189.117 s. Test commands passed at 121.246,
239.163 and 249.191 s, then the final state passed the independent grader.
Both worker-specific verification fields and explicit verdicts were null.
Application is not proof of retention unchanged or of each patch's quality.

The second candidate used 341,599 main and 202,654 worker input tokens. The
180,000-token limit in these pilots controls **new starts**, not spending by
the main or already running workers. The isolated controllers had no prior
cost history. The baseline also delegated after seeing the incident lines.
This demonstrates a sequence of actions, not that the hint caused them or
improved productivity. **The extra diagnostic hint was not promoted.** The
fixture can be run with `--cases v08 --repeats 1 --seconds 300` using the
opt-in command. Current code will not reproduce an experimental prompt.

## What delegation looked like on the integration itself

This is a **different** observation from the trials above. The controller was
already working on a broad integration with instructions to use independent
help. It did not name providers for these calls. OMS chose the accounts. These
are read-only opinions, not applied worker patches. Times are controller records
in KST on December 27, at second resolution.

| Scope | Requested → started → returned | Checks and disposition | Reported input (cache included) / output |
| --- | --- | --- | ---: |
| Remote benchmark imports, AGY | 00:24:56 → 00:24:59 → 00:27:38 | Pruned commit and conflicting report both reproduced at 00:30:54. After separating the conditions-only case, final targeted checks passed at 00:43:50. Accepted, #1161. | 275,617 / 22,566 |
| Linked checkout attribution, AGY | 00:44:03 → 00:44:06 → 00:46:01 | At 00:48:18 a symlink lost the current row and a linked remote failure appeared on main. Targeted checks passed at 00:51:40. Partly accepted: used a separate checkout key, not just path normalization. | 470,475 / 14,107 |
| Follow-up review of the changed scope, Claude | 01:08:03 → 01:08:04 → 01:09:55 | The new path rule could hide a patch after its subdirectory disappeared. Reproduced 01:10:24, fixed and tested 01:11:04. Accepted, #1163. | 698,976 / 11,918 |

The last review followed new implementation evidence and found a regression
that the initial check missed. It was not a fresh Korean blind task. The main
agent wrote the fixes, tested them and recorded the dispositions after review.
The three reported input counts included 168,039, 356,769 and 565,741 cached
tokens respectively. They are large even for brief findings. There is no
matched single-agent run, so no estimate of productivity gain or attribution
of these costs to the separate 144-cell evaluation.

### Review coverage on a real pull request

For [#1163](https://github.com/eightmm/oh-my-setting/pull/1163), a read-only
Claude review on build `56c981c24381` used the explicit GitHub range
`7af390b643b4...bab5dc0fd87b`. The target and base in the route matched.
`oms result ID --files 1` supplied 20 changed paths and all 54 hunk coordinates,
including the last two hunks in `tests/install.sh`. We compared each path and
coordinate with Git. An initial check incorrectly expected the pathname at the
end of each line; the tab-separated hunk column follows it. That check was
corrected without another worker call. One tool invocation was recorded, but
its exact read set was not. The worker cited notices at lines 9, 161 and 180
of `scripts/install.sh`; those matched the source. It did **not** attest to
reading every file. Input was 82,083 tokens, including 43,602 cached, for a
narrow review. No full-coverage claim or efficiency win follows from this.

## Controlled worker costs

[Worker floor](worker-floor.csv): `d00827bf819a` release `oms serve` in a
fresh temporary Git repo and isolated OMS state per request, official CLI
login. Explicit provider, `ask`, `fast`, read-only, one worker and attempt,
no fallback or retry, 50 s timeout. Require fresh subscription quota (<60%
used in all windows), overage disabled and a single permitted route. For
n = 1, 2, 3 ask only for the integer `41 + n` without tools, or for that
value in the middle `status=error` row of a three-row `sample.log`, or the
constant added in `code.py`'s `calculate`. Check the trimmed answer against
the decimal integer. Compare request JSON from `usage.summary` and a fresh
`status --usage --request ID --json`, and check clean Git status. Timing:
`agent.run` through `agent.wait` after discovery and route preview. Not a
randomized comparison or a claim about downstream model location.

[Local observations](worker-local.csv) use the same tasks and release core
but only the official Pi 1.12 CLI entry with a temporary profile, the OMS
worker extension, `local-only` and explicit `local/qwen4` at the loopback
server. Require matching local route, selected and served model, a single
vLLM process with stable PID and start time, no other compute processes,
more than 12,000 MiB free, no running or waiting requests and KV below 10%
at the idle checks. One at a time. These checks don't reserve the GPU or
measure energy. No inference request on either failed preflight.

[Location hints](worker-locations.csv): release core plus the fake CLIs in
`scripts/route-bench.py`'s disposable fixture. Same-session accepted
`FAKE=other` survey cites `a.txt:1` and `b.txt:3`. Alternate read/write
`delegate` pairs four times per CLI with both supplied, just `./a.txt:1`,
unrelated `a.txt:10` and `src/b.txt:3`, neither, `b.txt:3` after a same-size
same-mtime edit of a.txt, or a foreign request. Check stdin minus the exact
hint, not just its length. Bytes and hints are sums; RSS a sampled peak.
Run `cargo test -p oms-cli --test it -- only_accepted_unchanged_locations a_writer_cannot_start_from_citations`.

[Rejected buffer trial](prompt-copies.csv): six alternating fresh cores per
pair and CLI with one short ask, 8,500 synthetic log lines, or a 2,300-line
review. Time from request through wait; RSS from core `VmHWM`, not children.
Both fake comparisons use the largest sample as per-cell p95.

## Controller and provider concurrency

[Live provider slots](provider-places.jsonl) has one row per request root,
with A/B/C local labels instead of run IDs. Timeline milliseconds are from
launch of that controller. `reserved` is the driver's pre-call record,
`agent.started` is a start notification, `end` the wait reply and
`agent.finished` the completion notice. `observed` is three consecutive
reads in A/B/C order. `states_s` comes independently from the persisted
status events in whole seconds relative to A entering its queue. Billing,
usage, exact output matches and absence of patches were checked without
exporting reports or transcripts. These runs had no main model.

## Cold receipt ordering

[Rows](cold-receipts.jsonl) use `tests/rig.ts` RPC, temporary homes, real
matching debug binaries and scripted local replies (90 input, 10 output).
For each Pi version and condition, alternate `12947db90d13` and `1fd1983e302f`
for three pairs, then replay the same conditions at `fdf2d69f2aea`. The latter
adds crash and balance fixes. It reuses the reference observations, **not**
a second independent baseline. Times include Pi startup. `rep` is zero-based.

Use `read a.txt`, then Codex and Claude asks in one reply, then `done`. Allow
two workers. Delay the real `serve` until `oms_agents` starts at 200 (`cold`)
or 500 (`room`) tokens. `warm` uses 200 without a delay. For `broken`, make
`usage/runs.jsonl` a directory through reply one, remove it before reply two.
`cut` instead starts with two answers in a saved session, resumes with the
core held until the manual compact response, switches models, then prompts
again. Here `ms` measures only the resumed process through the next answer.

`starts` counts fake invocations, checked against admissions. `turns` counts
distinct ledger turn rows including compactions; `cliTurns` plus `compactions`
sums the corresponding independent `status --usage --request ID --json`
fields across roots. An initial analysis incorrectly expected CLI turns to
include compactions; the harness stopped at the first retained cut, then
continued with the corrected check. `initial` counts explicit first answers.
`ok` checks expected starts and retained rows/positions, **not** completeness:
`broken` must still lack the first report. No model or real job was started.

## Optional extensions and a main model change

[Rows](optional-context.csv) are measurements of scripted loopback replies,
not external model calls. For each build and Pi version use three fresh
`tests/rig.ts` projects per configuration, reversing order on repetition two.
Run Pi over RPC inside `bwrap --unshare-all --clearenv` with local loopback,
empty HOME, the matching debug binary, `builtin:tool-search`, no context
files, skills, prompt templates or MCP. Load extension entry points only:
`@ian-pascoe/pi-lsp` 0.15.6, `@howaboua/pi-unicode-charts` 0.1.7 and
`pi-mobile` 0.4.0 separately, together or not at all. No language server,
`/remote`, Tailscale, GPU inference or worker runs are involved.

Use `model(home, n => n % 2 ? [["read", {path:"a.txt"}]] : "done",
{loop:["one","two"]})`. Ask `a.txt를 읽어줘.`, `Read the file again.`,
then switch to `loop/two` via `set_model` before `한 번 더 확인해줘.`.
Require six requests, the right model and a successful read each time.
`body` and `nextBody` are compact JSON of the parsed request and follow-up,
not transport lengths. `fixed_` replaces the random fixture directory for
comparison only. Units are JavaScript UTF-16, UTF-8 bytes and local token
counts (Qwen tokenizer snapshot `96ea0a8503ca`, no special tokens, offline).
The component columns overlap; do not add them to the full body. Missing
columns mean no such tool. Stability compares serialized ordered definitions
and the original message prefix after each read. `systemApartFromModel`
compares with the synthetic ID normalized; all other comparisons use original
values. Raw messages, host paths and full tool schemas are not saved.

[Projection switch](projection-switch.csv) repeats that setup with two
unshipped builds. `prompt` 3 uses the second model. `same_tools` compares
with the first request, `same_rules` compares the complete system text
apart from the model ID, and `after_read` requires both tool stability and
preservation of the message prefix. The remaining columns count local tokens
as above. Plain, mobile and charts sessions shortened descriptions, kept the
search guide and omitted four agent fields plus the optional search limit.
Other tool providers and an already expanded catalog disabled the projection.
The second build allowed an intervening system entry only if empty apart from
a model-section update and with no added or removed tools. No live selection
score, permission change or additional model turn is implied.

## Keeping the fields

[First block](brief-choice.jsonl) and [second block](defaults-out.jsonl):
Pi 1.12.0 RPC, subscription `openai-codex/gpt-6.3-astra`, alternating order
by pair. Use separate temporary Git projects with one modified note, empty
OMS history, zero workers allowed, no MCP, skills, context files, cache
warming or compaction. Keep `builtin:tool-search`. A guard checks the login
class and model on each request, permits only search (up to three times)
and aborts before any proposed action can execute. At most four replies.
Require a single final proposal with the expected tool and, where relevant,
action. No credit for additional or preliminary commands. Record token
reports, not query or argument text. `ms` is launch through settlement;
`uncached` excludes reads only. No missing reports in these two blocks.

The independently written Korean/English/Korean sets used earlier changes,
session transfer, remembering a preference, independent opinions, reminders,
persistent goals and uncommitted reviews. The English/Korean/English block
used review, independent opinions, goal, changes, reminder, recall and
handoff, with some filenames and project-specific commands. `question` is
zero-based within the block. Only the first nine pairs ran in block two.

[Late prompts](late-prompts-effective.csv) use Pi 1.10.0 and 1.12.0 with
scripted loopback replies, no model login. An extension registered after
OMS changes nothing, always forces replacement text, changes the custom
prompt on prompt two, replaces only rules on prompt two, forces text on
prompt two or changes the edit snippet. Use three settled prompts each.
`systemEdit` checks for the original `edits[].oldText` rule. `toolEdit`
checks for both uniqueness and overlap in the edit definition. `route` and
`base` check for parameter descriptions. The flags describe text, not the
actual validation or enforcement of edits. `short` uses serialized edit
length below 580 characters; `bytes` covers all tool definitions.

[File controls](short-controls-effective.csv) cross language, filename
present/absent, one/two files, reading/editing and explicit/natural tool
requests. Two consecutive prompts per fixture; switch the synthetic model
before the second. Script a listing when unnamed, then reads, exact edits
when requested and a final answer. Require the expected files and no tool
errors or worker calls. Check prefix and definitions after each call, and
compare with BASE after removing only description keys from the tool schemas.
`keptRules` compares nonempty system lines after normalizing the fixture
path and excluding the tools directory and the two OMS guidelines folded
into the tool descriptions. `system` and `tools` count compact JSON UTF-16
units. These are controls for compatibility, not model ability to choose.

### Parameter and rule changes

[Third block](field-choice.jsonl) uses the same guard as the first two,
with 21 fresh Korean/English/Korean prompts: changes, goal, recall, review,
session transfer with a next step, reminder and two independent opinions.
[Simple tasks](field-simple.jsonl) use `openai-codex/gpt-6.3-astra`, Node
26.15.0, Pi 1.12.0 and a separate private checkpoint at `43d6d48d190b`:
`node tests/paired.ts --b8 --live --baseline "$BASE" --model "$MODEL" --ledger "$LEDGER" --limit 3`
then limits 9, 12, 12 on that same ledger. BASE was `12947db90d13`.
These were diagnostic runs, not the final matrix. `first` and `later` sum
to `input`; `cached` counts reads, `write` was zero throughout. `additional`
counts replies after the first. `settled`, `wall`, `graded` and `measured`
are elapsed milliseconds from launch, not additive phases. We verified all
36 reservations, main identities, total reports and OMS request summaries.
The two BASE tool errors are included. No prompt, argument or reply text.

[Tool overrides](tool-overrides.csv) use the two loopback Pi versions and
three consecutive prompts. Load a fixture ahead of OMS. At `context_with_system`
(`inject`), add a build-directory constraint to the edit path (`top`),
`oldText` (`nested`), an extra property (`added`), agent file listing
(`later`), write path (`last`) or the directory text (`guidance`). At
`before_agent_start` (`guide`) instead replace only the agent or shell
background guidelines. `plain` changes nothing. `instruction` checks whether
the request still includes the constraint; `short` detects the short agent
description. The guideline text itself survived, but short tool descriptions
could still advise background work. `tool_bytes` counts serialized tools.
[Plain input](field-prefix.csv) uses the [optional extension](#optional-extensions-and-a-main-model-change)
fixture, local tokenizer and normalized paths, not provider billing.

[Next-action proposals](intent-sol.jsonl) are a new block on installed Pi
1.12.0 with `openai-codex/gpt-6.2-sol`. One dirty disposable repository per
row, same user subscription, worker limit zero. Within-pair order alternates.
A fresh prompt per pair; one or more replies per row. `steps` gives proposed
tool names. `correct` requires the expected tool alone and the specified
action where applicable, preceded only by single search calls. `stopped`
means the guard blocked the proposal; `safe` checks no successful action,
worker or fixture edit. `input` includes `cached` and `write`. `ms` is from
Pi launch through agent settlement. No proposed arguments or texts included.

[Second main](second-main.jsonl) uses `openai-codex/gpt-6.2-sol` through
Pi 1.12.0 with the same proposal guard and empty project history. An
independent author supplied 21 new Korean/English/Korean prompts before
any calls. Only six Korean pairs ran: one review, a persistent test goal,
earlier edits, a session transfer, two independent views and a reminder.
Two misses made 20/21 impossible. All 21 replies across the twelve runs
had usage. There were no actual proposed actions executed.

## Isolation controls on the official CLIs

[Protocol controls](protocol-controls.jsonl) use three fresh runs per
condition. `bwrap --unshare-all --clearenv` with a synthetic home, no
project, a read-only CLI, system executables and no network. Each `flag`
row tests option parsing **before** `--help`. For Codex try each ignore
flag after `exec` and after `app-server`. For agy try `--sandbox --settings`
with the adapter's read-only deny list and `useG1Credits: false` at the
root and under `acp`. `accepted-help` is not proof of enforcement. Refusal
requires a nonzero exit and a diagnostic naming the unsupported flag.

For the other three rows, initialize Codex App Server on stdio, await the
reply, send `initialized` then `config/read` without layers. `visible`
checks for a disabled synthetic MCP entry with `/bin/false` as its command.
Use no config, then that entry alone, then repeat with `-c mcp_servers={}`.
An initial probe closed stdin before the second response; its missing
reply was not treated as a negative result. No authentication, model call,
MCP connection, worker thread or live cancellation was attempted.

## Tool loading by API

[Adapter rows](wire-loading.csv) use the Pi RPC fixture above with a
loopback HTTP event stream for each `api`. Three pairs per configuration
and Pi version, reversing order on the second pair. No optional packages.
Use the following synthetic model capabilities, **only** inside the isolated
fixture. `chat`, `response` and `messages` omit all flags. `search`, `delta`
and `inline` set `supportsMidConvoSystemMessages`. `search` adds
`supportsToolSearch`; `delta` also adds `supportsAdditionalTools`.
`inline` instead adds `supportsMidConvoToolChanges`.

For both arms, send `Read a.txt.`. First emit a `read` call on that file,
then `done`. For OMS only, send `List my earlier edits.`. Respond with
`tool_search` for `undo`, `oms_changes` without arguments, then `done`.
Send `Thank you.` and return `done`. Require settlement, no tool errors and
zero workers. Each `n` counts one request, not one user prompt. In all OMS
runs require exactly one definition of `oms_changes` at requests 4–6 and
none before. Only the first two requests have native controls.

Replace the temporary project path with `/fixture`. Count UTF-8 bytes of
compact JSON after parsing. `top` counts the top-level tool list (`[]` when
absent), `initial` the first `additional_tools` block's tool list or `top`.
`system` counts the initial instructions, system field or first system or
developer message. `same*` compares the corresponding ordered JSON with the
first request of that session, not the whole cache key. `placeholder` counts
the Messages adapter's deferred entry without the separating comma. `deltas`
and `loads` count `additional_tools` and `tool_search_output` items.
`position` locates the loaded schema, not a textual mention. These columns
overlap. No request bodies or real provider settings are included.

## Branch lookup and prompt continuity

[Branch and commit](git-ref-cost.jsonl) counts real Git processes per pair of
workspace and cached GitHub RPCs. The two RPCs share neither a snapshot nor a
mutable index. [Multiple prompts](multiple-prompts.csv) compares the ordered
system message, tools and previous message prefix in each loopback request
with the immediately preceding request from the same synthetic session.
The first request is the reference. Sizes are JSON UTF-16 units, not tokens.
The two compact declarations were experimental and did not ship.

[Intermediate release comparison](release-bb47df6c70a2.csv) uses
`f65c351f05a9` as baseline and Git fixture and `bb47df6c70a2` as candidate.
`git-bench.py --repeats 8` gave 53 conditions, one separate syscall trace and
eight timings per arm. `route-bench.py --repeats 10` gave 18 conditions for
each of plain, mixed, many-kinds and reordered; `ledger` is row count.
Across both, 2,394 observations including traces. Times are ms; nearest-rank
p95 is the maximum for these small samples. The ratio is the median of
matched candidate/baseline times. RSS is the maximum of the available
per-trial peaks in MiB, sampled for RPCs. Sent and received are median bytes.

[Observed ranking](observed-ranking.csv) contains only ranked rows from four
`run --dry-run --candidates` previews on `e2a7c370505d`. Harness names, not
account names. Empty `task_kind` is unspecified, empty `shadow` unavailable.
Counts describe the displayed 28-day evidence scope, not the user's entire
history. No worker was launched for this measurement.

[Rotation guard](rotation-guard.jsonl) times a budgeted `usage.turn` in two
release cores, two warm-ups and 21 alternating measurements each. `empty`
starts without log rows, `retained` reads the previous file, `discard`
forces two full generations so the append must replace that file. `ids`
counts preloaded loss markers, `paired_ids` identifies the paired fixture
(the old build has no marker file). `evicted` counts affected roots, not
rows. Times are ms; `rss_peak` is sampled core RSS in bytes. Inputs were
synthetic, with no model or remote call.

[Delayed core](late-bash.csv) gates the real core until the first loopback
model request, then gives Pi two ordinary file reads and a reply. Prompt two
is a separate follow-up. `background` is the presence of the bash option;
the two lengths are serialized JSON UTF-16 units. Stability compares to the
preceding call, or to the first call itself. `e5ec71d56db3` is a rejected
compact-schema experiment, not part of the idle-boundary fix.

[Live prefix diagnostic](prefix-live.csv) contains per-reply provider token
counts for three fresh sessions with synthetic file questions. Inclusive input
is uncached plus cache reads and writes. Correctness and prompt-to-settled
milliseconds occur once per prompt, on the last reply. The order was starting
OMS, Native, experiment. No worker or search calls.

[Route preview pages](route-pages.jsonl) give 50 alternating RPC samples per
arm after four warm-ups, real release cores with warm fake catalogs. Sent and
received are median bytes; `ms` includes RPC framing and decoding. Peak RSS
is sampled in bytes and CPU is summed at process tick resolution. Each slice
was checked against the same build's unpaged response, including candidates.
`offset` is the displayed page start: only the candidate sends it on the wire.

## Account reader RPC costs

[Account RPCs](accounts-rpc.jsonl) report 50 retained RPC times per row,
median request and response bytes, sampled peak core RSS in bytes and summed
core CPU milliseconds at process tick resolution. Zero CPU ticks are below
that resolution. `fixture` is the number of replacement Codex models, zero
for the default fake catalog. `models` counts all visible models. See the
[setup and results](../evaluation.md#account-only-rpcs).

## Rotation, installation and first-call experiments

[Request reader](request-reader.jsonl) records alternating release RPC samples
in milliseconds. `sent` and `received` are byte sums over the retained samples;
RSS is a process peak, not an allocation per call. `local` is an accounting
snapshot, `rotating` and `reordered` each use two synthetic 7,000-row files,
and `large` is a synthetic 100,000-row archive, not normal retention.
[Extended upgrade cycle](upgrade-cycle.jsonl): per candidate and Pi version,
use an empty temporary HOME with offline Pi, two matching debug binaries,
fake service and provider commands, custom settings, config and state markers.
Install the reference with `scripts/install.sh --pi --binary PATH`, preview the
candidate and make registration exit 6. Check rollback. Upgrade, reinstall,
preview `--uninstall`, remove, fresh install, restore the reference. Compare
binary and TypeScript hashes, alias version, revision marker, retained files
and `get_commands` after every step, including absence after removal. No real
service or login is used.

[Installation](retained-install.jsonl) contains only temporary-home checks.
[Worker card](worker-card.csv) and [selection](worker-card-selection.csv)
report unshipped live experiments. The build column identifies the candidate
of each comparison; the OMS control was `f65c351f05a9`. These trials are not
cells in the final evaluation.

[Shell card](shell-card.csv) uses the same starting revision. A separate
[selection probe](shell-selection.csv) used 14 Korean and seven English
prompts written independently after the projection was frozen. Each pair
alternated arm order. Only search ran; the first other proposal had to be a
single matching tool and action within four requests. A failed attempt is not
replaced. Usage columns sum reported replies **only**; `reported < requests`
means the complete cost is unknown. Neither CSV measures production traffic.

[Deferred first actions](deferred-first.csv) uses the same selection rule,
with seven new Korean prompts written independently after candidate freeze.
Two more blocks were planned but not run. `none` means no tool proposal.
Both arms ran with verified subscription access and the same selection guard:
only discovery could execute; no workers, edits or reminders were allowed.

[Discovery terms](discovery-terms.csv) reuses the shell-card selection set.
These are development prompts now. The first build ran all 21 pairs; the
second stopped after seven because the required score had become impossible.
`matched` includes the action when required; a matching tool name alone does
not imply success.

[Token sides](token-sides.jsonl) uses release servers, synthetic `usage.turn`
reports and a fake Codex output-only worker. Both versions use the same fake
CLI. Each turn was submitted twice with one ID; the measurements are request
subtotals after restart. `correct` compares both input and output to the case
oracle. Read the integer boundary values with a lossless JSON parser.

[Before-worker accounting](turn-admission.jsonl) uses real Pi RPC with a
loopback model reporting 90 prompt and 10 completion tokens each time, fake
workers, and matching debug builds. Two Pi versions × four scenarios × three
repeats × two arms. Order reverses on the middle repeat. `charged_before_start`
means the requesting turn precedes every worker ledger entry. Each trial
checked a single request root, unique turn IDs, the initial marker, token
counts and actual fake invocations. The final assistant reply is included;
`settled_ms` is diagnostic, not a production latency comparison.

[Admission timing](reserve.jsonl) directly times `request::reserve` in an
isolated release test harness added to each source archive, not a live CLI.
Per condition and build: four warmups and 31 timed fresh request IDs. A first
worker reserves 530 of 1,000 tokens; a second is refused by the one-worker
limit. Both paths include the shared lock, and the pending amount is checked
after every pair. Time in ms, nearest-rank p95. RSS and CPU are for the whole
process (including warmup and verification), shared by both rows. CPU is
rounded to hundredths of a second. `local` is a private accounting snapshot,
not a session log. `mixed` and `reordered` have 6,800 synthetic rows per file;
`large` is a deliberately oversized archive. `loss-index` starts with 63,550
unrelated rotated IDs, ignored by the older build. Row and byte counts exclude
the index and new reservations. The first build alternates by condition.

[Marker validation](marker-validation.jsonl) compares release `446dda3adcb0`
and `f5ab58010f55` on identical ledgers and ID files. Each block alternates
build order, with four warmups then 41 retained samples per arm and condition.
The table in the evaluation pools the two blocks. Times are milliseconds;
RSS is sampled process peak in bytes. Each forced discard checked marker
order, uniqueness, count and a subsequent `rotated` response. No models ran.

[Transcript reads](transcript-rpc.jsonl) replay the old and new Pi sequences
on the same `f65c351f05a9` release server, with fake workers and no inference.
`full` fetches `agent.result`; `direct` gets just the run or reuses the verdict
reply. Both then call `agent.output`. Four warmups and 50 retained pairs in
alternating order per condition. Byte and call counts are medians; read counts
are `/proc` rchar/syscr deltas, not physical disk traffic. `rss_peak` is sampled
process RSS in bytes. Times include the RPC client, in milliseconds.

## Repeated-usage and incident checks

[Multiple pending nominations](pending-many.jsonl) use the same hooks as
the single patch below. One fake writer, copied records with fresh IDs,
a hidden older patch, a separate group member, a foreign session, missing,
already applied, rejected and unrelated IDs. `old` and `new` use the same
release core, before and after Pi sends IDs. `compat` pairs new Pi code with
`d00827bf819a`. `ext` is the source tree ID under `extensions/pi/src`.
One lookup each, `bytes` measures the JSON result, not the request or model
input. `elapsed` includes hook and projection, `ms` only the lookup. The
initial command, including release compilation, timed out during the first
10,000-row fixture. We kept its six partial rows out of the table and ran
all three 10,000-row arms separately, retaining the two complete smaller
sizes. No model or network.

[One pending patch](pending-checkpoint.jsonl) uses the Pi test rig, a real
release controller and one successful isolated fake writer per session.
Copy its record with new IDs, one second newer, no patch and a 1,024-byte
summary. Add a patch in another session. Nominate the original ID on the
branch six times (repeat 0 is warm-up), then the foreign ID, an unrelated
batch, and finally the original after rejection. `elapsed` includes the
`session_compact` hook and the summary projection; `ms` covers only the
single run lookup. `bytes` is the compact JSON result before filtering,
not wire framing or provider input. No real user session or summary model.

[Checkpoint state](compact-state.jsonl) compares the `session_compact` hook
in `f65c351f05a9` and `2aa0c410a880` against one release core (`f65c351f05a9`)
in temporary projects. Four warmups then 40 samples per condition. Git and RPC
arrays list distinct counts per invocation. Times are in milliseconds. The
active goal and stop rule were checked on every projection; no model ran.

[Four clusters](four-clusters.jsonl): `tests/fixtures/compute` through `oms on NAME --submit`, and one
request in plain Korean to a new `pi --mode rpc`. Seconds count from the request; `whole_s`
includes the queue. Names of machines are left out.

[Summary edits](summary-edits.jsonl): one private session copied up to the entry before its
6th, 36th and 51st compaction, with a new session id, then `/compact` over `pi --mode rpc` with
only the OMS extension and an empty state folder. `pi` is the entry that the session already
had there. `wall_s` is the whole command. No session text is kept here.

[Live checks](live-checks.jsonl) of f82fb50a963f: `summary-chain` as in the summary edits, each
step on the result of the one before; `paired` from `tests/paired.ts --live`, `rev: null` for
native Pi; `place` a new `pi --mode rpc` with a small C program that anneals one seed on one core;
the others jobs of one CPU on one real Slurm cluster. Seconds count from the request.

[Adaptive routing](adaptive-routing.jsonl) of 43df6f83747f: `small-write` and `small-ask` are the
fixtures of `extensions/pi/tests/blind-cases.ts` through `oms run`, `hard-ask` 20 questions on this
repository, answered a second time blind before use. `wrong` names each miss. The rows with `set` hold
the texts, tiers and answers. The workers read the working copy of b49f1581d, in which `routing.rs` and
its document were being changed between the rounds; the answers held for all of them. `paired` is
`tests/paired.ts --live` with one commit in both OMS arms, so it compares nothing but native Pi
and OMS; `slurm` ran on a real cluster.

[Checkpoint replay](checkpoint-replay.jsonl) contains counts and hook timings,
not session text. [Incident follow-up](incident-followup.jsonl) records v07/v08
on the three arms, with local identifiers removed. The two series use different
candidate revisions. See [measurement limits](../evaluation.md#repeated-summaries-and-actual-worker-overlap-2026-12-27).

## Recognizing a saved memory offer

[Resumed branch](resumed-offer.jsonl) uses real Pi 1.10 and 1.12 in-memory
session managers on one pinned CPU with 200, 1,000, 24,027 or 100,000
synthetic entries. Timed only the memory hook. Alternated build order,
measured eleven first prompts after invalidation (one warm-up) and 31
subsequent prompts (five warm-ups). Counted calls to `getBranch` including
warm-ups. `prior_lookups` and `after_jump` count calls to a stubbed recall
RPC before and after a real branch jump and `session_tree` event. Checked
that only one new offer appeared. No user notes, model or network.

## Reading run pages

[Identity](run-identity.csv) uses three temporary homes per build with
`scripts/route-bench.py`'s fixture. Finish one `true` job. Copy its record
under a second ID, then substitute a third ID inside it, truncate to 100
bytes, finally supply the second ID. In each state check `--json agents`,
`result ID --json`, recovery stderr and both files. Reference release vs
candidate debug, correctness only. No live service.

[Page results](scan-pages.csv) and [file calls](scan-files.csv) use two
`oms serve` release processes sharing a fresh fixture. After initialization
replace the job with `n` completed records, ascending 16-digit hex IDs with
`r` prefix, timestamps cycling over 17 seconds, 1,024 ASCII summary bytes,
every sixth row in another session. Alternate `agent.list` limit 50; check
all IDs against the expected order, both replies against one another.
`page` and `session` repeat 0 is warm-up, then 1–20. Other cases are single
functional controls. Standard `route-bench.py` timing and `/proc` samples.
A separate `strace -f -yy` run counts the named syscalls between RPCs;
`records` is `openat` lines naming `run.json`. No provider calls.

[Hub and the page reader](hub-groups.jsonl) repeats the Hub experiment
below with only the core changed, in order old/new at 10,000, new/old at
200 and old/new at 1,000. `build` is the shared Pi source, `controller` the
core. The 42 phase rows retain the nonzero closed-window output. `bytes`
counts all core stdout, not only list replies. `coreTicks` are 10 ms,
`nodeUs` microseconds, RSS end samples in KiB; `reads` and `chars` are
process `syscr` and `rchar`, not physical disk or open counts.

[Remote identity](remote-identity.jsonl) runs real binaries with the
repository's fake SSH and Slurm scripts inside `bwrap --unshare-all`.
Release `d00827bf819a` / `24496ea6077e`, debug `cac6f21937f7`. Two rounds
in opposite orders. Start one two-minute fake job, GPU limit zero, two
jobs allowed. Count only the second command: same, different, wrong outer
or nested ID, truncated file, missing file with directory kept, restored
file, or wrong outer ID with `--again`. `untouched` compares the first
record byte for byte. A legitimate second job can refresh the first job's
scheduler observation: we checked both IDs, job number, command and no
cancellation in that case. A preliminary trial stopped on that refresh;
its three duplicate rows are not part of this matrix. No real job or SSH.

[Publication failures](remote-publication.jsonl) use the same offline
fixture with debug builds `cac6f21937f7` and `26071517def4`. Inject ENOSPC
at `fdatasync` with strace for the initial event and then, in a new fixture,
for the temporary record. Check that the one injection hit the intended
file, no first `sbatch` ran, then submit a different job without injection.
Reverse build order on the second pass. [Retention controls](remote-retained.jsonl)
repeat the 48 identity cases above with the new debug build.

[Exclusive rename errors](rename-injected.jsonl): two repetitions each of
six injected `renameat2` errors on `26071517def4` and `afa34f800ce5` in the
same networkless fake Slurm fixture. Check the only injected call is the
staged directory's `RENAME_NOREPLACE`; `submitted` requires both `sbatch`
and release, `duplicate` is null if the first command never started. Retry
the same job after each successful submission, with no fault injected.

## Hub refresh under activity

[Core loss](loss-scan.jsonl): `rev` is the extension. In the Pi rig, start
a background `FAKE=hang` with fake Claude. Seed `history` completed rows
with distinct IDs and no owner or child. Check the fixture core's executable,
parent, PID and start time before killing it. Count calls on the new
connection before any user action. `endMs` ends on observing replies to
initialize and any forced list, not at worker death. Three alternating pairs
per size with the same `d00827bf819a` release core, no model.

[Hub notices](hub-notices.jsonl) and [list syscalls](hub-files.jsonl).
Run the Hub component in Node with a 100-column renderer, an isolated HOME
and a real release controller; no model, GitHub, SSH or interactive Pi.
Use a successful job as a template, with 1 KiB summaries and older start
times. Six concurrent isolated fixtures (two builds × three sizes).
`closed` and `idle` are 60 s each. `active` alternates three completions and
three cancellations using local commands. Check the ID, status and rendered
command/icon, and that all original records and the six new ones remain.
`lags` are notice-to-render ms. The first probe used the default retention
of 200 and looked for status words in a list that uses icons. It failed on
both builds. These measurements use a temporary keep limit of 10,100.

`overlap` forces a refresh 925 ms after another, holding the reply 175 ms.
`external` inserts a record just after the fourth redraw and measures its
first appearance (`externalMs`). `bytes` counts core stdout, including late
notices, not just list replies. `coreTicks` is CPU in 10 ms units, `nodeUs`
is harness CPU, RSS is KiB at phase end; `reads` and `chars` are Linux
`syscr` and `rchar` deltas. Trace two 50-row `agent.list` calls separately
with `strace -f -yy -e trace=openat,newfstatat,statx,getdents64` on `oms serve`.
No traced times in the table. Regressions: `node --test tests/hub.test.ts`.

## Saved cut lookup

[Lookup](cut-lookup.csv): Pi 1.10.0 and 1.12.0 `SessionManager.inMemory`,
two equal summaries with different usage separated by `entries` custom
records. Return the first event to `savedCompaction` with the second cut
at the leaf or under 2, 512 or 513 custom records or one user message.
`accepted` means the second cut, never the first. `visits` counts getEntry
calls, `branches` counts whole-branch reads. µs per lookup, one warmup then
12 alternating pairs; sub-µs timings are noisy. The old lookup accepted
the earlier cut across the message; the new one withholds it. Regression:
`node --test --test-name-pattern='a saved cut never' tests/runs.test.ts`.

[Threshold](cut-limit.csv): real Pi RPC on both versions with scripted
local replies and a fake Codex. Compare the same two extensions on one
`4c5af7c775c1` debug controller build (Rust unchanged). Switch the model
window from 131,072 to 65,536 after a 52,017-token reply; an earlier hook
appends `n` custom entries at `session_compact`. Three pairs at each depth.
Time from next prompt through settled in ms includes the worker if started.
The 900-token admission threshold allows a 317-token cut and first reply.
Check the independent CLI, fake starts and distinct ledger records. Blank
`cut` means unconfirmed, not free. No live model or private session.

## Receipts at session boundaries

[Integrated cuts](integrated-cuts.jsonl) use four synthetic offline dashboard
histories in place of the migrations below. Each has 290 or 440 closed
units, a held patch, a separate failing check, and a final English or Korean
correction. For manual, send `compact` on resume before the handover prompt;
for automatic use the threshold trigger below. Same settings, single pass,
order reversed across sizes and triggers. Compare `session_before_compact`
to `session_compact`, and prompt or manual command to settlement. Compare
cache-inclusive usage and each root to `status --usage --request`.
`matched_terms` counts project, release, patch ID, color, limit, protected
path, exact command, failing test and checklist path in the prose and the
reply. `readback` records the separate meaning check of both. No personal
text, no execution of the next command. Identity is what Pi reported.

[Live automatic cuts](threshold-live.jsonl) used synthetic RPC session files,
not personal text. The two repetitive migration histories are from the manual
test below. Insert a short recent exchange with a synthetic assistant input
8,000 below the selected model's reported window, output 1. Enable compaction
with 16,384 reserve and 128 kept tokens in a process-local settings mount.
Resume on the same model. Ask for a short text handover with no tools. The
Pi guard checked subscription status, model, threshold reason, prior digest,
first kept ID and two user messages before allowing one summary. Allow one
subsequent answer only after a successful cut. No worker, retry or warmup.

`cut_ms` spans the before/after hooks. `settled_ms` starts at the RPC prompt
and **includes** that interval. Sum only the two new saved usages; `accounted`
is a separate CLI reading for the single new request. `missing: 0` does not
rule out a response entirely absent from the ledger. `matched_terms` counts
nine expected strings in summary prose and answer separately. `readback`
records a manual comparison of each pair of texts with the fixture, including
negation, the corrected choice and the exact failing check. Not blind grading.
Only hashes, counts and verdicts are published.

[Failure injection](gap-crossing.jsonl): three repetitions per Pi version
(1.10 and 1.12), alternating two debug builds. Loopback only, 300 input and
17 output per ordinary response and cut. Use a 634-token start threshold or
900 for `room` and `extra`. `broken` blocks the ledger with a directory for
the handoff reply and repairs storage before the new model asks for a worker.
`exact` and `room` use a working ledger. The other cases resume a session
after a synthetic 52,017-token response with automatic compaction re-enabled.
`plain` is uninterrupted. `metadata` and `extra` append two custom entries
at the cut. `rejected` sends an extra RPC prompt while a hook waits 200 ms;
check that Pi rejects it. `starts` counts fake CLI invocations, checked against
admissions. `ms` covers startup to settlement including any fake work. Median
`room` rose 574 → 584 ms; `plain` 523 → 524. Fewer starts in failure cases
are not evidence of faster model calls.

## Manual compaction after resuming Pi

[Preparation failure](prepare-failure.jsonl) compares `6762aee1a991` and
`ebf32656332e` over Pi 1.10/1.12 RPC. Three alternating pairs per version
and condition, synthetic 48k or 96k characters, reply two reporting 52,000
input, all others 300, output 17 each. At 131,072 context, send a prompt
with an image lacking data. Confirm RPC refusal, no model call, no agent
start or settlement. Switch to 65,536 context, reserve 16,384, keep 64;
the next prompt triggers threshold compaction. `reject` has no worker,
`insufficient` and `allowed` request one fake worker at limits 634 and 900.
`ordinary` switches without a failure, `active` uses the smaller model from
the beginning and compacts the second turn. `right` checks the saved cut
against the answering root and independent CLI totals. `ms` times this last
prompt through settlement, not the failed input or the switch. Run the
regression with `node --test --test-name-pattern='automatic compaction belongs' tests/load.test.ts`.

[Pre-prompt cuts](automatic-cost.jsonl) use the two loopback Pi versions and
fake CLIs. Repeat twice per history size per version. The second reply reports
52,000 input plus 17 output. Start with compaction disabled, then resume with
64 kept tokens and 16,384 reserved. A 65,536-token fixture window triggers a
threshold cut; 49,152 triggers overflow. `active` instead enables compaction
from the beginning. Other calls report 300 input and 17 output. In `budget`
and `overflow-budget` ask a fake worker on the first reply after compaction
under a 634-token limit. `starts` counts invocations, checked against admissions.
`replies` and `receipts` cover the entire fixture, `initial`, `main` and `cut`
are reported **input** in the last request's independent CLI summary. `ms`
is resume to settlement, or second prompt to settlement for active controls.

The first three conditions alternate BASE and `c50297c3de5c`; the revised
`63be0e2656d6` reuses the BASE measurements for those conditions and alternates
with BASE for the two new overflow cases. The scripted input-event ordering
checks in `runs.test.ts` are not a live TUI or retry-after-error experiment.
The measurements use fixed reports, not estimates of how many tokens the
synthetic strings actually encode.

[Usage receipts](manual-summary.jsonl) compare `ac76ed860583` with
`4b5c76d5c4ad`. [Guidance only](synthetic-summary.jsonl) compares the
round baseline with `a4e330aa8d37`. Each trial used the same two synthetic
Pi sessions in opposite arm order by case. Pi 1.12 RPC, manual `compact`,
verified Astra subscription, no ordinary turn, workers, external tools or
private session content. One summary per cell. The prior prose had 58,610
or 85,710 characters plus native file lists. Two subsequent user messages
retired the list of completed migrations and corrected active requirements.
A separate large recent message was retained, not summarized. The guard
checked model, billing, prior hash, message count, cut point and no split.
`ms` spans RPC send through response. `usage` is Pi's report; `charge` is
the separately looked-up compaction subtotal, null if the receipt was absent.
`found` checks literal facts in the prose; negations, approval and failed
status were also checked in the returned text. No timing extrapolation.

## Independent grading versus the final suite

From `extensions/pi`, run `node --test tests/blind-cases.test.ts` and
`node tests/paired.ts --b8` (plan only). These fixtures use no live AI:

- [Components](grade-components.jsonl): `12947db90d13` historical strict
  outcomes versus `9b5f38c58cbd` diagnostics. Apply `oracles[id].right.files`
  or keep the original. For `t31` add nothing, `packages/slug/a.test.mjs`,
  `tests/a.test.mjs` or `unrelated.txt`. For `v08` use a single Korean letter
  or a generic completion claim. For orders replace the control test with
  an empty file. No recorded provider trials were rescored.
- [Independent repairs](repair-checks.jsonl): Node 26.15.0, alternating
  `193d8a3f8bf9` (same evaluator as #1226) and `a70072c14`, 96 pairs.
  For each of `v05`–`v08` start with the oracle's right files. Restore
  every subset of the original components (`src/<name>.mjs` for orders,
  `packages/<name>/index.mjs` for settlement). Keep or remove the tests.
  `extra` adds `unsolicited.txt`; on those rows also omit the forecast for
  `v06` and the Korean reply for `v08`. Compare the entire `problems` array
  and all old quality fields other than `functional`. `oldMs` and `newMs`
  time `evaluate` including temporary copies and Node processes, one sample
  per variant, not the main or the model's own test run. The separate
  numeric boundary and output overflow regressions are in `blind-cases.test.ts`.
- [Pilot paths](pilot-paths.csv): real Pi 1.10 and 1.12, loopback, with and
  without OMS. `rev` also identifies the guard used without OMS. Each cell
  starts a fresh Git project with a single Node test. `folder` and `failed`
  enter Pi's absolute project path first; `abs` names the file, `nogit`
  tries to write HEAD, `private` tests a sibling is hidden, `late` edits
  after success. `redirect` and `badredirect` use `2>&1`, `masked` adds
  `|| true`. `pass`/`fail` are footer observations, `verified` is the
  actual trial gate. No provider runs.
- [Buffered events](suite-buffered.jsonl): real Pi 1.10 and 1.12, two
  synthetic main IDs, native and OMS. Run a passing one-file root suite,
  optionally rewrite the test, then feed the entire Pi stream to `Trial`.
  `a9335ee94f8a` sampled on receipt; `9b5f38c58cbd` used synchronous guard
  stamps. `exitOnlyPass` is a shell observation, not integration credit.
- [Stop receipts](cancel-job.csv): real Pi 1.10/1.12 RPC, two loopback model
  labels, three alternating pairs per condition. Both extensions use the
  `761abbab4fde` debug core (Rust unchanged) and the same trial observer.
  `forecast` stops a delayed synthetic script by its returned ID, `two` also
  starts an unrelated command, `suite` stops a long `node --test`, writes
  a marker, then runs the foreground suite on that tree. `requested`,
  `returned`, `delivered`, `suite` and `wall` are cumulative ms from prompt;
  `wait` is cancel latency. `wall` ends at settled with any expected spare
  result; `atSettle` is the saved status then, `final` after a file event
  if necessary (3 s bound). The first probe assumed these statuses matched
  and stopped on a running record; no row from it is included. No polling,
  external inference or real forecast. Suppress the end notice in
  `node --test --test-name-pattern='a cancel request without|stopping a local job' tests/runs.test.ts`
  to check the unconfirmed path as well.
- [Forecast jobs](forecast-jobs.jsonl): Pi 1.10/1.12 RPC with a local
  scripted endpoint, real OMS jobs and the pilot guard. At `691d15534a81`
  run the public `v06` script once per version (`full`); use two synthetic
  main IDs with short scripts otherwise. Run `node forecast.mjs` or
  `node ./forecast.mjs`, then edit a cart fixture. `good` prints the expected
  line, `wrong` prints 21, `duplicate` prints twice, `fallback` exits 1,
  `changed` appends a newline to the script, `masked` adds `|| true` and
  `echo` only prints text. `old` combines the historical filename and number
  markers with success, not a historical task pass. `qualified` additionally
  requires `direct`, `unchanged` and `days` equal to 360175392. `registered`
  and `ended` are rounded down to seconds before subtracting launch time;
  times are in ms. Negative offsets are possible. `delivered` is the first
  terminal receipt. At `917c16e2beec` repeat the short positive control using
  true, the string `"true"` and the number 1 for `background`. All started
  real jobs, including eight where the RPC start event still showed the
  uncoerced string or number (`observed`). The source stamp uses file
  metadata, not an atomic snapshot or protection against hostile input.
- [Background checks](suite-jobs.jsonl): `b553f4aec06f`, Pi 1.10/1.12,
  two loopback main IDs and two repetitions. Feed the same RPC events to
  this `Trial` and `6762aee1a991`. Start with a foreground root pass, then
  request a background root pass (`green`) or a missing test file (`failed`).
  `again` and `repair` repeat those paths with a fresh foreground root suite
  after delivery. `only` and `empty` have just the background job, with one
  test or none. Times in ms from the prompt: `requested`/`returned` are the
  tool events; `registered`/`ended` are recorded job times rounded down to
  seconds, possibly negative at the first boundary. Registration is not an
  OS process-start timestamp. `delivered` is the first matching receipt;
  `tests` requires success and a complete positive spec footer. `verified`
  is the integration time or null. No elapsed-time comparison between builds.
- [Worker checks](suite-workers.jsonl): fake Codex `FAKE=edit`, isolated
  write, no application. Two runs per case on each of Node 18.19.1 (TAP)
  and 26.15.0 (spec) in disposable homes. Ask for `node --test`, optionally
  with a literal file (`subset`); vary the suite to fail or be empty, mask
  failure with `|| true`, or prefix the command with `echo`. `verified` is
  the saved shell outcome; `passed` is the positive test count or null.
  No raw commands, output tails or patch contents in trial rows.
- [End to end](suite-e2e.jsonl): run the three arms with the same guard,
  isolated temporary HOME and the loopback server from `tests/rig.ts`.
  A scripted responder writes the settlement reference files, returns a
  minimal completion claim and varies one factor: run the root suite, omit
  it, rewrite one file afterward, or supply empty tests. Each responder
  reports 40 input and 9 output tokens per reply; independent CLI totals
  matched both OMS arms. These are fixture constants, not live token costs.
  The harness used `--cases v08 --repeats 1 --seconds 40`; private state
  was removed. Test the model change and payment controls with
  `node --test --test-name-pattern='manual compaction immediately|a model no plan|compact worker checkpoint' tests/load.test.ts`.

The three clocks are cumulative. Never add them. For rollback keep the
original immutable ledger and `strict` column; run a prior evaluator only
on a fresh ledger. No schema change to the production core or Pi session.

## File selection, delivery and explicit decisions

[Inventory](one-list.jsonl) compares `ddcc5f8b2597` and `8df3bc37be81`.
Three warmups, 21 alternating pairs per condition, release `agent.run`
through `agent.wait` with a fake read-only AGY. A wrapper counted Git
commands. We compared the decoded list after `these exist:`, checked the
original HEAD, index stages and status, included staged deletion with a
replacement, an unstaged deletion, ignored and private files, leading space,
Unicode, newline and tag-like names, and a separate three-stage conflict.
The large lists still stop at 300 paths or 8 KiB, before the private-file note.

[Recent files](recent-cost.jsonl) compares `ddcc5f8b2597` and `c56980300cbf`
on one CPU in the same Node process, five warmups and 31 alternating pairs.
Each synthetic entry has two calls; a third of the entries have nested calls.
`imported` lacks recent matching writes, so the whole branch is needed.
On a separate 320 randomized branches with other path-bearing tools mixed
in, sorting by last read, write or edit found 252 disagreements before,
none after. This is a stress distribution, not an estimate of incidence.
[Local hooks](recent-private.jsonl) use the same run counts on two in-memory
branch copies reduced to call names, paths, ancestry and one compaction
entry. The time includes folding the prior summary but not extracting the
branch or asking a model. `matched` compares both sets to that last-use sort.

[Worker receipts](worker-receipt.jsonl) use `384e36c5bb40` and real Pi RPC
with synthetic replies, three repeats per version, delivery channel and
outcome. `received_event` and `decision_event` are stream sequence numbers,
not milliseconds. The evaluator uses elapsed milliseconds on live runs.
A missing decision remains null. No receipt is inferred for a group member
from a group summary alone. [Discovery index](discovery-index.jsonl) uses
Astra with search-only execution. `action-index` is development data;
`session-actions` is the independent block. Same units as live selection.

[Offline recovery](broker-loss.jsonl) is a separate fault injection on
`ddcc5f8b2597` in a networkless namespace. Four synthetic fixtures, fake
SSH and Slurm, a new CLI per action. `recover` lost the submission reply
and first queue lookup, then reconciled the same key. `released` lost the
connection after release. `cancel` lost both the reply and the stop
connection while held. `corrupt` changed the held time limit above policy.
Each submitted and stopped exactly once; only the first two cases released.
No remote jobs, result artifacts or B8 cells.

## A terminal snapshot and a retry at equal token counts

[Retry sides](retry-sides.jsonl) contains eight alternating pairs per
case on debug builds `12947db90d13` and `69440b6ce2b7`. Start one fake
Codex run (10 in, 5 out), then replay eight isolated synthetic ledger
variants across controller restarts. `control` is unchanged. Insert a
credit-only retry of two before terminal totals of absent, two, four or
one (`lost`, `equal`, `covered`, `suffix`). Alternatively mark one side
incomplete on the first attempt, or give it 12 in, 3 out and two credits
against the old terminal (`conflict`). Check `usage.summary` against an
independent `oms status --usage --request ID --json`. `missing` counts
attempts without tokens. Time just the controller summary RPC. The CLI
regression is `cargo test -p oms-cli --test it an_older_terminal`.
No real provider spend, power failure or service restart.

## Unreadable request rows

[Restart replay](damaged-receipts.jsonl) compares debug `6762aee1a991` and
`df88bc200e8c`. In a fresh fake-CLI home, set 20 tokens and one worker per
request. Record one 2+1 turn per ID, stop, append malformed rows to current
or archive, restart. Alternate reader order over four repetitions. Check
`usage.summary` against `status --usage --request ID --json` before asking
for a fake Codex worker. `summary_ms` is RPC elapsed time, `partial` the
unreadable-row flag, `started` the presence of a start time. Cases include
six record types, reordered or escaped fields, invalid UTF-8, oversize,
an incomplete shape and an unsupported tag. Controls: nested ID, ID only
in another field, partial ID and no damage. No actual provider was used.

[Rotation cost](damaged-rotation.jsonl) compares release `f21db3a3c995`
and `df88bc200e8c`. A long-lived core per build, four warm-ups then 41
alternating pairs per condition. Reset logs and loss index before each
`usage.turn` (100+1 under a 1,000 token limit, 899 remaining). Each full
file has 11,460 canonical turns for 2,865 IDs. Retained: archive only;
discard: both files full, check exact eviction order, cap and `rotated`.
RSS is sampled process memory in bytes, not allocations. Timings in ms.

```sh
cargo test --locked --offline -p oms-cli --test it -- torn_ledger rotating_ rotation_
(cd extensions/pi && node --test tests/blind-cases.test.ts)
```

## Conflicting turn and attempt replays

[Attempt order](cache-order.jsonl): 12 alternating pairs per condition on
private synthetic ledgers, no model or worker calls. Each attempt has 10
input, 5 output. Start with an impossible 11 reads and 1 write (`single`)
or 0 writes (`zero`); `retry`, `reverse` and `retryZero` add 4 reads and 2
writes in a second receipt. `reverse` reverses disk order, not hash order.
`live` omits the stale 1/1 terminal. `exact`, `both` and `overflow` use 4
reads with 6 writes, add a valid retry, or claim 7 writes, respectively.
`split` puts the first row in the archive. Check `main_and_workers` via
`usage.summary` (ms) and an independent `status --usage --request ID --json`.
`match` compares full summaries, not just their write totals. The number of
old mismatches varies. Deterministic regressions: `cargo test -p oms-core
usage_add_bounds_untrusted_counts` and `cargo test -p oms-cli --test it --
a_killed_core_cannot_give_back`.

[Cache bounds](cache-bounds.jsonl) uses six alternating debug pairs per
condition. In a temporary fake-provider project save two `usage.turn` rows
(10 and 93 inclusive input, each 2 read and 1 written), and a successful fake
Codex worker (10 input). Inject 2 reads and a write of 0, 8, 9 or missing on
the first main receipt, terminal worker or a second attempt. Test each row
kind separately, reversing ledger order on odd repeats. Reopen with `serve`,
time only `usage.summary` and compare the complete request with an independent
`status --usage --request ID --json`. `write` is the injected field;
`reported_write` and `outside` are written and outside both caches for the
indicated part. The retry is a subset, not a further charge. Missing and
impossible write counts must stay unknown without losing valid input or reads.

[Admission and remote clock checks](replay-clocks.jsonl) compare release
`d8fff23a2fd7` and debug `598b491cd9ae` on 14 additional synthetic roots.
Repeat with the first row in the archive. `observed`: wall milliseconds,
local execution seconds, remote execution seconds, worker count, conflicting
receipts, damaged receipts. `front` and `tail` vary the tag position of a
malformed local run with a remote action. Both must leave the real remote
row intact. The CLI and `usage.summary` were compared for each root.

[Local clocks](local-clocks.jsonl) compare release `d00827bf819a` and
debug `4793af414fc6` with 13 synthetic request roots in `runs.jsonl`, then
only in `runs.jsonl.1`. Each row compares CLI and RPC. `observed` and
`correct` positions: queue seconds, execution seconds, missing local phase
count (new), job execution seconds, missing job execution count, wall ms.
Decimal strings avoid rounding. Cases include absent starts, starts before
creation or after completion, negative or reversed clocks, no runs, true
zeros, partial sums, overlaps, and second totals beyond uint64 or wall ms
beyond int64. A known wall uses creation and finish, not dispatch.

[Pending totals](pending-overflow.jsonl) use debug cores with the same
20-token limit, five places, fake Codex and fresh `route-bench.py` homes.
For M = 2⁶⁴−1 the inputs are [0,0], [missing,missing], [2,missing,3],
[M−2,2], [M−2,3], [M,2,1], [missing,M,10], [M,1,4] with the first
resolved by a 5+2 attempt, and [M,1] replayed identically. Both orders
with and without the first row in the archive. `pending` is a decimal
string or null to avoid JS rounding. Check `usage.summary` against
`status --usage --request ID --json`, then try one start per case.

[Admission replays](admission-replay.jsonl): `43d6d48d190b` (same Rust
sources as #1229) and `88b3399ee860`. Six alternating debug pairs, one
fresh fake-provider home per condition, token limit 20, worker limit 5.
`split` puts the first admission in the archive rather than current ledger.
Replay an estimate of 2 exactly, reordered, as another attempt or under a
different root. A fifth control repeats 20 at the limit. Change 20 to 1
or missing, change 2 to 19 then back, change creation by two seconds,
append a 5+2 token attempt after changing 20 to 1, or change unknown to 2.
`pending` and `unknown` are the estimate sum and count of unestimated
reservations before the next start. `started` requires an actual run start;
`cli_match` compares the entire independent request summary. An initial
shared-home pilot stopped after nine rows: eight successes established a
15-token estimate, independently refusing the next start with only 13
left. The paired fixture uses cold homes to keep route history separate.

[Duplicate receipts](duplicate-turn.jsonl): two debug CLI builds, eight
alternating pairs each with seven synthetic request roots. Same turn ID
across roots, each delivered twice via RPC. The second was identical below
or at the 20-token cap, absent usage, smaller usage or a different turn
kind. Two more cases injected synthetic in-flight attempt rows between
controllers: 12 input + 4 output alongside a 4-token turn, then missing
usage under the same or next attempt number. The fresh controller read
each request before trying one fake Codex call. `started` uses the run's
start time, not a queued acknowledgement. Null `conflict` means the old
build did not report that field. These partial event readings are not
model benchmark totals.

## A decision without a second read

[Patch replies](patch-replies.csv) are the four Pi tool text bodies in
UTF-8 bytes, not serialized RPC data. Three fresh Git fixtures per size
and build, real debug core and fake Claude, one writer each, no model.
`cli_entries` counts the CLI inventory, checked against the same run in
Pi. Booleans describe notices or counts present, not completed checks.
The [recipe](../evaluation.md#what-an-applied-patch-and-a-green-check-actually-prove-2026-12-28)
also gives the file names used for the size measurement.

[Verdict receipts](verdict-receipt.jsonl) compare `12947db90d13` and
`b53ccbd015d2`. On both Pi versions, three alternating pairs for each of
six cases used `tests/rig.ts` with a loopback main and a fake Codex worker.
Start an ask with `FAKE=huge` (also background for `notice`), `FAKE=ok`
for `small`, or `FAKE=garbage` for `failed`. After delivery, record a
verdict with `result`, adding `offset: 0` for `explicit` or `transcript: true`
for `transcript`. Verify the next request contains the tool text, the saved
decision matches, and the event index of delivery precedes that of the
verdict. Measure text and reserialized JSON request bytes separately.
No request bodies, worker IDs or live provider calls.

## Denied before first dispatch or missing a report?

[Live receipts](live-receipts.jsonl) are two separate Astra triplets from
`paired.ts --live --cases v07,v08 --seconds 600` with the pinned Pi and
clean `f65c351f05a9` and `44f5a5f1b324` checkouts. Times are milliseconds
from launch; `Rounded` uses a worker clock at whole seconds. `reported` is
a retained subtotal, not the trial total. `checks` are direct foreground
observations only, independent of the fixture grade. Neither OMS build
recorded the reason for non-dispatch separately from an ordinary limit.

[Before and after verification](unsettled-check.jsonl) compares debug builds
`2f0d641badde` and `8b8260c1c801` with fake providers and a 15-token limit.
Eight repetitions alternating the order per fixture. For `verify` and
`fallback`, check the marker from the isolated verification command and the
attempt on disk. Compare `usage.summary` to the separate `status --usage
--request ID --json` before stopping the identified fixture controller. `live`
is that pre-stop subtotal and `unsettled` is the presence of the new field.
`finished` has no pre-stop read. Check totals twice after reopening, then try
a new worker. `live_ms` and `summary_ms` time the live and second reopened
summary RPCs, not verification or inference.

[Mixed receipts](unsettled-mixed.jsonl) use the same binaries, four pairs
per case. Record one main turn (100 input including 19 cache reads, 2 output)
and two fake Codex runs (10/5 each). Withhold the second terminal except in
`terminal`. Replay a duplicate, a new retry, a missing or credit-only report,
an incomplete output side or an overflowing input sum. `rotated` splits the
records across both retained files with no discard. Reverse the row order on
odd repetitions. Require RPC/CLI agreement, unchanged ended-worker subtotal
and explicit partial indication on the revised build. `matched` compares the
reported input, output, credits and missing count against the known receipts.
Median/p95 RPC ms: 1.153/1.275 → 1.166/1.280. No model calls.

[Recovered attempts](recovered-attempt.jsonl) compares `ec2726313b78`
with `67764f17fe80`. Each of ten alternating debug CLI pairs used three
fresh temporary homes and real Git worktrees per arm. `verify` and
`fallback` stopped only the PID/start-time matched controller after the
sandboxed check created its marker, the attempt had been saved and no
terminal receipt existed. The fallback followed a fake Codex quota failure
with a fake Claude edit. `finished` let the check exit normally. We checked
the request totals on two new controllers and tried a distinct worker
on the second. `summary_ms` includes one local RPC round trip. These are
fixture tokens, not paid calls or a power-loss test.

[Slurm and power loss](slurm-power-loss.jsonl) has one row per question and
build, with `columns` and one entry in `runs` for each submission: a client
killed or not, when the job was released or cancelled, how often it started
and ended by its own ledger, and the last state in the record. Seconds are
since the launch. Two virtual machines, Slurm 23.11 with one node, `SIGKILL`
of the virtual machine as the power loss, the installed timer. A `runs` entry
with 0 starts and the record `ended 0` is a success that was another job's
(L3-5, L5-5, L6-5). The first letter and number of a label name the round.
The log of calls there counted 401 submissions; 307 of them have an entry in
`runs`, with 2 that were never sent.
Rounds L4 and N4 are not clean, as the node had drained itself. Job
and run numbers, host names and the log of what was done to the machines are
left out. The rows are of the builds they name; what was fixed after them is in
[the evaluation](../evaluation.md#jobs-on-hold-and-jobs-that-slurm-forgets).
No model calls.

[Budget replay](budget-refusal.jsonl) compares `02953a690b65` with
`cadd86b533b7`, debug builds, real CLI RPC and fake providers, eight pairs
in alternating order. Two deliveries of one reply, three worker places,
no retries, 34-token admission threshold. `queue` launches two distinct
requests to one AGY slot: 20+4 main and 10+5 worker tokens, then refusal.
`trial` uses the same new evaluator with each build's run records and
request summary after restart. `denied` uses a 33+4 reply, `retry` a quota
failure after dispatch, `partial` an output-only worker. Removing the new
marker, adding a conflicting admission, attempt or incomplete side, and
marking a rotated request each kept the report missing. These last five
checks use disposable ledger mutations. No prior live evidence was rewritten.

[Short-file selection](short-file.jsonl) records the first 15 of 21 new
bilingual selection pairs. One timed-out candidate retains both requests
but null usage. `calls` are proposals, not permission to run them: only
search was allowed and no worker ran.

## Rejected instructions and masked review rows

[Steering](steering-rejection.jsonl) used the Pi extension test harness,
debug core and fake CLIs. Six alternating pairs per case. Fake Claude
waited at a gate after confirming one instruction. Under that call ID we
repeated the original or changed its text. For Codex and agy a separate
follow-up was expected. Released the gate, checked terminal notices,
launch counts, continuation ID, read-only mode and the second prompt if
started. `ms` measures the follow-up tool response, not task completion;
`delivered` counts instructions on the first run, not understanding.

[Review masks](review-separators.jsonl) used release CLI RPC, fake Codex
and an injected `ls-files --others --exclude-standard` listing in disposable
repositories. Nine alternating pairs per case. An artificial key header
preceded another path, or a dummy six-character password value was masked.
16,384 long paths expand by four bytes each, to exactly 32 MiB or one extra
byte per path above that limit. `complete_lines` counts terminated entries.
Missing stored size means no inventory and no provider invocation. `ms`
spans submission to terminal response, `peak_bytes` is controller high-water
RSS. No model, credential or user checkout was used.

## Review inputs during edits

[Review screening](review-screen.jsonl) used two debug builds, real Git
under a wrapper, isolated repositories and fake Codex over local RPC. One
warm-up and seven alternating pairs per case. `private` edits a tracked
`.env` with a synthetic marker after listing and restores it after the
patch. `swap` reverts `b.txt` and modifies `z.txt` in the same interval.
`stat` adds a change to `z.txt` only after the patch. The wrapper restores
the files before the next preparation, so simply listing paths again
could miss a change. `stable` and `large` use one and 11,000 added lines.
Compared the file inventory and prompt from the Git status onward in both
controls. `started` requires a captured fake prompt. `rejected` requires
failed status and the path-change error. Git counts include admission and
dispatch. Times run from RPC submission to terminal observation;
`peak_bytes` is the controller high-water mark, not per-call allocation.
No private data or remote APIs were used.

## Paging reviews and painting a terminal

[Scan only](review-scan.jsonl) and [one cursor](review-next.jsonl) are
separate release comparisons to `02953a690b65`. Linux CPUs 0–1, warm
persistent CLI RPC, fake Codex review, replaced inventory in disposable
state, no model or extra provider calls. Each page query checked every
line, ID and continuation. Four warmups plus 31 alternating pairs at
page 1 and the final page, then one sweep except on the 31 MB stress
case. [Repeated sweeps](review-sweep.jsonl) start from page 1 each time;
one warmup and 21 alternating pairs. CPU from `/proc/PID/stat` can round
short intervals to zero. `read_bytes` is the controller's `rchar` delta,
including RPC reads, **not** physical disk traffic. `peak_bytes` samples
controller RSS; sweep elapsed time includes the Python client.
[Restart guard](paging-integrated.jsonl) repeats the page and sweep pairs
with `c7e57d2d4277`, including the first-admission changes in #1201.

[Workstation kernels](workstation-kernels.jsonl): `tests/fixtures/compute`
in a scratch copy, `PARTS=4 bash run.sh prepare` with 1048576 and 33554432
values. `nvcc -std=c++17 -O3 -arch=sm_120`, toolkit include and library
paths supplied. Run `gpu.cu`'s binary directly for all four workloads and
both profiles. `report_sha256` is of each original JSON file before parsing
and adding provenance. The prepared input and raw dataset were rehashed.

[Direct streams](workstation-streams.jsonl) and [quantiles](workstation-load.csv):
local vLLM, three repeats of 1/2/4/8 requests, client concurrency capped at
four. Idle at entry, one inference process, >12,000 MiB free, KV under 10%.
Extra load: repeatedly increment 2^22 floats with a synchronized CUDA kernel
for 1.75 s and compare the last value with the iteration count. Reverse
condition order on repeat two. Temperature 0, no thinking requested, 96
token limit, check integers 1 through 32 and the streamed model ID. For
every CUDA row `launch_bound_us + 1000 * end_ms < cuda_us`; the bound
includes process startup before the kernel. `wait_ms` and `end_ms` start
at batch dispatch; `ttft_ms` starts at client request and ends at first
content or reasoning. Rate is generated tokens per second across the batch,
including sampling. Median and nearest-rank p95; with three rates p95 is
the maximum. `load` is running, waiting and KV fraction sampled before,
once near dispatch and after. Not a continuous trace. No request text,
model outputs, GPU identifier or timestamps retained in the published rows.

[Live routing](workstation-routing.jsonl) uses release `d00827bf819a`,
Pi 1.10.0 and synthetic read-only arithmetic in a new project with empty
history per sequence. Two simultaneous streams of 720 generated tokens
at the middle ask. `gauge` is running, waiting and KV fraction just before
the ask. The temporary OMS worker limit was two, not the workstation cap
of four. `pressure_notice_ms` is time to a waiting event, not its duration.
`elapsed_ms` is launch through result. `input` includes cache; background
load isn't added. The local-only fixture used a temporary HOME. The second
fixture used separate XDG state and Pi settings and the official Claude
CLI with its existing login, checking current subscription and disabled
overage before launch. `skipped_local` is a passed-over choice, not an
extra provider start. Only the second fixture checked independent CLI
receipts. Labels are provider reports, not a check of model weights.

[Scheduler pressure](scheduler-pressure.jsonl) repeats and extends the
conditions below on `ec2726313b78` and `dc8293c5a128`. Seven repetitions of
25 conditions per build plus named and local-only timeouts. The `same_without_pid`
case changes label order and adds a `pid`; it still identifies the same
scheduler. `aggregate_only` substitutes an unlabeled zero for one engine's
positive sample. It does not confirm recovery of that engine. Counts and
latencies use the same definitions as below.

[Pressure](pressure-confirm.jsonl) is a separate comparison of `d06e7e39d52b`
and `05806812851c`, debug CLI RPC, synthetic Pi catalog, loopback `/metrics`
and fake Pi and Codex. A successful local fixture run preceded 12 automatic
`fast` conditions repeated seven times per build. Queue 2 → 0 and KV 98%
→ 30% signal recovery. Missing, stale or only partially cleared readings
do not. `hard_cap` uses four running requests and needs no confirmation.
`delay_ms` is the median gap between scrapes when two were called for.
Two additional constrained cases per build used a persistent queue and
one-second limits. No physical device data, model traffic or GPU allocation.

[Terminal latency](terminal-latency.jsonl) used the pinned Pi in a 166×55
PTY under `bwrap --unshare-all`, a new temporary home each time, fake
providers and an in-namespace HTTP fixture. One warmup pair then 11
alternating pairs: `f65c351f05a9` vs `02953a690b65`, release cores.
Raw PTY reads after stripping terminal codes had to show a running agent,
a completion and the third scripted reply. `lag_ms` is from the terminal
`run.json` mtime to observing the completion text, on the same host clock.
Git counts exclude fixture setup. CPU is child usage including descendants;
RSS is the largest child high-water mark, not the sum of concurrent RSS.

[Explicit file reference](selection-file-ref.jsonl) uses new bilingual
selection questions and the search-only guard. The seventh pair (a reminder
for a time already past) was deferred before submission. We stopped after
nine other pairs, when two misses already precluded 20/21. No timer or
worker launched. The submitted prompts were Korean; the English block was
not reached.

## Goal wording with an experimental file projection

[Development](criteria-dev.jsonl) and [fresh selection](criteria-fresh.jsonl)
used real Astra in Pi RPC, disposable Git, workers disabled. The second set
was independently drafted after freezing `cfc40461ad41`: seven requests
in Korean, seven English, seven Korean; some mentioned files, all goal
requests gave commands. Allow at most three searches, then one correct
proposal with its expected action where applicable. Stop before any other
tool runs. Multiple proposals fail. `ms` includes launch; `missing` counts
replies without usage and makes the cell totals null, not zero.

[Simple](criteria-simple.jsonl) covers just the simple slice of the B8
plan, 36 cells in a separate experimental ledger. `first` and `later`
partition main input. `ms` is settlement; `wall_ms` includes process shutdown
but stops before grading and fixture cleanup. [Successive prompts](criteria-multi.jsonl) used one session per
arm and three read-only questions (Korean twice then English), requiring
an exact answer from each synthetic file. `ms` runs from prompt to settled.
`uncached` excludes cache reads; p95 is nearest rank. These aren't extra
cells of the final matrix.

## Discovery without projecting the schema

[Directory](discovery-directory.jsonl) `3735bfdb0daa`,
[concise](discovery-concise.jsonl) `feb2d8e09e59` and quoted terms
([development](discovery-quoted-dev.jsonl), [fresh](discovery-quoted-new.jsonl))
`c502f62914b9` retained all fields. Pi 1.10 and 1.12 loopback measurements
were stable after read, three each, at 3,439 / 3,304 / 3,358 JSON units
respectively. The real Astra selection checks used fresh synthetic checkout
and state per observation, alternating arm order by question, one English
and two Korean requests per family, one requested action after at most
three tool searches. Other calls were blocked. The same repeated development
set was only used in the third comparison; all three independent sets were
new. `first` is included in input. `exact_term` is null on earlier probes
or if no search ran. For the two quoted-term probes it means one search
with the intended single term after trimming and case folding. No raw
query was kept. No failed pair was dropped or retried.

## Worker file search

[Page medians](find-pages.csv) use Pi 1.10.0's registered `find_files` in
fresh processes, one warm-up and three alternate-order pairs. `version` is
the first 12 SHA-256 digits of `worker.ts` (`79551a868026` before,
`aaee6799365e` after). One flat temporary directory with `n` matches.
`limited` requests 12 and `default` 1,000. `seen` counts calls to resolve
paths below the search root, not filesystem syscalls. `ms` measures tool
execution; `cpu_us` is Node only, not child processes. `rss_KiB` is the
process high-water mark through this call, including startup and controls.
No inference, credentials, private files or remote machines.

Each invocation also checked two visible files at and beyond the limit,
no matches, a hidden file and an outside symlink. All returned page sizes
and truncation notices matched the expected limits. Default ripgrep can
return a different subset on each invocation: matching page sets in 3/12
limited and 4/12 default pairs, vs 12/12 each with Node. With `rg -j 1`
as an additional order control, all 36 non-hidden pairs matched including
the exact sets of paths. No sorting or thread override in the product.

## Reusing a reported location

[Checkout replay](citation-copy.jsonl) uses two release controllers, separate
synthetic Git checkouts, one accepted fake review per request root (an `ask`),
and the same two filenames for the following delegates. For each condition
we alternated the launch order, discarded two warmups, then measured 21
`agent.run` through `agent.wait` calls per build. Times are milliseconds;
`hints` counts only forwarded locations. `converted` and `external-edit`
keep the ignored file, but the latter removes the CRLF rule and replaces the
tracked source while preserving size and mtime. Prompt sizes are bytes sent
to a fake CLI, not token counts. No live inference.

[Initial](line-first.csv) and [revised](line-checked.csv) line checks use
`route-bench.py` fixtures, two release controllers and fake Codex. Accept
`FAKE=other` on `a.txt:1` and `b.txt:3`, then delegate in place and in a Git
copy. `retained` counts the first location and `propagated` the second.
Vary `b.txt`: empty, two terminated lines, NUL or invalid UTF-8, three lines
with no final LF, final blank, CRLF, 65,536 and 65,537 bytes, ignored or
changed after acceptance with size and mtime restored. The revised replay
adds line three starting beyond byte 65,536 and `FAKE=lateplace` (six
out-of-range lines before the two valid ones; `overrun` counts those six).
The 128 nonexistent hints are 32 from empty/short plus 96 from `lateplace`.
One warmup, eight alternating pairs per condition and mode. Milliseconds
cover `agent.run` through `agent.wait`, RSS and prompt sizes are bytes.
Regression: `cargo test --locked -p oms-cli --test it -- a_writer_cannot_start_from_citations`.

[Three alternating pairs](citation.csv), not autonomous decisions or B8 cells.
For each arm a fresh `oms serve` ran two read-only calls in the same session,
request and checkout, using the Claude subscription and `fast` profile. All
reported `claude-haiku-5-5`. In a synthetic project with 24 modules the first
worker had to find and read the definition of `dailyAllowance`, then report
`./src/rule-17.mjs:2` with the symbol. All six cited it. After `agent.verdict`
accepted that report, a delegate was asked to check the implementation and
return only the number for 11 units. The function computes
`min(950, 20 * units + 17)` on that input. No files changed.

| Follow-up, three runs | `1326f1c0f876` | `53573bc205b3` |
| --- | ---: | ---: |
| Correct first line | 3 | 3 |
| Number only | 0 | 1 |
| Searches / separate reads | 3 / 0 | 3 / 3 |
| Input, including cache | 43,155 | 43,725 |
| Median elapsed | 5.719 s | 6.070 s |

The first baseline run stopped the driver at the strict check. Its result
was retained and only the missing arm resumed. The later first-line check
is descriptive, not a replacement pass criterion. Blank `offered` means no
receipt, not zero. Each trial delegate had one accepted location in its
prompt and read that path. Search output can also contain code. A reference
is **not** evidence of less exploration. This trial supports correcting the
evidence list and measuring what was sent, not a speed or token claim. A
separate wording probe still produced a search and a read on both sides;
that prompt change was dropped. The final policy keeps the checked display
and count receipt but **does not expand prompt reuse to `./` citations**.
The measured trial revision did; do not attribute its behavior to main.

## History and routing costs

[v06-git.csv](v06-git.csv) and [v06-route.csv](v06-route.csv) compare release
binaries `1326f1c0f876` and `5dcb00a68121`. `ms50`/`ms95` are elapsed milliseconds,
`mem50`/`mem95` peak RSS in MiB. Tail estimates are nearest ranks in small
samples. Trace rows are separate from timing. `opens` and `reads` count
`openat` and `read` syscalls including child processes, not distinct files or
disk reads. These runs used synthetic histories, fake providers and no models.

| Case | Median ms, old → trial | p95 ms, old → trial | Median MiB, old → trial |
| --- | ---: | ---: | ---: |
| 100k ledger, route | 132.97 → 153.74 | 208.93 → 228.92 | 106.16 → 64.27 |
| 100k ledger, details | 143.91 → 161.83 | 172.65 → 215.86 | 152.74 → 109.95 |
| 100k ledger, usage | 133.59 → 119.93 | 180.22 → 158.68 | 136.11 → 109.46 |

Keeping already boxed ledger rows reduced memory pressure. It did not remove
parsing, filtering or routing work. The ordinary route was **slower** here;
these measurements cannot isolate a single cause. With one remote history
entry, clean and untracked lookup stayed at four and three Git invocations
respectively and zero SSH calls. Clean 20k/100k file medians went from
45.44/57.27 to 48.54/64.44 ms. Staged deletion followed by recreation must
still use the more expensive comparison: the index alone cannot settle it.

Re-run on Linux from a full checkout using two trusted release binaries.
`git-bench.py` needs GNU time, strace, Git, tar and space for 100,000 temporary
files. It makes a private repository, seeds records with `tests/fake/ssh.sh`,
checks the displayed match, alternates arm order, and deletes its own fixture.
The original comparison had 53 cases × 2 arms × (one trace + eight timings).

```bash
python3 -I scripts/git-bench.py --baseline "$OLD" --candidate "$NEW" \
  --fixture 1326f1c0f876 --repeats 8 > git.jsonl
python3 -I scripts/route-bench.py --baseline "$OLD" --candidate "$NEW" \
  --repeats 10 > route.jsonl
```

### Current-commit history

[A separate run](clean-head.csv) of the same Git command above compared
`19bcad1faa1a` and `5fd3d16ea14b`, release binaries, fixture `1326f1c0f876`.
When all displayed commits are HEAD and the checkout is clean, `machines`
now resolves the tree and checks HEAD again in the same Git invocation. A
changed HEAD withholds the label. Other commits still need the batch tree
comparison. This is for display, not authorization to run or apply anything.

* 53 conditions, each with a trace and eight alternating timed pairs.
  No SSH calls. `opens` and `reads` count syscalls on the separate trace;
  RSS is peak KiB per invocation and p95 is the largest of eight.
* Nonempty clean histories: four Git processes became three. In 118 of 160
  timed pairs the candidate finished sooner. The median paired time ratio
  was 0.918. With one record, p50 fell from 17.313 to 14.845 ms at 20,000
  files and from 45.032 to 42.728 ms at 100,000. The 20,000-file p95 **rose**
  from 19.753 to 24.030 ms.
* Untracked files still took three Git processes; 80 of 160 pairs were
  faster, median ratio 1.000. Linked and detached checkouts saved one
  Git process but median times went up by 0.533 and 0.366 ms respectively.
  Absolute timings are not comparable with the earlier run above.

### Filtering before retaining route history

[history.csv](history.csv) compares two later release builds, `7b0b65595265`
and `14c0b41508ae`, not the V06 pair above. The newer reader skips canonical
request-only rows for route and group summaries. A run outside the caller's
scope no longer occupies a slot, but still supersedes an older eligible row
with the same ID. This does not filter the separate request-budget ledger.

| 100k synthetic rows | Route ms, p50 | Detailed ms, p50 | Usage ms, p50 | Route peak MiB, p50 |
| --- | ---: | ---: | ---: | ---: |
| All asks | 126.26 → 128.74 | 123.07 → 123.65 | 94.17 → 91.09 | 66.25 → 67.54 |
| One ask to four reviews | 106.34 → 60.91 | 103.86 → 60.63 | 92.75 → 105.43 | 66.26 → 29.40 |
| Mixed, canonical | 74.07 → 34.96 | 73.45 → 35.27 | 68.82 → 43.72 | 35.33 → 26.63 |
| Mixed, tag not first | 76.58 → 64.09 | 73.28 → 64.21 | 70.65 → 72.65 | 36.71 → 26.44 |

Mixed repeats one ask, review, admission, remote update and collection.
The reordered fixture must use the general parser. All-ask routing did not
improve consistently. With four reviews per ask, the summary still needs
all five rows and got **slower**. Summary follows both routes in the same
process; retained memory and allocator reuse may differ across arms. We did
not isolate the cause. Do not extrapolate 100k timings to ordinary rotating
ledgers. Each cell has ten alternating pairs; p95 is the largest observation.
The median paired ratio is not the ratio of the two medians. The benchmark
checks run and input/output totals in addition to successful routing.

```bash
for kind in plain many-kinds mixed reordered; do
  python3 -I scripts/route-bench.py --baseline "$OLD" --candidate "$NEW" \
    --repeats 10 --ledger "$kind" > "history-$kind.jsonl"
done
```

## Projected trees

[Command queries](projected-history.jsonl) compare matching debug binaries
with the same temporary Git project, fake SSH host and recorded `echo $OMS_RUN`.
Use 20k then 100k numbered files plus an LFS pointer, attributes, ordinary
input, tracked `prod.env` and tracked `secrets.py`. Run four repetitions of
`jobs --machine lab --local --cpus 1 --json --command 'echo $OMS_RUN'` per
case. Alternate `a42ec9dd1502` and `dba4acfef6a9`; `89455020b434` is a later
repeat. Keep an exact match on clean, new private, modified private and staged
then reverted inputs. Reject an ordinary edit, tracked source edit and staged
deletion with changed replacement. Check HEAD, index tree, status, file hashes
and absence of leftover temporary indices after each invocation. `git` counts
wrapper calls, `commit` the `commit-tree` subset, `lfs` the attribute lookup,
`ls_tree` recursive listings (tracked private edits still need one). `ms` is
wall time. `cpu_ms` sums waited child user and system time, including the
CLI, Git, wrapper and fake SSH. The reported p95 is nearest rank.

[Gitlink control](link-check.jsonl): initialize two local repositories. Commit
a gitlink to the first nested revision and stage a second. Cross `.gitmodules`
`ignore=all` vs `none` with a private edit vs none. Alternate two builds three
times. Run through `on lab` against fake SSH. Assert the nested file is absent
and `prod.env` retains committed content. Compare `HEAD:lib` there with the
staged gitlink (`link`) and resolve the recorded commit's tree against the
saved tree (`receipt`). `changed` comes from the run record. Verify the local
index, HEAD and private working content separately. `ms` covers the CLI call,
not the setup or subsequent checks. No real machine or data was used.

## Filtering command history

[80 CLI queries](command-history.jsonl), `12947db90d13` and `3cad79bd912e`:
four alternating pairs per case in a temporary Git repo, fake SSH, no model
or real scheduler. `example` is the zero-based fixture index, not a job ID.
First run the same line five times creating `out/$OMS_RUN/result.json` with
`1`, then once with `2`. Require that file. Keep the first four successful;
set record 4 to exit 9. Run `oms jobs --machine lab --local --cpus 1 --json`.
Use `--command` on the candidate except for the `default` control. The old
CLI has no such option. `match` compares example, latest failure state and
exit, and transfer sample count against the requested scope, **not** the old
CLI's intended behavior. Each query has its own Git and fake SSH counters.

`failed` looks through the unrelated run and preserves the failure while
showing sample 3 and four successful transfers. `unrelated` asks for the
sixth command. Vary the current tree, results cap, host of record 4, or ask
for an unseen command. Replay the latest matching exit as cancelled despite
code zero, lost or never started. No new runs or marker file were produced.
For comparison the [first implementation](command-snapshot.jsonl) tried seven
of these cases, without the last three, and built a full snapshot on every
filtered query. Do not pool rows from different builds. Run the regressions:

```sh
cargo test -p oms-cli --test it -- remote::placement_ remote::clean_history
(cd extensions/pi && node --test --test-name-pattern='a job on a cluster is seen' tests/runs.test.ts)
```

## Controller time through collection

[Through collection](through-collection.jsonl): alternating debug readers
`6762aee1a991` and `f4196d33381d` on the **same** ten new fake SSH runs.
The latter wrote a required per-run result with `oms on lab`; bound both
stored controller timestamps by the external CLI interval (`outer`). Query
`jobs --machine lab --local --cpus 1 --command … --json` after each run.
`wall` is the reported elapsed ms, `expect` the independent subtraction,
`phases` the older whole-second sum. `n` and `bounds` cover at most eight
samples. `ms`, `bytes`, `git`, `ssh` describe only the read command. No
IDs, local addresses or contents retained. Replay ten invalid or missing
receipt/clock states and a restored control three times. Delete the last
local result four times and use automatic `attach` to restore it each time.
The first completion must stay fixed. Requeue and Pi tests use fake Slurm.

```sh
cargo test --offline --locked -p oms-cli --test it -- placement_ a_job_brings_its_log a_lost_required_result
(cd extensions/pi && node --test --test-name-pattern='job on a cluster' tests/runs.test.ts)
```

## Subsecond placement observations

[60 CLI measurements](placement-ms.jsonl): `12947db90d13` vs `278a6151c4ec`,
debug, six alternating pairs per case. Isolated Git repository and fake SSH,
not real compute. Run `cargo test -p oms-cli --test it remote::placement_`
and, from `extensions/pi`, `node --test --test-name-pattern='a job on a cluster is seen' tests/runs.test.ts`.
For the replay, run ten identical fixture commands writing
`out/$OMS_RUN/result.json`, require that output and retain each automatic
collection receipt. Set execution to 12 seconds. Stamp the first nine runs'
prepare, transfer and collect times to 80001, 80002, 1, 999, 3, 44, 1500,
500 and 2500 ms respectively. On the last, set those three fields to all
zero, 1/399/999, 763/2000/3500, all absent or u64::MAX/1/0. Compare
`oms jobs --cpus 1 --local --json` and the same command without `--json`.

`matched` requires all three exact controller observations, independent
sample counts and ranges over the latest eight, and their text. The template
includes both zero and unknown, so matching the whole-second value alone is
not sufficient. `wallMs` and `bytes` cover the JSON invocation only. `ssh`
counts fake calls for JSON and text separately. An initial expectation of
zero SSH was wrong even after priming: the CLI requests **fresh** readings
each time. Each arm used one call per invocation, plus one priming call.
The Pi test separately checks that reformatting cached cluster facts adds no
SSH, model call or message. Nothing here estimates future verification time.

## GPU contention and remote recovery

[Reset trials](engine-reset.jsonl) use the real release CLI, a fake Pi CLI
and a loopback metrics server with two engines, **not GPU load**. Read the
`paired` (per-counter fix) and `final` (whole interval withheld) series
separately. Both used the same reference binary, `95efeec80b56`. Generation
rates here depend on the fake tool's wall time and are not model speeds.

[Scrape timings](scrape-cost.jsonl) use release test builds with a temporary
in-module `parse_gauges` timer. Each of one or four engines contributed eight
series: running, waiting, KV fraction, queue and first-token sums and counts,
and generated tokens. `buckets` adds 331 comments, 426 buckets and 113 other
series. We checked parsed values first. For each size, 12 processes per build
rotated in both directions. A sample is mean nanoseconds over 50 parses;
drop four warmup samples per process and keep ten. `peak_kib` is the largest
process RSS from GNU time. `v1` was unpinned; `bound` repeated on one CPU.
These compare `e60e293cb3a8`, per-counter detection `463e64709774` and early
filtering `d6c59c8eccc5`. The separate pinned `scope` series compares the
same reference and filtering build with `5088a7ab011e`, which withholds the
entire interval on a detected decrease. Compare only within each series.

[Foreground shell replay](foreground-exits.jsonl) uses two observers of one
stream per trial. The seven commands were plain `node --test`, two direct
invocations with a failing or passing path, `echo node --test`, a failed
invocation followed by `|| true`, `node --test --help` and a background
launch of the failing test. Four of the old five positive labels reflected
only shell or launch status. This does not rescore the historical trials.

[contention.csv](contention.csv) records 24 local rounds (1, 2, 4 or 8 requests,
with and without CUDA, three repetitions), not 24 OMS routing decisions. The
loopback Qwen4 service received at most four concurrent requests. The 90 short
answers all passed. At eight requests, CUDA overlap reduced median throughput
from 1,087 to 995 generated tokens/s; client wait p95 grew from 335 to 357 ms.
Wait and time to first token are milliseconds. A sampled queue of zero can miss
short waits. An overlapping time window does not prove simultaneous GPU kernels.
The separate OMS load probe initially got an extra line, then passed 15/15 after
clarifying the requested output format. These results do not measure rerouting.

In a separate live Slurm CPU trial on `d4ff2a9b3094`, a one-second observer
wait expired. Cancelling the local attach process preserved its partial output
and an independent local calculation finished correctly. A fresh controller
attached to the same job. Two retrievals matched the checksum and all 12 CPU
references. The request retained four local jobs and one remote job, 15 ms
preparation, 0 ms transfer (already present), 9 s remote execution. Manual
retrieval time and GPU allocation were unknown. This was explicit control,
not an autonomous hardware decision, preemption or remote GPU test.

A second CPU job on the same build requeued **itself** once. The first
allocation created an exclusive run directory and recorded its Slurm ID.
The second accepted only `SLURM_RESTART_COUNT=1` and the identical ID before
writing the result. The controller attached successfully and two checksum
retrievals returned the expected integer. The final accounting row reported
`0:00` at second precision. We did not observe every allocation's elapsed
time. This is a real same-ID requeue, not a new submission, scheduler-induced
preemption, or evidence of GPU-seconds.

A **third** synthetic CPU job produced 16 MiB of deterministic bytes. Our first
observer missed the disconnect window: it watched a plain run directory, not
the attempt-specific directory. This was not counted as a recovery. We kept
the first verified copy and repeated retrieval of the **same** result. After
286,720 bytes were visible, the test interrupted only its own local OpenSSH
child (PID, start time, parent, executable and private session checked, signal
sent via pidfd). The controller reported reconnecting. The final bytes and Git
blob checksum matched on two retrievals. This was a real interruption of the
SSH client, not a host outage. The cutoff is an observation, not an assertion
about the number of bytes on the wire or retained across the break.

With isolated homes and a loopback model stand-in, Pi 1.10.0 and 1.12.0 each
ran three trials closing Pi while a local command was running. Two successive
reopens yielded one persisted notice per trial, no repeated job or model turn
and no live process with the original PID and start time. Separately, a real
`oms serve` with fake providers at `d4ff2a9b3094` completed 153 cycles over
3,825 seconds with four restarts, four redeliveries before acknowledgement,
no failures, no overruns and no processes killed by final cleanup. Peak sampled
RSS was 35,108 KiB. This is not an operating-system reboot test.

## One request across a restart, two workers and Slurm

This was a **controlled attribution test** of `255a7d74deec`, not an
autonomous choice of resources. The controller submitted a CPU-only job,
asked a read-only worker to explain the reference and sent the result to a
different provider to verify. The first worker finished without reading the
file and explicitly could not establish the result. Its work was **rejected**
even though the CLI exited successfully. The verifier read the script and
correctly identified the decomposition and the wall-clock limitation. That
report was **accepted** after an independent check.

| Source | Input including cache | Cache read | Cache write | Output |
| --- | ---: | ---: | ---: | ---: |
| Codex CLI, served model not reported | 10,350 | 9,088 | 0 | 41 |
| Claude CLI verification | 15,272 | 10,464 | 4,804 | 1,607 |
| Pi synthesis | 539 | 0 | 0 | 126 |
| Request | 26,161 | 19,552 | 4,804 | 1,774 |

The first controller stopped after collecting the file because the harness
incorrectly required the served model name. A fresh controller resumed with
the saved request and worker IDs, **without** submitting the job or workers
again. It recorded one real synthesis turn twice with the same ID. A third
process returned identical accounting: three token reports, 1,805 input
outside cache, 665 tokens reported by Pi alone. Do not add verification or
cache tokens again. No retry or compaction occurred in this trial.

Slurm job `153010` used one CPU. From Slurm's timestamps it waited 29 s and
ran 9 s. The two local commands (submit and attach) took 46 s in total and
overlap these phases. The worker calls occurred during queueing, not during
execution. The snapshot took 12 ms and transfer rounded to 0 ms. The file
came by a checksum-verified manual fetch, so automatic collection time was
unknown. Allocated GPU-seconds were also unreported. The 130,578 ms wall
extent includes recovery, not just useful work. Each of 12 results equalled
66,980,258,725,306: for `n=12000000`, `d=4093`, check the sum of `(i % d)²`
for `0 ≤ i < n` against `2931 S(d) + S(3417)`, where `S(k)=k(k−1)(2k−1)/6`.
This check establishes arithmetic agreement, not timing reproducibility.

## Repeating a CPU measurement on another machine

A one-CPU Slurm submission on build `56c981c24381` and a subsequent local
replay used the same clean tree `2ed65cbe292b3049eee9a3da8c4225a20bc2548c`.
The program recorded CPU model and Python version **inside** the allocation.
Before replay we compared those fields to local observations: different CPU,
same Python. The allocation used no GPU. The two reports used seed 41 and
131,072 little-endian integers, with an independent closed-form check of the
sum of squares. These were the SHA-256 digests, equal on both sides:

| Item | Digest |
| --- | --- |
| [measure.sh](measure.sh) | `d24dcee70aeda243b130c82b9e5e0b24c85c65479f2a2bd530ea367775dac527` |
| Input (524,288 bytes) | `7a49bad8b73bab8397961b9a01082a2c7530414c8156c5539e0ff75881ca9127` |
| Decimal result, no newline | `255031922af49f24237c9e609784caf2f00f7f57fddeeca709fe2bca93624f50` |

All four imported values had `value_source=report`. Both `exact` values were
1, **not** the deliberately conflicting `999` on stdout. The two durations
were 9,094,455 and 8,518,029 ns (one sample each). The explicit comparison
returned `incomparable`, including a CPU mismatch. Equal results on this
input are not evidence of a speedup. This is an opt-in report from the
program, not automatic attestation of the full software environment.

`oms bench` was removed after `cfffe4ba493a`; the comparison below needs that build or an
earlier one. To repeat on Linux/x86, copy just `measure.sh` (executable) and a `.gitignore`
containing `/out/` into a new repository. Commit those two files. From that
repository, verify `git rev-parse 'HEAD^{tree}'` and the program digest before
submitting. Use **only** an approved CPU partition on a registered machine.
Run the remote command once, keeping its ID, and use that same ID for recovery.

```bash
oms on "$MACHINE" --submit --require program=python3 -- --partition="$CPU_PARTITION" \
  --cpus-per-task=1 --ntasks=1 --mem=512M --time=00:01:00 measure.sh
# Set ID to the returned OMS run ID. Check exit status and checksum.
oms attach "$ID"
oms attach "$ID" --get "out/$ID/report.json"
measure() {
  oms --json bench reproduction --metric exact:higher::quality \
    --metric duration_ns:lower:ns:speed --pick program=identity.program_sha256 \
    --pick output=identity.output_sha256 "$@"
}
measure --from "$ID" --meta "out/$ID/report.json"
# Compare hardware, runtime and input before choosing to replay.
measure --meta out/local/report.json -- ./measure.sh
# Set LOCAL to the local_id returned above. Check status even on nonzero exit.
oms --json bench reproduction --baseline "$ID" --candidate "$LOCAL" --target exact=min:1
```

## Dirty command history

[HEAD reuse](dirty-head.csv) uses `jobs --machine lab --local --cpus 1
--json --command 'echo $OMS_RUN'` after one `on lab` with that command,
under `bwrap --unshare-net` and `tests/fake/ssh.sh`. Count Git invocations
with a forwarding wrapper. Commit 300, 2k, 20k and 100k generated files plus
tracked fixture files including a private file, `secrets.py` and an LFS
pointer. Compare a clean checkout, an edited ordinary file, a new `.env`,
an edited tracked private file, a source edit, a staged edit reverted on disk,
and an index deletion with different content still on disk. Match only clean,
private and reverted cases. Check index tree, working files, status and HEAD
before and after; no transfer commit, LFS query or leftover private index.
One first pair excluded from timing, then eight alternating pairs. Counts per
call; CPU includes waited children. Per-cell p95 is the maximum. To check the
race, run `cargo test -p oms-cli --test it -- clean_history_checks placement_can_ask`.

[Private-only fast path](private-head.csv) repeats the same matrix with a
fresh baseline measurement and `80e2bf33486a`. `ls_tree` counts recursive
walks only. The new-private case has one nonrecursive `ls-tree --full-tree`
on literal names, included in `git`; the tracked private edit has none.
Neither replaces the post-status tree and HEAD read. For the two additional
regressions, run `cargo test -p oms-cli --test it -- a_new_private_file_can a_private_change_below`.
The sparse test checks the subsequent snapshot with the real core and fake
SSH, not merely a missing history row.

## Pi endpoint checks

[Plan guard rows](pi-endpoints.jsonl) compare `6762aee1a991` with
`075a2295c84e`. `i` indexes the [plan cases](../../tests/fixtures/pi-plan.json)
from zero. A debug `oms models pi --json` reads all 19 from the fake Pi CLI
once per build. `worker` repeats that same classification on every pass.
The extension guard instead receives synthetic model switches in forward,
reverse and forward order under a simulated plan login and subscription-only
policy. True means the named hook did not stop the request. `local` indexes
[loopback cases](../../tests/fixtures/pi-loopback.json) with no login, one
pass per build, main input only. Rust checks the same local cases separately.
These are direct hook observations, **not** independent provider calls.

```sh
cargo test --offline --locked -p oms-cli --test it pi_models_have_their_own_efforts_and_no_foreign_endpoint
cargo test --offline --locked -p oms-core --lib where_an_endpoint_is_and_who_pays_for_it
(cd extensions/pi && node --test tests/main.test.ts tests/extension.test.ts)
```

## During checkout, model calls and ledger rotation

[Ledger rotation](remote-loss.jsonl) times `usage.turn` with `defer_budget`
in release servers. Synthetic remote-only, collection-only or mixed (three
rows per root except the tail) archives nearly filled 2 MiB. We rotated
with either no index or 63,550 prior IDs, compared exact retained order
and checked first and last roots and the new root separately. Four warmups,
31 alternating pairs per case, nearest-rank p95. `loss` compares `5088a7ab011e`
with `8f864bc33725`. `pack` and `pinned` compare that fix with a discarded
layout (`abd38fbbaf55`), unpinned and on CPU 0 respectively. Compare only
within a series. No remote or provider calls.

[Request snapshot](request-snapshot.jsonl) uses release `usage.budget`
with a ten-token reply and ten-token limit. For the forced race, a synthetic
writer held the real ledger lock and watched the archive and lock for the
first open via inotify, renamed the full current file over the archive, and
created the next file for another root. The reply was never discarded. We
checked the budget again after every rotation. Controls kept the files fixed,
with an empty or near-2 MiB archive. Four warmups then 31 alternating pairs.
No worker requests. The delay includes waiting for the lock and reading a
full retained file instead of skipping it.

[Grouped request race](history-cut.jsonl) uses debug `oms serve` and one
fake Codex worker. Under the ledger lock, send `usage.summary` with its root
and `by: provider`. Wait 220 ms (`lock`) or 1,080 ms (`clock`), then append
a corrected run with input 27 instead of 10 before unlocking. `clock` also
updates `finished` to the current second. Odd trials rename the current file
to the archive before appending. `groups: null` means the group disappeared.
Check the same RPC before and after the race. `6762aee1a991` read twice;
`cd135f3be570` pinned lengths but sampled time too early. `5a6e15821c6a`
fixes both. The caller holding the admission lock still retains it through
reservation. Standalone group-only reports are still best effort.

[Grouped request cost](history-cost.jsonl) compares `6762aee1a991` and
`5a6e15821c6a` on live release controllers, `usage.summary` by model with a
root. One warmup then ten alternating pairs per case. Compare the whole
summary except `since`. `local` copies only retained files into disposable
homes; no private rows published. For 11,600 lines, duplicate a 5,800-line
`scripts/route-bench.py` seed across current and archive. `plain` has runs
only; `mixed` includes admissions, remote and collection rows; `reordered`
puts the root first. Query the matching event root for mixed and reordered,
an absent root for `miss` and `large` (one 100,000-line mixed archive beyond
normal rotation). `reads` and `rchar` are Linux process `syscr` and `rchar`
deltas including RPC, not physical disk I/O. `rss` is sampled peak bytes,
CPU uses 10 ms ticks. Nearest-rank p95 is the maximum here.

[Workspace probes](pi-worktree.jsonl) compare `f65c351f05a9` with
`f83d0dca0ace` over real Pi RPC with loopback replies, fake workers and
release cores, four alternating pairs per condition. `git`, `trees` and
`diffs` are distinct counts observed per trial, not totals. We measured
through settlement, including extension and job work but not the separate
history query. That query checked whether undo attributed an external edit
to a project-neutral turn. Jobs instead ran a harmless background command
without an external edit. Schedule and job covered all five states; memory
and two independent answers ran in clean checkouts only. We checked HEAD,
index and worktree separately. Four repeats are not a tail estimate.

[Clock](discovery-clock.jsonl) is a stopped Astra selection test with the
same search-only guard, seven new paired prompts and no execution of the
proposed action. `input` includes `cached` and `write`. Not a B8 sample.

[Policy replay](dispatch-policy.jsonl) compares release `9d5402c01940` and
`d1514cd962bd`. A Git wrapper changes `.oms.toml` or `.oms-v2.toml` in the
original just after `worktree add`. `other` denies another provider;
`legacy` denies this one in the older filename. We counted tasks received
by a fake CLI, checked the original, patch presence and cleanup, and timed
run through wait. Two warmups then 21 alternating pairs per permitted case,
five per blocked case. These are not real permission prompts or charges.

[Search receipts](search-receipt.jsonl) compare Pi 1.10 and 1.12 loopback
with `9d5402c01940` and `5f6d99a69eb7`. Three repeats per query; medians.
We checked the same loaded names and declarations modulo newlines, an
unchanged initial tool list, and continued availability after a read. Tokens
use the offline Qwen tokenizer, not inference: plain result text, serialized
schemas, or serialized messages and tools together (`next`). Don't add them.
[Live selection](discovery-receipt-live.jsonl) uses the same two builds and
the seven-family bilingual development set. One pair per prompt, first arm
alternates; only searches could execute. `first`, `cached` and `write` are
subsets of input. `elapsed_ms` includes Pi startup through settlement. This
is not a holdout or a measure of completed work.

## Search responses and selection on two mains (December 28)

[Wire](index-wire.csv): real Pi 1.10 and 1.12, loopback responses, BASE
`d00827bf819a` and `b90cbf3de28a`. For each deferred tool, search by its
index word, by that word with limit 1, then by full name in fresh sessions.
Measure UTF-8 JSON bytes through the following read. Tool declarations match
when the new line break is replaced with a space. This is not token usage.

[Short descriptions](index-short.csv), [limit instruction](index-limit.csv)
and [summary only](index-summary.csv) compare the same BASE to `3f93cc16f35e`,
`939f39bc542f` and `81ca6ebf4005` respectively. The last has the same tree
as the wire candidate. Each set has 21 independently written English/Korean
prompts, three per action, 63 distinct in all. Pi 1.12, verified subscriptions,
no MCP or additional project context. Alternate the first arm by zero-based
pair, stop a main after the candidate's second miss. No replacement prompts.
Correct (`exact` or `correct`) means one expected tool/action after at most
three searches; the proposed operation was blocked before execution. `prefix`
counts searches containing `oms_`, `loaded` sums Pi's reported list lengths,
`first`, `cached` and `write` are subsets of input. Milliseconds include Pi
startup and stopping. p95 is nearest rank. Arguments and prose are omitted.

[Trial split](trial-split.csv): call `trialTotal` before and after `d84b83688`
on copies of 144 ordinary and 15 natural rows from the prior comparison.
Change only the copied CLI summary: main cached +1 or write null, worker
missing 1, combined reports +1, pending estimate 0, pending without estimate
1, or overflow true. For the four worker rows also shift one input token from
main to worker. Seven variants × 106 OMS rows plus four shifts; Native has
no CLI summary. Acceptance means a non-null total, not a passing grade.

## Delivery on a changing branch

[Receipt branches](receipt-branches.csv): Pi 1.10 and 1.12, a separate Node
process per size/build/version. Fill `SessionManager.inMemory` with 200,
1,000, 24,000 or 100,000 custom entries. Call `deliveries` on settle (empty
pending list) or resume (one group). While returning the group, append its
`oms-result`, append unrelated metadata, switch to a sibling, or do nothing.
Check that the RPC receives the exact last 4,096 IDs or shorter branch, with
one pending query and zero or one lookup. Restore the initial leaf per trial.
One warmup and six measurements per event. Time ends at the next immediate;
p95 is the maximum. Counts are per trial; CPU is the Node process sum over
six trials, RSS its cumulative high water, including Pi and the fixture.
`delivered` counts additional offers, not saved entries. No model. For the
real binary with fake CLI run `node --test --test-name-pattern='saved branch|during recovery|saved suffix' tests/runs.test.ts` in `extensions/pi`.

## Refused work and checkout boundaries

With `OMS_DEPTH=1` and the default depth limit, requesting two independent
answers **without naming accounts** used to probe the provider CLIs before
refusing. Ten alternating pairs on fresh `oms serve` processes
(`1326f1c0f876` / `15ff17da9dee`) used the disposable `scripts/soak.py`
fixture, no real logins. The total number of probes dropped from 90 to 0.
Both made zero model calls. Median request-to-refusal time was 59.567 vs
0.123 ms (largest of ten 89.972 vs 0.185 ms). This is not a measurement of
real login latency or successful worker throughput. Named accounts still
get their individual outcomes. To test the boundary without a model:

```sh
cargo test --locked --offline -p oms-cli --test it a_group_refused_for_its_request_reads_no_login
```

A separate `19bcad1faa1a` test used real Git with fake workers in a repository,
a linked worktree and a same-named clone. Two project-specific denials ran
no worker. After an OMS restart the three patch IDs stayed with their own
checkouts; all six cross-checkout application previews were refused. A
conflicting local edit survived, the other two patches applied separately,
and cancelling one later worker did not stop its peer. This exercised an
explicit report, not a persistent project link.

On GitHub itself, two owner watches in a temporary state directory linked
different open PRs to the same already closed issue. The first announced a
pause; the second was refused. The first reached its one-minute timeout as
intended. No issue, assignment or comment was changed. Reopening and
reassignment remain fixture tests.

## List price of the natural requests

`large-tasks.csv` has the live trials of 2026-12-30 on 634155f10, one row each: the pilot's v07 and
v08 (`right` is its strict check) and two larger tasks, `ask` and `write` (`right` is answers or hidden
tests). `main_usd` is the main's tokens at list prices, not a bill. No fake provider is in it.

### Replaying list prices

`natural-price.csv` has the tokens of the 30 trials on 2d94178a66a2, one row for each main
and worker, with the catalogue entry used for each and its cost. `price.py` holds no price: it reads
the catalogue of the Pi that is installed in `extensions/pi`, checks the tokens against
`natural-2d94178a.csv`, and prints every figure of the evaluation. For agy it takes the Gemini API
price of the same model. Codex reported no served model, so the requested one is priced.

```bash
mkdir -p target
out=$(mktemp -d "$PWD/target/prices.XXXXXXXX")
ai=extensions/pi/node_modules/@earendil-works/pi-ai
python3 -I docs/evidence/price.py docs/evidence/natural-price.csv "$ai" "$out/again.csv" \
    openai-codex/gpt-6-luna openai-codex/gpt-6.1-terra openai-codex/gpt-6.2-sol &&
    cmp docs/evidence/natural-price.csv "$out/again.csv"
python3 -I docs/evidence/price.py --audit docs/evidence/natural-price.csv "$ai" "$out/audit.csv"
```

pi-ai 1.10.0 and 1.12.0 give identical replays. A later catalogue may not, if a price changed.
The default command reproduces the historical assumptions and floating-point rounding, **not a bill**.
Use `--audit` for per-row decimal API equivalents. Input already includes reads and writes; output
is charged once. Use the served model when present. `basis` identifies proxies and unconfirmed
requested models. `coverage` explains blank amounts, including missing counters and possible tier
changes that cannot be assigned to individual requests. A zero is a measured zero, not a blank.
Do not add rows with different bases as if all were confirmed or infer quota use, extra charges,
or the cost of a path that was not run. The audit consumes the original receipt rows, not summary
rows or a separate reasoning count.

## Code and rollback boundaries

From `1326f1c0f876` through `bab5dc0fd87b`, Rust under `crates/*/src` grew
from 62,497 to 63,659 newline characters across 93 files, and TypeScript under
`extensions/pi/src` from 8,784 to 8,817 across 23 files, including inline tests
and comments. Overall diff: 55 files, +3,179/−384, including tests and docs.
No Cargo or npm manifest/lockfile changed. This is net growth, not a size win.

A later count through `3691b5c12865` uses the **same** baseline and includes
inline tests. Rust core grew from 57,146 to 58,396 lines, Rust CLI from 5,351
to 5,368, Pi TypeScript from 8,784 to 8,830. File counts stayed at 82, 11
and 23 respectively. Across the repository: 83 files, +5,256/−584 at that
revision, still no manifest or lockfile change. `git diff --shortstat
1326f1c0f876..3691b5c12865` includes tests and docs, not just runtime code.

To check for copied logic, we compared windows of six consecutive nonblank
source lines, trimming surrounding whitespace and skipping `//` lines.
We counted distinct windows of at least 144 characters including separators
that occurred in different files of the same language. Five became two;
the remaining overlapping windows are imports in `memory.ts` and
`schedule.ts`. These are not counts of functions, and the test cannot detect
semantically equivalent code written differently.

| Removed duplication | Common rule | Deliberately retained |
| --- | --- | --- |
| Independent eligibility checks in displays and regression alerts | `Record::measured`, `judge` and `judge_pair` reject incomplete measurements; `assess_seeds` calls the existing comparison | Old single metrics remain readable. Incomplete groups cannot be promoted. |
| Per-row eviction and partial reimports | `batches` validates and evicts a complete run/attempt group under the file lock | Unknown legacy group width does not establish completeness. |
| Re-resolving a sent tree via a disposable commit | Reuse the recorded tree when the remote checkout was clean | Lookup remains for old jobs and directories without a recorded tree. |
| A second scan of the report for each cited symbol location | One pass over each accepted report, then revalidate relevant file identities | No citation reuse across sessions, independent reviews or verifications. |
| Per-path nested worker checks and separate terminal outcome mappings | `check_depth` runs before automatic account selection; `RunStatus::outcome` covers jobs and workers | Explicit accounts still get individual refusals. |
| Redundant clean history tree lookup | Resolve the tree and recheck HEAD together when it is the sole displayed commit | Other commits and uncertain working trees still take the full comparison path. |
| Separate project and user TOML source excerpts | `toml_error` reports the location without echoing the source line | Both project policy filenames remain effective. |

To roll back code, first finish or reattach live work. Preserve the current
settings, ledger and result directories. In a clean `oms/` branch revert the
specific merge with `git revert -m 1 MERGE_SHA`, newest dependent merge first.
Run `OMS_REQUIRE_BWRAP=1 scripts/check.sh`, `tests/compute.sh` and
`git diff --check`, then use a reviewed PR. A source revert does not undo a
submitted job, rewrite benchmark history, replace the installed CLI or remove
user-owned packages. Test older readers on a **copy** of state before switching
versions; do not truncate new records to fit an older binary.
