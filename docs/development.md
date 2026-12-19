# Development

`scripts/check.sh` is the whole gate: format, clippy, Rust tests, type check,
extension tests with the real Pi, and the install lifecycle. CI and the pre-push
hook run the same script. It calls no model.

| Tests | What runs |
|---|---|
| `crates/oms-core/src` | parsers, routing, billing, processes, worktrees |
| `crates/oms-cli/tests/it` | the real binary with fake CLIs (`tests/fake/provider.sh`) |
| `extensions/pi/tests` | the extension with the real binary, the Hub, and real Pi driven by a local model |
| `tests/install.sh` | install, reinstall, uninstall in a private HOME |

A fake CLI behaves as the task says: `FAKE=crash`, or `FAKE=quota@codex` for one
provider only. `tests/fixtures/streams` holds real captured streams with ids and
paths removed; the Pi one is written after Pi's documentation.

**One Node:** `.node-version` names the only version that is tested, the newest
LTS. The gate and CI refuse any other. It matters only for the extension; the
core does not use Node.

**Add a provider:** one file in `provider/` with `command`, `events` and `probe`,
one variant in `provider::Kind`, a captured stream, and a branch in the fake.
Measure read-only enforcement with a live attempt to write before you claim it.

**Try another Pi version:** `PI_TEST_BIN=/path/to/pi npm test` in
`extensions/pi`. The tested version is pinned in `package.json`.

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
report tails and missed targets as well as medians.
