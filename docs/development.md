# Development

`scripts/check.sh` is the whole gate: format, clippy, Rust tests, type check,
extension tests with the real Pi, and the install lifecycle. CI runs the same
script; it is defined in `.github/workflows/ci.yml` on `main`.
It calls no model. Use `oms/<topic>` branches and open PRs to `main`.

| Tests | What runs |
|---|---|
| `crates/oms-core/src` | parsers, routing, billing, processes, worktrees |
| `crates/oms-cli/tests/it` | the real binary with fake CLIs (`tests/fake/provider.sh`) |
| `crates/oms-cli/tests/it/web.rs` | the same for `oms web`, only with `--features web`: the usual build has neither the command nor its dependencies |
| `tests/web.mjs` | what the page of `oms web` holds, with a stub for the browser |
| `extensions/pi/tests` | the extension (its longest file is cut in two, since files run side by side: `extension.test.ts` and `runs.test.ts`) with the real binary, the Hub, and real Pi driven by a local model |
| `tests/install.sh` | install, reinstall, uninstall in a private HOME |
| `tests/compute.sh` | the [compute fixture](../tests/fixtures/compute/README.md): references, cache and refusal without a GPU; its CUDA kernels too where there is a GPU with `nvcc` in PATH, else it says SKIP |

A fake CLI behaves as the task says: `FAKE=crash`, or `FAKE=quota@codex` for one
provider only. `tests/fixtures/streams` holds real captured streams with ids and
paths removed; the Pi one is written after Pi's documentation.

**In-place checks:** `scripts/check.sh` uses the current checkout, including edits.
For one check: `python3 -I scripts/scratch.py --in-place cargo test --locked -p oms-core --lib`.
The old `-- COMMAND` syntax is refused, not silently run on your files. Linux bubblewrap,
Python 3.11+ and a checkout outside `/tmp` are required. Keep the checkout and its `target/`
on real directories. Preinstall toolchains. For a cold Cargo cache, use
`CARGO_HOME="$PWD/target/cargo-home" scripts/check.sh` as CI does: the host filesystem
outside the checkout is mounted read-only apart from device and process interfaces. A fresh directory
under `target/` backs the command's private `/tmp` (including short socket paths). It is
removed on normal exit, including a nonzero exit. A timeout or interrupted check can leave a
`target/check-*` directory for manual inspection. Build products stay in this checkout's
`target/`. Keep named deliverables in `artifacts/`. This does not isolate the Git index,
network or services: only use trusted foreground commands. No other worktrees or caches
are created or swept by the helper.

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
`verify/evidence.rs` tells the likely cause of a failed command.

For scheduled work, `schedule/clock.rs` computes times, `dispatch.rs` claims
work and `timer.rs` starts detached ticks. For remote work, `remote/transport.rs`
handles SSH, `accounting.rs` matches Slurm jobs, `records.rs` persists them and
`recover.rs` says which are followed while no Pi is open.

**Add a provider:** one file in `provider/` with `command`, `events` and `probe`,
one variant in `provider::Kind`, a captured stream, and a branch in the fake.
Measure read-only enforcement with a live attempt to write before you claim it.

**Try another Pi version:** `PI_TEST_BIN=/path/to/pi npm test` in
`extensions/pi`. The tested version is pinned in `package.json`.

**Change the protocol:** edit `tests/fixtures/protocol.json` first; both test
suites then fail until `rpc.rs` and `protocol.ts` agree with it. A live core can
survive an extension reload. Keep optional data readable on both sides. If an
old core could silently skip a required check, raise `PROTOCOL_VERSION`, or use a
request field an older core rejects (`worker` on a goal criterion). Exercise the
refusal before allowing work to start.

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
report tails and missed targets as well as medians. `scripts/route-bench.py` times
two builds against each other with fake provider CLIs; its header has the command.
`scripts/git-bench.py --baseline OLD --candidate NEW --fixture COMMIT` uses
real Git and fake SSH. For both scripts `user_ms` and `system_ms` are CPU
observations, not elapsed time. Cold CLI samples and timed Git samples count
waited child trees (including the time wrapper for Git). A live RPC instead
uses the controller's `/proc` ticks across threads, not child workers. Keep
`cpu_tick_ms` with these rows: a zero delta on a fast call means no observed
tick. Missing samples stay null. Git syscall traces are separate untimed runs.

For a longer batch check with fake providers, run
`cargo test --locked -p oms-cli --test it -- --ignored --nocapture workers::randomized_batch_stress`.
It uses seed 271828 and disposable repositories. Keep the seed and trial number
with any failure; do not count an interrupted run as 240 passing cases.

For an installation preview add `--dry-run` to the install, package or removal
command. It uses local ownership checks without running Pi or building OMS.
It describes intended changes from the current state of each package.
A failed Pi registration restores the prior command, alias and extension
if those files have not changed during registration. On a detected change,
the installer leaves the live paths alone and prints recovery locations.
Inspect `previous` and `alias` there and the separate old extension before
restoring anything. Do not run two installers concurrently; this check does
not lock out other writers. Pi manages its own settings. Inspect `pi list` after a failure and retry
`scripts/install.sh --pi` after addressing the reported cause. Old state
and configuration links still point to the original files.
