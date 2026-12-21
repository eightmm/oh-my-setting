# Routing evaluation

## Starting point and integration decisions

Baseline `020c59a0` (main). The seven open PRs at the start conflicted with
current history; a conflict alone is not a reason to discard a behavior.
This is a comparison of features and tests, not a claim of patch equivalence.
No PR was closed or merged as part of the comparison.

| PR | Decision and current evidence |
| --- | --- |
| [#1072](https://github.com/eightmm/oh-my-setting/pull/1072) | Do not point V1 installation at main. Main now ships the replacement; follow [migration](migration.md) and `tests/install.sh`. |
| [#1068](https://github.com/eightmm/oh-my-setting/pull/1068) | Extend the existing `routing::lane`/`eligible` and Pi health path rather than restore the old local selector. [A05](evaluation.md#tool-use-by-a-local-model-a05) is a separate tool-use test, not evidence of adoption or independent verification. |
| [#1067](https://github.com/eightmm/oh-my-setting/pull/1067) | Do not restore hidden retired versions. `catalog::current` and the CLI retirement test keep current variants and reject superseded IDs. |
| [#1066](https://github.com/eightmm/oh-my-setting/pull/1066) | Keep the existing `author_of`, `verify` and served-model checks. Apply the original locality restriction before looking for another author; a refusal is not verification. |
| [#1064](https://github.com/eightmm/oh-my-setting/pull/1064) | Keep `schedule/dispatch.rs` and the current timer and approval protocol. `tests/it/schedule.rs` covers replayed approval, concurrent delivery, cancellation and ownership after disconnect. |
| [#1049](https://github.com/eightmm/oh-my-setting/pull/1049) | Reuse account readings and their original timestamps (`runs/accounts.rs`), AGY quota groups and provider refusal parsers. Do not add another limits cache. |
| [#992](https://github.com/eightmm/oh-my-setting/pull/992) | `billing::admit_at` already uses one reset-time snapshot; `extensions/pi/tests/core.test.ts` covers failed RPC writes removing pending requests. Local session semantics differ: the existing launcher resumes by directory/account and recency (`session.rs`); `oms attach` is now for remote commands. Do not replace it with the proposed local unique-match command. |

## Evidence boundaries

The baseline full check passed 364 Rust and 182 Pi tests plus the installer
lifecycle (one optional Rust stress test skipped). A clean release build on
the measurement host took 151.58 seconds and produced 11,304,776 bytes.
These numbers are host-specific. The Qwen chat-template fixture measured
1,132 and 1,131 extra first-request tokens in two baseline runs. This measures
request overhead, not provider bills or task completion.

`cargo test -p oms-cli --test it -- --ignored cross_process_dispatch_stress`
uses two real Cores and fake provider CLIs. Each round holds two provider
slots, checks queued cancellation and releases work. This tests admission
and completion, not the quality or throughput of any real model. The first
passing development run took 20.15 s: 100 distinct IDs, 90 successes with no
fallback, 10 cancellations before dispatch, 90 model CLI calls in total.
The first two test drafts incorrectly expected a slot-wait notice for a queued
request and counted the successful call in `attempts` (which records failed
alternatives). The final assertions use `agent.list` for queue state and the
fake command log for call counts.

The same test was then added to a disposable baseline checkout, leaving its
production code unchanged. Interleaving baseline/candidate, candidate/baseline,
baseline/candidate yielded 19.74/19.84, 18.00/20.07 and 19.10/19.75 seconds
(shown baseline/candidate in each pair). All six passed: 600 submitted jobs,
540 dispatches, 60 queued cancellations. The median rose from 19.10 to 19.84 s
(+3.9%). All three pairs were slower; the median gap was smaller than the 1.74 s
baseline range. No speedup is claimed. This test measures cross-process slots,
not the end-to-end parallel implementation target.

## Collaboration protocol

`extensions/pi/tests/autonomy-cases.ts` contains 20 synthetic Korean and
English tasks. The fixture is data, not a test result. Cases 0–4 are the light
subset; case 6 has two disjoint edits. The last four ask about incidents in
files; they do not actually inject those faults. See the CLI integration tests
for actual refusal, timeout, slot and recovery behavior.

| Arm | Same main model, fresh repository per trial |
| --- | --- |
| A | Pi alone |
| B | baseline OMS |
| C | candidate with `subscription-only` workers |
| D | candidate with `local-only` workers |
| E | candidate with default automatic selection |
| F | candidate with an extra instruction to consult a named Codex worker once |

To reproduce the **scripted** control, build both checkouts in debug mode,
install their locked Pi dependencies, then from the candidate's `extensions/pi`
run `node tests/route-matrix.ts /absolute/path/to/baseline`. Optional positional
arguments select a half-open range in 0–360. Each JSON line reports position,
arm, block, task, elapsed milliseconds, worker CLI names and serialized request
bytes (neither tokenizer counts nor billable usage). The model is a loopback
fixture; it reads the inputs and writes the supplied answers itself. The test
checks the dispatches and the resulting bytes, not the workers' judgment.

In the **live-main** protocol only F prescribes delegation. A scripted preflight that forces a worker in B–F
is a wiring check, **not** an autonomous trial. A loopback fake worker is seeded
with a successful named ask outside the measurement in B, D, E and F. It has no
prior checked patch or evidence of handling difficult tasks. With fake workers,
commercial and local refer to simulated route classes, not actual token savings.

For each of three planned blocks rotate ABCDEF by case index plus block index,
reversing order in odd blocks. Use the same main seed across arms per case and
block. Score exact trimmed answers and exact resulting file contents together;
keep failures, timeouts and disallowed actions. Record deferred admission before
inference separately. Compare paired quality before latency or token counts.
With few observations per cell, p95 is indicative only. Do not extrapolate
quality on short, deterministic edits to large repository work.

## Endurance protocol

The wall-clock experiment uses separate temporary homes for the baseline and
an intermediate source tree (`0f3288547189`, not a commit, binary SHA-256
`924f285249403ae8d83d70faf5ba879cbf69fa0df7345224a44beb47d45d6414`).
It predates multiple local fallback choices and inherited locality. It cannot
establish final-HEAD endurance or live provider stability.

Over 86,400 seconds the harness schedules one sample every 30 seconds including
both endpoints. Each sample runs a job and a fake worker, checks distinct IDs,
worktree isolation, an active goal and two recurring reminders (5 and 7 minutes).
Every tenth sample duplicates a deliberately hanging request and expects one
ID and a timeout. It restarts the Core every fifth sample starting at sample 1.
The planned counts are 2,881 samples, 5,762 IDs, 576 restarts and 288 timeouts.
RSS, open file descriptors and state size must stay below 256,000,000 bytes,
90 descriptors and 150,000,000 bytes respectively at each sample. Each fire must
be pending or acknowledged once. Starting the experiment is not a pass.
