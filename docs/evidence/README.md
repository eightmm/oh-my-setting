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
- To audit completeness without invoking a model:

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
PY
```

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

## GPU contention and remote recovery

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

## Code and rollback boundaries

From `1326f1c0f876` through `bab5dc0fd87b`, Rust under `crates/*/src` grew
from 62,497 to 63,659 newline characters across 93 files, and TypeScript under
`extensions/pi/src` from 8,784 to 8,817 across 23 files, including inline tests
and comments. Overall diff: 55 files, +3,179/−384, including tests and docs.
No Cargo or npm manifest/lockfile changed. This is net growth, not a size win.

| Removed duplication | Common rule | Deliberately retained |
| --- | --- | --- |
| Independent eligibility checks in displays and regression alerts | `Record::measured`, `judge` and `judge_pair` reject incomplete measurements; `assess_seeds` calls the existing comparison | Old single metrics remain readable. Incomplete groups cannot be promoted. |
| Per-row eviction and partial reimports | `batches` validates and evicts a complete run/attempt group under the file lock | Unknown legacy group width does not establish completeness. |
| Re-resolving a sent tree via a disposable commit | Reuse the recorded tree when the remote checkout was clean | Lookup remains for old jobs and directories without a recorded tree. |
| A second scan of the report for each cited symbol location | One pass over each accepted report, then revalidate relevant file identities | No citation reuse across sessions, independent reviews or verifications. |
| Separate project and user TOML source excerpts | `toml_error` reports the location without echoing the source line | Both project policy filenames remain effective. |

To roll back code, first finish or reattach live work. Preserve the current
settings, ledger and result directories. In a clean `oms/` branch revert the
specific merge with `git revert -m 1 MERGE_SHA`, newest dependent merge first.
Run `OMS_REQUIRE_BWRAP=1 scripts/check.sh`, `tests/compute.sh` and
`git diff --check`, then use a reviewed PR. A source revert does not undo a
submitted job, rewrite benchmark history, replace the installed CLI or remove
user-owned packages. Test older readers on a **copy** of state before switching
versions; do not truncate new records to fit an older binary.
