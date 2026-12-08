# Native lifecycle implementation

This crate owns native lifecycle planning, validation, transactions, and provider
configuration. It preserves `run_with_source` and `run_with_services`;
the former uses `UnavailableServices`. It never dispatches a Bash or Python
lifecycle implementation as a fallback. `#![forbid(unsafe_code)]` remains enabled.

## Implemented surfaces

- `update` check/apply, `--fallback-to-edge`, `--rollback`, auto-update status,
  and `--probe-agy-surfaces`: validate refs, clean checkout, live worker/panel
  fences, and canonical ownership before mutation. Apply uses a separate update
  journal, backs up managed payloads and the receipt, invokes the incoming native
  gate, verifies its receipt/doctor, and publishes the final receipt last. Gate
  failure restores payloads and Git state if their recorded identities still
  match; concurrent changes retain recovery evidence. Preview precedes probing.
- `update --prepare`, `--status`, and `--apply-prepared` separate payload
  preparation from activation. Preparation uses its own journal, records the
  installation/source identity and payload manifest digest, and never recovers
  an interrupted live installation transaction. Applying a prepared update
  performs no fetch, rejects stale base or changed payload, and consumes the
  preparation receipt with core commit. The existing worker/call fences are
  rechecked before activation; this does not add atomic admission across all
  provider sessions. Scheduled updates retain their existing selection policy.
  `--prepare --from FILE --sha256 HASH` imports a bounded local native bundle
  tied to the selected source revision and host. The caller-provided digest is
  a trust input, not a publisher signature or CI proof. The incoming source
  self-validation remains mandatory before publication and Cargo is not used.
- `install`, `link`, `unlink`, and `uninstall --purge`: converge recorded
  components, manage native launchers/skills, remove only recorded provider
  account effects, retire owned interpreter trees, and optionally remove the
  checkout. Dirty purge needs `--purge-dirty`; unsafe root/ancestor paths and
  ambiguous ownership fail closed. Permission cleanup preserves unrelated grants.
- `install-skills` (the existing `skill-manifest` check): statically validates
  every enabled bundled skill before the host `requires` filter. Manifest and
  frontmatter names must match the source directory; the existing native skill
  validator checks portable frontmatter, body/bundle budgets, sensitive content
  and the managed reference graph. Managed bundle/reference symlinks are refused.
  No host command or model runs. The reported count retains its existing
  meaning: enabled sources whose host requirements are available. Installation,
  linking and doctor retain their existing host-based selection.
- `install-codex-plugin`: inventory through the bounded Codex CLI, initial
  marketplace/plugin registration, moved-marketplace/version refresh, and full
  removal. Deleted previous checkouts do not prevent removal. Unmanaged TOML
  tables, foreign caches, modified managed caches, and unrelated config changes
  remain refusals. External snapshots cover the OMS marketplace/cache namespaces
  and actual Codex config, never the entire provider plugins directory.
  Installed hook payloads invoke `oms harness-hook` directly; legacy shell
  templates are retired in favor of a crate-owned native inventory without
  reading or installing their scripts.
  Cache provenance records the generated payload digest, so repeated installs
  converge and modified caches remain refusals.
- `install-claude-hooks`: isolated, bounded capability negotiation before global
  receipt/transaction locking; conditional `onFailure` and compact-window
  convergence; adoption/removal of legacy OMS wrapper commands even when their
  checkout was deleted. Native hook schema 13 is defined in the crate, so hook
  installation and `doctor --surfaces` need no shell installer or script files.
  Statuslines invoke `oms claude-statusline` and `oms claude-subagent-statusline`.
  Account mode requires a matching effects reservation
  (`--ownership-receipt`) and removes only exact recorded leaves/hooks.
- `install-mcp --mcp-tool-profile core|full` records the discovery choice in the
  managed Claude and Codex MCP registrations. `install-agy-plugin` accepts the
  same selector for its generated MCP manifest; `install` applies it to enabled
  MCP components. Without the option, reapply, update reconciliation and
  `doctor --repair` preserve each host's stored choice. New registrations retain
  the implicit Core default. The only owned nonempty environment is a single
  string `OMS_MCP_TOOL_PROFILE` set to `core` or `full`; unknown values, extra
  environment keys and third-party commands remain refusals, including inside
  Codex managed blocks. Known profiles remain removable and pass
  `doctor --integrations`. Antigravity directory fingerprints still reject
  manual edits; use the selector to update its manifest and marker together.
  Restart the host's MCP connection to refresh discovery after a change.
- `install-agy-plugin --probe-surfaces`: disposable home/workspace certification
  checks hook delivery, payload, blocking, and timeout behavior. Cache identity
  uses Bash-compatible binary spelling and stat identity, including macOS path
  aliases. A binary removed during the probe produces `binary_changed`.
  `agy-surfaces.env` is evidence only for that binary; changed identity retracts
  hooks. Certified lifecycle plugins register `PreInvocation` and `Stop` via
  `oms agy-hook`, while `PreToolUse` and `PostToolUse` require
  `tool_hooks_verified=yes` or explicit `OH_MY_SETTING_AGY_HOOKS=1` (uncertified
  plugins remain MCP-only unless `OH_MY_SETTING_AGY_HOOKS=1` is set). The adapter translates provider payloads,
  bounds stdin, honors kill switches, and keeps advisory Stop calls nonblocking.
- `install-tools` / `install-profile`: catalog/profile inheritance, `--only`,
  `--full`, `--upgrade`, installed-provider-only `--providers`, capability
  checks, and Slurm snapshots. Managed Node, uv/uvx, gh, Antigravity, Claude,
  Codex, and Notion payloads use current upstream metadata, HTTPS-only downloads,
  digest/SRI verification, constrained archive extraction, and managed provenance.
  Release observations never pin the next update; an explicit user tool lock
  stays pinned. Optional npm refresh selects installed global packages and their
  current latest release without an age delay; native Pi uses its updater.
  Ad-hoc tool operations preserve capability choices, profile reapply honors the
  selected receipt, and Node precedes npm-based providers. Runtime readiness
  requires working npm; repairing bundled npm preserves an already suitable or
  newer Node. An existing damaged same-version NVM directory remains a refusal
  until an owned replacement can be prepared without overwriting foreign files.
  A valid Antigravity
  ownership sidecar is validated before the version probe and retired only after
  that probe succeeds, at vendor handoff outside the core rollback.
  Existing foreign tools are preserved or refused, not silently replaced.
- `doctor --contract`, `--live-models`, `--strict-diversity`, and `--repair`:
  isolated native template/hook contract fixtures, bounded provider/model
  discovery, declared/detected effort controls, configured-default routability,
  capability `.env`/model/effort caches, model-family diversity, recorded-component convergence,
  project/security-policy baselines, managed copy/digest inventories, and MCP
  probe memoization. MCP cache keys include command, execution context, timeout,
  and binary identity; a memo contains validated tool hashes, not arbitrary
  provider output. Unknown model families cannot certify diversity.
  Managed inventory separates ownership from current-source freshness: an
  unchanged managed copy can be stale and repaired without becoming foreign.
  Unsafe or unreadable source content leaves freshness unknown and fails the
  diagnostic. Doctor findings and `status --json` separately project the saved
  tool capability selection, with bounded fields and no receipt path or extra
  contents. This is distinct from the installation component profile; malformed
  or unreadable capability receipts are reported as such. Schema-1 fingerprints
  and comparisons retain their existing identity, which excludes this selection.
  Neither recorded capabilities nor matching installed files prove which
  configuration a running provider selected; repository runtime profiles are
  not included in installation identity.
- `doctor --surfaces` shows OMS Main-specific write-guard coverage alongside hook
  registration. Claude's file-edit guard covers the managed checkout, linked
  worktrees, and submodules when the panel Main conditions hold; shell writes and
  the other providers remain advisory. The current environment's kill switch is
  reported separately from the unknown effective state of an already running Main.
  Codex diagnostics distinguish the selected environment's plugin declaration and
  generated hook payload from retained callback evidence. The existing opt-in
  `OMS_CODEX_HOOK_TRACE=1` writer records receipt, handler entry, and outcome in
  `.oms/hooks/codex-trace.jsonl`; doctor reads at most 1 MiB without following
  symlinks and reports bounded per-handler counts, malformed evidence, and
  incomplete phases. It never starts a provider, enables tracing, or changes the
  trace. Missing evidence cannot distinguish tracing availability from callback
  delivery or provider loading; retained receipts have no account/session binding
  and cannot prove current-session startup. Raw records, payloads, nonces, and
  timestamps are omitted from the diagnostic. The separate `provider_side`
  field reports `managed_callback` as `retained`, `not_observed` (missing or
  empty trace) or `unknown` (unreadable or unattributable evidence). Only
  `not_observed` carries a `configuration_gap`: `plugin_declared_disabled`,
  `plugin_not_declared`, `plugin_configuration_unavailable`,
  `generated_hooks_drifted`, `generated_hooks_unavailable` or `none_found`.
  These cover only the plugin declaration and generated hooks, not the hook
  launcher. Neither a gap nor `none_found` proves a provider failure. Missing
  Claude settings still produce the remaining diagnostic rows.
- Existing status, sandbox, residue, pins, scheduler, and tick behavior remains
  native. Optional external adapters must actually satisfy profile requirements;
  their absence is accepted only by explicit allow-missing policy.
- `doctor --providers --conformance PATH [--probe-bound SECONDS]`: explicitly
  checks one `oms-agent-adapter-ID` name and executable, then runs only its
  `--version` and `--help` probes from private scratch with closed stdin.
  The existing supervisor bounds each stream to 32 KiB, honors cancellation and
  applies a per-probe execution deadline (default 10 seconds, range 1–60).
  Cleanup may outlast the execution deadline; unconfirmed cleanup fails the
  probe and prevents another launch. JSON contains outcome metadata, never raw
  stdout/stderr, and a probe pass does not update the capability table or cache.
  Ordinary `--providers` and `--providers --check` still do not start adapters.
  This implements the non-inference slice of AH-08/#319. Explicit `--run`/write
  conformance, file/`-` prompt transport, unchanged-worktree/commit/state checks
  and output-file isolation remain unimplemented. Process-group observations
  do not establish whole-tree containment, sandboxing, admission or live-provider
  compatibility; these report as unknown. The adapter is a trusted local
  executable and may itself use the inherited environment or network.

Downloads, metadata, archive members, provider output, and stdin are bounded.
Invalid paths, links escaping staged payloads, malformed manifests, checksum
mismatches, downgrade attempts, and ambiguous ownership fail before publication.
Provider commands are cancellable, time-bounded process groups with closed stdin
unless a protocol explicitly supplies input. Probe output is not authority.

## Host dispatcher contracts

The following are native domain boundaries, rather than shell fallbacks. The
embedding binary must use `run_with_services` and route the crate's owned command
names, including the private `agy-hook` adapter. Default methods return nonzero
when their producer is unavailable.

- `prepare_incoming_source`: returns an exact parent-owned managed scratch lease
  with marker, live owner generation and Git registration checks. A cold update
  builds there with that checkout's toolchain and locked dependencies, removing
  inherited `RUSTUP_TOOLCHAIN` from the Cargo child only; offline mode is an
  explicit caller choice. The incoming binary's
  `link --plan` verifies its own embedded source inventory before the frozen
  payload is journaled into the original cache. Existing caches remain subject
  to strict validation. Preparation preserves the live checkout, local refs and
  installed files; explicit cleanup failure retains the ownership record and
  refuses the update. Disposable paths never enter the outer recovery journal.
- `incoming_lifecycle`: `Preflight` proves prepared payload/dispatch availability
  before live checkout mutation; `Reconcile` invokes that checkout's
  native `--oms-dispatch` frontdoor to converge recorded components and returns a
  schema-2 receipt; `Verify` invokes its native doctor; `RefreshTools` runs after
  core commit; `VerifyIntegrations` follows successful tool refresh using
  `doctor --integrations --json --no-model-doctor`. It checks recorded Claude hook
  surfaces, Codex plugin inventory/generated cache, Antigravity plugin ownership,
  and managed MCP launch registrations. These are configuration and inventory
  checks: hook delivery, actual served models, and MCP runtime availability remain
  unproven. No live inference, arbitrary MCP server probe, or repair is added.
  Child processes must finish before returning. The child receives
  `OMS_NATIVE_UPDATE_PARENT` only in its own environment. Borrowing the receipt
  mutex requires the durable `native-update/lease.json`, matching receipt,
  live parent generation, process ancestry, and held mutex. It uses its own
  component journal. Recursive updates are refused.
  Reconciliation preserves the capability receipt and leaves all tool work to
  `RefreshTools`, which `--no-tools` and rollback skip. Older rollback targets
  still run their own installer implementation. Custom installation, tool and
  provider paths are resolved before switching child cwd. Generated
  schedulers retain the installation and Rust paths without freezing a temporary
  toolchain override or sourcing interactive shell startup files.
  The integration check reports `passed`, `failed`, `cancelled`, or `skipped`;
  skips distinguish `no_doctor`, `no_tools`, `rollback`, and `refresh_failed`.
  Post-commit failure returns `partial` and retains the committed core receipt.
  Neither core rollback nor restoration of vendor binaries is claimed. Diagnostics
  carry only allowlisted phase/tool names and shell exit codes, never child output
  or executable paths. Scheduled status preserves the last failure diagnostic
  across subsequent checks and clears it on a later successful apply.
- `apply_project_template` and `provider_hook`: call the existing native
  template/hook domains for doctor fixtures and certified Antigravity routing.
  Fixture destinations are disposable. Advisory hooks cannot block a turn.
- `install_extras`: preflight/reconcile explicit service, permission, or
  publication options through their existing native authority checks. Reconcile
  occurs after the core install commits and retains independent recovery state.
- `hook_protection`: supply read-only CI protection proof for
  `install-hooks --quick --check-protection` before mutation.
- Tick maintenance, approved schedules, catalog refresh, optional GC, and wake
  remain the existing host callbacks specified below.

This crate does not implement those other native domains or change their public
contracts. Host wiring is required for their dependent modes; it is not needed
for self-contained configuration, cleanup, supply, probe, and diagnostic paths.

## Native tick service contract

`tick_maintenance` runs while the receipt mutex is held. It must use native
journal, CI, thread/task/plan, artifact, failure, and plugin-cache producers with
all their own authority checks and retirement thresholds. It must not reacquire
that receipt mutex. On success, stdout is a JSON object with exactly these fields:

- `journal_rc`, `ci_rc`, `plugin_rc`, `plan_retire_rc`, `task_close_rc`,
  `artifact_resolve_rc`, and `artifact_supersede_rc`: zero or the explicit
  string `skipped`. A goal-less task packet whose close fails after marking it
  closed is never retried by tick, so its exit code fails the receipt; a packet that
  changed under the sweep is `skipped`.
- `threads_closed`: an array of safe identifiers.
- `tasks_closed`, `plans_retired`, `artifacts_resolved`, `artifacts_superseded`,
  and `failures_retired`: unsigned counts.

A failing or malformed result cannot certify completion. Catalog refresh runs
once per invocation; its service owns the daily stamp, freshness check, and
shared lock. GC is opt-in. The schedule callback receives the original tick
argument vector, including the `schedule` action, and must validate the approved
contract and append through its canonical journal. A path or callback result is
not new approval. Schedule listing is read-only.

The wake callback owns idle-main, empty-input, schedule, dedupe, daily-budget,
and notification checks, and returns its canonical wake receipt. Current-day
ledger entries cannot disappear during sweep publication. Malformed, empty,
linked, multiply linked, or oversized existing receipts are retained. Receipt
publication is capped at 1 MiB. `run_with_source` supplies unavailable services;
the embedding host must use `run_with_services` for a complete native sweep.

## State, concurrency, and interruption

The install lifecycle uses the canonical `install-lifecycle.lock.d` protocol,
including PID generation, stale-owner claims, and validated owner adoption, then
the receipt mutex. Account changes additionally lock the provider-account
registry before the receipt mutex. Claude capability probes run before these
locks. Provider/CLI mutations are serialized with lifecycle receipt publication.

The durable transaction journal records intended writes and prior payloads
before publication. Managed files use exclusive staging and atomic rename;
CLI-owned OMS trees preserve symlink targets and regular hardlinked content.
Snapshots copy the old payload without changing its live inode. Account writes
and removals bind the parent directory identity and expected prior contents or
link identity. A second call observes either a completed state or recovery work;
ambiguous concurrent changes keep the journal and backups instead of deleting
unrelated files. Update Git restoration uses expected refs/HEAD and clean-tree
checks, and its journal is separate from the incoming component journal.

A kill before sealing external CLI changes can leave an unsealed transaction;
automatic recovery refuses to overwrite an unproven result. A kill during purge
or interpreter retirement leaves the renamed tree in the transaction undo area
until commit/recovery. Receipt publication is last. Optional vendor updater/npm
internal state retains the vendor's own recovery semantics; tool refresh after
an update does not roll back an already committed core update. Failures state
that distinction explicitly.

Private probe/download directories use random names, exclusive creation, and
mode 0700. Ordinary unwind removes them; SIGKILL may leave a private directory.
Probe caches, model catalogs, security baselines, snapshots, and status records
use their own validated locks/atomic publication. They cannot certify an
unavailable native host producer. Durable native journals are intentionally
retained when recovery cannot prove ownership.

## Verification status

The crate-local `native_lifecycle` regression uses a disposable home/source and
an isolated PATH containing Git and a deterministic Codex inventory fixture,
with no Python executable. It covers native Claude hook/statusline generation,
account ownership round trips (or explicit ancestor-safety refusal in sandboxes
with unmapped ownership), schema-12 doctor surface validation, native Codex
cache generation without legacy templates, Git-hook convergence, cron
registration, legacy MCP/interpreter-link removal, install planning and missing
payload refusal, tick dispatch and all ten `Services` methods. All default
service methods fail closed. Public service signatures remain unchanged.

Focused verification:

```sh
cargo +1.99.1 test --manifest-path Cargo.toml -p oms-command-lifecycle --test native_lifecycle --locked --offline
cargo +1.99.1 clippy --manifest-path Cargo.toml -p oms-command-lifecycle --test native_lifecycle --locked --offline -- -D warnings
cargo +1.99.1 fmt --manifest-path Cargo.toml -p oms-command-lifecycle -- --check
```

Successful payload install/link/repair and certified Antigravity installation
still need the embedding host's authenticated native payload. Bootstrap's source
proof, outside this crate, retains its `scripts/agent-task.sh` authority marker
and reviewed source inventory. This crate does not weaken that proof. The
staged payload carries `oms` plus the Cargo-built companions
`oms-mcp-peer-owner`, `oms-run-bounded-helper`, `oms-state-queue-worker` and
`oms-graph-python-helper` (a native Rust parser, not an interpreter or a required
runtime). Verification accepts only `oms` and bootstrap's companion set
(adding `oms-supervisor` when present) and installs each present one under
`libexec/<revision>`. Legacy paths in cleanup, cron
migration, and provider evidence references remain readable. Disposable live
Antigravity certification probes use shell test fixtures; installed plugins do
not ship those fixtures. The integrity frontdoor and Git's executable hook entry
retain minimal shell launchers that execute native commands directly.

Provider CLI compatibility, real Linux/macOS installation, live surface/model
probes, signal/crash recovery, and cross-process contention require host
verification. Bundled-skill validation reuses the existing providers-skills crate
through a workspace path dependency; it introduces no external runtime.
