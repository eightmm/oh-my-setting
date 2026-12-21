# Adaptive routing and patch integrity: evaluation notes

Baseline: `main` at `4eea2c8d381e`. Its full host gate passed 354 Rust and 178 Pi tests and the private install lifecycle. The locked release build matched the installed binary byte for byte. The modularization branch is not in this comparison.
A route preview is not a dispatch. A successful worker is not proof of adoption.

## What already existed

| Area | Baseline and decision |
| --- | --- |
| Direct work, read-only workers, isolated writes (§§1–3) | Already available. Keep the existing tools and `route.resolve`; don't classify each request. |
| Local models (§4) | Named execution, endpoint listing, pressure checks and shared server slots exist. Prior success was bound to the address but not to observable configuration. A queue can outlive its routing decision. |
| Pi, CLI discovery and billing (§§5,14,15) | Keep CLI execution. A model's vendor, login and quota pool need not match. A server listing is not tool-use proof. No common pool inferred across logins. |
| Outcomes (§6) | Action/mode-specific adoption already broke ties. No observations for the unexecuted alternative. |
| Context and reuse (§§7–8) | `digest`, memory, recap, history and project views exist. No general cross-worktree reuse of analysis or passing checks. |
| Parallel work (§9) | Dependency and scope filtering, conflict reporting, group retention and combined checks exist. A valid patch prefix could still omit whole files. |
| Verification and runtime (§§10–11) | Keep the full gate, workspace evidence, group driver lock and the existing journal. A stale or interrupted check is not current success. |
| Clusters and experiments (§§12–13) | Existing SSH/Slurm fixtures, per-cluster records, incremental logs, matched seeds and experiment conditions; no new scheduler or domain-specific policy. |
| Costs and evaluation (§§16–19) | The bounded usage ledger reports the final login. It cannot reconstruct the cost of all attempts, integration or unobserved alternatives. |

## Open pull requests

At audit all seven entries were open and GitHub reported conflicts with their respective bases. Compare behavior, not ancestry alone. No pull request was closed, branch deleted or old diff merged.

| PR | Head | Disposition |
| --- | --- | --- |
| #1072 | `9748a6b5f` | Obsolete. Pinning V1 installation to `main` would now install the wrong tree. |
| #1068 | `cbb3b2c21` | Local light routing, provider refresh and the opt-in Pi evaluation are in main. Extend rather than merge. |
| #1067 | `8cd6c1a7d` | Catalog shelves and the expanded model view are in main. |
| #1066 | `3dedde349` | Independent checks, author files and retention exist. Check both selected and reported model identities. |
| #1064 | `be43a943a` | Scheduling exists. The later ownership, handover and notification paths supersede the original open-session helpers. |
| #1049 | `b28622257` | Kept readings, refusal handling and AGY groups exist in the current adapters and billing guard. |
| #992 | `1314d2455` | Partial, superseded interface. RPC write failure handling and quota fixes exist. Local session selection uses `--session` and the directory/account; `attach` now follows remote jobs. Do not restore the conflicting command. |

## Routing examples and limits

The main model can do a small edit itself; neither preview nor delegation is mandatory. For long Slurm logs the operator can work from the bounded summary and fetch omitted ranges without sending a model request. These are choices, not evidence that a model picked the best tool. The examples below use the real Core with fake provider responses, not production prompts.

| Condition | Observed decision |
| --- | --- |
| Previously successful local Pi route, healthy server, fast request | Selected the local worker before subscriptions. |
| Deep review, write delegation or independent verification outside the automatic local lane | Listed the local option separately, not as a dispatched fallback. The author's selected or reported identity on the same login could not verify itself. |
| Local request too large for the known window | Refused even when named. A byte estimate is not a token count. |
| Local inference queue full | Unnamed fast work passed to Codex; named local work waited or timed out without a cloud call. |
| Codex exhausted | Automatic work went to Claude. Explicit Codex returned `quota_exhausted`; workspace spending controls were not mistaken for a timed reset. |
| AGY Gemini pool exhausted, third-party pool available | The automatic route could use a listed Claude model on AGY. It was not counted as a direct Claude plan. |
| Requested model removed while waiting | Refused rather than choosing the new default. |
| Enough judged work favors Claude over a soft preference for Codex | Preview named Claude as the adoption alternative; Codex remained first. No counterfactual score or extra inference. |

## Safety checks

- **Patch completeness.** On the baseline, removing a whole final file diff left a syntactically valid patch that OMS applied. A same-length replacement of a batch member also reached a dependent worker. With tree checks both cases are refused. The unrelated part remains available; an individual application or verification cannot bypass the check. No verifier was dispatched on substituted files. These reproductions do not establish the cause of an earlier intermittent missing-file report.
- **Queue admission.** A fake Pi route changed from loopback to a metered endpoint with the same model ID while waiting on load. The queued request was refused without dispatch. Without its synthetic cloud login, Pi instead removed the route from its listing. A separate unit test checks removal, lost write capability and a changed account. Reordering the catalog alone is harmless.
- **Live AGY discovery.** A read-only comparison of `agy models` with `oms-v2 models agy` matched eight distinct IDs after folding effort variants: six Google, two Anthropic. The shared third-party allowance also mentions GPT; it was not listed as an available model. This is a snapshot, not a fixed catalog or an inference test.

- **Goal handoff.** A Pi regression run before the guard incorrectly found a replacement goal in the destination. In a two-Core fixture, one caller observed a goal and another cleared and replaced it before the move. The new Core refused all 30 stale IDs and moved all 30 correct IDs. The baseline Core refused the unknown `goal_id` field in all 30 attempts, leaving the source intact. Older clients that omit IDs do not get this guarantee.
- **Cluster scope.** Baseline `machines.jobs` returned 23 rows from one registered Slurm cluster in a read-only check with a one-hour accounting window. No live submission or cancellation. A fake SSH/Slurm test covered four distinct responses at once (healthy, slow, missing accounting and unreachable). Completion of a job with the same number on a different machine neither closed the original nor allowed a duplicate submission. Separately, a named `--json machines NAME` probe returned prose; the fake SSH reproduction now parses JSON and verifies that formatting did not add a second connection.

### Random batch control

The [in-tree stress test](development.md) passed 240/240 trials on the host in 389 s after an initial worker-sandbox timeout on trial 0. It covered 1,158 parts, including 47 deliberately conflicting batches. Worker limits 2/4/8 were selected 86/77/77 times; retention 1/2 was selected 119/121 times. It checked run IDs, counts and outcomes, omissions, conflicts, worktree cleanup and the applied file manifest. This is an opt-in test, not part of the default gate. The timed run preceded an equivalent Clippy cleanup of the parent label comparison.

A separate private RPC driver used seed `271828 + trial` for trials 0–239 and rotated through 2, 4 and 8 parts (80 batches each; worker limits 8). Two simultaneous private repositories used separate homes. `keep_runs` was 1, 2 or 32. It checked conflicts, no-op and omission accounting, part attempts, preservation of an untracked file, worktree count and an independent expected file manifest after Git application in the fixture. It also checked binary bytes, large-file size and rename content. It did not check every text file's byte content. Baseline: **240/240** (1,120 parts, 20 deliberate first-attempt crashes). This is not the separate in-tree stress test, and ordinary generated cases did not exercise the two post-collection corruption cases above.

The intermediate debug build with the patch integrity fix (binary SHA-256 prefix `2df52a26529f`) also passed **240/240**. All 240 inputs and the reported included parts, omissions and conflicts matched by trial index. Both sets contained 33 conflicts and 12 cases of expected scope omissions. This does not prove the final build or rule out other races.

The release build `adc3c23e7304` also matched **240/240**. These measurements cover batch creation through the terminal group reply, excluding fixture setup and the independent manifest check. Both timing columns are for release builds; the debug run is for correctness only.

| Parts | Baseline median / p95 ms | Candidate median / p95 ms | Median paired change |
| --- | ---: | ---: | ---: |
| 2 | 571 / 909 | 555 / 733 | −5.9% |
| 4 | 972 / 1,643 | 907 / 1,206 | −9.1% |
| 8 | 1,879 / 3,193 | 1,843 / 2,063 | −6.1% |
| All | 975 / 2,941 | 907 / 1,994 | −7.1% |

158/240 cases finished sooner. The two builds ran in separate blocks, not interleaved: for each size the first ten pairs were slower on the candidate, the remaining pairs faster by median. Do not infer a causal speedup from these figures.

## Controlled measurements

Three blocks of 12 alternating launch pairs measured startup, not a warm turn. All 36 synthetic prompts with OMS reached the loopback model once without an auxiliary provider call. The intermediate UI used a debug Core path and the controls a release path. Do not attribute the difference to a particular source change. At this sample size nearest-rank p95 is the maximum.

| Block | Pi / with OMS first request, median ms | Paired extra first request, median / p95 ms | Paired extra to settlement, median / p95 ms |
| --- | ---: | ---: | ---: |
| Baseline 1 | 171.86 / 220.76 | 48.15 / 73.35 | 60.29 / 81.39 |
| Intermediate UI | 174.63 / 234.81 | 59.69 / 204.69 | 60.36 / 198.63 |
| Baseline 2 | 171.36 / 230.09 | 55.42 / 85.45 | 60.46 / 82.15 |

Only 1/24 control pairs and 0/12 candidate pairs were within 20 ms for the first request. There is no evidence of a startup improvement.

Two baseline blocks ran 140 synthetic collaboration cases, including 20 pairs per edit layout. With two disjoint files, one fake writer doing both edits took 344 ms median versus 608 ms for two workers and integration (99 vs 290 raw worker prompt tokens per case). On overlapping edits, including a separate resolution after a conflict, the medians were 335 vs 807 ms and 98 vs 394 tokens. One disjoint batch block measured 632 ms, the other 535 ms, so small timing differences are not convincing. The CLI stand-ins do no reasoning. This compares splitting a trivial edit with leaving it intact, not batching versus two separate serial runs.

A separate 140-case comparison used release binaries for baseline and `adc3c23e7304`, one block per build. Rows are matched by case index. The last column is the median of per-pair wall-time changes (negative is faster), not the difference of medians. p95 is nearest rank. All fixture assertions passed; raw prompt tokens and attempt counts were identical between versions for every pair.

| Fake workload | Pairs | Baseline median / p95 ms | Candidate median / p95 ms | Paired change |
| --- | ---: | ---: | ---: | ---: |
| Medium, single | 20 | 319 / 362 | 350 / 518 | +9.3% |
| Disjoint, single | 10 | 327 / 357 | 330 / 526 | +4.9% |
| Disjoint, batch | 10 | 565 / 665 | 569 / 795 | +3.9% |
| Overlap, single | 10 | 323 / 430 | 330 / 347 | −4.9% |
| Overlap, batch + resolution | 10 | 862 / 1,142 | 828 / 897 | −0.9% |
| Two independent reviews | 10 | 426 / 532 | 399 / 444 | −6.4% |

There is no demonstrated 20% speedup or prompt saving here. The slower single-writer tail needs attention; ordering and repeat variation prevent attributing all of it to the additional Git checks. Keep the integrity fix for correctness, not speed. This intermediate build predates the digest and handoff changes.

### Same number of writers: serial versus batch

A follow-up control fixed the number of fake Codex invocations, worker limits, and exact output bytes. Ten alternating serial/batch pairs per build and size ran from process startup through patch application, original-file preservation and the final worktree count. There was no simulated generation delay. The serial arm dispatched separate runs; the batch arm also sent scope and coordination instructions. Savings are medians of paired fractions, not ratios of medians.

| Build | Files | Serial median / p95 ms | Batch median / p95 ms | Paired wall saving | Raw prompts serial → batch |
| --- | ---: | ---: | ---: | ---: | ---: |
| Baseline | 2 | 721 / 915 | 436 / 938 | 19.97% | 196 → 300 |
| Baseline | 4 | 1,192 / 1,490 | 784 / 1,208 | 36.20% | 392 → 600 |
| `adc3c23e7304` | 2 | 790 / 944 | 560 / 578 | 31.38% | 196 → 300 |
| `adc3c23e7304` | 4 | 1,269 / 1,533 | 957 / 1,302 | 22.19% | 392 → 600 |

Both candidate sizes beat serial by more than 20% but used 53.06% more raw prompt tokens. **The joint target was missed.** Batch medians were slower on the candidate than on baseline. The two builds ran at different times, and these fixtures measure neither model quality nor billed or cached input.

### Request size and SDK lifecycle

The context fixture captures the first and second synthetic requests of Pi 1.10.0 with native tool search, with and without OMS. The loopback Qwen4 chat template measured **1,132** extra tokens on both requests in both controls (4,294 serialized characters). This is not billed usage or evidence of a cache hit. The components were 232 system, 81 bash, 499 agents, 158 status and 162 tool search.

A shorter tool description and keyword guide, keeping agents immediately callable, measured **917** additional tokens (3,491 characters). This is a 19.0% reduction in overhead, short of both 30% and 700 tokens. All 42 prescribed choices completed in the two arms. The capacity guard deferred live selection before the first generation; this does **not** establish spontaneous choice accuracy. Keep the original descriptions, and do not open the holdout on that evidence.

`node tests/sdk.ts` ran twice on the pinned baseline with synthetic loopback replies, not live inference. Each run settled 121 sessions, queued 20 submissions on two lanes, interrupted one request without replay and exited idle. Initial worker boot took 338/342 ms. For sequential requests 1–99 excluding request 0, median time to first request was 7.25/7.30 ms (p95 11.85/15.13 ms). This is not a comparison with model generation. The fixture is not production filesystem, billing or process isolation; it does not justify replacing the official CLI.

After adding the synchronized isolation pair, two host runs each settled 123 sessions, queued 20 submissions, interrupted one request without replay and exited idle. At all three synchronized turns the two sessions had distinct instructions, model settings and virtual file contents, despite reusing file names and tool call IDs. The first test draft incorrectly omitted the SDK's system message from the expected transcript; the assertion now checks it explicitly. Both new runs passed the distinct session history and wire assertions. Boot was 324/326 ms; the same 99 sequential warm samples per run measured 3.62/3.63 ms median and 6.36/6.88 ms p95 to first request. The pair was excluded from timings. The target of 30 ms was met in the fixture on both versions. No production worker startup change is implied.
