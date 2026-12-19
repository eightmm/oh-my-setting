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
requests of that branch, whose cached prefix a provider then reads anew once:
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
used. Whatever else a pull request needs is in `oms-v2 ci --now`, which costs nothing until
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

## Without a model

Fake provider CLIs, release build, n = 10 unless noted.

| | |
|---|---|
| Core start | 4 ms |
| Pi until it answers, without and with OMS (n = 16 each) | 169 and 188 ms |
| Cancel until settled (n = 5) | 53 ms, at most 57 |
| 12 workers of 1 s from 4 sessions (n = 1) | 6 at once, 2.5 s, 12 finished once |
| Peak memory of a core | 7 MB |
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
| A01–A07 | `the advisor looks at what a turn changed, however it was changed`, `a_turn_is_compared_with_the_files_before_it` |
| R01–R03, R07 | `sessions_share_their_places_and_a_dead_one_gives_them_back`, `parallel_runs_respect_the_limit_and_finish_once_each` |
| R04, R05, R08, R09 | `agents go on over /new…`, `a_killed_core_leaves_nothing_running…`, `several_processes_settle_a_dead_run_once…`, `a background result arrives once…` |
| R06, R10 | `large_output_is_bounded_but_fully_stored`, `a_fallback_that_filled_up_meanwhile_is_passed_over` |
| U01, U03–U05 | `every line fits any size…`, `a transcript follows its run…`, `a cell shows each plan window…`, `what is not known is said, not guessed` |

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

## Not measured

Gemini models (their allowance was spent) and Google AI Ultra in Pi (no login),
crossing a real plan limit, `useG1Credits: false` at 100%, a model rerouted by
codex (its notice is parsed from a made-up example), the Hub over SSH, a large
repository, real work in several projects at once, and rates over many tasks.
