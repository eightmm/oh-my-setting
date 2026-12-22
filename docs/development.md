# Development

`scripts/check.sh` is the whole gate: format, clippy, Rust tests, type check,
extension tests with the real Pi, and the install lifecycle. CI and the pre-push
hook run the same script. CI is defined in `.github/workflows/ci.yml` on `main`.
It calls no model. Use `oms/<topic>` branches and open PRs to `main`.

| Tests | What runs |
|---|---|
| `crates/oms-core/src` | parsers, routing, billing, processes, worktrees |
| `crates/oms-cli/tests/it` | the real binary with fake CLIs (`tests/fake/provider.sh`) |
| `extensions/pi/tests` | the extension with the real binary, the Hub, and real Pi driven by a local model |
| `tests/install.sh` | install, reinstall, uninstall in a private HOME |

A fake CLI behaves as the task says: `FAKE=crash`, or `FAKE=quota@codex` for one
provider only. `tests/fixtures/streams` holds real captured streams with ids and
paths removed; the Pi one is written after Pi's documentation.

**Disposable implementation checks:** from a Git checkout, run e.g.
`python3 scripts/scratch.py -- cargo test --locked -p oms-core --lib`.
It checks out committed HEAD, not your working edits. The foreground command
gets its own worktree, `TMPDIR` and `CARGO_TARGET_DIR` under
`$XDG_CACHE_HOME/oms/scratch` (default `~/.cache/oms/scratch`). Keep anything
you need outside the two disposable output directories. Only run trusted,
synchronous commands; this isn't a sandbox or a launcher for services.
After a successful command the helper removes its own clean detached checkout
and both outputs. On failure, changed HEAD, staged, unstaged, ignored or new
files it leaves the directory at the printed path for inspection. Save edits
before disposing of it. No earlier worktree, shared cache, or system temp
directory is swept. `git worktree list` includes retained worktrees.

**Build identity:** keep a separate Cargo target directory per checkout for
verification and installation. A reused build script reads the active checkout
when it runs, but Cargo can also reuse the *entire* previous binary without
running that script, for example after a docs-only commit in another worktree.
For a clean release, leave `OMS_REVISION` unset and compare `oms --version`
from the actual build output with `git rev-parse --short=12 HEAD` before use.

**One Node:** `.node-version` names the only version that is tested, the newest
LTS. The gate and CI refuse any other. It matters only for the extension; the
core does not use Node.

**Trace a worker:** start at `crates/oms-core/src/runs.rs` for shared state,
steering and cancellation. The files under `runs/` implement the same `Manager`:

- `admission.rs` validates a request and reserves capacity. `accounts.rs` reads
  login status and asks `routing.rs` for a plan.
- `drive.rs` decides whether to wait or try another account. `execute.rs` runs
  one attempt. `changes.rs` collects the patch from `workspace/checkout.rs`.
- `journal.rs` orders writes and publishes completion. `recovery.rs` reconciles
  those records after a crash. `job.rs` and `group.rs` handle shell commands
  and groups respectively.

To trace a goal check, `goal.rs` gathers observations before `goal/transition.rs`
applies the request under lock. `goal/evidence.rs` ties a run to the goal;
`verify/evidence.rs` judges the check result. Command discovery lives in
`verify.rs` and `verify/sources.rs`, not in the presentation layer.

For scheduled work, `schedule/clock.rs` computes times, `dispatch.rs` claims
work and `timer.rs` starts detached ticks. For remote work, `remote/transport.rs`
handles SSH, `accounting.rs` matches Slurm jobs and `records.rs` persists them.

**Add a provider:** one file in `provider/` with `command`, `events` and `probe`,
one variant in `provider::Kind`, a captured stream, and a branch in the fake.
Measure read-only enforcement with a live attempt to write before you claim it.

**Try another Pi version:** `PI_TEST_BIN=/path/to/pi npm test` in
`extensions/pi`. The tested version is pinned in `package.json`.

**Measure the experimental Pi SDK path:** in `extensions/pi`, run
`node tests/sdk.ts` separately from the gate. It creates a private HOME,
uses a loopback responder and emits JSON lines, not tasks or credentials.
Boot/import and each task's first request, round trip, RSS and cancellation
are separate. Exclude the first task of each process for warm measurements;
include it for a cold or whole-batch comparison. The 20 queued submissions
share two execution slots, not 20 active sessions. Two additional sessions
(`kind: isolated`) wait for each other on each loopback request. They reuse
tool call IDs and virtual filenames with different contents. Exclude them
from timing comparisons: this deliberately forces interleaving to check
instructions, model settings and tool history. Intentionally failed,
aborted and out-of-scope reads count as successful test cases only if they
fail as expected. The result is a lifecycle test, not a benchmark of a
model's answers or a production SDK routing switch.

**Change the protocol:** edit `tests/fixtures/protocol.json` first; both test
suites then fail until `rpc.rs` and `protocol.ts` agree with it. A live core can
survive an extension reload. Keep optional data readable on both sides. If an
old core could silently skip a required check, negotiate it in `initialize`
(`batch_verify`), or use a request field an older core rejects (`worker` on a
goal criterion). Exercise the refusal before allowing work to start.

**Reproduce a recovery issue:** use the test rig's private HOME, two instances
of the real binary and a gated fake worker. Interrupt only the child the rig
started. Check the persisted ID, run record, event sequence, worktree and number
of provider calls after restart, not just the in-memory reply. Simulate a broken
write on a single fixture path instead of filling a real disk. For an integrated
patch test set `OMS_REQUIRE_BWRAP=1` on a host with usable Linux namespaces.

**Measure separately:** the [local execution audit](evaluation.md#local-execution-audit-2026-12-19)
distinguishes synthetic jobs, actual Pi with a controlled model, and opt-in live
inference. Keep live prompts, cluster reads and performance loops outside the
automated gate. Record the exact binary revision and repeat matched workloads;
report tails and missed targets as well as medians. See the [routing and patch
integrity evaluation](adaptive-evaluation.md) for the control and adoption criteria.

For a longer batch check with fake providers, run
`cargo test --locked -p oms-cli --test it -- --ignored --nocapture workers::randomized_batch_stress`.
It uses seed 271828 and disposable repositories. Keep the seed and trial number
with any failure; do not count an interrupted run as 240 passing cases.
