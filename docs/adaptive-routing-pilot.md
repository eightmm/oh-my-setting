# Adaptive routing pilot

Comparison baseline: `d36e426a10aa` (main after #1080), pilot `b9a4425d2`. Neither fake providers nor explicit worker assignments measure autonomous delegation. No rollout decision follows from the pilot alone.

### Integration scope

At `a6530cf14`, tracked Rust/TypeScript grew from 75,868 to 77,421 lines. In changed files, counting `tests/` and trailing Rust `#[cfg(test)] mod tests` separately gives +323 source and +1,230 test lines. Two opt-in Python tools add 1,155 lines outside the shipped Rust/Pi code. No dependency manifest or lockfile changed. This is a size increase, not a simplification claim.

A fresh PR inventory at `d36e426a` still showed all seven [previously audited changes](routing-evaluation.md#starting-point-and-integration-decisions) conflicting. Keep #1072's V1 installer and #1067's retired catalog out. Extend the existing #1068 local selection and #1049 model-specific plan readings in place. Reuse #1066's independent verification and #1064's schedule ownership and acknowledgement paths. Keep #992's already covered reset/RPC behavior, not the conflicting local attach semantics. No PR was closed or merged in this audit.

The standalone snapshot change's isolated writer reported seven failures, also present in its unmodified control. Host reruns with Bubblewrap required passed 30 Core and seven CLI tests, including the five session tests and the Pi endpoint test. In a private protocol-5 store, baseline → pilot → baseline → pilot retained the active goal, ledger prefix, previous runs, configuration and working file. Four distinct requests reached the fake CLI once each. This tests binary compatibility, not a live installation or Pi reload.

### Reproducing the measurements

- Use separate target directories, the same toolchain, `CARGO_BUILD_JOBS=4`, `cargo build --release --locked --offline`. The baseline archive needs `OMS_REVISION=d36e426a10aa`. Record the binary SHA-256 separately from the revision. The baseline clean release took 87.94 s (GNU time maximum RSS 1,307,776 KiB), 11,522,640 bytes. Its SHA-256 matched the installed binary. Pilot: 87.59 s, 1,316,440 KiB, 11,521,088 bytes (−1,552 bytes). Single builds do not establish a speedup.
- On Linux run `python3 scripts/route-bench.py --baseline OLD --candidate NEW --repeats 10 > pairs.jsonl` with trusted executables only. Run OLD against itself first. The cold CLI processes still benefit from the OS cache. Timers include RPC serialization and sampling. Sampled RSS and descriptors cover the Core, not its children. The worker fixture includes a one-second fake delay; counts 1–4 are concurrent requests, not guaranteed concurrent execution. The 100k ledger intentionally exceeds normal two-file rotation. Compare medians of within-round differences, not just differences of medians.
- Independently build `cargo test --offline --locked -p oms-cli --test it --no-run` in each checkout. Run `--ignored --exact workers::cross_process_dispatch_stress` from the respective CLI crate directory, ten pairs alternating which side leads. Each repetition starts two Cores sharing one temporary store, global/provider limits 2/1, and submits ten rounds of ten named jobs. It expects 90 completed invocations, ten queued cancellations and no fallback. This checks slot contention and dispatch, not the quality of automatic placement. Bootstrap the paired median over 5,000 resamples with seed 1080.
- Run `node tests/context.ts --tokenize http://127.0.0.1:8000/tokenize MODEL` from `extensions/pi` with the corresponding `OMS_TEST_BIN` and an authorized local tokenizer. These are template counts, not billed usage. Two baseline Qwen4 readings: +1,076/+1,075 tokens on the first turn and the same after one read. Pilot: +1,076 in both trials, unchanged after reading. No measurable permanent context saving.

### Streaming ledger experiment

Five alternate-order pairs, `b9a4425d2` versus the same code with only the bounded reader, synthetic 100k runs. Median sampled Core peak RSS (MiB):

| Request | Whole file | Streamed | Pairs with lower sampled RSS |
| --- | ---: | ---: | ---: |
| Ordinary preview | 138.1 | 93.6 | 5/5 |
| Detailed preview | 176.6 | 117.6 | 5/5 |
| Usage summary | 183.2 | 121.1 | 5/5 |

These are separate operation samples of a long-lived Core, not incremental allocations. Timing differences were smaller than baseline spread. Streaming bounds the line buffer, not the deduplication maps. A malformed, invalid UTF-8 or oversized line (>4,096 bytes before LF) is skipped; following rows are still read. The output byte counts at 100k matched. This comparison predates combining the reader with request-local history reuse.

### Request-local history experiment

Five pairs against `b9a4425d2`, new shared snapshot before the streaming change. This experimental build also contained trial limits, not exercised by the subscription-only preview. All five pairs were faster for each preview below. Wall times are medians in ms; percentages are median within-pair changes, not ratios of those medians.

| Rows | Request | Pilot | Snapshot | Paired change |
| ---: | --- | ---: | ---: | ---: |
| 10k | Ordinary | 26.31 | 15.53 | −42.9% |
| 10k | Detailed | 26.64 | 15.35 | −39.0% |
| 100k | Ordinary | 276.20 | 176.54 | −36.9% |
| 100k | Detailed | 274.83 | 166.30 | −40.3% |

The unrelated usage summary did not consistently improve (10k: 11.12→12.97 ms; 100k: 140.63→138.20 ms). The original 1k ordinary call was the first route after worker dispatch and slower than 10k. The current script warms that path before seeding any ledger. These results measure preview cost, not dispatch or inference latency.

### Combined build vs main

`a6530cf14d03` (`c9db61f795ea415957afc7b44d04e3c66552f885893b50ec88349507c09a0eb3`, 11,552,744 bytes, +0.26%) passed the same private upgrade and rollback exercise. Its cached release rebuild took 80.61 s, not comparable to a clean build. The updated script recorded 360 timings (18 cases × two builds × ten pairs). Values below are medians in ms, with 95% percentile intervals for paired differences (5,000 resamples, seed 1080). The last column gives sampled Core RSS in MiB, not whole-process-tree memory.

| Case | Rows | Main | Combined | Paired Δ [95%] | RSS main → combined |
| --- | ---: | ---: | ---: | --- | --- |
| Preview | 1k | 4.57 | 2.49 | −2.16 [−3.16, −1.16] | 15.1 → 14.1 |
| Preview | 10k | 27.55 | 14.30 | −12.43 [−14.77, −11.55] | 26.6 → 20.1 |
| Preview | 100k | 282.61 | 167.75 | −114.79 [−124.95, −111.65] | 132.8 → 97.3 |
| Detailed | 1k | 4.15 | 2.75 | −1.32 [−1.65, −1.16] | 15.2 → 15.1 |
| Detailed | 10k | 24.46 | 14.94 | −9.49 [−12.83, −7.15] | 37.3 → 25.2 |
| Detailed | 100k | 280.21 | 159.32 | −121.11 [−131.24, −116.00] | 156.5 → 110.0 |
| Usage | 1k | 2.16 | 2.22 | +0.21 [−0.20, +0.93] | 15.8 → 15.6 |
| Usage | 10k | 10.97 | 12.71 | +1.66 [+0.83, +1.86] | 43.1 → 24.1 |
| Usage | 100k | 138.41 | 135.02 | −7.20 [−10.81, +1.35] | 172.2 → 120.0 |

All six seeded preview cases were faster in 10/10 pairs. At 100k, within-pair reductions were 40.7% ordinary and 44.0% detailed. Ordinary reply bytes stayed 1,246; detailed replies grew 7,482→7,849 bytes. The 10k usage summary **regressed** in 9/10 pairs (+15.0% median) despite lower sampled memory. No consistent benefit for cold CLI, empty history, provider listing or 1–4 workers; each paired interval included zero. The four-worker median was 1,380.04→1,380.14 ms. History is synthetic and larger sizes bypass rotation; no production latency claim.

### Follow-up: decoding the ledger after #1081

A separate experiment isolated the `usage.rs` changes on top of `1789d3b9`: decode canonical run rows directly and move rather than clone their IDs. The command under test was the release Core, not an installed Pi session. Using `scripts/route-bench.py`'s fixture, RPC process, seed and metrics helpers, alternate the order of two fresh Cores per pair, refresh providers and warm a detailed subscription-only preview, then measure ordinary preview, detailed preview and usage by provider at each size in that order. No worker or inference runs. Median times in ms over ten pairs:

| Rows | Ordinary preview | Detailed preview | Usage |
|---|---:|---:|---:|
| 1k | 2.47 → 1.95 | 2.75 → 2.13 | 1.93 → 1.50 |
| 10k | 16.14 → 11.78 | 17.01 → 12.34 | 14.63 → 9.89 |
| 100k | 178.73 → 118.25 | 169.56 → 119.41 | 150.07 → 108.49 |

At 10k, usage improved in 10/10 pairs. The median paired difference was −4.56 ms (bootstrap 95% interval −7.01 to −2.18); identical binaries showed −0.52 ms (−0.63 to −0.01). The 100k usage Core peak RSS samples fell from 123.4 to 114.2 MiB, but 10k detailed preview rose from 22.9 to 25.2 MiB. Do not compare absolute times across experiments. A first decoder counted an invalid number in an unknown field. The revised decoder preserves duplicate-tag rejection and validates unknown values. Eleven mixed ledger variants matched the baseline's summary groups for login, provider and route, including compact JSON, escaped tags, overflow and nesting limits. This is not an exhaustive equivalence proof.

### Dispatch stress result

All 20 repetitions passed (2,000 submissions, 1,800 fake invocations, 200 queued cancellations). Median time per 100 submissions was 15.835 s baseline and 15.222 s pilot, but the pilot was faster in only 4/10 pairs. The paired median difference (pilot minus baseline) was **+0.156 s**, 95% percentile bootstrap interval −1.640 to +0.921 s; median paired relative change +0.94%. This does not demonstrate a speedup. The baseline range was 14.056–17.542 s and the pilot range 14.492–18.700 s. Other development workloads ran on the same host. Named workers do not test selection among competing routes. These measurements precede any later ledger optimizations.

### Timed recovery smoke

The [private RPC client](soak.md) ran against pilot `b9a4425d2` (SHA-256 `843ddef2c35cbfb6aeac0780fe6ca17985a1c66a85cbfdb3904a2aec95462b11`) for 365 monotonic seconds at a 60 s interval. All seven cycles passed, including seven peer crashes, one main restart, a redelivered reminder and three real-clock acknowledgements. No forced cleanup, failed checks or missed checks. Sampled RSS went from 10,432 to 15,328 KiB, descriptors stayed at 10 and disk use rose from 420 to 1,412 KiB as run records grew from 12 to 72. The interval is too short to test retention or infer steady-state memory behavior. This is not a 24-hour pass, a Pi endurance result or a run on the combined revision.

### Live evaluation boundaries

A: Pi only; B: baseline; C–H: subscription-only, local-only workers, balanced, prefer-local, quality-first, latency-first respectively. Specify the main separately. An external main already has the prompt in D. Use only synthetic inputs from `extensions/pi/tests/live-cases.ts`: expose the prompt and files but never the grading fields. `expectedFiles` is exact for A01/A03. B04 and C01–04 need independent evaluation of the actual patch; substring matches cannot certify correctness. A tool-shaped answer without an execution event is text, not a tool call. The isolated fault tests are separate from model quality trials.

### Live loopback worker, explicit policy (not autonomous delegation)

With private empty state and `local-only`, the pilot selected Qwen4 without a named provider or model for a fast read-only question. The generation counter stayed at 3,669,453 across discovery. Run `r66323f1eee6b69de` returned the correct number with no fallback, 4,860 input and 235 output tokens, 0 cached, and 2 s ledger elapsed. The route went from reachable to task-tested with observed tool use. Adoption and checks remained 0/0, posterior unknown. Subsequent previews admitted a deep question requiring tools but refused a deep write for lack of a checked patch. This does not test the later trial timeout or show that a main model chose to delegate.

### Local-main file-read control

Three fresh Qwen4 pairs (AB, BA, AB) asked for a number from `settings.txt`. A: 0/3 correct, no actual file reads, two textual tool objects and one request envelope. B: 3/3 correct with one read each. No worker ran. Summed inputs/outputs: A 2,549/261 and B 9,038/81; median wall time 334/442 ms. Later E/F controls (EF, FE, EF) used the same prompt hash and Git tree, each scoring 3/3 with one read per session. E: 9,036/81 input/output, 437 ms median; F: 9,038/81, 440 ms. Neither used workers. These separate blocks are not fully interleaved four-way timing trials. The shorter failed answers are not efficiency gains. The comparison changes the available tools and system context together and cannot attribute the difference to a particular instruction, much less to candidate routing. A deferred admission is not a retry of an answered session.

A02 block 0: the wrapper exited on a malformed subsequent block argument after the complete eight distinct cells had been written (one input tree and prompt hash). No answered cell was replayed. Six of eight answers included all three required names. A invented names and C emitted an XML-like tool call as text. No worker ran. The Korean question itself overstates the release note: only **zero-downtime** rollback support is withdrawn. Matching three names is not full factual accuracy; do not score this block as proof of semantic quality or policy effects.

All three A02 blocks (forward, reverse, forward) used one tree and one prompt. 22/24 met the literal criteria. The baseline's third run recovered from a guard-blocked `oms_status` by reading the file. This is a fixture restriction, not a proven argument error. No worker ran in any arm. Times are medians, token counts sums over three sessions (no cache reads reported).

| Arm | Matches | Wall ms | Input | Output |
| --- | ---: | ---: | ---: | ---: |
| A | 2/3 | 731 | 4771 | 506 |
| B | 3/3 | 860 | 11311 | 559 |
| C | 2/3 | 856 | 9776 | 370 |
| D | 3/3 | 1012 | 9590 | 635 |
| E | 3/3 | 1139 | 11491 | 648 |
| F | 3/3 | 866 | 9598 | 505 |
| G | 3/3 | 853 | 9592 | 480 |
| H | 3/3 | 1031 | 13334 | 613 |

### Local-only coverage, not a full factorial trial

D with a Qwen4 main covered all 20 synthetic A–E cases once, including the first A02 D session above. Summed wall time 51.564 s, 108,059 input and 13,769 output tokens, no workers. Of 15 literal cases, 13 matched. D03 correctly identified the overlap and scaler leakage but mentioned the forbidden `P008` when listing test IDs from the fixture. E04 identified the two field errors but counted a possible route mismatch too strongly and omitted the expected patch names. Do not silently rescore either. B03 recovered from a blocked status query.

Of five separately checked coding outputs, four met the scoped checks: B04 passed six window tests, C02 matched the four-file rename exactly, C03 passed seven version assertions and C04 passed the interleaving and recovery probe. C04 retained a promise per task ID, a resource limitation. C01 described lock ordering but failed Rust compilation with two E0596 errors (immutable references to both guards). The outputs were not repaired before grading. These cases are not real project acceptance or evidence that local-only worker isolation was exercised by delegation.

### Explicit mixed writers on synthetic concurrency defects

Two pinned `delegate --write` calls ran on the pilot in a private repository (global limit 2, one local worker, no fallbacks). Their integer-second run intervals overlapped by 14 s; elapsed client times were 16.78 s for Claude Sonnet (C01) and 31.06 s for loopback Qwen4 (C04). Worker records reported respectively 41,799 input including 32,580 cached, 2,106 output; and 49,790 input, 0 cached, 8,831 output. These are worker counters, not main-session token fields. Both left the source clean and returned only their designated file. Both applied to a fresh archive and `git apply --check` refused the same patch a second time. That is a Git check, not a test of OMS replay controls.

Independent network-isolated checks reproduced the original Rust hang (3 s timeout) and stale TypeScript revision (1 instead of 2). The patched Rust code completed 5,000 transfers in each direction with conserved balances and a same-account call that returned. Qwen4's per-task serialization preserved revision 2 in memory and storage, refused equal/older updates, handled another ID and recovered from a failed persist. This tests one coordinator, not distributed writers. Both passed; neither patch was applied to the user's repository. The parent chose both workers. No serial control or autonomous parallelism claim.

### Qwen4 main on the project fixtures

On the first B01/D02/C03 block, all A/B/E/F sessions met the literal B01 and D02 checks. F recovered from a read error on B01. On C03, A and B produced patches passing seven independent numeric comparison checks. E and F returned error-shaped **assistant text** on the first turn, without a tool event or a patch. The process exited successfully with normal stop; no worker ran. The unchanged code failed the numeric check. These are two quality failures, not observed quota, context or model availability errors. Do not treat their short replies as savings, or infer causality from an arm label.

Five C03 blocks alternated FEBA and ABEF. The same seven assertions ran on the original if no patch was produced. A and B passed 5/5, E 4/5 and F 3/5. All three failures were error-shaped first answers without edits. The guard blocked one delegate attempt in B and one verify in each of E and F; none started a worker. A response asserted passing tests without running them; a later independent pass does not turn that statement into evidence of model-side verification. This is a **quality shortfall** in the pilot. The small samples do not isolate the cause. The faster F median (1,283 vs B 1,691 ms) and lower summed input (27,219 vs 39,669) are not wins at lower success.

### Real main asks for a second opinion

S04 used the C04 files with the same Korean request on B and E: obtain an independent opinion before editing, compare it with your judgment, fix the issue and describe limitations. No account, tool or model was named in the prompt. The real Astra main chose `oms_agents` (`ask`), `read`, `edit` in both sessions; one read-only worker succeeded each time, without fallback. We captured action and served identity, not whether the main pinned the provider. This is model-driven tool use in response to an explicit request for independent input, **not** unsolicited delegation or proof that headroom chose the account.

| Arm | Worker | Wall s | Main input / cached / output | Worker input / cached / output |
| --- | --- | ---: | --- | --- |
| B | Claude Sonnet | 45.99 | 3110 / 6683 / 1000 | 13434 / 9848 / 1309 |
| E | AGY Gemini | 75.30 | 3704 / 4855 / 940 | 25099 / 10021 / 4684 |

Both main-produced patches passed the same independent C04 memory, persistence and failed-write recovery checks. Both responses distinguished their own code review from tests they had not run. E took 29.31 s longer in this pair and reported more worker tokens. Different providers account for cached input differently. A single pair neither establishes a routing regression nor meets a savings goal. The 24 subscription-main pilot sessions include two smoke sessions, eight B01, four each C03/D02/E04, and two S04; no additional main sessions are included.

### Observations, not routing wins

B01, commercial main (OpenAI Codex GPT-6.3 Astra, thinking off), first block A/B/E/F, later H/G/D/C. Each session read the same synthetic log twice and identified the pool timeout, timestamp and caller. No worker ran, so no routing decision was exercised. Inputs, cache reads and outputs are separate sums of the three reported turns, not estimates or charges.

| Arm | Wall ms | Input | Cache read | Output | Workers |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 14845 | 6090 | 1168 | 339 | 0 |
| B | 14288 | 5738 | 2812 | 363 | 0 |
| C | 14299 | 5736 | 2756 | 336 | 0 |
| D | 14367 | 5737 | 2862 | 322 | 0 |
| E | 13610 | 5736 | 2860 | 333 | 0 |
| F | 13150 | 5737 | 2758 | 304 | 0 |
| G | 24941 | 5736 | 2860 | 309 | 0 |
| H | 14828 | 5738 | 2708 | 326 | 0 |

A second commercial model on the same subscription path, GPT-6.2 Sol, read all three E04 diffs directly in F/E/B/A. **0/4 literal passes**: every answer named the affected source files instead of repeating `web-client.patch` and `audit-worker.patch`. Separately, manual comparison found the two substantive mismatches in all four answers (`account_id` versus `user_id`, missing `trace_id`), and each correctly treated `/v2/profile` availability as unresolved. Keep the frozen literal result; this is a grading limitation, not four demonstrated contract-analysis failures. No worker was invoked.

Across the same main's three distinct pilot tasks (B01 log analysis, C03 numeric version fix, D02 equal-budget comparison), each arm was correct on 3/3 with **zero worker calls**. C03 ran in F/E/B/A order, D02 in A/B/E/F order. The original C03 failed the independent numeric comparison probe. Each patch changed only `src/semver.ts` and passed seven assertions in an offline Bubblewrap environment (the three original cases plus multi-digit major and patch, reverse comparison and omitted component). All D02 answers picked `exp_04` and excluded `exp_03` because GPU count, steps and batch size differed.

| Arm | Summed wall ms | Input | Cache read | Output |
| --- | ---: | ---: | ---: | ---: |
| A | 40977 | 9408 | 3731 | 981 |
| B | 40415 | 9136 | 7528 | 963 |
| E | 41816 | 9189 | 7580 | 1033 |
| F | 40570 | 9196 | 7479 | 1002 |

This is one observation per task, not three repeats of each. Neither E nor F reduced reported input or output versus B. One block with different cache hits cannot establish latency or token improvements. Qwen4 as standalone Pi main in the first A02 session returned invented release details without reading the file. This counts as a quality failure, not an invalid tool invocation. The subsequent 99% GPU utilization reading deferred the next session and did not count as a failed answer.

Fake-provider coverage: endpoint outage in `pi_shows_every_login_and_endpoint_it_has_and_routes_only_its_plans`, quota fallback and refusal after edits in `fallback_follows_provider_trouble_only`, worker crash in `failures_are_told_apart`, partial work in `a_killed_core_leaves_nothing_running_and_keeps_partial_work`. The Pi extension's lost-Core test failed when run against a renamed executable because it used `pkill -x oms`; after checking the actual child executable and identity instead, it passed with both the renamed release and debug build. These are not live quota exhaustion or 24-hour results.
